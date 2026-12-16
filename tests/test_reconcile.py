"""Deterministic tests for full-state reconcile, pagination, ownership, partial failure, rollback, and status."""
from __future__ import annotations

import base64
import hashlib
import json
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))

import reconcile  # noqa: E402
import status  # noqa: E402
from scheduler_core import load_desired_snapshot  # noqa: E402

ACCOUNT = "123456789012"
REGION = "us-east-1"


class ResourceNotFoundException(Exception):
    pass


class NoSuchEntityException(Exception):
    pass


class ResourceAlreadyExistsException(Exception):
    pass


class FakeAWS:
    """In-memory AWS control-plane harness for deterministic reconcile testing."""

    def __init__(self, *, page_size: int = 2) -> None:
        self.page_size = page_size
        self.roles: dict[str, dict[str, Any]] = {}
        self.functions: dict[str, dict[str, Any]] = {}
        self.groups: dict[str, dict[str, Any]] = {}
        self.schedules: dict[tuple[str, str], dict[str, Any]] = {}
        self.queues: dict[str, dict[str, Any]] = {}
        self.ssm_params: dict[str, dict[str, Any]] = {}
        self.log_groups: dict[str, dict[str, Any]] = {}
        self.fail_on_update_once: str | None = None
        self.fail_pagination: bool = False
        self.loop_pagination: bool = False

    def clients(self) -> dict[str, Any]:
        aws = self

        class STS:
            def get_caller_identity(self) -> dict[str, str]:
                return {"Account": ACCOUNT, "Arn": f"arn:aws:sts::{ACCOUNT}:assumed-role/deployer/session"}

        class IAM:
            def get_role(self, RoleName: str) -> dict[str, Any]:
                if RoleName not in aws.roles:
                    raise NoSuchEntityException(RoleName)
                return {"Role": aws.roles[RoleName]["Role"]}

            def list_role_tags(self, RoleName: str) -> dict[str, Any]:
                return {"Tags": list(aws.roles[RoleName]["Tags"])}

            def create_role(self, RoleName: str, AssumeRolePolicyDocument: str, Tags: list[dict[str, str]]) -> dict[str, Any]:
                role = {"RoleName": RoleName, "Arn": f"arn:aws:iam::{ACCOUNT}:role/{RoleName}"}
                aws.roles[RoleName] = {"Role": role, "Trust": AssumeRolePolicyDocument, "Tags": list(Tags), "Policies": {}}
                return {"Role": role}

            def update_assume_role_policy(self, RoleName: str, PolicyDocument: str) -> None:
                aws.roles[RoleName]["Trust"] = PolicyDocument

            def put_role_policy(self, RoleName: str, PolicyName: str, PolicyDocument: str) -> None:
                aws.roles[RoleName]["Policies"][PolicyName] = PolicyDocument

            def delete_role_policy(self, RoleName: str, PolicyName: str) -> None:
                aws.roles[RoleName]["Policies"].pop(PolicyName, None)

            def delete_role(self, RoleName: str) -> None:
                aws.roles.pop(RoleName, None)

        class Lambda:
            def get_function(self, FunctionName: str) -> dict[str, Any]:
                if FunctionName not in aws.functions:
                    raise ResourceNotFoundException(FunctionName)
                return aws.functions[FunctionName]

            def get_function_configuration(self, FunctionName: str) -> dict[str, Any]:
                if FunctionName not in aws.functions:
                    raise ResourceNotFoundException(FunctionName)
                return aws.functions[FunctionName]["Configuration"]

            def create_function(self, FunctionName: str, Runtime: str, Role: str, Handler: str, Code: dict[str, bytes], Timeout: int, MemorySize: int, Tags: dict[str, str]) -> None:
                sha = base64.b64encode(hashlib.sha256(Code["ZipFile"]).digest()).decode("ascii")
                aws.functions[FunctionName] = {
                    "Configuration": {
                        "FunctionName": FunctionName,
                        "FunctionArn": f"arn:aws:lambda:{REGION}:{ACCOUNT}:function:{FunctionName}",
                        "Role": Role,
                        "CodeSha256": sha,
                        "Runtime": Runtime,
                        "Handler": Handler,
                    },
                    "Tags": dict(Tags),
                    "Code": Code["ZipFile"],
                }

            def update_function_configuration(self, FunctionName: str, Role: str, Handler: str, Runtime: str, Timeout: int, MemorySize: int) -> None:
                aws.functions[FunctionName]["Configuration"].update({"Role": Role, "Handler": Handler, "Runtime": Runtime})

            def update_function_code(self, FunctionName: str, ZipFile: bytes) -> None:
                sha = base64.b64encode(hashlib.sha256(ZipFile).digest()).decode("ascii")
                aws.functions[FunctionName]["Configuration"]["CodeSha256"] = sha
                aws.functions[FunctionName]["Code"] = ZipFile

            def put_function_event_invoke_config(self, FunctionName: str, MaximumRetryAttempts: int, DestinationConfig: dict[str, Any]) -> None:
                aws.functions[FunctionName]["EventInvokeConfig"] = {
                    "MaximumRetryAttempts": MaximumRetryAttempts,
                    "DestinationConfig": DestinationConfig,
                }

            def delete_function(self, FunctionName: str) -> None:
                aws.functions.pop(FunctionName, None)

        class Scheduler:
            def get_schedule_group(self, Name: str) -> dict[str, Any]:
                if Name not in aws.groups:
                    raise ResourceNotFoundException(Name)
                return aws.groups[Name]

            def create_schedule_group(self, Name: str, Tags: list[dict[str, str]]) -> None:
                aws.groups[Name] = {"Name": Name, "Tags": list(Tags)}

            def list_schedules(self, GroupName: str, MaxResults: int = 100, NextToken: str | None = None) -> dict[str, Any]:
                if aws.fail_pagination:
                    raise RuntimeError("transient list error")
                if aws.loop_pagination:
                    return {"Schedules": [], "NextToken": "stuck-token"}
                if GroupName not in aws.groups:
                    raise ResourceNotFoundException(GroupName)
                all_items = [
                    {"Name": name, "GroupName": grp, "State": rec["State"]}
                    for (grp, name), rec in sorted(aws.schedules.items())
                    if grp == GroupName
                ]
                start = int(NextToken) if NextToken else 0
                page = all_items[start : start + aws.page_size]
                nxt = str(start + aws.page_size) if start + aws.page_size < len(all_items) else None
                res: dict[str, Any] = {"Schedules": page}
                if nxt:
                    res["NextToken"] = nxt
                return res

            def get_schedule(self, Name: str, GroupName: str) -> dict[str, Any]:
                key = (GroupName, Name)
                if key not in aws.schedules:
                    raise ResourceNotFoundException(Name)
                return dict(aws.schedules[key])

            def create_schedule(self, **kwargs: Any) -> None:
                aws.schedules[(kwargs["GroupName"], kwargs["Name"])] = dict(kwargs)

            def update_schedule(self, **kwargs: Any) -> None:
                if aws.fail_on_update_once == kwargs["Name"]:
                    aws.fail_on_update_once = None
                    raise RuntimeError("injected partial failure")
                aws.schedules[(kwargs["GroupName"], kwargs["Name"])] = dict(kwargs)

            def delete_schedule(self, Name: str, GroupName: str) -> None:
                aws.schedules.pop((GroupName, Name), None)

        class SQS:
            def create_queue(self, QueueName: str, Attributes: dict[str, str], tags: dict[str, str]) -> dict[str, str]:
                url = f"https://sqs.{REGION}.amazonaws.com/{ACCOUNT}/{QueueName}"
                aws.queues.setdefault(
                    QueueName,
                    {
                        "QueueUrl": url,
                        "QueueArn": f"arn:aws:sqs:{REGION}:{ACCOUNT}:{QueueName}",
                        "ApproximateNumberOfMessages": "0",
                    },
                )
                return {"QueueUrl": url}

            def get_queue_url(self, QueueName: str) -> dict[str, str]:
                if QueueName not in aws.queues:
                    raise ResourceNotFoundException(QueueName)
                return {"QueueUrl": aws.queues[QueueName]["QueueUrl"]}

            def get_queue_attributes(self, QueueUrl: str, AttributeNames: list[str]) -> dict[str, Any]:
                for q in aws.queues.values():
                    if q["QueueUrl"] == QueueUrl:
                        return {"Attributes": dict(q)}
                raise ResourceNotFoundException(QueueUrl)

        class SSM:
            def put_parameter(self, Name: str, Value: str, Type: str, Overwrite: bool) -> None:
                ver = aws.ssm_params.get(Name, {}).get("Version", 0) + 1
                aws.ssm_params[Name] = {"Name": Name, "Value": Value, "Type": Type, "Version": ver}

            def get_parameter(self, Name: str, WithDecryption: bool = False) -> dict[str, Any]:
                if Name not in aws.ssm_params:
                    raise ResourceNotFoundException(Name)
                return {"Parameter": dict(aws.ssm_params[Name])}

        class Logs:
            def create_log_group(self, logGroupName: str, tags: dict[str, str]) -> None:
                if logGroupName in aws.log_groups:
                    raise ResourceAlreadyExistsException(logGroupName)
                aws.log_groups[logGroupName] = {"tags": dict(tags)}

            def put_retention_policy(self, logGroupName: str, retentionInDays: int) -> None:
                aws.log_groups[logGroupName]["retention"] = retentionInDays

        return {
            "sts": STS(),
            "iam": IAM(),
            "lambda": Lambda(),
            "scheduler": Scheduler(),
            "sqs": SQS(),
            "ssm": SSM(),
            "logs": Logs(),
        }


