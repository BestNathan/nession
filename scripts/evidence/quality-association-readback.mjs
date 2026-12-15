// Trusted-main hosted read-only reproduction of the production PR Quality
// association reader (#5311 SC-02). One data binding supplies the reviewed
// exact target and control locators; this owner only re-authenticates them
// from live GitHub state and returns bounded evidence. It runs only inside the
// existing trusted-main read-only Acceptance harness and never grants an SC
// verdict, exposes a token to target code, or changes protection.
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readQualifiedQualityAttemptJobs, observedAtomicGateJobs} from './quality-attempt.mjs';
import {readQualityArtifact} from './quality-artifact.mjs';
import {summarizeReceipt} from './providers/provider-helpers.mjs';

const REPO = 'BestNathan/nession';
const SHA = /^[a-f0-9]{40}$/;
const DIGEST = /^[0-9a-f]{64}$/;
const ARTIFACT_DIGEST = /^sha256:[0-9a-f]{64}$/;
const WORKFLOW = '.github/workflows/ci-quality.yml';
const MISSING_ASSOCIATION = 'missing or duplicate exact merged PR association';
const MISSING_ASSOCIATION_MESSAGE = /^missing or duplicate exact merged PR association(?::|\s|$)/;
const positive = value => Number.isSafeInteger(value) && value > 0;

function fail(message) {
  throw new Error('Quality association readback: ' + message);
}

function requireFact(ok, message) {
  if (!ok) fail(message);
}

function plainMessage(error) {
  return String(error instanceof Error ? error.message : error).split('\n')[0].trim();
}

function validateRunLocator(entry, label) {
  requireFact(entry && typeof entry === 'object', label + ' binding is missing');
  requireFact(positive(entry.runId) && positive(entry.attempt) && SHA.test(String(entry.head)),
    label + ' binding locator is invalid');
  return entry;
}

function validateTargetBinding(target) {
  requireFact(positive(target.artifactId) && target.artifactName ===
    'quality-impact-' + target.runId + '-' + target.attempt, 'target artifact binding is invalid');
  requireFact(ARTIFACT_DIGEST.test(String(target.artifactDigest)) &&
    DIGEST.test(String(target.planDigest)), 'target digest binding is invalid');
  requireFact(positive(target.scopeJobId) && positive(target.verifierJobId) &&
    positive(target.gateCount), 'target verifier binding is invalid');
}

function validateControlBinding(control) {
  requireFact(control.expectedReason === MISSING_ASSOCIATION,
    'control pending reason binding is invalid');
}

function validateHostedContext(env) {
  const workflow = typeof env?.GITHUB_WORKFLOW === 'string' ? env.GITHUB_WORKFLOW.trim() : '';
  const runIdText = String(env?.GITHUB_RUN_ID ?? '');
  const attemptText = String(env?.GITHUB_RUN_ATTEMPT ?? '');
  const runId = /^[1-9]\d*$/.test(runIdText) ? Number(runIdText) : 0;
  const attempt = /^[1-9]\d*$/.test(attemptText) ? Number(attemptText) : 0;
  requireFact(env?.GITHUB_ACTIONS === 'true' && workflow.length > 0 &&
    workflow.length <= 128 && Number.isSafeInteger(runId) && runId > 0 &&
    Number.isSafeInteger(attempt) && attempt > 0 && attempt <= 1000,
    'trusted hosted read-only workflow context is missing');
  const job = typeof env?.GITHUB_JOB === 'string' ? env.GITHUB_JOB.trim() : '';
  return {
    actions: true, workflow, run_id: runId, run_attempt: attempt,
    ...(job ? {job: job.slice(0, 64)} : {}), read_only: true,
  };
}

function validateBoundRun(run, expected, label, repository) {
  requireFact(run?.id === expected.runId && run?.run_attempt === expected.attempt,
    label + ' Run/Attempt differs from binding');
  requireFact(run?.head_sha === expected.head, label + ' head differs from binding');
  requireFact(run?.event === 'pull_request' && run?.status === 'completed' &&
    run?.conclusion === 'success' && run?.path === WORKFLOW,
    label + ' run is not a successful completed Quality pull_request attempt');
  requireFact(run?.repository?.full_name === repository &&
    run?.head_repository?.full_name === repository, label + ' repository differs');
  requireFact(Array.isArray(run?.pull_requests) && run.pull_requests.length === 0,
    label + ' live pull_requests mapping is not empty');
}

