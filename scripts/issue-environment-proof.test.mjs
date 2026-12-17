import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';

import { artifactName, buildIdentity, snapshotTag } from './ci/snapshot-provenance.mjs';
import { enrichReceipt, indexPath, indexRecord, recordPath, sourceRunIdentity } from './deployment-attestation-ingest.mjs';
import { SHARED_RWX_STAGING_01 } from './development-environment-topology.mjs';
import {
  ISSUE_POOL_PATH, issueDeploymentEvidence, issueDeploymentOwnership, issueSlotCredentialBaseName,
  verifyIssueStorageClaim, verifyIssueWorkloadCredential, verifyIssueWorkloadStorage,
} from './issue-environment-contract.mjs';
import { issueEnvironmentFeedback, readIssueEnvironmentFeedback, readIssueEnvironmentReallocation } from './issue-environment-feedback.mjs';
import { environmentOverlayPaths } from './deployment-identity-policy.mjs';
import { planAttestedStagingCase } from './issue-environment-demand-source.mjs';
import { githubFetcher } from './lib/agent/github-read.mjs';
import { selectFreshDeploymentBinding } from './deployment-binding-lookup.mjs';
import {
  admissionExitCode, evaluateTrustedIssueEnvironmentAdmission, readTrustedIssueDeployments, runAdmissionCli,
} from './issue-environment-proof.mjs';

const repository = 'BestNathan/nession';
const environment = 'staging-01';
const topology = SHARED_RWX_STAGING_01;
const issueNumber = 5028;
const allocation = '75d514b2-0a0d-4f08-b494-485bf71e858e';
const gitopsRevision = 'd'.repeat(40);
const gitopsHead = 'e'.repeat(40);
const storeHead = 'f'.repeat(40);
const mainHead = '1'.repeat(40);
const runId = 923;
const attempt = 1;
const roles = ['agent', 'server', 'ui'];
const digest = 'sha256:' + '3'.repeat(64);
const pinned = 'sha256:' + '4'.repeat(64);
const registry = 'ghcr.io/bestnathan/nession';
const names = [
  'Verify read-only Kubernetes identity',
  'Observe deployed workloads',
  'Wait boundedly for reconciled Staging workload identity',
  'Collect bounded remote-staging observations through existing tunnel',
];

function gitFixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'issue-deployment-proof-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  function git(...args) {
    return execFileSync('git', ['-C', root, ...args], { encoding: 'utf8' }).trim();
  }
  git('init', '-b', 'main');
  git('config', 'user.name', 'Fixture');
  git('config', 'user.email', 'fixture@example.invalid');
  git('config', 'commit.gpgsign', 'false');
  git('commit', '--allow-empty', '-qm', 'base');
  const base = git('rev-parse', 'HEAD');
  const file = join(root, 'crates', 'nession-agent', 'src', 'lib.rs');
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, 'fixture\n');
  git('add', '.');
  git('commit', '-qm', 'product source');
  return { root, base, head: git('rev-parse', 'HEAD') };
}

