import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { SHARED_RWX_STAGING_01 as topology } from './development-environment-topology.mjs';
import { issueSlotCredentialBaseName } from './issue-environment-contract.mjs';
import { ISSUE_ENVIRONMENT_TOOL_IMAGE_INDEX_DIGEST, ISSUE_ENVIRONMENT_TOOL_IMAGE_MIRRORS } from './issue-environment-image.mjs';
import {
  renderIssueEnvironmentCredentialProofJob,
  verifyIssueEnvironmentCredentialProof,
  issueEnvironmentCredentialTransitionId,
  issueEnvironmentCredentialProofJobName,
  verifyIssueEnvironmentCredentialProofManifest,
} from './issue-environment-credential-proof.mjs';

const allocation = 'be3cd7da-70ea-412b-a0b3-aa40581ac8be';
const issue = 5028;
const revision = '1'.repeat(40);
const jobUid = '3fccecc2-8762-44e9-a258-da2c9990156a';
const podUid = '4dccecc2-8762-44e9-a258-da2c9990156a';
const oldValue = 'a'.repeat(64);
const newValue = 'b'.repeat(64);
const sha256 = text => 'sha256:' + createHash('sha256').update(text).digest('hex');

function fixture() {
  const scope = { environment_id: topology.environment_id, owner_issue: issue, allocation_id: allocation };
  const fence = { ...scope, release_revision: revision };
  const slot = {
    ...scope, state: 'releasing',
    credential_digest: sha256(oldValue), revocation_digest: sha256(newValue),
  };
  return {
    pool: { schema_version: 1, slots: [slot] }, gitops_revision: revision,
    expected: { ...fence, job_uid: jobUid },
    cleanup: { ...fence, job_uid: 'cleanup-job-uid', pod_uid: 'cleanup-pod-uid',
      data_reset: true, workloads_removed: true },
    credential_attempt_id: 303,
    networkPolicies: [{ metadata: { namespace: topology.namespace }, spec: {
      podSelector: { matchLabels: { env: topology.env_label } }, policyTypes: ['Ingress', 'Egress'],
    } }],
  };
}

function proofEnvironment(job) {
  const template = job.spec.template;
  const container = template.spec.containers[0];
  return Object.fromEntries(container.env.map(entry => {
    if (entry.value !== undefined) return [entry.name, entry.value];
    const path = entry.valueFrom.fieldRef.fieldPath;
    if (path === 'metadata.uid') return [entry.name, podUid];
    if (path.includes('controller-uid')) return [entry.name, jobUid];
    const key = path.split("'")[1];
    assert.ok(template.metadata.annotations[key]);
    return [entry.name, template.metadata.annotations[key]];
  }));
}

function completeFixture() {
  const input = fixture();
  const job = renderIssueEnvironmentCredentialProofJob(input);
  job.metadata.name += topology.name_suffix;
  job.metadata.uid = jobUid;
  job.spec.template.spec.serviceAccountName += topology.name_suffix;
  const labels = {
    ...job.spec.template.metadata.labels,
    'batch.kubernetes.io/controller-uid': jobUid,
    'batch.kubernetes.io/job-name': job.metadata.name,
  };
  job.spec.template.metadata.labels = labels;
  job.spec.selector = { matchLabels: { 'batch.kubernetes.io/controller-uid': jobUid } };
  job.status = { succeeded: 1, conditions: [{ type: 'Complete', status: 'True' }] };
  const env = proofEnvironment(job);
  const message = {
    schema_version: 1, kind: 'nession_issue_environment_credential_proof',
    environment_id: topology.environment_id, owner_issue: issue, allocation_id: allocation,
    release_revision: revision, credential_transition_id: env.NESSION_CREDENTIAL_TRANSITION_ID,
    cleanup_job_uid: input.cleanup.job_uid, cleanup_pod_uid: input.cleanup.pod_uid,
    job_uid: jobUid, pod_uid: podUid, access_revoked: true,
  };
  const pod = {
    apiVersion: 'v1', kind: 'Pod',
    metadata: {
      name: (job.metadata.name + '-').slice(0, 58) + 'vwlsx', namespace: topology.namespace, uid: podUid,
      annotations: { ...job.spec.template.metadata.annotations }, labels,
      ownerReferences: [{ apiVersion: 'batch/v1', kind: 'Job', controller: true, name: job.metadata.name, uid: jobUid }],
    },
    spec: { ...structuredClone(job.spec.template.spec), nodeName: 'test-node' },
    status: { phase: 'Succeeded', containerStatuses: [{ name: 'credential-proof',
      imageID: job.spec.template.spec.containers[0].image, restartCount: 0,
      state: { terminated: { reason: 'Completed', exitCode: 0, message: JSON.stringify(message) } },
    }] },
  };
  return { ...input, job, pods: [pod], message };
}

