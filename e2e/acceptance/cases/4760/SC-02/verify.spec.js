'use strict';
// SC-02 (#4760): a real Chromium page on the Web origin performs a
// credential-free cross-origin GET through the packaged Nginx front door and
// reads the exact 204 + Nession-Probe marker. It records that the simple GET
// causes no CORS preflight, proves the negative responses (missing
// marker/exposure, redirect, HTML, denied Server Origin) are not success, and
// keeps an already-healthy WebSocket open across an ambiguous probe failure.
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { test, expect } = require('@playwright/test');
const {
  VARIANTS, imageTag, ensureVariantImage, startFront,
} = require('../../../shared/probe-packaged-front.cjs');

// The Playwright worker runs with cwd=e2e; Docker builds and the shared
// template mount need the repository root.
const REPO_ROOT = path.resolve(__dirname, '../../../../..');

test.setTimeout(540_000);

function verifiedRuntime(criterion) {
  if (process.env.NESSION_ACCEPTANCE_CRITERION !== criterion) {
    throw new Error('unexpected Acceptance criterion');
  }
  const sha = String(process.env.NESSION_ACCEPTANCE_TARGET_SHA || '');
  if (!/^[0-9a-f]{40}$/.test(sha)) throw new Error('exact target SHA is required');
  const runtime = JSON.parse(fs.readFileSync(process.env.NESSION_ACCEPTANCE_RUNTIME_FILE, 'utf8'));
  if (runtime.target_sha !== sha || runtime.profile !== 'full-stack-local' ||
      !Number.isInteger(runtime.server_port) || !Number.isInteger(runtime.agent_port) ||
      !Number.isInteger(runtime.web_port)) {
    throw new Error('a real full-stack runtime matching the target SHA is required');
  }
  return { runtime, sha };
}

function localServer(handler) {
  return new Promise((resolve, reject) => {
    const server = http.createServer(handler);
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => resolve({
      port: server.address().port,
      origin: 'http://127.0.0.1:' + server.address().port,
      close: () => new Promise((done) => server.close(() => done())),
    }));
  });
}

async function browserFetch(page, url) {
  return page.evaluate(async (target) => {
    try {
      const response = await fetch(target, {
        method: 'GET', credentials: 'omit', cache: 'no-store', redirect: 'error',
      });
      return {
        ok: true,
        status: response.status,
        type: response.type,
        marker: response.headers.get('Nession-Probe'),
        cacheControl: response.headers.get('Cache-Control'),
        contentType: response.headers.get('Content-Type'),
      };
    } catch (error) {
      return { ok: false, error: String(error && error.message ? error.message : error) };
    }
  }, url);
}

