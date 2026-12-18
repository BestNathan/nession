---
title: "Nession CI, E2E and acceptance qualification timing"
description: "Stage-specific Quality, Acceptance, Full E2E and deployed qualification without unnecessary repeated gates"
topic: workflows
categories: ["acceptance","ci","e2e","release"]
status: verified
created_at: 2026-11-03T09:34:15Z
updated_at: 2026-12-18T07:17:25Z
sources: ["https://github.com/BestNathan/nession/blob/5eaaf2cf07d50ed805b8961a012127f60dba9111/docs/architecture/acceptance-sc-format.md","https://github.com/BestNathan/nession/blob/5eaaf2cf07d50ed805b8961a012127f60dba9111/.github/workflows/e2e-full-regression.yml","https://github.com/BestNathan/nession/issues/2323","https://github.com/BestNathan/nession/blob/4a5436a8770fed9367a0820eef38417b77525943/.github/workflows/ci-quality.yml","https://github.com/BestNathan/nession/blob/4a5436a8770fed9367a0820eef38417b77525943/scripts/ci/quality-scope.mjs","https://github.com/BestNathan/nession/blob/4a5436a8770fed9367a0820eef38417b77525943/.github/workflows/acceptance-case-smoke.yml","https://github.com/BestNathan/nession/issues/2917","https://github.com/BestNathan/nession/pull/2931","https://github.com/BestNathan/nession/blob/185cd5fbcf9934a5ad4adeccbdca75ec2f178262/scripts/acceptance-sources.mjs","https://github.com/BestNathan/nession/blob/185cd5fbcf9934a5ad4adeccbdca75ec2f178262/.github/workflows/agent-sc-acceptance.yml","https://github.com/BestNathan/nession/issues/3068","https://github.com/BestNathan/nession/blob/5575cdbbdc3ffabbe08dd5f7b3e26ba8919470ef/scripts/acceptance-plan.mjs","https://github.com/BestNathan/nession/blob/5575cdbbdc3ffabbe08dd5f7b3e26ba8919470ef/scripts/issue-contract.mjs","https://github.com/BestNathan/nession/blob/5a54f11f530c1c075fcefb86c36d8b760d79e655/.github/workflows/agent-sc-acceptance.yml","https://github.com/BestNathan/nession/issues/3388","https://github.com/BestNathan/nession/blob/b22222fe1107c0d61ecb228cb78cd30f24d40659/scripts/acceptance-executor.mjs","https://github.com/BestNathan/nession/pull/3603","https://github.com/BestNathan/nession/issues/3581","https://github.com/BestNathan/nession/blob/0c5aef6a09a23fa228a141409cc0b2aee1363dba/scripts/ci/quality-scope.mjs","https://github.com/BestNathan/nession/issues/4672","https://github.com/BestNathan/nession/blob/5d4e0d122855623d59920013e5b8c0057408560c/docs/architecture/unified-evidence-infrastructure.md","https://github.com/BestNathan/nession/blob/5d4e0d122855623d59920013e5b8c0057408560c/scripts/evidence/index.mjs","https://github.com/BestNathan/nession/issues/4859","https://github.com/BestNathan/nession/pull/4864","https://github.com/BestNathan/nession/issues/4892","https://github.com/BestNathan/nession/pull/4900","https://github.com/BestNathan/nession/blob/d290c2d5b2049e3df60b0c53863a78c4e2677525/docs/architecture/unified-evidence-infrastructure.md","https://github.com/BestNathan/nession/blob/d290c2d5b2049e3df60b0c53863a78c4e2677525/scripts/evidence/index.mjs","https://github.com/BestNathan/nession/blob/e938434b823f1db79c1eea421273566e1c655dcc/docs/architecture/acceptance-sc-format.md","https://github.com/BestNathan/nession/issues/5383","https://github.com/BestNathan/nession/blob/632e0ed91d9faa6e9bbbcf0afd883a8a3934b69a/gates/README.md","https://github.com/BestNathan/nession/issues/5451"]
---

# Nession CI, E2E and acceptance qualification timing

## Stage-specific evidence

Protected build and applicable Quality checks govern integration to main.
Issue-owned SC and selected E2E evidence govern closure. Release qualification
and periodic Full Regression have separate targets and receipts. Under #5383,
deployment is requested only for a deployed SC or separately authorized work.
Shared staging is an environment using main snapshots.

