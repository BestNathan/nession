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

The hook invokes `gates/route` for its stage. Pre-commit pins the index after
screenshot maintenance. The analyzer reads declarations and changed paths for
that exact tree. Content Gates run in a private export of the tree and can
reuse installed Web dependencies. The runner checks the index before and
after execution, and the router verifies both the index and its base commit.

Pre-push reads every ref update from Git. It uses the remote commit as the
base of an existing ref and the canonical reflog/merge-base resolver for a new
ref. Plans for the same source commit contribute the union of their Gate IDs.
Each distinct source runs its content checks in a private detached checkout
with its own index. A missing base selects the full pre-push suite for that
source. A deleted ref has no proposed commit, so its full-suite fallback runs
on the pinned local HEAD. An unreadable proposed commit blocks the push.
Only the workspace policy Gate for each hook needs the live linked worktree.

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
runner. Explicit snapshot regeneration is a mutable developer/workflow operation
and is intentionally not treated as a passing Gate. Browser dependency setup
and Rust/Web builds remain workflow-owned prerequisites.

## Hook routing contract

`gate-router-contract` exercises the production hooks with real Git objects,
partial staging, filename whitespace, rename and delete inputs, separate
source commits, missing objects and suite mutations. Git reads NUL-delimited
paths with rename detection disabled. An unreadable index blocks a commit.
The staged-index fixtures execute the real runner and Rust/Web Gate adapters
against private snapshots.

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
supplies evidence for review. Activation also requires execution evidence and
an authorized transaction for the same candidate and baseline.

### Automatic protected maintenance

A policy diff limited to Gate implementations, additive quality-profile suite
entries, policy test files and exact-additive evidence bindings is classified
`protected-maintenance` by protected Main during the convergence preflight.
For that class the required `nession/convergence-qualification` context is
published from the protected preflight result; the Registry stage is an audit
record and cannot block the merge. Trust roots (workflows/actions, the
protected runner, planner/selector/verifier/producer/registry machinery,
evidence readers, admission and auto-merge code) still require the owner-review
path below. See
[quality-policy-governance-automatic](../docs/engineering/quality-policy-governance-automatic.md).

The repository owner can record a review using **CI / Quality Policy Review**
on protected `main`. Complete the preflight at that revision and inspect the
proposal before submitting the review. The input is a JSON object with
`operation` (`activate`, `recover` or `rollback`), `control` (dispatch SHA),
`active` (expected current policy), `policy` (candidate commit), `source`
(exact source to qualify), `manifest` (candidate manifest digest),
`preflightRun` and `preflightAttempt` (both decimal strings).
Record the review run and attempt with the proposed transaction. The job
re-reads the archived comparison, authenticates the dispatch owner and
publishes the sealed review for consumption. Applying the transaction
requires a separate execution qualification and comparison of the expected
active revision with the live registry.

To verify an owner review, prepare the expected request from the proposed
transaction and run the reader from the trusted control checkout:

```sh
node scripts/ci/quality-plan-review.mjs read-review "$REVIEW_RUN_ID" expected-request.json
```

The reader checks the repository owner, protected control revision, original
review attempt, preflight receipts, artifacts and sealed review step against
the supplied request. Its output identifies the GitHub review evidence.

A PR that updates the ordinary Quality workflow triggers an independent
preflight when it targets protected Main. The protected Convergence
classifier binds the current PR base, head, and workflow blobs, then places
the required qualification status in Pending. Preflight uses the protected
revision to check the candidate workflow contract, exercise the isolated
candidate planner, and run its required Gate workload. After checking the PR
identity again, the classifier publishes the result. The candidate workflow
runs its usual required Quality checks in parallel.

This path runs on PR open, reopen, synchronization, or ready-for-review. It
requires no owner review dispatch or PR description field. The owner review
workflow documents and authorizes registry transactions. Historical signed
workflow receipts remain readable.

### Verifying health after a reviewed main merge

After the main Quality push completes, confirm that it ran the reviewed
policy tree. Use the review request that the owner submitted and the
successful protected main Quality push for the merge commit.

