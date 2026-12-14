#!/usr/bin/env node
// Owner: #3072. Authenticate the original native Staging release before
// a workflow_run-triggered read-only deployment observer may use cluster
// secrets. The attestation/Store/SC writers remain separate trusted owners.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { pathToFileURL } from 'node:url';
import { readProvenanceArchive } from './ci/snapshot-provenance.mjs';

const REPO = 'BestNathan/nession';
const DEPLOY_NAME = 'Deploy / Staging GHCR';
const DEPLOY_PATH = '.github/workflows/deploy-staging-ghcr.yml';
const BUILD_NAME = 'Release / Staging Artifacts';
const BUILD_PATH = '.github/workflows/release-staging.yml';
const BUILD_ARTIFACT = 'nession-build-provenance';
const IDENTITY_NAME = 'Deploy / Identity (staging)';
const IDENTITY_PATH = '.github/workflows/deploy-identity.yml';
const DISPATCH_KIND = 'nession_first_party_dispatch_source';
const DISPATCH_NAME = 'E2E / Staging Lanes';
const DISPATCH_PATH = '.github/workflows/e2e-staging-lanes.yml';
const DISPATCH_JOB = 'admit';
const DISPATCH_STEPS = Object.freeze([
  'Refresh stale lane attestations',
  'Revalidate Staging after trusted identity verifier changes',
]);
const DISPATCH_EVENTS = Object.freeze(['push', 'schedule', 'workflow_dispatch']);
const BOT_ID = 41898282;
const BOT_LOGIN = 'github-actions[bot]';
const SHA = /^[a-f0-9]{40}$/;
const ARTIFACT_DIGEST = /^sha256:[a-f0-9]{64}$/;
const POSITIVE_INPUT = /^[1-9][0-9]{0,15}$/;

// The retained staging-01 baseline predates the GHCR-only producer (#5027).
// Its original three-role archive is usable only for manual staging-01
// observation while the exact artifact remains available.
const STAGING_01_BASELINE = Object.freeze({
  source: 'ea22b0385a4cc41786dc5d884959eee48e9b5b00',
  run: 40482386063,
  attempt: 1,
  workflow: 382167538,
  artifact: 12724515186,
  digest: 'sha256:dc051f28cdd5178c2ddb22bc8320149484bcd06a73c6105dd58be998d12e176f',
});

function reject(reason) { throw Error('deployment-identity-trigger: ' + reason); }
function positive(n) { return Number.isSafeInteger(n) && n > 0; }

function matchesWorkflowDefinition(value, path) {
  const text = String(value ?? '');
  return text === path || text === path + '@refs/heads/main' ||
    text === REPO + '/' + path || text === REPO + '/' + path + '@refs/heads/main';
}

function positiveInput(value) {
  return typeof value === 'string' && POSITIVE_INPUT.test(value) &&
    Number.isSafeInteger(Number(value));
}

export function verifyReleaseSource(event, nativeJobs, originalRun = null) {
  const run = event?.workflow_run;
  if (!run || event?.action !== 'completed' ||
      event.repository?.full_name !== REPO ||
      (run.name !== DEPLOY_NAME ||
       String(run.path ?? '').split('@')[0] !== DEPLOY_PATH) ||
      !['push', 'workflow_dispatch'].includes(run.event) ||
      run.head_branch !== 'staging' || !SHA.test(String(run.head_sha ?? '')) ||
      run.status !== 'completed' || run.conclusion !== 'success' ||
      run.repository?.full_name !== REPO ||
      run.head_repository?.full_name !== REPO ||
      !positive(run.id) || !positive(run.run_attempt) ||
      !positive(run.workflow_id)) reject('invalid native Staging release source identity');
  if (originalRun && (
      originalRun.id !== run.id ||
      originalRun.run_attempt !== run.run_attempt ||
      originalRun.head_sha !== run.head_sha ||
      originalRun.path !== run.path ||
      originalRun.event !== run.event ||
      originalRun.conclusion !== 'success' ||
      originalRun.repository?.full_name !== REPO ||
      originalRun.head_repository?.full_name !== REPO)) {
    reject('source event and native original Run disagree');
  }
  const jobs = Array.isArray(nativeJobs?.jobs) ? nativeJobs.jobs : null;
  if (!jobs || jobs.length === 0 || jobs.length >= 100 ||
      (nativeJobs.total_count != null && nativeJobs.total_count !== jobs.length)) {
    reject('missing, truncated or ambiguous original release jobs');
  }
  const required = [
    ['verify-source', /^Authenticate successful exact-SHA GHCR publishing run$/],
    ['deploy-staging-gitops', /^Verify exact-source GHCR digests and update Staging GitOps$/],
  ];
  for (const [name, step] of required) {
    const selected = jobs.filter(j => j.name === name &&
      j.run_id === run.id && (j.run_attempt == null || j.run_attempt === run.run_attempt));
    if (selected.length !== 1 || selected[0].status !== 'completed' ||
        selected[0].conclusion !== 'success') reject('missing successful original release job ' + name);
    const matched = (selected[0].steps ?? []).filter(s => step.test(String(s.name)) &&
      s.status === 'completed' && s.conclusion === 'success');
    if (matched.length !== 1) reject('missing successful release step in ' + name);
  }
  return Object.freeze({
    source_run_id: run.id,
    source_run_attempt: run.run_attempt,
    source_sha: run.head_sha,
    environment_id: 'staging',
  });
}

