import { expect, test } from '@playwright/test';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import https from 'node:https';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawn, type ChildProcess } from 'node:child_process';

const REPO_ROOT = path.resolve(__dirname, '..', '..', '..');
const TEST_LOGIN_TOKEN = 'isolated-e2e-oauth-test-token';
const CHATGPT_CLIENT_ID = 'https://chatgpt.example/oauth/client.json';
const CODEX_CLIENT_ID = 'https://codex.example/oauth/client.json';

function makePkce(): { verifier: string; challenge: string } {
  const verifier = crypto.randomBytes(32).toString('base64url');
  const challenge = crypto.createHash('sha256').update(verifier).digest('base64url');
  return { verifier, challenge };
}

function generateSelfSignedCert(dir: string): { key: string; cert: string } {
  const keyPath = path.join(dir, 'key.pem');
  const certPath = path.join(dir, 'cert.pem');
  execFileSync(
    'openssl',
    [
      'req',
      '-x509',
      '-newkey',
      'rsa:2048',
      '-nodes',
      '-keyout',
      keyPath,
      '-out',
      certPath,
      '-days',
      '1',
      '-subj',
      '/CN=127.0.0.1',
      '-addext',
      'subjectAltName=IP:127.0.0.1,DNS:localhost',
    ],
    { stdio: 'pipe' },
  );
  return {
    key: fs.readFileSync(keyPath, 'utf8'),
    cert: fs.readFileSync(certPath, 'utf8'),
  };
}

interface HarnessEnv {
  issuer: string;
  resource: string;
  externalRedirect: string;
  externalOrigin: string;
  lastExternalCallback: () => { url: string; referer: string | null } | null;
  resetExternalCallback: () => void;
  loopbackRedirect: string;
  loopbackOrigin: string;
  lastLoopbackCallback: () => { url: string; referer: string | null } | null;
  resetLoopbackCallback: () => void;
  close: () => Promise<void>;
}

