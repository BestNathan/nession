#!/usr/bin/env python3
"""Read-only scheduling health and AWS status inspector.

Separately reports desired config state, actual AWS schedule state, and
Scheduler vs Lambda failure DLQ depths without conflating disabled, not_deployed,
missing, or failed states.
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

from reconcile import _boto3_clients, _extract_digest, list_all_schedules
from scheduler_core import ROOT, ValidationError, load_desired_snapshot


def inspect_status(
    snapshot: dict[str, Any],
    clients: dict[str, Any] | None = None,
) -> dict[str, Any]:
    g = snapshot["global"]
    aws = g["aws"]
    if g["state"] == "not_deployed" or clients is None:
        return {
            "global_state": g["state"],
            "maintenance_lock": g["maintenance_lock"],
            "snapshot_digest": snapshot["snapshot_digest"],
            "aws_status": "not_deployed",
            "schedules": [
                {
                    "name": s["name"],
                    "desired_enabled": s["effective_enabled"],
                    "cron": s["schedule"]["cron"],
                    "aws_state": "NOT_DEPLOYED",
                    "drift": False,
                }
                for s in snapshot["schedules"]
            ],
            "dlq": {"scheduler_dlq_messages": None, "lambda_dlq_messages": None},
        }

    group = aws["schedule_group"]
    sched_client = clients["scheduler"]
    sqs = clients["sqs"]
    actual = {
        i["Name"]: sched_client.get_schedule(Name=i["Name"], GroupName=group)
        for i in list_all_schedules(sched_client, group)
    }

    rows: list[dict[str, Any]] = []
    for s in snapshot["schedules"]:
        detail = actual.get(s["aws_schedule_name"])
        if detail is None:
            rows.append({
                "name": s["name"],
                "desired_enabled": s["effective_enabled"],
                "cron": s["schedule"]["cron"],
                "aws_state": "MISSING",
                "drift": True,
            })
        else:
            expected_state = "ENABLED" if s["effective_enabled"] else "DISABLED"
            actual_digest = _extract_digest(detail)
            drift = (
                detail.get("State") != expected_state
                or detail.get("ScheduleExpression") != s["schedule"]["aws_expression"]
                or actual_digest != s["config_digest"]
            )
            rows.append({
                "name": s["name"],
                "desired_enabled": s["effective_enabled"],
                "cron": s["schedule"]["cron"],
                "aws_state": detail.get("State"),
                "actual_digest": actual_digest,
                "desired_digest": s["config_digest"],
                "drift": drift,
            })

    def _queue_depth(name: str) -> int | None:
        try:
            url = sqs.get_queue_url(QueueName=name)["QueueUrl"]
            attrs = sqs.get_queue_attributes(
                QueueUrl=url, AttributeNames=["ApproximateNumberOfMessages"]
            )["Attributes"]
            return int(attrs.get("ApproximateNumberOfMessages", 0))
        except Exception:
            return None

    return {
        "global_state": g["state"],
        "maintenance_lock": g["maintenance_lock"],
        "snapshot_digest": snapshot["snapshot_digest"],
        "aws_status": "inspected",
        "region": aws["region"],
        "schedules": rows,
        "dlq": {
            "scheduler_dlq_messages": _queue_depth(aws["scheduler_dlq"]),
            "lambda_dlq_messages": _queue_depth(aws["lambda_dlq"]),
        },
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--profile")
    args = parser.parse_args(argv)

    try:
        snapshot = load_desired_snapshot(args.root, allow_empty=True)
        g = snapshot["global"]
        clients = None if g["state"] == "not_deployed" else _boto3_clients(g["aws"]["region"], args.profile)
        report = inspect_status(snapshot, clients)
    except (ValidationError, Exception) as exc:
        print(f"STATUS ERROR: {exc}", file=sys.stderr)
        return 1

    print(json.dumps(report, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