// #4798: the observed source SHA may be attested by a manually selected
// release run. Authenticate that source's workflow/jobs/artifact before its
// provenance bytes are allowed to authorize any image digest.
export function verifyProvenanceSource({ run, jobs, artifacts, expectedSha, environmentId, observationEvent }) {
  if (!SHA.test(String(expectedSha ?? ''))) reject('invalid expected build source SHA');
  if (!run || run.name !== BUILD_NAME ||
      String(run.path ?? '').split('@')[0] !== BUILD_PATH ||
      !['push', 'workflow_dispatch'].includes(run.event) ||
      run.head_branch !== 'staging' || run.head_sha !== expectedSha ||
      run.status !== 'completed' || run.conclusion !== 'success' ||
      run.repository?.full_name !== REPO ||
      run.head_repository?.full_name !== REPO ||
      !positive(run.id) || !positive(run.run_attempt) ||
      !positive(run.workflow_id)) {
    reject('invalid trusted staging build source run');
  }
  const inventory = Array.isArray(jobs?.jobs) ? jobs.jobs : null;
  if (!inventory || inventory.length === 0 || inventory.length >= 100 ||
      (jobs.total_count != null && jobs.total_count !== inventory.length)) {
    reject('missing, truncated or ambiguous build source jobs');
  }
  const selected = inventory.filter((job) => job?.run_id === run.id &&
    (job.run_attempt == null || job.run_attempt === run.run_attempt));
  const baseline = STAGING_01_BASELINE;
  const legacy = environmentId === 'staging-01' && observationEvent === 'workflow_dispatch' &&
    expectedSha === baseline.source && run.id === baseline.run && run.run_attempt === baseline.attempt &&
    run.workflow_id === baseline.workflow && run.event === 'push';
  const required = [
    ['merge', /^Create multi-arch hash manifests$/],
    ['provenance', legacy ? /^Emit per-registry build provenance$/ : /^Emit GHCR build provenance$/],
  ];
  if (legacy) required.push(['provenance', /^Run actions\/upload-artifact@v4$/]);
  for (const [name, step] of required) {
    const matches = selected.filter((job) => job.name === name);
    if (matches.length !== 1 || matches[0].status !== 'completed' ||
        matches[0].conclusion !== 'success') {
      reject('missing successful build source job ' + name);
    }
    const steps = (matches[0].steps ?? []).filter((entry) =>
      step.test(String(entry.name)) && entry.status === 'completed' &&
      entry.conclusion === 'success');
    if (steps.length !== 1) reject('missing successful build source step in ' + name);
  }
  const artifactInventory = Array.isArray(artifacts?.artifacts) ? artifacts.artifacts : null;
  if (!artifactInventory || artifactInventory.length >= 100 ||
      (artifacts.total_count != null && artifacts.total_count !== artifactInventory.length)) {
    reject('missing or unbounded build source artifacts');
  }
  const matches = artifactInventory.filter((entry) => entry?.name === BUILD_ARTIFACT &&
    entry?.expired !== true);
  if (matches.length !== 1) reject('missing or ambiguous trusted provenance artifact');
  const artifact = matches[0];
  if (!positive(artifact.id) || !ARTIFACT_DIGEST.test(String(artifact.digest ?? ''))) {
    reject('trusted provenance artifact has no immutable digest');
  }
  if (legacy && (artifact.id !== baseline.artifact || artifact.digest !== baseline.digest ||
      artifact.expired !== false)) {
    reject('historical staging-01 provenance does not match its pinned archive identity');
  }
  return Object.freeze({
    schema_version: 1,
    kind: 'nession_staging_build_source',
    repository: REPO,
    run_id: run.id,
    run_attempt: run.run_attempt,
    workflow_id: run.workflow_id,
    event: run.event,
    head_branch: 'staging',
    head_sha: expectedSha,
    path: BUILD_PATH,
    artifact_id: artifact.id,
    artifact_name: BUILD_ARTIFACT,
    artifact_digest: artifact.digest,
  });
}

