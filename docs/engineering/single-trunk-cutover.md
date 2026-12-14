# Single-trunk cutover (#5029 SC-02/SC-03/SC-05)

Status: **executed** (2026-12-14). The bounded cutover is recorded by PR
#5326 (`d843a903017e2c04d3f8f1ca58bbab3e5c21eaed`): it retired the Quality
policy registry from live CI and restored `main`'s original three required
checks exactly after the exact-head squash merge. Sections 1–5 retain the
historical operational inventory and canary design; section 6 records the
superseded manual-authorization gates. Normal post-cutover delivery uses the
ordinary protected PR flow with GitHub-native required checks and does not
require separate owner comments or per-digest approval.

## 1. Audit of draft #5134 against current main

The draft was based on `b56d5bc5`; its current head is `fc83dfe7cb` and
current protected main is `3e2f2b377a92a07496c9dbbcdd1ac31ad1745a1f`. Findings
reflect that head (local self-tests: `protected-merge-audit.mjs self-test`
PASS; `quality-policy-eligibility.test.mjs` 9/9 pass):

### 1.1 Exact merge-candidate execution already exists

`ci-quality.yml` runs on `pull_request`, so GitHub executes the workflow on the
server-provided test-merge commit (`github.sha`), and the aggregate execution
contexts (`rust-check`, `web-check`) are attached to that candidate execution.
Required checks for PR #5280's head `30e64903` were read from the public API:
`rust-check`, `web-check` (check runs, App 15368) and
`nession/convergence-qualification` (status, App 15368) are all present and
successful on the exact head. GitHub's own check suite binding is the
fail-closed owner of "the required context ran on this candidate"; the draft's
`verify-candidate-checkout` / `audit-candidate` additions make the checkout
identity and candidate-only required contexts explicit (`success` only, no
HEAD fallback) but change no protection semantics. They are diagnostics, not
a required check, and are not needed for this cutover.

### 1.2 The required context owner already exists

`nession/convergence-qualification` is published by
`release-staging-convergence.yml` through
`scripts/staging-convergence-automerge.mjs` (`classify` for ordinary PRs,
`finish-quality-preflight` for policy preflight). `rust-check` / `web-check`
are produced by `ci-quality.yml`. The draft's proposed new context
`nession/merge-candidate-quality` would add a second qualification controller
and require a branch-protection change; per the owner direction it is
rejected. The cutover must keep the existing context publisher alive even
after the legacy convergence writers are stopped.

### 1.3 Strict protection is already live

Read live on 2026-12-11:

- required checks: `rust-check`, `web-check`,
  `nession/convergence-qualification`, all `app_id 15368`;
- `strict = true`, `enforce_admins = true`, required reviews `0`;
- `allow_force_pushes = false`, `allow_deletions = false`;
- repo merge settings allow merge commit and squash; no linear-history rule.

No protection change was needed for the initial cutover; the actual cutover
used only the bounded, restored window recorded in section 6. Any later
protection change follows the normal reviewed governance path and
GitHub-native protection; no separate manual owner authorization rule applies.

### 1.4 Deployment evidence integration already exists

`Deploy / Issue Environment`'s `admission` job evaluates
`scripts/issue-environment-proof.mjs` (owner:
`scripts/issue-environment-admission.mjs`, Gate
`issue-environment-policy-selftest`) over the append-only
`acceptance-results` store: exact PR HEAD, owning Issue, run/attempt/job and
probe-step identity, and exact head-bound deployment records. It fails closed
on missing, stale, mismatched or untrusted proof and is the accepted #5028
SC-04 mechanism. It is **owner-dispatch-only** (`github.actor_id ==
'26139217'`), so it cannot become an automatic required check without a
separate trust-boundary decision. #5029 SC-02 reuses it for the canary and
proves its live behavior plus its deterministic negative fixtures; it does not
add a new context or controller.

### 1.5 Exact changes needed from #5134

- Keep (optional, later): the additive `protected-merge-audit.mjs`
  `verify-candidate-checkout` / `audit-candidate` diagnostics, rebased onto
  current main.
