#!/usr/bin/env node
// Owner: #4588 SC-01 — the rendered GitOps hostname/config contract for Nession.
//
// The `gitops` orphan branch is the deployment-state owner. This checker reads
// a checkout of that branch (or a fixture tree) and proves that every managed
// environment renders:
//
//   - the canonical single-label `bestnathan.top` host for each existing
//     Server/Agent/UI service, with the correct environment backend
//     (nameSuffix-renamed service + port) and an exact `higress.io/domain`
//     annotation matching the rendered host set;
//   - the preserved `nhome.local` hosts verbatim (LAN HTTP behavior unchanged);
//   - only canonical or known legacy-nested bestnathan.top hosts (no foreign
//     zone, no partial-label wildcard, no multi-label canonical name);
//   - the canonical HTTPS browser origins and canonical WSS advertised agent
//     endpoint in the rendered deployment config, with nhome.local preserved;
//   - the staging MCP endpoint enrolled with its canonical host and exact /mcp
//     path, the production MCP ingress present but DORMANT (not enrolled), and
//     no MCP service created in the staging-01/preprod dormant lanes;
//   - the optional inert MCP HTTP canary (#4719): a separate Ingress with the
//     reviewed non-registry host, no TLS block, no ssl-redirect, the exact
//     /mcp path and the staging MCP backend. It must never collide with the
//     legacy MCP host or enter the Site Registry.
//
// It does not read a cluster, apply anything, activate DNS, or change TLS.
// Certificate ownership / readiness / retirement is owned by
// scripts/gitops-tls-contract.mjs (#4588 SC-03). The YAML subset parser is
// shared with scripts/gitops-storage-contract.mjs (one parser owner).
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseYamlDocuments } from './gitops-storage-contract.mjs';
import { loadRegistry, findApproval, PUBLIC_ORIGIN_REF } from './ci/site-registry/site-registry.mjs';

const ZONE = 'bestnathan.top';
const LAN_ZONE = 'nhome.local';
const MANAGED = ['production', 'staging', 'staging-01', 'preprod'];
const ROLES = { server: 10080, agent: 10080, ui: 80 };

// Canonical naming: `env-service-nession`, production omits env and the server
// service prefix. Exactly one label before the zone suffix.
const ENV_META = {
  production: { suffix: '', prefix: '', dot: '' },
  staging: { suffix: '-staging', prefix: 'staging-', dot: 'staging.' },
  'staging-01': { suffix: '-staging-01', prefix: 'staging-01-', dot: 'staging-01.' },
  preprod: { suffix: '-preprod', prefix: 'preprod-', dot: 'preprod.' },
};

// Optional inert HTTP canary (#4719). It proves Higress HTTP (NodePort 31693)
// routing/auth behavior for the MCP backend without the load-bearing legacy
// TLS/redirect path. The host is deliberately not a Site Registry site and has
// no published DNS; nitops#18 keeps it denied at the public router. Absence is
// allowed (the canary is a temporary probe instrument), but when the manifest
// is present every property below is pinned.
const STAGING_MCP_CANARY = {
  file: 'ingress-canary.yaml',
  name: 'nession-mcp-staging-canary',
  host: 'staging-canary-nession.bestnathan.top',
  service: 'nession-mcp-staging',
  port: '9090',
};

function fail(message) {
  throw new Error(message);
}

function canonicalHost(environment, role) {
  const { prefix } = ENV_META[environment];
  const label = role === 'server' ? `${prefix}nession` : `${prefix}${role}-nession`;
  return `${label}.${ZONE}`;
}

// Legacy nested names retained as LAN compatibility during migration; retired
// only after cutover readback (#4588 / #4589). Production server's legacy name
// is already the canonical single-label name.
function legacyHost(environment, role) {
  const { dot } = ENV_META[environment];
  const label = role === 'server' ? `${dot}nession` : `${dot}${role}.nession`;
  return `${label}.${ZONE}`;
}

// nhome.local hosts are preserved verbatim — never renamed, never removed.
function lanHost(environment, role) {
  const { dot } = ENV_META[environment];
  const label = role === 'server' ? `${dot}nession` : `${dot}${role}.nession`;
  return `${label}.${LAN_ZONE}`;
}

function readTreeFile(root, relative) {
  const full = path.join(root, relative);
  if (!fs.existsSync(full)) fail('missing GitOps file: ' + relative);
  return fs.readFileSync(full, 'utf8');
}

function optionalTreeFile(root, relative) {
  const full = path.join(root, relative);
  return fs.existsSync(full) ? fs.readFileSync(full, 'utf8') : null;
}

function repoRoot() {
  return path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
}

// Site Registry hosts are owned by this repository's reviewed registry. The
// canary must stay outside it: a registry entry would enroll the host in the
// protected Cloudflare/AdGuard workflows, turning a probe into a site.
function siteRegistryHosts() {
  const relative = 'scripts/ci/site-registry/registry.json';
  const full = path.join(repoRoot(), relative);
  if (!fs.existsSync(full)) fail('missing site registry: ' + relative);
  const registry = JSON.parse(fs.readFileSync(full, 'utf8'));
  const hosts = new Set();
  for (const site of Array.isArray(registry.sites) ? registry.sites : []) {
    if (typeof site?.fqdn === 'string') hosts.add(site.fqdn);
    if (typeof site?.legacyFqdn === 'string') hosts.add(site.legacyFqdn);
  }
  return hosts;
}

// Public activation authorization is owned by the reviewed Site Registry and
// its approval ledger (#4751), not by a hard-coded dormancy flag. The CLI
// derives it from the same owner the protected site workflow consumes; tests
// pass an explicit state so every branch is provable without live providers.
function productionMcpActivation() {
  const { registry, approvals, registryHash } = loadRegistry();
  const site = registry.sites.find((candidate) => candidate.id === 'production-mcp');
  if (!site) fail('production-mcp site missing from the Site Registry');
  const approval = findApproval(approvals, {
    site: 'production-mcp',
    operation: 'public-activate',
    registryHash,
    scope: { fqdn: site.fqdn, visibility: site.visibility, originRef: PUBLIC_ORIGIN_REF }
  });
  return { enabled: site.enabled === true, approved: Boolean(approval) };
}

