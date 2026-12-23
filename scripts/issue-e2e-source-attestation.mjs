// Authenticated GitHub workflow_run boundary for Issue E2E evidence.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { buildGitPlan } from './issue-e2e-plan.mjs';
import {isNativeConvergencePr,convergenceE2ESelection,isNativePromotionPr,promotionE2ESelection} from './staging-convergence-pr.mjs';
import { summarize } from '../e2e/runner/selected-report.mjs';
import { projectIssueE2E } from './issue-e2e-project.mjs';
import { parseIssueE2E } from './issue-e2e-contract.mjs';
import { parseIssueE2EReplayRequestTitle } from './issue-e2e-projection-receipt.mjs';
import { hasExactMergeBase } from './evidence/quality-attempt.mjs';

const REPO='BestNathan/nession';
const REPLAY_REQUEST='E2E / Test Replay Request';
const REPLAY_WORKFLOW='.github/workflows/e2e-test-replay-request.yml';
const SHA=/^[a-f0-9]{40}$/;
const positive=n=>Number.isSafeInteger(n)&&n>0;

function sourceIdentity(event) {
  assert.equal(event?.repository?.full_name,REPO);
  const {id,run_attempt:attempt}=event.workflow_run??{};
  assert.ok(positive(id)&&positive(attempt),'invalid workflow_run identity');
  return {id,attempt};
}

export function resolveSourceTrigger(event,read) {
  const wake=event.workflow_run;
  const {id,attempt}=sourceIdentity(event);
  assert.equal(event.action,'completed');
  if(wake.event==='pull_request') return {id,attempt,replay:false};

  assert.equal(wake.event,'workflow_dispatch');
  assert.equal(attempt,1,'replay request must be its original attempt');
  assert.equal(wake.repository?.full_name,REPO);
  assert.equal(wake.head_repository?.full_name,REPO);
  const request=read('actions/runs/'+id+'/attempts/'+attempt);
  for(const field of ['id','run_attempt','workflow_id','head_sha','head_branch','display_title'])
    assert.equal(request[field],wake[field],'replay wake Run identity mismatch: '+field);
  assert.equal(request.repository?.full_name,REPO);
  assert.equal(request.head_repository?.full_name,REPO);
  assert.equal(request.path?.replace(/@refs\/heads\/main$/,''),REPLAY_WORKFLOW);
  assert.equal(request.event,'workflow_dispatch');
  assert.equal(request.run_attempt,1);
  assert.equal(request.status,'completed');
  assert.equal(request.conclusion,'success');
  assert.equal(request.head_branch,'main');
  assert.equal(request.actor?.login,'BestNathan','historical replay requires repository owner');
  assert.equal(request.triggering_actor?.login,'BestNathan','historical replay requires repository owner');
  assert.ok(positive(request.workflow_id));
  const workflow=read('actions/workflows/'+request.workflow_id);
  assert.equal(workflow.id,request.workflow_id);
  assert.equal(workflow.path,REPLAY_WORKFLOW);
  assert.equal(workflow.name,REPLAY_REQUEST);
  assert.ok(request.name===workflow.name||request.name===request.display_title,'unexpected replay Run name');
  const jobs=read('actions/runs/'+id+'/attempts/'+attempt+'/jobs?per_page=100');
  assert.equal(jobs.total_count,1);
  assert.equal(jobs.jobs?.length,1);
  const [job]=jobs.jobs;
  assert.ok(job.name==='request'&&job.run_id===id&&job.run_attempt===attempt&&job.head_sha===request.head_sha&&
    job.status==='completed'&&job.conclusion==='success'&&job.steps?.some(step=>
      step.name==='Validate original E2E Run Attempt locator'&&step.conclusion==='success'),
    'replay request has no exact successful locator job');
  const branch=read('branches/main');
  assert.equal(branch.name,'main');
  assert.equal(branch.protected,true,'historical replay main ref is unprotected');
  assert.match(request.head_sha,SHA);
  assert.match(branch.commit.sha,SHA);
  assert.ok(request.head_sha===branch.commit.sha||hasExactMergeBase(read,request.head_sha,branch.commit.sha),
    'replay request is outside protected main');
  const source=parseIssueE2EReplayRequestTitle(request.display_title);
  assert.ok(source,'invalid historical source Run/Attempt');
  return {...source,replay:true};
}

function verifyRun(run,{allowProtectedPush=false}={}) {
  assert.equal(run.repository?.full_name,REPO);
  assert.equal(run.head_repository?.full_name,REPO);
  assert.equal(run.path,'.github/workflows/e2e-tests.yml');
  if(allowProtectedPush && run.event==='push') {
    assert.equal(run.head_branch,'main','protected push E2E replay requires main branch');
  } else {
    assert.equal(run.event,'pull_request');
  }
  assert.equal(run.status,'completed');
  assert.ok(['success','failure'].includes(run.conclusion));
  assert.ok(positive(run.id)&&positive(run.run_attempt)&&positive(run.workflow_id));
  assert.match(run.head_sha,SHA);
}

export function resolveAuthenticatedAttempt(event,read) {
  const {id,attempt,replay}=resolveSourceTrigger(event,read);
  const run=read('actions/runs/'+id);
  const exact=read('actions/runs/'+id+'/attempts/'+attempt);
  verifyRun(exact,{allowProtectedPush:replay});
  assert.equal(exact.id,id);
  assert.equal(exact.run_attempt,attempt);
  assert.equal(run.id,id);
  assert.equal(run.repository?.full_name,REPO);
  assert.equal(run.head_repository?.full_name,REPO);
  assert.equal(run.path,'.github/workflows/e2e-tests.yml');
  assert.equal(run.event,exact.event,'Run/Attempt event mismatch');
  assert.ok(positive(run.run_attempt),'invalid Run attempt count');
  assert.ok(attempt<=run.run_attempt,'requested attempt exceeds Run attempt count');
  for(const field of ['head_sha','head_branch','workflow_id'])
    assert.equal(exact[field],run[field],'Run/Attempt '+field+' mismatch');
  if(!replay) {
    verifyRun(run);
    assert.equal(run.run_attempt,attempt,'source attempt was superseded');
    for(const field of ['created_at','conclusion'])
      assert.equal(exact[field],run[field],'Run/Attempt '+field+' mismatch');
  }
  const authenticated=Array.isArray(exact.pull_requests)
    ? exact
    : {...exact,pull_requests:Array.isArray(run.pull_requests)?run.pull_requests:exact.pull_requests};
  return {run:authenticated,replay};
}