```sh
node scripts/ci/quality-plan-review.mjs read-activation \
  "$REVIEW_RUN_ID" expected-request.json "$PR_NUMBER" "$QUALITY_RUN_ID" "$QUALITY_ATTEMPT"
```

The reader verifies the owner's review, the two merge parents, the unchanged
reviewed tree and the successful action run on the resulting main commit. It
replays the exact Quality plan and execution receipts and prints their commit,
run, attempt, job and artifact digests. Preserve this output with the
activation audit. This command diagnoses the health of the merge-based
activation. Rollback and recovery use their own reviewed transactions.

### Automatic scoped policy updates

The exact-ref registry writer remains the existing Run Store App. Protected
Main qualifies candidate Git objects with `CI / Quality Policy Preflight`.
Its isolated Gate jobs use no write credentials. A separate protected job
authenticates the source, control, workflow identity, attempt, sealed manifest
and Gate job set before minting a scoped writer token.

The initial automatic classes are deliberately small.

- The audited Rust format Gate may add literal positive inputs to its strict
  declaration. The checker, capabilities, previous inputs and all other
  policy bytes are preserved.
- Isolated policy test additions and the `protected-maintenance` surface are
  governed by `docs/engineering/quality-policy-governance-automatic.md`.

`receipt-order` is no longer produced for new candidates: #5231 retired the
standalone native receipt prerequisite. The class name remains readable so
historical Registry records keep validating, but re-adding `native-macos-check`
to the atomic receipt job now requires owner review.

A candidate with unclassified changes requires an exact-head repository owner
approval, plus protected qualification. If the owner authored the PR,
use the existing owner review workflow with a Registry-bound workload request
without `publishRegistry`. Record the successful run in the PR as
`Quality policy exception review: <run-id>` and re-evaluate the exact head.
Baseline drift and incompatible or
weakened obligations require the existing explicit review and policy
migration. A workflow or validator from the candidate cannot attest its own
safety. Ordinary application PRs keep the same required contexts.

The writer first appends a staged record against the Registry tip. The current
policy continues to apply to unmerged candidates. The first ordinary Main
Quality run after the exact two-parent merge can select the staged policy
only when both parents and the reviewed tree match. Its archived pin freezes
that choice on retries. Successful ordinary execution finalizes the staged
transition with its health receipt. Until then the established last-known-good
value remains available for reviewed rollback. Main movement or a competing
Registry update invalidates a prepared write. The required check qualifies the
new head after normal branch synchronization. Health reconciliation also reads
the exact original Main attempt on later Main activity or the scheduled
backstop. Neither path stamps old evidence onto a new candidate.

If a staged policy has entered Main but cannot finish ordinary health, the
owner can dispatch `operation=rollback-staged` with `rollback_registry`,
`policy_control` and `rollback_candidate` pinned to the observed tip,
protected Main and exact failed candidate. The rollback appends a record
and restores the previously active pin. A producer rollback also requires a
protected source repair restoring its approved objects. Archived attempts
retain their original pins.

#### Owner enrollment

Until the protected Registry has an enrollment record, automatic writers
cannot append a routine change. Existing bootstrap, approval, and publication
controls continue to apply to the live policy. After the implementation merges:

1. Read exact protected Main and the current Registry anchor, tip and active
   revision. Confirm Main still requires strict, exact-head Quality and
   Convergence checks and that the two existing Registry rulesets and the
   existing scoped writer are intact.
2. Run **CI / Quality Policy Preflight** on Main. Supply the existing
   `registry_bootstrap`, candidate and exercise source equal to that Main
   SHA, exercise base equal to the current active Registry policy SHA, and
   `execute_gates=true`. Take the candidate manifest from the protected
   artifact. Read the completed first ordinary Main Quality attempt pinned
   to the current Registry for that same SHA.
3. The owner dispatches **CI / Quality Policy Registry** on that exact Main
   with `operation=enroll-automatic`, `policy_control` set to Main,
   `enroll_manifest` set to the qualified candidate manifest,
   `enroll_preflight` set to the trusted preflight run, and
   `quality_run` set to the ordinary Quality run. The writer rechecks
   both attempts and the Registry predecessor. Main movement requires a new
   qualification against the new control. Enrollment also verifies the admitted
   workflow and shared runner Git objects are byte-identical to the active
   producer. A producer migration requires its own protected review. No new Environment or repository
   variable is needed.
