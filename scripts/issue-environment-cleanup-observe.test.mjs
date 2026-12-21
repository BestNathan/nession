import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import test from 'node:test';
import { SHARED_RWX_STAGING_01 as topology } from './development-environment-topology.mjs';
import { verifyIssueEnvironmentQuiescence, verifyIssueEnvironmentCleanup } from './issue-environment-cleanup-observe.mjs';
import { renderIssueEnvironmentCleanupJob } from './issue-environment-cleanup-job.mjs';
import { ISSUE_ENVIRONMENT_TOOL_IMAGE, ISSUE_ENVIRONMENT_TOOL_IMAGE_INDEX_DIGEST, ISSUE_ENVIRONMENT_TOOL_IMAGE_MIRRORS } from './issue-environment-image.mjs';
import { advanceIssueEnvironmentRelease } from './issue-environment-release.mjs';
import {
  issueEnvironmentCredentialProofJobName, issueEnvironmentCredentialTransitionId,
  renderIssueEnvironmentCredentialProofJob, verifyIssueEnvironmentCredentialProof,
} from './issue-environment-credential-proof.mjs';

const { namespace, name_suffix: suffix, env_label: envLabel, claim: claimName, subpaths } = topology;
const allocation = 'be3cd7da-70ea-412b-a0b3-aa40581ac8be';
const revision = 'a'.repeat(40);
const image = 'ghcr.io/bestnathan/nession-cleanup@sha256:' + 'b'.repeat(64);
const jobUid = 'fixed-job-uid';
const podUid = 'fixed-pod-uid';
const jobName = 'nession-slot-cleanup';
const imageEnv = {
  NESSION_CLEANUP_ENVIRONMENT_ID: "metadata.annotations['nession.dev/environment-id']",
  NESSION_CLEANUP_OWNER_ISSUE: "metadata.annotations['nession.dev/owner-issue']",
  NESSION_CLEANUP_ALLOCATION_ID: "metadata.annotations['nession.dev/allocation-id']",
  NESSION_CLEANUP_RELEASE_REVISION: "metadata.annotations['nession.dev/release-revision']",
  NESSION_CLEANUP_JOB_UID: "metadata.labels['batch.kubernetes.io/controller-uid']",
  NESSION_CLEANUP_POD_UID: 'metadata.uid',
};
const annotations = {
  'nession.dev/environment-id': topology.environment_id,
  'nession.dev/owner-issue': '5028',
  'nession.dev/allocation-id': allocation,
  'nession.dev/release-revision': revision,
};

function boundClaim(name, root, uid) {
  const pvc = {
    metadata: { namespace, name, uid: uid + '-pvc' },
    spec: { volumeName: uid + '-name', accessModes: ['ReadWriteMany'], volumeMode: 'Filesystem' },
    status: { phase: 'Bound', accessModes: ['ReadWriteMany'] },
  };
  const pv = {
    metadata: { name: pvc.spec.volumeName, uid: uid + '-pv' },
    spec: {
      claimRef: { namespace, name, uid: pvc.metadata.uid }, accessModes: ['ReadWriteMany'],
      persistentVolumeReclaimPolicy: 'Retain', volumeMode: 'Filesystem',
      nfs: { server: 'nfs.example.invalid', path: root },
    },
    status: { phase: 'Bound' },
  };
  return { pvc, pv };
}

function fixture() {
  const { pvc: claim, pv: volume } = boundClaim(claimName, '/shared', 'approved');
  const { pvc: legacyClaim, pv: legacyVolume } = boundClaim('nession-server-data-staging-01', '/shared/staging-01', 'legacy');
  const deployments = ['agent', 'server', 'ui'].map(role => ({
    metadata: { namespace, name: 'nession-' + role + suffix, uid: 'uid-' + role, generation: 7 },
    spec: { replicas: 0, selector: { matchLabels: { env: envLabel } },
      template: { metadata: { labels: { env: envLabel } } } },
    status: { observedGeneration: 7, replicas: 0 },
  }));
  const otherPod = {
    metadata: { namespace, uid: 'old-pod', name: 'nession-agent-staging' },
    spec: {
      volumes: [
        { name: 'shared', persistentVolumeClaim: { claimName } },
        { name: 'legacy', persistentVolumeClaim: { claimName: legacyClaim.metadata.name } },
        { name: 'cgroup', hostPath: { path: '/sys/fs/cgroup', type: 'Directory' } },
      ],
      containers: [{ name: 'agent', volumeMounts: [
        { name: 'shared', mountPath: '/data', subPath: 'staging' },
        { name: 'legacy', mountPath: '/legacy' },
        { name: 'cgroup', mountPath: '/sys/fs/cgroup' },
      ] }],
    },
    status: { phase: 'Running' },
  };
  const expected = {
    environment_id: topology.environment_id, owner_issue: 5028, allocation_id: allocation,
    release_revision: revision, claim_uid: claim.metadata.uid, volume_uid: volume.metadata.uid,
  };
  return { expected, claim, volume, deployments, pods: [otherPod],
    claims: [claim, legacyClaim], volumes: [volume, legacyVolume] };
}

