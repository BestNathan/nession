// Protected-main owner review of a proposed policy. This records the exact
// authorization scope. Activation separately needs execution and CAS evidence.
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {digest,repositoryGit} from '../../gates/lib/impact.mjs';
import {inspectBundle} from './quality-plan-bundle.mjs';
import {appendPolicyHealth,appendPolicyTransition,bootstrapRegistry,readProtectedRegistry,registryRef,verifyBootstrapForPublication} from './quality-policy-registry.mjs';
import {createTrustedReadContext,readAttemptJobs} from '../evidence/reader.mjs';
import {authenticatePolicy,completedStep,only,successfulJob,workflowSources} from '../evidence/quality-attempt.mjs';
import {readQualityArtifact} from '../evidence/quality-artifact.mjs';
import {approveAutomaticallyQualifiedWorkflow} from '../evidence/quality-preflight.mjs';
import {verifyHistoricalSource} from '../evidence/quality-history.mjs';
import {verifyJobArtifact} from './quality-impact-receipts.mjs';
import {verifyCompletedAttempt,verifyInlineEvidence} from './quality-atomic-receipts.mjs';
import {workflow} from './quality-impact.mjs';
import {verifyQualificationJobs} from './quality-plan-qualification.mjs';

const repo='BestNathan/nession';
const sha=/^[a-f0-9]{40}$/;
const seal=/^[a-f0-9]{64}$/;
const id=/^[1-9]\d*$/;

export function reviewRequest(raw) {
  const fields=['operation','control','active','policy','source','manifest','preflightRun','preflightAttempt'];
  if (Object.hasOwn(raw,'registryCommit')) {
    assert.match(raw.registryCommit,sha,'registryCommit');
    fields.push('registryCommit');
  }
  if (Object.hasOwn(raw,'plannerExerciseDigest')) {
    assert.match(raw.plannerExerciseDigest,seal,'plannerExerciseDigest');
    fields.push('plannerExerciseDigest');
  }
  if (Object.hasOwn(raw,'workloadExecution')) {
    assert.equal(raw.workloadExecution,true,'workloadExecution must be true');
    assert.match(raw.plannerExerciseDigest,seal,'workload execution needs a planner exercise');
    fields.push('workloadExecution');
  }
  if (Object.hasOwn(raw,'inlineQuality')) {
    assert.equal(raw.workloadExecution,true,'inline Quality needs hosted Gate execution');
    assert.ok(raw.inlineQuality && typeof raw.inlineQuality==='object','invalid inline Quality locator');
    const inlineFields = ['attempt','run'];
    if (Object.hasOwn(raw.inlineQuality,'pr')) {
      assert.match(raw.inlineQuality.pr,id,'invalid inline Quality PR number');
      inlineFields.push('pr');
    }
    assert.deepEqual(Object.keys(raw.inlineQuality).sort(),inlineFields.sort(),'invalid inline Quality locator');
    assert.match(raw.inlineQuality.run,id,'invalid inline Quality run');
    assert.match(raw.inlineQuality.attempt,id,'invalid inline Quality attempt');
    fields.push('inlineQuality');
  }
  if (Object.hasOwn(raw,'publishRegistry')) {
    assert.equal(raw.publishRegistry,true,'publishRegistry must be true');
    assert.match(raw.registryCommit,sha,'publication needs a registry commit');
    assert.ok(raw.inlineQuality,'publication needs inline Quality evidence');
    fields.push('publishRegistry');
  }
  if (Object.hasOwn(raw,'workflowProducerAdmission')) {
    assert.equal(raw.workflowProducerAdmission,true,'workflowProducerAdmission must be true');
    assert.equal(raw.operation,'activate','workflow producer admission requires an activation proposal');
    assert.equal(raw.active,raw.control,'workflow producer admission must bind the protected active base');
    assert.equal(raw.source,raw.policy,'workflow producer admission must qualify the exact policy source');
    assert.equal(raw.workloadExecution,true,'workflow producer admission needs hosted Gate execution');
    assert.ok(!raw.registryCommit && !raw.publishRegistry,'workflow producer admission cannot activate the registry');
    assert.ok(!raw.inlineQuality,'workflow producer admission cannot use candidate ordinary Quality to authorize itself');
    fields.push('workflowProducerAdmission');
  }
  assert.deepEqual(Object.keys(raw).sort(),[...fields].sort(),'incomplete review request');
  assert.ok(['activate','recover','rollback'].includes(raw.operation),'unknown transaction');
  for (const key of ['control','active','policy','source']) assert.match(raw[key],sha,key);
  assert.match(raw.manifest,seal,'manifest');
  for (const key of ['preflightRun','preflightAttempt']) assert.match(raw[key],id,key);
  return Object.fromEntries(fields.map(key=>[key,raw[key]]));
}

export function ownerDispatch(envelope,event,repository) {
  assert.equal(envelope.GITHUB_REPOSITORY,repo);
  assert.equal(event.repository.full_name,repo);
  assert.equal(repository.full_name,repo);
  assert.equal(envelope.GITHUB_EVENT_NAME,'workflow_dispatch');
  assert.equal(envelope.GITHUB_REF,'refs/heads/main');
  assert.equal(envelope.GITHUB_REF_PROTECTED,'true');
  assert.equal(envelope.GITHUB_RUN_ATTEMPT,'1','owner must make a fresh review');
  assert.equal(envelope.GITHUB_ACTOR,repository.owner.login);
  assert.equal(envelope.GITHUB_TRIGGERING_ACTOR,repository.owner.login);
  assert.equal(envelope.GITHUB_ACTOR_ID,String(repository.owner.id));
  assert.equal(event.sender.id,repository.owner.id);
  assert.equal(event.repository.id,repository.id);
  return repository.owner.id;
}

