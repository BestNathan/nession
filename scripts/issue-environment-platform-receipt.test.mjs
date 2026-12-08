import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { gzipSync, gunzipSync } from 'node:zlib';

import { SHARED_RWX_STAGING_01 as slot } from './development-environment-topology.mjs';
import { canonicalJson } from './lib/agent/harness/contract.mjs';
import {
  assertIssueEnvironmentPlatformReceiptFresh, authenticateIssueEnvironmentPlatformReceipt, buildIssueEnvironmentPlatformReceiptInput,
  selectIssueEnvironmentPlatformReceiptEnvironment, verifyIssueEnvironmentPlatformNativeReadback,
} from './issue-environment-platform-receipt.mjs';

const repository = 'BestNathan/nession';
const workflow = '.github/workflows/deploy-issue-environment.yml';
const actorId = 26139217;
const runId = 197351;
const proofAt = '2026-12-08T03:00:15Z';
const beforeDispatch = '2026-12-08T03:00:25Z';
const checkAt = Date.parse('2026-12-08T03:00:40Z');
const main = 'a'.repeat(40);
const revision = 'b'.repeat(40);
const fence = {
  environment_id: slot.environment_id, owner_issue: 5028,
  allocation_id: 'd0633eb8-28f6-4da5-b999-85e18889b730',
  release_revision: 'c'.repeat(40), gitops_revision: revision,
  claim_uid: slot.claim_uid, volume_name: slot.volume_name, volume_uid: slot.volume_uid,
};
const coverage = {
  nfs_aliases: true, volume_bindings: true, pod_consumers: true, namespace_network_policies: true,
};
const cleanupName = 'n-cln-' + '1'.repeat(32) + slot.name_suffix;
const credentialName = 'n-crd-' + '2'.repeat(32) + slot.name_suffix;
const jobs = {
  cleanup: { name: cleanupName, uid: 'job-one-uid', pod_uid: 'pod-one-uid' },
  credential: { name: credentialName, uid: 'job-two-uid' },
};

function meta(name, uid, namespace = slot.namespace) {
  return { name, uid, resourceVersion: '901', ...(namespace ? { namespace } : {}) };
}

function nativeFixture() {
  const claim = { kind: 'PersistentVolumeClaim', metadata: meta(slot.claim, slot.claim_uid),
    spec: { volumeName: slot.volume_name, accessModes: ['ReadWriteMany'] },
    status: { phase: 'Bound', accessModes: ['ReadWriteMany'] } };
  const volume = { kind: 'PersistentVolume', metadata: meta(slot.volume_name, slot.volume_uid, ''),
    spec: { claimRef: { name: slot.claim, namespace: slot.namespace, uid: slot.claim_uid },
      persistentVolumeReclaimPolicy: 'Retain', accessModes: ['ReadWriteMany'],
      nfs: { server: 'private-dev-nas.example.invalid', path: '/shared/dev' } },
    status: { phase: 'Bound' } };
  const local = {
    kind: 'Pod', metadata: { ...meta('local-observed', 'pod-local'), annotations: { token: 'opaque-token' } },
    spec: { volumes: [{ name: 'share', persistentVolumeClaim: { claimName: slot.claim } }],
      containers: [{ name: 'example', env: [{ name: 'PASSWORD', value: 'opaque-token' }],
        volumeMounts: [{ name: 'share', subPath: 'staging' }] }] },
    status: { phase: 'Running' },
  };
  const observedJob = {
    kind: 'Job', metadata: { ...meta(cleanupName, jobs.cleanup.uid), annotations: {
      'nession.dev/allocation-id': fence.allocation_id, 'nession.dev/release-revision': fence.release_revision,
    } },
    spec: { template: { metadata: { annotations: { 'nession.dev/allocation-id': fence.allocation_id } } } },
  };
  const jobPod = {
    kind: 'Pod',
    metadata: { ...meta(cleanupName + '-aaaaa', jobs.cleanup.pod_uid),
      ownerReferences: [{ kind: 'Job', name: cleanupName, uid: jobs.cleanup.uid, controller: true }] },
    spec: { volumes: [], containers: [{ name: 'cleanup' }] }, status: { phase: 'Succeeded' },
  };
  const policy = { kind: 'NetworkPolicy', metadata: meta('deny-with-cidr', 'policy-one'),
    spec: { podSelector: { matchLabels: { env: slot.env_label } },
      policyTypes: ['Egress'],
      egress: [{ to: [{ ipBlock: { cidr: '10.92.0.0/24' } }] }] } };
  return { claim, volume, pods: [local, jobPod], networkPolicies: [policy], job: observedJob };
}

