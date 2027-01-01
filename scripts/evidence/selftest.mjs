#!/usr/bin/env node
// Deterministic positive/negative contract, #4837 regression, compatibility,
// failure-isolation, deduplication, and inventory parity fixtures (#4859).

import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  COMPAT_OUTPUT_ALIASES,
  EVIDENCE_SCHEMA_VERSION,
  LEGACY_COLLECTOR_INVENTORY,
  SOURCE_BINDINGS,
  ledgerDiagnostics,
  MAX_EVIDENCE_PAYLOAD_BYTES,
  buildEvidence,
  buildEvidenceModelSummary,
  buildLegacyCiEvidence,
  createSourceManifestProvider,
  collectCanonicalEvidence,
  collectEvidence,
  computeEvidenceId,
  createDefaultEvidenceRegistry,
  createEvidenceRegistry,
  createTrustedReadContext,
  detectContradictions,
  formatCollectionDiagnostics,
  projectLegacyPrQualityViews,
  readPinnedCiActionBindings,
  validateEvidence,
  validateEvidenceCollection,
  validateEvidenceQuery,
} from './index.mjs';
import {
  enforcePrRequiredQuality,
  enforcePrRustQuality,
  enforcePrWebQuality,
  validPrRequiredQualityReceipt,
  validWebQualityReceipt,
} from '../acceptance-pr-web-quality-receipt.mjs';
import { enforcePrCiTriad } from '../acceptance-pr-ci-triad.mjs';
import { selfTestStagingMcpObservation } from './staging-mcp-observation.mjs';
import { selfTestDeployedCaseReadback } from './deployed-case-readback.mjs';
import { selfTestProtectedAdmissionReadback } from './protected-admission-readback.mjs';
import { selfTestClosureCanaryReadback } from './closure-canary-readback.mjs';
import { runSchedulerDeliverySelfTest } from './scheduler-delivery.mjs';
import { runV2LifecycleReadbackSelfTest } from './v2-lifecycle-readback.mjs';
import { populateCanonicalEvidence } from '../acceptance-executor.mjs';
import { acceptanceModelView } from '../lib/agent/tasks/acceptance.mjs';
import { caseReceiptEvidence, e2eReceiptEvidence }
  from './providers/case-e2e.mjs';
import {
  deploymentEvidence,
  laneAdmissionEvidence,
} from './providers/deployment-lane.mjs';
import { ancestryEvidence } from './providers/git-lineage.mjs';
import { readReleasePublicationAtSha } from './production-release.mjs';
import { sourceContext } from './source-context.mjs';

import { executeBindings } from './codecs.mjs';
import { selfTestQualityPolicyReadback } from '../acceptance-quality-policy-readback.mjs';
import { selfTestQualityAssociationReadback } from './quality-association-readback.mjs';

const workflowBinding = {
  id: 'fixture-job',
  codec: 'workflow-job',
  field: 'verified_job',
  observation: {
    repository: 'Example/other',
    runId: 11,
    attempt: 2,
    jobId: 22,
    workflowPath: '.github/workflows/site.yml',
    event: 'workflow_dispatch',
    headSha: 'a'.repeat(40),
    jobName: 'inventory',
    requiredSteps: ['Install pinned CLI', 'Verify inventory'],
  },
};
const workflowQuery = {
  repository: 'Example/main', stage: 'post-merge', target_sha: 'b'.repeat(40),
};
const workflowRun = {
  id: 11, run_attempt: 2, head_sha: 'a'.repeat(40), head_branch: 'main',
  event: 'workflow_dispatch', status: 'completed', conclusion: 'failure',
  path: '.github/workflows/site.yml', repository: { full_name: 'Example/other' },
  head_repository: { full_name: 'Example/other' },
};
const workflowJob = {
  id: 22, run_id: 11, run_attempt: 2, head_sha: 'a'.repeat(40),
  name: 'inventory', status: 'completed', conclusion: 'success',
  steps: workflowBinding.observation.requiredSteps.map(name => ({
    name, status: 'completed', conclusion: 'success',
  })),
};
async function collectJob(run, job) {
  const responses = new Map([
    ['/repos/Example/other/actions/runs/11/attempts/2', run],
    ['/repos/Example/other/actions/jobs/22', job],
  ]);
  const reader = createTrustedReadContext({
    requestJson: async () => { throw Error('repository-scoped token cannot read another repository'); },
    requestPublicActionsJson: async path => {
      assert.ok(responses.has(path), path);
      return responses.get(path);
    },
  });
  assert.throws(() => reader.getPublicActionsJson('/repos/Example/other/actions/jobs/22/logs'),
    /Invalid public GitHub Actions metadata path/);
  return executeBindings('ci.actions', workflowQuery, {
    get: reader.getJson,
    getPublic: reader.getPublicActionsJson,
  }, [workflowBinding]);
}
// Scoped readback uses the same evidence identity and never reads the
// general workflow/PR inventory, even if that inventory is unavailable.
{
  const id = 'cloudflare-staging-plan-4868';
  const binding = SOURCE_BINDINGS.find(entry => entry.id === id);
  const spec = binding.observation;
  const query = {repository: spec.repository, stage: 'post-merge',
    issue_number: 4868, target_sha: binding.anchor_sha};
  const root = '/repos/' + spec.repository + '/actions/';
  const runPath = root + 'runs/' + spec.runId + '/attempts/' + spec.attempt;
  const jobPath = root + 'jobs/' + spec.jobId;
  const run = {...workflowRun, id: spec.runId, run_attempt: spec.attempt,
    head_sha: spec.headSha, event: spec.event, path: spec.workflowPath,
    repository: {full_name: spec.repository}, head_repository: {full_name: spec.repository}};
  const job = {...workflowJob, id: spec.jobId, run_id: spec.runId, run_attempt: spec.attempt,
    head_sha: spec.headSha, name: spec.jobName, steps: spec.requiredSteps.map(name =>
      ({name, status: 'completed', conclusion: 'success'}))};
  const reader = createTrustedReadContext({requestJson: async apiPath => {
    if (apiPath === runPath) return run;
    if (apiPath === jobPath) return job;
    throw Error('unrelated Actions inventory unavailable');
  }});
  const pinned = await readPinnedCiActionBindings(query, reader, new Set([id]));
  assert.deepEqual(pinned.errors, []);
  assert.equal(pinned.evidence.length, 1);
  assert.equal(pinned.evidence[0].payload.binding_id, id);
  assert.equal(pinned.evidence[0].relation.kind, 'exact_target');
  assert.equal(reader.getStats().api_calls, 2);

  const wrongTarget = await readPinnedCiActionBindings(
    {...query, target_sha: '0'.repeat(40)}, reader, new Set([id]));
  assert.deepEqual(wrongTarget.evidence, []);
  const stale = await readPinnedCiActionBindings(query, createTrustedReadContext({
    requestJson: async () => ({...run, run_attempt: spec.attempt + 1}),
  }), new Set([id]));
  assert.deepEqual(stale.evidence, []);
}

const workflowProof = await collectJob(workflowRun, workflowJob);
assert.equal(workflowProof.fields.verified_job?.workflow_head_sha, 'a'.repeat(40));
assert.equal(workflowProof.fields.verified_job?.run_conclusion, 'failure');
assert.deepEqual(workflowProof.fields.verified_job?.successful_required_steps,
  workflowBinding.observation.requiredSteps);
assert.deepEqual((await collectJob({...workflowRun, run_attempt: 3}, workflowJob)).fields, {});
assert.deepEqual((await collectJob({...workflowRun, head_repository: { full_name: 'Example/fork' }}, workflowJob)).fields, {});
assert.deepEqual((await collectJob(workflowRun, {...workflowJob, run_attempt: 1})).fields, {});
assert.deepEqual((await collectJob(workflowRun, {...workflowJob, steps: workflowJob.steps.slice(0, 1)})).fields, {});

{
  const headSha = workflowQuery.target_sha;
  const ancestor = 'a'.repeat(40);
  const main = 'd'.repeat(40);
  const repository = workflowQuery.repository;
  const stepName = 'Build sample';
  const spec = {
    label: 'warm', runId: 11, attempt: 2, jobId: 22, headSha, jobName: 'inventory',
    markers: {
      started: {step: stepName, text: 'Build started'},
      completed: {step: stepName, text: 'Build complete: artifact-2 ', prefix: true, value: 'artifact-2'},
      downloaded: {step: stepName, text: 'Registry download', optional: true},
    },
    interval: {start: 'started', finish: 'completed'},
  };
  const cold = {...spec, label:'cold', runId: 12, attempt: 1, jobId: 23, headSha: ancestor};
  const binding = {
    id: 'fixture-job-logs', codec: 'workflow-job-log', field: 'verified_historical_workflow_jobs',
    observation: {workflowPath: workflowRun.path, event: 'push', jobs: [spec,cold]},
  };
  const root = '/repos/' + repository + '/';
  const responses = new Map([
    ['branches/main', {name: 'main', protected: true, commit: {sha: main}}],
    ['compare/'+headSha+'...'+main+'?per_page=1&page=2', {merge_base_commit: {sha: headSha}}],
    ['compare/'+ancestor+'...'+headSha+'?per_page=1&page=2', {merge_base_commit: {sha: ancestor}}],
  ]);
  for (const item of [spec, cold]) {
    responses.set('actions/runs/'+item.runId+'/attempts/'+item.attempt, {
      ...workflowRun, id: item.runId, run_attempt: item.attempt, head_sha: item.headSha,
      event: 'push', conclusion: 'success', repository: {full_name: repository},
      head_repository: {full_name: repository},
    });
    responses.set('actions/jobs/'+item.jobId, {
      ...workflowJob, id: item.jobId, run_id: item.runId, run_attempt: item.attempt,
      head_sha: item.headSha, started_at: '2026-11-19T06:04:00Z',
      completed_at: '2026-11-19T06:04:10Z',
      steps: [{name: stepName, status: 'completed', conclusion: 'success',
        started_at: '2026-11-19T06:04:05Z', completed_at: '2026-11-19T06:04:08Z'}],
    });
  }
  const log = [
    '\ufeff2026-11-19T06:04:05.1050000Z \u001b[36mBuild started\u001b[0m',
    '2026-11-19T06:04:08.4980000Z Build complete: artifact-2 never-send-log-suffix',
    '2026-11-19T06:04:10.0000000Z Registry download',
  ].join('\n');
  const read = async ({overrides={}, text=log, jobs=binding.observation.jobs}={}) =>
    (await executeBindings('ci.actions', workflowQuery, {
      get: async url => {
        assert.ok(url.startsWith(root));
        const endpoint = url.slice(root.length);
        assert.ok(responses.has(endpoint), endpoint);
        return overrides[endpoint] ?? responses.get(endpoint);
      },
      getText: async (url, max) => {
        assert.ok([22,23].some(id=>url===root+'actions/jobs/'+id+'/logs'));
        assert.equal(max, 512*1024);
        return text;
      },
    }, [{...binding, observation: {...binding.observation,jobs}}])).fields.verified_historical_workflow_jobs;
  const receipt = await read();
  assert.deepEqual(receipt.jobs.map(job=>[job.status, job.source_relation]),
    [['verified','exact_target'],['verified','protected_ancestor']]);
  assert.equal(receipt.jobs[0].log_interval.elapsed_ms, 3393);
  assert.equal(receipt.jobs[0].pinned_values.completed,'artifact-2');
  assert.equal(receipt.jobs[0].observations.downloaded,false);
  assert.ok(!JSON.stringify(receipt).includes('never-send-log-suffix'));
  assert.deepEqual(buildLegacyCiEvidence(workflowQuery, {verified_historical_workflow_jobs:receipt})
    .verified_historical_workflow_jobs,receipt);
  assert.equal(receipt.source_endpoint,root+'actions/runs/11/attempts/2');
  assert.equal((await read({overrides:{'actions/jobs/23':{...responses.get('actions/jobs/23'),run_attempt:2}}}))
    .jobs[1].reason,'run_attempt_or_job_not_verified');
  assert.equal(await read({overrides:{'actions/jobs/22':{...responses.get('actions/jobs/22'),head_sha:ancestor}}}),
    undefined);
  assert.equal((await read({overrides:{['compare/'+ancestor+'...'+headSha+'?per_page=1&page=2']:
    {merge_base_commit:{sha:main}}}})).jobs[1].reason,'source_not_in_target_lineage');
  assert.equal(await read({overrides:{'branches/main':{name:'main',protected:false,commit:{sha:main}}}}),
    undefined);
  assert.equal(await read({text:log.replace('06:04:08.498','06:04:09.498')}),undefined);
  assert.equal(await read({text:log+'\n'+log}),undefined);
  assert.equal(await read({text:log+'x'.repeat(512*1024)}),undefined);
  assert.equal(await read({jobs:[spec,{...cold,jobId:spec.jobId}]}),undefined);

  // workflow_run is accepted on protected main with identical trust checks.
  const readEvent = async ({event='workflow_run', runOverrides={}}={}) =>
    (await executeBindings('ci.actions', workflowQuery, {
      get: async url => {
        assert.ok(url.startsWith(root));
        const endpoint = url.slice(root.length);
        if (endpoint === 'actions/runs/11/attempts/2') {
          return {...workflowRun, id: 11, run_attempt: 2, head_sha: headSha,
            event, conclusion: 'success', repository: {full_name: repository},
            head_repository: {full_name: repository}, ...runOverrides};
        }
        assert.ok(responses.has(endpoint), endpoint);
        return responses.get(endpoint);
      },
      getText: async (url, max) => {
        assert.equal(url, root+'actions/jobs/22/logs');
        assert.equal(max, 512*1024);
        return log;
      },
    }, [{...binding, observation: {...binding.observation, event, jobs: [spec]}}]))
      .fields.verified_historical_workflow_jobs;
  assert.equal((await readEvent()).jobs[0].status, 'verified');
  assert.equal(await readEvent({runOverrides:{head_branch:'other'}}), undefined);
  assert.equal(await readEvent({event:'pull_request'}), undefined);
}