export async function readInlineQuality(qualification,locator,get,readArtifact=readQualityArtifact) {
  const {run:runId,attempt}=locator;
  assert.match(runId,id,'invalid inline Quality run');
  assert.match(attempt,id,'invalid inline Quality attempt');
  const {source:head,base}=qualification;
  assert.match(head,sha);
  assert.match(base,sha);
  const required = qualification.inline.filter(obligation=>obligation.decision==='required');
  const api = resource=>get('/repos/'+repo+'/'+resource);
  const route = 'actions/runs/'+runId+'/attempts/'+attempt;
  const run = await api(route);
  assert.equal(run.path,workflow,'foreign inline Quality workflow');
  assert.equal(run.repository?.full_name,repo);
  assert.equal(run.head_repository?.full_name,repo);
  assert.equal(String(run.id),runId);
  assert.equal(String(run.run_attempt),attempt);
  assert.equal(run.head_sha,head,'inline Quality source differs from qualification');
  let sources;
  let mergedPr;
  if (run.event==='push') {
    assert.equal(locator.pr,undefined,'a main push cannot name a PR');
    sources = workflowSources(run);
    const [commit,lineage] = await Promise.all([
      api('git/commits/'+head),api('compare/'+head+'...main?per_page=1'),
    ]);
    assert.equal(lineage.merge_base_commit?.sha,head,'inline Quality source is outside protected main');
    assert.equal(commit.sha,head);
    assert.equal(commit.parents[0]?.sha,base,'inline Quality base differs from qualification');
  } else if (run.event==='pull_request' && locator.pr) {
    assert.match(locator.pr,id,'invalid inline Quality PR number');
    const pr = await api('pulls/'+locator.pr);
    assert.equal(pr.merged,true,'inline Quality fallback requires a merged PR');
    const merge = await api('git/commits/'+pr.merge_commit_sha);
    verifyHistoricalSource({prNumber:Number(locator.pr),head,base},repo,pr,run,merge,{allowFailedAttempt:true,
      candidate:merge.parents.length===1?await api('git/commits/'+head):undefined});
    const lineage = await api('compare/'+merge.sha+'...main?per_page=1');
    assert.equal(lineage.merge_base_commit?.sha,merge.sha,'inline Quality PR merge is outside protected main');
    sources = [head,base,merge.sha];
    mergedPr = pr;
  } else {
    sources = workflowSources(run);
    const pr=only(run.pull_requests.filter(item=>item.head?.sha===head),'inline Quality PR');
    assert.equal(pr.base.ref,'main','inline Quality did not target main');
    const lineage=await api('compare/'+sources[1]+'...'+head+'?per_page=1');
    assert.equal(lineage.merge_base_commit?.sha,base,'inline Quality base differs from qualification');
  }
  const [{jobs},artifacts]=await Promise.all([
    readAttemptJobs(api,route+'/jobs?per_page=100'),api('actions/runs/'+runId+'/artifacts?per_page=100'),
  ]);
  const scope=only(jobs.filter(job=>job.name==='scope'),'inline Quality scope');
  successfulJob(scope,run);
  const artifact=verifyJobArtifact(artifacts,'quality-impact-'+runId+'-'+attempt,scope,run,{head});
  const report=await readArtifact(artifact,'quality-impact.json');
  const expected={repo,event:run.event,head,base,runId,attempt,policySha:report.policySha,reportDigest:report.reportDigest};
  const approveWorkflow=approveAutomaticallyQualifiedWorkflow(run,api,readArtifact,()=>mergedPr);
  // Historical merges still authenticate the actual workflow blob. Their
  // independently qualified candidate may authorize the byte-identical blob
  // in the verified merge, never a different file at that revision.
  await authenticatePolicy(expected,sources,(_,resource)=>api(resource),change=>
    approveWorkflow(change.source===mergedPr?.merge_commit_sha ? {...change,source:head} : change));
  return verifyInlineEvidence({report,expected,run,jobs,artifacts},required);
}

export function verifyReviewedWorkflowChange({request,baseline,candidate,exercise}) {
  assert.equal(exercise.base,request.active,'workflow producer admission uses a different exercise base');
  assert.equal(exercise.source,request.source,'workflow producer admission uses a different exercise source');
  assert.equal(baseline.revision,request.active,'workflow producer admission baseline differs');
  assert.equal(candidate.revision,request.policy,'workflow producer admission candidate differs');
  assert.deepEqual(candidate.objects.runner,baseline.objects.runner,'workflow producer admission changed shared runner');
  const blob = manifest => {
    const entry=only(manifest.objects.dispatch.filter(item=>item.file===workflow),'workflow producer');
    assert.equal(entry.mode,'100644','workflow producer is not a regular file');
    assert.match(entry.oid,sha,'invalid workflow producer blob');
    return entry.oid;
  };
  const previousWorkflow=blob(baseline), nextWorkflow=blob(candidate);
  assert.notEqual(nextWorkflow,previousWorkflow,'workflow producer did not change');
  return {base:request.active,source:request.source,previousWorkflow,workflow:nextWorkflow};
}

export async function reviewedPreflight(request,get,readArtifact) {
  const api=resource=>get('/repos/'+repo+'/'+resource);
  const route='actions/runs/'+request.preflightRun+'/attempts/'+request.preflightAttempt;
  const [run,{jobs},artifacts,source,ancestry]=await Promise.all([api(route),readAttemptJobs(api,route+'/jobs?per_page=100'),
    api('actions/runs/'+request.preflightRun+'/artifacts?per_page=100'),api('git/commits/'+request.source),
    api('compare/'+request.active+'...'+request.control+'?per_page=1')]);
  assert.equal(ancestry.merge_base_commit?.sha,request.active,'unprotected expected active policy');
  assert.equal(source.sha,request.source);
  assert.equal(String(run.id),request.preflightRun);
  assert.equal(String(run.run_attempt),request.preflightAttempt);
  assert.equal(run.repository.full_name,repo);
  assert.equal(run.head_repository.full_name,repo);
  assert.equal(run.path,'.github/workflows/ci-quality-policy-preflight.yml');
  assert.equal(run.event,'workflow_dispatch');
  assert.equal(run.head_branch,'main');
  assert.equal(run.head_sha,request.control);
  assert.equal(run.status,'completed');
  assert.equal(run.conclusion,'success');
  const job=only(jobs.filter(j=>j.name==='inspect'),'independent inspection job');
  successfulJob(job,run);
  completedStep(job,'Validate immutable revisions');
  completedStep(job,'Inspect policy components and obligations');
  completedStep(job,'Preserve exact revision comparison');
  const artifact=verifyJobArtifact(artifacts,'quality-preflight-'+run.id+'-'+run.run_attempt,job,run,{head:request.control});
  const report=await readArtifact(artifact,'quality-preflight.json');
  assert.deepEqual(report.blockers,[],'policy compatibility blockers');
  assert.equal(report.schemaVersion,1);
  assert.equal(report.registryCommit,request.registryCommit,'review must bind the preflight registry commit');
  for (const [manifest,revision] of [[report.baseline,request.active],[report.candidate,request.policy]]) {
    const {manifestDigest,...payload}=manifest;
    assert.equal(payload.revision,revision,'policy comparison revision');
    assert.equal(digest(payload),manifestDigest,'unsealed policy manifest');
  }
  assert.equal(report.candidate.manifestDigest,request.manifest);
  const proof = {run:run.id,attempt:run.run_attempt,job:job.id,artifact:artifact.id,artifactDigest:artifact.digest};
  if (request.plannerExerciseDigest) {
    for (const step of ['Fetch immutable planner exercise source','Prepare isolated planner environment',
      'Exercise candidate planner without credentials','Authenticate observed planner outputs',
      'Preserve authenticated planner exercise']) completedStep(job,step);
    const exercise = verifyJobArtifact(artifacts,'quality-planner-qualification-'+run.id+'-'+run.run_attempt,
      job,run,{head:request.control});
    const observed = await readArtifact(exercise,'quality-planner-qualification.json');
    const {qualificationDigest,...payload} = observed;
    assert.equal(qualificationDigest,digest(payload),'unsealed planner exercise');
    assert.equal(qualificationDigest,request.plannerExerciseDigest,'review planner exercise mismatch');
    assert.equal(payload.schemaVersion,1);
    assert.equal(payload.kind,'quality-planner-qualification');
    assert.equal(payload.repository,repo);
    assert.equal(payload.runId,request.preflightRun);
    assert.equal(payload.attempt,request.preflightAttempt);
    assert.equal(payload.control,request.control);
    assert.equal(payload.active,request.active);
    assert.equal(payload.candidate,request.policy);
    assert.equal(payload.manifest,request.manifest);
    assert.equal(payload.source,request.source,'planner exercise source mismatch');
    assert.equal(payload.registryCommit,request.registryCommit ?? null);
    proof.plannerExercise = {artifact:exercise.id,artifactDigest:exercise.digest,qualificationDigest};
    if (request.workloadExecution) proof.workload = verifyQualificationJobs(observed,run,jobs);
    if (request.inlineQuality) proof.inline = await readInlineQuality(payload,request.inlineQuality,get,readArtifact);
    if (request.workflowProducerAdmission) proof.producerAdmission=verifyReviewedWorkflowChange({
      request,baseline:report.baseline,candidate:report.candidate,exercise:payload,
    });
  }
  return proof;
}

