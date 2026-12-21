'use strict';
// Real-binary cooperative-Server-handoff rehearsal for the #5169 deployed
// Cases (#5169 SC-02/SC-03).
//
// The trusted read-only deployment observer authenticates what Kubernetes can
// prove: the role-selective component identities, the measured rollout series,
// the retained Agent/UI pods and the shared claim. It deliberately cannot
// authenticate request-level traffic or Agent/Session read-write on the lane.
// This module supplies those facts the only way the case lane can honestly
// supply them: with the real product binaries built from the exact target SHA,
// two real Server revisions sharing one build root/database, the real handoff
// controller, a real TLS Agent ingress, a real Agent and a real tmux Session,
// driven through a stable Service-shaped ingress proxy and sampled over HTTPS
// and MCP for the whole transition.
//
// Everything runs in this process's own temporary directory with its own
// loopback ports, TLS material, HOME and tmux socket. It never touches a
// deployed environment, a production token, or the harness's own tmux server.
//
// The Case verifier combines this rehearsal with the authenticated deployment
// binding: the binding proves the real staging rollout/storage/identity, and
// this rehearsal proves the request-level behavior of that exact source SHA.

const assert = require('node:assert/strict');
const { spawn, spawnSync } = require('node:child_process');
const crypto = require('node:crypto');
const fs = require('node:fs');
const http = require('node:http');
const https = require('node:https');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const process = require('node:process');

const ROOT = path.resolve(__dirname, '../../..');
const MCP_PROTOCOL_VERSION = '2025-03-26';
const SERVER_TOKEN = 'handoff-rehearsal-server-token';
const AGENT_ID = 'handoff-rehearsal-agent';
const SESSION_NAME = 'handoff-continuity';
const STOP_TIMEOUT_MS = 5_000;

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function nowIso() {
  return new Date().toISOString();
}

function toml(value) {
  return String(value).replaceAll('\\', '\\\\').replaceAll('"', '\\"');
}

function binary(name) {
  const file = path.join(ROOT, 'target', 'debug', name);
  if (!fs.existsSync(file)) {
    throw new Error(
      'the handoff rehearsal needs the built runtime at ' + file +
      '; the Acceptance workflow builds the target SHA before this Case step',
    );
  }
  return file;
}

function allocatePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.unref();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      if (!address || typeof address === 'string') {
        server.close();
        reject(new Error('failed to allocate a loopback port'));
        return;
      }
      const port = address.port;
      server.close((error) => (error ? reject(error) : resolve(port)));
    });
  });
}

function waitForTcp(port, timeoutMs = 20_000) {
  return waitFor('TCP port ' + port + ' to accept', async () => {
    const ready = await new Promise((resolve) => {
      const socket = net.connect(port, '127.0.0.1');
      socket.once('connect', () => { socket.destroy(); resolve(true); });
      socket.once('error', () => { socket.destroy(); resolve(false); });
      socket.setTimeout(500, () => { socket.destroy(); resolve(false); });
    });
    return ready;
  }, { timeoutMs, intervalMs: 100 });
}

async function waitFor(label, probe, { timeoutMs = 30_000, intervalMs = 100 } = {}) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    try {
      const value = await probe();
      if (value) return value;
    } catch (error) {
      last = error;
    }
    await sleep(intervalMs);
  }
  throw new Error(label + ' did not happen within ' + timeoutMs + 'ms' +
    (last ? ': ' + String(last.message || last) : ''));
}

function spawnManaged(command, args, { cwd, env, label }) {
  const child = spawn(command, args, {
    cwd,
    env,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let output = '';
  const capture = (chunk) => {
    output = (output + chunk.toString('utf8')).slice(-16_000);
  };
  child.stdout.on('data', capture);
  child.stderr.on('data', capture);
  child.once('error', (error) => {
    output = (output + '\nspawn error: ' + error.message).slice(-16_000);
  });
  return { child, label, output: () => output };
}

async function stopManaged(entry) {
  if (!entry || entry.child.exitCode !== null || entry.child.signalCode !== null) return;
  const child = entry.child;
  await new Promise((resolve) => {
    let settled = false;
    const done = () => { if (!settled) { settled = true; resolve(); } };
    child.once('exit', done);
    try { child.kill('SIGTERM'); } catch { done(); }
    setTimeout(() => {
      if (child.exitCode === null) {
        try { child.kill('SIGKILL'); } catch { /* already gone */ }
      }
      done();
    }, STOP_TIMEOUT_MS);
  });
}

function baseEnv(home) {
  return {
    PATH: process.env.PATH || '/usr/local/bin:/usr/bin:/bin',
    HOME: home,
    USERPROFILE: home,
    NESSION_HOME: path.join(home, '.nession'),
    RUST_LOG: 'warn',
    RUST_BACKTRACE: '1',
  };
}

// A private CA and a leaf for 127.0.0.1/localhost, generated per run with the
// runner's openssl. The Rust integration tests generate the same material with
// rcgen; no private key is ever committed.
function writeTlsIdentity(dir) {
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  const caKey = path.join(dir, 'ca.key');
  const caPem = path.join(dir, 'ca.pem');
  const leafKey = path.join(dir, 'server.key');
  const leafCsr = path.join(dir, 'server.csr');
  const leafPem = path.join(dir, 'server-leaf.pem');
  const chainPem = path.join(dir, 'server.pem');
  const caConfig = path.join(dir, 'ca.cnf');
  const leafConfig = path.join(dir, 'leaf.cnf');
  const leafExt = path.join(dir, 'leaf.ext');
  fs.writeFileSync(caConfig, [
    '[req]',
    'distinguished_name = dn',
    'x509_extensions = v3_ca',
    'prompt = no',
    '[dn]',
    'CN = nession handoff rehearsal CA',
    '[v3_ca]',
    'basicConstraints = critical,CA:TRUE',
    'keyUsage = critical,keyCertSign,cRLSign',
    'subjectKeyIdentifier = hash',
    '',
  ].join('\n'));
  fs.writeFileSync(leafConfig, [
    '[req]',
    'distinguished_name = dn',
    'prompt = no',
    '[dn]',
    'CN = localhost',
    '',
  ].join('\n'));
  fs.writeFileSync(leafExt, [
    'basicConstraints = critical,CA:FALSE',
    'keyUsage = critical,digitalSignature,keyEncipherment',
    'extendedKeyUsage = serverAuth',
    'subjectAltName = DNS:localhost,IP:127.0.0.1',
    '',
  ].join('\n'));
  const openssl = (args, label) => {
    const result = spawnSync('openssl', args, { encoding: 'utf8', timeout: 60_000 });
    if (result.error) throw result.error;
    if (result.status !== 0) {
      throw new Error('openssl ' + label + ' failed (exit ' + result.status + '): ' +
        String(result.stderr || '').trim().slice(-800));
    }
  };
  openssl([
    'req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1',
    '-nodes', '-sha256', '-days', '2', '-config', caConfig,
    '-keyout', caKey, '-out', caPem,
  ], 'CA');
  openssl([
    'req', '-new', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1',
    '-nodes', '-sha256', '-config', leafConfig, '-keyout', leafKey, '-out', leafCsr,
  ], 'leaf key/CSR');
  openssl([
    'x509', '-req', '-in', leafCsr, '-CA', caPem, '-CAkey', caKey,
    '-CAcreateserial', '-days', '2', '-sha256', '-extfile', leafExt, '-out', leafPem,
  ], 'leaf signature');
  fs.writeFileSync(chainPem, fs.readFileSync(leafPem, 'utf8') + fs.readFileSync(caPem, 'utf8'));
  return { caPem, chainPem, leafKey };
}

function uuid(label) {
  const bytes = crypto.createHash('sha256').update(label + ':' + crypto.randomUUID()).digest();
  bytes[6] = (bytes[6] & 0x0f) | 0x50;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = bytes.subarray(0, 16).toString('hex');
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16),
    hex.slice(16, 20), hex.slice(20, 32)].join('-');
}