// Historical closure readback (#5269/#5273): a workflow_run ingest run is
// event-pinned to the triggering head, while its trusted checkout is the
// then-current default-branch tip. The codec accepts the checkout only from
// the job log's own `git log -1 --format=%H` output, and the closure only from
// the exact projected-record line followed by a JSON action line equal to the
// pinned closure object.
const closureBinding = {
  id: 'fixture-closure',
  codec: 'closure-readback',
  field: 'verified_closure_readback',
  observation: {
    repository: 'Example/main',
    runId: 31,
    attempt: 4,
    jobId: 41,
    workflowPath: '.github/workflows/acceptance-case-ingest.yml',
    event: 'workflow_run',
    headSha: 'c'.repeat(40),
    headBranch: 'main',
    jobName: 'ingest',
    requiredSteps: ['Checkout trusted ingestion tooling', 'Project only currently eligible results'],
    projection: 'runs/2026-12-10/91-1/5169/SC-03.json',
    closure: {action: 'closed', reason: 'accepted SCs and merged implementation PRs', prs: [5247, 5180]},
  },
};
const closureQuery = {
  repository: 'Example/main', stage: 'post-merge', target_sha: 'd'.repeat(40),
};
const closureRun = {
  id: 31, run_attempt: 4, head_sha: 'c'.repeat(40), head_branch: 'main',
  event: 'workflow_run', status: 'completed', conclusion: 'success',
  path: '.github/workflows/acceptance-case-ingest.yml',
  repository: {full_name: 'Example/main'}, head_repository: {full_name: 'Example/main'},
};
const closureJob = {
  id: 41, run_id: 31, run_attempt: 4, head_sha: 'c'.repeat(40), name: 'ingest',
  status: 'completed', conclusion: 'success',
  steps: closureBinding.observation.requiredSteps.map((name) => ({
    name, status: 'completed', conclusion: 'success',
  })),
};
const closureLog = [
  '2026-12-10T23:05:35.2387769Z [command]/usr/bin/git log -1 --format=%H',
  '2026-12-10T23:05:35.2422752Z ' + 'd'.repeat(40),
  '2026-12-10T23:05:46.1001776Z Projecting runs/2026-12-10/91-1/5169/SC-03.json',
  '2026-12-10T23:05:46.7548052Z {"projected":true,"changed":false}',
  '2026-12-10T23:06:07.9892756Z ' + JSON.stringify(
    {action: 'closed', reason: 'accepted SCs and merged implementation PRs', prs: [5247, 5180]}),
].join('\n');
async function collectClosure(run, job, log) {
  const responses = new Map([
    ['/repos/Example/main/actions/runs/31/attempts/4', run],
    ['/repos/Example/main/actions/jobs/41', job],
  ]);
  const reader = createTrustedReadContext({
    requestJson: async (apiPath) => {
      assert.ok(responses.has(apiPath), apiPath);
      return responses.get(apiPath);
    },
    requestText: async (apiPath) => {
      assert.equal(apiPath, '/repos/Example/main/actions/jobs/41/logs');
      return log;
    },
  });
  return executeBindings('ci.actions', closureQuery,
    {get: reader.getJson, getText: reader.getText}, [closureBinding]);
}
const closureProof = await collectClosure(closureRun, closureJob, closureLog);
assert.deepEqual(closureProof.errors, []);
assert.equal(closureProof.fields.verified_closure_readback?.checked_out_sha, 'd'.repeat(40));
assert.equal(closureProof.fields.verified_closure_readback?.workflow_head_sha, 'c'.repeat(40));
assert.equal(closureProof.fields.verified_closure_readback?.workflow_event, 'workflow_run');
assert.deepEqual(closureProof.fields.verified_closure_readback?.closure,
  closureBinding.observation.closure);
assert.deepEqual((await collectClosure({...closureRun, run_attempt: 3}, closureJob, closureLog)).fields, {});
assert.deepEqual((await collectClosure({...closureRun, head_sha: 'e'.repeat(40)}, closureJob, closureLog)).fields, {});
assert.deepEqual((await collectClosure(closureRun, {...closureJob, run_attempt: 2}, closureLog)).fields, {});
assert.deepEqual((await collectClosure(closureRun,
  {...closureJob, steps: closureJob.steps.slice(0, 1)}, closureLog)).fields, {});
assert.deepEqual((await collectClosure(closureRun, closureJob,
  closureLog.replace('d'.repeat(40), 'f'.repeat(40)))).fields, {});
assert.deepEqual((await collectClosure(closureRun, closureJob,
  closureLog.replace('SC-03.json', 'SC-04.json'))).fields, {});
assert.deepEqual((await collectClosure(closureRun, closureJob,
  closureLog.split('\n').filter((line) => !line.includes('"action":"closed"')).join('\n'))).fields, {});
assert.deepEqual((await collectClosure(closureRun, closureJob,
  closureLog.replace('"action":"closed"', '"action":"pending"'))).fields, {});
const closureLines = closureLog.split('\n');
assert.deepEqual((await collectClosure(closureRun, closureJob,
  [closureLines[0], closureLines[1], closureLines[4], closureLines[2], closureLines[3]].join('\n'))).fields,
  {}, 'a closure line before the projection line is not a closure');

// The same codec covers the Acceptance / Orchestrator reconcile profile: the
// reconcile-merged-pr job prints the raw per-Issue closure JSON array and has
// no Projecting marker, and its run head branches from the PR (not main).
const reconcileBinding = {
  id: 'fixture-reconcile-closure',
  codec: 'closure-readback',
  field: 'verified_closure_readback',
  observation: {
    repository: 'Example/main',
    runId: 51,
    attempt: 2,
    jobId: 61,
    workflowPath: '.github/workflows/acceptance-orchestrator.yml',
    event: 'pull_request_target',
    headSha: 'a'.repeat(40),
    headBranch: 'fix/example',
    jobName: 'reconcile-merged-pr',
    requiredSteps: ['Checkout trusted lifecycle owner', 'Reconcile Issues associated with the merged PR'],
    closure: {
      issue: 4949, action: 'closed', reason: 'accepted SCs and merged implementation PRs',
      prs: [4974, 4951, 4980, 4971],
    },
  },
};
const reconcileQuery = {
  repository: 'Example/main', stage: 'post-merge', target_sha: 'b'.repeat(40),
};
const reconcileRun = {
  id: 51, run_attempt: 2, head_sha: 'a'.repeat(40), head_branch: 'fix/example',
  event: 'pull_request_target', status: 'completed', conclusion: 'success',
  path: '.github/workflows/acceptance-orchestrator.yml',
  repository: {full_name: 'Example/main'}, head_repository: {full_name: 'Example/main'},
};
const reconcileJob = {
  id: 61, run_id: 51, run_attempt: 2, head_sha: 'a'.repeat(40), name: 'reconcile-merged-pr',
  status: 'completed', conclusion: 'success',
  steps: reconcileBinding.observation.requiredSteps.map((name) => ({
    name, status: 'completed', conclusion: 'success',
  })),
};
const reconcileLog = [
  '2026-12-04T12:20:18.7820000Z [command]/usr/bin/git log -1 --format=%H',
  '2026-12-04T12:20:18.7820000Z ' + 'b'.repeat(40),
  '2026-12-04T12:20:39.7160000Z ' + JSON.stringify([reconcileBinding.observation.closure]),
].join('\n');
async function collectReconcileClosure(run, job, log) {
  const responses = new Map([
    ['/repos/Example/main/actions/runs/51/attempts/2', run],
    ['/repos/Example/main/actions/jobs/61', job],
  ]);
  const reader = createTrustedReadContext({
    requestJson: async (apiPath) => {
      assert.ok(responses.has(apiPath), apiPath);
      return responses.get(apiPath);
    },
    requestText: async (apiPath) => {
      assert.equal(apiPath, '/repos/Example/main/actions/jobs/61/logs');
      return log;
    },
  });
  return executeBindings('ci.actions', reconcileQuery,
    {get: reader.getJson, getText: reader.getText}, [reconcileBinding]);
}
const reconcileProof = await collectReconcileClosure(reconcileRun, reconcileJob, reconcileLog);
assert.deepEqual(reconcileProof.errors, []);
assert.equal(reconcileProof.fields.verified_closure_readback?.checked_out_sha, 'b'.repeat(40));
assert.equal(reconcileProof.fields.verified_closure_readback?.workflow_head_branch, 'fix/example');
assert.equal(reconcileProof.fields.verified_closure_readback?.projected, null);
assert.deepEqual(reconcileProof.fields.verified_closure_readback?.closure,
  reconcileBinding.observation.closure);
assert.deepEqual((await collectReconcileClosure(reconcileRun,
  {...reconcileJob, steps: reconcileJob.steps.slice(0, 1)}, reconcileLog)).fields, {});
assert.deepEqual((await collectReconcileClosure(reconcileRun, reconcileJob,
  reconcileLog.replace('"action":"closed"', '"action":"pending"'))).fields, {});
const reconcileLines = reconcileLog.split('\n');
assert.deepEqual((await collectReconcileClosure(reconcileRun, reconcileJob,
  [reconcileLines[2], reconcileLines[0], reconcileLines[1]].join('\n'))).fields,
  {}, 'a reconcile closure line before the verified checkout is not a closure');

const REPO = 'BestNathan/nession';
const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const SHA_4837 = 'd2a53cd02ddeb470a389dcb31697873cff8a53a7';
const SHA_OTHER = 'b'.repeat(40);
const SHA_ANCESTOR = 'c'.repeat(40);
// #4797 native macOS lane: the exact merged PR head, its rerun attempt, and
// the job whose first-attempt repeat step runs the isolated fixture 30 times.
const SHA_NATIVE = '56406e95dbc1e6e51f13b4dc397610c4c1bbc1a9';
const NATIVE_RUN_ID = 46659075100;
const NATIVE_RUN_ATTEMPT = 2;
const NATIVE_JOB_ID = 142697378199;
const NATIVE_REPEAT_STEP = 'Native macOS process-discovery first-attempt repeat (30x)';