async function readOwnerReviewRecord(runId,get,readArtifact) {
  assert.match(runId,id,'expected review run ID');
  const prefix='/repos/'+repo;
  const route=prefix+'/actions/runs/'+runId+'/attempts/1';
  const [repository,run,{jobs},artifacts]=await Promise.all([
    get(prefix),get(route),readAttemptJobs(get,route+'/jobs?per_page=100'),
    get(prefix+'/actions/runs/'+runId+'/artifacts?per_page=100'),
  ]);
  assert.equal(repository.full_name,repo);
  assert.equal(String(run.id),runId);
  assert.equal(run.run_attempt,1);
  assert.equal(run.repository.id,repository.id);
  assert.equal(run.head_repository.id,repository.id);
  assert.equal(run.event,'workflow_dispatch');
  assert.equal(run.path,'.github/workflows/ci-quality-policy-review.yml');
  assert.equal(run.head_branch,'main');
  assert.match(run.head_sha,sha);
  assert.equal(run.status,'completed');
  assert.equal(run.conclusion,'success');
  assert.equal(run.actor.id,repository.owner.id);
  assert.equal(run.triggering_actor.id,repository.owner.id);
  const job=only(jobs.filter(j=>j.name==='review'),'owner review job');
  successfulJob(job,run);
  completedStep(job,'Authenticate owner, revisions and independent preflight');
  const artifact=verifyJobArtifact(artifacts,'quality-review-'+runId+'-1',job,run,{head:run.head_sha});
  const record=await readArtifact(artifact,'quality-review.json');
  const {reviewDigest,...payload}=record;
  assert.equal(digest(payload),reviewDigest,'unsealed owner review');
  assert.equal(payload.ownerId,repository.owner.id);
  assert.equal(payload.schemaVersion,1);
  assert.equal(payload.repository,repo);
  const request=reviewRequest(payload.request);
  assert.equal(request.control,run.head_sha);
  const lineage=await get(prefix+'/compare/'+request.control+'...main?per_page=1');
  assert.equal(lineage.merge_base_commit?.sha,request.control,'unprotected review control');
  completedStep(job,'Record owner review ['+reviewDigest+']');
  return {record,request,review:{run:run.id,attempt:1,job:job.id,artifact:artifact.id,
    artifactDigest:artifact.digest,reviewDigest,completedAt:job.completed_at}};
}

// The writer discovers intent from the owner's sealed review, then independently
// recomputes its execution proof again before it prepares a transition.
export async function readRegistryPublicationRequest(runId,get,readArtifact=readQualityArtifact) {
  const {request} = await readOwnerReviewRecord(runId,get,readArtifact);
  return request.publishRegistry===true ? request : null;
}

export async function readOwnerStageReview(runId,expected,get,readArtifact=readQualityArtifact) {
  const {record,request,review}=await readOwnerReviewRecord(runId,get,readArtifact);
  assert.equal(request.operation,'activate','exception review must authorize activation');
  assert.equal(request.publishRegistry,undefined,'stage review may not write ahead of merge');
  assert.equal(request.workloadExecution,true,'stage review needs independently verified Gate execution');
  for (const [key,value] of Object.entries(expected)) assert.equal(request[key],value,'stage review does not bind '+key);
  const proof=await reviewedPreflight(request,get,readArtifact);
  assert.deepEqual(record.proof,proof,'stage review receipt differs from protected execution');
  return {id:review.run,actor:record.ownerId,source:request.source,reviewedAt:review.completedAt,
    artifact:review.artifact,digest:review.reviewDigest};
}

async function readOwnerReviewEvidence(runId,expected,get,readArtifact) {
  const request=reviewRequest(expected);
  const {record,review}=await readOwnerReviewRecord(runId,get,readArtifact);
  assert.deepEqual(record.request,request,'owner review does not bind the expected transaction');
  const proof=await reviewedPreflight(request,get,readArtifact);
  assert.deepEqual(record.proof,proof,'owner review does not bind the independently verified execution');
  return {proof,review};
}

export async function readOwnerReview(runId,expected,get,readArtifact=readQualityArtifact) {
  return (await readOwnerReviewEvidence(runId,expected,get,readArtifact)).review;
}

export async function readReviewedWorkflowAdmission(runId,expected,get,readArtifact=readQualityArtifact) {
  const {request}=await readOwnerReviewRecord(runId,get,readArtifact);
  assert.equal(request.workflowProducerAdmission,true,'owner review does not authorize workflow producer admission');
  assert.equal(request.active,expected.base,'owner review belongs to a different protected base');
  assert.equal(request.source,expected.source,'owner review belongs to a different PR head');
  const {review,proof}=await readOwnerReviewEvidence(runId,request,get,readArtifact);
  const admission=proof.producerAdmission;
  assert.equal(admission.previousWorkflow,expected.previousWorkflow,'owner review binds a different baseline workflow blob');
  assert.equal(admission.workflow,expected.workflow,'owner review binds a different proposed workflow blob');
  return {review,admission};
}

