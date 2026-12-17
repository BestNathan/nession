---
title: "AWS EventBridge Scheduler orphan branch and dispatch contract"
description: "Permanent parentless scheduler orphan branch, one-YAML-per-schedule config, OIDC-reconciled AWS EventBridge Scheduler and shared Lambda dispatcher replacing native GitHub Actions crons"
topic: workflows
categories: ["architecture","ci","security","workflows"]
status: verified
created_at: 2026-12-17T08:20:00Z
updated_at: 2026-12-17T08:20:00Z
sources: ["https://github.com/BestNathan/nession/blob/01dfc3b1432a4fead92167e598d03508840f826a/scripts/scheduler-contract.mjs","https://github.com/BestNathan/nession/blob/f8592525a3c5207ca87806c661f06f05cf1de36a/README.md","https://github.com/BestNathan/nession/blob/f8592525a3c5207ca87806c661f06f05cf1de36a/config/scheduler.yaml","https://github.com/BestNathan/nession/issues/5378","https://github.com/BestNathan/nession/pull/5450"]
---

# AWS EventBridge Scheduler orphan branch and dispatch contract

## Decision

All periodic GitHub Actions scheduling on `BestNathan/nession` is owned by the permanent parentless orphan branch `scheduler` and executed by AWS EventBridge Scheduler + a shared Python Lambda dispatcher (`nession-github-dispatcher`) in `ap-southeast-2` (account `***9927`), rather than native GitHub Actions `on.schedule` triggers on `main` (#5378).

- **`main` owns business code and receiving contracts only**: zero native `schedule:` blocks remain on `main` (`NATIVE_SCHEDULE_MIGRATION_ALLOWLIST` is empty in `scripts/scheduler-contract.mjs`, enforced by `workflow-conventions` Gate).
- **`scheduler` owns schedule definitions and AWS infrastructure reconciliation**: parentless root commit `19288fb814e7259e50077c10bd3ec403aa65a1fe`, protected by GitHub Ruleset `29708116` (`deletion`, `non_fast_forward`, no bypass actors), reconciled on push by `.github/workflows/automation-scheduler-reconcile.yml` using the `scheduler`-only GitHub Environment `scheduler-aws` and AWS OIDC role `nession-scheduler-github-deployer`.
- **One YAML file per independent schedule** under `schedules/<name>.yaml` (no central task list). Every file uses strict YAML validation and lossless 5-field UTC cron → AWS 6-field UTC cron compilation (`scripts/scheduler_core.py`).

## Dispatch security & least privilege

- **Separated GitHub dispatch PATs in AWS SSM SecureString**:
  - `/nession/scheduler/github-workflow-dispatch-token` (`Actions: write` only) for `workflow_dispatch` schedules pinned strictly to `ref: main`.
  - `/nession/scheduler/github-repository-dispatch-token` (`Contents: write` only) for `repository_dispatch` schedules targeting privileged Run Store writers (`metrics-repository`, `metrics-repository-analytics`, `metrics-agent-recovery`, `metrics-agent-hourly`, `deploy-identity-ingest`, `acceptance-e2e-failure-bug`, `ci-run-store-integrity-audit`, `ci-run-store-anchor`), which continue to forbid `workflow_dispatch`.
- **Fail-closed Lambda dispatcher (`aws/dispatcher.py`)**: validates schedule ARN, digest, enabled state, monotonic revision/timestamp skew, and payload schema; uses bounded HTTP timeout with no blind POST retry; never logs secret tokens or raw error bodies.
- **Full-state reconciler (`scripts/reconcile.py`)**: manages only `nession-` prefixed schedules in group `nession-scheduler`, fails closed on unmanaged collisions or stale HEAD, and emits redacted JSON receipts with full AWS readback.

## Context and evidence

- Main receiving contracts merged in PR #5395 (`f40ef595faa96d0d712547668d3f0280b2c55640`), PR #5400 (`99d9a37d9128a6abcc8b8e28244319718a447563`), and PR #5437 (`33f9db5df241e83f53a760140923636f7e23c1d2`).
- Staged live AWS rollout across Waves A, B, C1, C2, and C3 verified all 20/20 schedules via real EventBridge → Lambda → GitHub `main` deliveries, reaching `20 ENABLED / 0 DISABLED` at formal UTC crons on `scheduler@f8592525a3c5207ca87806c661f06f05cf1de36a` (Reconcile Run `49998895961`).
- Wave D cutover PR #5450 (`01dfc3b1432a4fead92167e598d03508840f826a`) removed all 19 native `schedule:` blocks from `main` and emptied `NATIVE_SCHEDULE_MIGRATION_ALLOWLIST`.

## Related knowledge

- [Nession GitHub Actions workflow domains and trust boundaries](nession-github-actions-workflow-domains-and-trust-boundaries.md) — workflow ownership, privilege boundaries, and main-owned receiving contracts.
- [Nession instruction architecture and knowledge ownership](../engineering/nession-instruction-architecture-and-knowledge-ownership.md) — orphan branch governance and executable Gate ownership.

## Limits / when to revisit

- Adding or changing a scheduled workflow requires keeping the `scheduler` orphan branch YAML target (`workflow_dispatch` inputs or `repository_dispatch` `event_type`) aligned with `main` `.github/workflows/*.yml`; `scripts/scheduler-contract.mjs check` validates cross-branch alignment when `origin/scheduler` is present.
- Emergency pause of all schedules is performed by setting `state: disabled` (with a monotonic `revision` bump) in `scheduler:config/scheduler.yaml` and pushing to `scheduler`.
