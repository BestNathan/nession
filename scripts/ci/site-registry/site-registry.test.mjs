#!/usr/bin/env node
// Deterministic contract tests for the reviewed site registry (#4589 SC-01,
// parts of SC-03/SC-04/SC-05). Negative fixtures prove each rejection.
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  loadRegistry, validateRegistry, validateApprovals, findApproval,
  expectedHostLabel, renderLanPlan, renderPublicPlan, compareGitops,
  lanApplyReadiness, parseIngressDocuments, parseKustomizationResources,
  canonicalJson, sha256Hex, registryHash, hashObservedState,
  buildPlanReceipt, verifyPlanReceipt, validateGatewayIpv4,
  SENSITIVE_OPERATIONS, ZONE
} from './site-registry.mjs';

const loaded = loadRegistry();
const registry = loaded.registry;
const gateway = '192.168.2.10';
const sourceSha = '1'.repeat(40);
const gitopsRevision = '2'.repeat(40);

function clone(value) {
  return structuredClone(value);
}

function ingressDoc({ name, rules }) {
  const lines = [
    'apiVersion: networking.k8s.io/v1',
    'kind: Ingress',
    'metadata:',
    '  name: ' + name,
    '  annotations:',
    '    higress.io/domain: "' + rules.map(rule => rule.host).join(' ') + '"',
    'spec:',
    '  ingressClassName: higress',
    '  rules:'
  ];
  for (const rule of rules) {
    lines.push('    - host: ' + rule.host, '      http:', '        paths:');
    for (const route of rule.paths ?? [rule]) {
      lines.push(
        '          - path: ' + (route.path ?? '/'),
        '            pathType: ' + (route.pathType ?? 'Prefix'),
        '            backend:',
        '              service:',
        '                name: ' + (route.backend ?? rule.backend),
        '                port:',
        '                  number: ' + (route.port ?? rule.port)
      );
    }
  }
  return lines.join('\n') + '\n';
}

function rule(host, backend, port, extra = {}) {
  return { host, backend, port, ...extra };
}

function kustomization(resources) {
  return 'apiVersion: kustomize.config.k8s.io/v1beta1\nkind: Kustomization\nresources:\n' +
    resources.map(entry => '- ' + entry).join('\n') + '\n';
}

const mcpPaths = [
  '/mcp',
  '/.well-known/oauth-protected-resource/mcp',
  '/.well-known/oauth-protected-resource',
  '/.well-known/oauth-authorization-server',
  '/oauth/authorize',
  '/oauth/token'
].map(path => ({ path, pathType: 'Exact' }));

// Current pre-migration GitOps shape: nested legacy bestnathan.top hosts plus
// preserved nhome.local rules; production keeps the unsuffixed base hosts.
function legacyGitopsFiles() {
  const files = {};
  const nested = {
    staging: 'staging', 'staging-01': 'staging-01', preprod: 'preprod'
  };
  for (const [env, prefix] of Object.entries(nested)) {
    const path = 'environments/' + env + '/nession/patch-ingress.yaml';
    files[path] = ['staging-server', 'staging-agent', 'staging-ui'].map((_, index) => {
      const service = ['server', 'agent', 'ui'][index];
      const port = service === 'ui' ? 80 : 10080;
      const localPrefix = service === 'server' ? '' : service + '.';
      return ingressDoc({
        name: 'nession-' + service,
        rules: [
          rule(prefix + '.' + localPrefix + 'nession.nhome.local', 'nession-' + service, port),
          rule(prefix + '.' + localPrefix + 'nession.bestnathan.top', 'nession-' + service, port)
        ]
      });
    }).join('---\n');
  }
  files['base/nession/ingress-server.yaml'] = ingressDoc({
    name: 'nession-server',
    rules: [
      rule('nession.nhome.local', 'nession-server', 10080),
      rule('nession.bestnathan.top', 'nession-server', 10080)
    ]
  });
  files['base/nession/ingress-agent.yaml'] = ingressDoc({
    name: 'nession-agent',
    rules: [
      rule('agent.nession.nhome.local', 'nession-agent', 10080),
      rule('agent.nession.bestnathan.top', 'nession-agent', 10080)
    ]
  });
  files['base/nession/ingress-ui.yaml'] = ingressDoc({
    name: 'nession-ui',
    rules: [
      rule('ui.nession.nhome.local', 'nession-ui', 80),
      rule('ui.nession.bestnathan.top', 'nession-ui', 80)
    ]
  });
  files['environments/staging/mcp/ingress.yaml'] = ingressDoc({
    name: 'nession-mcp-staging',
    rules: [rule('staging-mcp-nession.bestnathan.top', 'nession-mcp-staging', 9090,
      { paths: mcpPaths })]
  });
  files['environments/staging/mcp/kustomization.yaml'] =
    kustomization(['deployment.yaml', 'service.yaml', 'ingress.yaml']);
  files['environments/production/mcp/ingress.yaml'] = ingressDoc({
    name: 'nession-mcp-production',
    rules: [rule('mcp-nession.bestnathan.top', 'nession-mcp-production', 9090,
      { paths: mcpPaths })]
  });
  files['environments/production/mcp/kustomization.yaml'] =
    kustomization(['deployment.yaml', 'service.yaml', 'ingress.yaml']);
  return files;
}

