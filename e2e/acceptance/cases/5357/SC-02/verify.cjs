'use strict';
// #5357 SC-02 post-merge Case: verify a real main CI / Quality Gate run at or
// after target_sha executed Gate rust-test-integration and uploaded a verified
// repository-health-rust-test-integration artifact, and that the latest
// published schema-4 metrics snapshot accepts it as a complete sample.
const assert = require('node:assert/strict');
const { targetSha } = require('../../../shared/mcp-cases.cjs');
const {
  REPOSITORY,
  api,
  isAncestor,
  latestProjectionCommit,
  listWorkflowRuns,
  readMetricsSnapshot,
} = require('../../../shared/repository-metrics-readback.cjs');
const { TransientReadbackError } = require('../../../shared/single-trunk-readback.cjs');

const QUALITY_WORKFLOW = '.github/workflows/ci-quality.yml';

function emit(status, summary, evidence) {
  process.stdout.write(JSON.stringify({ status, summary, evidence }) + '\n');
}

async function main() {
  const target = targetSha();
  const evidence = [];

  const runs = await listWorkflowRuns(QUALITY_WORKFLOW, 'branch=main&event=push&status=completed');
  let matchedRun = null;
  let matchedJob = null;
  let matchedArtifact = null;

  for (const run of runs) {
    if (run.path !== QUALITY_WORKFLOW || run.head_branch !== 'main' || run.event !== 'push') continue;
    if (run.repository?.full_name !== REPOSITORY || run.head_repository?.full_name !== REPOSITORY) continue;
    if (!(await isAncestor(target, run.head_sha))) continue;
    const jobBody = await api(`actions/runs/${run.id}/attempts/${run.run_attempt}/jobs?per_page=100`);
    const job = (jobBody?.jobs || []).find((j) =>
      typeof j.name === 'string' && j.name.startsWith('Gate rust-test-integration [') && j.status === 'completed');
    if (!job) continue;
    const upload = (job.steps || []).find((s) =>
      s.name === 'Preserve repository health measurement' && s.conclusion === 'success');
    if (!upload) continue;
    const artBody = await api(`actions/runs/${run.id}/artifacts?per_page=100`);
    const art = (artBody?.artifacts || []).find((a) =>
      a.name === `repository-health-rust-test-integration-${run.run_attempt}` && a.expired === false);
    if (!art || !/^sha256:[a-f0-9]{64}$/.test(art.digest || '')) continue;
    matchedRun = run;
    matchedJob = job;
    matchedArtifact = art;
    break;
  }

  if (!matchedRun) {
    emit('pending', `no main CI / Quality Gate rust-test-integration artifact at or after ${target.slice(0, 12)} yet`, evidence);
    return;
  }

  evidence.push({
    type: 'runtime',
    value: `canonical main Quality run ${matchedRun.id}/${matchedRun.run_attempt} (head ${matchedRun.head_sha}, job ${matchedJob.id}) uploaded artifact ${matchedArtifact.id} (${matchedArtifact.name}, digest ${matchedArtifact.digest})`,
  });

  const latest = await latestProjectionCommit();
  const snapshot = await readMetricsSnapshot(latest.sha);
  const slot = snapshot.health['rust-test-integration'];
  if (!slot?.sample || !(await isAncestor(target, slot.sample.source_sha))) {
    emit('pending', `metrics snapshot ${latest.sha.slice(0, 12)} has not yet published rust-test-integration sample from >= ${target.slice(0, 12)}`, evidence);
    return;
  }

  assert.equal(slot.sample.completeness, 'complete');
  assert.equal(slot.sample.gate_id, 'rust-test-integration');
  assert.ok(Number.isSafeInteger(slot.sample.value?.total) && slot.sample.value.total > 0,
    'rust-test-integration sample total must be positive');
  assert.match(String(slot.sample.report_digest), /^[a-f0-9]{64}$/);
  assert.ok(Number.isSafeInteger(slot.sample.artifact_id) && slot.sample.artifact_id > 0);

  evidence.push({
    type: 'runtime',
    value: `metrics projection ${latest.sha} accepted complete rust-test-integration sample (${slot.sample.value.total} tests, passed=${slot.sample.value.passed}, failed=${slot.sample.value.failed}, skipped=${slot.sample.value.skipped}, run ${slot.sample.run_id}, artifact ${slot.sample.artifact_id}, digest ${slot.sample.report_digest})`,
  });

  emit('pass', `verified canonical main rust-test-integration sample (${slot.sample.value.total} tests, run ${slot.sample.run_id}, artifact ${slot.sample.artifact_id})`, evidence);
}

main().catch((error) => {
  const message = String(error && error.message ? error.message : error);
  if (error instanceof TransientReadbackError || error?.transient) {
    emit('pending', `Public readback temporarily unavailable: ${message.slice(-4000)}`, []);
    return;
  }
  emit('fail', message.slice(-4400), [{ type: 'runtime', value: message.slice(-1000) }]);
  process.exitCode = 1;
});
