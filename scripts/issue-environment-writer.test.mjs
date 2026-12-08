import assert from 'node:assert/strict';
import test from 'node:test';
import {
  planBoundCommentTransaction, planCommentTransaction, planQuiescence, planReconcileTransaction,
  stageReleaseCredentialRevocations,
} from './issue-environment-writer.mjs';

const sha = 'a'.repeat(40);
const original = {
  plan: { action: 'deploy', target_sha: sha, request_id: 'github:comment:54', created_at: '2026-12-08T02:00:00Z' },
  issue: { number: 5028, state: 'open' },
};
const free = () => [{ environment_id: 'staging-01', state: 'free' }];

test('deploy reserves and fences one allocation before artifact work and replay', () => {
  const result = planCommentTransaction(free(), original);
  assert.equal(result.result, 'REQUESTED');
  assert.equal(result.slot.environment_id, 'staging-01');
  assert.equal(result.slot.intent.source_sha, sha);
  assert.equal(planCommentTransaction(result.slots, original).slot, result.slot);
  assert.equal(planCommentTransaction(result.slots, { ...original, issue: { number: 11, state: 'open' } }).result,
    'POOL_FULL');
  assert.throws(() => planCommentTransaction(result.slots, original, {
    snapshot: {}, allocation_id: 'a8b199f9-8eef-4332-8bea-018090c5fe91',
  }), /stale allocation/);
});

test('closed Issue recovery enters fenced release without making cleanup a success', async () => {
  const result = planCommentTransaction(free(), original);
  const closed = async number => ({ number, state: 'closed' });
  const reconciled = await planReconcileTransaction(result.slots, closed);
  assert.equal(reconciled.slots[0].state, 'releasing');
  assert.equal(reconciled.slots[0].allocation_id, result.slot.allocation_id);
  assert.equal((await planReconcileTransaction(reconciled.slots, closed)).slots, reconciled.slots);
  assert.throws(() => planCommentTransaction(reconciled.slots, original, {
    snapshot: {}, allocation_id: result.slot.allocation_id,
  }), /requires an allocated slot/);
  let reads = 0;
  const reopened = async number => ({ number, state: ++reads === 1 ? 'closed' : 'open' });
  assert.equal((await planReconcileTransaction(result.slots, reopened)).slots, result.slots);
});

test('released Issue ownership keeps a durable command watermark across slot reuse', () => {
  const pool = { schema_version: 1, slots: free() };
  const requested = planBoundCommentTransaction(pool, original);
  assert.equal(planBoundCommentTransaction({ ...pool, ...requested }, original).slot, requested.slot);
  const released = { ...pool, last_requests: requested.last_requests };
  assert.throws(() => planBoundCommentTransaction(released, original), /stale/);
  const later = { ...original, plan: { ...original.plan, request_id: 'github:comment:55' } };
  const fresh = planBoundCommentTransaction(released, later);
  assert.notEqual(fresh.slot.allocation_id, requested.slot.allocation_id);
  assert.throws(() => planBoundCommentTransaction({ ...pool, ...fresh }, original), /stale/);
});

test('close and reopen between sweeps fences the prior allocation until cleanup', async () => {
  const requested = planCommentTransaction(free(), original);
  const reopened = {
    ...original,
    plan: { action: 'acquire', request_id: 'github:comment:55', created_at: '2026-12-08T04:01:00Z' },
    issue_epoch: '2026-12-08T04:00:00Z',
  };
  assert.throws(() => planCommentTransaction(requested.slots, { ...original, issue_epoch: reopened.issue_epoch }, {
    snapshot: {}, allocation_id: requested.slot.allocation_id,
  }), /previous Issue lifecycle/);
  assert.equal(planCommentTransaction(requested.slots, reopened).slot.state, 'releasing');
  const reconciled = await planReconcileTransaction(requested.slots,
    async number => ({ number, state: 'open' }), async () => reopened.issue_epoch);
  assert.equal(reconciled.slots[0].allocation_id, requested.slot.allocation_id);
  assert.equal(planCommentTransaction(reconciled.slots, reopened).result, 'RELEASING');
  const next = planCommentTransaction(free(), reopened);
  assert.notEqual(next.slot.allocation_id, requested.slot.allocation_id);
  assert.equal(next.slot.issue_epoch, reopened.issue_epoch);
});

test('release verifies retained proof and can quiesce a failed or interrupted deployment', async () => {
  const { slot } = planCommentTransaction(free(), original);
  const pending = { ...slot, state: 'releasing', desired: { source_sha: sha }, desired_request_id: original.plan.request_id };
  const receipt = {
    record: { source_sha: sha },
    ownership: {
      issue_number: slot.owner_issue, environment_id: slot.environment_id,
      allocation_id: slot.allocation_id, request_id: original.plan.request_id,
    },
  };
  assert.deepEqual(await planQuiescence([pending], async () => []), [slot.environment_id]);
  assert.deepEqual(await planQuiescence([pending], async () => [receipt]), [slot.environment_id]);
  await assert.rejects(planQuiescence([pending], async () => { throw new Error('unverified Store'); }), /unverified Store/);
  assert.deepEqual(await planQuiescence([slot, { ...pending, desired: undefined }],
    async () => assert.fail('no deployment should require evidence')), [slot.environment_id]);
});

test('release stages one revocation for the current allocation and retains both credential fences', () => {
  const { slot } = planCommentTransaction(free(), original);
  const credential_digest = 'sha256:' + 'a'.repeat(64);
  const revocation_digest = 'sha256:' + 'b'.repeat(64);
  const releasing = { ...slot, state: 'releasing', credential_digest };
  const staged = { path: 'sealed-auth.yaml', digest: revocation_digest };
  const stage = options => {
    assert.deepEqual(options, { allocationId: slot.allocation_id, revokeDigest: credential_digest });
    return staged;
  };
  const prepared = stageReleaseCredentialRevocations([releasing], [slot.environment_id], stage);
  assert.deepEqual(prepared.slots, [{ ...releasing, revocation_digest }]);
  assert.deepEqual(prepared.revocations, [{ ...staged, environment_id: slot.environment_id,
    allocation_id: slot.allocation_id }]);
  assert.equal(stageReleaseCredentialRevocations(prepared.slots, [slot.environment_id],
    () => assert.fail('retry must preserve the existing staged revocation')).slots, prepared.slots);
  assert.throws(() => stageReleaseCredentialRevocations([slot], [slot.environment_id], stage), /exact releasing/);
  assert.throws(() => stageReleaseCredentialRevocations([releasing], [slot.environment_id],
    () => ({ ...staged, digest: credential_digest })), /fresh placeholder/);
});
