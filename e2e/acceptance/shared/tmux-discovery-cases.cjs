'use strict';
// Acceptance fixture for #4601 discovery Cases.
//
// The stack is deliberately built outside the acceptance run root: a verifier
// temp dir under TMPDIR is a canonical test runtime and would (correctly) be
// excluded from discovery. Mock "production" servers are created under
// /tmp/nession-mock-4601-*, and the Agent is given an isolated HOME and
// NESSION_RUNTIME_DIR, an explicit primary socket, and its own TMPDIR for the
// standard-directory half of the fixture.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const net = require('node:net');
const path = require('node:path');
const { spawn, spawnSync } = require('node:child_process');
const { binary, freePort, renderAgentConfig } = require('./endpoint-token-cases.cjs');

function mkdirp(dir) {
  fs.mkdirSync(dir, { recursive: true });
}

function mkdtempRoot(prefix) {
  const dir = fs.mkdtempSync(path.join('/tmp', `${prefix}-`));
  fs.chmodSync(dir, 0o700);
  return dir;
}

function tmuxArgs(socket, args) {
  const result = spawnSync('tmux', ['-S', socket, ...args], {
    encoding: 'utf8',
    timeout: 10_000,
  });
  return result;
}

function startTmuxServer(socket, sessionName, command = 'sleep 120') {
  mkdirp(path.dirname(socket));
  const result = tmuxArgs(socket, ['new-session', '-d', '-s', sessionName, command]);
  assert.equal(
    result.status,
    0,
    `tmux server at ${socket} did not start: ${result.stderr}`,
  );
}

function tmuxQuery(socket, format, target = null) {
  const args = ['display-message', '-p'];
  if (target) args.push('-t', target);
  args.push(format);
  const result = tmuxArgs(socket, args);
  assert.equal(result.status, 0, `tmux query failed: ${result.stderr}`);
  return result.stdout.trim();
}

function tmuxList(socket) {
  const result = tmuxArgs(socket, [
    'list-sessions',
    '-F',
    '#{session_name}:#{session_id}:#{pane_pid}',
  ]);
  assert.equal(result.status, 0, `tmux list failed: ${result.stderr}`);
  return result.stdout;
}

function sendKeys(socket, target, text) {
  const result = tmuxArgs(socket, ['send-keys', '-t', target, text, 'Enter']);
  assert.equal(result.status, 0, `tmux send-keys failed: ${result.stderr}`);
}

function capturePane(socket, target) {
  const result = tmuxArgs(socket, ['capture-pane', '-p', '-S', '-', '-t', target]);
  assert.equal(result.status, 0, `tmux capture-pane failed: ${result.stderr}`);
  return result.stdout;
}

function stopTmux(socket) {
  try {
    tmuxArgs(socket, ['kill-server']);
  } catch {
    /* best effort: the fixture owns only sockets it created */
  }
}

/**
 * A Unix socket that accepts connections and never answers. It is the "hung
 * server" for the bounded-probe Case; it is not tmux and must never be treated
 * as one.
 */
function startHungSocket(socketPath) {
  mkdirp(path.dirname(socketPath));
  const server = net.createServer((connection) => {
    connection.on('error', () => {});
    // Accept and stay silent: the probe's deadline, not the peer, ends it.
    connection.on('data', () => {});
  });
  fs.rmSync(socketPath, { force: true });
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(socketPath, () => resolve(server));
  });
}

function discoveryLines(config) {
  const lines = ['', '[tmux.discovery]', `enabled = ${config.enabled !== false}`];
  if (config.scanStandardDirectories !== undefined) {
    lines.push(`scan_standard_directories = ${config.scanStandardDirectories}`);
  }
  const list = (name, values) => {
    if (values && values.length) {
      lines.push(`${name} = [${values.map((value) => JSON.stringify(value)).join(', ')}]`);
    }
  };
  list('extra_socket_paths', config.extraSocketPaths);
  list('exclude_socket_paths', config.excludeSocketPaths);
  list('allow_socket_paths', config.allowSocketPaths);
  if (config.admission) lines.push(`admission = ${JSON.stringify(config.admission)}`);
  if (config.scanIntervalSecs) lines.push(`scan_interval_secs = ${config.scanIntervalSecs}`);
  if (config.maxCandidates) lines.push(`max_candidates = ${config.maxCandidates}`);
  if (config.maxConcurrentProbes) {
    lines.push(`max_concurrent_probes = ${config.maxConcurrentProbes}`);
  }
  if (config.probeTimeoutMs) lines.push(`probe_timeout_ms = ${config.probeTimeoutMs}`);
  if (config.scanBudgetMs) lines.push(`scan_budget_ms = ${config.scanBudgetMs}`);
  if (config.inventoryBudgetMs) lines.push(`inventory_budget_ms = ${config.inventoryBudgetMs}`);
  lines.push('');
  return lines.join('\n');
}

