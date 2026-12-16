"""Deterministic tests for aws/dispatcher.py."""
from __future__ import annotations

import contextlib
import io
import json
import sys
import unittest
import urllib.error
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "aws"))
sys.path.insert(0, str(ROOT / "scripts"))

import dispatcher  # noqa: E402
from reconcile import build_compiled_allowlist  # noqa: E402
from scheduler_core import compile_utc_cron_to_aws  # noqa: E402

SECRET_TOKEN = "github_pat_SUPER_SECRET_DO_NOT_LEAK_1234567890"


class FakeSSM:
    def __init__(self, params: dict[str, dict[str, str]]) -> None:
        self.params = params
        self.calls: list[str] = []

    def get_parameter(self, Name: str, WithDecryption: bool = True) -> dict[str, Any]:
        self.calls.append(Name)
        if Name not in self.params:
            raise KeyError(Name)
        return {"Parameter": self.params[Name]}


class FakeResponse:
    def __init__(self, status: int = 204, body: bytes = b"") -> None:
        self.status = status
        self._body = body

    def read(self, _n: int = -1) -> bytes:
        return self._body

    def __enter__(self) -> "FakeResponse":
        return self

    def __exit__(self, *_args: Any) -> None:
        return None


def _sample_snapshot(global_state: str = "enabled", enabled: bool = True) -> dict[str, Any]:
    return {
        "version": 1,
        "snapshot_digest": "a" * 64,
        "global": {
            "version": 1,
            "repository": "BestNathan/nession",
            "default_ref": "main",
            "state": global_state,
            "revision": 1,
            "maintenance_lock": False,
            "environment": "scheduler-aws",
            "aws": {
                "account_id": "123456789012",
                "region": "us-east-1",
                "schedule_group": "nession-scheduler",
                "name_prefix": "nession-",
                "dispatcher_function": "nession-github-dispatcher",
                "lambda_role": "nession-scheduler-lambda-role",
                "scheduler_role": "nession-scheduler-invoke-role",
                "scheduler_dlq": "nession-scheduler-dlq",
                "lambda_dlq": "nession-dispatcher-failure-dlq",
                "log_retention_days": 30,
            },
            "delivery_defaults": {
                "max_event_age_seconds": 600,
                "max_retry_attempts": 2,
                "max_clock_skew_seconds": 60,
            },
            "ssm_parameters": {
                "workflow_dispatch": "/nession/scheduler/github-workflow-dispatch-token",
                "repository_dispatch": "/nession/scheduler/github-repository-dispatch-token",
            },
        },
        "schedules": [
            {
                "version": 1,
                "name": "metrics-repository",
                "aws_schedule_name": "nession-metrics-repository",
                "description": "Collect repository metrics",
                "enabled": enabled,
                "effective_enabled": global_state == "enabled" and enabled,
                "schedule": {
                    "cron": "17 */4 * * *",
                    "aws_expression": compile_utc_cron_to_aws("17 */4 * * *").aws_expression,
                    "timezone": "UTC",
                },
                "target": {
                    "type": "repository_dispatch",
                    "workflow": "metrics-repository.yml",
                    "event_type": "nession-scheduled-metrics-repository",
                },
                "delivery": {
                    "max_event_age_seconds": 600,
                    "max_retry_attempts": 2,
                    "max_clock_skew_seconds": 60,
                },
                "config_digest": "b" * 64,
            },
            {
                "version": 1,
                "name": "e2e-full-admission",
                "aws_schedule_name": "nession-e2e-full-admission",
                "description": "E2E full admission",
                "enabled": enabled,
                "effective_enabled": global_state == "enabled" and enabled,
                "schedule": {
                    "cron": "7,37 * * * *",
                    "aws_expression": compile_utc_cron_to_aws("7,37 * * * *").aws_expression,
                    "timezone": "UTC",
                },
                "target": {
                    "type": "workflow_dispatch",
                    "workflow": "e2e-full-regression.yml",
                    "ref": "main",
                    "inputs": {"mode": "admission"},
                },
                "delivery": {
                    "max_event_age_seconds": 600,
                    "max_retry_attempts": 2,
                    "max_clock_skew_seconds": 60,
                },
                "config_digest": "c" * 64,
            },
        ],
    }


