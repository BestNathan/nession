import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  attestDeployment, declaredImage, deploymentIdentityRoute, issueEnvironmentOverlayPath,
  parseEnvironmentContract, requiredRolesForEnvironment,
  snapshotEnvironmentOverlayPath, snapshotOverlayReference, validateAttestation,
} from '../deployment-identity-policy.mjs';
import assert from 'node:assert/strict';
import test from 'node:test';
import {
  artifactName, buildIdentity, indexIdentity, snapshotTag, validateManifest, verifyProducer, verifyPublicationLog,
} from './snapshot-provenance.mjs';

const source = 'a'.repeat(40);
const policy = 'b'.repeat(40);
const repository = 'BestNathan/nession';
const path = '.github/workflows/release-snapshot.yml';
const config = buildIdentity(source, '96', '14');
const ghcr = 'ghcr.io/bestnathan/nession';
const platformDigests = { amd64: 'sha256:' + '1'.repeat(64), arm64: 'sha256:' + '2'.repeat(64) };
const images = Object.fromEntries(['agent', 'mcp', 'server', 'ui'].map((role) => [role, {
  tag: snapshotTag(role, config),
  digests: { [ghcr]: 'sha256:' + '3'.repeat(64) },
  platform_digests: { [ghcr]: platformDigests },
}]));
const manifest = { schema_version: 2, kind: 'nession_build_provenance', repository,
  ...config, producer: { workflow_sha: policy, run_id: 7, run_attempt: 2 }, images };
const run = { id: 7, run_attempt: 2, workflow_id: 10, path, event: 'workflow_dispatch',
  head_branch: 'main', head_sha: policy, repository: { full_name: repository },
  head_repository: { full_name: repository }, actor: { id: 26139217 },
  status: 'completed', conclusion: 'success' };
const artifact = { id: 8, name: artifactName(config), expired: false, size_in_bytes: 2048,
  digest: 'sha256:' + '4'.repeat(64), workflow_run: { id: 7, head_sha: policy } };
const jobs = { total_count: 1, jobs: [{ name: 'publish', run_id: 7, run_attempt: 2,
  conclusion: 'success', status: 'completed', steps: [{ name: 'Upload authenticated snapshot provenance',
    conclusion: 'success', status: 'completed' }] }] };
const firstPartyCallerHead = 'c'.repeat(40);
const firstPartyProvenance = (overrides = {}) => ({
  schema_version: 1,
  kind: 'nession_first_party_dispatch_source',
  repository,
  caller_run_id: 5000,
  caller_run_attempt: 1,
  caller_workflow_id: 66,
  caller_head_sha: firstPartyCallerHead,
  source_run_id: 4900,
  source_run_attempt: 1,
  source_workflow_id: 77,
  source_event: 'push',
  source_head_branch: 'main',
  source_head_sha: policy,
  source_workflow_name: 'E2E / Staging Lanes',
  source_workflow_path: '.github/workflows/e2e-staging-lanes.yml',
  source_job: 'admit',
  source_dispatch_steps: [
    'Refresh stale lane attestations',
    'Revalidate Staging after trusted identity verifier changes',
  ],
  ...overrides,
});

test('full source and config are part of the artifact identity', () => {
  assert.throws(() => buildIdentity(source.slice(0, 7), '96', '14'));
  assert.throws(() => buildIdentity(source, '96\nunsafe', '14'));
  assert.notEqual(artifactName(config), artifactName(buildIdentity(source, '97', '14')));
  assert.notEqual(artifactName(config), artifactName(buildIdentity('a'.repeat(39) + 'c', '96', '14')));
  assert.deepEqual(validateManifest(manifest), manifest);
  for (const modify of [
    copy => { delete copy.images.mcp; },
    copy => { delete copy.images.server.platform_digests[ghcr].arm64; },
    copy => { copy.images.server.digests[ghcr] = 'mutable'; },
    copy => { copy.images.server.tag = 'server-aaaaaaa'; },
    copy => { copy.terminal_config.cols = 97; },
    copy => { copy.source_sha = policy; },
  ]) {
    const copy = structuredClone(manifest);
    modify(copy);
    assert.throws(() => validateManifest(copy));
  }
});

test('reusing or deploying a snapshot authenticates its workflow, attempt and artifact', () => {
  assert.equal(verifyProducer(manifest, run, jobs, artifact).artifact_id, 8);
  for (const changes of [{ head_sha: source }, { run_attempt: 1 }, { head_branch: 'staging' },
    { conclusion: 'failure' }, { actor: { id: 1 } }, { path: '.github/workflows/release-staging.yml' }]) {
    assert.throws(() => verifyProducer(manifest, { ...run, ...changes }, jobs, artifact));
  }
  assert.throws(() => verifyProducer(manifest, run, { ...jobs, jobs: [] }, artifact));
  assert.throws(() => verifyProducer(manifest, run, jobs, { ...artifact, expired: true }));
});