def _write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def _cfg(state: str = "disabled", revision: int = 1, lock: bool = False) -> str:
    return f"""version: 1
repository: BestNathan/nession
default_ref: main
state: {state}
revision: {revision}
maintenance_lock: {'true' if lock else 'false'}
environment: scheduler-aws
aws:
  account_id: "{ACCOUNT}"
  region: "{REGION}"
  schedule_group: nession-scheduler
  name_prefix: nession-
  dispatcher_function: nession-github-dispatcher
  lambda_role: nession-scheduler-lambda-role
  scheduler_role: nession-scheduler-invoke-role
  scheduler_dlq: nession-scheduler-dlq
  lambda_dlq: nession-dispatcher-failure-dlq
  log_retention_days: 30
delivery_defaults:
  max_event_age_seconds: 600
  max_retry_attempts: 2
  max_clock_skew_seconds: 60
ssm_parameters:
  workflow_dispatch: /nession/scheduler/github-workflow-dispatch-token
  repository_dispatch: /nession/scheduler/github-repository-dispatch-token
"""


def _sched(name: str, cron: str, enabled: bool = True) -> str:
    return f"""version: 1
name: {name}
description: Task {name}
enabled: {'true' if enabled else 'false'}
schedule:
  cron: "{cron}"
  timezone: UTC
target:
  type: repository_dispatch
  workflow: {name}.yml
  event_type: nession-scheduled-{name}
"""


