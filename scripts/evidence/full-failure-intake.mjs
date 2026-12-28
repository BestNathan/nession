// Trusted step-specific proof for Main Full failure intake.
import assert from 'node:assert/strict';
import { classifyFailureSource } from '../e2e-full-failure-ingest.mjs';
import { buildEvidence } from './contract.mjs';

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
    const marker='FULL_INTAKE_ARTIFACT_ABSENT '+source.id+'/'+source.run_attempt;
    const lines=String(log??'').split(/\r?\n/).map(s=>s.replace(/^\d{4}-\d\d-\d\dT\S+Z\s+/, '').trim());
    check(lines.filter(l=>l===marker).length===1,'no authenticated execution-time artifact absence');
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
const RECONCILE = '.github/workflows/e2e-full-reconcile.yml';
const V2_SHADOW_PREFIX = 'FULL_V2_SHADOW_PARITY_V1 ';
const V2_CANARY_PREFIX = 'FULL_V2_CANARY_RECEIPT_V1 ';
const V2_REPLAY_PREFIX = 'FULL_V2_REPLAY_RECEIPT_V1 ';

function extractSingleJsonLine(log, prefix, label) {
  const lines = String(log ?? '').split(/\r?\n/)
    .map(s => s.replace(/^\d{4}-\d\d-\d\dT\S+Z\s+/, '').trim())
    .filter(s => s.startsWith(prefix));
  check(lines.length === 1, 'missing or ambiguous ' + label);
  return JSON.parse(lines[0].slice(prefix.length));
}

export function attestFullV2ShadowParity({ repo, sha, consumer, consumerJobs, log }) {
  check(repo === REPO && SHA.test(sha ?? ''), 'invalid repository or target');
  check(sameRepo(consumer, repo) && pathOf(consumer) === RECONCILE &&
    consumer.event === 'workflow_dispatch' && consumer.head_branch === 'main' &&
    consumer.head_sha === sha && consumer.status === 'completed' &&
    consumer.conclusion === 'success' && positive(consumer.id) &&
    positive(consumer.run_attempt), 'wrong shadow parity consumer identity');
  check(complete(consumerJobs, 'jobs'), 'incomplete shadow parity jobs');
  const job = consumerJobs.jobs.find(j => j.name === 'shadow' && j.run_id === consumer.id && j.run_attempt === consumer.run_attempt);
  check(positive(job?.id) && job.head_sha === sha && job.status === 'completed' &&
    job.conclusion === 'success' && step(job, 'Run read-only shadow parity check', 'success'),
  'shadow parity step did not succeed');
  const receipt = extractSingleJsonLine(log, V2_SHADOW_PREFIX, 'shadow parity receipt');
  check(receipt.kind === 'full_v2_shadow_parity_receipt' && receipt.target_sha === sha, 'shadow parity receipt mismatch');
  return { consumer_job_id: job.id, receipt };
}

export function attestFullV2Canary({ repo, sha, consumer, consumerJobs, log }) {
  check(repo === REPO && SHA.test(sha ?? ''), 'invalid repository or target');
  check(sameRepo(consumer, repo) && pathOf(consumer) === INTAKE &&
    consumer.event === 'workflow_run' && consumer.head_branch === 'main' &&
    SHA.test(consumer.head_sha ?? '') && consumer.status === 'completed' &&
    consumer.conclusion === 'success' && positive(consumer.id) &&
    positive(consumer.run_attempt), 'wrong v2-canary consumer identity');
  check(complete(consumerJobs, 'jobs'), 'incomplete v2-canary jobs');
  const job = consumerJobs.jobs.find(j => j.name === 'v2-canary' && j.run_id === consumer.id && j.run_attempt === consumer.run_attempt);
  check(positive(job?.id) && job.head_sha === consumer.head_sha && job.status === 'completed' &&
    job.conclusion === 'success' && step(job, 'Execute trusted V2 canary controller', 'success'),
  'v2-canary step did not succeed');
  const receipt = extractSingleJsonLine(log, V2_CANARY_PREFIX, 'v2-canary receipt');
  check(receipt.kind === 'full_v2_canary_receipt' && receipt.target_sha === sha, 'v2-canary receipt mismatch');
  const { fencing_token: fencingToken, ...safeReceipt } = receipt;
  return { consumer_job_id: job.id, receipt: { ...safeReceipt, fencing_id: fencingToken ?? receipt.fencing_id ?? null } };
}

