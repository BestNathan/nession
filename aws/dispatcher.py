"""Shared AWS Lambda dispatcher for Nession EventBridge Scheduler.

Reads an immutable, reconciler-compiled `allowlist.json` packaged alongside this
module. Never trusts event-supplied repository, ref, workflow, token path, URL,
or arbitrary inputs. Performs a single bounded GitHub REST POST with no blind
retries and never logs or returns secrets.
"""
from __future__ import annotations

import json
import os
import re
import urllib.error
import urllib.request
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

ALLOWLIST_PATH = Path(__file__).resolve().parent / "allowlist.json"
PINNED_REPOSITORY = "BestNathan/nession"
GITHUB_API_ORIGIN = "https://api.github.com"
ISO_UTC_RE = re.compile(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
ALLOWED_EVENT_KEYS = frozenset({
    "version",
    "schedule_id",
    "config_digest",
    "schedule_arn",
    "scheduled_time",
    "execution_id",
    "attempt_number",
})


class DispatchRejectedError(ValueError):
    """Raised when an event is invalid, disabled, stale, or mismatched."""


class DispatchTransportError(RuntimeError):
    """Raised when SSM or GitHub REST dispatch fails."""


def load_allowlist(path: Path = ALLOWLIST_PATH) -> dict[str, Any]:
    data = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(data, dict) or data.get("version") != 1:
        raise DispatchRejectedError("invalid compiled allowlist version")
    if data.get("repository") != PINNED_REPOSITORY:
        raise DispatchRejectedError("allowlist repository mismatch")
    if not isinstance(data.get("schedules"), dict):
        raise DispatchRejectedError("allowlist missing schedules map")
    return data


def _matches_compiled_cron(cron_spec: dict[str, Any], dt_utc: datetime) -> bool:
    if dt_utc.second != 0 or dt_utc.microsecond != 0:
        return False
    if dt_utc.minute not in cron_spec["minutes"]:
        return False
    if dt_utc.hour not in cron_spec["hours"]:
        return False
    if dt_utc.month not in cron_spec["months"]:
        return False
    dom = cron_spec.get("days_of_month")
    if dom is not None and dt_utc.day not in dom:
        return False
    dow = cron_spec.get("days_of_week")
    if dow is not None:
        unix_dow = (dt_utc.weekday() + 1) % 7
        if unix_dow not in dow:
            return False
    return True


def validate_event(
    event: Any,
    allowlist: dict[str, Any],
    *,
    now: datetime,
) -> dict[str, Any]:
    """Fail-closed validation of schedule identity, ARN, digest, enabled state, and UTC slot."""
    if not isinstance(event, dict):
        raise DispatchRejectedError("event payload must be a JSON object")
    unexpected = set(event) - ALLOWED_EVENT_KEYS
    if unexpected:
        raise DispatchRejectedError(f"unexpected event fields: {sorted(unexpected)}")
    if type(event.get("version")) is not int or event["version"] != 1:
        raise DispatchRejectedError("invalid scheduler event version")

    if allowlist.get("global_state") != "enabled" or allowlist.get("maintenance_lock") is True:
        raise DispatchRejectedError("scheduler is globally disabled or maintenance-locked")

    schedule_id = event.get("schedule_id")
    if not isinstance(schedule_id, str) or schedule_id not in allowlist["schedules"]:
        raise DispatchRejectedError("unknown or deleted schedule_id")

    entry = allowlist["schedules"][schedule_id]
    if entry.get("effective_enabled") is not True:
        raise DispatchRejectedError(f"schedule {schedule_id!r} is disabled")

    expected_arn = entry["expected_schedule_arn"]
    if event.get("schedule_arn") != expected_arn:
        raise DispatchRejectedError("schedule_arn does not match expected account/region/group/name")

    if event.get("config_digest") != entry["config_digest"]:
        raise DispatchRejectedError("config_digest mismatch (stale or forged generation)")

    raw_time = event.get("scheduled_time")
    if not isinstance(raw_time, str) or not ISO_UTC_RE.fullmatch(raw_time):
        raise DispatchRejectedError("missing or invalid scheduled_time")
    scheduled_dt = datetime.strptime(raw_time, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc)

    if now.tzinfo is None:
        raise DispatchRejectedError("current time must be timezone-aware")
    now_utc = now.astimezone(timezone.utc)

    if not _matches_compiled_cron(entry["cron_spec"], scheduled_dt):
        raise DispatchRejectedError("scheduled_time does not match configured UTC cron slot")

    max_age = int(entry["delivery"]["max_event_age_seconds"])
    max_skew = int(entry["delivery"]["max_clock_skew_seconds"])
    lag = now_utc - scheduled_dt
    if lag < timedelta(seconds=-max_skew):
        raise DispatchRejectedError("scheduled_time is outside allowed clock skew in the future")
    if lag > timedelta(seconds=max_age):
        raise DispatchRejectedError("scheduled_time exceeded max_event_age_seconds")

    execution_id = str(event.get("execution_id", "")).strip()
    attempt_number = str(event.get("attempt_number", "")).strip()
    if not execution_id or len(execution_id) > 128:
        raise DispatchRejectedError("missing or invalid execution_id")
    if not attempt_number or len(attempt_number) > 16:
        raise DispatchRejectedError("missing or invalid attempt_number")

    slot_id = f"{schedule_id}:{raw_time}"
    return {
        "schedule_id": schedule_id,
        "scheduled_time": raw_time,
        "slot_id": slot_id,
        "config_digest": entry["config_digest"],
        "execution_id": execution_id,
        "attempt_number": attempt_number,
        "entry": entry,
    }


def _fetch_ssm_token(ssm: Any, parameter_name: str) -> str:
    if not isinstance(parameter_name, str) or not parameter_name.startswith("/nession/scheduler/"):
        raise DispatchTransportError("invalid SSM parameter path")
    try:
        resp = ssm.get_parameter(Name=parameter_name, WithDecryption=True)
    except Exception as exc:
        raise DispatchTransportError(f"failed to read SSM parameter {parameter_name}: {type(exc).__name__}") from None
    param = resp.get("Parameter") if isinstance(resp, dict) else None
    if not isinstance(param, dict) or param.get("Type") != "SecureString":
        raise DispatchTransportError("GitHub token must be stored as SSM SecureString")
    value = (param.get("Value") or "").strip()
    if not value:
        raise DispatchTransportError("SSM SecureString token is empty")
    return value


def dispatch(
    event: dict[str, Any],
    *,
    allowlist: dict[str, Any],
    now: datetime,
    ssm: Any,
    opener: Any = urllib.request.urlopen,
    timeout: int = 10,
) -> dict[str, Any]:
    """Validate event and execute a single bounded GitHub REST dispatch POST."""
    validated = validate_event(event, allowlist, now=now)
    entry = validated["entry"]
    target = entry["target"]
    target_type = target["type"]
    ssm_param = entry["ssm_parameter"]

    token = _fetch_ssm_token(ssm, ssm_param)

    if target_type == "workflow_dispatch":
        workflow = target["workflow"]
        url = f"{GITHUB_API_ORIGIN}/repos/{PINNED_REPOSITORY}/actions/workflows/{workflow}/dispatches"
        body: dict[str, Any] = {
            "ref": "main",
            "inputs": dict(target.get("inputs", {})),
        }
    elif target_type == "repository_dispatch":
        url = f"{GITHUB_API_ORIGIN}/repos/{PINNED_REPOSITORY}/dispatches"
        body = {
            "event_type": target["event_type"],
            "client_payload": {
                "version": 1,
                "schedule_id": validated["schedule_id"],
                "scheduled_time": validated["scheduled_time"],
                "slot_id": validated["slot_id"],
                "config_digest": validated["config_digest"],
                "execution_id": validated["execution_id"],
                "attempt_number": validated["attempt_number"],
            },
        }
    else:
        raise DispatchRejectedError(f"unsupported target type: {target_type!r}")

    payload = json.dumps(body, sort_keys=True, separators=(",", ":")).encode("utf-8")
    req = urllib.request.Request(
        url,
        data=payload,
        method="POST",
        headers={
            "Authorization": f"Bearer {token}",
            "Accept": "application/vnd.github+json",
            "Content-Type": "application/json",
            "X-GitHub-Api-Version": "2022-11-28",
            "User-Agent": "nession-aws-scheduler/1",
        },
    )

    # Deliberately a single HTTP POST: never blindly retry ambiguous timeouts.
    try:
        with opener(req, timeout=timeout) as response:
            status = int(response.status)
            raw_resp = response.read(4096) if hasattr(response, "read") else b""
    except urllib.error.HTTPError as exc:
        # Omit response body and headers to avoid any secret leakage.
        raise DispatchTransportError(
            f"GitHub {target_type} rejected for {validated['schedule_id']}: HTTP {exc.code}"
        ) from None
    except Exception as exc:
        # Timeout / connection error is ambiguous: do not retry blindly.
        raise DispatchTransportError(
            f"GitHub {target_type} ambiguous transport error for {validated['schedule_id']}: {type(exc).__name__}"
        ) from None

    if status not in (200, 201, 204):
        raise DispatchTransportError(
            f"unexpected GitHub {target_type} HTTP status {status} for {validated['schedule_id']}"
        )

    run_id = None
    if raw_resp:
        try:
            parsed = json.loads(raw_resp.decode("utf-8"))
            if isinstance(parsed, dict) and isinstance(parsed.get("workflow_run_id"), int):
                run_id = parsed["workflow_run_id"]
        except Exception:
            pass

    result = {
        "status": "accepted",
        "schedule_id": validated["schedule_id"],
        "slot_id": validated["slot_id"],
        "scheduled_time": validated["scheduled_time"],
        "execution_id": validated["execution_id"],
        "attempt_number": validated["attempt_number"],
        "target_type": target_type,
        "workflow": target["workflow"],
        "github_http_status": status,
        "workflow_run_id": run_id,
    }
    print(json.dumps(result, sort_keys=True))
    return result


def handler(event: dict[str, Any], _context: Any) -> dict[str, Any]:
    import boto3  # Supplied by AWS Lambda Python 3.12 runtime.

    allowlist = load_allowlist()
    region = os.environ.get("AWS_REGION") or allowlist["aws"]["region"]
    return dispatch(
        event,
        allowlist=allowlist,
        now=datetime.now(timezone.utc),
        ssm=boto3.client("ssm", region_name=region),
    )