function documents(text, relative) {
  const docs = parseYamlDocuments(text);
  if (!docs.length) fail(relative + ': no YAML documents');
  return docs;
}

function overlayMeta(root, environment) {
  const relative = `environments/${environment}/nession/kustomization.yaml`;
  const [overlay] = documents(readTreeFile(root, relative), relative);
  if (!overlay || overlay.kind !== 'Kustomization') fail(relative + ': not a Kustomization');
  const suffix = String(overlay.nameSuffix ?? '');
  const expected = ENV_META[environment].suffix;
  if (suffix !== expected) {
    fail(`${relative}: nameSuffix ${JSON.stringify(suffix)} != expected ${JSON.stringify(expected)}`);
  }
  return { suffix, resources: Array.isArray(overlay.resources) ? overlay.resources.map(String) : [] };
}

// Render one environment's ingress for a role: base rules replaced wholesale by
// the overlay patch rules (kustomize strategic-merge on an unkeyed list),
// annotations merged per key, backend service names renamed by nameSuffix.
function renderIngress(root, environment, role) {
  const baseRelative = `base/nession/ingress-${role}.yaml`;
  const [base] = documents(readTreeFile(root, baseRelative), baseRelative);
  if (!base || base.kind !== 'Ingress') fail(baseRelative + ': not an Ingress');
  const { suffix } = overlayMeta(root, environment);
  const annotations = { ...(base.metadata?.annotations ?? {}) };
  let rules = base.spec?.rules ?? [];
  const patchRelative = `environments/${environment}/nession/patch-ingress.yaml`;
  const patchText = optionalTreeFile(root, patchRelative);
  if (patchText !== null) {
    for (const patch of documents(patchText, patchRelative)) {
      if (patch.kind !== 'Ingress' || patch.metadata?.name !== `nession-${role}`) continue;
      Object.assign(annotations, patch.metadata?.annotations ?? {});
      if (Array.isArray(patch.spec?.rules)) rules = patch.spec.rules;
    }
  }
  const rendered = rules.map((rule) => {
    const paths = rule?.http?.paths ?? [];
    return {
      host: String(rule?.host ?? ''),
      paths: paths.map((p) => ({
        path: String(p?.path ?? ''),
        pathType: String(p?.pathType ?? ''),
        service: String(p?.backend?.service?.name ?? '') + suffix,
        port: String(p?.backend?.service?.port?.number ?? ''),
      })),
    };
  });
  return {
    name: String(base.metadata?.name ?? '') + suffix,
    ingressClassName: String(base.spec?.ingressClassName ?? ''),
    annotations,
    rules: rendered,
    hosts: rendered.map((r) => r.host),
  };
}

// Merge a deployment env var: base value, overridden by the environment patch
// (kustomize strategic-merge merges the env list by name).
function deploymentEnv(root, environment, role, name) {
  const readEnv = (text, relative) => {
    if (text === null) return undefined;
    const [doc] = documents(text, relative);
    const containers = doc?.spec?.template?.spec?.containers ?? [];
    for (const container of containers) {
      for (const entry of container?.env ?? []) {
        if (entry?.name === name) return String(entry.value ?? '');
      }
    }
    return undefined;
  };
  const base = readEnv(
    optionalTreeFile(root, `base/nession/deployment-${role}.yaml`),
    `base/nession/deployment-${role}.yaml`,
  );
  const patch = readEnv(
    optionalTreeFile(root, `environments/${environment}/nession/patch-${role}-env.yaml`),
    `environments/${environment}/nession/patch-${role}-env.yaml`,
  );
  return patch !== undefined ? patch : base;
}

function splitList(value) {
  return String(value ?? '').split(',').map((entry) => entry.trim()).filter(Boolean);
}

function isSingleLabelCanonical(host) {
  return host.endsWith('.' + ZONE) &&
    host.slice(0, -(ZONE.length + 1)).length > 0 &&
    !host.slice(0, -(ZONE.length + 1)).includes('.');
}

function ingressContract(root, environment, role, errors) {
  const ingress = renderIngress(root, environment, role);
  const expectedCanonical = canonicalHost(environment, role);
  const expectedLegacy = legacyHost(environment, role);
  const expectedLan = lanHost(environment, role);
  const { suffix } = ENV_META[environment];
  const where = `${environment}/${role}`;

  if (ingress.ingressClassName !== 'higress') {
    errors.push(`${where}: ingressClassName must be higress`);
  }
  if (!ingress.hosts.includes(expectedCanonical)) {
    errors.push(`${where}: missing canonical host ${expectedCanonical}`);
  }
  if (!isSingleLabelCanonical(expectedCanonical)) {
    errors.push(`${where}: canonical host ${expectedCanonical} is not single-label`);
  }
  // nhome.local preserved verbatim: exactly the one expected LAN host.
  const lanHosts = ingress.hosts.filter((h) => h.endsWith('.' + LAN_ZONE));
  if (lanHosts.length !== 1 || lanHosts[0] !== expectedLan) {
    errors.push(`${where}: nhome.local hosts ${JSON.stringify(lanHosts)} != preserved [${expectedLan}]`);
  }
  // Every host is the canonical name, the known legacy nested name, or the
  // preserved LAN host — no foreign zone, no unknown bestnathan.top name.
  for (const host of ingress.hosts) {
    if (host === expectedCanonical || host === expectedLegacy || host === expectedLan) continue;
    errors.push(`${where}: unexpected host ${host} (not canonical/legacy/nhome.local)`);
  }
  // Backend identity: every rule routes to this environment's own service/port.
  const expectedService = `nession-${role}${suffix}`;
  const expectedPort = String(ROLES[role]);
  for (const rule of ingress.rules) {
    for (const p of rule.paths) {
      if (p.path !== '/' || p.pathType !== 'Prefix') {
        errors.push(`${where}: host ${rule.host} path ${p.path}/${p.pathType} != / Prefix`);
      }
      if (p.service !== expectedService || p.port !== expectedPort) {
        errors.push(`${where}: host ${rule.host} backend ${p.service}:${p.port} != ${expectedService}:${expectedPort}`);
      }
    }
  }
  // higress.io/domain must name exactly the rendered host set.
  const domain = splitList(String(ingress.annotations['higress.io/domain'] ?? '').replace(/ /g, ','));
  const hostSet = new Set(ingress.hosts);
  const domainSet = new Set(domain);
  if (domainSet.size !== hostSet.size || [...hostSet].some((h) => !domainSet.has(h))) {
    errors.push(`${where}: higress.io/domain ${JSON.stringify(domain)} != hosts ${JSON.stringify(ingress.hosts)}`);
  }
  return ingress;
}

