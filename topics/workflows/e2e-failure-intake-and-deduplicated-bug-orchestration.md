---
title: "E2E failure intake and deduplicated Bug orchestration"
description: "Durable fingerprint claims, bounded analysis outbox and selected replay, fixed Bug taxonomy, evidence-reviewed Incident ownership, fenced publication and historical ownership audit"
topic: workflows
categories: ["e2e","failure-analysis","bugs","orchestration","durability","trust-boundary"]
status: verified
created_at: 2026-12-02T16:34:00Z
updated_at: 2026-12-05T14:19:00Z
sources: ["https://github.com/BestNathan/nession/blob/2e6e3540f31e785f237fa9cc9ca8395e6f41178c/scripts/e2e-failure-analysis-outbox.mjs","https://github.com/BestNathan/nession/blob/5d2e28a60b52a86577133c706b75b9b77756c537/scripts/e2e-failure-analysis-run-inventory.mjs","https://github.com/BestNathan/nession/blob/2e6e3540f31e785f237fa9cc9ca8395e6f41178c/scripts/lib/agent/orchestration/e2e-failure-ledger.mjs","https://github.com/BestNathan/nession/blob/2e6e3540f31e785f237fa9cc9ca8395e6f41178c/scripts/lib/agent/orchestration/e2e-failure-dispatch.mjs","https://github.com/BestNathan/nession/blob/5d2e28a60b52a86577133c706b75b9b77756c537/scripts/lib/agent/telemetry/execution-trace.mjs","https://github.com/BestNathan/nession/blob/5d2e28a60b52a86577133c706b75b9b77756c537/.github/workflows/e2e-full-failure-ingest.yml","https://github.com/BestNathan/nession/blob/5d2e28a60b52a86577133c706b75b9b77756c537/.github/workflows/e2e-failure-dispatch-request.yml","https://github.com/BestNathan/nession/blob/17e19301d637433aec2896d80ada7b1a4c663027/.github/workflows/acceptance-e2e-failure-bug.yml","https://github.com/BestNathan/nession/issues/2327","https://github.com/BestNathan/nession/pull/4895","https://github.com/BestNathan/nession/pull/4903","https://github.com/BestNathan/nession/pull/4905","https://github.com/BestNathan/nession/pull/4908","https://github.com/BestNathan/nession/pull/4911","https://github.com/BestNathan/nession/blob/7f87a0ddba9ab87b9bf72dfa4663fdb378be1c2d/docs/architecture/e2e-run-store.md","https://github.com/BestNathan/nession/blob/7f87a0ddba9ab87b9bf72dfa4663fdb378be1c2d/scripts/e2e-failure-replay-consume.mjs","https://github.com/BestNathan/nession/blob/7f87a0ddba9ab87b9bf72dfa4663fdb378be1c2d/scripts/e2e-failure-migration-audit.mjs","https://github.com/BestNathan/nession/blob/7f87a0ddba9ab87b9bf72dfa4663fdb378be1c2d/scripts/e2e-failure-incident.mjs","https://github.com/BestNathan/nession/blob/7f87a0ddba9ab87b9bf72dfa4663fdb378be1c2d/scripts/e2e-failure-analysis-publish.mjs","https://github.com/BestNathan/nession/issues/4995"]
---

# E2E failure intake and deduplicated Bug orchestration

## Decision

An authenticated E2E failure is represented by one durable per-fingerprint claim in the existing
`agent-store`; the Store is the only truth. GitHub events, the publisher schedule, a main push and an
authorized manual request are **wake hints only**. A wake may point the trusted consumer at eligible
claims, but it cannot authorize an analysis, select a different failure, or write a Bug.

One bounded executor, `scripts/e2e-failure-analysis-outbox.mjs`, routes both newly claimed
(`ANALYSIS_CLAIMED`) and previously reconcile-needed (`ADMISSION_RECONCILE_REQUIRED`) outcomes through
the existing planner and ledger. It persists a write-ahead `dispatching` intent before `gh workflow run`,
passes an explicit `--repo BestNathan/nession --ref main`, observes the exact downstream
`Agent / E2E Failure Analysis` run, and records the result per fingerprint. There is no second
dispatcher, service or database.

