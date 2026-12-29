# Repository Gates

> **Incremental cutover** — Git hooks and the `just check`/developer quality aliases route through Gate IDs; workflow-specific setup/deployment and remaining self-test routing are tracked under #1242.

`gates/` is the repository Gate system. Gate IDs are stable kebab-case APIs; a Gate behaves like a test: green is terse, red is exhaustive.

```text
gates/
├── run
├── route  # live Git hook suite selection
├── run-selftest.sh
├── checks/<gate-id>.sh
├── suites/<suite>.gates
└── lib/
    ├── common.sh
    └── common-selftest.sh
```

## Runner

```bash
./gates/run protocol-integrity web-eslint
./gates/run --suite quality
./gates/run --list
./gates/run --list-suites
./gates/run --describe protocol-integrity
./gates/run --validate
```

The runner executes the complete selection rather than failing fast. Exit 0 means all pass; 1 means invariant failure with no runtime error; 2 means an invariant was unproven or catalog/config/tooling failed. ERROR dominates FAIL.

Successful command output is buffered/discarded and prints one line. FAIL/ERROR expands reason, repair, command, owner and complete underlying output.

## Contract

Every `checks/<id>.sh` declares `GATE_ID`, `GATE_NAME`, `GATE_COMMAND`, `GATE_SUCCESS`, `GATE_FAILURE`, `GATE_REPAIR`, `GATE_OWNER`, and `gate_check`. Filename stem and `GATE_ID` must match exactly.

