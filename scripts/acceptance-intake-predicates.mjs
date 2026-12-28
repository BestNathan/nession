import assert from 'node:assert/strict';
import { classifyFailureSource } from './e2e-full-failure-ingest.mjs';
import { attestFullFailureIntake, collectFullFailureIntakeFacts, attestClassifierReplay, replayClassifierPayload } from './evidence/full-failure-intake.mjs';
const REPO = 'BestNathan/nession';
const INTAKE = '.github/workflows/e2e-full-failure-ingest.yml';
const SHA = /^[a-f0-9]{40}$/;
const positive = n => Number.isSafeInteger(n) && n > 0;
const CLASSIFY = 'Classify source failure before requiring a failure artifact';
const RECORD = 'Record admission-only failure as non-test';
const FETCH = 'Fetch exact Run, workflow, attempt jobs and artifact metadata';
const SIDE_EFFECTS = ['Fetch exact failure artifact and candidate',
  'Authenticate and create immutable observation records',
  'Append authenticated observation to canonical acceptance-results',
  'CAS-publish per-ID admission observations to existing agent-store'];
const DISPATCH = ['Dispatch one analysis per newly claimed fingerprint', 'Run the bounded failure dispatch outbox'];
export function intakePredicate(c) {
  if (c?.evidence_predicate) return c.evidence_predicate;
  // Legacy #4042-style contract: only a live claim, never a replay.
  const t = String(c?.text ?? c ?? '');
  return /admission.only\s+failure/i.test(t) && /(?:no\s+candidate\s+artifact|no.artifact)/i.test(t) &&
    /(?:test\s+assertion\s+failures?|failure\s+intake)/i.test(t) && !/\b(?:fixture|self.test|replay)\b/i.test(t)
    ? 'full-intake-admission-live' : null;
}
export function eligibleAdmissionIntakeReceipt(r,sha) {
  return r?.kind === 'live_execution' && r.repository === REPO && r.target_sha === sha && SHA.test(sha ?? '') &&
    r.consumer_workflow === INTAKE && positive(r.consumer_run_id) && positive(r.consumer_run_attempt) &&
    positive(r.consumer_job_id) && positive(r.source_run_id) && positive(r.source_run_attempt) &&
    r.classification_step === CLASSIFY && r.classification === 'admission_only' &&
    r.artifact_absent === true && r.publication_path_skipped === true;
}
export function eligibleIntakeReceipt(r,sha,predicate,criterion) {
  if (predicate==='full-intake-admission-live') return eligibleAdmissionIntakeReceipt(r,sha);
  return predicate==='full-intake-admission-replay' && r?.kind==='authenticated_replay' &&
    r.repository===REPO && r.target_sha===sha && SHA.test(sha??'') && SHA.test(r.source_sha??'') &&
    r.consumer_workflow==='.github/workflows/e2e-full-classifier-replay.yml' &&
    r.classification_step==='Replay classifier with exact historical attempt' &&
    r.classification==='admission_only' && r.source_run_id===Number(criterion?.evidence_source_run) && r.source_run_attempt===Number(criterion?.evidence_source_attempt) &&
    [r.consumer_run_id,r.consumer_run_attempt,r.consumer_job_id,r.source_run_id,r.source_run_attempt,r.source_job_id].every(positive) &&
    r.artifact_absent===null && r.publication_path_skipped===null;
}
const missing = 'missing authenticated live admission-only Intake classification, exact source Run/Attempt, no failure artifact and skipped publication path';
const replayMissing='missing explicitly permitted authenticated classifier replay with exact original Run/Attempt/Job and current repair SHA';
export function pendingIntake(item,predicate) {
  const reason=predicate==='full-intake-admission-replay'?replayMissing:missing;
  return {...item,result:'Pending',summary:reason,evidence:[{type:'trusted-readback',value:reason}]};
}
function proven(item,receipt,predicate) {
  const replay=predicate==='full-intake-admission-replay';
  const text='consumer run '+receipt.consumer_run_id+' attempt '+receipt.consumer_run_attempt+
    '; source run '+receipt.source_run_id+' attempt '+receipt.source_run_attempt+
    '; exact SHA '+receipt.target_sha+'; '+receipt.classification+
    (replay?'; authenticated historical classifier replay only; source SHA '+receipt.source_sha+'; no live execution or side-effect proof':
      '; artifact absent; publication path skipped');
  return {...item,summary:replay?'Authenticated historical classifier replay (not live execution)':
    'Authenticated live admission-only classification and skipped product Bug publication path',
    evidence:[{type:replay?'trusted-classifier-replay':'trusted-live-intake',value:text}]};
}
export function enforceAdmissionIntakeProof(context,result) {
  if (context.stage !== 'post-merge') return result;
  const receipts={};
  const criteria=result.criteria.map(item=>{
    const criterion=context.criteria.find(c=>c.criterion===item.criterion);
    const predicate=intakePredicate(criterion);
    if (!predicate || !['Pass','N/A'].includes(item.result)) return item;
    const kind=predicate==='full-intake-admission-replay'?'full_failure_classifier_replay':'full_failure_intake_execution';
    const receipt=(context.evidence_collection?.evidence??[]).find(f=>f.authoritative===true &&
      f.relation?.kind==='exact_target' && f.payload?.observation_type===kind &&
      f.payload.status==='verified' && eligibleIntakeReceipt(f.payload.receipt,context.target_ref,predicate,criterion))?.payload.receipt;
    if (!receipt || item.result!=='Pass') return pendingIntake(item,predicate);
    receipts[item.criterion]=receipt;
    return proven(item,receipt,predicate);
  });
  return {...result,criteria,...(Object.keys(receipts).length?{intake_receipts:receipts}:{})};
}
export function protectIntakeProjection(criterion,result,target,claimed,readback) {
  const predicate=intakePredicate(criterion);
  if (!predicate || !['Pass','N/A'].includes(result.result)) return result;
  if (result.result!=='Pass' || !eligibleIntakeReceipt(claimed,target,predicate,criterion) ||
    !eligibleIntakeReceipt(readback,target,predicate,criterion) || JSON.stringify(claimed)!==JSON.stringify(readback))
    return pendingIntake(result,predicate);
  return proven(result,readback,predicate);
}