function captureTargetArtifact(expected, run, readArtifact) {
  const seen = new Map();
  const wrap = (artifact, filename) => {
    requireFact(artifact?.id === expected.artifactId &&
      artifact?.name === expected.artifactName &&
      artifact?.digest === expected.artifactDigest &&
      artifact?.expired === false &&
      artifact?.workflow_run?.id === run.id &&
      artifact?.workflow_run?.head_sha === expected.head,
      'target artifact identity differs from binding');
    requireFact(filename === 'quality-impact.json' &&
      expected.artifactName === 'quality-impact-' + expected.runId + '-' + expected.attempt,
      'target artifact file differs from binding');
    if (!seen.has(artifact.id)) {
      seen.set(artifact.id, {
        id: artifact.id, name: artifact.name, digest: artifact.digest,
        reads: 0, files: new Set(),
      });
    }
    const entry = seen.get(artifact.id);
    entry.reads += 1;
    entry.files.add(filename);
    return readArtifact(artifact, filename);
  };
  return {wrap, seen};
}

function forbidControlArtifact() {
  return () => fail('unexpected artifact read for control head');
}

async function observeAttemptStatus({run, endpoint, wrapArtifact, request,
  readAttempt, observeAttempt}) {
  try {
    const jobsUrl = endpoint + '/jobs?per_page=100';
    const payload = await readAttempt(request, run, jobsUrl, wrapArtifact, []);
    const output = await observeAttempt(run, payload.jobs);
    requireFact(output && typeof output === 'object' && Array.isArray(output.gates),
      'production Gate verifier returned no observed output');
    return {status: 'pass', output};
  } catch (error) {
    const reason = plainMessage(error);
    if (MISSING_ASSOCIATION_MESSAGE.test(reason)) return {status: 'pending', reason};
    throw error;
  }
}

export async function collectQualityAssociationReadback({
  repository, sha, get, binding,
  readArtifact = readQualityArtifact,
  readAttempt = readQualifiedQualityAttemptJobs,
  observeAttempt = observedAtomicGateJobs,
  env = process.env,
}) {
  requireFact(repository === REPO && binding?.observation?.repository === REPO,
    'wrong repository');
  const observation = binding.observation;
  const target = validateRunLocator(observation.target, 'target');
  const control = validateRunLocator(observation.control, 'control');
  validateTargetBinding(target);
  validateControlBinding(control);
  const exactSha = String(sha ?? '').toLowerCase();
  requireFact(SHA.test(exactSha) && exactSha === sha &&
    SHA.test(target.head) && SHA.test(control.head), 'invalid target or binding SHA');
  const hosted = validateHostedContext(env);

  const api = resource => get('/repos/' + repository + '/' + resource);
  const [branch, lineage] = await Promise.all([
    api('branches/main'),
    api('compare/' + exactSha + '...main?per_page=1'),
  ]);
  requireFact(branch?.name === 'main' && branch?.protected === true,
    'target main branch is not protected');
  requireFact(lineage?.merge_base_commit?.sha === exactSha,
    'target SHA is outside protected main lineage');

  const targetEndpoint = '/repos/' + repository + '/actions/runs/' + target.runId +
    '/attempts/' + target.attempt;
  const controlEndpoint = '/repos/' + repository + '/actions/runs/' + control.runId +
    '/attempts/' + control.attempt;
  const [targetRun, controlRun] = await Promise.all([
    get(targetEndpoint), get(controlEndpoint),
  ]);
  validateBoundRun(targetRun, target, 'target', repository);
  validateBoundRun(controlRun, control, 'control', repository);

  const request = apiPath => get(apiPath);
  const targetCapture = captureTargetArtifact(target, targetRun, readArtifact);
  const targetRead = await observeAttemptStatus({
    run: targetRun, endpoint: targetEndpoint, wrapArtifact: targetCapture.wrap,
    request, readAttempt, observeAttempt,
  });
  requireFact(targetRead.status === 'pass',
    'target reproduction returned pending: ' + (targetRead.reason ?? ''));
  const output = targetRead.output;
  requireFact(output.digest === target.planDigest &&
    output.verifierId === target.verifierJobId &&
    output.scopeId === target.scopeJobId &&
    output.gates.length === target.gateCount,
    'target observed output differs from binding');
  requireFact(targetCapture.seen.size === 1, 'target artifact authentication mismatch');
  const artifact = [...targetCapture.seen.values()][0];
  requireFact(artifact.files.size === 1 && artifact.files.has('quality-impact.json'),
    'target artifact read inventory differs from expectation');
  const gateIds = output.gates.map(gate => String(gate?.id ?? '')).sort();
  requireFact(gateIds.every(id => id.length > 0), 'target observed empty Gate ID');
  const gateIdsDigest = createHash('sha256')
    .update(gateIds.join('\n'), 'utf8').digest('hex');

  const controlCapture = {wrap: forbidControlArtifact(), seen: new Map()};
  const controlRead = await observeAttemptStatus({
    run: controlRun, endpoint: controlEndpoint, wrapArtifact: controlCapture.wrap,
    request, readAttempt, observeAttempt,
  });
  requireFact(controlRead.status === 'pending',
    'control head unexpectedly passed');
  requireFact(controlRead.reason.startsWith(control.expectedReason),
    'control pending reason differs from binding');

  const receipt = {
    target_sha: exactSha,
    repository,
    main_protected: true,
    main_lineage_contains_target: true,
    hosted,
    reader_invocation: {
      module: 'scripts/evidence/quality-attempt.mjs',
      function: 'readQualifiedQualityAttemptJobs',
      reviewed_override: '[]',
      reviewed_override_length: 0,
      artifact_reader: 'scripts/evidence/quality-artifact.mjs#readQualityArtifact',
      gate_verifier: 'observedAtomicGateJobs',
      jobs_endpoint: targetEndpoint + '/jobs?per_page=100',
    },
    target: {
      status: 'pass',
      run_id: target.runId,
      run_attempt: target.attempt,
      head_sha: target.head,
      live_pull_requests: 0,
      artifact_id: artifact.id,
      artifact_name: artifact.name,
      artifact_digest: artifact.digest,
      artifact_reads: artifact.reads,
      plan_digest: output.digest,
      scope_job_id: output.scopeId,
      verifier_job_id: output.verifierId,
      gate_count: output.gates.length,
      gate_ids_sha256: gateIdsDigest,
    },
    control: {
      status: 'pending',
      run_id: control.runId,
      run_attempt: control.attempt,
      head_sha: control.head,
      live_pull_requests: 0,
      reason: controlRead.reason,
    },
    output: {target: 'pass', control: 'pending'},
    provenance: 'Trusted-main hosted read-only Acceptance reproduction; ' +
      'evidence only, establishes no SC verdict.',
  };
  const summary = summarizeReceipt(receipt);
  requireFact(!summary.truncated && summary.target?.status === 'pass' &&
    summary.control?.status === 'pending' && summary.output?.target === 'pass',
    'receipt summary was truncated');
  return receipt;
}