function configContract(root, environment, errors) {
  const where = `${environment}/config`;
  const origins = splitList(deploymentEnv(root, environment, 'server', 'SERVER_ALLOWED_ORIGINS'));
  // Canonical HTTPS origins for the server and UI hosts (the new names are
  // HTTPS-only at the actual TLS edge); nhome.local HTTP origins preserved.
  for (const role of ['server', 'ui']) {
    const httpsOrigin = `https://${canonicalHost(environment, role)}`;
    if (!origins.includes(httpsOrigin)) {
      errors.push(`${where}: SERVER_ALLOWED_ORIGINS missing canonical ${httpsOrigin}`);
    }
  }
  for (const role of ['server', 'ui']) {
    const lanOrigin = `http://${lanHost(environment, role)}`;
    if (!origins.includes(lanOrigin)) {
      errors.push(`${where}: SERVER_ALLOWED_ORIGINS dropped preserved ${lanOrigin}`);
    }
  }
  // No cleartext origin for a canonical host that is not already a legacy
  // nested name: the migration must not widen trust to a secure downgrade.
  for (const origin of origins) {
    if (!origin.startsWith('http://')) continue;
    const host = origin.slice('http://'.length);
    if (host.endsWith('.' + ZONE) && isSingleLabelCanonical(host) &&
        host !== legacyHost(environment, 'server')) {
      errors.push(`${where}: cleartext canonical origin ${origin} downgrades secure transport`);
    }
  }
  // Canonical WSS advertised agent endpoint; legacy nhome.local connect_url kept.
  const advertise = splitList(deploymentEnv(root, environment, 'agent', 'AGENT_ADVERTISE_URLS'));
  const wss = `wss://${canonicalHost(environment, 'agent')}/ws`;
  if (!advertise.includes(wss)) {
    errors.push(`${where}: AGENT_ADVERTISE_URLS missing canonical ${wss}`);
  }
  const connectUrl = deploymentEnv(root, environment, 'agent', 'AGENT_CONNECT_URL');
  const expectedConnect = `ws://${lanHost(environment, 'agent')}/ws`;
  if (connectUrl !== expectedConnect) {
    errors.push(`${where}: AGENT_CONNECT_URL ${JSON.stringify(connectUrl)} != preserved ${expectedConnect}`);
  }
}

function checkProductionMcpHttpShape(ingress, errors) {
  const where = 'production/mcp';
  const tls = ingress.spec?.tls;
  if (Array.isArray(tls) ? tls.length > 0 : tls !== undefined) {
    errors.push(`${where}: must not declare a TLS block (HK terminates the public TLS hop)`);
  }
  const annotations = ingress.metadata?.annotations ?? {};
  if (String(annotations['higress.io/ssl-redirect'] ?? '') !== 'false') {
    errors.push(`${where}: higress.io/ssl-redirect must be explicit "false" (HK forwards HTTP)`);
  }
  if (String(annotations['higress.io/upstream-read-timeout'] ?? '') !== '86400') {
    errors.push(`${where}: higress.io/upstream-read-timeout must be "86400"`);
  }
  const domain = splitList(String(annotations['higress.io/domain'] ?? '').replace(/ /g, ','));
  if (domain.length !== 1 || domain[0] !== 'mcp-nession.bestnathan.top') {
    errors.push(`${where}: higress.io/domain ${JSON.stringify(domain)} != [mcp-nession.bestnathan.top]`);
  }
}

