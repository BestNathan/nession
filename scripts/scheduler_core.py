"""Core configuration, strict YAML, cron compilation, and target validation.

Single owner for:
- Strict safe YAML parsing (rejects duplicate keys, multi-doc, unsafe tags,
  anchors/aliases, symlinks, unexpected files, and oversized inputs).
- Global infrastructure config (`config/scheduler.yaml`) validation.
- Independent schedule discovery (`schedules/*.yaml`, no central task list).
- Lossless 5-field UTC cron -> AWS EventBridge 6-field cron compilation and
  exact UTC slot matching.
- Read-only target validation against checked-out `main` `.github/workflows/`.
- Deterministic canonical JSON and SHA-256 digests.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import yaml

ROOT = Path(__file__).resolve().parents[1]
MAX_YAML_BYTES = 64 * 1024
NAME_RE = re.compile(r"^[a-z][a-z0-9-]{1,46}$")
WORKFLOW_FILE_RE = re.compile(r"^[a-z0-9][a-z0-9._-]*\.yml$")
EVENT_TYPE_RE = re.compile(r"^nession-[a-z0-9][a-z0-9-]{1,80}$")
SSM_PARAM_RE = re.compile(r"^/nession/scheduler/[a-z0-9][a-z0-9._/-]{1,120}$")
ACCOUNT_ID_RE = re.compile(r"^\d{12}$")
REGION_RE = re.compile(r"^[a-z]{2}-[a-z]+-\d$")
SECRET_VALUE_RE = re.compile(
    r"(?:ghp_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|"
    r"ASIA[0-9A-Z]{16}|-----BEGIN [A-Z ]+PRIVATE KEY-----|"
    r"Bearer\s+[A-Za-z0-9._-]{16,})",
    re.IGNORECASE,
)
UNSAFE_INPUT_KEY_RE = re.compile(
    r"(?:secret|token|password|key|credential|url|endpoint|command|cmd|script|ref|branch|repo)",
    re.IGNORECASE,
)
UNSAFE_INPUT_VAL_RE = re.compile(r"(?:https?://|[;&|`$]|\$\()")

ALLOWED_GLOBAL_KEYS = frozenset({
    "version",
    "repository",
    "default_ref",
    "state",
    "revision",
    "maintenance_lock",
    "environment",
    "aws",
    "delivery_defaults",
    "ssm_parameters",
})
ALLOWED_AWS_KEYS = frozenset({
    "account_id",
    "region",
    "schedule_group",
    "name_prefix",
    "dispatcher_function",
    "lambda_role",
    "scheduler_role",
    "scheduler_dlq",
    "lambda_dlq",
    "log_retention_days",
})
ALLOWED_DELIVERY_DEFAULT_KEYS = frozenset({
    "max_event_age_seconds",
    "max_retry_attempts",
    "max_clock_skew_seconds",
})
ALLOWED_SSM_KEYS = frozenset({"workflow_dispatch", "repository_dispatch"})

ALLOWED_SCHEDULE_KEYS = frozenset({
    "version",
    "name",
    "description",
    "enabled",
    "schedule",
    "target",
    "delivery",
})
ALLOWED_SCHEDULE_TIME_KEYS = frozenset({"cron", "timezone"})
ALLOWED_DELIVERY_KEYS = frozenset({"max_event_age_seconds", "max_retry_attempts"})
ALLOWED_WD_TARGET_KEYS = frozenset({"type", "workflow", "ref", "inputs"})
ALLOWED_RD_TARGET_KEYS = frozenset({"type", "workflow", "event_type"})

MONTH_NAMES = {
    "JAN": 1, "FEB": 2, "MAR": 3, "APR": 4, "MAY": 5, "JUN": 6,
    "JUL": 7, "AUG": 8, "SEP": 9, "OCT": 10, "NOV": 11, "DEC": 12,
}
DOW_NAMES = {
    "SUN": 0, "MON": 1, "TUE": 2, "WED": 3, "THU": 4, "FRI": 5, "SAT": 6,
}
DOW_NUM_TO_AWS = {
    0: "SUN", 7: "SUN",
    1: "MON", 2: "TUE", 3: "WED", 4: "THU", 5: "FRI", 6: "SAT",
}
ALLOWED_YAML_TAGS = frozenset({
    "tag:yaml.org,2002:map",
    "tag:yaml.org,2002:seq",
    "tag:yaml.org,2002:str",
    "tag:yaml.org,2002:int",
    "tag:yaml.org,2002:bool",
    "tag:yaml.org,2002:null",
})


class ValidationError(ValueError):
    """Raised when scheduler configuration, cron, or target contract is invalid."""


class _StrictSafeLoader(yaml.SafeLoader):
    """SafeLoader that rejects duplicate keys, unsafe tags, and anchors/aliases."""


def _check_node_strict(node: yaml.Node) -> None:
    if getattr(node, "anchor", None):
        raise ValidationError("YAML anchors/aliases are not allowed")
    if node.tag not in ALLOWED_YAML_TAGS:
        raise ValidationError(f"unsupported or unsafe YAML tag: {node.tag}")
    if isinstance(node, yaml.MappingNode):
        seen: set[Any] = set()
        for key_node, val_node in node.value:
            _check_node_strict(key_node)
            _check_node_strict(val_node)
            if not isinstance(key_node, yaml.ScalarNode):
                raise ValidationError("non-scalar YAML mapping key is not allowed")
            if key_node.value in seen:
                raise ValidationError(f"duplicate YAML key: {key_node.value!r}")
            seen.add(key_node.value)
    elif isinstance(node, yaml.SequenceNode):
        for item in node.value:
            _check_node_strict(item)


def load_strict_yaml_text(text: str, *, source: str = "<string>") -> Any:
    raw_bytes = text.encode("utf-8")
    if len(raw_bytes) > MAX_YAML_BYTES:
        raise ValidationError(f"{source}: exceeds maximum size ({MAX_YAML_BYTES} bytes)")
    # Reject raw YAML alias/anchor tokens early as defense-in-depth.
    try:
        tokens = list(yaml.scan(text, Loader=_StrictSafeLoader))
    except yaml.YAMLError as exc:
        raise ValidationError(f"{source}: invalid YAML syntax: {exc}") from None
    for tok in tokens:
        if isinstance(tok, (yaml.AnchorToken, yaml.AliasToken)):
            raise ValidationError(f"{source}: YAML anchors/aliases are forbidden")
    try:
        nodes = list(yaml.compose_all(text, Loader=_StrictSafeLoader))
    except yaml.YAMLError as exc:
        raise ValidationError(f"{source}: invalid YAML: {exc}") from None
    if len(nodes) != 1 or nodes[0] is None:
        raise ValidationError(f"{source}: expected exactly one YAML document, got {len(nodes)}")
    _check_node_strict(nodes[0])
    loader = _StrictSafeLoader(text)
    try:
        return loader.construct_document(nodes[0])
    finally:
        loader.dispose()


def load_strict_yaml_file(path: Path) -> Any:
    if path.is_symlink() or not path.is_file():
        raise ValidationError(f"{path}: must be a regular file (symlinks disallowed)")
    size = path.stat().st_size
    if size > MAX_YAML_BYTES:
        raise ValidationError(f"{path}: file size {size} exceeds {MAX_YAML_BYTES} bytes")
    return load_strict_yaml_text(path.read_text(encoding="utf-8"), source=str(path))


def _scan_for_secrets(obj: Any, *, path: str) -> None:
    if isinstance(obj, str):
        if SECRET_VALUE_RE.search(obj):
            raise ValidationError(f"{path}: value matches secret/credential pattern")
    elif isinstance(obj, dict):
        for k, v in obj.items():
            _scan_for_secrets(k, path=f"{path}.{k}")
            _scan_for_secrets(v, path=f"{path}.{k}")
    elif isinstance(obj, list):
        for idx, item in enumerate(obj):
            _scan_for_secrets(item, path=f"{path}[{idx}]")


def canonical_json(obj: Any) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=True)


def sha256_canonical(obj: Any) -> str:
    return hashlib.sha256(canonical_json(obj).encode("utf-8")).hexdigest()


def _parse_atom(token: str, min_v: int, max_v: int, names: dict[str, int] | None, allow_seven_sun: bool) -> int:
    up = token.upper()
    if names and up in names:
        return names[up]
    if not re.fullmatch(r"\d+", token):
        raise ValidationError(f"invalid cron atom: {token!r}")
    val = int(token)
    if allow_seven_sun and val == 7:
        return 7
    if not (min_v <= val <= max_v):
        raise ValidationError(f"cron value {val} out of range [{min_v}, {max_v}]")
    return val


def _parse_cron_field(
    field: str,
    min_v: int,
    max_v: int,
    *,
    names: dict[str, int] | None = None,
    is_dow: bool = False,
) -> tuple[set[int], str]:
    """Parse one Unix cron field into (matched_int_set, aws_compiled_field)."""
    if not field or any(c.isspace() for c in field):
        raise ValidationError(f"empty or whitespace cron field: {field!r}")
    if any(ch in field for ch in ("?", "L", "W", "#")):
        raise ValidationError(f"unsupported extended cron syntax in source field: {field!r}")

    if field == "*":
        full = set(range(min_v, max_v + 1))
        return full, "*"

    matched: set[int] = set()
    aws_parts: list[str] = []

    for part in field.split(","):
        if not part:
            raise ValidationError(f"empty list item in cron field: {field!r}")
        if "/" in part:
            pieces = part.split("/")
            if len(pieces) != 2 or not re.fullmatch(r"\d+", pieces[1]):
                raise ValidationError(f"invalid cron step: {part!r}")
            base, step_str = pieces[0], pieces[1]
            step = int(step_str)
            if step <= 0 or step > (max_v - min_v + 1):
                raise ValidationError(f"cron step out of bounds: {part!r}")
            if is_dow:
                raise ValidationError(f"stepped day-of-week is not supported in v1 lossless subset: {part!r}")
            if base == "*":
                start, end = min_v, max_v
                aws_parts.append(f"{min_v}/{step}")
            elif "-" in base:
                lo_s, hi_s = base.split("-", 1)
                start = _parse_atom(lo_s, min_v, max_v, names, False)
                end = _parse_atom(hi_s, min_v, max_v, names, False)
                if start > end:
                    raise ValidationError(f"descending cron range not supported: {part!r}")
                aws_parts.append(f"{start}-{end}/{step}")
            else:
                start = _parse_atom(base, min_v, max_v, names, False)
                end = max_v
                aws_parts.append(f"{start}/{step}")
            for v in range(start, end + 1, step):
                matched.add(v)
        elif "-" in part:
            pieces = part.split("-")
            if len(pieces) != 2:
                raise ValidationError(f"invalid cron range: {part!r}")
            lo = _parse_atom(pieces[0], min_v, max_v, names, is_dow)
            hi = _parse_atom(pieces[1], min_v, max_v, names, is_dow)
            if is_dow:
                lo_norm = 0 if lo == 7 else lo
                hi_norm = 7 if hi == 0 else hi
                if lo == 7 and hi != 7:
                    raise ValidationError(f"invalid weekday range: {part!r}")
                if lo_norm > hi_norm:
                    raise ValidationError(f"wrap-around weekday range not supported: {part!r}")
                for v in range(lo_norm, hi_norm + 1):
                    matched.add(0 if v == 7 else v)
                aws_parts.append(f"{DOW_NUM_TO_AWS[lo]}-{DOW_NUM_TO_AWS[hi]}")
            else:
                if lo > hi:
                    raise ValidationError(f"descending cron range not supported: {part!r}")
                for v in range(lo, hi + 1):
                    matched.add(v)
                aws_parts.append(f"{lo}-{hi}")
        else:
            val = _parse_atom(part, min_v, max_v, names, is_dow)
            if is_dow:
                matched.add(0 if val == 7 else val)
                aws_parts.append(DOW_NUM_TO_AWS[val])
            else:
                matched.add(val)
                aws_parts.append(str(val))

    if not matched:
        raise ValidationError(f"cron field matches no values: {field!r}")
    return matched, ",".join(aws_parts)


@dataclass(frozen=True)
class CompiledCron:
    source_cron: str
    aws_expression: str
    minutes: frozenset[int]
    hours: frozenset[int]
    days_of_month: frozenset[int] | None
    months: frozenset[int]
    days_of_week: frozenset[int] | None  # Unix 0=Sunday..6=Saturday

    def matches_utc(self, dt: datetime) -> bool:
        if dt.tzinfo is None:
            raise ValidationError("datetime must be timezone-aware")
        utc = dt.astimezone(timezone.utc)
        if utc.second != 0 or utc.microsecond != 0:
            return False
        if utc.minute not in self.minutes:
            return False
        if utc.hour not in self.hours:
            return False
        if utc.month not in self.months:
            return False
        if self.days_of_month is not None and utc.day not in self.days_of_month:
            return False
        if self.days_of_week is not None:
            # Python weekday(): Monday=0..Sunday=6 -> Unix Sunday=0..Saturday=6
            unix_dow = (utc.weekday() + 1) % 7
            if unix_dow not in self.days_of_week:
                return False
        return True


def compile_utc_cron_to_aws(expr: str) -> CompiledCron:
    """Losslessly compile a validated 5-field UTC cron to AWS 6-field cron."""
    if not isinstance(expr, str):
        raise ValidationError("cron must be a string")
    parts = expr.strip().split()
    if len(parts) != 5:
        raise ValidationError(f"expected 5-field UTC cron expression, got {len(parts)} fields: {expr!r}")
    min_f, hr_f, dom_f, mon_f, dow_f = parts
    if dom_f != "*" and dow_f != "*":
        raise ValidationError(
            f"simultaneous restricted day-of-month ({dom_f}) and day-of-week ({dow_f}) "
            "cannot be losslessly represented in a single AWS EventBridge cron"
        )
    minutes, aws_min = _parse_cron_field(min_f, 0, 59)
    hours, aws_hr = _parse_cron_field(hr_f, 0, 23)
    months, aws_mon = _parse_cron_field(mon_f, 1, 12, names=MONTH_NAMES)

    if dom_f == "*" and dow_f == "*":
        aws_dom, aws_dow = "*", "?"
        dom_set, dow_set = None, None
    elif dom_f != "*":
        dom_vals, aws_dom = _parse_cron_field(dom_f, 1, 31)
        aws_dow = "?"
        dom_set, dow_set = frozenset(dom_vals), None
    else:
        dow_vals, aws_dow = _parse_cron_field(dow_f, 0, 6, names=DOW_NAMES, is_dow=True)
        aws_dom = "?"
        dom_set, dow_set = None, frozenset(dow_vals)

    aws_expr = f"cron({aws_min} {aws_hr} {aws_dom} {aws_mon} {aws_dow} *)"
    return CompiledCron(
        source_cron=expr.strip(),
        aws_expression=aws_expr,
        minutes=frozenset(minutes),
        hours=frozenset(hours),
        days_of_month=dom_set,
        months=frozenset(months),
        days_of_week=dow_set,
    )


def validate_global_config(raw: Any) -> dict[str, Any]:
    if not isinstance(raw, dict):
        raise ValidationError("config/scheduler.yaml must be a YAML mapping")
    unknown = set(raw) - ALLOWED_GLOBAL_KEYS
    missing = ALLOWED_GLOBAL_KEYS - set(raw)
    if unknown:
        raise ValidationError(f"config/scheduler.yaml has unknown fields: {sorted(unknown)}")
    if missing:
        raise ValidationError(f"config/scheduler.yaml missing required fields: {sorted(missing)}")
    _scan_for_secrets(raw, path="config/scheduler.yaml")

    if type(raw["version"]) is not int or raw["version"] != 1:
        raise ValidationError("config/scheduler.yaml: version must be integer 1")
    if raw["repository"] != "BestNathan/nession":
        raise ValidationError("config/scheduler.yaml: repository must be pinned to BestNathan/nession")
    if raw["default_ref"] != "main":
        raise ValidationError("config/scheduler.yaml: default_ref must be main")
    if raw["state"] not in ("not_deployed", "disabled", "enabled"):
        raise ValidationError(f"config/scheduler.yaml: invalid state {raw['state']!r}")
    if type(raw["revision"]) is not int or raw["revision"] < 0:
        raise ValidationError("config/scheduler.yaml: revision must be a non-negative integer")
    if raw["state"] != "not_deployed" and raw["revision"] == 0:
        raise ValidationError("config/scheduler.yaml: active state requires positive revision")
    if type(raw["maintenance_lock"]) is not bool:
        raise ValidationError("config/scheduler.yaml: maintenance_lock must be boolean")
    if not isinstance(raw["environment"], str) or not re.fullmatch(r"[a-z0-9][a-z0-9-]{1,40}", raw["environment"]):
        raise ValidationError("config/scheduler.yaml: invalid GitHub environment name")

    aws = raw["aws"]
    if not isinstance(aws, dict) or set(aws) != ALLOWED_AWS_KEYS:
        raise ValidationError("config/scheduler.yaml: aws block keys mismatch")
    acct, region = aws["account_id"], aws["region"]
    if not isinstance(acct, str) or not isinstance(region, str):
        raise ValidationError("config/scheduler.yaml: aws.account_id and aws.region must be strings")
    if raw["state"] != "not_deployed":
        if not ACCOUNT_ID_RE.fullmatch(acct):
            raise ValidationError("config/scheduler.yaml: active state requires confirmed 12-digit aws.account_id")
        if not REGION_RE.fullmatch(region):
            raise ValidationError("config/scheduler.yaml: active state requires confirmed aws.region")
    else:
        if acct and not ACCOUNT_ID_RE.fullmatch(acct):
            raise ValidationError("config/scheduler.yaml: invalid aws.account_id format")
        if region and not REGION_RE.fullmatch(region):
            raise ValidationError("config/scheduler.yaml: invalid aws.region format")
    if not re.fullmatch(r"[a-z][a-z0-9-]{2,40}", aws["schedule_group"]):
        raise ValidationError("config/scheduler.yaml: invalid aws.schedule_group")
    if not re.fullmatch(r"[a-z][a-z0-9-]{1,15}-", aws["name_prefix"]):
        raise ValidationError("config/scheduler.yaml: aws.name_prefix must end with '-' and be <=16 chars")
    for k in ("dispatcher_function", "lambda_role", "scheduler_role", "scheduler_dlq", "lambda_dlq"):
        if not isinstance(aws[k], str) or not re.fullmatch(r"[a-z][a-z0-9-]{2,60}", aws[k]):
            raise ValidationError(f"config/scheduler.yaml: invalid aws.{k}")
    if type(aws["log_retention_days"]) is not int or aws["log_retention_days"] not in (
        1, 3, 5, 7, 14, 30, 60, 90, 120, 150, 180, 365
    ):
        raise ValidationError("config/scheduler.yaml: invalid aws.log_retention_days")

    dd = raw["delivery_defaults"]
    if not isinstance(dd, dict) or set(dd) != ALLOWED_DELIVERY_DEFAULT_KEYS:
        raise ValidationError("config/scheduler.yaml: delivery_defaults keys mismatch")
    if type(dd["max_event_age_seconds"]) is not int or not (60 <= dd["max_event_age_seconds"] <= 3600):
        raise ValidationError("config/scheduler.yaml: invalid delivery_defaults.max_event_age_seconds")
    if type(dd["max_retry_attempts"]) is not int or not (0 <= dd["max_retry_attempts"] <= 5):
        raise ValidationError("config/scheduler.yaml: invalid delivery_defaults.max_retry_attempts")
    if type(dd["max_clock_skew_seconds"]) is not int or not (0 <= dd["max_clock_skew_seconds"] <= 300):
        raise ValidationError("config/scheduler.yaml: invalid delivery_defaults.max_clock_skew_seconds")

    ssm = raw["ssm_parameters"]
    if not isinstance(ssm, dict) or set(ssm) != ALLOWED_SSM_KEYS:
        raise ValidationError("config/scheduler.yaml: ssm_parameters keys mismatch")
    for k in ALLOWED_SSM_KEYS:
        if not isinstance(ssm[k], str) or not SSM_PARAM_RE.fullmatch(ssm[k]):
            raise ValidationError(f"config/scheduler.yaml: invalid ssm_parameters.{k}")
    if ssm["workflow_dispatch"] == ssm["repository_dispatch"]:
        raise ValidationError("config/scheduler.yaml: workflow_dispatch and repository_dispatch must use distinct SSM parameters")

    return raw


def validate_schedule_file(path: Path, global_config: dict[str, Any]) -> dict[str, Any]:
    raw = load_strict_yaml_file(path)
    if not isinstance(raw, dict):
        raise ValidationError(f"{path.name}: schedule must be a YAML mapping")
    unknown = set(raw) - ALLOWED_SCHEDULE_KEYS
    if unknown:
        raise ValidationError(f"{path.name}: unknown fields {sorted(unknown)}")
    for req in ("version", "name", "description", "enabled", "schedule", "target"):
        if req not in raw:
            raise ValidationError(f"{path.name}: missing required field {req!r}")
    _scan_for_secrets(raw, path=path.name)

    if type(raw["version"]) is not int or raw["version"] != 1:
        raise ValidationError(f"{path.name}: version must be integer 1")
    name = raw["name"]
    if not isinstance(name, str) or not NAME_RE.fullmatch(name):
        raise ValidationError(f"{path.name}: invalid task name {name!r}")
    if path.stem != name:
        raise ValidationError(f"{path.name}: file basename {path.stem!r} must equal name {name!r}")
    aws_name = global_config["aws"]["name_prefix"] + name
    if len(aws_name) > 64:
        raise ValidationError(f"{path.name}: AWS schedule name {aws_name!r} exceeds 64-char limit")

    desc = raw["description"]
    if not isinstance(desc, str) or not (1 <= len(desc.strip()) <= 256):
        raise ValidationError(f"{path.name}: description must be 1..256 chars")
    if type(raw["enabled"]) is not bool:
        raise ValidationError(f"{path.name}: enabled must be boolean")

    sched = raw["schedule"]
    if not isinstance(sched, dict) or set(sched) != ALLOWED_SCHEDULE_TIME_KEYS:
        raise ValidationError(f"{path.name}: schedule must have exactly cron and timezone")
    if sched["timezone"] != "UTC":
        raise ValidationError(f"{path.name}: only UTC timezone is supported in v1")
    compiled = compile_utc_cron_to_aws(sched["cron"])

    target = raw["target"]
    if not isinstance(target, dict) or "type" not in target:
        raise ValidationError(f"{path.name}: target must be a mapping with type")
    t_type = target["type"]
    if t_type == "workflow_dispatch":
        unknown_t = set(target) - ALLOWED_WD_TARGET_KEYS
        if unknown_t:
            raise ValidationError(f"{path.name}: unknown workflow_dispatch target fields {sorted(unknown_t)}")
        if target.get("ref") != "main":
            raise ValidationError(f"{path.name}: workflow_dispatch target.ref must be 'main'")
        wf = target.get("workflow")
        if not isinstance(wf, str) or not WORKFLOW_FILE_RE.fullmatch(wf):
            raise ValidationError(f"{path.name}: invalid workflow filename {wf!r}")
        inputs = target.get("inputs", {})
        if not isinstance(inputs, dict) or len(inputs) > 10:
            raise ValidationError(f"{path.name}: target.inputs must be a mapping of <= 10 entries")
        clean_inputs: dict[str, str] = {}
        for k, v in inputs.items():
            if not isinstance(k, str) or not re.fullmatch(r"[a-z][a-z0-9_-]{0,40}", k):
                raise ValidationError(f"{path.name}: invalid input key {k!r}")
            if UNSAFE_INPUT_KEY_RE.search(k):
                raise ValidationError(f"{path.name}: disallowed input key {k!r}")
            if not isinstance(v, str) or len(v) > 256 or UNSAFE_INPUT_VAL_RE.search(v):
                raise ValidationError(f"{path.name}: invalid or unsafe input value for {k!r}")
            clean_inputs[k] = v
        normalized_target = {
            "type": "workflow_dispatch",
            "workflow": wf,
            "ref": "main",
            "inputs": dict(sorted(clean_inputs.items())),
        }
    elif t_type == "repository_dispatch":
        if set(target) != ALLOWED_RD_TARGET_KEYS:
            raise ValidationError(f"{path.name}: repository_dispatch target must have type, workflow, event_type")
        wf = target.get("workflow")
        if not isinstance(wf, str) or not WORKFLOW_FILE_RE.fullmatch(wf):
            raise ValidationError(f"{path.name}: invalid workflow filename {wf!r}")
        et = target.get("event_type")
        if not isinstance(et, str) or not EVENT_TYPE_RE.fullmatch(et):
            raise ValidationError(f"{path.name}: invalid repository_dispatch event_type {et!r}")
        normalized_target = {
            "type": "repository_dispatch",
            "workflow": wf,
            "event_type": et,
        }
    else:
        raise ValidationError(f"{path.name}: unsupported target.type {t_type!r}")

    defaults = global_config["delivery_defaults"]
    delivery_raw = raw.get("delivery", {})
    if not isinstance(delivery_raw, dict):
        raise ValidationError(f"{path.name}: delivery must be a mapping")
    unknown_d = set(delivery_raw) - ALLOWED_DELIVERY_KEYS
    if unknown_d:
        raise ValidationError(f"{path.name}: unknown delivery fields {sorted(unknown_d)}")
    max_age = delivery_raw.get("max_event_age_seconds", defaults["max_event_age_seconds"])
    max_retry = delivery_raw.get("max_retry_attempts", defaults["max_retry_attempts"])
    if type(max_age) is not int or not (60 <= max_age <= 3600):
        raise ValidationError(f"{path.name}: invalid max_event_age_seconds")
    if type(max_retry) is not int or not (0 <= max_retry <= 5):
        raise ValidationError(f"{path.name}: invalid max_retry_attempts")

    canonical_record = {
        "version": 1,
        "name": name,
        "aws_schedule_name": aws_name,
        "description": desc.strip(),
        "enabled": raw["enabled"],
        "schedule": {
            "cron": compiled.source_cron,
            "aws_expression": compiled.aws_expression,
            "timezone": "UTC",
        },
        "target": normalized_target,
        "delivery": {
            "max_event_age_seconds": max_age,
            "max_retry_attempts": max_retry,
            "max_clock_skew_seconds": defaults["max_clock_skew_seconds"],
        },
    }
    canonical_record["config_digest"] = sha256_canonical(canonical_record)
    return canonical_record


def load_desired_snapshot(
    root: Path = ROOT,
    *,
    allow_empty: bool = False,
) -> dict[str, Any]:
    """Load and validate global config and all independent schedules/*.yaml."""
    global_path = root / "config" / "scheduler.yaml"
    if not global_path.exists():
        raise ValidationError("missing config/scheduler.yaml")
    global_cfg = validate_global_config(load_strict_yaml_file(global_path))

    # Reject any central task list file.
    for forbidden in (
        root / "schedules.json",
        root / "config" / "schedules.json",
        root / "config" / "schedules.yaml",
        root / "schedules" / "index.yaml",
        root / "schedules" / "index.json",
        root / "schedules" / "schedules.json",
    ):
        if forbidden.exists():
            raise ValidationError(f"central task list is forbidden: {forbidden.relative_to(root)}")

    sched_dir = root / "schedules"
    if not sched_dir.exists() or sched_dir.is_symlink() or not sched_dir.is_dir():
        raise ValidationError("schedules/ directory must exist as a regular directory")

    entries = sorted(sched_dir.iterdir(), key=lambda p: p.name)
    schedules: list[dict[str, Any]] = []
    seen_names: set[str] = set()
    for entry in entries:
        if entry.name.startswith("."):
            raise ValidationError(f"hidden file not allowed in schedules/: {entry.name}")
        if entry.is_symlink() or not entry.is_file():
            raise ValidationError(f"unexpected non-regular entry in schedules/: {entry.name}")
        if entry.suffix != ".yaml":
            raise ValidationError(f"unexpected file extension in schedules/ (only .yaml allowed): {entry.name}")
        rec = validate_schedule_file(entry, global_cfg)
        if rec["name"] in seen_names:
            raise ValidationError(f"duplicate schedule name: {rec['name']}")
        seen_names.add(rec["name"])
        schedules.append(rec)

    if not schedules and not allow_empty:
        raise ValidationError("schedules/ is empty; fail-closed unless empty desired state is explicitly approved")

    schedules.sort(key=lambda s: s["name"])
    effective_global_enabled = (
        global_cfg["state"] == "enabled" and not global_cfg["maintenance_lock"]
    )
    for rec in schedules:
        rec["effective_enabled"] = bool(effective_global_enabled and rec["enabled"])

    snapshot = {
        "version": 1,
        "global": global_cfg,
        "schedules": schedules,
    }
    snapshot["snapshot_digest"] = sha256_canonical({
        "global": global_cfg,
        "schedules": [s["config_digest"] for s in schedules],
    })
    return snapshot


def _load_github_workflow(path: Path) -> dict[str, Any]:
    """Load a GitHub Actions workflow YAML (handling YAML 1.1 `on` -> True)."""
    if path.is_symlink() or not path.is_file():
        raise ValidationError(f"workflow {path.name} is missing or not a regular file")
    data = yaml.safe_load(path.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise ValidationError(f"workflow {path.name} is not a YAML mapping")
    # PyYAML 1.1 parses bare `on:` as boolean True.
    triggers = data.get("on") if "on" in data else data.get(True)
    return {"name": data.get("name"), "triggers": triggers, "raw": data}


def _extract_repository_dispatch_types(triggers: Any) -> list[str]:
    if not isinstance(triggers, dict):
        return []
    rd = triggers.get("repository_dispatch")
    if not isinstance(rd, dict):
        return []
    types = rd.get("types")
    if isinstance(types, list):
        return [str(t) for t in types]
    if isinstance(types, str):
        return [types]
    return []


def validate_targets_against_main(
    snapshot: dict[str, Any],
    main_workflows_dir: Path,
) -> list[dict[str, Any]]:
    """Validate every schedule target against live `main` `.github/workflows/`."""
    if not main_workflows_dir.is_dir():
        raise ValidationError(f"main workflows directory not found: {main_workflows_dir}")

    # Index all workflows on main to verify repository_dispatch fanout safety.
    all_workflows: dict[str, dict[str, Any]] = {}
    rd_listeners: dict[str, list[str]] = {}
    for wf_path in sorted(main_workflows_dir.glob("*.yml")):
        parsed = _load_github_workflow(wf_path)
        all_workflows[wf_path.name] = parsed
        for et in _extract_repository_dispatch_types(parsed["triggers"]):
            rd_listeners.setdefault(et, []).append(wf_path.name)

    verified: list[dict[str, Any]] = []
    for sched in snapshot["schedules"]:
        target = sched["target"]
        wf_name = target["workflow"]
        if wf_name not in all_workflows:
            raise ValidationError(
                f"schedule {sched['name']}: target workflow {wf_name!r} does not exist on main"
            )
        wf = all_workflows[wf_name]
        triggers = wf["triggers"]
        if not isinstance(triggers, dict):
            raise ValidationError(
                f"schedule {sched['name']}: workflow {wf_name!r} has non-mapping triggers"
            )

        if target["type"] == "workflow_dispatch":
            if "workflow_dispatch" not in triggers:
                raise ValidationError(
                    f"schedule {sched['name']}: workflow {wf_name!r} does not declare workflow_dispatch"
                )
            wd = triggers["workflow_dispatch"] or {}
            if not isinstance(wd, dict):
                raise ValidationError(f"schedule {sched['name']}: invalid workflow_dispatch block in {wf_name!r}")
            declared_inputs = wd.get("inputs") or {}
            if not isinstance(declared_inputs, dict):
                declared_inputs = {}
            provided = target.get("inputs", {})
            for k in provided:
                if k not in declared_inputs:
                    raise ValidationError(
                        f"schedule {sched['name']}: input {k!r} not declared by {wf_name!r}"
                    )
            for k, spec in declared_inputs.items():
                if not isinstance(spec, dict):
                    continue
                is_req = bool(spec.get("required", False))
                has_default = "default" in spec and spec["default"] is not None
                if is_req and not has_default and k not in provided:
                    raise ValidationError(
                        f"schedule {sched['name']}: missing required input {k!r} for {wf_name!r}"
                    )
                if k in provided and spec.get("type") == "choice":
                    opts = [str(o) for o in (spec.get("options") or [])]
                    if provided[k] not in opts:
                        raise ValidationError(
                            f"schedule {sched['name']}: input {k!r}={provided[k]!r} not in options {opts}"
                        )
            verified.append({
                "schedule": sched["name"],
                "target_type": "workflow_dispatch",
                "workflow": wf_name,
                "ref": "main",
            })
        elif target["type"] == "repository_dispatch":
            et = target["event_type"]
            wf_types = _extract_repository_dispatch_types(triggers)
            if et not in wf_types:
                raise ValidationError(
                    f"schedule {sched['name']}: workflow {wf_name!r} does not listen for repository_dispatch type {et!r}"
                )
            consumers = sorted(rd_listeners.get(et, []))
            if consumers != [wf_name]:
                raise ValidationError(
                    f"schedule {sched['name']}: repository_dispatch type {et!r} fanout {consumers} does not match sole intended consumer [{wf_name!r}]"
                )
            verified.append({
                "schedule": sched["name"],
                "target_type": "repository_dispatch",
                "workflow": wf_name,
                "event_type": et,
            })
    return verified
