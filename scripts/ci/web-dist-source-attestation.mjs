#!/usr/bin/env node
// #1876: trusted main Quality producer preflight for a distinct Web-dist
// consumer. This only authenticates SOURCE provenance; it never confers
// Acceptance/SC Pass. All API reads occur before executing source SHA code.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync, appendFileSync } from 'node:fs';
import { producerFiles } from './quality-impact.mjs';
import { completeAttemptJobs } from '../evidence/reader.mjs';
import { observedAtomicGateJobs, readQualityAttemptJobs } from '../evidence/quality-attempt.mjs';

const REPO = 'BestNathan/nession';
const WORKFLOW = '.github/workflows/ci-quality.yml';
const SHA = /^[a-f0-9]{40}$/;
const positive = x => Number.isSafeInteger(x) && x > 0;
const requiredSteps = {
  'scope': ['Classify the exact PR or main-push change'],
  'web-check': ['Enforce applicable Quality results at the stable check name'],
  'web-tests': ['Verify Web and design Gates',
    'Verify negative fixtures and Acceptance harness contracts',
    'Verify Web artifact integrity and negative fixtures'],
  'web-dist': ['Build verified main Web dist', 'Pack exact-SHA Web dist',
    'Publish exact-SHA Web dist transport'],
  'tooling-check': ['Verify repository tooling Gates'],
};

export function verify(event, run, jobs) {
  const source = event?.workflow_run;
  assert.equal(event?.repository?.full_name, REPO, 'foreign event repository');
  assert.ok(positive(source?.id) && positive(source?.run_attempt), 'invalid event run identity');
  assert.ok(SHA.test(source?.head_sha ?? ''), 'invalid event target SHA');
  assert.equal(source?.id, run?.id, 'event producer run mismatch');
  assert.equal(source?.run_attempt, run?.run_attempt, 'event producer attempt mismatch');
  assert.equal(source?.head_sha, run?.head_sha, 'event SHA mismatch');
  assert.equal(source?.event, 'push', 'only main-push producer is eligible');
  assert.equal(run?.event, 'push', 'only main-push producer is eligible');
  assert.equal(source?.head_branch, 'main', 'producer was not main');
  assert.equal(run?.head_branch, 'main', 'producer was not main');
  assert.equal(source?.name, 'CI / Quality Gate', 'wrong producer workflow');
  assert.equal(run?.name, 'CI / Quality Gate', 'wrong producer workflow');
  assert.equal(run?.path, WORKFLOW, 'wrong producer path');
  assert.equal(run?.repository?.full_name, REPO, 'wrong run repository');
  assert.equal(run?.head_repository?.full_name, REPO, 'foreign head repository');
  assert.equal(source?.conclusion, 'success', 'producer was not successful');
  assert.equal(run?.conclusion, 'success', 'producer was not successful');
  assert.equal(run?.status, 'completed', 'producer not completed');
  assert.ok(Number.isSafeInteger(jobs?.total_count) && completeAttemptJobs(jobs), 'incomplete job enumeration');
  assert.equal(new Set(jobs.jobs.map(j => j.id)).size, jobs.jobs.length, 'duplicate producer job ID');
  const atomic = observedAtomicGateJobs(run, jobs.jobs);
  function verifyJob(name, required, optional = false) {
    const matched = jobs.jobs.filter(job => job?.name === name);
    assert.equal(matched.length, 1, 'missing or duplicate producer job: ' + name);
    const job = matched[0];
    assert.ok(positive(job?.id), name + ' invalid job identity');
    assert.equal(job?.run_id, run.id, name + ' run provenance mismatch');
    assert.equal(job?.run_attempt, run.run_attempt, name + ' attempt mismatch');
    assert.equal(job?.head_sha, run.head_sha, name + ' SHA mismatch');
    assert.equal(job?.status, 'completed', name + ' not completed');
    if (optional && job?.conclusion === 'skipped') return job;
    assert.equal(job?.conclusion, 'success', name + ' was not successful');
    for (const step of required) {
      const matches = job?.steps?.filter(s => s.name === step) ?? [];
      assert.equal(matches.length, 1, 'missing or duplicate ' + name + ' step: ' + step);
      assert.equal(matches[0].conclusion, 'success', name + ' step incomplete: ' + step);
    }
    return job;
  }
  verifyJob('scope', requiredSteps.scope);
  verifyJob('web-check', requiredSteps['web-check']);
  const toolingSteps = atomic ? ['Confirm selected tooling Gate outcomes'] : requiredSteps['tooling-check'];
  const webSteps = atomic ? ['Confirm selected Web Gate outcomes'] : requiredSteps['web-tests'];
  verifyJob('tooling-check', toolingSteps, true);
  const web = verifyJob('web-tests', webSteps, true);
  const dist = verifyJob('web-dist', requiredSteps['web-dist'], true);
  if (web.conclusion === 'skipped' || dist.conclusion === 'skipped') {
    // No Web input: Quality correctly omitted both Web tests and dist.
    // Do NOT attest an artifact and do NOT execute an artifact consumer.
    // An unpaired skip is a producer failure, even with an overall green run.
    assert.equal(web.conclusion, 'skipped', 'Web tests ran but dist was omitted');
    assert.equal(dist.conclusion, 'skipped', 'Web dist was omitted while tests ran');
    return {
      schema_version: 1, kind: 'web_dist_not_required', applicable: false,
      sha: run.head_sha, run_id: run.id, run_attempt: run.run_attempt,
    };
  }
  return {
    schema_version: 1, kind: 'attested_web_dist_source', applicable: true,
    sha: run.head_sha, run_id: run.id, run_attempt: run.run_attempt, job_id: dist.id,
  };
}

