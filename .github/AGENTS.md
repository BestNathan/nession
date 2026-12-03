# GitHub Automation Instructions

This scope owns `.github/` workflows/templates and GitHub execution routing.

Load `nession-workflows` for the implemented Workflow taxonomy, Agent/non-Agent naming, SC acceptance orchestration and safe trigger/consumer migrations. Its references explicitly distinguish active merged-SHA acceptance from the still-deferred production `when: deployed` runtime boundary.

Load `nession-cicd` for release/deployment changes and `nession-gates` for Gate routing. The currently checked-in workflow files and canonical scripts remain executable truth until a migration lands.


## Human comment command routing

`Automation / Comment Router` is the canonical ordinary Issue/PR slash-command
entrypoint. Its trusted-main registry and exact target binding live in
`scripts/github-comment-command.mjs`. Commands may request work but never
authorize Acceptance Pass, bypass Outbox/Agent admission or select arbitrary
workflow/ref code. Downstream bot-dispatched Audit/Acceptance jobs independently
fetch and validate the original GitHub human comment before model or write
credentials. See [GitHub command routing](../docs/architecture/github-comment-routing.md).

Do not add another ordinary human `issue_comment` listener; specialized
existing owner-only recovery/bot signals are separately scoped and must not
be silently migrated without proven Run/Artifact identity compatibility.


## Workflow branch / merge policy

Repository merge policy is owned by `nession-cicd`: PRs are merged with `--merge`, never squash/rebase.

For this scope, `.github/workflows/*` is a deliberate delivery exception: make the workflow change in a separate worktree based on `origin/main`, open its own PR directly to `main`, and merge it with `--merge`. Do not make workflow activation depend on an unrelated feature's staging lifecycle.

## Workflows are routers

A workflow may:

- prepare trusted tooling/environment;
- select Gate IDs/suites;
- invoke canonical scripts/Gates;
- publish artifacts/status;
- perform explicitly authorized deployment/release actions.

A workflow must not become a second implementation of protocol, design, acceptance, coverage, or other domain rules.

PR Quality pins the protected Main policy SHA once per Run and checks it out beside the exact source checkout. The first PR attempt publishes that SHA for reruns. The active scope is selected by the **trusted Main** `scripts/ci/quality-scope.mjs`, checked out separately from the exact PR head. The workflow must not require that script to exist in old PR branches. It classifies the actual PR merge-base diff / Main first-parent diff and separates valid unknown paths (family-local fallback) from unprovable or empty integration diffs (conservative verification). Rust/Web/native routing uses positive input boundaries plus explicit unresolved checker regions; unclassified repository paths select Tooling without global heavy-job fanout. Register new external build/checker inputs at the canonical selector with a regression fixture; see `gates/README.md`. `tooling-check` and `web-tests` run independently when applicable; the stable required `web-check` aggregates their **exact-head success** (including missing/failed job rejection). Main-push Web dist is emitted only after that aggregate succeeds. The trusted `scripts/ci/web-dist-source-attestation.mjs` consumer verifies the separate `scope`, `web-check`, `web-tests`, `tooling-check` and `web-dist` jobs against the exact producer run/attempt/SHA and required successful steps; this is artifact provenance, not an Acceptance Pass. A successful Main Quality run with both `web-tests` and `web-dist` **skipped** produces an authenticated `WEB_DIST_NOT_REQUIRED_V1` receipt; the downstream proof performs no checkout/build/download/restore and must not claim reusable artifact evidence. A mismatched skip, failure, missing producer job or mismatched run/SHA/attempt is an error. Preserve the explicit `applicable` output and the trust boundary. Individual Gate identities and full test/coverage rules remain in canonical Gates.

