#!/usr/bin/env node
// #5813 / #5825 / #5845: packaged Nginx must forward exact `/v2` and prefix
// `/v2/` OCI Distribution routes verbatim to the Rust registry router ahead of
// the Web SPA fallback, with buffering/caching disabled, Authorization and
// Docker-Content-Digest preserved, and `client_max_body_size 0;` configured.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

const TEMPLATE = 'deploy/nginx.conf.template';
const ENTRYPOINT = 'deploy/entrypoint-server.sh';
const HTTP_DIRECTIVES = [
  'proxy_pass http://nession_backend;',
  'proxy_http_version 1.1;',
  'proxy_set_header Connection "";',
  'proxy_set_header Host $host;',
  'proxy_set_header Authorization $http_authorization;',
  'proxy_set_header Docker-Content-Digest $http_docker_content_digest;',
  'proxy_buffering off;',
  'proxy_request_buffering off;',
  'proxy_cache off;',
  'proxy_redirect off;',
  'client_max_body_size 0;',
  'proxy_read_timeout 1800s;',
  'proxy_send_timeout 1800s;',
];
const TLS_DIRECTIVES = [
  'proxy_pass https://${SERVER_BACKEND};',
  'proxy_http_version 1.1;',
  'proxy_set_header Connection "";',
  'proxy_set_header Host \\$host;',
  'proxy_set_header Authorization \\$http_authorization;',
  'proxy_set_header Docker-Content-Digest \\$http_docker_content_digest;',
  'proxy_buffering off;',
  'proxy_request_buffering off;',
  'proxy_cache off;',
  'proxy_redirect off;',
  'client_max_body_size 0;',
  'proxy_read_timeout 1800s;',
  'proxy_send_timeout 1800s;',
];
const FORBIDDEN_IN_V2 = ['return ', 'try_files', 'root ', 'index '];

function source(relative) {
  return fs.readFileSync(path.join(root, relative), 'utf8');
}

function locationBlocks(text, headerRegex) {
  return [...text.matchAll(headerRegex)].map((match) => match[1]);
}

function checkBlock(block, directives, label) {
  for (const directive of directives) {
    assert.ok(block.includes(directive), label + ' is missing `' + directive + '`');
  }
  for (const forbidden of FORBIDDEN_IN_V2) {
    assert.equal(
      block.includes(forbidden),
      false,
      label + ' must not fall through or synthesize (`' + forbidden.trim() + '`)',
    );
  }
}

export function validateTemplate(text, label = TEMPLATE) {
  const exact = locationBlocks(text, /^[ \t]*location = \/v2 \{\n([\s\S]*?)\n[ \t]*\}/gm);
  const prefix = locationBlocks(text, /^[ \t]*location \^~ \/v2\/ \{\n([\s\S]*?)\n[ \t]*\}/gm);
  assert.equal(exact.length, 1, label + ': expected exactly one `location = /v2` block');
  assert.equal(prefix.length, 1, label + ': expected exactly one `location ^~ /v2/` block');
  checkBlock(exact[0], HTTP_DIRECTIVES, label + ' `location = /v2`');
  checkBlock(prefix[0], HTTP_DIRECTIVES, label + ' `location ^~ /v2/`');
  const fallbackIdx = text.indexOf('location / {');
  assert.ok(fallbackIdx >= 0, label + ': missing `location / {` SPA fallback');
  assert.ok(
    text.indexOf('location = /v2') < fallbackIdx,
    label + ': `location = /v2` must be declared ahead of the SPA fallback',
  );
  assert.ok(
    text.indexOf('location ^~ /v2/') < fallbackIdx,
    label + ': `location ^~ /v2/` must be declared ahead of the SPA fallback',
  );
  assert.ok(
    text.includes('try_files $uri $uri/ /index.html'),
    label + ': the Web SPA fallback must remain for non-reserved paths',
  );
}

export function validateTlsFront(text, label = ENTRYPOINT) {
  const start = text.indexOf('cat >> /etc/nginx/conf.d/default.conf <<NGINX');
  const end = text.indexOf('\nNGINX', start);
  assert.ok(start >= 0 && end > start, label + ': cannot find the generated HTTPS server block');
  const tls = text.slice(start, end);
  const exact = locationBlocks(tls, /^[ \t]*location = \/v2 \{\n([\s\S]*?)\n[ \t]*\}/gm);
  const prefix = locationBlocks(tls, /^[ \t]*location \^~ \/v2\/ \{\n([\s\S]*?)\n[ \t]*\}/gm);
  assert.equal(exact.length, 1, label + ': HTTPS front must declare exactly one `location = /v2`');
  assert.equal(prefix.length, 1, label + ': HTTPS front must declare exactly one `location ^~ /v2/`');
  checkBlock(exact[0], TLS_DIRECTIVES, label + ' HTTPS `location = /v2`');
  checkBlock(prefix[0], TLS_DIRECTIVES, label + ' HTTPS `location ^~ /v2/`');
  const fallbackIdx = tls.indexOf('try_files');
  assert.ok(
    tls.indexOf('location = /v2') < fallbackIdx,
    label + ': HTTPS `location = /v2` must stay ahead of the SPA fallback',
  );
  assert.ok(
    tls.indexOf('location ^~ /v2/') < fallbackIdx,
    label + ': HTTPS `location ^~ /v2/` must stay ahead of the SPA fallback',
  );
}

