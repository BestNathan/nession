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
./gates/route pre-commit --compare
```

Use full Git object IDs. The CLI reads immutable policy objects from its own
checkout, and `--source-root` locates the source diff. Staged planning reads
declarations from the pinned index tree. For a pre-push comparison, pass the
normal Git ref-update records on stdin to `./gates/route pre-push --compare`.
Both comparison commands report selection differences without executing Gates.
Explicit Gate and suite execution still uses `gates/run`.

During the shadow rollout, the hook router and Quality family selector continue
to enforce their existing selections. Audit the shadow plan, producer obligations
and execution evidence before activating narrower execution. A catalog or diff
error cannot establish an inapplicable Gate. A planner result records a decision,
and each execution requires separate evidence.

## Suites

Suite files contain Gate IDs only: no commands, repair prose, changed-file rules, secrets, or setup. The `pre-commit` and `pre-push` suites are live hook stage allowlists. `gates/route` selects applicable IDs based on staged/pushed paths, then invokes `gates/run`. Other suites remain explicit profiles for their consumers.

## Rollout boundary

Hooks delegate to `gates/route`, which filters their stage suite against changed files and invokes `gates/run`. For pre-commit, the hook pins the post-screenshot-maintenance Git index tree and the runner validates content Gates against a private export of that exact tree. Only `dev-workspace-commit` runs against the live linked worktree, because it checks Git metadata rather than source contents. The runner rechecks index identity before and after the Gates, fails closed on an unreadable/changing index, and reuses local ignored `node_modules` tooling without copying unstaged source. Direct Gates and pre-push retain their normal worktree semantics. `pre-commit` is limited to fast static checks; `pre-push` runs Rust/Web unit tests, Clippy/TypeScript and rule-owner regression contracts. Full integration, coverage, and browser checks remain available via their Gates and CI. The canonical Rust CI quality recipe `just check` runs the `quality-rust` suite, including its original Acceptance runtime and Cases checks. Workflow-specific setup/deployment and remaining tooling self-tests are separate migration work; they must not be removed until parity is proven. Use `just gate <id>`, `just gates <suite>`, or `./gates/run <ids...>`.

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

`gate-router-contract` tests both hooks, the canonical `gates/route` selector, and their live suites with mocked Git diffs and Gate execution. It asserts that fast commit checks exclude unit tests, push selects unit tests, owner changes retain their negative fixtures, and unknown suite Gates fail closed. Routing disables Git rename detection so both old and new paths are checked when a tracked file moves out of a Gate-owned tree. Unit-test runner scripts are explicit pre-push owners. An unprovable pre-commit diff fails; an unprovable pre-push diff broadens selection to its entire suite. Hook/Gate changes select `gate-runtime-contract` and `gate-router-contract` on push; Quality CI also runs them through `quality-tooling`.

## Release version contract

`release-version-consistency` is the single Gate owner for Rust/Web version equality. Staging and Release version jobs call it before producing/publishing version-derived artifacts; version-forward decisions, tagging and GitOps remain workflow operations. `release-version-consistency-selftest` checks matching versions, mismatched versions and unreadable inputs in an isolated fixture, and runs in the PR quality Rust suite.

## Custom detector fixture coverage

The `detector-selftest-coverage` Gate checks custom rule owners against the deterministic positive/negative fixtures selected by unconditional PR Quality. It mutates the actual Rust/Tooling suites and post-install Web Gate commands, ensuring that removing a self-test is detected. `dev-workspace-selftest` uses isolated real Git repositories and linked worktrees to prove root, linked-worktree, detached-head and strict-session behavior. The coverage map is not a second rules engine: original detector implementations remain authoritative. When adding a new custom detector, register its fixture and Quality routing in this check as well as the standard Gate catalog.

PR CI routing: `scripts/ci/quality-scope.mjs` owns affected-file selection. The `ci-pr-routing-selftest` Gate verifies fixture-only, Rust-only, Web-only, mixed-protocol, family-local fallback, invalid/empty-diff fail-closed and required `web-check` aggregation/Case Smoke ordering. This Gate is included in the full `quality-tooling` suite, which is conditionally applicable by source impact; the Web tests execute in a parallel job. Do not reintroduce unconditional expensive suites for fixture-only PRs or publish main Web dist before the `web-check` aggregate succeeds.

### Per-family Quality applicability (#4672)

The trusted selector owns job applicability, not Gate contents. Its existing
boolean outputs remain stable; `Quality decision reasons` logs matched paths
and named rules separately. A valid unclassified path selects Tooling for
inspection, not all heavy families. An unprovable or empty integration diff
retains conservative verification. The known unresolved script and shared-Gate
regions keep Rust/Web-local fallback until their transitive checker inputs can
be narrowed.

| Family | Positive inputs / unresolved boundary |
|---|---|
| Rust | Workspace crates, Cargo/toolchain/config, protocol generated output, root README (CLI parser/schema fixture), Rust checker owners (coverage, test route, codegen, worktree/cache, handler locality), deployment inputs used by runtime/tmux checks, shared recipes/Quality workflow; unresolved scripts/shared Gates |
| Native | Agent/CLI/Server and their local Cargo dependencies, Cargo configuration/lock, the native fixture and its Node driver, owning Quality/release workflows |
| Web | Web/design inputs, protocol crates, Web checker owners, shared recipes/Quality workflow; unresolved scripts/shared Gates |
| Tooling | Repository scripts/Gates, Web/design, deployment, hooks, E2E/automation/Pages and unclassified paths |
| Workflow | Workflow definitions and composite Actions |
| Instruction | Repository instruction/Skill graph and hook inputs |

The Cargo manifest regression verifies local workspace/path dependency coverage,
including native transitive dependencies. The source-input guard also checks
literal Rust includes and manifest-relative references; it runs in both Rust
and Tooling Quality suites. Arbitrary dynamically constructed paths still
require owner review. When introducing an out-of-tree build
asset, embedded fixture, new check dependency or native fixture input, register
its actual path family in the selector and extend its positive and negative
fixtures in the same PR. Keep unknown diagnostics distinct from an inability to
obtain the exact Git diff. Do not add per-config-file exclusions or duplicate
the policy in workflow YAML. The canonical Tooling suite also runs the light
protocol and tmux isolation invariants that inspect non-Rust paths, so their
coverage does not depend on activating a Rust compilation lane.
