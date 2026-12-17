# Verification, Receipts, and Failure Recovery

## 1. Local & CI Validation Commands

Run these deterministic checks before pushing:

```bash
# On isolated scheduler worktree (zero AWS calls)
python3 -m unittest discover -s tests -v
python3 scripts/validate.py --main-workflows /path/to/main/.github/workflows
python3 scripts/reconcile.py plan --main-workflows /path/to/main/.github/workflows

# On isolated main worktree
./gates/run workflow-conventions workflow-actionlint instruction-contract
node scripts/scheduler-contract.mjs check --scheduler-dir /path/to/scheduler-worktree
```

Note: `Automation / Scheduler Reconcile` triggers on `push` to `scheduler` **only** for paths under `config/**`, `schedules/**`, `schema/**`, `aws/**`, `scripts/**`, `tests/**`, and `.github/workflows/automation-scheduler-reconcile.yml`. Documentation-only pushes (`AGENTS.md`, `README.md`) do not trigger AWS reconciliation.

## 2. Reading Reconcile Receipts & Provenance

Every `Automation / Scheduler Reconcile` run uploads a redacted artifact `scheduler-reconcile-receipt-<run_id>-<attempt>` containing `scheduler-reconcile-receipt.json`. Verify:

- `status == "reconciled"`, `region == "ap-southeast-2"`, `account_id_redacted == "***9927"`
- `scheduler_sha` matches the exact pushed `scheduler` commit
- `unmanaged_schedules == []`
- `actual_state.<task>.state` (`ENABLED` / `DISABLED`) and `expression` (`cron(...)`, `timezone: UTC`) match desired configs
- `ssm_parameters` confirms both tokens exist as `SecureString` (never plaintext values)

For `main`-side delivery proof, inspect the actual GitHub Actions run (`gh run list --workflow <file> --event workflow_dispatch|repository_dispatch`) and confirm:
1. Run exists on `head_branch: main` with the expected `event` and `createdAt` matching the UTC tick.
2. Target job entered the intended scheduled mode (e.g., `history-inventory` vs `ingest`, `mode=admission`, `wake_mode=scheduled_scan`).
3. Domain receipt / Run Store CAS / artifact matches expected business outcome.

## 3. Missed Ticks, Duplicate Ticks, and DLQ Triage

| Symptom | Where to Inspect | Safe Recovery |
|---|---|---|
| **Schedule did not fire** | Reconcile receipt (`actual_state.<task>.state`, `maintenance_lock`, `global_state`), EventBridge `nession-scheduler-dlq`, Lambda `nession-dispatcher-failure-dlq`, `python3 scripts/status.py`. | Fix IAM/SSM/config defect on `scheduler` via forward commit. Do not auto-replay stale DLQ messages; let the next valid UTC tick or an explicit authorized manual dispatch run. |
| **Dispatch returned HTTP 401/403/422** | Lambda logs (redacted status), `main` workflow `on:` inputs / `repository_dispatch.types`, PAT expiration in GitHub Environment `scheduler-aws`. | Rotate expired fine-grained PAT in `scheduler-aws` secrets and rerun `Automation / Scheduler Reconcile` to sync SSM `SecureString`; or fix `main` receiver contract via PR first. |
| **Workflow entered wrong mode or failed guard** | Target `main` run logs (e.g., `validateInventoryContext`, `attestScheduledDispatch`, `wake_mode`). | Roll back affected schedule to `enabled: false` on `scheduler` (forward revision), fix `main` receiver + negative tests via PR, then re-validate with a bounded short-cycle tick and restore formal cron. |
| **Suspected duplicate execution** | Compare `gh run list` timestamps, `slot_id`, concurrency groups, and Run Store CAS commits. | Never bypass concurrency or CAS; verify no native `schedule:` was reintroduced on `main` (`scripts/scheduler-contract.mjs check`). |