The protected planner in `scripts/ci/quality-impact.mjs` records a shadow comparison in the `quality-impact-<run>-<attempt>` artifact. Inspect its baseline, candidate, capability groups, inline producers and differences when reviewing a routing change. The enforced jobs still follow the legacy family outputs. A blocked or unavailable comparison requires repair or review before cutover. Historical heads can lack the planner and still receive their existing Quality checks. See the [Quality shadow and readback instructions](../.claude/skills/nession-cicd/SKILL.md#atomic-quality-shadow).

Evidence collection is **source/type oriented** (`scripts/evidence/`, #4892). The workflow does not select a per-Issue collector or pass a collector file: `prepare` always invokes the trusted-main provider registry for the exact target, and `ci_evidence` is a read-only projection of that same provider run. An Issue number may scope the query and select an immutable historical data binding (`scripts/evidence/bindings.mjs`), executed by a typed codec; it never selects a collection implementation. The former `legacy.ci-evidence-envelope` provider, the `acceptance-ci-evidence.mjs collect*` commands, the Workflow collector step/allowlist and the executor's implicit/special evidence-file routes are deleted. Old GitHub reruns that still pass the legacy positional path or execute retired collector command names are accepted-and-ignored (`scripts/evidence/legacy-invocation.mjs` writes no evidence), and prepare re-collects the same facts from the canonical providers. The `evidence-architecture` Gate rejects new direct or wrapped Issue-specific collection paths, including provider-level Issue branching, direct collector imports outside `codecs.mjs`, and restored workflow routing. A historical receipt remains evidence only, never an automatic Pass; the trusted Issue projector alone decides a criterion result.

`Acceptance / Case Smoke` selects Issue-owned PR Cases using trusted Main code **before** Rust/Web/Chromium provisioning. A proven no-Case PR records Not Required without a full-stack build. Representative generic infrastructure Cases run on its Main weekly/manual lane, not on every PR. Trust and exact-SHA Case selection belong to `scripts/select-acceptance-cases.mjs`.

## Trust boundaries

- Treat fork/PR-head code as untrusted in credentialed workflow contexts.
- `pull_request_target` policy evaluation uses trusted default-branch code and must not checkout/execute untrusted PR head with secrets.
- Secrets and production credentials stay in their owning deployment/release boundary.
- Pin decisions/evidence to the exact commit when stale-head results would be unsafe.

## Runner image

Every job pins `runs-on: ubuntu-24.04`; do not reintroduce `ubuntu-latest`.
GitHub moved `ubuntu-latest` to ubuntu-26.04 on 2026-10-26, and the Rust
fake-tmux recorder then failed under `llvm-cov` on essentially every main-based
run (#2467). The pin is a deliberate, temporary compatibility boundary until
that work is done; removing it is a migration that must prove the full
Rust/CI suite on the new image, not a cleanup.

## Browser impact policy

`scripts/e2e-full-applicability.mjs` is the single owner of "can this change
affect a browser runtime?". `e2e-full-regression.yml` and `e2e-tests.yml`
consume its classification; do not add a second path catalog to workflow YAML.
Only a positively tooling-only diff, together with a trusted `not-required`
Issue plan, may skip browser provisioning. Unknown, mixed and unverifiable
diffs fail closed to applicable (#2478).

The policy's six categories are `tooling` (CI/Acceptance scheduler, ingestion
and Gate tooling), `e2e-runner` (E2E executor, selection/report contract,
browser tests, test support and Gate suite membership), `app-runtime` (product
runtime and build inputs), `e2e-fixture-catalog` (browser fixtures, scenario
fixtures and the Case catalog/verifiers), `mixed` (several risk categories)
and `unknown`. Only an all-`tooling` change is `tooling-only`; runner and
fixture/catalog risks are distinct and both stay applicable (#2478 SC-01).

A tooling-only Main merge records the skipped Full as an authenticated
`E2E_FULL_NOT_REQUIRED_V1` receipt in the Full scope job log, because the
Acceptance harness never reads artifacts. A successful Full workflow run whose
`full` job was skipped proves the suite did **not** execute; the receipt, the
scope job's steps and the exact push run/attempt must agree.

## Change discipline

Workflow changes happen in a worktree and receive the same Gate/review treatment as code. Preserve concurrency/cancellation semantics deliberately; do not add broad retries that hide deterministic failures.
