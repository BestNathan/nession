'use strict';
// Read-only proof helpers for #3845 post-merge Acceptance Cases (SC-02, SC-03).
// Re-reads immutable GitHub Actions runs/jobs/PRs and public raw Store/Metrics
// bytes (pinned to exact hashes/paths) plus runs exact-SHA canonical selftests.
// Nothing here writes a Store, Issue, PR or workflow.
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const path = require('node:path');
const { execFileSync } = require('node:child_process');

const root = path.resolve(__dirname, '../../..');
const REPO = 'BestNathan/nession';
const API = 'https://api.github.com/repos/' + REPO;
const RAW = 'https://raw.githubusercontent.com/' + REPO + '/';
const HEX40 = /^[a-f0-9]{40}$/;

const NODE_CHAIN_5481 = Object.freeze({
  issue: 5481,
  prNumber: 5483,
  branch: 'agent/5481/qwen-8c7491bc1a2ce449',
  file: 'docs/architecture/agent-workflow-durability.md',
  baseSha: '36784e7427f23eac78c178cec550d3212afdeae5',
  review2WorkflowSha: '75aceb098c362ffe375a2cb23b749b49add562c0',
  headA: 'b3b505c6601db6e79d1888d30825de4df2d3de5f',
  headB: '1e79dc35a2008ad0e7f9f3cffa5786647ffaef5b',
  nativeSessionId: '513c3537-4167-45a1-97fd-787b23a26c2e',
  nodeHarnessDigest: '9b6bc1866b5c0893091883839d7654c74a87614ee606b14c60e5a9949cf07bfc',
  cliVersion: '2.1.312',
  model: 'qwen3.7-plus',
  endpoint: 'https://coding.dashscope.aliyuncs.com/apps/anthropic',
  stateHeadSha256: '7e67ed02461c36fdbf5bc0390b767a24c4eac639f5410a51750fe88a55741527',
  stateVersion: 29,
  threadId: '28f285c073128b5c5cd613496998394d4d659606704f6ed5b87108115c38869d',
  runs: Object.freeze({
    developer1: Object.freeze({
      id: 50067859263, attempt: 1, name: 'Agent / Development',
      path: '.github/workflows/agent-develop.yml', event: 'workflow_dispatch',
      headSha: '36784e7427f23eac78c178cec550d3212afdeae5', actor: 'github-actions[bot]',
    }),
    publisher1: Object.freeze({ id: 50068379457, attempt: 1 }),
    reviewer1: Object.freeze({
      id: 50071010765, attempt: 1, name: 'Agent / Review',
      path: '.github/workflows/agent-review.yml', event: 'workflow_dispatch',
      headSha: '36784e7427f23eac78c178cec550d3212afdeae5', actor: 'github-actions[bot]',
    }),
    developer2: Object.freeze({
      id: 50072227879, attempt: 1, name: 'Agent / Development',
      path: '.github/workflows/agent-develop.yml', event: 'workflow_dispatch',
      headSha: '36784e7427f23eac78c178cec550d3212afdeae5', actor: 'github-actions[bot]',
    }),
    publisher2: Object.freeze({ id: 50072815751, attempt: 1 }),
    reviewer2: Object.freeze({
      id: 50073907659, attempt: 1, name: 'Agent / Review',
      path: '.github/workflows/agent-review.yml', event: 'workflow_dispatch',
      headSha: '75aceb098c362ffe375a2cb23b749b49add562c0', actor: 'github-actions[bot]',
    }),
  }),
  actions: Object.freeze({
    dev1: '8c7491bc1a2ce44964c45928bc8056def6bd58d36089fdab109a2db0f3606f3c',
    review1: 'a1a7ac02a517fc528236ec557ee51480e118755af49c47256490c09d22f1473a',
    dev2: '7beae41c7351926dab75490309846a962d89f21984dc54f453eec22ca3735778',
    review2: 'fa919a86528f98d3b740664061703ff173e454033ceb645c9f667dd9dad7ad34',
  }),
  checkpoints: Object.freeze({
    v1: Object.freeze({
      version: 1,
      commit: '1ddb1ccca8d45fc487c7ce9f7eccc80917f86500',
      ciphertext: 'e7d9aaf3ccb2f6ceb844a71090bbc4c32a0f60eeb50279e5cc986bd62d885fba',
      path: 'roles/developer/dev-qwen-01/issues/5481/checkpoints/00000001.json',
      receipt: 'roles/developer/dev-qwen-01/issues/5481/runs/50067859263-1.json',
    }),
    v2: Object.freeze({
      version: 2,
      commit: '5320a27ee497efc99399f8f35082cb061a012a36',
      ciphertext: 'e7ce48e4e3c0524dd5af6dad7233b3991bf69e654c11dc5cb0b3bebd9c6be885',
      path: 'roles/developer/dev-qwen-01/issues/5481/checkpoints/00000002.json',
      receipt: 'roles/developer/dev-qwen-01/issues/5481/runs/50072227879-1.json',
    }),
  }),
});

