# Dispatch Contract & Least-Privilege Boundaries

Canonical executable owners:
- `scheduler` branch: `schema/schedule.schema.json`, `scripts/scheduler_core.py`, `scripts/validate.py`, `aws/dispatcher.py`
- `main` branch: `scripts/scheduler-contract.mjs`, `scripts/run-store-inventory.mjs`, `scripts/lib/metrics-repository-contract.mjs`, `scripts/agent-telemetry-reconcile.mjs`

## 1. UTC Cron Compilation

- Every schedule declares a standard 5-field UTC cron (`minute hour dom month dow`) with `timezone: UTC`.
- `scripts/scheduler_core.py` compiles 5-field UTC cron losslessly to AWS EventBridge Scheduler 6-field UTC `cron(...)` expressions and rejects simultaneous day-of-month + day-of-week, non-UTC timezones, extended macros (`@hourly`), YAML anchors, duplicate keys, symlinks, and secret-like fields.
- Never hand-write AWS 6-field `cron(...)` strings in `schedules/*.yaml`.

## 2. `workflow_dispatch` vs `repository_dispatch` Selection

| Target Type | When to Use | Credential Boundary | Main-Side Guard |
|---|---|---|---|
| `workflow_dispatch` | Standard read-only audits, admission checks, reconcilers, and workflows that already permit owner `workflow_dispatch` | `/nession/scheduler/github-workflow-dispatch-token` (`Actions: write` only on `BestNathan/nession`) | Pinned `ref: main` only; fixed reviewed `inputs` only (e.g. `wake_mode: scheduled_scan`, `mode: admission`, `action: plan`/`reconcile`). Never accept arbitrary refs, SHAs, or commands. |
| `repository_dispatch` | Privileged Run Store writers and Store-root auditors/anchors that **forbid** `workflow_dispatch` (`metrics-repository`, `metrics-repository-analytics`, `metrics-agent-telemetry`, `deploy-identity-ingest`, `acceptance-e2e-failure-bug`, `store-run-store-integrity-audit`, `store-run-store-anchor`) | `/nession/scheduler/github-repository-dispatch-token` (`Contents: write` only on `BestNathan/nession`) | Unique `event_type` per schedule (1:1 fanout enforced by `validate.py` and `scheduler-contract.mjs`), `github.ref == 'refs/heads/main'`, owner actor/sender attestation, and strict `client_payload` schema (`version: 1`, `schedule_id`, `scheduled_time`, `slot_id`). |

Never combine both PAT scopes into one universal token, and never add `workflow_dispatch` to a privileged Metrics/Store writer that forbids it.

## 3. Dispatcher & Delivery Guarantees

- **At-least-once, not exactly-once**: AWS EventBridge Scheduler + Lambda provide at-least-once delivery. Receiving workflows on `main` must remain idempotent (e.g., Run Store CAS, deduplicated fingerprint/slot checks, read-only audits).
- **No blind POST retry**: `aws/dispatcher.py` uses a bounded HTTP timeout and never blindly retries an ambiguous GitHub POST timeout, preventing duplicate dispatches.
- **Fail-closed validation**: `aws/dispatcher.py` validates schedule ARN, compiled config digest, enabled state, clock skew, and `SecureString` SSM parameter type before calling GitHub; error bodies are sanitized so tokens never appear in CloudWatch logs or receipts.
- **Cross-branch target validation**: `scripts/validate.py --main-workflows <main>/.github/workflows` (on `scheduler`) and `node scripts/scheduler-contract.mjs check --scheduler-dir <scheduler-wt>` (on `main`) verify every schedule target still matches live `main` workflows with 1:1 `repository_dispatch` fanout.
