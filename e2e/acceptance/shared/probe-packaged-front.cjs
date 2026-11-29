'use strict';
// #4760 shared machinery: build the packaged nginx `runtime-tools` stages and
// start a real front door in front of a test backend.
//
// The defect was routing, so the proof must speak HTTP through the packaged
// nginx — not inspect the template. This helper owns the container lifecycle
// once; the #4760 SC-01 runtime script and the SC-02 Chromium Case use the
// same code. It is deliberately platform-neutral: a TCP forwarder bound on the
// host makes a loopback-only test backend reachable from bridge networking, so
// the proof does not depend on `--network host` (unavailable on Docker
// Desktop) or on the runner platform.
const fs = require('node:fs');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const http = require('node:http');
const https = require('node:https');
const { spawnSync } = require('node:child_process');

const PROBE_TEST_SERVER_TOKEN = 'nession-4760-test-server-token';
const PROBE_TEST_AGENT_TOKEN = 'nession-4760-test-agent-token';
const PROBE_TEST_APPROVED_ORIGIN = 'http://localhost:4173';

const VARIANTS = [
  { role: 'server', dockerfile: 'Dockerfile.server.prebuilt', suffix: 'server-prebuilt' },
  { role: 'server', dockerfile: 'Dockerfile.server', suffix: 'server-full' },
  { role: 'agent', dockerfile: 'Dockerfile.agent.prebuilt', suffix: 'agent-prebuilt' },
  { role: 'agent', dockerfile: 'Dockerfile.agent', suffix: 'agent-full' },
];

// The Acceptance runtime sanitizes HOME, which hides Docker Desktop/OrbStack's
// context config on macOS. CI (Linux) uses the daemon socket directly; local
// preflight needs the user-scoped config so the CLI finds the active context
// and the buildx plugin. That config is read by the Docker CLI, never printed
// or handed to product code.
function dockerEnv() {
  const env = { ...process.env, RUSTC_WRAPPER: '', GH_TOKEN: '', GITHUB_TOKEN: '' };
  let home = '';
  try { home = os.userInfo().homedir; } catch { /* no passwd entry */ }
  // Docker Desktop/OrbStack keep the active context and the buildx plugin in
  // the real user's Docker config; the sanitized HOME hides both. The CLI (not
  // the Case code) reads that directory, and no credential is printed.
  const config = path.join(home, '.docker');
  if (home && !env.DOCKER_CONFIG && fs.existsSync(path.join(config, 'config.json'))) {
    env.DOCKER_CONFIG = config;
  } else if (!env.DOCKER_HOST && process.platform === 'darwin') {
    const socket = [
      path.join(home, '.orbstack/run/docker.sock'),
      path.join(home, '.docker/run/docker.sock'),
    ].find((candidate) => home && fs.existsSync(candidate));
    if (socket) env.DOCKER_HOST = 'unix://' + socket;
  }
  return env;
}

function command(name, args, { cwd, timeout = 600000, env = {} } = {}) {
  const result = spawnSync(name, args, {
    cwd,
    encoding: 'utf8',
    timeout,
    maxBuffer: 1024 * 1024 * 16,
    env: { ...dockerEnv(), ...env },
  });
  if (result.error || result.status !== 0) {
    throw new Error(name + ' ' + args.join(' ') + ' failed: ' +
      String(result.error || result.stderr || result.stdout).slice(-5000));
  }
  return String(result.stdout || '').trim();
}

function docker(args, timeout) {
  return command('docker', args, { timeout });
}

/** Best-effort Docker call (inspect/cleanup) under the same resolved env. */
function dockerSync(args, timeout = 20000) {
  return spawnSync('docker', args, { encoding: 'utf8', timeout, env: dockerEnv() });
}

function imageTag(variant, targetSha) {
  if (!/^[0-9a-f]{7,40}$/.test(String(targetSha || ''))) {
    throw new Error('an exact target SHA is required to tag the packaged image');
  }
  return 'nession-probe-nginx:' + String(targetSha).slice(0, 12) + '-' + variant.suffix;
}