function proofFixture(head, {
  identityRunId = runId, observedAt = '2026-12-08T00:01:02.000Z',
  allocationId = allocation, desiredRequest = 'github:comment:120',
} = {}) {
  const building = buildIdentity(head, '96', '14');
  const roleContract = { schema_version: 1, roles, overlays: [topology.overlay_path] };
  const receipt = {
    schema_version: 2, kind: 'nession_deployment_attestation', status: 'Attested',
    environment_id: environment, namespace: topology.namespace, cluster_context: 'ci',
    gitops_revision: gitopsRevision, source_sha: head, observed_at: observedAt,
    role_contract: roleContract,
    build: {
      schema_version: 1, kind: 'nession_snapshot_build_source', repository, source_sha: head,
      build_config_digest: building.build_config_digest, head_sha: mainHead,
      event: 'workflow_dispatch', head_branch: 'main', path: '.github/workflows/release-snapshot.yml',
      run_id: 77, run_attempt: 1, workflow_id: 33, artifact_id: 89, artifact_name: artifactName(building),
      artifact_digest: digest, provenance_sha256: 'a'.repeat(64),
    },
    images: roles.map(role => ({
      role, declared_repository: registry, repository: registry, tag: snapshotTag(role, building),
      digest, pinned_digest: pinned,
    })),
    workloads: roles.map(role => ({
      role, name: 'nession-' + role + topology.name_suffix, namespace: topology.namespace,
      uid: 'fixture-' + role, generation: 1, observed_generation: 1, ready: true,
      image: registry + ':' + snapshotTag(role, building) + '@' + pinned, image_id: registry + '@' + digest,
      declared_repository: registry, repository: registry, digest,
    })),
  };
  receipt.remote_observation = {
    schema_version: 1, kind: 'nession_remote_staging_observation', profile: 'remote-staging',
    status: 'Observed', evaluation: null, environment_id: environment, source_sha: head,
    gitops_revision: gitopsRevision, attestation_observed_at: receipt.observed_at,
    samples: [100, 800].map((offset_ms, index) => ({
      at: '2026-12-08T00:01:0' + (3 + index) + '.000Z', offset_ms,
      workloads: receipt.workloads.map(({ role, uid, generation, observed_generation, digest, ready }) =>
        ({ role, uid, generation, observed_generation, digest, ready })),
    })),
  };
  const pool = {
    schema_version: 1, slots: [{
      environment_id: environment, state: 'allocated', owner_issue: issueNumber, allocation_id: allocationId,
      desired_request_id: desiredRequest,
      desired: {
        source_sha: head, manifest_artifact_id: 89, manifest_artifact_digest: digest,
        build_config_digest: building.build_config_digest, image_digests: Object.fromEntries(roles.map(r => [r, pinned])),
      },
    }],
  };
  const probes = receipt.workloads.map(({ role, uid, generation, digest }) =>
    ({ role, uid, generation, digest, started: true, ready: true, available: true }));
  const ownership = issueDeploymentOwnership(pool, receipt);
  receipt.issue_deployment = issueDeploymentEvidence(receipt, ownership, probes);
  const run = {
    name: 'Deploy / Identity (' + environment + ')', id: identityRunId, run_attempt: attempt, workflow_id: 66,
    path: '.github/workflows/deploy-identity.yml', event: 'workflow_dispatch',
    head_branch: 'main', head_sha: mainHead, status: 'completed', conclusion: 'success',
    repository: { full_name: repository }, head_repository: { full_name: repository },
    actor: { id: 41898282 }, triggering_actor: { id: 41898282 },
  };
  const source = sourceRunIdentity({ workflow_run: run });
  const storedPath = recordPath(receipt, source);
  const record = enrichReceipt(receipt, {
    source, workflowUrl: 'https://github.com/' + repository + '/actions/runs/' + identityRunId,
    recordPath: storedPath,
  });
  const index = indexRecord(record);
  const path = indexPath(receipt, source);
  const job = {
    name: 'attest', run_id: identityRunId, run_attempt: attempt, status: 'completed', conclusion: 'success',
    steps: names.map(name => ({ name, status: 'completed', conclusion: 'success' })),
  };
  return { pool, receipt, ownership, probes, path, index, record, storedPath, run, job };
}

function contents(path, value) {
  const raw = Buffer.from(JSON.stringify(value));
  return { path, type: 'file', encoding: 'base64', size: raw.length, content: raw.toString('base64') };
}

function apiFixture({ base, head }, proof) {
  const pulls = 'pulls/9000';
  const indexDir = 'indexes/by-sha/' + head + '/deployment';
  const native = 'actions/runs/' + runId + '/attempts/' + attempt;
  const read = new Map([
    [pulls, {
      number: 9000, state: 'open', title: 'Feature', body: 'Refs #5028', draft: false,
      base: { repo: { full_name: repository }, sha: base, ref: 'main' },
      head: { repo: { full_name: repository }, sha: head, ref: 'feature' },
    }],
    ['issues/' + issueNumber, {
      number: issueNumber, state: 'open', labels: [{ name: 'requirement' }],
      repository_url: 'https://api.github.com/repos/' + repository,
    }],
    ['git/ref/heads/acceptance-results', {
      ref: 'refs/heads/acceptance-results', object: { type: 'commit', sha: storeHead },
    }],
    ['git/ref/heads/gitops', { ref: 'refs/heads/gitops', object: { type: 'commit', sha: gitopsHead } }],
    ['contents/' + indexDir + '?ref=' + storeHead, [
      { type: 'file', path: proof.path, name: proof.path.split('/').at(-1) },
    ]],
    ['contents/' + proof.path + '?ref=' + storeHead, contents(proof.path, proof.index)],
    ['contents/' + proof.storedPath + '?ref=' + storeHead, contents(proof.storedPath, proof.record)],
    [native, proof.run],
    [native + '/jobs?per_page=100', { total_count: 1, jobs: [proof.job] }],
    ['compare/' + gitopsRevision + '...' + gitopsHead + '?per_page=1', { merge_base_commit: { sha: gitopsRevision } }],
    ['contents/' + ISSUE_POOL_PATH + '?ref=' + gitopsRevision, contents(ISSUE_POOL_PATH, proof.pool)],
  ]);
  async function get(endpoint) {
    assert.ok(read.has(endpoint), 'unexpected API route ' + endpoint);
    return structuredClone(read.get(endpoint));
  }
  return { read, get, pulls, indexDir, native };
}

