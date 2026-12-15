'use strict';
// #5029 SC-05: one controlled Issue delivery through the single trunk.
//
// Post-merge Case at the exact target main SHA. It re-authenticates the real
// delivery cycle from public immutable records: a failed required check on an
// earlier HEAD of the canary PR repaired on the same PR; a post-merge
// acceptance Fail at the first squash merge; a new main-based continuation PR
// on the same Issue and its post-merge Pass; closure only after the accepted
// result, with a successful close guard; and the #5028 staging-01 release
// archive retaining historical proof. It also proves the legacy dual-trunk
// writers created no integration PR after the cutover.
//
// Until the controlled Canary executes, CANARY stays `pending`; the executor
// replaces it with the completed record set (see
// docs/engineering/single-trunk-canary-issue.md) and every named record is
// re-read instead of trusted.
const assert = require('node:assert/strict');

const {
  api, releaseArchive, requiredCheck, requiredStatus, statusEntry, failedCheck,
  pull, pullCommits, issue, runAttempt, runJobs,
  assertAncestor, assertAcceptanceRecord, runReadback, emitPending, SHA,
} = require('../../../shared/single-trunk-readback.cjs');
const { targetSha } = require('../../../shared/mcp-cases.cjs');

const FLAGS = ['workloads_removed', 'data_reset', 'access_revoked', 'evidence_retained'];
const RELEASE_WORKFLOW = '.github/workflows/deploy-issue-environment.yml';
const ORCHESTRATOR = '.github/workflows/acceptance-orchestrator.yml';

// Completed shape:
// {
//   status: 'complete',
//   store_revision: '<40hex acceptance-results commit>',
//   issue: <canary Issue>,
//   criterion: 'SC-02',
//   first: { pr, failure_sha, failure_context, failure_kind: 'check'|'status',
//            head_sha, merge_sha },
//   postmerge_failure: { record_path },
//   continuation: { pr, head_sha, merge_sha, record_path },
//   closed_at: '<ISO>',
//   close_guard: { run_id, run_attempt },
//   release: { archive_revision, archive_path, allocation_id },
//   integration_prs_after: '<ISO cutover merged_at>',
// }
const CANARY = Object.freeze({
  status: 'complete',
  store_revision: '5188f9ff74644713696e83d6ca65a7e5df4da20b',
  issue: 5317,
  criterion: 'SC-02',
  first: {
    pr: 5319,
    failure_sha: '000d2f76ef438f4d771ebbc522f6561069695c96',
    failure_context: 'rust-check',
    failure_kind: 'check',
    head_sha: 'c10dff807e49196eb0541946ef1ae498cce4b74e',
    merge_sha: '8e55ec2d2f4ba7392fc6bbce26f57b7a39cb3ff8',
  },
  postmerge_failure: {
    record_path: 'runs/2026-12-15/49454574625-1/5317/SC-02.json',
  },
  continuation: {
    pr: 5341,
    head_sha: 'b5ce5ba0b5099dc07dcf88c38238e7fb18ac90be',
    merge_sha: '429f38ccb2bfbe3d56befcadadbebc8d5d15a1d2',
    record_path: 'runs/2026-12-15/49458453794-1/5317/SC-02.json',
  },
  closed_at: '2026-12-15T07:06:06Z',
  close_guard: { run_id: 49484972829, run_attempt: 1 },
  release: {
    archive_revision: '8dc974928b91f4f1335d4b18013ba0570570a3c9',
    archive_path: 'environments/issue-environment-releases/d33cb977-a4c7-477f-bea9-40f4bd9800b2.json',
    allocation_id: 'd33cb977-a4c7-477f-bea9-40f4bd9800b2',
  },
  integration_prs_after: '2026-12-11T12:57:22Z',
});

function assertFailureProof(record) {
  assert.match(record.failure_sha, SHA);
  assert.notEqual(record.failure_sha, record.head_sha,
    'the pre-merge failure must be on an earlier HEAD of the same PR');
  assert.ok(['check', 'status'].includes(record.failure_kind));
  assert.ok(typeof record.failure_context === 'string' && record.failure_context.length > 0);
}

