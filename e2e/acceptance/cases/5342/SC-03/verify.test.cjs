'use strict';

const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { test } = require('node:test');
const { ownerComment, verifyBinding, verifyReclamation } = require('./verify.cjs');

const target = 'a'.repeat(40);
const digest = 'sha256:' + 'b'.repeat(64);
const roles = ['agent', 'server', 'ui'];
const uid = number => '11111111-1111-4111-8111-' + String(number).padStart(12, '0');
function binding() {
  return {
    environment_id: 'staging-01',
    deployed_source_sha: target,
    producer: { source_sha: target },
    attestation_execution_id: 'c'.repeat(64),
    gitops_revision: 'd'.repeat(40),
    roles,
    image_digests: Object.fromEntries(roles.map(role => [role, digest])),
    observed_workloads: roles.map((role, index) => ({
      role, uid: uid(index), digest, ready: true, generation: 2, observed_generation: 2,
    })),
  };
}

test('the Case requires its exact deployed source and all observed roles', () => {
  assert.doesNotThrow(() => verifyBinding(binding(), target));
  for (const [change, message] of [
    [value => { value.environment_id = 'staging-02'; }, /staging-01/],
    [value => { value.deployed_source_sha = 'e'.repeat(40); }, /exact Case source/],
    [value => { value.observed_workloads[0].ready = false; }, /false !== true/],
    [value => { value.observed_workloads[0].digest = 'sha256:' + 'f'.repeat(64); }, /strictly equal/],
  ]) {
    const value = binding();
    change(value);
    assert.throws(() => verifyBinding(value, target), message);
  }

  const old = '517e847ffc2679219e21c240efa210fa8571c5f1';
  const value = { ...binding(), deployed_source_sha: old, producer: { source_sha: old } };
  assert.throws(() => verifyBinding(value, old), /historical reuse source/);
});

test('owner readback fails closed on an edit or a different author', () => {
  const comment = {
    id: 123, user: { id: 26139217 }, author_association: 'OWNER',
    issue_url: 'https://api.github.com/repos/BestNathan/nession/issues/5342',
    created_at: '2026-12-15T00:00:00Z', body: 'original readback',
  };
  const pin = [comment.id, createHash('sha256').update(comment.body).digest('hex')];
  assert.equal(ownerComment(comment, pin), comment.body);
  assert.throws(() => ownerComment({ ...comment, body: 'edited' }, pin), /bytes have changed/);
  assert.throws(() => ownerComment({ ...comment, user: { id: 42 } }, pin));
});

test('reclamation binds all six UIDs and the failed attempt ledger to the release', () => {
  const failedJob = 'f43306f7-ec90-4c0e-b65f-4c083872ea34';
  const failedPod = '17e989b7-74f3-41ed-8331-79ebac480747';
  const receipt = {
    schema_version: 1, kind: 'nession_issue_environment_release',
    environment_id: 'staging-01', owner_issue: 5317,
    allocation_id: 'd33cb977-a4c7-477f-bea9-40f4bd9800b2',
    claim_uid: '1db5c367-f619-4795-b7d8-70230c39c4f7', volume_uid: '5bb28700-da22-4469-90d7-e304acd2e09e',
    workloads_removed: true, data_reset: true, access_revoked: true, evidence_retained: true,
    cleanup_job_uid: uid(1), cleanup_pod_uid: uid(2),
    credential_job_uid: uid(3), credential_pod_uid: uid(4),
    superseded_jobs: [{ role: 'cleanup', uid: failedJob }],
  };
  const diagnostics = failedJob + ' failed BackoffLimitExceeded, owned Pod ' + failedPod +
    ' exited 1 after the authenticated deadline';
  const reclamation = uid(1) + ' / ' + uid(2) + '; ' + uid(3) + ' / ' + uid(4) +
    '; ' + failedJob + ' / ' + failedPod + '; all six captured UIDs are absent. ' +
    'Argo reports no remaining Job resources at archive revision 8dc974928b91f4f1335d4b18013ba0570570a3c9. ' +
    'The original shared PVC/PV identities remain Bound and byte-match the before-state.';
  const backing = 'shared PVC/PV plus #4505 staging-02 workload identities match';
  assert.doesNotThrow(() => verifyReclamation(receipt, diagnostics, reclamation, backing));
  assert.throws(() => verifyReclamation({ ...receipt, cleanup_pod_uid: uid(9) }, diagnostics, reclamation, backing));
  assert.throws(() => verifyReclamation({ ...receipt, superseded_jobs: [] }, diagnostics, reclamation, backing), /failed cleanup/);
  assert.throws(() => verifyReclamation(receipt, 'no bounded diagnostics', reclamation, backing));
  assert.throws(() => verifyReclamation(receipt, diagnostics, reclamation.replace('no remaining Job', 'remaining Job'), backing));
});
