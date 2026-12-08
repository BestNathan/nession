import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import test from 'node:test';

import { verifyIssueEnvironmentDeveloper } from './issue-environment-developer.mjs';

const repo = 'BestNathan/nession';
const issueNumber = 5028;
const pullNumber = 5127;
const publisherRunId = 120078;
const workerId = 120068;
const head = 'a'.repeat(40);
const main = 'b'.repeat(40);
const store = 'c'.repeat(40);
const writer = 'd'.repeat(40);
const action = 'e'.repeat(64);
const trail = workerId + '-1-' + action + '.json';
const prefix = 'workflows/issues/' + issueNumber;
const producerPath = prefix + '/producer-results-v2/' + trail;
const intentPath = prefix + '/results/' + trail;
const branch = 'agent/' + issueNumber + '/qwen-' + action.slice(0, 16);
const createdAt = '2026-12-08T00:00:00Z';

function sha256(bytes) {
  return createHash('sha256').update(bytes).digest('hex');
}

function contents(path, value) {
  const bytes = Buffer.from(JSON.stringify(value, null, 2) + '\n');
  return { type: 'file', path, encoding: 'base64', size: bytes.length, content: bytes.toString('base64') };
}

function writerZip(sha) {
  const name = Buffer.from('qwen-publisher-result.json');
  const bytes = Buffer.from(JSON.stringify({ store_commit_sha: sha }));
  const local = Buffer.alloc(30);
  local.writeUInt32LE(0x04034b50);
  local.writeUInt16LE(name.length, 26);
  const central = Buffer.alloc(46);
  central.writeUInt32LE(0x02014b50);
  central.writeUInt32LE(bytes.length, 20);
  central.writeUInt32LE(bytes.length, 24);
  central.writeUInt16LE(name.length, 28);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50);
  end.writeUInt16LE(1, 8);
  end.writeUInt16LE(1, 10);
  end.writeUInt32LE(central.length + name.length, 12);
  end.writeUInt32LE(local.length + name.length + bytes.length, 16);
  return Buffer.concat([local, name, bytes, central, name, end]);
}