function makeQualitySnapshot(sha, {
  runId = 46651574636,
  attempt = 1,
  runStatus = 'completed',
  runConclusion = 'success',
  webTestsConclusion = 'success',
  rustConclusion = 'skipped',
  toolingConclusion = 'skipped',
  instructionConclusion = 'skipped',
  workflowConclusion = 'skipped',
  webCheckConclusion = 'success',
  totalCount = 7,
  jobAttempt = attempt,
  extraJobs = [],
} = {}) {
  const run = {
    id: runId,
    run_attempt: attempt,
    name: 'CI / Quality Gate',
    path: '.github/workflows/ci-quality.yml',
    event: 'pull_request',
    head_sha: sha,
    status: runStatus,
    conclusion: runStatus === 'completed' ? runConclusion : null,
    created_at: '2026-12-01T10:00:00Z',
    repository: { full_name: REPO },
    head_repository: { full_name: REPO },
  };
  const job = (id, name, stepName, conclusion, status = 'completed') => ({
    id,
    run_id: runId,
    run_attempt: jobAttempt,
    name,
    status,
    conclusion: status === 'completed' ? conclusion : null,
    steps: conclusion === 'success'
      ? [{ name: stepName, status: 'completed', conclusion: 'success' }]
      : conclusion === 'skipped'
        ? []
        : [{ name: stepName, status, conclusion: status === 'completed' ? conclusion : null }],
  });
  return {
    runs: { workflow_runs: [run] },
    jobs: {
      total_count: totalCount,
      jobs: [
        job(142657117100, 'scope', 'Classify the exact PR or main-push change', 'success'),
        job(142657117101, 'instruction-check', 'Verify canonical repository instruction graph', instructionConclusion),
        job(142657117102, 'workflow-check', 'Validate workflow taxonomy and references', workflowConclusion),
        job(142657117103, 'rust-check', 'Verify Rust and Acceptance Gates', rustConclusion),
        job(142657117104, 'tooling-check', 'Verify repository tooling Gates', toolingConclusion),
        job(142657117116, 'web-tests', 'Verify Web and design Gates', webTestsConclusion),
        job(142660747614, 'web-check', 'Enforce applicable Quality results at the stable check name', webCheckConclusion),
        ...extraJobs,
      ],
    },
  };
}

function makeMockGithubRequest(routes) {
  const calls = [];
  const fn = async (apiPath) => {
    calls.push(apiPath);
    if (Object.prototype.hasOwnProperty.call(routes, apiPath)) {
      const value = routes[apiPath];
      return typeof value === 'function' ? await value(apiPath) : value;
    }
    if (apiPath.startsWith('/repos/'+REPO+'/actions/workflows/ci-quality.yml/runs?branch=main&event=push&')) {
      return {workflow_runs:[{id:1,repository:{full_name:REPO},event:'push',head_branch:'main',
        path:'.github/workflows/ci-quality.yml',created_at:'2026-01-01T00:00:00Z',head_sha:SHA_ANCESTOR}]};
    }
    if (apiPath === '/repos/'+REPO+'/git/trees/'+SHA_ANCESTOR) return {truncated:false,tree:[]};
    return { workflow_runs: [] };
  };
  fn.calls = calls;
  return fn;
}

// ============================================================================
// SC-01: Canonical schema, validators, deduplication, lineage, fail-closed
// ============================================================================
async function testSc01ContractAndValidators() {
  const query = {
    repository: REPO,
    target_sha: SHA_4837,
    stage: 'pr',
    issue_number: 4837,
  };
  assert.equal(validateEvidenceQuery(query).ok, true);
  assert.equal(validateEvidenceQuery({ ...query, target_sha: 'short' }).ok, false);
  assert.equal(validateEvidenceQuery({ ...query, repository: 'invalid' }).ok, false);
  assert.equal(validateEvidenceQuery({ ...query, stage: 'unknown' }).ok, false);

  // Valid workflow.execution, job.execution, gate.execution (attested: true),
  // case.result, e2e.result, deployment.attestation, source.observation, agent_store.observation.
  const wf1 = buildEvidence({
    kind: 'workflow.execution',
    subject: { repository: REPO, sha: SHA_4837, kind: 'workflow_run', id: '46651574636:1' },
    producer: 'ci-quality',
    source: {
      kind: 'github.workflow_run',
      locator: {
        repository: REPO,
        workflow_path: '.github/workflows/ci-quality.yml',
        event: 'pull_request',
        head_sha: SHA_4837,
        run_id: 46651574636,
        run_attempt: 1,
      },
    },
    relation: { kind: 'exact_target', target_sha: SHA_4837 },
    observed_at: '2026-12-01T10:01:00Z',
    query,
    payload: {
      workflow_name: 'CI / Quality Gate',
      workflow_path: '.github/workflows/ci-quality.yml',
      event: 'pull_request',
      head_sha: SHA_4837,
      run_id: 46651574636,
      run_attempt: 1,
      status: 'completed',
      conclusion: 'success',
    },
  });
  // Repeated readback at a later observed_at produces the EXACT same evidence_id.
  const wf1Repeat = buildEvidence({
    ...wf1,
    observed_at: '2026-12-01T12:34:56Z',
    query,
  });
  assert.equal(wf1.evidence_id, wf1Repeat.evidence_id,
    'identical readbacks at different timestamps must deduplicate');

  // Newer attempt produces a DISTINCT evidence_id.
  const wfAttempt2 = buildEvidence({
    kind: 'workflow.execution',
    subject: { repository: REPO, sha: SHA_4837, kind: 'workflow_run', id: '46651574636:2' },
    producer: 'ci-quality',
    source: {
      kind: 'github.workflow_run',
      locator: { ...wf1.source.locator, run_attempt: 2 },
    },
    relation: { kind: 'exact_target', target_sha: SHA_4837 },
    observed_at: '2026-12-01T10:05:00Z',
    query,
    payload: { ...wf1.payload, run_attempt: 2, status: 'completed', conclusion: 'failure' },
  });
  assert.notEqual(wf1.evidence_id, wfAttempt2.evidence_id,
    'newer attempts must remain distinct');

  // Contradiction detection: same run+attempt with conflicting conclusions.
  const wf1Conflict = buildEvidence({
    ...wf1,
    payload: { ...wf1.payload, conclusion: 'failure' },
    observed_at: '2026-12-01T10:06:00Z',
    query,
  });
  const contradictions = detectContradictions([wf1, wf1Conflict]);
  assert.equal(contradictions.length, 1, 'conflicting outcomes on same identity must be flagged explicitly');

  // Valid attested gate.execution vs rejected unattested gate.execution.
  const validGate = buildEvidence({
    kind: 'gate.execution',
    subject: { repository: REPO, sha: SHA_4837, kind: 'workflow_job', id: '142657117116' },
    producer: 'web-test-unit',
    source: {
      kind: 'github.workflow_step',
      locator: {
        repository: REPO,
        workflow_path: '.github/workflows/ci-quality.yml',
        event: 'pull_request',
        head_sha: SHA_4837,
        run_id: 46651574636,
        run_attempt: 1,
        job_id: 142657117116,
        job_name: 'web-tests',
        step_name: 'Verify Web and design Gates',
      },
    },
    relation: { kind: 'exact_target', target_sha: SHA_4837 },
    observed_at: '2026-12-01T10:01:00Z',
    query,
    payload: {
      gate_id: 'web-test-unit',
      head_sha: SHA_4837,
      run_id: 46651574636,
      run_attempt: 1,
      job_id: 142657117116,
      step_name: 'Verify Web and design Gates',
      status: 'completed',
      conclusion: 'success',
      attested: true,
    },
  });
  assert.equal(validateEvidence(validGate, query).ok, true);
  assert.equal(validateEvidence({ ...validGate, payload: { ...validGate.payload, attested: false } }, query).ok, false,
    'cannot mint gate.execution without attested === true');

  // Authenticated lineage distinguishes subject SHA from target SHA.
  const lineageObs = buildEvidence({
    kind: 'case.result',
    subject: { repository: REPO, sha: SHA_ANCESTOR, kind: 'case', id: 'CASE-01' },
    producer: 'acceptance-case-readback',
    source: {
      kind: 'github.case_receipt',
      locator: { repository: REPO, receipt_kind: 'case_readback_v1', head_sha: SHA_ANCESTOR, run_id: 900, run_attempt: 1 },
    },
    relation: {
      kind: 'authenticated_lineage',
      target_sha: SHA_4837,
      authenticated: true,
      proof: 'git merge-base --is-ancestor verified',
    },
    observed_at: '2026-12-01T10:01:00Z',
    query,
    payload: { receipt_kind: 'case_readback_v1', status: 'pass', case_id: 'CASE-01', source_sha: SHA_ANCESTOR },
  });
  assert.equal(validateEvidence(lineageObs, query).ok, true);
  // Reject relabeling ancestor SHA as exact_target.
  const relabeled = { ...lineageObs, relation: { kind: 'exact_target', target_sha: SHA_4837 } };
  relabeled.evidence_id = computeEvidenceId(relabeled);
  assert.equal(validateEvidence(relabeled, query).ok, false,
    'must never relabel descendant/ancestor SHA as exact_target');
  // Reject unauthenticated lineage.
  const unauthLineage = { ...lineageObs, relation: { kind: 'authenticated_lineage', target_sha: SHA_4837, authenticated: false, proof: 'guess' } };
  unauthLineage.evidence_id = computeEvidenceId(unauthLineage);
  assert.equal(validateEvidence(unauthLineage, query).ok, false);

  // Reject malformed / unsupported / forged / wrong-repo / wrong-SHA / secret-key / oversized inputs.
  const invalidCases = [
    ['unsupported kind', { ...wf1, kind: 'model.claim' }],
    ['forged verdict flag', { ...wf1, establishes_sc_verdict: true }],
    ['wrong repository', { ...wf1, subject: { ...wf1.subject, repository: 'attacker/nession' } }],
    ['wrong head_sha vs query', {
      ...wf1,
      subject: { ...wf1.subject, sha: SHA_OTHER },
      source: { ...wf1.source, locator: { ...wf1.source.locator, head_sha: SHA_OTHER } },
      payload: { ...wf1.payload, head_sha: SHA_OTHER },
    }],
    ['attempt mismatch payload vs locator', { ...wf1, payload: { ...wf1.payload, run_attempt: 9 } }],
    ['forged evidence_id', { ...wf1, evidence_id: 'ev1:' + '0'.repeat(64) }],
    ['secret-like payload key', { ...wf1, payload: { ...wf1.payload, auth_token: 'ghs_leak' } }],
    ['in_progress with non-null conclusion', { ...wf1, payload: { ...wf1.payload, status: 'in_progress', conclusion: 'success' } }],
    ['oversized payload', { ...wf1, payload: { ...wf1.payload, blob: 'x'.repeat(MAX_EVIDENCE_PAYLOAD_BYTES + 10) } }],
  ];
  for (const [label, candidate] of invalidCases) {
    assert.equal(validateEvidence(candidate, query).ok, false, 'must reject: ' + label);
  }

  // Registry rejects duplicate IDs and invalid IDs.
  const reg = createEvidenceRegistry();
  reg.register({ id: 'test.one', supports: () => true, collect: async () => ({ status: 'collected', evidence: [] }) });
  assert.throws(() => reg.register({ id: 'test.one', supports: () => true, collect: async () => ({}) }),
    /duplicate evidence provider/);
  assert.throws(() => reg.register({ id: 'BAD ID', supports: () => true, collect: async () => ({}) }),
    /invalid evidence provider id/);
}

