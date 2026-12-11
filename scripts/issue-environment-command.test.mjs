import assert from 'node:assert/strict';
import test from 'node:test';
import { commandPlan, dispatchInputs, parseCommand, workflowTitle } from './github-comment-command.mjs';

const repository = 'BestNathan/nession';
const api = 'https://api.github.com/repos/' + repository;
const owner = { login: 'BestNathan', id: 26139217, type: 'User' };
const timestamp = '2026-12-08T02:00:00Z';
const sha = 'a'.repeat(40);
const allocation = '0f3de822-2550-4120-942d-076ff1760a11';

function plan(body, overrides = {}, issueOverrides = {}) {
  const issue = { number: 5028, state: 'open', repository_url: api, ...issueOverrides };
  const comment = {
    body, id: 55, user: owner, author_association: 'OWNER', created_at: timestamp,
    updated_at: timestamp, issue_url: api + '/issues/5028', ...overrides,
  };
  const event = { action: 'created', repository: { full_name: repository }, sender: comment.user, issue, comment };
  return commandPlan(event, comment, issue, null, 'admin');
}

test('environment dispatch carries the immutable Issue comment, action and exact SHA', () => {
  const deploy = plan('/env deploy ' + sha);
  assert.equal(deploy?.handler, 'issue-environment');
  assert.deepEqual(dispatchInputs(deploy), {
    issue_number: '5028', source_comment_id: '55', action: 'deploy', source_sha: sha, allocation_id: '',
  });
  assert.equal(workflowTitle(deploy), 'Comment Issue Environment #5028 comment:55');
  assert.equal(dispatchInputs(plan('/env release ' + allocation)).allocation_id, allocation);
  assert.equal(plan('/env acquire')?.action, 'acquire');
  assert.equal(plan('/env status')?.action, 'status');
});

test('a deploy may select a role subset without changing the dispatch tuple', () => {
  const selective = plan('/env deploy ' + sha + ' roles=server');
  assert.deepEqual(selective.roles, ['server']);
  assert.deepEqual(dispatchInputs(selective), {
    issue_number: '5028', source_comment_id: '55', action: 'deploy', source_sha: sha, allocation_id: '',
  });
  assert.deepEqual(plan('/env deploy ' + sha + ' roles=server,ui').roles, ['server', 'ui']);
  assert.deepEqual(plan('/env deploy ' + sha + ' roles=agent,server,ui').roles,
    ['agent', 'server', 'ui']);
  for (const command of ['/env deploy ' + sha + ' roles=', '/env deploy ' + sha + ' roles=server,',
    '/env deploy ' + sha + ' roles=Server', '/env deploy ' + sha + ' roles=server,server',
    '/env acquire roles=server', '/env deploy ' + sha + ' roles=server extra']) {
    assert.equal(parseCommand(command), null, command);
  }
  // The dispatch tuple carries no role input: the trusted writer re-reads the
  // original comment body and derives the selection from that authority.
  assert.equal(dispatchInputs(selective).roles, undefined);
});

test('rejects stale, unauthenticated, mismatched and malformed environment comments', () => {
  for (const command of ['/env deploy main', '/env deploy ' + sha + '\n', '/env release',
    '/env acquire extra', '/env deploy ' + sha.slice(7), '/env release staging']) {
    assert.equal(parseCommand(command), null, command);
  }
  assert.equal(plan('/env acquire', { updated_at: '2026-12-08T04:00:00Z' }), null);
  assert.equal(plan('/env acquire', { issue_url: api + '/issues/11' }), null);
  assert.equal(plan('/env acquire', { user: { ...owner, id: 123 } }), null);
  assert.equal(plan('/env acquire', { user: { ...owner, type: 'Bot' } }), null);
  assert.equal(plan('/env acquire', {}, { state: 'closed' }), null);
  assert.equal(plan('/env acquire', {}, { pull_request: {} }), null);
});

test('writer re-authenticates the original comment, current Issue and dispatch tuple', async () => {
  const { verifyIssueEnvironmentCommand } = await import('./issue-environment-command.mjs');
  const issue = { number: 5028, state: 'open', repository_url: api };
  const comment = {
    body: '/env deploy ' + sha, id: 55, user: owner, author_association: 'OWNER',
    created_at: timestamp, updated_at: timestamp, issue_url: api + '/issues/5028',
  };
  const read = async route => route.endsWith('/issues/5028') ? issue : comment;
  const input = { issue_number: '5028', source_comment_id: '55', action: 'deploy', source_sha: sha };
  assert.equal((await verifyIssueEnvironmentCommand(input, read)).issue, issue);
  for (const overrides of [{ action: 'status' }, { source_sha: 'b'.repeat(40) },
    { source_comment_id: '56' }, { issue_number: '1' }, { allocation_id: allocation }]) {
    await assert.rejects(verifyIssueEnvironmentCommand({ ...input, ...overrides }, read));
  }
  issue.state = 'closed';
  await assert.rejects(verifyIssueEnvironmentCommand(input, read), /stale/);
});

