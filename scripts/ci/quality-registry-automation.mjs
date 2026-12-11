// Protected Main-owned preparation. Only the separate publisher step mints a
// token. Candidate commits and artifacts are read as data, never executed here.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {fileURLToPath} from 'node:url';
import {digest,repositoryGit} from '../../gates/lib/impact.mjs';
import {automaticPolicyClasses,classifyPolicyCandidate,classifyProtectedPolicy,protectedMaintenanceClass} from './quality-policy-eligibility.mjs';
import {appendAutomaticRecord,appendPolicyHealth,loadRegistry,readProtectedRegistry,stagedPolicyOnMain,protectedSquashLookup,assertSquashHealthSource} from './quality-policy-registry.mjs';
import {producerFiles} from './quality-impact.mjs';
import {inspectBundle} from './quality-plan-bundle.mjs';
import {prepareRegistryTransition,readOwnerStageReview,readPinnedMainQuality,readRegistryPublicationRequest,reviewedPreflight} from './quality-plan-review.mjs';
import {verifyQualificationWorkloads} from './quality-plan-qualification.mjs';
import {verifyJobArtifact} from './quality-impact-receipts.mjs';
import {automaticPreflightWorkflow} from '../evidence/quality-preflight.mjs';
import {completedStep,only,successfulJob} from '../evidence/quality-attempt.mjs';
import {readQualityArtifact} from '../evidence/quality-artifact.mjs';
import {createTrustedReadContext,readAttemptJobs} from '../evidence/reader.mjs';

const repo='BestNathan/nession';
const sha=/^[0-9a-f]{40}$/;
const id=/^[1-9][0-9]*$/;
const preflightPath=repo+'/.github/workflows/ci-quality-policy-preflight.yml';
const api=()=> {
  const {getJson}=createTrustedReadContext({});
  return resource=>getJson('/repos/'+repo+(resource?'/'+resource:''));
};
const git=(root,...args)=>repositoryGit(root,args).toString('utf8').trimEnd();
const scoped=(read,route)=>{
  const prefix='/repos/'+repo+'/';
  if (route===prefix.slice(0,-1)) return read('');
  assert.ok(route.startsWith(prefix));
  return read(route.slice(prefix.length));
};

export function verifyQueueIdentity({pr,event,main,control}) {
  assert.match(control,sha);
  assert.equal(main.name,'main');
  assert.equal(main.protected,true);
  assert.equal(main.commit.sha,control,'protected Main moved; qualify again');
  assert.equal(pr.number,event.number);
  assert.equal(pr.state,'open');
  assert.equal(pr.draft,false);
  assert.equal(pr.base.repo.full_name,repo);
  assert.equal(pr.head.repo.full_name,repo);
  assert.equal(pr.base.ref,'main');
  assert.equal(pr.base.sha,control,'PR base changed; qualify again');
  assert.equal(pr.head.sha,event.pull_request.head.sha,'PR head changed; qualify again');
  assert.match(pr.head.sha,sha);
}

export function verifyEnrollmentIdentity({owner,actor,triggeringActor,attempt}) {
  assert.ok(Number.isSafeInteger(owner.id) && owner.id>0,'invalid owner identity');
  assert.equal(actor.id,owner.id,'enrollment actor must own repository');
  assert.equal(triggeringActor.id,owner.id,'enrollment triggering actor must own repository');
  assert.equal(attempt,1,'enrollment requires a fresh first attempt');
}

function checkRun(run,expected) {
  assert.equal(run.repository?.full_name,repo);
  assert.equal(run.head_repository?.full_name,repo);
  for (const [key,value] of Object.entries(expected)) assert.equal(run[key],value,'unexpected '+key);
}

