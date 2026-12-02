---
name: nession-acceptance
description: Use when executing, reviewing, or integrating stage-specific Acceptance for a Nession Requirement and updating criterion evidence.
---

# Nession Acceptance

Acceptance is the executable phase that proves Requirement Success Criteria. It does not replace the deterministic Requirement Acceptance Gate.

Issue structure belongs to `nession-writing-requirements`; Gate semantics belong to `nession-gates`; Agent execution telemetry belongs to `nession-agent-workflow-metrics`.

For workflow taxonomy and the **implemented** `when × target × method` Agent/Case selection, load `nession-workflows` and its acceptance-orchestration reference. The optional `## Acceptance Plan` is validated and used by the active merged-SHA planner, while new three-column Acceptance Reports derive their compatibility stage from the Plan; historical four-column Reports retain explicit Stage. `when: deployed` is executable as an **explicit deployed run**: `Acceptance / Cases` with `stage=deployed` and `environment` selects an authenticated deployment record from `acceptance-results` (source SHA, GitOps revision, image digests, workload identity) and evaluates only criteria bound to that environment. It is never inferred from a main merge and is not yet automatically scheduled; production environment access and remote execution remain owned by #1616.

## Select a feasible proof method

Before executing or reviewing each SC, identify its primary proof scenario in the [eight-scenario catalog](references/scenario-catalog.md) and load the matching [SC verification playbook](references/verification-playbook.md) section. The catalog covers static/deterministic, Chromium Web/App, Terminal/protocol/native runtime, provider/Store, CI/GitHub governance, performance/compatibility, deployed/remote, and docs/Knowledge/prototype delivery. OS kernel enforcement and GitHub Ruleset/App authorization use their specialized playbooks. Map **scenario → observed assertion → tool/runner → source-aligned `case` or authenticated `agent` evidence → earliest safe stage**; scenarios are not extra YAML `method` values. Treat local Agent checks as preflight, not substitutes for CI-only full-stack, actual staging/deployed or kernel/GitHub server-side proof.

**Coverage/feasibility review:** If a new or materially changed criterion cannot be mapped to a scenario with an objective, feasible proof, **stop and ask the product owner** before inventing a method, relaxing the criterion or changing its Plan. For a pre-existing Issue, preserve the exact SC/Plan/Report and historical evidence; keep an unavailable formal proof `Pending` with named prerequisites, request an owner decision for any contract migration, and never project an unexecuted assertion as Pass. Do not stop unrelated independently provable SCs.

## Lifecycle

```text
Requirement Success Criteria
  -> implementation
  -> stage-specific Acceptance
  -> evidence/update
  -> deterministic requirement-acceptance Gate
  -> merge/final closure
```

## Run the correct stage

Read the Requirement's current `Success Criteria` and `Acceptance Report`.

For issues with an explicit `## Acceptance Plan`, the trusted executor also selects by `method`: the read-only Agent evaluates only `agent` SCs; Case Coverage and the Case runner evaluate only `case` SCs. New `when: pr` criteria select their declared proof method: `method: agent` uses independently attested read-only CI/Agent evidence; `method: case` uses source-aligned PR Smoke and trusted main Case ingestion to project its own SC verdict only after immutable exact-head Run/Attempt, Case/CI, PR association, source tree and contract verification. No method substitutes for the other. `when: deployed` does not execute as part of an ordinary main push: it runs only through an explicit deployed Case run that presents an authenticated deployment record for its environment. New three-column Reports inherit stage from the Plan; any explicit Stage in a historical four-column Report must agree with the Plan. Issues without a plan retain historic behavior.

Evaluate only criteria whose declared stage matches the environment/boundary being accepted:

- `pr` (exact PR head SHA)
- `staging`
- `post-merge`

Lifecycle ordering (**Development Complete → Main Promoted → Regression Qualified → Released**) and the rule that ordinary Issue completion never waits for Main Full Regression are canonical in [acceptance-sc-format.md](../../../docs/architecture/acceptance-sc-format.md); the executable policy is `scripts/acceptance-lifecycle.mjs` (Gate `acceptance-lifecycle-selftest`).

