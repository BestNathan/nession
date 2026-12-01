'use strict';
// #4455 SC-01 (Git Capability V2 A): an idle Agent with a real Git Session and
// two connected clients emits zero Git invalidation frames and starts zero
// Git-specific queries across at least three former polling windows while
// tracked, ignored and Git metadata files change; no always-on Git watcher is
// created.
//
// This is the real full-stack-local runtime: a real Server, a real Agent, an
// isolated tmux server and a temporary Git repository. The two clients are
// authenticated WebSocket connections with no Git view mounted, which is the
// state the criterion calls idle. The observation window is 3 × 5 s, the
// former polling cadence; a regression that reintroduced the watcher would
// send a debounced invalidation inside each window and install inotify watches
// on the repository.

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const TOKEN = 'e2e-test-token';
const AGENT_ID = 'e2e-test-node';
const WINDOW_MS = 5_000;
const WINDOWS = 3;
const SCRUBBED_ENV = [
  'GIT_DIR',
  'GIT_WORK_TREE',
  'GIT_INDEX_FILE',
  'GIT_OBJECT_DIRECTORY',
  'GIT_ALTERNATE_OBJECT_DIRECTORIES',
  'GIT_CEILING_DIRECTORIES',
];

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function runtimeFromEnv() {
  const file = process.env.NESSION_ACCEPTANCE_RUNTIME_FILE;
  if (!file) throw new Error('NESSION_ACCEPTANCE_RUNTIME_FILE is required');
  const runtime = JSON.parse(fs.readFileSync(file, 'utf8'));
  assert.match(runtime.target_sha, /^[0-9a-f]{40}$/, 'exact target SHA required');
  assert.equal(runtime.profile, 'full-stack-local');
  assert.ok(Number.isInteger(runtime.server_port) && runtime.server_port > 0);
  assert.ok(Number.isInteger(runtime.agent_pid) && runtime.agent_pid > 0);
  assert.ok(typeof runtime.home === 'string' && runtime.home.length > 0);
  return runtime;
}

function gitEnv() {
  const env = { ...process.env };
  for (const name of SCRUBBED_ENV) delete env[name];
  return env;
}

function git(dir, args) {
  return execFileSync('git', ['-C', dir, ...args], {
    env: gitEnv(),
    encoding: 'utf8',
    timeout: 20_000,
    stdio: ['ignore', 'pipe', 'pipe'],
  }).trim();
}

function makeRepo(home) {
  // `mkdtempSync` gives this run its own directory under the verified runtime
  // home. Nothing is deleted: the runtime teardown owns the whole run root.
  const dir = fs.mkdtempSync(path.join(home, 'idle-git-repo-'));
  git(dir, ['init', '-q', '-b', 'main']);
  git(dir, ['config', 'user.name', 'Acceptance Test']);
  git(dir, ['config', 'user.email', 'acceptance@example.com']);
  fs.writeFileSync(path.join(dir, '.gitignore'), '*.log\n');
  fs.writeFileSync(path.join(dir, 'tracked.txt'), 'window-0\n');
  git(dir, ['add', '.gitignore', 'tracked.txt']);
  git(dir, ['commit', '-qm', 'initial']);
  return dir;
}

function openSocket(url) {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(url);
    const timer = setTimeout(() => {
      socket.close();
      reject(new Error('WebSocket open timeout'));
    }, 10_000);
    socket.addEventListener('open', () => {
      clearTimeout(timer);
      resolve(socket);
    }, { once: true });
    socket.addEventListener('error', () => {
      clearTimeout(timer);
      reject(new Error('WebSocket open failed'));
    }, { once: true });
  });
}

let sequence = 0;

function request(socket, wire, payload, timeoutMs = 30_000) {
  const id = '4455-' + process.pid + '-' + (++sequence);
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      cleanup();
      reject(new Error(wire + ' response timeout'));
    }, timeoutMs);
    const onMessage = (event) => {
      let parsed;
      try {
        parsed = JSON.parse(String(event.data));
      } catch {
        return;
      }
      if (parsed.id !== id || parsed.msg_type !== wire) return;
      cleanup();
      resolve(parsed.payload);
    };
    const onClose = () => {
      cleanup();
      reject(new Error('socket closed while waiting for ' + wire));
    };
    const cleanup = () => {
      clearTimeout(timer);
      socket.removeEventListener('message', onMessage);
      socket.removeEventListener('close', onClose);
    };
    socket.addEventListener('message', onMessage);
    socket.addEventListener('close', onClose);
    socket.send(JSON.stringify({ msg_type: wire, id, timestamp: Date.now(), payload }));
  });
}

async function authenticated(url) {
  const socket = await openSocket(url);
  try {
    const auth = await request(socket, 'server.auth', {
      auth_token: TOKEN,
      client_id: null,
    });
    assert.equal(auth?.status, 'success', 'server.auth must succeed');
    return socket;
  } catch (error) {
    socket.close();
    throw error;
  }
}