// Post-#4588 canonical shape used to prove the migration target comparison.
function canonicalGitopsFiles() {
  const files = legacyGitopsFiles();
  for (const site of registry.sites) {
    if (!site.legacyFqdn) continue;
    const text = files[site.gitops.path];
    files[site.gitops.path] = text.replaceAll(site.legacyFqdn, site.fqdn);
  }
  return files;
}

test('checked-in registry validates and freezes the reviewed contract', () => {
  assert.equal(registry.sites.length, 14);
  assert.deepEqual(registry.publicAllowlist, ['staging-mcp', 'production-mcp']);
  assert.equal(registry.zone, ZONE);
  assert.equal(loaded.registryHash, registryHash(registry));
  assert.equal(loaded.registryHash, sha256Hex(canonicalJson(registry)));
  for (const site of registry.sites) {
    assert.equal(site.fqdn, expectedHostLabel(site.environment, site.service) + '.' + ZONE);
    assert.equal(site.visibility === 'public', site.service === 'mcp');
  }
  assert.equal(registry.sites.find(site => site.id === 'production-mcp').enabled, true);
  assert.equal(registry.sites.find(site => site.id === 'staging-mcp').enabled, true);
});

test('naming formula omits production env and server service prefix only', () => {
  assert.equal(expectedHostLabel('production', 'server'), 'nession');
  assert.equal(expectedHostLabel('production', 'agent'), 'agent-nession');
  assert.equal(expectedHostLabel('production', 'ui'), 'ui-nession');
  assert.equal(expectedHostLabel('production', 'mcp'), 'mcp-nession');
  assert.equal(expectedHostLabel('staging', 'server'), 'staging-nession');
  assert.equal(expectedHostLabel('staging', 'mcp'), 'staging-mcp-nession');
  assert.equal(expectedHostLabel('staging-01', 'agent'), 'staging-01-agent-nession');
  assert.equal(expectedHostLabel('preprod', 'ui'), 'preprod-ui-nession');
});

test('validator rejects duplicate, invalid, unknown and public non-MCP declarations', () => {
  const mutations = [
    ['duplicate-site-id', data => { data.sites.push(clone(data.sites[0])); }],
    ['duplicate-hostname', data => { data.sites[1].legacyFqdn = data.sites[0].legacyFqdn; }],
    ['site-fqdn-naming', data => {
      data.sites[0].fqdn = 'staging.nession.bestnathan.top';
      data.sites[0].legacyFqdn = null;
    }],
    ['unknown-environment', data => { data.sites[0].environment = 'qa'; }],
    ['unknown-service', data => { data.sites[0].service = 'gateway'; }],
    ['public-non-mcp', data => {
      data.sites[0].visibility = 'public';
      data.publicAllowlist.push('staging-server');
    }],
    ['public-not-allowlisted', data => { data.sites[3].visibility = 'public'; data.publicAllowlist.length = 0; }],
    ['allowlist-private-site', data => { data.publicAllowlist.push('staging-server'); }],
    ['backend-identity', data => { data.sites[0].backend.service = 'other-server'; }],
    ['backend-port', data => { data.sites[0].backend.port = 9999; }],
    ['route-policy', data => { data.sites[3].route = { path: '/', pathType: 'Prefix' }; }],
    ['lan-dns-ref', data => { data.sites[0].lanDns = '192.168.2.10'; }],
    ['private-public-fields', data => { data.sites[0].publicOrigin = 'CLOUDFLARE_ORIGIN_IPV4'; }],
    ['ownership-marker', data => { data.sites[3].ownershipMarker = 'managed-by:someone-else'; }],
    ['site-id-identity', data => { data.sites[0].id = 'staging-web'; }],
    ['site-fqdn-naming', data => { data.sites[0].fqdn = 'staging-web-nession.bestnathan.top'; }],
    ['legacy-fqdn', data => { data.sites[0].legacyFqdn = data.sites[0].fqdn; }],
    ['registry-zone', data => { data.zone = 'example.com'; }],
    ['enabled-flag', data => { data.sites[0].enabled = 'yes'; }],
    ['gitops-ref', data => { data.sites[0].gitops.path = '../escape.yaml'; }]
  ];
  for (const [invariant, mutate] of mutations) {
    const data = clone(registry);
    mutate(data);
    assert.throws(() => validateRegistry(data), new RegExp(invariant), invariant);
  }
  assert.throws(() => validateRegistry(null), /registry-object/);
  assert.throws(() => validateRegistry({ ...clone(registry), version: 2 }), /registry-version/);
});

