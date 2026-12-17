# Nession AWS EventBridge Scheduler (`scheduler` orphan branch)

This permanent, parentless orphan branch owns **when** scheduled Nession GitHub Actions run.
`main` owns **what/how** runs, authorization, exact-SHA evidence, admission, concurrency, and Run Store writes.

## Canonical Lifecycle Skill (`main`)

The single canonical operational Skill for adding, changing, pausing, resuming, removing, debugging, and verifying schedules is maintained on `main` at [`.claude/skills/nession-scheduler/SKILL.md`](https://github.com/BestNathan/nession/blob/main/.claude/skills/nession-scheduler/SKILL.md) (do not duplicate it onto `scheduler` or merge/rebase `main` into `scheduler`). From a `scheduler`-only checkout, inspect it read-only:

```bash
git fetch origin refs/heads/main:refs/remotes/origin/main
git show origin/main:.claude/skills/nession-scheduler/SKILL.md
```

## Architecture

```text
scheduler (orphan branch)           main (business execution)
  config/scheduler.yaml               existing Workflow event adapters
  schedules/<task>.yaml               existing domain planners / Gates
  aws/dispatcher.py                   existing jobs, Receipts and Stores
  scripts/ + tests/
         |
         | trusted push on scheduler -> validate / plan / apply / readback
         v
   AWS EventBridge Scheduler (dedicated group: nession-scheduler; N schedules)
         | scoped IAM invoke (confused-deputy SourceAccount + SourceArn)
         v
   Lambda dispatcher (nession-github-dispatcher; compiled immutable allowlist)
         | SSM SecureString (scoped by API type), pinned BestNathan/nession
         | workflow_dispatch (Actions:write) OR repository_dispatch (Contents:write)
         v
   GitHub main -> existing admission / reconcile / business execution
         | GitHub Run identity + domain receipt
         v
   Read-only scheduling health / operational evidence
```

## Single-File Schedule Lifecycle

One independent schedule = one regular file `schedules/<task-id>.yaml`.
There is **no** central `schedules.json` or checked-in task index.

- **Add**: create `schedules/<task-id>.yaml` (`name` must match basename), verify target exists on `main`, run tests + `validate.py`, push to `scheduler`.
- **Change**: edit `schedules/<task-id>.yaml`, run tests + `validate.py`, push to `scheduler`.
- **Pause / Resume**: set `enabled: false` or `enabled: true` in `schedules/<task-id>.yaml` and push. Global `state: disabled` or `maintenance_lock: true` in `config/scheduler.yaml` overrides all per-file `enabled` flags.
- **Remove**: delete `schedules/<task-id>.yaml` and push. Reconcile disables the owned schedule, verifies it is disabled, then deletes only that owned schedule (shared Lambda, IAM, SSM, DLQs, and logs remain intact).

## Global States (`config/scheduler.yaml`)

| State | Behavior |
|---|---|
| `not_deployed` | Zero AWS API calls or mutations; safe before authorized AWS bootstrap. Not a teardown. |
| `disabled` | Reconciles IAM, SQS DLQs, Lambda, and EventBridge schedules, keeping every schedule `DISABLED`. |
| `enabled` | Reconciles resources and enables schedules whose individual YAML sets `enabled: true` (unless `maintenance_lock: true`). |

## Authorized AWS Bootstrap

AWS access is **not** granted automatically. Before moving `config/scheduler.yaml` from `not_deployed` to `disabled`:

1. Confirm the AWS **12-digit Account ID** and **assigned Region** (verify AWS Project SCPs; do not assume `ap-southeast-2` or another project's region).
2. Create a protected GitHub Environment `scheduler-aws` restricted **only** to branch `scheduler`.
3. Choose AWS deployment authentication:
   - **Preferred (GitHub OIDC)**: deploy `aws/oidc-bootstrap.yml` in the confirmed account/region with `EnvironmentName=scheduler-aws`, and store the resulting role ARN in environment variable `NESSION_AWS_DEPLOY_ROLE_ARN`.
   - **Scoped AK/SK fallback**: attach `aws/deployer-iam-policy.example.json` (with exact account ID and region substituted) to a dedicated IAM user (never root, never `AdministratorAccess`), and store `NESSION_AWS_ACCESS_KEY_ID` and `NESSION_AWS_SECRET_ACCESS_KEY` in the `scheduler-aws` environment secrets.
4. Create **separate** GitHub fine-grained PATs restricted strictly to `BestNathan/nession`:
   - `NESSION_GITHUB_WORKFLOW_DISPATCH_TOKEN` (`Actions: write` only) -> synced to `/nession/scheduler/github-workflow-dispatch-token`
   - `NESSION_GITHUB_REPOSITORY_DISPATCH_TOKEN` (`Contents: write` only, used only for already main-only `repository_dispatch` trust boundaries) -> synced to `/nession/scheduler/github-repository-dispatch-token`
   - Do not combine both scopes into one universal token by default.
5. Set `aws.account_id`, `aws.region`, `state: disabled`, and `revision: 1` in `config/scheduler.yaml`, push to `scheduler`, and verify readback.

## Operational CLI Commands

```bash
# Validate config, schema, cron compilation, and (optionally) main workflow targets
python3 scripts/validate.py --main-workflows /path/to/main/.github/workflows

# Dry-run plan (zero AWS mutations)
python3 scripts/reconcile.py plan --main-workflows /path/to/main/.github/workflows

# Full-state reconcile (requires confirmed account/region and state != not_deployed)
python3 scripts/reconcile.py reconcile --main-workflows /path/to/main/.github/workflows

# Read-only status & health inspection
python3 scripts/status.py

# Emergency disable (disables schedules AND persists maintenance_lock=true / state=disabled)
python3 scripts/reconcile.py emergency-disable --persist

# Guarded destroy (requires all schedules already disabled + explicit confirmation)
python3 scripts/reconcile.py destroy --confirm-destroy
```

## Rollback, Emergency Pause, and Incident Handling

- **Ordinary rollback**: `git revert <bad-sha>` on `scheduler` and push. Reconcile converges AWS back to the prior known-good package and schedule state. **Never** run `destroy` for an ordinary rollback.
- **Emergency pause**: run `emergency-disable --persist` (or set `maintenance_lock: true` / `state: disabled` in `config/scheduler.yaml` and push). Persisting desired state ensures the next unrelated push cannot silently re-enable schedules.
- **Credential expiry / rotation**: rotate the fine-grained PAT in GitHub environment secrets and run `reconcile` (reconcile syncs the updated SecureString to SSM without logging plaintext). Monitor token expiry dates in operational checklists.
- **GitHub outage / DLQ triage**:
  - **Scheduler SQS DLQ (`nession-scheduler-dlq`)**: pre-delivery EventBridge failures (IAM invoke errors, throttling).
  - **Lambda async failure destination (`nession-dispatcher-failure-dlq`)**: runtime dispatcher failures (SSM error, GitHub 4xx/5xx, timeout).
  - **Never** blindly retry an ambiguous GitHub POST timeout or auto-replay DLQs. Verify whether the target GitHub Actions run started; rely on the next scheduled domain reconcile when semantically valid.
- **Verification**: Distinguish (1) AWS configured/enabled (`GetSchedule` readback), (2) GitHub dispatch accepted (HTTP 204 / Run ID), and (3) Main workflow & domain receipt completed.
