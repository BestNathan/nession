// Staging MCP application observation. A separate trusted workflow job can
// authorize a fixed read; the receipt still needs end-identity verification.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { pathToFileURL } from 'node:url';
import { STAGING_MCP_CATALOG_ASSERTION } from '../../../e2e/acceptance/contract/cases.mjs';
import { validateAttestation } from '../../deployment-identity-policy.mjs';
import { parseYamlDocuments } from '../../gitops-storage-contract.mjs';
import { loadRegistry } from './site-registry.mjs';

const RESOURCE_METADATA = '/.well-known/oauth-protected-resource/mcp';
const ISSUER_METADATA = '/.well-known/oauth-authorization-server';
const MAX_BODY = 8192;
const SHA = /^[a-f0-9]{40}$/;

export function discoverStagingApplication({registry, readGitOpsFile}) {
  const sites = registry.sites.filter(site =>
    site.environment === 'staging' && site.service === 'mcp' && site.enabled &&
    site.visibility === 'public' && registry.publicAllowlist.includes(site.id));
  assert.equal(sites.length, 1, 'require one approved public Staging MCP site');
  const [site] = sites;
  assert.equal(site.route.path, '/mcp');
  assert.equal(site.route.pathType, 'Exact');
  const declaration = parseYamlDocuments(readGitOpsFile(site.gitops.kustomization));
  assert.equal(declaration.length, 1, 'require one Staging MCP kustomization');
  assert.ok(declaration[0].resources?.includes('ingress.yaml'), 'Staging MCP ingress is dormant');
  const ingresses = parseYamlDocuments(readGitOpsFile(site.gitops.path)).filter(resource =>
    resource.kind === 'Ingress' && resource.metadata?.name === site.gitops.ingress);
  assert.equal(ingresses.length, 1, 'require one registered Staging MCP ingress');
  const rules = ingresses[0].spec?.rules?.filter(rule => rule.host === site.fqdn);
  assert.equal(rules?.length, 1, 'require exact Staging MCP host rule');
  for (const route of [site.route.path, RESOURCE_METADATA, ISSUER_METADATA]) {
    const paths = rules[0].http?.paths?.filter(entry => entry.path === route);
    assert.equal(paths?.length, 1, 'missing or ambiguous Staging MCP route ' + route);
    const [entry] = paths;
    assert.equal(entry.pathType, 'Exact');
    assert.equal(entry.backend?.service?.name, site.backend.service);
    assert.equal(entry.backend.service.port?.number, String(site.backend.port));
  }
  return {site: site.id, origin: 'https://' + site.fqdn, resourcePath: site.route.path};
}

class ProbeHttpStatus extends Error {
  constructor(label, status) {
    super(label + ' returned HTTP ' + status);
  }
}

async function readMetadata(response, label, {limit = MAX_BODY, eventId = null} = {}) {
  if (response.status !== 200) {
    await response.body?.cancel();
    throw new ProbeHttpStatus(label, response.status);
  }
  const contentType = response.headers.get('content-type')?.split(';')[0].trim().toLowerCase();
  const isEventStream = eventId !== null && contentType === 'text/event-stream';
  assert.ok(isEventStream || contentType === 'application/json', label + ' media type');
  const reader = response.body.getReader();
  let size = 0;
  let pending = '';
  const decoder = new TextDecoder();
  const chunks = [];
  try {
    for (;;) {
      const {done, value} = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > limit) throw Error(label + ' exceeds the response limit');
      if (!isEventStream) {
        chunks.push(value);
        continue;
      }
      pending += decoder.decode(value, {stream: true});
      const frames = pending.split(/\r?\n\r?\n/);
      pending = frames.pop();
      for (const frame of frames) {
        const data = frame.split(/\r?\n/).filter(line => line.startsWith('data:'))
          .map(line => line.slice(5).trimStart()).join('\n');
        if (!data) continue;
        let message;
        try { message = JSON.parse(data); } catch { continue; }
        if (message?.id === eventId) return message;
      }
    }
  } finally {
    await reader.cancel();
  }
  if (!isEventStream) {
    try { return JSON.parse(Buffer.concat(chunks).toString('utf8')); } catch { /* generic failure */ }
  }
  throw Error(label + ' did not contain the expected JSON response');
}