test('LAN plan renders exactly one canonical host per enabled site with the fixed gateway', () => {
  const plan = renderLanPlan(registry, gateway);
  const enabled = registry.sites.filter(site => site.enabled);
  assert.equal(plan.length, enabled.length);
  assert.deepEqual(plan.map(entry => entry.domain),
    enabled.map(site => site.fqdn).sort());
  assert.ok(plan.every(entry => entry.answer === gateway && entry.answerRef === 'LAN_GATEWAY_IP'));
  assert.ok(plan.some(entry => entry.domain === 'mcp-nession.bestnathan.top'));
  assert.ok(plan.some(entry => entry.domain === 'staging-mcp-nession.bestnathan.top'));
  assert.ok(!plan.some(entry => entry.domain.includes('.nession.bestnathan.top')));
  for (const invalid of ['', '8.8.4.4', '127.0.0.1', '169.254.1.1', '100.64.0.1', '2001:db8::1', '172.32.0.1']) {
    assert.throws(() => validateGatewayIpv4(invalid), /LAN_GATEWAY_IP/, invalid);
  }
  assert.equal(validateGatewayIpv4('10.1.2.3'), '10.1.2.3');
  assert.equal(validateGatewayIpv4('172.16.0.1'), '172.16.0.1');
  assert.throws(() => renderLanPlan(registry, '8.8.4.4'), /RFC1918/);
});

test('public plan maps only approved enabled MCP sites', () => {
  const plan = renderPublicPlan(registry);
  assert.deepEqual(plan.map(entry => entry.site), ['production-mcp', 'staging-mcp']);
  const staging = plan.find(entry => entry.site === 'staging-mcp');
  assert.equal(staging.hostname, 'staging-mcp-nession.bestnathan.top');
  assert.equal(staging.proxied, true);
  assert.equal(staging.comment, 'managed-by:nession:site=staging-mcp:issue=3963');
  const production = plan.find(entry => entry.site === 'production-mcp');
  assert.equal(production.hostname, 'mcp-nession.bestnathan.top');
  assert.equal(production.comment, 'managed-by:nession:site=production-mcp:issue=4589');
  const dormant = clone(registry);
  dormant.sites.find(site => site.id === 'production-mcp').enabled = false;
  assert.deepEqual(renderPublicPlan(dormant).map(entry => entry.site), ['staging-mcp']);
});

test('render comparison accepts reviewed legacy hosts during migration and preserves nhome.local', () => {
  const report = compareGitops(registry, legacyGitopsFiles());
  assert.equal(report.ok, true);
  assert.deepEqual(report.unknownHosts, []);
  const byId = Object.fromEntries(report.sites.map(site => [site.id, site.status]));
  assert.equal(byId['production-server'], 'canonical');
  assert.equal(byId['staging-mcp'], 'canonical');
  assert.equal(byId['production-mcp'], 'canonical');
  assert.equal(byId['staging-server'], 'legacy');
  assert.equal(byId['production-agent'], 'legacy');
  assert.equal(byId['preprod-ui'], 'legacy');
  assert.ok(report.preservedLocalHosts.includes('nession.nhome.local'));
  assert.ok(report.preservedLocalHosts.includes('staging.agent.nession.nhome.local'));
  assert.equal(lanApplyReadiness(report, 'staging-server'), false);
  assert.equal(lanApplyReadiness(report, 'staging-mcp'), true);
  const migrated = compareGitops(registry, canonicalGitopsFiles());
  assert.equal(migrated.ok, true);
  assert.ok(migrated.sites.every(site => site.status === 'canonical'));
  assert.equal(lanApplyReadiness(migrated, 'staging-server'), true);
});