test('snapshots admit only registered non-production environment role sets', () => {
  assert.deepEqual(requiredRolesForEnvironment('staging-01'), ['agent', 'server', 'ui']);
  assert.deepEqual(requiredRolesForEnvironment('staging'), ['agent', 'server', 'ui', 'mcp']);
  for (const env of ['production', '../staging', 'staging-99', 'constructor', 'staging\n']) {
    assert.throws(() => requiredRolesForEnvironment(env));
  }
});

test('publication receipt and OCI index authenticate the exact digest bytes', () => {
  const build = verifyProducer(manifest, run, jobs, artifact);
  const row = '2026-12-08T00:01:02.0000000Z SNAPSHOT_PUBLISHED_V1 ' +
    JSON.stringify({ ...manifest, artifact_id: artifact.id, artifact_digest: artifact.digest });
  verifyPublicationLog(row + '\n', manifest, build);
  assert.throws(() => verifyPublicationLog(row + '\n' + row, manifest, build));
  assert.throws(() => verifyPublicationLog(row.replace(artifact.digest, images.agent.digests[ghcr]), manifest, build));
  const index = { schemaVersion: 2, mediaType: 'application/vnd.oci.image.index.v1+json',
    manifests: Object.entries(platformDigests).map(([architecture, digest]) => ({
      platform: { os: 'linux', architecture }, digest,
    })) };
  const first = indexIdentity(JSON.stringify(index));
  assert.deepEqual(first.platforms, platformDigests);
  assert.notEqual(indexIdentity(JSON.stringify(index, null, 2)).digest, first.digest);
  index.manifests[0].platform.architecture = 'arm64';
  assert.throws(() => indexIdentity(JSON.stringify(index)));
});

const sharedRoute = 'environments/staging-01/shared-rwx/kustomization.yaml';
const historicalRoute = 'environments/staging-01/isolated/kustomization.yaml';
const issueDispatch = {
  ENVIRONMENT: 'staging-01', EXPECTED_GITOPS: policy, SNAPSHOT_ISOLATED_LANE: 'staging-01',
  NESSION_ISSUE_ENVIRONMENT_POOL: 'enabled', ISSUE_NUMBER: '5028', SOURCE_COMMENT_ID: '90',
  ALLOCATION_ID: '12345678-1234-4abc-8234-123456789abc', GITHUB_EVENT_NAME: 'workflow_dispatch',
  GITHUB_RUN_ATTEMPT: '1', GITHUB_ACTOR_ID: '41898282', GITHUB_ACTOR: 'github-actions[bot]',
  GITHUB_TRIGGERING_ACTOR: 'github-actions[bot]',
};

function uniformSnapshotReference() {
  const role = () => ({
    artifact_id: 8, source_sha: source, build_config_digest: config.build_config_digest,
  });
  return {
    artifact_id: 8, source_sha: source, build_config_digest: config.build_config_digest,
    updated_roles: ['agent', 'server', 'ui'], selective: false,
    roles: Object.fromEntries(['agent', 'server', 'ui'].map((name) => [name, role()])),
  };
}

function snapshotOverlayText({ namespace, suffix, env }) {
  const core = ['agent', 'server', 'ui'];
  return [
    'namespace: ' + namespace, 'nameSuffix: ' + suffix,
    'labels:', '  - pairs:', '      env: ' + env, '    includeTemplates: true', 'images:',
    ...core.flatMap(role => [
      '- digest: ' + manifest.images[role].digests[ghcr],
      '  name: ' + ghcr + '-' + role,
      '  newName: ' + ghcr,
      '  newTag: ' + manifest.images[role].tag,
    ]),
    'commonAnnotations:', '  nession.dev/snapshot-artifact-id: "8"',
  ].join('\n');
}

const sharedIdentity = { namespace: 'nession', suffix: '-staging-01-isolated', env: 'staging-01-isolated' };
const historicalIdentity = { namespace: 'nession-staging-01', suffix: '-staging-01', env: 'staging-01' };

