// Append-only Quality policy state. Callers authenticate review and execution
// evidence before submitting records. This store owns replay and Git ref CAS.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { digest as sealPayload, repositoryGit } from '../../gates/lib/impact.mjs';
import { inspectBundle } from './quality-plan-bundle.mjs';
import { automaticPolicyClasses } from './quality-policy-eligibility.mjs';

const registryBranch = 'quality-policy-state';
export const registryRef = 'refs/heads/' + registryBranch;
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

function validateBootstrapHealth(health, policy) {
  assert.equal(health.source,policy.revision,'bootstrap health source differs from the initial policy');
  for (const field of ['run','attempt','job','artifact']) {
    assert.ok(Number.isSafeInteger(health[field]) && health[field]>0,'invalid bootstrap health '+field);
  }
  assert.match(health.artifactDigest,/^sha256:[a-f0-9]{64}$/,'invalid bootstrap health artifact digest');
  assert.match(health.planDigest,digest,'invalid bootstrap health plan digest');
  assert.ok(Number.isSafeInteger(health.selected) && health.selected>=0,'invalid bootstrap Gate count');
  assert.equal(health.executed,health.selected,'incomplete bootstrap Gate execution');
}

function nextState(state, record, parent) {
  assert.equal(record.schemaVersion, 1, 'unsupported registry schema');
  if (!state) {
    assert.equal(record.operation, 'bootstrap', 'registry requires explicit bootstrap');
    validatePolicy(record.policy);
    if (record.health) validateBootstrapHealth(record.health,record.policy);
    return {active:record.policy,lastKnownGood:record.policy,healthy:true,reviews:new Set(),
      stages:[], enrollment:null,
      ...(record.health && {bootstrapHealth:record.health})};
  }
  if (record.operation === 'enroll-automatic') {
    assert.equal(state.enrollment,null,'automatic publication is already enrolled');
    assert.equal(record.previous,parent,'enrollment does not bind Registry parent');
    assert.match(record.control,sha);
    validatePolicy(record.policy);
    assert.equal(record.control,record.policy.revision,'enrollment must select protected Main');
    assert.match(record.run,/^[1-9]\d*$/);
    assert.match(record.qualificationDigest,digest);
    return {...state,active:record.policy,lastKnownGood:state.healthy?state.active:state.lastKnownGood,healthy:false,
      enrollment:{control:record.control,manifest:record.policy.manifest,run:record.run}};
  }
  if (record.operation === 'stage-automatic') {
    assert.ok(state.enrollment,'automatic publication is not enrolled');
    assert.equal(record.previous,parent,'staged qualification does not bind Registry parent');
    assert.deepEqual(record.expectedActive,state.active,'stale staged baseline');
    validatePolicy(record.policy);
    assert.match(record.control,sha);
    assert.match(record.qualificationDigest,digest);
    assert.ok(Number.isFinite(Date.parse(record.qualifiedAt)),'invalid qualification time');
    assert.match(record.artifactDigest,/^sha256:[0-9a-f]{64}$/);
    for (const field of ['pr','run','attempt','artifact']) {
      assert.ok(Number.isSafeInteger(record[field]) && record[field]>0,'invalid qualification '+field);
    }
    assert.ok(automaticPolicyClasses.includes(record.classification) || record.classification==='owner-review',
      'unknown Quality qualification class');
    if (record.classification==='owner-review') {
      const {approval}=record;
      assert.equal(approval.source,record.policy.revision);
      assert.ok(Number.isSafeInteger(approval.id) && approval.id>0);
      assert.ok(Number.isSafeInteger(approval.actor) && approval.actor>0);
      assert.ok(Number.isFinite(Date.parse(approval.reviewedAt)));
    }
    assert.ok(!state.stages.some(stage => stage.control===record.control &&
      stage.policy.revision===record.policy.revision),'replayed automatic qualification');
    return {...state,stages:[...state.stages,record]};
  }
  if (record.operation === 'discard-automatic') {
    assert.equal(record.previous,parent,'rollback does not bind Registry parent');
    assert.ok(state.enrollment,'rollback requires an enrolled Registry');
    assert.match(record.control,sha);
    assert.match(record.candidate,sha);
    assert.match(record.run,/^[1-9][0-9]*$/);
    assert.ok(state.stages.some(stage=>stage.policy.revision===record.candidate),'staged policy already discarded');
    return {...state,stages:[],recovery:{control:record.control,revision:record.candidate}};
  }
  if (record.operation === 'activate-automatic') {
    assert.equal(record.previous,parent,'automatic activation does not bind Registry parent');
    const stage=state.stages.find(item=>item.control===record.control &&
      item.policy.revision===record.policy.revision);
    assert.ok(stage,'automatic activation has no prepared qualification');
    assert.deepEqual(record.policy,stage.policy,'automatic activation manifest differs from qualification');
    assert.deepEqual(stage.expectedActive,state.active,'stale automatic activation baseline');
    validateBootstrapHealth(record.health,{revision:record.merge});
    assert.match(record.merge,sha);
    assert.equal(record.health.registry.commit,parent,'activation must bind the qualified Registry pin');
    return {...state,active:record.policy,lastKnownGood:state.healthy?state.active:state.lastKnownGood,
      healthy:true,stages:[],recovery:null};
  }
  if (record.operation === 'health') {
    assert.deepEqual(record.policy,state.active,'health does not match active policy');
    assert.equal(state.healthy,false,'active policy already has a health observation');
    assert.match(record.source,sha,'invalid health source');
    assert.match(record.digest,digest,'invalid health digest');
    if (record.receipt) {
      assert.equal(record.receipt.publicationCommit,parent,'health receipt does not bind registry parent');
      assert.equal(record.receipt.source,record.source,'health receipt does not bind source');
      assert.deepEqual(record.receipt.policy,record.policy,'health receipt does not bind policy');
      assert.equal(sealPayload(record.receipt),record.digest,'health receipt digest mismatch');
    }
    return {...state,healthy:true};
  }

  const {review, qualification} = record;
  const request = review.request;
  assert.ok(['activate','recover','rollback'].includes(request.operation), 'invalid policy operation');
  assert.equal(record.operation, request.operation, 'registry operation does not match review');
  assert.match(review.digest,digest,'invalid review digest');
  assert.match(qualification.digest,digest,'invalid qualification digest');
  assert.deepEqual(qualification.request, request, 'qualification request does not match review');
  if (Object.hasOwn(request,'registryCommit')) {
    assert.equal(request.registryCommit,parent,'transition review does not bind registry parent');
  }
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
  return {...state,active:request.policy,lastKnownGood,healthy:false,stages:[],recovery:null,reviews:new Set([...state.reviews,review.digest])};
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

export function bootstrapRegistry(root, policy, health) {
  const record = {schemaVersion:1,operation:'bootstrap',policy,...(health && {health})};
  nextState(null,record);
  return moveRef(root,'0'.repeat(40),null,record);
}

// Reconstruct state from a pinned registry commit. A caller that is admitting
// new work may use the current ref and persist the returned commit with its run.
export function verifyBootstrapForPublication(root, commit, expectedBlob) {
  assert.match(commit,sha,'invalid bootstrap commit');
  assert.match(expectedBlob,sha,'invalid approved bootstrap record');
  assert.equal(readGit(root,['rev-parse','--verify',registryRef]),commit,'local registry ref differs from bootstrap');
  assert.equal(readGit(root,['show','-s','--format=%P',commit]),'','bootstrap must have no Git parent');
  assert.equal(readGit(root,['ls-tree',commit]),'100644 blob '+expectedBlob+'\t'+recordFile,
    'bootstrap does not match the approved bootstrap record');
  const {bootstrapHealth}=loadRegistry(root,commit);
  assert.ok(bootstrapHealth,'missing authenticated bootstrap health receipt');
  return expectedBlob;
}

export function loadRegistry(root, bootstrap, pinned, expectedTip) {
  const tip = readGit(root,['rev-parse','--verify',registryRef]);
  if (expectedTip) assert.equal(tip,expectedTip,'registry ref changed during fetch');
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
    state = nextState(state, JSON.parse(readGit(root,['show',revision+':'+recordFile])),previous);
    previous = revision;
  }
  return {...state,commit};
}