async function startOAuthHarness(): Promise<HarnessEnv> {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-oauth-csp-e2e-'));
  const { key, cert } = generateSelfSignedCert(tmpDir);

  let backendPort = 0;
  let lastExternal: { url: string; referer: string | null } | null = null;
  let lastCallback: { url: string; referer: string | null } | null = null;

  // Cross-origin HTTPS callback server (`https://localhost:<port>`) distinct from
  // the issuer origin (`https://127.0.0.1:<tls_port>`), so Chromium enforces CSP
  // `form-action` cross-origin redirect rules without needing external DNS.
  const externalServer = https.createServer({ key, cert }, (req, res) => {
    lastExternal = {
      url: `https://${req.headers.host}${req.url ?? '/'}`,
      referer: typeof req.headers.referer === 'string' ? req.headers.referer : null,
    };
    res.writeHead(200, { 'content-type': 'text/plain; charset=utf-8' });
    res.end('external https callback received');
  });
  await new Promise<void>((resolve) => externalServer.listen(0, '127.0.0.1', resolve));
  const extAddr = externalServer.address();
  if (!extAddr || typeof extAddr === 'string') throw new Error('external server failed to bind');
  const externalOrigin = `https://localhost:${extAddr.port}`;
  const externalRedirect = `${externalOrigin}/connector_platform_oauth_redirect`;

  const callbackServer = http.createServer((req, res) => {
    lastCallback = {
      url: `http://${req.headers.host}${req.url ?? '/'}`,
      referer: typeof req.headers.referer === 'string' ? req.headers.referer : null,
    };
    res.writeHead(200, { 'content-type': 'text/plain; charset=utf-8' });
    res.end('loopback callback received');
  });
  await new Promise<void>((resolve) => callbackServer.listen(0, '127.0.0.1', resolve));
  const cbAddr = callbackServer.address();
  if (!cbAddr || typeof cbAddr === 'string') throw new Error('callback server failed to bind');
  const loopbackOrigin = `http://127.0.0.1:${cbAddr.port}`;
  const loopbackRedirect = `${loopbackOrigin}/callback`;

  const tlsProxy = https.createServer({ key, cert }, (clientReq, clientRes) => {
    const proxyReq = http.request(
      {
        hostname: '127.0.0.1',
        port: backendPort,
        method: clientReq.method,
        path: clientReq.url,
        headers: clientReq.headers,
      },
      (backendRes) => {
        clientRes.writeHead(backendRes.statusCode ?? 502, backendRes.headers);
        backendRes.pipe(clientRes);
      },
    );
    proxyReq.on('error', () => {
      clientRes.writeHead(502);
      clientRes.end('bad gateway');
    });
    clientReq.pipe(proxyReq);
  });
  await new Promise<void>((resolve) => tlsProxy.listen(0, '127.0.0.1', resolve));
  const tlsAddr = tlsProxy.address();
  if (!tlsAddr || typeof tlsAddr === 'string') throw new Error('tls proxy failed to bind');
  const issuer = `https://127.0.0.1:${tlsAddr.port}`;
  const resource = `${issuer}/mcp`;

  const harnessBin = path.join(REPO_ROOT, 'target', 'debug', 'examples', 'oauth_browser_harness');
  const cargoEnv = { ...process.env, RUSTC_WRAPPER: process.env.RUSTC_WRAPPER ?? '' };
  if (!fs.existsSync(harnessBin)) {
    execFileSync(
      'cargo',
      ['build', '-p', 'nession-mcp', '--example', 'oauth_browser_harness'],
      { cwd: REPO_ROOT, env: cargoEnv, stdio: 'pipe' },
    );
  }

  const proc: ChildProcess = spawn(
    harnessBin,
    [
      '--issuer',
      issuer,
      '--login-token',
      TEST_LOGIN_TOKEN,
      '--external-redirect',
      externalRedirect,
    ],
    { cwd: REPO_ROOT, stdio: ['ignore', 'pipe', 'pipe'] },
  );

  backendPort = await new Promise<number>((resolve, reject) => {
    let stdoutBuf = '';
    let stderrBuf = '';
    const timer = setTimeout(() => {
      reject(new Error(`oauth_browser_harness startup timeout: ${stderrBuf}`));
    }, 15_000);
    proc.stdout?.on('data', (chunk: Buffer) => {
      stdoutBuf += chunk.toString('utf8');
      const nl = stdoutBuf.indexOf('\n');
      if (nl !== -1) {
        clearTimeout(timer);
        try {
          const parsed = JSON.parse(stdoutBuf.slice(0, nl)) as { http_port: number };
          resolve(parsed.http_port);
        } catch (err) {
          reject(err);
        }
      }
    });
    proc.stderr?.on('data', (chunk: Buffer) => {
      stderrBuf += chunk.toString('utf8');
    });
    proc.on('exit', (code) => {
      clearTimeout(timer);
      reject(new Error(`oauth_browser_harness exited early (${code}): ${stderrBuf}`));
    });
  });

  return {
    issuer,
    resource,
    externalRedirect,
    externalOrigin,
    lastExternalCallback: () => lastExternal,
    resetExternalCallback: () => {
      lastExternal = null;
    },
    loopbackRedirect,
    loopbackOrigin,
    lastLoopbackCallback: () => lastCallback,
    resetLoopbackCallback: () => {
      lastCallback = null;
    },
    close: async () => {
      proc.kill('SIGTERM');
      await new Promise<void>((resolve) => tlsProxy.close(() => resolve()));
      await new Promise<void>((resolve) => externalServer.close(() => resolve()));
      await new Promise<void>((resolve) => callbackServer.close(() => resolve()));
      fs.rmSync(tmpDir, { recursive: true, force: true });
    },
  };
}

function buildAuthorizeUrl(
  env: HarnessEnv,
  clientId: string,
  redirectUri: string,
  challenge: string,
  state: string,
): string {
  const u = new URL(`${env.issuer}/oauth/authorize`);
  u.searchParams.set('client_id', clientId);
  u.searchParams.set('redirect_uri', redirectUri);
  u.searchParams.set('response_type', 'code');
  u.searchParams.set('code_challenge', challenge);
  u.searchParams.set('code_challenge_method', 'S256');
  u.searchParams.set('state', state);
  u.searchParams.set('scope', 'nession:mcp');
  u.searchParams.set('resource', env.resource);
  return u.toString();
}