function completedFixture() {
  const input = fixture();
  const labels = { 'nession.dev/cleanup': topology.environment_id };
  const spec = {
    automountServiceAccountToken: false, serviceAccountName: 'nession-slot-cleanup', restartPolicy: 'Never',
    nodeSelector: { 'kubernetes.io/os': 'linux', 'kubernetes.io/arch': 'amd64' },
    volumes: [{ name: 'slot-state', persistentVolumeClaim: { claimName } }],
    containers: [{
      name: 'cleanup', image, command: ['/bin/sh', '-ceu'], args: ['approved cleanup fixture'],
      terminationMessagePolicy: 'File',
      env: Object.entries(imageEnv).map(([name, fieldPath]) => ({ name, valueFrom: { fieldRef: { apiVersion: 'v1', fieldPath } } })),
      securityContext: { privileged: false, allowPrivilegeEscalation: false, readOnlyRootFilesystem: true,
        capabilities: { drop: ['ALL'] } },
      volumeMounts: [
        { name: 'slot-state', subPath: subpaths.server_data, mountPath: '/scope/server-data' },
        { name: 'slot-state', subPath: subpaths.claude_home, mountPath: '/scope/claude-home' },
      ],
    }],
  };
  const pod = {
    metadata: {
      namespace, name: jobName + '-7qtgz', uid: podUid, annotations: { ...annotations },
      labels: { ...labels, 'batch.kubernetes.io/controller-uid': jobUid },
      ownerReferences: [{ apiVersion: 'batch/v1', name: jobName, uid: jobUid, kind: 'Job', controller: true }],
    },
    spec: structuredClone(spec),
    status: { phase: 'Succeeded', containerStatuses: [{
      name: 'cleanup', imageID: image, restartCount: 0, state: { terminated: {
        reason: 'Completed', exitCode: 0, message: JSON.stringify({
          schema_version: 1, kind: 'nession_issue_environment_cleanup',
          environment_id: topology.environment_id, owner_issue: 5028, allocation_id: allocation,
          release_revision: revision, job_uid: jobUid, pod_uid: podUid,
          server_data_empty: true, claude_home_empty: true,
        }),
      } },
    }] },
  };
  const job = {
    metadata: { namespace, name: jobName, uid: jobUid, annotations: { ...annotations } },
    spec: { completions: 1, parallelism: 1, backoffLimit: 0, activeDeadlineSeconds: 180,
      template: { metadata: { labels, annotations: { ...annotations } }, spec } },
    status: { succeeded: 1, conditions: [{ type: 'Complete', status: 'True' }] },
  };
  const networkPolicies = [{ metadata: { name: 'cleanup-deny', namespace }, spec: {
    podSelector: { matchLabels: labels }, policyTypes: ['Ingress', 'Egress'],
  } }];
  return { ...input, expected: { ...input.expected, job_name: jobName, job_uid: jobUid,
    service_account: spec.serviceAccountName, image, command: [...spec.containers[0].command],
    args: [...spec.containers[0].args] }, job, pods: [...input.pods, pod], networkPolicies };
}

test('proves same-namespace retained RWX and observable quiescence without touching disjoint legacy mounts', () => {
  assert.deepEqual(verifyIssueEnvironmentQuiescence(fixture()), {
    environment_id: topology.environment_id, owner_issue: 5028, allocation_id: allocation,
    workloads_removed: true,
  });
});

