#!/usr/bin/env python3
"""Validate scheduler branch config, schedules/*.yaml, cron compilation, and main targets."""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from scheduler_core import (
    ROOT,
    ValidationError,
    load_desired_snapshot,
    validate_targets_against_main,
)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT, help="Scheduler branch root")
    parser.add_argument("--main-workflows", type=Path, help="Path to main .github/workflows directory")
    parser.add_argument("--allow-empty", action="store_true", help="Explicitly allow empty schedules/")
    args = parser.parse_args(argv)

    try:
        snapshot = load_desired_snapshot(args.root, allow_empty=args.allow_empty)
        targets = None
        if args.main_workflows is not None:
            targets = validate_targets_against_main(snapshot, args.main_workflows)
    except ValidationError as exc:
        print(f"VALIDATION ERROR: {exc}", file=sys.stderr)
        return 1

    output = {
        "status": "valid",
        "global_state": snapshot["global"]["state"],
        "revision": snapshot["global"]["revision"],
        "maintenance_lock": snapshot["global"]["maintenance_lock"],
        "schedule_count": len(snapshot["schedules"]),
        "snapshot_digest": snapshot["snapshot_digest"],
        "schedules": [
            {
                "name": s["name"],
                "aws_schedule_name": s["aws_schedule_name"],
                "cron": s["schedule"]["cron"],
                "aws_expression": s["schedule"]["aws_expression"],
                "enabled": s["enabled"],
                "effective_enabled": s["effective_enabled"],
                "target_type": s["target"]["type"],
                "workflow": s["target"]["workflow"],
                "config_digest": s["config_digest"],
            }
            for s in snapshot["schedules"]
        ],
    }
    if targets is not None:
        output["verified_main_targets"] = targets
    print(json.dumps(output, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
