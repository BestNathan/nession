"""Deterministic tests for config, single-file lifecycle, strict YAML, cron, and main target validation."""
from __future__ import annotations

import shutil
import sys
import tempfile
import unittest
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))

from scheduler_core import (  # noqa: E402
    ValidationError,
    compile_utc_cron_to_aws,
    load_desired_snapshot,
    load_strict_yaml_text,
    validate_targets_against_main,
)


def _write(path: Path, content: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


BASE_GLOBAL = """version: 1
repository: BestNathan/nession
default_ref: main
state: not_deployed
revision: 0
maintenance_lock: false
environment: scheduler-aws
aws:
  account_id: ""
  region: ""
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


class TestCronCompilation(unittest.TestCase):
    def test_supported_patterns_and_utc_equivalence(self) -> None:
        cases = [
            ("*/5 * * * *", "cron(0/5 * * * ? *)",
             datetime(2026, 12, 16, 10, 15, 0, tzinfo=timezone.utc),
             datetime(2026, 12, 16, 10, 16, 0, tzinfo=timezone.utc)),
            ("7,22,37,52 * * * *", "cron(7,22,37,52 * * * ? *)",
             datetime(2026, 12, 16, 10, 22, 0, tzinfo=timezone.utc),
             datetime(2026, 12, 16, 10, 23, 0, tzinfo=timezone.utc)),
            ("17 */4 * * *", "cron(17 0/4 * * ? *)",
             datetime(2026, 12, 16, 8, 17, 0, tzinfo=timezone.utc),
             datetime(2026, 12, 16, 9, 17, 0, tzinfo=timezone.utc)),
            ("23 5 * * *", "cron(23 5 * * ? *)",
             datetime(2026, 12, 16, 5, 23, 0, tzinfo=timezone.utc),
             datetime(2026, 12, 16, 6, 23, 0, tzinfo=timezone.utc)),
            # 2026-12-20 is Sunday; 2026-12-21 is Monday
            ("17 5 * * 0", "cron(17 5 ? * SUN *)",
             datetime(2026, 12, 20, 5, 17, 0, tzinfo=timezone.utc),
             datetime(2026, 12, 21, 5, 17, 0, tzinfo=timezone.utc)),
            ("17 5 * * 7", "cron(17 5 ? * SUN *)",
             datetime(2026, 12, 20, 5, 17, 0, tzinfo=timezone.utc),
             datetime(2026, 12, 19, 5, 17, 0, tzinfo=timezone.utc)),
            ("23 5 * * 1", "cron(23 5 ? * MON *)",
             datetime(2026, 12, 21, 5, 23, 0, tzinfo=timezone.utc),
             datetime(2026, 12, 20, 5, 23, 0, tzinfo=timezone.utc)),
        ]
        for expr, expected_aws, match_dt, non_match_dt in cases:
            with self.subTest(expr=expr):
                compiled = compile_utc_cron_to_aws(expr)
                self.assertEqual(compiled.aws_expression, expected_aws)
                self.assertTrue(compiled.matches_utc(match_dt))
                self.assertFalse(compiled.matches_utc(non_match_dt))

    def test_rejects_simultaneous_dom_and_dow(self) -> None:
        with self.assertRaises(ValidationError):
            compile_utc_cron_to_aws("0 5 1 * 1")

    def test_rejects_unsupported_extended_cron_and_field_count(self) -> None:
        for bad in ("0 5 ? * MON", "0 5 L * *", "0 5 * * 1#2", "0 5 * * * *", "60 5 * * *"):
            with self.subTest(bad=bad):
                with self.assertRaises(ValidationError):
                    compile_utc_cron_to_aws(bad)


class TestStrictYamlAndSingleFileLifecycle(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="nession-sched-test-"))
        _write(self.tmp / "config/scheduler.yaml", BASE_GLOBAL)
        _write(
            self.tmp / "schedules/alpha.yaml",
            """version: 1
name: alpha
description: Alpha task
enabled: true
schedule:
  cron: "17 */4 * * *"
  timezone: UTC
target:
  type: workflow_dispatch
  workflow: alpha.yml
  ref: main
""",
        )

    def tearDown(self) -> None:
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_add_change_pause_resume_remove_single_file(self) -> None:
        snap1 = load_desired_snapshot(self.tmp)
        self.assertEqual([s["name"] for s in snap1["schedules"]], ["alpha"])
        digest1 = snap1["schedules"][0]["config_digest"]

        # Add second independent file without touching any central list
        _write(
            self.tmp / "schedules/beta.yaml",
            """version: 1
name: beta
description: Beta task
enabled: false
schedule:
  cron: "23 5 * * 1"
  timezone: UTC
target:
  type: repository_dispatch
  workflow: beta.yml
  event_type: nession-beta-tick
""",
        )
        snap2 = load_desired_snapshot(self.tmp)
        self.assertEqual([s["name"] for s in snap2["schedules"]], ["alpha", "beta"])
        self.assertEqual(snap2["schedules"][0]["config_digest"], digest1)

        # Pause alpha
        _write(
            self.tmp / "schedules/alpha.yaml",
            (self.tmp / "schedules/alpha.yaml").read_text().replace("enabled: true", "enabled: false"),
        )
        snap3 = load_desired_snapshot(self.tmp)
        self.assertFalse(snap3["schedules"][0]["enabled"])
        self.assertNotEqual(snap3["schedules"][0]["config_digest"], digest1)

        # Remove beta
        (self.tmp / "schedules/beta.yaml").unlink()
        snap4 = load_desired_snapshot(self.tmp)
        self.assertEqual([s["name"] for s in snap4["schedules"]], ["alpha"])

    def test_rejects_central_task_list(self) -> None:
        _write(self.tmp / "schedules.json", "[]\n")
        with self.assertRaises(ValidationError):
            load_desired_snapshot(self.tmp)

    def test_rejects_duplicate_yaml_keys_multidoc_anchors_and_unsafe_tags(self) -> None:
        with self.assertRaises(ValidationError):
            load_strict_yaml_text("a: 1\na: 2\n")
        with self.assertRaises(ValidationError):
            load_strict_yaml_text("a: 1\n---\nb: 2\n")
        with self.assertRaises(ValidationError):
            load_strict_yaml_text("a: &x 1\nb: *x\n")
        with self.assertRaises(ValidationError):
            load_strict_yaml_text("a: !!python/object/apply:os.system ['echo hi']\n")

    def test_rejects_non_utc_basename_mismatch_symlink_and_secrets(self) -> None:
        # Non-UTC
        _write(
            self.tmp / "schedules/bad-tz.yaml",
            """version: 1
name: bad-tz
description: Bad tz
enabled: false
schedule:
  cron: "0 5 * * *"
  timezone: America/New_York
target:
  type: workflow_dispatch
  workflow: alpha.yml
  ref: main
""",
        )
        with self.assertRaises(ValidationError):
            load_desired_snapshot(self.tmp)
        (self.tmp / "schedules/bad-tz.yaml").unlink()

        # Secret pattern
        _write(
            self.tmp / "schedules/secret.yaml",
            """version: 1
name: secret
description: "ghp_1234567890abcdefghij1234567890"
enabled: false
schedule:
  cron: "0 5 * * *"
  timezone: UTC
target:
  type: workflow_dispatch
  workflow: alpha.yml
  ref: main
""",
        )
        with self.assertRaises(ValidationError):
            load_desired_snapshot(self.tmp)
        (self.tmp / "schedules/secret.yaml").unlink()

        # Symlink in schedules/
        (self.tmp / "schedules/link.yaml").symlink_to(self.tmp / "schedules/alpha.yaml")
        with self.assertRaises(ValidationError):
            load_desired_snapshot(self.tmp)
        (self.tmp / "schedules/link.yaml").unlink()

    def test_main_target_validation_and_fanout_check(self) -> None:
        wf_dir = self.tmp / "main-wf"
        _write(
            wf_dir / "alpha.yml",
            """name: Alpha
on:
  workflow_dispatch:
    inputs:
      mode:
        required: true
        type: choice
        options: [fast, slow]
""",
        )
        # Missing required input 'mode' must fail
        snap = load_desired_snapshot(self.tmp)
        with self.assertRaises(ValidationError):
            validate_targets_against_main(snap, wf_dir)

        # Provide required input -> passes
        _write(
            self.tmp / "schedules/alpha.yaml",
            """version: 1
name: alpha
description: Alpha task
enabled: true
schedule:
  cron: "17 */4 * * *"
  timezone: UTC
target:
  type: workflow_dispatch
  workflow: alpha.yml
  ref: main
  inputs:
    mode: fast
""",
        )
        snap = load_desired_snapshot(self.tmp)
        verified = validate_targets_against_main(snap, wf_dir)
        self.assertEqual(len(verified), 1)

        # Repository dispatch fanout collision rejected
        _write(
            self.tmp / "schedules/rd-task.yaml",
            """version: 1
name: rd-task
description: RD task
enabled: false
schedule:
  cron: "23 5 * * *"
  timezone: UTC
target:
  type: repository_dispatch
  workflow: rd-one.yml
  event_type: nession-shared-event
""",
        )
        _write(wf_dir / "rd-one.yml", "name: One\non:\n  repository_dispatch:\n    types: [nession-shared-event]\n")
        _write(wf_dir / "rd-two.yml", "name: Two\non:\n  repository_dispatch:\n    types: [nession-shared-event]\n")
        snap = load_desired_snapshot(self.tmp)
        with self.assertRaises(ValidationError):
            validate_targets_against_main(snap, wf_dir)


if __name__ == "__main__":
    unittest.main()