test('exact-head proof pins both protected stores, native run and GitOps ownership after release', async t => {
  const repo = gitFixture(t);
  const proof = proofFixture(repo.head);
  const api = apiFixture(repo, proof);
  const decision = await evaluateTrustedIssueEnvironmentAdmission({
    sourceRoot: repo.root, pullNumber: 9000, expectedHead: repo.head, get: api.get,
  });
  assert.equal(decision.status, 'pass');
  assert.equal(decision.evidence.head_sha ?? decision.evidence.source_sha, repo.head);
  assert.equal(decision.evidence.allocation_id, allocation);
  assert.equal(decision.evidence.gitops_revision, gitopsRevision);
});

test('checkout mismatch, advanced PR head, and a concurrent association change cannot publish proof', async t => {
  const repo = gitFixture(t);
  const proof = proofFixture(repo.head);
  const api = apiFixture(repo, proof);
  await assert.rejects(() => evaluateTrustedIssueEnvironmentAdmission({
    sourceRoot: repo.root, pullNumber: 9000, expectedHead: repo.base, get: api.get,
  }), /PR head/);
  let reads = 0;
  await assert.rejects(() => evaluateTrustedIssueEnvironmentAdmission({
    sourceRoot: repo.root, pullNumber: 9000, expectedHead: repo.head, get: async endpoint => {
      const data = await api.get(endpoint);
      if (endpoint === api.pulls && ++reads === 2) data.body = 'Refs #5029';
      return data;
    },
  }), /changed/);
});

test('wrong GitOps lineage, owner change, forged index and incomplete native job fail closed', async t => {
  const repo = gitFixture(t);
  const proof = proofFixture(repo.head);
  const api = apiFixture(repo, proof);
  const args = { repository, headSha: repo.head, issueNumber, get: api.get };
  const compare = 'compare/' + gitopsRevision + '...' + gitopsHead + '?per_page=1';
  api.read.set(compare, { merge_base_commit: { sha: gitopsHead } });
  await assert.rejects(() => readTrustedIssueDeployments(args), /GitOps ancestry/);
  api.read.set(compare, { merge_base_commit: { sha: gitopsRevision } });
  const poolPath = 'contents/' + ISSUE_POOL_PATH + '?ref=' + gitopsRevision;
  const alienPool = structuredClone(proof.pool);
  alienPool.slots[0].allocation_id = 'f085a332-f874-4e22-88f3-0e6e2fa9ad13';
  api.read.set(poolPath, contents(ISSUE_POOL_PATH, alienPool));
  await assert.rejects(() => readTrustedIssueDeployments(args), /ownership/);
  api.read.set(poolPath, contents(ISSUE_POOL_PATH, proof.pool));
  const indexRoute = 'contents/' + proof.path + '?ref=' + storeHead;
  api.read.set(indexRoute, contents(proof.path, { ...proof.index, target_sha: repo.base }));
  await assert.rejects(() => readTrustedIssueDeployments(args), /index/);
  api.read.set(indexRoute, contents(proof.path, proof.index));
  api.read.set(api.native, { ...proof.run, triggering_actor: { id: 26139217 } });
  await assert.rejects(() => readTrustedIssueDeployments(args), /untrusted Issue environment dispatch/);
  api.read.set(api.native, proof.run);
  api.read.set(api.native + '/jobs?per_page=100', { total_count: 1, jobs: [
    { ...proof.job, steps: proof.job.steps.filter(step => step.name !== names.at(-1)) },
  ] });
  await assert.rejects(() => readTrustedIssueDeployments(args), /probe/);
});