function fixture() {
  const native = nativeFixture();
  const input = buildIssueEnvironmentPlatformReceiptInput({
    fence, coverage, observed_at: proofAt, jobs,
    nfs_server_aliases: ['PRIVATE-DEV-NAS.EXAMPLE.INVALID.', 'another-private-alias.example.invalid'],
    pods: native.pods, claims: [native.claim], volumes: [native.volume], networkPolicies: native.networkPolicies,
  });
  const event = {
    ref: 'refs/heads/main', repository: { full_name: repository }, sender: { id: actorId },
    inputs: { action: 'release-proof', platform_receipt: input },
  };
  const env = {
    GITHUB_ACTIONS: 'true', GITHUB_EVENT_NAME: 'workflow_dispatch', GITHUB_REPOSITORY: repository,
    GITHUB_REF: 'refs/heads/main', GITHUB_WORKFLOW_REF: repository + '/' + workflow + '@refs/heads/main',
    GITHUB_SHA: main, GITHUB_WORKFLOW_SHA: main, GITHUB_RUN_ID: String(runId),
    GITHUB_RUN_ATTEMPT: '1', GITHUB_ACTOR_ID: String(actorId),
  };
  const run = {
    id: runId, run_attempt: 1, workflow_id: 8191, path: workflow, created_at: beforeDispatch,
    event: 'workflow_dispatch', head_branch: 'main', head_sha: main, status: 'in_progress',
    repository: { full_name: repository }, head_repository: { full_name: repository },
    actor: { id: actorId }, triggering_actor: { id: actorId },
  };
  const routes = {
    ['actions/runs/' + runId + '/attempts/1']: run,
    'actions/workflows/deploy-issue-environment.yml': { id: run.workflow_id, path: workflow },
    'git/ref/heads/main': { ref: 'refs/heads/main', object: { type: 'commit', sha: main } },
    'git/ref/heads/gitops': { ref: 'refs/heads/gitops', object: { type: 'commit', sha: revision } },
  };
  const args = { event, env, expected: fence, now: () => checkAt, get: async path => {
    assert.ok(Object.hasOwn(routes, path), 'unexpected GitHub read ' + path);
    return structuredClone(routes[path]);
  } };
  return { input, native, args, event, env, run, routes };
}

test('authenticates compact owner-only dispatch payload and preserves only redacted facts', async () => {
  const { args, event, input, native } = fixture();
  assert.equal(selectIssueEnvironmentPlatformReceiptEnvironment(event), slot.environment_id);
  for (const secret of ['opaque-token', 'private-dev-nas', 'another-private-alias', '10.92.0.0/24'])
    assert.ok(!input.includes(secret));
  const result = await authenticateIssueEnvironmentPlatformReceipt(args);
  assert.equal(result.source.run_id, runId);
  assert.equal(result.source.actor_id, actorId);
  assert.deepEqual(result.jobs, jobs);
  assert.equal(result.scope.complete, true);
  assert.equal(result.scope.observed_at, proofAt);
  assert.equal(result.scope.gitops_revision, revision);
  assert.ok(result.scope.nfs_server_aliases.every(name => /^h-[a-f0-9]{40}$/.test(name)));
  assert.deepEqual(verifyIssueEnvironmentPlatformNativeReadback(result, { ...native, job_role: 'cleanup' }).verified, true);
});

test('rejects bot/forged/rerun/branch or stale native workflow identity', async () => {
  for (const mutate of [
    f => { f.event.sender.id = 41898282; },
    f => { f.env.GITHUB_RUN_ATTEMPT = '2'; },
    f => { f.env.GITHUB_WORKFLOW_REF = repository + '/' + workflow + '@refs/heads/other'; },
    f => { f.run.triggering_actor.id = 41898282; },
    f => { f.run.path = '.github/workflows/other.yml'; },
    f => { f.run.head_repository.full_name = 'fork/nession'; },
    f => { f.run.status = 'completed'; },
  ]) {
    const f = fixture();
    mutate(f);
    await assert.rejects(() => authenticateIssueEnvironmentPlatformReceipt(f.args), /owner|workflow|run/i);
  }
});

