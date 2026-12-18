---
name: nession-scheduler
description: Use when designing, adding, changing, pausing, resuming, removing, debugging, or verifying scheduled GitHub Actions and AWS EventBridge Scheduler infrastructure on the permanent scheduler orphan branch. Not for product Timer features or one-time ephemeral Tasks (use nession-task).
---

# Nession Scheduler Lifecycle

This Skill owns the **operational lifecycle of scheduled GitHub Actions** on `BestNathan/nession`. All periodic triggers are owned by the permanent, parentless orphan branch `scheduler` and executed by AWS EventBridge Scheduler + the shared Lambda dispatcher (`nession-github-dispatcher`) in `ap-southeast-2`.

- **`scheduler` orphan branch** owns **when** schedules fire: `config/scheduler.yaml`, one `schedules/<task-id>.yaml` per schedule, `aws/dispatcher.py`, `scripts/validate.py`, `scripts/reconcile.py`, `scripts/status.py`, and `.github/workflows/automation-scheduler-reconcile.yml`.
- **`main` branch** owns **what/how** runs: receiving workflows under `.github/workflows/`, business authorization, admission, idempotency, concurrency, Run Store writes, and `scripts/scheduler-contract.mjs` (enforced by the `workflow-conventions` Gate — zero native `schedule:` triggers permitted on `main`).

Load companion Skills when crossing boundaries:
- `nession-workflows`: workflow taxonomy, receiving contract design, and cross-workflow boundaries.
- `nession-cicd`: `main` PR/CI/release flow vs `scheduler`-only isolated worktrees.
- `nession-development`: isolated worktrees and normal protected `main` PR flow.
- `nession-task`: one-time ephemeral CI tasks (not recurring schedules).

## 1. Decision Tree (Choose the Right Branch Order)

| Operation | Required Sequence |
|---|---|
| **Add schedule (existing compatible `main` receiver)** | Create `schedules/<task-id>.yaml` in an isolated `scheduler` worktree, validate against `main`, bump `revision`, push to `scheduler`, verify reconcile readback + live delivery. |
| **Add/change schedule (new or changed `main` receiver)** | **1.** Merge `main` PR first (receiver event contract, authorization, admission, idempotency, negative tests, passing Gates). **2.** Add/update `schedules/<task-id>.yaml` on `scheduler` with bumped `revision`, verify reconcile + live delivery. |
| **Change cadence / inputs** | If inputs/event_type change, merge `main` PR first. Update `schedules/<task-id>.yaml` on `scheduler`, validate, bump `revision`, push, verify readback. |
| **Pause / Resume one schedule** | Flip `enabled: false` / `enabled: true` in `schedules/<task-id>.yaml`, bump `revision`, push to `scheduler`, verify AWS `GetSchedule` readback. |
| **Global emergency pause** | Set `state: disabled` or `maintenance_lock: true` in `config/scheduler.yaml` (or run `reconcile.py emergency-disable --persist`), bump `revision`, push to `scheduler`. |
| **Remove schedule** | **1.** Disable on `scheduler` (`enabled: false`), push, and verify AWS readback `DISABLED`. **2.** Delete `schedules/<task-id>.yaml` on `scheduler`, bump `revision`, push, verify owned schedule deleted. **3.** Only then remove any obsolete `main` receiver entrypoint via a `main` PR. |
| **Rollback** | Forward commit (`git revert <sha>` + monotonic `revision` bump) on `scheduler` and push. **Never** force-push, rewrite history, or run `destroy` for an ordinary rollback. |

For detailed walkthroughs see [schedule-lifecycle.md](references/schedule-lifecycle.md).

## 2. Hard Invariants

1. **Zero native `schedule:` on `main`**: `NATIVE_SCHEDULE_MIGRATION_ALLOWLIST` in `scripts/scheduler-contract.mjs` is empty. Never add `on.schedule` to any `main` workflow or resurrect retired scheduled workflows.
2. **One schedule = one file**: Every independent schedule is a regular file `schedules/<task-id>.yaml` where `name` equals the filename stem. Never create a central task list or duplicate schedule inventory in `config/scheduler.yaml` or `main`.
3. **Never merge or rebase `scheduler` from `main`**: `scheduler` is a parentless orphan branch protected by GitHub Ruleset (`deletion`, `non_fast_forward`, no bypass actors). Always work in a dedicated isolated worktree (`git worktree add <path> origin/scheduler`).
4. **Least-privilege dispatch**: Choose `workflow_dispatch` (pinned `ref: main`, `/nession/scheduler/github-workflow-dispatch-token`, `Actions: write`) vs `repository_dispatch` (`/nession/scheduler/github-repository-dispatch-token`, `Contents: write`, strictly for privileged Run Store writers that forbid `workflow_dispatch`). See [dispatch-contract.md](references/dispatch-contract.md).
5. **No secrets, no blind retries, no exactly-once claim**: Never commit credentials or log tokens; never blindly retry ambiguous GitHub POST timeouts; receiving workflows must remain idempotent under at-least-once delivery.
6. **Explicit scope for live AWS mutation**: Documentation-only edits (`AGENTS.md`, `README.md`) on `scheduler` do not trigger `Automation / Scheduler Reconcile` (excluded by `paths:`). Any change to `config/`, `schedules/`, `aws/`, or `scripts/` mutates AWS on push and requires explicit task authorization.

## 3. Verification & Recovery

Before pushing to `scheduler` or `main`, run the canonical validators owned by code:

```bash
# In isolated scheduler worktree:
python3 -m unittest discover -s tests -v
python3 scripts/validate.py --main-workflows /path/to/main/.github/workflows

# In isolated main worktree:
./gates/run workflow-conventions instruction-contract
node scripts/scheduler-contract.mjs check --scheduler-dir /path/to/scheduler-worktree
```

Always distinguish four separate facts:
1. **Plan / dry-run** (`reconcile.py plan` — zero AWS mutations).
2. **Apply / readback** (`Automation / Scheduler Reconcile` receipt artifact — `status: reconciled`, `unmanaged_schedules: []`, exact `ENABLED`/`DISABLED` counts).
3. **Dispatch accepted** (Lambda HTTP 204 / GitHub Actions Run ID created on `main`).
4. **Business outcome** (target `main` workflow conclusion and domain receipt).

For receipt inspection, missed/duplicate tick triage, DLQ handling, and safe recovery see [verification-and-recovery.md](references/verification-and-recovery.md).