test('startup or health failure, another artifact, or another topology cannot become Issue evidence', () => {
  const proof = proofFixture('a'.repeat(40));
  const probes = structuredClone(proof.probes);
  probes[0].started = false;
  assert.throws(() => issueDeploymentEvidence(proof.receipt, proof.ownership, probes), /probe/);
  probes[0].started = true;
  probes[0].ready = false;
  assert.throws(() => issueDeploymentEvidence(proof.receipt, proof.ownership, probes), /probe/);
  const other = structuredClone(proof.pool);
  other.slots[0].desired.manifest_artifact_id++;
  assert.throws(() => issueDeploymentOwnership(other, proof.receipt), /desired snapshot/);
  const legacy = structuredClone(proof.receipt);
  legacy.role_contract.overlays[0] = 'environments/staging-01/nession/kustomization.yaml';
  assert.equal(issueDeploymentOwnership(proof.pool, legacy), null);
});

test('Issue workload readback requires the approved RWX claim and only registered subPath mounts', () => {
  const approved = {
    metadata: { name: topology.claim, uid: topology.claim_uid, namespace: topology.namespace },
    spec: { volumeName: topology.volume_name, accessModes: ['ReadWriteMany'] },
    status: { phase: 'Bound', accessModes: ['ReadWriteMany'] },
  };
  verifyIssueStorageClaim({ items: [approved] });
  assert.throws(() => verifyIssueStorageClaim({ items: [{
    ...approved, metadata: { ...approved.metadata, uid: 'new-claim' },
  }] }), /approved PV/);
  assert.throws(() => verifyIssueStorageClaim({ items: [{
    ...approved, status: { phase: 'Pending' },
  }] }), /Bound RWX/);

  const mount = { name: 'data', mountPath: '/data', subPath: topology.subpaths.server_data };
  const container = { volumeMounts: [mount] };
  const spec = {
    automountServiceAccountToken: false,
    serviceAccountName: 'nession-slot' + topology.name_suffix,
    volumes: [{ name: 'data', persistentVolumeClaim: { claimName: topology.claim } }],
    containers: [container],
  };
  verifyIssueWorkloadStorage(spec, container, 'server');
  assert.throws(() => verifyIssueWorkloadStorage({ ...spec, automountServiceAccountToken: true }, container, 'server'),
    /host isolation/);
  assert.throws(() => verifyIssueWorkloadStorage(spec, { volumeMounts: [{ ...mount, subPath: 'staging' }] }, 'server'),
    /registered claim and subPaths/);
  assert.throws(() => verifyIssueWorkloadStorage(spec, { volumeMounts: [{ name: 'data', mountPath: '/data' }] }, 'server'),
    /registered claim and subPaths/);
  assert.throws(() => verifyIssueWorkloadStorage(spec, container, 'ui'), /registered claim and subPaths/);
  // #5169: the registered handoff TLS Secret volume is the only non-claim
  // volume the handoff roles (Agent and Server) may mount; every other extra
  // volume stays rejected.
  const handoffMount = { name: 'handoff-tls', mountPath: '/etc/nession/handoff-tls', readOnly: true };
  const handoffVolume = {
    name: 'handoff-tls',
    secret: { secretName: topology.handoff_tls_secret, defaultMode: 420 },
  };
  const handoffContainer = { volumeMounts: [mount, handoffMount] };
  const handoffSpec = {
    ...spec,
    volumes: [handoffVolume, { name: 'data', persistentVolumeClaim: { claimName: topology.claim } }],
    containers: [handoffContainer],
  };
  verifyIssueWorkloadStorage(handoffSpec, handoffContainer, 'server');
  const agentMounts = [
    mount,
    { name: 'claude-home', mountPath: '/root/.claude', subPath: topology.subpaths.claude_home },
    handoffMount,
  ];
  const agentContainer = { volumeMounts: agentMounts };
  const agentSpec = {
    ...spec,
    volumes: [
      handoffVolume,
      { name: 'claude-home', persistentVolumeClaim: { claimName: topology.claim } },
      { name: 'data', persistentVolumeClaim: { claimName: topology.claim } },
    ],
    containers: [agentContainer],
  };
  verifyIssueWorkloadStorage(agentSpec, agentContainer, 'agent');
  assert.throws(() => verifyIssueWorkloadStorage({ ...handoffSpec, volumes: [
    { name: 'handoff-tls', secret: { secretName: 'other-secret' } },
    { name: 'data', persistentVolumeClaim: { claimName: topology.claim } },
  ] }, handoffContainer, 'server'), /registered claim and subPaths/);
  assert.throws(() => verifyIssueWorkloadStorage(handoffSpec,
    { volumeMounts: [mount, { ...handoffMount, readOnly: false }] }, 'server'),
  /registered claim and subPaths/);
  assert.throws(() => verifyIssueWorkloadStorage(handoffSpec,
    { volumeMounts: [mount, handoffMount] }, 'ui'), /registered claim and subPaths/);
  assert.throws(() => verifyIssueWorkloadStorage({ ...spec, volumes: [
    ...spec.volumes, { name: 'scratch', emptyDir: {} },
  ] }, container, 'server'), /registered claim and subPaths/);
  const auth = { name: 'SERVER_AUTH_TOKEN', valueFrom: { secretKeyRef: {
    name: issueSlotCredentialBaseName(allocation) + topology.name_suffix, key: 'auth-token',
  } } };
  verifyIssueWorkloadCredential({ env: [auth] }, 'server', allocation);
  assert.throws(() => verifyIssueWorkloadCredential({ env: [auth] }, 'server',
    'f085a332-f874-4e22-88f3-0e6e2fa9ad13'), /current allocation/);
});