export function registryTransitionRecord(registry,request,approval,qualification) {
  assert.equal(registry.registryCommit,request.registryCommit,'stale registry revision');
  assert.equal(registry.active.revision,request.active,'stale active policy');
  const {workload,inline} = qualification;
  assert.ok(workload && request.workloadExecution,'missing hosted Gate execution');
  assert.ok(inline && request.inlineQuality,'missing inline Quality evidence');
  assert.equal(workload.qualificationDigest,request.plannerExerciseDigest,'different qualification digest');
  assert.equal(workload.source,request.source,'workload evidence belongs to a different source');
  assert.equal(inline.source,request.source,'inline Quality evidence belongs to a different source');
  assert.equal(String(inline.run),request.inlineQuality.run);
  assert.equal(String(inline.attempt),request.inlineQuality.attempt);
  assert.deepEqual(inline.obligations.map(item=>item.id).sort(),[...workload.inlineRequired].sort(),
    'incomplete inline obligations');
  const scoped = {operation:request.operation,expectedActive:registry.active,
    policy:{revision:request.policy,manifest:request.manifest},source:request.source,
    control:request.control,registryCommit:request.registryCommit};
  return {
    review:{request:scoped,digest:approval.reviewDigest,receipt:approval},
    qualification:{request:scoped,digest:digest(qualification),receipt:qualification},
  };
}

// Prepare an append-only transition locally so a separate authorized writer
// can publish the exact commit with a normal fast-forward update.
export async function prepareRegistryTransition(root,bootstrap,reviewRunId,expected,get,readArtifact=readQualityArtifact) {
  const request = reviewRequest(expected);
  assert.match(request.registryCommit,sha,'missing registry commit');
  assert.equal(request.workloadExecution,true,'missing hosted Gate execution');
  assert.ok(request.inlineQuality,'missing inline Quality evidence');
  const bare = repositoryGit(root,['rev-parse','--is-bare-repository']).toString('utf8').trim();
  assert.equal(bare,'true','prepare the registry transition in a separate bare repository');
  const api = resource=>get('/repos/'+repo+'/'+resource);
  const {proof,review} = await readOwnerReviewEvidence(reviewRunId,request,get,readArtifact);
  const [branch,main] = await Promise.all([
    api('branches/quality-policy-state'),api('git/ref/heads/main'),
  ]);
  assert.equal(main.object?.sha,request.control,'protected main moved since the owner review');
  const registry = readProtectedRegistry(root,bootstrap,branch);
  const evidence = registryTransitionRecord(registry,request,review,proof);
  assert.equal(inspectBundle(root,request.policy).manifestDigest,request.manifest,'proposed policy manifest mismatch');
  const {commit,active,lastKnownGood,healthy} = appendPolicyTransition(root,bootstrap,registry.registryCommit,evidence);
  return {operation:request.operation,previous:registry.registryCommit,commit,active,lastKnownGood,healthy,
    reviewDigest:evidence.review.digest,qualificationDigest:evidence.qualification.digest};
}

export function verifyRegistryPublicationRecord({gitCommit,record,publication,request,approval,proof}) {
  assert.equal(publication.ref,registryRef,'unexpected published registry ref');
  assert.equal(publication.commit,gitCommit.sha,'published commit differs from GitHub');
  assert.equal(publication.previous,request.registryCommit,'publication does not bind registry parent');
  assert.deepEqual(gitCommit.parents.map(parent=>parent.sha),[request.registryCommit],
    'published commit has an unexpected registry parent');
  assert.equal(publication.operation,request.operation);
  assert.deepEqual(publication.active,{revision:request.policy,manifest:request.manifest});
  assert.equal(publication.healthy,false,'publication cannot certify post-transition health');
  assert.deepEqual(record.review.receipt,approval,'registry record does not bind the owner review receipt');
  const registry = {registryCommit:publication.previous,active:record.review.request.expectedActive};
  assert.match(registry.active.manifest,seal,'invalid predecessor manifest');
  const evidence = registryTransitionRecord(registry,request,approval,proof);
  assert.deepEqual(record,{schemaVersion:1,operation:request.operation,...evidence},
    'published registry record differs from the reviewed execution evidence');
  assert.equal(publication.reviewDigest,evidence.review.digest);
  assert.equal(publication.qualificationDigest,evidence.qualification.digest);
  return publication;
}