Do not mark a criterion Pass because implementation exists; execute/observe the criterion's actual proof.

**Boundary review before accepting an SC:** PR-head deterministic evidence is the
default; choose merged staging for real integrated provider/Store/Run recovery
once an isolated trusted staging runner can produce exact-SHA receipts; reserve
merged main for a truly main-specific identity/dispatch/handoff property, and
deployed for a verified rollout. The current main-only Developer workflow
does not justify moving staging-correctness SCs to main. If the safe staging
provider lane is not available, keep the SC Pending and document the blocked
trusted-runner prerequisite instead of accepting an unrelated main Canary.
A read-only `method: agent` verdict cannot substitute for an unexecuted
source-aligned `method: case` runtime proof. Never give untrusted staging/PR
code privileged GitHub, model, or Store write credentials.

## Execute through the trusted workflow

Model-backed **Agent / SC Acceptance** evaluation is routed through `.github/workflows/agent-sc-acceptance.yml`. Source-aligned Issue/SC **Acceptance / Cases** use `.github/workflows/acceptance-cases.yml` and the single canonical `./e2e/run acceptance --issue N --sc SC-NN --sha SHA --stage STAGE --profile full-stack-local --issue-json CONTRACT --output RECORD` interface. Regression tests use `./e2e/run test`, observational reproduction uses `./e2e/run scenario`/`compare`; CI alone may execute live stack paths. The underlying `e2e/acceptance/evaluator/run-case.mjs` is internal to the CLI and does not receive Issue-write credentials.

Manual execution uses **Actions -> Agent / SC Acceptance -> Run workflow** (`workflow_dispatch`) with:

- `issue_number`;
- explicit `stage` (`pr`, `staging`, or `post-merge`);
- exact `target_ref`;
- optional `deployment`;
- optional deterministic result or model provider.

CI/CD callers invoke the same workflow through `workflow_call`. Never infer Acceptance stage from a branch name.

### Trust boundary

The workflow intentionally separates **verification** from **Issue mutation**:

- the Acceptance harness/updater is checked out from trusted `main`;
- target code is a separate read-only verification workspace;
- the Acceptance Agent/execute job has read-only repository/Issue authority and must never edit the Issue, PR, repository, Success Criteria, IDs, wording, or stages;
- when deterministic evidence is already available, supply it and skip the model;
- the structured Acceptance Result is normalized/frozen before mutation;
- **only the deterministic updater job has `issues: write`** and may project the frozen result into the Acceptance Report/check boxes.

A Requirement-level `Pass` / `Pending` / `Fail` / `N/A` is acceptance data; it must not be conflated with workflow infrastructure success/failure.

### Read-only orphan source evidence (#3068)

A `method: agent` SC can explicitly declare pinned text files under
`## Acceptance Sources`, outside the `Acceptance Plan` YAML. Follow the
single parser/policy owner `scripts/acceptance-sources.mjs` and
[Acceptance SC format](../../../docs/architecture/acceptance-sc-format.md).
The trusted main-owned workflow materializes only selected SC declarations
into a manifest-bound read-only view. The model must cite an exact
`source` entry for a source-backed Pass; staged HTML/Knowledge/GitOps
files never substitute for live publication, deployment, or runtime Cases.
No model-side Git/Bash/network/Issue write access is added.

## Evidence

Generic PR exact-head Quality aggregate and available Web/Rust/Tooling/Triad observations are collected automatically by the trusted-main Unified Evidence Infrastructure (`scripts/evidence/`, documented in [unified-evidence-infrastructure.md](../../../docs/architecture/unified-evidence-infrastructure.md)) without requiring special Issue prose or SC mapping. Collection is source/type oriented: an Issue number may scope a query and select an immutable historical data binding, never a collector implementation. The Workflow has no per-Issue evidence collector or `ci_evidence_file` route; old positional paths are accepted-and-ignored. New collection must be a generic provider or a data-only binding, and `./gates/run evidence-architecture` enforces that boundary. Evidence items are read-only facts (`establishes_sc_verdict: false`), never automatic verdicts; visibility of a skipped path-scoped Gate never creates an execution obligation for unrelated source-only SCs.

