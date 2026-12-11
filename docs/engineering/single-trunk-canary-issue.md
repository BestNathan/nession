# Single-trunk controlled canary Issue design (#5029 SC-02/SC-05)

Status: **prepared, not executed**. Execution requires the cutover window to
be free, the prepared convergence switch merged (see
[single-trunk-cutover.md](single-trunk-cutover.md)), and the owner
authorizations listed there.

One disposable Requirement Issue owns the whole delivery cycle: a real
pre-merge failure repaired on its own PR, real missing and stale deployment
admission denials, one exact-HEAD deployment and merge, a real post-merge
failure continued by a new main-based PR on the same Issue, closure only
after the accepted result, and a verified staging-01 slot release through the
#5028 mechanism. All changes are docs-only so no product runtime or version
bump is involved.

## 1. Issue body to create

Create with labels `requirement`, `ci`, `infra`, `verification:scoped`. The
body must pass `scripts/issue-contract.mjs`; `ISSUE` below is replaced by the
created number (the Case files and this design use the same replacement).

````markdown
## Requirements: Single-trunk cutover controlled canary (disposable)

This Issue is the controlled disposable delivery proof for #5029 SC-02 and
SC-05. It exists only to exercise the protected-main cutover flow end to end:
same-PR repair after a pre-merge failure, real missing and stale deployment
admission denials, one exact-HEAD deployment and merge, post-merge failure
continuation through a new main-based PR, closure after the accepted result,
and release of its staging slot. It is not a product capability and is closed
after the proof is recorded.

### Success Criteria

- [ ] SC-01 The canary document states `canary-value: 2` at the exact PR HEAD
  (pre-merge Agent acceptance; an earlier HEAD states `canary-value: 1` and is
  repaired on the same PR).
- [ ] SC-02 At the merged `main` SHA the canary document states both
  `canary-value: 2` and `continuation: complete` (post-merge Case acceptance;
  the first merge intentionally lacks `continuation: complete`).

## Acceptance Plan

```yaml
acceptance:
  SC-01:
    when: pr
    method: agent
  SC-02:
    when: merged
    branch: main
    method: case
```

## Acceptance Report

| Criterion | Result | Evidence |
|---|---|---|
| SC-01 | Pending | awaiting exact PR HEAD Agent proof |
| SC-02 | Pending | awaiting exact merged main SHA Case proof |

### Knowledge Impact
- Decision: None
- Related knowledge: none
- Reason: disposable cutover canary; the durable record is #5029 and its operational plan
- Owner and timing: cutover executor; before closure
- Evidence: Pending — #5029 Case records

## E2E Verification

### New

- none: disposable cutover canary proven by source-aligned Acceptance Cases

### Regression

- none: docs-only canary with no product runtime path

## E2E Report

| ID | Type | Result | Evidence |
|---|---|---|---|

## Product alignment