export async function protectedStageProof({pr,event,control,runId,attempt,manifest},read,readArtifact=readQualityArtifact) {
  assert.match(runId,id);
  assert.match(attempt,id);
  const route='actions/runs/'+runId+'/attempts/'+attempt;
  const [run,definition,{jobs},artifacts]=await Promise.all([
    read(route), read('actions/workflows/release-staging-convergence.yml'),
    readAttemptJobs(read,route+'/jobs?per_page=100'),read('actions/runs/'+runId+'/artifacts?per_page=100'),
  ]);
  checkRun(run,{id:Number(runId),run_attempt:Number(attempt),event:'pull_request_target',
    path:automaticPreflightWorkflow,workflow_id:definition.id,head_sha:pr.head.sha});
  assert.equal(run.actor.id,event.sender.id,'unexpected PR trigger actor');
  const mapping=only(run.pull_requests.filter(item=>item.number===pr.number),'protected preflight PR mapping');
  assert.equal(mapping.head.sha,pr.head.sha);
  assert.equal(mapping.base.sha,control);
  const reference=only(run.referenced_workflows.filter(item=>item.path.startsWith(preflightPath+'@')),
    'protected preflight reference');
  assert.equal(reference.path,preflightPath+'@'+control);
  assert.equal(reference.sha,control);
  assert.equal(reference.ref,'refs/heads/main');
  const inspect=only(jobs.filter(job=>job.name==='quality_preflight / inspect'),'preflight inspect job');
  successfulJob(inspect,run);
  completedStep(inspect,'Authenticate observed planner outputs');
  completedStep(inspect,'Preserve authenticated planner exercise');
  const result=only(jobs.filter(job=>job.name==='quality_preflight / automatic_result'),'protected workload aggregate');
  successfulJob(result,run);
  completedStep(result,'Require the complete protected preflight');
  const artifact=verifyJobArtifact(artifacts,'quality-planner-qualification-'+runId+'-'+attempt,inspect,run,{head:pr.head.sha});
  const proof=await readArtifact(artifact,'quality-planner-qualification.json');
  const {qualificationDigest,...payload}=proof;
  assert.equal(qualificationDigest,digest(payload),'unsealed protected planner exercise');
  for (const [key,value] of Object.entries({schemaVersion:1,kind:'quality-planner-qualification',
    repository:repo,runId,attempt,control,active:control,base:control,source:pr.head.sha,candidate:pr.head.sha,
    manifest,workloadRequested:true})) assert.equal(payload[key],value,'foreign preflight '+key);
  verifyQualificationWorkloads(proof,run,jobs,'quality_preflight / Qualify Gate ');
  return {qualificationDigest,artifact:artifact.id,artifactDigest:artifact.digest,qualifiedAt:result.completed_at};
}

export function exactOwnerReview(reviews,owner,source) {
  const review=reviews.filter(item=>item.user?.id===owner.id &&
    ['APPROVED','CHANGES_REQUESTED','DISMISSED'].includes(item.state)).at(-1);
  assert.ok(review && review.state==='APPROVED' && review.commit_id===source,
    'Quality policy exception requires an owner approval on this exact PR head');
  return {id:review.id,actor:review.user.id,source,reviewedAt:review.submitted_at};
}