function safeMergeBase(read,ancestor,descendant) {
  try { return Boolean(hasExactMergeBase(read,ancestor,descendant)); }
  catch { return false; }
}

function verifySourcePullIdentity(pr,run) {
  assert.equal(pr.base.repo.full_name,REPO);
  assert.equal(pr.head.repo.full_name,REPO);
  assert.equal(pr.head.sha,run.head_sha,'stale PR head');
}

export function resolveSourcePull(run,read,{replay=false}={}) {
  verifyRun(run,{allowProtectedPush:replay});
  if(replay && run.event==='push') {
    assert.equal(run.head_branch,'main','protected push E2E replay requires main branch');
    const associated=read('commits/'+run.head_sha+'/pulls?per_page=100');
    assert.ok(Array.isArray(associated)&&associated.length<100,'incomplete merged push commit PR mappings');
    const candidates=associated.filter(pr=>pr.state==='closed'&&pr.merged_at&&
      pr.merge_commit_sha===run.head_sha&&
      pr.head?.repo?.full_name===REPO&&pr.base?.repo?.full_name===REPO&&
      pr.base?.ref==='main');
    assert.ok(candidates.length===1,'missing or ambiguous merged push source PR');
    const [candidate]=candidates;
    assert.ok(positive(candidate.number));
    const pr=read('pulls/'+candidate.number);
    assert.equal(pr.number,candidate.number);
    assert.equal(pr.base.repo.full_name,REPO);
    assert.equal(pr.head.repo.full_name,REPO);
    assert.equal(pr.base.ref,'main');
    assert.equal(pr.base.sha,candidate.base.sha,'source PR base differs');
    assert.equal(pr.state,'closed');
    assert.equal(pr.merged_at,candidate.merged_at);
    assert.equal(pr.merge_commit_sha,run.head_sha,'merged push commit differs from PR merge_commit_sha');
    const started=Date.parse(run.created_at);
    assert.ok(Number.isFinite(started)&&Date.parse(pr.merged_at)<=started,
      'merged push E2E Run predates PR merge');
    for(const revision of [pr.base.sha,pr.head.sha,pr.merge_commit_sha]) assert.match(revision,SHA);
    const merge=read('git/commits/'+pr.merge_commit_sha);
    assert.equal(merge.sha,run.head_sha);
    const parents=merge.parents.map(parent=>parent.sha);
    const validParents=(parents.length===1 || (parents.length===2 && parents[1]===pr.head.sha)) &&
      SHA.test(parents[0]) && parents[0]!==merge.sha &&
      (parents[0]===pr.base.sha || safeMergeBase(read,pr.base.sha,parents[0]));
    assert.ok(validParents,'merged push commit parents differ');
    const branch=read('branches/main');
    assert.equal(branch.name,'main');
    assert.equal(branch.protected,true,'historical source PR target is unprotected');
    assert.match(branch.commit.sha,SHA);
    assert.ok(merge.sha===branch.commit.sha||hasExactMergeBase(read,merge.sha,branch.commit.sha),
      'historical source PR merge is outside the protected target');
    return pr;
  }
  assert.ok(Array.isArray(run.pull_requests),'invalid source PR mappings');
  assert.ok(run.pull_requests.length<=1,'ambiguous source PR mappings');
  if(run.pull_requests.length&&!replay) {
    const [{number}]=run.pull_requests;
    assert.ok(positive(number),'invalid source PR mapping');
    const pr=read('pulls/'+number);
    assert.equal(pr.number,number);
    verifySourcePullIdentity(pr,run);
    if (pr.state==='open') return pr;
  }
  // GitHub can clear Run associations after merge. Only recover the exact same-repo
  // merged PR from GitHub's commit association and the protected merge graph.
  const associated=read('commits/'+run.head_sha+'/pulls?per_page=100');
  assert.ok(Array.isArray(associated)&&associated.length<100,'incomplete source commit PR mappings');
  const candidates=associated.filter(pr=>pr.state==='closed'&&pr.merged_at&&
    pr.head?.sha===run.head_sha&&pr.head.repo?.full_name===REPO&&pr.base?.repo?.full_name===REPO);
  assert.ok(candidates.length===1,'missing or ambiguous merged source PR');
  const [candidate]=candidates;
  assert.ok(positive(candidate.number));
  if(run.pull_requests.length) assert.equal(run.pull_requests[0].number,candidate.number);
  const pr=read('pulls/'+candidate.number);
  assert.equal(pr.number,candidate.number);
  verifySourcePullIdentity(pr,run);
  assert.equal(pr.head.ref,run.head_branch,'source PR head branch differs');
  assert.equal(pr.base.sha,candidate.base.sha,'source PR base differs');
  assert.equal(pr.base.ref,candidate.base.ref,'source PR target differs');
  assert.ok(['main','staging'].includes(pr.base.ref),'invalid source PR target');
  assert.equal(pr.state,'closed');
  assert.equal(pr.merged_at,candidate.merged_at);
  assert.equal(pr.merge_commit_sha,candidate.merge_commit_sha);
  const started=Date.parse(run.created_at);
  assert.ok(Date.parse(pr.created_at)<=started&&started<=Date.parse(pr.merged_at),
    'source E2E Run is outside the PR lifetime');
  for(const revision of [pr.base.sha,pr.merge_commit_sha]) assert.match(revision,SHA);
  const merge=read('git/commits/'+pr.merge_commit_sha);
  assert.equal(merge.sha,pr.merge_commit_sha);
  const parents=merge.parents.map(parent=>parent.sha);
  const merged=parents.length===2 && parents[0]===pr.base.sha && parents[1]===run.head_sha;
  const exactSquashed=parents.length===1 && parents[0]===pr.base.sha;
  const looseSquashed=parents.length===1 && parents[0]!==pr.base.sha &&
    SHA.test(parents[0]) && parents[0]!==merge.sha &&
    safeMergeBase(read,pr.base.sha,parents[0]);
  assert.ok(merged||exactSquashed||looseSquashed,'historical source PR merge parents differ');
  if (exactSquashed||looseSquashed) {
    const source=read('git/commits/'+run.head_sha);
    assert.equal(source.sha,run.head_sha);
    assert.match(source.tree.sha,SHA);
    if (exactSquashed) {
      assert.equal(merge.tree.sha,source.tree.sha,'historical source PR merge tree differs');
    }
    assert.ok(hasExactMergeBase(read,pr.base.sha,run.head_sha),
      'historical source PR head is outside the original target base');
  }
  const branch=read('branches/'+pr.base.ref);
  assert.equal(branch.name,pr.base.ref);
  assert.equal(branch.protected,true,'historical source PR target is unprotected');
  assert.match(branch.commit.sha,SHA);
  assert.ok(merge.sha===branch.commit.sha||hasExactMergeBase(read,merge.sha,branch.commit.sha),
    'historical source PR merge is outside the protected target');
  return pr;
}