function mcpContract(root, errors, lines, registryHosts, activation) {
  // staging MCP: enrolled, canonical host, exact /mcp, correct backend.
  const stagingDir = 'environments/staging/mcp';
  const stagingKustomization = `${stagingDir}/kustomization.yaml`;
  const [stagingOverlay] = documents(readTreeFile(root, stagingKustomization), stagingKustomization);
  const stagingResources = (stagingOverlay.resources ?? []).map(String);
  if (!stagingResources.includes('ingress.yaml')) {
    errors.push('staging/mcp: ingress.yaml must be enrolled (active canonical MCP endpoint)');
  }
  const [stagingIngress] = documents(readTreeFile(root, `${stagingDir}/ingress.yaml`), `${stagingDir}/ingress.yaml`);
  checkMcpIngress(stagingIngress, 'staging-mcp-nession.bestnathan.top', 'nession-mcp-staging', 'staging/mcp', errors);
  canaryContract(root, stagingResources, stagingIngress, errors, lines, registryHosts);

  // production MCP: the manifest and its canonical host/path/backend are always
  // pinned. Enrollment is authorized only by a Site Registry entry that is both
  // enabled and covered by a reviewed public-activate approval at the current
  // registry hash (#4751, linked from #4529/#4719). An approved activation may
  // be enrolled (live path) or still pending enrollment during the coordinated
  // GitOps merge window; a disabled site must stay unenrolled.
  const prodDir = 'environments/production/mcp';
  const prodKustomization = `${prodDir}/kustomization.yaml`;
  const [prodOverlay] = documents(readTreeFile(root, prodKustomization), prodKustomization);
  const prodResources = (prodOverlay.resources ?? []).map(String);
  const [prodIngress] = documents(readTreeFile(root, `${prodDir}/ingress.yaml`), `${prodDir}/ingress.yaml`);
  checkMcpIngress(prodIngress, 'mcp-nession.bestnathan.top', 'nession-mcp-production', 'production/mcp', errors);
  const prodEnrolled = prodResources.includes('ingress.yaml');
  if (activation.enabled && !activation.approved) {
    errors.push('production/mcp: registry enables public activation without a reviewed public-activate approval');
  }
  if (prodEnrolled && !activation.enabled) {
    errors.push('production/mcp: ingress.yaml is enrolled while the registry site is disabled');
  }
  if (prodEnrolled) {
    checkProductionMcpHttpShape(prodIngress, errors);
  }
  if (prodEnrolled && activation.enabled && activation.approved) {
    lines.push('production/mcp: enrolled with registry activation approval and exact HTTP /mcp shape');
  } else if (!prodEnrolled) {
    lines.push('production/mcp: present, not enrolled' +
      (activation.enabled && activation.approved ? ' (activation approved; enrollment pending)' : ' (dormant)'));
  }

  // Dormant lanes must not gain an MCP service.
  for (const environment of ['staging-01', 'preprod']) {
    if (fs.existsSync(path.join(root, `environments/${environment}/mcp`))) {
      errors.push(`${environment}/mcp: dormant lane must not create an MCP service`);
    }
  }
}

function canaryContract(root, resources, legacyIngress, errors, lines, registryHosts) {
  const stagingDir = 'environments/staging/mcp';
  const relative = `${stagingDir}/${STAGING_MCP_CANARY.file}`;
  const text = optionalTreeFile(root, relative);
  const enrolled = resources.includes(STAGING_MCP_CANARY.file);
  if (text === null) {
    if (enrolled) errors.push(`${relative}: enrolled in kustomization but the manifest is missing`);
    return;
  }
  if (!enrolled) {
    errors.push(`${relative}: present but not enrolled in ${stagingDir}/kustomization.yaml`);
  }
  const where = 'staging/mcp/canary';
  const docs = documents(text, relative);
  if (docs.length !== 1 || docs[0]?.kind !== 'Ingress') {
    errors.push(`${where}: must contain exactly one Ingress document`);
    return;
  }
  const ingress = docs[0];
  if (String(ingress.metadata?.name ?? '') !== STAGING_MCP_CANARY.name) {
    errors.push(`${where}: Ingress name ${JSON.stringify(ingress.metadata?.name ?? '')} != ${STAGING_MCP_CANARY.name}`);
  }
  if (String(ingress.spec?.ingressClassName ?? '') !== 'higress') {
    errors.push(`${where}: ingressClassName must be higress`);
  }
  const tls = ingress.spec?.tls;
  if (Array.isArray(tls) ? tls.length > 0 : tls !== undefined) {
    errors.push(`${where}: must not declare a TLS block (inert HTTP canary)`);
  }
  const annotations = ingress.metadata?.annotations ?? {};
  if (String(annotations['higress.io/ssl-redirect'] ?? '') !== 'false') {
    errors.push(`${where}: higress.io/ssl-redirect must be "false" (the probe must not redirect)`);
  }
  if (String(annotations['higress.io/upstream-read-timeout'] ?? '') !== '86400') {
    errors.push(`${where}: higress.io/upstream-read-timeout must be "86400"`);
  }
  const domain = splitList(String(annotations['higress.io/domain'] ?? '').replace(/ /g, ','));
  if (domain.length !== 1 || domain[0] !== STAGING_MCP_CANARY.host) {
    errors.push(`${where}: higress.io/domain ${JSON.stringify(domain)} != [${STAGING_MCP_CANARY.host}]`);
  }
  const rules = ingress.spec?.rules ?? [];
  const hosts = rules.map((rule) => String(rule?.host ?? ''));
  if (hosts.length !== 1 || hosts[0] !== STAGING_MCP_CANARY.host) {
    errors.push(`${where}: hosts ${JSON.stringify(hosts)} != [${STAGING_MCP_CANARY.host}]`);
  }
  const legacyHosts = new Set((legacyIngress?.spec?.rules ?? []).map((rule) => String(rule?.host ?? '')));
  if (legacyHosts.has(STAGING_MCP_CANARY.host)) {
    errors.push(`${where}: host collides with the load-bearing legacy MCP ingress`);
  }
  if (!isSingleLabelCanonical(STAGING_MCP_CANARY.host)) {
    errors.push(`${where}: canary host is not a single-label ${ZONE} name`);
  }
  const publishedHosts = registryHosts ?? siteRegistryHosts();
  if (publishedHosts.has(STAGING_MCP_CANARY.host)) {
    errors.push(`${where}: canary host is in the Site Registry — the canary must stay unpublished`);
  }
  const paths = [];
  for (const rule of rules) {
    for (const p of rule?.http?.paths ?? []) paths.push(p);
  }
  if (paths.length !== 1) {
    errors.push(`${where}: expected exactly one path, found ${paths.length}`);
  }
  for (const p of paths) {
    if (String(p?.path ?? '') !== '/mcp' || String(p?.pathType ?? '') !== 'Exact') {
      errors.push(`${where}: path ${p?.path}/${p?.pathType} != /mcp Exact`);
    }
    if (String(p?.backend?.service?.name ?? '') !== STAGING_MCP_CANARY.service ||
        String(p?.backend?.service?.port?.number ?? '') !== STAGING_MCP_CANARY.port) {
      errors.push(`${where}: backend ${p?.backend?.service?.name}:${p?.backend?.service?.port?.number} != ${STAGING_MCP_CANARY.service}:${STAGING_MCP_CANARY.port}`);
    }
  }
  if (!errors.some((error) => error.startsWith(where + ':'))) {
    lines.push(`${where}: ${STAGING_MCP_CANARY.host} is an inert HTTP /mcp canary (no TLS, no redirect, not in Site Registry)`);
  }
}

