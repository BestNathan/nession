---
title: "Nession GitHub Actions workflow domains and trust boundaries"
description: "Canonical workflow ownership, event routing, source identity, privilege boundaries and the single Reconcile-owned durable Agent lifecycle"
topic: workflows
categories: ["architecture","agent","ci","security","workflows"]
status: verified
created_at: 2026-11-03T09:34:15Z
updated_at: 2026-12-18T17:15:00Z
sources: ["https://github.com/BestNathan/nession/blob/5eaaf2cf07d50ed805b8961a012127f60dba9111/.claude/skills/nession-workflows/SKILL.md","https://github.com/BestNathan/nession/blob/5eaaf2cf07d50ed805b8961a012127f60dba9111/scripts/workflow-conventions.mjs","https://github.com/BestNathan/nession/issues/1649","https://github.com/BestNathan/nession/issues/2953","https://github.com/BestNathan/nession/issues/4482","https://github.com/BestNathan/nession/issues/4525","https://github.com/BestNathan/nession/issues/4526","https://github.com/BestNathan/nession/issues/4527","https://github.com/BestNathan/nession/blob/7f128a115d1278fa555877566664a0da037b6e2b/docs/architecture/agent-workflow-durability.md","https://github.com/BestNathan/nession/blob/7f128a115d1278fa555877566664a0da037b6e2b/scripts/lib/agent/workflow/recovery.mjs","https://github.com/BestNathan/nession/blob/a03b997b19207c2a0d5516f12ffce76d22469e57/docs/architecture/agent-workflow-durability.md","https://github.com/BestNathan/nession/blob/a03b997b19207c2a0d5516f12ffce76d22469e57/scripts/lib/agent/workflow/apply.mjs","https://github.com/BestNathan/nession/blob/4e30776748531bb03d6751585ee5ddc87a7c12af/docs/architecture/agent-workflow-durability.md","https://github.com/BestNathan/nession/blob/4e30776748531bb03d6751585ee5ddc87a7c12af/scripts/lib/agent/workflow/facts.mjs","https://github.com/BestNathan/nession/blob/4e30776748531bb03d6751585ee5ddc87a7c12af/scripts/lib/agent/workflow/scan.mjs","https://github.com/BestNathan/nession/blob/4e30776748531bb03d6751585ee5ddc87a7c12af/scripts/lib/agent/workflow/diagnostic.mjs","https://github.com/BestNathan/nession/blob/8783ecf6ab88322aa996e1614870a30d97f2ec58/docs/architecture/agent-workflow-durability.md","https://github.com/BestNathan/nession/blob/8783ecf6ab88322aa996e1614870a30d97f2ec58/scripts/lib/agent/workflow/lifecycle.mjs","https://github.com/BestNathan/nession/blob/8783ecf6ab88322aa996e1614870a30d97f2ec58/scripts/lib/agent/workflow/reconcile.mjs","https://github.com/BestNathan/nession/blob/8352d3abb6f3c73b07db2fed1357566aa17f74b2/scripts/staging-convergence-batch.mjs","https://github.com/BestNathan/nession/blob/4c4e903b670a8b1c9b5ec67c5b7fde6982b27c6e/.github/workflows/release-staging-convergence.yml","https://github.com/BestNathan/nession/blob/cb81cd3469b9824d88adc26193ac30655e8070d5/.github/workflows/agent-staging-convergence-review.yml","https://github.com/BestNathan/nession/issues/4528","https://github.com/BestNathan/nession/blob/e5e41991d90c54a4cb4f0a37fbab9b6ff412d861/scripts/lib/agent/workflow/ci-policy.mjs","https://github.com/BestNathan/nession/blob/e5e41991d90c54a4cb4f0a37fbab9b6ff412d861/scripts/lib/agent/workflow/ci-evidence.mjs","https://github.com/BestNathan/nession/blob/e5e41991d90c54a4cb4f0a37fbab9b6ff412d861/scripts/lib/agent/workflow/worker-input.mjs","https://github.com/BestNathan/nession/blob/94088c864d0b5efd0b19653c049c99ead93da958/docs/architecture/agent-workflow-durability.md","https://github.com/BestNathan/nession/issues/4603","https://github.com/BestNathan/nession/pull/4604","https://github.com/BestNathan/nession/blob/2b33981fbd31a5ee452ba62a3b6be3838228bd0f/scripts/gitops-commit.sh","https://github.com/BestNathan/nession/blob/2b33981fbd31a5ee452ba62a3b6be3838228bd0f/.github/workflows/release-production.yml","https://github.com/BestNathan/nession/blob/3b1b17a6f38e1e45fef3fca12a3bfb5e9b6262e4/environments/production/mcp/kustomization.yaml","https://github.com/BestNathan/nession/pull/4678","https://github.com/BestNathan/nession/issues/4798","https://github.com/BestNathan/nession/pull/4804","https://github.com/BestNathan/nession/pull/4807","https://github.com/BestNathan/nession/blob/509cd9144c05a50386aae9e41f55a72a05b75a92/scripts/deployment-identity-policy.mjs","https://github.com/BestNathan/nession/blob/509cd9144c05a50386aae9e41f55a72a05b75a92/scripts/deployment-promotion-identity.mjs","https://github.com/BestNathan/nession/blob/509cd9144c05a50386aae9e41f55a72a05b75a92/docs/architecture/deployment-identity.md","https://github.com/BestNathan/nession/blob/e466e04fa3efc23d6bc0addf7bf2f1524d4db5e7/.github/workflows/deploy-identity.yml","https://github.com/BestNathan/nession/blob/e466e04fa3efc23d6bc0addf7bf2f1524d4db5e7/.github/workflows/release-staging-convergence.yml","https://github.com/BestNathan/nession/issues/5027","https://github.com/BestNathan/nession/blob/cacd0dad1a72a8cdc414116ddbe2be9d7915ea50/docs/architecture/deployment-identity.md","https://github.com/BestNathan/nession/blob/cacd0dad1a72a8cdc414116ddbe2be9d7915ea50/.github/workflows/release-snapshot.yml","https://github.com/BestNathan/nession/pull/5141","https://github.com/BestNathan/nession/pull/5123","https://github.com/BestNathan/nession/blob/4032ddc262d3593338c4d21756fd632c0df4ee85/docs/architecture/development-environment-storage.md","https://github.com/BestNathan/nession/issues/5028","https://github.com/BestNathan/nession/blob/76b202d4acec9c1241259fa721825c600fc38365/docs/architecture/development-environment-storage.md","https://github.com/BestNathan/nession/blob/06a5b009897e421cc2c11befd5dd047c5d872006/environments/issue-pool.json","https://github.com/BestNathan/nession/issues/5342","https://github.com/BestNathan/nession/blob/56809db4527dc8ed64b29c837b123cfbdf3ab233/environments/staging-01/shared-rwx/kustomization.yaml","https://github.com/BestNathan/nession/issues/5029","https://github.com/BestNathan/nession/pull/5326","https://github.com/BestNathan/nession/blob/d843a903017e2c04d3f8f1ca58bbab3e5c21eaed/docs/engineering/single-trunk-cutover.md","https://github.com/BestNathan/nession/blob/d843a903017e2c04d3f8f1ca58bbab3e5c21eaed/docs/engineering/single-trunk-canary-issue.md","https://github.com/BestNathan/nession/issues/5311","https://github.com/BestNathan/nession/pull/5318","https://github.com/BestNathan/nession/issues/5317","https://github.com/BestNathan/nession/pull/5319","https://github.com/BestNathan/nession/pull/5341","https://github.com/BestNathan/nession/blob/9c59d8651565ef124b15c1b01c62dc7e584bc668/scripts/evidence/quality-attempt.mjs","https://github.com/BestNathan/nession/blob/a4c8ab0e0ad4d7072eb0e33fd6f6b8833fa0a747/docs/architecture/deployment-identity.md","https://github.com/BestNathan/nession/blob/e938434b823f1db79c1eea421273566e1c655dcc/.claude/skills/nession-cicd/SKILL.md","https://github.com/BestNathan/nession/issues/5383","https://github.com/BestNathan/nession/issues/5378","https://github.com/BestNathan/nession/blob/01dfc3b1432a4fead92167e598d03508840f826a/scripts/scheduler-contract.mjs","https://github.com/BestNathan/nession/blob/36784e7427f23eac78c178cec550d3212afdeae5/scripts/lib/agent/workflow/production-effects.mjs","https://github.com/BestNathan/nession/blob/36784e7427f23eac78c178cec550d3212afdeae5/.github/workflows/acceptance-agent-reconcile.yml","https://github.com/BestNathan/nession/issues/5488","https://github.com/BestNathan/nession/pull/5486","https://github.com/BestNathan/nession/pull/5489","https://github.com/BestNathan/nession/pull/5491","https://github.com/BestNathan/nession/blob/39e036596f2c6cdf883ec2919c13dcc56f9825e7/scripts/staging-convergence-automerge.mjs","https://github.com/BestNathan/nession/issues/5449","https://github.com/BestNathan/nession/pull/5518","https://github.com/BestNathan/nession/blob/cea63ee8509f43336f8a1d7b9a207e4d592ff7ca/.github/workflows/store-governance-audit.yml","https://github.com/BestNathan/nession/blob/cea63ee8509f43336f8a1d7b9a207e4d592ff7ca/scripts/run-store-policy.mjs","https://github.com/BestNathan/nession/blob/cea63ee8509f43336f8a1d7b9a207e4d592ff7ca/scripts/run-store-governance-live.mjs","https://github.com/BestNathan/nession/blob/cea63ee8509f43336f8a1d7b9a207e4d592ff7ca/scripts/run-store-policy-observability-receipt.mjs","https://github.com/BestNathan/nession/blob/cea63ee8509f43336f8a1d7b9a207e4d592ff7ca/docs/architecture/run-store-governance-rollout.md"]
---

