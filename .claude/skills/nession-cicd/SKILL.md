---
name: nession-cicd
description: Use when changing or troubleshooting Nession GitHub Actions, staging/release flow, deployment, version promotion, Docker/GitOps automation, or failed CI/deploy runs.
---

# Nession CI/CD

This Skill owns **CI, staging, release, and deployment execution**. Workflows are routers; domain rules remain with their scripts/Gates/scoped owners.

For **cross-workflow taxonomy, `Agent /` vs `Acceptance /` naming, Metrics/Task classification, orchestration boundaries, and rename compatibility**, load `nession-workflows` first. Its taxonomy is implemented in checked-in Actions and `scripts/workflow-conventions.mjs`; use the checked-in per-SC plan/validator. Staging lanes have authenticated deployment identity (read-only, via `Deploy / Identity` + trusted ingest); a `when: deployed` criterion is proven only by an explicit deployed run and never inferred from a main merge. Production access remains future (#1616).

For version-pinned **Toolchain** filesystem recipes and their native EROFS-backed OCI publishing to GHCR, load [nession-toolchain-release](../nession-toolchain-release/SKILL.md); the generic [Release / Toolchains Workflow](../../../.github/workflows/release-toolchains.yml) delegates payload preparation to [scripts/toolchains](../../../scripts/toolchains/README.md). The normal Docker/GitOps release path below is a separate pipeline.

Read `.github/AGENTS.md` before editing workflows and `nession-gates` when changing Gate routing. If a workflow invokes an AI/Agent runtime, also load `nession-agent-workflow-metrics`; canonical execution telemetry is mandatory for Agent workflows.

## 1. First classify the problem

Identify the failing boundary before editing:

- repository quality / Gate;
- workflow setup/tooling;
- build/package;
- staging deployment;
- requirement acceptance;
- Agent workflow telemetry/persistence;
- release/version promotion;
- GitOps/ArgoCD rollout.

Do not “fix CI” by weakening the domain invariant that CI exposed.

## 2. Development rules

Workflow changes still happen in a worktree from latest `main`; use `nession-development`.

### Container-image Iron Laws

**Never build Nession Docker images locally. No exceptions.**

- do not run `docker build` for Nession images;
- do not `docker push` Nession images to GHCR;
- do not manually create multi-arch manifests;
- do not manually patch Kubernetes/GitOps image tags to bypass CI;
- if an image/release is broken, fix CI or roll back to an already-published artifact.

CI is the single source of truth for Nession container images. Diagnose application code with the native local development commands owned by `nession-development`; do not use a local Docker build as an alternate image pipeline.

### Artifact retention

Release/rollback history is append-only unless a separate approved policy explicitly changes it.

Do not add cleanup/pruning that removes:

- hash-tagged staging images;
- version-tagged production images;
- GitHub Releases needed for historical release/rollback traceability.

Rollback depends on previously published artifacts remaining available.

## Repository merge and branch policy

These are repository policy, not GitHub UI defaults:

- **Every PR merge uses a merge commit**: `gh pr merge <N> --merge` (or `--auto --merge` when a required check is pending).
- **Never merge with `--rebase` or `--squash`.** Branch-local history cleanup may happen before the PR is merged, but the repository merge itself preserves the branch tip and original commit ancestry.
- Normal feature/fix delivery goes through the staging flow before release to `main`.
- **All human/Agent-authored implementation PRs** (including feature, fix, refactor, permanent test/chore/docs, direct-to-main workflow repair, draft and Reviewer/Developer repair) require a **preexisting, live, scope-matching Requirement/Bug Issue** and an explicit `Refs #<issue_number>` / appropriate `Fixes #<issue_number>` in the PR body. The [nession-development](../nession-development/SKILL.md) Issue-first preflight is mandatory **before editing or PR publication**; missing Issue or linkage means **do not create or submit the PR**. Passing CI never waives this requirement.
- **Exception for `.github/workflows/*`:** workflow-definition changes are fast-tracked in a separate worktree based on `origin/main`, submitted as their own PR directly to `main`, and merged with `--merge`. Do not bury a workflow fix inside a feature PR waiting on staging.
- The staging -> main release PR is also merged with `--merge`.

### PR base routing

Choose the target branch from the changed surface:

| Change | PR base |
|---|---|
| anything under `crates/` or `web/src/` | `staging` — runtime/build-input changes require integration + staging validation |
| `.github/workflows/*` | `main` — separate fast-track workflow PR |
| docs-only changes | `main` |
| repository chore/config/cleanup with no runtime build input | `main` |
| `scripts/**` / `justfile` changes with no runtime build-input change | `main` |

If a “chore”, script, or config change also changes runtime/build inputs under `crates/` or `web/src/`, the runtime rule wins and it goes through `staging`.

Direct-to-main changes still use a worktree and `--merge`. They do not get a free pass around the relevant local/Gate checks.

The long historical rationale is intentionally not carried in this entrypoint; this section preserves the operational invariants agents must follow.

## 3. Current workflow owners

Treat the files themselves as live truth:

- `.github/workflows/ci-quality.yml`
- `.github/workflows/release-staging.yml`
- `.github/workflows/release-staging-convergence.yml`
- `.github/workflows/release-production.yml`
- `.github/workflows/e2e-tests.yml`
- `.github/workflows/acceptance-orchestrator.yml`
- `.github/workflows/agent-sc-acceptance.yml`
- `.github/workflows/metrics-repository.yml`
- `.github/workflows/metrics-agent-telemetry.yml`
- `.github/workflows/deploy-manual.yml`
- `.github/workflows/deploy-identity.yml`
- `.github/workflows/deploy-identity-ingest.yml`
- `.github/workflows/e2e-staging-lanes.yml`

When this Skill and workflow YAML disagree, inspect history/intent and repair the stale prose; do not copy the YAML's rule lists into this Skill.

## 4. Quality failures

For a named Gate failure:

```bash
./gates/run --describe <gate-id>
./gates/run <gate-id>
```

Follow reason/repair/owner. Use `nession-gates` for Gate design or routing changes.

For workflow-runtime failure, inspect the exact run/job/step and separate:

- product/test failure;
- missing dependency/tool;
- Actions permissions/trust boundary;
- cache/artifact problem;
- runner outage/transient provider issue.

Do not blind-retry deterministic failures.

### Atomic Quality shadow

Quality still enforces the established family jobs, including inline native, WS baseline, workflow, analytics, Web aggregate and dist producers. On PRs the scope job resolves protected Main before source checkout, persists its full SHA as an immutable Run artifact and reuses it on later attempts. A Main push uses its own SHA. Each scope attempt records the exact base, head and policy. The initial implementation PR can only record `trusted-planner-unavailable` until the reviewed planner exists on protected Main.

Download `quality-impact-<run>-<attempt>` to inspect the baseline plan, the statically read target plan, the actual legacy Gate IDs per job, inline producer steps, capability groups, additional obligations and proposed omissions. A candidate with unreadable declarations produces `candidate-unavailable`. A removed stable ID, capability or suite obligation, an unregistered new Gate, or a changed Quality execution/receipt producer yields `migration-blocked`. Both states veto cutover. Review each proposed omission against the Gate's declared dependency boundary before authorizing a scheduling change.

For a completed eligible attempt, use the reviewed script and the exact report to read back the existing GitHub Jobs, logs and artifacts:

```bash
node scripts/ci/quality-impact-receipts.mjs quality-impact.json
```

The reader checks the protected ancestry and execution producer blobs, scope digest, exact Run/Attempt/SHA, job conclusions, per-job executed Gate IDs and inline producers. It requires one successful result for each planned Gate in that legacy job. The same Gate can currently run in multiple legacy jobs. GitHub authenticates job/step status. Gate exit records in the source job log are diagnostic because source code can affect its runner. Atomic enforcement requires an independently trusted producer for per-Gate outcomes and separate exact-source evidence from the activated policy, including a relevant Rust/Web positive case and an isolated tooling case. Retain existing enforcement while that evidence or approval is pending.

## 5. Requirement acceptance

Acceptance execution belongs to `nession-acceptance`; issue structure belongs to `nession-writing-requirements`.

The GitHub workflow is only the router around the canonical acceptance validator. In `pull_request_target`, never execute untrusted PR-head code with credentials.

## Scheduled Staging branch convergence (#2926)

`Release / Staging Convergence` plans a two-hour main-owned scan. Eligible source **branches** are extracted from trusted push-triggered staging GitOps deployment workflows by `scripts/staging-branch-convergence.mjs`; do **not** select every name containing `staging` or confuse the on-demand `staging-01` environment with a branch. The controller materializes an **immutable, source-pinned integration branch** for main→eligible-branch syncs: Git's conflict-free merge tree, Staging as first parent and main as second parent. This is necessary because a direct main→diverged-staging PR cannot satisfy staging's protected rust-check/web-check on the test merge commit, even if its source-head Quality and E2E succeed. The checked integration branch is pushed without force by the main-owned scoped Publisher App; failed merge-tree operations retain a direct-source PR only as a conflict-analysis surface. Superseded automation-owned sync PRs are closed only after verifying their source marker and protected repo identity. The controller then creates/reuses integration→eligible-branch sync PRs and eligible-branch→main promotion PRs. It merges with GitHub's **merge commit API only after** exact integration-head required PR checks, non-draft conflict-free mergeability (GitHub `clean` or `unstable` only after independent exact-head required checks pass), source/target SHA revalidation and, for promotions, source Staging release plus linked Issue acceptance and unchanged existing version/tag. It never force-pushes, bypasses Gates, or bumps Production. Actual conflicts dispatch one SHA-bound `Agent / Staging Convergence Review` read-only analysis; a separate PR-writer publishes its nonauthoritative suggestions. A model suggestion is not a code fix or an Acceptance Pass; a controlled Developer repair PR is still required before retrying. Inspect the workflow Job Summary and run `node scripts/staging-branch-convergence.mjs self-test` and `node scripts/staging-convergence-readiness.mjs self-test` before changing discovery or merge policy.

For each new automatic main→Staging integration, the **PR is the batch**, not a generated Requirement Issue. This exception is exclusive to source-pinned trusted release/convergence sync PRs, not arbitrary feature/fix/repair branches. `scripts/staging-convergence-batch.mjs` derives a deterministic, source-bound historical risk and E2E catalog from the exact two-parent Git integration SHA; `scripts/staging-convergence-pr.mjs` owns the PR metadata digest and autonomous verification policy. One immutable PR remains active while unrelated Main commits arrive; an actual Staging parent change invalidates the pinned approval evidence. Historical Issue-backed PRs remain readable for backward compatibility; new batches never create synthetic Issues.

**#3465 owner decision: all convergence merges are diff-scoped.** No recurring Owner approval comment or Full E2E Pass is a merge prerequisite in either direction. For a native `main → staging` integration the controller verifies the immutable two-parent Git source/digest, actual exact-HEAD Quality / Case Smoke / selected E2E, GitHub `mergeable=true` with no conflicts or unsafe state, and unchanged protected lane head. An `unstable` PR may proceed only when the independently required scoped checks are green; unrelated optional in-progress/red checks are not universal merge gates. A `dirty`, `behind`, `blocked` or `unknown` PR remains denied and the protected GitHub merge API has final authority. Risk-bearing runtime/mixed batches are **not** dispatched to Full E2E. Unrecognized source scope and removed runnable tests remain explicit repair conditions; missing, failed, skipped or stale *required scoped* checks never become Pass. For `staging → main` the promoter verifies this same historical **scoped source** provenance, current promotion PR checks, applicable linked Issue acceptance, Staging deployment and unchanged release/version policy — **never** historical per-batch Full receipts or a release-candidate Full result. Both directions retain merge commits. `E2E / Full Regression` runs independently on a configurable periodic **Main** cadence (12h default, with manual investigation) and failure intake dispatches deduplicated Bug diagnosis; a red periodic Full produces an Issue, **not a merge deadlock**. Do not re-introduce Full as a Gate through an indirect history check or workflow wake.

## 6. Staging and release

Before promotion:

1. identify the exact commit/PR being promoted;
2. verify required quality/acceptance evidence;
3. verify version policy if the release changes version;
4. merge with the repository policy above (`--merge`, never rebase/squash);
5. observe the resulting workflow and deployment until the requested boundary is proven.

Do not assume an old staging/main relationship; inspect current workflow triggers and branch state.

Version consistency is enforced by `release-version-consistency`. Version files must move together when a bump is required.

## Release version policy

Production release is **version-triggered**. `release-production.yml` runs on pushes to `main`, but its build/release/deploy jobs proceed only when the version moves forward (or the current version tag is absent for a retry). Merging runtime code to `main` without the required bump leaves production on the previous images.

Decide from what shipped:

| Release content | Version action |
|---|---|
| runtime changes under `crates/` or `web/src/` | **bump required** |
| user-visible feature | minor bump |
| fix-only runtime release | patch bump |
| tests/docs/CI/config only | normally no bump |

Nession is pre-1.0, so normal release decisions are minor or patch, not major.

The bump is a **separate PR after the staging -> main release PR has merged**:

1. refresh latest `main` and create a dedicated worktree;
2. bump all four files together: `Cargo.toml`, `Cargo.lock`, `web/package.json`, `web/package-lock.json`;
3. open the bump PR directly to `main`;
4. merge it with `--merge` (no squash/rebase);
5. observe `release-production.yml` through image publication, GitHub Release, production approval, and GitOps/ArgoCD rollout.

If `v<version>` is absent because a release failed or never completed, `release-production.yml` may retry that same version without another bump. The executable version comparison/retry behavior remains owned by `.github/workflows/release-production.yml`; `release-version-consistency` only proves the version files agree, not whether a bump is required.

## 7. Deployment / GitOps

CI owns image publication. GitOps owns desired deployment state.

Do not manually mutate production desired state merely to make a rollout “look fixed”. Diagnose whether the failure is:

- image/build;
- manifest/GitOps state;
- ArgoCD sync;
- Kubernetes scheduling/runtime;
- application health.

Keep one owner per layer.

## 8. Deployment monitoring

Use the repository's canonical end-to-end monitor instead of reconstructing partial `gh` / `kubectl` checks:

```bash
# after merging to staging
./scripts/deploy-watch.sh staging

# after release/version promotion to production
./scripts/deploy-watch.sh prod
```

`scripts/deploy-watch.sh` owns the combined view of the relevant GitHub Actions phases plus Kubernetes rollout/pod health, and exits non-zero on failure. Its prerequisites are `gh`, `kubectl`, and `jq`.

After a merge/release, report the concrete workflow run, deployed revision, and runtime rollout result. Do not claim deployment success from “workflow green” when the requested boundary includes Kubernetes/application rollout proof.

## 9. Router design

A workflow may prepare environment, select Gates, invoke canonical validators, publish artifacts, or perform authorized deployment.

It must not duplicate:

- protocol rule lists;
- design rule lists;
- acceptance semantics;
- coverage thresholds;
- repair prose already owned by a Gate.

Evidence collection belongs to the trusted-main Unified Evidence Infrastructure (`scripts/evidence/`). A workflow must not select a per-Issue collector, pass a collector-produced `ci_evidence_file`, or add an Issue allowlist; Issue scope may only select a data binding. Run `./gates/run evidence-architecture` when changing evidence routing.

## 10. Common repair rules

- stale base/head evidence -> rerun on the intended head, not an arbitrary newer one;
- missing tool -> fix setup, not the quality rule;
- permissions failure -> repair trust/permissions boundary;
- deterministic test failure -> fix code/test owner;
- deployment failed after successful build -> investigate GitOps/Kubernetes/app runtime separately.

## Stop conditions

Pause the destructive/publishing action when:

- release authority was not requested;
- the exact head cannot be identified;
- a credentialed workflow would execute untrusted code;
- “fix” requires bypassing a required Gate;
- production mutation would replace the repository's GitOps owner.

Use the current workflow files as executable truth and keep this Skill focused on the operational decision flow.
