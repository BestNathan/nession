// Trusted step-specific proof for Main Full failure intake.
import assert from 'node:assert/strict';
import { classifyFailureSource } from './e2e-full-failure-ingest.mjs';
import { buildEvidence } from './evidence/contract.mjs';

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
const check = (ok, why) => assert.ok(ok, 'unverified Full failure intake: ' + why);
const pathOf = run => String(run?.path ?? '').replace(/@refs\/[^\s]+$/, '');
const sameRepo = (r,repo) => r?.repository?.full_name === repo && r?.head_repository?.full_name === repo;
const complete = (p,k) => Array.isArray(p?.[k]) && Number.isSafeInteger(p.total_count) && p.total_count === p[k].length;
function step(job,name,conclusion) {
  const matches = (job?.steps ?? []).filter(s => s.name === name);
  return matches.length === 1 && matches[0].status === 'completed' && matches[0].conclusion === conclusion;
}
function classificationFromLog(log,sha) {
  const lines = String(log ?? '').split(/\r?\n/).map(s => s.replace(/^\d{4}-\d\d-\d\dT\S+Z\s+/, '').trim());
  const checkout = lines.flatMap((line,i) => /\bgit log -1 --format=%H$/.test(line) ? [lines[i+1]] : []);
  check(checkout.length === 1 && checkout[0] === sha,'trusted intake checkout is not exact target');
  const rows = lines.filter(l => l.startsWith('{"classification":'));
  check(rows.length === 1,'missing or ambiguous classifier output');
  const v = JSON.parse(rows[0]);
  check(['admission_only','test_failure'].includes(v.classification) && positive(v.run_id) &&
    positive(v.run_attempt) && v.head_sha === sha,'classifier output lacks exact source identity');
  return v;
}
export function attestFullFailureIntake({repo,sha,consumer,consumerJobs,log,source,sourceJobs,artifacts}) {
  check(repo === REPO && SHA.test(sha ?? ''),'invalid repository or target');
  check(sameRepo(consumer,repo) && pathOf(consumer) === INTAKE &&
    consumer.event === 'workflow_run' && consumer.head_sha === sha &&
    consumer.status === 'completed' && positive(consumer.id) &&
    positive(consumer.run_attempt) && positive(consumer.workflow_id),'wrong consumer identity');
  check(complete(consumerJobs,'jobs'),'incomplete consumer job inventory');
  const jobs = consumerJobs.jobs.filter(j => j.name === 'ingest');
  check(jobs.length === 1,'missing or ambiguous Intake job');
  const job = jobs[0];
  check(positive(job.id) && job.run_id === consumer.id && job.run_attempt === consumer.run_attempt &&
    job.head_sha === sha && job.status === 'completed' && ['success','failure'].includes(job.conclusion) &&
    step(job,FETCH,'success') && step(job,CLASSIFY,'success'),'classifier step was not executed');
  const observed = classificationFromLog(log,sha);
  check(source?.id === observed.run_id && source?.run_attempt === observed.run_attempt &&
    source?.head_sha === sha && source.id !== consumer.id && positive(source.workflow_id) &&
    complete(sourceJobs,'jobs'),'source Run/Attempt/SHA mismatch');
  const expected = classifyFailureSource(source,sourceJobs);
  check(['classification','test_job','run_id','run_attempt','head_sha'].every(k => expected[k] === observed[k]),'contradictory classification');
  const admission = expected.classification === 'admission_only';
  if (admission) {
    check(step(job,RECORD,'success'),'admission-only handling did not execute');
    check(complete(artifacts,'artifacts'),'incomplete artifact inventory');
    check(!artifacts.artifacts.some(a => a.name === 'full-regression-' + source.id + '-' + source.run_attempt),'contradictory failure artifact');
    check(SIDE_EFFECTS.every(n => step(job,n,'skipped')) &&
      DISPATCH.filter(n => job.steps.some(s => s.name === n)).length === 1 &&
      DISPATCH.some(n => step(job,n,'skipped')),'publication/dispatch path not proven skipped');
  } else {
    check(step(job,RECORD,'skipped'),'test-failure contradicts admission-only handling');
  }
  return {kind:'live_execution',repository:repo,target_sha:sha,source_workflow:source.path,
    source_event:source.event,source_run_id:source.id,source_run_attempt:source.run_attempt,
    consumer_workflow:INTAKE,consumer_run_id:consumer.id,consumer_run_attempt:consumer.run_attempt,
    consumer_job_id:job.id,classification:expected.classification,classification_step:CLASSIFY,
    artifact_absent:admission ? true : null,publication_path_skipped:admission ? true : null,consumer_conclusion:job.conclusion};
}
export async function readFullFailureIntake(repo,sha,id,attempt,reader) {
  const base = '/repos/' + repo + '/actions/runs/';
  const exact = (i,n) => base + i + '/attempts/' + n;
  check(positive(id) && positive(attempt),'invalid consumer locator');
  const consumer = await reader.getJson(exact(id,attempt));
  check(consumer?.id === id && consumer?.run_attempt === attempt && sameRepo(consumer,repo) &&
    pathOf(consumer) === INTAKE && consumer.head_sha === sha && consumer.event === 'workflow_run','wrong consumer readback');
  const consumerJobs = await reader.getJson(exact(id,attempt) + '/jobs?per_page=100');
  const job = consumerJobs?.jobs?.find(j => j.name === 'ingest');
  check(positive(job?.id) && step(job,CLASSIFY,'success'),'classifier step was not executed');
  const log = await reader.getText('/repos/' + repo + '/actions/jobs/' + job.id + '/logs',1048576);
  const observed = classificationFromLog(log,sha);
  const [source,sourceJobs,artifacts] = await Promise.all([
    reader.getJson(exact(observed.run_id,observed.run_attempt)),
    reader.getJson(exact(observed.run_id,observed.run_attempt) + '/jobs?per_page=100'),
    observed.classification === 'admission_only' ? reader.getJson(base + observed.run_id + '/artifacts?per_page=100') : null,
  ]);
  return attestFullFailureIntake({repo,sha,consumer,consumerJobs,log,source,sourceJobs,artifacts});
}
// Generic workflow-based collection, never routing by Issue or SC.
export async function collectFullFailureIntakeFacts(query,reader,runs) {
  const evidence = [], errors = [];
  if (query.stage !== 'post-merge') return {evidence,errors};
  for (const run of runs.filter(r => pathOf(r) === INTAKE && r.status === 'completed' &&
    ['success','failure'].includes(r.conclusion)).slice(0,8)) {
    try {
      const receipt = await readFullFailureIntake(query.repository,query.target_sha,run.id,run.run_attempt,reader);
      evidence.push(buildEvidence({
        kind:'source.observation',
        subject:{repository:query.repository,sha:query.target_sha,kind:'workflow_job',id:String(receipt.consumer_job_id)},
        producer:'ci-actions',
        source:{kind:'github.api',locator:{repository:query.repository,
          endpoint:'/repos/' + query.repository + '/actions/runs/' + run.id + '/attempts/' + run.run_attempt}},
        relation:{kind:'exact_target',target_sha:query.target_sha},
        observed_at:(reader.now?.() ?? new Date()).toISOString(),authoritative:true,query,
        payload:{observation_type:'full_failure_intake_execution',status:'verified',receipt},
      }));
    } catch (e) { errors.push('Full failure intake ' + run.id + '/' + run.run_attempt + ': ' + e.message); }
  }
  return {evidence,errors};
}
export function requiresAdmissionIntakeProof(c) {
  const t = String(c?.text ?? c ?? '');
  return /admission.only\s+failure/i.test(t) && /(?:no\s+candidate\s+artifact|no.artifact)/i.test(t) &&
    /(?:test\s+assertion\s+failures?|failure\s+intake)/i.test(t) && !/\b(?:fixture|self.test|replay)\b/i.test(t);
}
export function eligibleAdmissionIntakeReceipt(r,sha) {
  return r?.kind === 'live_execution' && r.repository === REPO && r.target_sha === sha && SHA.test(sha ?? '') &&
    r.consumer_workflow === INTAKE && positive(r.consumer_run_id) && positive(r.consumer_run_attempt) &&
    positive(r.consumer_job_id) && positive(r.source_run_id) && positive(r.source_run_attempt) &&
    r.classification_step === CLASSIFY && r.classification === 'admission_only' &&
    r.artifact_absent === true && r.publication_path_skipped === true;
}
const missing = 'missing authenticated live admission-only Intake classification, exact source Run/Attempt, no failure artifact and skipped publication path';
export function pendingIntake(item) {
  return {...item,result:'Pending',summary:missing,evidence:[{type:'trusted-readback',value:missing}]};
}
export function enforceAdmissionIntakeProof(context,result) {
  if (context.stage !== 'post-merge') return result;
  const receipt = (context.evidence_collection?.evidence ?? []).find(f =>
    f.authoritative === true && f.relation?.kind === 'exact_target' && f.payload?.observation_type === 'full_failure_intake_execution' &&
    f.payload.status === 'verified' && eligibleAdmissionIntakeReceipt(f.payload.receipt,context.target_ref))?.payload.receipt;
  let used = false;
  const criteria = result.criteria.map(item => {
    if (!requiresAdmissionIntakeProof(context.criteria.find(c => c.criterion === item.criterion)) ||
      !['Pass','N/A'].includes(item.result)) return item;
    if (!receipt || item.result !== 'Pass') return pendingIntake(item);
    used = true;
    return {...item,evidence:[{type:'trusted-live-intake',value:
      'consumer run ' + receipt.consumer_run_id + ' attempt ' + receipt.consumer_run_attempt +
      '; source run ' + receipt.source_run_id + ' attempt ' + receipt.source_run_attempt +
      '; exact SHA ' + receipt.target_sha + '; admission_only; artifact absent; publication path skipped'}],
      summary:'Authenticated live admission-only classification and skipped product Bug publication path'};
  });
  return {...result,criteria,...(used ? {admission_intake_receipt:receipt} : {})};
}
export function protectIntakeProjection(criterion,result,target,claimed,readback) {
  if (!requiresAdmissionIntakeProof(criterion) || !['Pass','N/A'].includes(result.result)) return result;
  if (result.result !== 'Pass' || !eligibleAdmissionIntakeReceipt(claimed,target) ||
    !eligibleAdmissionIntakeReceipt(readback,target) || JSON.stringify(claimed) !== JSON.stringify(readback)) return pendingIntake(result);
  return result;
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
  const log='git log -1 --format=%H\n'+sha+'\n'+JSON.stringify(observation);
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
  const endpoints=new Map([[base+'runs/'+consumer.id+'/attempts/1',consumer],[base+'runs/'+consumer.id+'/attempts/1/jobs?per_page=100',args.consumerJobs],[base+'runs/'+source.id+'/attempts/1',source],[base+'runs/'+source.id+'/attempts/1/jobs?per_page=100',sourceJobs],[base+'runs/'+source.id+'/artifacts?per_page=100',args.artifacts]]);
  const reader={getJson:async p=>{assert.ok(endpoints.has(p),p);return endpoints.get(p)},getText:async p=>{assert.equal(p,base+'jobs/'+job.id+'/logs');return log}};
  const collected=await collectFullFailureIntakeFacts({stage:'post-merge',repository:repo,target_sha:sha},reader,[consumer]);
  assert.deepEqual(collected.errors,[]);
  assert.equal(collected.evidence.length,1);
  assert.equal(enforceAdmissionIntakeProof({...context,evidence_collection:collected},{criteria:[pass]}).criteria[0].result,'Pass');
  console.log('Full failure intake proof self-test passed');
}
