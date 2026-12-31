# Orphan Run Store security rollout — #1690

## Verified starting point (2026-10-15)

Three public orphan refs exist: acceptance-results, task-results and metrics. At the observed baseline all three have protected=false and the single repository main Ruleset (18303429) is disabled. The separately captured current Git tree observations are in scripts/run-store-migration-baseline.json. They are **migration observations**, NOT an external/WORM anchor or retroactive proof of past writes.

Writers: acceptance-results uses acceptance-case-ingest, e2e-scenario-ingest and e2e-test-ingest; task-results uses task-result-ingest; metrics uses metrics-agent-telemetry and metrics-repository. These six must all be migrated before the write restriction is enforced. Agent-store is not provisioned and must never contain private plaintext in a public branch.

## Stage A — read-only discovery, no privileged mutation

The canonical audit implementation is scripts/audit-live-run-stores.mjs. The Store / Governance Audit workflow now reuses it with separately labeled repository-main migration observations. It verifies live GitHub API head versus Git fetch, orphan ancestry from that baseline, each linear append and immutable path classification, forbidden ordinary fast-forward overwrite and deletion. Its read-only companion scripts/run-store-governance-live.mjs inspects GitHub Ruleset DETAILS, not merely the protected badge. The audited workflow has contents:read and actions:read and never writes an orphan ref, a Ruleset or an Issue.

The Ruleset policy requires, for EACH exact refs/heads/{store}, an active repository branch Ruleset containing creation, update, deletion, non_fast_forward and required_linear_history, with precisely ONE GitHub App Integration bypass matching RUN_STORE_WRITER_APP_ID in always mode. RepositoryRole, User, admin or unrelated App bypass does not pass. A config match is not a live writer-denial test.