const ALLOWED_MCP_PATHS = new Set([
  '/mcp',
  '/.well-known/oauth-protected-resource/mcp',
  '/.well-known/oauth-protected-resource',
  '/.well-known/oauth-authorization-server',
  '/oauth/authorize',
  '/oauth/token',
]);

function checkMcpIngress(ingress, host, service, where, errors) {
  if (!ingress || ingress.kind !== 'Ingress') {
    errors.push(`${where}: missing MCP Ingress`);
    return;
  }
  const rules = ingress.spec?.rules ?? [];
  const hosts = rules.map((r) => String(r?.host ?? ''));
  if (hosts.length !== 1 || hosts[0] !== host) {
    errors.push(`${where}: MCP hosts ${JSON.stringify(hosts)} != [${host}]`);
  }
  if (!isSingleLabelCanonical(host)) {
    errors.push(`${where}: MCP host ${host} is not single-label canonical`);
  }
  for (const rule of rules) {
    const seen = new Set();
    for (const p of rule?.http?.paths ?? []) {
      const pathValue = String(p?.path ?? '');
      const pathType = String(p?.pathType ?? '');
      if (!ALLOWED_MCP_PATHS.has(pathValue) || pathType !== 'Exact') {
        errors.push(`${where}: MCP path ${pathValue}/${pathType} is not an allowlisted Exact MCP/OAuth path`);
      }
      if (seen.has(pathValue)) {
        errors.push(`${where}: duplicate MCP path ${pathValue}`);
      }
      seen.add(pathValue);
      if (String(p?.backend?.service?.name ?? '') !== service ||
          String(p?.backend?.service?.port?.number ?? '') !== '9090') {
        errors.push(`${where}: MCP backend != ${service}:9090`);
      }
    }
    if (!seen.has('/mcp')) {
      errors.push(`${where}: MCP Ingress must include required Exact path /mcp`);
    }
  }
}

export function checkGitOpsHosts(root, { registryHosts = null, productionMcp = null } = {}) {
  const errors = [];
  const lines = [];
  // Default to the dormant state for library callers and self-tests; the CLI
  // passes the reviewed registry/approval state explicitly.
  const activation = productionMcp ?? { enabled: false, approved: false };
  for (const environment of MANAGED) {
    const dir = path.join(root, 'environments', environment, 'nession');
    if (!fs.existsSync(dir)) fail('missing managed environment: ' + environment);
    for (const role of Object.keys(ROLES)) {
      const ingress = ingressContract(root, environment, role, errors);
      lines.push(`${environment}/${role}: hosts ${ingress.hosts.join(' ')}`);
    }
    configContract(root, environment, errors);
  }
  mcpContract(root, errors, lines, registryHosts, activation);
  return { environments: MANAGED, lines, errors };
}

// ---------------------------------------------------------------------------
// Fixtures: a real-shaped tree generated from the contract, then mutated. Each
// regression starts from the valid baseline so a detector gap is one edit away.
// ---------------------------------------------------------------------------
function ingressYaml(environment, role, { hosts, service, port, domain }) {
  const rules = hosts.map((host) => `    - host: ${host}
      http:
        paths:
          - path: /
            pathType: Prefix
            backend:
              service:
                name: ${service}
                port:
                  number: ${port}`).join('\n');
  return `apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: nession-${role}
  annotations:
    higress.io/domain: "${domain}"
    nginx.ingress.kubernetes.io/ssl-redirect: "false"
spec:
  ingressClassName: higress
  rules:
${rules}
`;
}

function baseIngressYaml(role) {
  const hosts = [
    lanHost('production', role),
    legacyHost('production', role),
    canonicalHost('production', role),
  ];
  const unique = [...new Set(hosts)];
  return ingressYaml('production', role, {
    hosts: unique,
    service: `nession-${role}`,
    port: ROLES[role],
    domain: unique.join(' '),
  });
}

function patchIngressYaml(environment) {
  return Object.keys(ROLES).map((role) => {
    const hosts = [lanHost(environment, role), legacyHost(environment, role), canonicalHost(environment, role)];
    const unique = [...new Set(hosts)];
    return ingressYaml(environment, role, {
      hosts: unique,
      service: `nession-${role}`,
      port: ROLES[role],
      domain: unique.join(' '),
    });
  }).join('---\n');
}

function deploymentYaml(role, envEntries) {
  const env = envEntries.map(([name, value]) => `            - name: ${name}
              value: "${value}"`).join('\n');
  return `apiVersion: apps/v1
kind: Deployment
metadata:
  name: nession-${role}
spec:
  template:
    spec:
      containers:
        - name: nession-${role}
          env:
${env}
`;
}

function originsValue(environment) {
  const entries = [];
  for (const role of ['server', 'ui']) {
    entries.push(`http://${lanHost(environment, role)}`);
    entries.push(`http://${legacyHost(environment, role)}`);
    entries.push(`https://${legacyHost(environment, role)}`);
    entries.push(`https://${canonicalHost(environment, role)}`);
  }
  return [...new Set(entries)].join(',');
}

function mcpIngressYaml(host, service) {
  return `apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: ${service}
  annotations:
    higress.io/domain: "${host}"
spec:
  ingressClassName: higress
  rules:
    - host: ${host}
      http:
        paths:
          - path: /mcp
            pathType: Exact
            backend:
              service:
                name: ${service}
                port:
                  number: 9090
`;
}