// ============================================================================
// SC-02: #4837 regression (WITHOUT added mapping) + unrelated source-only PR
//        + single shared snapshot dedup + missing/skipped/failed/timeout/pagination
// ============================================================================
async function testSc02RegressionAndGenericCollection() {
  const snap4837 = makeQualitySnapshot(SHA_4837, {
    runId: 46651574636,
    attempt: 1,
    webTestsConclusion: 'success',
    webCheckConclusion: 'success',
    rustConclusion: 'skipped',
    toolingConclusion: 'skipped',
  });
  const qRunsUrl = '/repos/' + REPO + '/actions/workflows/ci-quality.yml/runs?head_sha=' + SHA_4837 + '&event=pull_request&per_page=25';
  const qJobsUrl = '/repos/' + REPO + '/actions/runs/46651574636/attempts/1/jobs?per_page=100';
  const mockReq = makeMockGithubRequest({
    [qRunsUrl]: snap4837.runs,
    [qJobsUrl]: snap4837.jobs,
  });

  // Original #4837 SC-02 text WITHOUT any "SC -> scenario mapping" prose!
  const context4837 = {
    issue: { number: 4837 },
    stage: 'pr',
    target_ref: SHA_4837,
    requirement_body: '## Success Criteria\n- [ ] SC-02 SessionItem relative timestamp updates cleanly without stale text.',
    criteria: [{
      criterion: 'SC-02',
      stage: 'pr',
      text: 'SessionItem relative timestamp updates cleanly without stale text.',
    }],
  };
  await populateCanonicalEvidence(context4837, { requestJson: mockReq });

  assert.equal(context4837.evidence_collection.schema_version, EVIDENCE_SCHEMA_VERSION);
  assert.equal(validateEvidenceCollection(context4837.evidence_collection).ok, true);
  assert.equal(context4837.pr_web_quality?.status, 'pass',
    '#4837 SC-02 without special SC mapping must still expose pr_web_quality');
  assert.equal(validWebQualityReceipt(context4837.pr_web_quality.receipt, SHA_4837), true);
  assert.equal(context4837.pr_web_quality.receipt.run_id, 46651574636);
  assert.equal(context4837.pr_web_quality.receipt.web_tests_job_id, 142657117116);
  assert.equal(context4837.pr_web_quality.receipt.web_check_job_id, 142660747614);
  assert.equal(context4837.pr_required_quality?.status, 'pass');
  assert.ok(Array.isArray(context4837.pr_web_quality.derived_from_evidence_ids));
  assert.ok(context4837.pr_web_quality.derived_from_evidence_ids.length > 0);

  // Verify single shared authenticated snapshot: ci-quality.yml runs and jobs each fetched ONCE!
  assert.equal(mockReq.calls.filter((p) => p === qRunsUrl).length, 1,
    'ci-quality.yml runs must be fetched exactly once via shared reader cache');
  assert.equal(mockReq.calls.filter((p) => p === qJobsUrl).length, 1,
    'ci-quality.yml jobs must be fetched exactly once via shared reader cache');
  assert.ok(context4837.evidence_collection.diagnostics.reader.cache_hits >= 2,
    'ci.pr-ci-triad must reuse the cached ci-quality.yml runs/jobs snapshot');

  // acceptanceModelView exposes evidence_summary AND pr_required_quality/pr_web_quality
  // without any special Issue prose!
  const modelView4837 = acceptanceModelView(context4837);
  assert.ok(modelView4837.evidence_summary, 'evidence_summary must be present in model view');
  assert.equal(modelView4837.pr_web_quality?.status, 'pass');
  assert.equal(modelView4837.pr_required_quality?.status, 'pass');
  assert.ok(modelView4837.evidence_summary.facts.some((f) =>
    f.kind === 'job.execution' && f.producer === 'ci-quality/web-tests' && f.facts.conclusion === 'success'));
  assert.ok(modelView4837.evidence_summary.facts.some((f) =>
    f.kind === 'job.execution' && f.producer === 'ci-quality/rust-check' && f.facts.conclusion === 'skipped'));

  // Ordinary unrelated source-only PR fixture (no Web/Rust/Tooling keywords at all).
  const sourceOnlySnap = makeQualitySnapshot(SHA_OTHER, {
    runId: 99001,
    attempt: 1,
    webTestsConclusion: 'skipped',
    rustConclusion: 'skipped',
    toolingConclusion: 'success',
  });
  const srcRunsUrl = '/repos/' + REPO + '/actions/workflows/ci-quality.yml/runs?head_sha=' + SHA_OTHER + '&event=pull_request&per_page=25';
  const srcJobsUrl = '/repos/' + REPO + '/actions/runs/99001/attempts/1/jobs?per_page=100';
  const srcReq = makeMockGithubRequest({
    [srcRunsUrl]: sourceOnlySnap.runs,
    [srcJobsUrl]: sourceOnlySnap.jobs,
  });
  const sourceOnlyCtx = {
    issue: { number: 9999 },
    stage: 'pr',
    target_ref: SHA_OTHER,
    requirement_body: '## Success Criteria\n- [ ] SC-01 Documentation accurately names the config field.',
    criteria: [{ criterion: 'SC-01', stage: 'pr', text: 'Documentation accurately names the config field.' }],
  };
  await populateCanonicalEvidence(sourceOnlyCtx, { requestJson: srcReq });
  const srcView = acceptanceModelView(sourceOnlyCtx);
  assert.equal(srcView.pr_required_quality?.status, 'pass');
  assert.equal(srcView.pr_tooling_quality?.status, 'pass');
  assert.equal(srcView.pr_web_quality?.status, 'fail', 'skipped web-tests is never execution proof');
  assert.equal(srcView.pr_rust_quality?.status, 'pending', 'skipped rust-check is inapplicable, not failure');
  // Crucially: source-only SC does NOT acquire a Web execution obligation!
  const srcProposal = {
    criteria: [{ criterion: 'SC-01', result: 'Pass', evidence: [{ type: 'file', value: 'docs/config.md' }] }],
  };
  assert.equal(enforcePrWebQuality(sourceOnlyCtx, srcProposal).criteria[0].result, 'Pass',
    'skipped unrelated web-tests must never block a source-only SC');
  assert.equal(enforcePrRustQuality(sourceOnlyCtx, srcProposal).criteria[0].result, 'Pass',
    'skipped unrelated rust-check must never block a source-only SC');
  assert.equal(enforcePrRequiredQuality(sourceOnlyCtx, srcProposal).criteria[0].result, 'Pass');

  // Pagination truncation & wrong-attempt & missing & failed distinctions.
  const paginatedSnap = makeQualitySnapshot(SHA_4837, { totalCount: 100 });
  const pagRes = await collectCanonicalEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'pr' },
    { requestJson: makeMockGithubRequest({ [qRunsUrl]: paginatedSnap.runs, [qJobsUrl]: paginatedSnap.jobs }) }
  );
  const pagProv = pagRes.collection.providers.find((p) => p.provider_id === 'ci.pr-quality');
  assert.equal(pagProv.status, 'partial');
  assert.equal(pagProv.coverage.pagination_limit_hit, true);
  assert.equal(pagRes.legacyPrViews.pr_required_quality.status, 'pending');

  const fullAttempt = makeQualitySnapshot(SHA_4837);
  const named = fullAttempt.jobs.jobs;
  const extra = Array.from({length:95}, (_,i) => ({...named[0], id:5000+i, name:'matrix-' + i}));
  const allJobs = [...extra, ...named];
  const manyRoutes = {
    [qRunsUrl]: fullAttempt.runs,
    [qJobsUrl]: {total_count:allJobs.length, jobs:allJobs.slice(0,100)},
    [qJobsUrl+'&page=2']: {total_count:allJobs.length, jobs:allJobs.slice(100)},
  };
  const many = await collectCanonicalEvidence(
    {repository:REPO, target_sha:SHA_4837, stage:'pr'}, {requestJson:makeMockGithubRequest(manyRoutes)});
  assert.equal(many.collection.providers.find(p => p.provider_id === 'ci.pr-quality').status,'collected');
  assert.equal(many.legacyPrViews.pr_required_quality.status,'pass');
  assert.equal(many.legacyPrViews.pr_web_quality.status,'pass');

  const wrongAttemptSnap = makeQualitySnapshot(SHA_4837, { attempt: 2, jobAttempt: 1 });
  const wrongAttemptJobsUrl = '/repos/' + REPO + '/actions/runs/46651574636/attempts/2/jobs?per_page=100';
  const waRes = await collectCanonicalEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'pr' },
    { requestJson: makeMockGithubRequest({ [qRunsUrl]: wrongAttemptSnap.runs, [wrongAttemptJobsUrl]: wrongAttemptSnap.jobs }) }
  );
  assert.equal(waRes.legacyPrViews.pr_required_quality.status, 'pending');
  assert.equal(waRes.legacyPrViews.pr_web_quality.status, 'pending');

  const failedSnap = makeQualitySnapshot(SHA_4837, { runConclusion: 'failure', webTestsConclusion: 'failure', webCheckConclusion: 'failure' });
  const failRes = await collectCanonicalEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'pr' },
    { requestJson: makeMockGithubRequest({ [qRunsUrl]: failedSnap.runs, [qJobsUrl]: failedSnap.jobs }) }
  );
  assert.equal(failRes.legacyPrViews.pr_required_quality.status, 'fail');
  assert.equal(failRes.legacyPrViews.pr_web_quality.status, 'fail');
  assert.ok(failRes.collection.evidence.some((e) =>
    e.kind === 'job.execution' && e.producer === 'ci-quality/web-tests' && e.payload.conclusion === 'failure'),
    'failed execution evidence must remain visible');

  // Provider timeout & failure isolation: one failing/timing-out provider never
  // suppresses independent valid results from other providers!
  const isoReg = createEvidenceRegistry();
  isoReg
    .register({
      id: 'test.slow-timeout',
      supports: () => true,
      collect: async () => new Promise((resolve) => setTimeout(() => resolve({ status: 'collected', evidence: [] }), 500)),
    })
    .register({
      id: 'test.throwing',
      supports: () => true,
      collect: async () => { throw new Error('simulated 503 API error'); },
    })
    .register({
      id: 'test.invalid-output',
      supports: () => true,
      collect: async () => ({ status: 'collected', evidence: [{ kind: 'forged.kind' }] }),
    })
    .register({
      id: 'test.healthy',
      supports: () => true,
      collect: async (q) => ({
        status: 'collected',
        evidence: [buildEvidence({
          kind: 'source.observation',
          subject: { repository: q.repository, sha: q.target_sha, kind: 'commit', id: q.target_sha },
          producer: 'healthy-provider',
          source: { kind: 'git.object', locator: { repository: q.repository, sha: q.target_sha } },
          relation: { kind: 'exact_target', target_sha: q.target_sha },
          observed_at: '2026-12-01T10:00:00Z',
          query: q,
          payload: { observation_type: 'commit_present', status: 'verified' },
        })],
      }),
    });
  const isoCollection = await collectEvidence(
    isoReg,
    { repository: REPO, target_sha: SHA_4837, stage: 'pr' },
    createTrustedReadContext(),
    { limits: { provider_timeout_ms: 40, overall_budget_ms: 5000, max_concurrency: 4 } }
  );
  assert.equal(isoCollection.providers.find((p) => p.provider_id === 'test.slow-timeout').status, 'unavailable');
  assert.equal(isoCollection.providers.find((p) => p.provider_id === 'test.throwing').status, 'error');
  assert.equal(isoCollection.providers.find((p) => p.provider_id === 'test.invalid-output').status, 'error');
  assert.equal(isoCollection.providers.find((p) => p.provider_id === 'test.healthy').status, 'collected');
  assert.equal(isoCollection.evidence.length, 1, 'healthy provider result must survive sibling timeout/error/invalid');
}