export function attestFullV2Replay({ repo, sha, consumer, consumerJobs, log }) {
  check(repo === REPO && SHA.test(sha ?? ''), 'invalid repository or target');
  check(sameRepo(consumer, repo) && pathOf(consumer) === INTAKE &&
    consumer.event === 'workflow_run' && consumer.head_branch === 'main' &&
    SHA.test(consumer.head_sha ?? '') && consumer.status === 'completed' &&
    consumer.conclusion === 'success' && positive(consumer.id) &&
    positive(consumer.run_attempt), 'wrong v2-replay consumer identity');
  check(complete(consumerJobs, 'jobs'), 'incomplete v2-replay jobs');
  const job = consumerJobs.jobs.find(j => j.name === 'v2-replay' && j.run_id === consumer.id && j.run_attempt === consumer.run_attempt);
  check(positive(job?.id) && job.head_sha === consumer.head_sha && job.status === 'completed' &&
    job.conclusion === 'success' && step(job, 'Execute trusted historical replay', 'success'),
  'v2-replay step did not succeed');
  const receipt = extractSingleJsonLine(log, V2_REPLAY_PREFIX, 'v2-replay receipt');
  check(receipt.kind === 'full_v2_replay_receipt' && receipt.target_sha === sha, 'v2-replay receipt mismatch');
  return { consumer_job_id: job.id, receipt };
}

async function readIntakeOrV2Receipt(repo, sha, run, reader) {
  const base = '/repos/' + repo + '/actions/runs/';
  const exact = (i, n) => base + i + '/attempts/' + n;
  const consumer = await reader.getJson(exact(run.id, run.run_attempt));
  const consumerJobs = await reader.getJson(exact(run.id, run.run_attempt) + '/jobs?per_page=100');
  const v2CanaryJob = consumerJobs?.jobs?.find(j => j.name === 'v2-canary' && j.status === 'completed' && j.conclusion === 'success');
  if (v2CanaryJob) {
    const log = await reader.getText('/repos/' + repo + '/actions/jobs/' + v2CanaryJob.id + '/logs', 1048576);
    const out = attestFullV2Canary({ repo, sha, consumer, consumerJobs, log });
    return { observation_type: 'full_v2_controller_canary', ...out };
  }
  const v2ReplayJob = consumerJobs?.jobs?.find(j => j.name === 'v2-replay' && j.status === 'completed' && j.conclusion === 'success');
  if (v2ReplayJob) {
    const log = await reader.getText('/repos/' + repo + '/actions/jobs/' + v2ReplayJob.id + '/logs', 1048576);
    const out = attestFullV2Replay({ repo, sha, consumer, consumerJobs, log });
    return { observation_type: 'full_v2_historical_replay', ...out };
  }
  const receipt = await readFullFailureIntake(repo, sha, run.id, run.run_attempt, reader);
  return { observation_type: 'full_failure_intake_execution', consumer_job_id: receipt.consumer_job_id, receipt };
}

function pushEvidence(evidence, query, reader, run, consumerJobId, observationType, receipt) {
  evidence.push(buildEvidence({
    kind:'source.observation',
    subject:{repository:query.repository,sha:query.target_sha,kind:'workflow_job',id:String(consumerJobId)},
    producer:'ci-actions',
    source:{kind:'github.api',locator:{repository:query.repository,
      endpoint:'/repos/' + query.repository + '/actions/runs/' + run.id + '/attempts/' + run.run_attempt}},
    relation:{kind:'exact_target',target_sha:query.target_sha},
    observed_at:(reader.now?.() ?? new Date()).toISOString(),authoritative:true,query,
    payload:{observation_type:observationType,status:'verified',receipt},
  }));
}

function receiptMatchesTarget(log, prefix, expectedKind, targetSha) {
  const receipt = extractSingleJsonLine(log, prefix, expectedKind);
  return receipt.kind === expectedKind && receipt.target_sha === targetSha;
}

