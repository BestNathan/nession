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
import { isDeepStrictEqual } from 'node:util';
import { loadRegistry } from './site-registry/site-registry.mjs';
import { execCf } from './configure-cloudflare-site.mjs';
import { readCf, selectPublicSite } from './cloudflare-ssl-readback.mjs';

export const SSL_PHASE = 'http_config_settings';
export const PLAN_KIND = 'cloudflare-ssl-readback';
export const RULE_DESCRIPTION = 'Nession #4719 MCP Full (strict)';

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
  if (sameExpression.length > 1 ||
      sameExpression.some(entry => entry.action !== 'set_config' ||
        Object.keys(entry.action_parameters ?? {}).some(key => key !== 'ssl'))) {
    throw new Error('ssl-apply: conflicting host rules; refusing to replace other settings');
  }
  // Replace the existing rule in place, preserving its identity and other
  // metadata; append only when there is no exact-host rule.
  const rules = sameExpression.length === 1
    ? existing.map(entry => entry === sameExpression[0] ? { ...entry, ...rule } : entry)
    : [...existing, rule];
  return { changed: true, rule, rules };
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

// Strip only provider-generated version/timestamp fields when comparing
// unrelated rules across versions. Keep rule identity, order and all other fields.
function comparableRule(rule) {
  const { version, last_updated, ...rest } = rule;
  return rest;
}

export function sameUnrelatedRules(before, after, hostname) {
  const expression = buildRule(hostname).expression;
  return isDeepStrictEqual(
    before.filter(rule => rule.expression !== expression).map(comparableRule),
    after.filter(rule => rule.expression !== expression).map(comparableRule)
  );
}

async function main() {
  const token = process.env.CLOUDFLARE_API_TOKEN ?? '';
  const zoneId = process.env.CLOUDFLARE_ZONE_ID ?? '';
  const planPath = process.env.SITE_PLAN_RECEIPT ?? '';
  const sourceSha = process.env.SOURCE_SHA ?? '';
  const gitopsRevision = process.env.GITOPS_REVISION ?? '';
  if (!token || !/^[0-9a-f]{32}$/i.test(zoneId)) {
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
  const site = selectPublicSite(loadRegistry().registry, process.env.TARGET_ENVIRONMENT,
    process.env.SITE_SELECTION || readback.site);
  if (!site || site.id !== readback.site || site.environment !== readback.environment ||
      readback.zone_id !== zoneId) {
    throw new Error('ssl-apply: reviewed site/environment/zone identity mismatch');
  }
  const hostname = site.hostname;
  const planErrors = validatePlan(readback, { sourceSha, gitopsRevision, hostname });
  if (planErrors.length) {
    console.error('ssl-apply: ' + planErrors.join('; '));
    process.exitCode = 1;
    return;
  }

  const phasePath = '/zones/' + zoneId + '/rulesets/phases/' + SSL_PHASE + '/entrypoint';
  const getPhase = () => readCf(['rulesets', 'entrypoint', 'get', SSL_PHASE,
    '--zone', zoneId], token, phasePath);
  const current = await getPhase();
  if (current.status !== 200 && current.status !== 404) {
    throw new Error('ssl-apply: configuration phase read failed or is unproven');
  }
  const existing = current.status === 200 ? current.result : null;
  if (current.status === 200 && (!Array.isArray(existing?.rules) || !existing.id)) {
    throw new Error('ssl-apply: malformed current ruleset');
  }
  if (readback.endpoints?.config_phase?.status !== current.status ||
      !isDeepStrictEqual(readback.current?.config_phase ?? null, sanitizeRuleset(existing))) {
    throw new Error('ssl-apply: configuration phase changed since reviewed plan');
  }
  const existingRules = existing?.rules ?? [];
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
      description: existing?.description ?? 'Host-scoped Full (strict) for Nession MCP (#4719)',
      rules: merged.rules.map(comparableRule)
    };
    // Re-read immediately before the one native PUT. Cloudflare does not
    // provide a compare-and-swap guarantee here; external writers can race.
    const fresh = await getPhase();
    if (fresh.status !== current.status || !isDeepStrictEqual(fresh.result, current.result)) {
      throw new Error('ssl-apply: ruleset changed before write; obtain a new plan');
    }
    try {
      await execCf(['rulesets', 'entrypoint', 'update', SSL_PHASE,
        '--zone', zoneId, '--body', JSON.stringify(body)], token);
    } catch {
      throw new Error('ssl-apply: cf write failed; read fresh state before retrying');
    }
  } else {
    result.after = sanitizeRuleset(existing);
  }

  const verified = await getPhase();
  if (verified.status !== 200) {
    console.error('ssl-apply: verification read failed or is unproven');
    result.errors = verified.errors;
    process.exitCode = 1;
    return;
  }
  if (!Array.isArray(verified.result?.rules)) throw new Error('ssl-apply: malformed post-write ruleset');
  const verifiedRules = verified.result.rules;
  const present = !mergeRules(verifiedRules, hostname).changed;
  result.after = sanitizeRuleset(verified.result);
  if (!present || !sameUnrelatedRules(existingRules, verifiedRules, hostname)) {
    console.error('ssl-apply: verification found a missing strict rule or changed unrelated rules');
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