class Topology {
  constructor(root) {
    this.root = root;
    this.home = path.join(root, 'home');
    this.agentHome = path.join(root, 'agent-home');
    this.workspace = path.join(root, 'workspace');
    this.tmuxDir = path.join(root, 'tmux');
    this.tmuxSocket = path.join(this.tmuxDir, 'tmux.sock');
    this.build = path.join(root, 'build');
    this.blob = path.join(root, 'blob');
    this.db = path.join(root, 'nession.db');
    for (const dir of [this.home, this.agentHome, this.workspace, this.tmuxDir, this.build, this.blob]) {
      fs.mkdirSync(dir, { recursive: true });
    }
    fs.chmodSync(this.tmuxDir, 0o700);
    fs.writeFileSync(path.join(this.tmuxDir, 'owner.pid'), String(process.pid));
    this.tls = writeTlsIdentity(path.join(root, 'tls'));
    // Node's `ca` option takes PEM text, while the Rust binaries take a path.
    // Keep both forms explicit so a path is never silently trusted as PEM.
    this.caCert = fs.readFileSync(this.tls.caPem, 'utf8');
    this.instances = new Map();
    this.processes = [];
    this.services = [];
  }

  addInstance(label, { bootstrap, peerLabel }) {
    const instance = {
      label,
      uuid: uuid(label),
      listen: null,
      ingress: null,
      config: path.join(this.root, label + '.toml'),
      bootstrap,
      peerLabel,
    };
    this.instances.set(label, instance);
    return instance;
  }

  async allocate(instance) {
    const [listen, ingress] = await Promise.all([allocatePort(), allocatePort()]);
    instance.listen = listen;
    instance.ingress = ingress;
  }

  writeConfig(instance) {
    const peer = this.instances.get(instance.peerLabel);
    if (!peer || !peer.listen) throw new Error('peer ' + instance.peerLabel + ' is not allocated');
    fs.writeFileSync(instance.config, [
      'listen_address = "127.0.0.1:' + instance.listen + '"',
      'auth_token = "' + SERVER_TOKEN + '"',
      'tls_cert_path = "' + toml(this.tls.chainPem) + '"',
      'tls_key_path = "' + toml(this.tls.leafKey) + '"',
      'db_path = "' + toml(this.db) + '"',
      'image_blob_dir = "' + toml(this.blob) + '"',
      'image_build_dir = "' + toml(this.build) + '"',
      'image_gc_interval_secs = 0',
      'heartbeat_timeout_secs = 120',
      '',
      '[runtime_handoff]',
      'instance = "' + instance.uuid + '"',
      'bootstrap = ' + (instance.bootstrap ? 'true' : 'false'),
      '',
      '[runtime_handoff.agent_ingress]',
      'listen = "127.0.0.1:' + instance.ingress + '"',
      'peer_instance = "' + peer.uuid + '"',
      'peer_backend = "127.0.0.1:' + peer.listen + '"',
      '',
      '[mcp]',
      'enabled = true',
      'path = "/mcp"',
      'tool_timeout_secs = 120',
      '',
      '[logging]',
      'level = "warn"',
      '',
    ].join('\n'));
  }

  spawnServer(instance) {
    const entry = spawnManaged(binary('nession-server'), [instance.config], {
      cwd: ROOT,
      env: baseEnv(this.home),
      label: 'server-' + instance.label,
    });
    this.processes.push(entry);
    return entry;
  }

  spawnAgent(agentConfig) {
    const env = {
      ...baseEnv(this.agentHome),
      // The canonical per-run socket override (`nession_common::tmux_socket`),
      // never the legacy misspelled name.
      NESSION_TMUX_SOCKET: this.tmuxSocket,
    };
    const entry = spawnManaged(binary('nession-agent'), [agentConfig], {
      cwd: ROOT,
      env,
      label: 'agent',
    });
    this.processes.push(entry);
    return entry;
  }

