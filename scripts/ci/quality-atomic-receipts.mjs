// Verify the protected scope's plan against GitHub's attempt/job/step records.
// Candidate output and runner-generated log markers are never execution authority.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';
import {fileURLToPath} from 'node:url';
import {digest} from '../../gates/lib/impact.mjs';
import {readAttemptJobs} from '../evidence/reader.mjs';
import {readQualityArtifact} from '../evidence/quality-history.mjs';
import {authenticatePolicy,completedStep,duration,executedSteps,only,successfulJob,workflowSources} from '../evidence/quality-attempt.mjs';
import {qualityArtifactNames,verifyJobArtifact} from './quality-impact-receipts.mjs';
import {workflow} from './quality-impact.mjs';
// The owner review reader consumes these receipt exports. Load the dependency
// before the CLI starts awaiting validation to avoid a re-entrant module load.
import {inspectQualityWorkflowPr,reviewQualityWorkflowPr} from './quality-workflow-admission.mjs';

const sha = /^[a-f0-9]{40}$/;
const gitHubId = /^[1-9]\d*$/;
const gateId = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;

function verifyPlanIdentity({report, expected, run, jobs}) {
  assert.equal(report.schemaVersion, 1);
  assert.equal(report.enforcement, 'atomic');
  const {reportDigest, ...payload} = report;
  assert.match(reportDigest, /^[a-f0-9]{64}$/);
  assert.equal(reportDigest, digest(payload), 'corrupt plan');
  for (const key of ['repo','event','runId','attempt','head','base','policySha','reportDigest']) {
    assert.ok(typeof expected[key] === 'string' && expected[key].length > 0, 'missing trusted ' + key);
    assert.equal(report[key], expected[key], 'plan does not match trusted ' + key);
  }
  assert.ok(['pull_request', 'push'].includes(report.event));
  for (const key of ['head','base','policySha']) assert.match(report[key], sha);
  assert.match(report.runId, gitHubId);
  assert.match(report.attempt, gitHubId);
  assert.equal(run.repository?.full_name, report.repo, 'foreign repository');
  assert.equal(run.path, workflow, 'foreign workflow');
  assert.equal(run.event, report.event);
  assert.equal(run.head_sha, report.head);
  assert.equal(String(run.id), report.runId);
  assert.equal(String(run.run_attempt), report.attempt);
  const scope = only(jobs.filter(j => j.name === 'scope'), 'scope job');
  successfulJob(scope, run);
  completedStep(scope, 'Plan exact-source Quality Gates and producers');
  completedStep(scope, 'Preserve exact-source Quality plan ['+reportDigest+']');
  return scope;
}

