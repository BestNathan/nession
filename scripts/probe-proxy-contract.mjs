#!/usr/bin/env node
// #4760: the reserved browser reachability probe must reach the Rust probe
// owner through every packaged front door. The invariant is exact-match
// routing: a `/probe` request that falls into `location /` becomes SPA HTML,
// which the browser contract correctly rejects, and an OPTIONS preflight that
// nginx answers itself is not the credential-free PNA-aware response the Rust
// owner defines. This owner is deterministic source checking; the real
// container proof lives in the #4760 Acceptance Case
// (`scripts/probe-image-ingress.test.mjs`).
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

const TEMPLATE = 'deploy/nginx.conf.template';
const ENTRYPOINT = 'deploy/entrypoint-server.sh';
const PROXY_DIRECTIVES = [
  'proxy_pass http://nession_backend;',
  'proxy_http_version 1.1;',
  'proxy_set_header Connection "";',
  'proxy_set_header Host $host;',
  'proxy_set_header Origin $http_origin;',
  'proxy_set_header Access-Control-Request-Method $http_access_control_request_method;',
  'proxy_set_header Access-Control-Request-Headers $http_access_control_request_headers;',
  'proxy_set_header Access-Control-Request-Private-Network $http_access_control_request_private_network;',
  'proxy_redirect off;',
];
const FORBIDDEN_IN_PROBE = ['return ', 'try_files', 'add_header', 'root ', 'index '];

function source(relative) {
  return fs.readFileSync(path.join(root, relative), 'utf8');
}

function probeBlocks(text) {
  return [...text.matchAll(/^[ \t]*location = \/probe \{\n([\s\S]*?)\n[ \t]*\}/gm)]
    .map((match) => match[1]);
}

/** Validate the shared template (plain HTTP front door for both roles). */
export function validateTemplate(text, label = TEMPLATE) {
  const blocks = probeBlocks(text);
  assert.equal(blocks.length, 1, label + ': expected exactly one exact-match `location = /probe` block');
  const [block] = blocks;
  for (const directive of PROXY_DIRECTIVES) {
    assert.ok(block.includes(directive), label + ': /probe is missing `' + directive + '`');
  }
  for (const forbidden of FORBIDDEN_IN_PROBE) {
    assert.equal(block.includes(forbidden), false,
      label + ': /probe must not synthesize or fall through (`' + forbidden.trim() + '`)');
  }
  assert.ok(text.indexOf('location = /probe') < text.indexOf('location / {'),
    label + ': /probe must be declared ahead of the SPA fallback');
  // The probe is additive: every existing route keeps its owner.
  for (const route of ['location /health', 'location /ws', 'location /api', 'location = /mcp']) {
    assert.ok(text.includes(route), label + ': existing route `' + route + '` disappeared');
  }
  assert.ok(text.includes('try_files $uri $uri/ /index.html'),
    label + ': the Web SPA fallback must remain for non-reserved paths');
}

/** Validate the generated HTTPS server block in the Server entrypoint. */
export function validateTlsFront(text, label = ENTRYPOINT) {
  const start = text.indexOf('cat >> /etc/nginx/conf.d/default.conf <<NGINX');
  const end = text.indexOf('\nNGINX', start);
  assert.ok(start >= 0 && end > start, label + ': cannot find the generated HTTPS server block');
  const tls = text.slice(start, end);
  const blocks = probeBlocks(tls);
  assert.equal(blocks.length, 1, label + ': HTTPS front must declare exactly one `location = /probe`');
  const [block] = blocks;
  assert.ok(block.includes('proxy_pass https://${SERVER_BACKEND};'),
    label + ': HTTPS /probe must forward to the TLS Server backend');
  for (const header of [
    'proxy_set_header Origin \\$http_origin;',
    'proxy_set_header Access-Control-Request-Method \\$http_access_control_request_method;',
    'proxy_set_header Access-Control-Request-Headers \\$http_access_control_request_headers;',
    'proxy_set_header Access-Control-Request-Private-Network \\$http_access_control_request_private_network;',
    'proxy_redirect off;',
  ]) {
    assert.ok(block.includes(header), label + ': HTTPS /probe is missing `' + header + '`');
  }
  assert.equal(block.includes('return '), false,
    label + ': HTTPS /probe must not synthesize a response');
  assert.ok(tls.indexOf('location = /probe') < tls.indexOf('try_files'),
    label + ': HTTPS /probe must stay ahead of the SPA fallback');
}

