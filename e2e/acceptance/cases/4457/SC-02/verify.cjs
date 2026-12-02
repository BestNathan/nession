'use strict';
// #4457 SC-02: Git status/diff/preview and an authorized local write operate
// on the selected verified Sandbox execution and its actual Git, not the
// Agent host or another Session's same-named path.
//
// The Case drives the real Server + Agent + tmux + Sandbox launcher:
//
// 1. two Sessions each Enter an isolated Workspace at `/workspace` (distinct
//    physical workspaces, same visible path);
// 2. the product Git units are addressed to each Session's active Pane;
// 3. status/diff/preview must read that execution's workspace, a stage must
//    write its index, and neither Session may observe the other's file;
// 4. a stale snapshot from a killed Session cannot mutate its successor;
// 5. native execution, Pane and mount receipts are attached.
//
// The full proof needs an approved in-Sandbox Git executor. The current Agent
// refuses a Sandbox context with `sandbox_execution_unsupported` (no host
// fallback), so this Case reports Pending with that typed reason until the
// executor exists; it never simulates the proof with host Git.
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const { pending } = require('../../../shared/sandbox-cases.cjs');
const {
  runtimeFromEnv,
  openClient,
  createSession,
  killSession,
  context,
  preflight,
  enter,
  isolationPolicy,
} = require('../../../shared/sandbox-capability-cases.cjs');

const AGENT_ID = 'e2e-test-node';
const runtime = runtimeFromEnv();

function emit(result) {
  process.stdout.write(JSON.stringify(result) + '\n');
  if (result.status === 'fail') process.exitCode = 1;
}

function gitAsk(client, wire, payload, timeoutMs) {
  return client.request(wire, { agent_id: AGENT_ID, ...payload }, timeoutMs);
}

const SCRUBBED_ENV = [
  'GIT_DIR',
  'GIT_WORK_TREE',
  'GIT_INDEX_FILE',
  'GIT_OBJECT_DIRECTORY',
  'GIT_ALTERNATE_OBJECT_DIRECTORIES',
  'GIT_CEILING_DIRECTORIES',
];

function hostGit(dir, args) {
  const env = { ...process.env };
  for (const name of SCRUBBED_ENV) delete env[name];
  return execFileSync('git', ['-C', dir, ...args], {
    env,
    encoding: 'utf8',
    timeout: 20_000,
    stdio: ['ignore', 'pipe', 'pipe'],
  }).trim();
}

function seedWorkspace(workspace, name, { modified, untracked }) {
  fs.mkdirSync(workspace, { recursive: true });
  hostGit(workspace, ['init', '-q', '-b', 'main']);
  hostGit(workspace, ['config', 'user.name', 'Acceptance Test']);
  hostGit(workspace, ['config', 'user.email', 'acceptance@example.com']);
  fs.writeFileSync(path.join(workspace, 'a.txt'), 'one\n');
  hostGit(workspace, ['add', 'a.txt']);
  hostGit(workspace, ['commit', '-qm', 'initial ' + name]);
  fs.writeFileSync(path.join(workspace, 'a.txt'), 'two\n');
  fs.writeFileSync(path.join(workspace, untracked), 'canary-' + name + '\n');
}

/** The host path that is bound at the execution's `/workspace`. */
function workspacePath(record) {
  if (record.overlay && record.overlay.mountpoint) {
    return record.overlay.mountpoint;
  }
  const composition = record.effective_policy
    && record.effective_policy.filesystem
    && record.effective_policy.filesystem.composition;
  if (composition && composition.workspace && composition.workspace.write) {
    return composition.workspace.write;
  }
  return null;
}

/** The policy an isolated `/workspace` proof needs: baseline isolation plus a
 * Session-owned managed Workspace resolved at the implicit `/workspace`. */
function workspacePolicy() {
  return {
    ...isolationPolicy(),
    filesystem: {
      access: { read: [], write: [] },
      workspace: { kind: 'auto' },
    },
  };
}

