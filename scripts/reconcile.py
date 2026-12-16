#!/usr/bin/env python3
"""Full-state AWS EventBridge Scheduler reconciler for Nession.

Supports:
- plan: deterministic non-mutating CREATE/UPDATE/ENABLE/DISABLE/DELETE/NOOP plan
- reconcile: safe full-state convergence with disable-first, immutable Lambda
  package readback, owned-only pruning, stale-HEAD protection, and redacted receipt
- emergency-disable: disable owned schedules and persist maintenance_lock/state
- destroy: guarded teardown requiring all schedules disabled + --confirm-destroy
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import io
import json
import os
import sys
import time
import zipfile
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable

import yaml

from scheduler_core import (
    ROOT,
    ValidationError,
    canonical_json,
    compile_utc_cron_to_aws,
    load_desired_snapshot,
    sha256_canonical,
    validate_targets_against_main,
)

MANAGED_TAG = {"Key": "nession-managed", "Value": "nession-scheduler"}
MANAGED_DESCRIPTION_MARKER = "[nession-scheduler-managed]"
MAX_LIST_PAGES = 200
BULK_DELETE_THRESHOLD = 5


class ReconcileError(RuntimeError):
    """Raised when AWS reconciliation fails closed."""


class StaleRevisionError(ReconcileError):
    """Raised when scheduler branch HEAD moved during reconciliation."""


def _aws_error_code(exc: Exception) -> str:
    """Return AWS Error.Code from botocore ClientError or Python exception class name."""
    resp = getattr(exc, "response", None)
    if isinstance(resp, dict):
        err = resp.get("Error")
        if isinstance(err, dict) and isinstance(err.get("Code"), str):
            return err["Code"]
    return type(exc).__name__


def expected_schedule_arn(
    partition: str, region: str, account_id: str, group: str, aws_schedule_name: str
) -> str:
    return f"arn:{partition}:scheduler:{region}:{account_id}:schedule/{group}/{aws_schedule_name}"


def schedule_group_arn(partition: str, region: str, account_id: str, group: str) -> str:
    return f"arn:{partition}:scheduler:{region}:{account_id}:schedule-group/{group}"


def build_compiled_allowlist(
    snapshot: dict[str, Any],
    *,
    account_id: str,
    region: str,
    partition: str = "aws",
) -> dict[str, Any]:
    """Compile immutable dispatcher allowlist (packaged into Lambda zip, never checked in)."""
    g = snapshot["global"]
    aws = g["aws"]
    ssm_params = g["ssm_parameters"]
    compiled_schedules: dict[str, Any] = {}

    for sched in snapshot["schedules"]:
        compiled_cron = compile_utc_cron_to_aws(sched["schedule"]["cron"])
        target_type = sched["target"]["type"]
        compiled_schedules[sched["name"]] = {
            "name": sched["name"],
            "aws_schedule_name": sched["aws_schedule_name"],
            "config_digest": sched["config_digest"],
            "effective_enabled": sched["effective_enabled"],
            "expected_schedule_arn": expected_schedule_arn(
                partition, region, account_id, aws["schedule_group"], sched["aws_schedule_name"]
            ),
            "cron_spec": {
                "source_cron": compiled_cron.source_cron,
                "aws_expression": compiled_cron.aws_expression,
                "minutes": sorted(compiled_cron.minutes),
                "hours": sorted(compiled_cron.hours),
                "days_of_month": sorted(compiled_cron.days_of_month) if compiled_cron.days_of_month is not None else None,
                "months": sorted(compiled_cron.months),
                "days_of_week": sorted(compiled_cron.days_of_week) if compiled_cron.days_of_week is not None else None,
            },
            "target": sched["target"],
            "delivery": sched["delivery"],
            "ssm_parameter": ssm_params[target_type],
        }

    return {
        "version": 1,
        "repository": g["repository"],
        "default_ref": g["default_ref"],
        "global_state": g["state"],
        "maintenance_lock": g["maintenance_lock"],
        "revision": g["revision"],
        "snapshot_digest": snapshot["snapshot_digest"],
        "aws": {
            "account_id": account_id,
            "region": region,
            "partition": partition,
            "schedule_group": aws["schedule_group"],
        },
        "schedules": compiled_schedules,
    }


def build_dispatcher_package(
    dispatcher_source: bytes, allowlist: dict[str, Any]
) -> tuple[bytes, str]:
    """Build deterministic zip archive containing dispatcher.py + allowlist.json."""
    allowlist_bytes = (json.dumps(allowlist, sort_keys=True, separators=(",", ":")) + "\n").encode("utf-8")
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for fname, content in (
            ("dispatcher.py", dispatcher_source),
            ("allowlist.json", allowlist_bytes),
        ):
            info = zipfile.ZipInfo(fname, date_time=(2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            zf.writestr(info, content)
    raw = buf.getvalue()
    sha256_b64 = base64.b64encode(hashlib.sha256(raw).digest()).decode("ascii")
    return raw, sha256_b64


def schedule_payload_json(sched: dict[str, Any]) -> str:
    return json.dumps(
        {
            "version": 1,
            "schedule_id": sched["name"],
            "config_digest": sched["config_digest"],
            "schedule_arn": "<aws.scheduler.schedule-arn>",
            "scheduled_time": "<aws.scheduler.scheduled-time>",
            "execution_id": "<aws.scheduler.execution-id>",
            "attempt_number": "<aws.scheduler.attempt-number>",
        },
        sort_keys=True,
        separators=(",", ":"),
    )


def schedule_description(sched: dict[str, Any]) -> str:
    base = f"{MANAGED_DESCRIPTION_MARKER} {sched['description']}"
    return base[:512]


def list_all_schedules(scheduler_client: Any, group_name: str) -> list[dict[str, Any]]:
    """Paginate through ALL schedules in the dedicated group; fail closed on errors/loops."""
    items: list[dict[str, Any]] = []
    seen_tokens: set[str] = set()
    next_token: str | None = None
    for _ in range(MAX_LIST_PAGES):
        kwargs: dict[str, Any] = {"GroupName": group_name, "MaxResults": 100}
        if next_token:
            kwargs["NextToken"] = next_token
        try:
            resp = scheduler_client.list_schedules(**kwargs)
        except Exception as exc:
            # ResourceNotFoundException means group does not exist yet (no schedules).
            code = _aws_error_code(exc)
            if code == "ResourceNotFoundException":
                return []
            raise ReconcileError(f"failed to list schedules in group {group_name!r}: {code}") from None
        batch = resp.get("Schedules", [])
        if not isinstance(batch, list):
            raise ReconcileError("invalid list_schedules response shape")
        items.extend(batch)
        next_token = resp.get("NextToken")
        if not next_token:
            return items
        if next_token in seen_tokens:
            raise ReconcileError("pagination loop detected while listing schedules")
        seen_tokens.add(next_token)
    raise ReconcileError("exceeded maximum pagination pages while listing schedules")


def is_owned_schedule(
    detail: dict[str, Any],
    *,
    group_name: str,
    name_prefix: str,
    expected_function_arn: str,
    expected_scheduler_role_arn: str,
) -> bool:
    """Verify schedule ownership via group, prefix, marker, and target role/function ARNs."""
    name = detail.get("Name", "")
    group = detail.get("GroupName", "")
    desc = detail.get("Description", "")
    target = detail.get("Target") or {}
    if group != group_name or not name.startswith(name_prefix):
        return False
    if MANAGED_DESCRIPTION_MARKER not in desc:
        return False
    if target.get("Arn") != expected_function_arn:
        return False
    if target.get("RoleArn") != expected_scheduler_role_arn:
        return False
    try:
        payload = json.loads(target.get("Input") or "{}")
    except Exception:
        return False
    return isinstance(payload, dict) and payload.get("version") == 1 and isinstance(payload.get("schedule_id"), str)


def compute_plan(
    snapshot: dict[str, Any],
    actual_details: dict[str, dict[str, Any]],
    *,
    expected_function_arn: str,
    expected_scheduler_role_arn: str,
    expected_scheduler_dlq_arn: str,
) -> dict[str, Any]:
    """Compute deterministic CREATE/UPDATE/ENABLE/DISABLE/DELETE/NOOP plan."""
    aws = snapshot["global"]["aws"]
    group = aws["schedule_group"]
    prefix = aws["name_prefix"]

    desired_by_aws_name = {s["aws_schedule_name"]: s for s in snapshot["schedules"]}
    actions: list[dict[str, Any]] = []
    unmanaged: list[str] = []

    for aws_name, detail in sorted(actual_details.items()):
        owned = is_owned_schedule(
            detail,
            group_name=group,
            name_prefix=prefix,
            expected_function_arn=expected_function_arn,
            expected_scheduler_role_arn=expected_scheduler_role_arn,
        )
        if not owned:
            if aws_name in desired_by_aws_name:
                raise ReconcileError(
                    f"unmanaged schedule collision on {group}/{aws_name}; refusing to adopt"
                )
            unmanaged.append(aws_name)
            continue
        if aws_name not in desired_by_aws_name:
            actions.append({
                "action": "DELETE",
                "aws_schedule_name": aws_name,
                "current_state": detail.get("State"),
                "before_digest": _extract_digest(detail),
                "after_digest": None,
            })

    for aws_name, sched in sorted(desired_by_aws_name.items()):
        desired_state = "ENABLED" if sched["effective_enabled"] else "DISABLED"
        desired_payload = schedule_payload_json(sched)
        desired_desc = schedule_description(sched)
        detail = actual_details.get(aws_name)

        if detail is None:
            actions.append({
                "action": "CREATE",
                "schedule_id": sched["name"],
                "aws_schedule_name": aws_name,
                "desired_state": desired_state,
                "before_digest": None,
                "after_digest": sched["config_digest"],
            })
            continue

        target = detail.get("Target") or {}
        retry = target.get("RetryPolicy") or {}
        dlq = target.get("DeadLetterConfig") or {}
        ftw = detail.get("FlexibleTimeWindow") or {}
        current_state = detail.get("State")

        spec_matches = (
            detail.get("ScheduleExpression") == sched["schedule"]["aws_expression"]
            and detail.get("ScheduleExpressionTimezone") == "UTC"
            and detail.get("Description") == desired_desc
            and ftw.get("Mode") == "OFF"
            and target.get("Arn") == expected_function_arn
            and target.get("RoleArn") == expected_scheduler_role_arn
            and target.get("Input") == desired_payload
            and retry.get("MaximumEventAgeInSeconds") == sched["delivery"]["max_event_age_seconds"]
            and retry.get("MaximumRetryAttempts") == sched["delivery"]["max_retry_attempts"]
            and dlq.get("Arn") == expected_scheduler_dlq_arn
        )
        if spec_matches and current_state == desired_state:
            actions.append({
                "action": "NOOP",
                "schedule_id": sched["name"],
                "aws_schedule_name": aws_name,
                "current_state": current_state,
                "desired_state": desired_state,
                "before_digest": _extract_digest(detail),
                "after_digest": sched["config_digest"],
            })
        elif spec_matches and current_state != desired_state:
            actions.append({
                "action": "ENABLE" if desired_state == "ENABLED" else "DISABLE",
                "schedule_id": sched["name"],
                "aws_schedule_name": aws_name,
                "current_state": current_state,
                "desired_state": desired_state,
                "before_digest": _extract_digest(detail),
                "after_digest": sched["config_digest"],
            })
        else:
            actions.append({
                "action": "UPDATE",
                "schedule_id": sched["name"],
                "aws_schedule_name": aws_name,
                "current_state": current_state,
                "desired_state": desired_state,
                "before_digest": _extract_digest(detail),
                "after_digest": sched["config_digest"],
            })

    return {
        "snapshot_digest": snapshot["snapshot_digest"],
        "global_state": snapshot["global"]["state"],
        "maintenance_lock": snapshot["global"]["maintenance_lock"],
        "actions": actions,
        "unmanaged_schedules": unmanaged,
    }


def _extract_digest(detail: dict[str, Any]) -> str | None:
    try:
        payload = json.loads((detail.get("Target") or {}).get("Input") or "{}")
        return payload.get("config_digest")
    except Exception:
        return None


def _check_head_freshness(
    expected_sha: str | None,
    head_lookup: Callable[[], str] | None,
    *,
    phase: str,
) -> None:
    if not expected_sha or head_lookup is None:
        return
    current_head = head_lookup().strip()
    if current_head != expected_sha:
        raise StaleRevisionError(
            f"aborted before {phase}: scheduler HEAD moved from {expected_sha} to {current_head}"
        )


def lambda_assume_role_policy() -> dict[str, Any]:
    return {
        "Version": "2012-10-17",
        "Statement": [{
            "Effect": "Allow",
            "Principal": {"Service": "lambda.amazonaws.com"},
            "Action": "sts:AssumeRole",
        }],
    }


def scheduler_assume_role_policy(account_id: str, group_arn: str) -> dict[str, Any]:
    return {
        "Version": "2012-10-17",
        "Statement": [{
            "Effect": "Allow",
            "Principal": {"Service": "scheduler.amazonaws.com"},
            "Action": "sts:AssumeRole",
            "Condition": {
                "StringEquals": {
                    "aws:SourceAccount": account_id,
                    "aws:SourceArn": group_arn,
                }
            },
        }],
    }


def lambda_runtime_policy(
    partition: str, region: str, account_id: str, fn_name: str, ssm_paths: list[str], lambda_dlq_arn: str
) -> dict[str, Any]:
    return {
        "Version": "2012-10-17",
        "Statement": [
            {
                "Effect": "Allow",
                "Action": ["logs:CreateLogStream", "logs:PutLogEvents"],
                "Resource": f"arn:{partition}:logs:{region}:{account_id}:log-group:/aws/lambda/{fn_name}:*",
            },
            {
                "Effect": "Allow",
                "Action": ["ssm:GetParameter"],
                "Resource": [
                    f"arn:{partition}:ssm:{region}:{account_id}:parameter{p}" for p in sorted(ssm_paths)
                ],
            },
            {
                "Effect": "Allow",
                "Action": ["sqs:SendMessage"],
                "Resource": lambda_dlq_arn,
            },
        ],
    }


def scheduler_invoke_policy(function_arn: str, scheduler_dlq_arn: str) -> dict[str, Any]:
    return {
        "Version": "2012-10-17",
        "Statement": [
            {
                "Effect": "Allow",
                "Action": ["lambda:InvokeFunction"],
                "Resource": function_arn,
            },
            {
                "Effect": "Allow",
                "Action": ["sqs:SendMessage"],
                "Resource": scheduler_dlq_arn,
            },
        ],
    }


def _ensure_sqs_queue(sqs: Any, queue_name: str) -> str:
    resp = sqs.create_queue(
        QueueName=queue_name,
        Attributes={"MessageRetentionPeriod": "1209600"},
        tags={MANAGED_TAG["Key"]: MANAGED_TAG["Value"]},
    )
    url = resp["QueueUrl"]
    attrs = sqs.get_queue_attributes(QueueUrl=url, AttributeNames=["QueueArn"])
    return attrs["Attributes"]["QueueArn"]


def _ensure_role(iam: Any, role_name: str, trust_policy: dict[str, Any], inline_policy: dict[str, Any]) -> str:
    trust_json = json.dumps(trust_policy, sort_keys=True)
    try:
        role = iam.get_role(RoleName=role_name)["Role"]
        tags = iam.list_role_tags(RoleName=role_name).get("Tags", [])
        if MANAGED_TAG not in tags:
            raise ReconcileError(f"IAM role {role_name!r} exists without managed tag; refusing to adopt")
        iam.update_assume_role_policy(RoleName=role_name, PolicyDocument=trust_json)
    except Exception as exc:
        if _aws_error_code(exc) not in ("NoSuchEntity", "NoSuchEntityException"):
            raise
        role = iam.create_role(
            RoleName=role_name,
            AssumeRolePolicyDocument=trust_json,
            Tags=[MANAGED_TAG],
        )["Role"]
    iam.put_role_policy(
        RoleName=role_name,
        PolicyName="nession-scheduler-scoped",
        PolicyDocument=json.dumps(inline_policy, sort_keys=True),
    )
    return role["Arn"]


def _ensure_schedule_group(scheduler: Any, group_name: str) -> None:
    try:
        scheduler.get_schedule_group(Name=group_name)
    except Exception as exc:
        if _aws_error_code(exc) != "ResourceNotFoundException":
            raise
        scheduler.create_schedule_group(Name=group_name, Tags=[MANAGED_TAG])


def _sync_ssm_token(ssm: Any, param_name: str, secret_value: str) -> dict[str, Any]:
    if not secret_value or not secret_value.strip():
        raise ReconcileError(f"missing GitHub token secret for SSM parameter {param_name}")
    ssm.put_parameter(
        Name=param_name,
        Value=secret_value.strip(),
        Type="SecureString",
        Overwrite=True,
    )
    meta = ssm.get_parameter(Name=param_name, WithDecryption=False)["Parameter"]
    if meta.get("Type") != "SecureString":
        raise ReconcileError(f"SSM parameter {param_name} is not SecureString")
    return {"parameter": param_name, "type": meta["Type"], "version": meta.get("Version")}


def _wait_lambda_ready(lam: Any, fn_name: str, *, max_polls: int = 20, sleep_fn: Callable[[float], None] = time.sleep) -> dict[str, Any]:
    """Wait for Lambda State/LastUpdateStatus to settle before subsequent updates."""
    for _ in range(max_polls):
        cfg = lam.get_function_configuration(FunctionName=fn_name)
        state = cfg.get("State", "Active")
        upd = cfg.get("LastUpdateStatus", "Successful")
        if state == "Active" and upd == "Successful":
            return cfg
        if state == "Failed" or upd == "Failed":
            raise ReconcileError(f"Lambda {fn_name!r} entered failed state: state={state} update={upd}")
        sleep_fn(1.5)
    raise ReconcileError(f"timed out waiting for Lambda {fn_name!r} to become Active/Successful")


def _retry_iam_propagation(fn: Callable[[], Any], *, attempts: int = 6, sleep_fn: Callable[[float], None] = time.sleep) -> Any:
    """Retry narrowly on AWS IAM eventual-consistency role-assumption errors during initial bootstrap."""
    for idx in range(attempts):
        try:
            return fn()
        except Exception as exc:
            msg = str(exc)
            is_iam_prop = (
                "cannot be assumed by Lambda" in msg
                or "must allow AWS EventBridge Scheduler to assume the role" in msg
                or _aws_error_code(exc) == "ResourceConflictException"
            )
            if not is_iam_prop or idx == attempts - 1:
                raise
            sleep_fn(2.0 * (idx + 1))


def _ensure_lambda(
    lam: Any,
    logs: Any,
    *,
    fn_name: str,
    role_arn: str,
    zip_bytes: bytes,
    expected_sha256_b64: str,
    lambda_dlq_arn: str,
    log_retention_days: int,
    sleep_fn: Callable[[float], None] = time.sleep,
) -> dict[str, Any]:
    log_group = f"/aws/lambda/{fn_name}"
    try:
        logs.create_log_group(logGroupName=log_group, tags={MANAGED_TAG["Key"]: MANAGED_TAG["Value"]})
    except Exception as exc:
        if _aws_error_code(exc) != "ResourceAlreadyExistsException":
            raise
    logs.put_retention_policy(logGroupName=log_group, retentionInDays=log_retention_days)

    try:
        existing = lam.get_function(FunctionName=fn_name)
        tags = existing.get("Tags") or {}
        if tags.get(MANAGED_TAG["Key"]) != MANAGED_TAG["Value"]:
            raise ReconcileError(f"Lambda function {fn_name!r} exists without managed tag; refusing to adopt")
        _wait_lambda_ready(lam, fn_name, sleep_fn=sleep_fn)
        _retry_iam_propagation(
            lambda: lam.update_function_configuration(
                FunctionName=fn_name,
                Role=role_arn,
                Handler="dispatcher.handler",
                Runtime="python3.12",
                Timeout=15,
                MemorySize=128,
            ),
            sleep_fn=sleep_fn,
        )
        _wait_lambda_ready(lam, fn_name, sleep_fn=sleep_fn)
        _retry_iam_propagation(
            lambda: lam.update_function_code(FunctionName=fn_name, ZipFile=zip_bytes),
            sleep_fn=sleep_fn,
        )
    except Exception as exc:
        if _aws_error_code(exc) != "ResourceNotFoundException":
            raise
        _retry_iam_propagation(
            lambda: lam.create_function(
                FunctionName=fn_name,
                Runtime="python3.12",
                Role=role_arn,
                Handler="dispatcher.handler",
                Code={"ZipFile": zip_bytes},
                Timeout=15,
                MemorySize=128,
                Tags={MANAGED_TAG["Key"]: MANAGED_TAG["Value"]},
            ),
            sleep_fn=sleep_fn,
        )

    _wait_lambda_ready(lam, fn_name, sleep_fn=sleep_fn)
    _retry_iam_propagation(
        lambda: lam.put_function_event_invoke_config(
            FunctionName=fn_name,
            MaximumRetryAttempts=0,
            DestinationConfig={"OnFailure": {"Destination": lambda_dlq_arn}},
        ),
        sleep_fn=sleep_fn,
    )

    cfg = lam.get_function_configuration(FunctionName=fn_name)
    if cfg.get("CodeSha256") != expected_sha256_b64:
        raise ReconcileError("Lambda package CodeSha256 readback mismatch")
    if cfg.get("Role") != role_arn:
        raise ReconcileError("Lambda execution role readback mismatch")
    return {
        "function_arn": cfg["FunctionArn"],
        "code_sha256": cfg["CodeSha256"],
        "role_arn": cfg["Role"],
    }


def _schedule_kwargs(
    sched: dict[str, Any],
    *,
    group_name: str,
    state: str,
    function_arn: str,
    scheduler_role_arn: str,
    scheduler_dlq_arn: str,
) -> dict[str, Any]:
    return {
        "Name": sched["aws_schedule_name"],
        "GroupName": group_name,
        "Description": schedule_description(sched),
        "ScheduleExpression": sched["schedule"]["aws_expression"],
        "ScheduleExpressionTimezone": "UTC",
        "FlexibleTimeWindow": {"Mode": "OFF"},
        "State": state,
        "Target": {
            "Arn": function_arn,
            "RoleArn": scheduler_role_arn,
            "Input": schedule_payload_json(sched),
            "RetryPolicy": {
                "MaximumEventAgeInSeconds": sched["delivery"]["max_event_age_seconds"],
                "MaximumRetryAttempts": sched["delivery"]["max_retry_attempts"],
            },
            "DeadLetterConfig": {"Arn": scheduler_dlq_arn},
        },
    }


def reconcile(
    snapshot: dict[str, Any],
    clients: dict[str, Any],
    *,
    dispatcher_source: bytes,
    scheduler_sha: str | None = None,
    main_sha: str | None = None,
    head_lookup: Callable[[], str] | None = None,
    tokens: dict[str, str] | None = None,
    confirm_bulk_delete: bool = False,
    run_id: str | None = None,
    run_attempt: str | None = None,
) -> dict[str, Any]:
    """Execute full-state safe AWS reconciliation and return redacted receipt."""
    g = snapshot["global"]
    if g["state"] == "not_deployed":
        return {
            "status": "skipped",
            "reason": "global state is not_deployed; zero AWS mutations performed",
            "snapshot_digest": snapshot["snapshot_digest"],
            "scheduler_sha": scheduler_sha,
            "main_sha": main_sha,
            "timestamp": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        }

    aws = g["aws"]
    identity = clients["sts"].get_caller_identity()
    account_id = str(identity["Account"])
    partition = str(identity["Arn"]).split(":")[1]
    region = aws["region"]
    if account_id != aws["account_id"]:
        raise ReconcileError(
            f"AWS caller account {account_id} does not match confirmed config account_id {aws['account_id']}"
        )

    _check_head_freshness(scheduler_sha, head_lookup, phase="shared-infra")

    group = aws["schedule_group"]
    scheduler_client = clients["scheduler"]
    iam = clients["iam"]
    lam = clients["lambda"]
    sqs = clients["sqs"]
    ssm = clients["ssm"]
    logs = clients["logs"]

    # 1. Inspect existing schedules across ALL pages before any mutation.
    existing_summaries = list_all_schedules(scheduler_client, group)
    actual_details: dict[str, dict[str, Any]] = {}
    for item in existing_summaries:
        name = item["Name"]
        actual_details[name] = scheduler_client.get_schedule(Name=name, GroupName=group)

    expected_fn_arn = f"arn:{partition}:lambda:{region}:{account_id}:function:{aws['dispatcher_function']}"
    expected_sched_role_arn = f"arn:{partition}:iam::{account_id}:role/{aws['scheduler_role']}"
    expected_sched_dlq_arn = f"arn:{partition}:sqs:{region}:{account_id}:{aws['scheduler_dlq']}"

    plan = compute_plan(
        snapshot,
        actual_details,
        expected_function_arn=expected_fn_arn,
        expected_scheduler_role_arn=expected_sched_role_arn,
        expected_scheduler_dlq_arn=expected_sched_dlq_arn,
    )

    deletes = [a for a in plan["actions"] if a["action"] == "DELETE"]
    if len(deletes) > BULK_DELETE_THRESHOLD and not confirm_bulk_delete:
        raise ReconcileError(
            f"refusing bulk deletion of {len(deletes)} schedules without --confirm-bulk-delete"
        )

    # 2. Ensure shared infrastructure (DLQs, roles, schedule group, SSM tokens).
    sched_dlq_arn = _ensure_sqs_queue(sqs, aws["scheduler_dlq"])
    lambda_dlq_arn = _ensure_sqs_queue(sqs, aws["lambda_dlq"])
    _ensure_schedule_group(scheduler_client, group)

    used_target_types = sorted({s["target"]["type"] for s in snapshot["schedules"]})
    ssm_synced: list[dict[str, Any]] = []
    token_map = tokens or {}
    for t_type in used_target_types:
        param_name = g["ssm_parameters"][t_type]
        if t_type in token_map and token_map[t_type]:
            ssm_synced.append(_sync_ssm_token(ssm, param_name, token_map[t_type]))
        else:
            # Verify existing SecureString exists without printing plaintext.
            meta = ssm.get_parameter(Name=param_name, WithDecryption=False)["Parameter"]
            if meta.get("Type") != "SecureString":
                raise ReconcileError(f"SSM parameter {param_name} is missing or not SecureString")
            ssm_synced.append({"parameter": param_name, "type": "SecureString", "verified_existing": True})

    lambda_role_arn = _ensure_role(
        iam,
        aws["lambda_role"],
        lambda_assume_role_policy(),
        lambda_runtime_policy(
            partition, region, account_id, aws["dispatcher_function"],
            list(g["ssm_parameters"].values()), lambda_dlq_arn,
        ),
    )
    sched_role_arn = _ensure_role(
        iam,
        aws["scheduler_role"],
        scheduler_assume_role_policy(account_id, schedule_group_arn(partition, region, account_id, group)),
        scheduler_invoke_policy(expected_fn_arn, sched_dlq_arn),
    )

    applied: list[dict[str, Any]] = []
    desired_by_aws = {s["aws_schedule_name"]: s for s in snapshot["schedules"]}

    # 3. Disable changed/removed/explicitly-disabled schedules FIRST.
    for act in plan["actions"]:
        aws_name = act["aws_schedule_name"]
        if act["action"] in ("DELETE", "UPDATE", "DISABLE") and act.get("current_state") != "DISABLED":
            cur = actual_details[aws_name]
            upd = {
                "Name": aws_name,
                "GroupName": group,
                "Description": cur.get("Description", ""),
                "ScheduleExpression": cur["ScheduleExpression"],
                "ScheduleExpressionTimezone": cur.get("ScheduleExpressionTimezone", "UTC"),
                "FlexibleTimeWindow": cur.get("FlexibleTimeWindow", {"Mode": "OFF"}),
                "State": "DISABLED",
                "Target": cur["Target"],
            }
            scheduler_client.update_schedule(**upd)
            rb = scheduler_client.get_schedule(Name=aws_name, GroupName=group)
            if rb.get("State") != "DISABLED":
                raise ReconcileError(f"failed to verify DISABLED state for {aws_name}")
            applied.append({"step": "disable-first", "aws_schedule_name": aws_name})

    # 4. Publish immutable Lambda dispatcher package + readback.
    allowlist = build_compiled_allowlist(snapshot, account_id=account_id, region=region, partition=partition)
    zip_bytes, pkg_sha256 = build_dispatcher_package(dispatcher_source, allowlist)
    lambda_rb = _ensure_lambda(
        lam,
        logs,
        fn_name=aws["dispatcher_function"],
        role_arn=lambda_role_arn,
        zip_bytes=zip_bytes,
        expected_sha256_b64=pkg_sha256,
        lambda_dlq_arn=lambda_dlq_arn,
        log_retention_days=aws["log_retention_days"],
    )

    # 5. Stage CREATE and UPDATE schedules in DISABLED state.
    for act in plan["actions"]:
        aws_name = act["aws_schedule_name"]
        if act["action"] == "CREATE":
            sched = desired_by_aws[aws_name]
            _retry_iam_propagation(
                lambda s=sched: scheduler_client.create_schedule(
                    **_schedule_kwargs(
                        s,
                        group_name=group,
                        state="DISABLED",
                        function_arn=lambda_rb["function_arn"],
                        scheduler_role_arn=sched_role_arn,
                        scheduler_dlq_arn=sched_dlq_arn,
                    )
                )
            )
            applied.append({"step": "create-disabled", "aws_schedule_name": aws_name})
        elif act["action"] == "UPDATE":
            sched = desired_by_aws[aws_name]
            scheduler_client.update_schedule(
                **_schedule_kwargs(
                    sched,
                    group_name=group,
                    state="DISABLED",
                    function_arn=lambda_rb["function_arn"],
                    scheduler_role_arn=sched_role_arn,
                    scheduler_dlq_arn=sched_dlq_arn,
                )
            )
            applied.append({"step": "update-disabled", "aws_schedule_name": aws_name})

    # 6. Prune removed owned schedules ONLY (recheck HEAD before prune).
    if deletes:
        _check_head_freshness(scheduler_sha, head_lookup, phase="prune")
        for act in deletes:
            aws_name = act["aws_schedule_name"]
            rb = scheduler_client.get_schedule(Name=aws_name, GroupName=group)
            if rb.get("State") != "DISABLED":
                raise ReconcileError(f"refusing to delete non-disabled schedule {aws_name}")
            scheduler_client.delete_schedule(Name=aws_name, GroupName=group)
            applied.append({"step": "delete-owned", "aws_schedule_name": aws_name})

    # 7. Enable desired enabled schedules (recheck HEAD before enable).
    to_enable = [
        act for act in plan["actions"]
        if act["action"] in ("CREATE", "UPDATE", "ENABLE") and act.get("desired_state") == "ENABLED"
    ]
    if to_enable:
        _check_head_freshness(scheduler_sha, head_lookup, phase="enable")
        for act in to_enable:
            aws_name = act["aws_schedule_name"]
            sched = desired_by_aws[aws_name]
            scheduler_client.update_schedule(
                **_schedule_kwargs(
                    sched,
                    group_name=group,
                    state="ENABLED",
                    function_arn=lambda_rb["function_arn"],
                    scheduler_role_arn=sched_role_arn,
                    scheduler_dlq_arn=sched_dlq_arn,
                )
            )
            applied.append({"step": "enable", "aws_schedule_name": aws_name})

    # 8. Full readback verification.
    final_state: dict[str, Any] = {}
    for sched in snapshot["schedules"]:
        aws_name = sched["aws_schedule_name"]
        rb = scheduler_client.get_schedule(Name=aws_name, GroupName=group)
        expected_state = "ENABLED" if sched["effective_enabled"] else "DISABLED"
        if rb.get("State") != expected_state:
            raise ReconcileError(f"readback state mismatch for {aws_name}: {rb.get('State')} != {expected_state}")
        if rb.get("ScheduleExpression") != sched["schedule"]["aws_expression"]:
            raise ReconcileError(f"readback expression mismatch for {aws_name}")
        if _extract_digest(rb) != sched["config_digest"]:
            raise ReconcileError(f"readback digest mismatch for {aws_name}")
        final_state[sched["name"]] = {
            "aws_schedule_name": aws_name,
            "state": rb["State"],
            "expression": rb["ScheduleExpression"],
            "timezone": rb.get("ScheduleExpressionTimezone"),
            "config_digest": _extract_digest(rb),
            "dlq_arn": (rb.get("Target") or {}).get("DeadLetterConfig", {}).get("Arn"),
        }

    return {
        "status": "reconciled",
        "scheduler_sha": scheduler_sha,
        "main_sha": main_sha,
        "run_id": run_id,
        "run_attempt": run_attempt,
        "account_id_redacted": f"***{account_id[-4:]}",
        "region": region,
        "global_state": g["state"],
        "maintenance_lock": g["maintenance_lock"],
        "snapshot_digest": snapshot["snapshot_digest"],
        "package_sha256": pkg_sha256,
        "lambda": {
            "function_name": aws["dispatcher_function"],
            "code_sha256": lambda_rb["code_sha256"],
        },
        "ssm_parameters": ssm_synced,
        "plan": plan["actions"],
        "applied_actions": applied,
        "actual_state": final_state,
        "unmanaged_schedules": plan["unmanaged_schedules"],
        "timestamp": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    }


def emergency_disable(
    root: Path,
    clients: dict[str, Any] | None,
    *,
    persist: bool = True,
) -> dict[str, Any]:
    """Disable all owned schedules and persist maintenance_lock=true + state=disabled."""
    snapshot = load_desired_snapshot(root, allow_empty=True)
    g = snapshot["global"]
    aws = g["aws"]
    disabled_aws: list[str] = []

    if clients is not None and g["state"] != "not_deployed":
        group = aws["schedule_group"]
        scheduler_client = clients["scheduler"]
        for item in list_all_schedules(scheduler_client, group):
            aws_name = item["Name"]
            if not aws_name.startswith(aws["name_prefix"]):
                continue
            detail = scheduler_client.get_schedule(Name=aws_name, GroupName=group)
            if MANAGED_DESCRIPTION_MARKER not in detail.get("Description", ""):
                continue
            if detail.get("State") != "DISABLED":
                scheduler_client.update_schedule(
                    Name=aws_name,
                    GroupName=group,
                    Description=detail.get("Description", ""),
                    ScheduleExpression=detail["ScheduleExpression"],
                    ScheduleExpressionTimezone=detail.get("ScheduleExpressionTimezone", "UTC"),
                    FlexibleTimeWindow=detail.get("FlexibleTimeWindow", {"Mode": "OFF"}),
                    State="DISABLED",
                    Target=detail["Target"],
                )
            disabled_aws.append(aws_name)

    persisted = False
    if persist:
        cfg_path = root / "config" / "scheduler.yaml"
        cfg = dict(g)
        if cfg["state"] == "enabled":
            cfg["state"] = "disabled"
        cfg["maintenance_lock"] = True
        cfg["revision"] = int(cfg["revision"]) + 1
        cfg_path.write_text(yaml.safe_dump(cfg, sort_keys=False), encoding="utf-8")
        persisted = True

    return {
        "status": "emergency_disabled",
        "disabled_schedules": sorted(disabled_aws),
        "persisted_maintenance_lock": persisted,
    }


def guarded_destroy(
    snapshot: dict[str, Any],
    clients: dict[str, Any],
    *,
    confirm_destroy: bool,
) -> dict[str, Any]:
    """Delete owned schedules, Lambda, and runtime roles only after all schedules are DISABLED."""
    if not confirm_destroy:
        raise ReconcileError("refusing destroy without --confirm-destroy")
    g = snapshot["global"]
    aws = g["aws"]
    group = aws["schedule_group"]
    scheduler_client = clients["scheduler"]
    lam = clients["lambda"]
    iam = clients["iam"]

    summaries = list_all_schedules(scheduler_client, group)
    owned_names: list[str] = []
    for item in summaries:
        aws_name = item["Name"]
        detail = scheduler_client.get_schedule(Name=aws_name, GroupName=group)
        if MANAGED_DESCRIPTION_MARKER not in detail.get("Description", ""):
            continue
        if detail.get("State") != "DISABLED":
            raise ReconcileError(
                f"refusing destroy: schedule {aws_name!r} is {detail.get('State')}; disable all schedules first"
            )
        owned_names.append(aws_name)

    for aws_name in owned_names:
        scheduler_client.delete_schedule(Name=aws_name, GroupName=group)

    try:
        existing = lam.get_function(FunctionName=aws["dispatcher_function"])
        if (existing.get("Tags") or {}).get(MANAGED_TAG["Key"]) == MANAGED_TAG["Value"]:
            lam.delete_function(FunctionName=aws["dispatcher_function"])
    except Exception as exc:
        if _aws_error_code(exc) != "ResourceNotFoundException":
            raise

    for role_name in (aws["scheduler_role"], aws["lambda_role"]):
        try:
            iam.get_role(RoleName=role_name)
            tags = iam.list_role_tags(RoleName=role_name).get("Tags", [])
            if MANAGED_TAG in tags:
                iam.delete_role_policy(RoleName=role_name, PolicyName="nession-scheduler-scoped")
                iam.delete_role(RoleName=role_name)
        except Exception as exc:
            if _aws_error_code(exc) not in ("NoSuchEntity", "NoSuchEntityException"):
                raise

    return {
        "status": "destroyed",
        "deleted_schedules": sorted(owned_names),
        "retained": ["ssm_parameters", "cloudwatch_logs", "dlq_queues"],
    }


def _boto3_clients(region: str, profile: str | None = None) -> dict[str, Any]:
    import boto3

    kw: dict[str, Any] = {"region_name": region}
    if profile:
        kw["profile_name"] = profile
    session = boto3.Session(**kw)
    return {
        "sts": session.client("sts"),
        "iam": session.client("iam"),
        "lambda": session.client("lambda"),
        "scheduler": session.client("scheduler"),
        "sqs": session.client("sqs"),
        "ssm": session.client("ssm"),
        "logs": session.client("logs"),
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["plan", "reconcile", "emergency-disable", "destroy"])
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--main-workflows", type=Path)
    parser.add_argument("--scheduler-sha", default=os.environ.get("GITHUB_SHA"))
    parser.add_argument("--main-sha")
    parser.add_argument("--profile")
    parser.add_argument("--allow-empty", action="store_true")
    parser.add_argument("--confirm-bulk-delete", action="store_true")
    parser.add_argument("--confirm-destroy", action="store_true")
    parser.add_argument("--persist", action="store_true")
    args = parser.parse_args(argv)

    try:
        snapshot = load_desired_snapshot(args.root, allow_empty=args.allow_empty)
        if args.main_workflows is not None:
            validate_targets_against_main(snapshot, args.main_workflows)
        g = snapshot["global"]

        if args.command == "plan":
            if g["state"] == "not_deployed":
                out = {
                    "status": "plan_offline",
                    "global_state": "not_deployed",
                    "snapshot_digest": snapshot["snapshot_digest"],
                    "schedules": [s["name"] for s in snapshot["schedules"]],
                    "dry_run": True,
                }
            else:
                clients = _boto3_clients(g["aws"]["region"], args.profile)
                ident = clients["sts"].get_caller_identity()
                acct, part = ident["Account"], ident["Arn"].split(":")[1]
                group = g["aws"]["schedule_group"]
                details = {
                    i["Name"]: clients["scheduler"].get_schedule(Name=i["Name"], GroupName=group)
                    for i in list_all_schedules(clients["scheduler"], group)
                }
                out = compute_plan(
                    snapshot,
                    details,
                    expected_function_arn=f"arn:{part}:lambda:{g['aws']['region']}:{acct}:function:{g['aws']['dispatcher_function']}",
                    expected_scheduler_role_arn=f"arn:{part}:iam::{acct}:role/{g['aws']['scheduler_role']}",
                    expected_scheduler_dlq_arn=f"arn:{part}:sqs:{g['aws']['region']}:{acct}:{g['aws']['scheduler_dlq']}",
                )
                out["dry_run"] = True
        elif args.command == "reconcile":
            if g["state"] == "not_deployed":
                out = reconcile(
                    snapshot,
                    {},
                    dispatcher_source=b"",
                    scheduler_sha=args.scheduler_sha,
                    main_sha=args.main_sha,
                )
            else:
                clients = _boto3_clients(g["aws"]["region"], args.profile)
                dispatcher_src = (args.root / "aws" / "dispatcher.py").read_bytes()
                tokens = {
                    "workflow_dispatch": os.environ.get("NESSION_GITHUB_WORKFLOW_DISPATCH_TOKEN", ""),
                    "repository_dispatch": os.environ.get("NESSION_GITHUB_REPOSITORY_DISPATCH_TOKEN", ""),
                }
                out = reconcile(
                    snapshot,
                    clients,
                    dispatcher_source=dispatcher_src,
                    scheduler_sha=args.scheduler_sha,
                    main_sha=args.main_sha,
                    tokens=tokens,
                    confirm_bulk_delete=args.confirm_bulk_delete,
                    run_id=os.environ.get("GITHUB_RUN_ID"),
                    run_attempt=os.environ.get("GITHUB_RUN_ATTEMPT"),
                )
        elif args.command == "emergency-disable":
            clients = None if g["state"] == "not_deployed" else _boto3_clients(g["aws"]["region"], args.profile)
            out = emergency_disable(args.root, clients, persist=args.persist)
        else:
            if g["state"] == "not_deployed":
                raise ReconcileError("cannot destroy while global state is not_deployed")
            clients = _boto3_clients(g["aws"]["region"], args.profile)
            out = guarded_destroy(snapshot, clients, confirm_destroy=args.confirm_destroy)
    except (ValidationError, ReconcileError) as exc:
        print(f"RECONCILE ERROR: {exc}", file=sys.stderr)
        return 1

    print(json.dumps(out, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