Known prerequisites use `gate_require_command`, `gate_require_path`, or `gate_require_env`. Missing tooling/context is ERROR, never a green skip. For the shared `gate_run_invariant`
helper, exit 1 (and cargo test's exit 101) means an invariant FAIL; other
nonzero statuses mean ERROR/unproven. Adapters whose command has different
exit semantics must classify explicitly; they must not blindly map all
nonzero subprocess statuses to an invariant failure.

`./gates/run --validate` verifies executability, filename/ID identity, required metadata, suite syntax and suite references. The runner avoids Bash 4-only features so it works with macOS Bash 3.2.

## Gate-owned impact declarations

The [dependency audit](dependency-audit.md) records the migration baseline, historical consumers and unresolved boundaries.

Each executable Gate declares its own match mode, repository-relative input
patterns and required tools alongside its descriptive metadata. Place literal
single-quoted assignments and Bash arrays before `gate_check`. Use reviewed
capability IDs from `gates/lib/catalog.mjs`. Include the checked inputs and
their detector, fixtures, imported modules, configuration, embedded assets and
build inputs. The catalog adds the Gate's own definition and shared runtime
paths to its effective inputs.

| Mode | Decision within the requested profile |
| --- | --- |
| strict | Run on a verified input match. Use only after auditing the dependency boundary. |
| loose | Run on a match and on every nonempty unmatched diff. The plan records the fallback. |
| always | Run on every request, including an empty diff. |

Patterns match the entire case-sensitive repository path. A single `*` matches
zero or more characters within a component. A `?` matches one character.
A whole `**/` component matches zero or more directory components, so
`**/Cargo.toml` includes the root manifest. A trailing `/**` matches descendants.
Literal arrays have no shell expansion or negation. Git paths retain spaces,
tabs and newlines, including both endpoints of a rename.

```bash
./gates/catalog --json
./gates/run --describe rust-format --json
./gates/impact --suite quality-rust --suite quality-tooling --base "$base" --head "$head"
./gates/impact --explain rust-format --base "$base" --head "$head"
./gates/impact --suite pre-commit --staged
./gates/impact --suite pre-push --candidate --base "$base" --head "$head"
```

Use full Git object IDs. The CLI reads immutable policy objects from its own
checkout, and `--source-root` locates the source diff. Staged planning reads
declarations from the pinned index tree. Use `--candidate` with an explicit
range to replay the declarations for a proposed push source. A planner result
records selection. Direct Gate and suite execution use `gates/run`.

## Suites

Suite files contain Gate IDs only: no commands, repair prose, changed-file rules, secrets, or setup. The `pre-commit` and `pre-push` suites are live hook stage allowlists. `gates/route` selects applicable IDs based on staged/pushed paths, then invokes `gates/run`. Other suites remain explicit profiles for their consumers.

## Rollout boundary

The hook invokes `gates/route` for its stage. Clean worktree is a mandatory
development contract enforced by the first Gate in each stage
(`dev-workspace-commit` and `dev-workspace-push`, owned by
`scripts/check-dev-workspace.sh`):

- **Pre-commit**: pins the index after screenshot maintenance, then runs
  `dev-workspace-commit` first. It allows staged changes, rejects unstaged
  tracked changes, non-ignored untracked files, unmerged entries, and
  unauthorized ignored source/config files, and never automatically deletes or
  stages user files. Content Gates then run via `gates/run-staged-index` on the
  pinned index tree, and both index identity and clean unstaged worktree state
  are verified before and after execution.
- **Pre-push**: reads every ref update from Git, validates that all pushed
  updates resolve to the single current worktree `HEAD`, and runs
  `dev-workspace-push` first to require a clean tracked/index worktree matching
  `HEAD` with no untracked or unauthorized ignored files. Selected content
  Gates execute **directly in the current worktree** (no temporary clone),
  reusing the worktree's `target/` and incremental build outputs. Only explicit
  ignored build/dependency/cache/test/IDE outputs (such as `target/`,
  `crates/*/target/`, `node_modules/`, `web/dist/`, `.playwright-mcp/`) are
  permitted; ignored source/config files (such as `.env`, root Node config
  overrides, or `.git/info/exclude` source files) are rejected so they cannot
  contaminate direct verification. A missing remote base keeps the fail-closed
  full `pre-push` suite fallback. Non-HEAD pushes, multi-source pushes, and
  remote ref deletions are explicitly rejected — push each branch from its own
  clean linked worktree, and delete remote branches via GitHub PR/UI or a
  documented administrative path. `HEAD`, index, ref/tag bindings, and worktree
  cleanliness are verified before and after execution to fail closed on
  concurrent mutations.

The pre-commit and pre-push profiles retain their fast static and unit-test
scopes. Full integration, coverage and browser checks have separate profiles.
Use `just gate <id>`, `just gates <suite>` or `./gates/run <ids...>` for
unconditional execution.

The `quality-rust` suite executes the canonical workspace Rust test route:
`rust-test-unit` selects every lib/bin target and `rust-test-integration`
selects every integration test target through `scripts/rust-test-route.mjs`;
`rust-test-route-contract` rejects a suite or selector that omits a
test-capable crate/target, records the inventory in the CI step log, and
requires every declared exception (package, integration target, coverage
test-name skip) to carry a reason. `scripts/check-coverage.sh` thresholds are
coverage policy, not execution selection (#4064).

The Server Handler locality Gate (`server-handler-locality`) is included in the
`quality-rust` and aggregate `quality` suites. Its isolated self-test and
concurrency stress test are exposed by `just check-protocol` after the
protocol-integrity Gate. See #1258 for the handler locality contract.

## Browser regression routing

In normal E2E CI, `e2e-playwright` wraps the canonical `e2e/run test --all`
runner. For scoped PR and push runs, `e2e-visual-scoped` (owned by
`scripts/e2e-visual-selection.mjs`) selects a bounded visual Gate family
(`none` | `web` | `app` | `all`) from the exact diff and emits an authenticated
`E2E_VISUAL_SCOPED_RECEIPT_V1` receipt without expanding ordinary PRs to Full;
see [scoped-visual-gate-routing.md](../docs/engineering/scoped-visual-gate-routing.md).
Explicit snapshot regeneration is a mutable developer/workflow operation
and is intentionally not treated as a passing Gate. Browser dependency setup
and Rust/Web builds remain workflow-owned prerequisites.

## Hook routing contract

`gate-router-contract` exercises the production hooks with real Git objects,
staged-only commits, unstaged/untracked/unauthorized-ignored rejections,
direct current-worktree pre-push execution with `target/` reuse (no temporary
clones), non-HEAD/multi-source/deletion rejections, concurrent mutation
fail-closed checks, filename whitespace, rename and delete inputs, missing
objects and suite mutations. Git reads NUL-delimited paths with rename
detection disabled. An unreadable index blocks a commit. The staged-index
fixtures execute the real runner and Rust/Web Gate adapters against private
index snapshots.

## Release version contract

`release-version-consistency` is the single Gate owner for Rust/Web version equality. Staging and Release version jobs call it before producing/publishing version-derived artifacts; version-forward decisions, tagging and GitOps remain workflow operations. `release-version-consistency-selftest` checks matching versions, mismatched versions and unreadable inputs in an isolated fixture, and runs in the PR quality Rust suite.

## Custom detector fixture coverage

The `detector-selftest-coverage` and `gate-consumer-parity` Gates verify that
Quality profiles include the production detectors and their negative fixtures.
Register a new detector with its fixtures and the profile that owns its proof.

## Quality execution

The protected `scripts/ci/quality-plan.mjs` planner compares the protected
catalog and proposed source catalog against the exact Git diff. Both selections
contribute required IDs. A changed declaration qualifies its own Gate. Removing
a required capability or suite obligation raises a planning error. A verified
empty two-parent diff runs the full candidate profile. The immutable plan
records the selected IDs, reasons, profile membership and required capabilities.

Quality includes the Rust and Tooling suites and the three CI profiles for Web,
Workflow and Instruction. Native macOS qualification is owned by the
`quality-native` suite, consumed by the release lane and exercised by the
protected preflight. #5231 removed the legacy `ci-quality.yml` inline native
job; the six former inline obligations are now authenticated through their
canonical Gate receipts plus workflow-owned artifact transport. These preserve the original directly invoked
Web negative fixtures, Acceptance checks, pinned Actionlint, controller/Store negatives, repository analytics, WS runtime baseline and Darwin arm64 native qualification (`native-macos-compile`, `native-macos-process-discovery`, `native-macos-process-stress`, `native-macos-runtime`). The workflow uses the plan to
prepare execution environments and the running Gate uses its usual exit
contract. The artifact records the base, head, policy SHA, run, attempt and
digest. The unified receipt verifier maps each retired inline obligation to
its planned Gate job and artifact before the protected aggregate can succeed,
and the five family jobs are receipt-only compatibility projections for the
stable status names.

The WS baseline, native runtime, analytics, workflow assertions and Web dist
have independent producer inputs in `scripts/ci/quality-producers.mjs`; during
the bounded compatibility window those planner outputs remain a read-only
projection of the Gate decisions. Coverage,
Web dist source attestation and downstream release evidence retain their own
verification rules. The legacy scope API projects the same Gate decisions for
callers which consume applicability flags. New Gate input declarations belong
beside the Gate. The [dependency audit](dependency-audit.md) records the
post-cutover consumer inventory.

### Gate execution routes

The `gate-architecture` Gate checks literal Gate and suite selectors in
workflow, composite action, hook and Justfile entrypoints, including shell-interpreter
and supported environment-forwarder invocations. It follows static shell wrappers
with cycle and depth bounds. Standalone reusable checks in CI, Git hook and
Justfile routes are detected across those wrappers. The Pages build-artifact
assertion has an exact job, step and inline-program binding. The reviewed
Prometheus provisioning version probe binds the complete Quality step; compile-only Rust
commands remain build orchestration. Existing Store duplicate prerequisite
checks are bound to their exact workflow, job, step, command, owner and
expiry in the detector. The Store workflow owner must retire the duplicated
calls through the reviewed workflow path. Protected Quality and preflight
routes reject computed commands, direct Gate adapters, duplicated planner or
receipt entrypoints, and standalone checks recognized by the Gate catalog.
Reusable workflows and composite actions called by protected Quality inherit
those checks. The architecture checker consumes a limited shell execution
grammar. Dynamic script generation and general-purpose program analysis
remain outside its coverage.

The Gate also tracks the standalone Chrome lifecycle check under [#5451](https://github.com/BestNathan/nession/issues/5451). Its
exception binds the approved [#5413](https://github.com/BestNathan/nession/pull/5413)
workflow and runner policy, including the reviewed extraction and executable
ancestry repairs ([#5476](https://github.com/BestNathan/nession/pull/5476) and
[#5490](https://github.com/BestNathan/nession/pull/5490)), by exact Git blob IDs and rejects additional direct
execution entrypoints. The protected Quality planner and policy preflight
apply their own copy of the rule to candidate Git objects, classifying reused
commands using the union of protected and candidate catalog declarations.

The manual [#5411](https://github.com/BestNathan/nession/issues/5411)
authorization remains a separate decision. Retiring the exception requires
equivalent native proof from a registered Gate and a trusted receipt that
binds the exact source and independently observes the renderer and teardown.
The replacement policy and review are tracked in [#5453](https://github.com/BestNathan/nession/issues/5453).

### Inspecting a proposed Quality policy

Run **CI / Quality Policy Preflight** from protected `main` with the
40-character candidate commit SHA. The dispatch revision supplies the
inspection code. It also supplies the default baseline. To inspect another
active policy, pass its exact protected ancestor as the baseline. The job reads the candidate's Git objects and
archives both manifests and any compatibility blockers in
`quality-preflight-<run>-<attempt>`. Each manifest identifies the policy
commit, complete tree, component object IDs and scope output mappings.

For a missing component or output, fix the named producer at the candidate
revision. For a lost Gate input or suite obligation, restore the declaration
and run a new comparison against the current baseline. Record the dispatch
SHA, candidate SHA, run and attempt with the review. This static comparison
supplies review evidence; the required convergence verdict is owned by the
protected preflight below.

### Protected workflow-producer admission

A PR that changes the ordinary Quality workflow producer
(`.github/workflows/ci-quality.yml`) on protected Main is admitted by the
trusted Convergence classifier. The classifier binds the exact PR base, head
and producer blobs, then publishes `nession/convergence-qualification` as
pending. `CI / Quality Policy Preflight` runs from the protected control revision: it
validates policy bundle/obligation invariants (`quality-plan-bundle.mjs`),
validates the candidate `ci-quality.yml` against hardened protected contract
fixtures (`quality-policy-fixtures/check.mjs`, rejecting self-green
`rust-check`/`web-check` or bypassed protected-Main pins), and seals a
contract-only qualification record without executing a second heavy Gate
workload environment (#5370). `.github/workflows/ci-quality.yml` is the sole
canonical executor of business, integration, coverage, and native Gates.
`finish_quality_preflight` publishes success only when that preflight
succeeded. No registry stage, owner-review dispatch or PR-description field
can defer or override the verdict, and the candidate's own Quality run cannot
authorize its own changed producer.

Gate definitions, suites, planner tests and evidence bindings change through
ordinary PRs. The planner compares the protected catalog with the candidate
catalog over the exact diff and requires the union of both selections, so a
changed Gate declaration qualifies only through an execution receipt for the
exact source. Removed declared inputs, narrowed suites, changed match modes or
an incompatible policy manifest fail planning closed.

The retired registry cannot return as an active dependency: ordinary Quality
pins the protected Main source at run start and its retry artifact preserves
that exact revision, while the required convergence verdict comes only from
the protected preflight. See
[quality-policy-governance-automatic](../docs/engineering/quality-policy-governance-automatic.md).

### Recovering a transient Quality failure (#5529)

`CI / Quality Gate` supports both GitHub Actions rerun modes fail-closed:

- **Failed-jobs / single-job rerun (`gh run rerun --failed` / `--job`)**:
  GitHub reuses the already-succeeded `scope` job (preserving its outputs and
  `quality-impact-<run>-<plan_attempt>` artifact) while incrementing
  `github.run_attempt`. Downstream matrix jobs and `atomic-receipts` consume
  `needs.scope.outputs.plan_attempt` (`QUALITY_PLAN_ATTEMPT`) and verify
  `1 <= plan_attempt <= run_attempt`, artifact creation strictly within
  `[scope.started_at, scope.completed_at]`, and (when `plan_attempt < run_attempt`)
  an exact match against GitHub's immutable Attempt `plan_attempt` `scope` job
  (`started_at`, `completed_at`, `head_sha`, `Bind protected Quality policy`,
  and `Preserve exact-source Quality plan`).
- **Full rerun (`gh run rerun <run_id>` / Re-run all jobs)**: GitHub clears
  prior-attempt artifacts and re-executes `scope` and the entire planned matrix
  under the new `github.run_attempt` (`plan_attempt == run_attempt`). On `push`,
  `scope` pins `$GITHUB_SHA` directly; on `pull_request` (`run_attempt > 1`),
  `scope` recovers the immutable Attempt 1 policy SHA from GitHub's immutable
  `/actions/runs/<run>/attempts/1` + `/attempts/1/jobs` (`Bind protected Quality
  policy [<sha>]`) and re-verifies protected `main` ancestry.

If Attempt 1's `scope` failed before binding a protected policy pin, or if a
needed plan artifact has expired, reruns fail closed. In that case, trigger a
fresh `pull_request` event (e.g. close/reopen the PR at the same head) so the
new run pins current protected `main` at attempt 1 and executes the full plan.
A deterministic failure always requires repairing its owner instead of retrying
the same input.

### Retired: Quality policy registry (2026-12-14)

The append-only `quality-policy-state` branch, its historical GitHub
runs/artifacts and the historical evidence readers remain **read-only**. The
`CI / Quality Policy Registry` and `CI / Quality Policy Review` workflows, the
Convergence registry-staging job and the writer helpers are removed. No live
workflow reads or writes the registry, and the `QUALITY_POLICY_REGISTRY_*`
variables and `quality-policy-registry*` environments are inert.

Historical readback of old registry evidence stays available offline through
`scripts/ci/quality-plan-review.mjs` (`read-review`, `read-registry-bootstrap`,
`read-registry-health`, `read-registry-publication-receipt`, `read-activation`)
and `scripts/evidence/quality-registry-history.mjs`. These readers
authenticate archived GitHub evidence; they grant no new authorization and
never write the branch.

### Exercising the candidate planner independently

Pass both `exercise_base` and `exercise_source` as exact commit SHAs to
**CI / Quality Policy Preflight**. The two revisions describe a PR diff that
the candidate must plan. The candidate executes in the lightweight CI
container with networking disabled and only the Git object database and
Node mounted read-only. The protected control recomputes the decisions from
Git objects and checks the candidate's output contract, including the baseline
Gate IDs, capabilities and inline obligations. This path can inspect a
baseline's catalog without executing its planner.

The `quality-planner-qualification-<run>-<attempt>` artifact records the
exercise and its digest; the Convergence classifier and the protected
preflight consume it for the required verdict. Historical registry activation
reviews bound the same artifact through `plannerExerciseDigest`, and those old
requests remain readable.

### Executing the independently qualified Gate plan

Set `execute_gates=true` on a preflight that has both exercise SHAs. The
protected verifier supplies the execution matrix from its independently
computed reference. Each workload job checks the source and control SHAs,
prepares only its declared capabilities and runs from a fresh container.
The source must contain the executable Gate runner and shared runtime
from the protected control revision. The job checks both files again before
running each Gate.
Dependency installation has temporary network access when required. The
runner disables npm lifecycle scripts and disconnects networking before
running Gates. Chromium comes from the protected lockfile and is mounted
read-only. The container receives no checkout credentials, CI command files
or shared writable caches.

This receipt proves execution of the planned Gate matrix. Record separate
exact-source evidence for required inline checks such as native macOS and
the Web artifact lane. The workload's GitHub jobs do not publish ordinary
PR check contexts.

Historical registry activation reviews additionally bound
`workloadExecution`, `inlineQuality` and the registry transition,
publication and health readers (`read-workload`,
`prepare-registry-transition`, `read-registry-publication-receipt`,
`read-registry-health`). Those requests and artifacts remain readable as
evidence; no live workflow executes them or writes the retired branch.

### Historical: Quality lifecycle acceptance readback (#4921)

Record the verified hosted locators in
`gates/quality-policy-lifecycle-evidence.json` on protected main. Use
`schemaVersion: 2` and `issue: 4921`. Set `bootstrap` to the publication
locator with `runId`, `commit`, `record`, `revision`, `qualityRun` and
`qualityAttempt`. By default acceptance finds the unique ordinary Quality
push for the protected main SHA it is assessing. To cite an earlier
authenticated run explicitly, set `admission` to that run's `head` and
`runId`. In both cases the successful first attempt must have started
after bootstrap and pinned the exact published registry commit. Use full
commit SHAs and decimal strings for GitHub IDs.

Acceptance verifies the protected publication, its GitHub review history,
the exact registry pin, ordinary Quality execution and required main
check contexts. The Issue close guard uses the same readback. This is a
read-only historical audit of the retired registry: the locator file and its
readers grant no live authorization and never write the branch.

## Two-level impact scoping (#5777)

Nession uses one canonical planner owner for both local hooks and remote CI:

- **Level 1 (Gate selection)** — `gates/lib/impact.mjs` chooses `selectedIds`
  for a verified `(base, head)` diff.
- **Level 2 (in-Gate execution scope)** — `gates/lib/scope.mjs` seals a
  digest-verified `executionScopes` (`nession.gate-scope.v1`) payload across:
  - `gates/lib/scope-rust.mjs`: transitive `normal`/`build` reverse deps plus
    1-hop `dev` reverse deps from `cargo metadata`, target-only routing for
    `crates/<P>/tests/<target>.rs`, and workspace acyclicity enforcement via
    `scripts/rust-test-route.mjs --validate`.
  - `gates/lib/scope-web.mjs`: static TS/ESM/JSON/CSS reverse-import graph
    (plus protocol contracts -> `web/src/generated/**`) and dynamic Vitest
    `coverage.include` narrowing (W-A) with unchanged thresholds.
  - `gates/lib/scope-e2e.mjs`: declarative domain-to-spec mapping validated
    against `e2e/runner/test-catalog.cjs` plus core smoke
    (`login`, `session-lifecycle`), failing closed to full on shared shell,
    protocol, backend, runner, or unknown paths.

### Fail-closed and override contract

- `NESSION_GATE_SCOPE_FILE` points Gate checks at a sealed `nession.gate-scope.v1`
  file (or CI `quality-impact.json` envelope). Missing, corrupt,
  digest-mismatched, or `HEAD`-mismatched files always fail closed to
  `mode: "full"` with an explicit reason.
- Direct `./gates/run <gate-id>` without `NESSION_GATE_SCOPE_FILE` always
  defaults to `mode: "full"`.
- `NESSION_GATE_SCOPE_MODE=full` unconditionally overrides scoping and forces
  full execution. Release workflows (`release-production.yml`,
  `release-staging.yml`), `e2e-full-regression.yml`, and `ci-full-sweep.yml`
  enforce `NESSION_GATE_SCOPE_MODE: full`, and `gates/suites/release.gates`
  includes `web-coverage`.

### Daily full sweep and Repository Health isolation

- `CI / Quality Full Sweep` (`.github/workflows/ci-full-sweep.yml`, dispatched
  daily by `schedules/ci-full-sweep.yaml` on the `scheduler` orphan branch)
  runs forced-full Rust, Web, coverage, and health checks on `main` and emits
  `execution_scope: "full"` Repository Health baseline artifacts.
- Repository Health snapshots record `execution_scope` (`full` vs `scoped`);
  `scoped` samples are isolated and never overwrite `full` totals or coverage
  baselines (`scripts/collect-repo-health.mjs`,
  `scripts/repository-health-latest.mjs`,
  `scripts/repository-health-applicability.mjs`).