test('render comparison fails closed on unknown hosts, wrong identity and enrollment drift', () => {
  const files = legacyGitopsFiles();
  const extra = clone(files);
  extra['base/nession/ingress-ui.yaml'] += '---\n' + ingressDoc({
    name: 'rogue-ingress',
    rules: [rule('evil.bestnathan.top', 'nession-ui', 80)]
  });
  const unknown = compareGitops(registry, extra);
  assert.equal(unknown.ok, false);
  assert.deepEqual(unknown.unknownHosts, ['evil.bestnathan.top']);

  const wrongBackend = legacyGitopsFiles();
  wrongBackend['environments/staging/nession/patch-ingress.yaml'] =
    wrongBackend['environments/staging/nession/patch-ingress.yaml']
      .replaceAll('name: nession-server\n                port:\n                  number: 10080',
        'name: other-server\n                port:\n                  number: 10080');
  const backendReport = compareGitops(registry, wrongBackend);
  assert.equal(backendReport.sites.find(site => site.id === 'staging-server').status, 'mismatch');

  const drift = legacyGitopsFiles();
  drift['environments/staging/mcp/kustomization.yaml'] = kustomization(['deployment.yaml', 'service.yaml']);
  const driftReport = compareGitops(registry, drift);
  assert.equal(driftReport.ok, false);
  assert.equal(driftReport.sites.find(site => site.id === 'staging-mcp').status, 'enrollment-drift');

  const missing = legacyGitopsFiles();
  delete missing['environments/preprod/nession/patch-ingress.yaml'];
  const missingReport = compareGitops(registry, missing);
  assert.equal(missingReport.sites.find(site => site.id === 'preprod-server').status, 'missing');

  const wildcard = legacyGitopsFiles();
  wildcard['base/nession/ingress-ui.yaml'] = ingressDoc({
    name: 'nession-ui',
    rules: [rule('*.bestnathan.top', 'nession-ui', 80)]
  });
  assert.equal(compareGitops(registry, wildcard).ok, false);

  const malformed = legacyGitopsFiles();
  malformed['base/nession/ingress-server.yaml'] =
    'kind: Ingress\nmetadata:\n  name: nession-server\nspec:\n  rules:\n    - host: nession.bestnathan.top\n';
  assert.throws(() => compareGitops(registry, malformed), /Unsupported ingress structure/);
});

test('MCP comparison requires the entire reviewed exact ingress path set', () => {
  const file = 'environments/staging/mcp/ingress.yaml';
  const compare = paths => {
    const files = canonicalGitopsFiles();
    files[file] = ingressDoc({ name: 'nession-mcp-staging', rules: [
      rule('staging-mcp-nession.bestnathan.top', 'nession-mcp-staging', 9090, { paths })
    ] });
    return compareGitops(registry, files);
  };
  assert.equal(compare([...mcpPaths].reverse()).ok, true);
  const duplicateHost = canonicalGitopsFiles();
  duplicateHost[file] = ingressDoc({ name: 'nession-mcp-staging', rules: [
    rule('staging-mcp-nession.bestnathan.top', 'nession-mcp-staging', 9090, { paths: mcpPaths }),
    rule('staging-mcp-nession.bestnathan.top', 'nession-mcp-staging', 9090, { paths: mcpPaths })
  ] });
  assert.equal(compareGitops(registry, duplicateHost).ok, false);
  for (const paths of [
    mcpPaths.slice(1),
    [...mcpPaths, { path: '/unreviewed', pathType: 'Exact' }],
    [...mcpPaths.slice(1), mcpPaths[1]],
    [{ ...mcpPaths[0], pathType: 'Prefix' }, ...mcpPaths.slice(1)],
    [{ ...mcpPaths[0], backend: 'unreviewed-backend' }, ...mcpPaths.slice(1)],
    [{ ...mcpPaths[0], port: 9091 }, ...mcpPaths.slice(1)]
  ]) {
    assert.equal(compare(paths).ok, false);
  }
});