// The protected control passes the GitHub branch response and fetched objects.
// A replay can select an ancestor of the same validated registry tip.
export function readProtectedRegistry(root, bootstrap, branch, pinned) {
  assert.equal(branch.name,registryBranch,'unexpected registry branch');
  assert.equal(branch.protected,true,'Quality registry branch is not protected');
  const tip = branch.commit?.sha;
  assert.match(tip,sha,'invalid protected registry tip');
  const {commit,active,lastKnownGood,healthy,bootstrapHealth} = loadRegistry(root,bootstrap,pinned,tip);
  assert.ok(bootstrapHealth,'missing bootstrap health receipt');
  assert.equal(inspectBundle(root,active.revision).manifestDigest,active.manifest,'active policy manifest mismatch');
  return {registryCommit:commit,active,lastKnownGood,healthy,bootstrapHealth};
}

// A staged policy applies only to its exact two-parent merge on protected Main.
export function stagedPolicyOnMain(root,state,control) {
  if (!state.stages.length) return null;
  assert.match(control,sha);
  const byParents=new Map(state.stages.map(stage=>[stage.control+' '+stage.policy.revision,stage]));
  const merges=readGit(root,['log','--first-parent','--merges','--format=%H %P',state.enrollment.control+'..'+control]);
  for (const line of merges.split('\n')) {
    const [merge,...parents]=line.split(' ');
    const stage=byParents.get(parents.join(' '));
    if (stage) {
      assert.equal(readGit(root,['rev-parse',merge+'^{tree}']),
        readGit(root,['rev-parse',stage.policy.revision+'^{tree}']),'staged merge tree mismatch');
      assert.equal(inspectBundle(root,stage.policy.revision).manifestDigest,stage.policy.manifest,'staged manifest mismatch');
      return {stage,merge};
    }
  }
  return null;
}