test('rejects incomplete, noncanonical, stale, future or moved release transport', async () => {
  for (const mutate of [
    doc => { doc.coverage.nfs_aliases = false; },
    doc => { doc.fence.allocation_id = 'fd633eb8-28f6-4da5-b999-85e18889b730'; },
    doc => { doc.observed_at = '2026-12-08T02:00:00Z'; },
    doc => { doc.observed_at = '2026-12-08T03:00:30Z'; },
    doc => { delete doc.scope.volumes; },
    doc => { doc.scope.pods[0].metadata.secrets = { arbitrary: true }; },
  ]) {
    const f = fixture();
    const doc = JSON.parse(f.input);
    mutate(doc);
    f.event.inputs.platform_receipt = canonicalJson(doc);
    await assert.rejects(() => authenticateIssueEnvironmentPlatformReceipt(f.args), /fence|receipt|bounds|stale|inventory|coverage/i);
  }
  const f = fixture();
  f.event.inputs.platform_receipt = ' ' + f.input;
  await assert.rejects(() => authenticateIssueEnvironmentPlatformReceipt(f.args), /canonical/);
  f.event.inputs.platform_receipt = f.input;
  f.routes['git/ref/heads/gitops'].object.sha = main;
  await assert.rejects(() => authenticateIssueEnvironmentPlatformReceipt(f.args), /GitOps/);
});

test('fails closed on named PV, Pod inventory or current native Job/Pod drift', async () => {
  const { args, native } = fixture();
  const proof = await authenticateIssueEnvironmentPlatformReceipt(args);
  const checked = { ...native, job_role: 'cleanup' };
  for (const modify of [
    v => { v.volume.spec.nfs.path = '/different'; },
    v => { v.volume.metadata.uid = 'replaced-volume'; },
    v => { v.pods[0].metadata.resourceVersion = '999'; },
    v => { v.pods.pop(); },
    v => { v.job.metadata.uid = 'unrelated-job'; },
    v => { v.pods[1].metadata.ownerReferences[0].uid = 'unrelated-job'; },
  ]) {
    const changed = structuredClone(checked);
    modify(changed);
    assert.throws(() => verifyIssueEnvironmentPlatformNativeReadback(proof, changed), /native|drift/);
  }
});

test('operator projection never trims an explicitly truncated native inventory', () => {
  const native = nativeFixture();
  const input = {
    fence, coverage, observed_at: proofAt, nfs_server_aliases: [native.volume.spec.nfs.server],
    pods: { kind: 'PodList', items: native.pods, metadata: { continue: 'more' } },
    claims: [native.claim], volumes: [native.volume], networkPolicies: native.networkPolicies,
  };
  assert.throws(() => buildIssueEnvironmentPlatformReceiptInput(input), /paginated or incomplete/);
  input.pods.metadata = { remainingItemCount: 1 };
  assert.throws(() => buildIssueEnvironmentPlatformReceiptInput(input), /paginated or incomplete/);
  input.pods.metadata = {};
  assert.doesNotThrow(() => buildIssueEnvironmentPlatformReceiptInput(input));
});

test('deterministic host redaction is matched to native storage only after independent readback', async () => {
  const { args, native } = fixture();
  const proof = await authenticateIssueEnvironmentPlatformReceipt(args);
  const result = verifyIssueEnvironmentPlatformNativeReadback(proof, native);
  assert.equal(result.volume.spec.nfs.server, proof.scope.volumes[0].spec.nfs.server);
  assert.ok(proof.scope.nfs_server_aliases.includes(result.volume.spec.nfs.server));
  assert.notEqual(result.volume.spec.nfs.server, native.volume.spec.nfs.server);
  const drifted = structuredClone(native);
  drifted.volume.spec.nfs.server = 'unexpected-private-host.example.invalid';
  assert.throws(() => verifyIssueEnvironmentPlatformNativeReadback(proof, drifted), /native.*drift/);
});

test('rejects an oversized compact transport and an optional Job UID outside the selected release Job', async () => {
  const f = fixture();
  f.event.inputs.platform_receipt += ' '.repeat(48 * 1024);
  await assert.rejects(() => authenticateIssueEnvironmentPlatformReceipt(f.args), /bounds|unbounded/);
  const payload = JSON.parse(f.input);
  payload.jobs.cleanup.name = credentialName;
  f.event.inputs.platform_receipt = canonicalJson(payload);
  await assert.rejects(() => authenticateIssueEnvironmentPlatformReceipt(f.args), /native Job name/);
});