export async function readRegistryPublication({runId,attempt,reviewRun,commit,expected},get,readArtifact=readQualityArtifact) {
  for (const identifier of [runId,attempt,reviewRun]) assert.match(identifier,id);
  assert.match(commit,sha);
  const request = reviewRequest(expected);
  assert.equal(request.publishRegistry,true,'owner review does not authorize publication');
  const api = resource=>get('/repos/'+repo+'/'+resource);
  const route = 'actions/runs/'+runId+'/attempts/'+attempt;
  const [run,{jobs},artifacts,control] = await Promise.all([
    api(route),readAttemptJobs(api,route+'/jobs?per_page=100'),api('actions/runs/'+runId+'/artifacts?per_page=100'),
    api('compare/'+request.control+'...main?per_page=1'),
  ]);
  assert.equal(control.merge_base_commit?.sha,request.control,'unprotected publication control');
  assert.equal(String(run.id),runId);
  assert.equal(String(run.run_attempt),attempt);
  assert.equal(run.repository?.full_name,repo);
  assert.equal(run.head_repository?.full_name,repo);
  assert.equal(run.event,'workflow_run');
  assert.equal(run.path,'.github/workflows/ci-quality-policy-registry.yml');
  assert.equal(run.head_branch,'main');
  assert.equal(run.head_sha,request.control);
  assert.equal(run.status,'completed');
  assert.equal(run.conclusion,'success');
  const job = only(jobs.filter(item=>['publish','automatic'].includes(item.name) && item.conclusion==='success'),
    'registry publication job');
  successfulJob(job,run);
  const steps=job.name==='publish'
    ? ['Prepare the reviewed append-only transition','Mint the scoped registry writer token',
      'Publish and verify the exact registry transition','Preserve the verified registry publication']
    : ['Authenticate exact enrollment or ordinary Main health','Mint scoped Registry writer for the authenticated record',
      'Publish and read back the automatic Registry record','Preserve the enrolled exception publication'];
  for (const step of steps) completedStep(job,step);
  const artifact = verifyJobArtifact(artifacts,'quality-registry-publication-'+runId+'-'+attempt,job,run,{head:request.control});
  const publication = await readArtifact(artifact,'quality-publication.json');
  assert.equal(publication.run,runId);
  assert.equal(publication.attempt,attempt);
  assert.equal(publication.reviewRun,reviewRun);
  assert.equal(publication.commit,commit);
  const [gitCommit,branch,{review:approval,proof}] = await Promise.all([
    api('git/commits/'+commit),api('branches/quality-policy-state'),
    readOwnerReviewEvidence(reviewRun,request,get,readArtifact),
  ]);
  assert.ok(Date.parse(job.started_at) >= Date.parse(approval.completedAt),
    'registry publication began before the owner review completed');
  assert.equal(branch.name,'quality-policy-state');
  assert.equal(branch.protected,true,'published registry is not protected');
  assert.match(branch.commit?.sha,sha);
  assert.equal(gitCommit.sha,commit);
  assert.match(gitCommit.tree?.sha,sha);
  const [lineage,tree] = await Promise.all([
    api('compare/'+commit+'...'+branch.commit.sha+'?per_page=1'),api('git/trees/'+gitCommit.tree.sha),
  ]);
  assert.equal(lineage.merge_base_commit?.sha,commit,'published commit is outside the protected registry');
  assert.equal(tree.truncated,false);
  assert.equal(tree.sha,gitCommit.tree.sha);
  const entry = only(tree.tree,'registry record file');
  assert.equal(entry.path,'quality-policy.json');
  assert.equal(entry.type,'blob');
  assert.equal(entry.mode,'100644');
  assert.match(entry.sha,sha);
  const blob = await api('git/blobs/'+entry.sha);
  assert.equal(blob.sha,entry.sha);
  assert.equal(blob.encoding,'base64');
  const bytes = Buffer.from(blob.content,'base64');
  assert.equal(bytes.length,blob.size);
  assert.equal(createHash('sha1').update('blob '+bytes.length+'\0').update(bytes).digest('hex'),entry.sha);
  const record = JSON.parse(bytes.toString('utf8'));
  const receipt = verifyRegistryPublicationRecord({gitCommit,record,publication,request,approval,proof});
  return {...receipt,job:job.id,artifact:artifact.id,artifactDigest:artifact.digest,
    publishedAt:artifact.created_at,registryTip:branch.commit.sha};
}

// The current main-merge activation must carry the reviewed tree, even if
// GitHub generated a different commit SHA for the two-parent merge.
export function verifyActivationSource({request, pr, review, merge, candidate, run}) {
  assert.equal(request.operation, 'activate', 'expected merge activation review');
  assert.equal(request.control, request.active, 'review must match the active main base');
  assert.equal(request.source, request.policy, 'review must bind the policy source tree');
  assert.equal(pr.merged, true, 'activation PR is not merged');
  assert.equal(pr.base.ref, 'main');
  assert.equal(pr.base.repo.full_name, repo);
  assert.equal(pr.head.repo.full_name, repo);
  assert.equal(pr.base.sha, request.active, 'stale activation base');
  assert.equal(pr.head.sha, request.source, 'unreviewed activation source');
  assert.equal(merge.sha, pr.merge_commit_sha);
  assert.deepEqual(merge.parents.map(parent => parent.sha), [request.active, request.source],
    'activation merge has unexpected parents');
  assert.equal(candidate.sha, request.source);
  assert.match(candidate.tree.sha, sha);
  assert.equal(merge.tree.sha, candidate.tree.sha, 'activation must retain the reviewed tree');
  assert.ok(Date.parse(review.completedAt) <= Date.parse(pr.merged_at), 'review must complete before activation');
  assert.ok(run.event === 'push' && run.head_branch === 'main', 'expected protected main push');
  assert.equal(run.head_repository?.full_name, repo);
  assert.equal(run.head_sha, merge.sha, 'health run belongs to another source');
  assert.ok(Date.parse(run.created_at) >= Date.parse(pr.merged_at), 'health run must start after activation');
  return merge.sha;
}

export function verifyRegistryHealthPin({pin,scope,run,publication}) {
  const {pinDigest,...payload} = pin;
  assert.equal(pinDigest,digest(payload),'registry pin digest mismatch');
  assert.match(pin.bootstrap,sha,'invalid registry bootstrap');
  assert.equal(pin.registryCommit,publication.commit,'health run pinned a different registry commit');
  assert.deepEqual(pin.policy,publication.active,'health run pinned a different policy');
  assert.deepEqual(payload,{schemaVersion:1,kind:'quality-registry-pin',
    identity:{repository:repo,event:'push',source:run.head_sha,runId:String(run.id)},
    bootstrap:pin.bootstrap,registryCommit:publication.commit,policy:publication.active,
    ...(publication.control && {control:publication.control})});
  assert.ok(Date.parse(run.created_at) >= Date.parse(publication.publishedAt),
    'health run began before registry publication');
  completedStep(scope,'Bind protected registry pin ['+pinDigest+']');
  return pinDigest;
}

async function verifyMainQualityExecution(expected, run, api, readArtifact, publication) {
  const {head,runId,attempt} = expected;
  const route = 'actions/runs/' + runId + '/attempts/' + attempt;
  const [{jobs}, artifacts] = await Promise.all([
    readAttemptJobs(api, route + '/jobs?per_page=100'), api('actions/runs/' + runId + '/artifacts?per_page=100'),
  ]);
  const scope = only(jobs.filter(job => job.name === 'scope'), 'main Quality scope job');
  completedStep(scope, 'Bind protected Quality policy [' + expected.policySha + ']');
  let registry;
  if (publication) {
    completedStep(scope,'Preserve the protected policy pin for reruns');
    const pinArtifact = verifyJobArtifact(artifacts,'quality-policy-'+runId,scope,run,expected);
    const pin = await readArtifact(pinArtifact,'registry.json');
    const pinDigest = verifyRegistryHealthPin({pin,scope,run,publication});
    registry = {commit:publication.commit,pinDigest,artifact:pinArtifact.id,artifactDigest:pinArtifact.digest};
  }
  const artifact = verifyJobArtifact(artifacts, 'quality-impact-' + runId + '-' + attempt, scope, run, expected);
  const report = await readArtifact(artifact, 'quality-impact.json');
  const bound = {...expected,reportDigest:report.reportDigest};
  await authenticatePolicy(bound, head, (_, resource) => api(resource));
  const receipt = verifyCompletedAttempt({report,expected:bound,run,jobs,artifacts});
  return {run:run.id,attempt:run.run_attempt,job:receipt.verifierId,artifact:artifact.id,
    artifactDigest:artifact.digest,planDigest:receipt.reportDigest,
    selected:receipt.selectedCount,executed:receipt.executedCount,...(registry && {registry})};
}