  journal() {
    try {
      return JSON.parse(fs.readFileSync(path.join(this.build, '.runtime-owner-v1.json'), 'utf8'));
    } catch {
      return null;
    }
  }

  journalState() {
    const record = this.journal();
    if (!record || typeof record.state !== 'string') return null;
    if (record.state === 'active') {
      const instance = [...this.instances.values()]
        .find((candidate) => candidate.uuid === record.instance);
      return { state: 'active', label: instance ? instance.label : 'unknown',
        instance: record.instance, generation: record.generation };
    }
    if (record.state === 'released') {
      const instance = [...this.instances.values()]
        .find((candidate) => candidate.uuid === record.successor);
      return { state: 'released', label: instance ? instance.label : 'unknown',
        successor: record.successor };
    }
    return { state: record.state };
  }

  activeLabel() {
    const state = this.journalState();
    return state && state.state === 'active' ? state.label : null;
  }

  controllerRecord() {
    try {
      return JSON.parse(
        fs.readFileSync(path.join(this.build, '.runtime-handoff-controller-v1.json'), 'utf8'),
      );
    } catch {
      return null;
    }
  }

  async stop() {
    for (const entry of [...this.processes].reverse()) await stopManaged(entry);
    for (const service of this.services) {
      try { await service.stop(); } catch { /* listener already closed */ }
    }
    const tmux = (args) => spawnSync('tmux', ['-S', this.tmuxSocket, ...args], {
      encoding: 'utf8', timeout: 20_000,
    });
    const recorded = tmux(['display-message', '-p', '#{socket_path}']);
    if (recorded.status === 0 && String(recorded.stdout || '').trim() === this.tmuxSocket) {
      tmux(['kill-server']);
    }
    await sleep(200);
    try {
      fs.rmSync(this.root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    } catch {
      // A leaked temp dir is not a Case result; the owner pid marker lets a
      // later reaper finish it.
    }
  }
}

// A stable Service-shaped TCP endpoint: one address survives every pod
// replacement and picks a live pod ingress per connection. The pod ingress is
// itself the journal-driven forwarder, so before a candidate claims the
// connection reaches the active writer through it, and after the claim it
// reaches the new writer. This is the same shape as the Kubernetes Service
// with publishNotReadyAddresses: the Agent never addresses a specific pod.
class ServiceProxy {
  constructor() {
    this.targets = [];
    this.events = [];
    this.clients = new Set();
    this.server = null;
    this.port = null;
  }

  setTargets(targets) {
    this.targets = targets.filter((target) => target && target.port);
  }

  async start() {
    this.server = net.createServer((client) => {
      this.clients.add(client);
      client.once('close', () => this.clients.delete(client));
      this.handle(client);
    });
    this.port = await new Promise((resolve, reject) => {
      this.server.once('error', reject);
      this.server.listen(0, '127.0.0.1', () => resolve(this.server.address().port));
    });
    return this.port;
  }

  async handle(client) {
    const targets = this.targets.slice();
    if (targets.length === 0) {
      client.destroy();
      return;
    }
    // Endpoint selection happens once per connection, like kube-proxy. A
    // target that refuses the connection is skipped; an established
    // connection never moves (the real Service does not migrate sockets).
    const connectNext = (index) => {
      if (index >= targets.length) {
        client.destroy();
        return;
      }
      const target = targets[index];
      const upstream = net.connect(target.port, '127.0.0.1');
      const event = {
        at: nowIso(), opened_ms: Date.now(), closed_ms: null,
        target: target.label, client_port: client.remotePort,
      };
      this.events.push(event);
      const closeEvent = () => {
        if (event.closed_ms === null) event.closed_ms = Date.now();
      };
      let connected = false;
      client.once('error', () => { closeEvent(); upstream.destroy(); });
      client.once('close', () => { closeEvent(); upstream.destroy(); });
      upstream.once('connect', () => {
        connected = true;
        client.pipe(upstream);
        upstream.pipe(client);
      });
      upstream.once('error', () => {
        closeEvent();
        upstream.destroy();
        if (connected) client.destroy();
        else connectNext(index + 1);
      });
      upstream.once('close', () => { closeEvent(); client.destroy(); });
    };
    connectNext(0);
  }

  async stop() {
    for (const client of this.clients) client.destroy();
    this.clients.clear();
    if (this.server) {
      await new Promise((resolve) => this.server.close(resolve));
      this.server = null;
    }
  }
}

function request({ port, caPem, method = 'GET', pathname = '/', headers = {}, body, timeoutMs = 10_000 }) {
  const bytes = body === undefined ? '' : JSON.stringify(body);
  const useTls = Boolean(caPem);
  const transport = useTls ? https : http;
  return new Promise((resolve) => {
    const started = Date.now();
    const requestOptions = {
      host: '127.0.0.1',
      port,
      path: pathname,
      method,
      timeout: timeoutMs,
      headers: {
        ...(bytes ? { 'Content-Type': 'application/json' } : {}),
        'Content-Length': Buffer.byteLength(bytes),
        ...headers,
      },
      ...(useTls ? { ca: [caPem] } : {}),
    };
    const outgoing = transport.request(requestOptions, (response) => {
      const chunks = [];
      response.on('data', (chunk) => chunks.push(chunk));
      response.on('end', () => resolve({
        at: nowIso(), status: response.statusCode,
        headers: response.headers,
        text: Buffer.concat(chunks).toString('utf8'),
        duration_ms: Date.now() - started,
      }));
    });
    outgoing.on('timeout', () => {
      outgoing.destroy(new Error('request timed out'));
    });
    outgoing.on('error', (error) => resolve({
      at: nowIso(), status: null, headers: {}, text: '', error: String(error.message || error),
      duration_ms: Date.now() - started,
    }));
    outgoing.end(bytes);
  });
}

// The MCP Streamable-HTTP client this rehearsal needs. Server MCP uses TLS with
// the private test CA; the Agent MCP is plain loopback HTTP.
class McpClient {
  constructor({ port, pathname = '/mcp', token, caPem = null }) {
    this.port = port;
    this.pathname = pathname;
    this.token = token;
    this.caPem = caPem;
    this.sessionId = null;
    this.nextId = 1;
  }

