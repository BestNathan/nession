'use strict';
const assert = require('node:assert/strict');
const { run, targetSha } = require('../../../shared/mcp-cases.cjs');
const SHA = /^[a-f0-9]{40}$/;
const DIGEST = /^sha256:[a-f0-9]{64}$/;
const ROLES = ['agent', 'server', 'ui'];

const raw = process.env.NESSION_DEPLOYMENT_SNAPSHOT;
if (!raw) {
  process.stdout.write(JSON.stringify({
    status: 'pending', summary: 'Authenticated staging-01 snapshot binding is missing', evidence: [],
  }) + '\n');
} else {
  run(({ evidence }) => verify(targetSha(), JSON.parse(raw), evidence));
}

function verify(sha, identity, evidence) {
  assert.equal(identity.environment_id, 'staging-01');
  assert.equal(identity.deployed_source_sha, sha);
  assert.match(identity.gitops_revision, SHA);
  assert.match(identity.attestation_execution_id, /^[a-f0-9]{64}$/);
  assert.deepEqual([...identity.roles].sort(), ROLES);
  assert.deepEqual(Object.keys(identity.image_digests).sort(), ROLES);
  assert.ok(identity.remote_samples >= 2, 'expected two trusted readiness observations');
  const build = identity.producer;
  assert.equal(build.kind, 'nession_snapshot_build_source');
  assert.equal(build.source_sha, sha);
  assert.equal(build.head_branch, 'main');
  assert.match(build.head_sha, SHA);
  assert.match(build.artifact_digest, DIGEST);
  assert.match(build.build_config_digest, DIGEST);
  for (const value of [build.artifact_id, build.run_id, build.run_attempt]) {
    assert.ok(Number.isSafeInteger(value) && value > 0);
  }
  assert.deepEqual(identity.observed_workloads.map(w => w.role).sort(), ROLES);
  for (const workload of identity.observed_workloads) {
    assert.equal(workload.ready, true);
    assert.ok(typeof workload.uid === 'string' && workload.uid.length > 0);
    assert.ok(Number.isSafeInteger(workload.generation) && workload.generation > 0);
    assert.equal(workload.observed_generation, workload.generation);
    assert.match(workload.digest, DIGEST);
    assert.match(identity.image_digests[workload.role], DIGEST);
    evidence.push({ type: 'runtime',
      value: workload.role + ' ready with pinned index ' + identity.image_digests[workload.role] +
        ' and runtime digest ' + workload.digest });
  }
  evidence.push({ type: 'runtime',
    value: 'staging-01 GitOps ' + identity.gitops_revision + ' attestation ' +
      identity.attestation_execution_id + ' for ' + sha + '; snapshot ' + build.run_id +
      '/' + build.run_attempt + ', manifest artifact ' + build.artifact_id });
  return 'Trusted staging-01 readback matched the deployed snapshot and all registered ready workloads';
}
