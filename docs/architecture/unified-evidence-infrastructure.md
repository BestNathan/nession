# Unified Evidence Infrastructure

Canonical owner for standardized read-only evidence facts, provider-based collection, and normalized consumer projections (#4859).

## Purpose and boundaries

Acceptance is a consumer of evidence, not the owner of every source collector. This infrastructure standardizes how read-only facts are collected, validated, deduplicated, and projected to Acceptance consumers without redesigning the Acceptance protocol.

- **No Acceptance protocol changes:** Issue Success Criteria, `## Acceptance Plan` grammar, scenario catalog, `## Acceptance Report`, Case protocol, verdict rules, stage lifecycle, projector, and sole trusted writer authority remain unchanged.
- **No new database, daemon, or Evidence Store:** Collection reuses existing GitHub REST APIs, artifacts, protected orphan stores, and Gate owners with a bounded request-local read cache only.
- **No special Issue prose for generic evidence:** Provider applicability is driven by objective query target/stage/source context, never natural-language SC regex or Issue-number allowlists for ordinary reusable facts.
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

## Single registry and bounded collector

- **Registry (`scripts/evidence/registry.mjs`)**: single trusted-main registry (`createDefaultEvidenceRegistry()` in `scripts/evidence/index.mjs`) with stable provider IDs, duplicate registration rejection, and deterministic output ordering.
- **Request-local shared reader (`scripts/evidence/reader.mjs`)**: deduplicates identical read-only GitHub API calls within a single collection run (e.g., `ci.pr-quality` and `ci.pr-ci-triad` share one `ci-quality.yml` runs+jobs snapshot). No global persistent cache or unbounded retries.
- **Default numerical limits** (aligned with existing canonical source budgets):
  - `max_concurrency: 4` — bounded parallelism across applicable providers.
  - `provider_timeout_ms: 25000` — aligned with the existing 20s `gh api` read timeout plus bounded overhead.
  - `overall_budget_ms: 90000` — prevents collection from starving the 30-minute Acceptance job.
  - `max_runs_per_sha: 20` — matches `MAX_RUNS_PER_SHA` in `scripts/acceptance-ci-evidence.mjs`.
  - `max_jobs_per_attempt: 100` — matches exact-attempt `per_page=100` pagination checks.
- **Failure isolation & fail-closed validation**: a provider that throws, times out, or emits invalid/unregistered evidence is recorded as `error`/`unavailable`/`partial` and rejected fail-closed without suppressing independent valid results from other providers.

## Consumer context and compatibility projections

- **`scripts/acceptance-executor.mjs`**: `prepareCommand` invokes `populateCanonicalEvidence` once, attaches `context.evidence_collection`, derives read-only legacy PR fields (`pr_required_quality`, `pr_web_quality`, `pr_tooling_quality`, `pr_rust_quality`, `pr_ci_triad`, `pr_pages_migration`) strictly from `context.evidence_collection` (with `derived_from_evidence_ids`), and emits a secret-free diagnostic line via `formatCollectionDiagnostics`.
- **`scripts/lib/agent/tasks/acceptance.mjs`**: `acceptanceModelView` exposes the bounded `evidence_summary` (`buildEvidenceModelSummary`) alongside the derived compatibility fields so ordinary PRs always see exact-head Quality aggregate and available Web/Rust/Tooling/Triad observations without special Issue prose.
- **Proof-policy & writer authority preserved**: existing normalizer barriers (`enforcePrRequiredQuality`, `enforcePrWebQuality`, `enforcePrRustQuality`, `enforcePrCiTriad`) remain intact, and `applyCommand` continues to perform its independent exact-head `collectPrRequiredQuality` writer re-read before projecting any PR Pass.

## Provider extension guide

When adding a new evidence provider:

1. **Register types/validators**: reuse an existing registered `kind` and `source.kind` in `scripts/evidence/contract.mjs`, or add a new validator with strict repository/SHA/attempt cross-checks and payload size bounds.
2. **Authenticate the source**: read only through `TrustedReadContext` on trusted `main`. Never trust PR-head code, Issue comments, or model output as provenance. Mark untrusted/staged data `authoritative: false`.
3. **Declare applicability objectively**: implement `supports(query)` using `stage`, `repository`, `target_sha`, `environment`, or source availability — never SC wording regex.
4. **Respect budgets & truncation**: reuse shared reader keys, detect pagination/retention truncation (`status: 'partial'`, `coverage.pagination_limit_hit: true`), and return structured errors instead of raw logs.
5. **Add positive and negative fixtures**: extend `scripts/evidence/selftest.mjs` with valid, missing, skipped, failed, wrong-SHA/attempt, malformed, and timeout/error isolation fixtures.
6. **Register & document compatibility**: register in `createDefaultEvidenceRegistry()` (`scripts/evidence/index.mjs`) and update `LEGACY_COLLECTOR_INVENTORY` (`scripts/evidence/providers/legacy-bridges.mjs`) if superseding a legacy adapter.

## Legacy collector disposition

The machine-verifiable inventory lives in `LEGACY_COLLECTOR_INVENTORY` (`scripts/evidence/providers/legacy-bridges.mjs`):

- **`migrated-with-compat-projection`**: `pr_required_quality`, `pr_web_quality`, `pr_tooling_quality`, `pr_rust_quality`, `pr_ci_triad` — collected once by `ci.pr-quality` / `ci.pr-ci-triad` and projected read-only for existing normalizer/prompt consumers until those consumers read `EvidenceCollection` directly.
- **`bridged-to-canonical-envelope`**: generic post-merge/staging direct runs, E2E receipts, Case readbacks, deployment attestations, agent telemetry, and `source_manifest` — bridged into typed `Evidence` items by `legacy.ci-evidence-envelope` and `source.acceptance-manifest`.
- **`retained-scoped-bridge`**: narrowly scoped historical PR (`#2917`, `#3001`, `#3195`, `#4117`, `#4448`, `#4533`, `#2984`) and post-merge historical adapters — preserved with unchanged narrow authority and explicit retirement conditions; never widened to generic admission.

## Security and trust boundaries

- All collection runs exclusively in the trusted-main Acceptance harness with read-only permissions; target PR/branch code is never executed with credentials.
- No tokens, secrets, or unbounded raw logs may enter `EvidenceCollection` or `acceptanceModelView`.
- The deterministic updater job (`applyCommand`) remains the sole Issue writer and independently re-authenticates exact-head required Quality before projecting Pass.

## Verification

- `node scripts/evidence/selftest.mjs` (also invoked by `./gates/run acceptance-executor-selftest`).
- `./gates/run acceptance-executor-selftest acceptance-ci-evidence-selftest acceptance-agent-selftest acceptance-admission-selftest requirement-acceptance-selftest workflow-conventions`.
