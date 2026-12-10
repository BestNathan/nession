import assert from 'node:assert/strict';
import test from 'node:test';

import { SHARED_RWX_STAGING_01 as slot } from './development-environment-topology.mjs';
import { readIssueEnvironmentReleaseObservations } from './issue-environment-release-observe.mjs';
import { buildIssueEnvironmentPlatformReceiptInput } from './issue-environment-platform-receipt.mjs';
import { verifyIssueEnvironmentQuiescence } from './issue-environment-cleanup-observe.mjs';

const allocationId = '3236778c-21ba-4e72-80b1-1978f7fa0a74';
const slotCredential = 'n-auth-' + allocationId.replaceAll('-', '') + slot.name_suffix;
const checkpoint = {
  environment_id: slot.environment_id, owner_issue: 5028, allocation_id: allocationId,
  release_revision: 'c'.repeat(40), gitops_revision: 'd'.repeat(40), claim_uid: slot.claim_uid,
  volume_name: slot.volume_name, volume_uid: slot.volume_uid,
};
const cleanupName = 'n-cln-' + 'd'.repeat(32) + slot.name_suffix;
const credentialName = 'n-crd-' + 'e'.repeat(32) + slot.name_suffix;

function object(kind, name, namespace, uid = name + '-uid', resourceVersion = '101') {
  return { kind, metadata: {
    name, uid, resourceVersion, ...(namespace ? { namespace } : {}),
  } };
}

function fixture() {
  const expected = { ...checkpoint, job_name: cleanupName, job_uid: 'job-uid-native' };
  const claim = object('PersistentVolumeClaim', slot.claim, slot.namespace, slot.claim_uid);
  const volume = object('PersistentVolume', slot.volume_name, undefined, slot.volume_uid);
  const localPod = object('Pod', 'visible-local-pod', slot.namespace);
  const remotePod = object('Pod', 'other-namespace-consumer', 'other');
  const otherClaim = object('PersistentVolumeClaim', 'admitted-other-claim', 'other');
  const otherVolume = object('PersistentVolume', 'admitted-other-volume');
  const job = object('Job', cleanupName, slot.namespace, expected.job_uid);
  const scope = {
    ...checkpoint, complete: true, observed_at: new Date().toISOString(),
    pods: [remotePod], claims: [otherClaim], volumes: [otherVolume],
    networkPolicies: [object('NetworkPolicy', 'no-egress', slot.namespace)],
    nfs_server_aliases: ['verified-test-alias.example.test'],
  };
  const calls = [];
  let mutateCheck;
  let mutateObject;
  const response = value => ({ status: 0, stdout: JSON.stringify(value), stderr: '' });
  const kubectl = (args, limits) => {
    assert.equal(args[0], '--request-timeout=10s');
    assert(limits.timeout > 10000 && Number.isSafeInteger(limits.maxBuffer));
    const request = args.slice(1);
    calls.push(request);
    if (request[0] === 'auth') {
      assert.equal(request[1], 'can-i');
      const [,, verb, resource] = request;
      const allowed = verb === 'get' && (resource === 'persistentvolumes/' + slot.volume_name ||
        resource === 'persistentvolumeclaims/' + slot.claim || resource === 'jobs.batch/' + expected.job_name ||
        resource.startsWith('deployments.apps/') && resource.endsWith(slot.name_suffix)) ||
        verb === 'list' && resource === 'pods' && request.includes(slot.namespace);
      return mutateCheck?.(request) ?? { status: allowed ? 0 : 1, stdout: allowed ? 'yes\n' : 'no\n', stderr: '' };
    }
    assert.equal(request[0], 'get');
    const [, resource, name] = request;
    const modified = mutateObject?.(request);
    if (modified) return response(modified);
    switch (resource) {
      case 'persistentvolumes': assert.equal(name, slot.volume_name); return response(volume);
      case 'persistentvolumeclaims': assert.equal(name, slot.claim); return response(claim);
      case 'deployments.apps': return response(object('Deployment', name, slot.namespace));
      case 'pods': return response({ kind: 'List', items: [localPod] });
      case 'jobs.batch': assert.equal(name, expected.job_name); return response({ ...job, metadata: { ...job.metadata, name } });
      default: assert.fail('unexpected native read ' + resource);
    }
  };
  return {
    expected, scope, calls, localPod, claim, volume, kubectl,
    platform: async input => { assert.equal(input.release_revision, checkpoint.release_revision); return scope; },
    changeCheck: next => { mutateCheck = next; },
    changeObject: next => { mutateObject = next; },
  };
}