| Boundary | Meaning |
| --- | --- |
| **PR exact HEAD** | Source/CI evidence or an executed source-aligned Case, according to the declared assertion |
| **Merged main SHA** | Proof needing the exact integration revision, trusted main identity or authorized merged-source runner |
| **Deployed revision** | Authenticated workload and artifact identity plus the required actual environment assertion |

Each Success Criterion has a `when` and a `method`. Verification tier measures
scope independently. A fixture proves its exercised behavior. Full-stack CI
can prove a real integrated assertion in its own runtime. A deployed assertion
must observe the actual authorized environment. Original-head PR proof may
complete after merge using authenticated evidence at that head.

## PR proof and historical read compatibility

Both Agent and Case are supported for PR criteria. Agent reads authenticated
source or CI evidence. An eligible Case Smoke result flows through trusted
Case Ingest before projection. Historical merged staging plans, Stage table
layouts, `pre-merge` receipts and earlier Case Smoke behavior remain readable
at their original source. The Development Complete → Main Promoted →
Regression Qualified → Released sequence is historical release vocabulary.
Issue closure uses the trusted reconciler and the Issue's own contract.

## Immutable orphan-source evidence for read-only Acceptance (#3068)

A selected `method: agent` Success Criterion may declare immutable evidence inputs in an optional, separate Issue `## Acceptance Sources` section. The canonical `Acceptance Plan` remains limited to `when / branch / environment / method`; declarations do not select a proof stage or create a third proof method. Trusted-main `scripts/acceptance-sources.mjs` permits only the explicitly approved `prototype`, `knowledge` and `gitops` orphan branches, an existing reachable full 40-character source commit, and precisely enumerated allowlisted text files within fixed file/byte budgets. It validates source Git tree modes, UTF-8, safe paths and target staging-root collisions, then creates an SC-scoped read-only view and content-addressed manifest. A changing branch tip cannot change a pinned source.

The trusted `Agent / SC Acceptance` router stages only currently eligible Agent SCs; model tools remain read-only, and source/comment instructions and model citations cannot expand trusted authority. Source declarations and manifest identity bind verdict and reuse digests without changing the historical digest of no-source Issues. A narrowly cutoff-bounded historical GitOps archive path remains for older explicitly marked Issues; new and no-source Issues must never implicitly archive entire branches or comments.