/** Replace only the probe block body, never another route's identical line. */
function mutateProbeBlock(text, mutate, label) {
  const match = /^([ \t]*location = \/probe \{\n)([\s\S]*?)(\n[ \t]*\})/m.exec(text);
  assert.ok(match, label + ': self-test fixture has no probe block');
  return text.slice(0, match.index) + match[1] + mutate(match[2]) + match[3] +
    text.slice(match.index + match[0].length);
}

function variant(label, text) {
  const old = text
    .replace(/\n    # Browser reachability probe[\s\S]*?\n    \}\n/, '\n')
    .replace(/\n    # Browser reachability probe \(#4760\)[\s\S]*?\n    \}\n/, '\n');
  assert.equal(old.includes('location = /probe'), false, label + ': old fixture still contains /probe');
  assert.throws(() => validateTemplate(old, label + ' old'), /exactly one exact-match/);
  const fake = mutateProbeBlock(text, (block) =>
    block.replace('proxy_pass http://nession_backend;', 'return 204;'), label + ' fake');
  assert.throws(() => validateTemplate(fake, label + ' fake'), /missing `proxy_pass http:\/\/nession_backend;`/);
  const noOrigin = mutateProbeBlock(text, (block) =>
    block.replace('        proxy_set_header Origin $http_origin;\n', ''), label + ' no-origin');
  assert.throws(() => validateTemplate(noOrigin, label + ' no-origin'), /Origin \$http_origin/);
  const fallback = [
    '    location / {',
    '        root /usr/share/nginx/html;',
    '        index index.html;',
    '        try_files $uri $uri/ /index.html;',
    '    }',
  ].join('\n');
  const afterFallback = text
    .replace(/\n    # Browser reachability probe[\s\S]*?\n    \}\n/, '\n')
    .replace(fallback, fallback + '\n\n' + [
      '    location = /probe {',
      ...PROXY_DIRECTIVES.map((directive) => '        ' + directive),
      '    }',
    ].join('\n'));
  assert.throws(() => validateTemplate(afterFallback, label + ' after-fallback'),
    /ahead of the SPA fallback/);
}

function selfTest() {
  const template = source(TEMPLATE);
  const entrypoint = source(ENTRYPOINT);
  variant('template', template);
  const tlsWithoutProbe = entrypoint.replace(/\n    # Browser reachability probe \(#4760\)[\s\S]*?\n    \}\n/, '\n');
  assert.throws(() => validateTlsFront(tlsWithoutProbe, 'tls old'),
    /exactly one `location = \/probe`/);
  const tlsFake = mutateProbeBlock(entrypoint, (block) =>
    block.replace('proxy_pass https://${SERVER_BACKEND};', 'return 204;'), 'tls fake');
  assert.throws(() => validateTlsFront(tlsFake, 'tls fake'), /forward to the TLS Server backend/);
  console.log('PROBE_PROXY_CONTRACT_SELFTEST PASS: old/missing, synthesized, origin-stripped and fallback-ordered fixtures rejected');
}

try {
  selfTest();
  validateTemplate(source(TEMPLATE));
  validateTlsFront(source(ENTRYPOINT));
  for (const role of ['server', 'agent']) {
    for (const suffix of ['', '.prebuilt']) {
      const dockerfile = 'Dockerfile.' + role + suffix;
      const docker = source(dockerfile);
      assert.ok(docker.includes('COPY deploy/nginx.conf.template /etc/nginx/templates/default.conf.template'),
        dockerfile + ': must package the shared nginx template');
      assert.ok(docker.includes('COPY deploy/entrypoint-' + role + '.sh /entrypoint.sh'),
        dockerfile + ': must package the ' + role + ' entrypoint');
    }
  }
  console.log('PROBE_PROXY_CONTRACT PASS: shared template and HTTPS front door forward exact /probe with Origin/preflight headers; four packaged variants share them; SPA fallback preserved');
} catch (error) {
  console.error(String(error && error.message ? error.message : error));
  process.exitCode = 1;
}