export function pinQualityRun(root, {bootstrap,branch,identity,attempt,previous,control}) {
  const {repository,event,source,runId} = identity;
  assert.equal(repository,'BestNathan/nession','unexpected Quality registry repository');
  assert.ok(['pull_request','push'].includes(event),'unexpected Quality registry event');
  assert.match(source,sha,'invalid Quality registry source');
  assert.match(runId,/^[1-9]\d*$/,'invalid Quality registry run ID');
  assert.match(attempt,/^[1-9]\d*$/,'invalid Quality registry attempt');
  if (attempt==='1') assert.equal(previous,undefined,'first attempt cannot reuse a registry pin');
  else assert.ok(previous,'missing original registry pin');

  const sourceIdentity = {repository,event,source,runId};
  if (previous) {
    const {pinDigest,...payload}=previous;
    assert.equal(pinDigest,sealPayload(payload),'registry pin seals differ');
    assert.deepEqual(previous.identity,sourceIdentity,'registry pin belongs to a different run source');
  }
  const anchor = previous?.bootstrap ?? bootstrap;
  const {registryCommit,active} = readProtectedRegistry(root,anchor,branch,previous?.registryCommit);
  const state=loadRegistry(root,anchor,registryCommit);
  const protectedControl=previous?.control ?? (!previous && state.stages.length ? (event==='push'?source:control) : undefined);
  const selected=protectedControl ? stagedPolicyOnMain(root,state,protectedControl) : null;
  const payload = {schemaVersion:1,kind:'quality-registry-pin',identity:sourceIdentity,
    bootstrap:anchor,registryCommit,policy:selected?.stage.policy ?? active,
    ...(selected && {control:protectedControl})};
  const pin = {...payload,pinDigest:sealPayload(payload)};
  if (previous) assert.deepEqual(pin,previous,'registry policy differs from original pin');
  return pin;
}

