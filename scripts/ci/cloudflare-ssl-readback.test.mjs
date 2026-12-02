#!/usr/bin/env node
// Deterministic tests for the read-only Cloudflare SSL/ruleset readback
// (#4719). No network calls and no credentials: the selector, endpoint
// classification and ruleset sanitizer are pure.
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  RULESET_PHASES,
  selectPublicSite,
  summarizeEndpoint,
  sanitizeRuleset,
  cfErrorStatus,
  readCf
} from './cloudflare-ssl-readback.mjs';

test('uses valid Cloudflare Ruleset Engine phase names', () => {
  assert.deepEqual(RULESET_PHASES, {
    config: 'http_config_settings',
    origin: 'http_request_origin'
  });
});

function site(overrides = {}) {
  return {
    id: 'staging-mcp',
    environment: 'staging',
    visibility: 'public',
    enabled: true,
    fqdn: 'staging-mcp-nession.bestnathan.top',
    ...overrides
  };
}

test('selects the single enabled public site for an environment', () => {
  const registry = {
    sites: [
      site(),
      site({ id: 'production-mcp', environment: 'production', enabled: false }),
      site({ id: 'staging-server', visibility: 'private' })
    ]
  };
  assert.deepEqual(selectPublicSite(registry, 'staging', 'all'), {
    id: 'staging-mcp',
    environment: 'staging',
    zone: 'bestnathan.top',
    hostname: 'staging-mcp-nession.bestnathan.top',
    enabled: true
  });
  assert.equal(selectPublicSite(registry, 'production', 'all'), null);
});

test('rejects a changed site and a selection outside the environment', () => {
  const registry = {
    sites: [site(), site({ id: 'production-mcp', environment: 'production' })]
  };
  assert.throws(() => selectPublicSite(registry, 'staging', 'production-mcp'), /not in the requested environment/);
  assert.throws(() => selectPublicSite(registry, 'staging', 'staging-server'), /not an enabled public site/);
});

test('rejects more than one enabled public site in one environment', () => {
  const registry = {
    sites: [site(), site({ id: 'staging-mcp-2' })]
  };
  assert.throws(() => selectPublicSite(registry, 'staging', 'all'), /more than one/);
});

test('classifies readable, denied and error endpoints without failing', () => {
  const readable = summarizeEndpoint(200, { success: true, result: { value: 'flexible' }, errors: [] });
  assert.equal(readable.permission, 'readable');
  assert.equal(readable.success, true);
  const denied = summarizeEndpoint(403, { success: false, errors: [{ code: 9109, message: 'Unauthorized' }] });
  assert.equal(denied.permission, 'denied');
  assert.deepEqual(denied.errors, [{ code: 9109, message: 'Unauthorized' }]);
  const failed = summarizeEndpoint(500, { success: false, errors: [] });
  assert.equal(failed.permission, 'error');
});

test('sanitizes a ruleset down to reviewable rule fields', () => {
  const sanitized = sanitizeRuleset({
    id: 'ruleset-1',
    name: 'ssl',
    version: '7',
    last_updated: '2026-11-29T00:00:00Z',
    provider_large_field: { nested: 'discarded' },
    rules: [
      {
        id: 'rule-1',
        action: 'set_config',
        expression: 'http.host eq "staging-mcp-nession.bestnathan.top"',
        description: 'Full strict',
        action_parameters: { ssl: 'strict' },
        enabled: true,
        ref: 'ref-1',
        provider_extra: 'discarded'
      }
    ]
  });
  assert.equal(sanitized.id, 'ruleset-1');
  assert.equal(sanitized.version, '7');
  assert.deepEqual(sanitized.rules, [
    {
      id: 'rule-1',
      action: 'set_config',
      expression: 'http.host eq "staging-mcp-nession.bestnathan.top"',
      description: 'Full strict',
      action_parameters: { ssl: 'strict' },
      enabled: true,
      ref: 'ref-1'
    }
  ]);
  assert.equal(JSON.stringify(sanitized).includes('discarded'), false);
});

test('only exact pinned cf API error status and request path are trusted', async () => {
  const path = '/zones/' + 'a'.repeat(32) + '/rulesets/phases/http_config_settings/entrypoint';
  assert.equal(cfErrorStatus('| 404 Not Found · HTTP ' + path + ' |', path), 404);
  assert.equal(cfErrorStatus('| 403 Forbidden · HTTP ' + path + ' |', path), 403);
  assert.equal(cfErrorStatus('some error mentions 404', path), 0);
  assert.equal(cfErrorStatus('404 Not Found · HTTP /unrelated', path), 0);
  const args = ['rulesets', 'entrypoint', 'get', 'http_config_settings', '--zone', 'a'.repeat(32)];
  const missing = await readCf(args, 'fixture-token', path, async (actual, token) => {
    assert.deepEqual(actual, args);
    assert.equal(token, 'fixture-token');
    throw Object.assign(new Error('secret must not escape'), {stderr: '| 404 Not Found · HTTP ' + path + ' |'});
  });
  assert.equal(missing.status, 404);
  assert.deepEqual(missing.errors, []);
});