test('staging-01 snapshots route only to the approved shared RWX overlay', () => {
  assert.equal(snapshotEnvironmentOverlayPath('staging-01', 'staging-01'), sharedRoute);
  assert.equal(snapshotEnvironmentOverlayPath('staging', ''), 'environments/staging/nession/kustomization.yaml');
  assert.throws(() => snapshotEnvironmentOverlayPath('staging-01', ''), /approved isolated staging-01/);
  assert.throws(() => parseEnvironmentContract({ coreOverlayPath: 'environments/staging/shared-rwx/kustomization.yaml',
    coreOverlayText: snapshotOverlayText(sharedIdentity) }), /registered overlay/);
  for (const field of Object.keys(sharedIdentity)) {
    const wrong = { ...sharedIdentity, [field]: historicalIdentity[field] };
    assert.throws(() => parseEnvironmentContract({ coreOverlayPath: sharedRoute,
      coreOverlayText: snapshotOverlayText(wrong) }), /registered namespace, workload suffix and environment label/);
  }
});

test('Issue Identity selects a dedicated route only for a pinned protected dispatch', () => {
  assert.equal(issueEnvironmentOverlayPath('staging-01'), sharedRoute);
  assert.deepEqual(deploymentIdentityRoute(issueDispatch), { mode: 'issue', overlay_path: sharedRoute });
  assert.deepEqual(deploymentIdentityRoute({ ...issueDispatch, SOURCE_COMMENT_ID: '',
    ISSUE_ENV_PUBLISHER: '90:5127' }), { mode: 'issue', overlay_path: sharedRoute });
  for (const bad of [
    { NESSION_ISSUE_ENVIRONMENT_POOL: '' }, { ENVIRONMENT: 'staging' }, { ENVIRONMENT: 'staging-99' },
    { GITHUB_EVENT_NAME: 'workflow_run' }, { GITHUB_ACTOR_ID: '1' }, { GITHUB_RUN_ATTEMPT: '2' },
    { GITHUB_TRIGGERING_ACTOR: 'BestNathan' }, { EXPECTED_GITOPS: '' }, { EXPECTED_GITOPS: policy.slice(1) },
    { SNAPSHOT_ISOLATED_LANE: '' }, { SOURCE_COMMENT_ID: '' }, { ISSUE_ENV_PUBLISHER: '90:5127' },
    { ISSUE_NUMBER: '0' }, { ALLOCATION_ID: issueDispatch.ALLOCATION_ID.replace('-4abc-', '-5abc-') },
  ]) assert.throws(() => deploymentIdentityRoute({ ...issueDispatch, ...bad }));
  assert.throws(() => issueEnvironmentOverlayPath('staging'));
  assert.throws(() => issueEnvironmentOverlayPath('staging-99'));
  assert.throws(() => deploymentIdentityRoute({ ENVIRONMENT: 'staging-02', EXPECTED_GITOPS: policy,
    SNAPSHOT_ISOLATED_LANE: 'staging-01', GITHUB_TRIGGERING_ACTOR: 'BestNathan' }));
  assert.deepEqual(deploymentIdentityRoute({ ENVIRONMENT: 'staging-01', EXPECTED_GITOPS: policy,
    SNAPSHOT_ISOLATED_LANE: 'staging-01', GITHUB_TRIGGERING_ACTOR: 'BestNathan' }),
  { mode: 'manual-snapshot', overlay_path: sharedRoute });
  assert.deepEqual(deploymentIdentityRoute({ ENVIRONMENT: 'staging' }),
    { mode: 'legacy', overlay_path: 'environments/staging/nession/kustomization.yaml' });
});

