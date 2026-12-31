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
import {authenticatePolicy,completedStep,duration,executedSteps,only,successfulJob,workflowSources} from '../evidence/quality-attempt.mjs';
import {qualityArtifactNames,resolveAttemptArtifact,verifyJobArtifact} from './quality-impact-receipts.mjs';
import {workflow} from './quality-impact.mjs';
import {automaticWorkflowReceipt} from '../evidence/quality-preflight.mjs';
// The owner review reader consumes these receipt exports. Load the dependency
// before the CLI starts awaiting validation to avoid a re-entrant module load.
import {inspectQualityRunnerProducerPr,inspectQualityWorkflowProducerPr,reviewQualityWorkflowPr,runnerProducer} from './quality-workflow-admission.mjs';

const sha = /^[a-f0-9]{40}$/;
const gitHubId = /^[1-9]\d*$/;
const gateId = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
const unifiedMarker = 'Assert single live Quality pipeline';

// The cutover moves each retired inline executor to the canonical Gate that
// owns the same invariant. A required obligation is either satisfied by those
// Gate receipts, by a genuine workflow action (aggregate/artifact), or is
// explicitly retired. A producer decision explains obligations that are still
// emitted by the pre-cutover planner only because its implementation changed;
// those no longer describe a check applicability.
const unifiedInlineOwners = Object.freeze({
  actionlint: {gates: ['workflow-actionlint'], producer: 'actionlint'},
  'controller-negative-contracts': {gates: ['controller-dispatch-selftest', 'dispatch-intent-selftest',
    'worker-preflight-selftest', 'controller-request-selftest', 'controller-bug-dispatch-selftest'], producer: 'controller'},
  'ws-runtime-baseline': {gates: ['ws-runtime-baseline'], producer: 'ws_baseline', artifact: true},
  'native-runtime': {retired: true},
  'analytics-grammars': {gates: ['repository-analytics-grammar'], producer: 'analytics'},
  'analytics-verification': {gates: ['repository-analytics-verification'], producer: 'analytics', artifact: true},
  'web-aggregate': {job: true},
  'main-web-dist': {job: true, artifact: true},
});
// Successful execution of any of these steps outside the planned Gate matrix
// means a retired standalone executor was reintroduced.
const retiredInlineSteps = new Set([
  'Verify canonical repository instruction graph', 'Validate workflow taxonomy and references',
  'Verify Rust and Acceptance Gates', 'Verify repository tooling Gates',
  'Verify Web and design Gates', 'Verify negative fixtures and Acceptance harness contracts',
  'Verify Web artifact integrity and negative fixtures',
  'Validate changed Actions YAML and expressions with pinned actionlint',
  'Validate trusted Controller and Store negative contracts',
  'Capture the WS runtime baseline for this exact head',
  'Verify locked native repository analytics grammars',
  'Compare real repository revision with independent LOC tools',
  'Record target OS and architecture', 'Ensure tmux',
  'Native macOS process-discovery regression (release)',
  'Native macOS process-discovery first-attempt repeat (30x)',
  'Build release native binaries', 'Native release-mode runtime fixture',
]);

function hasUnifiedMarker(scope) {
  return (scope.steps ?? []).some(step => step.name === unifiedMarker);
}

function assertNoRetiredNativeJob(jobs) {
  assert.ok(!jobs.some(job => job.name === 'native-macos-check'), 'retired native executor present');
}

function verifyUnifiedRetirement({jobs, executedIds}) {
  const executed = new Set(executedIds);
  for (const job of jobs) {
    if (job.name.startsWith('Gate ')) continue;
    for (const step of job.steps ?? []) {
      if (step.conclusion !== 'success') continue;
      // #5315 keeps its analytics grammar observation in the tooling
      // compatibility projection. It is admitted only beside the canonical
      // Gate receipt that owns the grammar verdict, never as a standalone
      // executor reintroduced without planned Gate execution.
      const trustedMainAnalyticsObservation =
        job.name === 'tooling-check' &&
        step.name === 'Verify locked native repository analytics grammars' &&
        executed.has('repository-analytics-grammar');
      assert.ok(trustedMainAnalyticsObservation || !retiredInlineSteps.has(step.name),
        'retired inline executor executed: ' + step.name);
    }
  }
}