// ============================================================================
// SC-02/SC-05: native macOS 30x lane at a non-first exact Quality attempt
// ============================================================================
// General regression distilled from #4797's merged PR head: the Quality run
// was rerun after a lost macOS runner, so the native job lives in attempt 2.
// The repeat step runs the isolated process-discovery fixture 30 times and
// stops at the first failure; its success conclusion is the 30/30
// first-attempt evidence, and the raw first-attempt log remains addressable
// at run NATIVE_RUN_ID / attempt 2 / job NATIVE_JOB_ID. The provider and the
// bounded model view must preserve that original attempt and expose the
// job/step facts without borrowing attempt 1 or rewriting a failure.
async function testSc02NativeMacosAttemptRegression() {
  const nativeJob = {
    id: NATIVE_JOB_ID,
    run_id: NATIVE_RUN_ID,
    run_attempt: NATIVE_RUN_ATTEMPT,
    name: 'native-macos-check',
    status: 'completed',
    conclusion: 'success',
    steps: [
      { name: 'Native macOS process-discovery regression (release)', status: 'completed', conclusion: 'success' },
      { name: NATIVE_REPEAT_STEP, status: 'completed', conclusion: 'success' },
    ],
  };
  const snap = makeQualitySnapshot(SHA_NATIVE, {
    runId: NATIVE_RUN_ID,
    attempt: NATIVE_RUN_ATTEMPT,
    totalCount: 8,
    webTestsConclusion: 'success',
    rustConclusion: 'success',
    toolingConclusion: 'success',
    instructionConclusion: 'success',
    workflowConclusion: 'success',
    webCheckConclusion: 'success',
    extraJobs: [nativeJob],
  });
  const runsUrl = '/repos/' + REPO + '/actions/workflows/ci-quality.yml/runs?head_sha=' + SHA_NATIVE + '&event=pull_request&per_page=25';
  const jobsUrl = '/repos/' + REPO + '/actions/runs/' + NATIVE_RUN_ID + '/attempts/' + NATIVE_RUN_ATTEMPT + '/jobs?per_page=100';
  const res = await collectCanonicalEvidence(
    { repository: REPO, target_sha: SHA_NATIVE, stage: 'pr' },
    { requestJson: makeMockGithubRequest({ [runsUrl]: snap.runs, [jobsUrl]: snap.jobs }) }
  );

  const native = res.collection.evidence.find((e) =>
    e.kind === 'job.execution' && e.producer === 'ci-quality/native-macos-check');
  assert.ok(native, 'native-macos-check job evidence must be collected from the exact attempt');
  assert.equal(native.payload.run_id, NATIVE_RUN_ID);
  assert.equal(native.payload.run_attempt, NATIVE_RUN_ATTEMPT,
    'the original rerun attempt must be preserved, not rewritten to attempt 1');
  assert.equal(native.payload.job_id, NATIVE_JOB_ID);
  assert.equal(native.payload.conclusion, 'success');
  assert.equal(native.payload.steps.find((s) => s.name === NATIVE_REPEAT_STEP)?.conclusion, 'success',
    'the 30x first-attempt repeat step must be visible as successful');

  // The bounded model view (not only the internal collection) must expose the
  // exact attempt/job/step facts a native SC verdict depends on.
  const view = acceptanceModelView({
    issue: { number: 4797 },
    stage: 'pr',
    target_ref: SHA_NATIVE,
    requirement_body: '## Success Criteria\n- [ ] SC-02 native macOS first-attempt passes.',
    criteria: [{
      criterion: 'SC-02', stage: 'pr',
      text: 'Candidate has 30/30 isolated first-attempt passes on native macOS, successful exact-head native-macos-check.',
    }],
    evidence_collection: res.collection,
  });
  const fact = view.evidence_summary.facts.find((f) =>
    f.kind === 'job.execution' && f.facts?.job_name === 'native-macos-check');
  assert.ok(fact, 'evidence_summary must expose the native-macos-check job');
  assert.equal(fact.facts.run_attempt, NATIVE_RUN_ATTEMPT);
  assert.equal(fact.facts.job_id, NATIVE_JOB_ID);
  assert.equal(fact.facts.steps.find((s) => s.name === NATIVE_REPEAT_STEP)?.conclusion, 'success');

  // A failed repeat step remains a failure fact and is never rewritten or
  // recovered from an earlier successful attempt.
  const failedNative = {
    ...nativeJob,
    conclusion: 'failure',
    steps: nativeJob.steps.map((s) =>
      s.name === NATIVE_REPEAT_STEP ? { ...s, conclusion: 'failure' } : s),
  };
  const failedSnap = makeQualitySnapshot(SHA_NATIVE, {
    runId: NATIVE_RUN_ID,
    attempt: NATIVE_RUN_ATTEMPT,
    totalCount: 8,
    runConclusion: 'failure',
    extraJobs: [failedNative],
  });
  const failedRes = await collectCanonicalEvidence(
    { repository: REPO, target_sha: SHA_NATIVE, stage: 'pr' },
    { requestJson: makeMockGithubRequest({ [runsUrl]: failedSnap.runs, [jobsUrl]: failedSnap.jobs }) }
  );
  const failedNativeEvidence = failedRes.collection.evidence.find((e) =>
    e.kind === 'job.execution' && e.producer === 'ci-quality/native-macos-check');
  assert.ok(failedNativeEvidence);
  assert.equal(failedNativeEvidence.payload.conclusion, 'failure');
  assert.equal(failedNativeEvidence.payload.steps.find((s) => s.name === NATIVE_REPEAT_STEP)?.conclusion, 'failure',
    'a failed 30x step must stay a failure, never become a borrowed Pass');
}

