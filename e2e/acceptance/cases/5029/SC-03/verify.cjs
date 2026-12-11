'use strict';
// #5029 SC-03: shared staging deploys a verified main snapshot with preserved
// identity, while an owned development slot stays pinned to a different
// authorized SHA; the production release policy stays versioned.
//
// This is a `when: deployed, environment: staging` Case: the trusted runner
// supplies the authenticated `staging` deployment binding as
// NESSION_DEPLOYMENT_SNAPSHOT. The slot witness is read from the public
// append-only acceptance-results store at a pinned revision and re-validated
// by the exact target tree's own deployment-record owner. When the binding or
// the slot constants are missing the Case reports Pending.
const assert = require('node:assert/strict');

const { read, targetSha } = require('../../../shared/mcp-cases.cjs');
const {
  api, assertDeploymentRecord, runReadback, emitPending, SHA, EXECUTION,
} = require('../../../shared/single-trunk-readback.cjs');

const DIGEST = /^sha256:[a-f0-9]{64}$/;

// Completed shape (filled after the shared staging snapshot deployment):
// {
//   status: 'complete',
//   issue_number, allocation_id, source_sha,
//   index_path, record_path, store_revision,
// }
const SLOT = Object.freeze({
  status: 'pending',
  reason: 'The independent staging-01 slot witness is not recorded yet',
});

function verifyBinding(snapshot, target, evidence) {
  assert.equal(snapshot.environment_id, 'staging',
    'the deployed binding is not the shared staging environment');
  assert.equal(snapshot.deployed_source_sha, target,
    'shared staging does not deploy the exact target main SHA');
  assert.match(String(snapshot.gitops_revision || ''), SHA);
  assert.match(String(snapshot.attestation_execution_id || ''), EXECUTION);
  assert.ok(Array.isArray(snapshot.roles));
  for (const role of ['agent', 'server', 'ui']) {
    assert.ok(snapshot.roles.includes(role), 'shared staging binding lacks role ' + role);
  }
  for (const role of snapshot.roles) {
    assert.match(String(snapshot.image_digests?.[role] || ''), DIGEST,
      'shared staging role ' + role + ' has no immutable digest');
  }
  const producer = snapshot.producer;
  assert.equal(producer?.kind, 'nession_snapshot_build_source',
    'shared staging did not deploy a verified snapshot build');
  assert.equal(producer.source_sha, target,
    'snapshot producer source is not the exact target main SHA');
  assert.equal(producer.head_branch, 'main',
    'shared staging snapshot was not built from main');
  assert.match(String(producer.head_sha || ''), SHA);
  assert.match(String(producer.artifact_digest || ''), DIGEST);
  assert.match(String(producer.build_config_digest || ''), DIGEST);
  assert.ok(Number.isSafeInteger(producer.artifact_id) && producer.artifact_id > 0);
  assert.ok(Number.isSafeInteger(producer.run_id) && producer.run_id > 0);
  assert.ok(Number.isSafeInteger(producer.run_attempt) && producer.run_attempt > 0);
  assert.ok(snapshot.remote_samples >= 2,
    'shared staging has fewer than two trusted readiness observations');
  assert.deepEqual(snapshot.observed_workloads.map((workload) => workload.role).sort(),
    snapshot.roles.slice().sort(), 'shared staging workloads do not match its roles');
  for (const workload of snapshot.observed_workloads) {
    assert.equal(workload.ready, true, workload.role + ' is not ready on shared staging');
    assert.ok(Number.isSafeInteger(workload.generation) && workload.generation > 0);
    assert.equal(workload.observed_generation, workload.generation,
      workload.role + ' generation is stale');
    assert.match(String(workload.digest || ''), DIGEST);
    assert.equal(workload.digest, snapshot.image_digests[workload.role],
      workload.role + ' running digest differs from the pinned digest');
    evidence.push({
      type: 'runtime',
      value: 'shared staging ' + workload.role + ' ready at ' +
        snapshot.image_digests[workload.role],
    });
  }
  evidence.push({
    type: 'runtime',
    value: 'shared staging GitOps ' + snapshot.gitops_revision + ' attestation ' +
      snapshot.attestation_execution_id + '; snapshot build ' + producer.run_id +
      '/' + producer.run_attempt + ' artifact ' + producer.artifact_id +
      ' from main ' + producer.head_sha,
  });
}

async function verifySlot(target, evidence) {
  assert.ok(Number.isSafeInteger(SLOT.issue_number) && SLOT.issue_number > 0,
    'slot Issue is invalid');
  assert.match(String(SLOT.allocation_id || ''),
    /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/,
    'slot allocation is invalid');
  assert.match(SLOT.source_sha, SHA);
  assert.notEqual(SLOT.source_sha, target,
    'the owned slot must stay on a different authorized SHA');
  const slot = await assertDeploymentRecord({
    revision: SLOT.store_revision,
    indexPath: SLOT.index_path,
    recordPath: SLOT.record_path,
    headSha: SLOT.source_sha,
    issueNumber: SLOT.issue_number,
    environment: 'staging-01',
  });
  const targetCommit = await api('commits/' + target);
  const committedAt = Date.parse(targetCommit.commit?.committer?.date);
  assert.ok(Number.isFinite(committedAt));
  assert.ok(Date.parse(slot.stored.item.observed_at) >= committedAt,
    'the slot witness predates the shared staging deployment window');
  evidence.push({
    type: 'runtime',
    value: 'independent staging-01 slot Issue ' + SLOT.issue_number +
      ' allocation ' + SLOT.allocation_id + ' observed ' +
      slot.stored.item.observed_at + ' on its own authorized SHA ' +
      SLOT.source_sha + ' (different from shared staging ' + target + ')',
  });
}

async function verifyVersionedRelease(target, evidence) {
  const cargo = read('Cargo.toml');
  const section = cargo.split('[workspace.package]')[1] || '';
  const version = /^\s*version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"/m.exec(section)?.[1];
  assert.ok(version, 'workspace package version is missing');
  const web = JSON.parse(read('web/package.json')).version;
  assert.equal(web, version, 'Web package version disagrees with the workspace version');
  const latest = await api('releases/latest');
  assert.equal(latest.tag_name, 'v' + version,
    'the production release tag is not the current versioned release');
  assert.equal(latest.draft, false);
  assert.equal(latest.prerelease, false);
  assert.ok(Number.isFinite(Date.parse(latest.published_at)));
  evidence.push({
    type: 'runtime',
    value: 'production release policy remains versioned: latest ' +
      latest.tag_name + ' at ' + latest.published_at +
      ' for workspace/Web version ' + version,
  });
}

async function main() {
  const target = targetSha();
  const raw = process.env.NESSION_DEPLOYMENT_SNAPSHOT;
  if (!raw) {
    emitPending('Authenticated shared staging deployment binding is missing');
    return;
  }
  if (SLOT.status !== 'complete') {
    emitPending(SLOT.reason || 'The independent slot witness is not complete');
    return;
  }
  await runReadback(async ({ evidence }) => {
    const snapshot = JSON.parse(raw);
    verifyBinding(snapshot, target, evidence);
    await verifySlot(target, evidence);
    await verifyVersionedRelease(target, evidence);
    return 'Shared staging deployed the exact main snapshot with verified identity ' +
      'while the owned development slot stayed pinned independently, and the ' +
      'production release remains versioned.';
  });
}

main().catch((error) => {
  process.stderr.write(String(error && error.stack ? error.stack : error) + '\n');
  process.exitCode = 1;
});