export function verifyMatrix({report, expected, run, jobs}) {
  verifyPlanIdentity({report,expected,run,jobs});
  const {reportDigest} = report;
  assert.ok(['in_progress','completed'].includes(run.status), 'invalid attempt lifecycle');
  if (run.status === 'completed') assert.equal(run.conclusion, 'success', 'Quality attempt did not succeed');
  assert.equal(new Set(jobs.map(j => j.id)).size, jobs.length, 'duplicate GitHub job ID');
  for (const job of jobs) {
    assert.equal(job.run_id,run.id,'foreign attempt job');
    assert.equal(job.run_attempt,run.run_attempt,'foreign attempt job');
    assert.equal(job.head_sha,run.head_sha,'foreign attempt job');
    if (!job.name.startsWith('Gate ')) {
      assert.ok(!job.steps?.some(s=>s.name.startsWith('Execute Gate ') && s.conclusion === 'success'),
        'Gate executed outside its planned job');
    }
  }

  assert.ok(Array.isArray(report.selectedIds) && report.selectedIds.every(id => gateId.test(id)), 'invalid planned Gate');
  const selected = [...report.selectedIds].sort();
  assert.equal(new Set(selected).size, selected.length, 'duplicate planned Gate');
  const {baseline,candidate,comparison,matrix} = report;
  assert.deepEqual(comparison.blockers, [], 'unresolved policy migration');
  assert.equal(baseline.policySha, report.policySha, 'wrong baseline policy');
  assert.equal(candidate.policySha, report.head, 'wrong candidate policy');
  for (const plan of [baseline,candidate]) {
    for (const key of ['repo','base','head']) assert.equal(plan[key], report[key], 'wrong plan ' + key);
  }
  const union = [...new Set([...baseline.selectedIds, ...candidate.selectedIds,
    ...comparison.changes.map(change => change.id)])].sort();
  assert.deepEqual(selected, union, 'dropped or unexpected baseline/candidate obligation');
  assert.deepEqual(matrix.include.flatMap(entry => entry.ids).sort(), selected, 'matrix differs from selected Gates');
  const expectedJobs = new Map();
  for (const entry of matrix.include) {
    assert.ok(['group','gate'].includes(entry.kind) && gateId.test(entry.id), 'invalid matrix entry');
    if (entry.kind === 'gate') assert.deepEqual(entry.ids,[entry.id]);
    const name = `Gate ${entry.kind === 'group' ? 'group ' : ''}${entry.id} [${reportDigest}]`;
    assert.ok(!expectedJobs.has(name),'duplicate matrix job');
    expectedJobs.set(name,entry);
  }
  const records = [];
  const gateJobs = jobs.filter(j => j.name.startsWith('Gate '));
  assert.deepEqual(gateJobs.map(j=>j.name).sort(), [...expectedJobs.keys()].sort(), 'matrix job set differs');
  for (const job of gateJobs) {
    const entry = expectedJobs.get(job.name);
    const gates = executedSteps(job,run,entry.kind);
    assert.deepEqual(gates.map(g=>g.id).sort(),[...entry.ids].sort(),'wrong Gate set in '+job.name);
    assert.ok(job.labels?.includes(entry.runsOn),'unexpected runner for '+job.name);
    records.push({id:job.id,name:job.name,labels:job.labels,gates,
      durationSeconds:duration(job.started_at,job.completed_at),
      steps:job.steps.filter(s => s.conclusion !== 'skipped' || !s.name.startsWith('Execute Gate ')).map(s =>
        ({name:s.name,conclusion:s.conclusion,durationSeconds:s.conclusion === 'skipped' ? 0 : duration(s.started_at,s.completed_at)}))});
  }
  const executedIds = records.flatMap(record=>record.gates.map(g=>g.id)).sort();
  assert.deepEqual(executedIds, selected, 'required/executed Gate IDs differ');
  return {schemaVersion:1,...expected,decision:selected.length ? 'executed' : 'not_applicable',
    selectedCount:selected.length,executedCount:executedIds.length,executedIds,jobs:records};
}

function verifyRequiredInline(obligation,job,run,verifyArtifact,artifactNames) {
  successfulJob(job,run);
  for (const step of obligation.steps) completedStep(job,step);
  const artifact = artifactNames[obligation.id];
  if (artifact) verifyArtifact(artifact,job);
}

// A protected ordinary attempt may have a failed aggregate even when one of its
// own positive inline producers succeeded. Its receipts supplement an
// independent Gate qualification on the same source and diff.
export function verifyInlineEvidence(input,required) {
  const {report,expected,run,jobs,artifacts} = input;
  assert.ok(run.status==='completed' && ['success','failure'].includes(run.conclusion),
    'inline evidence needs a completed execution');
  const scope = verifyPlanIdentity(input);
  completedStep(scope,'Bind protected Quality policy ['+expected.policySha+']');
  assert.equal(new Set(jobs.map(job=>job.id)).size,jobs.length,'duplicate GitHub job ID');
  const proof = [];
  const verifyArtifact = (name,job) => {
    const item = verifyJobArtifact(artifacts,name,job,run,report);
    proof.push({id:item.id,name:item.name,digest:item.digest,jobId:job.id});
  };
  verifyArtifact('quality-impact-'+report.runId+'-'+report.attempt,scope);
  const artifactNames = qualityArtifactNames(report);
  assert.equal(new Set(required.map(item=>item.id)).size,required.length,'duplicate inline obligation');
  const obligations = required.map(obligation => {
    assert.equal(obligation.decision,'required');
    const actual = only(report.inline.filter(item=>item.id===obligation.id),'inline obligation '+obligation.id);
    assert.deepEqual(actual,obligation,'ordinary inline evidence does not match '+obligation.id);
    const job = only(jobs.filter(item=>item.name===obligation.job),obligation.job);
    verifyRequiredInline(obligation,job,run,verifyArtifact,artifactNames);
    return {id:obligation.id,job:job.id,steps:obligation.steps};
  });
  return {run:run.id,attempt:run.run_attempt,source:expected.head,base:expected.base,
    policy:expected.policySha,planDigest:expected.reportDigest,obligations,artifacts:proof};
}