export function validateFirstPartyDispatchSource(value, expected = {}) {
  const bad = (reason) => reject('first-party dispatch provenance ' + reason);
  if (!value || typeof value !== 'object' || Array.isArray(value)) bad('is missing');
  if (value.schema_version !== 1 || value.kind !== DISPATCH_KIND) bad('kind is invalid');
  if (value.repository !== REPO) bad('repository mismatch');
  if (!positive(value.caller_run_id) || !positive(value.caller_run_attempt) ||
      !positive(value.caller_workflow_id) || !SHA.test(String(value.caller_head_sha ?? ''))) {
    bad('caller run identity is invalid');
  }
  if (value.caller_run_attempt !== 1) bad('caller run is not the first attempt');
  if (!positive(value.source_run_id) || !positive(value.source_run_attempt) ||
      !positive(value.source_workflow_id) || !DISPATCH_EVENTS.includes(value.source_event) ||
      value.source_head_branch !== 'main' || !SHA.test(String(value.source_head_sha ?? ''))) {
    bad('source run identity is invalid');
  }
  if (value.source_workflow_name !== DISPATCH_NAME || value.source_workflow_path !== DISPATCH_PATH ||
      value.source_job !== DISPATCH_JOB) {
    bad('source workflow is not the canonical staging lane workflow');
  }
  if (!Array.isArray(value.source_dispatch_steps) || value.source_dispatch_steps.length === 0 ||
      value.source_dispatch_steps.some((step) => !DISPATCH_STEPS.includes(step)) ||
      new Set(value.source_dispatch_steps).size !== value.source_dispatch_steps.length) {
    bad('source dispatch steps are invalid');
  }
  for (const [key, field] of [
    ['callerRunId', 'caller_run_id'], ['callerRunAttempt', 'caller_run_attempt'],
    ['callerHeadSha', 'caller_head_sha'], ['sourceRunId', 'source_run_id'],
    ['sourceRunAttempt', 'source_run_attempt'],
  ]) {
    if (expected[key] !== undefined && value[field] !== expected[key]) {
      bad(field + ' disagrees');
    }
  }
  return Object.freeze({
    ...value,
    source_dispatch_steps: Object.freeze([...value.source_dispatch_steps]),
  });
}

