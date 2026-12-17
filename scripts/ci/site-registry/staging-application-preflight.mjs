// Public, credential-free Staging MCP preflight. The identity observation is
// prior evidence; this probe cannot produce a deployed Acceptance Case result.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { pathToFileURL } from 'node:url';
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

async function readMetadata(response, label) {
  assert.equal(response.status, 200, label + ' HTTP status');
  assert.match(response.headers.get('content-type') ?? '', /^application\/json(?:\s*;|$)/i, label + ' media type');
  const reader = response.body.getReader();
  let size = 0;
  const chunks = [];
  try {
    for (;;) {
      const {done, value} = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > MAX_BODY) throw Error(label + ' exceeds the response limit');
      chunks.push(value);
    }
  } finally {
    await reader.cancel();
  }
  try {
    return JSON.parse(Buffer.concat(chunks).toString('utf8'));
  } catch {
    throw Error(label + ' did not contain JSON');
  }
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

function git(args) {
  return execFileSync('git', args, {
    encoding: 'utf8', maxBuffer: 1024 * 1024, timeout: 15000, stdio: ['ignore', 'pipe', 'ignore'],
  }).trim();
}

async function main(attestationFile, receiptFile) {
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
  const startedAt = new Date().toISOString();
  const checks = await probeStagingApplication(route);
  requirePinnedRevision();
  fs.writeFileSync(receiptFile, JSON.stringify({
    schema_version: 1, kind: 'staging_application_preflight', environment: 'staging',
    source_sha: deployment.source_sha, gitops_revision: revision, preflight_site: route.site,
    run_id: run, run_attempt: attempt, started_at: startedAt, completed_at: new Date().toISOString(),
    prior_attestation_sha256: createHash('sha256').update(bytes).digest('hex'),
    prior_mcp_workload_uid: workload.uid, prior_mcp_image_id: workload.image_id,
    checks, acceptance_verdict: null,
  }, null, 2) + '\n', {flag: 'wx'});
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  // Report without exception values or stack/request data.
  main(...process.argv.slice(2)).catch(() => {
    console.error('Staging application preflight failed; verify the attestation, pinned GitOps and public OAuth contract.');
    process.exitCode = 1;
  });
}
