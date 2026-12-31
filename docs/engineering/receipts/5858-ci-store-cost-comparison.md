# #5858 CI / Store Convergence — Equivalent-Workload Cost Comparison Receipt

- **Issue**: [#5858](https://github.com/BestNathan/nession/issues/5858) (`SC-06`, with cross-references to `SC-04` and `SC-05`)
- **Merged Implementation PR**: [#5864](https://github.com/BestNathan/nession/pull/5864) (`feat/5858-ci-store-converge` head `6808c5414af48e5cc99f89523618ffaa489b7304`)
- **Merged `main` SHA**: `78d4508a1adcd097e6ccd2b45ceb8b17e35b34ce` (`2026-12-31T16:42:39Z`)
- **Workflow Domain Split**: 9 `ci-*` / 18 `store-*` (migrated `ci-run-store-anchor.yml`, `ci-run-store-integrity-audit.yml`, `ci-knowledge-ledger-audit.yml` to `store-*`; retained `ci-run-store-fixture-evidence.yml` in `CI /` with unfiltered `push: [main]` for SC-10 continuity)
- **Public facts only**: contains no tokens, private keys, or sealed credentials.

## Baseline & Attribution Rule

Anchored strictly to the Issue `#5858` measured baseline:

- Pre-`#5848` active window (`2026-12-31T04:40Z–05:45Z`): **256 workflow runs/hr**, **33 HTTP 403 `API rate limit exceeded`** failures, secondary `workflow_run` fan-out = **113 runs (44%)**.
- Post-`#5848` active window sample: **256 → 199 total runs**, with normalized key downstream fan-out dropping **4.9%**.
- **Attribution rule**: Raw total-run variance across windows is **not** attributed solely to `ci-*` → `store-*` renaming. Every claim below normalizes on equivalent workloads (per PR, per `main` push, and per scheduled day/week).

## Equivalent-Workload Before vs. After Comparison

| Workload Dimension | Before (`5aa37bac5f` / post-`#5848` baseline) | After (`78d4508a1a` / PR `#5864` + `scheduler` rev 19) | Verified Delta |
|---|---|---|---|
| **Per-PR `CI / Quality Gate` completion fan-out** | Every PR `CI / Quality Gate` completion spawned **1 skipped `CI / Web Dist Reuse Proof` run** (1 queued job + 1 `workflow_run` event dispatch). Observed pre-merge sample: **4 of 5** recent runs were `skipped` (`52993881114`, `52995242535`, `52999135991`, and `53000217729` spawned by PR `#5864` itself). | `branches: [main]` added to `on.workflow_run` in `.github/workflows/ci-web-dist-reuse-proof.yml`, guarded by `auditWorkflowFanoutGuards` + negative self-test in `scripts/workflow-conventions.mjs`. Post-merge `main` push run `53002153532` (`2026-12-31T16:45:11Z`) completed `success`; **0 skipped runs** post-merge. | **−1 skipped workflow run & job per PR `CI / Quality Gate` completion** |
| **Per-`main`-push duplicate standalone self-tests (`#5451`)** | 2 duplicate standalone self-test executions outside canonical Gates (`ci-run-store-fixture-evidence.yml`: 5 steps; `ci-run-store-anchor.yml`: standalone `run-store-sigstore-checkpoint.mjs self-test` + `./gates/run run-store-integrity`). | Retired both duplicates from workflow YAMLs and emptied `legacyDuplicates = []` in `scripts/ci/gate-execution-routes.mjs`. Live run `53001789178` (`CI / Run Store Fixture Evidence`) executed the exact 4 remaining steps; `53001789354` (`Store / Run Store Signed Checkpoint`) ran `./gates/run run-store-integrity` once. | **−2 duplicate self-test executions per `main` push** (zero Gate coverage lost) |
| **Per-`main`-push overlapping governance drills & triggers** | `store-governance-audit.yml` executed 2 unconsumed duplicate steps (`isolated-tamper-drill.json` via `run-store-integrity-drill.mjs` and `isolated-cas-matrix.json` via `run-store-cas-matrix.mjs`) and listened to 4 overlapping `on.push.paths` (`scripts/run-store-integrity.mjs`, `scripts/audit-live-run-stores-selftest.mjs`, `scripts/run-store-integrity-drill.mjs`, `scripts/run-store-cas-matrix.mjs`). | Removed both duplicate steps (verified in live run `53001789191`, which succeeded with inventory, live Ruleset observation, ancestry/policy audit, and artifact upload only) and removed the 4 overlapping trigger paths. Canonical owners remain `store-run-store-integrity-audit.yml` (`seeded-violations.json`) and `ci-run-store-fixture-evidence.yml` (`cas-matrix.json`). | **−2 duplicate drill/CAS steps per `Store / Governance Audit` run; −4 overlapping trigger paths** |
| **Daily / weekly scheduled ticks (`scheduler` orphan branch)** | 21 schedules (`3 ci-*` + 18 other). | 21 schedules (`3 store-*` + 18 other), 1:1 replacement, `legacy: []`, `unmanaged_schedules: []`. Formal UTC crons unchanged: `17 5 * * 0`, `23 5 * * *`, `41 */6 * * *`. | **0 net schedule increase; 0 duplicate ticks; 0 HTTP 404/403 dispatch errors** |
| **REST / GraphQL API rate-limit health (post-merge window `>= 2026-12-31T16:42:39Z`)** | Baseline pre-`#5848`: **33 HTTP 403 `API rate limit exceeded`** failures/hr. | Observed **60 runs** (`push: 17`, `workflow_run: 29`, `repository_dispatch: 7`, `workflow_dispatch: 6`, `pull_request_target: 1`); `legacy_ci_store: []`. GitHub API rate-limit readback: `core: 4999/5000 remaining`, `graphql: 4984/5000 remaining`. | **0 new HTTP 403 `API rate limit exceeded` failures** |

## Post-Merge Run, Sigstore & Scheduler Cutover Evidence

### Live `main` Runs (`78d4508a1adcd097e6ccd2b45ceb8b17e35b34ce`)

- `Store / Run Store Signed Checkpoint`: `53001789354` (`push`, `completed/success`) — `gh attestation verify` against `--signer-workflow BestNathan/nession/.github/workflows/store-run-store-anchor.yml` → **verified bundles: 1**, Rekor `tlogIndex: 4673824006`.
- `Store / Run Store Integrity Audit`: `53001789192` attempt 2 (`push`, `completed/success`) — `gh attestation verify` against `--signer-workflow BestNathan/nession/.github/workflows/store-run-store-integrity-audit.yml` → **verified bundles: 1**, Rekor `tlogIndex: 4673949848`; `verdict: Verified`, `pinned_log_index: 3665505739` (legacy `FIRST_GOOD` verified via explicit `LEGACY_SIGNER`, never wildcarded), `coverage: 4/4`. Attempt 1 failed transiently on `live API/fetched head drift for metrics` during concurrent `Metrics / Agent Telemetry Ingest` (`53001835932`).
- `Store / Knowledge Ledger Audit`: `53001789244` (`push`, `completed/success`) — receipt `result=PASS`, `observed_head=98f44af6a0d06b20a6cab6cadc668e1eeaf779b2`.
- `Store / Governance Audit`: `53001789191` (`push`, `completed/success`) — zero duplicate tamper-drill / CAS-matrix steps.
- `CI / Run Store Fixture Evidence`: `53001789178` (`push`, `completed/success`) — exact 4 steps, unfiltered `push: [main]` preserved.
- `Acceptance / Post-Run Waker`: `53001852821`, `53002130250`, `53002728285` (`completed/success`) — authenticated migrated `(name, path)` policy pairs cleanly.
- `CI / Web Dist Reuse Proof`: `53002153532` (`completed/success` on `main` push) — zero post-merge skipped runs.
- Legacy `ci-run-store-anchor` / `ci-run-store-integrity-audit` / `ci-knowledge-ledger-audit` runs on `78d4508a1a`: **`[]` (zero)**.
- Unrelated single post-merge failure observed in window: `53001925157` (`Deploy / Public Pages`, `workflow_dispatch`).

### `scheduler` Orphan Branch Cutover (`rev 15 → 19`)

| Revision | `scheduler` SHA | Reconcile Run | Receipt Result |
|---|---|---|---|
| Rev 15 (disable 3 legacy `ci-*`) | `bf344a4371` | `52998644241` | `status: reconciled`, `unmanaged_schedules: []`, `ENABLED: 18`, `DISABLED: 3` |
| Rev 16 (delete 3 disabled legacy files) | `1f8c4d1a51` | `52999051251` | `status: reconciled`, `unmanaged_schedules: []`, `ENABLED: 18`, `legacy: []` |
| Rev 17 (add 3 `store-*` files, formal crons) | `ba70c45c63` | `53001874009` | `status: reconciled`, `unmanaged_schedules: []`, `ENABLED: 21`, `legacy: []` |
| Rev 18 (bounded short-cycle staggered tick) | `a075f495df` | `53002361608` | `status: reconciled`, `ENABLED: 21` (`4/15`, `5/15`, `6/15 * * * *`) |
| Rev 19 (restore formal crons) | `2a49726555` | `53003260335` | `status: reconciled`, `unmanaged_schedules: []`, `ENABLED: 21`, `legacy: []`, formal crons restored (`cron(17 5 ? * SUN *)`, `cron(23 5 * * ? *)`, `cron(41 0/6 * * ? *)`) |

### Live EventBridge Deliveries on `main` (`78d4508a1a`)

- `store-run-store-anchor.yml`: `53002758423` (`repository_dispatch`, `2026-12-31T16:49:19Z`) → `completed/success`
- `store-run-store-integrity-audit.yml`: `53002888266` (`repository_dispatch`, `2026-12-31T16:50:12Z`) → `completed/success`
- `store-knowledge-ledger-audit.yml`: `53003118995` (`workflow_dispatch`, `2026-12-31T16:51:48Z`) → `completed/success`
