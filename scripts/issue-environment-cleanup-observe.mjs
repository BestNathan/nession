// Pure read-only observations. Callers must supply authenticated K8s metadata
// and complete platform inventories for the approved NFS consumption scope.
import { readFileSync } from 'node:fs';
import { posix } from 'node:path';
import { pathToFileURL } from 'node:url';
import { requireIssueEnvironmentTopology } from './development-environment-topology.mjs';
import { ISSUE_ALLOCATION_ID } from './issue-environment-contract.mjs';
import { isIssueEnvironmentImageReference, issueEnvironmentImageIdentityMatches } from './issue-environment-image.mjs';
import { requiredRolesForEnvironment } from './deployment-identity-policy.mjs';

const SHA = /^[a-f0-9]{40}$/;
const NAME = /^[a-z0-9](?:[a-z0-9.-]{0,251}[a-z0-9])?$/;
const UID = /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$/;
export const CLEANUP_FENCE = Object.freeze({
  environment_id: 'nession.dev/environment-id',
  owner_issue: 'nession.dev/owner-issue',
  allocation_id: 'nession.dev/allocation-id',
  release_revision: 'nession.dev/release-revision',
});
const MOUNT_FIELDS = new Set(['name', 'mountPath', 'subPath', 'readOnly']);
const CONTAINERS = ['containers', 'initContainers', 'ephemeralContainers'];
const TERMINAL = new Set(['Succeeded', 'Failed']);
const positive = value => Number.isSafeInteger(value) && value > 0;
const empty = value => value === undefined || (Array.isArray(value) && value.length === 0);
const zero = value => value === undefined || value === 0;

function check(condition, message) {
  if (!condition) throw new Error('Issue allocation cleanup: ' + message);
}

function boundedList(value, limit, name) {
  check(Array.isArray(value) && value.length <= limit, 'missing or unbounded ' + name + ' inventory');
  return value;
}

function namedInventory(items, name, key, limit) {
  const index = new Map();
  for (const item of boundedList(items, limit, name)) {
    const id = key(item?.metadata);
    check(id && !index.has(id), 'invalid or duplicate ' + name + ' inventory identity');
    index.set(id, item);
  }
  return index;
}

function canonicalPath(path, absolute) {
  return typeof path === 'string' && path.length > 0 && path.length <= 4096 &&
    posix.isAbsolute(path) === absolute && posix.normalize(path) === path &&
    !/[\\\u0000-\u001f]/.test(path) && !path.split('/').some(segment => segment === '.' || segment === '..') &&
    (path === '/' || !path.endsWith('/'));
}

function serverName(server) {
  check(typeof server === 'string' && server.length > 0 && server.length <= 253 &&
    /^[a-zA-Z0-9.:-]+$/.test(server), 'unresolved NFS server identity');
  return server.toLowerCase().replace(/\.$/, '');
}

function nfsIdentity(nfs) {
  check(nfs && canonicalPath(nfs.path, true), 'unresolved NFS backing path');
  return { server: serverName(nfs.server), path: nfs.path };
}

function claimKey(metadata) {
  return NAME.test(metadata?.namespace ?? '') && NAME.test(metadata?.name ?? '')
    ? metadata.namespace + '/' + metadata.name : '';
}

function volumeKey(metadata) {
  return NAME.test(metadata?.name ?? '') ? metadata.name : '';
}

function binding(claim, volume) {
  const cm = claim?.metadata;
  const vm = volume?.metadata;
  const ref = volume?.spec?.claimRef;
  check(claimKey(cm) && UID.test(cm.uid ?? '') && volumeKey(vm) && UID.test(vm.uid ?? '') &&
    !vm.namespace && !cm.deletionTimestamp && !vm.deletionTimestamp &&
    claim.status?.phase === 'Bound' && volume.status?.phase === 'Bound' &&
    claim.spec?.volumeName === vm.name && ref?.namespace === cm.namespace &&
    ref.name === cm.name && ref.uid === cm.uid, 'Bound PVC/PV identities disagree');
}