export async function selfTestQualityAssociationReadback() {
  const repository = REPO;
  const mainSha = 'a'.repeat(40);
  const targetHead = 'b'.repeat(40);
  const controlHead = 'c'.repeat(40);
  const planDigest = 'd'.repeat(64);
  const artifactDigest = 'sha256:' + 'e'.repeat(64);
  const target = {
    runId: 1001, attempt: 1, head: targetHead,
    artifactId: 501, artifactName: 'quality-impact-1001-1', artifactDigest,
    planDigest, scopeJobId: 601, verifierJobId: 602, gateCount: 2,
  };
  const control = {
    runId: 2002, attempt: 1, head: controlHead,
    expectedReason: MISSING_ASSOCIATION,
  };
  const binding = {observation: {repository, target, control}};
  const env = {
    GITHUB_ACTIONS: 'true', GITHUB_WORKFLOW: 'fixture host',
    GITHUB_RUN_ID: '9001', GITHUB_RUN_ATTEMPT: '1', GITHUB_JOB: 'execute',
  };
  const runIdentity = {full_name: repository};
  const targetRun = {
    id: 1001, run_attempt: 1, event: 'pull_request', head_sha: targetHead,
    status: 'completed', conclusion: 'success', path: WORKFLOW,
    pull_requests: [], repository: runIdentity, head_repository: runIdentity,
  };
  const controlRun = {
    id: 2002, run_attempt: 1, event: 'pull_request', head_sha: controlHead,
    status: 'completed', conclusion: 'success', path: WORKFLOW,
    pull_requests: [], repository: runIdentity, head_repository: runIdentity,
  };
  const artifact = {
    id: 501, name: 'quality-impact-1001-1', digest: artifactDigest,
    expired: false, workflow_run: {id: 1001, head_sha: targetHead},
  };
  const output = {
    digest: planDigest, scopeId: 601, verifierId: 602,
    gates: [{id: 'alpha'}, {id: 'beta'}],
  };
  const makeGet = (overrides = {}) => async path => {
    if (path in overrides) return overrides[path];
    if (path === '/repos/' + repository + '/branches/main') {
      return {name: 'main', protected: true};
    }
    if (path.startsWith('/repos/' + repository + '/compare/')) {
      return {merge_base_commit: {sha: mainSha}};
    }
    if (path === '/repos/' + repository + '/actions/runs/1001/attempts/1') return targetRun;
    if (path === '/repos/' + repository + '/actions/runs/2002/attempts/1') return controlRun;
    throw new Error('unexpected fixture read: ' + path);
  };
  const makeReadArtifact = (calls) => (item, filename) => {
    calls.push({id: item.id, name: item.name, filename});
    return {reportDigest: planDigest};
  };
  const makeReadAttempt = ({targetArtifact = artifact, targetError = null,
    controlError = new Error(MISSING_ASSOCIATION + '\n\n0 !== 1')} = {}) => async (
    request, run, firstUrl, wrappedReadArtifact, reviewed) => {
    assert.deepEqual(reviewed, [], 'reviewed rows must be explicitly withheld');
    assert.equal(firstUrl, '/repos/' + repository + '/actions/runs/' + run.id +
      '/attempts/' + run.run_attempt + '/jobs?per_page=100');
    if (run.id === 1001) {
      if (targetError) throw targetError;
      wrappedReadArtifact(targetArtifact, 'quality-impact.json');
      return {jobs: []};
    }
    if (run.id === 2002) throw controlError;
    throw new Error('unexpected fixture run ' + run.id);
  };
  const makeObserve = () => (run, jobs) => {
    assert.equal(jobs.length, 0);
    return output;
  };
  const run = async (overrides = {}) => {
    const calls = [];
    const params = {
      repository, sha: mainSha, get: makeGet(overrides.get),
      binding: overrides.binding ?? binding,
      readArtifact: overrides.readArtifact ?? makeReadArtifact(calls),
      readAttempt: overrides.readAttempt ?? makeReadAttempt(overrides.readAttemptOptions),
      observeAttempt: overrides.observeAttempt ?? makeObserve(),
      env: overrides.env ?? env,
    };
    const receipt = await collectQualityAssociationReadback(params);
    return {receipt, calls};
  };

  // Static fixture sanity (catches malformed test wiring before negative cases).
  assert.equal(target.runId, 1001);
  const positiveResult = await run();
  assert.equal(positiveResult.receipt.target_sha, mainSha);
  assert.equal(positiveResult.receipt.target.status, 'pass');
  assert.equal(positiveResult.receipt.target.artifact_id, 501);
  assert.equal(positiveResult.receipt.target.artifact_reads, 1);
  assert.equal(positiveResult.receipt.control.status, 'pending');
  assert.match(positiveResult.receipt.control.reason,
    /^missing or duplicate exact merged PR association/);
  assert.equal(positiveResult.receipt.reader_invocation.reviewed_override, '[]');
  assert.deepEqual(positiveResult.receipt.output, {target: 'pass', control: 'pending'});
  assert.equal(positiveResult.receipt.hosted.workflow, 'fixture host');
  assert.equal(positiveResult.calls.length, 1);
  assert.equal(positiveResult.calls[0].filename, 'quality-impact.json');

  const negatives = [
    ['unprotected main', {get: {
      ['/repos/' + repository + '/branches/main']: {name: 'main', protected: false},
    }}, /not protected/],
    ['foreign main lineage', {get: {
      ['/repos/' + repository + '/compare/' + mainSha + '...main?per_page=1']:
        {merge_base_commit: {sha: 'f'.repeat(40)}},
    }}, /outside protected main lineage/],
    ['missing host', {env: {}}, /hosted read-only workflow context/],
    ['target mapping present', {get: {
      ['/repos/' + repository + '/actions/runs/1001/attempts/1']:
        {...targetRun, pull_requests: [{number: 1}]},
    }}, /live pull_requests mapping is not empty/],
    ['control mapping present', {get: {
      ['/repos/' + repository + '/actions/runs/2002/attempts/1']:
        {...controlRun, pull_requests: [{number: 1}]},
    }}, /live pull_requests mapping is not empty/],
    ['wrong artifact digest', {
      readAttemptOptions: {targetArtifact: {...artifact, digest: 'sha256:' + '0'.repeat(64)}},
    }, /artifact identity differs/],
    ['target pending', {
      readAttemptOptions: {targetError: new Error(MISSING_ASSOCIATION + '\n\n0 !== 1')},
    }, /target reproduction returned pending/],
    ['target read failure', {
      readAttemptOptions: {targetError: new Error('boom target')},
    }, /boom target/],
    ['control passes', {readAttempt: async (request, run, firstUrl, wrap, reviewed) => {
      assert.deepEqual(reviewed, []);
      if (run.id === 1001) {
        wrap(artifact, 'quality-impact.json');
        return {jobs: []};
      }
      return {jobs: []};
    }}, /control head unexpectedly passed/],
    ['control foreign pending', {readAttempt: async (request, run, firstUrl, wrap) => {
      if (run.id === 1001) {
        wrap(artifact, 'quality-impact.json');
        return {jobs: []};
      }
      throw new Error('some other failure');
    }}, /some other failure/],
    ['control artifact read', {readAttempt: async (request, run, firstUrl, wrap) => {
      if (run.id === 1001) {
        wrap(artifact, 'quality-impact.json');
        return {jobs: []};
      }
      wrap(artifact, 'quality-impact.json');
      return {jobs: []};
    }}, /unexpected artifact read for control head/],
  ];
  for (const [label, overrides, pattern] of negatives) {
    await assert.rejects(run(overrides), pattern, label);
  }
}
