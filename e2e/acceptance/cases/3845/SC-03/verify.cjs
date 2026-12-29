'use strict';
// #3845 SC-03: real Qwen Developer runs directly under host Node.js (zero
// Docker), produces bounded verified edits and encrypted native checkpoints,
// and restores the exact same native Session across a distinct authenticated
// Run; Store Ingest/Publisher provenance and artifacts remain unchanged, and
// legacy Docker/Cursor native state cannot falsely resume.
const {
  assert, NODE_CHAIN_5481, targetSha, runNode, requireSummary, api,
  rawStoreJson, rawMetricsJson, assertAncestor, verifyRun, verifyJobSteps,
  readVerifiedState5481, verifyNodeHarnessDigest, pass, failOrPending,
} = require('../../../shared/agent-3845-cases.cjs');

const ALLOWED_DEV_TOOLS = new Set(['Read', 'Grep', 'Glob', 'Edit', 'Write']);

async function main() {
  const target = targetSha();
  await assertAncestor(NODE_CHAIN_5481.baseSha, target);
  const harnessDigest = verifyNodeHarnessDigest();

  const [dev1, dev2, dev1Job, dev2RestoreJob, dev2Job, pr, commits] = await Promise.all([
    verifyRun(NODE_CHAIN_5481.runs.developer1),
    verifyRun(NODE_CHAIN_5481.runs.developer2),
    verifyJobSteps(NODE_CHAIN_5481.runs.developer1.id, 'qwen-developer', [
      'Install pinned Qwen Claude CLI on Node Runner',
      'Execute Store-admitted Qwen Developer directly with Node.js',
      'Upload only bounded patch and encrypted native Session',
    ]),
    verifyJobSteps(NODE_CHAIN_5481.runs.developer2.id, 'qwen-restore', [
      'Rewrap immutable original native Qwen checkpoint without any writer token',
    ]),
    verifyJobSteps(NODE_CHAIN_5481.runs.developer2.id, 'qwen-developer', [
      'Download only same-Run encrypted Qwen Resume transfer',
      'Restore Qwen native Session before Node model execution',
      'Execute Store-admitted Qwen Developer directly with Node.js',
    ]),
    api('/pulls/' + NODE_CHAIN_5481.prNumber),
    api('/pulls/' + NODE_CHAIN_5481.prNumber + '/commits'),
  ]);
  assert.notEqual(dev1.id, dev2.id, 'native Resume must run in a distinct GitHub Run');

  assert.equal(pr.number, NODE_CHAIN_5481.prNumber);
  assert.equal(pr.user?.login, 'nession-publisher[bot]');
  assert.equal(pr.base?.sha, NODE_CHAIN_5481.baseSha);
  assert.equal(pr.head?.sha, NODE_CHAIN_5481.headB);
  assert.equal(commits.length, 2, 'PR #5483 must contain exactly initial + repair commits');
  assert.equal(commits[0].sha, NODE_CHAIN_5481.headA);
  assert.equal(commits[0].author?.login, 'nession-publisher[bot]');
  assert.equal(commits[1].sha, NODE_CHAIN_5481.headB);
  assert.equal(commits[1].author?.login, 'nession-publisher[bot]');
  assert.ok(commits[1].parents?.some((p) => p.sha === NODE_CHAIN_5481.headA),
    'repair commit headB must descend directly from headA (non-force update)');

  const [m1, m2, cpHead, cp1, cp2, receipt1, receipt2, intent1, intent2, state] = await Promise.all([
    rawMetricsJson('raw/workflows/agent-develop/2026-12-17/50067859263-1-' + NODE_CHAIN_5481.actions.dev1 + '.json'),
    rawMetricsJson('raw/workflows/agent-develop/2026-12-17/50072227879-1-' + NODE_CHAIN_5481.actions.dev2 + '.json'),
    rawStoreJson('roles/developer/dev-qwen-01/issues/5481/head.json'),
    rawStoreJson(NODE_CHAIN_5481.checkpoints.v1.path),
    rawStoreJson(NODE_CHAIN_5481.checkpoints.v2.path),
    rawStoreJson(NODE_CHAIN_5481.checkpoints.v1.receipt),
    rawStoreJson(NODE_CHAIN_5481.checkpoints.v2.receipt),
    rawStoreJson('workflows/issues/5481/results/50067859263-1-' + NODE_CHAIN_5481.actions.dev1 + '.json'),
    rawStoreJson('workflows/issues/5481/results/50072227879-1-' + NODE_CHAIN_5481.actions.dev2 + '.json'),
    readVerifiedState5481(),
  ]);

  const checkDevMetrics = (m, runId, actionId, expectedRef) => {
    assert.equal(m.kind, 'agent_workflow_run');
    assert.equal(m.identity?.workflow_id, 'agent-develop');
    assert.equal(m.identity?.github_run_id, runId);
    assert.equal(m.identity?.github_run_attempt, 1);
    assert.equal(m.task?.id, actionId);
    assert.equal(m.task?.issue, NODE_CHAIN_5481.issue);
    assert.equal(m.task?.target_ref, expectedRef);
    assert.equal(m.agent?.provider, 'claude-code');
    assert.equal(m.agent?.id, 'dev-qwen-01');
    assert.equal(m.agent?.model?.id, NODE_CHAIN_5481.model);
    assert.equal(m.agent?.run_id, NODE_CHAIN_5481.nativeSessionId);
    assert.equal(m.execution?.tools?.observed, true);
    for (const tool of Object.keys(m.execution?.tools?.by_name || {})) {
      assert.ok(ALLOWED_DEV_TOOLS.has(tool), 'Developer used unauthorized tool: ' + tool);
    }
    assert.ok(m.tokens?.total > 0);
    assert.equal(m.result?.status, 'proposed_not_published');
  };
  checkDevMetrics(m1, dev1.id, NODE_CHAIN_5481.actions.dev1, NODE_CHAIN_5481.baseSha);
  checkDevMetrics(m2, dev2.id, NODE_CHAIN_5481.actions.dev2, NODE_CHAIN_5481.headA);
  assert.equal(m1.agent.run_id, m2.agent.run_id,
    'distinct Developer Runs did not preserve the same native Session UUID');

  assert.equal(cpHead.version, 2);
  assert.equal(cpHead.checkpoint_path, NODE_CHAIN_5481.checkpoints.v2.path);
  assert.equal(cpHead.ciphertext_sha256, NODE_CHAIN_5481.checkpoints.v2.ciphertext);
  for (const [cp, spec, expectedSha] of [
    [cp1, NODE_CHAIN_5481.checkpoints.v1, NODE_CHAIN_5481.baseSha],
    [cp2, NODE_CHAIN_5481.checkpoints.v2, NODE_CHAIN_5481.headA],
  ]) {
    assert.equal(cp.kind, 'encrypted_agent_checkpoint');
    assert.equal(cp.version, spec.version);
    assert.equal(cp.encryption?.algorithm, 'aes-256-gcm');
    assert.equal(cp.ciphertext_sha256, spec.ciphertext);
    assert.equal(cp.metadata?.provider, 'claude-code');
    assert.equal(cp.metadata?.session_id, NODE_CHAIN_5481.nativeSessionId);
    assert.equal(cp.metadata?.source_sha, expectedSha);
    assert.equal(cp.metadata?.harness_digest, harnessDigest);
  }
  assert.equal(receipt1.run_id, dev1.id);
  assert.equal(receipt1.ciphertext_sha256, NODE_CHAIN_5481.checkpoints.v1.ciphertext);
  assert.equal(receipt1.harness_digest, harnessDigest);
  assert.equal(receipt2.run_id, dev2.id);
  assert.equal(receipt2.ciphertext_sha256, NODE_CHAIN_5481.checkpoints.v2.ciphertext);
  assert.equal(receipt2.harness_digest, harnessDigest);

  assert.equal(intent1.kind, 'trusted_qwen_publisher_write_ahead_intent');
  assert.equal(intent1.worker_run_id, dev1.id);
  assert.equal(intent1.checkpoint_version, 1);
  assert.equal(intent1.checkpoint_commit_sha, NODE_CHAIN_5481.checkpoints.v1.commit);
  assert.equal(intent1.checkpoint_ciphertext_sha256, NODE_CHAIN_5481.checkpoints.v1.ciphertext);
  assert.equal(intent1.publisher_run_id, NODE_CHAIN_5481.runs.publisher1.id);
  assert.equal(intent1.branch, NODE_CHAIN_5481.branch);

  assert.equal(intent2.kind, 'trusted_qwen_repair_publisher_write_ahead');
  assert.equal(intent2.worker_run_id, dev2.id);
  assert.equal(intent2.checkpoint_version, 2);
  assert.equal(intent2.checkpoint_commit_sha, NODE_CHAIN_5481.checkpoints.v2.commit);
  assert.equal(intent2.checkpoint_ciphertext_sha256, NODE_CHAIN_5481.checkpoints.v2.ciphertext);
  assert.equal(intent2.publisher_run_id, NODE_CHAIN_5481.runs.publisher2.id);
  assert.equal(intent2.branch, 'refs/heads/' + NODE_CHAIN_5481.branch);

  const hasTx = (kind, runId, targetRef, outcome) => state.transitions?.some((t) =>
    t.kind === kind && t.run_id === runId && t.attempt === 1 &&
    t.target_sha === targetRef && t.outcome === outcome);
  assert.ok(hasTx('developer', dev1.id, NODE_CHAIN_5481.headA, 'implementation_ready'));
  assert.ok(hasTx('publisher', NODE_CHAIN_5481.runs.publisher1.id, NODE_CHAIN_5481.headA, 'published'));
  assert.ok(hasTx('developer', dev2.id, NODE_CHAIN_5481.headB, 'implementation_ready'));
  assert.ok(hasTx('publisher', NODE_CHAIN_5481.runs.publisher2.id, NODE_CHAIN_5481.headB, 'published'));
  const dev2Outbox = (state.outbox || []).find((entry) => entry.id === NODE_CHAIN_5481.actions.dev2);
  assert.ok(dev2Outbox && dev2Outbox.resume === true &&
    dev2Outbox.predecessor === NODE_CHAIN_5481.actions.dev1,
  'state v29 outbox missing resume=true link from dev2 to dev1');

  requireSummary(
    runNode('scripts/lib/agent/orchestration/development-isolation-selftest.mjs'),
    'Agent GitHub workflows: all Developer/Reviewer paths use Node directly, no Docker; privileged credentials still rejected',
    'development-isolation-selftest',
  );
  requireSummary(
    runNode('scripts/lib/agent/orchestration/qwen-developer-policy-selftest.mjs'),
    'Qwen Developer runtime binding: model/endpoint/CLI and cryptographic native Resume denials pass',
    'qwen-developer-policy-selftest',
  );
  requireSummary(
    runNode('scripts/lib/agent/orchestration/qwen-development-resume-selftest.mjs'),
    'Qwen cross-Run native transfer: pinned immutable UUID, old SHA, Run, model, CLI and repair compatibility verified',
    'qwen-development-resume-selftest',
  );
  requireSummary(
    runNode('scripts/lib/agent/orchestration/qwen-development-commit-selftest.mjs'),
    'Qwen signed Worker -> Store CAS -> Publisher write-ahead -> exact GitHub PR readback -> one Reviewer CAS and replay verified',
    'qwen-development-commit-selftest',
  );
  requireSummary(
    runNode('scripts/lib/agent/orchestration/development-resume-selftest.mjs'),
    'Developer continuation: exact committed identity, key continuity, native-file preservation and separate-job secret isolation negatives passed',
    'development-resume-selftest',
  );

  pass(
    'Real dev-qwen-01 executed directly on host Node.js (zero Docker) across two distinct authenticated Runs, producing bounded edits and AES-256-GCM checkpoints v1/v2 bound to node-24 harness_digest while restoring the identical native Session UUID; Store Ingest/Publisher provenance and non-force PR #5483 update remained intact, and exact-SHA selftests reject incompatible legacy Docker/Cursor resumes.',
    [
      {
        type: 'runtime',
        value: 'Agent / Development ' + dev1.id + '/1 (job ' + dev1Job.id +
          ') and distinct Run ' + dev2.id + '/1 (qwen-restore ' + dev2RestoreJob.id +
          ', qwen-developer ' + dev2Job.id + ') ran directly on Node.js with zero Docker steps',
      },
      {
        type: 'store',
        value: 'encrypted checkpoints v1 (' + NODE_CHAIN_5481.checkpoints.v1.commit +
          ') and v2 (' + NODE_CHAIN_5481.checkpoints.v2.commit +
          ') share session_id ' + NODE_CHAIN_5481.nativeSessionId +
          ' and node-24 harness_digest ' + harnessDigest +
          '; write-ahead intents bind Publisher ' + NODE_CHAIN_5481.runs.publisher1.id +
          ' and ' + NODE_CHAIN_5481.runs.publisher2.id +
          ' to non-force PR #' + NODE_CHAIN_5481.prNumber + ' commits',
      },
      {
        type: 'metrics',
        value: 'canonical agent-develop telemetry records dev-qwen-01/' +
          NODE_CHAIN_5481.model + ' tools ' + JSON.stringify(m1.execution.tools.by_name) +
          ' (' + m1.tokens.total + ' tokens) and ' + JSON.stringify(m2.execution.tools.by_name) +
          ' (' + m2.tokens.total + ' tokens) with identical native Session UUID',
      },
      {
        type: 'runtime',
        value: 'exact-SHA selftests passed at ' + target +
          ': development-isolation, qwen-developer-policy, qwen-development-resume, qwen-development-commit, development-resume',
      },
    ],
  );
}

main().catch(failOrPending);