// ============================================================================
// SC-03: Compatibility projections (PR + post-merge) & adversarial Pass rejection
// ============================================================================
async function testSc03CompatibilityAndAdversarialGuards() {
  // The compatibility envelope is a projection of typed provider receipts,
  // not a second collection path. It must preserve each receipt's own SHA.
  const postMergeArgs = {
    directRuns: [{
      id: 7001, run_attempt: 1, name: 'CI / Quality Gate',
      path: '.github/workflows/ci-quality.yml', event: 'push',
      head_sha: SHA_4837, status: 'completed', conclusion: 'success',
    }],
    verifiedCaseReceipts: [{
      kind: 'case_readback_v1', case_id: 'CASE-42', head_sha: SHA_4837,
      run_id: 7002, run_attempt: 1, status: 'pass',
    }],
    selectedRunReceipts: [{
      kind: 'e2e_selected_run_v1', head_sha: SHA_ANCESTOR,
      run_id: 7003, run_attempt: 1, status: 'completed', conclusion: 'success',
    }],
    deploymentAttestationReceipts: [{
      environment: 'staging-01', revision: SHA_4837, head_sha: SHA_4837,
      rollout_status: 'healthy', status: 'attested', run_id: 7004, run_attempt: 1,
    }],
    verifiedAgentTelemetryRecords: [{
      run_id: 7005, head_sha: SHA_4837, status: 'verified',
    }],
  };
  const legacy = buildLegacyCiEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge', issue_number: 4859 },
    postMergeArgs);
  assert.equal(legacy.kind, 'acceptance_ci_evidence');
  assert.equal(legacy.target_sha, SHA_4837);
  assert.equal(legacy.direct_runs[0].id, 7001);
  assert.equal(legacy.verified_case_receipts[0].case_id, 'CASE-42');
  assert.equal(legacy.e2e_selected_run_receipts[0].head_sha, SHA_ANCESTOR,
    'historical E2E receipt must retain its own source SHA');
  assert.equal(legacy.deployment_attestation_receipts[0].environment, 'staging-01');
  assert.equal(legacy.verified_agent_telemetry_records[0].run_id, 7005);

  // A Case/E2E receipt without its own authenticated subject SHA is skipped,
  // never silently attributed to the query target.
  const missingShaErrors = [];
  const missingShaCase = caseReceiptEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' }, {},
    [{ kind: 'case_readback_v1', case_id: 'CASE-9', run_id: 7010,
      run_attempt: 1, status: 'pass' }], missingShaErrors);
  assert.equal(missingShaCase.length, 0,
    'receipt without subject SHA must not be attributed to the target');
  assert.ok(missingShaErrors.some((error) => /without authenticated head_sha/.test(error)));
  const missingShaE2eErrors = [];
  const missingShaE2e = e2eReceiptEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' }, {}, 'selected',
    [{ kind: 'e2e_selected_run_v1', run_id: 7011, run_attempt: 1 }], missingShaE2eErrors);
  assert.equal(missingShaE2e.length, 0);
  assert.ok(missingShaE2eErrors.some((error) => /without authenticated head_sha/.test(error)));
  // Only a proven ancestor becomes an authenticated_lineage observation.
  const rawAncestry = [
    { ancestor_sha: SHA_ANCESTOR, is_ancestor: true, verified_by: 'git-merge-base' },
    { ancestor_sha: SHA_OTHER, is_ancestor: false, verified_by: 'git-merge-base' },
  ];
  const ancestryFacts = ancestryEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' }, {},
    { sourceAncestry: rawAncestry, targetMergeProof: null });
  assert.equal(ancestryFacts.length, 1,
    'a non-ancestor must not be projected as authenticated lineage');
  assert.equal(ancestryFacts[0].relation.kind, 'authenticated_lineage');
  assert.equal(ancestryFacts[0].payload.ancestor_sha, SHA_ANCESTOR);

  // A receipt with a SHA but no observed outcome is not turned into an
  // 'observed' authoritative fact.
  const missingOutcomeErrors = [];
  const missingOutcome = e2eReceiptEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' }, {}, 'selected',
    [{ kind: 'e2e_selected_run_v1', head_sha: SHA_4837, run_id: 7013, run_attempt: 1 }],
    missingOutcomeErrors);
  assert.equal(missingOutcome.length, 0);
  assert.ok(missingOutcomeErrors.some((error) => /without authenticated head_sha\/outcome/.test(error)));

  // A Not Required receipt carries its own subject SHA and the authenticated
  // plan decision; it is a distinct observation, never a fabricated run.
  const notRequiredErrors = [];
  const notRequired = e2eReceiptEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' }, {}, 'not_required',
    [{ kind: 'verified_e2e_not_required', sha: SHA_4837, run_id: 7014,
      run_attempt: 1, plan_mode: 'not-required' }], notRequiredErrors);
  assert.equal(notRequiredErrors.length, 0);
  assert.equal(notRequired.length, 1);
  assert.equal(notRequired[0].kind, 'e2e.result');
  assert.equal(notRequired[0].payload.mode, 'not_required');
  assert.equal(notRequired[0].payload.status, 'not-required');
  assert.equal(notRequired[0].subject.sha, SHA_4837);
  // A Not Required receipt that lost its own plan decision is not inferred.
  const notRequiredNoDecisionErrors = [];
  const notRequiredNoDecision = e2eReceiptEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' }, {}, 'not_required',
    [{ kind: 'verified_e2e_not_required', sha: SHA_4837, run_id: 7015,
      run_attempt: 1 }], notRequiredNoDecisionErrors);
  assert.equal(notRequiredNoDecision.length, 0);
  assert.ok(notRequiredNoDecisionErrors.length > 0);

  // Deployment attestation subject is the attested source revision, not the
  // workflow run head; environment/revision/status come from the receipt.
  const deployReceipt = { environment_id: 'staging-01', source_sha: SHA_4837,
    status: 'Attested', gitops_revision: SHA_OTHER, run_id: 7016, run_attempt: 2 };
  const deployFacts = deploymentEvidence(
    { repository: REPO, target_sha: SHA_OTHER, stage: 'post-merge' }, {},
    [deployReceipt], () => true);
  assert.equal(deployFacts.length, 1);
  assert.equal(deployFacts[0].subject.sha, SHA_4837);
  assert.equal(deployFacts[0].relation.kind, 'authenticated_lineage');
  assert.match(deployFacts[0].relation.proof, /is-ancestor/);
  assert.equal(deployFacts[0].payload.environment, 'staging-01');
  assert.equal(deployFacts[0].payload.revision, SHA_OTHER);
  // An unproven revision is not related evidence.
  const deployNonAncestor = deploymentEvidence(
    { repository: REPO, target_sha: SHA_OTHER, stage: 'post-merge' }, {},
    [deployReceipt], () => false);
  assert.equal(deployNonAncestor.length, 0);
  const deployNoRevision = deploymentEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' }, {},
    [{ environment_id: 'staging-01', source_sha: SHA_4837, status: 'Attested' }]);

  // Lane admission is an E2E observation bound to the authenticated run
  // attempt; a missing conclusion is not filled from the query or a default.
  const laneFacts = laneAdmissionEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' }, {},
    [{ head_sha: SHA_4837, run_id: 7017, run_attempt: 1, event: 'schedule',
      workflow_name: 'E2E / Staging Lanes',
      workflow_path: '.github/workflows/e2e-staging-lanes.yml',
      run_status: 'completed', run_conclusion: 'success',
      admitted: ['staging-01'],
      lanes: [{ environment_id: 'staging-01', decision: 'ADMIT' }] }]);
  assert.equal(laneFacts.length, 1);
  assert.equal(laneFacts[0].kind, 'e2e.result');
  assert.equal(laneFacts[0].payload.mode, 'staging_lane_admission');
  assert.equal(laneFacts[0].payload.status, 'success');
  assert.deepEqual(laneFacts[0].payload.admitted, ['staging-01']);
  const laneNoConclusion = laneAdmissionEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' }, {},
    [{ head_sha: SHA_4837, run_id: 7018, run_attempt: 1, event: 'schedule',
      workflow_path: '.github/workflows/e2e-staging-lanes.yml' }]);
  assert.equal(laneNoConclusion.length, 0);
  // A lane admission at an unrelated SHA is not projected as lineage.
  const laneNonAncestor = laneAdmissionEvidence(
    { repository: REPO, target_sha: SHA_OTHER, stage: 'post-merge' }, {},
    [{ head_sha: SHA_4837, run_id: 7019, run_attempt: 1, event: 'schedule',
      workflow_path: '.github/workflows/e2e-staging-lanes.yml',
      run_status: 'completed', run_conclusion: 'success' }], () => false);
  assert.equal(laneNonAncestor.length, 0);
  const laneAncestor = laneAdmissionEvidence(
    { repository: REPO, target_sha: SHA_OTHER, stage: 'post-merge' }, {},
    [{ head_sha: SHA_4837, run_id: 7020, run_attempt: 1, event: 'schedule',
      workflow_path: '.github/workflows/e2e-staging-lanes.yml',
      run_status: 'completed', run_conclusion: 'success' }], () => true);
  assert.equal(laneAncestor.length, 1);
  assert.equal(laneAncestor[0].relation.kind, 'authenticated_lineage');

  // A receipt with its own ancestor SHA stays authenticated lineage and its
  // proof names run/attempt/case identity.
  const lineageCase = caseReceiptEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' }, {},
    [{ kind: 'case_readback_v1', case_id: 'CASE-9', head_sha: SHA_ANCESTOR,
      run_id: 7012, run_attempt: 2, status: 'pass' }], []);
  assert.equal(lineageCase.length, 1);
  assert.equal(lineageCase[0].relation.kind, 'authenticated_lineage');
  assert.match(lineageCase[0].relation.proof, /run=7012; attempt=2; case=CASE-9/);

  // Legacy compatibility projection must not reintroduce the retired bridge
  // defaults: missing attempt/event stay absent/empty, never 1/push.
  const inferred = buildLegacyCiEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' },
    { directRuns: [{ id: 7009, name: 'CI', path: '.github/workflows/ci.yml',
      head_sha: SHA_4837, status: 'completed', conclusion: 'success' }] });
  assert.equal(inferred.direct_runs[0].run_attempt, null,
    'missing run_attempt must not default to 1');
  assert.equal(inferred.direct_runs[0].event, '',
    'missing event must not default to push');
  const empty = buildLegacyCiEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' }, {});
  assert.deepEqual(empty.direct_runs, []);
  assert.equal(empty.pull_requests.length, 0);

  // Every historical binding receipt must survive the compatibility projection
  // under its legacy envelope key; a renamed normalizer argument may never
  // silently drop a collected receipt.
  for (const binding of SOURCE_BINDINGS) {
    const marker = { binding_id: binding.id };
    const built = buildLegacyCiEvidence(
      { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' },
      { [binding.field]: marker });
    const legacyKey = COMPAT_OUTPUT_ALIASES[binding.field] ?? binding.field;
    assert.deepEqual(built[legacyKey], marker,
      'legacy compatibility field dropped: ' + binding.field + ' -> ' + legacyKey);
  }

  // Source providers read one shared exact-SHA snapshot. No issue number is
  // present here, so historical bindings are correctly skipped.
  const snapRunsUrl = '/repos/' + REPO + '/actions/runs?' + new URLSearchParams({
    head_sha: SHA_4837, per_page: '100', page: '1',
  }).toString();
  const snapRes = await collectCanonicalEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' },
    {
      requestJson: makeMockGithubRequest({
        ['/repos/' + REPO + '/commits/' + SHA_4837 + '/pulls?per_page=10']: [],
        [snapRunsUrl]: { workflow_runs: [{
          id: 7101, run_attempt: 1, name: 'CI / Quality Gate',
          path: '.github/workflows/ci-quality.yml', event: 'push',
          head_sha: SHA_4837, status: 'completed', conclusion: 'success',
        }] },
      }),
      workspace: null,
      metricsRoot: null,
    }
  );
  assert.equal(validateEvidenceCollection(snapRes.collection).ok, true);
  // Every default provider must consume the shared authenticated snapshot.
  // A provider that silently uses a separate token-bearing transport (or
  // crashes on an undefined variable) surfaces here instead of as an
  // untested error status.
  assert.deepEqual(snapRes.collection.providers
    .filter((p) => p.status === 'error')
    .map((p) => p.provider_id + ': ' + p.reason), [],
    'providers must not error under an empty authenticated snapshot');
  assert.equal(snapRes.collection.providers.find((p) => p.provider_id === 'ci.pr-quality').status, 'not_applicable');
  assert.ok(snapRes.collection.evidence.some((e) =>
    e.kind === 'workflow.execution' && e.producer === 'ci-actions' &&
    e.payload.head_sha === SHA_4837));
  assert.equal(snapRes.collection.compatibility.conflicts.length, 0);
  assert.ok(snapRes.legacyCiEvidence.direct_runs.some((run) => run.id === 7101),
    'the compatibility projection is derived from the authenticated provider snapshot');

  // The complete Issue object survives into the shared snapshot; labels drive
  // Full Regression policy and must not be erased by a body-only shortcut.
  const labelReader = {
    getJson: async () => ({ workflow_runs: [] }),
    issueBody: 'body',
    issue: { number: 4892, labels: [{ name: 'verification:full' }], body: 'body' },
    workspace: null,
    metricsRoot: null,
  };
  const labelContext = await sourceContext(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge', issue_number: 4892 },
    labelReader);
  assert.equal(labelContext.issue.labels?.[0]?.name, 'verification:full',
    'Issue labels must survive into provider source context');

  // The source manifest provider remains read-only and never execution proof.
  const manifestRegistry = createEvidenceRegistry().register(createSourceManifestProvider());
  const manifestRes = await collectCanonicalEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' },
    {
      registry: manifestRegistry,
      sourceManifest: { files: [{ branch: 'main', commit: SHA_4837,
        path: 'docs/architecture/evidence.md', sha256: 'e'.repeat(64) }] },
    }
  );
  assert.ok(manifestRes.collection.evidence.some((e) =>
    e.kind === 'source.observation' && e.authoritative === false),
    'staged source manifest entries must be marked authoritative: false');
  // A real staged manifest entry pins its own source commit and branch; the
  // acceptance target is never substituted for the source identity.
  const sourceCommit = SHA_ANCESTOR;
  const pinnedRes = await collectCanonicalEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' },
    {
      registry: manifestRegistry,
      sourceManifest: { entries: [{ criterion: 'SC-01', branch: 'prototype',
        sha: sourceCommit, path: 'demo-123/index.html', sha256: 'f'.repeat(64) }] },
    }
  );
  const pinned = pinnedRes.collection.evidence.find((e) => e.kind === 'source.observation');
  assert.ok(pinned, 'pinned source entry must produce an observation');
  assert.equal(pinned.subject.sha, sourceCommit,
    'pinned source identity must be its own commit, not the target');
  assert.equal(pinned.relation.kind, 'authenticated_lineage');
  assert.match(pinned.relation.proof, new RegExp('prototype@' + sourceCommit));
  const unpinnedRes = await collectCanonicalEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' },
    {
      registry: manifestRegistry,
      sourceManifest: { entries: [{ criterion: 'SC-01', branch: 'prototype',
        path: 'demo-123/index.html', sha256: 'f'.repeat(64) }] },
    }
  );
  assert.equal(unpinnedRes.collection.evidence.some((e) =>
    e.kind === 'source.observation'), false,
    'an unpinned source entry must be skipped, never attributed to the target');

  // Adversarial Pass rejection: skipped required Web job, wrong SHA, forged receipt, unrelated green workflow.
  const webSc = { criterion: 'SC-01', stage: 'pr', text: 'A deterministic integration test verifies Web rendering.' };
  const webBody = '## Success Criteria\n- [ ] SC-01 A deterministic integration test verifies Web rendering.\nweb-test-integration';
  const passProposal = {
    criteria: [{ criterion: 'SC-01', result: 'Pass', evidence: [{ type: 'file', value: 'web/src/App.tsx' }] }],
  };

  // Skipped web-tests cannot Pass an executable Web SC.
  assert.equal(enforcePrWebQuality({
    stage: 'pr', target_ref: SHA_4837, requirement_body: webBody, criteria: [webSc],
    pr_web_quality: { status: 'fail', reason: 'web-tests job is completed/skipped' },
  }, passProposal).criteria[0].result, 'Pending');

  // Forged receipt with wrong SHA cannot Pass.
  assert.equal(enforcePrWebQuality({
    stage: 'pr', target_ref: SHA_4837, requirement_body: webBody, criteria: [webSc],
    pr_web_quality: {
      status: 'pass',
      receipt: {
        kind: 'pr_web_quality_execution_v1', repository: REPO, workflow: '.github/workflows/ci-quality.yml',
        head_sha: SHA_OTHER, result: 'success', run_id: 1, run_attempt: 1,
        web_tests_job_id: 2, web_check_job_id: 3,
        web_gate_step: 'Verify Web and design Gates',
        web_check_step: 'Enforce applicable Quality results at the stable check name',
      },
    },
  }, passProposal).criteria[0].result, 'Pending');

  // Unrelated green workflow cannot satisfy pr_required_quality.
  const unrelatedRes = await collectCanonicalEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'pr' },
    {
      requestJson: makeMockGithubRequest({
        ['/repos/' + REPO + '/actions/workflows/ci-quality.yml/runs?head_sha=' + SHA_4837 + '&event=pull_request&per_page=25']: {
          workflow_runs: [{
            id: 888, run_attempt: 1, name: 'Some Unrelated Workflow',
            path: '.github/workflows/other.yml', event: 'pull_request',
            head_sha: SHA_4837, status: 'completed', conclusion: 'success',
            repository: { full_name: REPO }, head_repository: { full_name: REPO },
          }],
        },
      }),
    }
  );
  assert.equal(unrelatedRes.legacyPrViews.pr_required_quality.status, 'pending');
  assert.equal(enforcePrRequiredQuality({
    stage: 'pr', target_ref: SHA_4837, criteria: [webSc],
    pr_required_quality: unrelatedRes.legacyPrViews.pr_required_quality,
  }, passProposal).criteria[0].result, 'Pending');

  // Triad enforcement still rejects incomplete triad Pass.
  const triadSc = { criterion: 'SC-02', stage: 'pr', text: 'Source-bound Quality / E2E / Case Smoke tests pass on the PR.' };
  assert.equal(enforcePrCiTriad({
    stage: 'pr', target_ref: SHA_4837, criteria: [triadSc],
    pr_ci_triad: unrelatedRes.legacyPrViews.pr_ci_triad,
  }, { criteria: [{ criterion: 'SC-02', result: 'Pass', evidence: [{ type: 'file', value: 'a.mjs' }] }] }).criteria[0].result, 'Pending');

  // Independent exact-head required Quality writer re-read in applyCommand remains mandatory.
  const executorSource = fs.readFileSync(path.join(ROOT, 'scripts/acceptance-executor.mjs'), 'utf8');
  assert.match(executorSource, /const actual = await collectPrRequiredQualityAsync\(normalized\.target_ref, githubGet\);/,
    'applyCommand must retain independent exact-head required Quality writer re-read');
}