/** Build the exact packaged `runtime-tools` stage if this SHA has not built it. */
function ensureVariantImage({ root, variant, tag }) {
  const inspected = dockerSync(['image', 'inspect', tag]);
  if (inspected.status === 0) return tag;
  // The build context and Dockerfile path are repository-root relative. The
  // Acceptance browser driver runs with cwd=e2e, so never inherit cwd here.
  // BuildKit builds only the target's dependency graph; the legacy builder
  // walks unrelated (Rust/Web) stages of the full Dockerfiles.
  command('docker', ['build', '--target', 'runtime-tools', '-f', variant.dockerfile, '-t', tag, '.'],
    { cwd: root, timeout: 420000, env: { DOCKER_BUILDKIT: '1' } });
  return tag;
}

function ephemeralPort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const port = server.address().port;
      server.close(() => resolve(port));
    });
  });
}

/** Bridge networking cannot reach a loopback-only backend; forward it. */
function startForwarder(targetPort) {
  return new Promise((resolve, reject) => {
    const server = net.createServer((client) => {
      const upstream = net.connect(targetPort, '127.0.0.1');
      const close = () => { client.destroy(); upstream.destroy(); };
      client.once('error', close);
      upstream.once('error', close);
      client.pipe(upstream).pipe(client);
    });
    server.once('error', reject);
    server.listen(0, '0.0.0.0', () => {
      resolve({
        port: server.address().port,
        stop: () => new Promise((done) => server.close(() => done())),
      });
    });
  });
}

function request({ port, method = 'GET', requestPath = '/probe', headers = {}, tls = false, timeoutMs = 12000 }) {
  const transport = tls ? https : http;
  return new Promise((resolve, reject) => {
    const req = transport.request({
      hostname: '127.0.0.1',
      port,
      path: requestPath,
      method,
      timeout: timeoutMs,
      rejectUnauthorized: false,
      headers: { Connection: 'close', ...headers },
    }, (res) => {
      const chunks = [];
      res.on('data', (chunk) => chunks.push(chunk));
      res.on('end', () => resolve({
        status: res.statusCode,
        headers: res.headers,
        body: Buffer.concat(chunks).toString('utf8'),
      }));
    });
    req.once('timeout', () => req.destroy(new Error('request timed out')));
    req.once('error', reject);
    req.end();
  });
}