export async function probeStagingApplication(route, request = fetch) {
  const origin = route.origin;
  const resource = origin + route.resourcePath;
  const resourceMetadata = origin + RESOURCE_METADATA;
  const read = (url, options = {}) =>
    request(url, {...options, redirect: 'error', signal: AbortSignal.timeout(10000)});
  const [protectedResource, authorizationServer] = await Promise.all([
    read(resourceMetadata).then(response => readMetadata(response, 'protected resource metadata')),
    read(origin + ISSUER_METADATA).then(response => readMetadata(response, 'authorization metadata')),
  ]);
  // Error messages never include response fields or body bytes.
  assert.ok(protectedResource?.resource === resource &&
    Array.isArray(protectedResource.authorization_servers) &&
    protectedResource.authorization_servers.length === 1 &&
    protectedResource.authorization_servers[0] === origin &&
    protectedResource.bearer_methods_supported?.includes('header') &&
    protectedResource.scopes_supported?.includes('nession:mcp'), 'resource metadata binding differs');
  assert.ok(authorizationServer?.issuer === origin &&
    authorizationServer.authorization_endpoint === origin + '/oauth/authorize' &&
    authorizationServer.token_endpoint === origin + '/oauth/token' &&
    authorizationServer.code_challenge_methods_supported?.includes('S256') &&
    authorizationServer.scopes_supported?.includes('nession:mcp'), 'authorization metadata binding differs');
  const denied = await read(resource, {
    method: 'POST',
    headers: {'content-type': 'application/json', accept: 'application/json, text/event-stream'},
    body: JSON.stringify({jsonrpc: '2.0', id: 1, method: 'tools/list'}),
  });
  await denied.body?.cancel();
  assert.equal(denied.status, 401, 'unauthenticated MCP response');
  assert.ok(denied.headers.get('www-authenticate') === 'Bearer resource_metadata="' + resourceMetadata + '"',
    'unauthenticated MCP challenge links to a different resource');
  return {protected_resource_metadata: 200, authorization_server_metadata: 200,
    unauthenticated_tools_list: 401, client_credentials_used: false};
}

// Stateless protocol avoids an OAuth grant or legacy MCP session. Never
// return raw responses, tool definitions, identity details or request headers.
export async function probeAuthenticatedStagingCatalog(route, bearer, request = fetch) {
  const {registry} = loadRegistry();
  const site = registry.sites.find(entry => entry.id === route.site && entry.environment === 'staging' &&
    entry.service === 'mcp' && entry.enabled && entry.visibility === 'public' && registry.publicAllowlist.includes(entry.id));
  assert.ok(site && route.origin === 'https://' + site.fqdn && route.resourcePath === site.route.path,
    'credentialed route is not approved Staging MCP');
  assert.ok(typeof bearer === 'string' && /^[!-~]{16,512}$/.test(bearer), 'Staging MCP credential binding unavailable');
  const version = '2026-07-28';
  const response = await request(route.origin + route.resourcePath, {
    method: 'POST', redirect: 'error', signal: AbortSignal.timeout(10000),
    headers: {
      authorization: 'Bearer ' + bearer, 'content-type': 'application/json', accept: 'application/json, text/event-stream',
      'MCP-Protocol-Version': version, 'Mcp-Method': 'tools/list',
    },
    body: JSON.stringify({jsonrpc: '2.0', id: 2, method: 'tools/list', params: {_meta: {
      'io.modelcontextprotocol/protocolVersion': version,
      'io.modelcontextprotocol/clientInfo': {name: 'nession-staging-acceptance', version: '1'},
      'io.modelcontextprotocol/clientCapabilities': {},
    }}}),
  });
  const result = await readMetadata(response, 'authenticated MCP catalog', {limit: 1024 * 1024, eventId: 2});
  assert.ok(result?.jsonrpc === '2.0' && result.id === 2 && !result.error &&
    Array.isArray(result.result?.tools) &&
    result.result.tools.some(entry => entry?.name === 'nession_server_list_agents'),
  'authenticated MCP catalog is missing its expected read capability');
  return {authenticated_tools_list: 200, expected_read_tool_present: true, client_credentials_used: true};
}

function git(args) {
  return execFileSync('git', args, {
    encoding: 'utf8', maxBuffer: 1024 * 1024, timeout: 15000, stdio: ['ignore', 'pipe', 'ignore'],
  }).trim();
}

let phase = 'target and attestation validation';