- [x] Does this move Nession toward VISION.md?
- [x] Does it obey PRINCIPLE.md?
- [x] Were relevant docs/design/* sources checked?
- [ ] Is any deviation explicit?

---
**Status:** Approved
````

The pre-merge failure is produced deterministically on the first PR HEAD: the
first commit adds the canary document with `canary-value: 1` **and** points the
SC-02 Case verifier entry at a missing file (`verify-missing.cjs`). The
CI-selected `acceptance-runtime-contract` Gate runs `./e2e/run --validate`,
which fails closed on the missing verifier entry; a failing CI Gate makes the
Quality `gate` job fail, which fails `atomic-receipts` and therefore the
required `rust-check` and `web-check` contexts on that HEAD. The repair commit
on the same PR fixes the verifier entry and sets `canary-value: 2`, after which
the checks pass. The local pre-push profile (`dev-workspace-push`,
`test-isolation-selftest`, `tmux-socket-isolation-selftest`,
`instruction-contract` for this diff) does not include
`acceptance-runtime-contract`, so the controlled failure is genuinely CI-only
and the push is not blocked. The PR-stage Agent acceptance additionally records
a Fail for `canary-value: 1` at that HEAD and a Pass after the repair, but the
durable public proof SC-05 reads is the failed required context, not the model
verdict.

## 2. Canary Case to add in the first PR

`e2e/acceptance/cases/ISSUE/SC-02/case.yaml`:

```yaml
schema_version: 1
issue: ISSUE
criterion: SC-02
stage: post-merge
runtime: full-stack-local
verifiers:
  - type: runtime
    entry: verify.cjs
result_policy: all-pass
```

The first commit's `case.yaml` points `entry` at `verify-missing.cjs` (a
missing file) as the controlled CI failure; the repair commit restores
`verify.cjs`.

`e2e/acceptance/cases/ISSUE/SC-02/verify.cjs`:

```js
'use strict';
const assert = require('node:assert/strict');
const { run, read, targetSha } = require('../../../shared/mcp-cases.cjs');

const text = read('docs/engineering/single-trunk-canary.md');
run(({ evidence }) => {
  const sha = targetSha();
  assert.match(text, /^canary-value: 2$/m, 'the canary value is not repaired');
  assert.match(text, /^continuation: complete$/m,
    'the post-merge continuation has not landed');
  evidence.push({
    type: 'runtime',
    value: 'exact main SHA ' + sha +
      ': the canary document carries the repaired value and the continuation marker',
  });
  return 'The post-merge continuation completed on the exact main SHA.';
});
```

`docs/engineering/single-trunk-canary.md` in the first PR states
`canary-value: 1` only; the repair commit states `canary-value: 2` only. The
second, new main-based PR adds `continuation: complete` (and may remove the
temporary canary document in a later cleanup PR once #5029 records the
receipts; do not delete it before the SC-05 Case has passed).

Adding the Case file changes the committed Test Runtime inventory, so the
first commit must also include the output of
`node scripts/test-runtime-inventory.mjs`; the `test-isolation-selftest`
pre-push Gate fails closed on a stale committed inventory. Without the
regenerated inventory the repaired HEAD could not pass the pre-push hook.
The controlled Case-entry failure is not validated by the pre-push profile;
it fails in CI at `acceptance-runtime-contract` (`./e2e/run --validate`).

## 3. Execution sequence

All GitHub-facing mutations are real and leave public records; nothing is
simulated. `C` is the canary Issue, `P1`/`P2` the PRs, `h1`/`h2`/`h3` the
successive P1 HEADs, `m1`/`m2` the squash merge commits.

1. Owner creates `C` from section 1 (Approved).
2. Open `P1` (base `main`, `Refs #C`). Its first commit adds
   `docs/engineering/single-trunk-canary.md` with `canary-value: 1`, adds the
   SC-02 Case with `entry: verify-missing.cjs` (a missing verifier file), and
   includes the regenerated `docs/engineering/test-runtime-inventory.json`
   (`node scripts/test-runtime-inventory.mjs`). In CI the selected
   `acceptance-runtime-contract` Gate fails closed on the missing verifier
   entry, failing `rust-check` and `web-check`; PR-stage Agent acceptance
   records **Fail**; record the failed Gate and required contexts for the Case
   constants.
3. Repair commit on `P1` -> `h2`: fix the Case verifier entry to `verify.cjs`
   and set `canary-value: 2`. Required checks and the qualification status
   succeed on `h2`; PR acceptance records **Pass**.
4. Owner `/env acquire` on `C` (staging-01 slot).
5. Owner dispatches `Deploy / Issue Environment` `action=admission`,
   `pull_request=P1`, `pull_request_head=h2` **before** any deployment:
   denied (missing authenticated deployment proof). Record run/attempt.
6. Owner `/env deploy <h2>`; `Deploy / Identity` produces the exact-HEAD
   staging-01 deployment record. Owner repeats admission on `h2`: accepted.
7. Push `h3` on `P1` (a trivial comment-only commit; content unchanged); the
   new HEAD has no deployment record yet. Owner dispatches admission for
   `h3`: denied (stale proof). Owner `/env deploy <h3>`; admission on `h3`:
   accepted.
8. Merge `P1` with squash at exact `h3` -> `m1`. (SC-02 requires an ordinary
   PR squash merge; the repo setting already allows it, and the cutover PR
   updates `nession-cicd` prose accordingly. This supersedes the current
   merge-commit-only instruction for ordinary product PRs.)
9. Post-merge Case SC-02 runs at `m1` and records **Fail** (no
   `continuation: complete`).
10. Open `P2` (base `main`, `Refs #C`) adding `continuation: complete`; merge
    with squash -> `m2`. Post-merge Case SC-02 at `m2` records **Pass**.
11. Close `C` only after the Pass is ingested; the close-guard run must
    succeed. Owner `/env release <allocation_id>`; the release archive is
    written to the GitOps branch.
12. Fill the constants below in the three #5029 verifiers, run the Cases at
    the resulting main SHA, and record the receipts on #5029.

## 4. Constants the executor fills into the #5029 Cases

Each verifier carries a `CANARY` object documented at its top. The executor
replaces `status: 'pending'` with the exact records:

- SC-02: the cutover switch PR (`cutover.pr`, its exact HEAD `cutover.head_sha`
  and squash merge `cutover.merge_sha` — distinct from the canary PR in
  `admission.pr`), retained PRs/commits, the two denied admission
  run/attempt pairs, the accepted deployment store index and record paths
  plus the pinned `acceptance-results` revision, and the cutover merged-at
  time used for the "no new integration PR" check.
- SC-03: the pinned staging-01 slot record (Issue, allocation, source SHA,
  record path) and the `acceptance-results` revision used to read it.
- SC-05: `C`, `P1`/`P2`, `h1`/`h2`/`h3`/`m1`/`m2`, the Fail/Pass store
  record paths and the pinned `acceptance-results` revision, `closed_at`, and
  the GitOps release archive revision.

A constant that names a record the code cannot re-authenticate fails the
Case; a missing canary stays `Pending`.

## 5. Cleanup

After #5029 records the receipts, delete the temporary canary document and
Case with a final docs PR (`Refs #5029`). The canary Issue and its PRs stay
closed as historical records; the release archive and Store records are
retained.
