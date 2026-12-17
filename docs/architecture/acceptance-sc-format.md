# SC Acceptance format — canonical authoring v2

An SC has exactly one **observable criterion**, one **proof plan**, and one **trusted result projection**. Avoid treating historical `Stage` as a separate human-authored policy dimension. The executable source is `scripts/acceptance-plan.mjs` and its consumers (`issue-contract`, `requirement-acceptance`, `acceptance-executor`); this document is the authoring contract.

## Author once, project later

1. `Success Criteria`: stable `SC-xx` checklist plus observable outcome. Only the trusted projector checks it upon authenticated `Pass` or justified `N/A`.
2. `Acceptance Plan`: the per-SC **source of truth** for `when`, target selector and `method`. New Requirements should always include it and cover every SC.
3. `Acceptance Report`: the result/evidence projection **without a duplicate Stage field**. It must have a row for every SC; the trusted evaluator writes actual results.

Example:

````markdown
### Success Criteria

- [ ] SC-01 An untrusted PR cannot modify a trusted Acceptance result
- [ ] SC-02 Reconnecting to a running terminal retains ordered output

## Acceptance Plan

```yaml
acceptance:
  SC-01:
    when: pr
    method: agent
  SC-02:
    when: pr
    method: case
```

## Acceptance Report

| Criterion | Result | Evidence |
|---|---|---|
| SC-01 | Pending | Awaiting exact PR SHA static/security evidence |
| SC-02 | Pending | Awaiting exact PR SHA source-aligned Case |
````

## Optional read-only Acceptance Sources (#3068)

Only an SC with an explicit `method: agent` Acceptance Plan entry may
declare additional evidence files from an allowlisted orphan branch. The
independent `## Acceptance Sources` section is an evidence **input**, not
a new stage, method or verdict:

```yaml
acceptance_sources:
  SC-07:
    - branch: prototype
      sha: c6a1b0fe5695712603b1fd36ed83b0ce5652d840
      files:
        - project-session-3025/index.html
```

The authoritative parser and limits are in `scripts/acceptance-sources.mjs`.
The trusted workflow resolves the pinned commit against the approved orphan
branch, validates explicit regular UTF-8 files and writes
`.nession-acceptance-sources/manifest.json` within a reserved read-only
workspace view. Each entry binds SC, branch, exact commit, path, byte length
and SHA-256. A model citing an orphan source for a Pass must supply a
`source` evidence item with the exact
`branch@commit:path#sha256=content_hash` string from that manifest. The
trusted normalizer validates it. Changes to declarations invalidate the
Acceptance contract digest and stale prior verdicts; Issues without a
declaration preserve their historical digest.

This is **source proof only**: staged HTML does not prove published Pages
HTML, GitOps desired state does not prove actual reconciliation and a
Knowledge article does not prove public readback. Runtime and publication
claims still require the appropriate independently authenticated Case or
existing trusted readback; notably, #3025 SC-06 remains Case-based.
The read-only model does not gain Bash, HTTP, Git credentials or Issue write.
`task-results`, `acceptance-results` and `metrics` stay with existing
source-authenticated Store/Case consumers rather than generic staging.

## Exact dimensions

| Field | Values | Interpretation |
|---|---|---|
| `when` | `pr`, `merged`, `deployed` | PR head SHA, merged SHA, or authenticated deployment revision |
| `branch` | `staging`, `main` | Required for merged proof. Use `main` for new plans. `staging` is historical compatibility. |
| `environment` | e.g. `staging` | Required only when `when: deployed`; main SHA alone is insufficient |
| `method` | `agent`, `case` | Read-only source/CI analysis vs executed source-aligned Case |
| `Result` | `Pending`, `Pass`, `Fail`, `N/A` | Evaluated outcome, not GitHub workflow success/failure |

The runner stage derives from the Plan: `pr → pr`, `merged/main → post-merge`,
and `deployed/environment → post-merge` for Report compatibility. Historical
`merged/staging → staging` and `pre-merge → pr` retain their original provenance.
A PR SC can use either method. Case Smoke and trusted Case Ingest project
eligible PR Case results. An original PR-head proof may finish after merge
using authenticated evidence for that original head, subject to the current
SC contract. Later main evidence requires its own declared boundary.

## Integration, closure and release

Protected integration is governed by [nession-cicd](../../.claude/skills/nession-cicd/SKILL.md).
The `when` selector describes proof context. Issue closure requires all
declared SCs and E2E obligations and trusted merged implementation/Quality
provenance. The deterministic validator and lifecycle reconciler own the
closure decision. [Historical release milestones](../engineering/staging-convergence-history.md)
have separate consumers and evidence.

### Event-driven Issue close and explicit recovery

Once **all declared SCs** have accepted evidence and checked projection, an associated implementation PR
has merged to `main` (or a historically eligible `staging` target), and no explicit blocker/manual-reopen hold
remains, `scripts/issue-lifecycle-reconcile.mjs` may close the Issue. This
reconciliation is invoked from trusted Agent Acceptance and Case Ingest
projection paths as well as PR merge events; it is not a new SC evaluator.
The existing Issue-close guard reopens invalid external closures; automated
reconciliation must reject incomplete SCs *before* writing Closed, because
`GITHUB_TOKEN` events may not re-trigger the guard. A closed PR or a GitHub
`Fixes #N` keyword is never an Acceptance Pass. The merged-SHA Acceptance
planner uses its exact merged-commit PR association and preserves a briefly
Closed Issue **only if the canonical close verdict is incomplete**, while the
guard restores Open; already-accepted and `not_planned` Issues are not
rescheduled. Stage selectors skip already accepted SCs to avoid repeated
model work. Bug and Requirement use the same decision. Duplicate events are
no-ops.

