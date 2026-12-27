// Fixed, owner-dispatched Issue-slot terminal acceptance. Target trees are data.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readStagingMcpCaseBinding } from './staging-mcp-case-binding.mjs';
import { completedStep, only, successfulJob } from './quality-attempt.mjs';
import { validateStoredRecord } from '../deployment-attestation-ingest.mjs';
import { verifyDeployedProof } from '../deployment-binding-lookup.mjs';

export const ISSUE_SESSION_PROFILE = 'remote-issue-staging';
export const ISSUE_SESSION_ENVIRONMENT = 'staging-01';
// Select the fixed verifier from the deployed lane. The source binding
// independently checks the Issue plan and exact remote assertion operation.
export const GIT_ORDER_ENVIRONMENT = 'staging-02';
export function sessionEnvironment(environment) {
  assert.ok([ISSUE_SESSION_ENVIRONMENT, GIT_ORDER_ENVIRONMENT].includes(environment));
  return environment;
}

export function verifyGitOrder(proof, instance) {
  assert.match(instance, uuid);
  assert.deepEqual(proof, {
    operation: 'git-session-mutation-order',
    session_instance: instance,
    refused: ['missing', 'null', 'number', 'empty', 'blank'],
    index_before: [], index_after_refusals: [], index_after_release: ['probe.txt'],
    events: ['central.git.stage.blocked', 'peer.metadata.update.sent',
      'peer.query.answered', 'index.empty', 'barrier.released',
      'peer.metadata.update.visible', 'central.git.stage.confirmed'],
    revision_before: 0, revision_after: 1,
  });
}

const repo = '/repos/BestNathan/nession/';
const sha = /^[a-f0-9]{64}$/;
const uuid = /^[a-f0-9-]{36}$/;
const digest = value => createHash('sha256').update(JSON.stringify(value)).digest('hex');

export function verifySessionObservation(item, entry) {
  const receipt = validateStoredRecord(entry.record);
  verifyDeployedProof(item, [entry]);
  return verifySessionEvidence(item, entry.path, receipt.item);
}

function verifySessionEvidence(item, recordPath, receipt) {
  assert.equal(item.runtime_profile, ISSUE_SESSION_PROFILE);
  assert.equal(item.result, 'Pass');
  const lane = sessionEnvironment(item.deployment?.environment_id);
  assert.ok(recordPath.endsWith('/deployment/' + lane + '.json'));
  const evidence = item.issue_session_evidence;
  assert.equal(evidence.deployment_record, recordPath);
  assert.equal(receipt.issue_deployment.issue_number, item.issue);
  assert.equal(evidence.allocation_id, receipt.issue_deployment.allocation_id);
  assert.match(evidence.allocation_id, uuid);
  assert.deepEqual(evidence.workloads, receipt.issue_deployment.workloads);
  assert.match(evidence.project_id, /^project-[a-f0-9-]{36}$/);
  assert.match(evidence.instance_id, uuid);
  if (lane === GIT_ORDER_ENVIRONMENT) {
    assert.equal(receipt.environment_id, lane);
    assert.equal(receipt.source_sha, item.target_sha);
    assert.equal(evidence.cleanup_readback, true);
    assert.equal(evidence.project_readback, true);
    verifyGitOrder(evidence.git_order, evidence.instance_id);
  } else {
    assert.match(evidence.prompt_sha256, sha);
    assert.match(evidence.reply_sha256, sha);
    assert.notEqual(evidence.prompt_sha256, evidence.reply_sha256);
    assert.equal(evidence.project_readback, true);
    assert.equal(evidence.native_user_messages, 1);
    assert.equal(evidence.model_requests_before_submit, 0);
    assert.equal(evidence.model_requests_after_submit, 1);
    assert.equal(evidence.native_reply_readback, true);
    assert.equal(evidence.cleanup_readback, true);
    assert.match(evidence.conversation_sha256, sha);
    assert.equal(evidence.snapshots.length, 5);
    for (const snapshot of evidence.snapshots) assert.match(snapshot, uuid);
    assert.equal(new Set(evidence.snapshots).size, 5);
    assert.equal(evidence.capture_hashes.length, 5);
    for (const hash of evidence.capture_hashes) assert.match(hash, sha);
    assert.equal(new Set(evidence.capture_hashes).size, 5);
    assert.equal(evidence.operations.length, 4);
    for (const id of evidence.operations) assert.ok(typeof id === 'string' && id.length > 0);
    assert.equal(new Set(evidence.operations).size, 4);
  }
  assert.equal(item.verifiers.length, 1);
  assert.equal(item.verifiers[0].entry, 'assertion.json');
  assert.equal(item.verifiers[0].type, 'protocol');
  assert.equal(item.verifiers[0].result, 'Pass');
  assert.deepEqual(item.verifiers[0].evidence, [{type:'digest',value:digest(evidence)}]);
  assert.ok(Date.parse(receipt.observed_at) <= Date.parse(item.started_at));
  assert.ok(Date.parse(item.started_at) < Date.parse(item.finished_at));
  return digest(evidence);
}

