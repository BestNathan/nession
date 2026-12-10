# Gate dependency audit for #4921

The migration inventoried 125 executable Gates at `4b2e068b43379572690bc0b1b944b3440cb8294e`. The links in the inventory open each detector adapter, including its command, checked inputs, typed prerequisites and fixtures. `./gates/catalog --json` also exposes these fields and the implicit policy/runtime inputs. The table records historical callers at the pinned revision. Direct Gate and full-suite invocations remain unconditional.

## Audited boundaries

- Rust formatting checks workspace targets, manifests, toolchain and rustfmt configuration. Clippy compiles all workspace targets. The unit, integration and coverage checks additionally run test code. Their declarations cover Cargo path dependencies, compiler wrapper, Rust sources, embedded Skill bundles, manifests, JSON fixtures, dashboards, and the actual test harness. The integration route executes the repository install script and Agent image entrypoint and reads the root README as a CLI fixture. Coverage executes these tests too. The check for coverage error classification runs a fake Cargo and requires jq.
- The protocol generator compiles its provider dependency graph, including the Claude provider’s dependency on MCP assets. It compares the results to the committed Web bindings. The Node protocol detector independently scans Rust and TypeScript consumers. Its mutation suite also reads the live client wire source. The Rust route contract loads Cargo metadata, then runs an isolated positive and negative Cargo workspace.
- ESLint loads the Web plugin, its design lint metadata, visual token debt and shared rule implementations. TypeScript and Vitest consume generated terminal tokens, protocol bindings, package metadata, compiler/Vite configuration and first-party source imports. Vitest also uses the filtered test runner. The design profiles run plugin fixtures and capsule ESLint, including on the fast path. Their source tests read the registered browser spec. The browser profile and Full E2E can provision a live runtime or consume separate report/artifact evidence.
- The tmux detector scans Rust plus shell, TypeScript, JavaScript and YAML sources under scripts, E2E and deploy, and the justfile. Its primary Gate retains the positive script-directory boundary used by hooks, including the scripts in #4917. Its planted mutations depend on the real clean scan. The isolation checker also scans Actions, E2E and scripts and checks the generated test-runtime inventory, including Web test sources. The Server locality and concurrency checks read handler sources. The WebSocket route inventory reads Rust route declarations and their architecture document.
- The Compose, Docker image, probe, packaged MCP, release-version and compiler-wrapper checks consume bounded source sets or use injected local tool stand-ins. The negative fixtures register their actual production detectors. The runtime and routing integrity checks qualify changes to all Gate definitions plus the inputs their own audits inspect.
- The five always Gates check live linked-worktree or GitHub event/Issue state. The loose inventory retains the conservative nonempty-diff fallback. For Acceptance, Issue, E2E evidence and Agent/Store fixtures, provider selection, workflow catalogs, runtime imports and dynamically named fixtures extend beyond the locally identified entrypoints. GitOps, knowledge and merge checks can read additional branch or history state. Cache probes depend on worktree and host tool state. Analytics and workflow guards can enumerate repository-wide source or generated data. Instruction links may target any tracked path. Static owner paths and directly imported modules are positive evidence for these Gates. A complete transitive exclusion boundary has not been established for them.
- The two tunnel self-tests inspect Linux procfs to verify ownership of a live child PID. The schema distinguishes their OS requirement from ordinary Node fixtures. The native macOS proof has a separate runner and execution contract.

`node --test gates/lib/dependency-selftest.mjs` checks registered Cargo members/targets, path-included Rust source, embedded assets and Web import closure on the checked-out tree. The tests include removing real input declarations, checked-target examples for strict Gates, and nonmatching paths. Dynamic includes, computed imports, environment-dependent external systems and network resources still require owner review.

## Historical consumers

Quality jobs below are expanded from the literal invocations in `.github/workflows/ci-quality.yml`, including the extra Gates invoked directly in the Web job. Other workflow and Just callers are named when they request a Gate or suite. A suite appearing in the profile column records membership regardless of whether Quality used that profile. Parameterized direct Gate/suite CLI aliases can invoke every entry.