  async raw(body, extraHeaders = {}) {
    return request({
      port: this.port,
      caPem: this.caPem,
      method: 'POST',
      pathname: this.pathname,
      body,
      headers: {
        Accept: 'application/json, text/event-stream',
        Authorization: 'Bearer ' + this.token,
        ...(this.sessionId ? { 'Mcp-Session-Id': this.sessionId } : {}),
        ...extraHeaders,
      },
    });
  }

  static decode(response) {
    const text = String(response.text || '').trim();
    if (!text) return null;
    try { return JSON.parse(text); } catch { /* SSE */ }
    let decoded = null;
    for (const line of text.split(/\r?\n/)) {
      if (!line.startsWith('data:')) continue;
      try { decoded = JSON.parse(line.slice(5).trim()); } catch { /* other event */ }
    }
    if (decoded) return decoded;
    throw new Error('non-JSON MCP response (status ' + response.status + ')');
  }

  async rpc(method, params) {
    const id = this.nextId++;
    const response = await this.raw({
      jsonrpc: '2.0', id, method, ...(params === undefined ? {} : { params }),
    });
    if (response.status !== 200) {
      throw new Error('MCP ' + method + ' HTTP ' + response.status);
    }
    const payload = McpClient.decode(response);
    if (!payload) throw new Error('MCP ' + method + ' returned an empty body');
    if (payload.error) {
      throw new Error('MCP ' + method + ' error: ' +
        (payload.error.message || JSON.stringify(payload.error)));
    }
    return payload.result;
  }

  async connect() {
    const response = await this.raw({
      jsonrpc: '2.0',
      id: this.nextId++,
      method: 'initialize',
      params: {
        protocolVersion: MCP_PROTOCOL_VERSION,
        capabilities: {},
        clientInfo: { name: 'nession-5169-rehearsal', version: '1' },
      },
    });
    if (response.status !== 200) throw new Error('MCP initialize HTTP ' + response.status);
    const payload = McpClient.decode(response);
    if (!payload || payload.error) throw new Error('MCP initialize refused');
    const sessionId = response.headers['mcp-session-id'];
    if (!sessionId) throw new Error('MCP initialize returned no Mcp-Session-Id');
    this.sessionId = String(sessionId);
    const notification = await this.raw({ jsonrpc: '2.0', method: 'notifications/initialized' });
    if (notification.status >= 300) {
      throw new Error('MCP notifications/initialized HTTP ' + notification.status);
    }
    return payload.result;
  }

  async call(name, args) {
    const result = await this.rpc('tools/call', { name, arguments: args });
    if (result && result.isError) {
      const text = Array.isArray(result.content) && result.content[0]
        ? result.content[0].text
        : JSON.stringify(result);
      throw new Error(name + ' refused: ' + String(text).slice(0, 800));
    }
    if (result && result.structuredContent) return result.structuredContent;
    const text = Array.isArray(result && result.content) && result.content[0]
      ? result.content[0].text
      : null;
    if (!text) throw new Error(name + ' returned no JSON content');
    try {
      return JSON.parse(text);
    } catch {
      throw new Error(name + ' returned non-JSON content');
    }
  }