export function verifySource(event,run,pr,plan,results,artifact) {
  const {id,attempt}=sourceIdentity(event);
  assert.equal(run.id,id);
  assert.equal(run.run_attempt,attempt);
  const isProtectedPush=run.event==='push'&&run.head_branch==='main';
  verifyRun(run,{allowProtectedPush:isProtectedPush});
  if(isProtectedPush) {
    assert.equal(pr.base?.repo?.full_name,REPO);
    assert.equal(pr.head?.repo?.full_name,REPO);
    assert.equal(pr.base?.ref,'main');
    assert.equal(pr.state,'closed');
    assert.ok(Boolean(pr.merged_at),'unmerged PR cannot use push E2E evidence');
    assert.equal(pr.merge_commit_sha,run.head_sha,'merged push commit differs from PR merge_commit_sha');
    assert.equal(plan.source_event,'push','merged push plan source_event mismatch');
    assert.equal(plan.merge_sha,run.head_sha,'merged push plan merge_sha mismatch');
  } else {
    verifySourcePullIdentity(pr,run);
  }
  assert.equal(pr.number,plan.pr_number);
  assert.equal(plan.target_sha,run.head_sha);
  // The independent source-tree plan checker recomputes the git merge-base;
  // GitHub's mutable target-branch tip can advance after PR creation.
  assert.match(plan.base_sha,SHA);
  assert.equal(results.target_sha,run.head_sha);
  assert.equal(results.plan_digest,plan.plan_digest);
  assert.equal(results.run_id,run.id);
  assert.equal(results.run_attempt,run.run_attempt);
  assert.ok(Array.isArray(results.results));
  assert.equal(artifact.name,'issue-e2e-verification');
  assert.ok(positive(artifact.id)&&artifact.expired===false);
  assert.match(artifact.digest,/^sha256:[0-9a-f]{64}$/);
  return {run_id:run.id,run_attempt:run.run_attempt,target_sha:run.head_sha,
    workflow_verified:true,artifact_digest:artifact.digest};
}

// The producer selected tests relative to the *current target branch tip*
// (issue-e2e-selection-entry.mjs currentBaseSha), not Git's merge-base.
// Recomputing from merge-base on a divergent main->staging PR incorrectly
// changes the plan digest after a legitimately passing selected run.
function isGitAncestor(repo,ancestor,descendant) {
  try {
    execFileSync('git',['merge-base','--is-ancestor',ancestor,descendant],{
      cwd:repo,stdio:'ignore',
    });
    return true;
  } catch {
    return false;
  }
}

function resolveTargetBranchTip(repo,baseRef) {
  if (typeof baseRef!=='string'||!['main','staging'].includes(baseRef)) return null;
  try {
    const tip=execFileSync('git',['rev-parse','--verify','refs/remotes/origin/'+baseRef+'^{commit}'],{
      cwd:repo,encoding:'utf8',stdio:['ignore','pipe','ignore'],
    }).trim();
    return SHA.test(tip)?tip:null;
  } catch {
    return null;
  }
}