function approvedStorage(input, topology) {
  const { expected, claim, volume } = input;
  check(expected?.environment_id === topology.environment_id && positive(expected.owner_issue) &&
    ISSUE_ALLOCATION_ID.test(expected.allocation_id ?? '') && SHA.test(expected.release_revision ?? '') &&
    UID.test(expected.claim_uid ?? '') && UID.test(expected.volume_uid ?? ''), 'invalid exact allocation fence or storage identity');
  binding(claim, volume);
  check(claim.metadata.name === topology.claim && claim.metadata.namespace === topology.namespace &&
    claim.metadata.uid === expected.claim_uid && volume.metadata.uid === expected.volume_uid &&
    (expected.volume_name === undefined ||
      (expected.volume_name === topology.volume_name && volume.metadata.name === expected.volume_name)),
  'approved claim or volume was replaced');
  check([claim.spec.accessModes, claim.status.accessModes, volume.spec.accessModes]
    .every(modes => Array.isArray(modes) && modes.includes('ReadWriteMany')) &&
    [claim.spec.volumeMode, volume.spec.volumeMode].every(mode => mode === undefined || mode === 'Filesystem') &&
    volume.spec.persistentVolumeReclaimPolicy === 'Retain',
  'approved Bound claim must be RWX Filesystem on a Retain PV');
  const root = nfsIdentity(volume.spec.nfs);
  const aliases = expected.nfs_server_aliases === undefined ? [] :
    boundedList(expected.nfs_server_aliases, 16, 'approved NFS server alias');
  return {
    servers: new Set([root.server, ...aliases.map(serverName)]),
    paths: Object.values(topology.subpaths).map(path => posix.join(root.path, path)),
    claimUid: expected.claim_uid,
    volumeUid: expected.volume_uid,
    root,
  };
}

function quiescedWorkloads(deployments, topology) {
  const names = requiredRolesForEnvironment(topology.environment_id).map(role => 'nession-' + role + topology.name_suffix);
  const index = namedInventory(deployments, 'Deployment', claimKey, 1024);
  for (const name of names) {
    const item = index.get(topology.namespace + '/' + name);
    check(item && UID.test(item.metadata.uid ?? '') && !item.metadata.deletionTimestamp &&
      positive(item.metadata.generation) && item.status?.observedGeneration === item.metadata.generation &&
      item.spec?.replicas === 0 && item.spec.selector?.matchLabels?.env === topology.env_label &&
      item.spec.template?.metadata?.labels?.env === topology.env_label &&
      ['replicas', 'readyReplicas', 'availableReplicas', 'updatedReplicas', 'unavailableReplicas', 'terminatingReplicas']
        .every(field => zero(item.status[field])),
    'registered slot Deployment ' + name + ' is not observed quiesced');
  }
  return names;
}

function overlaps(first, second) {
  return first === second || first === '/' || second === '/' ||
    first.startsWith(second + '/') || second.startsWith(first + '/');
}

function mountsFor(pod) {
  const mounts = new Map();
  for (const field of CONTAINERS) {
    const items = pod.spec?.[field] ?? [];
    check(Array.isArray(items), 'unresolved active Pod container inventory');
    for (const container of items) {
      const files = container.volumeMounts ?? [];
      const devices = container.volumeDevices ?? [];
      check(Array.isArray(files) && Array.isArray(devices), 'unresolved active Pod mount inventory');
      for (const mount of [...files, ...devices]) {
        const key = mount?.name;
        check(NAME.test(key ?? ''), 'unresolved active Pod mount name');
        if (!mounts.has(key)) mounts.set(key, []);
        mounts.get(key).push(mount);
      }
    }
  }
  return mounts;
}