export async function readIssueSessionDeployment(path, get, environment = ISSUE_SESSION_ENVIRONMENT) {
  assert.match(path ?? '', /^runs\/\d{4}-\d{2}-\d{2}\/\d+-\d+\/deployment\/staging-0[12]\.json$/);
  assert.ok(path.endsWith('/deployment/' + environment + '.json'));
  const file = await get(repo + 'contents/' + path + '?ref=acceptance-results');
  assert.equal(file.path, path);
  assert.equal(file.encoding, 'base64');
  assert.ok(file.size > 0 && file.size < 65536);
  const bytes = Buffer.from(file.content, 'base64');
  assert.equal(bytes.length, file.size);
  assert.equal(createHash('sha1').update('blob ' + bytes.length + '\0').update(bytes).digest('hex'), file.sha);
  const record = JSON.parse(bytes);
  validateStoredRecord(record);
  return {path, record};
}

export async function verifyIssueSessionRun(item, source, get, {requirePending = false} = {}) {
  assert.equal(source.repository, 'BestNathan/nession');
  assert.equal(source.event, 'workflow_dispatch');
  assert.equal(source.head_branch, 'main');
  const attempt = repo + 'actions/runs/' + item.run_id + '/attempts/' + item.run_attempt;
  const run = await get(attempt);
  const jobs = await get(attempt + '/jobs?per_page=100');
  verifySessionRunMetadata(item, source, run, jobs);
  const binding = await readStagingMcpCaseBinding({locator: `${item.issue}/${item.criterion}`,
    target: item.target_sha, runId: item.run_id, get, requirePending, environment: sessionEnvironment(item.deployment?.environment_id)});
  assert.equal(binding.case_tree_sha, item.case_tree_sha);
  assert.equal(binding.contract_sha256, item.contract_sha256);
  assert.equal(binding.criterion_text, item.criterion_text);
  const receipt = await readIssueSessionDeployment(item.issue_session_evidence.deployment_record, get, sessionEnvironment(item.deployment?.environment_id));
  const observation_digest = verifySessionObservation(item, receipt);
  const listing = await get(repo + 'actions/runs/' + item.run_id + '/artifacts?per_page=100');
  assert.ok(listing.artifacts.length === listing.total_count && listing.total_count < 100);
  const artifact = only(listing.artifacts.filter(x => x.name === `acceptance-case-results-issue-session-${item.run_id}-${item.run_attempt}`), 'Session Case artifact');
  assert.ok(Number.isSafeInteger(artifact.id) && artifact.id > 0);
  assert.equal(artifact.expired, false);
  assert.equal(artifact.workflow_run?.id, run.id);
  assert.equal(artifact.workflow_run?.head_sha, run.head_sha);
  assert.match(artifact.digest, /^sha256:[a-f0-9]{64}$/);
  return { ...source, source_kind: ISSUE_SESSION_PROFILE, observation_digest,
    assertion_artifact: {id: artifact.id, digest: artifact.digest, name: artifact.name} };
}

function verifySessionRunMetadata(item, source, run, jobs) {
  assert.equal(run.id, item.run_id);
  assert.equal(run.run_attempt, item.run_attempt);
  assert.equal(run.actor?.id, 26139217);
  assert.equal(run.triggering_actor?.id, 26139217);
  assert.equal(run.head_sha, source.head_sha);
  assert.equal(run.head_branch, 'main');
  assert.equal(run.event, 'workflow_dispatch');
  assert.equal(run.conclusion, 'success');
  assert.ok(jobs.jobs.length === jobs.total_count && jobs.total_count < 100);
  const job = only(jobs.jobs.filter(job => job.name === 'execute-issue-session'), 'Issue Session Case job');
  successfulJob(job, run);
  const marker = completedStep(job, `Bind Issue Session ${item.issue} ${item.criterion} ${item.target_sha} ${sessionEnvironment(item.deployment?.environment_id)}`);
  const execution = completedStep(job, 'Execute isolated terminal Session assertion');
  const upload = completedStep(job, 'Upload isolated Session Case result');
  assert.ok(marker.number < execution.number && execution.number < upload.number);
}

