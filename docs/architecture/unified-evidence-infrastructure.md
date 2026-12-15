# Unified Evidence Infrastructure

Canonical owner for standardized read-only evidence facts, provider-based collection, and normalized consumer projections (#4859).

## Purpose and boundaries

Acceptance is a consumer of evidence, not the owner of every source collector. This infrastructure standardizes how read-only facts are collected, validated, deduplicated, and projected to Acceptance consumers without redesigning the Acceptance protocol.

- **No Acceptance protocol changes:** Issue Success Criteria, `## Acceptance Plan` grammar, scenario catalog, `## Acceptance Report`, Case protocol, verdict rules, stage lifecycle, projector, and sole trusted writer authority remain unchanged.
- **No new database, daemon, or Evidence Store:** Collection reuses existing GitHub REST APIs, artifacts, protected orphan stores, and Gate owners with a bounded request-local read cache only.
- **No special Issue prose for generic evidence:** Provider applicability is driven by objective query target/stage/source context, never natural-language SC regex or Issue-number allowlists for ordinary reusable facts. An Issue number may scope a query and select an immutable historical **data binding**, but it never selects collection code.
- **Visibility is not an execution obligation:** Exposing available Quality/Web/Rust/Tooling/Triad observations never turns an unrelated path-scoped skipped Gate into a blocker for a source-only SC.
- **Facts are not verdicts:** Every `Evidence` item enforces `establishes_sc_verdict: false`. Schema validation alone is not source authentication.

## Canonical contract (`scripts/evidence/contract.mjs`)

All envelopes are `snake_case`, versioned (`schema_version: 1`), and machine-validated fail-closed:

- **`EvidenceQuery`**: `{ repository, target_sha (40-hex), stage ('pr'|'staging'|'post-merge'), issue_number?, pr_number?, environment? }`.
- **`Evidence<T>`**: `{ schema_version: 1, evidence_id, kind, subject, producer, source, relation, observed_at, authoritative, establishes_sc_verdict: false, payload }`.
  - **Deterministic `evidence_id` (`ev1:<sha256>`)**: computed over canonical sorted-key JSON of identity and semantic observation, explicitly excluding `observed_at`. Repeated identical readbacks deduplicate; newer `run_attempt`s or changed conclusions remain distinct.
  - **Subject vs target binding (`relation`)**: `exact_target` requires `subject.sha === query.target_sha` and matching repository. Non-exact relations (`associated_pr_head`, `authenticated_lineage`, `authenticated_replay`) require `relation.authenticated === true` and non-empty `relation.proof`. A descendant or replay can never be relabeled as `exact_target`.
  - **Lifecycle vs availability**: execution payloads preserve `status` (`queued|in_progress|completed`) and `conclusion` (`success|failure|skipped|cancelled|timed_out|...`), while provider observations separately report `status` (`collected|not_applicable|unavailable|error|partial`), bounded `reason`, `coverage` (including pagination/retention truncation), `elapsed_ms`, and `retryable`. Empty is not success; skipped is not executed; missing is not failure; unknown is not `not_applicable`.
  - **Contradictions**: `detectContradictions` preserves conflicting outcomes on the same identity explicitly in `diagnostics.contradictions` instead of overwriting historical evidence.
  - **Registered kinds**: `workflow.execution`, `job.execution`, `gate.execution` (requires `payload.attested === true` with exact step/job/run/attempt — cannot be minted from a suite green), `case.result`, `e2e.result`, `deployment.attestation`, `source.observation`, `agent_store.observation`.
  - **Safety limits**: `MAX_EVIDENCE_PAYLOAD_BYTES = 262144`, `MAX_EVIDENCE_ITEMS = 256`, and rejection of secret-like payload keys (`token`, `secret`, `password`, `api_key`, `auth_token`, `private_key`, `authorization`, `cookie`).

## Single registry, source snapshot and typed bindings

- **Registry (`scripts/evidence/registry.mjs`)**: single trusted-main registry (`createDefaultEvidenceRegistry()` in `scripts/evidence/index.mjs`) with stable provider IDs, duplicate registration rejection, and deterministic output ordering. Default providers are source/type oriented:
  - `ci.pr-quality` / `ci.pr-ci-triad` — PR Quality and browser triad receipts.
  - `ci.actions` — exact-SHA Actions Run/Attempt/Job/Step facts, associated-PR snapshots and CI bindings.
  - `git.lineage` — Git/PR ancestry, merge identity, force-push and historical recovery facts.
  - `case.e2e` — authenticated Case/E2E readbacks, replay, Full/periodic/not-required receipts.
  - `deployment.lane` — deployment attestations, staging lane admission and Pages migration publications.
  - `store.records` — Agent Store/Run telemetry, replay admission and observability.
  - `knowledge.publication` / `artifact.provenance` — Knowledge-publication and artifact-digest bindings.
  - `source.acceptance-manifest` — the retained read-only pinned Acceptance source manifest (`authoritative: false`).
- **Request-local shared snapshot (`scripts/evidence/source-context.mjs`)**: builds one exact-SHA Actions/PR/Git/receipt view per collection, cached by reader so concurrent providers share reads. `reader.mjs` deduplicates identical JSON/text API calls; there is no global persistent cache or unbounded retry.
- **Historical data bindings (`scripts/evidence/bindings.mjs`)**: 75 immutable data rows (`family`, `provider`, `owner`, `stages`, `issues`, `codec`, `field`, `anchor_sha?`). An Issue number is only a query-scope filter and independent historical association; it does not select collector code. `codecs.mjs` is the sole bridge that executes a binding by re-authenticating its source through the owning verifier.
- **Exact-head PR Quality association (`scripts/evidence/quality-attempt.mjs`)**: When GitHub clears a run's live `pull_requests` mapping after a head advance or merge, the qualified reader derives the merged same-repository PR from `commits/<run head>/pulls` and authenticates the event base from the run's sealed `quality-impact-<run>-<attempt>` plan artifact, then re-verifies the protected merge lineage — the two-parent merge shape and, after the single-trunk cutover, the squash shape whose single parent is the PR base and whose tree is identical to the reviewed head — plus ancestry, PR lifetime and the full attempted plan before accepting it. Both shapes require exact parent binding and content identity; any other parent count, parent value or tree mismatch fails closed. When GitHub instead moves a non-empty live mapping to the open PR's current head/base after a same-PR head advance, the reader recovers the earlier exact attempt only for that same open or validly merged PR: `commits/<run head>/pulls` must contain the exact PR, the run head must be an ancestor of the PR's current head, the sealed event base must be an ancestor of the current PR base, and `verifyCompletedAttempt` must authenticate the complete sealed attempt; ambiguous, foreign, closed-unmerged or non-ancestor mappings fail closed. Exact live mappings and `HISTORICAL_QUALITY_PR_SOURCES` reviewed rows remain authoritative and keep precedence; no row is required for the ordinary advance/merge case.
- **Quality association readback binding (`quality-association-readback-5311`)**: post-merge on protected Main, the trusted-main read-only Acceptance harness runs `readQualifiedQualityAttemptJobs` with reviewed fallback rows explicitly withheld for the reviewed target Run/Attempt and also checks an authenticated unmerged control head returns `pending`. The codec re-authenticates the target artifact, protected Main lineage and bound job/plan output; its compact receipt records the target Main SHA, reader invocation, authenticated Run/Attempt/artifact IDs and the pass/pending outputs. Evidence only; it never projects an SC verdict.
- **Migration ledger (`scripts/evidence/migration-ledger.mjs`)**: the 19-row #4859 baseline is reconciled into **68 per-collector rows** — 18 non-grouped baseline rows plus 50 individually expanded historical Issue-adapter rows (the baseline 36, discovered #1725 reporter-E2E replay, and 13 scopes reachable only through `shouldCollect*` predicates that the old grouped inventory omitted). Every `SOURCE_BINDINGS` Issue scope must appear in the ledger. Each row records source family, applicability, source identity, provider/binding replacement, parity fixture, deletion evidence and disposition; no grouped historical row remains. `legacy_collector_removed` is true for every row except the retained read-only source manifest.
- **Default numerical limits** (registry defaults; the Acceptance executor intentionally raises them for deep post-merge history):
  - `max_concurrency: 4` (executor: 3) — bounded parallelism across applicable providers.
  - `provider_timeout_ms: 25000` (executor: 300000) — a provider cannot monopolise collection.
  - `overall_budget_ms: 90000` (executor: 900000) — prevents collection from starving the Acceptance job.
  - `max_runs_per_sha: 20` — matches `MAX_RUNS_PER_SHA` in `scripts/acceptance-ci-evidence.mjs`.
  - `max_jobs_per_attempt: 100` — matches exact-attempt `per_page=100` pagination checks.
- **Failure isolation & fail-closed validation**: a provider that throws, times out, or emits invalid/unregistered evidence is recorded as `error`/`unavailable`/`partial` and rejected fail-closed without suppressing independent valid results from other providers. Binding execution errors remain per-binding (`partial`), and receipt summarisation always marks truncation instead of silently dropping bytes.

## Consumer context and compatibility projections

- **`scripts/acceptance-executor.mjs`**: `prepareCommand` invokes `populateCanonicalEvidence` once for every stage with criteria or a source manifest, attaches `context.evidence_collection`, derives `context.ci_evidence` from the **same** provider run through `buildLegacyCiEvidence` (read-only projection, not a collection path), derives read-only PR fields (`pr_required_quality`, `pr_web_quality`, `pr_tooling_quality`, `pr_rust_quality`, `pr_ci_triad`, `pr_pages_migration`), and emits a secret-free diagnostic line via `formatCollectionDiagnostics`. A legacy collector-produced positional path is accepted-and-ignored for old reruns; it is never read. `scripts/evidence/legacy-invocation.mjs` similarly accepts-and-ignores the retired collector command invocations that an old workflow definition still executes, without reading, writing or returning evidence; prepare then re-collects the same facts from authenticated sources.
- **`scripts/lib/agent/tasks/acceptance.mjs`**: `acceptanceModelView` exposes the bounded `evidence_summary` (`buildEvidenceModelSummary`) alongside the derived compatibility fields so ordinary PRs always see exact-head Quality aggregate and available Web/Rust/Tooling/Triad observations without special Issue prose.
- **Proof-policy & writer authority preserved**: existing normalizer barriers (`enforcePrRequiredQuality`, `enforcePrWebQuality`, `enforcePrRustQuality`, `enforcePrCiTriad`) remain intact, and `applyCommand` continues to perform its independent exact-head `collectPrRequiredQuality` writer re-read before projecting any PR Pass.

## Provider extension guide

When adding a new evidence provider:

1. **Register types/validators**: reuse an existing registered `kind` and `source.kind` in `scripts/evidence/contract.mjs`, or add a new validator with strict repository/SHA/attempt cross-checks and payload size bounds.
2. **Authenticate the source**: read only through `TrustedReadContext` on trusted `main`. Never trust PR-head code, Issue comments, or model output as provenance. Mark untrusted/staged data `authoritative: false`.
3. **Declare applicability objectively**: implement `supports(query)` using `stage`, `repository`, `target_sha`, `environment`, or source availability — never SC wording regex.
4. **Respect budgets & truncation**: reuse shared reader keys, detect pagination/retention truncation (`status: 'partial'`, `coverage.pagination_limit_hit: true`), and return structured errors instead of raw logs.
5. **Add positive and negative fixtures**: extend `scripts/evidence/selftest.mjs` with valid, missing, skipped, failed, wrong-SHA/attempt, malformed, and timeout/error isolation fixtures.
6. **Register without an Issue route**: register in `createDefaultEvidenceRegistry()` (`scripts/evidence/index.mjs`). If a historical Issue-specific receipt is still needed, add a **data-only** `SOURCE_BINDINGS` row plus a codec in `scripts/evidence/codecs.mjs` and a migration-ledger disposition. Never branch on an Issue number in a provider, add a dedicated workflow collector, or import a bound collector outside `codecs.mjs`.
7. **Prove the architecture**: extend `scripts/evidence/architecture-selftest.mjs` (or the evidence selftest) with positive and negative fixtures. `./gates/run evidence-architecture` must pass; it rejects direct and wrapped Issue-specific collection paths while allowing legitimate query scope, historical bindings, validator reuse and the canonical compatibility projection.

## Legacy collector disposition

The machine-verifiable ledger is `COLLECTOR_MIGRATION_LEDGER` (`scripts/evidence/migration-ledger.mjs`); compatibility alias `LEGACY_COLLECTOR_INVENTORY` remains for older readers. Dispositions are:

- **`migrated-to-provider`**: PR Quality/Triad, direct/associated Actions runs, E2E receipts, Case readbacks, deployment attestations, Agent telemetry/Store facts — emitted by the generic source providers above.
- **`migrated-to-binding`**: historical PR (#2917, #3001, #3195, #4117, #4448, #4533, #2984) and post-merge historical adapters — preserved as immutable `SOURCE_BINDINGS` rows executed by owner-verified codecs at their anchor SHA. The receipt keeps its original precision and own source SHA; it is never widened to generic admission.
- **`retained-read-only-provider`**: `source.acceptance-manifest` — staged source bytes remain untrusted data (`authoritative: false`), never execution proof.

Deleted, not wrapped:

- the `legacy.ci-evidence-envelope` provider and its parallel collection path;
- `acceptance-ci-evidence.mjs` `collect`, `collect-pr-quality`, `collect-pr-fixture` and `collect-pr-secret-routing` commands;
- the Workflow "Collect trusted GitHub Actions evidence" step, six-Issue PR allowlist and `ci_evidence_file` routing;
- the executor's implicit evidence file and #2984/#4342 special file selection;
- the `collect` CLIs of the historical #4117/#2984/#3195/#4448 modules (self-test remains);
- hardcoded #1818/#1850/#2018 branches in the shared source snapshot.

## Security and trust boundaries

- All collection runs exclusively in the trusted-main Acceptance harness with read-only permissions; target PR/branch code is never executed with credentials.
- No tokens, secrets, or unbounded raw logs may enter `EvidenceCollection` or `acceptanceModelView`.
- The deterministic updater job (`applyCommand`) remains the sole Issue writer and independently re-authenticates exact-head required Quality before projecting Pass.

## Verification

- `node scripts/evidence/selftest.mjs` (also invoked by `./gates/run acceptance-executor-selftest`).
- `node scripts/evidence/architecture-selftest.mjs` and `./gates/run evidence-architecture` — positive/negative fixtures for Issue routing, wrapped collectors, workflow routing, ledger completeness and representative #4837/#4569/native-30x/Qwen/deployment/replay/wrong-attempt/skipped-partial scenarios.
- `./gates/run acceptance-executor-selftest acceptance-ci-evidence-selftest acceptance-agent-selftest acceptance-admission-selftest evidence-architecture requirement-acceptance-selftest workflow-conventions`.
