// The protected verifier independently recomputes the candidate and baseline
// plans. Container output is evidence to validate and never an execution plan.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { isDeepStrictEqual } from 'node:util';
import { digest, repositoryGit } from '../../gates/lib/impact.mjs';
import { planFromRevisions } from './quality-plan.mjs';
import { qualityJobOutputs } from './quality-plan-outputs.mjs';
import { completedStep,only,successfulJob } from '../evidence/quality-attempt.mjs';

export function verifyPlannerExercise(observed, reference, outputs, baseline) {
  const expectedOutputs = qualityJobOutputs(observed);
  for (const [field,value] of Object.entries(expectedOutputs)) {
    assert.ok(outputs[field] === String(value), 'invalid planner output '+field);
  }
  assert.ok(isDeepStrictEqual(semanticPlan(observed),semanticPlan(reference)),
    'planner report differs from trusted reference');
  assert.equal(Object.keys(outputs).length,Object.keys(expectedOutputs).length,'unexpected planner outputs');
  const selected = new Set(reference.selectedIds);
  for (const id of baseline.selectedIds) {
    assert.ok(selected.has(id),'missing required baseline Gate '+id);
  }
  const capabilities = new Map(reference.groups.flatMap(group => group.ids.map(id => [id,group.requires])));
  for (const group of baseline.groups) {
    for (const id of group.ids) {
      for (const capability of group.requires) {
        assert.ok(capabilities.get(id)?.includes(capability),'lost '+capability+' capability for '+id);
      }
    }
  }
  const requiredInline = new Map(reference.inline.filter(item => item.decision==='required')
    .map(item => [item.id,item]));
  for (const item of baseline.inline.filter(entry => entry.decision==='required')) {
    assert.deepEqual(requiredInline.get(item.id),item,'changed baseline inline obligation '+item.id);
  }
  return {selected:selected.size,planDigest:observed.reportDigest,
    referencePlanDigest:reference.reportDigest,baselinePlanDigest:baseline.reportDigest};
}

// Catalog implementation versions can include different implicit inputs in
// their catalog digest. Preserve the emitted seals while comparing all of the
// underlying selection, applicability and execution decisions.
function semanticPlan({reportDigest,baseline,candidate,...report}) {
  const normalize = ({planDigest,...payload}) => {
    const {catalogDigest,...plan} = payload;
    assert.ok(/^[a-f0-9]{64}$/.test(catalogDigest),'invalid catalog digest');
    assert.ok(planDigest===digest(payload),'invalid nested plan digest');
    return plan;
  };
  return {...report,baseline:normalize(baseline),candidate:normalize(candidate)};
}

function readOutputs(contents) {
  const output = Object.create(null);
  for (const line of contents.trimEnd().split('\n')) {
    const index = line.indexOf('=');
    const name = line.slice(0,index);
    assert.ok(index>0 && /^[a-z_]+$/.test(name) && !Object.hasOwn(output,name),'malformed planner outputs');
    output[name] = line.slice(index+1);
  }
  return output;
}

const qualificationWorkflow = '.github/workflows/ci-quality-policy-preflight.yml';
const jobPrefix = 'Qualify Gate ';
const gateName = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
const supportedWorkloadRunners = new Set(['ubuntu-24.04', 'macos-latest']);

export function verifyQualificationJobs(record, run, jobs) {
  const {qualificationDigest,...payload} = record;
  assert.equal(qualificationDigest,digest(payload),'unsealed planner qualification');
  assert.equal(payload.schemaVersion,1);
  assert.equal(payload.kind,'quality-planner-qualification');
  assert.equal(payload.workloadRequested,true,'no hosted Gate operation was requested');
  assert.equal(payload.repository,'BestNathan/nession');
  assert.equal(run.repository?.full_name,payload.repository);
  assert.equal(run.head_repository?.full_name,payload.repository);
  assert.equal(run.path,qualificationWorkflow);
  assert.equal(run.head_branch,'main');
  assert.equal(run.event,'workflow_dispatch');
  assert.equal(run.status,'completed');
  assert.equal(run.conclusion,'success');
  assert.equal(run.head_sha,payload.control,'foreign control revision');
  assert.equal(String(run.id),payload.runId);
  assert.equal(String(run.run_attempt),payload.attempt);

  const inspect = only(jobs.filter(job=>job.name==='inspect'),'qualification inspection job');
  successfulJob(inspect,run);
  completedStep(inspect,'Authenticate observed planner outputs');
  completedStep(inspect,'Preserve authenticated planner exercise');

  return verifyQualificationWorkloads(record, run, jobs, jobPrefix);
}

