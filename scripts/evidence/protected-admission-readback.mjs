// Read-only evidence for protected-main admission. No source code from a
// candidate is run here. The successful merge and failed producer are live
// observations. The self-green denial is a trusted executable fixture.
import assert from 'node:assert/strict';
import { requiredContexts } from '../ci/protected-merge-audit.mjs';
import { collectPrRequiredQualityAsync, validPrRequiredQualityReceipt } from '../acceptance-pr-web-quality-receipt.mjs';
import { FULL_SHA_PATTERN } from './contract.mjs';
import { automaticPreflightWorkflow } from './quality-preflight.mjs';
import { completedStep, hasExactMergeBase, only, successfulJob } from './quality-attempt.mjs';

const qualityWorkflow = '.github/workflows/ci-quality.yml';
const qualification = 'nession/convergence-qualification';
const expectedContexts = ['rust-check', 'web-check', qualification].sort();

function verifyRequiredChecks(branch, rules, appId) {
  const contexts = requiredContexts(branch, rules);
  assert.deepEqual([...contexts.keys()].sort(), expectedContexts);
  assert.ok([...contexts.values()].every(id => id === appId), 'wrong protected check App');
  return expectedContexts.map(context => ({context, app_id: appId}));
}

function verifyRun(run, spec, repository) {
  assert.equal(run?.id, spec.run);
  assert.equal(run.run_attempt, spec.attempt);
  assert.equal(run.head_sha, spec.head);
  assert.equal(run.path, spec.workflow);
  assert.equal(run.event, spec.event);
  assert.equal(run.status, 'completed');
  assert.equal(run.conclusion, spec.conclusion);
  assert.equal(run.repository?.full_name, repository);
  assert.equal(run.head_repository?.full_name, repository);
}

async function readJobs(read, spec, repository) {
  const runPath = 'actions/runs/' + spec.run + '/attempts/' + spec.attempt;
  const run = await read(runPath);
  verifyRun(run, spec, repository);
  const {jobs, total_count: count} = await read(runPath + '/jobs?per_page=100');
  assert.ok(Array.isArray(jobs) && jobs.length === count && count < 100, 'incomplete Actions job inventory');
  return {run, jobs};
}

export async function readProtectedAdmission(context, pending) {
  const {binding: {observation}, repository, sha, get} = context;
  const {pull, head, quality, convergence, protectionAppId} = observation;
  assert.ok(FULL_SHA_PATTERN.test(sha) && FULL_SHA_PATTERN.test(head));
  const read = endpoint => get('/repos/' + repository + '/' + endpoint);
  const [branch, rules, pr, statuses, definition] = await Promise.all([
    read('branches/main'), read('rules/branches/main?per_page=100'), read('pulls/' + pull),
    read('commits/' + head + '/statuses?per_page=100'),
    read('actions/workflows/release-staging-convergence.yml'),
  ]);
  const checks = verifyRequiredChecks(branch, rules, protectionAppId);
  assert.ok(sha === branch.commit.sha || await hasExactMergeBase(read, sha, branch.commit.sha),
    'merge not in protected main lineage');
  assert.equal(pr.number, pull);
  assert.ok(pr.merged_at && pr.state === 'closed');
  assert.equal(pr.merge_commit_sha, sha);
  assert.equal(pr.base?.ref, 'main');
  assert.equal(pr.base.repo?.full_name, repository);
  assert.equal(pr.head?.sha, head);
  assert.equal(pr.head.repo?.full_name, repository);

  const provenance = await collectPrRequiredQualityAsync(head, get);
  assert.equal(provenance.status, 'pass');
  assert.ok(validPrRequiredQualityReceipt(provenance.receipt, head));
  assert.equal(provenance.receipt.run_id, quality.run);
  assert.equal(provenance.receipt.run_attempt, quality.attempt);
  assert.ok(Array.isArray(statuses) && statuses.length < 100);
  const status = statuses.find(value => value.context === qualification);
  assert.equal(status?.id, convergence.status);
  assert.equal(status.state, 'success');
  assert.equal(status.creator?.id, 41898282);
  assert.equal(status.target_url, 'https://github.com/' + repository + '/actions/runs/' + convergence.run);
  const {run, jobs} = await readJobs(read, {
    ...convergence, head, workflow: automaticPreflightWorkflow,
    event: 'pull_request_target', conclusion: 'success',
  }, repository);
  assert.equal(run.workflow_id, definition.id);
  assert.equal(definition.path, automaticPreflightWorkflow);
  const classifier = only(jobs.filter(job => job.name === 'classify_pr'), 'ordinary classification');
  successfulJob(classifier, run);
  completedStep(classifier, 'Publish SHA-bound required qualification context');
  assert.ok(jobs.every(job => job.name === 'classify_pr' || job.conclusion === 'skipped'),
    'ordinary PR ran a second Quality preflight');
  assert.ok(pending?.closure.action === 'pending', 'missing trusted pending-at-merge observation');

  return {target_sha: sha, pull, source_head: head, required_checks: checks,
    quality_run: quality.run, quality_attempt: quality.attempt, qualification_run: run.id,
    pending_reconcile_run: pending.run_id, pending_reconcile_job: pending.job_id};
}