function ownedNfsPaths(mounts, nfs, storage) {
  // Kubelet confines even a dynamic subPath to the mounted export. Only
  // rely on a disjoint export root when the platform verified canonical paths.
  if (!storage.servers.has(nfs.server) || (storage.platform &&
    storage.paths.every(path => !overlaps(path, nfs.path)))) return;
  for (const mount of mounts) {
    check(!mount.subPathExpr && !mount.devicePath &&
      (mount.subPath === undefined || mount.subPath === '' || canonicalPath(mount.subPath, false)),
    'unresolved shared NFS mount subPath or subPathExpr');
    const path = posix.join(nfs.path, mount.subPath ?? '');
    check(storage.paths.every(owned => !overlaps(path, owned)), 'active Pod has an overlapping slot storage mount');
  }
}

function assertDisjointConsumers(pods, claims, volumes, workloads, storage, topology, hostMounts) {
  const claimIndex = namedInventory(claims, 'PVC', claimKey, 4096);
  const volumeIndex = namedInventory(volumes, 'PV', volumeKey, 4096);
  const shared = claimIndex.get(topology.namespace + '/' + topology.claim);
  const sharedVolume = volumeIndex.get(shared?.spec?.volumeName);
  binding(shared, sharedVolume);
  const inventoriedRoot = nfsIdentity(sharedVolume.spec.nfs);
  check(shared.metadata.uid === storage.claimUid && sharedVolume.metadata.uid === storage.volumeUid &&
    inventoriedRoot.server === storage.root.server && inventoriedRoot.path === storage.root.path,
  'approved claim disagrees with consumer inventory');
  for (const pod of pods) {
    if (TERMINAL.has(pod.status?.phase)) continue;
    const meta = pod.metadata;
    check(meta.namespace !== topology.namespace || (meta.labels?.env !== topology.env_label &&
      !workloads.some(name => meta.name.startsWith(name + '-') ||
        (meta.ownerReferences ?? []).some(owner => owner.kind === 'ReplicaSet' && owner.name?.startsWith(name + '-')))),
    'active slot Pod still owns workload resources');
    const mounts = mountsFor(pod);
    const byName = new Map();
    for (const vol of pod.spec?.volumes ?? []) {
      check(NAME.test(vol?.name ?? '') && !byName.has(vol.name), 'unresolved or duplicate active Pod volume');
      byName.set(vol.name, vol);
    }
    for (const [name, mounted] of mounts) {
      const vol = byName.get(name);
      check(vol, 'unresolved active Pod mounted volume');
      if (vol.nfs) ownedNfsPaths(mounted, nfsIdentity(vol.nfs), storage);
      if (vol.persistentVolumeClaim) {
        const pvc = claimIndex.get(meta.namespace + '/' + vol.persistentVolumeClaim.claimName);
        const pv = volumeIndex.get(pvc?.spec?.volumeName);
        const unmounted = storage.platform && pod.status?.phase === 'Pending' && !pod.spec?.nodeName &&
          (pod.status.unscheduled === true || pod.status.conditions?.some(condition =>
            condition.type === 'PodScheduled' && condition.status === 'False')) &&
          pvc?.status?.phase === 'Pending' && !pvc.spec?.volumeName;
        if (unmounted) continue;
        check(pvc && pv, 'unresolved active Pod PVC or PV');
        binding(pvc, pv);
        check(pv.spec.nfs, 'unresolved active Pod PV backing type in approved NFS scope');
        ownedNfsPaths(mounted, nfsIdentity(pv.spec.nfs), storage);
      }
      // Existing staging mounts the kernel cgroup filesystem. All other
      // host paths require this operator's native node/backing observation.
      const cgroup = vol.hostPath?.path === '/sys/fs/cgroup' && vol.hostPath.type === 'Directory';
      const disjointHost = pod.spec?.nodeName && hostMounts.has(meta.uid + '/' + name);
      check(!vol.csi && !vol.ephemeral && !vol.flexVolume && (!vol.hostPath || cgroup || disjointHost),
        'unresolved active Pod volume backing in approved NFS scope');
    }
  }
}