function verifyUnifiedInline({report, run, jobs, receipt, required, verifyArtifact}) {
  const decisions = new Map((report.producerDecisions ?? []).map(decision => [decision.id, decision]));
  const executed = new Set(receipt.executedIds);
  const obligations = [];
  for (const obligation of report.inline) {
    const owner = unifiedInlineOwners[obligation.id];
    assert.ok(owner, 'unmapped inline obligation ' + obligation.id);
    if (obligation.decision !== 'required') {
      assert.equal(obligation.decision, 'not_applicable');
      if (!owner.job) continue;
      const job = only(jobs.filter(item => item.name === obligation.job), obligation.job);
      if (job.conclusion === 'skipped') continue;
      successfulJob(job, run);
      for (const name of obligation.steps) {
        assert.equal(only(job.steps.filter(step => step.name === name), name).conclusion, 'skipped',
          'unexpected execution of ' + obligation.id);
      }
      continue;
    }
    if (owner.retired) {
      obligations.push({id: obligation.id, job: null, steps: []});
      continue;
    }
    if (owner.gates) {
      const executedOwners = owner.gates.filter(id => executed.has(id));
      if (executedOwners.length !== owner.gates.length) {
        // The pre-cutover planner still emits an obligation when only a
        // producer implementation file changed. Its live execution was the
        // retired inline path, so no Gate execution is owed. Any real input
        // match keeps the obligation fail-closed, and a partial Gate set is
        // never accepted as retirement.
        assert.equal(executedOwners.length, 0,
          'partially executed inline obligation ' + obligation.id);
        const decision = decisions.get(owner.producer);
        assert.equal(decision?.reason, 'implicit-input-match',
          'required inline obligation ' + obligation.id + ' has no authenticated Gate execution');
        obligations.push({id: obligation.id, job: null, steps: []});
        continue;
      }
      const records = receipt.jobs.filter(job =>
        owner.gates.some(id => job.gates.some(gate => gate.id === id)));
      assert.ok(records.length, 'missing Gate job for ' + obligation.id);
      if (owner.artifact) {
        const record = only(records, 'Gate job for ' + obligation.id);
        const job = only(jobs.filter(item => item.id === record.id), 'authenticated Gate job ' + record.id);
        const name = qualityArtifactNames(report)[obligation.id];
        assert.ok(name, 'missing artifact contract for ' + obligation.id);
        verifyArtifact(name, job);
        obligations.push({id: obligation.id, job: job.id, steps: obligation.steps});
      } else {
        obligations.push({id: obligation.id, job: records.length === 1 ? records[0].id : null,
          steps: obligation.steps});
      }
      continue;
    }
    const job = only(jobs.filter(item => item.name === obligation.job), obligation.job);
    successfulJob(job, run);
    for (const step of obligation.steps) completedStep(job, step);
    const name = qualityArtifactNames(report)[obligation.id];
    if (name) verifyArtifact(name, job);
    obligations.push({id: obligation.id, job: job.id, steps: obligation.steps});
  }
  return obligations;
}

export function verifyReusedScope({scope, run, planAttempt, policySha, reportDigest, priorScope}) {
  if (String(planAttempt) === String(run.run_attempt)) return;
  assert.match(String(planAttempt), gitHubId, 'invalid Quality plan attempt');
  const priorNum = Number(planAttempt);
  assert.ok(priorNum >= 1 && priorNum < run.run_attempt,
    'reused Quality plan attempt must precede the current run attempt');
  assert.ok(priorScope && typeof priorScope === 'object',
    'missing authenticated prior-attempt scope job for reused plan');
  assert.equal(priorScope.name, 'scope', 'foreign prior-attempt scope job');
  assert.equal(priorScope.run_id, run.id, 'foreign prior-attempt scope run');
  assert.equal(priorScope.run_attempt, priorNum, 'prior-attempt scope run_attempt mismatch');
  assert.equal(priorScope.head_sha, run.head_sha, 'foreign prior-attempt scope head');
  assert.equal(priorScope.status, 'completed', 'unfinished prior-attempt scope job');
  assert.equal(priorScope.conclusion, 'success', 'unsuccessful prior-attempt scope job');
  assert.ok(Array.isArray(priorScope.steps), 'missing steps for prior-attempt scope job');
  assert.equal(priorScope.started_at, scope.started_at,
    'cloned scope started_at does not match prior-attempt scope');
  assert.equal(priorScope.completed_at, scope.completed_at,
    'cloned scope completed_at does not match prior-attempt scope');
  completedStep(priorScope, 'Bind protected Quality policy [' + policySha + ']');
  completedStep(priorScope, 'Plan exact-source Quality Gates and producers');
  completedStep(priorScope, 'Preserve exact-source Quality plan [' + reportDigest + ']');
}