// A committed stage is a recovery receipt, not authorization for another write.
export async function recoverCommittedStage({root,state,stage,pr,event,control,manifest},read,
  {review=readOwnerStageReview,preflight=protectedStageProof}={}) {
  assert.deepEqual(stage.policy,{revision:pr.head.sha,manifest},'different stage candidate');
  assert.equal(stage.control,control,'different stage control');
  assert.equal(stage.pr,pr.number,'different staged pull request');
  assert.deepEqual(stage.expectedActive,state.active,'different staged active policy');
  assert.equal(stage.classification,'owner-review');
  const parent=git(root,'show','-s','--format=%P',state.commit);
  assert.deepEqual(JSON.parse(git(root,'show',state.commit+':quality-policy.json')),stage,
    'recovery requires the exact staged Registry tip');
  assert.match(parent,sha,'the staged Registry tip must have one parent');
  assert.equal(stage.previous,parent,'stage does not bind its Registry parent');
  assert.ok(Number.isSafeInteger(stage.approval.id) && stage.approval.id>0,'invalid original owner review ID');
  const assertLocator=live=>{
    const locators=[...String(live.body??'').matchAll(/^Quality policy exception review: ([1-9][0-9]*)$/gm)];
    assert.deepEqual(locators.map(match=>match[1]),[String(stage.approval.id)],
      'recovery requires the original owner review locator');
  };
  assertLocator(pr);
  const [approval,proof]=await Promise.all([
    review(String(stage.approval.id),{control,active:state.active.revision,policy:pr.head.sha,
      source:pr.head.sha,manifest,registryCommit:parent},route=>scoped(read,route)),
    preflight({pr,event,control,manifest,runId:String(stage.run),attempt:String(stage.attempt)},read),
  ]);
  assert.deepEqual(stage.approval,approval,'staged owner review differs from authenticated receipt');
  const {artifact,artifactDigest,qualificationDigest,qualifiedAt}=stage;
  assert.deepEqual({artifact,artifactDigest,qualificationDigest,qualifiedAt},proof,
    'staged qualification differs from protected workload receipt');

  const [reviews,current,live,registry]=await Promise.all([
    read('pulls/'+pr.number+'/reviews?per_page=100'),read('branches/main'),
    read('pulls/'+pr.number),read('branches/quality-policy-state'),
  ]);
  assert.ok(Array.isArray(reviews) && reviews.length<100,'unbounded owner review history');
  assert.ok(!reviews.some(item=>item.user?.id===approval.actor &&
    ['CHANGES_REQUESTED','DISMISSED'].includes(item.state) &&
    !(Date.parse(item.submitted_at)<Date.parse(approval.reviewedAt))),
    'stage review was superseded by an owner decision');
  verifyQueueIdentity({pr:live,event,main:current,control});
  assertLocator(live);
  assert.equal(registry.name,'quality-policy-state');
  assert.equal(registry.protected,true,'unprotected Registry');
  assert.equal(registry.commit?.sha,state.commit,'Registry advanced during stage recovery');
  return null;
}

async function prepareStage(root,state,event,current,env,read) {
  if (!state.enrollment) return null;
  const pr=await read('pulls/'+event.number);
  verifyQueueIdentity({pr,event,main:current,control:env.GITHUB_SHA});
  const maintenance=classifyProtectedPolicy(root,env.GITHUB_SHA,pr.head.sha);
  if (maintenance.maintenance) {
    // The protected preflight already owns the merge decision for this class.
    // A busy or unhealthy Registry only defers the audit record.
    if (!state.healthy || stagedPolicyOnMain(root,state,env.GITHUB_SHA,protectedSquashLookup)) return null;
    if (state.stages.some(item=>item.control===env.GITHUB_SHA && item.policy.revision===pr.head.sha)) return null;
    const manifest=inspectBundle(root,pr.head.sha).manifestDigest;
    const proof=await protectedStageProof({pr,event,control:env.GITHUB_SHA,
      runId:env.GITHUB_RUN_ID,attempt:env.GITHUB_RUN_ATTEMPT,manifest},read);
    return {operation:'stage-automatic',classification:protectedMaintenanceClass,control:env.GITHUB_SHA,
      expectedActive:state.active,policy:{revision:pr.head.sha,manifest},pr:pr.number,
      run:Number(env.GITHUB_RUN_ID),attempt:Number(env.GITHUB_RUN_ATTEMPT),...proof};
  }
  assert.equal(state.healthy,true,'the active Quality policy needs ordinary Main health');
  if (stagedPolicyOnMain(root,state,env.GITHUB_SHA,protectedSquashLookup)) {
    throw new Error('a merged automatic policy still needs Main health');
  }
  const {classification,reason}=classifyPolicyCandidate(root,state.active.revision,env.GITHUB_SHA,pr.head.sha);
  const candidate=inspectBundle(root,pr.head.sha);
  if (reason==='unreviewed-policy-drift') {
    assert.equal(state.recovery?.control,env.GITHUB_SHA,'active policy differs from protected control; review the baseline');
    assert.equal(git(root,'merge-base',env.GITHUB_SHA,pr.head.sha),env.GITHUB_SHA);
    assert.deepEqual(candidate.objects,inspectBundle(root,state.active.revision).objects,
      'recovery must restore the exact active policy components');
  }
  const manifest=candidate.manifestDigest;
  const previous=state.stages.find(item=>item.control===env.GITHUB_SHA && item.policy.revision===pr.head.sha);
  if (previous?.classification==='owner-review' && previous.approval.artifact!==undefined) {
    return recoverCommittedStage({root,state,stage:previous,pr,event,control:env.GITHUB_SHA,manifest},read);
  }
  let approval;
  if (!automaticPolicyClasses.includes(classification)) {
    const locators=[...String(pr.body??'').matchAll(/^Quality policy exception review: ([1-9][0-9]*)$/gm)];
    if (locators.length) {
      assert.equal(locators.length,1,'expected exactly one owner exception review');
      approval=await readOwnerStageReview(locators[0][1],{control:env.GITHUB_SHA,
        active:state.active.revision,policy:pr.head.sha,source:pr.head.sha,manifest,registryCommit:state.commit},
      route=>scoped(read,route));
    } else {
      const repository=await read('');
      const reviews=await read('pulls/'+pr.number+'/reviews?per_page=100');
      assert.ok(reviews.length<100,'unbounded owner review history');
      approval=exactOwnerReview(reviews,repository.owner,pr.head.sha);
    }
  }
  if (previous) {
    assert.equal(previous.policy.manifest,manifest);
    return null;
  }
  const proof=await protectedStageProof({pr,event,control:env.GITHUB_SHA,
    runId:env.GITHUB_RUN_ID,attempt:env.GITHUB_RUN_ATTEMPT,manifest},read);
  return {operation:'stage-automatic',classification:approval?'owner-review':classification,
    ...(approval && {approval}),control:env.GITHUB_SHA,
    expectedActive:state.active,policy:{revision:pr.head.sha,manifest},pr:pr.number,
    run:Number(env.GITHUB_RUN_ID),attempt:Number(env.GITHUB_RUN_ATTEMPT),...proof};
}