async function verify(canary, target, evidence) {
  assert.match(canary.store_revision, SHA, 'missing pinned store revision');
  assert.ok(Number.isSafeInteger(canary.issue) && canary.issue > 0);
  assert.ok(canary.first && canary.postmerge_failure && canary.continuation &&
    canary.release && canary.close_guard, 'incomplete canary record set');
  assertFailureProof(canary.first);

  // 1. The same PR: an earlier failed HEAD, repaired, then merged to main.
  const first = await pull(canary.first.pr);
  assert.equal(first.merged, true, 'the canary PR is not merged');
  assert.equal(first.base?.ref, 'main');
  assert.equal(first.head?.sha, canary.first.head_sha);
  assert.equal(first.merge_commit_sha, canary.first.merge_sha);
  await assertAncestor(canary.first.merge_sha, target);
  const commits = await pullCommits(canary.first.pr);
  const shas = commits.map((entry) => entry.sha);
  assert.ok(shas.includes(canary.first.failure_sha),
    'the failed HEAD is not an earlier commit of the same PR');
  assert.ok(shas.includes(canary.first.head_sha));
  if (canary.first.failure_kind === 'check') {
    await failedCheck(canary.first.failure_sha, canary.first.failure_context);
  } else {
    const status = await statusEntry(canary.first.failure_sha, canary.first.failure_context);
    assert.ok(status, 'the failing status context never published');
    assert.notEqual(status.state, 'success',
      'the pre-merge status did not fail');
  }
  // The repaired HEAD satisfied the required contexts and qualification.
  await requiredCheck(canary.first.head_sha, 'rust-check');
  await requiredCheck(canary.first.head_sha, 'web-check');
  await requiredStatus(canary.first.head_sha, 'nession/convergence-qualification');
  evidence.push({
    type: 'runtime',
    value: 'canary PR #' + canary.first.pr + ': ' + canary.first.failure_context +
      ' failed on earlier HEAD ' + canary.first.failure_sha + ' and the same PR ' +
      'repaired to ' + canary.first.head_sha + ' before squash-merging as ' +
      canary.first.merge_sha,
  });

  // 2. Post-merge failure at the first merge, then a continuation PR.
  const failure = await assertAcceptanceRecord({
    revision: canary.store_revision,
    recordPath: canary.postmerge_failure.record_path,
    issueNumber: canary.issue,
    criterion: canary.criterion,
    targetSha: canary.first.merge_sha,
    result: 'Fail',
  });
  assert.equal(failure.run.conclusion, 'failure',
    'the post-merge acceptance Run did not fail on the recorded Fail');
  assert.ok(Date.parse(failure.record.finished_at) >= Date.parse(first.merged_at),
    'the post-merge failure predates the first merge');
  const continuation = await pull(canary.continuation.pr);
  assert.equal(continuation.merged, true);
  assert.equal(continuation.base?.ref, 'main',
    'the continuation PR is not based on main');
  assert.equal(continuation.head?.sha, canary.continuation.head_sha);
  assert.equal(continuation.merge_commit_sha, canary.continuation.merge_sha);
  assert.ok(Date.parse(continuation.merged_at) >= Date.parse(failure.record.finished_at),
    'the continuation PR predates the post-merge failure');
  await assertAncestor(canary.continuation.merge_sha, target);
  const success = await assertAcceptanceRecord({
    revision: canary.store_revision,
    recordPath: canary.continuation.record_path,
    issueNumber: canary.issue,
    criterion: canary.criterion,
    targetSha: canary.continuation.merge_sha,
    result: 'Pass',
  });
  assert.equal(success.run.conclusion, 'success',
    'the continuation acceptance Run did not succeed');
  assert.ok(Date.parse(success.record.finished_at) >=
    Date.parse(continuation.merged_at), 'the Pass predates the continuation merge');
  evidence.push({
    type: 'runtime',
    value: 'post-merge ' + canary.criterion + ' Fail at ' + canary.first.merge_sha +
      ' (Run ' + failure.record.run_id + '/' + failure.record.run_attempt +
      ') continued by PR #' + canary.continuation.pr + ' and Pass at ' +
      canary.continuation.merge_sha,
  });

  // 3. Closure only after the accepted result, with a successful close guard.
  const closed = await issue(canary.issue);
  assert.equal(closed.state, 'closed', 'the canary Issue is not closed');
  assert.equal(closed.state_reason, 'completed');
  assert.ok(Date.parse(closed.closed_at) >= Date.parse(success.record.finished_at),
    'the Issue closed before the accepted result');
  const guard = await runAttempt(canary.close_guard.run_id, canary.close_guard.run_attempt);
  assert.equal(guard?.path, ORCHESTRATOR);
  assert.equal(guard.event, 'issues');
  assert.equal(guard.conclusion, 'success',
    'the Issue close guard did not accept the closure');
  assert.ok(Date.parse(guard.created_at) >= Date.parse(closed.closed_at) - 60000 &&
    Date.parse(guard.created_at) <= Date.parse(closed.closed_at) + 600000,
    'the close guard Run does not belong to this closure window');
  const guardJobs = await runJobs(canary.close_guard.run_id, canary.close_guard.run_attempt);
  assert.ok(guardJobs.some((job) => String(job.name).endsWith('acceptance-close-guard') &&
    job.conclusion === 'success'), 'the close guard job did not succeed');
  evidence.push({
    type: 'runtime',
    value: 'Issue ' + canary.issue + ' closed at ' + closed.closed_at +
      ' after the accepted result; close guard Run ' + guard.id + ' succeeded',
  });

  // 4. Environment release through the #5028 mechanism.
  const archive = await releaseArchive(canary.release.archive_revision,
    canary.release.archive_path);
  assert.equal(archive?.schema_version, 1);
  assert.equal(archive.kind, 'nession_issue_environment_release');
  assert.equal(archive.environment_id, 'staging-01');
  assert.equal(archive.owner_issue, canary.issue,
    'the release archive belongs to a different Issue');
  assert.equal(archive.allocation_id, canary.release.allocation_id);
  for (const flag of FLAGS) {
    assert.equal(archive[flag], true, 'release archive is missing ' + flag);
  }
  assert.match(String(archive.release_revision || ''), SHA);
  assert.match(String(archive.observed_gitops_revision || ''), SHA);
  assert.ok(Array.isArray(archive.retained_deployments) &&
    archive.retained_deployments.length >= 1, 'release archive retained no deployment proof');
  for (const retained of archive.retained_deployments) {
    assert.match(String(retained.source_sha || ''), SHA);
    assert.match(String(retained.execution_id || ''), /^[a-f0-9]{64}$/);
  }
  const releaseRun = await runAttempt(archive.platform_proof?.run_id, 1);
  assert.equal(releaseRun?.path, RELEASE_WORKFLOW);
  assert.equal(releaseRun.event, 'workflow_dispatch');
  assert.equal(releaseRun.conclusion, 'success');
  evidence.push({
    type: 'runtime',
    value: 'staging-01 allocation ' + canary.release.allocation_id + ' released for Issue ' +
      canary.issue + '; archive ' + canary.release.archive_path + ' at ' +
      canary.release.archive_revision + ' retains ' +
      archive.retained_deployments.length + ' deployment record(s)',
  });

  // 5. Old dual-trunk writers stayed idle after the cutover.
  const since = Date.parse(canary.integration_prs_after);
  assert.ok(Number.isFinite(since), 'integration_prs_after is invalid');
  const inventory = await api('pulls?state=all&sort=created&direction=desc&per_page=100');
  assert.ok(Array.isArray(inventory) && inventory.length <= 100);
  const recent = inventory.filter((item) => Date.parse(item.created_at) >= since);
  if (inventory.length === 100 && recent.length === 100) {
    assert.fail('the merged-PR inventory is unbounded; narrow the cutover window');
  }
  for (const item of recent.filter((entry) =>
    entry.user?.login === 'nession-publisher[bot]')) {
    const head = String(item.head?.ref || '');
    const base = String(item.base?.ref || '');
    assert.ok(!((head === 'staging' && base === 'main') ||
      (head.startsWith('chore/staging-sync-') && base === 'staging')),
      'legacy convergence created integration PR #' + item.number +
      ' after the cutover');
  }
  evidence.push({
    type: 'runtime',
    value: 'no nession-publisher integration PR was created after ' +
      canary.integration_prs_after + '; historical canary receipts remained readable',
  });
}

async function main() {
  const target = targetSha();
  if (CANARY.status !== 'complete') {
    emitPending(CANARY.reason || 'The controlled canary record set is not complete');
    return;
  }
  await runReadback(async ({ evidence }) => {
    await verify(CANARY, target, evidence);
    return 'Controlled Issue delivery held: same-PR pre-merge repair, post-merge ' +
      'failure continuation on main, closure only after the accepted result, ' +
      'verified staging-01 release and idle legacy writers.';
  });
}

main().catch((error) => {
  process.stderr.write(String(error && error.stack ? error.stack : error) + '\n');
  process.exitCode = 1;
});