function verifyPlanIdentity({report, expected, run, jobs, priorScope}) {
  assert.equal(report.schemaVersion, 1);
  assert.equal(report.enforcement, 'atomic');
  const {reportDigest, ...payload} = report;
  assert.match(reportDigest, /^[a-f0-9]{64}$/);
  assert.equal(reportDigest, digest(payload), 'corrupt plan');
  const planAttempt = expected.planAttempt ?? expected.attempt;
  assert.ok(typeof planAttempt === 'string' && gitHubId.test(planAttempt), 'missing trusted planAttempt');
  for (const key of ['repo','event','runId','head','base','policySha','reportDigest']) {
    assert.ok(typeof expected[key] === 'string' && expected[key].length > 0, 'missing trusted ' + key);
    assert.equal(report[key], expected[key], 'plan does not match trusted ' + key);
  }
  assert.ok(typeof expected.attempt === 'string' && gitHubId.test(expected.attempt), 'missing trusted attempt');
  assert.equal(report.attempt, planAttempt, 'plan does not match trusted attempt');
  assert.ok(Number(planAttempt) <= Number(expected.attempt), 'plan attempt exceeds current attempt');
  assert.ok(['pull_request', 'push'].includes(report.event));
  for (const key of ['head','base','policySha']) assert.match(report[key], sha);
  assert.match(report.runId, gitHubId);
  assert.match(report.attempt, gitHubId);
  assert.equal(run.repository?.full_name, report.repo, 'foreign repository');
  assert.equal(run.path, workflow, 'foreign workflow');
  assert.equal(run.event, report.event);
  assert.equal(run.head_sha, report.head);
  assert.equal(String(run.id), report.runId);
  assert.equal(String(run.run_attempt), expected.attempt);
  const scope = only(jobs.filter(j => j.name === 'scope'), 'scope job');
  successfulJob(scope, run);
  completedStep(scope, 'Plan exact-source Quality Gates and producers');
  completedStep(scope, 'Preserve exact-source Quality plan ['+reportDigest+']');
  verifyReusedScope({scope, run, planAttempt, policySha: expected.policySha, reportDigest, priorScope});
  return scope;
}

export function verifyMatrix({report, expected, run, jobs, priorScope}) {
  const scope = verifyPlanIdentity({report,expected,run,jobs,priorScope});
  if (hasUnifiedMarker(scope)) {
    completedStep(scope, unifiedMarker);
    assertNoRetiredNativeJob(jobs);
  }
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
  if (hasUnifiedMarker(scope)) verifyUnifiedRetirement({jobs,executedIds});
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
  for (const obligation of required) {
    assert.equal(obligation.decision,'required');
    const actual = only(report.inline.filter(item=>item.id===obligation.id),'inline obligation '+obligation.id);
    assert.deepEqual(actual,obligation,'ordinary inline evidence does not match '+obligation.id);
  }
  if (hasUnifiedMarker(scope)) {
    const receipt = verifyMatrix({report,expected,run,jobs});
    const obligations = verifyUnifiedInline({report,run,jobs,receipt,required,verifyArtifact});
    return {run:run.id,attempt:run.run_attempt,source:expected.head,base:expected.base,
      policy:expected.policySha,planDigest:expected.reportDigest,obligations,artifacts:proof};
  }
  const obligations = required.map(obligation => {
    const job = only(jobs.filter(item=>item.name===obligation.job),obligation.job);
    verifyRequiredInline(obligation,job,run,verifyArtifact,artifactNames);
    return {id:obligation.id,job:job.id,steps:obligation.steps};
  });
  return {run:run.id,attempt:run.run_attempt,source:expected.head,base:expected.base,
    policy:expected.policySha,planDigest:expected.reportDigest,obligations,artifacts:proof};
}