test('SC-02: Chromium cross-origin Fetch through the packaged proxy reads 204 + marker; negatives and ambiguous failure preserve the healthy WS', async ({ page }, info) => {
  const { runtime, sha } = verifiedRuntime('SC-02');

  await page.addInitScript(() => {
    const Original = window.WebSocket;
    window.__nession4760Sockets = [];
    window.WebSocket = new Proxy(Original, {
      construct(Target, args) {
        const socket = Reflect.construct(Target, args);
        window.__nession4760Sockets.push(socket);
        return socket;
      },
    });
  });

  const serverVariant = VARIANTS.find((v) => v.role === 'server' && v.suffix === 'server-prebuilt');
  const agentVariant = VARIANTS.find((v) => v.role === 'agent' && v.suffix === 'agent-prebuilt');
  const serverImage = ensureVariantImage({ root: REPO_ROOT, variant: serverVariant, tag: imageTag(serverVariant, sha) });
  const agentImage = ensureVariantImage({ root: REPO_ROOT, variant: agentVariant, tag: imageTag(agentVariant, sha) });

  const workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-4760-browser-'));
  const serverFront = await startFront({
    root: REPO_ROOT, variant: serverVariant, image: serverImage,
    backendPort: runtime.server_port, workDir: path.join(workDir, 'server'),
  });
  const agentFront = await startFront({
    root: REPO_ROOT, variant: agentVariant, image: agentImage,
    backendPort: runtime.agent_port, workDir: path.join(workDir, 'agent'),
  });

  // Negative fixtures are real HTTP origins: one generic 204 without the
  // marker/exposure, one redirect, one HTML page. They are test fixtures for
  // the browser-side contract, never product proxies.
  const fixture = await localServer((req, res) => {
    res.setHeader('Access-Control-Allow-Origin', '*');
    if (req.url === '/redirect') {
      res.statusCode = 302;
      res.setHeader('Location', '/probe');
      res.end();
      return;
    }
    if (req.url === '/html') {
      res.statusCode = 200;
      res.setHeader('Content-Type', 'text/html');
      res.end('<!doctype html><title>not a probe</title>');
      return;
    }
    res.statusCode = 204;
    res.end();
  });
  // A second, unapproved browser Origin. The Server allowlist must refuse it
  // while the Agent's credential-free wildcard still answers.
  const stranger = await localServer((req, res) => {
    res.setHeader('Content-Type', 'text/html');
    res.end('<!doctype html><title>stranger</title>');
  });

  const probeRequests = [];
  page.on('request', (request) => {
    if (request.url() === 'http://127.0.0.1:' + serverFront.httpPort + '/probe') {
      const headers = request.headers();
      probeRequests.push({
        method: request.method(),
        cookie: headers.cookie,
        authorization: headers.authorization,
      });
    }
  });

  try {
    const wsUrl = 'ws://127.0.0.1:' + runtime.server_port + '/ws';
    await page.goto('/?token=e2e-test-token&server_url=' + encodeURIComponent(wsUrl));
    await expect(page.getByTestId('shell')).toBeVisible({ timeout: 25000 });
    await expect.poll(() => page.evaluate(() =>
      window.__nession4760Sockets.some((socket) => socket.readyState === WebSocket.OPEN),
    ), { timeout: 25000 }).toBe(true);

    // Cross-origin simple GET through the packaged Server front.
    const serverProbeUrl = 'http://127.0.0.1:' + serverFront.httpPort + '/probe';
    const server = await browserFetch(page, serverProbeUrl);
    expect(server.ok, JSON.stringify(server)).toBe(true);
    expect(server.status).toBe(204);
    // Cross-origin JavaScript can read `Nession-Probe` only because the Rust
    // owner exposes it. `Access-Control-Expose-Headers`/`Allow-Origin` are not
    // CORS-safelisted response headers, so they are never readable here; the
    // marker is the observable exposure proof, and a wrong/absent allow-origin
    // would reject the fetch before any header is visible.
    expect(server.marker).toBe('v1');
    expect(server.cacheControl).toBe('no-store');
    expect(probeRequests).toEqual([{ method: 'GET', cookie: undefined, authorization: undefined }]);
    const simpleGet = probeRequests.slice();

    // Cross-origin Agent front: credential-free wildcard, same marker.
    const agentProbeUrl = 'http://127.0.0.1:' + agentFront.httpPort + '/probe';
    const agent = await browserFetch(page, agentProbeUrl);
    expect(agent.ok, JSON.stringify(agent)).toBe(true);
    expect(agent.status).toBe(204);
    expect(agent.marker).toBe('v1');
    expect(agent.cacheControl).toBe('no-store');

    // Negative: a real 204 without the marker/exposure is not success.
    const generic = await browserFetch(page, fixture.origin + '/generic-204');
    expect(generic.ok, JSON.stringify(generic)).toBe(true);
    expect(generic.status).toBe(204);
    expect(generic.marker).toBeNull();
    // Negative: redirect is rejected by the probe's redirect:'error'.
    const redirect = await browserFetch(page, fixture.origin + '/redirect');
    expect(redirect.ok).toBe(false);
    // Negative: HTML is not a probe.
    const html = await browserFetch(page, fixture.origin + '/html');
    expect(html.ok, JSON.stringify(html)).toBe(true);
    expect(html.contentType).toContain('text/html');
    expect(html.marker).toBeNull();

    // Negative: a denied Server Origin is refused (403 without CORS), while
    // the same origin reaches the Agent wildcard. This separates policy from
    // physical reachability.
    await page.goto(stranger.origin + '/');
    const denied = await browserFetch(page, serverProbeUrl);
    expect(denied.ok).toBe(false);
    const wildcard = await browserFetch(page, agentProbeUrl);
    expect(wildcard.ok, JSON.stringify(wildcard)).toBe(true);
    expect(wildcard.status).toBe(204);
    expect(wildcard.marker).toBe('v1');

    // Ambiguous failure: a closed loopback port rejects without evidence of a
    // policy verdict. The healthy WebSocket must stay open/eligible.
    await page.goto('/?token=e2e-test-token&server_url=' + encodeURIComponent(wsUrl));
    await expect(page.getByTestId('shell')).toBeVisible({ timeout: 25000 });
    await expect.poll(() => page.evaluate(() =>
      window.__nession4760Sockets.some((socket) => socket.readyState === WebSocket.OPEN),
    ), { timeout: 25000 }).toBe(true);
    const closed = await browserFetch(page, 'http://127.0.0.1:9/probe');
    expect(closed.ok).toBe(false);
    expect(await page.evaluate(() =>
      window.__nession4760Sockets.some((socket) => socket.readyState === WebSocket.OPEN),
    )).toBe(true);

    const evidence = {
      issue: 4760, criterion: 'SC-02', target_sha: sha,
      page_origin: 'http://localhost:' + runtime.web_port,
      server_probe_origin: serverProbeUrl,
      server: { status: server.status, marker_readable_cross_origin: server.marker === 'v1', cache_control: server.cacheControl },
      agent: { status: agent.status, marker: agent.marker },
      simple_get_requests: simpleGet,
      preflight_options: simpleGet.filter((request) => request.method === 'OPTIONS').length,
      negative_generic_204_marker: generic.marker,
      negative_redirect_rejected: redirect.ok === false,
      negative_html_marker: html.marker,
      denied_server_origin_rejected: denied.ok === false,
      agent_wildcard_from_denied_origin: wildcard.status,
      ambiguous_failure_kept_ws_open: true,
    };
    await info.attach('sc-02-probe-evidence.json', {
      body: Buffer.from(JSON.stringify(evidence)),
      contentType: 'application/json',
    });
    console.log('CASE_EVIDENCE ' + JSON.stringify(evidence));
  } finally {
    await serverFront.stop();
    await agentFront.stop();
    await fixture.close();
    await stranger.close();
    fs.rmSync(workDir, { recursive: true, force: true });
  }
});
