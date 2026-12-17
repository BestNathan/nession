// Read-only canary evidence. Workflow success alone cannot attest that a
// pending Issue stayed open or that a later exact-head result closed it.
import assert from 'node:assert/strict';
import { validateAcceptancePlan } from '../acceptance-plan.mjs';
import { parseIssueE2E } from '../issue-e2e-contract.mjs';
import { extractSection, parseAcceptanceReport, parseSuccessCriteria } from '../requirement-acceptance.mjs';
import { completedStep, only, successfulJob } from './quality-attempt.mjs';

function observeNonDeployedCanary(issue) {
  const success = parseSuccessCriteria(extractSection(issue.body, 'Success Criteria'));
  const report = parseAcceptanceReport(extractSection(issue.body, 'Acceptance Report'));
  const {plan, errors} = validateAcceptancePlan(issue.body, success.criteria.keys(), report.rows);
  assert.deepEqual([...success.errors, ...report.errors, ...errors], []);
  assert.ok(plan?.size && [...plan.values()].every(entry => entry.when !== 'deployed'));
  const e2e = parseIssueE2E(issue.body, {requireDeclaration: true});
  assert.deepEqual(e2e.errors, []);
  assert.deepEqual(e2e.selectedIds, []);
  return report;
}

async function readCanary({binding: {observation}, repository, sha, get}) {
  const {issue: number, pull, head} = observation;
  const read = endpoint => get('/repos/' + repository + '/' + endpoint);
  const [issue, pr] = await Promise.all([read('issues/' + number), read('pulls/' + pull)]);
  assert.equal(issue.number, number);
  assert.equal(issue.state, 'closed');
  assert.equal(issue.state_reason, 'completed');
  assert.equal(pr.number, pull);
  assert.equal(pr.state, 'closed');
  assert.equal(pr.head?.sha, head);
  assert.equal(pr.head.repo.full_name, repository);
  assert.equal(pr.base?.ref, 'main');
  assert.equal(pr.base.repo.full_name, repository);
  assert.equal(pr.merge_commit_sha, sha);
  assert.ok(Date.parse(issue.closed_at) > Date.parse(pr.merged_at));
  return {issue, pr, report: observeNonDeployedCanary(issue), read};
}

export async function readClosureCanaries(context, pending, closed) {
  const {binding: {observation}, sha} = context;
  const {issue, pr, read} = await readCanary(context);
  assert.equal(pending?.closure.issue, issue.number);
  assert.equal(pending.closure.action, 'pending');
  assert.deepEqual(pending.closure.prs, [pr.number]);
  assert.equal(closed?.closure.action, 'closed');
  assert.deepEqual(closed.closure.prs, [pr.number]);
  assert.equal(closed.run_id, observation.closed.runId);
  const query = new URLSearchParams({created: pr.merged_at + '..' + issue.closed_at, per_page: '100'});
  const deployments = await read('actions/workflows/deploy-issue-environment.yml/runs?' + query);
  assert.ok(Array.isArray(deployments?.workflow_runs) &&
    deployments.workflow_runs.length === deployments.total_count && deployments.total_count < 100);
  assert.ok(deployments.workflow_runs.every(run => typeof run.display_title === 'string' &&
    !new RegExp('(?:^|\\s)#' + issue.number + '(?:\\s|$)').test(run.display_title)),
  'canary had an Issue Environment request');
  return {target_sha: sha, issue: issue.number, pull: pr.number, merged_at: pr.merged_at,
    closed_at: issue.closed_at, pending_run: pending.run_id, pending_job: pending.job_id,
    close_run: closed.run_id, close_job: closed.job_id, issue_environment_requests: 0};
}

function verifyOriginalResult(result, observation) {
  assert.equal(result?.schema_version, 1);
  assert.equal(result.issue, observation.issue);
  assert.equal(result.stage, 'pr');
  assert.equal(result.target_ref, observation.head);
  assert.equal(result.contract_sha256, observation.contract);
  assert.equal(result.run_id, observation.closed.runId);
  assert.match(result.source, /^agent-[a-z0-9-]+$/);
  assert.deepEqual(result.selected_criteria, [observation.criterion]);
  assert.equal(only(result.criteria, 'original-head criterion result').criterion, observation.criterion);
  assert.equal(result.criteria[0].result, 'Pass');
}