test('strict ingress and kustomization readers reject incomplete structures', () => {
  assert.throws(() => parseIngressDocuments('kind: Ingress\nmetadata: {}\n'), /metadata.name/);
  assert.throws(() => parseIngressDocuments(
    'kind: Ingress\nmetadata:\n  name: x\nspec:\n  rules: []\n'), /no rules/);
  assert.deepEqual(parseKustomizationResources(kustomization(['a.yaml', 'b.yaml'])), ['a.yaml', 'b.yaml']);
  assert.deepEqual(parseKustomizationResources('kind: Kustomization\n'), []);
  assert.throws(() => parseKustomizationResources(null), /readback missing/);
});

test('approvals require reviewed identity, scope and registry binding', () => {
  const approvals = loaded.approvals;
  const lineage = findApproval(approvals, {
    site: 'staging-mcp', operation: 'public-activate', registryHash: loaded.registryHash,
    scope: { fqdn: 'staging-mcp-nession.bestnathan.top', visibility: 'public', originRef: 'CLOUDFLARE_ORIGIN_IPV4' }
  });
  assert.equal(lineage.id, 'lineage-staging-mcp-public-3963');
  assert.equal(findApproval(approvals, {
    site: 'production-mcp', operation: 'public-activate', registryHash: loaded.registryHash,
    scope: { fqdn: 'mcp-nession.bestnathan.top', visibility: 'public', originRef: 'CLOUDFLARE_ORIGIN_IPV4' }
  }).id, 'production-mcp-public-activate-4751');
  assert.equal(findApproval(approvals, {
    site: 'production-mcp', operation: 'public-activate', registryHash: 'f'.repeat(64),
    scope: { fqdn: 'mcp-nession.bestnathan.top' }
  }), null, 'a registry change must invalidate the production activation approval');
  assert.equal(findApproval(approvals, {
    site: 'staging-mcp', operation: 'delete', registryHash: loaded.registryHash,
    scope: { fqdn: 'staging-mcp-nession.bestnathan.top' }
  }), null);
  assert.equal(findApproval(approvals, {
    site: 'staging-mcp', operation: 'public-activate', registryHash: loaded.registryHash,
    scope: { fqdn: 'other.bestnathan.top' }
  }), null);

  const fresh = {
    version: 1, issue: 4589,
    approvals: [{
      id: 'approve-production-mcp-public', site: 'production-mcp', operation: 'public-activate',
      scope: { fqdn: 'mcp-nession.bestnathan.top', visibility: 'public', originRef: 'CLOUDFLARE_ORIGIN_IPV4' },
      issue: 4589, approvedBy: 'operator', approvedAt: '2026-11-27',
      registryHash: loaded.registryHash
    }]
  };
  validateApprovals(fresh, registry);
  assert.equal(findApproval(fresh, {
    site: 'production-mcp', operation: 'public-activate', registryHash: loaded.registryHash,
    scope: { fqdn: 'mcp-nession.bestnathan.top', visibility: 'public', originRef: 'CLOUDFLARE_ORIGIN_IPV4' }
  }).id, 'approve-production-mcp-public');
  assert.equal(findApproval(fresh, {
    site: 'production-mcp', operation: 'public-activate', registryHash: 'f'.repeat(64),
    scope: { fqdn: 'mcp-nession.bestnathan.top' }
  }), null, 'registry change must invalidate a prior approval binding');

  const bad = [
    ['approval-unknown-site', entry => { entry.site = 'ghost'; }],
    ['approval-operation', entry => { entry.operation = 'force'; }],
    ['approval-scope-fqdn', entry => { entry.scope.fqdn = 'elsewhere.bestnathan.top'; }],
    ['approval-approver', entry => { delete entry.approvedBy; }],
    ['approval-date', entry => { entry.approvedAt = 'yesterday'; }],
    ['approval-registry-binding', entry => { entry.registryHash = 'short'; }]
  ];
  for (const [invariant, mutate] of bad) {
    const data = clone(fresh);
    mutate(data.approvals[0]);
    assert.throws(() => validateApprovals(data, registry), new RegExp(invariant), invariant);
  }
  assert.ok(SENSITIVE_OPERATIONS.includes('delete'));
  assert.ok(SENSITIVE_OPERATIONS.includes('origin-change'));
});