function appendRecord(root, bootstrap, expectedCommit, record) {
  const state = loadRegistry(root,bootstrap);
  assert.equal(state.commit,expectedCommit,'stale registry revision');
  if (record.operation==='activate-automatic') {
    const selected=stagedPolicyOnMain(root,state,record.merge);
    assert.equal(selected?.merge,record.merge,'activation requires its exact staged merge');
    assert.deepEqual(selected.stage.policy,record.policy,'activation differs from the staged merge policy');
  }
  const next = nextState(state,record,state.commit);
  return {...next,commit:moveRef(root,state.commit,state.commit,record)};
}

export function appendPolicyTransition(root, bootstrap, expectedCommit, evidence) {
  const {review, qualification} = evidence;
  return appendRecord(root,bootstrap,expectedCommit,{
    schemaVersion:1, operation:review.request.operation, review, qualification,
  });
}

export function appendAutomaticRecord(root,bootstrap,expectedCommit,record) {
  assert.ok(['enroll-automatic','stage-automatic','activate-automatic','discard-automatic'].includes(record.operation));
  return appendRecord(root,bootstrap,expectedCommit,{...record,schemaVersion:1,previous:expectedCommit});
}

export function appendPolicyHealth(root, bootstrap, expectedCommit, health) {
  const {policy,source,digest,receipt} = health;
  return appendRecord(root,bootstrap,expectedCommit,
    {schemaVersion:1,operation:'health',policy,source,digest,...(receipt && {receipt})});
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (process.argv[2] === 'pin-run') {
    const [, root, branchPath, bootstrap, previousPath] = process.argv.slice(2);
    assert.ok([6,7].includes(process.argv.length),
      'usage: quality-policy-registry.mjs pin-run ROOT BRANCH_JSON BOOTSTRAP_SHA [PREVIOUS_JSON]');
    const branch = JSON.parse(fs.readFileSync(branchPath,'utf8'));
    const previous = previousPath ? JSON.parse(fs.readFileSync(previousPath,'utf8')) : undefined;
    const {GITHUB_REPOSITORY:repository,GITHUB_EVENT_NAME:event,QUALITY_REGISTRY_SOURCE:source,REGISTRY_CONTROL:control,
      GITHUB_RUN_ID:runId,GITHUB_RUN_ATTEMPT:attempt} = process.env;
    console.log(JSON.stringify(pinQualityRun(root,{bootstrap,branch,identity:{repository,event,source,runId},attempt,previous,control})));
  } else if (process.argv[2] === 'read-protected') {
    const [, root, bootstrap, branchPath, pinned] = process.argv.slice(2);
    assert.ok([6,7].includes(process.argv.length),
      'usage: quality-policy-registry.mjs read-protected ROOT BOOTSTRAP_SHA BRANCH_JSON [PINNED_REGISTRY_SHA]');
    const branch = JSON.parse(fs.readFileSync(branchPath,'utf8'));
    console.log(JSON.stringify(readProtectedRegistry(root,bootstrap,branch,pinned)));
  } else {
    assert.ok([4,5].includes(process.argv.length),'usage: quality-policy-registry.mjs ROOT BOOTSTRAP_SHA [PINNED_REGISTRY_SHA]');
    const [root, bootstrap, pinned] = process.argv.slice(2);
    const {commit, active, lastKnownGood, healthy, enrollment} = loadRegistry(root,bootstrap,pinned);
    console.log(JSON.stringify({registryCommit:commit,active,lastKnownGood,healthy,automaticEnrolled:!!enrollment}));
  }
}