test('altering recorded Issue probe evidence changes the immutable receipt', () => {
  const proof = proofFixture('a'.repeat(40));
  assert.equal(proof.record.issue_deployment.issue_number, issueNumber);
  const changed = structuredClone(proof.record);
  changed.issue_deployment.allocation_id = 'f085a332-f874-4e22-88f3-0e6e2fa9ad13';
  assert.throws(() => indexRecord(changed), /execution_id|source digest/);
});

test('feedback cites the exact native attempt and immutable store receipt', () => {
  const fixture = proofFixture('a'.repeat(40));
  const feedback = issueEnvironmentFeedback(fixture.record, storeHead);
  assert.equal(feedback.issue_number, issueNumber);
  assert.equal(feedback.marker, '<!-- nession:issue-deployment:' + fixture.record.execution_id + ' -->');
  assert.ok(feedback.body.includes('/actions/runs/' + runId + '/attempts/' + attempt));
  assert.ok(feedback.body.includes('/blob/' + storeHead + '/' + fixture.storedPath));
  assert.throws(() => issueEnvironmentFeedback(fixture.record, 'acceptance-results'), /immutable Store revision/);
});

test('deployed bindings include only an earlier successful exact SHA of the same fenced allocation', () => {
  const current = proofFixture('a'.repeat(40));
  const earlier = proofFixture('b'.repeat(40), {
    identityRunId: 924, observedAt: '2026-12-08T00:01:00.000Z', desiredRequest: 'github:comment:119',
  });
  const other = proofFixture('c'.repeat(40), {
    identityRunId: 925, observedAt: '2026-12-08T00:01:01.000Z', desiredRequest: 'github:comment:118',
    allocationId: '7506c2cb-6239-42e8-9708-e6b8c965751a',
  });
  const records = [current, earlier, other].map(({ record, storedPath }) => ({ path: storedPath, record }));
  const selected = selectFreshDeploymentBinding({ environmentId: environment, sourceSha: 'a'.repeat(40), records });
  assert.equal(selected.snapshot.issue_deployment.execution_id, current.record.execution_id);
  assert.equal(selected.snapshot.previous_issue_deployment.execution_id, earlier.record.execution_id);
  assert.equal(selected.snapshot.previous_issue_deployment.source_sha, 'b'.repeat(40));
  assert.equal(selected.snapshot.previous_issue_deployment.allocation_id, allocation);
  const withoutEarlier = selectFreshDeploymentBinding({
    environmentId: environment, sourceSha: 'a'.repeat(40), records: [records[0], records[2]],
  });
  assert.equal(withoutEarlier.snapshot.previous_issue_deployment, undefined);
});