async function ownerOperation(env,read) {
  const run=await read('actions/runs/'+env.GITHUB_RUN_ID+'/attempts/1');
  const repository=await read('');
  checkRun(run,{id:Number(env.GITHUB_RUN_ID),event:'workflow_dispatch',head_branch:'main',
    path:'.github/workflows/ci-quality-policy-registry.yml',head_sha:env.GITHUB_SHA});
  verifyEnrollmentIdentity({owner:repository.owner,actor:run.actor,triggeringActor:run.triggering_actor,attempt:run.run_attempt});
  return repository.owner;
}

// Enrollment may adopt reviewed governance and an additive baseline, but it
// cannot use that migration to replace the already admitted executable producer.
export function verifyEnrollmentProducer(root,active,control) {
  for (const revision of [active,control]) assert.match(revision,sha);
  try {
    git(root,'merge-base','--is-ancestor',active,control);
  } catch (cause) {
    throw new Error('enrollment baseline is outside protected Main',{cause});
  }
  const seal=revision=>git(root,'ls-tree',revision,'--',...producerFiles);
  assert.equal(seal(control),seal(active),'enrollment changed an already admitted Quality producer');
}

async function prepareEnrollment(root,state,event,env,read) {
  assert.equal(state.enrollment,null,'Registry is already enrolled');
  const owner=await ownerOperation(env,read);
  const {policy_control:control,enroll_manifest:manifest,enroll_preflight:preflightRun,quality_run:qualityRun}=event.inputs;
  assert.equal(control,env.GITHUB_SHA,'owner must authorize the exact Main commit');
  verifyEnrollmentProducer(root,state.active.revision,control);
  assert.equal(inspectBundle(root,control).manifestDigest,manifest,'owner must authorize the exact policy manifest');
  assert.match(preflightRun,id);
  assert.match(qualityRun,id);
  const receipt=await read('actions/runs/'+preflightRun+'/artifacts?per_page=100');
  const plan=only(receipt.artifacts.filter(item=>item.name==='quality-planner-qualification-'+preflightRun+'-1'),
    'enrollment preflight artifact');
  const hint=readQualityArtifact(plan,'quality-planner-qualification.json');
  assert.equal(hint.base,state.active.revision,'migration preflight must exercise the entire active-to-Main diff');
  const {workload}=await reviewedPreflight({operation:'activate',control,active:state.active.revision,
    source:control,policy:control,manifest,preflightRun,preflightAttempt:'1',registryCommit:state.commit,
    plannerExerciseDigest:hint.qualificationDigest,workloadExecution:true},
  route=>scoped(read,route),readQualityArtifact);
  const publishedAt=git(root,'show','-s','--format=%cI',state.commit);
  const quality=await readPinnedMainQuality({head:control,runId:qualityRun,attempt:'1',
    publication:{commit:state.commit,active:state.active,publishedAt}},route=>scoped(read,route));
  return {operation:'enroll-automatic',control,policy:{revision:control,manifest},
    run:env.GITHUB_RUN_ID,owner:owner.id,qualification:workload,qualificationDigest:workload.qualificationDigest,
    priorHealth:quality};
}