export function verifyIssueEnvironmentQuiescence(input) {
  const topology = requireIssueEnvironmentTopology(input?.expected?.environment_id);
  const storage = approvedStorage(input, topology);
  const workloads = quiescedWorkloads(input.deployments, topology);
  const pods = namedInventory(input.pods, 'Pod', claimKey, 4096);
  storage.platform = input.trusted_platform_scope === true;
  const hostMounts = new Set(storage.platform
    ? boundedList(input.disjoint_host_mounts ?? [], 1024, 'disjoint host mount')
      .map(entry => entry.pod_uid + '/' + entry.volume_name)
    : []);
  assertDisjointConsumers(pods.values(), input.claims, input.volumes, workloads, storage, topology, hostMounts);
  const { environment_id, owner_issue, allocation_id } = input.expected;
  return { environment_id, owner_issue, allocation_id, workloads_removed: true };
}

function fenceMatches(metadata, expected) {
  return Object.entries(CLEANUP_FENCE).every(([field, key]) => metadata?.annotations?.[key] === String(expected[field]));
}

export const CLEANUP_FIELD_REFS = Object.freeze({
  ...Object.fromEntries(Object.entries(CLEANUP_FENCE).map(([field, key]) =>
    ['NESSION_CLEANUP_' + field.toUpperCase(), "metadata.annotations['" + key + "']"])),
  NESSION_CLEANUP_JOB_UID: "metadata.labels['batch.kubernetes.io/controller-uid']",
  NESSION_CLEANUP_POD_UID: 'metadata.uid',
});

function trustedEnvironment(env) {
  return Array.isArray(env) && env.length === Object.keys(CLEANUP_FIELD_REFS).length &&
    Object.entries(CLEANUP_FIELD_REFS).every(([name, fieldPath]) => {
      const entry = env.find(candidate => candidate?.name === name);
      return entry && Object.keys(entry).length === 2 && entry.value === undefined &&
        Object.keys(entry.valueFrom ?? {}).length === 1 &&
        entry.valueFrom?.fieldRef?.fieldPath === fieldPath &&
        [undefined, 'v1'].includes(entry.valueFrom.fieldRef.apiVersion);
    });
}

function exactArray(actual, expected) {
  return Array.isArray(actual) && actual.length === expected.length &&
    actual.every((value, index) => value === expected[index]);
}

function allowedPodSpec(spec, expected, topology) {
  const mountsByDestination = {
    '/scope/server-data': topology.subpaths.server_data,
    '/scope/claude-home': topology.subpaths.claude_home,
  };
  check(spec?.automountServiceAccountToken === false && spec.serviceAccountName === expected.service_account &&
    spec.restartPolicy === 'Never' &&
    spec.nodeSelector?.['kubernetes.io/os'] === 'linux' &&
    spec.nodeSelector?.['kubernetes.io/arch'] === 'amd64' &&
    !spec.hostNetwork && !spec.hostPID && !spec.hostIPC && !spec.shareProcessNamespace &&
    empty(spec.initContainers) && empty(spec.ephemeralContainers) && spec.containers?.length === 1 &&
    spec.volumes?.length === 1, 'cleanup Job and Pod must be tokenless with exactly one container and volume');
  const [container] = spec.containers;
  const [volume] = spec.volumes;
  check(container.name === 'cleanup' && container.image === expected.image &&
    exactArray(container.command, expected.command) && exactArray(container.args, expected.args) &&
    empty(container.envFrom) && trustedEnvironment(container.env) && empty(container.volumeDevices) &&
    container.workingDir === undefined &&
    (container.terminationMessagePath ?? '/dev/termination-log') === '/dev/termination-log' &&
    container.terminationMessagePolicy === 'File' && !container.lifecycle && !container.livenessProbe &&
    !container.readinessProbe && !container.startupProbe &&
    container.securityContext?.allowPrivilegeEscalation === false && !container.securityContext.privileged &&
    container.securityContext.readOnlyRootFilesystem === true &&
    empty(container.securityContext.capabilities?.add) &&
    container.securityContext.capabilities?.drop?.includes('ALL'),
  'cleanup Job and Pod must run the trusted image, command and bounded receipt configuration');
  const mounts = container.volumeMounts;
  check(NAME.test(volume.name ?? '') && Object.keys(volume).length === 2 &&
    volume.persistentVolumeClaim?.claimName === topology.claim && !volume.persistentVolumeClaim.readOnly &&
    Object.keys(volume.persistentVolumeClaim).every(field => ['claimName', 'readOnly'].includes(field)) &&
    Array.isArray(mounts) && mounts.length === Object.keys(mountsByDestination).length &&
    Object.entries(mountsByDestination).every(([destination, source]) => mounts.filter(mount =>
      mount?.mountPath === destination && mount.subPath === source && mount.name === volume.name &&
      !mount.readOnly && Object.keys(mount).every(field => MOUNT_FIELDS.has(field))).length === 1),
  'cleanup Job and Pod must mount only the two exact writable slot subPaths');
}