// Reviewed production MCP HTTP shape: no TLS block, explicit redirect false,
// long read timeout and the exact canonical host (#4751).
function productionMcpIngressYaml() {
  return `apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: nession-mcp-production
  annotations:
    higress.io/domain: "mcp-nession.bestnathan.top"
    higress.io/ssl-redirect: "false"
    higress.io/upstream-read-timeout: "86400"
spec:
  ingressClassName: higress
  rules:
    - host: mcp-nession.bestnathan.top
      http:
        paths:
          - path: /mcp
            pathType: Exact
            backend:
              service:
                name: nession-mcp-production
                port:
                  number: 9090
`;
}

function mcpCanaryIngressYaml({
  name = STAGING_MCP_CANARY.name,
  host = STAGING_MCP_CANARY.host,
  domain = host,
  service = STAGING_MCP_CANARY.service,
  port = STAGING_MCP_CANARY.port,
  path = '/mcp',
  pathType = 'Exact',
  sslRedirect = '"false"',
  readTimeout = '"86400"',
  tls = false,
} = {}) {
  const tlsBlock = tls
    ? `  tls:\n    - hosts:\n        - ${host}\n      secretName: nession-mcp-staging-tls\n`
    : '';
  return `apiVersion: networking.k8s.io/v1
kind: Ingress
metadata:
  name: ${name}
  annotations:
    higress.io/domain: "${domain}"
    higress.io/ssl-redirect: ${sslRedirect}
    higress.io/upstream-read-timeout: ${readTimeout}
spec:
  ingressClassName: higress
${tlsBlock}  rules:
    - host: ${host}
      http:
        paths:
          - path: ${path}
            pathType: ${pathType}
            backend:
              service:
                name: ${service}
                port:
                  number: ${port}
`;
}

function fixtureTree() {
  const tree = {};
  for (const role of Object.keys(ROLES)) {
    tree[`base/nession/ingress-${role}.yaml`] = baseIngressYaml(role);
  }
  tree['base/nession/deployment-agent.yaml'] = deploymentYaml('agent', [
    ['AGENT_CONNECT_URL', 'ws://agent.nession.nhome.local/ws'],
    ['AGENT_ADVERTISE_URLS', 'wss://agent-nession.bestnathan.top/ws'],
  ]);
  tree['base/nession/deployment-server.yaml'] = deploymentYaml('server', []);
  for (const environment of MANAGED) {
    const { suffix } = ENV_META[environment];
    tree[`environments/${environment}/nession/kustomization.yaml`] =
      `apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
namespace: nession
${suffix ? 'nameSuffix: ' + suffix + '\n' : ''}resources:
- ../../base/nession
${environment === 'production' ? '' : '- patch-ingress.yaml\n'}patchesStrategicMerge:
- patch-server-env.yaml
`;
    if (environment !== 'production') {
      tree[`environments/${environment}/nession/patch-ingress.yaml`] = patchIngressYaml(environment);
      tree[`environments/${environment}/nession/patch-agent-env.yaml`] = deploymentYaml('agent', [
        ['AGENT_CONNECT_URL', `ws://${lanHost(environment, 'agent')}/ws`],
        ['AGENT_ADVERTISE_URLS', `wss://${canonicalHost(environment, 'agent')}/ws`],
      ]);
    }
    tree[`environments/${environment}/nession/patch-server-env.yaml`] = deploymentYaml('server', [
      ['SERVER_ALLOWED_ORIGINS', originsValue(environment)],
    ]);
  }
  tree['environments/staging/mcp/kustomization.yaml'] =
    `apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
namespace: nession
resources:
- ingress.yaml
- ingress-canary.yaml
- service.yaml
`;
  tree['environments/staging/mcp/ingress.yaml'] =
    mcpIngressYaml('staging-mcp-nession.bestnathan.top', 'nession-mcp-staging');
  tree['environments/staging/mcp/ingress-canary.yaml'] = mcpCanaryIngressYaml();
  tree['environments/production/mcp/kustomization.yaml'] =
    `apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
namespace: nession
resources:
- deployment.yaml
- service.yaml
`;
  tree['environments/production/mcp/ingress.yaml'] =
    mcpIngressYaml('mcp-nession.bestnathan.top', 'nession-mcp-production');
  return tree;
}

function writeTree(root, tree) {
  for (const [relative, text] of Object.entries(tree)) {
    const full = path.join(root, relative);
    fs.mkdirSync(path.dirname(full), { recursive: true });
    fs.writeFileSync(full, text);
  }
}