class TransientReadbackError extends Error {
  constructor(message) {
    super(message);
    this.transient = true;
  }
}

function targetSha() {
  const sha = String(process.env.NESSION_ACCEPTANCE_TARGET_SHA || '');
  assert.match(sha, HEX40, 'exact Acceptance target SHA is required');
  const head = execFileSync('git', ['rev-parse', 'HEAD'], { cwd: root, encoding: 'utf8' }).trim();
  assert.equal(head, sha, 'checkout HEAD is not the Acceptance target SHA');
  return sha;
}

function runNode(script, argsOrTimeout = 240000, timeoutMaybe) {
  const args = Array.isArray(argsOrTimeout) ? argsOrTimeout : [];
  const timeout = Array.isArray(argsOrTimeout) ? (timeoutMaybe ?? 240000) : argsOrTimeout;
  return execFileSync(process.execPath, [path.join(root, script), ...args], {
    cwd: root,
    encoding: 'utf8',
    timeout,
    maxBuffer: 8 * 1024 * 1024,
    env: { ...process.env, GITHUB_REPOSITORY: REPO, GH_TOKEN: '', GITHUB_TOKEN: '' },
  });
}

function requireSummary(output, text, label) {
  if (!String(output).includes(text)) {
    throw new Error(label + ' did not report: ' + text + '\n' + String(output).slice(-3500));
  }
}

async function fetchPublic(url, { asJson = true } = {}) {
  const host = new URL(url).hostname;
  assert.ok(host === 'api.github.com' || host === 'raw.githubusercontent.com',
    'unexpected public read host: ' + host);
  const headers = {
    Accept: 'application/vnd.github+json',
    'User-Agent': 'nession-3845-post-merge-proof',
    'Cache-Control': 'no-cache',
  };
  if (host === 'api.github.com') {
    const token = process.env.GITHUB_TOKEN || process.env.GH_TOKEN;
    if (token) headers.Authorization = 'Bearer ' + token;
  }
  let response;
  try {
    response = await fetch(url, {
      headers,
      redirect: 'error',
      credentials: 'omit',
      signal: AbortSignal.timeout(25000),
    });
  } catch (error) {
    throw new TransientReadbackError('public read failed: ' +
      String(error && error.message ? error.message : error));
  }
  if (response.status === 403 || response.status === 429 || response.status >= 500) {
    throw new TransientReadbackError(
      'public read temporarily unavailable (HTTP ' + response.status + ' ' +
      new URL(url).pathname + ')');
  }
  assert.equal(response.status, 200,
    'public GitHub evidence unavailable: HTTP ' + response.status + ' ' +
    new URL(url).pathname);
  return asJson ? response.json() : Buffer.from(await response.arrayBuffer());
}

async function api(route) {
  return fetchPublic(API + route, { asJson: true });
}

async function rawStore(storePath) {
  const bytes = await fetchPublic(RAW + 'agent-store/' + storePath, { asJson: false });
  assert.ok(bytes.length > 1 && bytes.length <= 1024 * 1024,
    'raw Store blob is empty or oversized: ' + storePath);
  return bytes;
}

async function rawStoreJson(storePath) {
  return JSON.parse((await rawStore(storePath)).toString('utf8'));
}

async function rawMetricsJson(metricsPath) {
  const bytes = await fetchPublic(RAW + 'metrics/' + metricsPath, { asJson: false });
  assert.ok(bytes.length > 1 && bytes.length <= 1024 * 1024,
    'raw Metrics blob is empty or oversized: ' + metricsPath);
  return JSON.parse(bytes.toString('utf8'));
}

async function assertAncestor(sha, target) {
  assert.match(sha, HEX40, 'chain SHA must be 40-char hex');
  const comparison = await api('/compare/' + sha + '...' + target);
  assert.equal(comparison.merge_base_commit?.sha, sha,
    'chain SHA ' + sha + ' is not an ancestor of Acceptance target ' + target);
  assert.ok(['ahead', 'identical'].includes(comparison.status),
    'unexpected GitHub compare status for chain SHA ' + sha);
}

async function verifyRun(spec) {
  const run = await api('/actions/runs/' + spec.id);
  assert.equal(run.id, spec.id);
  assert.equal(run.run_attempt, spec.attempt);
  assert.equal(run.name, spec.name);
  assert.equal(run.path, spec.path);
  assert.equal(run.event, spec.event);
  assert.equal(run.head_sha, spec.headSha);
  assert.equal(run.head_branch, 'main');
  assert.equal(run.status, 'completed');
  assert.equal(run.conclusion, 'success');
  assert.equal(run.actor?.login, spec.actor);
  assert.equal(run.repository?.full_name, REPO);
  assert.equal(run.head_repository?.full_name, REPO);
  return run;
}

