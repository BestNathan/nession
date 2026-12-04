// Protected-main owner review of a proposed policy. This records the exact
// authorization scope. Activation separately needs execution and CAS evidence.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {digest} from '../../gates/lib/impact.mjs';
import {createTrustedReadContext,readAttemptJobs} from '../evidence/reader.mjs';
import {completedStep,only,successfulJob} from '../evidence/quality-attempt.mjs';
import {readQualityArtifact} from '../evidence/quality-history.mjs';
import {verifyJobArtifact} from './quality-impact-receipts.mjs';

const repo='BestNathan/nession';
const sha=/^[a-f0-9]{40}$/;
const seal=/^[a-f0-9]{64}$/;
const id=/^[1-9]\d*$/;

export function reviewRequest(raw) {
  const fields=['operation','control','active','policy','source','manifest','preflightRun','preflightAttempt'];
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
  for (const [manifest,revision] of [[report.baseline,request.active],[report.candidate,request.policy]]) {
    const {manifestDigest,...payload}=manifest;
    assert.equal(payload.revision,revision,'policy comparison revision');
    assert.equal(digest(payload),manifestDigest,'unsealed policy manifest');
  }
  assert.equal(report.candidate.manifestDigest,request.manifest);
  return {run:run.id,attempt:run.run_attempt,job:job.id,artifact:artifact.id,artifactDigest:artifact.digest};
}

// Read a review from GitHub using the caller's independently selected request.
// A review can be evidence for a later transaction only in this exact scope.
export async function readOwnerReview(runId,expected,get,readArtifact=readQualityArtifact) {
  assert.match(runId,id,'expected review run ID');
  const request=reviewRequest(expected);
  const prefix='/repos/'+repo;
  const route=prefix+'/actions/runs/'+runId+'/attempts/1';
  const [repository,run,{jobs},artifacts,lineage]=await Promise.all([
    get(prefix),get(route),readAttemptJobs(get,route+'/jobs?per_page=100'),
    get(prefix+'/actions/runs/'+runId+'/artifacts?per_page=100'),
    get(prefix+'/compare/'+request.control+'...main?per_page=1'),
  ]);
  assert.equal(repository.full_name,repo);
  assert.equal(lineage.merge_base_commit?.sha,request.control,'unprotected review control');
  assert.equal(String(run.id),runId);
  assert.equal(run.run_attempt,1);
  assert.equal(run.repository.id,repository.id);
  assert.equal(run.head_repository.id,repository.id);
  assert.equal(run.event,'workflow_dispatch');
  assert.equal(run.path,'.github/workflows/ci-quality-policy-review.yml');
  assert.equal(run.head_branch,'main');
  assert.equal(run.head_sha,request.control);
  assert.equal(run.status,'completed');
  assert.equal(run.conclusion,'success');
  assert.equal(run.actor.id,repository.owner.id);
  assert.equal(run.triggering_actor.id,repository.owner.id);
  const job=only(jobs.filter(j=>j.name==='review'),'owner review job');
  successfulJob(job,run);
  completedStep(job,'Authenticate owner, revisions and independent preflight');
  const artifact=verifyJobArtifact(artifacts,'quality-review-'+runId+'-1',job,run,{head:request.control});
  const record=await readArtifact(artifact,'quality-review.json');
  const proof=await reviewedPreflight(request,get,readArtifact);
  const payload={schemaVersion:1,repository:repo,ownerId:repository.owner.id,request,proof};
  const reviewDigest=digest(payload);
  assert.deepEqual(record,{...payload,reviewDigest},'owner review does not bind the expected transaction');
  completedStep(job,'Record owner review ['+reviewDigest+']');
  return {run:run.id,attempt:1,job:job.id,artifact:artifact.id,artifactDigest:artifact.digest,reviewDigest};
}

if (process.argv[1] && path.resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  const get=createTrustedReadContext({}).getJson;
  if (process.argv[2]==='read-review') {
    assert.equal(process.argv.length,5,'usage: read-review RUN_ID EXPECTED_REQUEST.json');
    const expected=JSON.parse(fs.readFileSync(process.argv[4],'utf8'));
    console.log(JSON.stringify(await readOwnerReview(process.argv[3],expected,get)));
  } else {
    assert.equal(process.argv.length,3,'usage: quality-plan-review.mjs OUTPUT.json');
    const event=JSON.parse(fs.readFileSync(process.env.GITHUB_EVENT_PATH,'utf8'));
    const ownerId=ownerDispatch(process.env,event,await get('/repos/'+repo));
    const request=reviewRequest(JSON.parse(event.inputs.request));
    assert.equal(request.control,process.env.GITHUB_SHA,'review control SHA moved');
    const proof=await reviewedPreflight(request,get,readQualityArtifact);
    const review={schemaVersion:1,repository:repo,ownerId,request,proof};
    const reviewDigest=digest(review);
    fs.writeFileSync(process.argv[2],JSON.stringify({...review,reviewDigest})+'\n');
    fs.appendFileSync(process.env.GITHUB_OUTPUT,'digest='+reviewDigest+'\n');
  }
}