export async function collectFullFailureIntakeFacts(query,reader,runs) {
  const evidence = [], errors = [];
  if (query.stage !== 'post-merge') return {evidence,errors};
  const seenRunIds = new Set();
  for (const run of runs.filter(r => [INTAKE,REPLAY,RECONCILE].includes(pathOf(r)) && r.status === 'completed' &&
    ['success','failure'].includes(r.conclusion)).slice(0,12)) {
    seenRunIds.add(run.id);
    try {
      const p = pathOf(run);
      let observationType, consumerJobId, receipt;
      if (p === REPLAY) {
        receipt = await readClassifierReplay(query.repository,query.target_sha,run.id,run.run_attempt,reader);
        observationType = 'full_failure_classifier_replay';
        consumerJobId = receipt.consumer_job_id;
      } else if (p === RECONCILE) {
        const base = '/repos/' + query.repository + '/actions/runs/';
        const consumer = await reader.getJson(base + run.id + '/attempts/' + run.run_attempt);
        const consumerJobs = await reader.getJson(base + run.id + '/attempts/' + run.run_attempt + '/jobs?per_page=100');
        const shadowJob = consumerJobs?.jobs?.find(j => j.name === 'shadow' && j.conclusion === 'success');
        if (!shadowJob) continue;
        const log = await reader.getText('/repos/' + query.repository + '/actions/jobs/' + shadowJob.id + '/logs', 1048576);
        const out = attestFullV2ShadowParity({ repo: query.repository, sha: query.target_sha, consumer, consumerJobs, log });
        observationType = 'full_v2_shadow_parity';
        consumerJobId = out.consumer_job_id;
        receipt = out.receipt;
      } else {
        const out = await readIntakeOrV2Receipt(query.repository, query.target_sha, run, reader);
        observationType = out.observation_type;
        consumerJobId = out.consumer_job_id;
        receipt = out.receipt;
      }
      pushEvidence(evidence, query, reader, run, consumerJobId, observationType, receipt);
    } catch (e) { errors.push('Full failure intake ' + run.id + '/' + run.run_attempt + ': ' + e.message); }
  }
  try {
    const base = '/repos/' + query.repository + '/actions/';
    const recent = await reader.getJson(
      base + 'workflows/e2e-full-failure-ingest.yml/runs?branch=main&status=success&per_page=12',
    );
    for (const run of (recent?.workflow_runs ?? [])) {
      if (seenRunIds.has(run.id) || pathOf(run) !== INTAKE || run.status !== 'completed' || run.conclusion !== 'success') continue;
      seenRunIds.add(run.id);
      try {
        const exact = base + 'runs/' + run.id + '/attempts/' + run.run_attempt;
        const consumer = await reader.getJson(exact);
        const consumerJobs = await reader.getJson(exact + '/jobs?per_page=100');
        const v2CanaryJob = consumerJobs?.jobs?.find(j => j.name === 'v2-canary' && j.status === 'completed' && j.conclusion === 'success');
        if (v2CanaryJob) {
          const log = await reader.getText(base + 'jobs/' + v2CanaryJob.id + '/logs', 1048576);
          if (!receiptMatchesTarget(log, V2_CANARY_PREFIX, 'full_v2_canary_receipt', query.target_sha)) continue;
          const out = attestFullV2Canary({ repo: query.repository, sha: query.target_sha, consumer, consumerJobs, log });
          pushEvidence(evidence, query, reader, run, out.consumer_job_id, 'full_v2_controller_canary', out.receipt);
          continue;
        }
        const v2ReplayJob = consumerJobs?.jobs?.find(j => j.name === 'v2-replay' && j.status === 'completed' && j.conclusion === 'success');
        if (v2ReplayJob) {
          const log = await reader.getText(base + 'jobs/' + v2ReplayJob.id + '/logs', 1048576);
          if (!receiptMatchesTarget(log, V2_REPLAY_PREFIX, 'full_v2_replay_receipt', query.target_sha)) continue;
          const out = attestFullV2Replay({ repo: query.repository, sha: query.target_sha, consumer, consumerJobs, log });
          pushEvidence(evidence, query, reader, run, out.consumer_job_id, 'full_v2_historical_replay', out.receipt);
        }
      } catch (e) { errors.push('Full failure intake ' + run.id + '/' + run.run_attempt + ': ' + e.message); }
    }
  } catch (e) { errors.push('Full failure intake recent main scan: ' + e.message); }
  return {evidence,errors};
}

const REPLAY = '.github/workflows/e2e-full-classifier-replay.yml';
const REPLAY_STEP = 'Replay classifier with exact historical attempt';
const REPLAY_JOB = 'replay';