async function verifyJobSteps(runId, jobName, requiredSuccessSteps) {
  const payload = await api('/actions/runs/' + runId + '/jobs?per_page=100');
  const job = (payload.jobs || []).find((item) => item.name === jobName);
  assert.ok(job, 'run ' + runId + ' missing job ' + jobName);
  assert.equal(job.conclusion, 'success',
    'run ' + runId + ' job ' + jobName + ' did not succeed');
  const steps = Array.isArray(job.steps) ? job.steps : [];
  for (const step of steps) {
    assert.doesNotMatch(String(step.name || ''), /\bdocker\b/i,
      'run ' + runId + ' job ' + jobName + ' contains a Docker step: ' + step.name);
  }
  for (const required of requiredSuccessSteps) {
    const found = steps.find((step) => step.name === required);
    assert.ok(found && found.conclusion === 'success',
      'run ' + runId + ' job ' + jobName + ' missing successful step: ' + required);
  }
  return job;
}

async function readVerifiedState5481() {
  const pointer = await rawStoreJson('workflows/issues/5481/head.json');
  assert.equal(pointer.version, NODE_CHAIN_5481.stateVersion);
  assert.equal(pointer.path, 'workflows/issues/5481/states/00000029.json');
  assert.equal(pointer.sha256, NODE_CHAIN_5481.stateHeadSha256);
  const stateBytes = await rawStore(pointer.path);
  const digest = crypto.createHash('sha256').update(stateBytes).digest('hex');
  assert.equal(digest, pointer.sha256,
    'agent-store head does not commit the exact state v29 bytes');
  const state = JSON.parse(stateBytes.toString('utf8'));
  assert.equal(state.schema_version, 2);
  assert.equal(state.issue, NODE_CHAIN_5481.issue);
  assert.equal(state.version, NODE_CHAIN_5481.stateVersion);
  assert.equal(state.thread?.id, NODE_CHAIN_5481.threadId);
  assert.equal(state.assignments?.developer, 'dev-qwen-01');
  assert.equal(state.assignments?.reviewer, 'review-qwen-01');
  assert.equal(state.assignments?.acceptor, 'accept-qwen-01');
  return state;
}

function verifyNodeHarnessDigest() {
  const nodeDigest = crypto.createHash('sha256').update(JSON.stringify({
    schema_version: 1,
    role: 'developer',
    provider: 'claude-code',
    agent_id: 'dev-qwen-01',
    environment: 'dev-claude-qwen',
    model: NODE_CHAIN_5481.model,
    endpoint: NODE_CHAIN_5481.endpoint,
    cli_version: NODE_CHAIN_5481.cliVersion,
    tools: ['Read', 'Grep', 'Glob', 'Edit', 'Write'],
    native_format: 'claude-jsonl-v1',
    execution: 'node-24',
  })).digest('hex');
  const dockerDigest = crypto.createHash('sha256').update(JSON.stringify({
    schema_version: 1,
    role: 'developer',
    provider: 'claude-code',
    agent_id: 'dev-qwen-01',
    environment: 'dev-claude-qwen',
    model: NODE_CHAIN_5481.model,
    endpoint: NODE_CHAIN_5481.endpoint,
    cli_version: NODE_CHAIN_5481.cliVersion,
    tools: ['Read', 'Grep', 'Glob', 'Edit', 'Write'],
    native_format: 'claude-jsonl-v1',
    sandbox: 'docker-v1',
  })).digest('hex');
  assert.equal(nodeDigest, NODE_CHAIN_5481.nodeHarnessDigest,
    'computed Node-24 Qwen harness digest does not match #5481 checkpoints');
  assert.notEqual(nodeDigest, dockerDigest,
    'Node-24 harness digest must differ from legacy docker-v1 digest');
  return nodeDigest;
}

function pass(summary, evidence) {
  assert.ok(Array.isArray(evidence) && evidence.length > 0);
  process.stdout.write(JSON.stringify({ status: 'pass', summary, evidence }) + '\n');
}

function failOrPending(error) {
  const message = String(error && error.message ? error.message : error);
  if (error && error.transient) {
    process.stdout.write(JSON.stringify({
      status: 'pending',
      summary: 'Public readback is temporarily unavailable: ' + message.slice(-4000),
      evidence: [],
    }) + '\n');
    return;
  }
  process.stdout.write(JSON.stringify({
    status: 'fail',
    summary: message.slice(-4400),
    evidence: [{
      type: 'runtime',
      value: 'exact-SHA selftest or public GitHub/Store/Metrics proof did not establish the criterion',
    }],
  }) + '\n');
  process.exitCode = 1;
}

module.exports = {
  assert,
  NODE_CHAIN_5481,
  TransientReadbackError,
  targetSha,
  runNode,
  requireSummary,
  api,
  rawStore,
  rawStoreJson,
  rawMetricsJson,
  assertAncestor,
  verifyRun,
  verifyJobSteps,
  readVerifiedState5481,
  verifyNodeHarnessDigest,
  pass,
  failOrPending,
};