  async close() {
    if (!this.sessionId) return;
    const response = await request({
      port: this.port,
      caPem: this.caPem,
      method: 'DELETE',
      pathname: this.pathname,
      headers: {
        Authorization: 'Bearer ' + this.token,
        'Mcp-Session-Id': this.sessionId,
      },
      timeoutMs: 5_000,
    });
    this.sessionId = null;
    return response;
  }
}

async function serverMcpCall(port, caPem, name, args = {}) {
  const client = new McpClient({ port, token: SERVER_TOKEN, caPem });
  try {
    await client.connect();
    return await client.call(name, args);
  } finally {
    await client.close().catch(() => {});
  }
}

function agentFields() {
  return [
    'agent_id = "' + AGENT_ID + '"',
    'server_url = "wss://127.0.0.1:__SERVICE_PORT__"',
    'auth_token = "' + SERVER_TOKEN + '"',
    'agent_token = "__AGENT_TOKEN__"',
    'listen_address = "127.0.0.1:__AGENT_PORT__"',
    'server_ca_path = "__CA__"',
    'advertise_address = "127.0.0.1"',
    'disable_address_autodetect = true',
    'default_working_dir = "__WORKSPACE__"',
    '',
    '[[advertise_addresses]]',
    'url = "ws://127.0.0.1:__AGENT_PORT__/ws"',
    'label = "handoff rehearsal"',
    'network_type = "lan"',
    'priority = 10',
    '',
    '[mcp]',
    'enabled = true',
    'path = "/mcp"',
    'tool_timeout_secs = 120',
    '',
    '[logging]',
    'level = "warn"',
    '',
  ].join('\n');
}

function writeAgentConfig(topology, servicePort, agentPort, agentToken) {
  const file = path.join(topology.root, 'agent.toml');
  const content = agentFields()
    .replaceAll('__SERVICE_PORT__', String(servicePort))
    .replaceAll('__AGENT_PORT__', String(agentPort))
    .replaceAll('__AGENT_TOKEN__', toml(agentToken))
    .replaceAll('__CA__', toml(topology.tls.caPem))
    .replaceAll('__WORKSPACE__', toml(topology.workspace));
  fs.writeFileSync(file, content);
  return file;
}

async function runController(topology, candidate, {
  timeoutSecs = 45, frontDoor = null, revision = 'rehearsal',
} = {}) {
  const args = [
    '--handoff-controller',
    '--config', candidate.config,
    '--timeout-secs', String(timeoutSecs),
    '--ingress-ca', topology.tls.caPem,
    '--ingress-server-name', 'localhost',
    '--pod-uid', uuid('pod-' + candidate.label),
    '--revision', revision + '-' + candidate.label,
  ];
  if (frontDoor) args.push('--front-door', '127.0.0.1:' + frontDoor);
  const entry = spawnManaged(binary('nession-server'), args, {
    cwd: ROOT,
    env: baseEnv(topology.home),
    label: 'controller-' + candidate.label,
  });
  const deadline = Date.now() + (timeoutSecs + 20) * 1000;
  while (entry.child.exitCode === null) {
    if (Date.now() >= deadline) {
      await stopManaged(entry);
      throw new Error('handoff controller for ' + candidate.label + ' did not exit');
    }
    await sleep(50);
  }
  return {
    candidate: candidate.label,
    exit_code: entry.child.exitCode,
    output: entry.output(),
    record: topology.controllerRecord(),
  };
}

function startJournalSampler(topology) {
  const samples = [];
  const stop = { stop: false };
  const promise = (async () => {
    let previous = null;
    while (!stop.stop) {
      const state = topology.journalState();
      if (state) {
        const serialized = JSON.stringify(state);
        if (serialized !== previous) {
          samples.push({ at: nowIso(), ...state });
          previous = serialized;
        }
      }
      await sleep(25);
    }
  })();
  return { samples, stop: () => { stop.stop = true; return promise.then(() => samples); } };
}

function startHttpSampler(port, caPem, intervalMs = 100) {
  const samples = [];
  const stop = { stop: false };
  const promise = (async () => {
    while (!stop.stop) {
      const response = await request({ port, caPem, method: 'GET', pathname: '/api/ready' });
      samples.push({
        at: response.at, status: response.status,
        ok: response.status === 204,
        ...(response.error ? { error: response.error } : {}),
      });
      await sleep(intervalMs);
    }
  })();
  return { samples, stop: () => { stop.stop = true; return promise.then(() => samples); } };
}

function startMcpSampler(port, caPem, intervalMs = 150) {
  const samples = [];
  const stop = { stop: false };
  const promise = (async () => {
    while (!stop.stop) {
      const started = Date.now();
      try {
        const result = await serverMcpCall(port, caPem, 'nession_server_list_agents');
        const agents = Array.isArray(result.agents) ? result.agents : [];
        const agent = agents.find((entry) => entry.agent_id === AGENT_ID);
        samples.push({
          at: nowIso(), ok: true, duration_ms: Date.now() - started,
          agent_status: agent ? agent.status : 'absent',
          agent_count: agents.length,
        });
      } catch (error) {
        samples.push({
          at: nowIso(), ok: false, duration_ms: Date.now() - started,
          error: String(error.message || error).slice(0, 300),
        });
      }
      await sleep(intervalMs);
    }
  })();
  return { samples, stop: () => { stop.stop = true; return promise.then(() => samples); } };
}

function summarizeWindow(samples, label) {
  const failures = samples.filter((sample) => !sample.ok);
  const firstFailure = failures[0] ?? null;
  const lastFailure = failures.at(-1) ?? null;
  return {
    label,
    total: samples.length,
    successes: samples.length - failures.length,
    failures: failures.length,
    first_failure: firstFailure ? firstFailure.at : null,
    last_failure: lastFailure ? lastFailure.at : null,
    // Wall-clock length of the sampled failure window, contiguous or not.
    failure_window_ms: firstFailure && lastFailure
      ? Date.parse(lastFailure.at) - Date.parse(firstFailure.at)
      : 0,
    statuses: [...new Set(samples.map((sample) => sample.status ?? 'error'))].sort(),
  };
}

async function agentOnline(servicePort, caPem) {
  const result = await serverMcpCall(servicePort, caPem, 'nession_server_list_agents');
  const agents = Array.isArray(result.agents) ? result.agents : [];
  const agent = agents.find((entry) => entry.agent_id === AGENT_ID);
  return agent ? agent.status === 'online' : false;
}

async function waitAgentOnline(servicePort, caPem, label, timeoutMs = 30_000) {
  return waitFor(label, async () => (await agentOnline(servicePort, caPem)), {
    timeoutMs, intervalMs: 200,
  });
}

async function agentMcp(agentPort, agentToken) {
  const client = new McpClient({ port: agentPort, token: agentToken });
  await client.connect();
  return client;
}

async function captureScreen(agentPort, agentToken, instanceId) {
  const client = await agentMcp(agentPort, agentToken);
  try {
    const capture = await client.call('nession_agent_session_capture', {
      agent_id: AGENT_ID,
      name: SESSION_NAME,
      expected_instance_id: instanceId,
      mode: 'text',
      history_lines: 200,
    });
    const text = capture.text || {};
    return String(text.screen || '') + '\n' + String(text.history || '');
  } finally {
    await client.close().catch(() => {});
  }
}

async function sendLiteral(agentPort, agentToken, instanceId, line) {
  const client = await agentMcp(agentPort, agentToken);
  try {
    return await client.call('nession_agent_session_input', {
      agent_id: AGENT_ID,
      name: SESSION_NAME,
      expected_instance_id: instanceId,
      take_control: true,
      actions: [
        { type: 'text', text: line },
        { type: 'key', key: 'enter' },
      ],
    });
  } finally {
    await client.close().catch(() => {});
  }
}

async function listSessions(agentPort, agentToken) {
  const client = await agentMcp(agentPort, agentToken);
  try {
    return await client.call('nession_agent_list_sessions', { agent_id: AGENT_ID });
  } finally {
    await client.close().catch(() => {});
  }
}

async function waitCaptureContains(agentPort, agentToken, instanceId, marker, label) {
  return waitFor(label, async () => {
    const screen = await captureScreen(agentPort, agentToken, instanceId);
    return screen.includes(marker) ? screen : null;
  }, { timeoutMs: 30_000, intervalMs: 250 });
}

// A freshly created Session's pane may show a prompt in any theme; only
// require that the pane has rendered something before typing into it.
async function waitCaptureNonEmpty(agentPort, agentToken, instanceId, label) {
  return waitFor(label, async () => {
    const screen = await captureScreen(agentPort, agentToken, instanceId);
    return screen.replace(/\s+/g, '').length > 0 ? screen : null;
  }, { timeoutMs: 30_000, intervalMs: 250 });
}

const MARKER_BEFORE = 'HANDOFF-CONTINUITY-BEFORE';
const MARKER_AFTER = 'HANDOFF-CONTINUITY-AFTER';
const MARKER_ROLLBACK = 'HANDOFF-CONTINUITY-ROLLBACK';

// Forward handoff: A (bootstrap, active) is replaced by B while a real Agent,
// a real tmux Session and continuous HTTP/MCP traffic cross the transition.
async function runForwardHandoff(topology, options = {}) {
  const { keepForRollback = false } = options;
  const a = topology.addInstance('a', { bootstrap: true, peerLabel: 'b' });
  const b = topology.addInstance('b', { bootstrap: false, peerLabel: 'a' });
  await Promise.all([topology.allocate(a), topology.allocate(b)]);
  topology.writeConfig(a);
  topology.writeConfig(b);

  const service = new ServiceProxy();
  await service.start();
  topology.services.push(service);
  const agentPort = await allocatePort();
  const agentToken = crypto.randomBytes(24).toString('hex');
  const agentConfig = writeAgentConfig(topology, service.port, agentPort, agentToken);

  // A owns the empty managed root; B starts beside it and waits.
  topology.spawnServer(a);
  await waitForTcp(a.listen);
  await waitFor('the incumbent to claim the writer', async () => topology.activeLabel() === 'a', {
    timeoutMs: 30_000, intervalMs: 50,
  });
  await waitForTcp(a.ingress);

  // A candidate Server binds only its Agent ingress until the journal
  // releases the writer to it; its main listener appears at claim time.
  topology.spawnServer(b);
  await waitForTcp(b.ingress);
  service.setTargets([{ label: 'b', port: b.ingress }, { label: 'a', port: a.ingress }]);

  // Prove the Service shape itself before involving the Agent: a plain TLS
  // readiness request must cross the proxy into the active Server.
  let lastReadiness = null;
  await waitFor('the incumbent readiness through the Service ingress', async () => {
    lastReadiness = await request({
      port: service.port, caPem: topology.caCert, pathname: '/api/ready',
    });
    return lastReadiness.status === 204 ? lastReadiness : null;
  }, { timeoutMs: 20_000, intervalMs: 200 }).catch((error) => {
    throw new Error(error.message + '; last readiness response: ' +
      JSON.stringify(lastReadiness));
  });

  topology.spawnAgent(agentConfig);
  await waitForTcp(agentPort);
  let registrationProbeError = null;
  try {
    await waitFor('the Agent to register through the Service ingress', async () => {
      try {
        return await agentOnline(service.port, topology.caCert);
      } catch (error) {
        registrationProbeError = error;
        return false;
      }
    }, { timeoutMs: 30_000, intervalMs: 250 });
  } catch (error) {
    const describe = (label) => {
      const entry = topology.processes.find((candidate) => candidate.label === label);
      if (!entry) return label + '=missing';
      return label + '=' + String(entry.child.exitCode ?? entry.child.signalCode ?? 'running') +
        ':' + entry.output().slice(-1500);
    };
    throw new Error(error.message +
      '\nlast probe error: ' + (registrationProbeError
        ? String(registrationProbeError.message || registrationProbeError) : 'none') +
      '\n' + describe('server-a') + '\n' + describe('server-b') + '\n' + describe('agent'));
  }

  const created = await serverMcpCall(service.port, topology.caCert, 'nession_session_create', {
    scope: { kind: 'standalone', reason: 'isolated Server handoff acceptance fixture' },
    attempt_id: crypto.randomUUID(),
    agent_id: AGENT_ID,
    name: SESSION_NAME,
    target: { kind: 'existing', working_dir: topology.workspace },
  });
  assert.ok(created && created.instance_id, 'the Server MCP create returned no Session instance id');
  const instanceId = created.instance_id;
  await waitCaptureNonEmpty(agentPort, agentToken, instanceId,
    'the created Session to render its pane');
  await sendLiteral(agentPort, agentToken, instanceId, 'echo ' + MARKER_BEFORE);
  await waitCaptureContains(agentPort, agentToken, instanceId, MARKER_BEFORE,
    'the pre-handoff Session input to round-trip');

  const journal = startJournalSampler(topology);
  const http = startHttpSampler(service.port, topology.caCert);
  const mcp = startMcpSampler(service.port, topology.caCert);
  await sleep(500);

  const controller = await runController(topology, b, { revision: 'forward' });
  assert.equal(controller.exit_code, 0,
    'the forward handoff controller failed: ' + controller.output.slice(-1200));
  await waitFor('the journal to name the candidate', async () => topology.activeLabel() === 'b', {
    timeoutMs: 15_000, intervalMs: 25,
  });

  // The incumbent pod disappears. The candidate must keep serving from the
  // same root, DB and Agent Session.
  const aProcess = topology.processes.find((entry) => entry.label === 'server-a');
  await stopManaged(aProcess);
  const onlineAfter = await waitFor('the Agent to be online through the surviving ingress',
    async () => agentOnline(service.port, topology.caCert).catch(() => false),
    { timeoutMs: 30_000, intervalMs: 200 });

  // The front door must answer again after the writer change, and the passive
  // samplers must have observed that recovery themselves — the post-recovery
  // samples are proof, not a timing assumption.
  await waitFor('front-door HTTP readiness after the writer change', async () => {
    const response = await request({
      port: service.port, caPem: topology.caCert, pathname: '/api/ready',
    });
    return response.status === 204;
  }, { timeoutMs: 30_000, intervalMs: 200 });
  await waitFor('front-door MCP after the writer change', async () => {
    try {
      const result = await serverMcpCall(service.port, topology.caCert,
        'nession_server_list_agents');
      return Array.isArray(result.agents);
    } catch {
      return false;
    }
  }, { timeoutMs: 30_000, intervalMs: 200 });
  const recoveredAt = nowIso();
  const recoveredSamples = (samples) => samples.filter((sample) =>
    sample.ok && Date.parse(sample.at) >= Date.parse(recoveredAt)).length;
  await waitFor('the HTTP sampler to observe the recovered front door', async () =>
    recoveredSamples(http.samples) >= 2,
  { timeoutMs: 15_000, intervalMs: 50 });
  await waitFor('the MCP sampler to observe the recovered front door', async () =>
    recoveredSamples(mcp.samples) >= 2,
  { timeoutMs: 20_000, intervalMs: 50 });

  const screenAfter = await waitCaptureContains(agentPort, agentToken, instanceId, MARKER_BEFORE,
    'the pre-handoff Session content to survive the writer replacement');
  await sendLiteral(agentPort, agentToken, instanceId, 'echo ' + MARKER_AFTER);
  await waitCaptureContains(agentPort, agentToken, instanceId, MARKER_AFTER,
    'post-handoff Session input to round-trip');
  const sessions = await listSessions(agentPort, agentToken);
  const listed = (sessions.sessions || []).filter((session) => session.name === SESSION_NAME);
  assert.equal(listed.length, 1, 'the handoff duplicated the Session instead of preserving one');
  assert.equal(listed[0].instance_id, instanceId,
    'the Session durable instance changed across the handoff');

  const journalSamples = await journal.stop();
  const httpSamples = await http.stop();
  const mcpSamples = await mcp.stop();
  const afterRecovery = (samples) => samples.filter((sample) =>
    Date.parse(sample.at) >= Date.parse(recoveredAt));

  const facts = {
    mode: 'forward',
    a: { instance: a.uuid, listen: a.listen, ingress: a.ingress },
    b: { instance: b.uuid, listen: b.listen, ingress: b.ingress },
    service_port: service.port,
    agent_port: agentPort,
    controller,
    journal: journalSamples,
    http: summarizeWindow(httpSamples, 'http'),
    mcp: summarizeWindow(mcpSamples, 'mcp'),
    // The measured interruption is reported as it happened; continuity is
    // proven by successful samples on the far side of the writer change.
    recovered_at: recoveredAt,
    http_after_recovery: summarizeWindow(afterRecovery(httpSamples), 'http_after_recovery'),
    mcp_after_recovery: summarizeWindow(afterRecovery(mcpSamples), 'mcp_after_recovery'),
    agent_online_after: onlineAfter === true,
    session: {
      name: SESSION_NAME,
      instance_id: instanceId,
      marker_before: MARKER_BEFORE,
      marker_after: MARKER_AFTER,
      pre_handoff_content_survived: screenAfter.includes(MARKER_BEFORE),
      single_listed_session: listed.length === 1,
    },
    service_connections: service.events,
  };

  if (!keepForRollback) {
    await service.stop();
    await topology.stop();
  }
  return { facts, service, topology, agentPort, agentToken, instanceId, a, b };
}

// Failed readiness + rollback: a candidate whose front door is unreachable
// must retract and leave the active writer serving; then a later revision must
// be able to claim, take the writer and keep the same Session usable.
async function runFailedReadinessAndRollback(topology, service, agentPort, agentToken,
  instanceId, b) {
  // Candidate D: its ingress exists, but the controller is told to prove a
  // front door that does not answer. It must abort before publishing any
  // handoff request; B must keep the writer.
  const d = topology.addInstance('d', { bootstrap: false, peerLabel: 'b' });
  await topology.allocate(d);
  topology.writeConfig(d);
  topology.spawnServer(d);
  await waitForTcp(d.ingress);
  // A front door nobody listens on: the probe can never answer, so the
  // controller must retract without publishing a handoff request. The
  // completed forward handoff may have left its own request file behind;
  // the correct invariant is that D neither publishes nor changes one.
  const requestFile = path.join(topology.build, '.runtime-handoff-request.json');
  const readRequest = () => {
    try { return fs.readFileSync(requestFile, 'utf8'); } catch { return null; }
  };
  const requestBeforeFailure = readRequest();
  const closedPort = await allocatePort();
  const failed = await runController(topology, d, {
    revision: 'failed-readiness', frontDoor: closedPort, timeoutSecs: 3,
  });
  // The safe abort is the hook's successful outcome, not a process failure.
  assert.equal(failed.exit_code, 0,
    'the failed-readiness controller did not exit cleanly: ' + failed.output.slice(-800));
  assert.equal(topology.activeLabel(), 'b',
    'a failed candidate changed the active writer');
  const failedRecord = failed.record || {};
  assert.equal(failedRecord.outcome, 'aborted_writer_active',
    'the controller did not record the safe abort: ' + JSON.stringify(failedRecord).slice(0, 600));
  assert.equal(readRequest(), requestBeforeFailure,
    'the aborted handoff published or changed a handoff request');
  if (requestBeforeFailure !== null) {
    const parsed = JSON.parse(requestBeforeFailure);
    assert.notEqual(parsed.to, d.uuid,
      'the aborted handoff left a request naming the failed candidate');
  }
  const afterFailureScreen = await waitCaptureContains(agentPort, agentToken, instanceId,
    MARKER_AFTER, 'the Session to stay readable after the failed candidate');
  const readableAfterFailure = afterFailureScreen.includes(MARKER_AFTER);
  const dProcess = topology.processes.find((entry) => entry.label === 'server-d');
  await stopManaged(dProcess);

  // Candidate C: the rollback revision. It claims from B with its own pair.
  const c = topology.addInstance('c', { bootstrap: false, peerLabel: 'b' });
  await topology.allocate(c);
  topology.writeConfig(c);
  topology.spawnServer(c);
  // As with B, the rollback candidate exposes only its ingress until claim.
  await waitForTcp(c.ingress);
  // The stable Service now prefers the rollback pod; before it claims, its
  // ingress forwards to B, so the Agent's reconnect path stays continuous.
  service.setTargets([{ label: 'c', port: c.ingress }, { label: 'b', port: b.ingress }]);

  const rollback = await runController(topology, c, { revision: 'rollback' });
  assert.equal(rollback.exit_code, 0,
    'the rollback handoff controller failed: ' + rollback.output.slice(-1200));
  await waitFor('the journal to name the rollback revision', async () => topology.activeLabel() === 'c', {
    timeoutMs: 15_000, intervalMs: 25,
  });
  const bProcess = topology.processes.find((entry) => entry.label === 'server-b');
  await stopManaged(bProcess);
  await waitFor('the Agent to be online through the rollback ingress',
    async () => agentOnline(service.port, topology.caCert).catch(() => false),
    { timeoutMs: 30_000, intervalMs: 200 });
  await waitCaptureContains(agentPort, agentToken, instanceId, MARKER_AFTER,
    'the Session content to survive the rollback');
  await sendLiteral(agentPort, agentToken, instanceId, 'echo ' + MARKER_ROLLBACK);
  await waitCaptureContains(agentPort, agentToken, instanceId, MARKER_ROLLBACK,
    'post-rollback Session input to round-trip');
  const sessions = await listSessions(agentPort, agentToken);
  const listed = (sessions.sessions || []).filter((session) => session.name === SESSION_NAME);
  assert.equal(listed.length, 1, 'the rollback duplicated the Session');
  assert.equal(listed[0].instance_id, instanceId,
    'the Session durable instance changed across the rollback');

  return {
    failed: {
      candidate: 'd',
      controller_exit: failed.exit_code,
      controller_outcome: failedRecord.outcome ?? null,
      active_writer_after_failure: 'b',
      session_readable_after_failure: readableAfterFailure,
    },
    rollback: {
      candidate: 'c',
      controller_exit: rollback.exit_code,
      controller_record: rollback.record,
      active_writer_after_rollback: 'c',
      session_instance_id: instanceId,
      session_marker: MARKER_ROLLBACK,
      single_listed_session: listed.length === 1,
    },
    c: { instance: c.uuid, listen: c.listen, ingress: c.ingress },
  };
}

async function runRollbackRehearsal() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-5169-'));
  const topology = new Topology(root);
  try {
    const forward = await runForwardHandoff(topology, { keepForRollback: true });
    const failure = await runFailedReadinessAndRollback(
      topology, forward.service, forward.agentPort, forward.agentToken,
      forward.instanceId, forward.b,
    );
    const facts = {
      ...forward.facts,
      failed_readiness: failure.failed,
      rollback: failure.rollback,
      c: failure.c,
      final_journal: topology.journalState(),
    };
    return facts;
  } finally {
    await topology.stop();
  }
}

