# Nession Pages

Independent public site for project introduction, AI workflow Agents, repository engineering indicators, active GitHub Issues/PRs, and metadata-only orphan Run Store inventory. See [Issue #1782](https://github.com/BestNathan/nession/issues/1782).

This is **not** the authenticated product Web UI. No product Web components, shared themes/tokens, auth, WebSocket or runtime endpoint is used. The Pages design is authored entirely under \`pages/\`. The UI is a React 19 + TypeScript Vite MPA with its own locked (\`pages/pnpm-lock.yaml\`) and minimal runtime dependencies (\`react\`, \`react-dom\`); Node 24 is the base build requirement, and pinned Protocol generation additionally requires Rust/Cargo.

## Build locally (sanitized / offline-capable)

\`\`\`bash
cd pages
# Before installing dependencies, run native projection and security tests offline.
../gates/run pages-native-offline
pnpm --dir .. --filter @nession/pages --fail-if-no-match install --frozen-lockfile
pnpm run dev      # public-safe local fixtures; no token, Rust or server
pnpm run check    # TypeScript + Node projection/security tests
pnpm test
pnpm run build    # UI + public data -> pages/dist/

# individual inputs
pnpm run build:ui
pnpm run build:data
pnpm run preview
\`\`\`

Three independent inputs are assembled: a credential-free Vite UI build, the trusted Node/Rust public data projection, and the curated prototype publisher. Vite writes only to an isolated \`.build/ui\` directory and can never empty \`dist/data\` or \`dist/prototypes\`. The build also writes \`dist/artifact-manifest.json\`, the trusted closure of both HTML entrypoints and every compiled JS/CSS/static asset with exact SHA-256 digests; the publisher readback verifies anonymous HTTPS bytes against it, so a matching main SHA alone is not publication proof.

The build reads \`METRICS_DIR/metrics.json\` and \`METRICS_DIR/agent-metrics.json\` from a read-only, pinned checkout of the canonical \`metrics\` orphan branch. It reads the AI Role/Instance registry from \`automation/agents/registry.json\` in trusted main. With \`GITHUB_TOKEN\`, it additionally queries the GitHub Issues/PRs and orphan ref metadata APIs at **build time**. Only strictly selected public fields are written into \`dist/data/site.json\`.

\`\`\`bash
METRICS_DIR=../metrics-store \
SOURCE_MAIN_SHA=<40-hex-SHA> METRICS_SHA=<40-hex-SHA> \
GITHUB_TOKEN=<read-only-token> node scripts/build.mjs
\`\`\`

If a source is unavailable the snapshot retains \`null\` / \`unavailable\` rather than inventing zero or success. Aggregate tokens and costs are not attributed to individual Agents. Orphan ref presence must not be interpreted as verified append-only protection. All browser links are bounded to the public GitHub repository.

The source-backed Workflow explorer lives at `workflows.html`. The build reads a curated set of actual `.github/workflows/*.yml` files from the checked-out source revision and publishes `dist/data/workflows.json` separately from the evidence snapshot. Solid arrows are derived exclusively from declarative `workflow_run` and reusable `workflow_call` references. Event triggers shown in details are *not* automatically inferred producer→consumer links. Missing/malformed source definitions fail the static build; no browser GitHub token/API, invented runtime status or SC verdict is published. Its tests run with the standalone Pages gate. Source topology follows the deployed main revision (scheduled refresh as a fallback) rather than claiming real-time execution state.

### Published Workflow Explorer verification

The public entrypoint is [Workflows](https://bestnathan.github.io/nession/workflows.html) (separate from the product Web UI). Every static build records the exact checked-out `SOURCE_MAIN_SHA` in `data/workflows.json`; its 27 curated workflow nodes and their source-file links are pinned to that revision. An edge indicates only a declared `workflow_run` or `workflow_call`, never a verified execution chain, Acceptance verdict or Issue ownership.

Publishing has a stricter proof than a successful artifact upload or matching main SHA alone. The **Deploy / Public Pages** workflow compiles the UI in a credential-isolated job, then the trusted main-push build validates the graph shape and SHA, records independent SHA-256 digests for `workflows.html` and `data/workflows.json`, and writes the trusted compiled-artifact manifest. The deploy job compares those digests and every manifest-listed compiled file against the **anonymous HTTPS responses** in bounded readback loops alongside `site.json`. A wrong graph revision, missing route, stale CDN response, altered HTML/JS/CSS or JSON, or mismatched digest keeps the deployment job failed. The successful deployment emits a `Public Workflow topology verified` log line containing the main SHA, node count and both digests. The authenticated workflow Run/Attempt and log, not this README or browser output, are the post-merge publication evidence; Success Criteria are independently evaluated by the trusted Acceptance flow.


The static UI uses hash navigation (\`#/agents\`, \`#/work\`, etc.) so direct deep links work under the repository's GitHub Pages base path without rewrite rules. Deployment is owned by a **separate, trusted, main-based workflow PR** per \`.github/AGENTS.md\`; it must not build, deploy, or modify \`web/\`.


## Documents / Protocol Reference

Requirement owner: [#3195](https://github.com/BestNathan/nession/issues/3195).
The E2E declaration there explicitly owns the new `pages-documents` browser spec
and existing `pages-overview` regression at the exact PR head; publish only
after the trusted Issue-selected E2E evidence is verified.


The first version of `#/documents` is a **Protocol Reference**. It projects
the compile-checked Protocol Unit catalog from canonical Rust contracts via
`cargo run --quiet -p nession-protocol-codegen -- --schema`. Each protocol shows
its owner, wire, contract versions (v1/v2), full request/response JSON Schema,
nested field paths, response variants, types, requiredness and descriptions.
No handwritten Pages protocol registry is maintained.

**Since Nession** is **one field**, e.g. `0.36.0`, not a compatibility
matrix. Contract v1/v2 selects which protocol schema is being displayed.
Nession release SemVer (0.x.y) instead identifies **when the field started
being supported**. The version is displayed only when the release-tagged
schemas prove a transition from absent in the immediately preceding release
to present in that release, with no later unverified gap. Otherwise the
value is `Unknown`. If the latest verified release lacks a field visible
in current main, the value is `Unreleased`; this is not a claim that main
is a published release. Never infer the introduction date from the latest
Cargo workspace version or assume all prior Releases lacked the field.

`pages/scripts/protocol-release-history.mjs` lists official stable GitHub
Releases, resolves every `vX.Y.Z` Git Tag to its **commit SHA**, and prefers
a verified immutable `nession-protocol-schema.json` Release asset (envelope
`schema_version: 1`, `source: {repository, tag, sha, version}`, `schema`
containing that tag's Rust-generated JSON Schema). Without an asset,
a separate credential-free build step (`generate-protocol-history.mjs`)
can fetch the exact tag, compare its commit SHA to GitHub's resolved SHA,
create an isolated temporary Git worktree, and run **that tag's** Rust codegen.
The result is cached under its commit SHA. Only the latest eight asset-less
Releases are auto-reconstructed per run; cached older versions remain
available to the reader. Missing older snapshots show `Unknown`, never
an assumed absence.

Historical Rust codegen runs **before** the credentialed publisher step,
without inherited GitHub tokens or the runner's HOME/CARGO_HOME; its
compilation is bounded. `build.mjs` is a read-only cache consumer and
**never executes a historical tag** in the token-bearing process. Older
Releases such as v0.35.0 predate the generator and therefore remain
`Unknown` until a verifiable historical schema is available. A future
Release-asset producer can replace historical compilation without adding
manually maintained `since` metadata.

The Pages static artifact carries exact main SHA and observed release
provenance. The Rust generator runs at the pinned main checkout; failure
blocks a trusted public build. The current main source Cargo version is
development metadata, never a statement of released availability.

The base Pages build requires Node 24 and the locked UI dependencies
installed with `pnpm --dir .. --filter @nession/pages --fail-if-no-match install --frozen-lockfile`; the trusted data-projection scripts themselves remain
independent of frontend packages. Trusted Protocol projection additionally
needs Rust/Cargo and Git (for historical tag reconstruction). Set `PAGES_PROTOCOL_CACHE_DIR` to a persistent,
trusted build cache to reuse previously compiled tag snapshots. Deterministic
fixtures may provide `PAGES_PROTOCOL_SCHEMA_FILE` instead of invoking Cargo
for the current main revision; `PAGES_OFFLINE=1` disables GitHub history reads.

Run `node pages/scripts/generate-protocol-history.mjs` **in a separate,
credential-free environment** before the credential-bearing Pages
`node pages/scripts/build.mjs` step. Both commands must share
`PAGES_PROTOCOL_CACHE_DIR`. The Deploy workflow caches only the
`schema-<tag-commit-SHA>.json` files, never historical source or build
outputs.

## Knowledge Explorer / public reading surface (#2664)

The native Pages route \`#/knowledge\` reads \`data/knowledge.json\`, an allowlisted,
bounded projection of the public \`knowledge\` orphan branch. It provides a
topic-first article directory, category/full-text search, source-grounded
Markdown reading, pinned evidence links and a view of the single global
\`CHANGELOG.md\`. On narrow screens, the list navigates to a full article
and Back returns to the list.

In the trusted \`Deploy / Public Pages\` workflow, checkout \`knowledge\` into
\`knowledge-store\` with \`persist-credentials: false\`, execute
\`node scripts/knowledge-ledger-contract.mjs check knowledge-store\`, and pass
\`KNOWLEDGE_DIR\` and exact \`KNOWLEDGE_SHA\` to the Pages build. Pages only
publishes a static projection and never writes the branch or grants a
Knowledge publisher identity. The deploy readback checks the exact published
Knowledge SHA, article count and JSON SHA-256 from anonymous HTTPS responses.

For offline Pages tests and local builds without a \`knowledge\` checkout,
\`data/knowledge.json\` has \`status: "unavailable"\`, not an invented empty
or verified ledger. A provided-but-invalid checkout fails the build. Markdown
is rendered using DOM text nodes, a small allowlisted inline/block subset and
safe HTTPS links; never insert Knowledge content as HTML or execute it.

The Knowledge ledger remains subordinate to current canonical code, Gates,
owner decisions and docs. \`verified\` refers to article source provenance,
not actual live system behavior. Git commits, not invented article IDs or
version files, are the historical snapshots. The dedicated Knowledge writer
security boundary is governed separately by #2358.

## Phase 2-A — public source-backed observations

The build-only `agent-metrics.json` source supplies rolling 7-day and 30-day `runs.by_provider` and `runs.by_workflow` counts, and 7-day `runs.by_issue` counts. The versioned public projection includes only bounded, safe category names, observed nonnegative integer counts and source metadata. Missing observations remain `null` / N/A (not an inferred zero). It does **not** establish causal PR↔Agent linkage, exact-SHA Acceptance verdicts, live presence, per-Agent cost or orphan integrity. The independent Pages layout and UI do not depend on product `web/`.

## Per-Agent observed executions (Issue #2720)

The canonical `agent-metrics.json` producer classifies **Agent execution**
`result.status` values into success, failure, cancelled, timed out and unknown.
A workflow-only contract check is not an Agent invocation. One persisted Agent
execution record is counted per canonical Run/Attempt/unique execution identity;
re-runs are separate attempts, not extra internal model requests. Unknown Agent
IDs/roles are counted as **unattributed**, never guessed by Workflow or Provider.

For each source-observed identity, rolling 7d/30d windows include exact
success/failure/other totals and a bounded recent Run/Attempt sample. The public
`#/agents` roster now links to `#/agents/<role>/<agent-id>` details and safe
GitHub Actions Run links. GitHub workflow success, Agent execution success and
SC Acceptance are distinct facts: the public view shows only the second. Source
coverage, stale/unavailable data, historical source schema, missing IDs, bounded
sample size, and a zero-classified-outcome denominator remain explicit. No raw
Metrics records, private model output, token, checkpoint or session identities
enter `data/site.json`. Data is generated from the pinned Metrics source at
Pages build time, not fetched with browser credentials.

## Phase 2-B1 — public PR HEAD evidence

Recent GitHub Actions Run metadata is fetched **only during the independent Pages build** and validated against exact, same-repository PR HEAD SHA, canonical workflow path/event, positive Run/attempt identity and bounded listing. The Collaboration view reports each canonical CI/E2E **workflow outcome**, never a Success Criterion / Acceptance verdict or an Issue↔PR/Agent causal join. No observed run means Not observed within a 100-run snapshot, not a claim about all history.

## Phase 2-B2 — source-only Issue Timeline PR references

For up to 12 public Issues, the independent Pages build requests GitHub `cross-referenced` Timeline events (bounded 100 events per Issue). A displayed PR must have a canonical same-repository GitHub Issue/PR API and HTML path. Deduplicated and capped at 6 PR links per Issue; a 100-event Timeline is labeled **truncated**, and a failed API fetch **unavailable**. A cross-reference is a GitHub mention/source link, not verified Issue ownership, implementation, Agent provenance, exact PR HEAD or SC Acceptance. Browser code never calls authenticated APIs.

## Public export safety and freshness (Phase 2-B3)

Public metric freshness is evaluated against each canonical source's `generated_at`, **not** the Pages build time (8-hour fresh threshold, then stale; missing/future-skewed source unavailable). Standalone Pages performs a fail-closed release audit of the versioned allowlisted JSON payload: bounded Issue/PR, registry and source references; canonical GitHub links; finite metrics; no injected fields, private local addresses or filesystem paths. Untrusted free-text Issue titles/providers are redacted before export when they contain private host/path information. Source freshness and site build times are displayed independently. This is a public publication gate, not an orphan-store integrity certificate.

## Phase 2-B4 — public current-HEAD PR review observations

For at most 12 displayed open PRs, a trusted build-time read-only GitHub API fetches up to 100 PR Review events each. Pages validates the GitHub PR identity, exact current PR HEAD commit SHA, review ID, submitted time and canonical review source URL; publishes only the latest valid event with an explicit available/truncated/unavailable observation window. Historical APPROVED reviews on old commits are not presented as current, and a current-HEAD APPROVED event does not certify aggregate merge readiness or trusted SC Acceptance. Review bodies, author data and comments are never exported. Incomplete API windows preserve Not observed semantics. This does not establish the Issue→implementing PR→Agent Run chain or #1690 orphan integrity.

## Phase 2-C1 — source-bound Issue Agent Run observations

The trusted standalone build reads only the pinned canonical Metrics checkout's last seven UTC days of `raw/workflows/{issue-audit,requirement-acceptance,agent-provider-smoke}/DATE/*.json` under a strict source-file budget. The canonical Agent telemetry validator, exact original storage path, repository, workflow, event, Run ID and attempt must match. A dirty/drifted Metrics checkout, path escape, symlink, invalid record or conflicting identity fails closed to `unavailable`; bounded windows display `truncated`. All raw Agent records stay server-side and only allowlisted source facts (Issue, workflow Run/Attempt, SHA, optional Agent ID/role/provider, observed tokens/duration and canonical GitHub Actions link) enter the public JSON.

GitHub Run identity is labeled **independently verified** only if the already bounded GitHub Actions window matches the same Run/attempt/repository/workflow/event and any exact target SHA. Otherwise it is **Not independently verified**. Crucially, `PR linkage: Unlinked` is always explicit: an Issue number in a Metrics run summary does not prove an implementing PR, Developer/Reviewer succession, a trusted Acceptance SC Pass, or #1690 orphan integrity. Missing Agent IDs and metrics remain null. No product `web/` dependencies, browser token, raw Provider session or privileged writer are introduced.

### Canonical mixed producer compatibility

The `requirement-acceptance` Metrics directory can contain the historical `Agent / SC Acceptance` (`workflow_dispatch`) producer as well as the current `Acceptance / Orchestrator` (`pull_request_target`) producer. The public reader recognizes **only these explicit allowlisted producer identities**, checks the original storage path and target Issue before publishing, and verifies each against its own canonical Actions workflow path when an exact Run/attempt is observed. An unrelated historical record cannot invalidate a different selected Issue's observation window. This does **not** promote old Acceptance to a current SC Pass or imply an implementing PR. Post-merge production source status must be checked independently from passing synthetic tests.

### Verified public deployment receipt

A successful independent Pages workflow now verifies that the exact anonymous HTTPS `/data/site.json` bytes match the trusted build's SHA-256, checks the pinned main SHA and measures the `agent_run_source` coverage and actual public Issue Agent Run count. The result is printed in its authenticated deployment job log as either `source_backed_observation` or `not_observed`. Only a completed same-repository main-push deployment at the **exact target SHA**, with unique successful build/publish jobs and matching attempt, successful digest/HTTPS verification steps, and one unambiguous actual log marker, can produce a `verified_public_pages_agent_observation` for trusted post-merge Acceptance. This cannot establish implementing-PR ownership, a trusted SC verdict on its own, or strong Run Store integrity. A truncated coverage window is explicitly marked truncated.

## Phase 2-C2 — truthful Issue/PR evidence deep links

The standalone Work list exposes refresh-safe static hash views at `#/work/issue/<number>` and `#/work/pr/<number>`. These only render **already bounded, schema-validated** records in the current generated public snapshot. Unknown or malformed IDs show an explicit unavailable view; they do not trigger a privileged browser API request or imply that the record does not exist. A local Issue view separates GitHub Timeline **cross-reference mentions** from pinned canonical Metrics Run/Attempt observations and always says `Implementation relationship: Unknown / Unlinked` and `PR linkage: Unlinked`. A local PR view independently displays current-HEAD Review, CI and E2E observations and always says the implementing Issue/Agent/Slice and trusted SC verdict are **not attested** by these independent records. No shared-number heuristic, public approval claim, provider session, auth token, orphan integrity assertion, or product Web UI dependency is added. These views are not the final authoritative #1664 causal producer contract; parent #1906 remains source-gated.

## Phase 2-C3 prerequisite — authenticated implementing PR receipt (upstream #1664)

The existing trusted result ingester first verifies GitHub Controller/worker Run/Attempt, signed dispatch/Outbox identity, exact PR HEAD and authorized `agent/issue-<issue>-` branch using GitHub REST. A **v2** `authenticated_agent_task_result` can preserve that already-verified `implementing_pr` as `repository`, `number`, `head_sha_at_attestation` and `relation=trusted_pr_head_at_result_attestation`; its other source/Agent/Action/Artifact identities retain their original types. A v1 result lacks this binding and remains **Unlinked**, not inferred. The v2 receipt does **not** attest a logical Slice ID, current PR HEAD after subsequent changes, trusted SC verdict, or remote Store integrity. For #1906 to project even this historical PR edge, the trusted `agent-store` producer/ingester and #1690 live write protections must first emit a **real source receipt** with independently checked provenance and exact SHA. Public Pages does not scan arbitrary orphan files or trust Issue comments as implementing-PR proof; no browser token or new writer is introduced.

## Phase 2-C4 — offline-first Lineage projection + pinned E2E evidence

The standalone public schema now has `work.lineage` (version 1, source coverage and per-edge source ref) and `work.acceptance_e2e` (bounded source-backed test outcomes). Their trust boundaries are intentionally distinct.

**Lineage**: `pages/scripts/lineage.mjs` accepts only a fully typed, authenticated-at-attestation historical producer receipt: Issue/PR, PR HEAD at attestation, developer/reviewer, agent identity, precise Run/Attempt, `action_id`, immutable source-ref SHA and writer receipt digest. The field `slice_id` remains null: a dispatch Action is not a logical Slice. A changed PR HEAD, mixed repository, missing writer source or ambiguous duplicate never produces a public verified edge. **The current public builder supplies no authenticated producer input, because live `agent-store` has not been provisioned or independently attested. Thus `lineage.status=unavailable`, and the UI must show Unknown / Unlinked.** A schema-valid v2 JSON or GitHub Timeline mention alone cannot authorize this join; a trusted pinned producer-source adapter is still required under #1664/#1690.

**E2E evidence, not an Acceptance verdict**: the trusted main-only Pages workflow checks out `acceptance-results` read-only, pins its exact Git SHA and passes it to `pages/scripts/acceptance-e2e.mjs`. The bounded (7-day / 110 run directories / 24 records) reader rechecks the canonical `issue_e2e_run` and trusted issue projection receipts at the exact PR HEAD, same Run/Attempt, plan/artifact digest, test IDs and real counters against **independent GitHub E2E / Tests and E2E / Test Ingest successful workflow Runs**. A missing GitHub entry, truncated window, drifted checkout, foreign repository, stale attempt, forged row or unsafe file never creates a per-ID Pass. The public projection contains only ID, Pass/Fail/Pending/Error, Issue, exact SHA, Run/Attempt and canonical GitHub link; it never exports the rich Issue readback, private project text or raw artifact. It distinguishes source `unavailable`, `truncated` and `available` with no observed matching entries. **An E2E Pass is not a trusted SC Acceptance Pass.** Actual SC results stay Unknown until a separate canonical, independently attested Acceptance SC reader exists.

The read-only projector and reader ship with deterministic positive/negative and mobile deep-link tests under `pages/tests` and `e2e/tests/browser`; no new producer, privileged browser API, App token, metrics writer, product `web/` dependency or store-integrity badge is introduced. Parent #1906 remains Open until real authenticated Producer/Slice/SC sources and final acceptance exist.

## Phase 2-C5 — GitHub workflow-scoped E2E source windows

In a busy repository, the first 100 *mixed* GitHub Actions Runs may contain no `E2E / Tests` or `E2E / Test Ingest` for the current sampled PRs, even when the pinned `acceptance-results` Store contains authentic exact-SHA per-ID receipts. The build now queries the **two workflow-specific** GitHub Actions Run windows independently (up to 100 each), pins their canonical workflow path/name/event/repository identity and deterministically rejects malformed or duplicate Run IDs. Both must be obtainable; a source API failure is **`unavailable`**, not an observed zero. Either window reaching 100 is marked `truncated` even if selected records are found. The pinned E2E reader checks the full bounded 100+100 identity set so a trusted Ingest at offset greater than 100 cannot disappear from verification. Test/result/plan/Artifact and source SHA correlation, safe public fields, no client token, and **E2E Pass ≠ Acceptance SC Pass** remain unchanged. An actual absence of matching *current PR HEAD* records continues to mean `not observed in this bounded window`; it is not proof of no tests. This work neither creates a source-backed Issue→PR→Agent causal edge nor claims audited orphan integrity.


## Agent Store source readiness (parent #1906)

The standalone build performs an optional, read-only GitHub API inspection of the canonical `agent-store` ref. It resolves the ref to a 40-character commit SHA, reads the **root tree pinned to that SHA**, and re-reads the ref to reject mid-build drift. Public source metadata is deliberately limited to the canonical ref link, pinned SHA when valid, and one of: `missing` (ref not found), `empty` (verified Git tree has exactly zero entries), `present_unverified` (a bounded nonempty tree but **no authentic result or writer provenance yet**), or `unavailable` (API/source/malformed input failure).

This does **not** authenticate any agent implementation or infer Issue→PR/Slice/SC links. A branch being present, or even containing a JSON file, is not proof of the v2 trusted producer contract, authorized Store writer, audit anchor or exact HEAD. Those must be verified by a separate source adapter under #1664/#1690 before Lineage may move from Unlinked to Verified. Normal empty and unavailable states are shown explicitly in evidence deep links without creating browser GitHub requests or publishing private checkpoint data.

## Phase 2-C6 — pinned internal Agent v1/v2 result decoding

`pages/scripts/agent-result-candidates.mjs` supplies an **internal-only** bounded, read-only candidate decoder for canonical Agent Store `workflows/issues/<issue>/results/<run>-<attempt>-<action>.json` when a Store has actual records. It checks the local Git working tree against an exact source SHA, source path/type/size and no symlinks, every v1/v2 source/run/action/target SHA and PR-attestation-time identity, and returns a minimal `unverified_result_candidate`, never raw provider payloads or arbitrary HTML URLs. V1 remains PR-Unlinked. The companion tests exercise real disposable Git repositories including an empty orphan tree.

**Trust boundary:** an authenticated result's `source.verified=true` and the `implementing_pr` field are claims in Git bytes, **not** independent proof that an authorized Publisher wrote them. The exported candidate gate always returns `null` until a separate verified original Developer/Reviewer Run+Attempt+Artifact and Store CAS writer/readback origin is implemented. The current production Pages builder does **not** load or export these candidates; its public `work.lineage` status remains Unavailable/Unlinked. A real source plus separate authorized writer controls (#1690) are required before any verified historical causal edge, logical Slice, SC Pass or store-integrity badge can be shown.

### GitHub E2E source event compatibility (#1946)

The canonical `E2E / Tests` workflow emits both `pull_request` and `push` events on `main`. Its read-only workflow-scoped source listing accepts both event kinds, while continuing to validate workflow path/name, repository identity, positive Run/Attempt and bounded results. **Only `pull_request` events can satisfy the separate exact-PR-HEAD, pinned canonical E2E/Test Ingest proof reader**. A successful main-push E2E result cannot become an Issue SC Pass, PR provenance or verified lineage. Unknown, mismatched, foreign, truncated and unavailable sources retain their explicit states.

## Canonical public E2E readback for merged Acceptance (#1977)

A separately owned, trusted Acceptance collector in `scripts/acceptance-pages-e2e-readback.mjs` may verify an **actual merged-main Pages deployment** only after the public `data/site.json` has been served anonymously. It binds the downloaded bytes to the exact completed `Deploy / Public Pages` Run/Attempt, unique successful Build/Publish jobs, recorded SHA-256 and immutable `source.main_sha` / `source.acceptance_results_sha`. The collector reads public output only and does not ship a token to the browser or create an orphan writer. It is scoped to the canonical #1946 and #1977 post-merge evaluations. A truncated E2E evidence window, including zero currently matched per-ID tests, is **partial coverage**, never SC Pass or an assertion that no tests ever executed. If a newer deployment supersedes the target SHA, verification fails closed to Pending. This documentation is Pages-owned and ensures the standalone Pages project is independently rebuilt on the companion implementation merge; no `web/` component or design asset is imported.

The regression E2E IDs for this public surface are `pages-overview` and `pages-evidence`, declared by the owning Issue contracts and executed by the existing trusted Issue-selected E2E planner. A passing **full-suite** Playwright run is not itself the per-Issue canonical projection receipt: CI must independently bind selected IDs, original PR HEAD, Run/Attempt, plan/Artifact digests and the trusted Test Ingest. The linked #1946 and #1977 Success Criteria remain subject to their own Acceptance plan and independent result projection.


## Interactive prototypes

The **Prototypes** link is a native hash route in the independent public Pages app: `https://bestnathan.github.io/nession/#/prototypes`. It reuses the existing Pages navigation, footer, typography, responsive grid and palette; the Overview page also includes a design-lab entry. **The old `/prototypes/` gallery URL now redirects to that native route**, rather than serving the orphan branch's separate gallery UI. Each card still opens a **standalone interactive HTML** page, e.g. `https://bestnathan.github.io/nession/prototypes/terminal-fixed-cols-2487/index.html`, rather than a GitHub source viewer. Standalone pages display a small Pages-themed bar linking back to the integrated library and to immutable GitHub source.

The prototype sources remain in the isolated `prototype` branch. Trusted `Deploy / Public Pages` checks out its exact SHA read-only and publishes a bounded, static-asset-only copy into `pages/dist/prototypes/`; the published HTML shows a separate **View source** link pinned to that SHA. The generated `prototypes/manifest.json` declares the exact published prototype source SHA and available paths. No prototype code executes in CI and no runtime Nession credentials are embedded.

Publication is **event-driven** ([Requirement #2519](https://github.com/BestNathan/nession/issues/2519)). On every ordinary push to the orphan `prototype` branch, the unprivileged branch-local `.github/workflows/prototype-changed.yml` emits a tiny successful `Prototype / Change Signal` workflow run; the default-branch, main-owned `Deploy / Public Pages` listens to that workflow via a tightly scoped `workflow_run: completed` event. The trusted Pages workflow checks the upstream branch/repository/event/conclusion and publishes the **current read-only prototype branch SHA** through the existing static-asset-only sanitizer and independent HTTPS digest verification. The signal uses only `contents: read` and cannot publish, dispatch privileged workflows, read private Agent state, or execute prototype assets. The existing 4-hour full rebuild, main push and manual dispatch remain unchanged; there is **no 15-minute polling**. A push made with GitHub Actions' ordinary `GITHUB_TOKEN` does not generate new workflow runs; automated prototype writers using that token must use an approved GitHub App token or a separately trusted explicit dispatch. Verify live manifest SHA and HTML URL before claiming the preview is online. Browser delivery, mock behavior and production Acceptance remain distinct evidence.


## Phase 2-C — pinned Agent Store result observations (#1906)

The public Work Issue detail can expose *observed, unverified* Developer/Reviewer
Run+Attempt metadata from genuine, pinned `agent-store` Git blobs. At build
time, the reader validates the original result path, Git blob SHA-1 against
byte content, strict canonical v1/v2 result schema, bounded record/Issue window
and unchanged Store branch ref. A malformed, drifted, ambiguous or unsafe
snapshot fails closed to `unavailable`; an incomplete scan reports `truncated`.
Write-ahead Publisher intent files are **not** authenticated task results and
never become visible Agent observations.

The public `work.agent_result_observations` payload contains only safe
Issue/role/Agent/Run+Attempt identity and canonical GitHub Actions links.
Claimed PR metadata is retained in the allowlisted record for validation but
**never promoted into a verified causal edge or a displayed implementing PR
relationship**. Every observed candidate is labeled `unverified_candidate`;
the UI continues to show `Unknown / Unlinked` for implementing PR/Slice and
`Unknown` for SC Acceptance. Only a *separate*, independently authenticated
producer/artifact/Publisher/writer attester may supply `lineageEvidence` to
`projectLineage()`. A source record's own `verified` field, an authentic Git
blob, or matching Issue/PR IDs cannot perform that authentication. Strong
orphan-write protection remains owned by #1690, not this Pages projection.