test('renders exactly the allocation-specific mounted key, fixed image and deny policy', () => {
  const input = fixture();
  const job = renderIssueEnvironmentCredentialProofJob(input);
  const spec = job.spec.template.spec;
  assert.equal(spec.automountServiceAccountToken, false);
  assert.equal(spec.enableServiceLinks, false);
  assert.deepEqual(spec.nodeSelector, { 'kubernetes.io/arch': 'amd64', 'kubernetes.io/os': 'linux' });
  assert.equal(spec.volumes.length, 1);
  assert.equal(spec.volumes[0].secret.secretName, issueSlotCredentialBaseName(allocation) + topology.name_suffix);
  assert.deepEqual(spec.volumes[0].secret.items, [{ key: 'auth-token', path: 'auth-token' }]);
  assert.equal(spec.containers[0].volumeMounts[0].readOnly, true);
  assert.ok(!JSON.stringify(job).includes(newValue));
  assert.ok(!JSON.stringify(job).includes(oldValue));
});

test('real shell probe reads only fixture file and emits no value or digest on success or mismatch', t => {
  const input = fixture();
  const job = renderIssueEnvironmentCredentialProofJob(input);
  const work = mkdtempSync(join(tmpdir(), 'nession-credential-proof-'));
  t.after(() => rmSync(work, { recursive: true, force: true }));
  const tokenFile = join(work, 'auth-token');
  const resultFile = join(work, 'termination-log');
  const container = job.spec.template.spec.containers[0];
  const program = container.args[0].replaceAll('/run/issue-credential/auth-token', tokenFile)
    .replaceAll('/dev/termination-log', resultFile);
  const run = () => spawnSync('sh', ['-ec', program], {
    env: { PATH: process.env.PATH, ...proofEnvironment(job) }, encoding: 'utf8',
  });
  writeFileSync(tokenFile, oldValue);
  const stale = run();
  assert.equal(stale.status, 1);
  assert.equal(stale.stdout, '');
  assert.equal(stale.stderr, '');
  assert.equal(existsSync(resultFile), false);
  writeFileSync(tokenFile, newValue);
  const accepted = run();
  assert.equal(accepted.status, 0);
  assert.equal(accepted.stdout, '');
  assert.equal(accepted.stderr, '');
  const raw = readFileSync(resultFile, 'utf8');
  for (const secret of [newValue, oldValue, sha256(newValue), sha256(oldValue)])
    assert.ok(!raw.includes(secret));
  const parsed = JSON.parse(raw);
  assert.equal(parsed.access_revoked, true);
  assert.equal(parsed.job_uid, jobUid);
  assert.equal(parsed.pod_uid, podUid);
  assert.equal(parsed.cleanup_job_uid, input.cleanup.job_uid);
  assert.equal(parsed.credential_transition_id, issueEnvironmentCredentialTransitionId(input));
  const nativeFixture = completeFixture();
  nativeFixture.pods[0].status.containerStatuses[0].state.terminated.message = raw;
  assert.deepEqual(verifyIssueEnvironmentCredentialProof(nativeFixture), parsed);
});

test('verifies exact native Job and Pod evidence with no digest disclosure', () => {
  const input = completeFixture();
  const manifest = structuredClone(input.job);
  delete manifest.metadata.uid;
  delete manifest.spec.selector;
  delete manifest.status;
  assert.equal(verifyIssueEnvironmentCredentialProofManifest({ ...input, job: manifest }), input.job.metadata.name);
  assert.equal(issueEnvironmentCredentialProofJobName(input) + topology.name_suffix, input.job.metadata.name);
  assert.deepEqual(verifyIssueEnvironmentCredentialProof(input), input.message);
});

test('binds the Pod to the API generateName rule at the 58-character Job-name boundary', () => {
  const accepted = completeFixture();
  assert.equal(accepted.job.metadata.name.length, 58);
  assert.equal(accepted.pods[0].metadata.name, accepted.job.metadata.name + 'vwlsx');
  assert.deepEqual(verifyIssueEnvironmentCredentialProof(accepted), accepted.message);
  for (const mutate of [
    f => { f.pods[0].metadata.name = f.job.metadata.name; },
    f => { f.pods[0].metadata.name = f.job.metadata.name + '-vwlsx'; },
    f => { f.pods[0].metadata.name = f.job.metadata.name + 'vwlsxz'; },
    f => { f.pods[0].metadata.name = f.job.metadata.name + 'vwlsa'; },
    f => { f.pods[0].metadata.name = 'other-' + 'e'.repeat(32) + 'vwlsx'; },
  ]) {
    const input = completeFixture();
    mutate(input);
    assert.throws(() => verifyIssueEnvironmentCredentialProof(input), /no unique successful Pod/);
  }
});