// #5029 SC-04: authenticate a read-only shared-staging observation dispatch
// from the canonical E2E / Staging Lanes workflow on trusted main. The caller
// run, source run, source job and dispatch step are re-read from GitHub's API;
// callers cannot authorize an arbitrary manual or historical run identity.
export function verifyFirstPartyDispatch({
  callerRun, sourceRun, sourceJobs,
  expected: { callerRunId, callerRunAttempt, callerHeadSha, sourceRunId, sourceRunAttempt },
}) {
  if (!positive(callerRunId) || !positive(callerRunAttempt) || !positive(sourceRunId) ||
      !positive(sourceRunAttempt) || !SHA.test(String(callerHeadSha ?? ''))) {
    reject('invalid expected first-party dispatch run identity');
  }
  if (!callerRun || !positive(callerRun.id) || !positive(callerRun.run_attempt) ||
      !positive(callerRun.workflow_id) || callerRun.id !== callerRunId ||
      callerRun.run_attempt !== callerRunAttempt) {
    reject('invalid first-party caller run identity');
  }
  if (callerRun.run_attempt !== 1) reject('first-party dispatch must be the first attempt');
  if (callerRun.name !== IDENTITY_NAME || !matchesWorkflowDefinition(callerRun.path, IDENTITY_PATH) ||
      callerRun.event !== 'workflow_dispatch' || callerRun.head_branch !== 'main' ||
      callerRun.head_sha !== callerHeadSha ||
      callerRun.repository?.full_name !== REPO || callerRun.head_repository?.full_name !== REPO) {
    reject('invalid first-party caller workflow identity');
  }
  if (callerRun.actor?.id !== BOT_ID || callerRun.actor?.login !== BOT_LOGIN ||
      callerRun.triggering_actor?.id !== BOT_ID || callerRun.triggering_actor?.login !== BOT_LOGIN) {
    reject('caller run is not a first-party Actions bot dispatch');
  }
  if (callerRun.status === 'completed' || callerRun.conclusion != null) {
    reject('caller run is not active');
  }
  if (!sourceRun || !positive(sourceRun.id) || !positive(sourceRun.run_attempt) ||
      !positive(sourceRun.workflow_id) || sourceRun.id !== sourceRunId ||
      sourceRun.run_attempt !== sourceRunAttempt) {
    reject('invalid first-party source run identity');
  }
  if (sourceRun.name !== DISPATCH_NAME ||
      !matchesWorkflowDefinition(sourceRun.path, DISPATCH_PATH) ||
      !DISPATCH_EVENTS.includes(sourceRun.event) || sourceRun.head_branch !== 'main' ||
      !SHA.test(String(sourceRun.head_sha ?? '')) ||
      sourceRun.repository?.full_name !== REPO || sourceRun.head_repository?.full_name !== REPO) {
    reject('invalid first-party source workflow identity');
  }
  if (sourceRun.status === 'completed') {
    if (sourceRun.conclusion !== 'success') reject('first-party source run did not complete successfully');
  } else if (sourceRun.status !== 'in_progress' || sourceRun.conclusion != null) {
    reject('first-party source run is not active or completed successfully');
  }
  const callerCreatedAt = Date.parse(String(callerRun.created_at ?? ''));
  const sourceCreatedAt = Date.parse(String(sourceRun.created_at ?? ''));
  if (!Number.isFinite(callerCreatedAt) || !Number.isFinite(sourceCreatedAt) ||
      sourceCreatedAt > callerCreatedAt) {
    reject('first-party source run does not precede the caller run');
  }
  const inventory = Array.isArray(sourceJobs?.jobs) ? sourceJobs.jobs : null;
  if (!inventory || inventory.length === 0 || inventory.length >= 100 ||
      (sourceJobs.total_count != null && sourceJobs.total_count !== inventory.length)) {
    reject('missing, truncated or ambiguous first-party source jobs');
  }
  const jobs = inventory.filter((job) => job?.name === DISPATCH_JOB &&
    job.run_id === sourceRun.id && job.run_attempt === sourceRun.run_attempt);
  if (jobs.length !== 1) reject('missing or ambiguous first-party dispatch job');
  const job = jobs[0];
  if (job.status === 'completed') {
    if (job.conclusion !== 'success') reject('first-party dispatch job did not complete successfully');
  } else if (job.status !== 'in_progress' || job.conclusion != null) {
    reject('first-party dispatch job is not active or completed successfully');
  }
  const steps = Array.isArray(job.steps) ? job.steps : [];
  const active = steps.filter((step) => DISPATCH_STEPS.includes(step?.name) &&
    ((step.status === 'in_progress' && step.conclusion == null) ||
     (step.status === 'completed' && step.conclusion === 'success')));
  if (active.length === 0) reject('first-party dispatch job has no trusted dispatch step');
  const sourceDispatchSteps = [...new Set(active.map((step) => step.name))].sort();
  return validateFirstPartyDispatchSource({
    schema_version: 1,
    kind: DISPATCH_KIND,
    repository: REPO,
    caller_run_id: callerRun.id,
    caller_run_attempt: callerRun.run_attempt,
    caller_workflow_id: callerRun.workflow_id,
    caller_head_sha: callerRun.head_sha,
    source_run_id: sourceRun.id,
    source_run_attempt: sourceRun.run_attempt,
    source_workflow_id: sourceRun.workflow_id,
    source_event: sourceRun.event,
    source_head_branch: 'main',
    source_head_sha: sourceRun.head_sha,
    source_workflow_name: DISPATCH_NAME,
    source_workflow_path: DISPATCH_PATH,
    source_job: DISPATCH_JOB,
    source_dispatch_steps: sourceDispatchSteps,
  }, { callerRunId, callerRunAttempt, callerHeadSha, sourceRunId, sourceRunAttempt });
}

