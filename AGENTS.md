# Nession Scheduler Branch Instructions

This permanent orphan branch (`scheduler`) owns **when** scheduled Nession GitHub Actions run via AWS EventBridge Scheduler and the shared Lambda dispatcher.

`main` remains the sole business-code branch and owns **what/how** runs, workflow authorization, exact-SHA evidence, admission, concurrency, and Run Store writes.

## Core invariants

1. **Parentless orphan branch**: Never merge or rebase from `main`, `staging`, or any other branch. Never push to `main` from scheduler automation.
2. **One schedule = one file**: Every independent schedule is a regular file at `schedules/<task-id>.yaml` where `<task-id>` matches `name`. Never add a central `schedules.json`, task index, or duplicate task list in `config/scheduler.yaml`.
3. **Global config is infrastructure-only**: `config/scheduler.yaml` defines shared AWS/GitHub/SSM settings and global state (`not_deployed` | `disabled` | `enabled`). Global `disabled` overrides per-task `enabled`. `not_deployed` performs zero AWS mutations.
4. **No secrets in Git**: Never commit AWS access keys, GitHub PATs, or decrypted SSM values. Credentials live in protected GitHub environment secrets and AWS SSM Parameter Store `SecureString`.
5. **Validate before mutation**: Run local tests and validation before any AWS reconcile:
   ```bash
   python3 -m unittest discover -s tests -v
   python3 scripts/validate.py
   ```
6. **Least privilege & safe cutover**: All native GitHub `schedule:` triggers on `main` have been removed (#5378). Never enable a new or changed schedule until its `main` workflow entrypoint, authorization, and idempotency are merged and verified.

## Canonical Skill Discovery (Read-Only from `main`)

The canonical operational Skill (`nession-scheduler`) lives on `main` at `.claude/skills/nession-scheduler/SKILL.md` (not duplicated here). From a `scheduler`-only checkout, fetch and read it read-only without merging or rebasing `main`:

```bash
git fetch origin refs/heads/main:refs/remotes/origin/main
git show origin/main:.claude/skills/nession-scheduler/SKILL.md
git show origin/main:.claude/skills/nession-scheduler/references/schedule-lifecycle.md
git show origin/main:.claude/skills/nession-scheduler/references/dispatch-contract.md
git show origin/main:.claude/skills/nession-scheduler/references/verification-and-recovery.md
```

GitHub reference: <https://github.com/BestNathan/nession/blob/main/.claude/skills/nession-scheduler/SKILL.md>

Siblings: `CLAUDE.md -> AGENTS.md` symlink must be preserved (Git mode `120000`). Edit `AGENTS.md`, never the symlink.