// Offline SC/readback also verifies the final aggregate and downstream inline
// producers. Their jobs cannot yet have completed when the in-run matrix guard runs.
export function verifyCompletedAttempt({report, expected, run, jobs, artifacts}) {
  assert.equal(run.status,'completed','Quality attempt has not completed');
  const receipt = verifyMatrix({report,expected,run,jobs});
  const jobFor = name => only(jobs.filter(job => job.name === name), name);
  const verifier = jobFor('atomic-receipts');
  successfulJob(verifier,run);
  completedStep(verifier,'Authenticate planned Gate jobs');
  const proof = [];
  const verifyArtifact = (name,job) => {
    const item = verifyJobArtifact(artifacts,name,job,run,report);
    proof.push({id:item.id,name:item.name,digest:item.digest,jobId:job.id});
  };
  verifyArtifact('quality-impact-'+report.runId+'-'+report.attempt,jobFor('scope'));
  const names = qualityArtifactNames(report);
  for (const obligation of report.inline) {
    const job = jobFor(obligation.job);
    if (obligation.decision === 'required') {
      verifyRequiredInline(obligation,job,run,verifyArtifact,names);
    } else {
      assert.equal(obligation.decision, 'not_applicable');
      if (job.conclusion === 'skipped') continue;
      successfulJob(job,run);
      for (const name of obligation.steps) {
        assert.equal(only(job.steps.filter(s => s.name === name),name).conclusion,'skipped',
          'unexpected execution of '+obligation.id);
      }
    }
  }
  const lanes = jobs.filter(job => !job.name.startsWith('Gate ')).map(job => ({
    name:job.name, id:job.id, conclusion:job.conclusion,
    durationSeconds:job.conclusion === 'skipped' ? 0 : duration(job.started_at,job.completed_at),
    steps:(job.steps ?? []).map(s => ({name:s.name,conclusion:s.conclusion})),
  }));
  return {...receipt, verifierId:verifier.id, inline:report.inline, artifacts:proof, lanes};
}

function api(repo, resource) {
  const endpoint = resource ? `repos/${repo}/${resource}` : `repos/${repo}`;
  return JSON.parse(execFileSync('gh',['api',endpoint],{
    encoding:'utf8', maxBuffer:32*1024*1024, timeout:60000, stdio:['ignore','pipe','pipe'],
  }));
}

// Retry the same read-only inventory page when the GitHub gateway is
// unavailable. Pagination and validation still belong to readAttemptJobs.
export function readQualityJobInventory(read, firstUrl, pause = delay) {
  return readAttemptJobs(async resource => {
    for (let attempt = 1; ; attempt++) {
      try {
        return await read(resource);
      } catch (error) {
        const stderr = String(error?.stderr ?? '').trimEnd();
        if (attempt >= 3 || !/^gh: [^\r\n]+ \(HTTP 50[234]\)$/m.test(stderr)) throw error;
        await pause(1000 * attempt);
      }
    }
  }, firstUrl);
}

// GitHub can keep an attempt queued briefly after its verifier job starts.
// Only the running verifier waits. Historical readback and verdicts retain
// the original lifecycle checks, including the required final conclusion.
export async function readLiveAttempt(expected,read,pause=delay) {
  for (let poll=0; ; poll++) {
    const run=read();
    assert.equal(String(run.id),expected.runId,'foreign live run');
    assert.equal(String(run.run_attempt),expected.attempt,'foreign live attempt');
    assert.equal(run.head_sha,expected.head,'foreign live source');
    assert.equal(run.repository?.full_name,expected.repo,'foreign live repository');
    assert.equal(run.event,expected.event,'foreign live event');
    assert.equal(run.path,workflow,'foreign live workflow');
    if (run.status!=='queued' || poll===24) return run;
    await pause(5000);
  }
}

// A successful job can briefly expose empty or nonterminal steps in the
// attempt inventory. Retry only these observations of the same attempt.
export async function verifyLiveMatrix(input, readJobs, pause = delay) {
  for (let poll = 0; ; poll++) {
    const jobs = await readJobs();
    try {
      return verifyMatrix({...input, jobs});
    } catch (error) {
      const stepError = /^(?:missing or duplicate (?:Plan exact-source Quality Gates and producers|Preserve exact-source Quality plan)|missing steps for |unfinished (?:step |Gate ))/.test(error.message);
      const provisional = jobs.some(job =>
        (job.name === 'scope' || job.name.startsWith('Gate ')) &&
        job.status === 'completed' && job.conclusion === 'success' &&
        (job.steps?.length === 0 || job.steps?.some(step =>
          ['pending', 'queued', 'in_progress'].includes(step.status))));
      if (poll === 12 || !stepError || !provisional) throw error;
      await pause(5000);
    }
  }
}