test('plan receipts bind exact revisions and never carry secret values', () => {
  const secretIp = '203.0.113.77';
  const token = 'super-secret-provider-token-value';
  const observedState = { records: [{ id: 'a', content: secretIp }], auth: token };
  const desiredState = { hostname: 'staging-mcp-nession.bestnathan.top', content: secretIp };
  const receipt = buildPlanReceipt({
    provider: 'cloudflare', mode: 'plan', environment: 'staging', site: 'staging-mcp',
    sourceSha, gitopsRevision, registryHash: loaded.registryHash,
    operations: [{ site: 'staging-mcp', kind: 'noop' }],
    observedState, desiredState, runId: '123', runAttempt: '1'
  });
  const serialized = JSON.stringify(receipt);
  assert.ok(!serialized.includes(secretIp));
  assert.ok(!serialized.includes(token));
  assert.equal(receipt.receipt, 'NESSION_SITE_PLAN_V1');
  const context = {
    provider: 'cloudflare', environment: 'staging', site: 'staging-mcp',
    sourceSha, gitopsRevision, registryHash: loaded.registryHash,
    observedState, desiredState
  };
  assert.equal(verifyPlanReceipt(receipt, context), true);
  assert.throws(() => verifyPlanReceipt(receipt, {
    ...context, observedState: { records: [{ id: 'a', content: '198.51.100.9' }], auth: token }
  }), /provider state changed since plan/);
  assert.throws(() => verifyPlanReceipt(receipt, {
    ...context, desiredState: { hostname: 'staging-mcp-nession.bestnathan.top', content: '198.51.100.9' }
  }), /desired state changed since plan/);
  assert.throws(() => verifyPlanReceipt(receipt, { ...context, sourceSha: '3'.repeat(40) }), /source SHA changed/);
  assert.throws(() => verifyPlanReceipt(receipt, { ...context, gitopsRevision: '4'.repeat(40) }), /GitOps revision changed/);
  assert.throws(() => verifyPlanReceipt(receipt, { ...context, registryHash: '5'.repeat(64) }), /registry changed/);
  assert.throws(() => verifyPlanReceipt(receipt, { ...context, environment: 'production' }), /environment identity/);
  assert.throws(() => verifyPlanReceipt(receipt, { ...context, site: 'production-mcp' }), /site identity/);
  assert.throws(() => verifyPlanReceipt(receipt, { ...context, provider: 'adguard' }), /provider identity/);
  assert.throws(() => verifyPlanReceipt(null, context), /missing plan receipt/);
  assert.throws(() => buildPlanReceipt({
    provider: 'cloudflare', mode: 'plan', environment: 'staging', site: 'staging-mcp',
    sourceSha: 'short', gitopsRevision, registryHash: loaded.registryHash,
    operations: [], observedState: {}, desiredState: {}
  }), /exact 40-hex source SHA/);
  assert.equal(hashObservedState('x', { a: 1, b: 2 }), hashObservedState('x', { b: 2, a: 1 }));
});

test('canonical JSON hashing is key-order independent', () => {
  assert.equal(canonicalJson({ b: 1, a: { d: 2, c: [3, 4] } }),
    canonicalJson({ a: { c: [3, 4], d: 2 }, b: 1 }));
  assert.notEqual(sha256Hex(canonicalJson({ a: 1 })), sha256Hex(canonicalJson({ a: 2 })));
});

test('credential-free Staging preflight selects the active exact MCP paths only', async () => {
  const {discoverStagingApplication} = await import('./staging-application-preflight.mjs');
  const site = registry.sites.find(entry => entry.id === 'staging-mcp');
  const paths = ['/mcp', '/.well-known/oauth-protected-resource/mcp', '/.well-known/oauth-authorization-server'];
  const documents = {
    [site.gitops.kustomization]: 'kind: Kustomization\nresources:\n- ingress.yaml\n',
    [site.gitops.path]: [
      'kind: Ingress', 'metadata:', '  name: ' + site.gitops.ingress,
      'spec:', '  rules:', '    - host: ' + site.fqdn, '      http:', '        paths:',
      ...paths.flatMap(path => [
        '          - path: ' + path, '            pathType: Exact',
        '            backend:', '              service:',
        '                name: ' + site.backend.service, '                port:',
        '                  number: ' + site.backend.port,
      ]),
    ].join('\n'),
  };
  const discover = (input = documents, config = registry) =>
    discoverStagingApplication({registry: config, readGitOpsFile: file => input[file]});
  assert.deepEqual(discover(), {site: site.id, origin: 'https://' + site.fqdn, resourcePath: '/mcp'});
  assert.throws(() => discover({...documents, [site.gitops.kustomization]: 'kind: Kustomization\nresources:\n- deployment.yaml\n'}), /dormant/);
  assert.throws(() => discover({...documents, [site.gitops.path]: documents[site.gitops.path]
    .replace('pathType: Exact', 'pathType: Prefix')}));
  assert.throws(() => discover({...documents, [site.gitops.path]: documents[site.gitops.path]
    .replace('name: nession-mcp-staging', 'name: unexpected')}));
  assert.throws(() => discover(documents, {...registry, publicAllowlist: ['production-mcp']}), /approved public Staging/);
});