// Bootstrap evidence comes from real execution of the previously active main
// policy. This readback grants no authority to move the registry.
async function readProtectedMainAttempt({head,runId,attempt}, get) {
  assert.match(head,sha);
  for (const identifier of [runId,attempt]) assert.match(identifier,id);
  const api = resource => get('/repos/' + repo + '/' + resource);
  const [commit, ancestry, run] = await Promise.all([
    api('git/commits/' + head), api('compare/' + head + '...main?per_page=1'),
    api('actions/runs/' + runId + '/attempts/' + attempt),
  ]);
  assert.equal(ancestry.merge_base_commit?.sha,head,'health source is outside protected main');
  assert.ok(run.event === 'push' && run.head_branch === 'main','expected protected main push');
  assert.equal(run.head_repository?.full_name,repo);
  assert.equal(run.head_sha,head,'health run belongs to another source');
  assert.equal(commit.sha,head);
  const base = commit.parents?.[0]?.sha;
  assert.match(base,sha,'health source has no main parent');
  return {base,run,api};
}

export async function readMainPolicyHealth({head,runId,attempt}, get, readArtifact = readQualityArtifact) {
  const {base,run,api} = await readProtectedMainAttempt({head,runId,attempt},get);
  const expected = {repo,event:'push',head,base,policySha:head,runId,attempt};
  return {head,base,policy:head,health:await verifyMainQualityExecution(expected,run,api,readArtifact)};
}

export async function readPinnedMainQuality({head,runId,attempt,publication},get,readArtifact=readQualityArtifact) {
  const {base,run,api} = await readProtectedMainAttempt({head,runId,attempt},get);
  const expected={repo,event:'push',head,base,policySha:publication.active.revision,runId,attempt};
  return verifyMainQualityExecution(expected,run,api,readArtifact,publication);
}

export async function readRegistryBootstrapHealth(locator,bootstrap,get,readArtifact=readQualityArtifact) {
  assert.deepEqual(Object.keys(locator).sort(),['head','runId'],'invalid registry admission locator');
  const {head,runId}=locator;
  const attempt='1';
  const {base,run,api}=await readProtectedMainAttempt({head,runId,attempt},get);
  const expected={repo,event:'push',head,base,policySha:bootstrap.policy.revision,runId,attempt};
  const publication={commit:bootstrap.bootstrap,active:bootstrap.policy,publishedAt:bootstrap.publishedAt};
  const health=await verifyMainQualityExecution(expected,run,api,readArtifact,publication);
  return {head,health};
}

export async function readRegistryPolicyHealth({publication,head,runId}, get, readArtifact = readQualityArtifact) {
  // The first attempt owns the archived run pin. A fresh main observation keeps
  // the publication, pin and Gate execution in authenticated chronological order.
  const attempt = '1';
  const [published,{base,run,api}] = await Promise.all([
    readRegistryPublication(publication,get,readArtifact),
    readProtectedMainAttempt({head,runId,attempt},get),
  ]);
  assert.equal(run.conclusion,'success','ordinary main Quality did not pass');
  const expected = {repo,event:'push',head,base,policySha:published.active.revision,runId,attempt};
  const health = await verifyMainQualityExecution(expected,run,api,readArtifact,published);
  return {head,base,policy:published.active,publication:published,health};
}

export function registryHealthRecord(registry, {head,policy,publication,health}) {
  assert.match(head,sha,'invalid health source');
  assert.equal(registry.registryCommit,publication.commit,'protected registry moved since the health observation');
  assert.equal(health.registry.commit,publication.commit,'health pin does not bind the published commit');
  assert.deepEqual(registry.active,policy,'health policy is no longer active');
  assert.equal(registry.healthy,false,'active policy health already recorded');
  assert.equal(health.executed,health.selected,'incomplete ordinary Gate execution');
  const receipt = {publicationCommit:publication.commit,policy,source:head,health};
  return {policy,source:head,digest:digest(receipt),receipt};
}

export function registryHealthLocator(input) {
  assert.deepEqual(Object.keys(input ?? {}).sort(),['head','publication','runId'],'invalid health request fields');
  const {head,runId,publication}=input;
  assert.match(head,sha,'invalid health Quality source');
  assert.match(runId,id,'invalid health Quality run');
  assert.deepEqual(Object.keys(publication ?? {}).sort(),['attempt','commit','expected','reviewRun','runId'],
    'invalid health publication locator fields');
  assert.match(publication.runId,id,'invalid publication run');
  assert.match(publication.attempt,id,'invalid publication attempt');
  assert.match(publication.reviewRun,id,'invalid publication review run');
  assert.match(publication.commit,sha,'invalid publication commit');
  const expected=reviewRequest(publication.expected);
  assert.equal(expected.publishRegistry,true,'health requires a reviewed registry publication');
  return {head,runId,publication:{...publication,expected}};
}

export async function prepareRegistryHealth(root,bootstrap,locator,get,readArtifact=readQualityArtifact) {
  const bare = repositoryGit(root,['rev-parse','--is-bare-repository']).toString('utf8').trim();
  assert.equal(bare,'true','prepare the registry health record in a separate bare repository');
  const proof = await readRegistryPolicyHealth(locator,get,readArtifact);
  const branch = await get('/repos/'+repo+'/branches/quality-policy-state');
  const registry = readProtectedRegistry(root,bootstrap,branch);
  const observation = registryHealthRecord(registry,proof);
  const {commit,active,healthy} = appendPolicyHealth(root,bootstrap,registry.registryCommit,observation);
  return {previous:registry.registryCommit,commit,active,healthy,observation};
}

export async function prepareRegistryBootstrap(root, locator, get) {
  const bare = repositoryGit(root,['rev-parse','--is-bare-repository']).toString('utf8').trim();
  assert.equal(bare,'true','prepare the registry bootstrap in a separate bare repository');
  const proof = await readMainPolicyHealth(locator,get);
  const main = await get('/repos/' + repo + '/git/ref/heads/main');
  assert.equal(main.object?.sha,proof.policy,'protected main moved since the bootstrap health source');
  const revision = proof.policy;
  const policy = {revision,manifest:inspectBundle(root,revision).manifestDigest};
  const health = {source:proof.head,...proof.health};
  const bootstrap = bootstrapRegistry(root,policy,health);
  return {bootstrap,policy,health};
}