An exact `/accept` comment on an open native Issue from an authorized GitHub
user is an optional recovery trigger, not part of the normal required path.
It rechecks the fresh Issue and linked PRs; for outstanding Agent-method
criteria it may dispatch the existing stage-specific trusted evaluator against
the authenticated PR head/merge SHA. Case/deployed criteria still need their
independent runner or deployment evidence. The comment does not write SC
results, override unresolved blockers, or authorize a closure without an
associated merge. A human-reopened Issue is not silently re-closed by stale
automatic events; an authorized `/accept` is an explicit re-evaluation request.
## Minimize proof latency without weakening trust

Select the minimum genuine proof for each observable SC. The assertion
determines the necessary system boundary, evidence and approved access.

| Proof context | Choose it when | Evidence |
| --- | --- | --- |
| `when: pr` | The behavior can be observed on the exact PR head | Authenticated source/CI findings for Agent, or a source-aligned executed Case |
| `when: merged, branch: main` | The exact integration SHA, trusted main identity, or an authorized merged-source executor is needed | The specific merged SHA and authenticated run or Case receipt |
| `when: deployed, environment: <lane>` | The assertion depends on the actual deployed service or environment | Registered lane, authenticated source/GitOps/image/workload identity, and an executed assertion against that target |

Choose `agent` for read-only assessment of source and independently
authenticated evidence, and `case` when the criterion requires an executable
source-aligned verifier. A fixture can prove the behavior it exercises. A real
full-stack CI run can prove integrated behavior in its isolated runtime.
Deployed behavior requires an authenticated deployment and an assertion in
that environment. Shared staging is an environment under single-trunk
integration. Production or shared service credentials stay with their trusted
owner. Missing approved capability keeps the criterion Pending with the
specific prerequisite.

For merged and deployed proofs, record the needed boundary, why earlier
evidence is insufficient and the expected observation. Preserve SC IDs,
original Run/Attempt/SHA evidence and failures when amending a plan. A
changed plan changes the contract digest. Existing evidence retains its
original target.

## Risk-based verification tiers and Full E2E

Nession classifies issue verification scope using one label: `verification:scoped` (L1), `verification:integration` (L2), or `verification:full` (L3). Labels are mutually exclusive; legacy unlabelled issues default to L1 until a trusted reassessment. The read-only assessment helper and negative fixtures live in `scripts/verification-tier-policy.mjs`.

| Tier | Mandatory work | When Full Regression becomes a gate |
| --- | --- | --- |
| L1 | Impacted Quality, selected E2E IDs, issue-specific SC evidence | Never automatically |
| L2 | L1 plus named cross-component/route integration Cases | Never automatically |
| L3 | L2, with full-system verification only at an explicit critical milestone | At the milestone on its pinned exact SHA |

Proof **stage** (`when: pr / merged / deployed`) and verification **scope** (L1/L2/L3) are independent. Routine `when: merged` may require selected E2E at the real merged SHA, not a Full E2E run. Major parent requirements may have L3 final acceptance while child PRs close from L1/L2 evidence. Any Full Regression triggered by Audit, scheduled, release or manual operation is a distinct SHA-bound record; an absent unrequested run is not a failure and not a Pass.

Author SCs as observable behaviors rather than repetitive infrastructure checklists. Never add generic post-merge "every suite green" acceptance to a new ordinary Issue. Only a deliberate L3 integration or release criterion may make full-regression evidence a blocking dependency; declare its target, milestone and source, and preserve exact-SHA trust. Do not loosen real failed relevant Cases, compatibility/security guards, or previous SC evidence to make an Issue close.

## Compatibility and security

- Pre-v2 four-column `Criterion | Stage | Result | Evidence` Reports stay readable; when a Plan also exists, any explicit Stage disagreement fails validation.
- Pre-v2 three-column Reports **without** an Acceptance Plan preserve their historic `staging` meaning. Do not retroactively invent a plan/method or overwrite historical acceptance evidence.
- A new three-column Report **with** a Plan inherits its effective stage from that Plan. All validators, Agent/Case selectors, contract digest computation and Issue projector must agree.
- Changing report presentation alone cannot invalidate stable SC contract digest or grant an additional proof method. The digest includes SC text, effective stage and explicit Plan, not the Markdown table layout.
- Case Coverage is required only for `method: case`; `method: agent` must not impersonate a runtime Case. Source Run, SHA, attempt, contract digest and trusted writer remain mandatory.
- Do not automatically rewrite existing Issues or orphan Run Records. Historical evidence and `Stage` syntax must remain immutable/readable; migration is opt-in by authorship.

## Validation and ownership

Use `node scripts/acceptance-plan.mjs self-test`, `node scripts/issue-contract.mjs self-test`, `node scripts/requirement-acceptance.mjs self-test`, and `node scripts/acceptance-executor.mjs self-test` or the owning Gates. New negative fixtures must cover invalid method/target, Stage mismatch, stale/forged results and missing Case. `nession-writing-requirements` owns authoring instructions; `nession-acceptance` owns execution/projection; `nession-gates` owns blocking verification.