async function httpsPostForm(
  url: string,
  form: Record<string, string>,
  extraHeaders: Record<string, string> = {},
): Promise<{ status: number; body: string; referrerPolicy: string | null }> {
  const payload = new URLSearchParams(form).toString();
  const parsed = new URL(url);
  return await new Promise((resolve, reject) => {
    const req = https.request(
      {
        hostname: parsed.hostname,
        port: parsed.port,
        path: parsed.pathname + parsed.search,
        method: 'POST',
        rejectUnauthorized: false,
        headers: {
          'content-type': 'application/x-www-form-urlencoded',
          'content-length': Buffer.byteLength(payload),
          ...extraHeaders,
        },
      },
      (res) => {
        let body = '';
        res.on('data', (d: Buffer) => {
          body += d.toString('utf8');
        });
        res.on('end', () => {
          resolve({
            status: res.statusCode ?? 0,
            body,
            referrerPolicy:
              typeof res.headers['referrer-policy'] === 'string'
                ? res.headers['referrer-policy']
                : null,
          });
        });
      },
    );
    req.on('error', reject);
    req.write(payload);
    req.end();
  });
}

test.describe('MCP OAuth authorize CSP form-action in real Chromium', () => {
  let harness: HarnessEnv;

  test.beforeAll(async () => {
    // Allow first-time cold compile of `oauth_browser_harness` on CI runners.
    test.setTimeout(180_000);
    harness = await startOAuthHarness();
  });

  test.afterAll(async () => {
    if (harness) await harness.close();
  });

  test('external HTTPS callback: approve, wrong-token retry, cancel, and PKCE exchange succeed without CSP block', async ({
    browser,
  }) => {
    const context = await browser.newContext({ ignoreHTTPSErrors: true });
    const page = await context.newPage();
    const cspErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error' && msg.text().includes('Content Security Policy')) {
        cspErrors.push(msg.text());
      }
    });

    const expectedCsp = `default-src 'none'; style-src 'unsafe-inline'; form-action 'self' ${harness.externalOrigin}; frame-ancestors 'none'; base-uri 'none'`;

    // 1. Wrong-token retry -> 401 keeps Referrer-Policy: same-origin & per-page CSP, then Approve -> 303 succeeds.
    harness.resetExternalCallback();
    const pkce = makePkce();
    const state = 'chromium-https-approve';
    const getResp = await page.goto(
      buildAuthorizeUrl(harness, CHATGPT_CLIENT_ID, harness.externalRedirect, pkce.challenge, state),
      { waitUntil: 'domcontentloaded' },
    );
    expect(getResp?.status()).toBe(200);
    expect(getResp?.headers()['referrer-policy']).toBe('same-origin');
    expect(getResp?.headers()['content-security-policy']).toBe(expectedCsp);

    await page.fill('input[name="token"]', 'wrong-test-token');
    const [retryResp] = await Promise.all([
      page.waitForResponse(
        (r) => r.request().method() === 'POST' && r.url().endsWith('/oauth/authorize'),
      ),
      page.click('button[name="action"][value="approve"]'),
    ]);
    expect(retryResp.status()).toBe(401);
    expect(retryResp.headers()['referrer-policy']).toBe('same-origin');
    expect(retryResp.headers()['content-security-policy']).toBe(expectedCsp);

    await page.fill('input[name="token"]', TEST_LOGIN_TOKEN);
    await Promise.all([
      page.waitForURL(`${harness.externalRedirect}*`),
      page.click('button[name="action"][value="approve"]'),
    ]);

    expect(cspErrors).toEqual([]);
    const extApprove = harness.lastExternalCallback();
    expect(extApprove).not.toBeNull();
    expect(extApprove!.referer).toBeNull();
    const approveUrl = new URL(extApprove!.url);
    const code = approveUrl.searchParams.get('code');
    expect(code).toBeTruthy();
    expect(approveUrl.searchParams.get('state')).toBe(state);
    expect(approveUrl.searchParams.get('iss')).toBe(harness.issuer);

    // Exchange authorization code with PKCE verifier.
    const tok = await httpsPostForm(`${harness.issuer}/oauth/token`, {
      grant_type: 'authorization_code',
      code: code!,
      redirect_uri: harness.externalRedirect,
      client_id: CHATGPT_CLIENT_ID,
      code_verifier: pkce.verifier,
      resource: harness.resource,
    });
    expect(tok.status).toBe(200);
    const tokJson = JSON.parse(tok.body) as { access_token?: string; token_type?: string };
    expect(tokJson.token_type).toBe('Bearer');
    expect(tokJson.access_token).toBeTruthy();

    // 2. Cancel -> 303 completes in real Chromium with error=access_denied and zero CSP errors.
    harness.resetExternalCallback();
    const pkceCancel = makePkce();
    const cancelState = 'chromium-https-cancel';
    await page.goto(
      buildAuthorizeUrl(harness, CHATGPT_CLIENT_ID, harness.externalRedirect, pkceCancel.challenge, cancelState),
      { waitUntil: 'domcontentloaded' },
    );
    await Promise.all([
      page.waitForURL(`${harness.externalRedirect}*`),
      page.click('button[name="action"][value="cancel"]'),
    ]);

    expect(cspErrors).toEqual([]);
    const extCancel = harness.lastExternalCallback();
    expect(extCancel).not.toBeNull();
    expect(extCancel!.referer).toBeNull();
    const cancelUrl = new URL(extCancel!.url);
    expect(cancelUrl.searchParams.get('error')).toBe('access_denied');
    expect(cancelUrl.searchParams.get('state')).toBe(cancelState);
    expect(cancelUrl.searchParams.get('iss')).toBe(harness.issuer);

    await context.close();
  });

  test('authorized loopback callback: approve and cancel complete in real Chromium with exact port CSP', async ({
    browser,
  }) => {
    const context = await browser.newContext({ ignoreHTTPSErrors: true });
    const page = await context.newPage();
    const cspErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error' && msg.text().includes('Content Security Policy')) {
        cspErrors.push(msg.text());
      }
    });

    const expectedCsp = `default-src 'none'; style-src 'unsafe-inline'; form-action 'self' ${harness.loopbackOrigin}; frame-ancestors 'none'; base-uri 'none'`;

    // 1. Approve -> real Chromium navigates to local loopback HTTP callback server.
    harness.resetLoopbackCallback();
    const pkce = makePkce();
    const state = 'chromium-loopback-approve';
    const getResp = await page.goto(
      buildAuthorizeUrl(harness, CODEX_CLIENT_ID, harness.loopbackRedirect, pkce.challenge, state),
      { waitUntil: 'domcontentloaded' },
    );
    expect(getResp?.status()).toBe(200);
    expect(getResp?.headers()['content-security-policy']).toBe(expectedCsp);

    await page.fill('input[name="token"]', TEST_LOGIN_TOKEN);
    await Promise.all([
      page.waitForURL(`${harness.loopbackRedirect}*`),
      page.click('button[name="action"][value="approve"]'),
    ]);

    expect(cspErrors).toEqual([]);
    const cb = harness.lastLoopbackCallback();
    expect(cb).not.toBeNull();
    expect(cb!.referer).toBeNull();
    const cbUrl = new URL(cb!.url);
    const code = cbUrl.searchParams.get('code');
    expect(code).toBeTruthy();
    expect(cbUrl.searchParams.get('state')).toBe(state);
    expect(cbUrl.searchParams.get('iss')).toBe(harness.issuer);

    const tok = await httpsPostForm(`${harness.issuer}/oauth/token`, {
      grant_type: 'authorization_code',
      code: code!,
      redirect_uri: harness.loopbackRedirect,
      client_id: CODEX_CLIENT_ID,
      code_verifier: pkce.verifier,
      resource: harness.resource,
    });
    expect(tok.status).toBe(200);

    // 2. Cancel -> real Chromium navigates to loopback server with error=access_denied.
    harness.resetLoopbackCallback();
    const pkceCancel = makePkce();
    const cancelState = 'chromium-loopback-cancel';
    await page.goto(
      buildAuthorizeUrl(harness, CODEX_CLIENT_ID, harness.loopbackRedirect, pkceCancel.challenge, cancelState),
      { waitUntil: 'domcontentloaded' },
    );
    await Promise.all([
      page.waitForURL(`${harness.loopbackRedirect}*`),
      page.click('button[name="action"][value="cancel"]'),
    ]);

    expect(cspErrors).toEqual([]);
    const cancelCb = harness.lastLoopbackCallback();
    expect(cancelCb).not.toBeNull();
    expect(cancelCb!.referer).toBeNull();
    const cancelUrl = new URL(cancelCb!.url);
    expect(cancelUrl.searchParams.get('error')).toBe('access_denied');
    expect(cancelUrl.searchParams.get('state')).toBe(cancelState);
    expect(cancelUrl.searchParams.get('iss')).toBe(harness.issuer);

    await context.close();
  });

  test('security negatives: unregistered redirect, hostile origin/CSRF, and Chromium CSP blocking evil form target', async ({
    browser,
  }) => {
    const context = await browser.newContext({ ignoreHTTPSErrors: true });
    const page = await context.newPage();

    // 1. Malicious/unregistered redirect_uri rejected with 400 + Referrer-Policy: no-referrer.
    const pkce = makePkce();
    const badRedirectResp = await page.goto(
      buildAuthorizeUrl(harness, CHATGPT_CLIENT_ID, 'https://evil.example/steal', pkce.challenge, 'bad-redir'),
      { waitUntil: 'domcontentloaded' },
    );
    expect(badRedirectResp?.status()).toBe(400);
    expect(badRedirectResp?.headers()['referrer-policy']).toBe('no-referrer');

    // 2. Hostile Origin: null, cross-origin Origin, and missing CSRF cookie all return 403.
    const nullOrigin = await httpsPostForm(
      `${harness.issuer}/oauth/authorize`,
      { transaction_id: 'tx', csrf_token: 'csrf', action: 'approve', token: TEST_LOGIN_TOKEN },
      { origin: 'null' },
    );
    expect(nullOrigin.status).toBe(403);
    expect(nullOrigin.referrerPolicy).toBe('no-referrer');

    const evilOrigin = await httpsPostForm(
      `${harness.issuer}/oauth/authorize`,
      { transaction_id: 'tx', csrf_token: 'csrf', action: 'approve', token: TEST_LOGIN_TOKEN },
      { origin: 'https://evil.example' },
    );
    expect(evilOrigin.status).toBe(403);

    const missingCsrf = await httpsPostForm(
      `${harness.issuer}/oauth/authorize`,
      { transaction_id: 'tx', csrf_token: 'csrf', action: 'approve', token: TEST_LOGIN_TOKEN },
      { origin: harness.issuer, 'sec-fetch-site': 'same-origin' },
    );
    expect(missingCsrf.status).toBe(403);

    // 3. CSP negative in real Chromium: mutating form action to an evil origin is blocked by form-action.
    let evilReached = false;
    await page.route('https://evil.example/**', async (route) => {
      evilReached = true;
      await route.fulfill({ status: 200, body: 'should never be reached' });
    });
    const cspErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error' && msg.text().includes('form-action')) {
        cspErrors.push(msg.text());
      }
    });

    await page.goto(
      buildAuthorizeUrl(harness, CHATGPT_CLIENT_ID, harness.externalRedirect, pkce.challenge, 'csp-neg'),
      { waitUntil: 'domcontentloaded' },
    );
    await page.evaluate(() => {
      const form = document.querySelector('form');
      if (form) form.setAttribute('action', 'https://evil.example/steal');
    });
    await page.fill('input[name="token"]', TEST_LOGIN_TOKEN);
    await page.click('button[name="action"][value="approve"]', { noWaitAfter: true });
    await page.waitForTimeout(1000);

    expect(evilReached).toBe(false);
    expect(cspErrors.length).toBeGreaterThan(0);

    await context.close();
  });
});
