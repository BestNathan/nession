// Append-only Quality policy state. Callers authenticate review and execution
// evidence before submitting records. This store owns replay and Git ref CAS.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {execFileSync} from 'node:child_process';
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
      item.policy.revision===(record.qualifiedPolicy??record.policy).revision);
    assert.ok(stage,'automatic activation has no prepared qualification');
    assert.deepEqual(record.qualifiedPolicy??record.policy,stage.policy,'automatic activation manifest differs from qualification');
    if (record.qualifiedPolicy) {
      validatePolicy(record.policy);
      assert.equal(record.policy.revision,record.merge,'squash policy must name protected Main');
      assert.notEqual(record.policy.revision,record.qualifiedPolicy.revision,'invalid squash policy mapping');
    }
    assert.deepEqual(stage.expectedActive,state.active,'stale automatic activation baseline');
    if (record.healthSource!==undefined) {
      assert.ok(record.qualifiedPolicy,'only a squash recovery can use a later health source');
      assert.match(record.healthSource,sha);
      assert.notEqual(record.healthSource,record.merge,'redundant squash health source');
    }
    validateBootstrapHealth(record.health,{revision:record.healthSource??record.merge});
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

// The protected Registry stage already authenticates the candidate and its
// owner/preflight receipt. For squash, additionally authenticate GitHub's exact
// merged PR mapping, first-parent base and full Git tree. The effective policy
// is the protected Main commit, not the now-unreachable PR head.
export function readMergedQualityPr(prNumber) {
  assert.ok(Number.isSafeInteger(prNumber)&&prNumber>0);
  return JSON.parse(execFileSync('gh',['api','--method','GET','repos/BestNathan/nession/pulls/'+prNumber],
    {encoding:'utf8',timeout:30000,maxBuffer:2*1024*1024}));
}

// The merged-PR mapping names the PR, but only GitHub's commit association
// proves that the protected Main commit itself was produced by that exact PR.
export function readAssociatedQualityPrs(merge) {
  assert.match(merge,sha,'invalid staged squash commit');
  return JSON.parse(execFileSync('gh',['api','--method','GET','repos/BestNathan/nession/commits/'+merge+'/pulls'],
    {encoding:'utf8',timeout:30000,maxBuffer:2*1024*1024}));
}

export function stagedPolicyOnMain(root,state,control,{readPr,readCommitPulls,fetchCandidate}={}) {
  if (!state.stages.length) return null;
  assert.match(control,sha);
  const commits=readGit(root,['log','--first-parent','--format=%H %P',state.enrollment.control+'..'+control])
    .split('\n').filter(Boolean).map(line=>{
      const [commit,...parents]=line.split(' ');
      return {commit,parents};
    });
  // Exact two-parent merges stay authoritative. Resolve every legacy match in
  // the first-parent range before considering squash candidates so a later
  // squash can never shadow an exact staged merge on protected Main.
  for (const {commit:merge,parents} of commits) {
    if (parents.length!==2) continue;
    const direct=state.stages.filter(stage=>parents[0]===stage.control&&parents[1]===stage.policy.revision);
    assert.ok(direct.length<=1,'ambiguous staged merge');
    if (!direct.length) continue;
    const [stage]=direct;
    assert.equal(readGit(root,['rev-parse',merge+'^{tree}']),
      readGit(root,['rev-parse',stage.policy.revision+'^{tree}']),'staged merge tree mismatch');
    assert.equal(inspectBundle(root,stage.policy.revision).manifestDigest,stage.policy.manifest,'staged manifest mismatch');
    return {stage,merge,policy:stage.policy};
  }
  if (!readPr) return null;
  // A squash-merged stage is recoverable only through GitHub's exact merged PR
  // mapping, the staged control as its only parent, and identical policy trees.
  const squashes=[];
  for (const {commit:merge,parents} of commits) {
    if (parents.length!==1) continue;
    const candidates=state.stages.filter(stage=>stage.control===parents[0]);
    const matched=candidates.filter(stage=>{
      const pr=readPr(stage.pr);
      if (pr.merged!==true || pr.merge_commit_sha!==merge) return false;
      assert.equal(pr.number,stage.pr,'staged squash PR mismatch');
      assert.equal(pr.base?.repo?.full_name,'BestNathan/nession');
      assert.equal(pr.head?.repo?.full_name,'BestNathan/nession');
      assert.equal(pr.base.ref,'main');
      assert.equal(pr.base.sha,stage.control,'staged squash base mismatch');
      assert.equal(pr.head.sha,stage.policy.revision,'staged squash candidate mismatch');
      return true;
    });
    assert.ok(matched.length<=1,'ambiguous staged squash');
    if (!matched.length) continue;
    const [stage]=matched;
    // The merged-PR mapping names the stage's PR, but a replayed or foreign
    // association must never stand in for the protected Main commit. The
    // commit association endpoint must name exactly this PR, base, source and
    // merge; any competing association fails closed.
    assert.equal(typeof readCommitPulls,'function','staged squash requires commit PR associations');
    const associated=readCommitPulls(merge);
    assert.ok(Array.isArray(associated),'invalid staged squash PR associations');
    assert.equal(associated.length,1,'staged squash commit has no unique merged PR association');
    const [association]=associated;
    assert.ok(association.number===stage.pr && association.merged_at!=null &&
      association.merge_commit_sha===merge && association.base?.sha===stage.control &&
      association.head?.sha===stage.policy.revision,
    'staged squash commit has no unique merged PR association');
    squashes.push({stage,merge});
  }
  assert.ok(squashes.length<=1,'ambiguous staged squash');
  if (!squashes.length) return null;
  const [{stage,merge}]=squashes;
  try { readGit(root,['cat-file','-e',stage.policy.revision+'^{commit}']); }
  catch (error) {
    if (!fetchCandidate) throw error;
    fetchCandidate(root,stage.policy.revision);
    readGit(root,['cat-file','-e',stage.policy.revision+'^{commit}']);
  }
  assert.equal(readGit(root,['rev-parse',merge+'^{tree}']),
    readGit(root,['rev-parse',stage.policy.revision+'^{tree}']),'staged squash tree mismatch');
  const candidate=inspectBundle(root,stage.policy.revision), actual=inspectBundle(root,merge);
  assert.equal(candidate.manifestDigest,stage.policy.manifest,'staged manifest mismatch');
  assert.equal(actual.tree,candidate.tree,'staged squash tree mismatch');
  assert.deepEqual(actual.objects,candidate.objects,'staged squash policy objects mismatch');
  return {stage,merge,policy:{revision:merge,manifest:actual.manifestDigest}};
}