// Live aggregation can authenticate the synthetic producer without waiting on
// an owner review. The separate protected check owns admission for the change.
export async function authenticateLiveWorkflowChange({expected,run,pr,workflowSha,actual},read) {
  if (expected.event!=='pull_request' || pr?.base?.ref!=='main') return false;
  const matching=only(run.pull_requests.filter(item=>item.head?.sha===expected.head),'workflow producer PR identity');
  assert.equal(pr.number,matching.number,'workflow producer PR number differs');
  assert.equal(pr.head.sha,expected.head,'workflow producer PR head differs');
  assert.equal(pr.base.sha,matching.base.sha,'workflow producer PR base differs');
  const prefix='/repos/'+expected.repo+'/';
  const change=await inspectQualityWorkflowPr(pr,path=>{
    assert.ok(path.startsWith(prefix),'foreign workflow producer repository');
    return read(path.slice(prefix.length));
  });
  if (!change || actual!=='100644 '+change.workflow) return false;
  const commit=await read('git/commits/'+workflowSha);
  assert.equal(commit.sha,workflowSha,'foreign synthetic workflow commit');
  assert.deepEqual(commit.parents.map(parent=>parent.sha),[change.base,change.source],
    'synthetic workflow is not from the exact PR pair');
  assert.equal(change.exerciseBase,expected.base,'wrong Quality plan merge base');
  return true;
}

export async function automaticWorkflowReceipt(expected,pr,read,readArtifact=readQualityArtifact) {
  const statuses=await read('commits/'+expected.head+'/statuses?per_page=100');
  const status=statuses.find(item=>item.context==='nession/convergence-qualification');
  if (status?.description!=='Independent Quality workflow preflight passed') return false;
  assert.equal(status.state,'success','Quality preflight status is not successful');
  const path='https://github.com/'+expected.repo+'/actions/runs/';
  assert.ok(status.target_url?.startsWith(path),'foreign preflight status target');
  const id=status.target_url.slice(path.length);
  assert.match(id,gitHubId,'invalid preflight run ID');
  const run=await read('actions/runs/'+id);
  assert.equal(String(run.id),id);
  assert.equal(run.path,'.github/workflows/release-staging-convergence.yml');
  assert.equal(run.event,'pull_request_target');
  assert.equal(run.repository?.full_name,expected.repo);
  assert.equal(run.head_repository?.full_name,expected.repo);
  assert.equal(run.head_sha,expected.head,'preflight belongs to a different source');
  const attempt='actions/runs/'+id+'/attempts/'+run.run_attempt;
  const [{jobs},artifacts,lineage]=await Promise.all([
    readAttemptJobs(read,attempt+'/jobs?per_page=100'),
    read('actions/runs/'+id+'/artifacts?per_page=100'),
    read('compare/'+pr.base.sha+'...main?per_page=1'),
  ]);
  assert.equal(lineage.merge_base_commit?.sha,pr.base.sha,'unprotected preflight control revision');
  const finish=only(jobs.filter(job=>job.name==='finish_quality_preflight'),'Quality qualification verdict');
  successfulJob(finish,run);
  completedStep(finish,'Publish the independent Quality preflight verdict');
  const result=only(jobs.filter(job=>job.name==='quality_preflight / automatic_result'),'automatic Quality preflight result');
  successfulJob(result,run);
  completedStep(result,'Require the complete protected preflight');
  const inspect=only(jobs.filter(job=>job.name==='quality_preflight / inspect'),'automatic Quality preflight inspection');
  successfulJob(inspect,run);
  const artifact=verifyJobArtifact(artifacts,'quality-planner-qualification-'+id+'-'+run.run_attempt,
    inspect,run,{head:expected.head});
  const {qualificationDigest,...proof}=await readArtifact(artifact,'quality-planner-qualification.json');
  assert.equal(qualificationDigest,digest(proof),'unsealed automatic Quality preflight');
  assert.equal(proof.schemaVersion,1);
  assert.equal(proof.kind,'quality-planner-qualification');
  assert.equal(proof.repository,expected.repo);
  assert.equal(proof.runId,id);
  assert.equal(proof.attempt,String(run.run_attempt));
  assert.equal(proof.control,pr.base.sha);
  assert.equal(proof.active,pr.base.sha);
  assert.equal(proof.base,expected.base);
  assert.equal(proof.candidate,expected.head);
  assert.equal(proof.source,expected.head);
  assert.equal(proof.workloadRequested,true);
  return true;
}

