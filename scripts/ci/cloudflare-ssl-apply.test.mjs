#!/usr/bin/env node
// Deterministic tests for the host-scoped Cloudflare Full (strict) apply
// (#4719). No network calls and no credentials.
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  SSL_PHASE,
  buildRule,
  mergeRules,
  validatePlan,
  sanitizeRuleset,
  sameUnrelatedRules
} from './cloudflare-ssl-apply.mjs';

const host = 'staging-mcp-nession.bestnathan.top';
const plan = {
  kind: 'cloudflare-ssl-readback',
  source_sha: 'a'.repeat(40),
  gitops_revision: 'b'.repeat(40),
  hostname: host,
  permissions: { ssl_setting: 'readable' }
};

test('uses the Configuration Rules phase and an exact-host strict rule', () => {
  assert.equal(SSL_PHASE, 'http_config_settings');
  assert.deepEqual(buildRule(host), {
    action: 'set_config',
    expression: 'http.host eq "' + host + '"',
    description: 'Nession #4719 MCP Full (strict)',
    action_parameters: { ssl: 'strict' },
    enabled: true
  });
});

test('preserves unrelated rules and replaces an existing host rule', () => {
  const other = {
    action: 'set_config',
    expression: 'http.host eq "other.example.com"',
    action_parameters: { security_level: 'high' }
  };
  const stale = {
    action: 'set_config',
    expression: 'http.host eq "' + host + '"',
    action_parameters: { ssl: 'flexible' }
  };
  const merged = mergeRules([other, stale], host);
  assert.equal(merged.changed, true);
  assert.equal(merged.rules.length, 2);
  assert.deepEqual(merged.rules[0], other);
  assert.deepEqual(merged.rules[1], buildRule(host));
});

test('is idempotent when the exact host rule already exists', () => {
  const merged = mergeRules([buildRule(host)], host);
  assert.equal(merged.changed, false);
  assert.deepEqual(merged.rules, [buildRule(host)]);
});

test('validates the reviewed readback plan binding', () => {
  assert.deepEqual(validatePlan(plan, {
    sourceSha: plan.source_sha,
    gitopsRevision: plan.gitops_revision,
    hostname: host
  }), []);
  assert.match(validatePlan(plan, {
    sourceSha: 'c'.repeat(40),
    gitopsRevision: plan.gitops_revision,
    hostname: host
  }).join('; '), /source_sha/);
  assert.match(validatePlan(plan, {
    sourceSha: plan.source_sha,
    gitopsRevision: 'd'.repeat(40),
    hostname: host
  }).join('; '), /gitops_revision/);
  assert.match(validatePlan(plan, {
    sourceSha: plan.source_sha,
    gitopsRevision: plan.gitops_revision,
    hostname: 'other.example.com'
  }).join('; '), /hostname/);
  assert.match(validatePlan({ ...plan, permissions: { ssl_setting: 'denied' } }, {
    sourceSha: plan.source_sha,
    gitopsRevision: plan.gitops_revision,
    hostname: host
  }).join('; '), /SSL setting/);
});

test('sanitizes the ruleset result to reviewable fields', () => {
  const sanitized = sanitizeRuleset({
    id: 'ruleset-1',
    name: 'config',
    version: '3',
    last_updated: '2026-11-29T00:00:00Z',
    provider_extra: 'discarded',
    rules: [{ ...buildRule(host), id: 'rule-1', provider_extra: 'discarded' }]
  });
  assert.equal(sanitized.id, 'ruleset-1');
  assert.equal(sanitized.rules[0].action, 'set_config');
  assert.equal(JSON.stringify(sanitized).includes('discarded'), false);
});

test('preserves existing host rule position and identity, blocks mixed settings', () => {
  const previous = { ...buildRule(host), id: 'owned', action_parameters: {ssl: 'flexible'} };
  const other = { id: 'other', expression: 'true', action: 'set_config', action_parameters: {security_level: 'high'} };
  const merged = mergeRules([previous, other], host);
  assert.equal(merged.rules[0].id, 'owned');
  assert.equal(merged.rules[0].action_parameters.ssl, 'strict');
  assert.deepEqual(merged.rules[1], other);
  assert.equal(sameUnrelatedRules([previous, other], merged.rules, host), true);
  assert.equal(sameUnrelatedRules([previous, other], [merged.rules[0], {...other, enabled: false}], host), false);
  assert.throws(() => mergeRules([{...previous, action_parameters: {ssl: 'flexible', security_level: 'high'}}], host), /conflicting host rules/);
});