function snapshotPath(home) {
  return path.join(home, 'runtime', 'tmux-servers.json');
}

function readSnapshot(home) {
  const text = fs.readFileSync(snapshotPath(home), 'utf8');
  return JSON.parse(text);
}

async function waitForSnapshot(home, predicate, { timeoutMs = 30_000, label = 'snapshot' } = {}) {
  const deadline = Date.now() + timeoutMs;
  let lastError = null;
  while (Date.now() < deadline) {
    try {
      const snapshot = readSnapshot(home);
      if (!predicate || predicate(snapshot)) return snapshot;
    } catch (error) {
      lastError = error;
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  throw new Error(
    `timed out waiting for ${label}` + (lastError ? `: ${lastError.message}` : ''),
  );
}

/**
 * Start one standalone Agent with an isolated home/runtime/socket.
 *
 * The returned promise resolves once the P2P listener accepts TCP; discovery
 * runs in the background and the snapshot is polled separately.
 */
async function startDiscoveryAgent({
  home,
  primarySocket,
  discovery = {},
  agentId = 'discovery-case',
  env = {},
}) {
  mkdirp(home);
  const listenPort = await freePort();
  const configPath = path.join(home, 'agent.toml');
  const base = renderAgentConfig({
    agentId,
    serverPort: null,
    authToken: '',
    agentToken: 'acceptance-discovery-agent-token',
    listenPort,
    home,
  });
  fs.writeFileSync(configPath, base + discoveryLines(discovery));

  const runtimeDir = path.join(home, 'runtime');
  const logFd = fs.openSync(path.join(home, 'agent.log'), 'a');
  const child = spawn(binary('nession-agent'), [configPath], {
    detached: process.platform !== 'win32',
    stdio: ['ignore', logFd, logFd],
    env: {
      ...process.env,
      HOME: home,
      NESSION_RUNTIME_DIR: runtimeDir,
      NESSION_TMUX_SOCKET: primarySocket,
      RUSTC_WRAPPER: '',
      NESSION_LOG_LEVEL: 'info',
      ...env,
    },
  });
  fs.closeSync(logFd);

  const deadline = Date.now() + 15_000;
  while (Date.now() < deadline) {
    if (child.exitCode !== null) {
      const log = fs.existsSync(path.join(home, 'agent.log'))
        ? fs.readFileSync(path.join(home, 'agent.log'), 'utf8')
        : '';
      throw new Error(`Agent exited before listening:\n${log.slice(-4000)}`);
    }
    const open = await new Promise((resolve) => {
      const socket = net.connect({ host: '127.0.0.1', port: listenPort });
      socket.once('connect', () => {
        socket.destroy();
        resolve(true);
      });
      socket.once('error', () => resolve(false));
    });
    if (open) {
      return { child, listenPort, configPath, home, runtimeDir };
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error('Agent listener did not accept TCP');
}

async function stopDiscoveryAgent(agent) {
  if (!agent || !agent.child || agent.child.exitCode !== null) return;
  agent.child.kill('SIGTERM');
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline && agent.child.exitCode === null) {
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  if (agent.child.exitCode === null) agent.child.kill('SIGKILL');
}

function scanCoverage(snapshot) {
  const value = snapshot && snapshot.last_scan && snapshot.last_scan.coverage;
  return value && typeof value === 'object' && 'coverage' in value ? value : value;
}

function coverageIs(snapshot, expected) {
  const value = scanCoverage(snapshot);
  return typeof value === 'string' ? value === expected : value && value.coverage === expected;
}

function coverageReasons(snapshot) {
  const value = scanCoverage(snapshot);
  return (value && value.reasons) || [];
}

/**
 * Emit the canonical Acceptance verifier result (e2e/runner/drivers/index.mjs):
 * one JSON object on stdout with status, a single-line summary and concrete
 * evidence. A Case that just prints its checks is an infrastructure error.
 */
function emitCaseResult({ cover, summary, checks, extra = null }) {
  const sha = process.env.NESSION_ACCEPTANCE_TARGET_SHA || 'local';
  const detail = extra ? `; ${JSON.stringify(extra)}` : '';
  process.stdout.write(
    JSON.stringify({
      status: 'pass',
      summary,
      evidence: [
        {
          type: 'runtime',
          value: `${cover} @ ${sha}: ${checks.join('; ')}${detail}`,
        },
      ],
    }) + '\n',
  );
}

function discoveryConfigLines(config) {
  return discoveryLines(config);
}

module.exports = {
  assert,
  discoveryConfigLines,
  fs,
  path,
  mkdtempRoot,
  startTmuxServer,
  tmuxQuery,
  tmuxList,
  sendKeys,
  capturePane,
  stopTmux,
  startHungSocket,
  startDiscoveryAgent,
  stopDiscoveryAgent,
  snapshotPath,
  readSnapshot,
  waitForSnapshot,
  scanCoverage,
  coverageIs,
  coverageReasons,
  emitCaseResult,
};
