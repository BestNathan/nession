#!/usr/bin/env node
// Host-scoped Cloudflare Full (strict) Configuration Rule for #4719.
//
// Runs only from the protected `ssl-apply` workflow action, after a reviewed
// read-only readback plan. It creates/updates the `http_config_settings`
// (Configuration Rules) entrypoint with one rule scoped to the reviewed host:
//
//   http.host eq "<hostname>" -> set_config { ssl: "strict" }
//
// Other rules and other hosts are preserved. The worker never changes the
// zone-wide SSL setting, DNS, Page Rules or any other phase and never prints
// the token.
import fs from 'node:fs';
import { pathToFileURL } from 'node:url';

const API = 'https://api.cloudflare.com/client/v4';
export const SSL_PHASE = 'http_config_settings';
export const PLAN_KIND = 'cloudflare-ssl-readback';
export const RULE_DESCRIPTION = 'Nession #4719 staging MCP Full (strict)';

export function buildRule(hostname) {
  return {
    action: 'set_config',
    expression: 'http.host eq "' + hostname + '"',
    description: RULE_DESCRIPTION,
    action_parameters: { ssl: 'strict' },
    enabled: true
  };
}

// Preserve every unrelated rule; replace any rule already targeting this exact
// host. Returns changed=false when the exact rule is already present.
export function mergeRules(existingRules, hostname) {
  const existing = Array.isArray(existingRules) ? existingRules : [];
  const rule = buildRule(hostname);
  const sameExpression = existing.filter(entry => entry?.expression === rule.expression);
  if (sameExpression.length === 1) {
    const current = sameExpression[0];
    const same =
      current.action === rule.action &&
      current.description === rule.description &&
      current.enabled !== false &&
      JSON.stringify(current.action_parameters ?? null) === JSON.stringify(rule.action_parameters);
    if (same) return { changed: false, rule, rules: existing };
  }
  const others = existing.filter(entry => entry?.expression !== rule.expression);
  return { changed: true, rule, rules: [...others, rule] };
}

export function validatePlan(readback, { sourceSha, gitopsRevision, hostname }) {
  const errors = [];
  if (!readback || typeof readback !== 'object') return ['plan readback is not an object'];
  if (readback.kind !== PLAN_KIND) errors.push('plan kind must be ' + PLAN_KIND);
  if (readback.source_sha !== sourceSha) errors.push('plan source_sha does not match the current SHA');
  if (readback.gitops_revision !== gitopsRevision) errors.push('plan gitops_revision does not match the current GitOps revision');
  if (readback.hostname !== hostname) errors.push('plan hostname does not match the reviewed host');
  if (readback.permissions?.ssl_setting !== 'readable') errors.push('plan did not prove SSL setting read access');
  return errors;
}

export function sanitizeRuleset(result) {
  if (!result || typeof result !== 'object') return null;
  return {
    id: result.id ?? null,
    name: result.name ?? null,
    version: result.version ?? null,
    last_updated: result.last_updated ?? null,
    rules: Array.isArray(result.rules)
      ? result.rules.map(rule => ({
          id: rule?.id ?? null,
          action: rule?.action ?? null,
          expression: rule?.expression ?? null,
          description: rule?.description ?? null,
          action_parameters: rule?.action_parameters ?? null,
          enabled: rule?.enabled ?? null,
          ref: rule?.ref ?? null
        }))
      : []
  };
}

async function request(token, method, path, body) {
  const response = await fetch(API + path, {
    method,
    headers: {
      Authorization: 'Bearer ' + token,
      Accept: 'application/json',
      ...(body ? { 'Content-Type': 'application/json' } : {})
    },
    body: body ? JSON.stringify(body) : undefined,
    signal: AbortSignal.timeout(30000)
  });
  let payload = null;
  try {
    payload = await response.json();
  } catch {
    payload = null;
  }
  const errors = Array.isArray(payload?.errors)
    ? payload.errors.map(error => ({ code: error?.code ?? null, message: error?.message ?? null }))
    : [];
  return { status: response.status, ok: response.ok && payload?.success !== false, payload, errors };
}