async function runForwardRehearsal() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-5169-'));
  const topology = new Topology(root);
  try {
    const forward = await runForwardHandoff(topology);
    return forward.facts;
  } finally {
    await topology.stop();
  }
}

function assertForwardFacts(facts) {
  const transitions = facts.journal.map((entry) => entry.state + ':' + entry.label);
  assert.ok(transitions.includes('active:a'), 'the journal never recorded the incumbent as active');
  assert.ok(transitions.includes('active:b'), 'the journal never recorded the candidate as active');
  assert.ok(facts.controller.exit_code === 0, 'the forward handoff controller did not succeed');
  assert.ok(facts.http.successes > 0, 'no front-door HTTP sample succeeded');
  assert.ok(facts.mcp.successes > 0, 'no front-door MCP sample succeeded');
  assert.ok(facts.http_after_recovery.successes >= 2,
    'the front door did not answer HTTP twice again after the writer change');
  assert.ok(facts.mcp_after_recovery.successes >= 2,
    'the front door did not answer MCP twice again after the writer change');
  assert.ok(facts.session.pre_handoff_content_survived,
    'the pre-handoff Session content did not survive the writer replacement');
  assert.equal(facts.session.single_listed_session, true,
    'the handoff did not leave exactly one Session');
  assert.ok(facts.session.instance_id, 'the Session instance id is missing');
  assert.equal(facts.agent_online_after, true, 'the Agent was not online after the handoff');
}