test('rejects stale allocation, release revision, missing cleanup and unstaged rotation', () => {
  for (const mutate of [
    f => { f.expected.allocation_id = '47cc9f56-7248-4ba8-a4b7-daf9480bd64e'; },
    f => { f.gitops_revision = '7'.repeat(40); },
    f => { f.pool.slots[0].state = 'allocated'; },
    f => { f.pool.slots[0].revocation_digest = f.pool.slots[0].credential_digest; },
    f => { f.cleanup.data_reset = false; },
    f => { f.cleanup.release_revision = '2'.repeat(40); },
  ]) {
    const input = fixture();
    mutate(input);
    assert.throws(() => renderIssueEnvironmentCredentialProofJob(input), /release|rotation|revocation|cleanup/i);
  }
});

test('rejects a substituted Job, Pod, another attempt and a mismatched image', () => {
  for (const mutate of [
    f => { f.job.metadata.uid = 'replacement-job'; },
    f => { f.pods[0].metadata.ownerReferences[0].uid = 'another-job'; },
    f => { f.pods[0].metadata.uid = 'replacement-pod'; },
    f => { f.credential_attempt_id++; },
    f => { f.pods[0].status.containerStatuses[0].imageID = 'ghcr.io/bestnathan/nession@sha256:' + '8'.repeat(64); },
    f => { f.pods.push({ ...structuredClone(f.pods[0]), metadata: { ...f.pods[0].metadata, name: 'unexpected-pod' } }); },
  ]) {
    const input = completeFixture();
    mutate(input);
    assert.throws(() => verifyIssueEnvironmentCredentialProof(input), /Job|Pod|receipt|proof/i);
  }
});

test('the pinned tool build may prove itself through its recorded trusted mirror digest', () => {
  const input = completeFixture();
  const [repository, digest] = Object.entries(ISSUE_ENVIRONMENT_TOOL_IMAGE_MIRRORS)[0];
  input.pods[0].status.containerStatuses[0].imageID = 'docker-pullable://' + repository + '@' + digest;
  assert.equal(verifyIssueEnvironmentCredentialProof(input).access_revoked, true);
});

test('the exact OCI index proves the pinned linux/amd64 credential execution', () => {
  const input = completeFixture();
  input.pods[0].status.containerStatuses[0].imageID =
    'ghcr.io/bestnathan/nession@' + ISSUE_ENVIRONMENT_TOOL_IMAGE_INDEX_DIGEST;
  assert.equal(verifyIssueEnvironmentCredentialProof(input).access_revoked, true);
  input.pods[0].spec.nodeSelector['kubernetes.io/arch'] = 'arm64';
  assert.throws(() => verifyIssueEnvironmentCredentialProof(input), /Pod/);
});

test('the credential receipt fails closed for an unrecorded digest or unknown mirror repository', () => {
  const [repository, digest] = Object.entries(ISSUE_ENVIRONMENT_TOOL_IMAGE_MIRRORS)[0];
  for (const imageID of [
    repository + '@sha256:' + 'c'.repeat(64),
    'registry.example.invalid/nession@' + digest,
  ]) {
    const input = completeFixture();
    input.pods[0].status.containerStatuses[0].imageID = imageID;
    assert.throws(() => verifyIssueEnvironmentCredentialProof(input), /image-pinned credential termination receipt/);
  }
});

test('rejects token, image, command, Secret scope and network mutations in either template or live Pod', () => {
  for (const fromJob of [true, false]) {
    for (const mutate of [
      s => { s.automountServiceAccountToken = true; },
      s => { s.hostNetwork = true; },
      s => { s.nodeSelector['kubernetes.io/arch'] = 'arm64'; },
      s => { s.containers[0].args[0] = 'printf forged'; },
      s => { s.containers[0].env[0].value = 'unexpected'; },
      s => { s.containers[0].volumeMounts[0].subPath = 'another'; },
      s => { s.volumes[0].secret.secretName = 'shared-production-secret'; },
      s => { s.volumes[0].secret.items.push({ key: 'second-key', path: 'second-file' }); },
      s => { s.volumes.push({ name: 'shared-claim', persistentVolumeClaim: { claimName: topology.claim } }); },
    ]) {
      const input = completeFixture();
      mutate(fromJob ? input.job.spec.template.spec : input.pods[0].spec);
      assert.throws(() => verifyIssueEnvironmentCredentialProof(input), /spec|expected/i);
    }
  }
  const permissive = completeFixture();
  permissive.job.spec.template.metadata.labels.env = topology.env_label;
  permissive.networkPolicies.push({
    metadata: { namespace: topology.namespace },
    spec: { podSelector: { matchLabels: { env: topology.env_label } }, policyTypes: ['Egress'], egress: [{}] },
  });
  delete permissive.job.metadata.uid;
  delete permissive.job.spec.selector;
  assert.throws(() => verifyIssueEnvironmentCredentialProofManifest(permissive), /egress/);
  const missing = completeFixture();
  missing.networkPolicies = [];
  assert.throws(() => verifyIssueEnvironmentCredentialProof(missing), /egress/);
});