- The `quality-workflow-admission.mjs` Compare shortcut at head `fc83dfe7cb`
  is now hardened (protected-main stale control tied to the event base,
  complete-comparison requirements, discovery fallback on any ambiguity) with
  passing local tests; it remains a behavior-neutral performance path, is not
  required by SC-02/03/05, and must land only with exact-head Quality evidence
  and independent review.
- Do not add the proposed new `nession/merge-candidate-quality` context (the
  current head uses it only as a self-test fixture).
- Replace the draft's phase prose with this operational plan; the draft
  document must not become a second owner.

## 2. Current inventory (2026-12-11)

| Ref | SHA | State |
|---|---|---|
| `main` | `3e2f2b377a92a07496c9dbbcdd1ac31ad1745a1f` | includes #5277 (staging→main), parents `80d918fa` + `9d1faa3f` |
| `staging` | `3745f273dded79eb9633eef6ef01db5bc8c2da3a` | `main` + convergence sync #5290 (`9d063ab3f2` → `3745f273dd`) |
| staging-only non-merge commits | 0 | `git rev-list --no-merges main..staging` is empty |
| #5238 / PR #5264 | `b278d09986` | ancestor of main |
| #5254 | head `bb1d0b81` | open, `BLOCKED` (`stage_quality_policy` FAILURE, `nession/convergence-qualification` FAILURE, macOS queue); protected-main window still held |
| #5286 | head `d916b11b` | open, BEHIND main; held, auto-merge disarmed |
| #5134 | head `fc83dfe7cb` | draft, BEHIND; audit above |
| #5285 | head `409b149a` | open, base `staging`, BEHIND; remaining staging product PR; cutover coordination comment posted (peer session unreachable) |
| #5292 | head `staging` `3745f273` | automatic staging→main promotion created by the controller; auto-merge disarmed 2026-12-11 to preserve the #5254 window |

## 3. Legacy writers and automatic promotion inventory

| Owner | Trigger | Effect | Cutover disposition |
|---|---|---|---|
| `.github/workflows/release-staging-convergence.yml` `converge` | schedule (2h), `push` main, `issues`, `issue_comment`, `workflow_run`, publisher `pull_request_target` | `staging-branch-convergence.mjs plan/reconcile` creates/reuses immutable sync branches and PRs, arms native auto-merge, promotes staging→main | Plan becomes empty when the committed cutover state exists (section 4, step 3). Qualification jobs stay. |
| `scripts/staging-convergence-automerge.mjs` | invoked by the above | publishes `nession/convergence-qualification`, arms auto-merge | Keep: required-context publisher. No new publisher. |
| `.github/workflows/release-staging.yml` / `deploy-staging-ghcr.yml` | push `staging` | builds and deploys the staging branch to shared staging | Becomes idle once no writer pushes `staging`. Shared staging moves to the snapshot path (step 4). |
| `.github/workflows/release-snapshot.yml` + `deploy-manual.yml` | manual dispatch | builds the exact source snapshot and writes digest-pinned GitOps state | Reused for shared staging: environment `staging`, exact main SHA. |
| `deploy-issue-environment.yml` | comment/dispatch, issues closed, schedule | Issue slots, exact-head deployment, admission, release | Unchanged; the SC-03 slot witness and SC-05 release use it. |
| `acceptance-orchestrator*`, `acceptance-cases.yml` | push main/staging, PR, issues | acceptance execution/ingestion/close guard | Unchanged; remains the closure authority. |

Read `nession-cicd` for the operating rules; this table is an inventory, not a
second policy.

## 4. Bounded cutover sequence