Absence is proven only by a complete paginated inventory of the analysis workflow's runs, filtered to
`branch=main`. A matching run is adopted whether active or completed successfully; duplicate matching
runs, truncated pages, malformed records and a changing `total_count` block with a reason instead of
guessing. An adopted in-flight run is re-verified on a later wake: if it later fails, the claim becomes a
bounded retry rather than a permanently committed entry. Retries keep the same fingerprint epoch and
analysis id, so the previous failed run remains in the inventory with the same title. The matcher
therefore excludes the recorded `last_failed_run`/stale `dispatch_run` from the current attempt,
verifies a committed run by its exact run id/attempt, and clears `dispatch_run` on the write-ahead
attempt while retaining `last_failed_run` for audit. A committed run missing from a complete inventory,
a changed run attempt, or duplicate runs within one attempt blocks instead of guessing. A proven-local
pre-POST failure (for example the 2026-12-01 non-Git workspace error) is retryable with backoff; an
ambiguous POST or network response is fenced as `reconcile` and is never retried blindly. A stale CAS
epoch cannot overwrite a newer Store state and cannot trigger a POST. Completed history and original
failure attempts are preserved.

An observation that recurs while a retry is durable must join that retry, not mint a new claim.
`RETRY_SAME_TASK` therefore advances only the observation projection (`version` and
`latest_observation`); the `retryable_failure` status, reconcile/backoff intent, attempt count,
`last_failed_run` and original `first_source` stay intact. When an unacknowledged attempt is
reconciled, same-title runs created before its write-ahead POST (with a two-minute clock-skew
tolerance) are earlier history, not evidence of an external duplicate; the run created at or after
that boundary is adopted. Two or more runs after the boundary still block. This keeps a recovered
run index from turning durable history into a false duplicate without weakening the duplicate fence.

Fingerprint-scoped analysis has no GitHub Issue. Its run summary and execution trace record
`task.issue: null`; the shared trace contract permits that only for the `e2e-failure-analysis` task
type, while every Issue-scoped task still requires a positive Issue. The analysis runner self-test
writes the real telemetry and trace files, so this correlation contract cannot regress silently.

Manual recovery has two trust levels. The unprivileged owner/main workflow
`E2E / Failure Dispatch Request` carries only a mode (`inventory` or `redrive`), an optional exact
fingerprint, a limit and a short reason. Its completion wakes the trusted-main `recover` job inside
`E2E / Full Failure Intake`, which independently re-reads the request Run over GitHub REST and verifies
its path, event, head branch, repository, conclusion, actor and bounded display title. Only then does it
mint the scoped Store App token. `inventory` never mutates the Store; `redrive` acts only on the
attested fingerprint/limit and never re-runs Full. The existing publisher remains the sole Bug writer,
creating or reusing one canonical Bug for each fingerprint or explicitly reviewed Incident; a closed Bug may be reopened only for a qualifying current recurrence, not a late historical failure. Its run projection must preserve the planner's exact identity fields — REST `run_attempt`
mapped to the planner's `attempt`, plus the observed `conclusion` — because the planner independently
re-validates them before drafting; a projection that drops them fails closed instead of publishing.

## Context and evidence

The 2026-12-01 P0 incident records the failure this contract repairs. Full run `46599119412/1` at main
`5758f9340517b1c91e4e77f650dd5e8707a7af06` failed 17 assertions. Intake run `46603414810/1` persisted
15 outcomes (12 `ANALYSIS_CLAIMED`, 3 `ADMISSION_RECONCILE_REQUIRED`), but its checkout lived under
`path: trusted` and the dispatch loop called `gh workflow run` from a non-Git workspace root without
`--repo`; the first dispatch failed locally. The loop also consumed only `ANALYSIS_CLAIMED` and treated a
bounded recent-run search as proof of absence, so reconcile-needed claims never entered the route and a
truncated inventory could imply a false absence. The fix was delivered by PR #4895 under the #2327
repair design comment and reuses the #4580 Store migration boundary rather than introducing a parallel
engine.