// A failed initial push must never be relabelled or replayed with a different
// pin. A fresh Main push may qualify the staged squash only if it is on the
// same first-parent history and all protected bundle objects are unchanged.
export function assertSquashHealthSource(root,merge,source) {
  for (const revision of [merge,source]) assert.match(revision,sha);
  const lineage=readGit(root,['rev-list','--first-parent',source]).split('\n');
  assert.ok(lineage.includes(merge),'health source is outside staged Main lineage');
  assert.deepEqual(inspectBundle(root,source).objects,inspectBundle(root,merge).objects,
    'later health source changes the staged policy components');
}

// Only protected callers use the network adapter. Tests inject an exact
// GitHub response instead. No candidate-controlled ref or remote is accepted.
export const protectedSquashLookup={
  readPr:readMergedQualityPr,
  readCommitPulls:readAssociatedQualityPrs,
  fetchCandidate(root,revision) {
    assert.match(revision,sha);
    readGit(root,['fetch','--no-tags','https://github.com/BestNathan/nession.git',revision]);
    assert.equal(readGit(root,['rev-parse','FETCH_HEAD']),revision,'fetched candidate mismatch');
  },
};

export function pinQualityRun(root, {bootstrap,branch,identity,attempt,previous,control,squashLookup}) {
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
  const selected=protectedControl ? stagedPolicyOnMain(root,state,protectedControl,squashLookup) : null;
  const payload = {schemaVersion:1,kind:'quality-registry-pin',identity:sourceIdentity,
    bootstrap:anchor,registryCommit,policy:selected?.policy ?? active,
    ...(selected && {control:protectedControl})};
  const pin = {...payload,pinDigest:sealPayload(payload)};
  if (previous) assert.deepEqual(pin,previous,'registry policy differs from original pin');
  return pin;
}

function appendRecord(root, bootstrap, expectedCommit, record, squashLookup) {
  const state = loadRegistry(root,bootstrap);
  assert.equal(state.commit,expectedCommit,'stale registry revision');
  if (record.operation==='activate-automatic') {
    const selected=stagedPolicyOnMain(root,state,record.merge,squashLookup);
    assert.equal(selected?.merge,record.merge,'activation requires its exact staged merge');
    assert.deepEqual(selected.policy,record.policy,'activation differs from the staged merge policy');
    assert.deepEqual(selected.stage.policy,record.qualifiedPolicy??record.policy,'activation differs from the approved candidate');
    if (record.healthSource!==undefined) assertSquashHealthSource(root,record.merge,record.healthSource);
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

export function appendAutomaticRecord(root,bootstrap,expectedCommit,record,squashLookup) {
  assert.ok(['enroll-automatic','stage-automatic','activate-automatic','discard-automatic'].includes(record.operation));
  return appendRecord(root,bootstrap,expectedCommit,{...record,schemaVersion:1,previous:expectedCommit},squashLookup);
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
    console.log(JSON.stringify(pinQualityRun(root,{bootstrap,branch,identity:{repository,event,source,runId},attempt,previous,control,squashLookup:protectedSquashLookup})));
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
