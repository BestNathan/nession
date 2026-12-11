import assert from 'node:assert/strict';
import test from 'node:test';
import { GHCR, REPOSITORY, ROLES, buildIdentity, snapshotTag } from './ci/snapshot-provenance.mjs';
import {
  ISSUE_ALLOCATION_ID, planClosedIssueReleases as plan, transitionPool as transition,
} from './issue-environment-lifecycle.mjs';
const A = 'a'.repeat(40);
const B = 'b'.repeat(40);
const issue = (number, state = 'open') => ({ number, state });
const free = environment_id => ({ environment_id, state: 'free' });
const request = (id, second) => ({
  id: 'github:comment:' + id,
  created_at: '2026-12-08T02:01:' + second + 'Z',
});

const acquire = (slots, number) => transition(slots, { action: 'acquire', issue: issue(number) });

test('two Issues get the first enabled slots in order, while repeated and full requests preserve ownership', () => {
  const pool = [free('staging-02'), free('staging-01')];
  const first = acquire(pool, 41);
  assert.equal(first.slot.environment_id, 'staging-01');
  assert.match(first.slot.allocation_id, ISSUE_ALLOCATION_ID);
  assert.equal(acquire(first.slots, 41).slot, first.slot);
  const second = acquire(first.slots, 42);
  assert.equal(second.slot.environment_id, 'staging-02');
  assert.equal(acquire(second.slots, 43).result, 'POOL_FULL');
  assert.deepEqual(pool, [free('staging-02'), free('staging-01')]);
});

test('closed Issues and invalid, duplicated or shared slots fail closed', () => {
  const slot = free('staging-01');
  assert.throws(() => transition([slot], {
    action: 'acquire', issue: issue(41, 'closed'),
  }), /open Issue/);
  for (const slots of [[slot, slot], [free('production')], [free('staging')], [free('staging-11')]]) {
    assert.throws(() => acquire(slots, 41), /slot inventory/);
  }
});

test('only the latest exact deploy intent may write, even when a SHA is requested again', () => {
  const first = acquire([free('staging-01')], 41);
  const deploy = { action: 'request-deploy', issue: issue(41), allocation_id: first.slot.allocation_id };
  const initial = transition(first.slots, { ...deploy, source_sha: A, request: request(471, '01') });
  const newer = transition(initial.slots, { ...deploy, source_sha: B, request: request(472, '02') });
  const repeated = transition(newer.slots, { ...deploy, source_sha: A, request: request(473, '03') });
  const apply = { ...deploy, action: 'apply-deploy', source_sha: A, request: request(471, '01') };
  assert.throws(() => transition(repeated.slots, apply), /stale deployment intent/);
  assert.throws(() => transition(repeated.slots, { ...deploy, source_sha: A, request: request(471, '01') }), /stale deployment intent/);
  assert.throws(() => transition(repeated.slots, { ...deploy, source_sha: B, request: request(473, '03') }), /request identity/);
  assert.throws(() => transition(repeated.slots, { ...apply, issue: issue(41, 'closed') }), /open Issue/);
  assert.equal(transition(repeated.slots, { ...deploy, source_sha: A, request: request(473, '03') }).slot, repeated.slot);
  const requireArtifact = { ...apply, request: request(473, '03') };
  assert.throws(() => transition(repeated.slots, requireArtifact), /authenticated snapshot/);
});