export async function readProtectedAdmissionControls({binding: {observation}, repository, sha, get}) {
  const {failed, fixture} = observation;
  const read = endpoint => get('/repos/' + repository + '/' + endpoint);
  const failedProof = await readJobs(read, {
    ...failed, workflow: qualityWorkflow, event: 'pull_request', conclusion: 'failure',
  }, repository);
  const failedContexts = expectedContexts.filter(context => failedProof.jobs.some(job =>
    job.name === context && job.status === 'completed' && job.conclusion === 'failure' &&
    job.run_id === failed.run && job.run_attempt === failed.attempt && job.head_sha === failed.head));
  assert.ok(failedContexts.length, 'no failed required checks were observed');
  const sources = await read('commits/' + failed.head + '/pulls?per_page=100');
  assert.ok(Array.isArray(sources) && sources.length < 100);
  const repaired = only(sources.filter(pr => pr.number === failed.pull), 'failed source PR association');
  assert.ok(repaired.merged_at && repaired.head?.sha !== failed.head);
  assert.equal(repaired.base?.repo?.full_name, repository);
  assert.equal(repaired.base?.ref, 'main');
  assert.equal(repaired.head?.repo?.full_name, repository);

  // The exact separate protected run ran the existing deterministic
  // wrong-App and self-green policy controls. Keep their proof kind explicit.
  const controlQuality = await collectPrRequiredQualityAsync(fixture.head, get);
  assert.equal(controlQuality.status, 'pass');
  assert.ok(validPrRequiredQualityReceipt(controlQuality.receipt, fixture.head));
  assert.equal(controlQuality.receipt.run_id, fixture.run);
  assert.equal(controlQuality.receipt.run_attempt, fixture.attempt);
  const fixtureProof = await readJobs(read, {
    ...fixture, workflow: qualityWorkflow, event: 'pull_request', conclusion: 'success',
  }, repository);
  const controlSteps = ['Execute Gate ci-pr-routing-selftest', 'Execute Gate workflow-conventions'];
  const proven = controlSteps.map(step => {
    const job = only(fixtureProof.jobs.filter(item =>
      item.steps?.some(candidate => candidate.name === step && candidate.conclusion === 'success')), 'control fixture ' + step);
    successfulJob(job, fixtureProof.run);
    completedStep(job, step);
    return {job: job.id, step};
  });
  return {target_sha: sha, live_failed_quality: {run: failed.run, attempt: failed.attempt,
    head: failed.head, pull: failed.pull, contexts: failedContexts},
    deterministic_controls: {run: fixture.run, attempt: fixture.attempt,
      head: fixture.head, steps: proven}};
}

export async function selfTestProtectedAdmissionReadback() {
  const app = 15368;
  const branch = {protected: true, protection: {required_status_checks: {
    enforcement_level: 'everyone',
    checks: expectedContexts.map(context => ({context, app_id: app})),
  }}};
  assert.equal(verifyRequiredChecks(branch, [], app).length, 3);
  assert.throws(() => verifyRequiredChecks(branch, [], app + 1), /wrong protected check App/);
  assert.throws(() => verifyRequiredChecks(branch, [{type: 'required_status_checks',
    parameters: {required_status_checks: [{context: 'deployment', integration_id: app}]}}], app));
  const repository = 'BestNathan/nession';
  const head = '1'.repeat(40);
  const spec = {run: 1, attempt: 1, head, workflow: qualityWorkflow,
    event: 'pull_request', conclusion: 'failure'};
  const run = {id: 1, run_attempt: 1, head_sha: head, path: qualityWorkflow, event: 'pull_request',
    status: 'completed', conclusion: 'failure',
    repository: {full_name: repository}, head_repository: {full_name: repository}};
  assert.doesNotThrow(() => verifyRun(run, spec, repository));
  assert.throws(() => verifyRun({...run, run_attempt: 2}, spec, repository));
  assert.throws(() => verifyRun({...run, head_sha: '2'.repeat(40)}, spec, repository));
  assert.throws(() => verifyRun({...run, conclusion: 'success'}, spec, repository));
  await assert.rejects(() => readJobs(async endpoint => endpoint.endsWith('/jobs?per_page=100')
    ? {jobs: [], total_count: 1} : run, spec, repository), /incomplete Actions job inventory/);
}