async function waitForAgent(stack) {
  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline) {
    const list = await request(stack, 'server.agent.list', {});
    const agents = Array.isArray(list?.agents) ? list.agents : [];
    if (agents.some((agent) => agent.agent_id === AGENT_ID && agent.status !== 'offline')) {
      return;
    }
    await sleep(250);
  }
  throw new Error('the real Agent did not register with the Server');
}

async function createSession(stack, name, workingDir) {
  const reply = await request(stack, 'server.session.create', {
    agent_id: AGENT_ID,
    name,
    working_dir: workingDir,
    env_files: [],
  }, 45_000);
  assert.equal(reply?.success, true, name + ' create failed: ' + JSON.stringify(reply));
  const sessionId = reply.session_id;
  assert.ok(sessionId, 'session create must answer a session_id');

  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline) {
    const list = await request(stack, 'server.session.list', { force: true });
    const sessions = Array.isArray(list?.sessions) ? list.sessions : [];
    if (sessions.some((item) => item.session_id === sessionId)) {
      const readyDeadline = Date.now() + 15_000;
      for (;;) {
        const probe = await request(stack, 'git.status', {
          agent_id: AGENT_ID,
          session: sessionId,
          contract_version: 2,
        });
        if (
          probe?.state !== 'unavailable' ||
          probe?.reason !== 'session_workdir_unknown' ||
          Date.now() >= readyDeadline
        ) {
          assert.equal(probe?.state, 'ok', 'git.status failed: ' + JSON.stringify(probe));
          return sessionId;
        }
        await sleep(250);
      }
    }
    await sleep(200);
  }
  throw new Error('created Session never appeared in server.session.list');
}

/** Record every text frame a client receives, tagged with the socket's name. */
function recordFrames(socket, source, frames, liveness) {
  socket.addEventListener('close', () => {
    liveness.closed += 1;
  });
  socket.addEventListener('message', (event) => {
    let parsed;
    try {
      parsed = JSON.parse(String(event.data));
    } catch {
      return;
    }
    frames.push({ source, msg_type: String(parsed.msg_type ?? '') });
  });
}

function inotifyWatchInodes(pid) {  const proc = '/proc/' + pid;
  const fdDir = path.join(proc, 'fd');
  const infoDir = path.join(proc, 'fdinfo');
  if (!fs.existsSync(fdDir) || !fs.existsSync(infoDir)) {
    return { available: false, watched: new Set(), inotifyFds: 0 };
  }
  const watched = new Set();
  let inotifyFds = 0;
  for (const fd of fs.readdirSync(fdDir)) {
    let info;
    try {
      info = fs.readFileSync(path.join(infoDir, fd), 'utf8');
    } catch {
      continue;
    }
    if (!info.includes('inotify')) continue;
    inotifyFds += 1;
    for (const line of info.split('\n')) {
      const match = /^inotify wd:\d+ ino:([0-9a-f]+) /i.exec(line.trim());
      if (match) {
        watched.add(Number.parseInt(match[1], 16));
      }
    }
  }
  return { available: true, watched, inotifyFds };
}

/**
 * The names of the Agent process's direct children.
 *
 * A Git query is a `git` child of the Agent's GitCmd owner. Sampling this
 * across the observation windows is the process-side half of "zero Git
 * queries": the wire count says nothing was asked for, and this says no
 * `git` process was spawned on the Agent's behalf either.
 */
function childProcessNames(pid) {
  const names = [];
  let entries;
  try {
    entries = fs.readdirSync('/proc');
  } catch {
    return names;
  }
  for (const entry of entries) {
    if (!/^\d+$/.test(entry)) continue;
    let stat;
    try {
      stat = fs.readFileSync('/proc/' + entry + '/stat', 'utf8');
    } catch {
      continue;
    }
    const close = stat.lastIndexOf(')');
    if (close < 0) continue;
    const comm = stat.slice(stat.indexOf('(') + 1, close);
    const fields = stat.slice(close + 2).split(' ');
    // After `(comm)` the fields are state, ppid, ... — ppid is index 1.
    if (Number(fields[1]) === pid) names.push(comm);
  }
  return names;
}