async function main(attestationFile, receiptFile, caseBindingFile, demandFile) {
  assert.ok(attestationFile && receiptFile, 'usage: staging-application-preflight ATTESTATION OUTPUT');
  const run = process.env.GITHUB_RUN_ID;
  const attempt = process.env.GITHUB_RUN_ATTEMPT;
  assert.match(run ?? '', /^[1-9]\d*$/);
  assert.match(attempt ?? '', /^[1-9]\d*$/);
  assert.equal(process.env.GITHUB_REPOSITORY, 'BestNathan/nession');
  assert.equal(process.env.GITHUB_REF, 'refs/heads/main');
  const bytes = fs.readFileSync(attestationFile);
  assert.ok(bytes.length > 0 && bytes.length <= 65536, 'attestation size outside limit');
  const deployment = validateAttestation(JSON.parse(bytes));
  assert.equal(deployment.environment_id, 'staging');
  assert.equal(deployment.status, 'Attested');
  const revision = deployment.gitops_revision;
  assert.match(revision, SHA);
  const readRevision = () => git(['ls-remote', '--refs', 'origin', 'refs/heads/gitops']);
  const requirePinnedRevision = () =>
    assert.ok(readRevision() === revision + '\trefs/heads/gitops', 'Staging desired GitOps revision moved');
  requirePinnedRevision();
  const route = discoverStagingApplication({registry: loadRegistry().registry,
    readGitOpsFile: file => git(['show', revision + ':' + file])});
  const workload = deployment.workloads.find(entry => entry.role === 'mcp');
  assert.ok(workload?.ready && workload.uid && workload.image_id, 'missing authenticated ready MCP workload');
  const authenticated = process.env.STAGING_MCP_AUTHENTICATED_READ === 'true';
  const caseLocator = process.env.STAGING_MCP_CASE;
  let caseBinding;
  let demand;
  if (caseLocator) {
    assert.ok(authenticated, 'deployed Case requires the protected authenticated job');
    caseBinding = JSON.parse(fs.readFileSync(caseBindingFile, 'utf8'));
    assert.match(caseBinding.case_tree_sha ?? '', SHA);
    assert.match(caseBinding.contract_sha256 ?? '', /^[a-f0-9]{64}$/);
    assert.equal(caseLocator, caseBinding.issue + '/' + caseBinding.criterion);
    assert.equal(caseBinding.target_sha, deployment.source_sha);
    assert.equal(caseBinding.operation, STAGING_MCP_CATALOG_ASSERTION);
    demand = JSON.parse(fs.readFileSync(demandFile, 'utf8'));
    assert.equal(demand.kind, 'case');
    assert.equal(demand.environment, 'staging');
    assert.equal(demand.issue, caseBinding.issue);
    assert.equal(demand.criterion, caseBinding.criterion);
    assert.equal(demand.target_sha, caseBinding.target_sha);
    assert.equal(demand.case_tree_sha, caseBinding.case_tree_sha);
    assert.equal(demand.contract_sha256, caseBinding.contract_sha256);
    assert.equal(demand.deployment_revision, revision);
  }
  if (authenticated) {
    assert.equal(process.env.GITHUB_EVENT_NAME, 'workflow_dispatch');
    assert.equal(process.env.GITHUB_ACTOR_ID, '26139217');
    assert.equal(process.env.GITHUB_TRIGGERING_ACTOR, 'BestNathan');
    assert.ok(SHA.test(process.env.EXPECTED_STAGING_SOURCE ?? ''));
    assert.equal(deployment.source_sha, process.env.EXPECTED_STAGING_SOURCE);
    git(['merge-base', '--is-ancestor', deployment.source_sha, 'HEAD']);
  }
  const startedAt = new Date().toISOString();
  phase = 'public endpoint preflight';
  const checks = await probeStagingApplication(route);
  if (authenticated) {
    phase = 'authenticated Staging MCP catalog';
    Object.assign(checks, await probeAuthenticatedStagingCatalog(route, process.env.STAGING_MCP_BEARER));
  }
  phase = 'GitOps and receipt finalization';
  requirePinnedRevision();
  fs.writeFileSync(receiptFile, JSON.stringify({
    schema_version: 1, kind: 'staging_application_preflight', environment: 'staging',
    source_sha: deployment.source_sha, gitops_revision: revision, preflight_site: route.site,
    run_id: run, run_attempt: attempt, started_at: startedAt, completed_at: new Date().toISOString(),
    prior_attestation_sha256: createHash('sha256').update(bytes).digest('hex'),
    prior_mcp_workload_uid: workload.uid, prior_mcp_image_id: workload.image_id,
    checks, acceptance_verdict: null,
    ...(caseBinding ? {case_binding: caseBinding, deployment_demand: demand} : {}),
  }, null, 2) + '\n', {flag: 'wx'});
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  // Report without exception values or stack/request data.
  main(...process.argv.slice(2)).catch(error => {
    const detail = error instanceof ProbeHttpStatus ? ' (' + error.message + ')' : '';
    console.error('Staging application check failed during ' + phase + detail + '.');
    process.exitCode = 1;
  });
}