test('only completion feedback from the authenticated Actions bot with the immutable body is staged', async () => {
  const fixture = proofFixture('a'.repeat(40));
  const { body } = issueEnvironmentFeedback(fixture.record, storeHead);
  const comment = {
    id: 491, user: { id: 41898282, login: 'github-actions[bot]', type: 'Bot' },
    body, created_at: '2026-12-08T00:02:02Z',
    issue_url: 'https://api.github.com/repos/' + repository + '/issues/' + issueNumber,
  };
  let listing = [comment];
  async function get(endpoint) {
    if (endpoint.startsWith('issues/')) return listing;
    if (endpoint === 'contents/' + fixture.storedPath + '?ref=' + storeHead) {
      return contents(fixture.storedPath, fixture.record);
    }
    assert.fail('unexpected feedback read ' + endpoint);
  }
  assert.equal((await readIssueEnvironmentFeedback(fixture.record, { get, storeRevision: storeHead })).comment_id, comment.id);
  listing = [{ ...comment, user: { id: 5027, login: 'other-user', type: 'User' } }];
  assert.equal(await readIssueEnvironmentFeedback(fixture.record, { get, storeRevision: storeHead }), null);
  listing = [{ ...comment, body: body.replace('passed startup and health', 'had a build') }];
  assert.equal(await readIssueEnvironmentFeedback(fixture.record, { get, storeRevision: storeHead }), null);
  listing = [comment, { ...comment, id: comment.id + 1 }];
  await assert.rejects(() => readIssueEnvironmentFeedback(fixture.record, { get, storeRevision: storeHead }), /ambiguous/);
});

test('native comparison passed through canonical GitHub read boundary uses full immutable SHAs only', async t => {
  const endpoints = [];
  t.mock.method(globalThis, 'fetch', async url => {
    endpoints.push(url);
    return { ok: true, json: async () => ({ status: 'ahead' }) };
  });
  const get = githubFetcher('test-only-noncredential');
  const exact = 'compare/' + gitopsRevision + '...' + gitopsHead + '?per_page=1';
  assert.equal((await get(exact)).status, 'ahead');
  await assert.rejects(() => get('compare/main...' + gitopsHead + '?per_page=1'), /invalid GitHub read endpoint/);
  await assert.rejects(() => get('contents/../gitops'), /invalid GitHub read endpoint/);
  assert.deepEqual(endpoints, ['https://api.github.com/repos/' + repository + '/' + exact]);
});

test('deployed reuse binds closed ownership, native proof, exact archive and retained deployment', async () => {
  const prior = {
    issue_number: 5027, environment_id: environment, allocation_id: allocation, execution_id: 'a'.repeat(64),
    source_sha: 'b'.repeat(40), gitops_revision: 'c'.repeat(40), result: 'success', observed_at: '2026-12-08T01:00:00Z',
  };
  const current = {
    issue_number: issueNumber, environment_id: environment, allocation_id: '7506c2cb-6239-42e8-9708-e6b8c965751a',
    gitops_revision: 'd'.repeat(40), result: 'success', observed_at: '2026-12-08T02:00:00Z',
  };
  const actor = { id: 26139217 };
  const run = {
    id: 123, run_attempt: 1, workflow_id: 321, path: '.github/workflows/deploy-issue-environment.yml',
    event: 'workflow_dispatch', actor, triggering_actor: actor, head_sha: 'e'.repeat(40), head_branch: 'main',
    repository: { full_name: repository }, head_repository: { full_name: repository }, status: 'completed', conclusion: 'success',
  };
  const archived = {
    schema_version: 1, kind: 'nession_issue_environment_release', environment_id: environment,
    owner_issue: prior.issue_number, allocation_id: prior.allocation_id, claim_uid: topology.claim_uid,
    volume_name: topology.volume_name, volume_uid: topology.volume_uid,
    release_revision: 'f'.repeat(40), observed_gitops_revision: '1'.repeat(40),
    credential_transition_id: 'sha256:' + '9'.repeat(64),
    workloads_removed: true, data_reset: true, access_revoked: true, evidence_retained: true,
    cleanup_job_uid: 'cleanup-job', cleanup_pod_uid: 'cleanup-pod',
    credential_job_uid: 'credential-job', credential_pod_uid: 'credential-pod',
    retained_deployments: [{ execution_id: prior.execution_id, source_sha: prior.source_sha, gitops_revision: prior.gitops_revision }],
    platform_proof: { repository, run_id: run.id, run_attempt: 1, workflow_id: run.workflow_id,
      head_sha: run.head_sha, actor_id: actor.id, observed_at: '2026-12-08T01:31:00Z', receipt_sha256: '2'.repeat(64) },
  };
  const path = 'environments/issue-environment-releases/' + prior.allocation_id + '.json';
  const closed = { number: prior.issue_number, state: 'closed', closed_at: '2026-12-08T01:30:00Z' };
  const routes = {
    ['contents/' + path + '?ref=' + current.gitops_revision]: () => contents(path, archived),
    ['issues/' + prior.issue_number]: () => closed,
    ['actions/runs/' + run.id + '/attempts/1']: () => run,
  };
  const get = async endpoint => {
    assert.ok(Object.hasOwn(routes, endpoint), 'unexpected exact deployed Case read');
    return routes[endpoint]();
  };
  const result = await readIssueEnvironmentReallocation(prior, current, get);
  assert.equal(result.archive_path, path);
  assert.equal(result.retained_execution_id, prior.execution_id);
  assert.equal(result.replacement_allocation, current.allocation_id);
  for (const [target, field, wrong] of [
    [archived, 'data_reset', false], [archived, 'allocation_id', current.allocation_id],
    [archived, 'credential_job_uid', archived.cleanup_job_uid], [archived, 'retained_deployments', []],
    [closed, 'state', 'open'], [run, 'conclusion', 'failure'], [run, 'triggering_actor', { id: 17 }],
  ]) {
    const correct = target[field];
    target[field] = wrong;
    assert.equal(await readIssueEnvironmentReallocation(prior, current, get), null);
    target[field] = correct;
  }
});

