#!/usr/bin/env node
// #5813: real packaged-Nginx ingress proof for OCI Distribution `/v2` and `/v2/`.
//
// Builds the `runtime-tools` stage of `Dockerfile.server.prebuilt`, runs the
// checked-in `deploy/nginx.conf.template` and `deploy/entrypoint-server.sh`
// (including `nginx -t`) in both plain HTTP and TLS modes, and verifies that
// `/v2`, `/v2/`, manifests (GET/HEAD), and ranged blob fetches reach the
// upstream backend with Authorization / Docker-Content-Digest / Range headers
// intact instead of falling through to the 536-byte Web SPA `index.html`.
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import https from 'node:https';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const front = require('../e2e/acceptance/shared/probe-packaged-front.cjs');

const {
  VARIANTS,
  imageTag,
  ensureVariantImage,
  startFront,
  request,
  ephemeralPort,
  command,
} = front;

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const work = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-5813-v2-ingress-'));
const token = 'nession-5813-test-token';
const manifestPath =
  '/v2/bestnathan/nession-toolchain/manifests/sha256:13da3bb4803fae0a9219a50945bbbc9bbdd68332e7ceb6643d8ffad60bb02cfe';
// Printable ASCII bytes so probe-packaged-front's UTF-8 request helper
// preserves exact byte lengths without replacement-character expansion.
const blobBody = Buffer.from(
  Array.from({ length: 1024 }, (_, idx) => 0x30 + (idx % 64)),
);
const blobDigest =
  'sha256:' + crypto.createHash('sha256').update(blobBody).digest('hex');
const blobPath = '/v2/bestnathan/nession-toolchain/blobs/' + blobDigest;

// Exact 649-byte OCI manifest payload matching #5813's descriptor claim.
const manifestPrefix = '{"schemaVersion":2,"mediaType":"application/vnd.oci.image.manifest.v1+json","config":{"mediaType":"application/vnd.oci.image.config.v1+json","digest":"sha256:d14e381000000000000000000000000000000000000000000000000000000000","size":187},"layers":[{"mediaType":"application/vnd.nession.erofs.layer.v1","digest":"' + blobDigest + '","size":2260992}],"annotations":{"pad":"';
const manifestSuffix = '"}}';
const padLen = 649 - Buffer.byteLength(manifestPrefix) - Buffer.byteLength(manifestSuffix);
assert.ok(padLen >= 0, 'manifest fixture exceeds 649 bytes');
const manifestBytes = Buffer.from(manifestPrefix + 'x'.repeat(padLen) + manifestSuffix);
assert.equal(manifestBytes.length, 649, 'manifest fixture must be exactly 649 bytes');
const manifestDigest =
  'sha256:' + crypto.createHash('sha256').update(manifestBytes).digest('hex');

function targetSha() {
  const explicit = String(process.env.NESSION_ACCEPTANCE_TARGET_SHA || '').trim();
  if (explicit) return explicit;
  const result = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: root, encoding: 'utf8' });
  assert.equal(result.status, 0, 'cannot read the target checkout HEAD');
  return String(result.stdout).trim();
}

function startMockRegistry({ tls = false, key = null, cert = null }) {
  const seen = [];
  const handler = (req, res) => {
    seen.push({
      method: req.method,
      url: req.url,
      host: req.headers.host,
      authorization: req.headers.authorization,
      accept: req.headers.accept,
      dockerContentDigest: req.headers['docker-content-digest'],
      range: req.headers.range,
    });
    if (req.url === '/v2' || req.url === '/v2/') {
      res.writeHead(200, {
        'Content-Type': 'application/json',
        'Docker-Distribution-Api-Version': 'registry/2.0',
        'Content-Length': '2',
      });
      res.end(req.method === 'HEAD' ? undefined : '{}');
      return;
    }
    if (req.url === manifestPath) {
      res.writeHead(200, {
        'Content-Type': 'application/vnd.oci.image.manifest.v1+json',
        'Content-Length': String(manifestBytes.length),
        'Docker-Content-Digest': manifestDigest,
      });
      res.end(req.method === 'HEAD' ? undefined : manifestBytes);
      return;
    }
    if (req.url === blobPath) {
      const match = /^bytes=(\d+)-$/.exec(String(req.headers.range || ''));
      if (match) {
        const start = Number(match[1]);
        const slice = blobBody.subarray(start);
        res.writeHead(206, {
          'Content-Type': 'application/octet-stream',
          'Accept-Ranges': 'bytes',
          'Content-Range': `bytes ${start}-${blobBody.length - 1}/${blobBody.length}`,
          'Content-Length': String(slice.length),
          'Docker-Content-Digest': blobDigest,
        });
        res.end(req.method === 'HEAD' ? undefined : slice);
        return;
      }
      res.writeHead(200, {
        'Content-Type': 'application/octet-stream',
        'Accept-Ranges': 'bytes',
        'Content-Length': String(blobBody.length),
        'Docker-Content-Digest': blobDigest,
      });
      res.end(req.method === 'HEAD' ? undefined : blobBody);
      return;
    }
    res.writeHead(404, { 'Content-Type': 'application/json' });
    res.end('{"errors":[{"code":"NAME_UNKNOWN"}]}');
  };
  const server = tls
    ? https.createServer({ key, cert }, handler)
    : http.createServer(handler);
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      resolve({
        port: server.address().port,
        seen,
        stop: () => new Promise((done) => server.close(() => done())),
      });
    });
  });
}

