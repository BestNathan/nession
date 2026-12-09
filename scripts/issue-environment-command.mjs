import { setTimeout } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';

import { commandPlan } from './github-comment-command.mjs';

export const ISSUE_ENVIRONMENT_REPO = 'BestNathan/nession';
const API = '/repos/' + ISSUE_ENVIRONMENT_REPO;

export class IssueEnvironmentGitHubError extends Error {
  constructor(status) {
    super('Issue environment GitHub request failed (' + status + ')');
    this.status = status;
  }
}

function positiveId(value) {
  const id = Number(value);
  if (!/^[1-9][0-9]{0,15}$/.test(String(value ?? '')) || !Number.isSafeInteger(id))
    throw new Error('invalid Issue or comment identity');
  return id;
}

export async function issueEnvironmentGitHub(route, { method = 'GET', body } = {}) {
  const token = process.env.GH_TOKEN || process.env.GITHUB_TOKEN;
  if (!token || !route.startsWith(API + '/')) throw new Error('trusted repository API context required');
  const response = await fetch('https://api.github.com' + route, {
    method,
    headers: {
      Accept: 'application/vnd.github+json', Authorization: 'Bearer ' + token,
      'X-GitHub-Api-Version': '2022-11-28',
      ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
    },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    signal: AbortSignal.timeout(30000),
  });
  if (!response.ok) throw new IssueEnvironmentGitHubError(response.status);
  return response.status === 204 ? null : response.json();
}

export async function readNativeIssue(issueNumber, read = issueEnvironmentGitHub) {
  const number = positiveId(issueNumber);
  const issue = await read(API + '/issues/' + number);
  if (issue?.number !== number || issue.pull_request ||
      issue.repository_url !== 'https://api.github.com' + API ||
      !['open', 'closed'].includes(issue.state)) throw new Error('verified native Issue required');
  return issue;
}

export async function readIssueLifecycleEpoch(issueNumber, read = issueEnvironmentGitHub) {
  const number = positiveId(issueNumber);
  const events = await read(API + '/issues/' + number + '/events?per_page=100');
  if (!Array.isArray(events) || events.length >= 100) throw new Error('bounded Issue lifecycle history exhausted');
  const changes = events.filter(event => ['closed', 'reopened'].includes(event.event))
    .map(event => event.created_at);
  if (changes.some(value => typeof value !== 'string' ||
    !/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(value) || !Number.isFinite(Date.parse(value))))
    throw new Error('malformed Issue lifecycle event timestamp');
  return changes.sort().at(-1);
}

export async function verifyIssueEnvironmentCommand(input, read = issueEnvironmentGitHub) {
  const number = positiveId(input.issue_number);
  const commentId = positiveId(input.source_comment_id);
  const [issue, comment] = await Promise.all([
    readNativeIssue(number, read), read(API + '/issues/comments/' + commentId),
  ]);
  const plan = commandPlan({
    action: 'created', repository: { full_name: ISSUE_ENVIRONMENT_REPO }, issue,
    sender: comment?.user,
    comment: { id: commentId, body: comment?.body, user: comment?.user },
  }, comment, issue, null);
  if (plan?.handler !== 'issue-environment' || plan.action !== input.action ||
      (plan.target_sha ?? '') !== (input.source_sha ?? '') ||
      (plan.allocation_id ?? '') !== (input.allocation_id ?? ''))
    throw new Error('unverified or stale Issue environment command');
  return { plan, issue };
}

const DISPATCH_WORKFLOWS = new Set(['release-snapshot.yml', 'deploy-identity.yml']);

export async function wakeIssueDeploymentIngest(id, request = issueEnvironmentGitHub) {
  await request(API + '/dispatches', {
    method: 'POST',
    body: { event_type: 'nession-issue-deployment-ingest', client_payload: { source_run_id: positiveId(id) } },
  });
}

export async function dispatchIssueWorkflow(workflow, inputs, request = issueEnvironmentGitHub) {
  if (!DISPATCH_WORKFLOWS.has(workflow)) throw new Error('unregistered Issue environment workflow');
  const receipt = await request(API + '/actions/workflows/' + workflow + '/dispatches', {
    method: 'POST', body: { ref: 'main', return_run_details: true, inputs },
  });
  return positiveId(receipt?.workflow_run_id);
}

export function requireIssueWorkflowRun(workflow, id, run) {
  const number = positiveId(id);
  if (!DISPATCH_WORKFLOWS.has(workflow)) throw new Error('unregistered Issue environment workflow');
  if (run?.id !== number || run?.repository?.full_name !== ISSUE_ENVIRONMENT_REPO ||
      run.head_repository?.full_name !== ISSUE_ENVIRONMENT_REPO || run.head_branch !== 'main' ||
      run.event !== 'workflow_dispatch' || run.run_attempt !== 1 ||
      run.actor?.id !== 41898282 || run.triggering_actor?.id !== 41898282 ||
      run.path?.split('@')[0] !== '.github/workflows/' + workflow) {
    throw new Error('untrusted Issue environment dispatch run');
  }
  return run;
}

export async function readIssueWorkflowRun(workflow, id, read = issueEnvironmentGitHub) {
  const number = positiveId(id);
  return requireIssueWorkflowRun(workflow, number, await read(API + '/actions/runs/' + number));
}

// A dispatch receipt can precede GitHub's read consistency for the new Run.
// Tolerate only a bounded 404 for the exact dispatched Run; every successful
// read still passes the full requireIssueWorkflowRun identity checks.
export async function waitIssueWorkflowRun(workflow, id, {
  read = issueEnvironmentGitHub, sleep = setTimeout, attempts = 6,
} = {}) {
  for (let attempt = 1; ; attempt++) {
    try {
      return await readIssueWorkflowRun(workflow, id, read);
    } catch (error) {
      if (!(error instanceof IssueEnvironmentGitHubError) || error.status !== 404 || attempt >= attempts) throw error;
      await sleep(5000);
    }
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (process.argv[2] === 'read-identity') {
    const run = await readIssueWorkflowRun('deploy-identity.yml', process.argv[3]);
    if (run.status !== 'completed' || run.conclusion !== 'success') throw new Error('Identity not completed successfully');
    console.log(JSON.stringify(run));
  } else {
    throw new Error('invalid Issue command reader operation');
  }
}