function readWorkflowForRun(expected,run,read) {
  let evidence;
  return async ({head,policySha,approved,actual,source}) => {
    if (expected.event!=='pull_request') return false;
    evidence??=(async()=>{
      const matching=only(run.pull_requests.filter(pr=>pr.head?.sha===head),'workflow producer PR identity');
      const pr=await read('pulls/'+matching.number);
      assert.equal(pr.number,matching.number,'workflow producer PR number differs');
      assert.equal(pr.head.sha,head,'workflow producer PR head differs');
      assert.equal(pr.base.sha,matching.base.sha,'workflow producer PR base differs');
      const prefix='/repos/'+expected.repo+'/';
      const get=path=>{
        assert.ok(path.startsWith(prefix),'foreign workflow producer repository');
        return read(path.slice(prefix.length));
      };
      const change=await inspectQualityWorkflowPr(pr,get);
      if (!change) return null;
      if (await automaticWorkflowReceipt(expected,pr,read)) return {change};
      assert.equal(pr.base.sha,expected.base,'historic producer review requires the exact current base');
      assert.equal(pr.base.sha,policySha,'historic producer review requires the protected policy base');
      const historic=await reviewQualityWorkflowPr(pr,get);
      return {change,historic};
    })();
    const proof=await evidence;
    if (!proof) return false;
    const {change,historic}=proof;
    if (!historic) return (source===change.base && actual==='100644 '+change.previousWorkflow) ||
      (source===change.source && actual==='100644 '+change.workflow);
    return historic.admission.base===policySha && historic.admission.source===head &&
      approved==='100644 '+historic.admission.previousWorkflow && actual==='100644 '+historic.admission.workflow;
  };
}

async function main([command, file, ...rest]) {
  assert.ok(['verify-matrix','readback'].includes(command) && file && !rest.length,
    'usage: quality-atomic-receipts.mjs verify-matrix|readback REPORT.json');
  const report = JSON.parse(fs.readFileSync(file,'utf8'));
  const e = process.env;
  let expected, workflowSha;
  if (command === 'verify-matrix') {
    expected = {repo:e.GITHUB_REPOSITORY,event:e.GITHUB_EVENT_NAME,runId:e.GITHUB_RUN_ID,
      attempt:e.GITHUB_RUN_ATTEMPT,head:e.QUALITY_HEAD,base:e.QUALITY_BASE,
      policySha:e.QUALITY_POLICY_SHA,reportDigest:e.QUALITY_PLAN_DIGEST};
    workflowSha = e.GITHUB_WORKFLOW_SHA;
  } else {
    // A local report is only a lookup hint. Verify its digest against every
    // GitHub job name in the attempt, including the authenticated scope below.
    expected = Object.fromEntries(['repo','event','runId','attempt','head','base','policySha','reportDigest']
      .map(key => [key,report[key]]));
    workflowSha = expected.head;
  }
  assert.match(expected.runId,gitHubId);
  assert.match(expected.attempt,gitHubId);
  assert.match(expected.repo,/^[a-zA-Z0-9-]+\/(?!\.{1,2}$)[a-zA-Z0-9_.-]+$/);
  const attempt = 'actions/runs/' + expected.runId + '/attempts/' + expected.attempt;
  const read = () => api(expected.repo,attempt);
  const run = command === 'verify-matrix' ? await readLiveAttempt(expected,read) : read();
  const readJobs = async () => (await readQualityJobInventory(
    resource => api(expected.repo,resource), attempt+'/jobs?per_page=100')).jobs;
  const readResource=resource=>api(expected.repo,resource);
  if (command === 'readback') {
    // PR workflows use a synthetic merge tree. With identical workflow blobs
    // on both authenticated sides GitHub cannot introduce other YAML. A
    // producer migration needs an independent preflight for that exact pair.
    await authenticatePolicy(expected,workflowSources(run),api,readWorkflowForRun(expected,run,readResource));
    const artifacts = api(expected.repo,'actions/runs/'+expected.runId+'/artifacts?per_page=100');
    const jobs = await readJobs();
    console.log(JSON.stringify(verifyCompletedAttempt({report,expected,run,jobs,artifacts})));
  } else {
    await authenticatePolicy(expected,workflowSha,api,({actual})=>{
      const pr=JSON.parse(fs.readFileSync(e.GITHUB_EVENT_PATH,'utf8')).pull_request;
      return authenticateLiveWorkflowChange({expected,run,pr,workflowSha,actual},readResource);
    });
    const receipt = await verifyLiveMatrix({report,expected,run}, readJobs);
    console.log(`Authenticated ${receipt.executedCount} of ${receipt.selectedCount} planned Gate jobs for ${report.head} (${receipt.decision})`);
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { await main(process.argv.slice(2)); }
  catch (error) { console.error('Quality Gate receipts: ' + error.message); process.exitCode = 2; }
}
