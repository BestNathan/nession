# Repository health projections

Repository Health is a consumer of canonical Gate evidence, not a test
executor. The scheduled and owner-replay workflow performs authenticated
read-only discovery and static repository/API accounting; the short
job-scoped publisher stages and CAS-pushes only the existing projections.

## Ownership and source contract

Rust and Web test/coverage Gates may export bounded data-only measurements
from the same invocation. Optional export never changes the Gate exit code.
The latest lookup verifies main push workflow, exact Run/Attempt, job and
step outcomes, artifact association, digest, tested SHA and main ancestry.
Full E2E consumes the canonical scheduled Full Regression per-ID receipt.
Incomplete/cancelled results are diagnostic and cannot replace a complete
measurement. A complete failing test report is a measurement, not a
qualification decision. No metric dispatches another test.

The schema 3 `metrics.json` holds at most one complete sample and one latest
attempt per metric key. There is no per-run metrics archive, new orphan
directory, backfill cursor or artifact mirror. An expired artifact does not
erase its previously verified compact snapshot. Legacy schema 2 test counts
lack per-source provenance and are not carried forward as current evidence.

## Freshness and publication

Fresh means a complete measurement at the projection's exact main SHA;
an older main ancestor is stale, and no verified measurement is unavailable.
The projection's generated_at does not change the measurement timestamp.
Aggregates require compatible same-SHA samples; unknown values are null,
not zero. Pages compares the sample SHA with its own main source and links
to the originating Run. The latest failed/cancelled attempt is visible
independently of the last complete sample.

Repository structure and engineering activity are recomputed independently
of test data. The existing Metrics writer concurrency, scoped App, staged
Run Store validation and exact-byte CAS receipt remain authoritative. The
publisher re-reads the current snapshot and rejects older projection
replacements; a missed schedule is repaired by the next reconciliation.
Analytics daily immutable facts and Agent telemetry remain separate owners.