test('admission CLI fails closed for denied or unknown decisions and emits the exact decision', async () => {
  const emitted = [];
  const log = line => emitted.push(JSON.parse(line));
  const base = {
    sourceRoot: '/fixture', number: '5319', expectedHead: 'a'.repeat(40), get: () => {
      throw new Error('the injected evaluator must replace the real read');
    },
  };
  for (const [decision, exitCode] of [
    [{ status: 'pass' }, 0],
    [{ status: 'not_required' }, 0],
    [{ status: 'pending', reason: 'deployment_proof_missing' }, 1],
    [{ status: 'fail', reason: 'deployment_proof_mismatch' }, 1],
    [{ status: 'unexpected' }, 1],
    [{}, 1],
  ]) {
    emitted.length = 0;
    const code = await runAdmissionCli({ ...base, log, evaluate: async () => decision });
    assert.equal(code, exitCode, 'wrong exit code for ' + JSON.stringify(decision));
    assert.deepEqual(emitted, [decision], 'the decision must be emitted unchanged');
  }
});

test('admission CLI exit policy accepts only pass and not_required', () => {
  assert.equal(admissionExitCode({ status: 'pass' }), 0);
  assert.equal(admissionExitCode({ status: 'not_required' }), 0);
  assert.equal(admissionExitCode({ status: 'pending' }), 1);
  assert.equal(admissionExitCode({ status: 'fail' }), 1);
  assert.equal(admissionExitCode({ status: 'PASS' }), 1);
  assert.equal(admissionExitCode({}), 1);
  assert.equal(admissionExitCode(null), 1);
  assert.equal(admissionExitCode(undefined), 1);
});