| Gate | Checked target | Audited mode and capabilities | Former suites | Former Quality jobs | Other workflow / Just callers |
| --- | --- | --- | --- | --- | --- |
| [acceptance-admission-selftest](checks/acceptance-admission-selftest.sh) | Pre-merge admission deferral and ready-transition replay contract | loose · node | acceptance-tooling, quality-tooling | tooling-check | acceptance-orchestrator |
| [acceptance-agent-selftest](checks/acceptance-agent-selftest.sh) | Acceptance Agent contract | loose · node | acceptance-tooling, quality-tooling, requirement-acceptance-close, requirement-acceptance-pr | tooling-check, web-tests | acceptance-orchestrator, agent-provider-smoke, agent-sc-acceptance |
| [acceptance-case-ingest-selftest](checks/acceptance-case-ingest-selftest.sh) | acceptance case ingest selftest | loose · node | quality-tooling | tooling-check | acceptance-case-ingest |
| [acceptance-cases-contract](checks/acceptance-cases-contract.sh) | Acceptance Cases tooling contract | loose · node | quality, quality-rust | rust-check | just check, just check-acceptance-cases, release-production, release-staging |
| [acceptance-ci-evidence-selftest](checks/acceptance-ci-evidence-selftest.sh) | acceptance ci evidence selftest | loose · node | quality-tooling | tooling-check | agent-sc-acceptance |
| [acceptance-event-consumer-selftest](checks/acceptance-event-consumer-selftest.sh) | Trusted source-attested Acceptance event consumer | loose · node | quality-tooling | tooling-check | — |
| [acceptance-event-deployment-selftest](checks/acceptance-event-deployment-selftest.sh) | Opt-in Acceptance deployment safety contract | loose · node | quality-tooling | tooling-check | — |
| [acceptance-event-publisher-selftest](checks/acceptance-event-publisher-selftest.sh) | Exact-run durable Acceptance outbox publisher | loose · node | quality-tooling | tooling-check | — |
| [acceptance-event-relay-selftest](checks/acceptance-event-relay-selftest.sh) | Durable source-authenticated Acceptance shadow inbox | loose · node | quality-tooling | tooling-check | — |
| [acceptance-executor-selftest](checks/acceptance-executor-selftest.sh) | Acceptance executor contract | loose · node | acceptance-tooling, quality-tooling, requirement-acceptance-close, requirement-acceptance-pr | tooling-check, web-tests | acceptance-case-ingest, acceptance-orchestrator, agent-sc-acceptance |
| [acceptance-layout-contract](checks/acceptance-layout-contract.sh) | Canonical Acceptance source layout | loose · node | quality-tooling | tooling-check | — |
| [acceptance-lifecycle-selftest](checks/acceptance-lifecycle-selftest.sh) | Issue lifecycle four-state derivation | loose · node | acceptance-tooling, quality-tooling | tooling-check | acceptance-orchestrator |
| [acceptance-postrun-waker-selftest](checks/acceptance-postrun-waker-selftest.sh) | Post-run E2E wake source authentication and replay contract | loose · git, jq, node | acceptance-tooling, quality-tooling | tooling-check | acceptance-orchestrator |
| [acceptance-quota-recovery-selftest](checks/acceptance-quota-recovery-selftest.sh) | Bounded authenticated Acceptance quota recovery | loose · node | quality-tooling | tooling-check | — |
| [acceptance-runtime-contract](checks/acceptance-runtime-contract.sh) | Acceptance full-stack runtime contract | loose · node | quality, quality-rust | rust-check | e2e-scenario-smoke, just check, just check-acceptance-runtime, release-production, release-staging |
| [acceptance-webhook-recovery-selftest](checks/acceptance-webhook-recovery-selftest.sh) | GitHub App missed webhook durable recovery | loose · node | quality-tooling | tooling-check | — |
| [acr-mirror-deadline-selftest](checks/acr-mirror-deadline-selftest.sh) | Authenticated GHCR source and bounded ACR mirror login and uploads | loose · node | quality-tooling | tooling-check | — |
| [agent-checkpoint-store](checks/agent-checkpoint-store.sh) | Encrypted Agent checkpoint Store integrity | loose · git, node | quality, quality-tooling | tooling-check | ci-run-store-fixture-evidence |
| [agent-provider-contract](checks/agent-provider-contract.sh) | Agent provider orchestration contract | loose · git, jq, node, python3 | quality-tooling | tooling-check | agent-provider-smoke, agent-review, store-agent-review-result-ingest, store-publisher-review-ingest |
| [agent-workflow-telemetry](checks/agent-workflow-telemetry.sh) | Agent workflow telemetry contract | loose · node | quality, quality-tooling | tooling-check | agent-provider-smoke, metrics-agent-telemetry, metrics-repository |
| [build-cache-verifier](checks/build-cache-verifier.sh) | Build-cache verifier contract | loose · git | quality, quality-rust, release, staging | rust-check | just check, just check-build-cache-verify, release-production, release-staging |
| [ci-pr-routing-selftest](checks/ci-pr-routing-selftest.sh) | PR Quality and Case Smoke routing regression | loose · git, node | quality-rust, quality-tooling | rust-check, tooling-check | just check, release-production, release-staging |
| [cloudflare-site-dns-selftest](checks/cloudflare-site-dns-selftest.sh) | Site registry, split DNS and MCP-only exposure fail-closed contract | loose · bash, git, linux, node | quality-tooling | tooling-check | — |
| [compose-storage-contract](checks/compose-storage-contract.sh) | Docker Compose durable EROFS storage | strict · node | quality-tooling | tooling-check | — |
| [compose-storage-contract-selftest](checks/compose-storage-contract-selftest.sh) | Docker Compose durable storage detector contract | strict · node | quality-tooling | tooling-check | — |
| [coverage-classification-selftest](checks/coverage-classification-selftest.sh) | coverage gate failure classification | strict · jq | quality-rust | rust-check | just check, release-production, release-staging |
| [deployment-identity-selftest](checks/deployment-identity-selftest.sh) | Deployment identity attestation policy and observer | loose · bash, linux, node | quality-tooling | tooling-check | deploy-identity-ingest |
| [design-system-browser](checks/design-system-browser.sh) | Design system (browser) | loose · browser, cargo, e2e-deps, git, node, npm, tmux, web-deps | e2e | — | e2e-tests, just design-check (profile) |
| [design-system-fast](checks/design-system-fast.sh) | Design system (fast) | strict · node, npm, web-deps | pre-commit | — | just design-check (profile) |
| [design-system-full](checks/design-system-full.sh) | Design system (full) | strict · node, npm, web-deps | quality, quality-web | web-tests | just design-check (profile) |
| [design-token-boundary-selftest](checks/design-token-boundary-selftest.sh) | Capsule design token violation fixtures | strict · node, npm, web-deps | — | web-tests | — |
| [detector-selftest-coverage](checks/detector-selftest-coverage.sh) | Custom detector and deterministic selftest CI coverage | loose · node | quality-tooling | tooling-check | — |
| [dev-workspace-commit](checks/dev-workspace-commit.sh) | Development workspace commit policy | always · git | pre-commit | — | — |
| [dev-workspace-push](checks/dev-workspace-push.sh) | Development workspace push policy | always · git | pre-push | — | — |
| [dev-workspace-selftest](checks/dev-workspace-selftest.sh) | Git workspace policy positive and negative scenarios | strict · git | pre-push, quality-tooling | tooling-check | — |
| [e2e-browser-report-selftest](checks/e2e-browser-report-selftest.sh) | e2e browser report selftest | loose · node | quality-tooling | tooling-check | release-production |
| [e2e-cli-discovery](checks/e2e-cli-discovery.sh) | e2e cli discovery | loose · node | quality-tooling | tooling-check | — |
| [e2e-cli-selftest](checks/e2e-cli-selftest.sh) | e2e cli selftest | loose · node | quality-tooling | tooling-check | — |
| [e2e-failure-analysis-selftest](checks/e2e-failure-analysis-selftest.sh) | E2E failure diagnosis contract, dispatch outbox and read-only runner | loose · node | quality-tooling | tooling-check | acceptance-e2e-failure-bug |
| [e2e-full-stack-runtime-selftest](checks/e2e-full-stack-runtime-selftest.sh) | e2e full stack runtime selftest | loose · node | quality-tooling | tooling-check | — |
| [e2e-observation-collector-selftest](checks/e2e-observation-collector-selftest.sh) | e2e observation collector selftest | loose · node | quality-tooling | tooling-check | — |
| [e2e-playwright](checks/e2e-playwright.sh) | End-to-end browser tests | loose · browser, cargo, e2e-deps, node, npm, tmux | e2e | — | e2e-full-regression, e2e-tests |
| [e2e-run-ingest-negative-selftest](checks/e2e-run-ingest-negative-selftest.sh) | e2e run ingest negative selftest | loose · node | quality-tooling | tooling-check | — |
| [e2e-run-ingest-selftest](checks/e2e-run-ingest-selftest.sh) | e2e run ingest selftest | loose · node | quality-tooling | tooling-check | — |
| [e2e-selected-report-selftest](checks/e2e-selected-report-selftest.sh) | Selected Playwright result classifier | loose · node | quality-tooling | tooling-check | — |
| [e2e-test-run-ingest-selftest](checks/e2e-test-run-ingest-selftest.sh) | e2e test run ingest selftest | loose · node | quality-tooling | tooling-check | — |
| [e2e-tests-catalog](checks/e2e-tests-catalog.sh) | Canonical file-ID E2E Tests catalog | loose · node | quality-tooling | tooling-check | — |
| [evidence-architecture](checks/evidence-architecture.sh) | Unified Evidence source/provider architecture and migration ledger | loose · git, node | acceptance-tooling, quality-tooling | tooling-check | acceptance-orchestrator |
| [gate-consumer-parity](checks/gate-consumer-parity.sh) | Quality consumer migration and parity contract | loose · git, node | quality-tooling | tooling-check | — |
| [gate-router-contract](checks/gate-router-contract.sh) | Git hook Gate routing contract | strict · git, node | gate-system, pre-push, quality-tooling | tooling-check | — |
| [gate-runtime-contract](checks/gate-runtime-contract.sh) | Gate runtime contract | strict · bash, git, node | gate-system, pre-push, quality-tooling | tooling-check | — |
| [ghcr-gitops-separation](checks/ghcr-gitops-separation.sh) | GHCR GitOps and independent ACR mirror boundary | loose · node | quality-tooling | tooling-check | — |
| [gitops-host-contract](checks/gitops-host-contract.sh) | GitOps canonical hostname contract | loose · bash, git, node | quality-tooling | tooling-check | — |
| [gitops-host-contract-selftest](checks/gitops-host-contract-selftest.sh) | GitOps canonical hostname detector contract | loose · node | quality-tooling | tooling-check | — |
| [gitops-seal-required-selftest](checks/gitops-seal-required-selftest.sh) | Environment-only required Secret sealing and atomic GitOps publication | loose · node | quality-tooling | tooling-check | — |
| [gitops-storage-contract](checks/gitops-storage-contract.sh) | GitOps durable EROFS storage contract | loose · bash, git, node | quality-tooling | tooling-check | — |
| [gitops-storage-contract-selftest](checks/gitops-storage-contract-selftest.sh) | GitOps durable storage detector contract | loose · node | quality-tooling | tooling-check | — |
| [gitops-tls-contract](checks/gitops-tls-contract.sh) | GitOps certificate ownership and retirement readiness contract | loose · bash, git, node | quality-tooling | tooling-check | — |
| [gitops-tls-contract-selftest](checks/gitops-tls-contract-selftest.sh) | GitOps certificate ownership detector contract | loose · node | quality-tooling | tooling-check | — |
| [instruction-contract](checks/instruction-contract.sh) | Repository instruction contract | loose · git, node | pre-commit, pre-push, quality, quality-rust, quality-tooling, quality-web | instruction-check, rust-check, tooling-check | just check, just check-instructions, release-production, release-staging |
| [issue-audit-agent-selftest](checks/issue-audit-agent-selftest.sh) | Issue audit agent contract | loose · node | quality, quality-tooling, quality-web | tooling-check | agent-issue-audit |
| [issue-audit-cursor-selftest](checks/issue-audit-cursor-selftest.sh) | Cursor issue audit contract | loose · node | quality, quality-tooling, quality-web | tooling-check | agent-issue-audit |
| [issue-contract-selftest](checks/issue-contract-selftest.sh) | Issue contract validator contract | loose · node | quality, quality-tooling, quality-web | tooling-check | agent-issue-audit |
| [issue-e2e-assertion-evidence-selftest](checks/issue-e2e-assertion-evidence-selftest.sh) | Executed Playwright expectation evidence is authenticated and counted | loose · node | quality-tooling | tooling-check | — |
| [issue-e2e-contract-selftest](checks/issue-e2e-contract-selftest.sh) | Issue New and Regression E2E contract | loose · node | quality-tooling | tooling-check | — |
| [issue-e2e-import-selftest](checks/issue-e2e-import-selftest.sh) | Issue E2E import and CLI entrypoint invariants | loose · node | quality-tooling | tooling-check | — |
| [issue-e2e-obligations-selftest](checks/issue-e2e-obligations-selftest.sh) | Issue E2E trusted proof and Agent proposal invariants | loose · node | quality-tooling | tooling-check | — |
| [issue-e2e-plan-selftest](checks/issue-e2e-plan-selftest.sh) | Issue E2E selection plan contract | loose · node | quality-tooling | tooling-check | — |
| [issue-e2e-projector-selftest](checks/issue-e2e-projector-selftest.sh) | Trusted Issue E2E result projection contract | loose · node | quality-tooling | tooling-check | — |
| [issue-e2e-verification-selftest](checks/issue-e2e-verification-selftest.sh) | Issue E2E trusted verification contracts | loose · node | quality-tooling | tooling-check | — |
| [knowledge-ledger-contract](checks/knowledge-ledger-contract.sh) | Knowledge ledger schema and immutable-history detector | loose · git, node | quality, quality-tooling | tooling-check | — |
| [mcp-image-default](checks/mcp-image-default.sh) | Authenticated MCP defaults for Server and Agent OCI images | strict · bash, node | quality-tooling | tooling-check | — |
| [mcp-secret-preflight-readback-selftest](checks/mcp-secret-preflight-readback-selftest.sh) | Temporary MCP Pod-based Secret consumption readback | loose · node | quality-tooling | tooling-check | — |
| [mcp-standalone-image](checks/mcp-standalone-image.sh) | Standalone MCP OCI image release and deployment contract | strict · node | quality-tooling | tooling-check | — |
| [mcp-standalone-image-selftest](checks/mcp-standalone-image-selftest.sh) | Standalone MCP image detector negative fixtures | strict · node | quality-tooling | tooling-check | — |
| [merge-conflict-resolution-probe](checks/merge-conflict-resolution-probe.sh) | Source-pinned source repair and two-parent integration Git fixtures | loose · git, node | quality-tooling | tooling-check | — |
| [parallel-gateway-contract](checks/parallel-gateway-contract.sh) | Parallel public/private gateway policy and cross-repository cutover receipt | loose · node | quality-tooling | tooling-check | — |
| [pre-push-diff-base-selftest](checks/pre-push-diff-base-selftest.sh) | Pre-push diff-base selection regression fixtures | strict · git | pre-push | web-tests | — |
| [probe-proxy-contract](checks/probe-proxy-contract.sh) | Packaged Nginx forwards the reserved browser probe path | strict · node | quality-tooling | tooling-check | — |
| [protocol-codegen-drift](checks/protocol-codegen-drift.sh) | Protocol generated binding drift | strict · bash, cargo | pre-push, quality, quality-rust, release, staging | rust-check | just check, just check-codegen, release-production, release-staging |
| [protocol-integrity](checks/protocol-integrity.sh) | Protocol integrity | strict · node | pre-commit, pre-push, quality, quality-rust, quality-tooling, quality-web, release, staging | rust-check, tooling-check | just check, just check-protocol, metrics-repository, release-production, release-staging |
| [protocol-integrity-selftest](checks/protocol-integrity-selftest.sh) | Protocol integrity checker contract | strict · node | pre-push, quality-tooling | tooling-check | just protocol-check-selftest |
| [protocol-json-contract](checks/protocol-json-contract.sh) | protocol json contract | strict · node | quality-tooling | tooling-check | — |
| [release-version-consistency](checks/release-version-consistency.sh) | Release version consistency | strict · node | release | — | release-production, release-staging |
| [release-version-consistency-selftest](checks/release-version-consistency-selftest.sh) | Release version consistency detector contract | strict · node | quality-rust | rust-check | just check, release-production, release-staging |
| [repo-health-selftest](checks/repo-health-selftest.sh) | Repository health collector contract | loose · node | quality, quality-tooling, quality-web | tooling-check | metrics-repository |
| [repo-metrics-selftest](checks/repo-metrics-selftest.sh) | Repository metrics generator contract | loose · git, node | quality, quality-tooling, quality-web | tooling-check | metrics-repository, metrics-repository-analytics |
| [requirement-acceptance-close](checks/requirement-acceptance-close.sh) | Requirement acceptance close guard | always · node | requirement-acceptance-close | — | acceptance-orchestrator-background |
| [requirement-acceptance-pr](checks/requirement-acceptance-pr.sh) | Requirement acceptance PR guard | always · node | requirement-acceptance-pr | — | — |
| [requirement-acceptance-pr-head](checks/requirement-acceptance-pr-head.sh) | Requirement PR acceptance guard | always · node | requirement-acceptance-pr | — | — |
| [requirement-acceptance-selftest](checks/requirement-acceptance-selftest.sh) | Requirement acceptance validator contract | loose · node | acceptance-tooling, quality-tooling, requirement-acceptance-close, requirement-acceptance-pr | tooling-check | acceptance-case-ingest, acceptance-manual-request, acceptance-orchestrator, agent-sc-acceptance, just requirement-acceptance-selftest |
| [run-record-artifact-evidence-selftest](checks/run-record-artifact-evidence-selftest.sh) | run record artifact evidence selftest | loose · node | quality-tooling | tooling-check | — |
| [run-record-index-contract-selftest](checks/run-record-index-contract-selftest.sh) | run record index contract selftest | loose · node | quality-tooling | tooling-check | — |
| [run-store-integrity](checks/run-store-integrity.sh) | Run Store immutable Git history and staged delta integrity | loose · git, node | quality, quality-tooling | tooling-check | agent-controller-dispatch, ci-run-store-anchor, ci-run-store-fixture-evidence, ci-run-store-integrity-audit, store-agent-bootstrap, store-agent-controller-ingest, store-agent-development-ingest, store-agent-review-result-ingest, store-controlled-publisher, store-governance-audit, store-qwen-publisher |
| [run-store-inventory](checks/run-store-inventory.sh) | Trusted orphan Store writer and source dependency inventory | loose · node | quality-tooling | tooling-check | ci-run-store-integrity-audit, store-governance-audit |
| [runtime-image-tools](checks/runtime-image-tools.sh) | Runtime image EROFS tool packaging | strict · node | quality-tooling | tooling-check | — |
| [runtime-image-tools-selftest](checks/runtime-image-tools-selftest.sh) | Runtime image EROFS tool packaging detector contract | strict · node | quality-tooling | tooling-check | — |
| [rust-clippy](checks/rust-clippy.sh) | Rust clippy | strict · cargo, clippy | pre-push, quality, quality-rust, release, staging | rust-check | just check, just lint, just quick, release-production, release-staging |
| [rust-coverage](checks/rust-coverage.sh) | Rust coverage thresholds | strict · cargo, cargo-llvm-cov, git, jq, tmux | quality, quality-rust, release, staging | rust-check | just check, just coverage, just pre-push, release-production, release-staging |
| [rust-format](checks/rust-format.sh) | Rust formatting | strict · cargo, rustfmt | pre-commit, quality, quality-rust, release, staging | rust-check | just check, just fmt, just quick, release-production, release-staging |
| [rust-test-integration](checks/rust-test-integration.sh) | Rust integration tests | strict · cargo, git, node, tmux | quality-rust | rust-check | just check, just pre-push, just test, just test-integration, release-production, release-staging |
| [rust-test-route-contract](checks/rust-test-route-contract.sh) | Rust test route workspace coverage contract | strict · cargo, node | quality-rust | rust-check | just check, release-production, release-staging |
| [rust-test-unit](checks/rust-test-unit.sh) | Rust unit tests | strict · cargo, git, node, tmux | pre-push, quality-rust | rust-check | just check, just pre-push, just test, just test-unit, release-production, release-staging |
| [rustc-wrapper](checks/rustc-wrapper.sh) | Rust compiler wrapper contract | strict · bash | quality, quality-rust, release, staging | rust-check | just check, just check-rustc-wrapper, release-production, release-staging |
| [server-handler-concurrency-selftest](checks/server-handler-concurrency-selftest.sh) | Independent Server Handler Git worktrees | strict · git, node | pre-push, quality-tooling | tooling-check | just check-protocol |
| [server-handler-locality](checks/server-handler-locality.sh) | Server handler semantic locality | strict · node | pre-commit, pre-push, quality, quality-rust, staging | rust-check | just check, just check-protocol, release-production, release-staging |
| [server-handler-locality-selftest](checks/server-handler-locality-selftest.sh) | Server Handler locality detector mutations | strict · node | pre-push, quality-tooling | tooling-check | just check-protocol |
| [staging-promotion-source-selftest](checks/staging-promotion-source-selftest.sh) | Authenticated Staging promotion E2E source and stale-webhook ancestry | loose · git, node | quality-tooling | tooling-check | — |
| [task-result-ingest-selftest](checks/task-result-ingest-selftest.sh) | task result ingest selftest | loose · node | quality-tooling | tooling-check | — |
| [task-runner-selftest](checks/task-runner-selftest.sh) | task runner selftest | loose · node | quality-tooling | tooling-check | — |
| [terminal-attach-resume-selftest](checks/terminal-attach-resume-selftest.sh) | terminal attach resume selftest | loose · node | quality-tooling | tooling-check | e2e-scenario-smoke |
| [test-isolation](checks/test-isolation.sh) | Test isolation | strict · git, node | pre-commit | — | just check-test-isolation |
| [test-isolation-selftest](checks/test-isolation-selftest.sh) | Test-isolation checker contract | strict · git, node | pre-push, quality-tooling | tooling-check | just check-test-isolation-selftest |
| [tmux-socket-isolation](checks/tmux-socket-isolation.sh) | tmux socket isolation | strict · bash | pre-commit, quality, quality-rust, quality-tooling, release, staging | rust-check, tooling-check | just check, just check-tmux-socket, release-production, release-staging |
| [tmux-socket-isolation-selftest](checks/tmux-socket-isolation-selftest.sh) | tmux socket checker contract | strict · bash | pre-push, quality-tooling | tooling-check | just check-tmux-socket-selftest |
| [trusted-case-discovery-selftest](checks/trusted-case-discovery-selftest.sh) | trusted case discovery selftest | loose · node | quality-tooling | tooling-check | — |
| [web-build-artifact-selftest](checks/web-build-artifact-selftest.sh) | Exact-SHA Web build artifact integrity | loose · git, node, npm | — | web-tests | — |
| [web-coverage](checks/web-coverage.sh) | Web coverage thresholds | strict · node, npm, web-deps | — | — | just pre-push, just web-coverage |
| [web-eslint](checks/web-eslint.sh) | Web ESLint | strict · node, npm, web-deps | pre-commit, quality, quality-web, release, staging | web-tests | just web-lint, release-production, release-staging |
| [web-test-integration](checks/web-test-integration.sh) | Web integration tests | strict · node, npm, web-deps | quality, quality-web, release, staging | web-tests | just pre-push, just web-test, just web-test-integration, release-production, release-staging |
| [web-test-unit](checks/web-test-unit.sh) | Web unit tests | strict · node, npm, web-deps | pre-push, quality, quality-web, release, staging | web-tests | just pre-push, just web-test, just web-test-unit, release-production, release-staging |
| [web-typecheck](checks/web-typecheck.sh) | Web TypeScript | strict · node, npm, web-deps | pre-push, quality, quality-web, release, staging | web-tests | just web-lint, release-production, release-staging |
| [websocket-route-inventory](checks/websocket-route-inventory.sh) | WebSocket route inventory | strict · node | pre-push, quality-tooling | tooling-check | — |
| [workflow-conventions](checks/workflow-conventions.sh) | GitHub Actions workflow taxonomy and reference integrity | loose · node | quality, quality-tooling | tooling-check, workflow-check | — |
| [worktree-target-seed](checks/worktree-target-seed.sh) | Worktree target seed contract | loose · git | quality, quality-rust, release, staging | rust-check | just check, just check-worktree-target-seed, release-production, release-staging |