4. Read back the enrollment, then observe a fresh ordinary Main run pinned
   to the new baseline. Routine candidate staging starts after this health
   record has been published. The initial baseline may include control or
   verifier changes, so it is never a routine automatic change.

For enrolled exceptions already in protected Main history, the existing
exact owner review can authorize the scoped publisher directly. The
pre-enrollment Environment-backed path remains available before enrollment.
An intentional weakening, changed runner, or an incompatible producer
migration still needs an explicit policy transition with a verified trust
boundary. Do not merge one merely to make its policy revision an ancestor.

### Qualifying against a policy registry

Prepare the bootstrap in a separate bare repository containing the protected
main objects. Use the current main SHA and its completed main-push Quality
attempt.

```sh
node scripts/ci/quality-plan-review.mjs prepare-registry-bootstrap \
  "$BARE_REPO" "$MAIN_SHA" "$QUALITY_RUN_ID" "$QUALITY_ATTEMPT"
```

The local commit records the policy manifest and the verified main Quality
receipt. The command rereads main before preparing the commit. Reprepare it
against the new main SHA if main has moved.

Configure the exact registry branch rules before dispatching bootstrap.
Allow the existing Run Store writer App to create and update only this
registry ref under the registry writer ruleset. Deletion, non-fast-forward
updates and merges remain subject to the separate ruleset without bypass
actors. The workflows use the existing `RUN_STORE_WRITER_APP_ID` and
`RUN_STORE_WRITER_APP_PRIVATE_KEY` to mint a token for `nession` with
`contents: write`. Restrict the `quality-policy-registry-bootstrap`
environment to protected `main` so the repository owner can dispatch the
verified bootstrap directly.

Enable `QUALITY_POLICY_REGISTRY_BOOTSTRAP_ENABLED` and dispatch
**CI / Quality Policy Registry** with `operation=bootstrap`. Pass the same
Quality run and attempt and the exact Git blob SHA of `quality-policy.json`
as `approved_record_blob`. The job independently rebuilds the record before
minting the App token and creates only the absent protected registry ref.
After verifying publication, set `QUALITY_POLICY_REGISTRY_BOOTSTRAP` to the
published commit, disable the bootstrap switch, and enable
`QUALITY_POLICY_REGISTRY_ADMISSION_ENABLED`.

Verify the archived bootstrap publication before using it as the registry
anchor. Supply the publication run, published commit, approved record blob
and original main Quality locators.

```sh
node scripts/ci/quality-plan-review.mjs read-registry-bootstrap \
  "$PUBLICATION_RUN" "$PUBLISHED_SHA" "$APPROVED_RECORD_BLOB" \
  "$MAIN_SHA" "$QUALITY_RUN" "$QUALITY_ATTEMPT"
```

The preflight accepts an exact `registry_bootstrap` commit for the protected
`quality-policy-state` branch. In that mode it reads the active revision
and manifest from a single registry commit and rejects an explicit baseline
override or a ref change during the fetch. Include the recorded
`registryCommit` in the owner review request for that preflight. Reviews of
older preflights continue to use their original fields.

The registry keeps an explicit bootstrap anchor, adds an immutable record
for each update, and compares the expected Git commit before changing the
local ref. Activation preserves the last known good policy until a new
health result is recorded. Rollback must select the recorded last known
good policy. The repository currently uses merge-based admission. The
registry branch needs a scoped protected writer before it can serve
ordinary CI admission.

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
exercise and its digest. To bind it to an owner review, use the same exercise
source as the review's `source` and set `plannerExerciseDigest` to the
qualification digest. The review verifies the hosted exercise steps and
artifact. This proves planning behavior. Activation also requires a separate
execution receipt for the required checks.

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

Set `workloadExecution` to `true` in the review request that includes
`plannerExerciseDigest`. This requires the precise matrix of authenticated
successful GitHub jobs, including their protected source verification and
execution steps, on the same preflight attempt.

```sh
node scripts/ci/quality-plan-review.mjs read-workload expected-request.json
```