test('first-party shared-staging dispatch requires authenticated canonical provenance only', () => {
  const callerHead = firstPartyCallerHead;
  const provenance = firstPartyProvenance();
  const dispatch = {
    ENVIRONMENT: 'staging',
    EXPECTED_GITOPS: policy,
    GITHUB_EVENT_NAME: 'workflow_dispatch',
    GITHUB_RUN_ATTEMPT: '1',
    GITHUB_RUN_ID: '5000',
    GITHUB_SHA: callerHead,
    GITHUB_ACTOR_ID: '41898282',
    GITHUB_ACTOR: 'github-actions[bot]',
    GITHUB_TRIGGERING_ACTOR: 'github-actions[bot]',
    PROVENANCE_RUN_ID: '4900',
    PROVENANCE_RUN_ATTEMPT: '1',
    DISPATCH_PROVENANCE: JSON.stringify(provenance),
  };
  assert.deepEqual(deploymentIdentityRoute(dispatch), {
    mode: 'first-party-snapshot',
    overlay_path: 'environments/staging/nession/kustomization.yaml',
  });
  const modified = (mutate) => {
    const copy = structuredClone(provenance);
    mutate(copy);
    return { ...dispatch, DISPATCH_PROVENANCE: JSON.stringify(copy) };
  };
  for (const bad of [
    { ENVIRONMENT: 'staging-01' }, { ENVIRONMENT: 'production' },
    { EXPECTED_GITOPS: '' }, { EXPECTED_GITOPS: policy.slice(1) },
    { GITHUB_EVENT_NAME: 'workflow_run' }, { GITHUB_RUN_ATTEMPT: '2' },
    { GITHUB_ACTOR_ID: '26139217' }, { GITHUB_ACTOR: 'BestNathan' },
    { GITHUB_TRIGGERING_ACTOR: 'BestNathan' }, { GITHUB_RUN_ID: '5001' },
    { GITHUB_SHA: 'd'.repeat(40) }, { PROVENANCE_RUN_ID: '' },
    { PROVENANCE_RUN_ATTEMPT: '' }, { PROVENANCE_RUN_ID: '4901' },
    { PROVENANCE_RUN_ATTEMPT: '2' }, { DISPATCH_PROVENANCE: '' },
    { DISPATCH_PROVENANCE: '{' }, { ISSUE_NUMBER: '5029' },
    { SOURCE_COMMENT_ID: '90' }, { ALLOCATION_ID: '12345678-1234-4abc-8234-123456789abc' },
  ]) {
    assert.throws(() => deploymentIdentityRoute({ ...dispatch, ...bad }),
      /first-party|untrusted first-party|Identity requires an exact GitOps revision/);
  }
  for (const mutate of [
    (copy) => { copy.kind = 'other'; },
    (copy) => { copy.repository = 'attacker/nession'; },
    (copy) => { copy.caller_run_attempt = 2; },
    (copy) => { copy.caller_workflow_id = 0; },
    (copy) => { copy.caller_head_sha = 'd'.repeat(40); },
    (copy) => { copy.source_run_id = 0; },
    (copy) => { copy.source_run_attempt = 0; },
    (copy) => { copy.source_workflow_id = 0; },
    (copy) => { copy.source_event = 'pull_request'; },
    (copy) => { copy.source_head_branch = 'staging'; },
    (copy) => { copy.source_head_sha = 'not-a-sha'; },
    (copy) => { copy.source_workflow_name = 'Other'; },
    (copy) => { copy.source_workflow_path = '.github/workflows/other.yml'; },
    (copy) => { copy.source_job = 'other'; },
    (copy) => { copy.source_dispatch_steps = []; },
    (copy) => { copy.source_dispatch_steps = ['Other step']; },
    (copy) => { copy.source_dispatch_steps = ['Refresh stale lane attestations', 'Refresh stale lane attestations']; },
    (copy) => { copy.caller_run_id = 5001; },
    (copy) => { delete copy.schema_version; },
  ]) {
    assert.throws(() => deploymentIdentityRoute(modified(mutate)), /first-party dispatch provenance/);
  }
  assert.throws(() => deploymentIdentityRoute({
    ...dispatch, PROVENANCE_RUN_ID: '', PROVENANCE_RUN_ATTEMPT: '', DISPATCH_PROVENANCE: '',
  }), /automated Identity dispatch requires authenticated first-party provenance/);
  assert.deepEqual(deploymentIdentityRoute({
    ENVIRONMENT: 'staging', EXPECTED_GITOPS: policy, GITHUB_EVENT_NAME: 'workflow_dispatch',
    GITHUB_RUN_ATTEMPT: '1', GITHUB_TRIGGERING_ACTOR: 'BestNathan',
  }), { mode: 'legacy', overlay_path: 'environments/staging/nession/kustomization.yaml' });
});