test('trusted downstream dispatch uses the API receipt Run ID and reauthenticates its identity', async () => {
  const { dispatchIssueWorkflow, readIssueWorkflowRun, wakeIssueDeploymentIngest } = await import('./issue-environment-command.mjs');
  const workflow = 'deploy-identity.yml';
  const input = { environment: 'staging-01' };
  const dispatch = async (route, opts) => {
    assert.match(route, /actions\/workflows\/deploy-identity\.yml\/dispatches$/);
    assert.deepEqual(opts, { method: 'POST', body: { ref: 'main', return_run_details: true, inputs: input } });
    return { workflow_run_id: 117 };
  };
  assert.equal(await dispatchIssueWorkflow(workflow, input, dispatch), 117);
  await assert.rejects(dispatchIssueWorkflow('deploy-manual.yml', input, dispatch), /unregistered/);
  await assert.rejects(dispatchIssueWorkflow('deploy-identity-ingest.yml', input, dispatch), /unregistered/);
  await wakeIssueDeploymentIngest(117, async (route, options) => {
    assert.equal(route, '/repos/' + repository + '/dispatches');
    assert.deepEqual(options, { method: 'POST', body: {
      event_type: 'nession-issue-deployment-ingest', client_payload: { source_run_id: 117 },
    } });
  });
  const bot = { id: 41898282 };
  const repo = { full_name: repository };
  const run = { id: 117, repository: repo, head_repository: repo, head_branch: 'main',
    event: 'workflow_dispatch', run_attempt: 1, actor: bot, triggering_actor: bot,
    path: '.github/workflows/deploy-identity.yml@refs/heads/main' };
  assert.equal(await readIssueWorkflowRun(workflow, 117, async () => run), run);
  for (const override of [{ id: 4 }, { run_attempt: 2 }, { actor: owner }, { head_branch: 'staging' },
    { path: '.github/workflows/deploy-manual.yml' }])
    await assert.rejects(readIssueWorkflowRun(workflow, 117, async () => ({ ...run, ...override })), /untrusted/);
});

test('a freshly dispatched Run read tolerates only bounded pre-consistency 404s', async () => {
  const { IssueEnvironmentGitHubError, waitIssueWorkflowRun } = await import('./issue-environment-command.mjs');
  const bot = { id: 41898282 };
  const repo = { full_name: repository };
  const run = { id: 117, repository: repo, head_repository: repo, head_branch: 'main',
    event: 'workflow_dispatch', run_attempt: 1, actor: bot, triggering_actor: bot,
    path: '.github/workflows/deploy-identity.yml@refs/heads/main' };
  const notFound = () => new IssueEnvironmentGitHubError(404);
  const sleeps = [];
  let reads = 0;
  const flaky = async () => { reads += 1; if (reads < 3) throw notFound(); return run; };
  assert.equal(await waitIssueWorkflowRun('deploy-identity.yml', 117, {
    read: flaky, sleep: async ms => { sleeps.push(ms); },
  }), run);
  assert.equal(reads, 3);
  assert.deepEqual(sleeps, [5000, 5000]);

  reads = 0;
  const denied = async () => { reads += 1; throw new IssueEnvironmentGitHubError(403); };
  await assert.rejects(waitIssueWorkflowRun('deploy-identity.yml', 117, { read: denied, sleep: async () => {} }),
    /failed \(403\)/);
  assert.equal(reads, 1, 'a non-404 API failure is not retried');

  reads = 0;
  const absent = async () => { reads += 1; throw notFound(); };
  await assert.rejects(waitIssueWorkflowRun('deploy-identity.yml', 117, { read: absent, sleep: async () => {} }),
    /failed \(404\)/);
  assert.equal(reads, 6, 'a persistent 404 stays bounded');
});

test('a Publisher request cannot borrow a comment or pass release authorization', async () => {
  const { sourceInputs, verifyIssueEnvironmentSource } = await import('./issue-environment-source.mjs');
  const source = {
    GITHUB_REPOSITORY: repository, GITHUB_REF: 'refs/heads/main',
    NESSION_ISSUE_ENVIRONMENT_POOL: 'enabled', ISSUE_NUMBER: '5028', ISSUE_ENV_PUBLISHER: '117:5127',
    ISSUE_ENV_SOURCE_SHA: sha,
  };
  assert.deepEqual(sourceInputs({ issue_number: 5028, source_publisher: '117:5127' }),
    { issue_number: '5028', source_publisher: '117:5127' });
  assert.deepEqual(sourceInputs({ issue_number: 5028, comment_id: 55 }),
    { issue_number: '5028', source_comment_id: '55' });
  await assert.rejects(verifyIssueEnvironmentSource('deploy', { ...source, SOURCE_COMMENT_ID: '55' }),
    /untrusted Issue Developer/);
  await assert.rejects(verifyIssueEnvironmentSource('release', { ...source, ISSUE_ENV_RELEASE_ID: allocation }),
    /untrusted Issue Developer/);
  await assert.rejects(verifyIssueEnvironmentSource('deploy', { ...source, ISSUE_ENV_PUBLISHER: '117' }),
    /untrusted Issue Developer/);
});