function fixture() {
  const issue = { id: 810028, number: issueNumber, state: 'open', updated_at: createdAt,
    repository_url: 'https://api.github.com/repos/' + repo, labels: [{ name: 'requirement' }] };
  const pull = { id: 810127, number: pullNumber, state: 'open', title: 'Improve Issue environment',
    draft: false, updated_at: createdAt, body: 'Refs #' + issueNumber,
    base: { sha: main, ref: 'main', repo: { full_name: repo } },
    head: { sha: head, ref: branch, repo: { full_name: repo } } };
  const baseRun = { run_attempt: 1, head_branch: 'main', head_sha: main, created_at: createdAt,
    event: 'workflow_dispatch', status: 'completed', conclusion: 'success',
    actor: { id: 41898282, login: 'github-actions[bot]' }, triggering_actor: { id: 41898282 },
    repository: { full_name: repo }, head_repository: { full_name: repo } };
  const publisher = { ...baseRun, id: publisherRunId, name: 'Store / Qwen Publisher',
    workflow_id: 408509751, path: '.github/workflows/store-qwen-publisher.yml' };
  const worker = { ...baseRun, id: workerId, name: 'Agent / Development', workflow_id: 99,
    path: '.github/workflows/agent-develop.yml' };
  const archive = writerZip(writer);
  const workerArtifact = { id: 71, digest: 'sha256:' + 'f'.repeat(64), expired: false,
    name: 'development-worker-' + workerId + '-1', workflow_run: { id: workerId, head_sha: main } };
  const publisherArtifact = { id: 72, digest: 'sha256:' + sha256(archive), expired: false,
    name: 'qwen-developer-v2-' + publisherRunId + '-1', workflow_run: { id: publisherRunId, head_sha: main } };
  const record = {
    schema_version: 2, kind: 'authenticated_agent_task_result', issue: issueNumber, action_id: action,
    result: { kind: 'developer', issue: issueNumber, run_id: workerId, run_attempt: 1,
      target_sha: head, outcome: 'implementation_ready', task_id: action },
    source: { repository: repo, path: worker.path, name: worker.name, run_id: workerId, attempt: 1,
      event: 'workflow_dispatch', ref: 'refs/heads/main', issue: issueNumber, task_id: action,
      agent_id: 'dev-qwen-01', input_sha: main, output_sha: head, verified: true },
    artifact: { id: workerArtifact.id, digest: workerArtifact.digest, json_sha256: '1'.repeat(64),
      source_run_id: workerId, source_run_attempt: 1 },
    acceptance_result: null,
    implementing_pr: { repository: repo, number: pullNumber, head_sha_at_attestation: head,
      relation: 'trusted_pr_head_at_result_attestation' },
  };
  const intent = {
    schema_version: 1, kind: 'trusted_qwen_publisher_write_ahead_intent', repository: repo,
    issue: issueNumber, action_id: action, worker_run_id: workerId, worker_run_attempt: 1,
    worker_sha: main, source_sha: main, worker_source_sha: main,
    checkpoint_version: 1, checkpoint_commit_sha: '1'.repeat(40),
    checkpoint_ciphertext_sha256: '2'.repeat(64), patch_sha256: '3'.repeat(64),
    file_manifest_sha256: '4'.repeat(64), file_count: 1,
    target_main_sha: main, branch, publisher_run_id: publisherRunId, publication: 'not_yet_attested',
  };
  const steps = [
    'Authenticate original Qwen and publish/reconcile one real PR',
    'Publish bounded Developer v2 producer and Store writer receipt',
  ].map(name => ({ name, status: 'completed', conclusion: 'success' }));
  const routes = {
    ['issues/' + issueNumber]: issue,
    ['pulls/' + pullNumber]: pull,
    'actions/workflows/store-qwen-publisher.yml': { id: publisher.workflow_id, path: publisher.path },
    'actions/workflows/agent-develop.yml': { id: worker.workflow_id, path: worker.path },
    'git/ref/heads/main': { ref: 'refs/heads/main', object: { type: 'commit', sha: main } },
    'git/ref/heads/agent-store': { ref: 'refs/heads/agent-store', object: { type: 'commit', sha: store } },
    ['actions/runs/' + publisherRunId + '/attempts/1']: publisher,
    ['actions/runs/' + workerId + '/attempts/1']: worker,
    ['actions/runs/' + publisherRunId + '/attempts/1/jobs?per_page=100']: { total_count: 1,
      jobs: [{ name: 'publish', status: 'completed', conclusion: 'success',
        run_id: publisherRunId, run_attempt: 1, head_sha: main, steps }] },
    ['actions/runs/' + publisherRunId + '/artifacts?per_page=100']: { total_count: 1, artifacts: [publisherArtifact] },
    ['actions/runs/' + workerId + '/artifacts?per_page=100']: { total_count: 1, artifacts: [workerArtifact] },
    ['compare/' + writer + '...' + store + '?per_page=1']: { status: 'ahead', merge_base_commit: { sha: writer } },
    ['commits/' + writer + '?per_page=100']: { sha: writer, files: [{ filename: producerPath, status: 'added' }] },
    ['contents/' + producerPath + '?ref=' + writer]: contents(producerPath, record),
    ['contents/' + producerPath + '?ref=' + store]: contents(producerPath, record),
    ['contents/' + intentPath + '?ref=' + writer]: contents(intentPath, intent),
  };
  const args = {
    publisherRunId, publisherAttempt: 1, issueNumber, pullNumber, expectedHead: head,
    ownerGrant: { issue_number: issueNumber, agent_id: 'dev-qwen-01' },
    get: async route => {
      assert.ok(Object.hasOwn(routes, route), 'unexpected source read ' + route);
      const result = routes[route];
      return structuredClone(typeof result === 'function' ? result() : result);
    },
    downloadZip: async id => {
      assert.equal(id, publisherArtifact.id);
      return archive;
    },
  };
  return { args, routes, publisher, worker, issue, pull, record, intent, steps, publisherArtifact };
}

test('authenticated Publisher deployment binds the current open Issue, exact PR HEAD and registered Developer', async () => {
  const { args } = fixture();
  const { issue, plan } = await verifyIssueEnvironmentDeveloper(args);
  assert.equal(issue.number, issueNumber);
  assert.deepEqual(plan, {
    handler: 'issue-environment', issue_number: issueNumber, action: 'deploy', agent_id: 'dev-qwen-01',
    target_sha: head, request_id: 'github:run:' + publisherRunId, created_at: createdAt,
  });
});

test('requires explicit owner authorization for exactly this Issue and supported registered Developer', async () => {
  for (const ownerGrant of [undefined, { issue_number: 12, agent_id: 'dev-qwen-01' },
    { issue_number: issueNumber, agent_id: 'missing' },
    { issue_number: issueNumber, agent_id: 'dev-cursor-01' },
    { issue_number: issueNumber, agent_id: 'dev-qwen-01', source_sha: head }]) {
    const { args } = fixture();
    await assert.rejects(() => verifyIssueEnvironmentDeveloper({ ...args, ownerGrant,
      get: assert.fail, downloadZip: assert.fail }), /owner grant/);
  }
});