async function prepareHealth(root,state,event,control,read) {
  const staged=stagedPolicyOnMain(root,state,control,protectedSquashLookup);
  const activeHealth=!staged && !state.healthy;
  if (!staged && !activeHealth) return null;
  let observed=event.workflow_run;
  const squash=staged && staged.policy.revision!==staged.stage.policy.revision;
  if (staged && observed?.head_sha!==staged.merge) {
    // For an already merged squash with an immutable failed original attempt,
    // a successful first-attempt protected Main observation may be used. Never
    // accept a changed policy bundle or a run from outside Main.
    if (squash && observed?.conclusion==='success' && observed.event==='push') {
      assertSquashHealthSource(root,staged.merge,observed.head_sha);
    } else {
      const {workflow_runs:runs}=await read('actions/workflows/ci-quality.yml/runs?event=push&branch=main&head_sha='+staged.merge);
      if (!runs.length || runs.some(run=>run.status!=='completed')) return null;
      observed=only(runs,'exact automatic merge Quality run');
    }
  }
  if (!observed || observed.conclusion!=='success') return null;
  const runId=String(observed.id);
  assert.match(runId,id);
  const run=await read('actions/runs/'+runId+'/attempts/1');
  checkRun(run,{id:Number(runId),run_attempt:1,event:'push',head_branch:'main',
    path:'.github/workflows/ci-quality.yml',status:'completed',conclusion:'success'});
  assert.match(run.head_sha,sha);
  const {stage,merge}=staged??{};
  if (stage && run.head_sha!==merge) {
    assert.ok(squash,'ordinary Quality does not belong to the exact merge');
    assertSquashHealthSource(root,merge,run.head_sha);
  }
  const artifacts=await read('actions/runs/'+runId+'/artifacts?per_page=100');
  const hint=readQualityArtifact(only(artifacts.artifacts.filter(item=>item.name==='quality-policy-'+runId),
    'automatic pin artifact'),'registry.json');
  const pinnedState=loadRegistry(root,state.bootstrap,hint.registryCommit);
  if (stage) assert.deepEqual(stagedPolicyOnMain(root,pinnedState,run.head_sha,protectedSquashLookup)?.stage,stage,'Main run skipped staged policy');
  assert.equal(state.commit,hint.registryCommit,'Registry advanced after the Main pin');
  const active=staged?.policy??state.active;
  const publishedAt=stage?.qualifiedAt??git(root,'show','-s','--format=%cI',state.commit);
  const publication={commit:hint.registryCommit,active,publishedAt,...(stage && {control:run.head_sha})};
  const health=await readPinnedMainQuality({head:run.head_sha,runId,attempt:'1',publication},route=>scoped(read,route));
  if (activeHealth) {
    const receipt={publicationCommit:state.commit,policy:active,source:run.head_sha,quality:health};
    return {operation:'health',policy:active,source:run.head_sha,digest:digest(receipt),receipt};
  }
  return {operation:'activate-automatic',policy:active,control:stage.control,merge,
    ...(active.revision!==stage.policy.revision && {qualifiedPolicy:stage.policy}),
    ...(run.head_sha!==merge && {healthSource:run.head_sha}),health:{...health,source:run.head_sha}};
}

