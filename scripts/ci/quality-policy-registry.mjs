// Append-only Quality policy state. Callers authenticate review and execution
// evidence before submitting records. This store owns replay and Git ref CAS.
import assert from 'node:assert/strict';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { repositoryGit } from '../../gates/lib/impact.mjs';

export const registryRef = 'refs/heads/quality-policy-state';
const sha = /^[a-f0-9]{40}$/;
const digest = /^[a-f0-9]{64}$/;
const recordFile = 'quality-policy.json';

function readGit(root, args, bytes) {
  return repositoryGit(root, args, bytes).toString('utf8').trimEnd();
}

function validatePolicy(policy) {
  assert.deepEqual(Object.keys(policy).sort(), ['manifest', 'revision']);
  assert.match(policy.revision, sha, 'invalid policy revision');
  assert.match(policy.manifest, digest, 'invalid policy manifest');
}

function nextState(state, record) {
  assert.equal(record.schemaVersion, 1, 'unsupported registry schema');
  if (!state) {
    assert.equal(record.operation, 'bootstrap', 'registry requires explicit bootstrap');
    validatePolicy(record.policy);
    return {active:record.policy, lastKnownGood:record.policy, healthy:true, reviews:new Set()};
  }
  if (record.operation === 'health') {
    assert.deepEqual(record.policy,state.active,'health does not match active policy');
    assert.equal(state.healthy,false,'active policy already has a health observation');
    assert.match(record.source,sha,'invalid health source');
    assert.match(record.digest,digest,'invalid health digest');
    return {...state,healthy:true};
  }

  const {review, qualification} = record;
  const request = review.request;
  assert.ok(['activate','recover','rollback'].includes(request.operation), 'invalid policy operation');
  assert.equal(record.operation, request.operation, 'registry operation does not match review');
  assert.match(review.digest,digest,'invalid review digest');
  assert.match(qualification.digest,digest,'invalid qualification digest');
  assert.deepEqual(qualification.request, request, 'qualification request does not match review');
  assert.ok(!state.reviews.has(review.digest),'replayed review');
  validatePolicy(request.expectedActive);
  validatePolicy(request.policy);
  assert.match(request.source,sha,'invalid qualified source revision');
  assert.deepEqual(request.expectedActive,state.active,'stale active policy');
  assert.notEqual(request.policy.revision,state.active.revision,'policy already active');
  if (request.operation === 'rollback') {
    assert.deepEqual(request.policy,state.lastKnownGood,'rollback must target the last known good policy');
  }
  const lastKnownGood = request.operation === 'rollback'
    ? request.policy
    : state.healthy ? state.active : state.lastKnownGood;
  return {active:request.policy,lastKnownGood,healthy:false,reviews:new Set([...state.reviews,review.digest])};
}

function moveRef(root, previous, parent, record) {
  const blob = readGit(root, ['hash-object','-w','--stdin'], JSON.stringify(record)+'\n');
  const tree = readGit(root, ['mktree'], '100644 blob '+blob+'\t'+recordFile+'\n');
  const args = ['commit-tree',tree];
  if (parent) args.push('-p',parent);
  const commit = readGit(root,args,'Quality policy '+record.operation+'\n');
  try {
    readGit(root,['update-ref','--no-deref',registryRef,commit,previous]);
  } catch (error) {
    throw new Error('unable to compare and swap Quality registry ref',{cause:error});
  }
  return commit;
}

export function bootstrapRegistry(root, policy) {
  const record = {schemaVersion:1,operation:'bootstrap',policy};
  nextState(null,record);
  return moveRef(root,'0'.repeat(40),null,record);
}

// Reconstruct state from a pinned registry commit. A caller that is admitting
// new work may use the current ref and persist the returned commit with its run.
export function loadRegistry(root, bootstrap, pinned) {
  const tip = readGit(root,['rev-parse','--verify',registryRef]);
  const commit = pinned ?? tip;
  assert.match(bootstrap,sha,'invalid bootstrap anchor');
  assert.match(commit,sha,'invalid registry revision');
  if (pinned) {
    try {
      readGit(root,['merge-base','--is-ancestor',pinned,tip]);
    } catch (error) {
      throw new Error('pinned revision is outside the live registry history',{cause:error});
    }
  }
  const history = readGit(root,['rev-list','--reverse','--parents',commit]).split('\n');
  assert.equal(history[0],bootstrap,'incorrect registry bootstrap anchor');
  let previous, state;
  for (const line of history) {
    const [revision,...parents] = line.split(' ');
    assert.deepEqual(parents,previous?[previous]:[],'registry history is not append-only');
    const entry = readGit(root,['ls-tree',revision]);
    assert.match(entry,/^100644 blob [a-f0-9]{40}\tquality-policy\.json$/,'invalid registry tree');
    state = nextState(state, JSON.parse(readGit(root,['show',revision+':'+recordFile])));
    previous = revision;
  }
  return {...state,commit};
}

function appendRecord(root, bootstrap, expectedCommit, record) {
  const state = loadRegistry(root,bootstrap);
  assert.equal(state.commit,expectedCommit,'stale registry revision');
  const next = nextState(state,record);
  return {...next,commit:moveRef(root,state.commit,state.commit,record)};
}

export function appendPolicyTransition(root, bootstrap, expectedCommit, evidence) {
  const {review, qualification} = evidence;
  return appendRecord(root,bootstrap,expectedCommit,{
    schemaVersion:1, operation:review.request.operation, review, qualification,
  });
}

export function appendPolicyHealth(root, bootstrap, expectedCommit, health) {
  const {policy, source, digest} = health;
  return appendRecord(root,bootstrap,expectedCommit,{schemaVersion:1,operation:'health',policy,source,digest});
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  assert.ok([4,5].includes(process.argv.length),'usage: quality-policy-registry.mjs ROOT BOOTSTRAP_SHA [PINNED_REGISTRY_SHA]');
  const [root, bootstrap, pinned] = process.argv.slice(2);
  const {commit, active, lastKnownGood, healthy} = loadRegistry(root,bootstrap,pinned);
  console.log(JSON.stringify({registryCommit:commit,active,lastKnownGood,healthy}));
}