test('pre-push freshness guard expires previously authenticated owner evidence without an API read', async () => {
  const { args } = fixture();
  const proof = await authenticateIssueEnvironmentPlatformReceipt(args);
  assert.doesNotThrow(() => assertIssueEnvironmentPlatformReceiptFresh(proof, { now: () => checkAt }));
  assert.throws(() => assertIssueEnvironmentPlatformReceiptFresh(proof, {
    now: () => Date.parse(proofAt) + 120001,
  }), /stale/);
});

test('offline CLI emits the bounded dispatch input and no private source values', t => {
  const top = mkdtempSync(join(tmpdir(), 'nession-platform-receipt-test-'));
  t.after(() => rmSync(top, { recursive: true, force: true }));
  const path = join(top, 'operator.json');
  const native = nativeFixture();
  writeFileSync(path, JSON.stringify({
    fence, coverage, observed_at: proofAt, jobs,
    nfs_server_aliases: [native.volume.spec.nfs.server],
    pods: native.pods, claims: [native.claim], volumes: [native.volume], networkPolicies: native.networkPolicies,
  }), { mode: 0o600 });
  const output = execFileSync(process.execPath, [
    'scripts/issue-environment-platform-receipt.mjs', 'dispatch-input', path,
  ], { encoding: 'utf8' });
  assert.ok(Buffer.byteLength(output) < 65000);
  assert.ok(!output.includes('opaque-token') && !output.includes('private-dev-nas') && !output.includes('10.92.0.0/24'));
  const event = { inputs: JSON.parse(output) };
  assert.equal(selectIssueEnvironmentPlatformReceiptEnvironment(event), slot.environment_id);
});

test('compresses complete oversized scope in one bounded JSON input without dropping consumers', async () => {
  const native = nativeFixture();
  const many = Array.from({ length: 117 }, (_, index) => {
    const pod = structuredClone(native.pods[0]);
    pod.metadata.name = 'synthetic-platform-observed-pod-' + index;
    pod.metadata.uid = 'synthetic-platform-pod-' + index;
    pod.spec.containers[0].volumeMounts.push(...Array.from({ length: 7 }, (_, mount) =>
      ({ name: 'share', subPath: 'fixture-disjoint-path-' + mount + '/directory-for-' + index })));
    return pod;
  });
  const encoded = buildIssueEnvironmentPlatformReceiptInput({
    fence, coverage, observed_at: proofAt, jobs,
    nfs_server_aliases: [native.volume.spec.nfs.server],
    pods: many, claims: [native.claim], volumes: [native.volume], networkPolicies: native.networkPolicies,
  });
  const packed = JSON.parse(encoded);
  assert.equal(packed.encoding, 'gzip+base64url');
  assert.ok(Buffer.byteLength(encoded) < 48 * 1024);
  const payload = gunzipSync(Buffer.from(packed.receipt, 'base64url')).toString('utf8');
  assert.ok(Buffer.byteLength(payload) > 48 * 1024);
  assert.equal(JSON.parse(payload).scope.pods.length, many.length);
  const f = fixture();
  f.event.inputs.platform_receipt = encoded;
  const proof = await authenticateIssueEnvironmentPlatformReceipt(f.args);
  assert.equal(proof.scope.pods.length, many.length);
  assert.equal(proof.source.receipt_sha256, createHash('sha256').update(payload).digest('hex'));
});

test('rejects unsupported encodings, malformed compressed data and bounded-output decompression overflow', async () => {
  const f = fixture();
  for (const payload of [
    { encoding: 'zip+base64', receipt: 'AA' },
    { encoding: 'gzip+base64url', receipt: 'AA==' },
    { encoding: 'gzip+base64url', receipt: 'AA' },
    { encoding: 'gzip+base64url', receipt: gzipSync('X'.repeat(256 * 1024 + 1)).toString('base64url') },
  ]) {
    f.event.inputs.platform_receipt = canonicalJson(payload);
    await assert.rejects(() => authenticateIssueEnvironmentPlatformReceipt(f.args), /encoding|compressed|bound/);
  }
});
