# Quality policy governance: ordinary PRs with native check identity

Status: Accepted — owner decision recorded on #5029 (2026-12-14).
Supersedes the 2026-12-09 "automatic protected maintenance" proposal, whose
registry stage/activation coupling is removed.

## Decision

Nession is a single-owner, multi-Coding-Agent MVP. Gate definitions change
frequently and must change through **ordinary PRs**. There is no separate
policy registry, pin, stage, activation, recovery, bootstrap, publish or
historical policy-approval chain in live CI, and no replacement custom
registry or controller.

Quality governance uses **current reviewed repository source** and
**GitHub-native check identity**:

- the protected Main revision selected at run start (or the exact push SHA);
- the exact PR base, head and workflow blob identities;
- the exact GitHub run/attempt/job/step/artifact records.

The Gate Registry is unchanged: `gates/` canonical definitions, the impact
matrix, `./gates/run`, suites and Gate execution remain the executable
owners. Required CI checks, strict native GitHub protected merge,
exact-SHA deployment and acceptance evidence, and normal PR review for
gate/workflow changes are preserved.

## Current path

1. **Ordinary Quality** (`CI / Quality Gate`) pins the protected Main
   revision at run start. A push run pins its own exact main SHA. The first
   attempt archives that pin so retries reuse the identical policy revision.
   The planner checks out that protected source and plans the union of the
   baseline and candidate Gate obligations from the exact diff.
2. Every selected Gate must have a successful, source-bound GitHub execution
   receipt. Stable required contexts (`rust-check`, `web-check`) aggregate
   those receipts and the independent inline producers; a skipped, missing or
   failed required job never becomes Pass.
3. **A PR that changes the Quality workflow producer**
   (`.github/workflows/ci-quality.yml`) is admitted by the trusted
   Convergence classifier on `pull_request_target`. It binds the exact PR
   base, head and producer blobs, publishes `nession/convergence-qualification`
   as pending, and hands the exact revisions to the reusable protected
   preflight.
4. **The protected preflight** (`CI / Quality Policy Preflight`) runs from
   Main. It reads the candidate as Git data, validates its workflow contract
   against protected fixtures, exercises the candidate planner in a
   no-network container against the protected reference plan, and executes
   the independently computed Gate workload in isolated containers. The
   candidate's own Quality run runs in parallel but cannot approve its own
   changed producer.
5. `finish_quality_preflight` publishes the required convergence verdict from
   **the preflight result alone**. No stage, audit record or owner-review
   dispatch can defer or override it.
6. Gate definitions, suites, planner tests and evidence bindings change as
   ordinary PRs. The planner qualifies a changed declaration only through an
   actual execution receipt for the exact source. Removed declared inputs,
   narrowed suites, changed match modes or an incompatible policy manifest
   fail planning closed.

## Trust boundary

- `pull_request_target` policy evaluation uses trusted default-branch code;
  it never checks out or executes the candidate head with credentials.
- The candidate planner runs without network, credentials or a writable
  shared cache. Workload containers receive only the declared capabilities
  and the protected runner objects; repository-controlled output never enters
  the Actions command channel.
- A workflow or verifier from the candidate cannot attest its own safety.
  Producer changes require the independent protected preflight verdict.
- Exact SHA, base/head, workflow blob, run, attempt, job, step and artifact
  identities are asserted before any evidence is accepted. Missing, failed,
  stale or forged evidence is denied rather than downgraded.

## Removed by the cutover

- `CI / Quality Policy Registry` and `CI / Quality Policy Review`.
- The Convergence `stage_quality_policy` job and its writer helpers
  (`prepare-quality-registry-automation.sh`,
  `publish-quality-registry-update.sh`, `quality-registry-branch-rules.sh`).
- Registry admission/pin/stage/health code paths in `ci-quality.yml`,
  `ci-quality-policy-preflight.yml` and `release-staging-convergence.yml`.
- The registry inputs/outputs (`registry_bootstrap`, `registryCommit`,
  `maintenance`) and the `quality-policy-registry*` environment coupling.

The now-unused `quality-registry-automation.mjs` and its classification
test exercises are removed in a sequenced follow-up after the #5231
`ci-quality.yml` rewrite rebases, so the two lanes do not edit the same files
twice. Removing that dead module changes no live behavior.

## Retained read-only history

The `quality-policy-state` branch and its historical GitHub runs/artifacts
are retained but **never written again**. Historical evidence readers remain
available for old Issues and acceptance records:

- `scripts/ci/quality-plan-review.mjs` (owner-review and registry
  publication/bootstrap/health/activation readback);
- `scripts/ci/quality-policy-registry.mjs` (append-only replay and
  validation);
- `scripts/evidence/quality-registry-history.mjs`;
- the #4921/#5137 evidence bindings and `acceptance-quality-lifecycle.mjs`.

These readers authenticate archived evidence. They grant no new
authorization, and no live workflow invokes them.

## Owner configuration follow-up

After the cutover merge, the following are inert and can be removed by the
owner in a separate config step (not applied by the implementation PR):

- repository variables `QUALITY_POLICY_REGISTRY_ADMISSION_ENABLED`,
  `QUALITY_POLICY_REGISTRY_BOOTSTRAP`,
  `QUALITY_POLICY_REGISTRY_BOOTSTRAP_ENABLED`, and
  `QUALITY_POLICY_REGISTRY_PUBLISH_ENABLED` (if present);
- the `quality-policy-registry` and `quality-policy-registry-bootstrap`
  environments;
- any ruleset entry scoped only to the retired writer App/registry workflow.

The `quality-policy-state` branch ruleset should remain, read-only, so the
historical branch cannot be rewritten or deleted.

## Transition note

The legacy required context `nession/convergence-qualification` is still
produced by the old stage-coupled pipeline at cutover time. A `pull_request_target`
run executes the base branch workflow, so a policy-file PR (including this
retirement itself) inherits the old stage even when its head deletes it. That
stage fails closed on the pre-existing registry drift, so the retirement PR's
own convergence context is red while the independent protected preflight
(checkout of protected Main, isolated candidate inspect and Gate workload) can
be green at the exact head.

Owner direction is recorded on #5029: no BOOTSTRAP clear, no admin bypass and
no blanket check disabling; the intended transition is to remove only
`nession/convergence-qualification` from `main`'s required checks for the
retirement merge and restore it immediately. The exact protection change
remains pending explicit owner approval on the cutover PR. During the window
the context is unrequired, not green, so the merge is a bounded exception to
"no failed-check acceptance" that requires the owner's explicit approval; the
substantive merge evidence is the trusted preflight success at the exact head
plus the still-required
`rust-check` / `web-check`, strict protection, `enforce_admins`, the reviewed
exact head and a Main freeze against other merges. After the cutover PR
merges, the new pipeline publishes the same context for ordinary PRs from the
protected preflight alone. Protection settings are read back before and after.
No direct protected write, force push or update-branch is used.