class TestReconcileLifecycle(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="nession-reconcile-test-"))
        self.aws = FakeAWS(page_size=1)
        self.clients = self.aws.clients()
        self.dispatcher_src = (ROOT / "aws/dispatcher.py").read_bytes()
        self.tokens = {"repository_dispatch": "github_pat_TEST_SECRET_VALUE_999999999"}

    def tearDown(self) -> None:
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_not_deployed_performs_zero_aws_calls(self) -> None:
        _write(self.tmp / "config/scheduler.yaml", _cfg(state="not_deployed", revision=0))
        _write(self.tmp / "schedules/alpha.yaml", _sched("alpha", "17 */4 * * *", enabled=True))
        snap = load_desired_snapshot(self.tmp)
        receipt = reconcile.reconcile(snap, {}, dispatcher_source=self.dispatcher_src)
        self.assertEqual(receipt["status"], "skipped")
        rep = status.inspect_status(snap, None)
        self.assertEqual(rep["aws_status"], "not_deployed")

    def test_bootstrap_enable_noop_update_delete_rollback_and_unmanaged(self) -> None:
        _write(self.tmp / "config/scheduler.yaml", _cfg(state="disabled", revision=1))
        _write(self.tmp / "schedules/alpha.yaml", _sched("alpha", "17 */4 * * *", enabled=True))
        _write(self.tmp / "schedules/beta.yaml", _sched("beta", "31 */4 * * *", enabled=True))
        # Seed an unrelated unmanaged schedule in the same group (must never be deleted!)
        self.aws.groups["nession-scheduler"] = {"Name": "nession-scheduler", "Tags": []}
        self.aws.schedules[("nession-scheduler", "external-other")] = {
            "Name": "external-other",
            "GroupName": "nession-scheduler",
            "Description": "Unrelated external schedule",
            "ScheduleExpression": "cron(0 0 * * ? *)",
            "State": "ENABLED",
            "Target": {"Arn": "arn:aws:lambda:us-east-1:123456789012:function:other", "RoleArn": "arn:aws:iam::123456789012:role/other"},
        }

        # 1. Disabled bootstrap
        r1 = reconcile.reconcile(
            load_desired_snapshot(self.tmp), self.clients,
            dispatcher_source=self.dispatcher_src, tokens=self.tokens,
            scheduler_sha="1" * 40, main_sha="2" * 40,
        )
        self.assertEqual(r1["status"], "reconciled")
        self.assertEqual(r1["actual_state"]["alpha"]["state"], "DISABLED")
        self.assertEqual(r1["actual_state"]["beta"]["state"], "DISABLED")
        self.assertEqual(r1["unmanaged_schedules"], ["external-other"])
        self.assertNotIn("github_pat_TEST_SECRET_VALUE_999999999", json.dumps(r1))
        self.assertEqual(r1["account_id_redacted"], "***9012")

        # 2. Enable global -> transitions to ENABLED
        _write(self.tmp / "config/scheduler.yaml", _cfg(state="enabled", revision=2))
        r2 = reconcile.reconcile(
            load_desired_snapshot(self.tmp), self.clients,
            dispatcher_source=self.dispatcher_src, tokens=self.tokens,
        )
        self.assertEqual(r2["actual_state"]["alpha"]["state"], "ENABLED")
        self.assertEqual(r2["actual_state"]["beta"]["state"], "ENABLED")

        # 3. Re-run with no changes -> pure NOOP (no unnecessary pause)
        r3 = reconcile.reconcile(
            load_desired_snapshot(self.tmp), self.clients,
            dispatcher_source=self.dispatcher_src, tokens=self.tokens,
        )
        self.assertTrue(all(a["action"] == "NOOP" for a in r3["plan"]))
        self.assertEqual(r3["applied_actions"], [])

        # 4. Update alpha.yaml -> disable-first, update, re-enable; beta stays untouched
        orig_a = (self.tmp / "schedules/alpha.yaml").read_text()
        _write(self.tmp / "schedules/alpha.yaml", _sched("alpha", "21 */4 * * *", enabled=True))
        r4 = reconcile.reconcile(
            load_desired_snapshot(self.tmp), self.clients,
            dispatcher_source=self.dispatcher_src, tokens=self.tokens,
        )
        steps = [(s["step"], s["aws_schedule_name"]) for s in r4["applied_actions"]]
        self.assertEqual(steps, [
            ("disable-first", "nession-alpha"),
            ("update-disabled", "nession-alpha"),
            ("enable", "nession-alpha"),
        ])
        self.assertEqual(r4["actual_state"]["alpha"]["expression"], "cron(21 0/4 * * ? *)")

        # 5. Rollback alpha.yaml to prior revision -> converges cleanly without destroy
        _write(self.tmp / "schedules/alpha.yaml", orig_a)
        r5 = reconcile.reconcile(
            load_desired_snapshot(self.tmp), self.clients,
            dispatcher_source=self.dispatcher_src, tokens=self.tokens,
        )
        self.assertEqual(r5["actual_state"]["alpha"]["expression"], "cron(17 0/4 * * ? *)")

        # 6. Remove beta.yaml -> disables owned schedule, deletes ONLY nession-beta, keeps external-other & shared infra
        (self.tmp / "schedules/beta.yaml").unlink()
        r6 = reconcile.reconcile(
            load_desired_snapshot(self.tmp), self.clients,
            dispatcher_source=self.dispatcher_src, tokens=self.tokens,
        )
        self.assertNotIn(("nession-scheduler", "nession-beta"), self.aws.schedules)
        self.assertIn(("nession-scheduler", "external-other"), self.aws.schedules)
        self.assertIn("nession-github-dispatcher", self.aws.functions)

        # 7. Status check reports accurate read-only state and DLQ depth
        st = status.inspect_status(load_desired_snapshot(self.tmp), self.clients)
        self.assertEqual(st["schedules"][0]["aws_state"], "ENABLED")
        self.assertFalse(st["schedules"][0]["drift"])
        self.assertEqual(st["dlq"], {"lambda_dlq_messages": 0, "scheduler_dlq_messages": 0})

    def test_unmanaged_collision_fails_closed(self) -> None:
        _write(self.tmp / "config/scheduler.yaml", _cfg(state="disabled", revision=1))
        _write(self.tmp / "schedules/alpha.yaml", _sched("alpha", "17 */4 * * *", enabled=True))
        self.aws.groups["nession-scheduler"] = {"Name": "nession-scheduler", "Tags": []}
        self.aws.schedules[("nession-scheduler", "nession-alpha")] = {
            "Name": "nession-alpha",
            "GroupName": "nession-scheduler",
            "Description": "Manually created colliding schedule",
            "ScheduleExpression": "cron(0 0 * * ? *)",
            "State": "ENABLED",
            "Target": {"Arn": "arn:aws:lambda:us-east-1:123456789012:function:other", "RoleArn": "arn:aws:iam::123456789012:role/other"},
        }
        with self.assertRaises(reconcile.ReconcileError):
            reconcile.reconcile(
                load_desired_snapshot(self.tmp), self.clients,
                dispatcher_source=self.dispatcher_src, tokens=self.tokens,
            )

    def test_stale_head_pagination_failure_and_partial_apply_recovery(self) -> None:
        _write(self.tmp / "config/scheduler.yaml", _cfg(state="enabled", revision=1))
        _write(self.tmp / "schedules/alpha.yaml", _sched("alpha", "17 */4 * * *", enabled=True))

        # Stale HEAD aborts before mutation
        with self.assertRaises(reconcile.StaleRevisionError):
            reconcile.reconcile(
                load_desired_snapshot(self.tmp), self.clients,
                dispatcher_source=self.dispatcher_src, tokens=self.tokens,
                scheduler_sha="1" * 40, head_lookup=lambda: "9" * 40,
            )

        # Pagination failure fails closed without mutation
        self.aws.fail_pagination = True
        with self.assertRaises(reconcile.ReconcileError):
            reconcile.reconcile(
                load_desired_snapshot(self.tmp), self.clients,
                dispatcher_source=self.dispatcher_src, tokens=self.tokens,
            )
        self.aws.fail_pagination = False

        # Pagination loop fails closed
        self.aws.loop_pagination = True
        with self.assertRaises(reconcile.ReconcileError):
            reconcile.reconcile(
                load_desired_snapshot(self.tmp), self.clients,
                dispatcher_source=self.dispatcher_src, tokens=self.tokens,
            )
        self.aws.loop_pagination = False

        # Partial failure mid-apply recovers idempotently on retry
        self.aws.fail_on_update_once = "nession-alpha"
        with self.assertRaises(RuntimeError):
            reconcile.reconcile(
                load_desired_snapshot(self.tmp), self.clients,
                dispatcher_source=self.dispatcher_src, tokens=self.tokens,
            )
        # Schedule was staged DISABLED before enable failed; retry converges to ENABLED
        self.assertEqual(self.aws.schedules[("nession-scheduler", "nession-alpha")]["State"], "DISABLED")
        r_retry = reconcile.reconcile(
            load_desired_snapshot(self.tmp), self.clients,
            dispatcher_source=self.dispatcher_src, tokens=self.tokens,
        )
        self.assertEqual(r_retry["actual_state"]["alpha"]["state"], "ENABLED")

    def test_emergency_disable_persists_lock_and_guarded_destroy(self) -> None:
        _write(self.tmp / "config/scheduler.yaml", _cfg(state="enabled", revision=1))
        _write(self.tmp / "schedules/alpha.yaml", _sched("alpha", "17 */4 * * *", enabled=True))
        reconcile.reconcile(
            load_desired_snapshot(self.tmp), self.clients,
            dispatcher_source=self.dispatcher_src, tokens=self.tokens,
        )

        # Guarded destroy refuses without confirm or while enabled
        with self.assertRaises(reconcile.ReconcileError):
            reconcile.guarded_destroy(load_desired_snapshot(self.tmp), self.clients, confirm_destroy=False)
        with self.assertRaises(reconcile.ReconcileError):
            reconcile.guarded_destroy(load_desired_snapshot(self.tmp), self.clients, confirm_destroy=True)

        # Emergency disable disables AWS schedule AND persists maintenance_lock=true
        ed = reconcile.emergency_disable(self.tmp, self.clients, persist=True)
        self.assertEqual(ed["disabled_schedules"], ["nession-alpha"])
        self.assertTrue(ed["persisted_maintenance_lock"])
        snap_after = load_desired_snapshot(self.tmp)
        self.assertTrue(snap_after["global"]["maintenance_lock"])
        self.assertFalse(snap_after["schedules"][0]["effective_enabled"])

        # Subsequent reconcile cannot re-enable while maintenance_lock is persisted
        r_after = reconcile.reconcile(
            snap_after, self.clients,
            dispatcher_source=self.dispatcher_src, tokens=self.tokens,
        )
        self.assertEqual(r_after["actual_state"]["alpha"]["state"], "DISABLED")

        # Now guarded destroy succeeds and retains SSM/logs/DLQ
        dest = reconcile.guarded_destroy(snap_after, self.clients, confirm_destroy=True)
        self.assertEqual(dest["status"], "destroyed")
        self.assertIn("/nession/scheduler/github-repository-dispatch-token", self.aws.ssm_params)
        self.assertIn("/aws/lambda/nession-github-dispatcher", self.aws.log_groups)

    def test_iam_propagation_retry_and_lambda_waiter(self) -> None:
        calls = 0

        def flaky() -> str:
            nonlocal calls
            calls += 1
            if calls < 3:
                raise RuntimeError("The role defined for the function cannot be assumed by Lambda.")
            return "ok"

        sleeps: list[float] = []
        self.assertEqual(reconcile._retry_iam_propagation(flaky, sleep_fn=sleeps.append), "ok")
        self.assertEqual(calls, 3)
        self.assertEqual(sleeps, [2.0, 4.0])

        # Non-propagation error fails immediately without retry
        with self.assertRaises(ValueError):
            reconcile._retry_iam_propagation(lambda: (_ for _ in ()).throw(ValueError("bad")), sleep_fn=sleeps.append)

    def test_botocore_client_error_code_extraction(self) -> None:
        class FakeClientError(Exception):
            def __init__(self, code: str) -> None:
                super().__init__(code)
                self.response = {"Error": {"Code": code}}

        self.assertEqual(reconcile._aws_error_code(FakeClientError("ResourceNotFoundException")), "ResourceNotFoundException")
        self.assertEqual(reconcile._aws_error_code(FakeClientError("NoSuchEntity")), "NoSuchEntity")

        class MissingGroupScheduler:
            def list_schedules(self, **_kwargs: Any) -> Any:
                raise FakeClientError("ResourceNotFoundException")

        self.assertEqual(reconcile.list_all_schedules(MissingGroupScheduler(), "nession-scheduler"), [])


if __name__ == "__main__":
    unittest.main()
