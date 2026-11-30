#!/usr/bin/env node
// Read-only Cloudflare SSL/ruleset readback for #4719.
//
// Runs in the protected public-plan job, which already holds the repository
// `CLOUDFLARE_API_TOKEN`. It never mutates Cloudflare and never prints the
// token. A missing permission is recorded as data (HTTP status + Cloudflare
// error code) instead of failing the plan, so the artifact can prove which
// permission families the token actually has before any host-scoped
// Full (strict) configuration rule is considered.
import fs from 'node:fs';
import { pathToFileURL } from 'node:url';
import { loadRegistry, ZONE } from './site-registry/site-registry.mjs';

const API = 'https://api.cloudflare.com/client/v4';
const READABLE = 'readable';
const DENIED = 'denied';
const ERROR = 'error';

// Ruleset Engine phases that can carry a host-scoped SSL/origin override.
// `ssl` and `http_origin` are not valid phase names (Cloudflare returns 400
// unknown phase); the live phases are Configuration Rules and Origin Rules.
export const RULESET_PHASES = Object.freeze({
  config: 'http_config_settings',
  origin: 'http_request_origin'
});

function permissionForStatus(status) {
  if (status >= 200 && status < 300) return READABLE;
  if (status === 401 || status === 403) return DENIED;
  return ERROR;
}

// Pure selector over a registry-shaped object. The public-plan caller uses the
// real reviewed registry; tests pass a fixture.
export function selectPublicSite(registry, environment, selection) {
  const publicSites = (registry?.sites ?? []).filter(
    site => site.visibility === 'public' && site.enabled === true
  );
  let entry;
  if (selection && selection !== 'all') {
    entry = publicSites.find(site => site.id === selection);
    if (!entry) throw new Error('selected site is not an enabled public site');
    if (entry.environment !== environment) {
      throw new Error('selected site is not in the requested environment');
    }
  } else {
    const inEnvironment = publicSites.filter(site => site.environment === environment);
    if (inEnvironment.length === 0) return null;
    if (inEnvironment.length > 1) {
      throw new Error('more than one enabled public site in the environment');
    }
    entry = inEnvironment[0];
  }
  return {
    id: entry.id,
    environment: entry.environment,
    zone: ZONE,
    hostname: entry.fqdn,
    enabled: entry.enabled
  };
}

export function summarizeEndpoint(status, body) {
  const errors = Array.isArray(body?.errors)
    ? body.errors.map(error => ({ code: error?.code ?? null, message: error?.message ?? null }))
    : [];
  return {
    status,
    permission: permissionForStatus(status),
    success: body?.success === true,
    errors,
    result: body?.result ?? null
  };
}

// Keep only reviewable rule fields; drop provider bookkeeping and anything
// large or unexpected.
export function sanitizeRuleset(result) {
  if (!result || typeof result !== 'object') return null;
  const rules = Array.isArray(result.rules) ? result.rules : [];
  return {
    id: result.id ?? null,
    name: result.name ?? null,
    version: result.version ?? null,
    last_updated: result.last_updated ?? null,
    rules: rules.map(rule => ({
      id: rule?.id ?? null,
      action: rule?.action ?? null,
      expression: rule?.expression ?? null,
      description: rule?.description ?? null,
      action_parameters: rule?.action_parameters ?? null,
      enabled: rule?.enabled ?? null,
      ref: rule?.ref ?? null
    }))
  };
}

async function getJson(token, path) {
  const response = await fetch(API + path, {
    headers: { Authorization: 'Bearer ' + token, Accept: 'application/json' },
    signal: AbortSignal.timeout(30000)
  });
  let body = null;
  try {
    body = await response.json();
  } catch {
    body = null;
  }
  return summarizeEndpoint(response.status, body);
}

function endpointSummary(endpoint) {
  return {
    status: endpoint.status,
    permission: endpoint.permission,
    success: endpoint.success,
    errors: endpoint.errors
  };
}