# Nession GitHub Actions workflow domains and trust boundaries

## Direct owners

Nession classifies GitHub Actions by **direct responsibility**, never by the upstream trigger or subject being measured:

- **Agent** executes a model-backed Agent and emits canonical telemetry.
- **Acceptance** selects and evaluates Issue Success Criteria, ingests proof and projects results.
- **E2E** runs browser/runtime tests, scenarios and Cases.
- **CI** performs deterministic repository quality checks.
- **Metrics** consumes telemetry and aggregates evidence without changing Acceptance outcomes.
- **Deploy / Release** publishes artifacts, promotes versions or deploys to environments.
- **Task** executes generic ephemeral work; it is a distinct family, not miscellaneous Agent execution.

The workflow is a thin router. Domain semantics live in the owning scripts/Gates; workflow taxonomy, displayed names and compatibility inventory are owned by the [Workflow Skill](https://github.com/BestNathan/nession/blob/5eaaf2cf07d50ed805b8961a012127f60dba9111/.claude/skills/nession-workflows/SKILL.md) and [workflow conventions](https://github.com/BestNathan/nession/blob/5eaaf2cf07d50ed805b8961a012127f60dba9111/scripts/workflow-conventions.mjs).

## Trusted execution and evidence

The responsibility chain is event → trusted route/plan → least-privileged execution → factual evidence → authenticated ingestion/evaluator → authoritative result. A workflow succeeding is neither an SC Pass nor proof of deployment. A generated Agent verdict cannot replace a required executable Case.

`workflow_run.workflows` references an upstream **display name**, whereas a reusable workflow references a **path**. These are APIs: changing either name requires migrating consumers, allowlists and tests. A privileged `pull_request_target` consumer must never execute untrusted PR-head code with secrets or write credentials.

Cross-branch producers are notifications, never trusted program inputs. Main-owned consumers verify branch, repository, event and conclusion and run only trusted source code. Run/Attempt/target SHA identity prevents stale or unrelated observations from becoming evidence.

## Durable Agent lifecycle and Reconcile ownership (#4482)

The durable Agent workflow is one Issue-centric lifecycle owned by
`scripts/lib/agent/workflow/lifecycle.mjs` (`decideLifecycle`). The bounded
`scripts/lib/agent/workflow/reconcile.mjs` loop is the single coordinator:
authenticated GitHub events/completion hints, a GitHub schedule and an
authorized manual/external wake all feed the same decision path. A wake can
hint at active Issues, but it cannot start an arbitrary open Issue, select a
role, approve a result or authorize merge/SC/Store writes.

Business phases are `authorized → developing → publishing → ci_checking →
reviewing → evaluating → accepting → waiting_merge → post_merge_acceptance →
done`, plus durable `blocked` and authorized `cancelled`. One logical Developer
Thread persists across attempts, yields and repair rounds; retrying is not a new
Thread. Execution states (`pending/dispatching/dispatched/claimed/executing/
result_available/committed/retired`, with `yielded/failed/cancelled/ambiguous`)
are separate from business phase. A GitHub Run's queued/in_progress/completed
status is an observation, not an accepted result.

**CI precedes Review.** After the trusted Publisher confirms the exact PR HEAD,
`workflow/ci-barrier.mjs` freezes the applicable required-check set for that
HEAD. Pending waits; missing/cancelled/unknown/skipped-required is never a
pass; infrastructure-only failure recovers or blocks; source failure still
proceeds to Review. Reviewer then runs as an internal lifecycle action — never
a GitHub Check, required check context or branch-protection requirement, and
ordinary non-managed PRs never trigger it. `evaluating` combines the
independent CI and Review outcomes deterministically: pass+approved proceeds to
existing Acceptance; any actionable failure produces exactly one Developer
repair action carrying one immutable, deduped feedback bundle for that exact
HEAD/CI generation/Review result. A Reviewer approval can never override a CI
failure; a materially changed CI evidence generation invalidates the old
aggregate and Review before a new decision is bound.

State and receipts remain in the existing `agent-store` versioned Issue state
(no second database or engine). Decisions persist with expected-version CAS and
deterministic Thread/action IDs before any external effect; dispatch and
publication use write-ahead intent → external call → authenticated readback →
receipt, so a lost response is adopted by readback rather than sent twice.
Stale fences/HEAD/evidence, duplicate or out-of-order results, ambiguous
publication effects and exhausted infrastructure/model/repair budgets fail
closed or produce an explicit owner-recovery blocker. V1 immutable history is
projected by an explicit readback migration; an under-specified legacy state
becomes a durable blocked diagnostic. The legacy `advanceWorkflow` adapter never
drives a v2 state and V2 never accepts a v1 state.

**Production facts, fair scan and safe export (#4525).** The read-only
coordinator now observes through `workflow/facts.mjs`: every role fact binds the
exact action, Run ID/Attempt, source workflow, HEAD, fence and authenticated
Store receipt. Completed work without an ingested receipt is
`completed_uningested`, missing API/permission facts are `unavailable`, and a
mismatched Run/source/receipt/claim is `denied`; only a fully bound terminal
fact becomes a lifecycle observation. Publisher publication, Reviewer-verdict,
Acceptance and Claim readers are typed `unavailable` until their composition
slices wire them, so plan mode fails closed rather than inferring an effect from
a job conclusion.

`workflow/scan.mjs` scans only existing durable states. It excludes
`done`/`cancelled` records without outstanding obligations, preserves
blocked/legacy candidates, isolates malformed heads and rotates deterministically
over the raw candidate set, so a stable set is covered within
`ceil(candidateCount / maxIssues)` bounded ticks and no scan path starts a
lifecycle. The exported CLI artifact uses `workflow/diagnostic.mjs`, an explicit
whitelist; the private next-state plan, checkpoint binding, native session
identity/bytes, prompts, transcripts and free-text findings never leave the
trusted process.

**Trusted apply composition and wake routing (#4526).** `workflow/apply.mjs`
keeps plan as the default. Apply requires an explicit, fail-closed activation and
a complete scoped dispatch/publication/acceptance/notification composition; a
missing binding is refused, never replaced. The real Store port clones the
existing `agent-store` orphan ref, re-reads it for every CAS and publishes
through the existing non-force run-store writer: a stale expected version,
competing writer or lost acknowledgement is a conflict that forces
reload/re-observe, never a local-only success. An authorized start requires
explicit owner selection and refuses an existing v1 or v2 lifecycle, so two
engines cannot own one Issue. One wake router routes authenticated event,
schedule, manual and external wakes through the same coordinator; external is
wake-only and cannot authorize start/apply/merge/SC, redundant concurrent wakes
coalesce, and a lost event is recoverable by a later tick. Model/provider
credentials never enter the coordinator or effect boundary. Production
composition, activation and the real canary remain separately authorized under
the parent SC-06 boundary.

**Generic terminal recovery and checkpoint-preserving migration (#4527).**
`workflow/recovery.mjs` classifies an authenticated fact as healthy/queued/
claimed/executing, terminal result, completed-but-un-ingested,
committed-not-advanced, ambiguous, missing-result, expired-artifact,
denied-policy, terminal failure or unknown. A terminal failure with a verified
Run identity retires the action with an immutable receipt and creates exactly
one successor on the same logical Thread; an already-retired action cannot spawn
a second successor. Infrastructure/model budgets are cumulative across
successors and exhaustion blocks. A committed native checkpoint is retained on
retry; an incompatible/corrupt checkpoint blocks instead of forking a new
session; Reviewer failure recovers the Reviewer. Completed-but-un-ingested
results request idempotent trusted ingestion rather than a model rerun, while
ambiguous/unknown evidence blocks. V1 migration accepts authenticated PR,
committed-checkpoint, lease/fencing and proven-Run readback; it never replaces a
committed checkpoint with null or resets a fence, and an unproven ambiguous
dispatch blocks with a diagnostic.

**Exact-head CI barrier, durable retry and unified repair input (#4528).**
The expected CI obligation is frozen from existing trusted owners before any
observation: server-side branch-protection required contexts (never inferred
from workflow YAML), the trusted-main Quality scope, Issue-selected E2E/Case
applicability and authenticated producer identity. The Convergence
merge-admission status stays with its merge owner and outside the pre-review
barrier; the Reviewer is never a GitHub Check. Each exact-HEAD result is
authenticated against its Run, attempt, declared workflow path, Job and steps
with bounded pagination; a name or app slug alone is not proof. A
missing-not-yet-created check stays required, a skip passes only when the
trusted policy proved non-applicability, neutral passes only under canonical
required-check semantics, and any material rerun (new check-run/attempt/job/
steps) is a new evidence generation that invalidates the old aggregate.

CI infrastructure/missing recovery now uses a durable system `ci_retry` Outbox
action: the write-ahead marker and cumulative budget are persisted before the
external rerun request, the committed receipt binds the verified rerun
Run/attempt, a lost response is resolved by readback, an unknown effect blocks
without a duplicate request, a queued new attempt is awaited and a stale-head
retry is cancelled before crossing the effect boundary.

The evaluation feedback bundle now always carries both CI and Review receipts,
including the passed side, plus concrete blocking findings and prior unresolved
IDs; nonblocking suggestions never gate repair. One signed Developer input is
rendered from the persisted bundle and bound to the same Thread/checkpoint and
both evidence digests. Reviewer runtime failures recover the Reviewer, result
ingestion never schedules repair by itself, and only CI-pass + approved proceeds
to existing SC Acceptance and the authorized merge path.

**Production composition, fail-closed apply and consolidated SC-06 canary proof (2026-12-17, `#4482` consolidating `#4445`/`#4012`/`#3885`).** `workflow/production-effects.mjs` and the default-disabled `apply` job in `.github/workflows/acceptance-agent-reconcile.yml` wire the live GitHub dispatch, publication/review/acceptance readback, and Store CAS ports strictly behind explicit repository activation (`AGENT_RECONCILE_V2_ENABLED`, `AGENT_RECONCILE_V2_APPLY_ENABLED`, and single-Issue `AGENT_RECONCILE_V2_ALLOWED_ISSUES`), while keeping `plan` read-only by default and preserving all historical V1 `agent-store` states untouched. On trusted `main` `36784e7427f23eac78c178cec550d3212afdeae5` (PRs `#5439`–`#5480`), an owner-authorized disposable Qwen canary (`#5481` / unmerged PR `#5483`, `max_repair_rounds=1`) proved the complete V2 lifecycle end to end: `authorized_start` (`50067525234`) -> host Node 24 pinned Qwen Developer `implement` (`50067859263`) -> encrypted native checkpoint v1 (`1ddb1ccc...`) -> trusted Publisher PR `#5483` at HEAD A `b3b505c6...` (`50068379457`, `wake-reviewer` skipped) -> exact-head CI -> read-only Reviewer `changes_requested` (`50071010765`, zero Reviewer Check) -> one unified CI+Review feedback bundle (`0f642357...`) -> distinct repair/resume Run (`50072227879`, same Thread `28f285c0...`, restored native checkpoint v1 -> v2 `5320a27e...`) -> same-PR non-force update to HEAD B `1e79dc35...` (`50072815751`, versioned Developer v2 receipt, `wake-reviewer` skipped) -> fresh exact-head CI pass (`50073012486`, `50073012499`, `50073012228`) -> fresh Reviewer `approved` (`50073907659`) -> independent `Agent / SC Acceptance` (`50075119055`) -> durable Store CAS `v29` (`d56cf12e9cb079285d4ca5cd72a8ea8fa26d9e9b`, `phase: waiting_merge`, stopped before merge), with omitted-wake recovery proven without duplicate execution (`#5481` and fenced-successor probe `#5444`). Temporary canary flags were deleted and `#5481`/`#5483` were closed unmerged after readback; broad V2 production rollout remains default-disabled until separately authorized.

**Ordinary Session PR vs Managed Agent Workflow PR enforcement on `nession/convergence-qualification` (2026-12-17, `#5488`, superseding `#5484`/`#5485`).** Ordinary owner-dispatched Session PRs require only applicable protected quality/security gates and a conflict-free `main` head (`required_approving_review_count: 0`, no Reviewer, no PR Adoption, and no separate GitHub account; codified in PR `#5486`). Automated managed Agent Workflow PRs are classified strictly from trusted sources (`nession-publisher[bot]` authorship and/or durable `agent-store` lifecycle binding read via atomic read-only `readManagedAgentStoreSnapshot` in `scripts/staging-convergence-automerge.mjs`, PR `#5489` -> `482b052eb043e0b197b73e39d834dd8eb54e0c27`), without adding any new required check or modifying GitHub branch protection/rulesets. Managed PRs cannot downgrade to ordinary via PR labels, body, branch name, same-HEAD ordinary PRs, or unreadable/stale `agent-store` evidence; they qualify (`nession/convergence-qualification = success`) only after exact-HEAD durable Reviewer `approved` is committed in `agent-store` (while preserving `inspectQualityWorkflowPr` preflight and feeding `changes_requested` back to Developer repair). `Store / Agent Review Result Ingest` and `Acceptance / Agent Reconcile` refresh the status through the single canonical `reconcile-managed-pr` entrypoint with live exact-HEAD verification and readback guard against stale/racing overwrites (PR `#5491` -> `39e036596f2c6cdf883ec2919c13dcc56f9825e7`).

Executable owners: `workflow/{contract,lifecycle,ci-barrier,ci-policy,ci-evidence,feedback,worker-input,migration,reconcile,facts,scan,diagnostic,apply,production-effects,recovery,telemetry}.mjs`, `scripts/staging-convergence-automerge.mjs`;
canonical architecture: [agent-workflow-durability.md](https://github.com/BestNathan/nession/blob/da82c7939694f3ea79b962ec23fefe7f7dbf03e5/docs/architecture/agent-workflow-durability.md).

## Source-bound Staging convergence and Issue E2E authority (#2953)

> **Superseded for new delivery after the #5029 Phase 3 cutover (2026-12-15):** ordinary product changes target protected `main` and squash-merge, and legacy `Release / Staging Convergence` no longer creates staging sync or promotion PRs. The mechanisms below remain historical provenance for pre-cutover integration PRs and read-only compatibility; see [Single-trunk cutover and Issue-driven delivery](#single-trunk-cutover-and-issue-driven-delivery-5029).

The trusted-Main `Release / Staging Convergence` controller discovers deploy-eligible **branches** from existing staging deployment triggers. It pins `main_sha`, `lane_sha` and a checked two-parent integration head (Staging first, Main second); no force pushes or direct-Main-to-diverged-Staging merge bypasses. An exact batch reuses or creates one open Requirement with a stable source marker, and the integration PR links that Issue with the canonical `Refs #N` association.

The main-owned E2E planner derives New/Regression browser `.spec.ts` IDs from the **actual first-parent commit history and the integration tree**, not merely the final net diff. A browser spec touched and restored still remains a regression obligation. Absent or malformed Issues, stale refs, missing IDs, unknown risks and untrusted result receipts stay fail-closed. The general path-impact classifier does not grant an Issue E2E waiver: the current Issue Audit plus an exact head/declaration-digest owner approval is required for unknown or mixed scope; only positively tooling-only **zero-ID** batches can receive a separate authenticated main-owned Audit attestation. The model can propose and review, but cannot independently create E2E/Acceptance Pass evidence.

Owner `/approve-staging-convergence ...` comments and authenticated bot Audit receipts are **wake-up events**, not merger credentials. The controller re-reads live refs, the approved Issue, required exact-head CI/E2E/Case workflows and GitHub clean protected mergeability before using the `merge` method and expected head SHA. An actual merge-tree conflict leaves a visible blocked PR; read-only `Agent / Staging Convergence Review` uses live remote refs (not the potentially stale GitHub PR `base.sha` snapshot) and publishes only a nonauthoritative repair proposal. A separate trusted code repair and real checks are necessary.

**Observed integration:** [Issue #2984](https://github.com/BestNathan/nession/issues/2984) linked [PR #2985](https://github.com/BestNathan/nession/pull/2985), whose exact `91af0907d508224d55e469adfa6442f440b70432` head had successful Quality, Case Smoke, Pages and E2E workflows. After exact owner approval, an **owner-initiated** protected merge commit `d4025428dcb79cfd273a16a66ff828cd2288eb54` reached staging; [Staging Artifacts run #42485547869](https://github.com/BestNathan/nession/actions/runs/42485547869) completed its GitOps deployment. This is real protected-merge/deployment evidence **but is not a claim that the controller itself initiated that merge**. A later, divergent source pair correctly remained blocked on conflict (PR #2998); owner approval for #2984 cannot be reused there.

**Artifact publication is not deployment proof (#4798).** Staging's registered identity contract requires `server`, `agent`, `ui` and the separately deployed `mcp` workload from the core and MCP overlays at one pinned `origin/gitops` revision. `Deploy / Identity` emits version 2 receipts binding the trusted `Release / Staging Artifacts` run/attempt/path and `nession-build-provenance` artifact digest, both overlay paths, and every role's Deployment UID/generation/readiness and immutable Pod `imageID` digest; version 1 three-role records remain historical evidence only. `Release / Staging Convergence` requires the newest authenticated four-role receipt for the exact candidate SHA and current effective GitOps target. A successful GHCR run, a GitOps write, a legacy three-role record or the workflow `head_sha` never substitutes. Newer failed/cancelled/in-progress observations supersede an older success; a changed target or receipt invalidates a stale required status. The controller wakes on Identity/Ingest completion as a hint only, with the two-hour schedule and main pushes as delivery backstops; a 24-hour freshness bound requires a new read-only observation, not an image rebuild or Full rerun. Its read-only identity readback records the candidate SHA, current GitOps revision, authenticated Identity run/attempt, receipt execution id, role digests and decision without publishing a status or authorizing a merge.

## SHA-addressed snapshots and deployment (#5027)

Phase 1 authorizes protected-main delivery to build an explicitly selected
repository commit. The full source SHA identifies the build input. The
protected workflow SHA, Run and Attempt authenticate the policy and its
publication. A standard build profile and a build-config digest identify
the reusable four-role, two-platform artifact. The publisher authenticates
the manifest by artifact ID and archive digest and verifies registry
readback. GHCR is the sole GitOps deployment registry. `Deploy / Staging
ACR` replicates authenticated snapshots and legacy Staging releases, and
`Release / Production` has an independent replication job for versioned
releases. The replication workflows verify `linux/amd64` and `linux/arm64`
for Server, Agent, UI and MCP. Their registry digests and provenance are
independent of GitOps, deployment identity and release promotion. See the
[registry decision](https://github.com/BestNathan/nession/issues/4032).

The owner retired the manual native `hs-mac` ACR benchmark. Its runs and
acceptance records document the historical benchmark. See the
[retired bug](https://github.com/BestNathan/nession/issues/3899) and
[benchmark requirement](https://github.com/BestNathan/nession/issues/3847).

Build jobs run source hooks in isolated containers. Publication and GitOps
jobs consume validated data on separate trusted runners. The existing GitOps
writer accepts the registered environment, authenticated manifest and a
reviewed GitOps revision. It pins each lane's required roles by digest.
Deploy / Identity then binds the intended GitOps revision and ready workload
digests to the exact source SHA in the existing Acceptance Store.

Before the Phase 3 cutover the existing staging branch retained its delivery
path during migration; after the #5029 cutover ordinary product delivery is
main-only and staging is a shared deployment lane, not an integration trunk.
Production continues through versioned, qualified main releases. Phase 2
owns environment allocation and isolation. Phase 3 owns trunk cutover and
global deployment-evidence admission; its #5029 cutover is now active (see below).

The [implementation contract](https://github.com/BestNathan/nession/blob/cacd0dad1a72a8cdc414116ddbe2be9d7915ea50/docs/architecture/deployment-identity.md) and
[approved requirement](https://github.com/BestNathan/nession/issues/5027) establish the design.
Trusted publication and sequential reuse require the exact main dispatch
receipts. The owner-enabled staging-01 route uses the registered shared-RWX
overlay in `nession`, with separate workload names, selectors, credentials
and scoped subpaths on a pre-existing claim. The protected writer compares
the reviewed revision and emits the committed revision. The observer binds
that revision to the authenticated image indexes and the Ready workloads.
The deployed Case consumes the durable binding for the original source SHA.

[Shared-RWX routing](https://github.com/BestNathan/nession/pull/5141) ·
[Snapshot deployment 47989159223/1](https://github.com/BestNathan/nession/actions/runs/47989159223/attempts/1) ·
[Deployment Identity 47990544114/1](https://github.com/BestNathan/nession/actions/runs/47990544114/attempts/1) ·
[Legacy provenance compatibility](https://github.com/BestNathan/nession/pull/5123)

## Production OCI version family and standalone MCP (#4603)

The official production release publishes one workspace SemVer across the `server`, `agent`, `ui` and standalone `mcp` OCI image roles. `.github/workflows/release-production.yml` waits for both architectures of each role and its `merge` stage publishes the multi-architecture indexes; `scripts/gitops-commit.sh` verifies GHCR index readability and both `amd64`/`arm64` before changing desired state. Server/Agent/UI use the core Kustomization and MCP remains a **separate Argo CD Application and overlay**. Staging (source SHA) and production (released SemVer) advance both overlays through one GitOps commit. Neither a GitHub Release nor that commit by itself proves running Pod state.

The production-only `repair-production` path corrects a previously published core/MCP version mismatch without rebuilding or overwriting images. It requires the protected `production` Environment, an existing non-draft/non-prerelease Release, all four GHCR multi-arch indexes and an exact current core-version match. The GitOps push is fast-forward only: a concurrent desired-state change forces reread instead of a stale repair. Production Secret rotation checks that the standalone MCP image has a released SemVer matching the three core roles; inbound token, backend credential, service, TLS and Ingress retain separate ownership. Other environments do not implicitly gain the fourth workload.

**Observed 2026-11-26:** [PR #4604](https://github.com/BestNathan/nession/pull/4604) merged at `2b33981fbd31a5ee452ba62a3b6be3838228bd0f`, and protected [Release / Production run #45838194367](https://github.com/BestNathan/nession/actions/runs/45838194367) passed its `repair-production` job. The resulting [GitOps commit `3b1b17a`](https://github.com/BestNathan/nession/commit/3b1b17a6f38e1e45fef3fca12a3bfb5e9b6262e4) changed **only** MCP `mcp-924b161` → `mcp-1.0.1`, aligning the production desired-state image family. Argo CD actual sync, Pod UID/image digest, rollout readiness and authenticated MCP runtime behavior were **not observed** in this record; these require a separate authenticated deployed readback, not an inferred Pass.

## Issue-owned development environments (#5028)

The Phase 2 contract gives an open Issue a bounded compute slot and exclusive
use of its storage directories. The existing GitOps writer serializes allocation and applies
deployment or release only for the current allocation identity. Phase 2 reuses
Phase 1's full-SHA snapshot and Deployment Identity. Trusted observations
remain available after release and apply to the exact current PR source SHA.
Feature acceptance remains separate. Phase 3 owns global admission activation.

The approved topology places the slot in the namespace of a pre-existing
Bound RWX claim. Each workload mounts only its registered slot subpaths.
Unique selectors, credentials, service identities, routes and network policies
isolate workloads sharing that namespace. Release stops the owned workloads,
revokes their access and resets only their registered directories after proof
is retained. The shared claim and other environments' data stay in service.

The [owner-approved storage contract](https://github.com/BestNathan/nession/blob/76b202d4acec9c1241259fa721825c600fc38365/docs/architecture/development-environment-storage.md) records the
architecture. The [staging-01 bootstrap receipt](https://github.com/BestNathan/nession/issues/5028#issuecomment-7506221585)
records the exact claim, separate mounts, scoped credentials and observed
baseline readiness at GitOps revision `16b3fe4ea5bc0f53a334df8aa9c0987fd8ba8964`.
The baseline establishes the slot for the exclusive Phase 1 handoff.
[The dormant two-slot registry](https://github.com/BestNathan/nession/pull/5174)
matches the verified staging-01 and staging-02 shared claim mounts. Both slots
had zero product replicas and empty endpoints at registration. The staging-02
bootstrap Job verified two empty read-only leaf mounts, and the platform confirmed
the same backing inodes. The restricted CI observer can read the single registered
PV by name. The platform operator supplies fresh, exhaustive consumer and network
readback for the controlled release window while continuous exclusivity is
unavailable. Missing or stale proof leaves the slot in releasing. Deployment and
release acceptance each require independently retained runtime evidence.

[Platform proof and scope](https://github.com/BestNathan/nession/issues/5028#issuecomment-7515301750) ·
[Bounded release decision](https://github.com/BestNathan/nession/issues/5028#issuecomment-7514892390)

The lifecycle evidence for [#5342](https://github.com/BestNathan/nession/issues/5342)
distinguishes active release proof from reclaimable terminal executions.
Reclamation requires the archived release identity, Argo readback and an exact
Kubernetes deletion precondition. The restricted CI observer stays read-only.
The historical readback accounted for 19 terminal Jobs and 18 owned Pods while
preserving both active allocations and shared storage identities. GitOps keeps
the storage recovery and OCI benchmark templates available for bounded on-demand
runs. A fresh isolated release needs its own runtime and slot reuse evidence.

[Native historical readback](https://github.com/BestNathan/nession/issues/5342#issuecomment-7722851288) ·
[GitOps benchmark retirement](https://github.com/BestNathan/nession/pull/5344)

## Single-trunk cutover and Issue-driven delivery (#5029)

The Phase 3 single-trunk cutover is active. The executed cutover PR #5326
(`90d7caa518df332b751359e95c2b79a7519af6fe` head, squash-merged as
`d843a903017e2c04d3f8f1ca58bbab3e5c21eaed` on 2026-12-14T15:06:41Z) retired
the Quality policy registry from live CI and restored `main`'s original three
required checks: `rust-check`, `web-check` and
`nession/convergence-qualification` (strict, admins enforced, zero required
reviews). Ordinary product changes target protected `main`, pass exact-head
checks, and squash-merge once. The former owner-comment/per-digest cutover
gates are superseded by GitHub-native protection and ordinary reviewed PRs;
[the cutover inventory](https://github.com/BestNathan/nession/blob/803f707e0c3365852547f3743767ab9556a87037/docs/engineering/single-trunk-cutover.md)
and [canary runbook](https://github.com/BestNathan/nession/blob/803f707e0c3365852547f3743767ab9556a87037/docs/engineering/single-trunk-canary-issue.md)
are the operational owners. Legacy `Release / Staging Convergence` creates no
staging-sync or promotion PRs anymore and remains read-only compatibility
while still publishing `nession/convergence-qualification` on ordinary PRs.
The December 16 #5383 policy makes ordinary integration depend on protected
build and Quality checks, with SC/E2E proof for Issue closure. Deploy only for
an applicable deployed criterion or separate authorization. The earlier
cutover canary below keeps its original contract and evidence.

Shared staging is a deployment lane for exact main snapshots (`Deploy / Manual`
plus `Deploy / Identity`); Issue environments allocate and release through the
fenced `Deploy / Issue Environment` writer.

The controlled disposable canary (#5317) exercised that path end to end. PR
#5319 failed required `rust-check` on earlier HEAD
`000d2f76ef438f4d771ebbc522f6561069695c96` and was repaired on the same PR to
head `c10dff807e49196eb0541946ef1ae498cce4b74e`, squash-merged as
`8e55ec2d2f4ba7392fc6bbce26f57b7a39cb3ff8`. Post-merge SC-02 Case `Fail` at
that merge was continued by main-based PR #5341
(`b5ce5ba0b5099dc07dcf88c38238e7fb18ac90be` merged as
`429f38ccb2bfbe3d56befcadadbebc8d5d15a1d2`), which passed the post-merge
Case. Issue #5317 closed as completed at `2026-12-15T07:06:06Z`; the
`Acceptance / Orchestrator` close-guard Run `49484972829`/attempt 1 succeeded
without reopening it. The same Issue's `staging-01` allocation
`d33cb977-a4c7-477f-bea9-40f4bd9800b2` released through trusted `release-proof`
Run `49482150073`/attempt 1, with release revision
`1a33706921abb94458f70fe1e9776ebb69859eaa` and observed GitOps revision
`b1249c6602dc7e9266ab1ee496ef0638e9f78985`. The archive at `acceptance-results`
commit `8dc974928b91f4f1335d4b18013ba0570570a3c9`
(`environments/issue-environment-releases/d33cb977-a4c7-477f-bea9-40f4bd9800b2.json`)
records all four release flags, three retained deployments, cleanup Run
`49481391563`/attempt 1 and credential Job UID
`3a0b9c82-210b-4524-928c-c7ae0fe89b1a`.

Durable exact-head PR Quality association recovery (#5311) is implemented by
PR #5318 (head `174539f37a096664b3bf19fb0a8ab99c0d3b8c7a`, squash-merged as
`9c59d8651565ef124b15c1b01c62dc7e584bc668` on 2026-12-15T06:57:17Z). The
canonical reader
`scripts/evidence/quality-attempt.mjs` derives a closed merged PR from
GitHub's immutable commit-to-PR association plus the sealed
`quality-impact-<run>-<attempt>` plan base, then accepts only exact protected
merge lineage: historical two-parent `[base, head]`, or post-cutover
single-parent squash `[base]` whose merge tree equals the reviewed head tree.
Every other parent or tree mismatch fails closed, and reviewed historical rows
keep precedence as the fallback. Deterministic fixtures plus the five related
Gates pass; read-only production reconstruction returns `pass` for #5319 heads
`79efeec9b6488b99708347bcb8f140977ba54aec` and
`c10dff807e49196eb0541946ef1ae498cce4b74e`, and qualifies #5317's source with
successor `c10dff80...`. The shared staging SC-03 witness remains source
`ee91955f9cd424471edcef8f1c0e03bc90e800b6` (Identity Run `49476925573`,
deployed Case Run `49477210655`).

### Two-tier Store Governance Audit trust boundary (#5449)

GitHub REST `GET /repos/{owner}/{repo}/rulesets/{id}` and GraphQL `bypassActors` omit `bypass_actors` unless the caller holds repository `Administration: write` (neither read-only `GITHUB_TOKEN` nor `Administration: read` returns `bypass_actors`). Rather than provisioning a high-privilege GitHub App or long-lived administration Secret for routine CI, PR #5518 (merged to `main` at `cea63ee8509f43336f8a1d7b9a207e4d592ff7ca`) separates Run Store governance into two explicit trust tiers:

- **Tier 1 — Daily automated routine audit (`Store / Governance Audit`, read-only `GITHUB_TOKEN`)**:
  - Runs with `permissions: contents: read, actions: read` only (zero extra Apps, zero long-lived Secrets, no privileged Environment).
  - Verifies 4-store orphan Git ancestry (`acceptance-results`, `task-results`, `metrics`, `agent-store`) and all observable Ruleset invariants via `observable_configuration_verified` in `scripts/run-store-policy.mjs`: active exact-ref repository branch Ruleset (`exclude: []`), all five required rules (`creation`, `update`, `deletion`, `non_fast_forward`, `required_linear_history`), and GraphQL `updateAllowsFetchAndMerge: false`.
  - Fails closed (exit `1`) on any Git ancestry anomaly, disabled/missing/widened Ruleset, missing rule, unreadable or `true` `updateAllowsFetchAndMerge`, or readable wrong/empty `bypass_actors`.
  - When all observable checks pass and **only** `bypass_actors` is omitted by GitHub, exits `0` (`ROUTINE_PASS_POLICY_PENDING`) while keeping `protected_by_server_ruleset: false` and emitting `RUN_STORE_POLICY_OBSERVABILITY_V1` (`verdict: unobservable_by_this_credential`, `maximum_supported_result: Pending`). Both `scripts/run-store-policy-observability-receipt.mjs` and `scripts/acceptance-ci-evidence.mjs` attest this receipt on either `failure` or `success` runs strictly as `protection_established: false`, `maximum_supported_result: Pending` (never `Pass`). Verified live on Run `50346205629`/attempt 1 (`cea63ee8509f43336f8a1d7b9a207e4d592ff7ca`).
- **Tier 2 — On-demand Owner privileged `bypass_actors` audit**:
  - Executed only on initialization, Ruleset change, or manual governance review via the Owner's existing authenticated `gh` admin session (`node scripts/run-store-governance-live.mjs owner-bypass-audit <ABS_OUTPUT>`, strictly read-only `GET`/GraphQL; never mutates Rulesets).
  - Fails closed if any governed Store ref is unobservable or fails exact `RUN_STORE_WRITER_APP_ID` Integration bypass matching, and emits a SHA-256-digested `ruleset_snapshot` with explicit invalidation conditions (any drift in Ruleset `id`/`updated_at`/`snapshot_sha256`, `RUN_STORE_WRITER_APP_ID`, `POLICY_REFS`, or `scripts/run-store-policy.mjs`). Verified live by `BestNathan` at `cea63ee8509f43336f8a1d7b9a207e4d592ff7ca` (`2026-12-18T17:11:07.352Z`, Ruleset `25248129`, `updated_at: 2026-11-03T10:35:33.919+08:00`, App `5326063`, `snapshot_sha256: e63363bff89782f8acdd7555c40adac9a1d3cf32e19a21061c3a84c271551d19`).

## Related knowledge

- [Nession native Toolchain OCI release to GHCR](nession-native-toolchain-oci-release-to-ghcr.md) — version-pinned Shell Recipe directory packaging with native EROFS OCI GHCR publication and independent readback.
- [Nession CI, E2E and acceptance qualification timing](nession-ci-e2e-and-acceptance-qualification-timing.md) — which proofs apply at PR, staging, main and deployed boundaries.
- [Nession public Pages source publication and orphan-branch signals](nession-public-pages-source-publication-and-orphan-branch-signals.md) — a concrete safe cross-branch event bridge.
- [Nession instruction architecture and knowledge ownership](../engineering/nession-instruction-architecture-and-knowledge-ownership.md) — executable owners outrank the derived wiki.
- [Nession site registry and split-DNS exposure contract](../engineering/nession-site-registry-and-split-dns-exposure-contract.md) — the Delivery-domain `Deploy / Configure Site` reconciliation: private-by-default registry, receipt-bound DNS mutations and credential-scoped jobs.
- [E2E failure intake and deduplicated Bug orchestration](e2e-failure-intake-and-deduplicated-bug-orchestration.md) — durable per-fingerprint claims, complete-inventory absence proof and trusted-main-only manual recovery before the publisher writes one canonical Bug.
- [AWS EventBridge Scheduler orphan branch and dispatch contract](aws-eventbridge-scheduler-orphan-branch-and-dispatch-contract.md) — permanent parentless `scheduler` orphan branch and shared Lambda dispatcher replacing all native GitHub Actions `schedule:` triggers on `main` (#5378).

## Limits / when to revisit

This summarizes canonical workflow ownership as of source SHA 5eaaf2cf07d5, the #2953 source-bound convergence implementation through cb81cd3469b9 and the #4482 V2 lifecycle/reconcile implementation at 8783ecf6ab and the #4528 exact-head CI/retry/worker-input slice at e5e41991d90c54a4cb4f0a37fbab9b6ff412d861. New main/staging conflicts, approvals or deployment outcomes require their own exact-SHA evidence; the #4482 SC-06 canary remains unexecuted until separately authorized. Validate live workflows, protected refs, Gates and Issue authority when the implementation changes; this article is not a second workflow policy engine.
