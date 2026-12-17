# Schedule Lifecycle Walkthroughs

All schedule operations happen in isolated worktrees. Never touch the shared root `main` mirror and never merge or rebase `scheduler` from `main`.

## Isolated Worktree Setup

```bash
# Fetch both branches from the shared mirror or an existing worktree
git fetch origin main
git fetch origin refs/heads/scheduler:refs/remotes/origin/scheduler

# Isolated scheduler worktree (parentless orphan branch)
git worktree add -B scheduler /path/to/nession-scheduler-wt origin/scheduler
```

Verify symlink integrity on both branches before committing (`CLAUDE.md -> AGENTS.md`, git mode `120000`).

## 1. Add a Schedule

- **Case A — Existing compatible `main` receiver**:
  1. Confirm the target workflow on `main` declares `workflow_dispatch:` (with exact required inputs) or the unique `repository_dispatch.types` entry.
  2. Create `schedules/<task-id>.yaml` in the `scheduler` worktree (`version: 1`, `name: <task-id>`, `enabled: false` initially if staging first, 5-field UTC `schedule.cron`, `timezone: UTC`, `target`, `delivery`).
  3. Increment `revision` in `config/scheduler.yaml`.
  4. Run `python3 -m unittest discover -s tests -v` and `python3 scripts/validate.py --main-workflows /path/to/main/.github/workflows`.
  5. Push to `scheduler`, verify `Automation / Scheduler Reconcile` receipt, then enable (`enabled: true`, next `revision`) and verify a live delivery run on `main`.
- **Case B — New or changed `main` receiver**:
  1. Open a focused `main` PR adding/updating the workflow entrypoint, authorization guard, admission/idempotency logic, and negative self-tests.
  2. Pass all required Gates (`workflow-conventions`, `workflow-actionlint`, `run-store-inventory`, `agent-workflow-telemetry`, etc.) and merge to `main`.
  3. Follow Case A on `scheduler` once `main` contains the merged receiver.

## 2. Change Cadence or Inputs

1. If `target.inputs` or `target.event_type` changes, merge the `main` receiver PR first.
2. Edit only `schedules/<task-id>.yaml` (keep `timezone: UTC` and valid 5-field cron supported by `scripts/scheduler_core.py`).
3. Increment `revision` in `config/scheduler.yaml`, validate locally against `main`, push to `scheduler`, and inspect the reconcile receipt.
4. For bounded short-cycle live validation, use a staggered `M/15 * * * *` or `M/20 * * * *` cadence for a single tick and **immediately** restore the formal cron in the next monotonic revision (including on failure).

## 3. Pause, Resume, and Global Pause

- **Single schedule pause/resume**: set `enabled: false` (or `enabled: true`) in `schedules/<task-id>.yaml`, bump `revision`, push to `scheduler`, and verify `actual_state.<task-id>.state` in the reconcile receipt.
- **Global pause**: set `state: disabled` or `maintenance_lock: true` in `config/scheduler.yaml` (or run `python3 scripts/reconcile.py emergency-disable --persist` with authorized AWS credentials), bump `revision`, and push. Global `disabled` / `maintenance_lock: true` overrides every per-file `enabled: true` flag.

## 4. Remove a Schedule

1. Set `enabled: false` in `schedules/<task-id>.yaml`, bump `revision`, push to `scheduler`, and verify readback `DISABLED`.
2. Delete `schedules/<task-id>.yaml`, bump `revision`, push to `scheduler`, and verify the reconcile receipt shows the owned EventBridge schedule deleted while shared Lambda/IAM/SSM/DLQ resources remain intact.
3. Only after step 2 is confirmed, remove any obsolete `repository_dispatch` type or receiver branch on `main` via a normal `main` PR.

## 5. Rollback

- Use a **forward** Git commit on `scheduler` (`git revert <bad-sha>` and ensure `config/scheduler.yaml` `revision` is strictly greater than the deployed revision) and push.
- Never force-push `scheduler` (blocked by Ruleset `29708116`) and never run `reconcile.py destroy` for an ordinary rollback.