test('public Staging probe refuses false discovery, open access, and redirect following', async () => {
  const {probeStagingApplication} = await import('./staging-application-preflight.mjs');
  const site = registry.sites.find(entry => entry.id === 'staging-mcp');
  const origin = 'https://' + site.fqdn;
  const route = {site: site.id, origin, resourcePath: '/mcp'};
  const protectedResource = '/.well-known/oauth-protected-resource/mcp';
  const metadata = {
    resource: origin + '/mcp', authorization_servers: [origin],
    bearer_methods_supported: ['header'], scopes_supported: ['nession:mcp'],
  };
  const responses = (overrides = {}) => async (url, options) => {
    assert.equal(new URL(url).origin, origin);
    assert.equal(options.redirect, 'error');
    assert.ok(options.signal instanceof AbortSignal);
    assert.ok(!('authorization' in (options.headers ?? {})));
    if (url.endsWith(protectedResource)) return Response.json({...metadata, ...overrides.metadata});
    if (url.endsWith('/.well-known/oauth-authorization-server')) return Response.json({
      issuer: origin, authorization_endpoint: origin + '/oauth/authorize',
      token_endpoint: origin + '/oauth/token', code_challenge_methods_supported: ['S256'],
      scopes_supported: ['nession:mcp'], ...overrides.issuer,
    });
    assert.equal(url, origin + '/mcp');
    assert.equal(options.method, 'POST');
    assert.equal(JSON.parse(options.body).method, 'tools/list');
    return new Response(null, {status: overrides.status ?? 401,
      headers: {'www-authenticate': 'Bearer resource_metadata="' + origin + protectedResource + '"'}});
  };
  assert.equal((await probeStagingApplication(route, responses())).unauthenticated_tools_list, 401);
  await assert.rejects(probeStagingApplication(route, responses({metadata: {resource: 'https://other.test/mcp'}})),
    /resource metadata binding differs/);
  await assert.rejects(probeStagingApplication(route, responses({issuer: {code_challenge_methods_supported: ['plain']}})),
    /authorization metadata binding differs/);
  await assert.rejects(probeStagingApplication(route, responses({status: 200})), /unauthenticated MCP response/);
});

test('authorized Staging catalog read sends a fixed stateless request and returns only assertions', async () => {
  const {probeAuthenticatedStagingCatalog} = await import('./staging-application-preflight.mjs');
  const site = registry.sites.find(entry => entry.id === 'staging-mcp');
  const route = {site: site.id, origin: 'https://' + site.fqdn, resourcePath: '/mcp'};
  const bearer = 'fixture-only-staging-token';
  const request = async (url, options) => {
    assert.equal(url, route.origin + '/mcp');
    assert.equal(options.method, 'POST');
    assert.equal(options.redirect, 'error');
    assert.equal(options.headers.authorization, 'Bearer ' + bearer);
    assert.equal(options.headers.accept, 'application/json, text/event-stream');
    assert.equal(JSON.parse(options.body).method, 'tools/list');
    return Response.json({jsonrpc: '2.0', id: 2, result: {
      tools: [{name: 'nession_server_list_agents', description: 'do not retain'}],
    }});
  };
  assert.deepEqual(await probeAuthenticatedStagingCatalog(route, bearer, request), {
    authenticated_tools_list: 200, expected_read_tool_present: true, client_credentials_used: true,
  });
  const eventStream = async () => new Response(
    'data: {"jsonrpc":"2.0","id":1,"result":{}}\n\n' +
    'data: {"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"nession_server_list_agents"}]}}\n\n',
    {headers: {'content-type': 'text/event-stream'}});
  assert.equal((await probeAuthenticatedStagingCatalog(route, bearer, eventStream)).authenticated_tools_list, 200);
  await assert.rejects(probeAuthenticatedStagingCatalog(route, bearer, async () =>
    new Response('must not reach logs', {status: 406})), /^Error: authenticated MCP catalog returned HTTP 406$/);
  const never = () => assert.fail('unexpected request');
  await assert.rejects(probeAuthenticatedStagingCatalog({...route, origin: 'https://example.test'}, bearer, never),
    /not approved Staging MCP/);
  await assert.rejects(probeAuthenticatedStagingCatalog(route, '', never), /credential binding unavailable/);
  await assert.rejects(probeAuthenticatedStagingCatalog(route, bearer, async () =>
    Response.json({jsonrpc: '2.0', id: 3, result: {tools: []}})), /missing its expected read capability/);
});