A source file proves only its pinned bytes and structure: prototype HTML does **not** prove Pages publication, Knowledge content does **not** prove a public readback, and a desired-state GitOps file does **not** prove reconciliation. These still require independently authenticated publication/runtime evidence and the applicable `method: case`. The [#3068 Case Smoke run](https://github.com/BestNathan/nession/actions/runs/42569458181) observed five source-aligned historical PR-head Case Smoke Pass results at head `1086b28a3ac7333cbd68a470d6c14a09cba0db66`; Those historical Smoke runs document the execution observed at that source. Current PR Case projection additionally requires trusted Case Ingest.

## Full E2E and cost

The current `E2E / Full Regression` performs exact-main-SHA qualification when runtime changes require it; it also has separate periodic health-admission logic. An explicitly tooling-only/non-applicable push yields authenticated **Not Required** evidence, **not** Full Pass. Mixed, unknown or browser-affecting changes must not be silently omitted. A successful GitHub workflow is not itself an authenticated Issue acceptance record.

## Scope-aware PR Quality and Case Smoke (#2917)

The [merged Quality routing](https://github.com/BestNathan/nession/blob/4a5436a8770fed9367a0820eef38417b77525943/.github/workflows/ci-quality.yml) executes the **trusted Main** `scripts/ci/quality-scope.mjs` against the **exact PR head versus merge-base**, or the exact Main-push first-parent diff; it does not assume a historical PR head contains today's selector. A positively classified agent-development Markdown fixture has no Rust/Web/Tooling Quality applicability. Historically #2917 used global conservative fallback for unknown paths; **#4672 supersedes that policy** for valid complete diffs (see below). Unverifiable or empty integration diffs remain conservative. The stable required `web-check` aggregates applicable `tooling-check` and `web-tests` results after parallel execution; failure, missing/unknown outputs and skipped *required* families fail closed. The individual Gate catalog/definitions and Rust coverage rules are unchanged.

[Case Smoke](https://github.com/BestNathan/nession/blob/4a5436a8770fed9367a0820eef38417b77525943/.github/workflows/acceptance-case-smoke.yml) validates contracts and selects source-aligned fixtures before provisioning Rust, Web, tmux or Chromium. Current PR-linked Case criteria can receive their own verdict through trusted Case Ingest. Agent criteria use separately authenticated read-only evidence. A PR with no selected source-aligned Case records Not Required instead of running representative runtime Cases. Representative infrastructure Cases remain in the main/manual/scheduled lane. An eligible real Case or unknown entitlement cannot be silently treated as absent. The separate E2E planner retains its independent risk/Issue-selection policy.

A verified Main `web-dist` artifact is emitted only after the applicable `web-check` aggregate passes. The trusted [source attestation](https://github.com/BestNathan/nession/blob/4a5436a8770fed9367a0820eef38417b77525943/scripts/ci/web-dist-source-attestation.mjs) verifies producer source/repo/branch, exact SHA, Run/Attempt, required jobs and steps. It distinguishes **both Web tests and dist skipped** as authenticated `WEB_DIST_NOT_REQUIRED_V1` (no artifact check), versus actual `WEB_DIST_SOURCE_V1` and restoration. A mixed skip, foreign/stale source or missing job must fail. Real positive proof: [Quality producer 42378852053](https://github.com/BestNathan/nession/actions/runs/42378852053) and [Web Dist consumer 42379261477](https://github.com/BestNathan/nession/actions/runs/42379261477), both exact Main SHA `4a5436a8...`, restore and preview parity successful.

### Per-family positive applicability and independent fallback (#4672)

The [activated selector](https://github.com/BestNathan/nession/blob/0c5aef6a09a23fa228a141409cc0b2aee1363dba/scripts/ci/quality-scope.mjs) separates trustworthy changed-path facts from family-specific impact. On a complete nonempty diff, each of Rust, Web, Native, Tooling, Workflow and Instruction independently selects its positive inputs; unmatched repository paths select Tooling diagnostics only, not implicit Rust/Web/Native execution. Mixed changes union the applicable families. Unknown scripts and shared Gate dependencies retain explicit Rust/Web-local conservative rules until their input boundaries can be proven. Invalid path facts or empty integration diffs conservatively select all families; a failed diff or malformed NUL input blocks scope instead of fabricating a valid result. The selector logs matched paths and named reasons alongside its stable boolean outputs.

Positive boundaries cover Cargo manifests/lock/toolchain and native transitive crates, protocol codegen outputs, shared checker infrastructure and the root README (a real Rust CLI integration-test input). The [canonical routing self-test](https://github.com/BestNathan/nession/blob/0c5aef6a09a23fa228a141409cc0b2aee1363dba/scripts/ci/quality-scope.test.mjs) checks unknown paths, mixed inputs, Cargo local paths, literal includes and manifest-relative external assets; both Rust and Tooling suites run the guard. Arbitrary dynamically constructed input paths still require owner review and registration. The independent E2E/Case applicability policies are unchanged; a skipped inapplicable job is not an executed Pass.

Implementation: [PR #4676](https://github.com/BestNathan/nession/pull/4676), main merge `0c5aef6a09a23fa228a141409cc0b2aee1363dba`; [exact integration-head Quality](https://github.com/BestNathan/nession/actions/runs/45973966034), E2E and Case Smoke succeeded before protected merge. This proves the policy source was activated, not the complete live config-only routing receipt: [disposable probe #4681](https://github.com/BestNathan/nession/pull/4681) and SC-04 require separate authenticated scope/job evidence. No performance SLA is claimed.

### Measured performance — separate exact-head PR samples

A disposable unmerged [probe PR #2931](https://github.com/BestNathan/nession/pull/2931) recorded three independent GitHub Actions runs (Ubuntu 24.04; one sample per class). Measured values are **workflow created-to-updated wall time**, not isolated CPU/test time.

| Change category | Before comparable run | After exact-head run | Observed Quality wall time |
| --- | --- | --- | --- |
| Fixture-only | [42371357810](https://github.com/BestNathan/nession/actions/runs/42371357810) — 370s | [42379218472](https://github.com/BestNathan/nession/actions/runs/42379218472) — 24s | -94% |
| Web-only | [42377591120](https://github.com/BestNathan/nession/actions/runs/42377591120) — 404s | [42379309835](https://github.com/BestNathan/nession/actions/runs/42379309835) — 230s | -43% |
| Terminal Rust + Web | [42375105508](https://github.com/BestNathan/nession/actions/runs/42375105508) — 367s | [42379657576](https://github.com/BestNathan/nession/actions/runs/42379657576) — 259s | -29% |

The after Quality jobs all passed with their applicable suites and required aggregate. Fixture-only Case Smoke dropped from ~246s to 28s without runtime build. **Do not extrapolate these three observations to a guaranteed CI SLA**: source commits/inputs, caches and scheduling differ; they are not same-SHA paired A/B trials and no multi-sample variance is established. The mixed probe's [E2E job 42379657588](https://github.com/BestNathan/nession/actions/runs/42379657588) **failed closed** because the disposable source PR had no Issue-linked E2E plan; that does *not* provide product E2E Pass evidence. Correctness and independent Acceptance obligations must still be met by real feature PRs.

## Bounded GitHub evidence projection (#3581)

The deterministic Acceptance Issue updater proves PR-source supersession before projecting a result. It needs only the exact previous/next SHAs, comparison ancestry metadata and associated PR identity; the full compare payload (commits, files, diffs) and unrelated PR fields are not provenance.

`scripts/acceptance-executor.mjs` projects the required fields through `gh api --jq` and caps the `gh` child buffer at an explicit 8 MiB. A response above the cap, invalid or truncated JSON, missing comparison metadata, or a full 100-entry PR page is an explicit bounded-provenance error and fails closed: the updater performs no Issue projection and never treats partial bytes as authenticated evidence. `verifiedPrSourceSupersession` still owns SHA/PR-source authentication; bounding collection removes neither ancestry nor Issue-association checks. The historical failure was Node `spawnSync gh ENOBUFS` on a large comparison after the upstream acceptance executor and artifact download had already succeeded, leaving genuine evidence unapplied.

Evidence: Issue [#3581](https://github.com/BestNathan/nession/issues/3581), merge [PR #3603](https://github.com/BestNathan/nession/pull/3603) at `b22222fe1107c0d61ecb228cb78cd30f24d40659`; source-aligned Cases `e2e/acceptance/cases/3581/SC-01|SC-02` prove the large-response success and the fail-closed negatives. SC-03 stays Pending until trusted main records an actual affected-PR updater receipt.

## Unified Evidence Infrastructure (#4859)

Acceptance consumes read-only facts from a single trusted-main evidence registry (`scripts/evidence/index.mjs`, contract in [unified-evidence-infrastructure.md](https://github.com/BestNathan/nession/blob/5d4e0d122855623d59920013e5b8c0057408560c/docs/architecture/unified-evidence-infrastructure.md)) rather than ad-hoc prose-gated PR collectors:

- **Canonical envelopes (`scripts/evidence/contract.mjs`):** versioned `schema_version: 1` `EvidenceQuery`, `Evidence<T>`, and `EvidenceCollection` with deterministic `evidence_id` digests (excluding `observed_at` so identical readbacks deduplicate while newer attempts remain distinct), explicit subject-vs-target `relation` validation, contradiction preservation, payload size bounds, secret-key rejection, and `establishes_sc_verdict: false`.
- **Single registry and shared reader (`scripts/evidence/registry.mjs`, `scripts/evidence/reader.mjs`):** enforces unique provider IDs, bounded parallelism, per-provider timeouts, overall query budget, fail-closed invalid-item rejection, provider failure isolation, and request-local GitHub API deduplication so `ci.pr-quality` and `ci.pr-ci-triad` share one `ci-quality.yml` runs+jobs snapshot.
- **Objective applicability & read-only compatibility projections:** `populateCanonicalEvidence` in `scripts/acceptance-executor.mjs` exposes `evidence_summary` and read-only derived `pr_*` compatibility views (tagged with `derived_from_evidence_ids`) on ordinary PRs without special SC prose or Issue-number gating, while keeping skipped path-scoped jobs non-blocking for unrelated source-only SCs and preserving all existing Acceptance Plan/SC/Report grammar, normalizer barriers, narrow historical adapters (`LEGACY_COLLECTOR_INVENTORY`), and independent `applyCommand` exact-head required Quality writer re-read.

Evidence: Issue [#4859](https://github.com/BestNathan/nession/issues/4859), [PR #4864](https://github.com/BestNathan/nession/pull/4864) merged to `main` at `5d4e0d122855623d59920013e5b8c0057408560c`; SC-01..SC-04 passed via exact-head tooling Quality run `46811307713` and PR Acceptance run `46813439792` (`6a92ae290e07e3c374d35a38993441ec06fcf1b1`).

## Source-oriented Evidence Providers (#4892)

The #4859 registry was extended into the single canonical collection path, and the remaining Issue-specific collectors, CLI command routes and workflow allowlists were retired:

- **Ten generic providers** (`ci.pr-quality`, `ci.pr-ci-triad`, `ci.actions`, `git.lineage`, `case.e2e`, `deployment.lane`, `store.records`, `knowledge.publication`, `artifact.provenance`, `source.acceptance-manifest`) collect by source family and evidence type. No provider branches on an Issue number or SC prose; the former `legacy.ci-evidence-envelope` parallel provider is deleted, not wrapped.
- **Historical scope is data, not code.** `scripts/evidence/bindings.mjs` holds 60 immutable rows selected by exact anchor SHA/Issue/stage, and typed codecs in `scripts/evidence/codecs.mjs` replay the historical evidence shape. Adding a historical Issue adds a data row, never a collector.
- **One compatibility envelope.** The executor no longer accepts implicit or Issue-selected evidence files: the positional legacy argument and retired `collect*` command names are accepted-and-ignored (`scripts/evidence/legacy-invocation.mjs` writes nothing), and prepare always re-collects through the provider registry for the exact target. `ci_evidence` is a read-only projection of that same provider run.
- **Fail-closed provenance.** Providers require the source's own SHA/attempt/status/conclusion; missing identity is skipped, never defaulted to `run_attempt=1`, `event=push`, `main`, or a boolean `authenticated`/`proof` label. Non-ancestors never become `authenticated_lineage`; Not Required receipts carry their own plan decision; lane admission is bound to the authenticated run attempt/conclusion; deployment attestations use the attested source SHA, environment and revision.
- **Architecture Gate.** `evidence-architecture` (in the `quality-tooling` and `acceptance-tooling` suites) rejects new direct, wrapped or registry-wrapped Issue-specific collection paths, numeric Issue-key routing maps, direct collector imports outside `codecs.mjs`, and restored workflow collector routing, while accepting Issue-scoped queries and verified data-only bindings.
- **Migration ledger.** `scripts/evidence/migration-ledger.mjs` records 68 mechanically checked rows covering a 19-entry baseline inventory (including the retained read-only `source.acceptance-manifest` alias) and 50 expanded historical Issue rows, plus 60 data bindings; diagnostics fail closed on missing provider/binding coverage.

Evidence: Issue [#4892](https://github.com/BestNathan/nession/issues/4892), [PR #4900](https://github.com/BestNathan/nession/pull/4900) merged to `main` at `d290c2d5b2049e3df60b0c53863a78c4e2677525`; exact-head tooling Quality run [46926595398](https://github.com/BestNathan/nession/actions/runs/46926595398) at the final PR head `70c49a418`, trusted-main PR-stage `Agent / SC Acceptance` run [46931677617](https://github.com/BestNathan/nession/actions/runs/46931677617) (SC-01..SC-05 Pass; provider diagnostics `ci.pr-quality:collected(10)`), and the automatic main-push merged-agent acceptance [46932094094](https://github.com/BestNathan/nession/actions/runs/46932094094) at the merge SHA (SC-06 Pass; post-merge provider diagnostics `deployment.lane:collected(2)`, no legacy collector selection) supplied the activation receipts. The existing `Acceptance Plan`/SC/Report grammar, the trusted sole writer, and the independent exact-head required-Quality re-read are unchanged; no Evidence Store, scheduler or protocol field was added.

## Related knowledge

- [Nession Gate execution architecture integrity](nession-gate-execution-architecture-integrity.md) — canonical blocking-check routes, protected policy inspection and native exception evidence.
- [Web and App fixture visual baseline review and provenance](../web/web-and-app-fixture-visual-baseline-review-and-provenance.md) — exact diagnostic images, approved scopes and repair evidence for fixture baselines.
- [Nession GitHub Actions workflow domains and trust boundaries](nession-github-actions-workflow-domains-and-trust-boundaries.md) — why triggers, evidence and result projection are different owners.
- [Nession public Pages source publication and orphan-branch signals](nession-public-pages-source-publication-and-orphan-branch-signals.md) — deploy/readback verification is not a generic Quality Gate.

## Authority and limitations

The exact [SC authoring and lifecycle contract](https://github.com/BestNathan/nession/blob/5eaaf2cf07d50ed805b8961a012127f60dba9111/docs/architecture/acceptance-sc-format.md) and [Full Regression workflow](https://github.com/BestNathan/nession/blob/5eaaf2cf07d50ed805b8961a012127f60dba9111/.github/workflows/e2e-full-regression.yml) govern operational details. Deployed proof depends on a real authenticated environment/revision; production integration is not implied by successful staging acceptance.
