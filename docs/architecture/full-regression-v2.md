# Full Regression V2 Architecture

Owner: Issue #4580 (`scripts/e2e-full-v2-controller.mjs` and `scripts/lib/full-regression-v2/`).

Full Regression V2 converges Main periodic health, Staging early discovery,
Production release qualification, authorized manual checks, and fix-SHA
verification behind one durable, SHA-pinned controller contract while keeping
`E2E / Full Regression` (`.github/workflows/e2e-full-regression.yml`) as the
single canonical read-only executor.

Ordinary PRs, Issue completion, and `main` convergence remain diff-scoped
(`#3465`) and never wait for Full Regression.

## 1. Module Ownership

| Module | Responsibility | Reuses |
| --- | --- | --- |
| `scripts/lib/full-regression-v2/schema.mjs` | Versioned request, execution, and qualification schemas; deterministic IDs; purpose authorization; release qualification gate (`SC-01`) | Pure |
| `scripts/lib/full-regression-v2/schedule.mjs` | Main 12h / Staging 2h defaults and validated overrides, attestation/ancestry eligibility, cross-purpose in-flight dedup, waiter attachment, priority queue with release-burst/aging fairness, and non-blocking ordinary Gate suite check (`SC-02`) | `scripts/e2e-regression-policy.mjs` |
| `scripts/lib/full-regression-v2/reconcile.mjs` | Execution state machine, write-ahead outbox reservation, lease/fencing tokens, lost-ack adoption, crash-before/after recovery, truncated/ambiguous inventory blocking, bounded infra retries, and Store CAS path helpers (`SC-03`) | Pure |
| `scripts/lib/full-regression-v2/release.mjs` | Exact-SHA release ensure-and-wait qualification wrapper rejecting schedule-only, staging-targeted, prior-SHA, skipped, missing/expired artifact, and failed runs (`SC-05`) | `scripts/main-full-release-gate.mjs` |
| `scripts/lib/full-regression-v2/failure-intake.mjs` | Authenticated observation intake across `main_periodic`, `staging_periodic`, `production_release`, `repair_verify`, and explicitly authorized `manual` scope; non-Pass classification; flaky escalation thresholds; expired-claim recovery; existing Bug correlation; and fix-SHA verification loop (`SC-06`) | `scripts/e2e-failure-admission.mjs` |
| `scripts/lib/full-regression-v2/projection.mjs` | Read-only operational evidence projection distinguishing Actions conclusion from actual Full verdict, plus bounded-enum metric series rejecting high-cardinality labels (`SC-09`) | Pure |
| `scripts/e2e-full-v2-controller.mjs` | Thin CLI entrypoint (`self-test`, `shadow-plan`, `project`, `classify-failure`, `ensure-release`) | All modules above |

## 2. Schemas and State Machines

- **Request identity**: `request_id = sha256(schema_version, kind, purpose, sourceEventIdentity)`.
  Branch names are never execution identities; `target_sha` must be 40-hex.
- **Execution identity**: `execution_id = sha256(repository, target_sha, suite_contract_id, runtime_profile, force_generation)`.
- **Purposes**: `main_periodic`, `staging_periodic`, `production_release`, `manual`, `repair_verify`.
- **Priority order**: `production_release (400) > repair_verify (300) > manual (200) > staging_periodic / main_periodic (100)`, oldest-first within class.
- **Request states**: `requested -> admitted | attached -> waiting -> satisfied | failed | superseded | blocked`.
- **Execution states**: `queued -> dispatching -> dispatched -> running -> ingesting -> completed | retry_wait | blocked`.
- **Terminal outcomes**: `pass`, `fail`, `flaky`, `infra_error`, `cancelled`, `not_executed`, `incomplete` (immutable once recorded).
- **Operational verdicts**: `NOT_DUE`, `IN_FLIGHT`, `NOT_EXECUTED`, `PASS`, `FAIL`, `FLAKY`, `INFRA_ERROR`, `BLOCKED`.
- **Store CAS layout (`agent-store`)**:
  - `full-regression/v2/requests/<sha256>/states/<8-digit>.json` (immutable) and `head.json` (`cas-pointer`)
  - `full-regression/v2/executions/<sha256>/states/<8-digit>.json` (immutable) and `head.json` (`cas-pointer`)
  - `full-regression/v2/controller/states/<8-digit>.json` (immutable) and `head.json` (`cas-pointer`)