test('first-party read-only snapshot commands require the authenticated Deploy / Identity context', () => {
  const script = fileURLToPath(new URL('./snapshot-provenance.mjs', import.meta.url));
  const baseEnv = {
    PATH: process.env.PATH ?? '',
    GITHUB_REPOSITORY: repository,
    GITHUB_REF: 'refs/heads/main',
    GITHUB_EVENT_NAME: 'workflow_dispatch',
    GITHUB_RUN_ATTEMPT: '1',
    GITHUB_RUN_ID: '5000',
    GITHUB_SHA: firstPartyCallerHead,
    GITHUB_WORKFLOW_REF: repository + '/.github/workflows/deploy-identity.yml@refs/heads/main',
    GITHUB_ACTOR_ID: '41898282',
    GITHUB_ACTOR: 'github-actions[bot]',
    GITHUB_TRIGGERING_ACTOR: 'github-actions[bot]',
    PROVENANCE_RUN_ID: '4900',
    PROVENANCE_RUN_ATTEMPT: '1',
    DISPATCH_PROVENANCE: JSON.stringify(firstPartyProvenance()),
    SNAPSHOT_FIRST_PARTY_READ_ONLY: 'true',
  };
  const run = (args, overrides = {}) => spawnSync(process.execPath, [script, ...args], {
    encoding: 'utf8', env: { ...baseEnv, ...overrides },
  });
  // The authenticated route may reach only read-only argument validation.
  for (const args of [
    ['read', '0', '/unused/snapshot', firstPartyCallerHead],
    ['read-components', '/unused/components', firstPartyCallerHead, 'bad'],
  ]) {
    const result = run(args);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /invalid manifest artifact ID|invalid component artifact assignment/);
    assert.doesNotMatch(result.stderr, /owner-authorized main dispatch/);
  }
  // Snapshot creation and mirroring keep their owner/Issue-only boundaries.
  for (const args of [
    ['prepare', source, '96', '14', '/unused/build.json'],
    ['emit', '/unused/build.json', '/unused/images.json', '/unused/out.json'],
    ['mirror', '/unused/snapshot', '/unused/out.json'],
  ]) {
    const result = run(args);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /snapshot requires an owner-authorized main dispatch/);
  }
  for (const override of [
    { SNAPSHOT_FIRST_PARTY_READ_ONLY: '' },
    { SNAPSHOT_FIRST_PARTY_READ_ONLY: 'false' },
    { GITHUB_REPOSITORY: 'attacker/nession' },
    { GITHUB_REF: 'refs/heads/staging' },
    { GITHUB_EVENT_NAME: 'push' },
    { GITHUB_RUN_ATTEMPT: '2' },
    { GITHUB_RUN_ID: '5001' },
    { GITHUB_SHA: 'd'.repeat(40) },
    { GITHUB_WORKFLOW_REF: repository + '/.github/workflows/deploy-manual.yml@refs/heads/main' },
    { GITHUB_ACTOR_ID: '26139217' },
    { GITHUB_ACTOR: 'BestNathan' },
    { GITHUB_TRIGGERING_ACTOR: 'BestNathan' },
    { PROVENANCE_RUN_ID: '' },
    { PROVENANCE_RUN_ATTEMPT: '2' },
    { PROVENANCE_RUN_ID: '4901' },
    { DISPATCH_PROVENANCE: '' },
    { DISPATCH_PROVENANCE: '{' },
    { DISPATCH_PROVENANCE: JSON.stringify(firstPartyProvenance({ source_workflow_name: 'Other' })) },
    { DISPATCH_PROVENANCE: JSON.stringify(firstPartyProvenance({ source_workflow_path: '.github/workflows/other.yml' })) },
    { DISPATCH_PROVENANCE: JSON.stringify(firstPartyProvenance({ source_job: 'other' })) },
    { DISPATCH_PROVENANCE: JSON.stringify(firstPartyProvenance({ source_dispatch_steps: ['Other step'] })) },
    { DISPATCH_PROVENANCE: JSON.stringify(firstPartyProvenance({ caller_run_id: 5001 })) },
  ]) {
    const result = run(['read', '0', '/unused/snapshot', firstPartyCallerHead], override);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /snapshot requires an owner-authorized main dispatch/);
  }
  // The existing owner-authorized manual read route is unchanged.
  const owner = run(['read', '0', '/unused/snapshot', firstPartyCallerHead], {
    GITHUB_ACTOR_ID: '26139217', GITHUB_ACTOR: 'BestNathan',
    GITHUB_TRIGGERING_ACTOR: 'BestNathan', SNAPSHOT_FIRST_PARTY_READ_ONLY: '',
    PROVENANCE_RUN_ID: '', PROVENANCE_RUN_ATTEMPT: '', DISPATCH_PROVENANCE: '',
    GITHUB_WORKFLOW_REF: repository + '/.github/workflows/deploy-manual.yml@refs/heads/main',
  });
  assert.equal(owner.status, 1);
  assert.match(owner.stderr, /invalid manifest artifact ID/);
  assert.doesNotMatch(owner.stderr, /owner-authorized main dispatch/);
});