Evidence must be concrete enough for another reviewer/validator to understand what was proven.

Prefer:

- exact Gate/test result;
- observed UI/runtime behavior;
- deployed revision + runtime observation;
- linked artifact/log/screenshot when relevant.

Avoid “looks good”, “implemented”, or a commit hash with no behavioral proof.

## Results

- `Pass` — criterion proven.
- `Fail` — criterion disproven; record the failure and repair direction.
- `Pending` — proof is not available at this stage yet.
- `N/A` — criterion legitimately does not apply, with justification.

Do not use Pending/N/A to bypass a reachable required proof.

## Contract boundaries

- The Requirement Skill owns criterion wording and report structure.
- Acceptance owns executing/interpreting stage evidence.
- `scripts/requirement-acceptance.mjs` owns deterministic merge/closure eligibility.
- Workflows route the validator; they do not duplicate its rules.

## Verification

When acceptance tooling changes, run its self-tests and Gate suite. Any model-backed Acceptance invocation must also emit the canonical Agent Workflow Telemetry artifact; deterministic/no-criteria Acceptance does not invent an Agent run.

When a criterion depends on deployment/runtime state, prove the exact revision/environment requested rather than an adjacent successful run.


## Source-aligned Acceptance Cases

Use a source-aligned Case when one Success Criterion needs executable evidence tied to an exact product SHA. Choose its proof scene from the [scenario catalog](references/scenario-catalog.md) before selecting a Browser/Protocol/Runtime verifier; native OS and real GitHub-security behaviors require independently authorized execution/attestation, not implicit privileges in the generic Case. The canonical shape is `e2e/acceptance/cases/<issue>/<SC>/`: **one Case per Issue/SC**, one independently reported result, optional multiple verifier steps.

Choose the Case stage from the trusted Acceptance contract: the Plan for canonical new Issues or the explicit/legacy Acceptance Report for historical Issues. Use `browser` for UI/browser-observable behavior, `protocol` for wire/WebSocket behavior, and `runtime` for orchestration/process/config/file evidence. All verifier types may share the same `full-stack-local` Runtime Harness; protocol/runtime verification must not launch Playwright unless a browser verifier is declared.

A Case Pass requires concrete evidence from every declared verifier. Skip/absence is Pending. Results pin exact target SHA, Case revision/tree SHA and SC contract digest. Compact immutable records are ingested into the append-only `acceptance-results` orphan branch; large traces/screenshots/logs remain workflow artifacts.

Automatic Case execution maps eligible PR Case Smoke → `pr`, staging push → `staging`, and main push → `post-merge` using their exact source SHA and Requirement association. Historical PR Case Smoke proof may be re-run on the original exact-head GitHub Actions Run as a new authenticated attempt; `Acceptance / Case Ingest` automatically ingests the completed source via trusted `workflow_run`. The privileged writer never exposes `workflow_dispatch` or direct Issue-write shortcuts. Manual merged-stage Case execution continues to select Issue, SC, exact 40-character SHA, stage and runtime profile.

Security boundary: target Case code is read-only (`contents: read`, `issues: read`). It must never mutate an Issue, push result branches, or receive production secrets. Only trusted `main` ingestion/updater code may write `acceptance-results` and project an eligible result into the Issue, after current-SHA, association and contract-digest checks.

For the full creation, stage selection, verifier choice, evidence quality, archive/promotion and future remote-profile rules, read `docs/architecture/acceptance-cases.md`.

For explicit `when: merged` + `method: agent` SCs, `Acceptance / Orchestrator` selects only eligible Issue/SCs on the exact staging/main push SHA using `scripts/select-merged-agents.mjs`. The reusable Agent evaluator is pinned to trusted main, even when the source event is a staging merge. Legacy Issues without an `Acceptance Plan` are excluded from automatic merged-Agent invocations. This does not implement or imply deployed-production verification: a deployed criterion is proven only by its explicit deployed run with an authenticated deployment record for that environment.