export function selfTest() {
  const sha = 'a'.repeat(40);
  const run = {id:4200,run_attempt:1,workflow_id:33,name:DEPLOY_NAME,path:DEPLOY_PATH,
    event:'push',head_branch:'staging',head_sha:sha,status:'completed',conclusion:'success',
    repository:{full_name:REPO},head_repository:{full_name:REPO}};
  const event = {action:'completed',repository:{full_name:REPO},workflow_run:run};
  const job=(name,step)=>({name,run_id:run.id,run_attempt:1,status:'completed',
    conclusion:'success',steps:[{name:step,status:'completed',conclusion:'success'}]});
  const verify=job('verify-source','Authenticate successful exact-SHA GHCR publishing run');
  const deploy=job('deploy-staging-gitops','Verify exact-source GHCR digests and update Staging GitOps');
  const inventory={total_count:2,jobs:[verify,deploy]};
  assert.equal(verifyReleaseSource(event,inventory,run).source_sha,sha);
  for (const patch of [
    {name:'Deploy / Staging ACR'},{path:'.github/workflows/deploy-staging-acr.yml'},
    {event:'pull_request'},{head_branch:'main'},{head_sha:'b'.repeat(40)},
    {status:'in_progress'},{conclusion:'failure'},{run_attempt:2},
    {repository:{full_name:'attacker/nession'}},
    {head_repository:{full_name:'attacker/nession'}},
  ]) assert.throws(()=>verifyReleaseSource({...event,workflow_run:{...run,...patch}},
    inventory,run),/invalid native Staging|native original Run disagree/);
  assert.throws(()=>verifyReleaseSource({...event,action:'requested'},inventory),/invalid native/);
  assert.throws(()=>verifyReleaseSource({...event,repository:{full_name:'attacker/nession'}},inventory),/invalid native/);
  assert.throws(()=>verifyReleaseSource(event,{total_count:1,jobs:[verify]}),/missing successful original/);
  for (const name of ['verify-source','deploy-staging-gitops']) {
    assert.throws(()=>verifyReleaseSource(event,{total_count:2,jobs:inventory.jobs.map(j=>
      j.name===name?{...j,conclusion:'failure'}:j)}),/missing successful original/);
    assert.throws(()=>verifyReleaseSource(event,{total_count:2,jobs:inventory.jobs.map(j=>
      j.name===name?{...j,steps:[]}:j)}),/missing successful release step/);
  }
  assert.throws(()=>verifyReleaseSource(event,{total_count:3,jobs:inventory.jobs}),/missing, truncated/);
  assert.throws(()=>verifyReleaseSource(event,inventory,{...run,head_sha:'b'.repeat(40)}),
    /source event and native original Run disagree/);

  // #4798: the selected provenance run also has to be the trusted release
  // workflow, its merge/provenance jobs, and exactly one unexpired artifact
  // with an immutable digest.
  const buildRun={id:4300,run_attempt:1,workflow_id:34,name:BUILD_NAME,path:BUILD_PATH,
    event:'push',head_branch:'staging',head_sha:sha,status:'completed',conclusion:'success',
    repository:{full_name:REPO},head_repository:{full_name:REPO}};
  const buildJobs={total_count:2,jobs:[
    {name:'merge',run_id:buildRun.id,run_attempt:1,status:'completed',conclusion:'success',
      steps:[{name:'Create multi-arch hash manifests',status:'completed',conclusion:'success'}]},
    {name:'provenance',run_id:buildRun.id,run_attempt:1,status:'completed',conclusion:'success',
      steps:[{name:'Emit GHCR build provenance',status:'completed',conclusion:'success'}]},
  ]};
  const buildArtifacts={total_count:1,artifacts:[{
    id:4400,name:BUILD_ARTIFACT,expired:false,digest:'sha256:'+'e'.repeat(64),
  }]};
  const buildSource=verifyProvenanceSource({run:buildRun,jobs:buildJobs,
    artifacts:buildArtifacts,expectedSha:sha});
  assert.equal(buildSource.kind,'nession_staging_build_source');
  assert.equal(buildSource.head_sha,sha);
  assert.equal(buildSource.artifact_id,4400);
  for(const patch of [
    {name:'Deploy / Staging GHCR'},{path:DEPLOY_PATH},{event:'pull_request'},
    {head_branch:'main'},{head_sha:'b'.repeat(40)},{status:'in_progress'},
    {conclusion:'failure'},{repository:{full_name:'attacker/nession'}},
    {head_repository:{full_name:'attacker/nession'}},
  ]) assert.throws(()=>verifyProvenanceSource({run:{...buildRun,...patch},
    jobs:buildJobs,artifacts:buildArtifacts,expectedSha:sha}),/invalid trusted staging build source/);
  for(const name of ['merge','provenance']){
    assert.throws(()=>verifyProvenanceSource({run:buildRun,artifacts:buildArtifacts,expectedSha:sha,
      jobs:{total_count:2,jobs:buildJobs.jobs.map(j=>
        j.name===name?{...j,conclusion:'failure'}:j)}}),/missing successful build source job/);
    assert.throws(()=>verifyProvenanceSource({run:buildRun,artifacts:buildArtifacts,expectedSha:sha,
      jobs:{total_count:2,jobs:buildJobs.jobs.map(j=>
        j.name===name?{...j,steps:[]}:j)}}),/missing successful build source step/);
  }
  assert.throws(()=>verifyProvenanceSource({run:buildRun,jobs:buildJobs,
    artifacts:{total_count:1,artifacts:[{...buildArtifacts.artifacts[0],expired:true}]},
    expectedSha:sha}),/missing or ambiguous trusted provenance artifact/);
  assert.throws(()=>verifyProvenanceSource({run:buildRun,jobs:buildJobs,
    artifacts:{total_count:1,artifacts:[{...buildArtifacts.artifacts[0],digest:null}]},
    expectedSha:sha}),/no immutable digest/);
  assert.throws(()=>verifyProvenanceSource({run:buildRun,jobs:{total_count:3,jobs:buildJobs.jobs},
    artifacts:buildArtifacts,expectedSha:sha}),/missing, truncated/);
  const legacyRun = {...buildRun, id:40482386063, workflow_id:382167538,
    head_sha:'ea22b0385a4cc41786dc5d884959eee48e9b5b00'};
  const legacyJobs = {total_count:2,jobs:buildJobs.jobs.map(job=>({
    ...job, run_id:legacyRun.id,
    steps:job.name==='provenance' ? [
      {...job.steps[0], name:'Emit per-registry build provenance'},
      {...job.steps[0], name:'Run actions/upload-artifact@v4'},
    ] : job.steps,
  }))};
  const legacyArtifact = {...buildArtifacts.artifacts[0],id:12724515186,
    digest:'sha256:dc051f28cdd5178c2ddb22bc8320149484bcd06a73c6105dd58be998d12e176f'};
  const legacy = {run:legacyRun,jobs:legacyJobs,artifacts:{total_count:1,artifacts:[legacyArtifact]},
    expectedSha:legacyRun.head_sha, environmentId:'staging-01', observationEvent:'workflow_dispatch'};
  assert.equal(verifyProvenanceSource(legacy).artifact_id,12724515186);
  for(const patch of [
    {environmentId:'staging'}, {observationEvent:'workflow_run'},
    {run:{...legacyRun,workflow_id:1}}, {run:{...legacyRun,event:'workflow_dispatch'}},
    {run:{...legacyRun,run_attempt:2}},
    {artifacts:{total_count:1,artifacts:[{...legacyArtifact,expired:true}]}},
    {artifacts:{total_count:1,artifacts:[{...legacyArtifact,digest:'sha256:'+'c'.repeat(64)}]}},
    {artifacts:{total_count:1,artifacts:[{...legacyArtifact,id:4400}]}},
    {jobs:{total_count:2,jobs:legacyJobs.jobs.map(job=>job.name==='provenance' ?
      {...job,steps:job.steps.slice(0,1)} : job)}},
  ]) assert.throws(()=>verifyProvenanceSource({...legacy,...patch}),/deployment-identity-trigger:/);
  // #5029 SC-04: only the canonical E2E / Staging Lanes workflow on trusted
  // main may dispatch read-only shared-staging observation. Both the caller
  // and source run/attempt/job/step are authenticated; every mismatch rejects.
  const mainSha = 'b'.repeat(40);
  const firstPartyCaller = {
    id: 5000, run_attempt: 1, workflow_id: 66, name: 'Deploy / Identity (staging)',
    path: IDENTITY_PATH, event: 'workflow_dispatch', head_branch: 'main',
    head_sha: mainSha, status: 'in_progress', conclusion: null,
    actor: { id: BOT_ID, login: BOT_LOGIN }, triggering_actor: { id: BOT_ID, login: BOT_LOGIN },
    repository: { full_name: REPO }, head_repository: { full_name: REPO },
    created_at: '2026-12-14T18:21:03Z',
  };
  const firstPartySource = {
    id: 4900, run_attempt: 1, workflow_id: 77, name: DISPATCH_NAME,
    path: DISPATCH_PATH, event: 'push', head_branch: 'main', head_sha: mainSha,
    status: 'completed', conclusion: 'success',
    repository: { full_name: REPO }, head_repository: { full_name: REPO },
    created_at: '2026-12-14T18:20:37Z',
  };
  const firstPartyStepNames = DISPATCH_STEPS;
  const firstPartyJob = (patch = {}) => ({
    name: DISPATCH_JOB, run_id: firstPartySource.id,
    run_attempt: firstPartySource.run_attempt, status: 'completed', conclusion: 'success',
    steps: firstPartyStepNames.map((name) => ({
      name, status: 'completed', conclusion: 'success',
    })),
    ...patch,
  });
  const firstPartyJobs = (patch = {}) => ({ total_count: 1, jobs: [firstPartyJob(patch)] });
  const firstPartyExpected = {
    callerRunId: firstPartyCaller.id, callerRunAttempt: firstPartyCaller.run_attempt,
    callerHeadSha: mainSha, sourceRunId: firstPartySource.id,
    sourceRunAttempt: firstPartySource.run_attempt,
  };
  const verifiedFirstParty = verifyFirstPartyDispatch({
    callerRun: firstPartyCaller, sourceRun: firstPartySource,
    sourceJobs: firstPartyJobs(), expected: firstPartyExpected,
  });
  assert.equal(verifiedFirstParty.kind, DISPATCH_KIND);
  assert.equal(verifiedFirstParty.source_run_id, firstPartySource.id);
  assert.deepEqual(verifiedFirstParty.source_dispatch_steps,
    [...DISPATCH_STEPS].sort());
  assert.equal(verifyFirstPartyDispatch({
    callerRun: firstPartyCaller,
    sourceRun: { ...firstPartySource, status: 'in_progress', conclusion: null },
    sourceJobs: firstPartyJobs({
      status: 'in_progress', conclusion: null,
      steps: [{ name: DISPATCH_STEPS[0], status: 'in_progress', conclusion: null }],
    }),
    expected: firstPartyExpected,
  }).source_run_id, firstPartySource.id);
  for (const patch of [
    { name: 'Deploy / Identity' }, { path: '.github/workflows/other.yml' },
    { event: 'push' }, { head_branch: 'staging' }, { head_sha: 'c'.repeat(40) },
    { status: 'completed', conclusion: 'success' }, { run_attempt: 2 },
    { workflow_id: 0 }, { id: 5001 },
    { actor: { id: 26139217, login: 'BestNathan' } },
    { triggering_actor: { id: 26139217, login: 'BestNathan' } },
    { repository: { full_name: 'attacker/nession' } },
  ]) {
    assert.throws(() => verifyFirstPartyDispatch({
      callerRun: { ...firstPartyCaller, ...patch }, sourceRun: firstPartySource,
      sourceJobs: firstPartyJobs(), expected: firstPartyExpected,
    }), /deployment-identity-trigger:/);
  }
  for (const patch of [
    { name: 'E2E / Tests' }, { path: '.github/workflows/other.yml' },
    { event: 'pull_request' }, { head_branch: 'staging' }, { head_sha: 'not-a-sha' },
    { status: 'completed', conclusion: 'failure' }, { status: 'queued', conclusion: null },
    { run_attempt: 2 }, { workflow_id: 0 }, { id: 4901 },
    { repository: { full_name: 'attacker/nession' } },
    { head_repository: { full_name: 'attacker/nession' } },
    { created_at: '2026-12-14T18:22:00Z' },
  ]) {
    assert.throws(() => verifyFirstPartyDispatch({
      callerRun: firstPartyCaller, sourceRun: { ...firstPartySource, ...patch },
      sourceJobs: firstPartyJobs(), expected: firstPartyExpected,
    }), /deployment-identity-trigger:/);
  }
  for (const patch of [
    { callerRunId: 5001 }, { callerRunAttempt: 2 },
    { callerHeadSha: 'c'.repeat(40) }, { sourceRunId: 4901 },
    { sourceRunAttempt: 2 }, { sourceRunId: 0 }, { callerHeadSha: 'x' },
  ]) {
    assert.throws(() => verifyFirstPartyDispatch({
      callerRun: firstPartyCaller, sourceRun: firstPartySource,
      sourceJobs: firstPartyJobs(), expected: { ...firstPartyExpected, ...patch },
    }), /deployment-identity-trigger:/);
  }
  for (const sourceJobs of [
    { total_count: 0, jobs: [] },
    { total_count: 2, jobs: [firstPartyJob()] },
    { total_count: 1, jobs: [firstPartyJob({ name: 'other' })] },
    { total_count: 2, jobs: [firstPartyJob(), firstPartyJob()] },
    { total_count: 1, jobs: [firstPartyJob({ run_id: 4901 })] },
    { total_count: 1, jobs: [firstPartyJob({ run_attempt: 2 })] },
    { total_count: 1, jobs: [firstPartyJob({ status: 'completed', conclusion: 'failure' })] },
    { total_count: 1, jobs: [firstPartyJob({ status: 'queued', conclusion: null })] },
    { total_count: 1, jobs: [firstPartyJob({ steps: [] })] },
    { total_count: 1, jobs: [firstPartyJob({
      steps: [{ name: DISPATCH_STEPS[0], status: 'completed', conclusion: 'failure' }],
    })] },
    { total_count: 1, jobs: [firstPartyJob({
      steps: [{ name: 'Other step', status: 'completed', conclusion: 'success' }],
    })] },
  ]) {
    assert.throws(() => verifyFirstPartyDispatch({
      callerRun: firstPartyCaller, sourceRun: firstPartySource,
      sourceJobs, expected: firstPartyExpected,
    }), /deployment-identity-trigger:/);
  }
  console.log('deployment identity: GHCR-only release writer and first-party dispatch provenance negative cases passed');
}