async function main() {
  const runtime = runtimeFromEnv();
  const repo = makeRepo(runtime.home);
  const url = 'ws://127.0.0.1:' + runtime.server_port + '/ws';

  // Two connected clients: both authenticate and stay idle (no Git view).
  const first = await authenticated(url);
  const second = await authenticated(url);
  const frames = [];
  const liveness = { closed: 0 };
  recordFrames(first, 'client-1', frames, liveness);
  recordFrames(second, 'client-2', frames, liveness);

  try {
    // `server.session.create` refuses an Agent that has not registered with
    // the Server yet; the runtime has only proved its P2P listener is up.
    await waitForAgent(first);
    const sessionId = await createSession(first, 'idle-git', repo);

    // Everything up to here is setup, not evidence: start the observation
    // from an empty frame list so the readiness probe and pre-existing
    // broadcasts cannot be mistaken for idle Git traffic.
    frames.length = 0;
    const perWindow = [];
    for (let window = 0; window < WINDOWS; window += 1) {
      // Tracked content, an ignored path and Git metadata (index + HEAD/refs
      // through a commit) all move inside the former five-second window.
      fs.appendFileSync(path.join(repo, 'tracked.txt'), 'window-' + window + '\n');
      fs.writeFileSync(path.join(repo, 'idle-' + window + '.log'), 'ignored\n');
      git(repo, ['add', '-A']);
      git(repo, ['commit', '-qm', 'idle window ' + window]);

      const childSamples = [];
      for (let sample = 0; sample < WINDOW_MS / 1_000; sample += 1) {
        // Sample the Agent's children across the window, not only at its end:
        // a short-lived periodic `git` child must not evade the query half.
        await sleep(1_000);
        childSamples.push(
          childProcessNames(runtime.agent_pid).filter((name) => name === 'git').length,
        );
      }
      const invalidations = frames.filter(
        (frame) => frame.msg_type === 'agent.git.invalidated',
      ).length;
      const gitWires = frames.filter((frame) => frame.msg_type.startsWith('git.')).length;
      const gitChildren = childSamples.reduce((total, count) => total + count, 0);
      perWindow.push({
        window,
        invalidations,
        gitWires,
        gitChildren,
        childSamples,
        frames: frames.length,
      });
    }

    const invalidations = frames.filter(
      (frame) => frame.msg_type === 'agent.git.invalidated',
    ).length;
    const gitWires = frames.filter((frame) => frame.msg_type.startsWith('git.')).length;
    const gitChildren = perWindow.reduce((total, entry) => total + entry.gitChildren, 0);
    assert.equal(invalidations, 0, 'idle Git emitted ' + invalidations + ' invalidation frames');
    assert.equal(gitWires, 0, 'idle Git emitted ' + gitWires + ' git query/reply frames');
    assert.equal(gitChildren, 0, 'idle Agent spawned ' + gitChildren + ' git child processes');
    assert.equal(liveness.closed, 0, 'a client socket closed during the observation window');
    assert.equal(first.readyState, WebSocket.OPEN, 'client-1 must stay connected');
    assert.equal(second.readyState, WebSocket.OPEN, 'client-2 must stay connected');

    // No always-on Git watcher: the Agent process must hold no inotify watch
    // on the repository, its Git directory, HEAD, the index or refs.
    const stat = (target) => fs.statSync(target).ino;
    const repoInodes = new Map([
      ['worktree', stat(repo)],
      ['git-dir', stat(path.join(repo, '.git'))],
      ['HEAD', stat(path.join(repo, '.git', 'HEAD'))],
      ['index', stat(path.join(repo, '.git', 'index'))],
      ['refs', stat(path.join(repo, '.git', 'refs'))],
    ]);
    const scanning = inotifyWatchInodes(runtime.agent_pid);
    assert.equal(
      scanning.available,
      true,
      '/proc inotify inspection is unavailable on this runner (agent pid ' + runtime.agent_pid + ')',
    );
    const watched = [...repoInodes.entries()].filter(([, ino]) => scanning.watched.has(ino));
    assert.equal(
      watched.length,
      0,
      'the Agent still watches ' + watched.map(([name]) => name).join(', '),
    );

    return {
      status: 'pass',
      summary:
        'Real Agent + Server + private tmux with a temporary Git repository and two ' +
        'authenticated clients: three former polling windows of tracked, ignored and ' +
        'Git-metadata changes produced zero Git invalidation frames, zero Git query ' +
        'frames and no inotify watch on the repository.',
      evidence: [
        {
          type: 'protocol',
          value:
            'target_sha=' + runtime.target_sha + ' session=' + sessionId +
            ' clients=2 open closes=' + liveness.closed + ' windows=' + perWindow.map(
              (entry) => entry.window + ':inv=' + entry.invalidations +
                ',git=' + entry.gitWires + ',children=' + entry.gitChildren +
                ',frames=' + entry.frames,
            ).join(';'),
        },
        {
          type: 'protocol',
          value:
            'idle wire totals over ' + WINDOWS + 'x' + WINDOW_MS + 'ms: ' +
            'agent.git.invalidated=0 git.*=0 (observed frames: ' +
            (frames.length === 0
              ? 'none'
              : [...new Set(frames.map((frame) => frame.msg_type))].join(',')) + ')',
        },
        {
          type: 'runtime',
          value:
            'agent_pid=' + runtime.agent_pid + ' inotify_fds=' + scanning.inotifyFds +
            ' repository watches=0 (checked inodes for ' + [...repoInodes.keys()].join(',') + ')' +
            ' git_children=0 across ' + WINDOWS + ' windows (5 samples per window)',
        },
      ],
    };
  } finally {
    first.close();
    second.close();
  }
}

main()
  .then((result) => {
    console.log(JSON.stringify(result));
  })
  .catch((error) => {
    const message = error instanceof Error ? error.message : String(error);
    console.error(message);
    console.log(JSON.stringify({
      status: 'fail',
      summary: message,
      evidence: [{ type: 'runtime', value: 'real-stack idle Git acceptance step failed' }],
    }));
    process.exitCode = 1;
  });
