# Quality policy governance: automatic protected maintenance

Status: Proposed — owner decision recorded on #5029 (2026-12-09).

## Decision

Nession is a single-owner, multi-Coding-Agent MVP. Routine gate/test/CI
maintenance must not require a per-PR Quality Policy Review artifact, a JSON
request, or a Registry stage/activate authorization. The protected
exact-merge-candidate Quality preflight remains the hard merge verifier. The
Registry remains an append-only audit, health and last-known-good record; it is
not a merge authority. Trust roots stay separately protected.

## Current path

Every PR that touches a Quality policy file is admitted by
`scripts/ci/quality-workflow-admission.mjs` and routed through the
`pull_request_target` convergence run:

1. `classify` publishes the required `nession/convergence-qualification`
   context as pending and outputs the exact base/source/exercise revisions.
2. `ci-quality-policy-preflight.yml` inspects protected Main and the candidate
   as Git data. It fails on bundle blockers, verifies the protected runner is
   byte-identical for `pull_request_target`, exercises the candidate planner in
   a no-network container, requires the observed plan to match the protected
   reference plan, requires every baseline selected Gate and inline obligation
   to survive, and executes the resulting workload in isolated containers.
3. `prepareStage` in `scripts/ci/quality-registry-automation.mjs` requires an
   owner review unless the diff matches an automatic class
   (`strict-input-expansion`, `isolated-test-addition` or
   `protected-maintenance`). `receipt-order` survives only as a historical
   Registry record classification; #5231 retired the native receipt dependency
   it used to admit. It appends `stage-automatic` to
   `quality-policy-state` only after `protectedStageProof` authenticates the
   same preflight.
4. `finish_quality_preflight` publishes success only when both the preflight
   and the Registry stage succeeded.
5. After the merge, the main-push Quality run lets the registry job append
   `activate-automatic` and health automatically.

Steps 3–4 make a manual owner action (or a narrow file-whitelist class) a
precondition for the required context. A temporary Registry failure also blocks
a qualified merge. Both are counter to the decision.

## Target path

For a PR whose policy diff is limited to the maintenance surface below, the
required context is published from the protected preflight alone. The Registry
stage becomes best-effort audit and cannot block the merge:

```text
protected preflight (inspect + planner + isolated workloads)
        |
        v
finish publishes nession/convergence-qualification from the preflight result
        |
        v
merge (--merge, exact head, strict up-to-date)
        |
        v
main-push Quality success -> registry activate/health audit
```

Trust-root PRs keep the existing owner-review path: they still need an exact
head approval or owner review run before the stage can succeed, and the
required context still depends on that stage.

## Automatic maintenance surface

A new class `protected-maintenance` admits a diff only when all of the
following hold:

- the candidate includes protected Main (merge base is the baseline);
- `compareBundles(baseline, candidate)` reports no blockers (no removed
  declared input, no changed match mode, no policy-manifest break);
- every changed path is one of:
  - `gates/checks/<id>.sh` — modified or added Gate implementation. Deletion
    is review;
  - `gates/suites/<quality-profile>.gates` — additive-only suffix for the
    profiles the protected Quality planner consumes; existing entries and
    order are preserved and added IDs resolve to candidate Gate files. Other
    suite files and any removal remain review;
  - `scripts/ci/*.test.mjs` and `scripts/evidence/*.test.mjs` — modified or
    added policy tests;
  - `scripts/evidence/bindings.mjs` — strict additive data edit: baseline
    array entries are byte-identical and still present in order, inserted
    entries are complete frozen/`issueBinding` blocks, and all non-array text
    is byte-identical.

Gate *declarations* (inputs, match mode, suite membership) are the protected
baseline obligations. The preflight's `verifyPlannerExercise` already requires
every baseline selected Gate ID, baseline group capability and baseline
required inline obligation to survive. The suite and bindings predicates make
loss explicit even when a Gate is not selected by the current exercise diff.

The preflight computes this class from protected Main code and records it as a
job output. `finish_quality_preflight` uses it only to decide whether the
Registry stage result may be ignored; it never lets a failed preflight pass.

## Trust-root surface (review preserved)

Changes to any of these remain `review` and require the existing independent
owner authorization on the exact head:

- `.github/workflows/**` and `.github/actions/**`;
- `gates/run`, `gates/lib/common.sh` (protected runner);
- `scripts/ci/quality-plan*.mjs`, `quality-scope.mjs`, `quality-impact.mjs`,
  `quality-execution.mjs`, `quality-producers.mjs`,
  `quality-policy-eligibility.mjs`, `quality-policy-registry.mjs`,
  `quality-registry-automation.mjs`, `quality-lightweight.sh`;
- `gates/lib/catalog.mjs`, `gates/lib/impact.mjs`;
- `scripts/evidence/quality-*.mjs`, `scripts/evidence/reader.mjs`;
- `scripts/staging-convergence-automerge.mjs`,
  `scripts/ci/quality-workflow-admission.mjs`, registry publisher scripts;
- `scripts/evidence/bindings.mjs` unless the strict additive predicate holds.

Rationale: these files execute on the protected host (or mint the scoped
Registry writer) before the candidate is merged, or they define the verifier
that classifies the candidate. Auto-admitting them would let a candidate alter
its own qualification. Gate bodies and tests run only in the isolated
preflight workloads and in ordinary read-token CI, which the decision accepts
as the automatic maintenance boundary.

## Registry role

- `stage-automatic` remains an append-only audit record for every policy PR,
  including `protected-maintenance`. It is attempted after the preflight in the
  same convergence run.
- For `protected-maintenance`, a failed or skipped stage is not a merge
  failure; the required context is already derived from the preflight.
- When the Registry is healthy, the existing post-merge path appends
  `activate-automatic` and the exact main-push Quality health.
- If the stage could not be written, the policy does not activate immediately.
  The next policy PR that finds the Registry healthy stages against the
  current active policy and activation advances to the newest qualified
  policy. The audit gap is visible in the Registry history; it does not block
  ordinary merges.
- No new Registry operation, ref, or state machine is introduced.

## Cutover

Additive and self-contained:

1. The classifier learns `protected-maintenance`; nothing else changes.
2. `prepareStage` computes it first and stages it without owner review, only
   when the Registry is otherwise healthy (no pending merged policy).
3. The preflight exposes the class; `finish_quality_preflight` ignores the
   stage result only for this class.
4. In-flight PRs keep working: a PR that does not match the surface returns
   `review` exactly as today; a PR that already carries a valid owner locator
   still qualifies through the review path.

This migration itself changes the classifier, the verifier-adjacent preflight
workflow and the convergence router, so it is a one-time trust-root change.
It takes the current owner-review path once; no later routine policy PR needs
that approval. The exact head, preflight run and review request are prepared
together and dispatched by the repository owner, never self-approved.

The exact-additive bindings predicate was validated against the real #5208
candidate shape: a bindings-only candidate built on current protected Main
classifies as `protected-maintenance`, while an altered baseline entry,
removal, reorder or non-array code change classifies as `review`.

Rollback is a single revert of the migration commit. The Registry schema and
history are unchanged, so a revert restores the previous required-context
dependency without data repair.

## Compatibility and concurrency

- The automatic class is bound to the exact PR head and exact protected Main;
  a new head or a Main advance restarts qualification.
- Ordinary automatic policy PRs do not require freezing Main or pausing other
  merges. The required context, strict up-to-date protection and the exact-head
  preflight remain per-PR.
- A policy PR that also touches a trust-root file is `review` for the whole
  diff; mixed maintenance+trust diffs are not auto-admitted.

## Proof plan

Implementation self-tests and hosted evidence must show:

1. Positive: a gate-body/test-only policy PR publishes the required context
   from the protected preflight and merges without an owner review artifact,
   with the stage result absent or failed.
2. Fail closed: a candidate that removes a baseline Gate from a suite, removes
   a declared input, changes a match mode, deletes a Gate, touches a
   trust-root file without owner review, uses a stale head SHA, or presents a
   foreign/forged receipt is rejected by the preflight or the review
   requirement.
3. Isolation: candidate planner and Gate execution remain in no-network,
   credential-free containers; candidate tests never run on the host with
   write credentials.
4. Compatibility: an owner-review policy PR still qualifies; a
   `protected-maintenance` PR whose stage job fails still gets the required
   context; the merged main-push Quality run still appends activation/health.
5. Concurrency: two ordinary policy PRs on different heads do not serialize
   on each other or require a Main freeze; each required context stays bound to
   its own exact head.

## Non-goals

- No change to branch protection, rulesets, repository permissions, secrets,
  credential handling, or production approval.
- No deletion or rewrite of Registry history.
- No automatic admission of host-executed producer/verifier/workflow changes.
- No new queue, controller, or Registry state machine.