async function main([operation,root,bootstrap]) {
  const env=process.env;
  assert.equal(env.GITHUB_REPOSITORY,repo);
  assert.match(env.GITHUB_SHA,sha);
  assert.equal(git(root,'rev-parse','--is-bare-repository'),'true');
  const event=JSON.parse(fs.readFileSync(env.GITHUB_EVENT_PATH,'utf8'));
  const read=api();
  const [current,branch]=await Promise.all([read('branches/main'),read('branches/quality-policy-state')]);
  assert.equal(current.protected,true);
  assert.equal(current.commit.sha,env.GITHUB_SHA,'protected Main moved');
  const registry=readProtectedRegistry(root,bootstrap,branch);
  const state={...loadRegistry(root,bootstrap),bootstrap};
  assert.equal(state.commit,registry.registryCommit);
  let record;
  if (operation==='stage') {
    assert.equal(env.GITHUB_EVENT_NAME,'pull_request_target');
    record=await prepareStage(root,state,event,current,env,read);
  } else if (operation==='enroll') {
    assert.equal(env.GITHUB_EVENT_NAME,'workflow_dispatch');
    assert.equal(env.GITHUB_REF,'refs/heads/main');
    record=await prepareEnrollment(root,state,event,env,read);
  } else if (operation==='discard') {
    assert.equal(env.GITHUB_EVENT_NAME,'workflow_dispatch');
    assert.equal(env.GITHUB_REF,'refs/heads/main');
    await ownerOperation(env,read);
    assert.equal(event.inputs.rollback_registry,state.commit,'owner rollback Registry pin is stale');
    assert.equal(event.inputs.policy_control,env.GITHUB_SHA,'owner rollback Main control is stale');
    const effective=stagedPolicyOnMain(root,state,env.GITHUB_SHA,protectedSquashLookup);
    assert.ok(effective,'no staged policy is effective on protected Main');
    assert.equal(event.inputs.rollback_candidate,effective.stage.policy.revision,'owner rollback points to a different policy');
    record={operation:'discard-automatic',control:env.GITHUB_SHA,
      candidate:effective.stage.policy.revision,policy:state.active,run:env.GITHUB_RUN_ID};
  } else if (operation==='exception') {
    assert.equal(env.GITHUB_EVENT_NAME,'workflow_run');
    assert.equal(env.GITHUB_REF,'refs/heads/main');
    if (!state.enrollment) return console.log('null');
    const review=String(event.workflow_run.id);
    assert.match(review,id);
    const get=route=>scoped(read,route);
    const request=await readRegistryPublicationRequest(review,get);
    if (!request) return console.log('null');
    assert.equal(request.control,env.GITHUB_SHA,'owner review is stale');
    assert.equal(git(root,'merge-base',request.policy,env.GITHUB_SHA),request.policy,
      'exception must already be in protected Main history');
    console.log(JSON.stringify(await prepareRegistryTransition(root,bootstrap,review,request,get)));
    return;
  } else {
    assert.equal(operation,'health');
    assert.ok(['schedule','workflow_run'].includes(env.GITHUB_EVENT_NAME));
    assert.equal(env.GITHUB_REF,'refs/heads/main');
    if (state.enrollment) record=await prepareHealth(root,state,event,env.GITHUB_SHA,read);
  }
  if (!record) return console.log('null');
  // The actual writer independently checks Main and Registry again and uses
  // a normal fast-forward push after minting its scoped token.
  const next=record.operation==='health' ? appendPolicyHealth(root,bootstrap,state.commit,record)
    : appendAutomaticRecord(root,bootstrap,state.commit,record,protectedSquashLookup);
  console.log(JSON.stringify({operation:record.operation,previous:state.commit,commit:next.commit,
    policy:record.policy,control:record.control,pr:record.pr}));
}

if (process.argv[1]===fileURLToPath(import.meta.url)) await main(process.argv.slice(2));