async function main() {
  const command = process.argv[2];
  if (command === 'self-test') { selfTest(); return; }
  if (!['verify', 'verify-provenance', 'verify-dispatch'].includes(command)) {
    reject('usage: self-test | verify EVENT_JSON | verify-provenance RUN_ID SHA OUT_JSON OUT_PROVENANCE | verify-dispatch OUT_JSON');
  }
  const token = process.env.GH_TOKEN || process.env.GITHUB_TOKEN;
  if (!token) reject('GitHub read token unavailable');
  async function api(route) {
    const response = await fetch('https://api.github.com/repos/' + REPO + route, {
      headers: { Accept: 'application/vnd.github+json',
        Authorization: 'Bearer ' + token,
        'X-GitHub-Api-Version': '2022-11-28',
        'User-Agent': 'nession-deployment-identity-trigger' },
      signal: AbortSignal.timeout(20000),
    });
    if (!response.ok) reject('native GitHub source unavailable: HTTP ' + response.status);
    return response.json();
  }
  if (command === 'verify-dispatch') {
    const out = process.argv[3];
    const sourceRunId = process.env.PROVENANCE_RUN_ID;
    const sourceRunAttempt = process.env.PROVENANCE_RUN_ATTEMPT;
    const callerRunId = process.env.GITHUB_RUN_ID;
    const callerRunAttempt = process.env.GITHUB_RUN_ATTEMPT;
    const callerHeadSha = process.env.GITHUB_SHA;
    if (!out || !positiveInput(sourceRunId) || !positiveInput(sourceRunAttempt) ||
        !positiveInput(callerRunId) || !positiveInput(callerRunAttempt) ||
        !SHA.test(String(callerHeadSha ?? ''))) {
      reject('verify-dispatch requires exact source/caller run identity and OUT_JSON');
    }
    const [callerRun, sourceRun, sourceJobs] = await Promise.all([
      api('/actions/runs/' + callerRunId),
      api('/actions/runs/' + sourceRunId),
      api('/actions/runs/' + sourceRunId + '/attempts/' + sourceRunAttempt +
        '/jobs?per_page=100'),
    ]);
    const verified = verifyFirstPartyDispatch({
      callerRun, sourceRun, sourceJobs,
      expected: {
        callerRunId: Number(callerRunId), callerRunAttempt: Number(callerRunAttempt),
        callerHeadSha, sourceRunId: Number(sourceRunId),
        sourceRunAttempt: Number(sourceRunAttempt),
      },
    });
    fs.writeFileSync(out, JSON.stringify(verified, null, 2) + '\n');
    console.log('TRUSTED_FIRST_PARTY_DISPATCH_V1 ' + JSON.stringify(verified));
    if (process.env.GITHUB_STEP_SUMMARY) {
      fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY,
        'Authenticated first-party shared-staging dispatch: ' + DISPATCH_NAME + ' run ' +
        verified.source_run_id + '/' + verified.source_run_attempt +
        ' -> Deploy / Identity run ' + verified.caller_run_id + '/' +
        verified.caller_run_attempt + ' @ ' + verified.caller_head_sha + '\n');
    }
    return;
  }
  if (command === 'verify-provenance') {
    const runId = Number(process.argv[3]);
    const expectedSha = String(process.argv[4] ?? '');
    const out = process.argv[5];
    const provenanceOut = process.argv[6];
    if (!positive(runId) || !SHA.test(expectedSha) || !out || !provenanceOut) {
      reject('verify-provenance requires RUN_ID SHA OUT_JSON');
    }
    const run = await api('/actions/runs/' + runId);
    if (!positive(run?.run_attempt)) reject('build source run attempt is unavailable');
    const [jobs, artifacts] = await Promise.all([
      api('/actions/runs/' + runId + '/attempts/' + run.run_attempt + '/jobs?per_page=100'),
      api('/actions/runs/' + runId + '/artifacts?per_page=100'),
    ]);
    const verified = verifyProvenanceSource({
      run, jobs, artifacts, expectedSha, environmentId: process.env.ENVIRONMENT,
      observationEvent: process.env.GITHUB_EVENT_NAME,
    });
    const artifact = artifacts.artifacts.find(entry => entry.id === verified.artifact_id);
    fs.writeFileSync(provenanceOut, readProvenanceArchive(artifact));
    fs.writeFileSync(out, JSON.stringify(verified, null, 2) + '\n');
    console.log('TRUSTED_BUILD_SOURCE_V1 ' + JSON.stringify(verified));
    return;
  }
  const event = JSON.parse(fs.readFileSync(process.argv[3], 'utf8'));
  const runId = event?.workflow_run?.id;
  const attempt = event?.workflow_run?.run_attempt;
  if (!positive(runId) || !positive(attempt)) reject('no original native run identity');
  const [run, jobs] = await Promise.all([
    api('/actions/runs/' + runId),
    api('/actions/runs/' + runId + '/attempts/' + attempt + '/jobs?per_page=100'),
  ]);
  const verified = verifyReleaseSource(event, jobs, run);
  console.log('TRUSTED_STAGING_RELEASE_V1 ' + JSON.stringify(verified));
  if (process.env.GITHUB_STEP_SUMMARY) fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY,
    'Original trusted Staging release observed: ' + verified.source_run_id +
    '/' + verified.source_run_attempt + ' @ ' + verified.source_sha + '\n');
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch(error => { console.error(error.stack || error); process.exitCode = 1; });
}