async function waitFor(check, timeoutMs, label) {
  const deadline = Date.now() + timeoutMs;
  let last = '';
  while (Date.now() < deadline) {
    try {
      const value = await check();
      if (value) return value;
      last = 'predicate stayed false';
    } catch (error) {
      last = String(error && error.message ? error.message : error).slice(-500);
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  throw new Error(label + ' did not become ready within ' + timeoutMs + 'ms: ' + last);
}

function stubBinary(workDir, role) {
  const file = path.join(workDir, 'nession-' + role + '-stub.sh');
  fs.writeFileSync(file, '#!/bin/sh\nexec sleep 900\n', { mode: 0o755 });
  return file;
}

/**
 * Start one packaged front door. `env` are extra container env entries
 * (`key=value`) for a consumer that needs a different stub identity.
 */
async function startFront({
  root, variant, image, backendPort, workDir, tls = false, certDir = null, env = {},
}) {
  fs.mkdirSync(workDir, { recursive: true });
  const httpPort = await ephemeralPort();
  const tlsPort = tls ? await ephemeralPort() : null;
  const forwarder = await startForwarder(backendPort);
  const name = 'nession-4760-' + variant.suffix + '-' + process.pid + '-' +
    Math.random().toString(36).slice(2, 8);
  const args = [
    'run', '-d', '--name', name,
    '--add-host', 'host.docker.internal:host-gateway',
    '-p', '127.0.0.1:' + httpPort + ':' + httpPort,
    '-v', path.join(root, 'deploy') + ':/probe-deploy:ro',
    '-v', stubBinary(workDir, variant.role) + ':/usr/local/bin/nession-' + variant.role + ':ro',
    '-w', '/etc/nession',
    '-e', 'LISTEN_PORT=' + httpPort,
    '-e', 'SERVER_BACKEND=host.docker.internal:' + forwarder.port,
    '-e', 'NESSION_HOME=/tmp/nession-4760-home',
    '-e', 'NESSON_CONFIG_DIR=/tmp/nession-4760-config',
    '-e', 'NESSION_MCP_ENABLED=true',
    '-e', 'AGENT_ID=probe-case-agent',
    '-e', 'AGENT_TOKEN=' + PROBE_TEST_AGENT_TOKEN,
    '-e', 'AGENT_SERVER_URL=',
  ];
  if (variant.role === 'server') {
    args.push('-e', 'SERVER_AUTH_TOKEN=' + PROBE_TEST_SERVER_TOKEN);
  }
  for (const [key, value] of Object.entries(env)) args.push('-e', key + '=' + value);
  if (tls) {
    if (!certDir) throw new Error('TLS front requires a certificate directory');
    args.push(
      '-p', '127.0.0.1:' + tlsPort + ':443',
      '-v', certDir + ':/certs:ro',
      '-e', 'TLS_CERT_PATH=/certs/cert.pem',
      '-e', 'TLS_KEY_PATH=/certs/key.pem',
    );
  }
  const renderers = variant.role === 'server'
    ? 'cp /probe-deploy/render-server-config.sh /render-server-config.sh; ' +
      'cp /probe-deploy/render-mcp-config.sh /render-mcp-config.sh; ' +
      'chmod +x /entrypoint.sh /render-server-config.sh /render-mcp-config.sh;'
    : 'cp /probe-deploy/render-mcp-config.sh /render-mcp-config.sh; ' +
      'chmod +x /entrypoint.sh /render-mcp-config.sh;';
  args.push(image, 'sh', '-c',
    'set -e; mkdir -p /etc/nginx/templates /etc/nession; ' +
    'cp /probe-deploy/nginx.conf.template /etc/nginx/templates/default.conf.template; ' +
    'cp /probe-deploy/entrypoint-' + variant.role + '.sh /entrypoint.sh; ' +
    renderers + ' exec /entrypoint.sh');
  try {
    docker(args, 40000);
  } catch (error) {
    await forwarder.stop();
    throw new Error(error.message + ' (front log: ' + frontLog(name) + ')');
  }
  const healthPort = tls ? tlsPort : httpPort;
  try {
    await waitFor(async () => {
      try {
        const response = await request({ port: healthPort, requestPath: '/health', tls, timeoutMs: 4000 });
        return response.status === 200 && response.body.trim() === 'ok';
      } catch {
        return false;
      }
    }, 45000, 'packaged ' + variant.suffix + ' front door');
  } catch (error) {
    dockerSync(['rm', '-f', name]);
    await forwarder.stop();
    throw new Error(error.message + ' (front log: ' + frontLog(name) + ')');
  }
  return {
    name,
    variant,
    httpPort,
    tlsPort,
    healthPort,
    tls,
    probe: (options = {}) => request({ port: healthPort, tls, ...options }),
    http: (options = {}) => request({ port: httpPort, ...options }),
    stop: () => {
      dockerSync(['rm', '-f', name]);
      return forwarder.stop();
    },
  };
}

function frontLog(name) {
  const result = dockerSync(['logs', name]);
  return (String(result.stdout || '') + String(result.stderr || '')).slice(-1500);
}

module.exports = {
  VARIANTS,
  PROBE_TEST_SERVER_TOKEN,
  PROBE_TEST_AGENT_TOKEN,
  PROBE_TEST_APPROVED_ORIGIN,
  imageTag,
  ensureVariantImage,
  startFront,
  request,
  ephemeralPort,
  command,
  docker,
  waitFor,
};