test('rejects missing or forged success, unrelated transition and receipts carrying extra fields', () => {
  for (const mutate of [
    t => { delete t.message; },
    t => { t.exitCode = 1; },
    t => { t.message = t.message.replace(revision, '3'.repeat(40)); },
    t => { t.message = t.message.replace('cleanup-job-uid', 'unrelated-cleanup'); },
    t => {
      const receipt = JSON.parse(t.message);
      receipt.credential_transition_id = 'sha256:' + '4'.repeat(64);
      t.message = JSON.stringify(receipt);
    },
    t => { t.message = JSON.stringify({ ...JSON.parse(t.message), digest: 'should not be retained' }); },
  ]) {
    const input = completeFixture();
    mutate(input.pods[0].status.containerStatuses[0].state.terminated);
    assert.throws(() => verifyIssueEnvironmentCredentialProof(input), /receipt/);
  }
});

test('specified Kubernetes defaulting may not change Job retry, lifetime or Pod security', () => {
  const native = completeFixture();
  Object.assign(native.job.spec, {
    completionMode: 'NonIndexed', manualSelector: false, suspend: false, podReplacementPolicy: 'TerminatingOrFailed',
  });
  for (const spec of [native.job.spec.template.spec, native.pods[0].spec]) {
    Object.assign(spec, { dnsPolicy: 'ClusterFirst', preemptionPolicy: 'PreemptLowerPriority',
      schedulerName: 'default-scheduler', priority: 0, terminationGracePeriodSeconds: 30,
      serviceAccount: spec.serviceAccountName,
      tolerations: [{ key: 'node.kubernetes.io/not-ready', operator: 'Exists', effect: 'NoExecute', tolerationSeconds: 300 }] });
    Object.assign(spec.containers[0], { imagePullPolicy: 'IfNotPresent', terminationMessagePath: '/dev/termination-log' });
  }
  assert.deepEqual(verifyIssueEnvironmentCredentialProof(native), native.message);
  native.job.spec.ttlSecondsAfterFinished = 0;
  assert.throws(() => verifyIssueEnvironmentCredentialProof(native), /bounded credential proof attempt/);
});

test('same receipt cannot prove a different committed rotated digest or cleanup receipt', () => {
  const input = completeFixture();
  const transition = issueEnvironmentCredentialTransitionId(input);
  input.pool.slots[0].revocation_digest = sha256('different fixture bytes');
  assert.notEqual(issueEnvironmentCredentialTransitionId(input), transition);
  assert.throws(() => verifyIssueEnvironmentCredentialProof(input), /release and transition fence/);
  input.pool.slots[0].revocation_digest = sha256(newValue);
  input.cleanup.job_uid = 'changed-cleanup';
  assert.notEqual(issueEnvironmentCredentialTransitionId(input), transition);
  assert.throws(() => verifyIssueEnvironmentCredentialProof(input), /release and transition fence/);
});

test('the existing globally denying slot policy suffices when allowing peers require the workload label', () => {
  const input = completeFixture();
  input.networkPolicies = [
    { metadata: { namespace: topology.namespace }, spec: {
      podSelector: { matchLabels: { env: topology.env_label } }, policyTypes: ['Ingress', 'Egress'],
    } },
    { metadata: { namespace: topology.namespace }, spec: {
      podSelector: { matchLabels: { env: topology.env_label, 'nession.dev/slot-workload': 'true' } },
      policyTypes: ['Ingress', 'Egress'], ingress: [{}], egress: [{}],
    } },
  ];
  assert.equal(renderIssueEnvironmentCredentialProofJob(input).spec.template.metadata.labels.env, topology.env_label);
  assert.deepEqual(verifyIssueEnvironmentCredentialProof(input), input.message);
  input.pods[0].metadata.labels['nession.dev/slot-workload'] = 'true';
  assert.throws(() => verifyIssueEnvironmentCredentialProof(input), /registered credential selector/);
});