The deterministic Gate `e2e-failure-analysis-selftest` now exercises the actual CLI in a non-Git cwd
with a mock `gh` recorder: the asserted argv contains `--repo BestNathan/nession` and `--ref main`.
Its fixtures cover claim/reconcile, duplicate wake and re-entry adoption, a live lease, crash after a
durable attempt, completed matching-run adoption, a run that fails after active adoption, retry after
that late failure (previous run excluded, new run adopted, exactly one POST), terminal re-verification
of the committed retry without a blind re-POST, existing-Bug suppression, proven-local retry, honest
partial failure, duplicate runs within one attempt, truncated inventory, read-only inventory with
unchanged Store HEAD, prior-epoch closed Bug recurrence, and a concurrent stale-CAS writer that must
not POST. The telemetry fixtures also prove a fingerprint-scoped trace with a null Issue, rejection of
a null Issue for an Issue-scoped task, and redaction of native event input.

On 2026-12-02 the trusted request recipe was exercised against main merge
`f5660b0bfd4288ccf92ab0d7ce45f66580efe43d`: inventory request run `46916565556` produced a read-only
inventory at Store head `4297dbab` (complete, `total_count=0`), and one bounded redrive request
`46917533677` produced recover run `46917897045`, which persisted Store head `ac66c010` and adopted
downstream analysis run `46918036031/1` without a duplicate POST or a new Full run.

That adopted run then failed after 57 seconds in `agent execution trace: invalid Issue`. The analysis
summary correctly recorded `task.issue: null`, but the shared trace validator still required a positive
Issue for every task, and the runner self-test never wrote the telemetry file. PR #4903 (merge
`ca8f81936dbaf8329c039b99b94cc870d35df41b`) allowed a null Issue only for fingerprint-scoped analysis
and made the self-test exercise the real summary/trace path. A first retry attempt exposed a second
gap: the old failed run and the new attempt share the analysis-id title, and the ledger kept the old run
as `dispatch_run`, so an honest retry could be read as a duplicate. PR #4905 (merge
`5d2e28a60b52a86577133c706b75b9b77756c537`) made retry identity attempt-scoped and added the real
outbox fixture that adopts the new run, re-verifies it by exact id, and never re-POSTs on terminal
verification.

On 2026-12-02 a scheduled Full failure (`46934630195/1`, main `d290c2d5b`) recurred during the GitHub
Actions incident on the same fingerprint while its retry was fenced. Its delayed intake re-observed
the fingerprint; `RETRY_SAME_TASK` rebuilt the claim and lost the failed-run history, and the outbox
dispatched another analysis while the run index was still inconsistent, then blocked on three
same-title runs. PR #4908 (merge `2e6e3540f31e785f237fa9cc9ca8395e6f41178c`) preserves the retry
state across repeated observations and attributes an unacknowledged attempt only to runs created
at/after its POST boundary; one bounded redrive then adopted run `46938296373/1` without a duplicate
POST.

After that adoption the first publisher sweep with a committed claim exposed the final integration gap:
the publisher's `analysis-run.json` projection dropped the run `attempt` (REST exposes only
`run_attempt`) and the run `conclusion`, while the planner requires both. Every real publication
therefore failed closed with `analysis run is not the committed dispatch for this claim`. PR #4911
(merge `17e19301d637433aec2896d80ada7b1a4c663027`) mapped `attempt: .run_attempt` and
`conclusion: .conclusion` in the projection. The main-push sweep `46958255965` then created exactly one
canonical Bug `#4913` for the original Full failure `46934630195/1`, recorded Store version 12
`issue_linked`/`bug_issue: 4913` at `18f308d5`, and skipped the superseded successful run
`46928434501/1` without a comment or duplicate Bug. The original E2E failure remains red.

## Incident ownership and human-readable failure triage (2026-12-05)