test('failed cleanup retains ownership and completed cleanup is fenced across reuse', () => {
  const first = acquire([free('staging-01')], 41);
  const oldAllocation = first.slot.allocation_id;
  const release = { action: 'begin-release', issue: issue(41, 'closed'), allocation_id: oldAllocation };
  const releasing = transition(first.slots, release);
  assert.equal(releasing.slot.state, 'releasing');
  assert.equal(transition(releasing.slots, release).slot, releasing.slot);
  assert.equal(acquire(releasing.slots, 42).result, 'POOL_FULL');
  const complete = { ...release, action: 'complete-release', cleanup: {
    environment_id: 'staging-01', allocation_id: oldAllocation, owner_issue: 41,
    workloads_removed: true, data_reset: true, access_revoked: false, evidence_retained: true,
  } };
  assert.throws(() => transition(releasing.slots, complete), /verified cleanup/);
  assert.equal(releasing.slot.state, 'releasing');
  const done = { ...complete, cleanup: { ...complete.cleanup, access_revoked: true } };
  const empty = transition(releasing.slots, done);
  assert.equal(empty.slot.state, 'free');
  const reopened = transition(empty.slots, { action: 'acquire', issue: issue(41), allocation_id: oldAllocation });
  assert.throws(() => transition(reopened.slots, done), /stale allocation/);
  assert.throws(() => transition(reopened.slots, release), /stale allocation/);
  assert.notEqual(reopened.slot.allocation_id, oldAllocation);
});

test('an authenticated snapshot uses only the registered lane roles and replay keeps the desired state', () => {
  const acquired = acquire([free('staging-01')], 41);
  const allocation_id = acquired.slot.allocation_id;
  const facts = { issue: issue(41), allocation_id, source_sha: A, request: request(474, '04') };
  const requested = transition(acquired.slots, { ...facts, action: 'request-deploy' });
  const build = buildIdentity(A, '96', '14');
  const snapshot = {
    artifact_id: 8152,
    artifact_digest: 'sha256:' + '4'.repeat(64),
    manifest: {
      schema_version: 2, kind: 'nession_build_provenance', repository: REPOSITORY, ...build,
      producer: { workflow_sha: B, run_id: 2, run_attempt: 1 },
      images: Object.fromEntries(ROLES.map((role, index) => [role, {
        tag: snapshotTag(role, build),
        digests: { [GHCR]: 'sha256:' + String(index + 5).repeat(64) },
        platform_digests: { [GHCR]: { amd64: 'sha256:' + 'a'.repeat(64), arm64: 'sha256:' + 'b'.repeat(64) } },
      }])),
    },
  };
  const apply = { ...facts, action: 'apply-deploy', snapshot };
  const applied = transition(requested.slots, apply);
  assert.equal(applied.slot.desired.source_sha, A);
  assert.deepEqual(applied.slot.applied_sources, [A]);
  assert.equal(applied.slot.desired.manifest_artifact_id, snapshot.artifact_id);
  assert.deepEqual(Object.keys(applied.slot.desired.image_digests), ['agent', 'server', 'ui']);
  assert.equal(transition(applied.slots, apply).result, 'ALREADY_APPLIED');
  const competing = { ...snapshot, artifact_id: snapshot.artifact_id + 1 };
  assert.throws(() => transition(applied.slots, { ...apply, snapshot: competing }), /different snapshot/);
  const malformed = structuredClone(snapshot);
  delete malformed.manifest.images.agent;
  assert.throws(() => transition(requested.slots, { ...apply, snapshot: malformed }), /every image role/);
  const closed = { action: 'begin-release', issue: issue(41), allocation_id, closed_issue_only: true };
  assert.throws(() => transition(applied.slots, closed), /requires a closed Issue/);
  const releasing = transition(applied.slots, { ...closed, issue: issue(41, 'closed') });
  assert.equal(releasing.slot.desired, applied.slot.desired);
  assert.throws(() => transition(releasing.slots, apply), /requires an allocated slot/);

  const nextBuild = buildIdentity(B, '96', '14');
  const nextSnapshot = { ...snapshot, artifact_id: snapshot.artifact_id + 1,
    manifest: { ...snapshot.manifest, ...nextBuild,
      images: Object.fromEntries(ROLES.map(role => [role,
        { ...snapshot.manifest.images[role], tag: snapshotTag(role, nextBuild) }])),
    },
  };
  const nextFacts = { ...facts, source_sha: B, request: request(475, '05') };
  const followup = transition(applied.slots, { ...nextFacts, action: 'request-deploy' });
  const redeployed = transition(followup.slots, { ...nextFacts, action: 'apply-deploy', snapshot: nextSnapshot });
  assert.deepEqual(redeployed.slot.applied_sources, [A, B]);
  assert.equal(redeployed.slot.allocation_id, allocation_id);
});