This receipt proves execution of the planned Gate matrix. Record separate
exact-source evidence for required inline checks such as native macOS and
the Web artifact lane. The workload's GitHub jobs do not publish ordinary
PR check contexts.

Set `inlineQuality` in the review request to bind the supplemental ordinary
Quality attempt. Its `run` and `attempt` fields are strings. For an already
merged PR, add its number as a string in `pr` if the Actions run no longer lists
the PR. The reader checks the exact source and diff base, the protected
producer files, and each required successful job step and artifact.
An unrelated ordinary Gate failure leaves the successful inline receipts
available for independent qualification.

After the owner review, prepare a transition in the bare checkout containing
the protected registry history and reviewed policy objects.

```sh
node scripts/ci/quality-plan-review.mjs prepare-registry-transition \
  "$BARE_REPO" "$REGISTRY_BOOTSTRAP" "$OWNER_REVIEW_RUN" "$EXACT_REQUEST"
```

The command rechecks the owner review, protected main, required execution
and registry parent before creating the local commit. A scoped writer must
publish that commit as a fast-forward.

Hosted publication requires an owner review with `publishRegistry: true`.
CI / Quality Policy Registry authenticates that review before requesting
approval in the `quality-policy-registry` environment. Restrict the environment
to protected main and require an independent reviewer. Use the existing
Run Store writer App for the exact `quality-policy-state` ref and retain its
separate writer and history rulesets. The workflow records the
published commit and its reviewed predecessor in the publication artifact.

Read back that publication from GitHub with the exact expected owner request.

```sh
node scripts/ci/quality-plan-review.mjs read-registry-publication-receipt \
  "$PUBLICATION_RUN" "$ATTEMPT" "$OWNER_REVIEW_RUN" "$PUBLISHED_SHA" "$EXACT_REQUEST"
```

The reader verifies the protected writer attempt and artifact against the
immutable Git registry entry and its owner review. A separate Quality health
observation is still required after publication. Wait for the first attempt
of an ordinary protected main Quality run created after the publication.
Read the exact transition and its observed health together.

```sh
node scripts/ci/quality-plan-review.mjs read-registry-health \
  "$PUBLICATION_RUN" "$ATTEMPT" "$OWNER_REVIEW_RUN" "$PUBLISHED_SHA" "$EXACT_REQUEST" \
  "$MAIN_SHA" "$QUALITY_RUN"
```

The health reader ties the ordinary execution plan to the archived registry
pin for that run. The pin must match the published commit and policy
manifest. Preserve both receipts with the acceptance evidence.

Use the same locators to prepare the append-only health record after the
observation succeeds. The registry must still point to the observed
publication. This operation updates only the separate local bare repository.

```sh
node scripts/ci/quality-plan-review.mjs prepare-registry-health \
  "$BARE_REPO" "$REGISTRY_BOOTSTRAP" \
  "$PUBLICATION_RUN" "$ATTEMPT" "$OWNER_REVIEW_RUN" "$PUBLISHED_SHA" "$EXACT_REQUEST" \
  "$MAIN_SHA" "$QUALITY_RUN"
```

The repository owner can publish the verified observation with
`operation=record-health` in **CI / Quality Policy Registry**. Set
`health_request` to the same `publication`, `head` and `runId` locator used
for the lifecycle acceptance observations below. The workflow rereads
the hosted evidence before minting the writer token, checks the current
registry parent before publishing and preserves the resulting health
publication artifact.

Set `QUALITY_POLICY_REGISTRY_BOOTSTRAP` to the reviewed bootstrap commit and
enable `QUALITY_POLICY_REGISTRY_PUBLISH_ENABLED` after ordinary CI admission
and repository-side writer enforcement are verified.

Ordinary Quality can select the protected registry with
`QUALITY_POLICY_REGISTRY_ADMISSION_ENABLED`. Its first attempt records the
exact source, registry commit and manifest in the policy pin artifact.
Retries use that same pin, including after a new activation or a change to
the admission setting. The selected policy must remain in protected main's
history.

### Completing Quality lifecycle acceptance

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
check contexts. The Issue close guard uses the same readback.