export function assertSourcePlanBase(pr,claimed) {
  assert.match(pr?.base?.sha??'',SHA);
  assert.match(claimed?.base_sha??'',SHA);
  assert.equal(claimed.base_sha,pr.base.sha,
    'target branch advanced after source run; rerun E2E for the new base');
  return pr.base.sha;
}
export function verifyPlanFromSource(sourceRoot, issues, pr, claimed, run = null) {
  const nativeSync=isNativeConvergencePr(pr);
  const nativePromotion=isNativePromotionPr(pr);
  const native=nativeSync||nativePromotion;
  if(native&&issues.length)throw Error('PR-native convergence/promotion has unexpected Issue contracts');
  if(run?.event==='push') {
    assert.equal(run.head_branch,'main','protected push E2E replay requires main branch');
    assert.ok(!native,'PR-native convergence/promotion cannot use protected push Issue replay');
    assert.equal(pr.state,'closed');
    assert.equal(pr.merge_commit_sha,run.head_sha,'merged push commit differs from PR merge_commit_sha');
    assert.match(claimed?.base_sha??'',SHA);
    const parents=execFileSync('git',['rev-list','--parents','-n','1',pr.merge_commit_sha],{
      cwd:sourceRoot,encoding:'utf8',stdio:['ignore','pipe','ignore'],
    }).trim().split(/\s+/).slice(1);
    assert.ok((parents.length===1||parents.length===2)&&SHA.test(parents[0]),
      'merged push commit has invalid Git parents');
    assert.equal(claimed.base_sha,parents[0],
      'merged push plan base_sha must equal exact merge commit first parent');
    const rebuilt=buildGitPlan(sourceRoot,issues,parents[0],pr.merge_commit_sha);
    assert.equal(claimed.mode,rebuilt.mode);
    assert.equal(claimed.plan_digest,rebuilt.plan_digest,'plan changed from current Issue/source');
    assert.deepEqual(claimed.issues,rebuilt.issues,'Issue contract differs from captured plan');
    assert.deepEqual(claimed.selected,rebuilt.selected,'test selection differs from trusted source');
    return rebuilt;
  }
  if(native){
    const effectiveBase=assertSourcePlanBase(pr,claimed);
    const rebuilt = nativeSync
      ? convergenceE2ESelection(pr,sourceRoot,effectiveBase)
      : promotionE2ESelection(pr,sourceRoot,effectiveBase);
    assert.equal(claimed.mode,rebuilt.mode);
    assert.equal(claimed.plan_digest,rebuilt.plan_digest,'plan changed from current Issue/source');
    assert.deepEqual(claimed.issues,rebuilt.issues,'Issue contract differs from captured plan');
    assert.deepEqual(claimed.convergence,rebuilt.convergence,
      'convergence source identity differs from authenticated Git');
    assert.deepEqual(claimed.selected,rebuilt.selected,'test selection differs from trusted source');
    return rebuilt;
  }
  assert.match(pr?.base?.sha??'',SHA);
  assert.match(claimed?.base_sha??'',SHA);
  if(claimed.base_sha!==pr.base.sha){
    const claimedPrecedesPrBase=isGitAncestor(sourceRoot,claimed.base_sha,pr.base.sha);
    const targetTip=resolveTargetBranchTip(sourceRoot,pr?.base?.ref);
    const claimedWithinTargetLineage=Boolean(targetTip)&&
      isGitAncestor(sourceRoot,pr.base.sha,claimed.base_sha)&&
      isGitAncestor(sourceRoot,claimed.base_sha,targetTip);
    assert.ok(claimedPrecedesPrBase||claimedWithinTargetLineage,
      'target branch advanced after source run; claimed base is outside target branch lineage');
  }
  const rebuilt=buildGitPlan(sourceRoot,issues,claimed.base_sha,pr.head.sha);
  assert.equal(claimed.mode,rebuilt.mode);
  assert.equal(claimed.plan_digest,rebuilt.plan_digest,'plan changed from current Issue/source');
  assert.deepEqual(claimed.issues,rebuilt.issues,'Issue contract differs from captured plan');
  assert.deepEqual(claimed.selected,rebuilt.selected,'test selection differs from trusted source');
  if(claimed.base_sha!==pr.base.sha){
    const currentBasePlan=buildGitPlan(sourceRoot,issues,pr.base.sha,pr.head.sha);
    assert.equal(currentBasePlan.mode,rebuilt.mode,
      'target branch drift changed E2E selection mode; rerun E2E for the new base');
    assert.deepEqual(currentBasePlan.issues,rebuilt.issues,
      'target branch drift changed Issue E2E contracts; rerun E2E for the new base');
    assert.deepEqual(currentBasePlan.selected,rebuilt.selected,
      'target branch drift changed selected E2E tests; rerun E2E for the new base');
  }
  return rebuilt;
}

export function verifyReporterEvidence(plan,results,report,receipt) {
  let expected;
  try { expected = summarize(plan,report,receipt); }
  catch {
    expected={status:'Unproven',results:plan.selected.map(x=>({
      id:x.id,result:'Error',discovered:0,passed:0,failed:0,
      skipped:0,flaky:0,assertions:0
    }))};
  }
  assert.equal(results.status,expected.status,'reported verdict differs from Playwright evidence');
  assert.deepEqual(results.results,expected.results,'per-ID evidence differs from Playwright JSON');
}
export function projectAuthenticated(issues,plan,results,authenticated) {
  if(plan.mode!=='selected')throw Error('Only selected plans have per-ID Issue reports');
  // The immutable Run Store retains the source-bound E2E results; no Issue
  // report can be modified or invented for a PR-native delivery batch.
  if(plan.convergence){
    if(issues.length||plan.issues?.length)throw Error('PR-native E2E has Issue owners');
    return [];
  }
  const projected=[];
  for(const info of plan.issues){
    const issue=issues.find(i=>i.number===info.issue);
    if(!issue)throw Error('Issue contract missing from trusted source');
    if(info.no_e2e){
      // An Issue that explicitly declares New/Regression=none is a valid
      // contract participant in a selected multi-Issue PR, but owns no E2E
      // row. Validate it against the authenticated plan and do NOT produce
      // an empty E2E Report PATCH or projection receipt.
      const empty=parseIssueE2E(issue.body,{requireDeclaration:true});
      if(empty.errors.length || empty.digest!==info.declaration_digest ||
         empty.selectedIds.length || info.new_ids?.length ||
         info.regression_ids?.length)
        throw Error('invalid not-required Issue E2E contract');
      continue;
    }
    const next=projectIssueE2E(issue,plan,results,authenticated);
    projected.push({issue:issue.number,body:next.body,all_pass:next.all_pass});
  }
  return projected;
}