#4995 separates exact fingerprints from evidence-reviewed Incidents. A fingerprint is a normalized
signature, not a root cause. A candidate cohort may share a run, Spec or failed snapshot count without
proving a shared invariant. The owner-only main Publisher accepts an explicit reviewed Incident decision
over complete membership groups, expected state versions, epochs and immutable source evidence; a
single remote CAS commits all affected heads. Active work, missing evidence, stale versions and ambiguous
markers block. Moving or splitting members retains immutable prior states and historical Issue markers.
The migration audit checks historical-only owners against those state transitions, and rejects missing
or forged archives and multiple active canonical owners. The command itself does not edit or close Issues.

Human-facing Bug summaries describe observed failures and keep hypotheses separate from confirmed causes.
New publications use fixed source, observed-failure, cause and triage labels, not per-fingerprint
labels. Full standalone markers remain machine identity. Before GitHub CREATE, the trusted publisher
persists a remote write-ahead publication intent; uncertain POSTs require exact fingerprint, analysis and
intent marker reconciliation rather than another blind POST.

Bounded selected replay uses the canonical E2E runner without a Store write credential. The main
Publisher authenticates the Run/Attempt/Job and archive digest, recomputes the selected report and
assertions, and persists epoch-bound replay receipts. Reuse is restricted to the exact target SHA and
original source identity. A later Pass with unavailable historical v1 environment/fixture evidence is
not-comparable, not a verified resolution. Replay alone never authorizes Issue closure or a release
verdict.

The protected cutover [47473620523/1](https://github.com/BestNathan/nession/actions/runs/47473620523/attempts/1)
retired all 15 legacy labels after verified readback, preserving all 15 canonical bindings. Two
selected replays [47473181460/1](https://github.com/BestNathan/nession/actions/runs/47473181460/attempts/1) and
[47478510482/1](https://github.com/BestNathan/nession/actions/runs/47478510482/attempts/1) each executed five Specs,
44 tests (27 passed, 17 failed); 15 exact fingerprints reproduced at each tested target and were
persisted in the Store. The current target is not inferred from those earlier SHAs.
Main [47521936902/1](https://github.com/BestNathan/nession/actions/runs/47521936902/attempts/1) at
`7f87a0ddba9ab87b9bf72dfa4663fdb378be1c2d` read 1228 Issues/PRs with 15 candidates, zero legacy labels and zero errors;
[Publisher 47521936782/1](https://github.com/BestNathan/nession/actions/runs/47521936782/attempts/1) received
15 receipts from each replay with zero additional state changes. No common root cause or product fix
has been established. The historical Bugs remain open. Server-side Ruleset enforcement is a separate
#1690 claim, not established by the application CAS.

## Limits and review triggers

A woken consumer still has to prove claim state, epoch/analysis identity, lease and the exact run title;
event delivery is not evidence. The inventory is deliberately bounded (10 pages of 100 runs); a larger
history is treated as truncated and blocks. Attempt-boundary attribution depends on the inventory's
`created_at`; a missing timestamp keeps a run as a candidate, so ambiguity still blocks. An index that
hides a newly created run is indistinguishable from genuine absence until it recovers; the live lease
and the no-blind-retry rule keep that window Pending rather than duplicated. Because a
`GITHUB_TOKEN`-dispatched analysis run does not
emit a downstream `workflow_run`, Bug publication relies on the `13,43 * * * *` schedule or a main push
sweep even when the analysis itself succeeds. A wake event can also be lost while GitHub Actions or
Webhooks is degraded; the request and event are hints, never authority, so re-issue one bounded request
after recovery rather than mass-dispatching or hand-editing state. If no approved provider/run lane is
available, the claim stays Pending with its next eligible wake; do not hand-edit the Store, fabricate a
receipt, mass-dispatch provider calls or convert an E2E Fail to Pass.

Related knowledge: [Nession GitHub Actions workflow domains and trust boundaries](nession-github-actions-workflow-domains-and-trust-boundaries.md).
