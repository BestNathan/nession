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
const SHA = /^[a-f0-9]{40}$/;
const ARTIFACT_DIGEST = /^sha256:[a-f0-9]{64}$/;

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
  console.log('deployment identity: GHCR-only release writer Run/Job/Step negative cases passed');
}

async function main() {
  const command = process.argv[2];
  if (command === 'self-test') { selfTest(); return; }
  if (command !== 'verify' && command !== 'verify-provenance') {
    reject('usage: self-test | verify EVENT_JSON | verify-provenance RUN_ID SHA OUT_JSON OUT_PROVENANCE');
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