export function selfTest() {
  const os = fs.mkdtempSync(path.join(process.env.TMPDIR || '/tmp', 'gitops-host-contract-'));
  const cases = [];
  let rejections = 0;
  const run = (name, mutate, expectReject, options = {}) => {
    const root = path.join(os, name.replace(/[^a-z0-9]+/gi, '-'));
    const tree = fixtureTree();
    if (mutate) mutate(tree);
    writeTree(root, tree);
    let errors = [];
    try {
      errors = checkGitOpsHosts(root, options).errors;
    } catch (error) {
      errors = [error.message];
    }
    const rejected = errors.length > 0;
    if (rejected !== expectReject) {
      fail(`self-test ${name}: expected ${expectReject ? 'rejection' : 'acceptance'}, got ${JSON.stringify(errors)}`);
    }
    if (expectReject) rejections += 1;
    cases.push(name);
    fs.rmSync(root, { recursive: true, force: true });
  };

  run('baseline', null, false);
  run('missing-canonical-host', (tree) => {
    tree['environments/staging/nession/patch-ingress.yaml'] =
      tree['environments/staging/nession/patch-ingress.yaml']
        .replace('staging-nession.bestnathan.top', 'staging.nession.bestnathan.top');
  }, true);
  run('multi-label-canonical', (tree) => {
    tree['base/nession/ingress-agent.yaml'] =
      tree['base/nession/ingress-agent.yaml']
        .replace('agent-nession.bestnathan.top', 'agent.nession.bestnathan.top');
  }, true);
  run('wrong-backend-port', (tree) => {
    tree['base/nession/ingress-ui.yaml'] =
      tree['base/nession/ingress-ui.yaml'].replace('number: 80', 'number: 8080');
  }, true);
  run('wrong-backend-service', (tree) => {
    tree['environments/staging/nession/patch-ingress.yaml'] =
      tree['environments/staging/nession/patch-ingress.yaml']
        .replace('name: nession-server', 'name: nession-server-staging');
  }, true);
  run('nhome-local-removed', (tree) => {
    tree['base/nession/ingress-server.yaml'] =
      tree['base/nession/ingress-server.yaml']
        .replace(/    - host: nession\.nhome\.local\n(?:.*\n)*?                  number: 10080\n/, '');
  }, true);
  run('foreign-zone-host', (tree) => {
    tree['base/nession/ingress-server.yaml'] =
      tree['base/nession/ingress-server.yaml']
        .replace('nession.bestnathan.top', 'nession.evil.example');
  }, true);
  run('domain-annotation-mismatch', (tree) => {
    tree['base/nession/ingress-ui.yaml'] =
      tree['base/nession/ingress-ui.yaml']
        .replace('higress.io/domain: "ui.nession.nhome.local ui.nession.bestnathan.top ui-nession.bestnathan.top"',
          'higress.io/domain: "ui.nession.nhome.local"');
  }, true);
  run('production-mcp-enrolled', (tree) => {
    tree['environments/production/mcp/kustomization.yaml'] =
      tree['environments/production/mcp/kustomization.yaml'].replace('- service.yaml', '- service.yaml\n- ingress.yaml');
  }, true);
  const authorized = { productionMcp: { enabled: true, approved: true } };
  const enrollment = (tree) => {
    tree['environments/production/mcp/kustomization.yaml'] =
      tree['environments/production/mcp/kustomization.yaml'].replace('- service.yaml', '- service.yaml\n- ingress.yaml');
    tree['environments/production/mcp/ingress.yaml'] = productionMcpIngressYaml();
  };
  run('production-mcp-approved-dormant', null, false, authorized);
  run('production-mcp-approved-enrolled', enrollment, false, authorized);
  run('production-mcp-enabled-unapproved', null, true,
    { productionMcp: { enabled: true, approved: false } });
  run('production-mcp-approved-enrolled-tls', (tree) => {
    enrollment(tree);
    tree['environments/production/mcp/ingress.yaml'] =
      tree['environments/production/mcp/ingress.yaml'].replace(
        'spec:\n  ingressClassName',
        'spec:\n  tls:\n    - hosts:\n        - mcp-nession.bestnathan.top\n      secretName: legacy-tls\n  ingressClassName');
  }, true, authorized);
  run('production-mcp-approved-enrolled-redirect', (tree) => {
    enrollment(tree);
    tree['environments/production/mcp/ingress.yaml'] =
      tree['environments/production/mcp/ingress.yaml']
        .replace('    higress.io/ssl-redirect: "false"\n', '');
  }, true, authorized);
  run('production-mcp-approved-enrolled-timeout', (tree) => {
    enrollment(tree);
    tree['environments/production/mcp/ingress.yaml'] =
      tree['environments/production/mcp/ingress.yaml']
        .replace('higress.io/upstream-read-timeout: "86400"', 'higress.io/upstream-read-timeout: "60"');
  }, true, authorized);
  run('dormant-lane-mcp-created', (tree) => {
    tree['environments/preprod/mcp/kustomization.yaml'] = 'kind: Kustomization\n';
  }, true);
  run('staging-mcp-path-not-exact', (tree) => {
    tree['environments/staging/mcp/ingress.yaml'] =
      tree['environments/staging/mcp/ingress.yaml'].replace('pathType: Exact', 'pathType: Prefix');
  }, true);
  run('staging-mcp-oauth-exact-paths', (tree) => {
    const extra = [
      '/.well-known/oauth-protected-resource/mcp',
      '/.well-known/oauth-protected-resource',
      '/.well-known/oauth-authorization-server',
      '/oauth/authorize',
      '/oauth/token',
    ].map((p) => `          - path: ${p}
            pathType: Exact
            backend:
              service:
                name: nession-mcp-staging
                port:
                  number: 9090`).join('\n');
    tree['environments/staging/mcp/ingress.yaml'] =
      tree['environments/staging/mcp/ingress.yaml'].trimEnd() + '\n' + extra + '\n';
  }, false);
  run('staging-mcp-oauth-disallowed-path', (tree) => {
    tree['environments/staging/mcp/ingress.yaml'] =
      tree['environments/staging/mcp/ingress.yaml'].trimEnd() + `\n          - path: /userinfo
            pathType: Exact
            backend:
              service:
                name: nession-mcp-staging
                port:
                  number: 9090\n`;
  }, true);
  run('staging-mcp-oauth-duplicate-path', (tree) => {
    tree['environments/staging/mcp/ingress.yaml'] =
      tree['environments/staging/mcp/ingress.yaml'].trimEnd() + `\n          - path: /mcp
            pathType: Exact
            backend:
              service:
                name: nession-mcp-staging
                port:
                  number: 9090\n`;
  }, true);
  run('staging-mcp-missing-mcp-path', (tree) => {
    tree['environments/staging/mcp/ingress.yaml'] =
      tree['environments/staging/mcp/ingress.yaml'].replace('path: /mcp', 'path: /oauth/token');
  }, true);
  run('staging-mcp-ingress-unenrolled', (tree) => {
    tree['environments/staging/mcp/kustomization.yaml'] =
      tree['environments/staging/mcp/kustomization.yaml'].replace('- ingress.yaml\n', '');
  }, true);
  run('canary-absent', (tree) => {
    delete tree['environments/staging/mcp/ingress-canary.yaml'];
    tree['environments/staging/mcp/kustomization.yaml'] =
      tree['environments/staging/mcp/kustomization.yaml'].replace('- ingress-canary.yaml\n', '');
  }, false);
  run('canary-tls-block', (tree) => {
    tree['environments/staging/mcp/ingress-canary.yaml'] = mcpCanaryIngressYaml({ tls: true });
  }, true);
  run('canary-ssl-redirect-true', (tree) => {
    tree['environments/staging/mcp/ingress-canary.yaml'] = mcpCanaryIngressYaml({ sslRedirect: '"true"' });
  }, true);
  run('canary-ssl-redirect-absent', (tree) => {
    tree['environments/staging/mcp/ingress-canary.yaml'] =
      tree['environments/staging/mcp/ingress-canary.yaml'].replace('    higress.io/ssl-redirect: "false"\n', '');
  }, true);
  run('canary-host-not-reviewed', (tree) => {
    tree['environments/staging/mcp/ingress-canary.yaml'] =
      mcpCanaryIngressYaml({ host: 'staging-mcp-canary-nession.bestnathan.top' });
  }, true);
  run('canary-host-uses-legacy-host', (tree) => {
    tree['environments/staging/mcp/ingress-canary.yaml'] =
      mcpCanaryIngressYaml({ host: 'staging-mcp-nession.bestnathan.top' });
  }, true);
  run('canary-host-published', null, true, {
    registryHosts: new Set([STAGING_MCP_CANARY.host]),
  });
  run('canary-wrong-backend', (tree) => {
    tree['environments/staging/mcp/ingress-canary.yaml'] =
      mcpCanaryIngressYaml({ service: 'nession-mcp-production' });
  }, true);
  run('canary-prefix-path', (tree) => {
    tree['environments/staging/mcp/ingress-canary.yaml'] = mcpCanaryIngressYaml({ pathType: 'Prefix' });
  }, true);
  run('canary-name-not-explicit', (tree) => {
    tree['environments/staging/mcp/ingress-canary.yaml'] = mcpCanaryIngressYaml({ name: 'nession-mcp-staging' });
  }, true);
  run('canary-not-enrolled', (tree) => {
    tree['environments/staging/mcp/kustomization.yaml'] =
      tree['environments/staging/mcp/kustomization.yaml'].replace('- ingress-canary.yaml\n', '');
  }, true);
  run('canary-enrolled-file-missing', (tree) => {
    delete tree['environments/staging/mcp/ingress-canary.yaml'];
  }, true);
  run('missing-canonical-https-origin', (tree) => {
    tree['environments/staging/nession/patch-server-env.yaml'] =
      tree['environments/staging/nession/patch-server-env.yaml']
        .replace('https://staging-ui-nession.bestnathan.top', 'https://staging.ui.nession.bestnathan.top');
  }, true);
  run('cleartext-canonical-origin', (tree) => {
    tree['environments/production/nession/patch-server-env.yaml'] =
      tree['environments/production/nession/patch-server-env.yaml']
        .replace('https://ui-nession.bestnathan.top', 'http://ui-nession.bestnathan.top');
  }, true);
  run('nhome-local-origin-dropped', (tree) => {
    tree['environments/staging/nession/patch-server-env.yaml'] =
      tree['environments/staging/nession/patch-server-env.yaml']
        .replace('http://staging.nession.nhome.local,', '');
  }, true);
  run('missing-canonical-wss-advertise', (tree) => {
    tree['environments/staging/nession/patch-agent-env.yaml'] =
      tree['environments/staging/nession/patch-agent-env.yaml']
        .replace('wss://staging-agent-nession.bestnathan.top/ws', 'wss://staging.agent.nession.bestnathan.top/ws');
  }, true);
  run('nhome-local-connect-url-changed', (tree) => {
    tree['base/nession/deployment-agent.yaml'] =
      tree['base/nession/deployment-agent.yaml']
        .replace('ws://agent.nession.nhome.local/ws', 'wss://agent-nession.bestnathan.top/ws');
  }, true);

  fs.rmSync(os, { recursive: true, force: true });
  return `gitops-host-contract self-test: ${cases.length} cases proven ` +
    `(${cases.length - rejections} accepted, ${rejections} regressions rejected)`;
}