test('remote Case binding checks exact source, active contract, and data-only assertion', async () => {
  const {readStagingMcpCaseBinding} = await import('../../evidence/staging-mcp-case-binding.mjs');
  const text = [
    '## Success Criteria', '- [ ] SC-06 Read the authorized catalog', '',
    '## Acceptance Plan', '```yaml', 'acceptance:', '  SC-06:', '    when: deployed',
    '    environment: staging', '    method: case', '```', '',
    '## Acceptance Report', '| Criterion | Result | Evidence |', '|---|---|---|',
    '| SC-06 | Pending | Awaiting remote receipt |',
  ].join('\n');
  const manifest = [
    'schema_version: 1', 'issue: 42', 'criterion: SC-06', 'stage: post-merge',
    'runtime: remote-staging', 'verifiers:', '  - type: protocol', '    entry: assertion.json',
    'result_policy: all-pass',
  ].join('\n');
  const oid = index => index.toString(16).repeat(40);
  const dir = (path, index) => ({path, sha: oid(index), mode: '040000', type: 'tree'});
  const file = (path, index) => ({path, sha: oid(index), mode: '100644', type: 'blob'});
  const blob = (index, content) => ({sha: oid(index), encoding: 'base64', size: Buffer.byteLength(content),
    content: Buffer.from(content).toString('base64')});
  const prefix = '/repos/BestNathan/nession/';
  const readback = new Map([
    ['issues/42', {number: 42, state: 'open', body: text, labels: [{name: 'requirement'}]}],
    ['git/commits/' + sourceSha, {sha: sourceSha, tree: {sha: oid(2)}}],
    ...[
      [2, [dir('e2e', 3)]], [3, [dir('acceptance', 4)]], [4, [dir('cases', 5)]],
      [5, [dir('42', 6)]], [6, [dir('SC-06', 7)]],
      [7, [file('case.yaml', 8), file('assertion.json', 9)]],
    ].map(([index, tree]) => ['git/trees/' + oid(index), {sha: oid(index), truncated: false, tree}]),
    ['git/blobs/' + oid(8), blob(8, manifest)],
    ['git/blobs/' + oid(9), blob(9, '{"operation":"mcp-catalog"}')],
  ]);
  const verify = (changes = {}) => readStagingMcpCaseBinding({locator: '42/SC-06', target: sourceSha,
    runId: 124, get: async path => {
      assert.ok(path.startsWith(prefix));
      const key = path.slice(prefix.length);
      assert.ok(readback.has(key), 'unrecognized fixture read ' + key);
      return changes[key] ?? readback.get(key);
    }});
  const bound = await verify();
  assert.equal(bound.case_tree_sha, oid(7));
  assert.equal(bound.target_sha, sourceSha);
  assert.match(bound.contract_sha256, /^[a-f0-9]{64}$/);
  assert.equal(bound.operation, 'mcp-catalog');
  await assert.rejects(verify({'issues/42': {...readback.get('issues/42'),
    body: text.replace('environment: staging', 'environment: production')}}), /contract does not select/);
  await assert.rejects(verify({['git/trees/' + oid(6)]: {sha: oid(6), truncated: false, tree: []}}),
    /lacks the declared Case tree/);
  await assert.rejects(verify({['git/blobs/' + oid(9)]: blob(9, '{"operation":"mcp-catalog","url":"https://unapproved.invalid"}')}),
    /unsupported remote Staging assertion/);
});