function api(route) {
  return JSON.parse(execFileSync('gh', ['api', route], {
    encoding: 'utf8', timeout: 30000, maxBuffer: 3 * 1024 * 1024,
  }));
}

function selfTest() {
  const sha = 'a'.repeat(40);
  const run = {
    id: 21, run_attempt: 2, head_sha: sha, event: 'push', head_branch: 'main',
    name: 'CI / Quality Gate', path: WORKFLOW, status: 'completed', conclusion: 'success',
    repository: { full_name: REPO }, head_repository: { full_name: REPO },
  };
  const event = { repository: { full_name: REPO }, workflow_run: {
    id: run.id, run_attempt: run.run_attempt, head_sha: sha, event: 'push',
    head_branch: 'main', name: run.name, conclusion: 'success',
  }};
  const jobs = { total_count: 5, jobs: Object.entries(requiredSteps).map(([name, steps], i) => ({
    id: 40+i, name, run_id: run.id, run_attempt: 2, head_sha: sha,
    conclusion: 'success', status: 'completed',
    steps: steps.map(step => ({name:step, conclusion:'success'})),
  })) };
  assert.equal(verify(event, run, jobs).job_id, 43);
  assert.equal(verify(event, run, jobs).applicable, true);

  // Read a complete atomic attempt through the same protected GitHub API
  // adapter as production. An unbound list cannot confer artifact authority.
  const digest = '5'.repeat(64);
  const activeSteps = {
    ...requiredSteps,
    scope: [...requiredSteps.scope, 'Bind protected Quality policy [' + sha + ']',
      'Plan exact-source Quality Gates and producers', 'Preserve exact-source Quality plan [' + digest + ']'],
    'web-tests': ['Confirm selected Web Gate outcomes'],
    'tooling-check': ['Confirm selected tooling Gate outcomes'],
    'atomic-receipts': ['Authenticate planned Gate jobs'],
  };
  const activeJobs = Object.entries(activeSteps).map(([name, steps], index) => ({
    ...jobs.jobs[0], id:40+index, name,
    steps: steps.map(step => ({name:step, status:'completed', conclusion:'success'})),
  }));
  const gate = 'web-typecheck';
  activeJobs.push({...jobs.jobs[0], id:60, name:'Gate ' + gate + ' [' + digest + ']',
    steps:['Verify required execution capabilities', 'Execute Gate ' + gate].map((name,i) => ({
      name, number:i+1, status:'completed', conclusion:'success',
      started_at:'2026-12-01T12:00:00Z', completed_at:'2026-12-01T12:01:00Z',
    })),
  });
  const active = {total_count:activeJobs.length, jobs:activeJobs};
  const route = '/repos/' + REPO + '/actions/runs/21/attempts/2/jobs?per_page=100';
  // Synthetic Git trees bind one main commit to the canonical producer files.
  const trees = new Map([[sha, []]]);
  let sequence = 0;
  for (const file of producerFiles) {
    let entries = trees.get(sha);
    const parts = file.split('/');
    for (const [i, part] of parts.entries()) {
      let entry = entries.find(e => e.path === part);
      if (!entry) {
        const directory = i + 1 < parts.length;
        entry = {path:part, sha:(++sequence).toString(16).padStart(40, '0'),
          mode:directory ? '040000' : '100644', type:directory ? 'tree' : 'blob'};
        entries.push(entry);
        if (directory) trees.set(entry.sha, []);
      }
      entries = trees.get(entry.sha);
    }
  }
  const read = url => {
    if (url === route) return active;
    if (url.endsWith('/compare/' + sha + '...main?per_page=1')) return {merge_base_commit:{sha}};
    const tree = trees.get(url.slice(url.lastIndexOf('/') + 1));
    assert.ok(tree, 'unexpected fixture API request ' + url);
    return {truncated:false, tree};
  };
  assert.throws(() => verify(event,run,active), /independently authenticated/);
  const proven = readQualityAttemptJobs(read,run,route);
  assert.equal(verify(event,run,proven).job_id, 43);
  for (const name of ['web-tests', 'tooling-check', 'atomic-receipts']) {
    const step = activeJobs.find(job => job.name === name).steps[0];
    step.conclusion = 'skipped';
    assert.throws(() => verify(event,run,proven), 'missing atomic producer step ' + name);
    step.conclusion = 'success';
  }
  const gateStep = activeJobs.at(-1).steps.at(-1);
  gateStep.conclusion = 'skipped';
  assert.throws(() => verify(event,run,proven), /empty planned Gate job/);
  gateStep.conclusion = 'success';
  const many = [...jobs.jobs, ...Array.from({length:100}, (_,i) => ({...jobs.jobs[0], id:100+i, name:'Other '+i}))];
  assert.equal(verify(event, run, {total_count:many.length, jobs:many}).job_id, 43);
  assert.throws(() => verify(event, run, {total_count:many.length, jobs:many.slice(0,100)}), /incomplete job/);
  const withoutWeb = { ...jobs, jobs: jobs.jobs.map(j =>
    j.name === 'web-tests' || j.name === 'web-dist'
      ? {...j, conclusion: 'skipped', steps: []} : j) };
  const notRequired = verify(event, run, withoutWeb);
  assert.equal(notRequired.kind, 'web_dist_not_required');
  assert.equal(notRequired.applicable, false);
  assert.equal(notRequired.sha, sha);
  for (const name of ['web-tests', 'web-dist']) {
    const inconsistent = { ...jobs, jobs: jobs.jobs.map(j =>
      j.name === name ? {...j, conclusion: 'skipped', steps: []} : j) };
    assert.throws(() => verify(event, run, inconsistent),
      'unpaired skipped Web job must not silently indicate no artifact');
  }
  for (const name of ['web-tests', 'web-dist', 'web-check', 'scope']) {
    const invalid = { ...withoutWeb, jobs: withoutWeb.jobs.map(j =>
      j.name === name ? {...j, head_sha: 'b'.repeat(40)} : j) };
    assert.throws(() => verify(event, run, invalid),
      'not-required identity must be authenticated: ' + name);
  }
  const mutate = (name, fn) => {
    const altered = { ...jobs, jobs: jobs.jobs.map(job => job.name===name ? fn(job) : job) };
    assert.throws(() => verify(event,run,altered), name+' negative mutation must fail');
  };
  for (const name of Object.keys(requiredSteps)) {
    mutate(name, j => ({...j,conclusion:'failure'}));
    mutate(name, j => ({...j,head_sha:'b'.repeat(40)}));
    mutate(name, j => ({...j,run_attempt:3}));
    mutate(name, j => ({...j,steps:j.steps.slice(1)}));
    mutate(name, j => ({...j,steps:[...j.steps,j.steps[0]]}));
    const missing = {...jobs,jobs:jobs.jobs.filter(j=>j.name!==name)};
    assert.throws(()=>verify(event,run,missing),'missing '+name+' cannot Pass');
  }
  assert.equal(verify(event,run,{...jobs,jobs:jobs.jobs.map(j=>
    j.name==='tooling-check'? {...j,conclusion:'skipped',steps:[]} : j)}).sha,sha);
  for (const [e, r] of [
    [{...event,repository:{full_name:'other/repo'}},run],
    [event,{...run,event:'pull_request'}],
    [event,{...run,head_branch:'feature'}],
    [event,{...run,head_sha:'b'.repeat(40)}],
    [event,{...run,conclusion:'failure'}],
    [event,{...run,path:'.github/workflows/fake.yml'}],
  ])assert.throws(()=>verify(e,r,jobs));
  console.log('web dist source attestation: separate aggregate/Web/Tooling/artifact jobs and fail-closed provenance fixtures passed');
}