Because GitHub REST `GET /repos/{owner}/{repo}/rulesets/{id}` (and GraphQL `bypassActors`) omits `bypass_actors` for any token lacking repository `Administration: write` (including `GITHUB_TOKEN` and `Administration: read`), Nession deliberately **does not** provision a dedicated high-privilege GitHub App or long-lived administration Secret for routine CI. Instead, Store governance uses a two-tier audit boundary (#5449):

1. **Daily automated routine audit (`Store / Governance Audit`, read-only `GITHUB_TOKEN`)**:
   - Runs with `permissions: contents: read, actions: read` only (no privileged Environment, no extra App/Secret).
   - Verifies 4-store orphan Git ancestry (`acceptance-results`, `task-results`, `metrics`, `agent-store`) and every observable Ruleset invariant: active enforcement, exact 4-ref coverage (`exclude: []`), all five required rules (`creation`, `update`, `deletion`, `non_fast_forward`, `required_linear_history`), and GraphQL `updateAllowsFetchAndMerge: false`.
   - **Fails closed (exit 1)** on any Git ancestry anomaly, disabled/widened/missing Ruleset, missing rule, unreadable or `true` `updateAllowsFetchAndMerge`, or readable wrong/empty `bypass_actors`.
   - When all observable checks pass and **only** `bypass_actors` is omitted by GitHub, the routine job succeeds (`ROUTINE_PASS_POLICY_PENDING`) while keeping `protected_by_server_ruleset: false` and emitting `RUN_STORE_POLICY_OBSERVABILITY_V1` (`verdict: unobservable_by_this_credential`, `maximum_supported_result: Pending`) so routine green status is never mistaken for full App-only policy Pass.
2. **Privileged `bypass_actors` audit (Owner on-demand via existing admin identity)**:
   - Executed only during initialization, after any Ruleset change, or during manual governance review using the Owner's existing authenticated `gh` admin session: `node scripts/run-store-governance-live.mjs owner-bypass-audit <ABS_OUTPUT_JSON>` (strictly read-only `GET`/GraphQL; never mutates Rulesets or stores).
   - Fails closed if any of the four Store refs is unobservable or does not match `RUN_STORE_WRITER_APP_ID`.
   - Emits a traceable JSON snapshot containing `audited_by_login`, `trusted_main_sha`, `observed_at`, Ruleset `id`/`updated_at`/`bypass_actors`, deterministic `snapshot_sha256`, and explicit invalidation conditions.
   - **Evidence invalidation conditions**: any change to Ruleset `id`, `updated_at`, `enforcement`, `conditions.ref_name`, `rules`, `updateAllowsFetchAndMerge`, or `bypass_actors` (`snapshot_sha256` or `updated_at` drift, surfaced in daily `policy_summary`); any change to `vars.RUN_STORE_WRITER_APP_ID`; any change to governed `POLICY_REFS`; or any change to `scripts/run-store-policy.mjs`. This snapshot proves Ruleset configuration at `observed_at`, not live write-denial or WORM anchoring.

Read-only governance history comparison can succeed while authorization is absent; that produces a FAILED audit with a retained report. GitHub Actions run failures and retention-limited artifacts are not an independently durable alert channel. They do not constitute Acceptance SC Pass.

## Stage B.0 — App writer connectivity and opt-in migration (2026-10-15)

The repository owner created a dedicated GitHub App. The main-owned workflows now have an
explicit opt-in writer-token mode and the new `Store / App Writer Smoke` workflow verifies
its *real* installation token on a uniquely named disposable `run-store-smoke/<run-id>-<attempt>`
ref. That smoke must succeed **after merge** on trusted `main` before changing production
writer mode. Probe cleanup is head-SHA-leased and will refuse to delete a ref that advanced
beyond the probe's last recorded head. This smoke does **not** prove denied writes to any
protected production ref.

Required repository Actions configuration:
- Variable `RUN_STORE_WRITER_APP_ID`: numeric **GitHub App ID** (not installation ID).
- Secret `RUN_STORE_WRITER_APP_PRIVATE_KEY`: the GitHub App private PEM key (never print or commit).
- Variable `RUN_STORE_WRITER_MODE`: after **verified main App smoke** (run `38687705225`, merged SHA `bcfb61ed8e20715774e6b76f302f134467d3d194`), **unset or `app`** routes all six canonical workflows (seven write-capable jobs) to scoped short-lived App tokens; explicitly set `legacy` only for emergency rollback **while Rulesets remain disabled**. Unsupported modes and App-token failures fail closed, never silently fall back to GITHUB_TOKEN.

The App mint action is SHA-pinned to
`actions/create-github-app-token@fee1f7d63c2ff003460e3d139729b119787bc349` (v2),
with `repositories: nession` and `permission-contents: write`. The token only goes to
trusted writer steps; upstream Actions artifact downloads, Issue projection API updates,
Task branch cleanup and repository_dispatch continue using the separate workflow
`GITHUB_TOKEN` authorization contract. Metrics checkouts disable persisted credentials;
store pushes inject the selected credential only at publication.

### Stage B.1 — App-default production canary

PR #1808 merged to `main` on 2026-10-15 after the exact SHA Quality/E2E/Acceptance gates passed. Its post-merge `Store / App Writer Smoke` [38687705225](https://github.com/BestNathan/nession/actions/runs/38687705225) completed authenticated App token mint, disposable create/append/idempotent replay and owned-ref cleanup.

After the separate **App-default** rollout PR merges, trusted `main` jobs use App tokens by default (provided the repository Variable is unset or exactly `app`). Confirm the **effective mode** without reading secrets: each real canary job's `Mint scoped App token` step must be **success, not skipped**, and its archive/commit push must succeed. For the E2E Test workflow verify **both** Test and PR publication jobs if eligible. A skipped job due to no authenticated producer artifacts does not prove App ingestion.

Run a bounded multi-source matrix of Case, Scenario, Test, Task, Agent Metrics, and Repository Metrics on production without creating synthetic signed evidence or resetting any orphan ref. Record run IDs, trusted source SHAs, committed Store refs/heads and idempotent retry/collision proofs. Keep unauthorized Ruleset enforcement **disabled** until this evidence has passed and every writer has a non-disruptive rollback strategy. The `legacy` mode is a temporary break-glass control ONLY before protected refs become App-only; `GITHUB_TOKEN` should lose `contents: write` in a later reviewed reduction after protected writes are fully migrated.

**Do not activate Rulesets merely because a token smoke or source Gate passes.**
The workflow `GITHUB_TOKEN` still retains its legacy contents:write for rollback and
separate Task cleanup. App-mode rollout must be exercised by actual Case, Scenario, Test,
Task and Metrics production ingests with immutable replay/collision evidence before
all unauthorized normal updates are denied by exact-ref Rulesets. App-protected
refs must first have a tested authorized bypass. No workflow deliberately
force-pushes or modifies the three production ref histories to test migration.

## Stage B — minimal privileged App and Ruleset (administrator required)

GitHub Rulesets restrict ordinary fast-forward updates in addition to force pushes; see https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/available-rules-for-rulesets and https://docs.github.com/en/rest/repos/rules.

1. Independently create/install a minimum-privilege GitHub App for this repository, granting only necessary Contents:write access. Record the App installation ID and set the nonsecret RUN_STORE_WRITER_APP_ID for observation. Never put the App private key in agent sandboxes, PR checkouts, untrusted producers, a public orphan store, git remote URLs or output logs.
2. Before changing any production Ruleset, stage the App writer on a DISPOSABLE ref or disposable repository. Real app append and exact idempotent replay must succeed. Divergent same-key append must fail. Two simultaneous approved writers must use expected-head CAS and bounded retry without force or history reset.
3. Prepare EVERY one of the six existing main-owned writer workflows to mint short-lived App tokens and push through their trusted job only. Preserve the existing serialization groups acceptance-results-ingest, task-results-ingest, metrics-writer. Do not introduce arbitrary-ref workflow_dispatch or run PR-supplied code with a privileged token. Keep the original GITHUB_TOKEN permissions as read-only wherever possible.
4. Activate the exact-ref Ruleset only AFTER all six trusted App writes are proven. Configure creation/update/deletion and force-push block, linear history and the reviewed App Integration as the only bypass. A Ruleset restricting all writers is an outage, not success.
5. Run the real denial matrix ON DISPOSABLE REFS: user PAT, unrelated GITHUB_TOKEN, untrusted-ref workflow and ref delete/rewrite/ordinary fast-forward overwrite must be denied. The approved App append must work. Capture exact actor, token source CLASS (never token), attempt ID, run URL, source/commit SHA and GitHub API HTTP status. Then verify actual Case/Scenario/Test/Task/Metrics ingestion after the change. Until these exist, SC-02/03/04/09 are not live proof.

Note: A bypass App can still write disallowed file paths unless its scripts enforce the immutable contract. Retain scripts/run-store-integrity.mjs staged validation for every publisher. Signed-looking Git author labels are not authentication.

## Stage C — external checkpoint and read-only recovery

The existing `Store / Run Store Integrity Audit` workflow stays disabled until an independently reviewed RUN_STORE_AUDIT_ANCHORS_JSON and RUN_STORE_AUDIT_ENABLED=true are provisioned. An Actions repository secret can be changed by an administrator; it is NOT WORM. Use separately controlled immutable/signed checkpoint storage, containing ref names, commit SHA, tree SHA, canonical path/blob digest, monotonic checkpoint number, signer and timestamp. A separately held private signing key is outside this repository's administrative boundary.

Rehearse a **read-only restore drill** into an isolated clone: verify head ancestry against the independent checkpoint, full Git tree and byte digests, representative legacy/new Run Record references, and record the first corrupt delta. Preserve the source and signature. Do not force-push, re-root, delete evidence, rewrite migration baselines or automatically mark SC Pass. A real incident requires independent alert delivery, a separately approved restore and key/authority rotation. GitHub Actions artifacts can expire and cannot be promised as permanent retention.

If GitHub repository plan, Ruleset API, or App-bypass permissions cannot enforce ONLY approved writers, keep enforcement Pending and use an independently controlled write ingress rather than inventing success. No Ruleset defeats repository/org administration authority.

## Proof and dependency boundary

- An unanchored baseline proves only ancestry since an observed Git commit **under continuing trust in this main repo**. Historical v1 records are not retroactively signed.
- The live audit is read-only, with policy failures surfaced as workflow failures and source-aligned artifacts. No second Issue Acceptance writer or orphan store is created.
- Immutable encrypted agent-store fixtures belong to the existing agent-checkpoint-store Gate. Production private checkpoint encryption, resume and agent-store provisioning remain #1664 responsibilities.
- Preserve SC-02/03/08/11 and any unsupported real producer/ingester evidence as Pending until independent real-world evidence exists.