test('an additional registered Issue slot uses only its own topology and native Run source', () => {
  const topology = {
    environment_id: 'staging-02', namespace: 'nession', name_suffix: '-staging-02-isolated',
    env_label: 'staging-02-isolated', overlay_path: 'environments/staging-02/shared-rwx/kustomization.yaml',
  };
  const text = snapshotOverlayText({ namespace: topology.namespace, suffix: topology.name_suffix, env: topology.env_label });
  const registry = new URL('../development-environment-topology.mjs', import.meta.url).href;
  const original = JSON.stringify(registry + '?native');
  // The extra topology exists only inside this child test process. The
  // production registry must wait for real, approved storage measurements.
  const fixture = `
    import * as native from ${original};
    export * from ${original};
    const additional = ${JSON.stringify(topology)};
    export function lookupIssueEnvironmentTopology(id) {
      return id === additional.environment_id ? additional : native.lookupIssueEnvironmentTopology(id);
    }
    export function requireIssueEnvironmentTopology(id) {
      return id === additional.environment_id ? additional : native.requireIssueEnvironmentTopology(id);
    }
  `;
  const sourceRun = {
    ...run, actor: { id: 41898282 }, triggering_actor: { id: 41898282 }, run_attempt: 1,
    path: '.github/workflows/deploy-identity.yml', name: 'Deploy / Identity (staging-02)',
  };
  const child = spawnSync(process.execPath, ['--input-type=module'], { encoding: 'utf8', input: `
    import assert from 'node:assert/strict';
    import { registerHooks } from 'node:module';
    registerHooks({ resolve(specifier, context, nextResolve) {
      const result = nextResolve(specifier, context);
      if (result.url !== ${JSON.stringify(registry)}) return result;
      return { url: 'data:text/javascript,' + encodeURIComponent(${JSON.stringify(fixture)}), shortCircuit: true };
    } });
    const policy = await import(${JSON.stringify(new URL('../deployment-identity-policy.mjs', import.meta.url).href)});
    const ingester = await import(${JSON.stringify(new URL('../deployment-attestation-ingest.mjs', import.meta.url).href)});
    const collector = await import(${JSON.stringify(new URL('../deployment-identity-collect.mjs', import.meta.url).href)});
    const dispatch = ${JSON.stringify({ ...issueDispatch, ENVIRONMENT: topology.environment_id })};
    const path = ${JSON.stringify(topology.overlay_path)};
    const text = ${JSON.stringify(text)};
    assert.deepEqual(policy.deploymentIdentityRoute(dispatch), { mode: 'issue', overlay_path: path });
    assert.equal(policy.issueEnvironmentOverlayPath('staging-02'), path);
    assert.deepEqual(policy.requiredRolesForEnvironment('staging-02'), ['agent', 'server', 'ui']);
    assert.throws(() => policy.snapshotEnvironmentOverlayPath('staging-02', 'staging-01'), /manual use/);
    const overlay = policy.parseEnvironmentContract({ coreOverlayPath: path, coreOverlayText: text });
    assert.deepEqual(policy.snapshotOverlayReference(overlay, text), ${JSON.stringify(uniformSnapshotReference())});
    assert.throws(() => policy.parseEnvironmentContract({ coreOverlayPath: path,
      coreOverlayText: text.replaceAll('staging-02-isolated', 'staging-01-isolated') }), /registered namespace/);
    assert.throws(() => collector.attestFromObservations({
      overlayPath: path, overlayText: text, environmentId: 'staging-02',
      buildSource: ${JSON.stringify(verifyProducer(manifest, run, jobs, artifact))},
      deployments: { items: [] }, pods: { items: [] },
    }), error => {
      const rejection = collector.deploymentIdentityRejection(error);
      assert.equal(rejection.retryable, true);
      assert.equal(rejection.class, 'readiness');
      assert.equal(rejection.message, 'missing agent deployment nession-agent-staging-02-isolated');
      return true;
    });
    assert.equal(collector.deploymentReadinessRetryable(
      new Error('missing agent deployment nession-agent-staging-99-isolated')), false);
    const run = ${JSON.stringify(sourceRun)};
    assert.equal(ingester.sourceRunIdentity({ workflow_run: run }).run_environment, 'staging-02');
    for (const changed of [{ actor: { id: 26139217 } }, { triggering_actor: { id: 26139217 } },
      { run_attempt: 2 }, { event: 'workflow_run' }, { name: 'Deploy / Identity (staging-99)' }]) {
      assert.throws(() => ingester.sourceRunIdentity({ workflow_run: { ...run, ...changed } }));
    }
  ` });
  assert.equal(child.status, 0, child.stderr);
});

test('current and historical isolated snapshot receipts validate exact workload identities and child digests', () => {
  for (const [route, identity] of [[sharedRoute, sharedIdentity], [historicalRoute, historicalIdentity]]) {
    verifySnapshotReceipt(route, identity);
  }
});