test('a role-selective deploy retains the prior authenticated component identity', () => {
  const acquired = acquire([free('staging-01')], 41);
  const allocation_id = acquired.slot.allocation_id;
  const buildAt = (sha, offset) => {
    const build = buildIdentity(sha, '96', '14');
    return {
      artifact_id: 8152 + offset,
      artifact_digest: 'sha256:' + String(4 + offset).repeat(64),
      manifest: {
        schema_version: 2, kind: 'nession_build_provenance', repository: REPOSITORY, ...build,
        producer: { workflow_sha: B, run_id: 2 + offset, run_attempt: 1 },
        images: Object.fromEntries(ROLES.map((role, index) => [role, {
          tag: snapshotTag(role, build),
          digests: { [GHCR]: 'sha256:' + String((index + 5 + offset) % 10).repeat(64) },
          platform_digests: { [GHCR]: { amd64: 'sha256:' + 'a'.repeat(64), arm64: 'sha256:' + 'b'.repeat(64) } },
        }])),
      },
    };
  };
  const baselineFacts = { issue: issue(41), allocation_id, source_sha: A, request: request(480, '10') };
  const baselineRequested = transition(acquired.slots, { ...baselineFacts, action: 'request-deploy' });
  const baselineSnapshot = buildAt(A, 0);
  const baselined = transition(baselineRequested.slots,
    { ...baselineFacts, action: 'apply-deploy', snapshot: baselineSnapshot });
  assert.equal(baselined.slot.desired.updated_roles, undefined);
  assert.equal(baselined.slot.desired.components, undefined);

  const selectiveFacts = { issue: issue(41), allocation_id, source_sha: B, request: request(481, '11') };
  assert.throws(() => transition(baselined.slots, {
    ...selectiveFacts, action: 'request-deploy', roles: ['worker'],
  }), /deployment roles are invalid/);
  assert.throws(() => transition(baselined.slots, {
    ...selectiveFacts, action: 'request-deploy', roles: ['server', 'server'],
  }), /deployment roles are invalid/);
  const requested = transition(baselined.slots, {
    ...selectiveFacts, action: 'request-deploy', roles: ['server'],
  });
  assert.deepEqual(requested.slot.intent.roles, ['server']);
  const snapshot = buildAt(B, 1);
  const apply = { ...selectiveFacts, action: 'apply-deploy', snapshot, roles: ['server'] };
  const applied = transition(requested.slots, apply);
  assert.deepEqual(applied.slot.desired.updated_roles, ['server']);
  assert.deepEqual(Object.keys(applied.slot.desired.components), ['agent', 'server', 'ui']);
  assert.equal(applied.slot.desired.components.server.source_sha, B);
  assert.equal(applied.slot.desired.components.server.artifact_id, snapshot.artifact_id);
  assert.equal(applied.slot.desired.components.agent.source_sha, A);
  assert.equal(applied.slot.desired.components.agent.artifact_id, baselineSnapshot.artifact_id);
  assert.equal(applied.slot.desired.components.ui.artifact_id, baselineSnapshot.artifact_id);
  assert.equal(applied.slot.desired.image_digests.agent, applied.slot.desired.components.agent.image_digest);
  assert.equal(applied.slot.desired.image_digests.server, snapshot.manifest.images.server.digests[GHCR]);
  assert.deepEqual(applied.slot.applied_sources, [A, B]);
  assert.equal(transition(applied.slots, apply).result, 'ALREADY_APPLIED');
  // Reusing the same request with the other role set is a different intent.
  assert.throws(() => transition(applied.slots, { ...apply, roles: ['agent'] }),
    /stale deployment intent/);
  // A second selective update keeps the last selected role on its identity and
  // moves the newly selected one.
  const thirdFacts = { issue: issue(41), allocation_id, source_sha: B, request: request(482, '12') };
  const thirdRequested = transition(applied.slots, {
    ...thirdFacts, action: 'request-deploy', roles: ['agent'],
  });
  const thirdSnapshot = buildAt(B, 2);
  const thirdApplied = transition(thirdRequested.slots, {
    ...thirdFacts, action: 'apply-deploy', snapshot: thirdSnapshot, roles: ['agent'],
  });
  assert.deepEqual(thirdApplied.slot.desired.updated_roles, ['agent']);
  assert.equal(thirdApplied.slot.desired.components.agent.artifact_id, thirdSnapshot.artifact_id);
  assert.equal(thirdApplied.slot.desired.components.server.artifact_id, snapshot.artifact_id);
  assert.equal(thirdApplied.slot.desired.components.ui.artifact_id, baselineSnapshot.artifact_id);
  // Rollback: the Server returns to its own prior verified artifact (the
  // baseline build) while every retained role keeps its identity exactly.
  // The updated Server may share a retained role's artifact; its identity is
  // never inferred from the retained Agent's source SHA.
  const rollbackFacts = { issue: issue(41), allocation_id, source_sha: A, request: request(483, '13') };
  const rollbackRequested = transition(thirdApplied.slots, {
    ...rollbackFacts, action: 'request-deploy', roles: ['server'],
  });
  const rollbackApplied = transition(rollbackRequested.slots, {
    ...rollbackFacts, action: 'apply-deploy', snapshot: baselineSnapshot, roles: ['server'],
  });
  assert.deepEqual(rollbackApplied.slot.desired.updated_roles, ['server']);
  assert.equal(rollbackApplied.slot.desired.source_sha, A);
  assert.equal(rollbackApplied.slot.desired.manifest_artifact_id, baselineSnapshot.artifact_id);
  assert.equal(rollbackApplied.slot.desired.components.server.artifact_id, baselineSnapshot.artifact_id);
  assert.equal(rollbackApplied.slot.desired.components.server.source_sha, A);
  assert.equal(rollbackApplied.slot.desired.components.agent.artifact_id, thirdSnapshot.artifact_id);
  assert.equal(rollbackApplied.slot.desired.components.ui.artifact_id, baselineSnapshot.artifact_id);
  assert.deepEqual(rollbackApplied.slot.applied_sources, [A, B]);
  // The stored rollback state is a valid pool, not only a transition result.
  assert.equal(transition(rollbackApplied.slots, { action: 'status', issue: issue(41) }).result,
    'allocated');
});

test('reconciliation finds missed closes and rechecks the Issue and allocation before releasing', async () => {
  const first = acquire([free('staging-01'), free('staging-02')], 41);
  const second = acquire(first.slots, 42);
  const { allocation_id } = first.slot;
  const [release] = await plan(second.slots, async number => issue(number, number === 41 ? 'closed' : 'open'));
  assert.deepEqual(release, { owner_issue: 41, allocation_id, environment_id: 'staging-01' });
  const action = { action: 'begin-release', allocation_id: release.allocation_id, closed_issue_only: true };
  assert.throws(() => transition(second.slots, { ...action, issue: issue(41) }), /requires a closed Issue/);
  const releasing = transition(second.slots, { ...action, issue: issue(41, 'closed') });
  assert.deepEqual(await plan(releasing.slots, async number => issue(number, number === 41 ? 'closed' : 'open')), [release]);
  assert.deepEqual(await plan(releasing.slots, async number => issue(number)), [release]);
  assert.equal(transition(releasing.slots, { ...action, issue: issue(41) }).slot, releasing.slot);
  await assert.rejects(() => plan(second.slots, async () => issue(999, 'closed')), /verified Issue/);
});