// The immutable classification inputs (not mutable API metadata like updated_at)
// bind the replay to the exact source job and attempt.
export function replayClassifierPayload(source, sourceJobs) {
  check(complete(sourceJobs,'jobs'),'incomplete historical job inventory');
  const classified = classifyFailureSource(source,sourceJobs);
  const job = sourceJobs.jobs.find(j => j.name === 'full' && j.run_id === source.id && j.run_attempt === source.run_attempt);
  check(positive(job?.id),'missing historical job id');
  return { ...classified, source_workflow_id:source.workflow_id, source_job_id:job.id,
    source_event:source.event, source_workflow:source.path };
}
function replayLog(log,sha) {
  const lines = String(log ?? '').split(/\r?\n/).map(s=>s.replace(/^\d{4}-\d\d-\d\dT\S+Z\s+/, '').trim());
  const checkout = lines.flatMap((line,i)=>/\bgit log -1 --format=%H$/.test(line)?[lines[i+1]]:[]);
  check(checkout.length === 1 && checkout[0] === sha,'replay checkout is not exact repair target');
  const rows=lines.filter(l=>l.startsWith('FULL_CLASSIFIER_REPLAY '));
  check(rows.length===1,'missing/ambiguous replay output');
  return JSON.parse(rows[0].slice('FULL_CLASSIFIER_REPLAY '.length));
}
function ownerReplay(run,repo,sha) {
  return sameRepo(run,repo) && pathOf(run)===REPLAY && run.event==='workflow_dispatch' &&
    run.head_branch==='main' && run.head_sha===sha && run.status==='completed' &&
    run.conclusion==='success' && run.actor?.login===repo.split('/')[0] &&
    run.triggering_actor?.login===repo.split('/')[0] && positive(run.id) &&
    positive(run.run_attempt) && positive(run.workflow_id);
}
export function attestClassifierReplay({repo,sha,executor,jobs,log,source,sourceJobs,comparison}) {
  check(repo===REPO && SHA.test(sha??'') && ownerReplay(executor,repo,sha),'unauthorized replay executor');
  check(complete(jobs,'jobs'),'incomplete replay job inventory');
  const matches=jobs.jobs.filter(j=>j.name===REPLAY_JOB);
  const job=matches[0];
  check(matches.length===1 && positive(job?.id) && job.run_id===executor.id &&
    job.run_attempt===executor.run_attempt && job.head_sha===sha &&
    job.status==='completed' && job.conclusion==='success' && step(job,REPLAY_STEP,'success'),'replay step did not execute');
  const output=replayLog(log,sha);
  const payload=replayClassifierPayload(source,sourceJobs);
  check(source.id!==executor.id && output.repair_sha===sha && output.executor_run_id===executor.id &&
    output.executor_attempt===executor.run_attempt && JSON.stringify(output.payload)===JSON.stringify(payload),
    'historical payload or replay execution identity mismatch');
  check(executor.display_title==='Full classifier replay '+source.id+'/'+source.run_attempt,
    'replay request source mismatch');
  check(source.head_sha===sha || (comparison?.status==='ahead' && comparison.base_commit?.sha===source.head_sha &&
    comparison.merge_base_commit?.sha===source.head_sha && comparison.behind_by===0),'historical source is not ancestor of repair');
  return {kind:'authenticated_replay',repository:repo,target_sha:sha,source_sha:source.head_sha,
    source_run_id:source.id,source_run_attempt:source.run_attempt,source_job_id:payload.source_job_id,
    consumer_workflow:REPLAY,consumer_run_id:executor.id,consumer_run_attempt:executor.run_attempt,
    consumer_job_id:job.id,classification:payload.classification,classification_step:REPLAY_STEP,
    artifact_absent:null,publication_path_skipped:null};
}
export async function readClassifierReplay(repo,sha,id,attempt,reader) {
  const base='/repos/'+repo+'/actions/runs/';
  const exact=(i,n)=>base+i+'/attempts/'+n;
  check(positive(id)&&positive(attempt),'invalid replay locator');
  const executor=await reader.getJson(exact(id,attempt));
  check(executor.id===id && executor.run_attempt===attempt && ownerReplay(executor,repo,sha),'wrong replay readback');
  const jobs=await reader.getJson(exact(id,attempt)+'/jobs?per_page=100');
  const job=jobs.jobs?.find(j=>j.name===REPLAY_JOB);
  check(positive(job?.id)&&step(job,REPLAY_STEP,'success'),'missing replay job');
  const log=await reader.getText('/repos/'+repo+'/actions/jobs/'+job.id+'/logs',1048576);
  const output=replayLog(log,sha);
  const {run_id,run_attempt,head_sha}=output.payload??{};
  check(positive(run_id)&&positive(run_attempt)&&SHA.test(head_sha??''),'invalid source replay locator');
  const [source,sourceJobs,comparison]=await Promise.all([
    reader.getJson(exact(run_id,run_attempt)),reader.getJson(exact(run_id,run_attempt)+'/jobs?per_page=100'),
    head_sha===sha?null:reader.getJson('/repos/'+repo+'/compare/'+head_sha+'...'+sha),
  ]);
  return attestClassifierReplay({repo,sha,executor,jobs,log,source,sourceJobs,comparison});
}