function selfTest() {
  const template = source(TEMPLATE);
  const entrypoint = source(ENTRYPOINT);

  // 1. Missing `location = /v2`.
  assert.throws(
    () => validateTemplate(template.replace('location = /v2 {', 'location = /removed-v2 {'), 'missing-exact'),
    /exactly one `location = \/v2`/,
  );
  // 2. Missing `location ^~ /v2/`.
  assert.throws(
    () => validateTemplate(template.replace('location ^~ /v2/ {', 'location ^~ /removed-v2/ {'), 'missing-prefix'),
    /exactly one `location \^~ \/v2\/`/,
  );
  // 3. SPA fallback regression inside `/v2/`.
  const v2PrefixMatch = /^[ \t]*location \^~ \/v2\/ \{[\s\S]*?\n[ \t]*\}/m.exec(template);
  assert.ok(v2PrefixMatch, 'fixture has location ^~ /v2/');
  assert.throws(
    () =>
      validateTemplate(
        template.replace(
          v2PrefixMatch[0],
          v2PrefixMatch[0].replace(
            '        proxy_send_timeout 1800s;',
            '        try_files $uri /index.html;\n        proxy_send_timeout 1800s;',
          ),
        ),
        'spa-in-v2',
      ),
    /must not fall through or synthesize/,
  );
  // 4. `/v2/` placed after `location / {`.
  const fallbackBlock = [
    '    location / {',
    '        root /usr/share/nginx/html;',
    '        index index.html;',
    '        try_files $uri $uri/ /index.html;',
    '    }',
  ].join('\n');
  const reordered = template
    .replace(v2PrefixMatch[0], '')
    .replace(fallbackBlock, fallbackBlock + '\n\n' + v2PrefixMatch[0]);
  assert.throws(() => validateTemplate(reordered, 'after-fallback'), /ahead of the SPA fallback/);
  // 5. Missing `client_max_body_size 0;` on HTTP template.
  assert.throws(
    () =>
      validateTemplate(
        template.replace(
          v2PrefixMatch[0],
          v2PrefixMatch[0].replace('        client_max_body_size 0;\n', ''),
        ),
        'http-missing-body-size',
      ),
    /client_max_body_size 0;/,
  );
  // 6. Missing `Authorization` forwarding inside `/v2/`.
  assert.throws(
    () =>
      validateTemplate(
        template.replace(
          v2PrefixMatch[0],
          v2PrefixMatch[0].replace('        proxy_set_header Authorization $http_authorization;\n', ''),
        ),
        'missing-auth',
      ),
    /Authorization \$http_authorization/,
  );
  // 7. Missing `proxy_buffering off;` inside `/v2/`.
  assert.throws(
    () =>
      validateTemplate(
        template.replace(
          v2PrefixMatch[0],
          v2PrefixMatch[0].replace('        proxy_buffering off;\n', ''),
        ),
        'missing-buffering',
      ),
    /proxy_buffering off;/,
  );
  // 8. Missing `client_max_body_size 0;` on TLS entrypoint.
  const tlsV2Match = /^[ \t]*location \^~ \/v2\/ \{[\s\S]*?\n[ \t]*\}/m.exec(entrypoint);
  assert.ok(tlsV2Match, 'TLS fixture has location ^~ /v2/');
  assert.throws(
    () =>
      validateTlsFront(
        entrypoint.replace(
          tlsV2Match[0],
          tlsV2Match[0].replace('        client_max_body_size 0;\n', ''),
        ),
        'tls-missing-body-size',
      ),
    /client_max_body_size 0;/,
  );
  // 9. Missing `/v2/` in TLS entrypoint.
  assert.throws(
    () => validateTlsFront(entrypoint.replace('location ^~ /v2/ {', 'location ^~ /old/ {'), 'tls-missing-prefix'),
    /exactly one `location \^~ \/v2\/`/,
  );
  console.log('OCI_V2_PROXY_CONTRACT_SELFTEST PASS: missing /v2, missing /v2/, SPA fallback, ordering, body-size, auth and buffering regressions rejected');
}

try {
  selfTest();
  validateTemplate(source(TEMPLATE));
  validateTlsFront(source(ENTRYPOINT));
  for (const role of ['server', 'agent']) {
    for (const suffix of ['', '.prebuilt']) {
      const dockerfile = 'Dockerfile.' + role + suffix;
      const docker = source(dockerfile);
      assert.ok(
        docker.includes('COPY deploy/nginx.conf.template /etc/nginx/templates/default.conf.template'),
        dockerfile + ': must package the shared nginx template',
      );
      assert.ok(
        docker.includes('COPY deploy/entrypoint-' + role + '.sh /entrypoint.sh'),
        dockerfile + ': must package the ' + role + ' entrypoint',
      );
    }
  }
  console.log('OCI_V2_PROXY_CONTRACT PASS: shared template and HTTPS front door proxy /v2 and /v2/ with client_max_body_size 0, auth/digest headers and buffering off; four packaged variants share them');
} catch (error) {
  console.error(String(error && error.message ? error.message : error));
  process.exitCode = 1;
}