export function verifyPublishedRegistryBootstrap({expected,gitCommit,entry,observation,publication,state}) {
  assert.equal(gitCommit.sha,expected.commit);
  assert.deepEqual(gitCommit.parents,[],'bootstrap must have no Git parent');
  assert.deepEqual({type:entry.type,mode:entry.mode,path:entry.path,sha:entry.sha},
    {type:'blob',mode:'100644',path:'quality-policy.json',sha:expected.record},
    'Git tree does not contain the approved bootstrap record');
  assert.equal(publication.bootstrap,expected.commit);
  assert.equal(publication.record,expected.record);
  assert.equal(publication.run,expected.runId);
  assert.equal(publication.attempt,'1');
  assert.equal(observation.head,expected.revision);
  assert.equal(publication.policy.revision,observation.policy);
  assert.match(publication.policy.manifest,seal);
  assert.deepEqual(publication.health,{source:observation.head,...observation.health},
    'bootstrap record differs from witnessed Quality');
  assert.deepEqual(state,{schemaVersion:1,operation:'bootstrap',policy:publication.policy,health:publication.health},
    'publication does not match the immutable registry record');
  return publication;
}

export async function readRegistryBootstrapPublication(expected,get,readArtifact=readQualityArtifact) {
  const {runId,commit,record,revision,qualityRun,qualityAttempt}=expected;
  for (const value of [runId,qualityRun,qualityAttempt]) assert.match(value,id);
  for (const value of [commit,record,revision]) assert.match(value,sha);
  const prefix='/repos/'+repo;
  const api=resource=>get(prefix+'/'+resource);
  const route='actions/runs/'+runId+'/attempts/1';
  const [repository,run,{jobs},artifacts,gitCommit,branch,observation] = await Promise.all([
    get(prefix),api(route),readAttemptJobs(api,route+'/jobs?per_page=100'),
    api('actions/runs/'+runId+'/artifacts?per_page=100'),api('git/commits/'+commit),
    api('branches/quality-policy-state'),
    readMainPolicyHealth({head:revision,runId:qualityRun,attempt:qualityAttempt},get,readArtifact),
  ]);
  assert.equal(repository.full_name,repo);
  assert.equal(String(run.id),runId);
  assert.equal(run.run_attempt,1);
  assert.equal(run.repository.id,repository.id);
  assert.equal(run.head_repository.id,repository.id);
  assert.equal(run.actor.id,repository.owner.id);
  assert.equal(run.triggering_actor.id,repository.owner.id);
  assert.equal(run.event,'workflow_dispatch');
  assert.equal(run.path,'.github/workflows/ci-quality-policy-registry.yml');
  assert.equal(run.head_branch,'main');
  assert.equal(run.head_sha,revision);
  assert.equal(run.status,'completed');
  assert.equal(run.conclusion,'success');
  const job=only(jobs.filter(item=>item.name==='bootstrap'),'registry bootstrap job');
  successfulJob(job,run);
  for (const step of ['Rebuild the approved registry record from main Quality','Mint the scoped registry writer token',
    'Create and read back the protected registry','Preserve the registry bootstrap publication']) completedStep(job,step);
  const artifact=verifyJobArtifact(artifacts,'quality-registry-bootstrap-'+runId+'-1',job,run,{head:revision});
  assert.equal(branch.name,'quality-policy-state');
  assert.equal(branch.protected,true,'published registry is not protected');
  assert.match(branch.commit?.sha,sha);
  assert.match(gitCommit.tree?.sha,sha);
  const [publication,lineage,tree,blob]=await Promise.all([
    readArtifact(artifact,'quality-bootstrap-publication.json'),
    api('compare/'+commit+'...'+branch.commit.sha+'?per_page=1'),
    api('git/trees/'+gitCommit.tree.sha),api('git/blobs/'+record),
  ]);
  assert.equal(lineage.merge_base_commit?.sha,commit,'bootstrap is outside the protected registry history');
  assert.equal(tree.sha,gitCommit.tree.sha);
  assert.equal(tree.truncated,false);
  const entry=only(tree.tree,'bootstrap record file');
  assert.equal(blob.sha,record);
  assert.equal(blob.encoding,'base64');
  const bytes=Buffer.from(blob.content,'base64');
  assert.equal(bytes.length,blob.size);
  assert.equal(createHash('sha1').update('blob '+bytes.length+'\0').update(bytes).digest('hex'),record);
  const state=JSON.parse(bytes.toString('utf8'));
  const receipt=verifyPublishedRegistryBootstrap({expected,gitCommit,entry,observation,publication,state});
  return {...receipt,publishedAt:job.completed_at,job:job.id,artifact:artifact.id,artifactDigest:artifact.digest};
}

export async function readActivationHealth({reviewRunId, request, prNumber, runId, attempt}, get,
  readArtifact = readQualityArtifact) {
  for (const identifier of [prNumber, runId, attempt]) assert.match(identifier, id);
  request = reviewRequest(request);
  const api = resource => get('/repos/' + repo + '/' + resource);
  const route = 'actions/runs/' + runId + '/attempts/' + attempt;
  const [review, pr, candidate, run] = await Promise.all([
    readOwnerReview(reviewRunId, request, get, readArtifact),
    api('pulls/' + prNumber), api('git/commits/' + request.source), api(route),
  ]);
  assert.equal(String(pr.number), prNumber);
  assert.match(pr.merge_commit_sha, sha);
  const merge = await api('git/commits/' + pr.merge_commit_sha);
  const head = verifyActivationSource({request, pr, review, merge, candidate, run});
  const expected = {repo, event:'push', head, base:request.active, policySha:head, runId, attempt};
  const health = await verifyMainQualityExecution(expected,run,api,readArtifact);
  return {
    schemaVersion:1, operation:request.operation, pr:pr.number, previousPolicy:request.active,
    approvedPolicy:request.policy, activePolicy:head, manifest:request.manifest, review,
    health,
  };
}