function selects(selector, labels) {
  check(selector && typeof selector === 'object' && !Array.isArray(selector) &&
    Object.keys(selector).every(key => ['matchLabels', 'matchExpressions'].includes(key)) &&
    (selector.matchExpressions === undefined || Array.isArray(selector.matchExpressions)),
  'cannot establish effective cleanup egress from an invalid policy selector');
  const matchLabels = selector.matchLabels ?? {};
  check(typeof matchLabels === 'object' && !Array.isArray(matchLabels),
    'cannot establish effective cleanup egress from invalid policy labels');
  return Object.entries(matchLabels).every(([key, value]) => labels[key] === value) &&
    (selector.matchExpressions ?? []).every(expr => {
      const present = Object.hasOwn(labels, expr?.key);
      switch (expr?.operator) {
        case 'In':
        case 'NotIn': {
          check(Array.isArray(expr.values) && expr.values.length > 0, 'invalid cleanup egress selector values');
          const member = present && expr.values.includes(labels[expr.key]);
          return expr.operator === 'In' ? member : !member;
        }
        case 'Exists': return present;
        case 'DoesNotExist': return !present;
        default: throw new Error('Issue allocation cleanup: unknown cleanup egress selector operator');
      }
    });
}

export function verifyIssueCleanupEgress(policies, pod) {
  const meta = pod.metadata;
  const matches = boundedList(policies, 512, 'NetworkPolicy').filter(policy =>
    policy?.metadata?.namespace === meta.namespace && selects(policy.spec?.podSelector, meta.labels ?? {}));
  const egress = matches.filter(policy => policy.spec.policyTypes?.includes('Egress') ||
    (policy.spec.policyTypes === undefined && !empty(policy.spec.egress)));
  check(egress.length > 0 && egress.every(policy => empty(policy.spec.egress)),
    'cleanup Pod does not have effective deny-all egress');
}

function jobSucceeded(job, expected, topology) {
  check(NAME.test(expected.job_name ?? '') && UID.test(expected.job_uid ?? '') &&
    NAME.test(expected.service_account ?? '') && isIssueEnvironmentImageReference(expected.image) &&
    Array.isArray(expected.command) && expected.command.length > 0 && Array.isArray(expected.args) &&
    [...expected.command, ...expected.args].every(arg => typeof arg === 'string' && arg.length <= 16384),
  'invalid exact cleanup Job expectation');
  check(job?.metadata?.namespace === topology.namespace && job.metadata.name === expected.job_name &&
    job.metadata.uid === expected.job_uid && !job.metadata.deletionTimestamp &&
    fenceMatches(job.metadata, expected) && fenceMatches(job.spec?.template?.metadata, expected) &&
    job.spec.backoffLimit === 0 && (job.spec.completions ?? 1) === 1 && (job.spec.parallelism ?? 1) === 1 &&
    positive(job.spec.activeDeadlineSeconds) && job.spec.activeDeadlineSeconds <= 900 &&
    job.status?.succeeded === 1 && zero(job.status.active) && zero(job.status.failed) && zero(job.status.terminating) &&
    Array.isArray(job.status.conditions) &&
    job.status.conditions.some(condition => condition.type === 'Complete' && condition.status === 'True') &&
    !job.status.conditions.some(condition => ['Failed', 'FailureTarget'].includes(condition.type) &&
      condition.status === 'True'), 'cleanup Job did not complete for the exact allocation');
  allowedPodSpec(job.spec.template.spec, expected, topology);
}