export async function readOriginalPrRecovery(context, download) {
  const {binding: {observation}, repository, sha} = context;
  const {pr, report, read} = await readCanary(context);
  const {runId, attempt, jobId, workflowPath} = observation.closed;
  const runPath = 'actions/runs/' + runId + '/attempts/' + attempt;
  const [run, inventory, artifacts] = await Promise.all([
    read(runPath), read(runPath + '/jobs?per_page=100'),
    read('actions/runs/' + runId + '/artifacts?per_page=100'),
  ]);
  assert.equal(run.id, runId);
  assert.equal(run.run_attempt, attempt);
  assert.equal(run.event, 'workflow_dispatch');
  assert.equal(run.path, workflowPath);
  assert.equal(run.head_sha, sha);
  assert.equal(run.head_branch, 'main');
  assert.equal(run.repository?.full_name, repository);
  assert.equal(run.head_repository?.full_name, repository);
  assert.equal(run.status, 'completed');
  assert.equal(run.conclusion, 'success');
  assert.ok(Date.parse(run.created_at) > Date.parse(pr.merged_at));

  assert.ok(Array.isArray(inventory.jobs) && inventory.total_count === inventory.jobs.length &&
    inventory.total_count < 100);
  const executor = only(inventory.jobs.filter(job => job.name === 'Execute acceptance'), 'Agent executor');
  successfulJob(executor, run);
  completedStep(executor, 'Run read-only Acceptance Agent');
  completedStep(executor, 'Upload structured Acceptance Result');
  const updater = only(inventory.jobs.filter(job => job.name === 'Deterministic Issue updater'), 'Issue updater');
  assert.equal(updater.id, jobId);
  successfulJob(updater, run);
  completedStep(updater, 'Apply Acceptance Report and checkbox projection');
  assert.ok(Array.isArray(artifacts.artifacts) && artifacts.total_count === artifacts.artifacts.length &&
    artifacts.total_count < 100);
  const artifact = only(artifacts.artifacts.filter(item =>
    item.name === 'acceptance-result-' + observation.issue + '-pr-' + runId + '-' + attempt), 'acceptance result');
  assert.equal(artifact.id, observation.artifact.id);
  assert.equal(artifact.digest, observation.artifact.digest);
  assert.equal(artifact.workflow_run?.id, runId);
  assert.equal(artifact.workflow_run?.head_sha, sha);
  const result = await download(repository, artifact);
  verifyOriginalResult(result, observation);
  const row = report.rows.get(observation.criterion);
  assert.equal(row?.result, 'Pass');
  assert.ok(row.evidence.startsWith('run ' + runId + '; ref ' + observation.head + '; source ' + result.source + ';'));
  return {target_sha: sha, source_head: observation.head, pull: pr.number, source_issue: observation.issue,
    acceptance_run: runId, attempt, updater_job: updater.id, acceptance_artifact: artifact.id,
    contract_sha256: result.contract_sha256};
}

export function selfTestClosureCanaryReadback() {
  const observation = {issue: 1, head: 'a'.repeat(40), contract: 'b'.repeat(64), criterion: 'SC-01', closed: {runId: 3}};
  const result = {schema_version: 1, issue: 1, stage: 'pr', target_ref: observation.head,
    contract_sha256: observation.contract, run_id: 3, source: 'agent-qwen', selected_criteria: ['SC-01'],
    criteria: [{criterion: 'SC-01', result: 'Pass'}]};
  assert.doesNotThrow(() => verifyOriginalResult(result, observation));
  for (const mismatch of [{target_ref: 'c'.repeat(40)}, {contract_sha256: 'c'.repeat(64)}, {stage: 'post-merge'},
    {issue: 2}, {source: 'deterministic-caller'}, {selected_criteria: ['SC-01', 'SC-02']},
    {criteria: [{criterion: 'SC-01', result: 'Pending'}]}]) {
    assert.throws(() => verifyOriginalResult({...result, ...mismatch}, observation));
  }
}