const mode = process.argv[2];
if (mode === 'self-test') selfTest();
else if (mode === 'attest') {
  const eventPath = process.argv[3], outputPath = process.argv[4];
  if (!eventPath || !outputPath) throw Error('attest EVENT_JSON GITHUB_OUTPUT');
  const event = JSON.parse(readFileSync(eventPath, 'utf8'));
  const id = event?.workflow_run?.id;
  const attempt = event?.workflow_run?.run_attempt;
  if (!positive(id) || !positive(attempt)) throw Error('invalid workflow_run source');
  const attemptUrl = '/repos/' + REPO + '/actions/runs/' + id + '/attempts/' + attempt;
  const run = api(attemptUrl);
  const receipt = verify(event, run, readQualityAttemptJobs(api, run, attemptUrl + '/jobs?per_page=100'));
  appendFileSync(outputPath, 'sha=' + receipt.sha + '\nrun_id=' + receipt.run_id +
    '\nattempt=' + receipt.run_attempt + '\napplicable=' + receipt.applicable + '\n');
  console.log((receipt.applicable ? 'WEB_DIST_SOURCE_V1 ' : 'WEB_DIST_NOT_REQUIRED_V1 ') +
    JSON.stringify(receipt));
} else { console.error('usage: web-dist-source-attestation.mjs self-test | attest EVENT GITHUB_OUTPUT'); process.exitCode = 2; }
