'use strict';
// SC-03 (#4760) deployed Chromium proof. The page origin is the real private
// staging Server authority; the cross-origin probe targets the real private
// staging Agent authority through the deployed ingress and packaged Nginx.
// This Case is Pending while the trusted runner has no LAN/VPN route to
// `nhome.local`: its DNS/TCP preflight skips rather than mislabelling a policy
// blocker as a product failure.
const dns = require('node:dns').promises;
const net = require('node:net');
const { test, expect } = require('@playwright/test');

const PAGE_ORIGIN = 'http://staging.nession.nhome.local/';
const SERVER_PROBE = 'http://staging.nession.nhome.local/probe';
const AGENT_PROBE = 'http://staging.agent.nession.nhome.local/probe';
const HOSTS = ['staging.nession.nhome.local', 'staging.agent.nession.nhome.local'];

test.setTimeout(180_000);

function tcpConnect(host, port, timeoutMs = 5000) {
  return new Promise((resolve) => {
    const socket = net.connect({ host, port });
    const done = (result) => { socket.destroy(); resolve(result); };
    socket.setTimeout(timeoutMs, () => done({ ok: false, error: 'timeout' }));
    socket.once('connect', () => done({ ok: true }));
    socket.once('error', (error) => done({ ok: false, error: error.code || error.message }));
  });
}

async function privateRouteReachable() {
  for (const host of HOSTS) {
    try {
      await dns.lookup(host, { all: true });
    } catch (error) {
      return { ok: false, reason: host + ' does not resolve: ' + (error.code || error.message) };
    }
    const tcp = await tcpConnect(host, 80);
    if (!tcp.ok) return { ok: false, reason: host + ':80 is unreachable: ' + tcp.error };
  }
  return { ok: true };
}

async function browserFetch(page, url) {
  return page.evaluate(async (target) => {
    const start = performance.now();
    try {
      const response = await fetch(target, {
        method: 'GET', credentials: 'omit', cache: 'no-store', redirect: 'error',
      });
      return {
        ok: true,
        status: response.status,
        marker: response.headers.get('Nession-Probe'),
        expose: response.headers.get('Access-Control-Expose-Headers'),
        cacheControl: response.headers.get('Cache-Control'),
        allowOrigin: response.headers.get('Access-Control-Allow-Origin'),
        allowCredentials: response.headers.get('Access-Control-Allow-Credentials'),
        elapsed_ms: Math.round((performance.now() - start) * 10) / 10,
      };
    } catch (error) {
      return {
        ok: false,
        error: String(error && error.message ? error.message : error),
        elapsed_ms: Math.round((performance.now() - start) * 10) / 10,
      };
    }
  }, url);
}

test('SC-03: private staging Server and Agent hostnames answer the browser probe through the deployed ingress', async ({ page }, info) => {
  const reachable = await privateRouteReachable();
  test.skip(!reachable.ok, 'trusted runner has no LAN/VPN route to private staging: ' + reachable.reason);

  const sha = String(process.env.NESSION_ACCEPTANCE_TARGET_SHA || '');
  if (!/^[0-9a-f]{40}$/.test(sha)) throw new Error('exact target SHA is required');

  const requests = [];
  page.on('request', (request) => {
    if (request.url() === AGENT_PROBE) requests.push(request.method());
  });

  await page.goto(PAGE_ORIGIN, { waitUntil: 'domcontentloaded', timeout: 45000 });

  const server = await browserFetch(page, SERVER_PROBE);
  expect(server.ok, JSON.stringify(server)).toBe(true);
  expect(server.status).toBe(204);
  expect(server.marker).toBe('v1');
  expect(server.expose).toContain('Nession-Probe');
  expect(server.cacheControl).toBe('no-store');
  expect(server.allowCredentials).toBeNull();

  const agent = await browserFetch(page, AGENT_PROBE);
  expect(agent.ok, JSON.stringify(agent)).toBe(true);
  expect(agent.status).toBe(204);
  // A cross-origin browser cannot read `Access-Control-Expose-Headers` or
  // `Access-Control-Allow-Origin` themselves; the readable marker proves the
  // exposure, and a wrong/absent wildcard would reject the fetch first.
  expect(agent.marker).toBe('v1');
  expect(agent.cacheControl).toBe('no-store');
  expect(agent.allowCredentials).toBeNull();
  expect(requests).toEqual(['GET']);

  const evidence = {
    issue: 4760,
    criterion: 'SC-03',
    target_sha: sha,
    page_origin: PAGE_ORIGIN.replace(/\/$/, ''),
    server: {
      status: server.status, marker: server.marker, cache_control: server.cacheControl,
      elapsed_ms: server.elapsed_ms,
    },
    agent: {
      status: agent.status, marker_readable_cross_origin: agent.marker === 'v1',
      elapsed_ms: agent.elapsed_ms,
    },
    agent_simple_get_requests: requests,
    agent_preflight_options: requests.filter((method) => method === 'OPTIONS').length,
  };
  await info.attach('sc-03-deployed-probe-evidence.json', {
    body: Buffer.from(JSON.stringify(evidence)),
    contentType: 'application/json',
  });
  console.log('CASE_EVIDENCE ' + JSON.stringify(evidence));
});