Prerequisites: #5254 merged or its window explicitly released; #5286
revalidated, rebased on the then-current main and merged through normal gates;
the final staging product PR (#5285 or its retargeted replacement) merged to
main with its Issue/evidence preserved; no armed auto-merge on any PR.

1. **Freeze.** Confirm no in-flight main-changing merge, no armed auto-merge,
   and record the exact `main` and `staging` SHAs.
2. **Land prepared change (this branch).** `scripts/staging-branch-convergence.mjs`
   reads `docs/engineering/single-trunk-cutover.json`; absent file = current
   behavior. Merge through the normal reviewed PR flow (workflow/script
   change, base `main`; current merge policy is owned by `nession-cicd`).
3. **Switch convergence to read-only (reviewed cutover PR).** Add
   `docs/engineering/single-trunk-cutover.json` with
   `{"schema_version":1,"mode":"read-only"}`. From the merge SHA on, the
   controller plans no branch actions: no new integration or promotion PRs,
   no auto-merge arming. Rollback: revert that one file.
4. **Move shared staging to the snapshot path (reviewed deployment).** Dispatch
   `Release / Snapshot Artifacts` for the exact main SHA, then
   `Deploy / Manual` with environment `staging`, the produced manifest
   artifact ID and the reviewed GitOps revision. `Deploy / Identity`
   (`staging`) attests the result. Rollback: the previous GitOps revision is
   still in history; redeploy it.
5. **Execute the canary (section 5).**
6. **Verify idle legacy writers.** For at least one schedule period, confirm
   no new `staging`/`chore/staging-sync-*` branch or PR was created, and that
   `nession/convergence-qualification` still publishes on ordinary PRs.
7. **Publish superseding Knowledge and the global CHANGELOG** before #5029
   closure (Knowledge Impact: Supersede), preserving the historical articles.

Histories are retained read-only throughout; nothing is force-pushed. The
executed cutover used only the bounded, restored check window recorded in
section 6.

## 5. Controlled disposable canary (design)

The full Issue body and command sequence live in
[single-trunk-canary-issue.md](single-trunk-canary-issue.md). Summary of the
proof chain: the canary Issue owns a docs-only change; a real failed required
check on the first PR HEAD is repaired on the same PR; the exact-HEAD deployment
admission denies a missing and a stale proof and accepts only the exact
deployed head; the PR merges to `main`; a post-merge Case fails at the first
merge and a new main-based PR on the same Issue repairs it; the Issue closes
only after the accepted result; the staging-01 slot release is read back from
the #5028 release archive. Every live record is re-authenticated by the
#5029 Cases from public, immutable data (merged PRs/commits, check runs,
statuses, the pinned `acceptance-results` revision and the pinned GitOps
revision); no case trusts a manifest claim without re-reading the record.

## 6. Superseded manual-authorization gates

The executed cutover used a bounded window recorded on #5029: temporarily
remove only `nession/convergence-qualification`, merge the reviewed exact head
with `rust-check` and `web-check` still required, then unconditionally restore
the original protection and verify exact readback. That window is closed.

Post-cutover normal delivery and future governance changes do not require
manual owner comments, per-digest approval, or a replacement authorization
registry. Ordinary PRs follow the reviewed protected flow and the required
GitHub contexts; executable environment/actor constraints (for example the
`Deploy / Issue Environment` admission workflow) remain owned by their
workflows rather than duplicated as prose here.

## 7. Acceptance mapping

| Criterion | Case | Re-authenticated proof |
|---|---|---|
| SC-02 | `e2e/acceptance/cases/5029/SC-02` | cutover PR merged by squash exactly once; retained PRs/commits ancestors of the target; required contexts successful on the exact candidate; accepted deployment record + run/attempt/job; denied missing and stale admissions; deterministic admission negatives at the exact SHA; no publisher integration PR created after the cutover |
| SC-03 | `e2e/acceptance/cases/5029/SC-03` | deployed `staging` binding: main-snapshot producer, exact target SHA, GitOps revision, role digests, ready workloads; pinned staging-01 slot record on a different authorized SHA; versioned production release policy |
| SC-05 | `e2e/acceptance/cases/5029/SC-05` | same-PR pre-merge failure/repair; post-merge Fail at the first merge SHA and Pass at the continuation SHA (pinned store records + run metadata); closure after the accepted result; close-guard success; #5028 release archive; dual-trunk writers idle; historical records readable |

Until the canary records exist, each Case reports `Pending`; the constants the
canary executor must fill in are documented at the top of each verifier.