// ---------------------------------------------------------------------------
// CLI.
// ---------------------------------------------------------------------------
function main() {
  const args = process.argv.slice(2);
  if (args.includes('--self-test')) {
    console.log(selfTest());
    return;
  }
  let root = null;
  for (let index = 0; index < args.length; index += 1) {
    if (args[index] === '--root') {
      root = args[index + 1];
      index += 1;
    } else {
      fail('unknown argument: ' + args[index]);
    }
  }
  if (!root) fail('usage: gitops-host-contract.mjs --root <gitops-checkout> | --self-test');
  const result = checkGitOpsHosts(root, { productionMcp: productionMcpActivation() });
  for (const line of result.lines) console.log(line);
  if (result.errors.length) {
    for (const error of result.errors) console.error('gitops-host-contract: ' + error);
    process.exitCode = 1;
    return;
  }
  console.log('gitops-host-contract: ' + result.environments.length +
    ' environments render canonical single-label hosts, preserved nhome.local, ' +
    'MCP activation matches the reviewed registry/approval state, ' +
    'and any MCP HTTP canary inert');
}

if (import.meta.url === 'file://' + process.argv[1]) {
  try {
    main();
  } catch (error) {
    console.error('gitops-host-contract: ' + (error instanceof Error ? error.message : error));
    process.exitCode = 1;
  }
}