class TestDispatcher(unittest.TestCase):
    def setUp(self) -> None:
        self.allowlist = build_compiled_allowlist(
            _sample_snapshot(), account_id="123456789012", region="us-east-1"
        )
        self.ssm = FakeSSM({
            "/nession/scheduler/github-repository-dispatch-token": {
                "Type": "SecureString",
                "Value": SECRET_TOKEN,
            },
            "/nession/scheduler/github-workflow-dispatch-token": {
                "Type": "SecureString",
                "Value": SECRET_TOKEN,
            },
        })

    def _valid_rd_event(self) -> dict[str, Any]:
        return {
            "version": 1,
            "schedule_id": "metrics-repository",
            "config_digest": "b" * 64,
            "schedule_arn": "arn:aws:scheduler:us-east-1:123456789012:schedule/nession-scheduler/nession-metrics-repository",
            "scheduled_time": "2026-12-16T08:17:00Z",
            "execution_id": "exec-123",
            "attempt_number": "1",
        }

    def test_repository_dispatch_and_no_secret_logging(self) -> None:
        captured: list[Any] = []

        def opener(req: Any, timeout: int = 10) -> FakeResponse:
            captured.append((req, timeout))
            return FakeResponse(204)

        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            res = dispatcher.dispatch(
                self._valid_rd_event(),
                allowlist=self.allowlist,
                now=datetime(2026, 12, 16, 8, 17, 15, tzinfo=timezone.utc),
                ssm=self.ssm,
                opener=opener,
            )
        self.assertEqual(res["status"], "accepted")
        self.assertEqual(res["slot_id"], "metrics-repository:2026-12-16T08:17:00Z")
        self.assertEqual(len(captured), 1)
        req, timeout = captured[0]
        self.assertEqual(req.full_url, "https://api.github.com/repos/BestNathan/nession/dispatches")
        self.assertEqual(timeout, 10)
        body = json.loads(req.data.decode("utf-8"))
        self.assertEqual(body["event_type"], "nession-scheduled-metrics-repository")
        self.assertEqual(body["client_payload"]["slot_id"], "metrics-repository:2026-12-16T08:17:00Z")
        self.assertEqual(self.ssm.calls, ["/nession/scheduler/github-repository-dispatch-token"])
        self.assertNotIn(SECRET_TOKEN, buf.getvalue())
        self.assertNotIn(SECRET_TOKEN, json.dumps(res))

    def test_workflow_dispatch_uses_separate_ssm_token_and_pinned_ref(self) -> None:
        captured: list[Any] = []

        def opener(req: Any, timeout: int = 10) -> FakeResponse:
            captured.append(req)
            return FakeResponse(204)

        ev = {
            "version": 1,
            "schedule_id": "e2e-full-admission",
            "config_digest": "c" * 64,
            "schedule_arn": "arn:aws:scheduler:us-east-1:123456789012:schedule/nession-scheduler/nession-e2e-full-admission",
            "scheduled_time": "2026-12-16T08:37:00Z",
            "execution_id": "exec-456",
            "attempt_number": "1",
        }
        res = dispatcher.dispatch(
            ev,
            allowlist=self.allowlist,
            now=datetime(2026, 12, 16, 8, 37, 5, tzinfo=timezone.utc),
            ssm=self.ssm,
            opener=opener,
        )
        self.assertEqual(res["github_http_status"], 204)
        self.assertEqual(self.ssm.calls, ["/nession/scheduler/github-workflow-dispatch-token"])
        self.assertEqual(
            captured[0].full_url,
            "https://api.github.com/repos/BestNathan/nession/actions/workflows/e2e-full-regression.yml/dispatches",
        )
        body = json.loads(captured[0].data.decode("utf-8"))
        self.assertEqual(body, {"inputs": {"mode": "admission"}, "ref": "main"})

    def test_rejects_stale_wrong_arn_digest_unknown_disabled_forged_fields(self) -> None:
        now = datetime(2026, 12, 16, 8, 17, 10, tzinfo=timezone.utc)
        base = self._valid_rd_event()

        bad_cases = [
            ({**base, "schedule_id": "deleted-task"}, "unknown"),
            ({**base, "config_digest": "0" * 64}, "digest"),
            ({**base, "schedule_arn": base["schedule_arn"].replace("123456789012", "999999999999")}, "arn"),
            ({**base, "scheduled_time": "2026-12-16T08:18:00Z"}, "off-slot"),
            ({**base, "scheduled_time": "2026-12-16T04:17:00Z"}, "stale"),
            ({**base, "scheduled_time": "2026-12-16T12:17:00Z"}, "future"),
            ({**base, "ref": "evil-branch"}, "forged-field"),
        ]
        for bad_ev, label in bad_cases:
            with self.subTest(label=label):
                with self.assertRaises(dispatcher.DispatchRejectedError):
                    dispatcher.dispatch(bad_ev, allowlist=self.allowlist, now=now, ssm=self.ssm)
        # No SSM call on any rejected event
        self.assertEqual(self.ssm.calls, [])

        # Disabled schedule rejected
        disabled_allowlist = build_compiled_allowlist(
            _sample_snapshot(global_state="disabled"), account_id="123456789012", region="us-east-1"
        )
        with self.assertRaises(dispatcher.DispatchRejectedError):
            dispatcher.dispatch(base, allowlist=disabled_allowlist, now=now, ssm=self.ssm)

    def test_ambiguous_http_timeout_has_no_blind_retry_and_leaks_no_secret(self) -> None:
        attempts = 0

        def timeout_opener(_req: Any, timeout: int = 10) -> Any:
            nonlocal attempts
            attempts += 1
            raise TimeoutError(f"timed out sending {SECRET_TOKEN}")

        with self.assertRaises(dispatcher.DispatchTransportError) as ctx:
            dispatcher.dispatch(
                self._valid_rd_event(),
                allowlist=self.allowlist,
                now=datetime(2026, 12, 16, 8, 17, 10, tzinfo=timezone.utc),
                ssm=self.ssm,
                opener=timeout_opener,
            )
        self.assertEqual(attempts, 1)
        self.assertNotIn(SECRET_TOKEN, str(ctx.exception))

    def test_http_error_sanitizes_body_and_non_securestring_ssm_rejected(self) -> None:
        def err_opener(req: Any, timeout: int = 10) -> Any:
            raise urllib.error.HTTPError(
                req.full_url, 401, "Unauthorized", {}, io.BytesIO(SECRET_TOKEN.encode("utf-8"))
            )

        with self.assertRaises(dispatcher.DispatchTransportError) as ctx:
            dispatcher.dispatch(
                self._valid_rd_event(),
                allowlist=self.allowlist,
                now=datetime(2026, 12, 16, 8, 17, 10, tzinfo=timezone.utc),
                ssm=self.ssm,
                opener=err_opener,
            )
        self.assertIn("HTTP 401", str(ctx.exception))
        self.assertNotIn(SECRET_TOKEN, str(ctx.exception))

        plain_ssm = FakeSSM({
            "/nession/scheduler/github-repository-dispatch-token": {
                "Type": "String",
                "Value": SECRET_TOKEN,
            }
        })
        with self.assertRaises(dispatcher.DispatchTransportError):
            dispatcher.dispatch(
                self._valid_rd_event(),
                allowlist=self.allowlist,
                now=datetime(2026, 12, 16, 8, 17, 10, tzinfo=timezone.utc),
                ssm=plain_ssm,
            )


if __name__ == "__main__":
    unittest.main()