async function main() {
  const token = process.env.CLOUDFLARE_API_TOKEN ?? '';
  const zoneId = process.env.CLOUDFLARE_ZONE_ID ?? '';
  const planPath = process.env.SITE_PLAN_RECEIPT ?? '';
  const sourceSha = process.env.SOURCE_SHA ?? '';
  const gitopsRevision = process.env.GITOPS_REVISION ?? '';
  if (!token || !zoneId) {
    console.error('ssl-apply: CLOUDFLARE_API_TOKEN / CLOUDFLARE_ZONE_ID unavailable');
    process.exitCode = 1;
    return;
  }
  if (!planPath || !fs.existsSync(planPath)) {
    console.error('ssl-apply: reviewed readback plan receipt is missing');
    process.exitCode = 1;
    return;
  }
  const readback = JSON.parse(fs.readFileSync(planPath, 'utf8'));
  const hostname = readback.hostname;
  const planErrors = validatePlan(readback, { sourceSha, gitopsRevision, hostname });
  if (planErrors.length) {
    console.error('ssl-apply: ' + planErrors.join('; '));
    process.exitCode = 1;
    return;
  }

  const phasePath = '/zones/' + zoneId + '/rulesets/phases/' + SSL_PHASE + '/entrypoint';
  const current = await request(token, 'GET', phasePath);
  if (current.status !== 200 && current.status !== 404) {
    console.error('ssl-apply: read ' + SSL_PHASE + ' failed with HTTP ' + current.status + ' ' + JSON.stringify(current.errors));
    process.exitCode = 1;
    return;
  }
  const existing = current.status === 200 ? current.payload?.result : null;
  const existingRules = Array.isArray(existing?.rules) ? existing.rules : [];
  const merged = mergeRules(existingRules, hostname);
  const result = {
    schema_version: 1,
    kind: 'cloudflare-ssl-apply',
    generated_at: new Date().toISOString(),
    source_sha: sourceSha,
    gitops_revision: gitopsRevision,
    site: readback.site,
    hostname,
    phase: SSL_PHASE,
    changed: merged.changed,
    before: sanitizeRuleset(existing),
    after: null,
    errors: []
  };

  if (merged.changed) {
    const body = {
      name: existing?.name ?? 'Nession #4719 Configuration Rules',
      description: 'Host-scoped Full (strict) for the Nession staging MCP cutover (#4719)',
      rules: merged.rules
    };
    const written = await request(token, 'PUT', phasePath, body);
    if (!written.ok) {
      console.error('ssl-apply: write ' + SSL_PHASE + ' failed with HTTP ' + written.status + ' ' + JSON.stringify(written.errors));
      result.errors = written.errors;
      const out = process.env.SITE_SSL_RESULT_OUT;
      if (out) fs.writeFileSync(out, JSON.stringify(result, null, 2) + '\n');
      process.exitCode = 1;
      return;
    }
    result.after = sanitizeRuleset(written.payload?.result);
  } else {
    result.after = sanitizeRuleset(existing);
  }

  const verified = await request(token, 'GET', phasePath);
  if (verified.status !== 200) {
    console.error('ssl-apply: verification read failed with HTTP ' + verified.status);
    result.errors = verified.errors;
    process.exitCode = 1;
    return;
  }
  const verifiedRules = Array.isArray(verified.payload?.result?.rules) ? verified.payload.result.rules : [];
  const present = verifiedRules.some(rule =>
    rule?.expression === 'http.host eq "' + hostname + '"' &&
    rule?.action === 'set_config' &&
    rule?.action_parameters?.ssl === 'strict'
  );
  result.after = sanitizeRuleset(verified.payload.result);
  if (!present) {
    console.error('ssl-apply: verification did not find the host-scoped strict rule');
    process.exitCode = 1;
    return;
  }
  const out = process.env.SITE_SSL_RESULT_OUT;
  if (out) fs.writeFileSync(out, JSON.stringify(result, null, 2) + '\n');
  console.log('ssl-apply: site=' + readback.site + ' host=' + hostname + ' phase=' + SSL_PHASE +
    ' changed=' + result.changed + ' rules=' + verifiedRules.length +
    ' version=' + (result.after?.version ?? 'unknown'));
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch(error => {
    console.error('ssl-apply: ' + (error instanceof Error ? error.message : error));
    process.exitCode = 1;
  });
}