// Offline SC/readback also verifies the final aggregate and downstream inline
// producers. Their jobs cannot yet have completed when the in-run matrix guard runs.
export function verifyCompletedAttempt({report, expected, run, jobs, artifacts, priorScope}) {
  assert.equal(run.status,'completed','Quality attempt has not completed');
  const receipt = verifyMatrix({report,expected,run,jobs,priorScope});
  const jobFor = name => only(jobs.filter(job => job.name === name), name);
  const verifier = jobFor('atomic-receipts');
  successfulJob(verifier,run);
  completedStep(verifier,'Authenticate planned Gate jobs');
  const proof = [];
  const verifyArtifact = (name,job) => {
    const item = name === 'nession-web-dist-' + report.attempt && String(run.run_attempt) !== report.attempt
      ? resolveAttemptArtifact(artifacts, 'nession-web-dist-', job, run, report.head).artifact
      : verifyJobArtifact(artifacts,name,job,run,report);
    proof.push({id:item.id,name:item.name,digest:item.digest,jobId:job.id});
  };
  verifyArtifact('quality-impact-'+report.runId+'-'+report.attempt,jobFor('scope'));
  const unified = hasUnifiedMarker(jobFor('scope'));
  if (unified) {
    completedStep(jobFor('scope'), unifiedMarker);
  }
  const names = qualityArtifactNames(report);
  if (unified) {
    verifyUnifiedInline({report,run,jobs,receipt,required:report.inline.filter(item => item.decision === 'required'),verifyArtifact});
  } else {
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
export async function authenticateLiveWorkflowChange({expected,run,pr,workflowSha,approved,actual,file=workflow},read) {
  if (expected.event!=='pull_request' || pr?.base?.ref!=='main') return false;
  if (file!==workflow && file!==runnerProducer) return false;
  const matching=only(run.pull_requests.filter(item=>item.head?.sha===expected.head),'workflow producer PR identity');
  assert.equal(pr.number,matching.number,'workflow producer PR number differs');
  assert.equal(pr.head.sha,expected.head,'workflow producer PR head differs');
  assert.equal(pr.base.sha,matching.base.sha,'workflow producer PR base differs');
  const prefix='/repos/'+expected.repo+'/';
  const get=path=>{
    assert.ok(path.startsWith(prefix),'foreign workflow producer repository');
    return read(path.slice(prefix.length));
  };
  if (file===runnerProducer) {
    const change=await inspectQualityRunnerProducerPr(pr,get);
    if (!change || actual!=='100755 '+change.runner) return false;
    if (approved!==undefined && approved!=='100755 '+change.previousRunner) return false;
    assert.equal(change.exerciseBase,expected.base,'wrong Quality plan merge base');
    return true;
  }
  const change=await inspectQualityWorkflowProducerPr(pr,get);
  if (!change || actual!=='100644 '+change.workflow) return false;
  const commit=await read('git/commits/'+workflowSha);
  assert.equal(commit.sha,workflowSha,'foreign synthetic workflow commit');
  assert.deepEqual(commit.parents.map(parent=>parent.sha),[change.base,change.source],
    'synthetic workflow is not from the exact PR pair');
  assert.equal(change.exerciseBase,expected.base,'wrong Quality plan merge base');
  return true;
}

function readWorkflowForRun(expected,run,read) {
  let prPromise;
  const evidence=new Map();
  return async ({file=workflow,head,policySha,approved,actual,source}) => {
    if (expected.event!=='pull_request' || (file!==workflow && file!==runnerProducer)) return false;
    if (!evidence.has(file)) {
      evidence.set(file,(async()=>{
        prPromise ??= (async()=>{
          const matching=only(run.pull_requests.filter(pr=>pr.head?.sha===head),'workflow producer PR identity');
          const pr=await read('pulls/'+matching.number);
          assert.equal(pr.number,matching.number,'workflow producer PR number differs');
          assert.equal(pr.head.sha,head,'workflow producer PR head differs');
          assert.equal(pr.base.sha,matching.base.sha,'workflow producer PR base differs');
          return pr;
        })();
        const pr=await prPromise;
        const prefix='/repos/'+expected.repo+'/';
        const get=path=>{
          assert.ok(path.startsWith(prefix),'foreign workflow producer repository');
          return read(path.slice(prefix.length));
        };
        if (file===runnerProducer) {
          const change=await inspectQualityRunnerProducerPr(pr,get);
          if (!change) return null;
          if (!await automaticWorkflowReceipt({...expected,base:change.exerciseBase,requireRunnerContract:true},pr,read)) {
            return null;
          }
          return {change};
        }
        const change=await inspectQualityWorkflowProducerPr(pr,get);
        if (!change) return null;
        if (await automaticWorkflowReceipt(expected,pr,read)) return {change};
        assert.equal(pr.base.sha,expected.base,'historic producer review requires the exact current base');
        assert.equal(pr.base.sha,policySha,'historic producer review requires the protected policy base');
        const historic=await reviewQualityWorkflowPr(pr,get);
        return {change,historic};
      })());
    }
    const proof=await evidence.get(file);
    if (!proof) return false;
    const {change,historic}=proof;
    if (file===runnerProducer) {
      return approved==='100755 '+change.previousRunner &&
        source===change.source && actual==='100755 '+change.runner;
    }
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
      attempt:e.GITHUB_RUN_ATTEMPT,planAttempt:e.QUALITY_PLAN_ATTEMPT || e.GITHUB_RUN_ATTEMPT,
      head:e.QUALITY_HEAD,base:e.QUALITY_BASE,
      policySha:e.QUALITY_POLICY_SHA,reportDigest:e.QUALITY_PLAN_DIGEST};
    workflowSha = e.GITHUB_WORKFLOW_SHA;
  } else {
    // A local report is only a lookup hint. Verify its digest against every
    // GitHub job name in the attempt, including the authenticated scope below.
    expected = Object.fromEntries(['repo','event','runId','attempt','head','base','policySha','reportDigest']
      .map(key => [key,report[key]]));
    expected.planAttempt = report.attempt;
    workflowSha = expected.head;
  }
  assert.match(expected.runId,gitHubId);
  assert.match(expected.attempt,gitHubId);
  assert.match(expected.planAttempt,gitHubId);
  assert.match(expected.repo,/^[a-zA-Z0-9-]+\/(?!\.{1,2}$)[a-zA-Z0-9_.-]+$/);
  const attempt = 'actions/runs/' + expected.runId + '/attempts/' + expected.attempt;
  const read = () => api(expected.repo,attempt);
  const run = command === 'verify-matrix' ? await readLiveAttempt(expected,read) : read();
  const readJobs = async () => (await readQualityJobInventory(
    resource => api(expected.repo,resource), attempt+'/jobs?per_page=100')).jobs;
  const readPriorScope = async () => {
    if (expected.planAttempt === expected.attempt) return undefined;
    const priorJobs = (await readQualityJobInventory(
      resource => api(expected.repo,resource),
      'actions/runs/' + expected.runId + '/attempts/' + expected.planAttempt + '/jobs?per_page=100')).jobs;
    return only(priorJobs.filter(job => job.name === 'scope'), 'prior-attempt scope job');
  };
  const readResource=resource=>api(expected.repo,resource);
  if (command === 'readback') {
    // PR workflows use a synthetic merge tree. With identical workflow blobs
    // on both authenticated sides GitHub cannot introduce other YAML. A
    // producer migration needs an independent preflight for that exact pair.
    await authenticatePolicy(expected,workflowSources(run),api,readWorkflowForRun(expected,run,readResource));
    const artifacts = api(expected.repo,'actions/runs/'+expected.runId+'/artifacts?per_page=100');
    const [jobs, priorScope] = await Promise.all([readJobs(), readPriorScope()]);
    console.log(JSON.stringify(verifyCompletedAttempt({report,expected,run,jobs,artifacts,priorScope})));
  } else {
    await authenticatePolicy(expected,workflowSha,api,({file,approved,actual})=>{
      const pr=JSON.parse(fs.readFileSync(e.GITHUB_EVENT_PATH,'utf8')).pull_request;
      return authenticateLiveWorkflowChange({expected,run,pr,workflowSha,approved,actual,file},readResource);
    });
    const priorScope = await readPriorScope();
    const receipt = await verifyLiveMatrix({report,expected,run,priorScope}, readJobs);
    console.log(`Authenticated ${receipt.executedCount} of ${receipt.selectedCount} planned Gate jobs for ${report.head} (${receipt.decision})`);
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { await main(process.argv.slice(2)); }
  catch (error) { console.error('Quality Gate receipts: ' + error.message); process.exitCode = 2; }
}