function verifySnapshotReceipt(route, { namespace, suffix, env }) {
  const core = ['agent', 'server', 'ui'];
  const overlayText = snapshotOverlayText({ namespace, suffix, env });
  const overlay = parseEnvironmentContract({
    coreOverlayPath: route, coreOverlayText: overlayText,
  });
  const hint = snapshotOverlayReference(overlay, overlayText);
  assert.deepEqual(hint, uniformSnapshotReference());
  const buildSource = verifyProducer(manifest, run, jobs, artifact);
  const observation = { environment_id: 'staging-01', namespace,
    cluster_context: 'snapshot-fixture', observed_at: '2026-12-08T00:01:02Z',
    workloads: core.map(role => ({
      role, name: 'nession-' + role + suffix, namespace,
      uid: 'fixture-' + role, generation: 2, observed_generation: 2, ready: true,
      labels: { env }, image: declaredImage(overlay.images[role]),
      image_id: ghcr + '@' + platformDigests.amd64,
    })) };
  const args = { overlay, provenance: manifest, gitopsRevision: 'c'.repeat(40),
    buildSource, provenanceSha256: 'd'.repeat(64), observation };
  const attestation = validateAttestation(attestDeployment(args));
  assert.equal(attestation.source_sha, source);
  assert.equal(attestation.images[0].pinned_digest, manifest.images.agent.digests[ghcr]);
  assert.equal(attestation.workloads[0].digest, platformDigests.amd64);
  const wrongName = structuredClone(attestation);
  wrongName.workloads[0].name = 'nession-agent-staging';
  assert.throws(() => validateAttestation(wrongName), /workload name/);
  const tampered = structuredClone(args);
  tampered.observation.workloads[0].image_id = ghcr + '@sha256:' + 'f'.repeat(64);
  assert.throws(() => attestDeployment(tampered), /immutable provenance digest/);
  tampered.overlay.images.agent.digest = 'sha256:' + 'e'.repeat(64);
  assert.throws(() => attestDeployment(tampered), /overlay digest/);
  assert.throws(() => snapshotOverlayReference(overlay, overlayText.replace('id: "8"', 'id: "x"')));
}

test('the actual GitOps writer denies both forms of production snapshot input before mutation', () => {
  for (const args of [['production', '/unused', '--snapshot'], ['production', source]]) {
    const result = spawnSync('bash', ['scripts/gitops-commit.sh', ...args], {
      encoding: 'utf8', env: { PATH: process.env.PATH, GITHUB_REPOSITORY_OWNER: 'BestNathan',
        GITHUB_TOKEN: 'local-rejection-fixture' },
    });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /non-production deployment lane|non-semver tag/);
  }
});

test('the actual writer rejects staging-01 snapshots without the owner enablement before Git operations', t => {
  const snapshot = mkdtempSync(join(tmpdir(), 'nession-snapshot-route-'));
  t.after(() => rmSync(snapshot, { recursive: true, force: true }));
  writeFileSync(join(snapshot, 'build-source.json'), JSON.stringify({ artifact_id: 8 }));
  writeFileSync(join(snapshot, 'nession-build-provenance.json'), JSON.stringify(manifest));
  writeFileSync(join(snapshot, 'git'), '#!/bin/sh\nprintf "%s\\n" "unexpected fixture Git operation" >&2\nexit 90\n', { mode: 0o700 });
  for (const enablement of ['', 'staging']) {
    const result = spawnSync('bash', ['scripts/gitops-commit.sh', 'staging-01', snapshot, '--snapshot'], {
      encoding: 'utf8',
      env: {
        PATH: snapshot + delimiter + process.env.PATH,
        GITHUB_REPOSITORY_OWNER: 'BestNathan', GITHUB_TOKEN: 'local-rejection-fixture',
        SNAPSHOT_EXPECTED_GITOPS_SHA: policy, SNAPSHOT_ISOLATED_LANE: enablement,
        SNAPSHOT_SOURCE_ON_MAIN: 'true',
      },
    });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /approved isolated staging-01/);
    assert.doesNotMatch(result.stderr, /unexpected fixture Git operation/);
  }
});