// The dispatch and automatic workflows share the sealed matrix and workload
// contract. Their callers authenticate the distinct workflow and control SHA.
export function verifyQualificationWorkloads(record, run, jobs, prefix) {
  const {qualificationDigest, control, source} = record;
  const matrix = record.matrix.include;
  const selected = matrix.flatMap(entry=>entry.ids).sort();
  assert.equal(selected.length,record.selected);
  assert.equal(new Set(selected).size,selected.length,'duplicate planned Gate');
  assert.deepEqual(selected,[...record.selectedIds].sort(),'execution matrix differs from selected Gates');
  const expected = new Map();
  for (const entry of matrix) {
    assert.match(entry.id,gateName);
    assert.ok(['gate','group'].includes(entry.kind),'unknown qualification job kind');
    assert.ok(entry.ids.length && entry.ids.every(id=>gateName.test(id)));
    assert.ok(supportedWorkloadRunners.has(entry.runsOn),'unsupported isolated workload runner');
    if (entry.kind==='gate') assert.deepEqual(entry.ids,[entry.id]);
    const name = prefix+(entry.kind==='group'?'group ':'')+entry.id+' ['+qualificationDigest+']';
    assert.ok(!expected.has(name),'duplicate expected job');
    expected.set(name,entry);
  }
  const observed = jobs.filter(job=>job.name.startsWith(prefix));
  assert.deepEqual(observed.map(job=>job.name).sort(),[...expected.keys()].sort(),'qualification Gate jobs differ from plan');
  assert.equal(new Set(jobs.map(job=>job.id)).size,jobs.length,'duplicate qualification job ID');
  for (const job of observed) {
    successfulJob(job,run);
    assert.ok(job.labels?.includes(expected.get(job.name).runsOn),'wrong qualification runner');
    completedStep(job,'Verify source and protected runner');
    completedStep(job,'Execute planned Gates');
  }
  const inlineRequired = record.inline.filter(item=>item.decision==='required').map(item=>item.id);
  return {run:run.id,attempt:run.run_attempt,control,source,
    qualificationDigest,executedIds:selected,jobs:observed.map(job=>job.id).sort((a,b)=>a-b),inlineRequired};
}

function qualify(argv) {
  const contractOnly = argv[0] === '--contract-only';
  const [root, preflightPath, third, fourth] = contractOnly ? argv.slice(1) : argv;
  const observationPath = contractOnly ? null : third;
  const outputPath = contractOnly ? third : fourth;
  const env = process.env;
  const report = JSON.parse(fs.readFileSync(preflightPath,'utf8'));
  assert.deepEqual(report.blockers,[],'policy preflight has blockers');
  assert.equal(report.candidate.revision,env.CANDIDATE,'candidate preflight mismatch');
  const inputs = {policyRoot:root,sourceRoot:root,base:env.EXERCISE_BASE,head:env.EXERCISE_SOURCE,
    repo:env.GITHUB_REPOSITORY,event:'pull_request',runId:env.GITHUB_RUN_ID,attempt:env.GITHUB_RUN_ATTEMPT};
  const sha = /^[a-f0-9]{40}$/;
  for (const revision of [inputs.base,inputs.head]) assert.match(revision,sha);
  repositoryGit(root,['merge-base','--is-ancestor',inputs.base,inputs.head]);
  const baseline = planFromRevisions({...inputs,policySha:report.baseline.revision});
  // The protected baseline override belongs to a registry activation exercise
  // only; the candidate planner receives the same revision as an explicit
  // environment input. An ordinary exercise compares the candidate against
  // itself, exactly like the protected control it authenticates.
  const registry=report.registryCommit!==undefined;
  const reference = planFromRevisions({...inputs,policySha:report.candidate.revision,
    ...(registry && {baselinePolicy:report.baseline.revision})});
  let integrity;
  if (contractOnly) {
    const expectedOutputs = Object.fromEntries(
      Object.entries(qualityJobOutputs(reference)).map(([k, v]) => [k, String(v)]));
    integrity = verifyPlannerExercise(reference, reference, expectedOutputs, baseline);
  } else {
    const observation = JSON.parse(fs.readFileSync(observationPath,'utf8'));
    assert.equal(typeof observation.outputs,'string','missing candidate outputs');
    integrity = verifyPlannerExercise(observation.plan,reference,readOutputs(observation.outputs),baseline);
  }
  const record = {schemaVersion:1,kind:'quality-planner-qualification',repository:inputs.repo,
    runId:inputs.runId,attempt:inputs.attempt,control:env.GITHUB_SHA,active:report.baseline.revision,
    candidate:report.candidate.revision,manifest:report.candidate.manifestDigest,base:inputs.base,
    source:inputs.head,registryCommit:report.registryCommit ?? null,...integrity,
    workloadRequested:!contractOnly && env.EXECUTE_GATES==='true',selectedIds:reference.selectedIds,matrix:reference.matrix,
    inline:reference.inline};
  if (record.workloadRequested) {
    assert.ok(reference.matrix.include.every(entry=>supportedWorkloadRunners.has(entry.runsOn)),
      'unsupported isolated workload runner');
  }
  const qualificationDigest = digest(record);
  fs.writeFileSync(outputPath,JSON.stringify({...record,qualificationDigest})+'\n');
  if (env.GITHUB_OUTPUT && record.workloadRequested) {
    fs.appendFileSync(env.GITHUB_OUTPUT,'matrix='+JSON.stringify(record.matrix)+'\n'+
      'has_gates='+String(record.selected>0)+'\ndigest='+qualificationDigest+'\n');
  }
  console.log('Authenticated candidate planner contract for '+integrity.selected+' planned Gates');
}

if (process.argv[1] && path.resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  try {
    qualify(process.argv.slice(2));
  } catch (error) {
    const diagnostic = String(error.message).replace(/[\x00-\x1f\x7f]/g,' ').slice(0,500);
    console.error('Quality planner qualification: '+diagnostic);
    process.exitCode = 1;
  }
}