function assertRollbackFacts(facts) {
  assertForwardFacts(facts);
  assert.ok(facts.failed_readiness, 'the failed-readiness rehearsal did not run');
  assert.equal(facts.failed_readiness.session_readable_after_failure, true,
    'the Session was not readable after the failed candidate');
  assert.equal(facts.failed_readiness.controller_exit, 0,
    'the failed-readiness controller did not exit cleanly');
  assert.equal(facts.failed_readiness.controller_outcome, 'aborted_writer_active',
    'the failed-readiness controller did not record the safe abort');
  assert.equal(facts.failed_readiness.active_writer_after_failure, 'b',
    'a failed candidate took the writer');
  assert.equal(facts.rollback.controller_exit, 0, 'the rollback controller did not succeed');
  assert.equal(facts.rollback.active_writer_after_rollback, 'c',
    'the rollback revision did not take the writer');
  assert.equal(facts.final_journal?.state, 'active', 'the journal does not end on an active writer');
  assert.equal(facts.final_journal?.label, 'c',
    'the journal does not name the rollback revision as the final writer');
  assert.equal(facts.rollback.single_listed_session, true,
    'the rollback did not leave exactly one Session');
}

module.exports = {
  MARKER_AFTER,
  MARKER_BEFORE,
  MARKER_ROLLBACK,
  assertForwardFacts,
  assertRollbackFacts,
  runForwardRehearsal,
  runRollbackRehearsal,
};