test('reads only registered resources and merges native visibility with the authenticated consumer scope', async () => {
  const f = fixture();
  const result = await readIssueEnvironmentReleaseObservations(f.expected, { kubectl: f.kubectl, readPlatformScope: f.platform });
  assert.deepEqual(result.claim, f.claim);
  assert.deepEqual(result.volume, f.volume);
  assert.deepEqual(result.pods.map(item => item.metadata.name).sort(), ['other-namespace-consumer', 'visible-local-pod']);
  assert.equal(result.claims.length, 2);
  assert.equal(result.volumes.length, 2);
  assert.equal(result.deployments.length, 3);
  assert.deepEqual(result.networkPolicies, f.scope.networkPolicies);
  assert.deepEqual(result.expected.nfs_server_aliases, f.scope.nfs_server_aliases);
  assert.equal(result.job.metadata.name, cleanupName);
  assert(f.calls.some(args => args[0] === 'auth' && args[2] === 'create' && args[3] === 'pods' && args.includes('--subresource=exec')));
  assert(!f.calls.some(args => args[0] === 'get' && (args.includes('--all-namespaces') || args.includes('secrets') || args.includes('sealedsecrets.bitnami.com'))));
});

test('answers identical authority probes once per observer channel and still probes each exact Job', async () => {
  const f = fixture();
  const probes = () => f.calls.filter(args => args[0] === 'auth').map(args => JSON.stringify(args));
  await readIssueEnvironmentReleaseObservations(f.expected, { kubectl: f.kubectl, readPlatformScope: f.platform });
  const cleanup = probes();
  assert.equal(new Set(cleanup).size, cleanup.length);
  f.calls.length = 0;
  f.expected.job_name = credentialName;
  await readIssueEnvironmentReleaseObservations(f.expected, { kubectl: f.kubectl, readPlatformScope: f.platform });
  assert.deepEqual(probes(), [JSON.stringify(
    ['auth', 'can-i', 'get', 'jobs.batch/' + credentialName, '--namespace', slot.namespace])]);
});

test('does not share answered authority probes across observer channels or past a failed probe', async () => {
  const first = fixture();
  await readIssueEnvironmentReleaseObservations(first.expected, { kubectl: first.kubectl, readPlatformScope: first.platform });
  const second = fixture();
  await readIssueEnvironmentReleaseObservations(second.expected, { kubectl: second.kubectl, readPlatformScope: second.platform });
  assert.equal(second.calls.filter(args => args[0] === 'auth').length,
    first.calls.filter(args => args[0] === 'auth').length);

  const f = fixture();
  let unavailable = true;
  f.changeCheck(args => args[2] === 'watch' && args[3] === 'persistentvolumes' && unavailable
    ? { status: 1, stdout: '', stderr: 'timeout' } : undefined);
  const read = () => readIssueEnvironmentReleaseObservations(f.expected, { kubectl: f.kubectl, readPlatformScope: f.platform });
  await assert.rejects(read(), /could not verify/);
  unavailable = false;
  const healed = await read();
  assert.equal(healed.job.metadata.name, cleanupName);
});

test('supports an exact credential Job through its Pod status and omits Job reads for quiescence', async () => {
  const f = fixture();
  f.expected.job_name = credentialName;
  let result = await readIssueEnvironmentReleaseObservations(f.expected, { kubectl: f.kubectl, readPlatformScope: f.platform });
  assert.equal(result.job.metadata.name, credentialName);
  f.calls.length = 0;
  delete f.expected.job_name;
  delete f.expected.job_uid;
  result = await readIssueEnvironmentReleaseObservations(f.expected, { kubectl: f.kubectl, readPlatformScope: f.platform });
  assert(!Object.hasOwn(result, 'job'));
  assert(!f.calls.some(args => args[0] === 'get' && args[1] === 'jobs.batch'));
});

test('fails closed if native authorization is broader than permitted or cannot be checked', async () => {
  for (const [verb, resource, subresource] of [
    ['get', 'persistentvolumes/nession-data'], ['list', 'persistentvolumes'], ['watch', 'persistentvolumes'],
    ['list', 'pods'], ['get', 'secrets/' + slotCredential], ['watch', 'sealedsecrets.bitnami.com/' + slotCredential],
    ['create', 'jobs.batch'], ['create', 'pods', '--subresource=exec'],
  ]) {
    const f = fixture();
    f.changeCheck(args => args[2] === verb && args[3] === resource && (!subresource || args.includes(subresource)) &&
      (resource !== 'pods' || verb === 'create' || args.includes('--all-namespaces'))
      ? { status: 0, stdout: 'yes\n', stderr: '' } : undefined);
    await assert.rejects(readIssueEnvironmentReleaseObservations(f.expected, { kubectl: f.kubectl, readPlatformScope: f.platform }), /overprivileged/);
  }
  const f = fixture();
  f.changeCheck(args => args[2] === 'watch' && args[3] === 'persistentvolumes'
    ? { status: 1, stdout: '', stderr: 'timeout' } : undefined);
  await assert.rejects(readIssueEnvironmentReleaseObservations(f.expected, { kubectl: f.kubectl, readPlatformScope: f.platform }), /could not verify/);
});