async function enterWithWorkspace(client, sessionId, runtimeHome) {
  const outside = await context(client, sessionId);
  if (!outside.success || !outside.context) {
    return { blocked: 'the Sandbox context read was refused: ' + JSON.stringify(outside) };
  }
  if (!outside.context.enterable) {
    return {
      blocked:
        'this runner cannot offer a verified Enter from the native Pane: catalog=' +
        outside.context.catalog.status +
        ' backend=' + (outside.context.catalog.backend || 'none') +
        ' reason=' + (outside.context.reason || outside.context.catalog.reason || 'unknown'),
    };
  }
  const policy = workspacePolicy();
  const checked = await preflight(
    client,
    sessionId,
    outside.context.generation,
    policy,
    runtimeHome,
  );
  if (!checked.ok) {
    return {
      blocked: 'the Agent could not preflight the isolated Workspace policy: ' +
        (checked.error || JSON.stringify(checked.errors)),
    };
  }
  const entered = await enter(
    client,
    sessionId,
    checked.generation,
    'sc02-enter-' + sessionId.replace(/[^A-Za-z0-9]/g, '').slice(0, 24),
    policy,
    '/workspace',
  );
  if (!entered.success) {
    return {
      blocked: 'the launch barrier refused the isolated Workspace Enter: error_kind=' +
        (entered.error_kind || 'none') + ' error=' + (entered.error || 'none'),
    };
  }
  const inside = entered.context;
  assert.equal(inside.status, 'inside', 'Enter must report the Pane inside the execution');
  assert.ok(inside.execution, 'Enter must return the verified execution identity');
  const recordPath = path.join(
    runtimeHome,
    'agent',
    'sandbox',
    inside.execution.execution_id + '.json',
  );
  assert.ok(fs.existsSync(recordPath), 'the durable execution record exists: ' + recordPath);
  const record = JSON.parse(fs.readFileSync(recordPath, 'utf8'));
  return { inside, record, recordPath };
}

function receipts(inside, record, recordPath) {
  return [
    {
      type: 'runtime',
      value:
        'execution ' + inside.execution.execution_id +
        ' backend=' + inside.execution.backend +
        ' mechanisms=' + inside.execution.mechanisms.join(','),
    },
    {
      type: 'runtime',
      value:
        'Pane ' + inside.scope.pane_id +
        ' window ' + inside.scope.window_id +
        ' instance ' + (inside.scope.session_instance_id || 'unknown') +
        ' pid ' + (inside.scope.pane_pid || 'unknown'),
    },
    {
      type: 'runtime',
      value:
        'durable record ' + recordPath +
        ' policy_digest ' + record.policy_digest +
        ' workspace=' + (workspacePath(record) || 'none'),
    },
  ];
}

