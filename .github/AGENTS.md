# GitHub Automation Instructions

This scope owns `.github/` workflows/templates and GitHub execution routing.

Load `nession-workflows` for the implemented Workflow taxonomy, Agent/non-Agent naming, SC acceptance orchestration and safe trigger/consumer migrations. Its references explicitly distinguish source-aligned acceptance from independent deployed proof.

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


## Workflow branch and merge policy

Follow [nession-cicd](../.claude/skills/nession-cicd/SKILL.md) for workflow PR
base, protected admission and merge method.

## Workflows are routers

A workflow may:

- prepare trusted tooling/environment;
- select Gate IDs/suites;
- invoke canonical scripts/Gates;
- publish artifacts/status;
- perform explicitly authorized deployment/release actions.

A workflow must not become a second implementation of protocol, design, acceptance, coverage, or other domain rules.

PR Quality pins protected Main policy for the entire GitHub Run. Its planner
reads the exact candidate diff and catalog as data, selects the union of
baseline and candidate Gate obligations, and records the plan per attempt.
Each required Gate must have a successful, source-bound GitHub execution
receipt. Stable check contexts aggregate those receipts and the independent
inline producers. Main Web dist still requires a successful Web aggregate
and exact-source attestation. Historical `WEB_DIST_NOT_REQUIRED_V1` evidence
requires a verified skipped producer. Source, attempt and step identities
remain mandatory. See the [Quality execution guide](../gates/README.md#quality-execution).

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

## CI vs. Store workflow boundary (#5858)

`scripts/workflow-conventions.mjs` (`workflow-conventions` Gate) enforces the converged separation between `CI /` (9 workflows) and `Store /` (18 workflows):

- **`ci-*` / `CI /`** owns deterministic code-change verification, repository/contract Gates, and disposable local fixtures (`ci-run-store-fixture-evidence.yml` stays in `CI /` with unfiltered `push: [main]` for SC-10 continuity). Live orphan-Store/knowledge ref fetches, live Ruleset/governance audits, live Knowledge ledger audits, and Sigstore Store-root attestation are forbidden in `ci-*`.
- **`store-*` / `Store /`** owns orphan Store data writes/readback, live governance/Ruleset observation (`store-governance-audit.yml`), live cryptographic checkpointing/restore rehearsal (`store-run-store-anchor.yml`), live history integrity/Rekor audit (`store-run-store-integrity-audit.yml`, strictly `repository_dispatch`-only so `RUN_STORE_AUDIT_ANCHORS_JSON` is never exposed to `workflow_dispatch`), and live Knowledge ledger audit (`store-knowledge-ledger-audit.yml`). PR triggers and PR code-quality Gate runners are forbidden in `store-*`.

## External scheduler orphan branch (#5378)

All scheduled GitHub Actions triggers have completed cutover to AWS EventBridge Scheduler + shared Lambda dispatcher managed on the permanent parentless orphan branch `scheduler` (`Automation / Scheduler Reconcile`, `ap-southeast-2`). `scheduler` owns **when** schedules fire (one YAML per schedule under `schedules/<task-id>.yaml`, no central task list); `main` owns **what/how** runs, authorization, exact-SHA evidence, admission, concurrency, and Run Store writes.

- Zero native `schedule:` triggers are permitted on `main` (`NATIVE_SCHEDULE_MIGRATION_ALLOWLIST` in `scripts/scheduler-contract.mjs` is empty, with no migration exceptions, enforced by the `workflow-conventions` Gate).
- Do not merge or rebase `scheduler` from `main`, and do not trigger `main` CI/release from `scheduler`-only changes.
- For adding, changing, pausing, removing, debugging, or verifying scheduled workflows, load [nession-scheduler](../.claude/skills/nession-scheduler/SKILL.md).

## Change discipline

Workflow changes happen in a worktree and receive the same Gate/review treatment as code. Preserve concurrency/cancellation semantics deliberately; do not add broad retries that hide deterministic failures.

### Issue-body writer concurrency and GitHub API no-CAS boundary (#5661)

GitHub's Issues REST/GraphQL API (`gh issue edit` / `PATCH /repos/{owner}/{repo}/issues/{number}`) replaces the whole Issue body without a server-side atomic Compare-And-Swap (`If-Match`/body-SHA) precondition. Re-reading before write shrinks but does not by itself eliminate the TOCTOU window.

- **Cross-workflow mutual exclusion**: `.github/workflows/agent-issue-audit.yml` (`agent` job) and `.github/workflows/agent-sc-acceptance.yml` (`update` job) share the repository-scoped per-Issue concurrency group `issue-body-writer-<issue_number>` (`cancel-in-progress: false`), serializing Issue Audit writes against SC Acceptance projections server-side.
- **Deterministic field protection & conflict handling**: `scripts/lib/agent/tools/gh/issue/update.mjs` (`enforceAcceptanceReadOnly`, `enforceE2EReadOnly`, `reconcileIssueAuditBody`) deterministically blocks Issue Audit from altering `Acceptance Report` rows, `SC-xx` checkbox states, or protected E2E sections, rebases pure trusted-projection drift onto the live body with bounded retry, and fails closed (`ISSUE_AUDIT_STALE_CONFLICT`) on semantic conflicts.
- **Residual out-of-group boundary**: Multi-issue batch projectors (`e2e-test-ingest.yml`, `acceptance-case-ingest.yml`, which project multiple issues in one job) and manual human edits via the GitHub web UI do not participate in `issue-body-writer-<issue_number>`. For those out-of-group writers, the bounded re-read/rebase/post-write check narrows the race window to milliseconds and detects post-write violations, but cannot make GitHub's non-CAS API 100% atomic.