if (process.argv[1] && path.resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  const get=createTrustedReadContext({}).getJson;
  if (process.argv[2]==='read-review') {
    assert.equal(process.argv.length,5,'usage: read-review RUN_ID EXPECTED_REQUEST.json');
    const expected=JSON.parse(fs.readFileSync(process.argv[4],'utf8'));
    console.log(JSON.stringify(await readOwnerReview(process.argv[3],expected,get)));
  } else if (process.argv[2]==='read-reviewed-workflow-admission') {
    assert.equal(process.argv.length,8,
      'usage: read-reviewed-workflow-admission REVIEW_RUN BASE_SHA SOURCE_SHA PREVIOUS_WORKFLOW_BLOB WORKFLOW_BLOB');
    const [, , , runId, base, source, previousWorkflow, workflow] = process.argv;
    console.log(JSON.stringify(await readReviewedWorkflowAdmission(runId,{base,source,previousWorkflow,workflow},get)));
  } else if (process.argv[2]==='read-registry-publication') {
    assert.equal(process.argv.length,4,'usage: read-registry-publication OWNER_REVIEW_RUN');
    console.log(JSON.stringify(await readRegistryPublicationRequest(process.argv[3],get)));
  } else if (process.argv[2]==='read-registry-publication-receipt') {
    assert.equal(process.argv.length,8,
      'usage: read-registry-publication-receipt PUBLICATION_RUN ATTEMPT OWNER_REVIEW_RUN COMMIT EXPECTED_REQUEST.json');
    const [, , , runId, attempt, reviewRun, commit, file] = process.argv;
    const expected=JSON.parse(fs.readFileSync(file,'utf8'));
    console.log(JSON.stringify(await readRegistryPublication({runId,attempt,reviewRun,commit,expected},get)));
  } else if (process.argv[2]==='prepare-hosted-registry-health') {
    assert.equal(process.argv.length,6,'usage: prepare-hosted-registry-health BARE_ROOT BOOTSTRAP_SHA REQUEST.json');
    const [, , , root, bootstrap, file] = process.argv;
    const locator=registryHealthLocator(JSON.parse(fs.readFileSync(file,'utf8')));
    console.log(JSON.stringify(await prepareRegistryHealth(root,bootstrap,locator,get)));
  } else if (process.argv[2]==='prepare-registry-health') {
    assert.equal(process.argv.length,12,
      'usage: prepare-registry-health BARE_ROOT BOOTSTRAP_SHA PUBLICATION_RUN ATTEMPT OWNER_REVIEW_RUN COMMIT EXPECTED_REQUEST.json MAIN_SHA QUALITY_RUN');
    const [, , , root, bootstrap, publicationRun, attempt, reviewRun, commit, file, head, runId] = process.argv;
    const expected=JSON.parse(fs.readFileSync(file,'utf8'));
    const publication={runId:publicationRun,attempt,reviewRun,commit,expected};
    console.log(JSON.stringify(await prepareRegistryHealth(root,bootstrap,{publication,head,runId},get)));
  } else if (process.argv[2]==='read-registry-health') {
    assert.equal(process.argv.length,10,
      'usage: read-registry-health PUBLICATION_RUN ATTEMPT OWNER_REVIEW_RUN COMMIT EXPECTED_REQUEST.json MAIN_SHA QUALITY_RUN');
    const [, , , publicationRun, attempt, reviewRun, commit, file, head, runId] = process.argv;
    const expected=JSON.parse(fs.readFileSync(file,'utf8'));
    const publication={runId:publicationRun,attempt,reviewRun,commit,expected};
    console.log(JSON.stringify(await readRegistryPolicyHealth({publication,head,runId},get)));
  } else if (process.argv[2]==='read-registry-bootstrap') {
    assert.equal(process.argv.length,9,
      'usage: read-registry-bootstrap PUBLICATION_RUN COMMIT RECORD_BLOB MAIN_SHA QUALITY_RUN QUALITY_ATTEMPT');
    const [, , , runId, commit, record, revision, qualityRun, qualityAttempt] = process.argv;
    console.log(JSON.stringify(await readRegistryBootstrapPublication({runId,commit,record,revision,qualityRun,qualityAttempt},get)));
  } else if (process.argv[2]==='read-workload') {
    assert.equal(process.argv.length,4,'usage: read-workload EXPECTED_REQUEST.json');
    const request = reviewRequest(JSON.parse(fs.readFileSync(process.argv[3],'utf8')));
    assert.equal(request.workloadExecution,true,'expected an executed workload request');
    console.log(JSON.stringify(await reviewedPreflight(request,get,readQualityArtifact)));
  } else if (process.argv[2]==='read-main-health') {
    assert.equal(process.argv.length,6,'usage: read-main-health MAIN_SHA QUALITY_RUN_ID ATTEMPT');
    const [, , , head, runId, attempt] = process.argv;
    console.log(JSON.stringify(await readMainPolicyHealth({head,runId,attempt},get)));
  } else if (process.argv[2]==='prepare-registry-bootstrap') {
    assert.ok([7,8].includes(process.argv.length),
      'usage: prepare-registry-bootstrap BARE_ROOT MAIN_SHA QUALITY_RUN_ID ATTEMPT [APPROVED_RECORD_BLOB]');
    const [, , , root, head, runId, attempt, record] = process.argv;
    const prepared=await prepareRegistryBootstrap(root,{head,runId,attempt},get);
    if (record!==undefined) verifyBootstrapForPublication(root,prepared.bootstrap,record);
    console.log(JSON.stringify(prepared));
  } else if (process.argv[2]==='prepare-registry-transition') {
    assert.equal(process.argv.length,7,
      'usage: prepare-registry-transition BARE_ROOT BOOTSTRAP_SHA OWNER_REVIEW_RUN EXPECTED_REQUEST.json');
    const [, , , root, bootstrap, reviewRun, file] = process.argv;
    const expected=JSON.parse(fs.readFileSync(file,'utf8'));
    console.log(JSON.stringify(await prepareRegistryTransition(root,bootstrap,reviewRun,expected,get)));
  } else if (process.argv[2]==='read-activation') {
    assert.equal(process.argv.length,8,'usage: read-activation REVIEW_RUN_ID EXPECTED_REQUEST.json PR_NUMBER QUALITY_RUN_ID ATTEMPT');
    const [, , , reviewRunId, file, prNumber, runId, attempt] = process.argv;
    const request = JSON.parse(fs.readFileSync(file,'utf8'));
    console.log(JSON.stringify(await readActivationHealth({reviewRunId, request, prNumber, runId, attempt}, get)));
  } else {
    assert.equal(process.argv.length,3,'usage: quality-plan-review.mjs OUTPUT.json');
    const event=JSON.parse(fs.readFileSync(process.env.GITHUB_EVENT_PATH,'utf8'));
    const ownerId=ownerDispatch(process.env,event,await get('/repos/'+repo));
    const request=reviewRequest(JSON.parse(event.inputs.request));
    assert.ok(!request.workflowProducerAdmission,'Ordinary Quality workflow changes qualify automatically on their PR');
    assert.equal(request.control,process.env.GITHUB_SHA,'review control SHA moved');
    const proof=await reviewedPreflight(request,get,readQualityArtifact);
    const review={schemaVersion:1,repository:repo,ownerId,request,proof};
    const reviewDigest=digest(review);
    fs.writeFileSync(process.argv[2],JSON.stringify({...review,reviewDigest})+'\n');
    fs.appendFileSync(process.env.GITHUB_OUTPUT,'digest='+reviewDigest+'\n');
  }
}
