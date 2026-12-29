'use strict';
// #3845 SC-02: real registered Reviewer executes authenticated exact-PR-SHA
// admission directly on host Node.js (zero Docker), uses only Read/Grep tools,
// emits source-bound verdict/result plus canonical telemetry; unknown/wrong
// target and unauthorized write/shell tools are rejected.
const {
  assert, NODE_CHAIN_5481, targetSha, runNode, requireSummary, api,
  rawStoreJson, rawMetricsJson, assertAncestor, verifyRun, verifyJobSteps,
  readVerifiedState5481, pass, failOrPending,
} = require('../../../shared/agent-3845-cases.cjs');

const ALLOWED_REVIEW_TOOLS = new Set(['Read', 'Grep']);

async function main() {
  const target = targetSha();
  await assertAncestor(NODE_CHAIN_5481.baseSha, target);
  await assertAncestor(NODE_CHAIN_5481.review2WorkflowSha, target);

  const requiredSteps = [
    'Install the pinned Claude Code CLI for the claude-code provider',
    'Run the read-only Reviewer Slice directly with Node.js',
  ];
  const [rev1, rev2, rev1Job, rev2Job, pr] = await Promise.all([
    verifyRun(NODE_CHAIN_5481.runs.reviewer1),
    verifyRun(NODE_CHAIN_5481.runs.reviewer2),
    verifyJobSteps(NODE_CHAIN_5481.runs.reviewer1.id, 'review', requiredSteps),
    verifyJobSteps(NODE_CHAIN_5481.runs.reviewer2.id, 'review', requiredSteps),
    api('/pulls/' + NODE_CHAIN_5481.prNumber),
  ]);
  assert.equal(pr.number, NODE_CHAIN_5481.prNumber);
  assert.equal(pr.user?.login, 'nession-publisher[bot]');
  assert.equal(pr.base?.sha, NODE_CHAIN_5481.baseSha);
  assert.equal(pr.head?.sha, NODE_CHAIN_5481.headB);

  const [m1, m2, r1, r2, state] = await Promise.all([
    rawMetricsJson('raw/workflows/agent-review/2026-12-17/50071010765-1-issue-5481-review.json'),
    rawMetricsJson('raw/workflows/agent-review/2026-12-17/50073907659-1-issue-5481-review.json'),
    rawStoreJson('workflows/issues/5481/results/50071010765-1-' + NODE_CHAIN_5481.actions.review1 + '.json'),
    rawStoreJson('workflows/issues/5481/results/50073907659-1-' + NODE_CHAIN_5481.actions.review2 + '.json'),
    readVerifiedState5481(),
  ]);

  const checkMetrics = (m, runId, expectedRef, expectedStatus) => {
    assert.equal(m.kind, 'agent_workflow_run');
    assert.equal(m.identity?.workflow_id, 'agent-review');
    assert.equal(m.identity?.github_run_id, runId);
    assert.equal(m.identity?.github_run_attempt, 1);
    assert.equal(m.agent?.id, 'review-qwen-01');
    assert.equal(m.agent?.role, 'reviewer');
    assert.equal(m.agent?.provider, 'claude-code');
    assert.equal(m.agent?.model?.id, NODE_CHAIN_5481.model);
    assert.equal(m.task?.pr, NODE_CHAIN_5481.prNumber);
    assert.equal(m.task?.target_ref, expectedRef);
    assert.equal(m.execution?.tools?.observed, true);
    const toolNames = Object.keys(m.execution?.tools?.by_name || {});
    assert.ok(toolNames.length > 0, 'Reviewer telemetry must observe at least one tool');
    for (const tool of toolNames) {
      assert.ok(ALLOWED_REVIEW_TOOLS.has(tool),
        'Reviewer used unauthorized tool: ' + tool);
    }
    assert.ok(m.tokens?.total > 0, 'Reviewer telemetry must record nonzero tokens');
    assert.equal(m.result?.status, expectedStatus);
  };
  checkMetrics(m1, rev1.id, NODE_CHAIN_5481.headA, 'review-changes-requested');
  checkMetrics(m2, rev2.id, NODE_CHAIN_5481.headB, 'review-approved');

  const checkResult = (res, runId, actionId, expectedSha, expectedOutcome) => {
    assert.equal(res.kind, 'authenticated_agent_task_result');
    assert.equal(res.issue, NODE_CHAIN_5481.issue);
    assert.equal(res.action_id, actionId);
    assert.equal(res.source?.verified, true);
    assert.equal(res.source?.run_id, runId);
    assert.equal(res.source?.agent_id, 'review-qwen-01');
    assert.equal(res.result?.target_sha, expectedSha);
    assert.equal(res.result?.outcome, expectedOutcome);
    assert.equal(res.acceptance_result, null);
    assert.equal(res.implementing_pr?.number, NODE_CHAIN_5481.prNumber);
    assert.ok(state.transitions?.some((t) =>
      t.kind === 'reviewer' && t.run_id === runId && t.attempt === 1 &&
      t.target_sha === expectedSha && t.outcome === expectedOutcome),
    'agent-store state v29 missing Reviewer transition for run ' + runId);
  };
  checkResult(r1, rev1.id, NODE_CHAIN_5481.actions.review1, NODE_CHAIN_5481.headA, 'changes_requested');
  checkResult(r2, rev2.id, NODE_CHAIN_5481.actions.review2, NODE_CHAIN_5481.headB, 'approved');

  requireSummary(
    runNode('scripts/lib/agent/orchestration/development-isolation-selftest.mjs'),
    'Agent GitHub workflows: all Developer/Reviewer paths use Node directly, no Docker; privileged credentials still rejected',
    'development-isolation-selftest',
  );
  requireSummary(
    runNode('scripts/lib/agent/reviewer/review-worker-selftest.mjs'),
    'Reviewer Worker: bounded admission, Node Runner preconditions and exactly-read/grep mock SDK slice passed',
    'review-worker-selftest',
  );
  runNode('scripts/lib/agent/reviewer/qwen-pr-admission-selftest.mjs');
  runNode('scripts/lib/agent/reviewer/review-slice-selftest.mjs');

  pass(
    'Real registered review-qwen-01 executed authenticated exact-PR-SHA admissions on host Node.js with zero Docker steps, used only Read/Grep tools, emitted verified source-bound Store results and canonical telemetry on PR #5483; exact-SHA selftests confirm wrong targets and unauthorized write/shell tools are rejected.',
    [
      {
        type: 'runtime',
        value: 'Agent / Review ' + rev1.id + '/1 (job ' + rev1Job.id + ', headA ' +
          NODE_CHAIN_5481.headA + ') and ' + rev2.id + '/1 (job ' + rev2Job.id +
          ', headB ' + NODE_CHAIN_5481.headB + ') executed directly on Node.js with zero Docker steps',
      },
      {
        type: 'store',
        value: 'agent-store state v29 commits verified review-qwen-01 results ' +
          'changes_requested (' + rev1.id + ') and approved (' + rev2.id +
          ') on PR #' + NODE_CHAIN_5481.prNumber + ' with acceptance_result=null',
      },
      {
        type: 'metrics',
        value: 'canonical agent-review telemetry records tools=' +
          JSON.stringify(m1.execution.tools.by_name) + ' (' + m1.tokens.total + ' tokens) and ' +
          JSON.stringify(m2.execution.tools.by_name) + ' (' + m2.tokens.total + ' tokens); strictly Read/Grep',
      },
      {
        type: 'runtime',
        value: 'exact-SHA selftests passed at ' + target +
          ': development-isolation, review-worker, qwen-pr-admission, review-slice',
      },
    ],
  );
}

main().catch(failOrPending);