test('keeps Pending for missing, stale, incomplete or cross-allocation platform scope', async () => {
  const none = fixture();
  await assert.rejects(readIssueEnvironmentReleaseObservations(none.expected, { kubectl: none.kubectl }), /Pending.*platform/);
  assert.deepEqual(none.calls, []);
  for (const change of [
    scope => { scope.observed_at = '2020-01-01T00:00:00.000Z'; },
    scope => { scope.release_revision = 'a'.repeat(40); },
    scope => { scope.gitops_revision = 'a'.repeat(40); },
    scope => { scope.allocation_id = 'c1dbde7b-5220-424e-b30b-76c4d051001b'; },
    scope => { scope.complete = false; },
    scope => { delete scope.networkPolicies; },
    scope => { delete scope.nfs_server_aliases; },
    scope => { scope.pods = new Array(4097).fill(scope.pods[0]); },
  ]) {
    const f = fixture();
    change(f.scope);
    await assert.rejects(readIssueEnvironmentReleaseObservations(f.expected, { kubectl: f.kubectl, readPlatformScope: f.platform }), /platform|inventory/);
  }
});

test('rejects stale native overlap, a partial native list, a replaced volume and an unrelated Job selector', async () => {
  const overlap = fixture();
  overlap.scope.pods.push(object('Pod', overlap.localPod.metadata.name, slot.namespace, 'old-pod-uid'));
  await assert.rejects(readIssueEnvironmentReleaseObservations(overlap.expected, { kubectl: overlap.kubectl, readPlatformScope: overlap.platform }), /drift/);
  const incomplete = fixture();
  incomplete.changeObject(args => args[1] === 'pods' ? { kind: 'List', items: [], metadata: { continue: 'more-pods' } } : null);
  await assert.rejects(readIssueEnvironmentReleaseObservations(incomplete.expected, { kubectl: incomplete.kubectl, readPlatformScope: incomplete.platform }), /partial native Pod/);
  const replaced = fixture();
  replaced.changeObject(args => args[1] === 'persistentvolumes' ? object('PersistentVolume', slot.volume_name, undefined, 'wrong-pv') : null);
  await assert.rejects(readIssueEnvironmentReleaseObservations(replaced.expected, { kubectl: replaced.kubectl, readPlatformScope: replaced.platform }), /native identity/);
  const unrelated = fixture();
  unrelated.expected.job_name = 'other-staging-workload';
  await assert.rejects(readIssueEnvironmentReleaseObservations(unrelated.expected, { kubectl: unrelated.kubectl, readPlatformScope: unrelated.platform }), /Job selector/);
  assert.deepEqual(unrelated.calls, []);
});

test('real adapter shape preserves a consistent sanitized NFS identity through the quiescence verifier', async () => {
  const f = fixture();
  const host = 'private-nas.example.test';
  Object.assign(f.claim, {
    spec: { accessModes: ['ReadWriteMany'], volumeName: slot.volume_name },
    status: { phase: 'Bound', accessModes: ['ReadWriteMany'] },
  });
  Object.assign(f.volume, {
    spec: {
      accessModes: ['ReadWriteMany'], persistentVolumeReclaimPolicy: 'Retain',
      claimRef: { name: slot.claim, namespace: slot.namespace, uid: slot.claim_uid },
      nfs: { server: host, path: '/mnt/share/k8s' },
    },
    status: { phase: 'Bound' },
  });
  const local = f.localPod;
  local.spec = { volumes: [], containers: [{ name: 'fixture' }] };
  local.status = { phase: 'Running' };
  f.changeObject(([, resource, name]) => resource === 'deployments.apps' ? {
    ...object('Deployment', name, slot.namespace),
    metadata: { ...object('Deployment', name, slot.namespace).metadata, generation: 1 },
    spec: {
      replicas: 0, selector: { matchLabels: { env: slot.env_label } },
      template: { metadata: { labels: { env: slot.env_label } } },
    },
    status: { observedGeneration: 1 },
  } : undefined);
  const policy = { ...object('NetworkPolicy', 'no-egress', slot.namespace), spec: {
    podSelector: { matchLabels: { env: slot.env_label } }, policyTypes: ['Egress'],
  } };
  const readPlatformScope = async fence => {
    const proof = JSON.parse(buildIssueEnvironmentPlatformReceiptInput({
      fence, observed_at: new Date().toISOString(),
      coverage: { nfs_aliases: true, volume_bindings: true, pod_consumers: true, namespace_network_policies: true },
      pods: [local], claims: [f.claim], volumes: [f.volume], networkPolicies: [policy], nfs_server_aliases: [host],
    }));
    return { source: { run_id: 12 }, jobs: {}, scope: { ...fence, complete: true, observed_at: proof.observed_at, ...proof.scope } };
  };
  const read = () => readIssueEnvironmentReleaseObservations(checkpoint, { kubectl: f.kubectl, readPlatformScope });
  const observed = await read();
  assert.notEqual(observed.volume.spec.nfs.server, host);
  assert.equal(observed.volume.spec.nfs.server, observed.volumes[0].spec.nfs.server);
  assert.equal(verifyIssueEnvironmentQuiescence(observed).workloads_removed, true);

  local.spec.volumes.push({ name: 'alias', nfs: { server: host, path: '/mnt/share/k8s' } });
  local.spec.containers[0].volumeMounts = [{ name: 'alias', mountPath: '/alias', subPath: slot.subpaths.server_data }];
  const overlap = await read();
  assert.throws(() => verifyIssueEnvironmentQuiescence(overlap), /overlapping slot storage mount/);
});