test('protected Staging Case demand reuses an attested descendant and refuses stale or competing work', async () => {
  const source = 'b'.repeat(40);
  const implementingSha = 'c'.repeat(40);
  const built = buildIdentity(source, '96', '14');
  const receipt = proofFixture(source).receipt;
  receipt.environment_id = 'staging';
  receipt.namespace = 'nession';
  delete receipt.issue_deployment;
  delete receipt.remote_observation;
  const stagingRoles = ['agent', 'server', 'ui', 'mcp'];
  receipt.role_contract = {schema_version: 1, roles: stagingRoles, overlays: environmentOverlayPaths('staging')};
  receipt.images = stagingRoles.map(role => ({...receipt.images[0], role, tag: snapshotTag(role, built)}));
  receipt.workloads = stagingRoles.map(role => ({...receipt.workloads[0], role,
    name: 'nession-' + role + '-staging', namespace: 'nession', uid: 'fixture-' + role,
    image: registry + ':' + snapshotTag(role, built) + '@' + pinned}));
  const issue = {number: 42, state: 'open', labels: ['requirement'], body: [
    '## Success Criteria', '- [ ] SC-06 Read Staging catalog', '', '## Acceptance Plan', '```yaml', 'acceptance:',
    '  SC-06:', '    when: deployed', '    environment: staging', '    method: case', '```', '',
    '## Acceptance Report', '| Criterion | Result | Evidence |', '|---|---|---|', '| SC-06 | Pending | - |',
  ].join('\n')};
  const {buildAcceptanceContext} = await import('./acceptance-executor.mjs');
  const context = buildAcceptanceContext(issue, 'post-merge', {targetRef: source, runId, method: 'case',
    deploymentBinding: {environment_id: 'staging', attested: true}});
  const binding = {issue: issue.number, criterion: 'SC-06', target_sha: source,
    case_tree_sha: 'a'.repeat(40), contract_sha256: context.contract_sha256};
  const site = {id: 'fixture', environment: 'staging', service: 'mcp', enabled: true, visibility: 'public',
    fqdn: 'fixture.example.invalid', route: {path: '/mcp', pathType: 'Exact'},
    gitops: {kustomization: 'kustomization.yaml', path: 'ingress.yaml', ingress: 'fixture'},
    backend: {service: 'mcp', port: 3000}};
  const ingress = [
    'kind: Ingress', 'metadata:', '  name: fixture', 'spec:', '  rules:',
    '    - host: fixture.example.invalid', '      http:', '        paths:',
    ...['/mcp', '/.well-known/oauth-protected-resource/mcp', '/.well-known/oauth-authorization-server']
      .flatMap(path => ['          - path: ' + path, '            pathType: Exact',
        '            backend:', '              service:', '                name: mcp',
        '                port:', '                  number: 3000']),
  ].join('\n');
  const readback = {
    'git/ref/heads/gitops': {object: {sha: gitopsRevision}},
    'branches/main': {name: 'main', protected: true, commit: {sha: source}},
    ['commits/' + implementingSha + '/pulls?per_page=100']: [{merge_commit_sha: implementingSha,
      body: 'Refs #42', merged_at: '2026-12-08', base: {ref: 'main', repo: {full_name: repository}},
      head: {repo: {full_name: repository}}}],
    ['compare/' + implementingSha + '...' + source]: {
      status: 'ahead', ahead_by: 1, behind_by: 0,
      base_commit: {sha: implementingSha}, merge_base_commit: {sha: implementingSha}},
    'actions/workflows/deploy-identity.yml/runs?branch=main&event=workflow_dispatch&status=in_progress&per_page=100':
      {total_count: 1, workflow_runs: [{id: runId, display_title: 'Deploy / Identity (staging)'}]},
  };
  const verify = (changes = {}) => planAttestedStagingCase({issue, binding, implementingSha,
    attestation: receipt, start: {run_id: runId, run_attempt: attempt},
    routeRegistry: {sites: [site], publicAllowlist: [site.id]},
    readGitOps: (_revision, file) => file === 'ingress.yaml' ? ingress : 'resources:\n  - ingress.yaml\n',
    get: async path => {
      const key = path.replace('/repos/' + repository + '/', '');
      assert.ok(readback[key], 'unknown fixture read ' + key);
      return changes[key] ?? readback[key];
    },
  });
  const plan = await verify();
  assert.equal(plan.kind, 'case');
  assert.equal(plan.implementing_sha, implementingSha);
  assert.equal(plan.target_sha, source);
  assert.equal(plan.case_tree_sha, binding.case_tree_sha);
  assert.match(plan.key, /^case:[a-f0-9]{64}$/);
  await assert.rejects(verify({'git/ref/heads/gitops': {object: {sha: gitopsHead}}}),
    /deployment is stale/);
  await assert.rejects(verify({
    'actions/workflows/deploy-identity.yml/runs?branch=main&event=workflow_dispatch&status=in_progress&per_page=100':
      {total_count: 2, workflow_runs: [{id: runId}, {id: runId + 1, display_title: 'Deploy / Identity (staging)'}]},
  }), /in-flight inventory is unknown/);
});