## Inline Quality obligations at the baseline

| Former owner | Additional proof or artifact | Migration status (#5230) |
| --- | --- | --- |
| scope | Protected-main selector, event-specific exact Git diff and empty-integration policy | Explicit authority exception (workflow orchestration/policy pin) |
| workflow-check | Pinned actionlint over changed Actions YAML and trusted controller/start and Store negative fixtures | Migrated to `workflow-actionlint`, `controller-dispatch-selftest`, `dispatch-intent-selftest`, `worker-preflight-selftest`, `controller-request-selftest`, `controller-bug-dispatch-selftest` in `quality-workflow-ci` (legacy inline retained until #5231 cutover) |
| rust-check | Exact-head `nession-runtime` WebSocket baseline test, JSON artifact and summary | Migrated to `ws-runtime-baseline` in `quality-rust` (artifact/summary transport remains workflow-owned; legacy inline retained until #5231 cutover) |
| native-macos-check | ARM64 OS check, release-mode process-discovery regression, 30 independent first attempts, release binary build, real runtime fixture and failure diagnostics | Migrated to `native-macos-compile`, `native-macos-process-discovery`, `native-macos-process-stress`, `native-macos-runtime` in `quality-native` (`release-production.yml` invokes `--suite quality-native` unconditionally; legacy `ci-quality.yml` inline lane retained until #5231 cutover) |
| tooling-check | Locked native analytics grammars, independent cloc/scc comparison and verification artifact when analytics applies | Migrated to `repository-analytics-grammar` and `repository-analytics-verification` in `quality-tooling` (tool setup and artifact upload remain workflow-owned; legacy inline retained until #5231 cutover) |
| web-check | Stable required aggregate bound to the applicable tooling and Web job results | Explicit authority exception (stable required GitHub status projection) |
| web-dist | Verified protected-main build, pack and upload of the exact-SHA Web distribution for existing consumers | Explicit transport/artifact exception (exact-SHA downstream artifact production) |

## Explicit non-check and authority exceptions (#5230)

The following workflow/hook/Just surfaces are deliberately **not** Gates because they own setup, transport, release/deployment actions, Acceptance/E2E runtime authority, or non-blocking diagnostics rather than reusable deterministic repository invariants:

- **Git hook maintenance**: `.githooks/pre-commit` screenshot relocation (`scripts/move-screenshots.sh`) before index pinning.
- **Justfile setup/generators/diagnostics**: `build-cache-setup`, `build-cache-setup-check`, `build-cache-status`, `build-cache-verify`, `protocol-list`, `codegen`, `protocol-schema`, `tokens-gen`, `contracts-gen`, `design-inventory`, `design-inventory-json`, `check-test-concurrency`.
- **Quality CI authority/transport**: `scope` (protected policy pin/diff/plan), `atomic-receipts` (GitHub attempt/job/step receipt verification), `web-check` (required status projection), `web-dist` (exact-SHA Web dist build/pack/upload), and capability provisioning steps (`setup-node`, `setup-rust-toolchain`, `actionlint`, `analytics-deps`, `analytics-tools`, `tmux`, Chromium).
- **Acceptance / E2E / Release / Deployment / Store authority**: `acceptance-event-*`, `acceptance-postrun-waker`, `acceptance-verified-stage`, `acceptance-cases`, `acceptance-case-smoke`, `e2e-tests`, `e2e-full-regression`, `e2e-staging-lanes`, `agent-*` model execution/canary/resume workflows, `deploy-*`, `release-staging`, `release-production` (version reservation, cross-compile/packaging, Docker/GHCR/ACR mirroring, GitHub Release, GitOps promotion), `release-toolchains`, `release-agent-plugins`, `ci-quality-policy-preflight`, `ci-quality-policy-review`, `ci-quality-policy-registry`, and `store-*` orphan Store writers.

## Native macOS Cargo dependency closure (#5230)

- **17-crate release binary closure** (`native-macos-compile`, `native-macos-runtime`): `nession-agent`, `nession-agy`, `nession-claude-code`, `nession-cli`, `nession-client`, `nession-codex`, `nession-coding-agent`, `nession-common`, `nession-erofs`, `nession-git`, `nession-github`, `nession-mcp`, `nession-protocol`, `nession-runtime`, `nession-sandbox`, `nession-server`, `nession-tmux`, plus `skills/nession/**` (embedded via `include_bytes!` in `crates/nession-mcp/src/skill_assets.rs`), Cargo workspace manifests, `Cargo.lock`, `rust-toolchain*`, `.cargo/**`, and `scripts/rustc-wrapper.sh`. Excludes `nession-persistence-probes` and `nession-protocol-codegen`.
- **16-crate process-discovery test closure** (`native-macos-process-discovery`, `native-macos-process-stress`): same closure excluding `nession-cli` (not in `nession-agent`'s lib/dev-dependency graph).

Case Smoke, E2E selection, Full E2E and acceptance remain separate consumers. Their direct Gate invocations retain their own runtime, report and artifact obligations.