function selfTest(){
  const sha='a'.repeat(40),base='b'.repeat(40);
  const run={id:77,run_attempt:1,workflow_id:9,head_sha:sha,
    repository:{full_name:'BestNathan/nession'},head_repository:{full_name:'BestNathan/nession'},
    event:'pull_request',status:'completed',conclusion:'failure',
    path:'.github/workflows/e2e-tests.yml'};
  const event={repository:{full_name:'BestNathan/nession'},workflow_run:{id:77,run_attempt:1}};
  const pr={number:3,base:{sha:base,repo:{full_name:'BestNathan/nession'}},
    head:{sha,repo:{full_name:'BestNathan/nession'}}};
  const plan={pr_number:3,target_sha:sha,base_sha:base,plan_digest:'c'.repeat(64)};
  const results={target_sha:sha,plan_digest:plan.plan_digest,run_id:77,run_attempt:1,results:[]};
  const artifact={id:1,name:'issue-e2e-verification',expired:false,digest:'sha256:'+'d'.repeat(64)};
  assert.equal(verifySource(event,run,pr,plan,results,artifact).workflow_verified,true);
  const request={...run,id:65,workflow_id:12,head_branch:'main',status:'completed',conclusion:'success',
    name:'E2E / Test Replay Request 77/1',path:REPLAY_WORKFLOW,event:'workflow_dispatch',
    display_title:'E2E / Test Replay Request 77/1',actor:{login:'BestNathan'},triggering_actor:{login:'BestNathan'}};
  const replayEvent={repository:event.repository,action:'completed',workflow_run:request};
  const readRequest=resource=>new Map([
    ['actions/runs/65/attempts/1',request],
    ['actions/workflows/12',{id:12,path:REPLAY_WORKFLOW,name:REPLAY_REQUEST}],
    ['actions/runs/65/attempts/1/jobs?per_page=100',{total_count:1,jobs:[{
      name:'request',run_id:65,run_attempt:1,head_sha:sha,status:'completed',conclusion:'success',
      steps:[{name:'Validate original E2E Run Attempt locator',conclusion:'success'}]}]}],
    ['branches/main',{name:'main',protected:true,commit:{sha}}],
  ]).get(resource);
  assert.deepEqual(resolveSourceTrigger(replayEvent,readRequest),{id:77,attempt:1,replay:true});
  const overrideRequest=values=>resource=>resource==='actions/runs/65/attempts/1'
    ? {...request,...values}:readRequest(resource);
  assert.throws(()=>resolveSourceTrigger(replayEvent,overrideRequest({actor:{login:'other'}})),/repository owner/);
  assert.throws(()=>resolveSourceTrigger(replayEvent,overrideRequest({triggering_actor:{login:'other'}})),/repository owner/);
  assert.throws(()=>resolveSourceTrigger(replayEvent,overrideRequest({head_branch:'staging'})),/wake Run identity mismatch/);
  assert.throws(()=>resolveSourceTrigger(replayEvent,overrideRequest({path:'.github/workflows/unrelated.yml'})));
  assert.throws(()=>resolveSourceTrigger(replayEvent,overrideRequest({name:'unrelated run name'})),/unexpected replay Run name/);
  // Source and Ingest must use the SAME GitHub-authenticated target tip,
  // even when the PR's merge-base is an unrelated older commit. Stale targets
  // and artifact-selected arbitrary bases are always denied.
  assert.equal(assertSourcePlanBase(pr,plan),base);
  assert.throws(()=>assertSourcePlanBase(
    {...pr,base:{...pr.base,sha:'e'.repeat(40)}},plan),
    /target branch advanced/);
  assert.throws(()=>assertSourcePlanBase(pr,{...plan,base_sha:'f'.repeat(40)}),
    /target branch advanced/);

  assert.throws(()=>verifySource(event,run,{...pr,head:{...pr.head,sha:base}},plan,results,artifact),/stale/);
  assert.throws(()=>verifySource(event,{...run,path:'bad.yml'},pr,plan,results,artifact));
  assert.throws(()=>verifySource(event,run,pr,plan,{...results,run_attempt:2},artifact));
  const merge='d'.repeat(40), tip='e'.repeat(40);
  const completed={...run,pull_requests:[],head_branch:'fix/e2e',created_at:'2026-12-07T04:14:25Z'};
  const merged={...pr,state:'closed',created_at:'2026-12-07T04:00:00Z',
    merged_at:'2026-12-07T04:21:43Z',merge_commit_sha:merge,
    head:{...pr.head,ref:completed.head_branch},base:{...pr.base,ref:'staging'}};
  const observations=new Map([
    ['commits/'+sha+'/pulls?per_page=100',[merged]],
    ['pulls/3',merged],
    ['git/commits/'+merge,{sha:merge,parents:[{sha:base},{sha}]}],
    ['branches/staging',{name:'staging',protected:true,commit:{sha:tip}}],
    ['compare/'+merge+'...'+tip+'?per_page=1&page=2',{merge_base_commit:{sha:merge}}],
  ]);
  const readPull = resource => observations.get(resource);
  assert.equal(resolveSourcePull(completed,readPull),merged);
  assert.equal(resolveSourcePull(completed,readPull,{replay:true}),merged);
  assert.throws(()=>resolveSourcePull({...completed,head_branch:'wrong'},readPull),/head branch/);
  assert.throws(()=>resolveSourcePull({...completed,created_at:'2026-12-07T04:30:00Z'},readPull),/outside the PR lifetime/);
  const overrides=(resource,value)=>name=>name===resource?value:readPull(name);
  assert.throws(()=>resolveSourcePull(completed,overrides('commits/'+sha+'/pulls?per_page=100',
    [merged,{...merged,number:4}])),/ambiguous/);
  assert.throws(()=>resolveSourcePull(completed,overrides('commits/'+sha+'/pulls?per_page=100',
    [{...merged,state:'open',merged_at:null}])),/missing/);
  assert.throws(()=>resolveSourcePull(completed,overrides('git/commits/'+merge,
    {sha:merge,parents:[{sha:tip},{sha}]})),/merge parents/);
  assert.throws(()=>resolveSourcePull(completed,overrides('branches/staging',
    {name:'staging',protected:false,commit:{sha:tip}})),/unprotected/);
  assert.throws(()=>resolveSourcePull(completed,overrides('compare/'+merge+'...'+tip+'?per_page=1&page=2',
    {merge_base_commit:{sha:base}})),/outside the protected target/);
  const mainPr={...merged,base:{...merged.base,ref:'main'}};
  const tree='f'.repeat(40);
  const squashCommit={sha:merge,parents:[{sha:base}],tree:{sha:tree}};
  const squashInputs=new Map(observations);
  squashInputs.set('commits/'+sha+'/pulls?per_page=100',[mainPr]);
  squashInputs.set('pulls/3',mainPr);
  squashInputs.set('branches/main',{name:'main',protected:true,commit:{sha:tip}});
  squashInputs.set('git/commits/'+merge,squashCommit);
  squashInputs.set('git/commits/'+sha,{sha,tree:{sha:tree}});
  squashInputs.set('compare/'+base+'...'+sha+'?per_page=1&page=2',{merge_base_commit:{sha:base}});
  const readSquash=resource=>squashInputs.get(resource);
  assert.equal(resolveSourcePull(completed,readSquash,{replay:true}),mainPr);
  assert.equal(resolveSourcePull({...completed,pull_requests:[{number:3}]},readSquash),mainPr);
  const squashOverride=(resource,value)=>name=>name===resource?value:readSquash(name);
  assert.throws(()=>resolveSourcePull(completed,squashOverride('git/commits/'+merge,
    {...squashCommit,tree:{sha:tip}})),/merge tree differs/);
  assert.throws(()=>resolveSourcePull(completed,squashOverride('git/commits/'+merge,
    {...squashCommit,parents:[{sha:tip}]})),/merge parents/);
  assert.throws(()=>resolveSourcePull(completed,squashOverride('compare/'+base+'...'+sha+'?per_page=1&page=2',
    {merge_base_commit:{sha:tip}})),/head is outside the original target base/);
  assert.throws(()=>resolveSourcePull({...completed,pull_requests:[{number:3}]},
    squashOverride('git/commits/'+merge,{...squashCommit,tree:{sha:tip}})),/merge tree differs/);

  // SC-01: Authentic historical replay uses exact attempt record even after a
  // later failed rerun changes top-level Run conclusion/run_attempt/created_at.
  const attempt1={...completed,id:77,run_attempt:1,conclusion:'success',created_at:'2026-12-22T14:02:57Z'};
  const runAfterRerun={...attempt1,run_attempt:2,conclusion:'failure',created_at:'2026-12-22T14:51:45Z'};
  const readReplayAttempt=resource=>{
    if(resource==='actions/runs/77') return runAfterRerun;
    if(resource==='actions/runs/77/attempts/1') return attempt1;
    return readRequest(resource);
  };
  const replayed=resolveAuthenticatedAttempt(replayEvent,readReplayAttempt);
  assert.equal(replayed.replay,true);
  assert.equal(replayed.run.run_attempt,1);
  assert.equal(replayed.run.conclusion,'success');
  assert.equal(replayed.run.created_at,'2026-12-22T14:02:57Z');
  // Live pull_request event matches latest attempt, but rejects superseded attempts.
  const liveEvent={repository:event.repository,action:'completed',workflow_run:attempt1};
  const liveRead=resource=>resource==='actions/runs/77'||resource==='actions/runs/77/attempts/1'?attempt1:undefined;
  assert.equal(resolveAuthenticatedAttempt(liveEvent,liveRead).replay,false);
  assert.throws(()=>resolveAuthenticatedAttempt(liveEvent,readReplayAttempt),/source attempt was superseded/);
  assert.throws(()=>resolveAuthenticatedAttempt(replayEvent,resource=>
    resource==='actions/runs/77/attempts/1'?{...attempt1,head_sha:'f'.repeat(40)}:readReplayAttempt(resource)),
    /Run\/Attempt head_sha mismatch/);
  assert.throws(()=>resolveAuthenticatedAttempt(replayEvent,resource=>
    resource==='actions/runs/77/attempts/1'?{...attempt1,workflow_id:999}:readReplayAttempt(resource)),
    /Run\/Attempt workflow_id mismatch/);
  assert.throws(()=>resolveAuthenticatedAttempt(replayEvent,resource=>
    resource==='actions/runs/77'?{...runAfterRerun,run_attempt:0}:readReplayAttempt(resource)),
    /invalid Run attempt count/);
  assert.throws(()=>resolveAuthenticatedAttempt(
    {...replayEvent,workflow_run:{...request,name:'E2E / Test Replay Request 77/3',display_title:'E2E / Test Replay Request 77/3'}},
    resource=>{
      if(resource==='actions/runs/65/attempts/1') return {...request,name:'E2E / Test Replay Request 77/3',display_title:'E2E / Test Replay Request 77/3'};
      if(resource==='actions/runs/77/attempts/3') return {...attempt1,run_attempt:3};
      return readReplayAttempt(resource);
    }),/requested attempt exceeds Run attempt count/);

  // SC-02: Loose-mode squash merge lineage (base <= merge.parents[0] < merge <= tip).
  const advancedBase='1'.repeat(40);
  const looseSquashCommit={sha:merge,parents:[{sha:advancedBase}],tree:{sha:tip}};
  const looseInputs=new Map(squashInputs);
  looseInputs.set('git/commits/'+merge,looseSquashCommit);
  looseInputs.set('compare/'+base+'...'+advancedBase+'?per_page=1&page=2',{merge_base_commit:{sha:base}});
  const readLoose=resource=>looseInputs.get(resource);
  assert.equal(resolveSourcePull(completed,readLoose,{replay:true}),mainPr);
  assert.throws(()=>resolveSourcePull(completed,resource=>
    resource==='compare/'+base+'...'+advancedBase+'?per_page=1&page=2'
      ? {merge_base_commit:{sha:tip}} : readLoose(resource),{replay:true}),/merge parents/);
  assert.throws(()=>resolveSourcePull(completed,resource=>
    resource==='compare/'+base+'...'+sha+'?per_page=1&page=2'
      ? {merge_base_commit:{sha:tip}} : readLoose(resource),{replay:true}),/head is outside the original target base/);

  // SC-03: Fail-closed base-drift equivalence for ordinary Issue PRs in real Git.
  const driftTmp=fs.mkdtempSync(path.join(tmpdir(),'nession-e2e-attestation-'));
  try {
    const git=(...args)=>execFileSync('git',args,{
      cwd:driftTmp,encoding:'utf8',stdio:['ignore','pipe','ignore'],
    }).trim();
    git('init','-q','-b','main');
    git('config','user.name','CI Fixture');
    git('config','user.email','ci@example.invalid');
    fs.mkdirSync(path.join(driftTmp,'e2e','tests','browser'),{recursive:true});
    fs.writeFileSync(path.join(driftTmp,'e2e','tests','browser','login.spec.ts'),'// baseline\n');
    git('add','.'); git('commit','-qm','base1');
    const base1=git('rev-parse','HEAD');
    git('checkout','-qb','feat');
    fs.writeFileSync(path.join(driftTmp,'e2e','tests','browser','agy-account-manager.spec.ts'),'// new\n');
    git('add','.'); git('commit','-qm','feature adds new e2e');
    const featHead=git('rev-parse','HEAD');
    fs.writeFileSync(path.join(driftTmp,'README.md'),'branch extra\n');
    git('add','.'); git('commit','-qm','untrusted branch commit');
    const branchCommit=git('rev-parse','HEAD');
    git('checkout','-q','main');
    fs.writeFileSync(path.join(driftTmp,'README.md'),'unrelated main update\n');
    git('add','.'); git('commit','-qm','base2 unrelated');
    const base2=git('rev-parse','HEAD');
    git('update-ref','refs/remotes/origin/main',base2);
    git('checkout','-q','--detach',featHead);

    const issue5624={number:5624,body:['## E2E Verification','### New','- agy-account-manager',
      '### Regression','- none: none','## E2E Report',
      '| ID | Type | Result | Evidence |','|---|---|---|---|',
      '| agy-account-manager | New | Pending | - |'].join('\n')};
    const prAtBase1={number:5634,base:{sha:base1,ref:'main',repo:{full_name:REPO}},
      head:{sha:featHead,ref:'feat',repo:{full_name:REPO}}};
    const prAtBase2={...prAtBase1,base:{...prAtBase1.base,sha:base2}};
    const planAtBase2=buildGitPlan(driftTmp,[issue5624],base2,featHead);
    const planAtBase1=buildGitPlan(driftTmp,[issue5624],base1,featHead);

    // Direction A: pr.base.sha lagged behind origin/main (base1 <= base2 <= origin/main).
    assert.equal(verifyPlanFromSource(driftTmp,[issue5624],prAtBase1,planAtBase2).plan_digest,planAtBase2.plan_digest);
    // Direction B: target advanced after plan (base1 <= base2).
    assert.equal(verifyPlanFromSource(driftTmp,[issue5624],prAtBase2,planAtBase1).plan_digest,planAtBase1.plan_digest);
    // Negative: forged plan digest on drifted base fails closed.
    assert.throws(()=>verifyPlanFromSource(driftTmp,[issue5624],prAtBase1,
      {...planAtBase2,plan_digest:'0'.repeat(64)}),/plan changed/);
    // Negative: attacker-chosen branch commit outside target lineage fails closed.
    assert.throws(()=>verifyPlanFromSource(driftTmp,[issue5624],prAtBase1,
      {...planAtBase2,base_sha:branchCommit}),/outside target branch lineage/);
    // Negative: target branch drift that alters E2E obligations fails closed.
    git('checkout','-q','main');
    fs.writeFileSync(path.join(driftTmp,'e2e','tests','browser','agy-account-manager.spec.ts'),'// collides with New\n');
    git('add','.'); git('commit','-qm','base3 collides with New spec');
    const base3=git('rev-parse','HEAD');
    git('update-ref','refs/remotes/origin/main',base3);
    git('checkout','-q','--detach',featHead);
    const prAtBase3={...prAtBase1,base:{...prAtBase1.base,sha:base3}};
    assert.throws(()=>verifyPlanFromSource(driftTmp,[issue5624],prAtBase3,planAtBase1));
    // Negative: native convergence PR still enforces exact base match.
    const nativePr={number:99,base:{sha:base1,ref:'staging',repo:{full_name:REPO}},
      head:{sha:featHead,ref:'main',repo:{full_name:REPO}}};
    assert.throws(()=>verifyPlanFromSource(driftTmp,[],nativePr,planAtBase2),/target branch advanced/);

    // Protected-main push replay (#5652): exact merge_commit_sha + merge parent base_sha.
    git('checkout','-q','main');
    git('reset','--hard','-q',base2);
    fs.writeFileSync(path.join(driftTmp,'e2e','tests','browser','agy-account-manager.spec.ts'),'// squashed merge\n');
    git('add','.'); git('commit','-qm','squash merge #5634');
    const squashMergeSha=git('rev-parse','HEAD');
    git('checkout','-q','--detach',squashMergeSha);
    const pushRun={...attempt1,id:900,run_attempt:1,event:'push',head_branch:'main',
      head_sha:squashMergeSha,created_at:'2026-12-22T14:16:41Z',pull_requests:[]};
    const pushPr={...prAtBase1,state:'closed',merged_at:'2026-12-22T14:16:21Z',
      merge_commit_sha:squashMergeSha};
    const pushPlan={...buildGitPlan(driftTmp,[issue5624],base2,squashMergeSha),
      pr_number:5634,source_event:'push',merge_sha:squashMergeSha};
    const pushEvent={repository:event.repository,workflow_run:pushRun};
    const pushResults={target_sha:squashMergeSha,plan_digest:pushPlan.plan_digest,
      run_id:900,run_attempt:1,results:[]};
    const pushReplayReq={...request,name:'E2E / Test Replay Request 900/1',
      display_title:'E2E / Test Replay Request 900/1'};
    const pushReplayEvent={repository:event.repository,action:'completed',workflow_run:pushReplayReq};
    const readPushReplay=resource=>{
      if(resource==='actions/runs/65/attempts/1') return pushReplayReq;
      if(resource==='actions/runs/900'||resource==='actions/runs/900/attempts/1') return pushRun;
      if(resource==='commits/'+squashMergeSha+'/pulls?per_page=100') return [pushPr];
      if(resource==='pulls/5634') return pushPr;
      if(resource==='git/commits/'+squashMergeSha) return {sha:squashMergeSha,parents:[{sha:base2}]};
      if(resource==='compare/'+base1+'...'+base2+'?per_page=1&page=2') return {merge_base_commit:{sha:base1}};
      if(resource==='compare/'+sha+'...'+squashMergeSha+'?per_page=1&page=2') return {merge_base_commit:{sha}};
      if(resource==='branches/main') return {name:'main',protected:true,commit:{sha:squashMergeSha}};
      return readRequest(resource);
    };
    const resolvedPush=resolveAuthenticatedAttempt(pushReplayEvent,readPushReplay);
    assert.equal(resolvedPush.replay,true);
    assert.equal(resolvedPush.run.event,'push');
    assert.equal(resolveSourcePull(resolvedPush.run,readPushReplay,{replay:true}),pushPr);
    assert.equal(verifySource(pushEvent,pushRun,pushPr,pushPlan,pushResults,artifact).workflow_verified,true);
    assert.equal(verifyPlanFromSource(driftTmp,[issue5624],pushPr,pushPlan,pushRun).plan_digest,pushPlan.plan_digest);
    // Negative: non-main push replay rejected.
    assert.throws(()=>resolveAuthenticatedAttempt(pushReplayEvent,resource=>
      resource==='actions/runs/900'||resource==='actions/runs/900/attempts/1'
        ? {...pushRun,head_branch:'staging'} : readPushReplay(resource)),/main branch/);
    // Negative: non-replay push rejected.
    assert.throws(()=>resolveSourcePull(pushRun,readPushReplay,{replay:false}));
    // Negative: push run predating PR merge rejected.
    assert.throws(()=>resolveSourcePull({...pushRun,created_at:'2026-12-22T14:16:00Z'},readPushReplay,{replay:true}),/predates PR merge/);
    // Negative: unprotected main rejected.
    assert.throws(()=>resolveSourcePull(pushRun,resource=>
      resource==='branches/main'?{name:'main',protected:false,commit:{sha:squashMergeSha}}:readPushReplay(resource),
      {replay:true}),/unprotected/);
    // Negative: mismatched merge_commit_sha in verifySource rejected.
    assert.throws(()=>verifySource(pushEvent,pushRun,{...pushPr,merge_commit_sha:base2},pushPlan,pushResults,artifact),
      /merge_commit_sha/);
    // Negative: claimed base_sha !== merge parent in verifyPlanFromSource rejected.
    assert.throws(()=>verifyPlanFromSource(driftTmp,[issue5624],pushPr,{...pushPlan,base_sha:base1},pushRun),
      /exact merge commit first parent/);
  } finally {
    fs.rmSync(driftTmp,{recursive:true,force:true});
  }
  const requiredBody=['## E2E Verification','### New','- none: none',
    '### Regression','- login','## E2E Report',
    '| ID | Type | Result | Evidence |','|---|---|---|---|',
    '| login | Regression | Pending | - |','## Acceptance Report','unaltered'].join('\n');
  const emptyBody=['## E2E Verification','### New','- none: no new E2E',
    '### Regression','- none: not affected','## E2E Report',
    '| ID | Type | Result | Evidence |','|---|---|---|',
    '## Acceptance Report','unaltered'].join('\n');
  const required=parseIssueE2E(requiredBody),empty=parseIssueE2E(emptyBody);
  const multiPlan={...plan,mode:'selected',issues:[
    {issue:1702,declaration_digest:required.digest,new_ids:[],
      regression_ids:['login'],no_e2e:false},
    {issue:1759,declaration_digest:empty.digest,new_ids:[],
      regression_ids:[],no_e2e:true}
  ],selected:[{id:'login',owners:[{issue:1702,type:'Regression'}]}]};
  const pass={id:'login',result:'Pass',discovered:1,passed:1,failed:0,skipped:0,flaky:0,assertions:1};
  const actual=projectAuthenticated([{number:1702,body:requiredBody},
    {number:1759,body:emptyBody}],multiPlan,
    {...results,results:[pass]},{
      target_sha:sha,run_id:77,run_attempt:1,workflow_verified:true,
    });
  assert.deepEqual(actual.map(x=>x.issue),[1702]);
  assert.throws(()=>projectAuthenticated([{number:1702,body:requiredBody},
    {number:1759,body:emptyBody.replace('none: not affected','- login')}],
    multiPlan,{...results,results:[pass]},{
      target_sha:sha,run_id:77,run_attempt:1,workflow_verified:true,
    }),/invalid not-required/);
  console.log('Issue E2E source attestation: exact workflow, SHA, PR and artifact negative fixtures passed');
}
if(process.argv[2]==='self-test')selfTest();
else if(process.argv[2]==='resolve') {
  const [eventFile,metadataDir]=process.argv.slice(3);
  assert.ok(eventFile&&metadataDir,'resolve EVENT METADATA_DIR');
  const event=JSON.parse(fs.readFileSync(eventFile,'utf8'));
  const read=resource=>JSON.parse(execFileSync('gh',['api','repos/'+REPO+'/'+resource],{
    encoding:'utf8',maxBuffer:8*1024*1024,timeout:30_000,
  }));
  const {run,replay}=resolveAuthenticatedAttempt(event,read);
  const pr=resolveSourcePull(run,read,{replay});
  fs.mkdirSync(metadataDir,{recursive:true});
  for(const [name,value] of [['run',run],['pr',pr],['source-event',{repository:event.repository,workflow_run:run}]])
    fs.writeFileSync(path.join(metadataDir,name+'.json'),JSON.stringify(value)+'\n',{flag:'wx'});
}
else if(process.argv[2]==='project') {
  const [eventFile,runFile,prFile,planFile,resultFile,artifactFile,issueFile,sourceRoot,outputDir,playwrightFile,assertionsFile] = process.argv.slice(3);
  if(!outputDir)throw Error('project EVENT RUN PR PLAN RESULTS ARTIFACT ISSUES SOURCE_ROOT OUTPUT_DIR');
  const read = file => JSON.parse(fs.readFileSync(file,'utf8'));
  const event=read(eventFile),run=read(runFile),pr=read(prFile);
  const plan=read(planFile),results=read(resultFile),artifact=read(artifactFile);
  const issues=read(issueFile);
  const attested=verifySource(event,run,pr,plan,results,artifact);
  verifyPlanFromSource(sourceRoot,issues,pr,plan,run);
  let playwright=null;
  if(playwrightFile && fs.existsSync(playwrightFile))
    playwright=JSON.parse(fs.readFileSync(playwrightFile,'utf8'));
  let assertions=null;
  if(assertionsFile && fs.existsSync(assertionsFile))
    assertions=JSON.parse(fs.readFileSync(assertionsFile,'utf8'));
  verifyReporterEvidence(plan,results,playwright,assertions);
  const projections=projectAuthenticated(issues,plan,results,attested);
  fs.mkdirSync(outputDir,{recursive:true});
  for(const item of projections)
    fs.writeFileSync(path.join(outputDir,String(item.issue)+'.json'),
      JSON.stringify({body:item.body})+'\n',{flag:'wx'});
  fs.writeFileSync(path.join(outputDir,'record.json'),
    JSON.stringify({schema_version:1,kind:'issue_e2e_run',
      target_sha:attested.target_sha,run_id:attested.run_id,
      run_attempt:attested.run_attempt,plan_digest:plan.plan_digest,
      artifact_digest:attested.artifact_digest,results:results.results},null,2)+'\n',{flag:'wx'});
}