async function main() {
  if (!fs.existsSync('/workspace')) {
    pending(
      'This runner has no /workspace mountpoint for an isolated Host-root Workspace',
      [{ type: 'blocked', value: 'missing host mountpoint /workspace' }],
    );
    return;
  }

  const client = await openClient(runtime);
  const hostDir = path.join(runtime.home, 'sc02-host-' + process.pid);
  fs.mkdirSync(hostDir, { recursive: true });
  fs.writeFileSync(path.join(hostDir, 'host-only.txt'), 'host-only\n');
  const nameA = 'acceptance-4457-sc02-a-' + process.pid;
  const nameB = 'acceptance-4457-sc02-b-' + process.pid;
  const sessionA = await createSession(client, nameA, hostDir);
  const sessionB = await createSession(client, nameB, hostDir);
  try {
    const a = await enterWithWorkspace(client, sessionA, runtime.home);
    if (a.blocked) {
      pending('The runner cannot establish the isolated Sandbox Workspace proof', [
        { type: 'blocked', value: a.blocked },
      ]);
      return;
    }
    const b = await enterWithWorkspace(client, sessionB, runtime.home);
    if (b.blocked) {
      pending('Only one of the two isolated Workspace executions could be established', [
        { type: 'blocked', value: b.blocked },
      ]);
      return;
    }
    const evidence = [...receipts(a.inside, a.record, a.recordPath),
      ...receipts(b.inside, b.record, b.recordPath)];

    const workspaceA = workspacePath(a.record);
    const workspaceB = workspacePath(b.record);
    if (!workspaceA || !workspaceB || workspaceA === workspaceB) {
      pending(
        'The entered executions do not expose two distinct isolated Workspace bindings, so the ' +
        'host-vs-sandbox worktree distinction cannot be asserted',
        evidence,
      );
      return;
    }
    seedWorkspace(workspaceA, 'sandbox-a', { modified: true, untracked: 'only-sandbox.txt' });
    seedWorkspace(workspaceB, 'sandbox-b', { modified: true, untracked: 'only-other.txt' });

    const statusA = await gitAsk(client, 'git.status', {
      session: sessionA,
      contract_version: 2,
    }, 30_000);
    if (statusA.state === 'unavailable' && statusA.reason === 'sandbox_execution_unsupported') {
      // The Agent refused the Sandbox execution before running host Git. This
      // is the fail-closed half of SC-02, but the actual sandbox-Git half is
      // missing, so the criterion stays Pending.
      assert.equal(statusA.status, undefined, 'a refused Sandbox read must not carry host data');
      assert.equal(statusA.root, undefined, 'a refused Sandbox read must not name a host root');
      pending(
        'The Agent has no approved in-Sandbox Git executor: the Git read refused the ' +
        'verified Sandbox execution and did not fall back to host Git',
        [
          { type: 'blocked', value: 'reason=sandbox_execution_unsupported message=' + statusA.message },
          ...evidence,
        ],
      );
      return;
    }
    if (statusA.state !== 'ok') {
      throw new Error('git.status did not answer ok or the typed refusal: ' + JSON.stringify(statusA));
    }
    assert.equal(statusA.root, '/workspace', 'Git read the selected execution workspace, not a host path');
    assert.ok(
      statusA.status.modified.some((file) => file.path === 'a.txt'),
      'the sandbox workspace modification is visible: ' + JSON.stringify(statusA.status),
    );
    assert.ok(
      statusA.status.untracked.includes('only-sandbox.txt'),
      'the sandbox-only canary is visible',
    );
    assert.ok(
      !statusA.status.untracked.includes('only-other.txt'),
      'the other execution\'s canary is not visible',
    );

    const diff = await gitAsk(client, 'git.diff', {
      session: sessionA,
      contract_version: 2,
      path: 'a.txt',
      source: { kind: 'worktree' },
    }, 30_000);
    assert.equal(diff.state, 'ok', 'git.diff failed: ' + JSON.stringify(diff));
    assert.match(diff.diff.text, /-one/, 'the sandbox worktree diff shows the old content');
    assert.match(diff.diff.text, /\+two/, 'the sandbox worktree diff shows the new content');

    const preview = await gitAsk(client, 'git.preview', {
      session: sessionA,
      path: 'only-sandbox.txt',
      expected: 'untracked',
    }, 30_000);
    assert.equal(preview.state, 'ok', 'git.preview failed: ' + JSON.stringify(preview));
    assert.equal(preview.preview.state, 'ready', 'the untracked preview is ready');
    assert.match(preview.preview.text, /canary-sandbox-a/, 'the preview carries the sandbox-only bytes');

    const staged = await gitAsk(client, 'git.stage', {
      session: sessionA,
      contract_version: 1,
      path: 'a.txt',
      expected_snapshot: statusA.snapshot.token,
    }, 30_000);
    assert.equal(staged.state, 'ok', 'the authorized local write failed: ' + JSON.stringify(staged));
    assert.ok(
      staged.status.modified.some((file) => file.path === 'a.txt' && file.staged === true),
      'the staged change is authoritative',
    );

    const statusB = await gitAsk(client, 'git.status', {
      session: sessionB,
      contract_version: 2,
    }, 30_000);
    assert.equal(statusB.state, 'ok', 'the second execution read failed: ' + JSON.stringify(statusB));
    assert.equal(statusB.root, '/workspace', 'the second execution also reads /workspace');
    assert.ok(
      statusB.status.untracked.includes('only-other.txt'),
      'the second execution sees its own canary',
    );
    assert.ok(
      !statusB.status.untracked.includes('only-sandbox.txt'),
      'the second execution does not see the first workspace',
    );

    const escape = await gitAsk(client, 'git.diff', {
      session: sessionA,
      contract_version: 2,
      path: '../host-only.txt',
      source: { kind: 'worktree' },
    }, 30_000);
    assert.equal(escape.state, 'error', 'a path outside the repository must fail closed');

    // A stale snapshot from a killed Session cannot mutate its successor.
    const staleSnapshot = statusA.snapshot.token;
    await killSession(client, sessionA);
    const successor = await createSession(client, nameA + '-successor', hostDir);
    try {
      const stale = await gitAsk(client, 'git.stage', {
        session: successor,
        contract_version: 1,
        path: 'a.txt',
        expected_snapshot: staleSnapshot,
      }, 30_000);
      assert.notEqual(stale.state, 'ok', 'a stale snapshot must not mutate the successor Session');
    } finally {
      await killSession(client, successor);
    }

    emit({
      status: 'pass',
      summary:
        'Git status/diff/preview and an authorized stage ran on each selected verified Sandbox ' +
        'Workspace, two executions at /workspace stayed isolated, and a stale snapshot could not ' +
        'mutate the successor Session',
      evidence: [
        { type: 'runtime', value: 'execution A ' + a.inside.execution.execution_id + ' workspace ' + workspaceA },
        { type: 'runtime', value: 'execution B ' + b.inside.execution.execution_id + ' workspace ' + workspaceB },
        { type: 'runtime', value: 'both Git status answers rooted at /workspace and saw only their own canary' },
        { type: 'runtime', value: 'a status/diff/preview/stage sequence used the sandbox workspace snapshot ' + statusA.snapshot.token.slice(0, 16) },
        { type: 'runtime', value: 'a parent-relative path was refused and a stale snapshot did not mutate the successor' },
        ...evidence,
      ],
    });
  } finally {
    await killSession(client, sessionA);
    await killSession(client, sessionB);
    client.close();
  }
}

main().catch((error) => {
  emit({
    status: 'fail',
    summary: String(error && error.message ? error.message : error).slice(-4400),
    evidence: [{ type: 'runtime', value: 'the sandbox Git worktree obligation was not established' }],
  });
});
