---
name: nession-cicd
description: Use when changing or troubleshooting Nession GitHub Actions, staging/release flow, deployment, version promotion, Docker/GitOps automation, or failed CI/deploy runs.
---

# Nession CI/CD

This Skill owns **CI, staging, release, and deployment execution**. Workflows are routers; domain rules remain with their scripts/Gates/scoped owners.

For **cross-workflow taxonomy, `Agent /` vs `Acceptance /` naming, Metrics/Task classification, orchestration boundaries, and rename compatibility**, load `nession-workflows` first. Its taxonomy is implemented in checked-in Actions and `scripts/workflow-conventions.mjs`; use the checked-in per-SC plan/validator. Staging lanes have authenticated deployment identity (read-only, via `Deploy / Identity` + trusted ingest); a `when: deployed` criterion is proven only by an explicit deployed run and never inferred from a main merge. Production access remains future (#1616).

For version-pinned **Toolchain** filesystem recipes and their native EROFS-backed OCI publishing to GHCR, load [nession-toolchain-release](../nession-toolchain-release/SKILL.md); the generic [Release / Toolchains Workflow](../../../.github/workflows/release-toolchains.yml) delegates payload preparation to [scripts/toolchains](../../../scripts/toolchains/README.md). The normal Docker/GitOps release path below is a separate pipeline.

For **scheduled GitHub Actions** (adding, changing, pausing, removing, or debugging periodic triggers), load [nession-scheduler](../nession-scheduler/SKILL.md). Keep **`main` workflow PRs** (receiving contracts, authorization, admission, idempotency, zero native `schedule:`) strictly separated from **`scheduler`-only isolated worktrees** (one YAML per schedule, independent protected `Automation / Scheduler Reconcile` in `scheduler-aws`; never merge/rebase `scheduler` from `main`).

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

Main is the single code integration trunk. Ordinary implementation PRs
(including docs and workflow changes) are based on current `origin/main`,
target `main`, and squash-merge with the reviewed head pinned:
`gh pr merge <N> --squash --match-head-commit <sha>`. Give workflow-definition
changes their own focused main PR. Version-bump, release, snapshot/GitOps and
trusted convergence synchronization PRs retain merge commits and their own
protected targets. Rebase merges are outside repository policy.

The 2026-12-16 decision in [#5383](https://github.com/BestNathan/nession/issues/5383)
supersedes blanket pre-merge deployment and acceptance from #5029, and the
2026-12-17 owner decision distinguishes **ordinary Session PRs** from
**automated managed Agent Workflow PRs** by trusted source (`nession-publisher[bot]`
and/or durable `agent-store` binding, never untrusted PR text/labels):
- **Ordinary Session PRs:** under **Loose required status checks** (`strict:
  false` on `main`), applicable protected build/Quality checks passing on the
  exact PR HEAD and a conflict-free merge into `main` govern integration — do
  not force `update-branch` on an already-green, conflict-free PR; sync with
  `main` only on merge conflict or explicit integration risk (post-merge `main`
  push CI in `ci-quality.yml` preserves integration checks). No Reviewer, PR
  Adoption, or second GitHub account is required.
- **Automated managed Agent Workflow PRs:** retain independent Reviewer,
  feedback-to-Developer repair loop, and latest-HEAD review approval before
  merge; managed PRs cannot downgrade to ordinary to bypass review.

Issue SCs and selected E2E govern closure. Optional owner preview, Knowledge
publication, periodic Full Regression and release remain independent of
ordinary merge admission. Preserve protected checks and trusted exact-source
evidence.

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

### Atomic Quality execution

Inspect the `quality-impact-<run>-<attempt>` artifact for the protected policy,
exact diff, selected Gates, capabilities, independent producers and plan digest.
Compare it with GitHub jobs and steps from the same attempt. The aggregate
requires every selected Gate to execute successfully. An empty selection has
its own applicability result. The historical shadow readback applies only to
legacy runs. The [Gate guide](../../../gates/README.md#quality-execution)
owns the execution contract.

## 5. Requirement acceptance

Acceptance execution belongs to `nession-acceptance`; issue structure belongs to `nession-writing-requirements`.

The GitHub workflow is only the router around the canonical acceptance validator. In `pull_request_target`, never execute untrusted PR-head code with credentials.

## 6. Staging snapshots and release

The retired Staging convergence controller is historical. The remaining
`Release / Staging Convergence` PR trigger publishes
`nession/convergence-qualification` (#5370). CI policy changes use its targeted
preflight. See [historical convergence](../../../docs/engineering/staging-convergence-history.md)
for old PR, receipt and release milestone interpretation.

Shared staging is an environment deployed from a reviewed main snapshot.
Use **Release / Snapshot Artifacts**, **Deploy / Manual**, and **Deploy /
Identity** with trusted ingest. Request deployment only for an applicable
deployed SC or separately authorized preview, debug, environment or release
work. Respect Issue Environment allocation and reuse eligible deployments
only with independently verified source and environment identity.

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

Apply the current version policy to the release scope. Major release decisions require explicit authorization.

The bump is a **separate PR after the runtime changes have merged to `main`**:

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

For an authorized staging deployment, follow the selected snapshot and
**Deploy / Manual** run, then verify the actual rollout and **Deploy /
Identity** record for that environment and revision. The staging mode in
`scripts/deploy-watch.sh` tracks legacy branch-triggered runs.

For an authorized versioned production release, inspect the exact version,
source and production workflow run; `./scripts/deploy-watch.sh prod` can
assist with workflow and rollout readback. Report the actual run, revision and
rollout result when deployment is in scope. Functional deployed acceptance
also requires the criterion's real assertion.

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