function completedPod(pods, expected, topology) {
  const found = pods.filter(pod => pod?.metadata?.namespace === topology.namespace &&
    (pod.metadata.ownerReferences ?? []).some(owner => owner.kind === 'Job' &&
      (owner.name === expected.job_name || owner.uid === expected.job_uid)));
  const pod = found[0];
  const metadata = pod?.metadata;
  const owners = metadata?.ownerReferences ?? [];
  check(found.length === 1 && UID.test(metadata.uid ?? '') && !metadata.deletionTimestamp &&
    fenceMatches(metadata, expected) && metadata.labels?.['batch.kubernetes.io/controller-uid'] === expected.job_uid &&
    owners.length === 1 && owners[0].apiVersion === 'batch/v1' && owners[0].kind === 'Job' &&
    owners[0].name === expected.job_name && owners[0].uid === expected.job_uid && owners[0].controller === true &&
    pod.status?.phase === 'Succeeded', 'no unique successful cleanup Pod for the exact Job UID and allocation');
  allowedPodSpec(pod.spec, expected, topology);
  return pod;
}

function terminatedReceipt(pod, expected) {
  const status = pod.status.containerStatuses;
  const statusEntry = status?.[0];
  const terminated = statusEntry?.state?.terminated;
  check(Array.isArray(status) && status.length === 1 && statusEntry.name === 'cleanup' &&
    statusEntry.restartCount === 0 && issueEnvironmentImageIdentityMatches(expected.image, statusEntry.imageID, pod.spec.nodeSelector) &&
    terminated?.exitCode === 0 && terminated.reason === 'Completed' &&
    typeof terminated.message === 'string' && Buffer.byteLength(terminated.message) <= 1024,
  'cleanup Pod lacks its successful pinned container termination receipt');
  let receipt;
  try { receipt = JSON.parse(terminated.message); }
  catch { throw new Error('Issue allocation cleanup: invalid termination receipt JSON'); }
  const facts = {
    schema_version: 1, kind: 'nession_issue_environment_cleanup',
    ...Object.fromEntries(Object.keys(CLEANUP_FENCE).map(field => [field, expected[field]])),
    job_uid: expected.job_uid, pod_uid: pod.metadata.uid,
    server_data_empty: true, claude_home_empty: true,
  };
  check(receipt && typeof receipt === 'object' && !Array.isArray(receipt) &&
    Object.keys(receipt).length === Object.keys(facts).length &&
    Object.entries(facts).every(([key, value]) => receipt[key] === value),
  'termination receipt does not prove the exact fenced slot-path reset');
  return { release_revision: expected.release_revision, job_uid: facts.job_uid, pod_uid: facts.pod_uid };
}

export function verifyIssueEnvironmentCleanup(input) {
  const quiescence = verifyIssueEnvironmentQuiescence(input);
  const topology = requireIssueEnvironmentTopology(quiescence.environment_id);
  jobSucceeded(input.job, input.expected, topology);
  const pod = completedPod(input.pods, input.expected, topology);
  verifyIssueCleanupEgress(input.networkPolicies, pod);
  return { ...quiescence, data_reset: true, ...terminatedReceipt(pod, input.expected) };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [operation, file, ...extra] = process.argv.slice(2);
  check(file && !extra.length && ['quiescence', 'cleanup'].includes(operation),
    'usage: issue-environment-cleanup-observe.mjs quiescence|cleanup OBSERVATION.json');
  const input = JSON.parse(readFileSync(file, 'utf8'));
  const facts = operation === 'quiescence' ? verifyIssueEnvironmentQuiescence(input) : verifyIssueEnvironmentCleanup(input);
  console.log(JSON.stringify(facts));
}