export function selfTestIssueSessionCase() {
  const uid = n => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
  assert.equal(sessionEnvironment('staging-02'), GIT_ORDER_ENVIRONMENT);
  assert.throws(() => sessionEnvironment('staging'));
  assert.throws(() => sessionEnvironment('staging-03'));
  const proof = {
    operation:'git-session-mutation-order', session_instance:uid(1),
    refused:['missing','null','number','empty','blank'],
    index_before:[], index_after_refusals:[], index_after_release:['probe.txt'],
    events:['central.git.stage.blocked','peer.metadata.update.sent','peer.query.answered',
      'index.empty','barrier.released','peer.metadata.update.visible','central.git.stage.confirmed'],
    revision_before:0, revision_after:1,
  };
  verifyGitOrder(proof, uid(1));
  for (const change of [{session_instance:uid(2)}, {refused:proof.refused.slice(1)},
    {index_after_refusals:['probe.txt']}, {events:[...proof.events].reverse()},
    {revision_after:0}, {index_after_release:[]}, {command:'other'}]) {
    assert.throws(() => verifyGitOrder({...proof, ...change}, uid(1)));
  }
  const recordPath = 'runs/2026-01-01/1-1/deployment/staging-01.json';
  const receipt = {observed_at:'2026-01-01T00:00:00Z', issue_deployment:{issue_number:23, allocation_id:uid(1),
    workloads:[{role:'agent',uid:uid(2)},{role:'server',uid:uid(3)},{role:'ui',uid:uid(4)}]}};
  const evidence = {deployment_record:recordPath,allocation_id:uid(1),workloads:receipt.issue_deployment.workloads,
    project_id:'project-'+uid(5),instance_id:uid(6),prompt_sha256:'a'.repeat(64),reply_sha256:'b'.repeat(64),
    project_readback:true,native_user_messages:1,model_requests_before_submit:0,model_requests_after_submit:1,native_reply_readback:true,cleanup_readback:true,conversation_sha256:'c'.repeat(64),
    snapshots:[7,8,9,10,11].map(uid),capture_hashes:['d','e','f','1','2'].map(x=>x.repeat(64)),operations:['1','2','3','4']};
  const item = {run_id:1,run_attempt:1,issue:23,criterion:'SC-04',target_sha:'a'.repeat(40),runtime_profile:ISSUE_SESSION_PROFILE,result:'Pass',
    deployment:{environment_id:ISSUE_SESSION_ENVIRONMENT},started_at:'2026-01-01T00:01:00Z',finished_at:'2026-01-01T00:02:00Z',
    issue_session_evidence:evidence,verifiers:[{type:'protocol',entry:'assertion.json',result:'Pass',evidence:[{type:'digest',value:digest(evidence)}]}]};
  assert.equal(verifySessionEvidence(item,recordPath,receipt),digest(evidence));
  for (const mutation of [x=>x.deployment.environment_id='production',x=>x.issue=24,
    x=>x.issue_session_evidence.allocation_id=uid(99),x=>x.issue_session_evidence.native_user_messages=2,x=>x.issue_session_evidence.model_requests_before_submit=1,
    x=>x.issue_session_evidence.project_readback=false,x=>x.issue_session_evidence.cleanup_readback=false,
    x=>x.issue_session_evidence.snapshots[1]=x.issue_session_evidence.snapshots[0],
    x=>x.issue_session_evidence.workloads[0].uid=uid(99),x=>x.started_at='2025-12-31T00:00:00Z']) {
    const bad=structuredClone(item); mutation(bad);
    bad.verifiers[0].evidence=[{type:'digest',value:digest(bad.issue_session_evidence)}];
    assert.throws(()=>verifySessionEvidence(bad,recordPath,receipt));
  }
  const source={head_sha:'b'.repeat(40)};
  const run={id:1,run_attempt:1,head_sha:source.head_sha,head_branch:'main',event:'workflow_dispatch',
    conclusion:'success',actor:{id:26139217},triggering_actor:{id:26139217}};
  const job={id:2,run_id:1,run_attempt:1,head_sha:source.head_sha,name:'execute-issue-session',status:'completed',conclusion:'success',
    steps:[`Bind Issue Session 23 SC-04 ${item.target_sha} staging-01`,'Execute isolated terminal Session assertion','Upload isolated Session Case result']
      .map((name,index)=>({name,number:index+1,status:'completed',conclusion:'success'}))};
  const jobs={jobs:[job],total_count:1};
  verifySessionRunMetadata(item,source,run,jobs);
  for (const mutate of [(r,j)=>r.actor.id=1,(r,j)=>r.triggering_actor.id=1,(r,j)=>r.head_branch='staging',
    (r,j)=>j.jobs[0].steps[0].name+=' forged',(r,j)=>j.jobs[0].steps[0].number=4,(r,j)=>j.jobs[0].conclusion='failure']) {
    const r=structuredClone(run), j=structuredClone(jobs); mutate(r,j);
    assert.throws(()=>verifySessionRunMetadata(item,source,r,j));
  }
}