test('cleanup manifests are stable, constrained to the current releasing allocation, and do not mount a shared root', () => {
  const input = fixture();
  const slot = { environment_id: topology.environment_id, state: 'releasing', owner_issue: 5028, allocation_id: allocation };
  input.pool = { schema_version: 1, slots: [slot] };
  input.gitops_revision = revision;
  input.cleanup_attempt_id = 76123;
  input.networkPolicies = [{ metadata: { namespace }, spec: {
    podSelector: { matchLabels: { env: envLabel } }, policyTypes: ['Egress'],
  } }];
  input.claim.metadata.uid = input.expected.claim_uid = topology.claim_uid;
  input.volume.metadata.uid = input.expected.volume_uid = topology.volume_uid;
  input.volume.spec.claimRef.uid = input.claim.metadata.uid;
  const job = renderIssueEnvironmentCleanupJob(input);
  assert.deepEqual(renderIssueEnvironmentCleanupJob(input), job);
  assert.equal(job.kind, 'Job');
  assert.equal(job.metadata.annotations['nession.dev/allocation-id'], allocation);
  const spec = job.spec.template.spec;
  assert.equal(spec.automountServiceAccountToken, false);
  assert.equal(spec.volumes[0].persistentVolumeClaim.claimName, topology.claim);
  const [container] = spec.containers;
  assert.deepEqual(container.volumeMounts.map(mount => mount.subPath).sort(), Object.values(subpaths).sort());
  assert.match(container.image, /@sha256:[a-f0-9]{64}$/);
  execFileSync('sh', ['-n'], { input: container.args[0] });
  const timed = renderIssueEnvironmentCleanupJob({ ...input, cleanup_deadline: 1796730240 });
  const command = timed.spec.template.spec.containers[0].args[0];
  assert.match(command, /if \(nested \|\| mounts != 1 \|\| valid != 1\) exit 1/);
  assert.match(command, /remaining_seconds=\$\(\( 1796730240 - \$\(date -u \+%s\)/);
  assert.match(command, /test "\$remaining_seconds" -gt 0\ntimeout -k 1 "\$remaining_seconds" find/);
  assert.equal((command.match(/timeout -k 1/g) ?? []).length, 2);
  execFileSync('sh', ['-n'], { input: command });
  assert.throws(() => renderIssueEnvironmentCleanupJob({ ...input, cleanup_deadline: 'injected' }), /valid platform observation deadline/);
  const retry = renderIssueEnvironmentCleanupJob({ ...input, cleanup_attempt_id: 76124 });
  assert.notEqual(retry.metadata.name, job.metadata.name);
  assert.deepEqual(retry.metadata.annotations, job.metadata.annotations);
  input.networkPolicies[0].spec.egress = [{}];
  assert.throws(() => renderIssueEnvironmentCleanupJob(input), /deny-all egress/);
  delete input.networkPolicies[0].spec.egress;
  slot.allocation_id = '323b5b27-e966-4e06-8076-6530df0f39f5';
  assert.throws(() => renderIssueEnvironmentCleanupJob(input), /current GitOps release fence/);
});

test('accepts only an exact completed tokenless cleanup observation and returns narrowly scoped facts', () => {
  assert.deepEqual(verifyIssueEnvironmentCleanup(completedFixture()), {
    environment_id: topology.environment_id, owner_issue: 5028, allocation_id: allocation,
    workloads_removed: true, data_reset: true, release_revision: revision, job_uid: jobUid, pod_uid: podUid,
  });
});

test('serialized release pairs native Jobs across GitOps revisions before persisting proof and freeing the slot', async () => {
  const input = fixture();
  input.claim.metadata.uid = topology.claim_uid;
  input.volume.metadata.uid = topology.volume_uid;
  input.claim.spec.volumeName = input.volume.metadata.name = topology.volume_name;
  input.volume.spec.claimRef.uid = topology.claim_uid;
  input.networkPolicies = [{ metadata: { namespace }, spec: {
    podSelector: { matchLabels: { env: envLabel } }, policyTypes: ['Ingress', 'Egress'],
  } }];
  const nativeJobs = new Map();
  const initial = { environment_id: topology.environment_id, state: 'releasing', owner_issue: 5028,
    allocation_id: allocation, credential_digest: 'sha256:' + '1'.repeat(64), revocation_digest: 'sha256:' + '2'.repeat(64) };
  const issue = { number: 5028, state: 'closed' };
  const historical = { execution_id: '9'.repeat(64), source_sha: '8'.repeat(40), gitops_revision: '7'.repeat(40) };
  const services = {
    observe: async expected => ({ ...input, expected, job: nativeJobs.get(expected.job_name) }),
    readIssue: async () => issue,
    readRetention: async () => [historical],
    credentialProof: { jobName: issueEnvironmentCredentialProofJobName, transitionId: issueEnvironmentCredentialTransitionId,
      renderJob: renderIssueEnvironmentCredentialProofJob, verify: verifyIssueEnvironmentCredentialProof },
  };
  const plan = (slots, attemptId, gitopsRevision = revision, overrides = {}) => advanceIssueEnvironmentRelease(
    { pool: { schema_version: 1, slots }, gitopsRevision, attemptId }, { ...services, ...overrides });
  await assert.rejects(plan([initial], 101, revision, { observe: async () => { throw new Error('scope unavailable'); } }), /scope unavailable/);
  const stagedCleanup = await plan([initial], 101);
  assert.equal(stagedCleanup.resource, 'cleanup');
  assert.equal(stagedCleanup.slot.state, 'releasing');
  assert.equal((await plan(stagedCleanup.slots, 102, 'b'.repeat(40))).result, 'RELEASE_OBSERVATION_PENDING');

  const releasedIdentity = { environment_id: initial.environment_id, owner_issue: issue.number,
    allocation_id: allocation, release_revision: revision };
  function complete(manifest, job_uid, pod_uid, details) {
    const job = structuredClone(manifest);
    Object.assign(job.metadata, { name: manifest.metadata.name + suffix, namespace, uid: job_uid });
    const template = job.spec.template;
    template.spec.serviceAccountName += suffix;
    const labels = { ...template.metadata.labels, 'batch.kubernetes.io/controller-uid': job_uid,
      'batch.kubernetes.io/job-name': job.metadata.name };
    template.metadata.labels = labels;
    job.spec.selector = { matchLabels: { 'batch.kubernetes.io/controller-uid': job_uid } };
    job.status = { succeeded: 1, conditions: [{ type: 'Complete', status: 'True' }] };
    nativeJobs.set(job.metadata.name, job);
    const container = template.spec.containers[0];
    input.pods.push({
      apiVersion: 'v1', kind: 'Pod',
      metadata: { name: (job.metadata.name + '-').slice(0, 58) + 'vwlsx', namespace, uid: pod_uid,
        annotations: template.metadata.annotations, labels,
        ownerReferences: [{ apiVersion: 'batch/v1', kind: 'Job', name: job.metadata.name, uid: job_uid, controller: true }] },
      spec: { ...template.spec, nodeName: 'test-node' },
      status: { phase: 'Succeeded', containerStatuses: [{ name: container.name, imageID: container.image,
        restartCount: 0, state: { terminated: { exitCode: 0, reason: 'Completed',
          message: JSON.stringify({ schema_version: 1, ...releasedIdentity, job_uid, pod_uid, ...details }) } } }] },
    });
    return { job, pod: input.pods.at(-1) };
  }
  const cleanup = complete(stagedCleanup.job, 'job-cln', 'pod-cln', {
    kind: 'nession_issue_environment_cleanup', server_data_empty: true, claude_home_empty: true,
  });
  cleanup.job.status = { failed: 1, conditions: [{ type: 'Failed', status: 'True' }] };
  const retry = await plan(stagedCleanup.slots, 102, 'b'.repeat(40));
  assert.equal(retry.resource, 'cleanup');
  assert.notEqual(retry.job.metadata.name, stagedCleanup.job.metadata.name);
  assert.equal(retry.slot.release.revision, revision);
  assert.deepEqual(retry.slot.release.superseded_jobs, [{
    role: 'cleanup', name: cleanup.job.metadata.name, uid: cleanup.job.metadata.uid,
  }]);
  cleanup.job.status = { succeeded: 1, conditions: [{ type: 'Complete', status: 'True' }] };

  const stagedCredential = await plan(stagedCleanup.slots, 103, 'c'.repeat(40));
  assert.equal(stagedCredential.resource, 'credential');
  assert.equal(stagedCredential.slot.release.cleanup.job_uid, 'job-cln');
  assert.equal((await plan(stagedCredential.slots, 104, 'd'.repeat(40))).result, 'RELEASE_OBSERVATION_PENDING');
  const credential_transition_id = stagedCredential.job.metadata.annotations['nession.dev/credential-transition-id'];
  const proof = complete(stagedCredential.job, 'job-crd', 'pod-crd', {
    kind: 'nession_issue_environment_credential_proof', credential_transition_id,
    cleanup_job_uid: 'job-cln', cleanup_pod_uid: 'pod-cln', access_revoked: true,
  });
  const final = await plan(stagedCredential.slots, 105, 'e'.repeat(40));
  assert.equal(final.result, 'RELEASED');
  assert.deepEqual(final.slots, [{ environment_id: topology.environment_id, state: 'free' }]);
  assert.equal(final.receipt.release_revision, revision);
  assert.equal(final.receipt.observed_gitops_revision, 'e'.repeat(40));
  assert.equal(final.receipt.credential_pod_uid, 'pod-crd');
  assert.deepEqual(final.receipt.retained_deployments, [historical]);
  assert.equal((await plan(final.slots, 106)).result, 'NO_RELEASES');
  proof.pod.metadata.uid = 'replaced-proof-pod';
  await assert.rejects(plan(stagedCredential.slots, 107, 'e'.repeat(40)), /receipt/);
});

test('rejects an unbound/replaced claim, moved namespace, wrong PV or unsafe reclaim policy', () => {
  for (const mutate of [
    f => { f.claim.status.phase = 'Pending'; },
    f => { f.claim.metadata.uid = 'replacement'; },
    f => { f.claim.metadata.namespace = 'other'; },
    f => { f.volume.spec.claimRef.uid = 'other'; },
    f => { f.volume.spec.persistentVolumeReclaimPolicy = 'Delete'; },
  ]) {
    const input = fixture();
    mutate(input);
    assert.throws(() => verifyIssueEnvironmentQuiescence(input), /Bound|approved claim|Retain/);
  }
});

test('quiescence rejects a missing or stale Deployment, active rollout and terminating candidate Pod', () => {
  for (const mutate of [
    f => { f.deployments.pop(); },
    f => { f.deployments[0].status.observedGeneration--; },
    f => { f.deployments[0].status.replicas = 1; },
    f => { f.pods[0].metadata.labels = { env: envLabel }; f.pods[0].metadata.deletionTimestamp = 'now'; },
  ]) {
    const input = fixture();
    mutate(input);
    assert.throws(() => verifyIssueEnvironmentQuiescence(input), /quiesced|active slot Pod/);
  }
});

test('blocks mounted ancestors, descendants, subPathExpr, aliased legacy volumes and missing inventory', () => {
  for (const mutate of [
    f => { delete f.pods[0].spec.containers[0].volumeMounts[0].subPath; },
    f => { f.pods[0].spec.containers[0].volumeMounts[0].subPath = subpaths.server_data + '/cache'; },
    f => { f.pods[0].spec.containers[0].volumeMounts[0].subPathExpr = '$(ENVIRONMENT)'; },
    f => { f.volumes[1].spec.nfs.path = '/shared/' + subpaths.claude_home; },
    f => { f.claims.pop(); },
    f => { f.pods[0].spec.volumes[2].hostPath.path = '/var/lib/kubelet'; },
    f => { f.pods[0].spec.volumes.push({ name: 'alias', nfs: { server: 'nfs.example.invalid', path: '/shared' } });
      f.pods[0].spec.containers[0].volumeMounts.push({ name: 'alias', mountPath: '/alternate' }); },
  ]) {
    const input = fixture();
    mutate(input);
    assert.throws(() => verifyIssueEnvironmentQuiescence(input), /overlapping|unresolved/);
  }
});

test('Job, Pod, policy and exact image identity all fail closed', () => {
  for (const mutate of [
    f => { f.job.metadata.uid = 'stale'; },
    f => { f.job.metadata.annotations['nession.dev/allocation-id'] = 'stale'; },
    f => { f.job.status.succeeded = 0; },
    f => { f.pods[1].metadata.ownerReferences[0].uid = 'other'; },
    f => { f.pods[1].spec.automountServiceAccountToken = true; },
    f => { f.pods[1].spec.containers[0].command = ['/bin/sh']; },
    f => { f.job.spec.template.spec.containers[0].volumeMounts[0].subPath = 'staging'; },
    f => { f.pods[1].spec.containers[0].volumeMounts[1].readOnly = true; },
    f => { f.networkPolicies = []; },
    f => { f.networkPolicies.push({ metadata: { namespace }, spec: { podSelector: {},
      policyTypes: ['Egress'], egress: [{}] } }); },
    f => { f.pods[1].status.containerStatuses[0].imageID = image.replace('bb', 'cc'); },
  ]) {
    const input = completedFixture();
    mutate(input);
    assert.throws(() => verifyIssueEnvironmentCleanup(input), /Job|Pod|egress|cleanup|mount/i);
  }
});

test('forged, extra, failed or cross-allocation termination receipts cannot establish data cleanup', () => {
  for (const mutate of [
    receipt => { receipt.pod_uid = 'other'; },
    receipt => { receipt.allocation_id = 'different'; },
    receipt => { receipt.server_data_empty = false; },
    receipt => { receipt.access_revoked = true; },
    receipt => { receipt.claim_root = '/ambiguous'; },
  ]) {
    const input = completedFixture();
    const termination = input.pods[1].status.containerStatuses[0].state.terminated;
    const receipt = JSON.parse(termination.message);
    mutate(receipt);
    termination.message = JSON.stringify(receipt);
    assert.throws(() => verifyIssueEnvironmentCleanup(input), /receipt/);
  }
});

test('a platform-verified NFS server alias cannot conceal an overlap', () => {
  const input = fixture();
  input.expected.nfs_server_aliases = ['second-nfs.example.invalid'];
  input.volumes[1].spec.nfs.server = 'SECOND-NFS.EXAMPLE.INVALID.';
  input.volumes[1].spec.nfs.path = '/shared/' + topology.subpaths.server_data;
  assert.throws(() => verifyIssueEnvironmentQuiescence(input), /overlapping/);
});

test('missing platform PV or consumer inventory cannot authorize cleanup', () => {
  for (const inventory of ['volumes', 'claims', 'pods', 'deployments']) {
    const input = fixture();
    delete input[inventory];
    assert.throws(() => verifyIssueEnvironmentQuiescence(input), /inventory/);
  }
});

test('native Pod owner identity catches an active candidate whose labels are missing', () => {
  const input = fixture();
  input.pods[0].metadata.ownerReferences = [{ kind: 'ReplicaSet', name: 'nession-agent' + suffix + '-123' }];
  assert.throws(() => verifyIssueEnvironmentQuiescence(input), /active slot Pod/);
});

test('the actual Pod command and args must independently match the protected Job expectation', () => {
  const input = completedFixture();
  input.pods[1].spec.containers[0].args[0] = 'different command bytes';
  assert.throws(() => verifyIssueEnvironmentCleanup(input), /trusted image, command/);
});

test('a permitting NetworkPolicy selected through an expression defeats deny-all egress', () => {
  const input = completedFixture();
  input.networkPolicies.push({ metadata: { namespace }, spec: {
    podSelector: { matchExpressions: [{ key: 'unrelated', operator: 'NotIn', values: ['test'] }] },
    policyTypes: ['Egress'], egress: [{}],
  } });
  assert.throws(() => verifyIssueEnvironmentCleanup(input), /deny-all egress/);
});

test('Kubernetes may drop the UI tag while retaining the exact pinned runtime image digest', () => {
  const input = completedFixture();
  const taggedImage = image.replace('@', ':ui-example@');
  input.expected.image = taggedImage;
  input.job.spec.template.spec.containers[0].image = taggedImage;
  input.pods[1].spec.containers[0].image = taggedImage;
  input.pods[1].status.containerStatuses[0].imageID = 'docker-pullable://' + image;
  assert.equal(verifyIssueEnvironmentCleanup(input).data_reset, true);
});

test('the pinned tool build may resolve through its recorded trusted mirror digest', () => {
  const input = completedFixture();
  const [repository, digest] = Object.entries(ISSUE_ENVIRONMENT_TOOL_IMAGE_MIRRORS)[0];
  for (const target of [input.expected, input.job.spec.template.spec.containers[0], input.pods[1].spec.containers[0]]) {
    target.image = ISSUE_ENVIRONMENT_TOOL_IMAGE;
  }
  input.pods[1].status.containerStatuses[0].imageID = 'docker-pullable://' + repository + '@' + digest;
  assert.equal(verifyIssueEnvironmentCleanup(input).data_reset, true);
});

test('the exact OCI index is accepted only for the pinned linux/amd64 cleanup', () => {
  const input = completedFixture();
  for (const target of [input.expected, input.job.spec.template.spec.containers[0], input.pods[1].spec.containers[0]]) {
    target.image = ISSUE_ENVIRONMENT_TOOL_IMAGE;
  }
  input.pods[1].status.containerStatuses[0].imageID =
    'ghcr.io/bestnathan/nession@' + ISSUE_ENVIRONMENT_TOOL_IMAGE_INDEX_DIGEST;
  assert.equal(verifyIssueEnvironmentCleanup(input).data_reset, true);
  input.pods[1].spec.nodeSelector['kubernetes.io/arch'] = 'arm64';
  assert.throws(() => verifyIssueEnvironmentCleanup(input), /cleanup Job and Pod/);
});

test('an unrecorded mirror digest, unknown repository or non-tool expected image cannot match', () => {
  const [repository, digest] = Object.entries(ISSUE_ENVIRONMENT_TOOL_IMAGE_MIRRORS)[0];
  for (const [expectedImage, imageID] of [
    [ISSUE_ENVIRONMENT_TOOL_IMAGE, repository + '@sha256:' + 'c'.repeat(64)],
    [ISSUE_ENVIRONMENT_TOOL_IMAGE, 'ghcr.io/bestnathan/nession@sha256:' + 'c'.repeat(64)],
    [ISSUE_ENVIRONMENT_TOOL_IMAGE, 'registry.example.invalid/nession@' + digest],
    [image, repository + '@' + digest],
    [image, 'ghcr.io/bestnathan/nession@' + ISSUE_ENVIRONMENT_TOOL_IMAGE_INDEX_DIGEST],
  ]) {
    const input = completedFixture();
    for (const target of [input.expected, input.job.spec.template.spec.containers[0], input.pods[1].spec.containers[0]]) {
      target.image = expectedImage;
    }
    input.pods[1].status.containerStatuses[0].imageID = imageID;
    assert.throws(() => verifyIssueEnvironmentCleanup(input), /termination receipt/);
  }
});

test('authenticated backing evidence covers disjoint NFS exports, unscheduled claims and exact native host mounts', () => {
  const input = fixture();
  const pod = input.pods[0];
  const volume = input.volumes[1];
  volume.spec.nfs.path = '/disjoint-export';
  pod.spec.containers[0].volumeMounts[1].subPathExpr = '$(POD_NAME)';
  pod.spec.volumes[2].hostPath.path = '/var/log';
  pod.spec.nodeName = 'platform-node';
  const pending = {
    ...structuredClone(pod), metadata: { namespace, name: 'unscheduled-legacy', uid: 'unscheduled-uid' },
    spec: {
      volumes: [{ name: 'unbound', persistentVolumeClaim: { claimName: 'old-unbound' } }],
      containers: [{ name: 'server', volumeMounts: [{ name: 'unbound', mountPath: '/data' }] }],
    }, status: { phase: 'Pending', unscheduled: true },
  };
  input.pods.push(pending);
  input.claims.push({ metadata: { namespace, name: 'old-unbound', uid: 'claim-unbound' },
    spec: {}, status: { phase: 'Pending' } });
  input.trusted_platform_scope = true;
  input.disjoint_host_mounts = [{ pod_uid: pod.metadata.uid, volume_name: 'cgroup' }];
  assert.equal(verifyIssueEnvironmentQuiescence(input).workloads_removed, true);
  volume.spec.nfs.path = '/shared';
  assert.throws(() => verifyIssueEnvironmentQuiescence(input), /subPathExpr/);
  volume.spec.nfs.path = '/disjoint-export';
  pending.spec.nodeName = 'now-scheduled';
  assert.throws(() => verifyIssueEnvironmentQuiescence(input), /unresolved active Pod PVC/);
  delete pending.spec.nodeName;
  input.disjoint_host_mounts[0].pod_uid = 'old-replaced';
  assert.throws(() => verifyIssueEnvironmentQuiescence(input), /unresolved active Pod volume backing/);
});