// ============================================================================
// A target run listing failure must remain visible without preempting reads
// of historical artifact bindings. An unrelated policy ancestor proves nothing.
async function testHistoricalArtifactIsolation() {
  const requests = [];
  const result = await collectCanonicalEvidence({
    repository: REPO, stage: 'post-merge', target_sha: SHA_OTHER, issue_number: 4921,
  }, {
    issue: { number: 4921, body: '' },
    requestJson: async (route) => {
      requests.push(route);
      if (route.endsWith('/commits/' + SHA_OTHER + '/pulls?per_page=10')) return [];
      // The target has no release tags; the unavailable target run listing is
      // what must stay visible without preempting historical bindings.
      if (route.endsWith('/tags?per_page=100&page=1')) return [];
      if (route.includes('/compare/')) return { merge_base_commit: { sha: SHA_ANCESTOR } };
      if (/\/(pulls\/\d+|actions\/runs\/\d+\/attempts\/1)$/.test(route)) return {};
      throw Error('target timeline unavailable');
    },
  });
  const provider = id => result.collection.providers.find(entry => entry.provider_id === id);
  assert.equal(provider('ci.actions').status, 'error');
  assert.match(provider('ci.actions').reason, /target timeline unavailable/);
  assert.equal(provider('artifact.provenance').status, 'unavailable');
  const activation = SOURCE_BINDINGS.find(entry => entry.codec === 'quality-activation');
  assert.ok(requests.includes('/repos/' + REPO + '/compare/' +
    activation.observation.activation + '...' + SHA_OTHER + '?per_page=1'));
  assert.ok(!result.legacyCiEvidence[activation.field]);
  const fixtureReceipt = {activePolicy: activation.observation.activation, health: {executed: 114}};
  assert.deepEqual(buildLegacyCiEvidence(result.collection.query, {
    [activation.field]: fixtureReceipt,
  })[activation.field], fixtureReceipt);
  const history = SOURCE_BINDINGS.filter(entry => entry.codec === 'quality-attempt');
  assert.equal(history.length, 2);
  for (const binding of history) {
    assert.ok(requests.includes('/repos/' + REPO + '/pulls/' + binding.observation.prNumber));
    assert.ok(!result.legacyCiEvidence[binding.field]);
  }
}

// ============================================================================
// A settled release publication is a fact about the exact commit even when
// the release PR title carries no Issue refs. Tags are scanned in bounded
// pages; every candidate still authenticates the tag ref, Release object and
// the exact Release/Production attempt/jobs before it becomes evidence.
async function testReleasePublicationAtSha() {
  const repository = REPO;
  const sha = SHA_4837;
  const tag = 'v9.9.9';
  const run = {
    id: 48000000001, run_attempt: 1,
    path: '.github/workflows/release-production.yml', event: 'push',
    head_branch: 'main', head_sha: sha, status: 'completed', conclusion: 'success',
    repository: {full_name: repository}, head_repository: {full_name: repository},
  };
  const jobs = ['reserve-release-source', 'promote-production', 'create-release',
    'distribute-agent-plugins'].map(name => ({name, run_id: run.id, run_attempt: 1,
      head_sha: sha, status: 'completed', conclusion: 'success'}));
  const prefix = '/repos/' + repository;
  const responses = new Map([
    [prefix + '/tags?per_page=100&page=1', [{name: tag, commit: {sha}}]],
    [prefix + '/git/ref/tags/' + tag,
      {ref: 'refs/tags/' + tag, object: {type: 'commit', sha}}],
    [prefix + '/releases/tags/' + tag,
      {tag_name: tag, draft: false, prerelease: false,
        assets: [
          {name: 'nession-plugin-9.9.9.zip', digest: 'sha256:' + 'a'.repeat(64)},
          {name: 'nession-plugin-claude-9.9.9.zip', digest: 'sha256:' + 'b'.repeat(64)},
          {name: 'nession-plugin-agy-9.9.9.zip', digest: 'sha256:' + 'c'.repeat(64)},
          {name: 'nession-plugin-skills-9.9.9.zip', digest: 'sha256:' + 'd'.repeat(64)},
        ]}],
    [prefix + '/actions/workflows/release-production.yml/runs?head_sha=' + sha + '&per_page=50',
      {workflow_runs: [run]}],
    [prefix + '/actions/runs/' + run.id + '/attempts/1', run],
    [prefix + '/actions/runs/' + run.id + '/attempts/1/jobs?per_page=100',
      {total_count: jobs.length, jobs}],
  ]);
  const get = async path => {
    if (!responses.has(path)) throw new Error('unexpected release publication read: ' + path);
    return responses.get(path);
  };
  const receipt = await readReleasePublicationAtSha({repository, sha, get});
  assert.equal(receipt?.tag, tag);
  assert.equal(receipt?.run_id, run.id);
  assert.equal(receipt?.run_attempt, 1);
  assert.equal(receipt?.plugin_distribution, true);
  assert.deepEqual(receipt?.assets, [
    {name: 'nession-plugin-9.9.9.zip', digest: 'sha256:' + 'a'.repeat(64)},
    {name: 'nession-plugin-claude-9.9.9.zip', digest: 'sha256:' + 'b'.repeat(64)},
    {name: 'nession-plugin-agy-9.9.9.zip', digest: 'sha256:' + 'c'.repeat(64)},
    {name: 'nession-plugin-skills-9.9.9.zip', digest: 'sha256:' + 'd'.repeat(64)},
  ]);

  // A tag on another commit is not this target's publication.
  const otherTagGet = async path => {
    assert.equal(path, prefix + '/tags?per_page=100&page=1');
    return [{name: tag, commit: {sha: SHA_OTHER}}];
  };
  assert.equal(await readReleasePublicationAtSha({repository, sha, get: otherTagGet}), null);

  // Draft/prerelease, a different tag commit or attempt, a failed run, or a
  // missing required job never authorizes publication for the exact target.
  for (const [path, tampered] of [
    [prefix + '/releases/tags/' + tag, {tag_name: tag, draft: true, prerelease: false}],
    [prefix + '/git/ref/tags/' + tag,
      {ref: 'refs/tags/' + tag, object: {type: 'commit', sha: SHA_OTHER}}],
    [prefix + '/actions/runs/' + run.id + '/attempts/1',
      {...run, run_attempt: 2}],
    [prefix + '/actions/runs/' + run.id + '/attempts/1/jobs?per_page=100',
      {total_count: jobs.length, jobs: jobs.slice(1)}],
    [prefix + '/actions/workflows/release-production.yml/runs?head_sha=' + sha + '&per_page=50',
      {workflow_runs: [{...run, conclusion: 'failure'}]}],
  ]) {
    const original = responses.get(path);
    responses.set(path, tampered);
    assert.equal(await readReleasePublicationAtSha({repository, sha, get}), null, path);
    responses.set(path, original);
  }
}

// SC-04: Inventory parity, default registry completeness, diagnostics format
// ============================================================================
async function testSc04InventoryAndDiagnostics() {
  const defaultReg = createDefaultEvidenceRegistry();
  for (const providerId of [
    'ci.pr-quality',
    'ci.pr-ci-triad',
    'ci.actions',
    'git.lineage',
    'case.e2e',
    'deployment.lane',
    'store.records',
    'knowledge.publication',
    'artifact.provenance',
    'source.acceptance-manifest',
  ]) {
    assert.ok(defaultReg.has(providerId), 'missing default provider: ' + providerId);
  }
  assert.equal(defaultReg.has('legacy.ci-evidence-envelope'), false,
    'the parallel legacy envelope collection path must be deleted, not wrapped');

  const validDispositions = new Set([
    'migrated-to-provider',
    'migrated-to-binding',
    'retained-read-only-provider',
  ]);
  const bindingIds = new Set(SOURCE_BINDINGS.map((binding) => binding.id));
  const seenIds = new Set();
  for (const entry of LEGACY_COLLECTOR_INVENTORY) {
    assert.ok(!seenIds.has(entry.id), 'duplicate inventory id: ' + entry.id);
    seenIds.add(entry.id);
    assert.ok(validDispositions.has(entry.disposition), 'invalid disposition: ' + entry.disposition);
    assert.ok(Array.isArray(entry.provider_ids) && entry.provider_ids.length > 0,
      'inventory row must name a provider: ' + entry.id);
    for (const providerId of entry.provider_ids) {
      assert.ok(defaultReg.has(providerId),
        'inventory references unregistered provider: ' + providerId);
    }
    for (const bindingId of entry.binding_ids) {
      assert.ok(bindingIds.has(bindingId),
        'inventory references unknown binding: ' + bindingId);
    }
    assert.ok(fs.existsSync(path.join(ROOT, entry.owner)),
      'inventory owner file missing: ' + entry.owner);
    assert.equal(typeof entry.legacy_collector_removed, 'boolean');
    assert.ok(entry.source_family.length > 0, 'inventory row has no source family: ' + entry.id);
    assert.ok(entry.applicability.length > 0, 'inventory row has no applicability: ' + entry.id);
    assert.ok(typeof entry.parity_fixture === 'string' && entry.parity_fixture.length > 0,
      'inventory row has no parity fixture: ' + entry.id);
    for (const field of ['current_consumers', 'old_evidence_shape',
      'source_authority', 'generic_replacement']) {
      assert.ok(typeof entry[field] === 'string' && entry[field].length > 0,
        'inventory row missing ' + field + ': ' + entry.id);
    }
    if (entry.id !== 'acceptance-sources-manifest') {
      assert.equal(entry.legacy_collector_removed, true,
        'replaced Issue-specific collector still present: ' + entry.id);
    }
  }

  const stats = ledgerDiagnostics();
  assert.equal(stats.baseline_inventory_rows, 19);
  // Quality history, exact workflow jobs, Chrome source providers, and derived bindings.
  assert.equal(stats.ledger_rows,
    19 - 1 + stats.expanded_historical_issue_rows + 7 + stats.derived_binding_rows);
  assert.equal(stats.expanded_historical_issue_rows, 50);
  assert.deepEqual(stats.grouped_issue_rows, []);
  assert.equal(stats.binding_rows, SOURCE_BINDINGS.length);
  assert.deepEqual(stats.missing_providers, []);
  assert.deepEqual(stats.missing_bindings, []);

  // Every real historical binding scope has a ledger row, and every binding
  // is named by at least one row. A binding that is reachable solely through
  // a `shouldCollect*` predicate cannot fall out of the inventory again.
  const coveredIssues = new Set(LEGACY_COLLECTOR_INVENTORY
    .flatMap((entry) => entry.scoped_issues));
  for (const binding of SOURCE_BINDINGS) {
    for (const issue of binding.issues ?? []) {
      assert.ok(coveredIssues.has(issue),
        'binding Issue scope missing from migration ledger: ' + issue);
    }
  }
  const referencedBindings = new Set(LEGACY_COLLECTOR_INVENTORY
    .flatMap((entry) => entry.binding_ids));
  for (const binding of SOURCE_BINDINGS) {
    assert.ok(referencedBindings.has(binding.id),
      'binding missing from migration ledger: ' + binding.id);
  }

  // Diagnostics formatting is bounded and secret-free. The default registry
  // reads only through the supplied read-only reader; this mock returns no
  // runs, so the run collects zero facts without touching the network.
  const res = await collectCanonicalEvidence(
    { repository: REPO, target_sha: SHA_4837, stage: 'post-merge' },
    {
      requestJson: makeMockGithubRequest({}),
      workspace: null,
      metricsRoot: null,
    }
  );
  const diag = formatCollectionDiagnostics(res.collection);
  assert.match(diag, /^evidence_v1 stage=post-merge sha=d2a53cd02dde facts=0 /);
  assert.match(diag, /compat_conflicts=0/);
  assert.ok(!/token|secret|password/i.test(diag));
}