async function exercise(door, mock, label) {
  const auth = { Authorization: 'Bearer ' + token };

  for (const basePath of ['/v2', '/v2/']) {
    const res = await request({
      port: door.healthPort,
      tls: door.tls,
      requestPath: basePath,
      headers: auth,
    });
    assert.equal(res.status, 200, label + ' GET ' + basePath);
    assert.equal(res.headers['content-type'], 'application/json', label + ' content-type for ' + basePath);
    assert.equal(res.body, '{}', label + ' body for ' + basePath);
    const hit = mock.seen.at(-1);
    assert.equal(hit.url, basePath, label + ' upstream preserved ' + basePath);
    assert.equal(hit.authorization, 'Bearer ' + token, label + ' Authorization preserved on ' + basePath);
    assert.ok(hit.host, label + ' Host preserved on ' + basePath);
  }

  const manifestRes = await request({
    port: door.healthPort,
    tls: door.tls,
    requestPath: manifestPath,
    headers: {
      ...auth,
      Accept: 'application/vnd.oci.image.manifest.v1+json',
      'Docker-Content-Digest': manifestDigest,
    },
  });
  assert.equal(manifestRes.status, 200, label + ' GET manifest');
  assert.equal(
    manifestRes.headers['content-type'],
    'application/vnd.oci.image.manifest.v1+json',
    label + ' manifest Content-Type must not be text/html',
  );
  assert.equal(manifestRes.headers['content-length'], '649', label + ' manifest Content-Length');
  assert.equal(
    manifestRes.headers['docker-content-digest'],
    manifestDigest,
    label + ' manifest Docker-Content-Digest response header',
  );
  assert.equal(Buffer.byteLength(manifestRes.body), 649, label + ' manifest body length');
  const manifestHit = mock.seen.at(-1);
  assert.equal(manifestHit.authorization, 'Bearer ' + token, label + ' manifest Authorization forwarded');
  assert.equal(
    manifestHit.accept,
    'application/vnd.oci.image.manifest.v1+json',
    label + ' manifest Accept forwarded',
  );
  assert.equal(
    manifestHit.dockerContentDigest,
    manifestDigest,
    label + ' manifest Docker-Content-Digest request header forwarded',
  );

  const headRes = await request({
    port: door.healthPort,
    tls: door.tls,
    method: 'HEAD',
    requestPath: manifestPath,
    headers: auth,
  });
  assert.equal(headRes.status, 200, label + ' HEAD manifest');
  assert.equal(headRes.headers['content-length'], '649', label + ' HEAD manifest Content-Length');
  assert.equal(
    headRes.headers['docker-content-digest'],
    manifestDigest,
    label + ' HEAD manifest Docker-Content-Digest',
  );

  const rangeRes = await request({
    port: door.healthPort,
    tls: door.tls,
    requestPath: blobPath,
    headers: { ...auth, Range: 'bytes=64-' },
  });
  assert.equal(rangeRes.status, 206, label + ' ranged GET blob');
  assert.equal(
    rangeRes.headers['content-range'],
    `bytes 64-${blobBody.length - 1}/${blobBody.length}`,
    label + ' Content-Range preserved',
  );
  assert.equal(
    Buffer.byteLength(rangeRes.body),
    blobBody.length - 64,
    label + ' ranged blob length',
  );
  assert.equal(mock.seen.at(-1).range, 'bytes=64-', label + ' Range header forwarded');

  for (const spaPath of ['/', '/v2-spa-route']) {
    const spaRes = await request({
      port: door.healthPort,
      tls: door.tls,
      requestPath: spaPath,
    });
    assert.equal(spaRes.status, 200, label + ' SPA fallback for ' + spaPath);
    assert.match(String(spaRes.headers['content-type'] || ''), /text\/html/, label + ' SPA HTML for ' + spaPath);
  }
}

async function main() {
  const sha = targetSha();
  assert.match(sha, /^[0-9a-f]{40}$/, 'an exact 40-character target SHA is required');
  command('openssl', [
    'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1',
    '-keyout', path.join(work, 'key.pem'), '-out', path.join(work, 'cert.pem'),
    '-subj', '/CN=localhost',
  ], { cwd: work, timeout: 60000 });
  const key = fs.readFileSync(path.join(work, 'key.pem'));
  const cert = fs.readFileSync(path.join(work, 'cert.pem'));

  const variant = VARIANTS[0]; // Dockerfile.server.prebuilt
  const tag = imageTag(variant, sha);
  ensureVariantImage({ root, variant, tag });

  const httpMock = await startMockRegistry({ tls: false });
  const httpDoor = await startFront({
    root,
    variant,
    image: tag,
    backendPort: httpMock.port,
    workDir: path.join(work, 'http-front'),
  });
  try {
    await exercise(httpDoor, httpMock, 'http');
  } finally {
    await httpDoor.stop();
    await httpMock.stop();
  }

  const tlsMock = await startMockRegistry({ tls: true, key, cert });
  const tlsDoor = await startFront({
    root,
    variant,
    image: tag,
    backendPort: tlsMock.port,
    workDir: path.join(work, 'tls-front'),
    tls: true,
    certDir: work,
  });
  try {
    await exercise(tlsDoor, tlsMock, 'tls');
  } finally {
    await tlsDoor.stop();
    await tlsMock.stop();
  }

  console.log(
    'V2_IMAGE_INGRESS_TEST PASS sha=' +
      sha +
      ': http+tls /v2, /v2/, 649B manifest GET/HEAD, 206 Range blob, and SPA fallback verified',
  );
}

try {
  await main();
} catch (error) {
  console.error(
    'V2_IMAGE_INGRESS_TEST FAIL: ' +
      String(error && error.stack ? error.stack : error).slice(-6000),
  );
  process.exitCode = 1;
} finally {
  fs.rmSync(work, { recursive: true, force: true });
}
