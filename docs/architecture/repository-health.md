# Repository health projections

Repository Health is a consumer of canonical Gate evidence, not a test
executor. The scheduled and owner-replay workflow performs authenticated
read-only discovery and static repository/API accounting; the short
job-scoped publisher stages and CAS-pushes only the existing projections.

## Ownership and source contract

Rust and Web test/coverage Gates may export bounded data-only measurements
from the same invocation. Optional export never changes the Gate exit code.
For Rust test Gates (`rust-test-unit`, `rust-test-integration`),
`scripts/filtered-test.sh --route` invokes `scripts/rust-test-target-runner.sh`
via Cargo's per-target runner configuration during the single canonical
`cargo test` execution and captures pre-filter target outputs alongside
Cargo's `Running <src> (<exe>)` headers. `scripts/collect-repo-health.mjs`
reconciles every executed target 1-to-1 against the canonical
`scripts/rust-test-route.mjs` inventory (`package + kind + target + src_path`)
and rejects missing, duplicate, unexpected, incomplete, ambiguous/nested, or
filtered target outputs with bounded structured diagnostics (never raw logs).

The latest lookup verifies main push workflow, exact Run/Attempt, job and
step outcomes, artifact association, digest, tested SHA and main ancestry.
Full E2E consumes the canonical scheduled Full Regression per-ID receipt.
Incomplete/cancelled results are diagnostic and cannot replace a complete
measurement. A complete failing test report is a measurement, not a
qualification decision. No metric dispatches another test. Discovery scans a
bounded, newest-first window of main runs per workflow and treats a missing or
expired artifact as unavailable while retaining any verified compact sample
already present in the snapshot. When the current main SHA is unchanged, a
repeated discovery is idempotent; a missed wake is recovered by the next
scheduled or replay reconciliation.

The schema 4 `metrics.json` holds at most one complete sample and one latest
attempt per metric key, migrating verified schema 3 samples while preserving
their authenticated provenance and keeping legacy schema 2 fail-closed. There
is no per-run metrics archive, new orphan directory, backfill cursor or
artifact mirror. An expired artifact does not erase its previously verified
compact snapshot.

## Observation aggregates, applicability, and age

Repository Health separates **descriptive latest-observed health** from
**exact-SHA CI/Acceptance admission**:

- **Observed aggregates (`repository.tests.observed`)**: Unit (`rust-test-unit`
  + `web-test-unit`), Integration (`rust-test-integration` +
  `web-test-integration`), Full E2E (`e2e-playwright`), and All-Suite (all 5)
  aggregate the latest complete `scope: "full"` samples across revisions when
  constituents are disjoint and scope-compatible. Aggregates are explicitly
  labeled `latest_observed` with constituent provenance, `mixed_revision`,
  oldest/newest timestamps, and `measured_domains / expected_domains`. Missing
  required domains produce a `partial` `known_subtotal` with `total: null` and
  `pass_rate: null` (never a definitive total or averaged percentage). Zero
  pass-rate denominator (`passed + failed === 0`) is `null`, not 100%.
- **Current test inventory (`repository.tests.inventory`)**: Kept distinct from
  latest-observed executed counts; remains `unavailable` when no static
  authoritative case-count inventory exists without test execution.
- **Revision, applicability, and age**: Each metric key records revision
  relation (`exact` / `ancestor` / `unavailable`), availability reason
  (`verified_sample` / `no_sample` / `rejected_or_incomplete_report` /
  `discovery_incomplete` / `not_applicable`), input applicability (`current` /
  `unchanged` / `changed` / `unknown` / `unavailable`), and wall-clock age /
  overdue independently. Applicability reuses canonical `gates/lib/impact.mjs`
  (`withPolicyTree`, `changedPaths --no-renames`, `selectImpact`) and
  `scripts/e2e-full-applicability.mjs` (`classifyChangedPaths`), failing closed
  to `changed` or `unknown` on contract changes, `loose`/`always` gates,
  missing trees, or exceeded diff budgets. Age is always computed even when
  inputs are unchanged.

## Publication and separation

Pages (`RepositoryPage`), README SVGs, and `metrics.json` render equivalent
semantics for mixed-revision observed aggregates, partial subtotals,
availability reasons, applicability, overdue age, valid zeroes, and source
run links.

Repository structure and engineering activity are recomputed independently
of test data. The existing Metrics writer concurrency, scoped App, staged
Run Store validation and exact-byte CAS receipt remain authoritative. Under
CAS contention the publisher re-reads the latest remote snapshot, uses the
same monotonic per-key merge owner to recompute applicability/age on the
selected main snapshot and rebuild the projection, and either publishes or
linearly retries; a stale source/generation becomes an idempotent replay of
remote bytes without rolling back newer evidence. Analytics daily immutable
facts and Agent telemetry remain separate owners.