- **Immutable observation layout (`acceptance-results`)**:
  - `runs/<target_sha>/full-regression-v2/<execution_id>-<attempt>.json`

## 3. Operational Defaults and Budgets

- Global active executor concurrency: `1` (non-preemptive).
- Periodic intervals: Main `12h`, Staging `2h` (per-lane override supported via `E2E_STAGING_LANE_INTERVALS_JSON`, validated `1..168h`).
- Execution timeout: `65m`.
- Dispatch acknowledgment lease: `5m`.
- Infrastructure retry cap: `2` with `5m` / `15m` backoff (assertion failures and flaky runs are never auto-retried as infrastructure).
- Fairness bounds: `maxReleaseBurst = 2`, `periodicAgingMs = 6h`.
- Flaky escalation threshold: `>= 2` occurrences in `3` comparable Full runs or `>= 3` in `7` days; never weakens strict release all-Pass.
- Bounded metrics labels: only `purpose`, `outcome`, `reason_class`, `lane_class`. High-cardinality values (`sha`, `run_id`, `issue_number`, URLs, fingerprints) are rejected.

## 4. Environment Correctness (`SC-04`)

- `.github/workflows/e2e-full-regression.yml` builds offline `pages/dist` (`PAGES_OFFLINE=1 SOURCE_MAIN_SHA=a×40`) before executing Playwright (`#4581`).
- `e2e/playwright.config.ts` defaults `E2E_WORKERS` to `1` (`#5080`) so Agent restarts inside `terminal-consistency-faults.spec.ts` do not interfere with sibling specs sharing the runtime.
- `gates/checks/e2e-playwright.sh` verifies single full-stack provisioning via `E2E_RUNTIME_PROVISION_LOG` and emits `E2E_FULL_GATE_PROVISION_V1`.
- `e2e/runner/e2e-full-per-id-receipt.mjs` fails closed on `skipped > 0`, `flaky > 0`, `unexpected > 0`, count mismatch, and missing assertions.

## 5. Rollout Phases and Activation Status

1. **Shadow mode (current code/router baseline)**:
   - Core modules, deterministic fixtures, failure classification fix (`flaky_only_not_pass`), Store path policy, and read-only shadow router (`E2E / Full Reconcile`) land on `main` without creating a second active dispatcher.
   - Zero native `schedule:` triggers are placed on `main` (`#5378`); periodic triggers belong on the separate `scheduler` orphan branch after shadow parity.
2. **Active controller cutover (`SC-07` — main-only milestone, Pending)**:
   - Wire scoped `agent-store` / `acceptance-results` writer permissions for one active dispatcher (retiring duplicate dispatch paths atomically).
   - Execute a bounded main-owned canary proving CAS reservation/outbox, exactly one correlated Full Run/Attempt, idempotent replay wake, and an exact-main-SHA all-catalog-ID Full Pass with zero flaky/skip.
3. **Unified failure intake & fix-verification cutover (`SC-08` — main-only milestone, Pending)**:
   - Replay authenticated historical red observations or execute an isolated canary showing immutable observations, before/after `agent-store` ledger state, recovered/linked or explicitly blocked analysis, and exact fix-SHA verification correlation without duplicate Issue/Agent creation.

## 6. Rollback Procedure

1. **Disable new admissions**: Switch the controller activation flag back to `shadow` (or pause the corresponding schedule YAML on the `scheduler` orphan branch). Do not introduce a second active dispatcher.
2. **Drain / reconcile active attempts**: Allow already-dispatched `E2E / Full Regression` runs to reach terminal state and run `reconcile` so no outbox intent is left orphaned.
3. **Preserve evidence and release gate**: Keep all immutable records under `acceptance-results` and `agent-store`, and retain `scripts/main-full-release-gate.mjs` as the exact-Main-SHA release gate. Never restore unsatisfiable push-only release qualification.
4. **Verify after rollback**: Confirm `E2E / Full Regression` accepts manual exact-SHA runs and `Release / Production` rejects schedule-only, staging-targeted, prior-SHA, skipped, and failed receipts.

## 7. Knowledge Impact

- Related orphan `knowledge` article: `topics/workflows/nession-ci-e2e-and-acceptance-qualification-timing.md`.
- Once active cutover receipts (`SC-07`/`SC-08`) exist on `main`, publish the verified summary, derived index, and append-only changelog entry via the trusted `Store / Knowledge Publisher` workflow. Do not mark live publication complete from this checked-in doc alone.