test('protected bot snapshot producers must have the exact successful original-comment check', () => {
  const bot = { id: 41898282 };
  const routed = {
    ...run, actor: bot, triggering_actor: bot, run_attempt: 1,
    display_title: 'Snapshot ' + source + ' issue-comment:55',
  };
  const build = { ...manifest, producer: { ...manifest.producer, run_attempt: 1 } };
  const dispatchedJobs = { total_count: 2, jobs: [
    { ...jobs.jobs[0], run_attempt: 1 },
    { name: 'prepare', run_id: run.id, run_attempt: 1, status: 'completed', conclusion: 'success',
      steps: [{ name: 'Authenticate Issue snapshot request', status: 'completed', conclusion: 'success' }] },
  ] };
  assert.equal(verifyProducer(build, routed, dispatchedJobs, artifact).artifact_id, artifact.id);
  for (const mutation of [
    { triggering_actor: { id: 26139217 } },
    { display_title: 'Snapshot ' + policy + ' issue-comment:55' },
    { display_title: 'Snapshot ' + source },
  ]) assert.throws(() => verifyProducer(build, { ...routed, ...mutation }, dispatchedJobs, artifact),
    /untrusted snapshot/);

  const failedAuthentication = structuredClone(dispatchedJobs);
  failedAuthentication.jobs[1].steps[0].conclusion = 'skipped';
  assert.throws(() => verifyProducer(build, routed, failedAuthentication, artifact), /untrusted snapshot/);
});

test('the writer validates the shared RWX topology before any Kustomize mutation', t => {
  const fixture = mkdtempSync(join(tmpdir(), 'nession-snapshot-shared-rwx-'));
  t.after(() => rmSync(fixture, { recursive: true, force: true }));
  writeFileSync(join(fixture, 'build-source.json'), JSON.stringify({ artifact_id: 8 }));
  writeFileSync(join(fixture, 'nession-build-provenance.json'), JSON.stringify(manifest));
  writeFileSync(join(fixture, 'git'), `#!/bin/sh
case "$1" in
  clone)
    for destination do :; done
    mkdir -p "$destination/environments/staging-01/shared-rwx"
    cp "$ROUTE_FIXTURE" "$destination/${sharedRoute}" ;;
  rev-parse) printf '%s\\n' "$SNAPSHOT_EXPECTED_GITOPS_SHA" ;;
  *) exit 90 ;;
esac
`, { mode: 0o700 });
  writeFileSync(join(fixture, 'kustomize'), `#!/bin/sh
printf '%s\\n' "mutation fixture: $PWD" >&2
exit 91
`, { mode: 0o700 });
  const fixtureOverlay = join(fixture, 'overlay.yaml');
  const attempt = identity => {
    const baseline = snapshotOverlayText(identity).replace(/(newTag: \w+)-snapshot-[a-f0-9-]+/g, '$1-ea22b03');
    writeFileSync(fixtureOverlay, baseline);
    return spawnSync('bash', ['scripts/gitops-commit.sh', 'staging-01', fixture, '--snapshot'], {
      encoding: 'utf8', env: {
        PATH: fixture + delimiter + process.env.PATH,
        ROUTE_FIXTURE: fixtureOverlay,
        GITHUB_REPOSITORY: repository, GITHUB_REPOSITORY_OWNER: 'BestNathan', GITHUB_TOKEN: 'local-route-fixture',
        SNAPSHOT_EXPECTED_GITOPS_SHA: policy, SNAPSHOT_ISOLATED_LANE: 'staging-01', SNAPSHOT_SOURCE_ON_MAIN: 'false',
      },
    });
  };
  const wrong = attempt({ ...sharedIdentity, env: 'staging' });
  assert.equal(wrong.status, 1);
  assert.match(wrong.stderr, /registered namespace, workload suffix and environment label/);
  assert.doesNotMatch(wrong.stderr, /mutation fixture/);
  const valid = attempt(sharedIdentity);
  assert.equal(valid.status, 91);
  assert.match(valid.stderr, /mutation fixture: .*\/environments\/staging-01\/shared-rwx/);
});

test('non-root snapshot build installs corepack pnpm shim into a writable /tmp dir', () => {
  const script = readFileSync(new URL('./snapshot-build.sh', import.meta.url), 'utf8');
  assert.doesNotMatch(script, /corepack enable pnpm\s*;/);
  const match = script.match(/corepack enable pnpm --install-directory (\/tmp\/[A-Za-z0-9._-]+);/);
  assert.ok(match, 'snapshot-build.sh must pass --install-directory /tmp/... to corepack enable pnpm');
  const binDir = match[1];
  assert.ok(
    script.includes(`mkdir -p ${binDir};`),
    `snapshot-build.sh must create ${binDir} before enabling corepack`,
  );
  assert.ok(
    script.includes(`export PATH="${binDir}:$PATH";`),
    `snapshot-build.sh must prepend ${binDir} to PATH`,
  );
});