test('rejects foreign, wrong-workflow, rerun, failed and incomplete Publisher provenance', async () => {
  for (const change of [{ path: '.github/workflows/file.yml' }, { run_attempt: 2 },
    { head_branch: 'fork' }, { conclusion: 'failure' }, { actor: { login: 'github-actions[bot]', id: 1 } },
    { head_repository: { full_name: 'fork/nession' } }]) {
    const { args, publisher } = fixture();
    Object.assign(publisher, change);
    await assert.rejects(() => verifyIssueEnvironmentDeveloper(args), /Publisher run/);
  }
  const { args, steps } = fixture();
  steps.pop();
  await assert.rejects(() => verifyIssueEnvironmentDeveloper(args), /Publisher job/);
});

test('rejects stale and foreign PRs, closed Issues and ambiguous or changed association', async () => {
  for (const change of [{ head: { sha: '1'.repeat(40), ref: branch, repo: { full_name: repo } } },
    { head: { sha: head, ref: branch, repo: { full_name: 'fork/nession' } } },
    { state: 'closed' }, { body: 'Refs #5028\nRefs #5029' }]) {
    const { args, pull } = fixture();
    Object.assign(pull, change);
    await assert.rejects(() => verifyIssueEnvironmentDeveloper(args), /exact PR/);
  }
  const closed = fixture();
  closed.issue.state = 'closed';
  await assert.rejects(() => verifyIssueEnvironmentDeveloper(closed.args), /open native Issue/);
  const raced = fixture();
  let read = 0;
  raced.routes['pulls/' + pullNumber] = () => read++ === 0 ? raced.pull : { ...raced.pull, body: 'Refs #5029' };
  await assert.rejects(() => verifyIssueEnvironmentDeveloper(raced.args), /changed/);
});

test('rejects forged artifacts, wrong Store ancestry, mutable evidence and unrelated write-ahead intent', async () => {
  const forged = fixture();
  forged.publisherArtifact.digest = 'sha256:' + '0'.repeat(64);
  await assert.rejects(() => verifyIssueEnvironmentDeveloper(forged.args), /Artifact digest/);
  const unprotected = fixture();
  unprotected.routes['compare/' + writer + '...' + store + '?per_page=1'].merge_base_commit.sha = main;
  await assert.rejects(() => verifyIssueEnvironmentDeveloper(unprotected.args), /protected Store ancestry/);
  const mutable = fixture();
  mutable.routes['contents/' + producerPath + '?ref=' + store] = contents(producerPath, { ...mutable.record, note: 'edit' });
  await assert.rejects(() => verifyIssueEnvironmentDeveloper(mutable.args), /Store receipt changed/);
  const wrongIntent = fixture();
  wrongIntent.routes['contents/' + intentPath + '?ref=' + writer] = contents(intentPath,
    { ...wrongIntent.intent, publisher_run_id: publisherRunId + 1 });
  await assert.rejects(() => verifyIssueEnvironmentDeveloper(wrongIntent.args), /Publisher Intent/);
});

test('the Developer producer and original Worker artifact must identify the same registered actor and immutable run', async () => {
  const differentAgent = fixture();
  differentAgent.record.source.agent_id = 'dev-cursor-01';
  for (const revision of [writer, store]) {
    differentAgent.routes['contents/' + producerPath + '?ref=' + revision] =
      contents(producerPath, differentAgent.record);
  }
  await assert.rejects(() => verifyIssueEnvironmentDeveloper(differentAgent.args), /registered agent/);
  const wrongWorker = fixture();
  wrongWorker.worker.workflow_id++;
  await assert.rejects(() => verifyIssueEnvironmentDeveloper(wrongWorker.args), /Worker run identity/);
  const wrongArchive = fixture();
  wrongArchive.routes['actions/runs/' + workerId + '/artifacts?per_page=100'].artifacts[0].digest =
    'sha256:' + '0'.repeat(64);
  await assert.rejects(() => verifyIssueEnvironmentDeveloper(wrongArchive.args), /Worker Artifact differs/);
});

test('a native Issue closing while the Publisher is checked prevents an otherwise valid deploy', async () => {
  const { args, issue, routes } = fixture();
  let count = 0;
  routes['issues/' + issueNumber] = () => count++ === 0 ? issue : { ...issue, state: 'closed' };
  await assert.rejects(() => verifyIssueEnvironmentDeveloper(args), /changed/);
});