// ============================================================================
// Batched Gate group job.execution step projection (>30 steps)
// ============================================================================
async function testBatchedGateGroupStepProjection() {
  const query = {
    repository: REPO,
    target_sha: SHA_4837,
    stage: 'pr',
  };
  const makeJobEvidence = (jobId, jobName, steps, { status = 'completed', conclusion = 'success' } = {}) =>
    buildEvidence({
      kind: 'job.execution',
      subject: { repository: REPO, sha: SHA_4837, kind: 'workflow_job', id: String(jobId) },
      producer: 'ci-quality/' + jobName,
      source: {
        kind: 'github.workflow_job',
        locator: {
          repository: REPO,
          workflow_path: '.github/workflows/ci-quality.yml',
          event: 'pull_request',
          head_sha: SHA_4837,
          run_id: 53075442587,
          run_attempt: 1,
          job_id: jobId,
          job_name: jobName,
        },
      },
      relation: { kind: 'exact_target', target_sha: SHA_4837 },
      observed_at: '2026-12-31T10:00:00Z',
      query,
      payload: {
        workflow_path: '.github/workflows/ci-quality.yml',
        job_name: jobName,
        head_sha: SHA_4837,
        run_id: 53075442587,
        run_attempt: 1,
        job_id: jobId,
        status,
        conclusion: status === 'completed' ? conclusion : null,
        steps,
      },
    });

  const makeCollection = (evidence) => ({
    schema_version: EVIDENCE_SCHEMA_VERSION,
    query,
    providers: [],
    evidence,
    diagnostics: { provider_calls: 0, deduplicated_count: 0, contradiction_count: 0, contradictions: [] },
  });

  // 1. Positive: batched Gate group job with >30 steps (55 total) preserves
  // executed `Execute Gate *` steps past index 29, preserves setup steps,
  // keeps original relative order, and drops skipped `Execute Gate *` noise.
  const executedAt = new Map([
    [32, { name: 'Execute Gate acceptance-agent-selftest', status: 'completed', conclusion: 'success' }],
    [38, { name: 'Execute Gate acceptance-cases-contract', status: 'completed', conclusion: 'success' }],
    [44, { name: 'Execute Gate acceptance-executor-selftest', status: 'completed', conclusion: 'success' }],
    [49, { name: 'Execute Gate requirement-acceptance-selftest', status: 'completed', conclusion: 'failure' }],
  ]);
  const batchedSteps = [];
  for (let i = 0; i < 5; i += 1) {
    batchedSteps.push({
      name: i === 2 ? 'Prepare isolated Linux Gate environment' : 'Setup step ' + i,
      status: 'completed',
      conclusion: 'success',
    });
  }
  for (let i = 5; i < 54; i += 1) {
    if (executedAt.has(i)) {
      batchedSteps.push(executedAt.get(i));
    } else {
      batchedSteps.push({
        name: 'Execute Gate skipped-gate-' + String(i).padStart(2, '0'),
        status: 'completed',
        conclusion: 'skipped',
      });
    }
  }
  batchedSteps.push({ name: 'Complete job', status: 'completed', conclusion: 'success' });
  assert.equal(batchedSteps.length, 55);

  const inProgressSteps = [];
  for (let i = 0; i < 40; i += 1) {
    if (i === 0) {
      inProgressSteps.push({ name: 'Prepare isolated Linux Gate environment', status: 'completed', conclusion: 'success' });
    } else if (i === 35) {
      inProgressSteps.push({ name: 'Execute Gate evidence-architecture', status: 'in_progress', conclusion: null });
    } else {
      inProgressSteps.push({
        name: 'Execute Gate skipped-live-' + String(i).padStart(2, '0'),
        status: 'completed',
        conclusion: 'skipped',
      });
    }
  }

  const batchedCollection = makeCollection([
    makeJobEvidence(70001, 'Gate group light-1', batchedSteps, { conclusion: 'failure' }),
    makeJobEvidence(70002, 'Gate group light-3', inProgressSteps, { status: 'in_progress' }),
  ]);
  assert.equal(validateEvidenceCollection(batchedCollection).ok, true);

  const batchedSummary = buildEvidenceModelSummary(batchedCollection);
  const batchedView = acceptanceModelView({
    stage: 'pr',
    target_ref: SHA_4837,
    requirement_body: '',
    criteria: [],
    evidence_collection: batchedCollection,
  });
  for (const summary of [batchedSummary, batchedView.evidence_summary]) {
    const group1 = summary.facts.find((f) => f.facts?.job_id === 70001);
    assert.ok(group1);
    assert.ok(group1.facts.steps.length <= 30, 'projected steps must remain bounded at <= 30');
    assert.deepEqual(
      group1.facts.steps.map((s) => s.name),
      [
        'Setup step 0',
        'Setup step 1',
        'Prepare isolated Linux Gate environment',
        'Setup step 3',
        'Setup step 4',
        'Execute Gate acceptance-agent-selftest',
        'Execute Gate acceptance-cases-contract',
        'Execute Gate acceptance-executor-selftest',
        'Execute Gate requirement-acceptance-selftest',
        'Complete job',
      ],
    );
    assert.equal(
      group1.facts.steps.find((s) => s.name === 'Execute Gate requirement-acceptance-selftest')?.conclusion,
      'failure',
      'non-skipped failed Gate step past index 29 must stay failure',
    );
    assert.equal(
      group1.facts.steps.some((s) => s.name.startsWith('Execute Gate skipped-gate-')),
      false,
      'skipped Execute Gate noise must be omitted when truncating >30-step jobs',
    );

    const group3 = summary.facts.find((f) => f.facts?.job_id === 70002);
    assert.ok(group3);
    assert.deepEqual(group3.facts.steps, [
      { name: 'Prepare isolated Linux Gate environment', status: 'completed', conclusion: 'success' },
      { name: 'Execute Gate evidence-architecture', status: 'in_progress', conclusion: null },
    ]);
  }

  // 2. Positive: job with <=30 steps preserves all steps verbatim, including skipped Gate steps.
  const smallSteps = Array.from({ length: 10 }, (_, i) =>
    i === 4
      ? { name: 'Execute Gate skipped-small', status: 'completed', conclusion: 'skipped' }
      : { name: 'Small step ' + i, status: 'completed', conclusion: 'success' });
  const smallCollection = makeCollection([makeJobEvidence(70003, 'small-job', smallSteps)]);
  assert.equal(validateEvidenceCollection(smallCollection).ok, true);
  assert.deepEqual(
    buildEvidenceModelSummary(smallCollection).facts[0].facts.steps,
    smallSteps,
    '<=30-step jobs must retain all steps verbatim',
  );

  // 3. Negative: >30-step job with only setup steps + skipped Execute Gate steps.
  const skippedOnlySteps = [
    ...Array.from({ length: 4 }, (_, i) => ({ name: 'Setup ' + i, status: 'completed', conclusion: 'success' })),
    ...Array.from({ length: 35 }, (_, i) => ({
      name: 'Execute Gate skipped-only-' + i,
      status: 'completed',
      conclusion: 'skipped',
    })),
  ];
  const skippedOnlyCollection = makeCollection([makeJobEvidence(70004, 'skipped-only-job', skippedOnlySteps)]);
  assert.equal(validateEvidenceCollection(skippedOnlyCollection).ok, true);
  const skippedOnlyProjected = buildEvidenceModelSummary(skippedOnlyCollection).facts[0].facts.steps;
  assert.deepEqual(skippedOnlyProjected.map((s) => s.name), ['Setup 0', 'Setup 1', 'Setup 2', 'Setup 3']);
  assert.equal(skippedOnlyProjected.some((s) => s.name.startsWith('Execute Gate ')), false);

  // 4. Negative: >30 executed Execute Gate steps stays strictly capped at 30 in original order.
  const manyExecutedSteps = Array.from({ length: 45 }, (_, i) => ({
    name: 'Execute Gate gate-' + String(i).padStart(2, '0'),
    status: 'completed',
    conclusion: 'success',
  }));
  const manyExecutedCollection = makeCollection([makeJobEvidence(70005, 'many-gates-job', manyExecutedSteps)]);
  assert.equal(validateEvidenceCollection(manyExecutedCollection).ok, true);
  const manyExecutedProjected = buildEvidenceModelSummary(manyExecutedCollection).facts[0].facts.steps;
  assert.equal(manyExecutedProjected.length, 30);
  assert.deepEqual(
    manyExecutedProjected.map((s) => s.name),
    Array.from({ length: 30 }, (_, i) => 'Execute Gate gate-' + String(i).padStart(2, '0')),
  );

  // 5. Negative: >30 non-gate steps stays strictly capped at first 30 in original order.
  const nonGateSteps = Array.from({ length: 40 }, (_, i) => ({
    name: 'Step ' + i,
    status: 'completed',
    conclusion: 'success',
  }));
  const nonGateCollection = makeCollection([makeJobEvidence(70006, 'non-gate-job', nonGateSteps)]);
  assert.equal(validateEvidenceCollection(nonGateCollection).ok, true);
  const nonGateProjected = buildEvidenceModelSummary(nonGateCollection).facts[0].facts.steps;
  assert.equal(nonGateProjected.length, 30);
  assert.deepEqual(
    nonGateProjected.map((s) => s.name),
    Array.from({ length: 30 }, (_, i) => 'Step ' + i),
  );

  // 6. Negative: MAX_SUMMARY_FACTS (64) bound remains unchanged.
  const manyFactsEvidence = Array.from({ length: 70 }, (_, idx) => {
    const steps = Array.from({ length: 38 }, (_, s) => {
      if (s === 35) return { name: 'Execute Gate fact-' + idx, status: 'completed', conclusion: 'success' };
      return { name: 'Execute Gate skipped-fact-' + s, status: 'completed', conclusion: 'skipped' };
    });
    return makeJobEvidence(71000 + idx, 'Gate group batch-' + idx, steps);
  });
  const manyFactsCollection = makeCollection(manyFactsEvidence);
  assert.equal(validateEvidenceCollection(manyFactsCollection).ok, true);
  const manyFactsSummary = buildEvidenceModelSummary(manyFactsCollection);
  assert.equal(manyFactsSummary.facts.length, 64);
  assert.equal(manyFactsSummary.facts_truncated, true);
  manyFactsSummary.facts.forEach((fact, idx) => {
    assert.ok(fact.facts.steps.length <= 30);
    assert.deepEqual(fact.facts.steps, [
      { name: 'Execute Gate fact-' + idx, status: 'completed', conclusion: 'success' },
    ]);
  });
}

await testSc01ContractAndValidators();
await testSc02RegressionAndGenericCollection();
await testSc02NativeMacosAttemptRegression();
await testSc03CompatibilityAndAdversarialGuards();
await testHistoricalArtifactIsolation();
await testReleasePublicationAtSha();
await testSc04InventoryAndDiagnostics();
await testBatchedGateGroupStepProjection();
selfTestQualityPolicyReadback();
await selfTestQualityAssociationReadback();
await selfTestProtectedAdmissionReadback();
  await selfTestDeployedCaseReadback();
  selfTestStagingMcpObservation();
selfTestClosureCanaryReadback();
await runSchedulerDeliverySelfTest();
await runV2LifecycleReadbackSelfTest();
console.log('evidence infrastructure self-test: SC-01 contract, SC-02 #4837/generic dedup + native 30x attempt, SC-03 compatibility/adversarial, SC-04 inventory/diagnostics passed');
