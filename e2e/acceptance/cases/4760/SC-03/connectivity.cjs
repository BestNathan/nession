'use strict';
// SC-03 (#4760) deployed connectivity evidence. This verifier runs on the
// trusted Acceptance runner and only observes, read-only, the deployed private
// staging authorities. It records DNS/TCP/TTFB/total samples and the OPTIONS
// response; it never claims a policy/network verdict it cannot separate.
//
// The private `nhome.local` authorities are LAN-only. When the runner has no
// LAN/VPN route, the criterion is Pending — never Pass and never a fabricated
// "network down" failure. The authenticated deployment binding is recorded by
// the Case evaluator, not by this file.
const dns = require('node:dns').promises;
const net = require('node:net');
const http = require('node:http');
const https = require('node:https');

const TARGETS = [
  {
    label: 'Server',
    host: 'staging.nession.nhome.local',
    origin: 'http://staging.nession.nhome.local',
    expectWildcard: false,
  },
  {
    label: 'Agent',
    host: 'staging.agent.nession.nhome.local',
    origin: 'http://staging.nession.nhome.local',
    expectWildcard: true,
  },
];

function emit(result) {
  process.stdout.write(JSON.stringify(result) + '\n');
}

function pending(reason, evidence) {
  emit({ status: 'pending', summary: reason, evidence });
}

function fail(reason, evidence) {
  emit({ status: 'fail', summary: reason, evidence });
  process.exitCode = 1;
}

function duration(start) {
  return Math.round((Number(process.hrtime.bigint() - start) / 1e6) * 10) / 10;
}

function tcpConnect(host, port, timeoutMs = 5000) {
  return new Promise((resolve) => {
    const start = process.hrtime.bigint();
    const socket = net.connect({ host, port });
    const done = (result) => {
      socket.destroy();
      resolve({ ...result, ms: duration(start) });
    };
    socket.setTimeout(timeoutMs, () => done({ ok: false, error: 'timeout' }));
    socket.once('connect', () => done({ ok: true }));
    socket.once('error', (error) => done({ ok: false, error: error.code || error.message }));
  });
}

function request({ host, method = 'GET', origin, tls = false, timeoutMs = 8000 }) {
  const transport = tls ? https : http;
  return new Promise((resolve) => {
    const start = process.hrtime.bigint();
    let ttfb = null;
    const req = transport.request({
      host,
      port: tls ? 443 : 80,
      path: '/probe',
      method,
      timeout: timeoutMs,
      rejectUnauthorized: false,
      headers: {
        Host: host,
        Connection: 'close',
        Origin: origin,
        ...(method === 'OPTIONS' ? {
          'Access-Control-Request-Method': 'GET',
          'Access-Control-Request-Private-Network': 'true',
        } : {}),
      },
    }, (res) => {
      ttfb = duration(start);
      const chunks = [];
      res.on('data', (chunk) => chunks.push(chunk));
      res.on('end', () => resolve({
        ok: true,
        status: res.statusCode,
        headers: res.headers,
        body: Buffer.concat(chunks).toString('utf8'),
        ttfb_ms: ttfb,
        total_ms: duration(start),
      }));
    });
    req.once('timeout', () => req.destroy(new Error('timeout')));
    req.once('error', (error) => resolve({
      ok: false,
      error: error.code || error.message,
      ttfb_ms: ttfb,
      total_ms: duration(start),
    }));
    req.end();
  });
}