export async function selfTestFullFailureIntakeProof() {
  const sha='5758f9340517b1c91e4e77f650dd5e8707a7af06', repo=REPO;
  const identity={repository:{full_name:repo},head_repository:{full_name:repo},head_sha:sha,head_branch:'main',status:'completed',run_attempt:1};
  const source={...identity,id:44482825473,workflow_id:11,event:'schedule',path:'.github/workflows/e2e-full-regression.yml',name:'E2E / Full Regression',conclusion:'failure'};
  const consumer={...identity,id:46603414810,workflow_id:12,event:'workflow_run',path:INTAKE,conclusion:'success'};
  const inventory=jobs=>({total_count:jobs.length,jobs});
  const sourceJobs=inventory([{id:101,name:'full',run_id:source.id,run_attempt:1,head_sha:sha,status:'completed',conclusion:'skipped'}]);
  const mkStep=(name,conclusion)=>({name,conclusion,status:'completed'});
  const job={id:102,name:'ingest',run_id:consumer.id,run_attempt:1,head_sha:sha,status:'completed',conclusion:'success',
    steps:[mkStep(FETCH,'success'),mkStep(CLASSIFY,'success'),mkStep(RECORD,'success'),...SIDE_EFFECTS.map(n=>mkStep(n,'skipped')),mkStep(DISPATCH[0],'skipped')]};
  const observation=classifyFailureSource(source,sourceJobs);
  const log='git log -1 --format=%H\n'+sha+'\n'+JSON.stringify(observation)+'\nFULL_INTAKE_ARTIFACT_ABSENT '+source.id+'/1';
  const args={repo,sha,source,consumer,sourceJobs,consumerJobs:inventory([job]),log,artifacts:{total_count:0,artifacts:[]}};
  const receipt=attestFullFailureIntake(args);
  assert.ok(eligibleAdmissionIntakeReceipt(receipt,sha));
  for(const bad of [
    {...args,consumer:{...consumer,id:46599044465,path:'.github/workflows/acceptance-e2e-failure-bug.yml'}},
    {...args,consumerJobs:inventory([{...job,conclusion:'skipped',steps:[]}])},
    {...args,source:{...source,run_attempt:2}},
    {...args,consumer:{...consumer,head_sha:'a'.repeat(40)}},
    {...args,log:log.replace(sha,'a'.repeat(40))},
    {...args,artifacts:{total_count:1,artifacts:[{name:'full-regression-'+source.id+'-1'}]}},
    {...args,artifacts:{total_count:1,artifacts:[]}},
    {...args,log:log.split('\nFULL_INTAKE_ARTIFACT_ABSENT')[0]},
    {...args,consumerJobs:inventory([{...job,steps:job.steps.map(s=>s.name===RECORD?{...s,conclusion:'skipped'}:s)}])},
    {...args,consumerJobs:inventory([{...job,steps:job.steps.map(s=>s.name===DISPATCH[0]?{...s,conclusion:'success'}:s)}])}
  ]) assert.throws(()=>attestFullFailureIntake(bad),/unverified/);
  const failedJobs=inventory([{...sourceJobs.jobs[0],conclusion:'failure'}]);
  const failed=attestFullFailureIntake({...args,sourceJobs:failedJobs,consumer:{...consumer,conclusion:'failure'},
    consumerJobs:inventory([{...job,conclusion:'failure',steps:job.steps.map(s=>s.name===RECORD?{...s,conclusion:'skipped'}:s.name===DISPATCH[0]?{...s,conclusion:'failure'}:s)}]),
    log:'git log -1 --format=%H\n'+sha+'\n'+JSON.stringify(classifyFailureSource(source,failedJobs)),artifacts:null});
  assert.equal(failed.classification,'test_failure');
  assert.ok(!eligibleAdmissionIntakeReceipt(failed,sha));
  const criterion={criterion:'SC-05',text:'Downstream failure intake correctly distinguishes admission-only failure/no candidate artifact from test assertion failures; no forged Pass or Bug publication.'};
  const pass={criterion:'SC-05',result:'Pass',evidence:'unrelated green workflow'};
  const context={stage:'post-merge',target_ref:sha,criteria:[criterion]};
  assert.equal(enforceAdmissionIntakeProof(context,{criteria:[pass]}).criteria[0].result,'Pending');
  assert.equal(protectIntakeProjection(criterion,pass,sha,receipt,null).result,'Pending');
  assert.equal(protectIntakeProjection(criterion,pass,sha,receipt,{...receipt,kind:'authenticated_replay'}).result,'Pending');
  assert.equal(protectIntakeProjection(criterion,pass,sha,receipt,receipt).result,'Pass');
  const base='/repos/'+repo+'/actions/';
  const recentIngestUrl=base+'workflows/e2e-full-failure-ingest.yml/runs?branch=main&status=completed&per_page=12';
  const endpoints=new Map([[base+'runs/'+consumer.id+'/attempts/1',consumer],[base+'runs/'+consumer.id+'/attempts/1/jobs?per_page=100',args.consumerJobs],[base+'runs/'+source.id+'/attempts/1',source],[base+'runs/'+source.id+'/attempts/1/jobs?per_page=100',sourceJobs],[base+'runs/'+source.id+'/artifacts?per_page=100',args.artifacts],[recentIngestUrl,{workflow_runs:[]}]]);
  const reader={getJson:async p=>{assert.ok(endpoints.has(p),p);return endpoints.get(p)},getText:async p=>{assert.equal(p,base+'jobs/'+job.id+'/logs');return log}};
  const collected=await collectFullFailureIntakeFacts({stage:'post-merge',repository:repo,target_sha:sha},reader,[consumer]);
  assert.deepEqual(collected.errors,[]);
  assert.equal(collected.evidence.length,1);
  assert.equal(enforceAdmissionIntakeProof({...context,evidence_collection:collected},{criteria:[pass]}).criteria[0].result,'Pass');

  // Synthetic fixtures for authenticated replay; not claims about these real runs.
  const repair='b'.repeat(40);
  const executor={...identity,id:300,workflow_id:13,head_sha:repair,event:'workflow_dispatch',
    path:'.github/workflows/e2e-full-classifier-replay.yml',conclusion:'success',
    actor:{login:'BestNathan'},triggering_actor:{login:'BestNathan'},display_title:'Full classifier replay '+source.id+'/1'};
  const replayStep='Replay classifier with exact historical attempt';
  const replayJob={...job,id:301,name:'replay',run_id:executor.id,head_sha:repair,steps:[mkStep(replayStep,'success')]};
  const payload=replayClassifierPayload(source,sourceJobs);
  const output={repair_sha:repair,executor_run_id:executor.id,executor_attempt:1,payload};
  const replayLog='git log -1 --format=%H\n'+repair+'\nFULL_CLASSIFIER_REPLAY '+JSON.stringify(output);
  const comparison={status:'ahead',base_commit:{sha},merge_base_commit:{sha},behind_by:0};
  const replayArgs={repo,sha:repair,executor,jobs:inventory([replayJob]),log:replayLog,source,sourceJobs,comparison};
  const replayReceipt=attestClassifierReplay(replayArgs);
  const replayCriterion={criterion:'SC-05',text:'Read-only historical classifier replay',
    evidence_predicate:'full-intake-admission-replay',evidence_source_run:String(source.id),evidence_source_attempt:'1'};
  assert.equal(protectIntakeProjection(replayCriterion,pass,repair,replayReceipt,replayReceipt).result,'Pass');
  assert.equal(protectIntakeProjection(criterion,pass,repair,replayReceipt,replayReceipt).result,'Pending');
  assert.equal(protectIntakeProjection({...replayCriterion,evidence_source_attempt:'2'},pass,repair,replayReceipt,replayReceipt).result,'Pending');
  assert.equal(protectIntakeProjection(replayCriterion,pass,repair,{...replayReceipt,classification:'test_failure'},{...replayReceipt,classification:'test_failure'}).result,'Pending');
  assert.equal(protectIntakeProjection(replayCriterion,pass,repair,replayReceipt,null).result,'Pending');
  for(const bad of [
    {executor:{...executor,actor:{login:'intruder'}}},
    {executor:{...executor,triggering_actor:{login:'intruder'}}},
    {executor:{...executor,head_sha:sha}},
    {executor:{...executor,display_title:'Full classifier replay 999/1'}},
    {source:{...source,run_attempt:2}},
    {sourceJobs:inventory([{...sourceJobs.jobs[0],id:999}])},
    {jobs:inventory([{...replayJob,steps:[mkStep(replayStep,'skipped')]}])},
    {comparison:{...comparison,status:'diverged'}},
    {log:replayLog.replace('FULL_CLASSIFIER_REPLAY ','fixture ')},
  ]) assert.throws(()=>attestClassifierReplay({...replayArgs,...bad}),/unverified|exact Full/);
  const replayEndpoints=new Map([[base+'runs/'+executor.id+'/attempts/1',executor],[base+'runs/'+executor.id+'/attempts/1/jobs?per_page=100',replayArgs.jobs],
    [base+'runs/'+source.id+'/attempts/1',source],[base+'runs/'+source.id+'/attempts/1/jobs?per_page=100',sourceJobs],
    ['/repos/'+repo+'/compare/'+sha+'...'+repair,comparison],[recentIngestUrl,{workflow_runs:[]}]]);
  const replayFacts=await collectFullFailureIntakeFacts({stage:'post-merge',repository:repo,target_sha:repair},
    {getJson:async p=>{assert.ok(replayEndpoints.has(p),p);return replayEndpoints.get(p)},getText:async p=>{assert.equal(p,base+'jobs/'+replayJob.id+'/logs');return replayLog}},[executor]);
  assert.deepEqual(replayFacts.errors,[]);
  assert.equal(replayFacts.evidence[0].payload.observation_type,'full_failure_classifier_replay');
  assert.equal(enforceAdmissionIntakeProof({stage:'post-merge',target_ref:repair,criteria:[replayCriterion],evidence_collection:replayFacts},{criteria:[pass]}).criteria[0].result,'Pass');
  assert.equal(enforceAdmissionIntakeProof({stage:'post-merge',target_ref:repair,criteria:[criterion],evidence_collection:replayFacts},{criteria:[pass]}).criteria[0].result,'Pending');
  console.log('Full failure intake proof self-test passed');
}