export async function buildReadback({ token, zoneId, site, sourceSha, gitopsRevision }) {
  const paths = {
    ssl_setting: '/zones/' + zoneId + '/settings/ssl',
    universal_ssl: '/zones/' + zoneId + '/ssl/universal/settings',
    config_phase: '/zones/' + zoneId + '/rulesets/phases/' + RULESET_PHASES.config + '/entrypoint',
    origin_phase: '/zones/' + zoneId + '/rulesets/phases/' + RULESET_PHASES.origin + '/entrypoint',
    page_rules: '/zones/' + zoneId + '/pagerules',
    dns_record: '/zones/' + zoneId + '/dns_records?name=' + encodeURIComponent(site.hostname)
  };
  const endpoints = {};
  for (const [name, path] of Object.entries(paths)) {
    endpoints[name] = await getJson(token, path);
  }
  const dnsResult = endpoints.dns_record.result;
  const record = Array.isArray(dnsResult)
    ? dnsResult.find(entry => entry?.name === site.hostname) ?? dnsResult[0] ?? null
    : null;
  const permissions = Object.fromEntries(
    Object.entries(endpoints).map(([name, endpoint]) => [name, endpoint.permission])
  );
  const errors = Object.fromEntries(
    Object.entries(endpoints)
      .filter(([, endpoint]) => endpoint.permission !== READABLE)
      .map(([name, endpoint]) => [name, endpoint.errors])
  );
  return {
    schema_version: 1,
    kind: 'cloudflare-ssl-readback',
    generated_at: new Date().toISOString(),
    source_sha: sourceSha ?? null,
    gitops_revision: gitopsRevision ?? null,
    environment: site.environment,
    site: site.id,
    hostname: site.hostname,
    zone_id: zoneId,
    permissions,
    current: {
      ssl_mode:
        endpoints.ssl_setting.permission === READABLE
          ? endpoints.ssl_setting.result?.value ?? null
          : null,
      universal_ssl:
        endpoints.universal_ssl.permission === READABLE
          ? endpoints.universal_ssl.result ?? null
          : null,
      config_phase:
        endpoints.config_phase.permission === READABLE
          ? sanitizeRuleset(endpoints.config_phase.result)
          : null,
      origin_phase:
        endpoints.origin_phase.permission === READABLE
          ? sanitizeRuleset(endpoints.origin_phase.result)
          : null,
      page_rules:
        endpoints.page_rules.permission === READABLE && Array.isArray(endpoints.page_rules.result)
          ? endpoints.page_rules.result.map(rule => ({
              id: rule.id ?? null,
              targets: rule.targets ?? null,
              actions: rule.actions ?? null,
              status: rule.status ?? null,
              priority: rule.priority ?? null
            }))
          : null,
      dns_record: record
        ? {
            id: record.id ?? null,
            type: record.type ?? null,
            content: record.content ?? null,
            proxied: record.proxied ?? null,
            ttl: record.ttl ?? null
          }
        : null
    },
    endpoints: Object.fromEntries(
      Object.entries(endpoints).map(([name, endpoint]) => [name, endpointSummary(endpoint)])
    ),
    errors
  };
}

async function main() {
  const token = process.env.CLOUDFLARE_API_TOKEN ?? '';
  const zoneId = process.env.CLOUDFLARE_ZONE_ID ?? '';
  const environment = process.env.TARGET_ENVIRONMENT || 'staging';
  const selection = process.env.SITE_SELECTION || 'all';
  if (!token) {
    console.error('ssl-readback: CLOUDFLARE_API_TOKEN is unavailable');
    process.exitCode = 1;
    return;
  }
  if (!zoneId) {
    console.error('ssl-readback: CLOUDFLARE_ZONE_ID is unavailable');
    process.exitCode = 1;
    return;
  }
  const { registry } = loadRegistry();
  let site;
  try {
    site = selectPublicSite(registry, environment, selection);
  } catch (error) {
    console.error('ssl-readback: ' + error.message);
    process.exitCode = 1;
    return;
  }
  if (!site) {
    console.log('ssl-readback: no enabled public site for ' + environment + '; skipped');
    return;
  }
  const readback = await buildReadback({
    token,
    zoneId,
    site,
    sourceSha: process.env.SOURCE_SHA,
    gitopsRevision: process.env.GITOPS_REVISION
  });
  const out = process.env.SITE_SSL_OUT;
  if (out) fs.writeFileSync(out, JSON.stringify(readback, null, 2) + '\n');
  const p = readback.permissions;
  console.log(
    'ssl-readback: site=' + readback.site + ' host=' + readback.hostname +
    ' ssl=' + p.ssl_setting + ' universal=' + p.universal_ssl +
    ' config_phase=' + p.config_phase + ' origin_phase=' + p.origin_phase +
    ' page_rules=' + p.page_rules + ' dns=' + p.dns_record
  );
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch(error => {
    console.error('ssl-readback: ' + (error instanceof Error ? error.message : error));
    process.exitCode = 1;
  });
}