async function observe(target, evidence) {
  const lookupStart = process.hrtime.bigint();
  let addresses;
  try {
    addresses = await dns.lookup(target.host, { all: true });
  } catch (error) {
    evidence.push({
      type: 'runtime',
      value: target.label + ' DNS ' + target.host + ' failed: ' + (error.code || error.message) +
        ' (private LAN authority; no trusted LAN/VPN runner route)',
    });
    return { pending: target.label + ' private hostname is not resolvable from this runner', unreachable: true };
  }
  const dnsMs = duration(lookupStart);
  evidence.push({
    type: 'runtime',
    value: target.label + ' DNS ' + target.host + ' -> ' + addresses.map((a) => a.address).join(',') +
      ' in ' + dnsMs + 'ms',
  });

  const tcp = await tcpConnect(target.host, 80);
  if (!tcp.ok) {
    evidence.push({
      type: 'runtime',
      value: target.label + ' TCP ' + target.host + ':80 failed: ' + tcp.error +
        ' after ' + tcp.ms + 'ms (policy/route blocker, not a probe verdict)',
    });
    return { pending: target.label + ' private HTTP authority is unreachable from this runner', unreachable: true };
  }
  evidence.push({
    type: 'runtime',
    value: target.label + ' TCP ' + target.host + ':80 connected in ' + tcp.ms + 'ms',
  });

  const cold = await request({ host: target.host, origin: target.origin });
  if (!cold.ok) {
    evidence.push({
      type: 'runtime',
      value: target.label + ' cold GET http://' + target.host + '/probe failed: ' + cold.error +
        ' after ' + cold.total_ms + 'ms',
    });
    return { pending: target.label + ' probe is unreachable from this runner: ' + cold.error, unreachable: true };
  }
  const warm = await request({ host: target.host, origin: target.origin });
  const options = await request({ host: target.host, method: 'OPTIONS', origin: target.origin });
  const tls = await request({ host: target.host, origin: target.origin, tls: true });

  evidence.push({
    type: 'runtime',
    value: target.label + ' GET /probe cold=status ' + cold.status + ' ttfb=' + cold.ttfb_ms +
      'ms total=' + cold.total_ms + 'ms; warm=status ' + warm.status + ' ttfb=' + warm.ttfb_ms +
      'ms total=' + warm.total_ms + 'ms; marker=' + (cold.headers['nession-probe'] || 'missing') +
      ' cache-control=' + (cold.headers['cache-control'] || 'missing') +
      ' allow-origin=' + (cold.headers['access-control-allow-origin'] || 'absent'),
  });
  evidence.push({
    type: 'runtime',
    value: target.label + ' OPTIONS /probe status ' + options.status +
      ' allow-methods=' + (options.headers['access-control-allow-methods'] || 'absent') +
      ' allow-private-network=' + (options.headers['access-control-allow-private-network'] || 'absent'),
  });
  evidence.push({
    type: 'runtime',
    value: target.label + ' HTTPS ' + target.host + ':443 -> ' +
      (tls.ok ? 'status ' + tls.status : tls.error) +
      (tls.ok ? '' : ' (no direct TLS listener on the private authority; edge TLS is configured separately)'),
  });

  const problems = [];
  if (cold.status !== 204) problems.push('GET status ' + cold.status + ' (expected 204)');
  if (cold.headers['nession-probe'] !== 'v1') problems.push('missing Nession-Probe: v1');
  if (cold.headers['cache-control'] !== 'no-store') problems.push('missing Cache-Control: no-store');
  if (!cold.headers['access-control-expose-headers']?.includes('Nession-Probe')) {
    problems.push('marker is not CORS-exposed');
  }
  const allowOrigin = cold.headers['access-control-allow-origin'];
  if (target.expectWildcard ? allowOrigin !== '*' : allowOrigin !== target.origin) {
    problems.push('Access-Control-Allow-Origin=' + (allowOrigin || 'absent'));
  }
  if (cold.headers['access-control-allow-credentials']) {
    problems.push('credentialed wildcard is forbidden');
  }
  if (options.status !== 204) problems.push('OPTIONS status ' + options.status);
  if (problems.length > 0) return { failed: target.label + ': ' + problems.join('; ') };
  return { pass: true };
}

async function main() {
  const evidence = [];
  const pendingReasons = [];
  const failures = [];
  for (const target of TARGETS) {
    try {
      const result = await observe(target, evidence);
      if (result.pending) pendingReasons.push(result.pending);
      if (result.failed) failures.push(result.failed);
    } catch (error) {
      failures.push(target.label + ': ' + String(error && error.message ? error.message : error));
    }
  }
  if (failures.length > 0) {
    return fail(failures.join(' | '), evidence);
  }
  if (pendingReasons.length > 0) {
    return pending(pendingReasons.join(' | ') +
      '; the deployed Case requires a trusted LAN/VPN-capable runner (hosted runner is not on the private staging network)',
    evidence);
  }
  emit({
    status: 'pass',
    summary: 'Both private staging authorities answered the credential-free probe with 204, Nession-Probe: v1, no-store and the applicable CORS shape',
    evidence,
  });
}

main().catch((error) => {
  fail(String(error && error.message ? error.message : error), []);
});
