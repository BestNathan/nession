// Bounded human platform attestation transport. Native GitHub identity and
// local Kubernetes readback are independent of the operator-supplied facts.
import { createHash } from 'node:crypto';
import { lstatSync, readFileSync } from 'node:fs';
import { posix } from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { pathToFileURL } from 'node:url';
import { gzipSync, gunzipSync } from 'node:zlib';

import { requireIssueEnvironmentTopology } from './development-environment-topology.mjs';
import { ISSUE_ALLOCATION_ID } from './issue-environment-contract.mjs';
import { canonicalJson } from './lib/agent/harness/contract.mjs';

const REPOSITORY = 'BestNathan/nession';
const WORKFLOW = '.github/workflows/deploy-issue-environment.yml';
export const ISSUE_ENVIRONMENT_PLATFORM_OPERATOR_ID = 26139217;
const KIND = 'nession_issue_environment_platform_receipt';
const MAX_BYTES = 48 * 1024;
const MAX_DECODED_BYTES = 256 * 1024;
const MAX_DISPATCH_BYTES = 65000;
const PACKED = 'gzip+base64url';
export const ISSUE_ENVIRONMENT_PLATFORM_RECEIPT_MAX_AGE = 120000;
const SHA = /^[a-f0-9]{40}$/;
const NAME = /^[a-z0-9](?:[a-z0-9.-]{0,251}[a-z0-9])?$/;
const UID = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/;
const VERSION = /^[0-9]{1,64}$/;
const ALIAS = /^h-[a-f0-9]{40}$/;
const HOST = /^[a-zA-Z0-9.:-]{1,253}$/;
const LABEL_KEY = /^[A-Za-z0-9][A-Za-z0-9._/-]{0,252}$/;
const LABEL_VALUE = /^(?:[A-Za-z0-9][A-Za-z0-9._-]{0,62})?$/;
const TIME = /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{3})?Z$/;
const COVERAGE = Object.freeze({
  nfs_aliases: true, volume_bindings: true, pod_consumers: true, namespace_network_policies: true,
});
const ACCESS = new Set(['ReadWriteOnce', 'ReadWriteOncePod', 'ReadWriteMany', 'ReadOnlyMany']);
const POSITIVE = value => Number.isSafeInteger(value) && value > 0;
const object = value => value !== null && typeof value === 'object' && !Array.isArray(value);
const match = (expression, value) => typeof value === 'string' && expression.test(value);
const hash = text => createHash('sha256').update(text).digest('hex');

function check(ok, reason) {
  if (!ok) throw new Error('Issue environment platform receipt: ' + reason);
}

function array(value, size, reason) {
  check(Array.isArray(value) && value.length <= size, reason);
  return value;
}

function text(value, expression, reason) {
  check(match(expression, value), reason);
  return value;
}

function canonicalTimestamp(value) {
  const timestamp = Date.parse(value);
  check(match(TIME, value) && Number.isFinite(timestamp) &&
    [value, value.replace(/Z$/, '.000Z')].includes(new Date(timestamp).toISOString()),
  'invalid native UTC observation time');
  return timestamp;
}

function pathValue(value, absolute) {
  check(typeof value === 'string' && value.length > 0 && value.length <= 1024 &&
    /^[-A-Za-z0-9._/]+$/.test(value) && posix.isAbsolute(value) === absolute &&
    posix.normalize(value) === value && !value.split('/').some(part => part === '.' || part === '..') &&
    (value === '/' || !value.endsWith('/')), 'invalid redacted backing path');
  return value;
}

function hostId(value) {
  const host = text(value, HOST, 'invalid NFS host alias').toLowerCase().replace(/\.$/, '');
  check(host.length > 0, 'invalid NFS host alias');
  return 'h-' + hash('nession-nfs-host-v1\0' + host).slice(0, 40);
}

function objectId(kind, value, namespaced, metadata) {
  check(value?.kind === kind && object(value.metadata), 'invalid ' + kind + ' inventory entry');
  const source = value.metadata;
  const result = {
    name: text(source.name, NAME, 'invalid inventory name'),
    uid: text(source.uid, UID, 'invalid inventory UID'),
    resourceVersion: text(source.resourceVersion, VERSION, 'invalid inventory resourceVersion'),
    ...(namespaced ? { namespace: text(source.namespace, NAME, 'invalid inventory namespace') } : {}),
  };
  check(namespaced || source.namespace === undefined, 'cluster inventory entry has a namespace');
  if (source.deletionTimestamp !== undefined) {
    canonicalTimestamp(source.deletionTimestamp);
    result.deletionTimestamp = source.deletionTimestamp;
  }
  return { kind, metadata: { ...result, ...metadata } };
}

function metadataKey(item) {
  return (item.metadata.namespace ?? '') + '/' + item.metadata.name;
}

function projectSet(values, convert, reason, limit = 4096) {
  const items = array(values, limit, 'missing or unbounded ' + reason).map(convert);
  check(new Set(items.map(metadataKey)).size === items.length &&
    new Set(items.map(item => item.metadata.uid)).size === items.length, 'duplicate ' + reason);
  return items.sort((a, b) => metadataKey(a) < metadataKey(b) ? -1 : metadataKey(a) > metadataKey(b) ? 1 : 0);
}

function nfsProjection(source, native) {
  return { server: native ? hostId(source.server) : text(source.server, ALIAS, 'raw NFS host is prohibited'),
    path: pathValue(source.path, true) };
}

function volumeProjection(source, native) {
  const name = text(source?.name, NAME, 'invalid consumer volume name');
  if (source.persistentVolumeClaim) return {
    name, persistentVolumeClaim: { claimName: text(source.persistentVolumeClaim.claimName, NAME, 'invalid PVC reference') },
  };
  if (source.nfs) return { name, nfs: nfsProjection(source.nfs, native) };
  if (source.hostPath) return {
    name, hostPath: { path: pathValue(source.hostPath.path, true),
      ...(source.hostPath.type ? { type: text(source.hostPath.type, UID, 'invalid host volume type') } : {}) },
  };
  // Don't copy parameters, object names, or key values from internal volumes.
  // When a volume source could resolve to another backing store, keep its
  // presence so cleanup's own consumer verifier will fail closed.
  for (const field of ['csi', 'ephemeral', 'flexVolume']) {
    if (source[field]) return { name, [field]: {} };
  }
  const ephemeral = ['emptyDir', 'configMap', 'secret', 'projected', 'downwardAPI'];
  check(Object.keys(source).length === 1 || Object.keys(source).length === 2 &&
    ephemeral.some(key => Object.hasOwn(source, key)), 'unresolved Pod volume backing');
  return { name };
}

function mountProjection(mount, device = false) {
  const result = { name: text(mount?.name, NAME, 'invalid consumer mount name') };
  if (device) {
    check(typeof mount.devicePath === 'string' && mount.devicePath.length > 0, 'invalid device mount');
    return { ...result, devicePath: '/redacted' };
  }
  if (mount.subPathExpr) return { ...result, subPathExpr: 'unresolved' };
  if (mount.subPath) result.subPath = pathValue(mount.subPath, false);
  return result;
}

function podProjection(pod, native) {
  const labels = pod?.metadata?.labels?.env === undefined ? {} :
    { labels: { env: text(pod.metadata.labels.env, LABEL_VALUE, 'invalid consumer label') } };
  const references = array(pod?.metadata?.ownerReferences ?? [], 16, 'unbounded consumer owner references');
  const ownerReferences = references.map(ref => ({
    kind: text(ref?.kind, UID, 'invalid consumer owner kind'),
    name: text(ref?.name, NAME, 'invalid consumer owner name'),
  }));
  const id = objectId('Pod', pod, true, {
    ...labels, ...(ownerReferences.length ? { ownerReferences } : {}),
  });
  check(object(pod.spec), 'missing Pod consumer spec');
  const volumes = array(pod.spec.volumes ?? [], 64, 'unbounded Pod volumes').map(source => volumeProjection(source, native));
  check(new Set(volumes.map(volume => volume.name)).size === volumes.length, 'duplicate Pod volume names');
  const consumers = {};
  for (const family of ['containers', 'initContainers', 'ephemeralContainers']) {
    const group = array(pod.spec[family] ?? [], 32, 'unbounded Pod containers');
    const mounts = group.flatMap(container => array(container?.volumeMounts ?? [], 64, 'unbounded Pod mounts')
      .map(mount => mountProjection(mount)));
    const devices = group.flatMap(container => array(container?.volumeDevices ?? [], 64, 'unbounded Pod devices')
      .map(mount => mountProjection(mount, true)));
    if (mounts.length || devices.length) consumers[family] = [{
      ...(mounts.length ? { volumeMounts: mounts } : {}),
      ...(devices.length ? { volumeDevices: devices } : {}),
    }];
  }
  const phase = pod.status?.phase;
  check(phase === undefined || ['Pending', 'Running', 'Succeeded', 'Failed', 'Unknown'].includes(phase),
    'invalid consumer Pod phase');
  const node = pod.spec.nodeName === undefined ? {} :
    { nodeName: native ? hostId(pod.spec.nodeName) : text(pod.spec.nodeName, ALIAS, 'unredacted consumer node') };
  const unscheduled = native
    ? (pod.status?.conditions ?? []).some(condition => condition.type === 'PodScheduled' && condition.status === 'False')
    : pod.status?.unscheduled === true;
  check(!unscheduled || phase === 'Pending' && !node.nodeName, 'inconsistent unscheduled Pod observation');
  return { ...id, spec: { volumes, ...node, ...consumers },
    ...(phase ? { status: { phase, ...(unscheduled ? { unscheduled: true } : {}) } } : {}) };
}

function accessModes(value) {
  const modes = array(value, 4, 'invalid native volume access modes');
  check(new Set(modes).size === modes.length && modes.every(mode => ACCESS.has(mode)),
    'invalid native volume access modes');
  return [...modes].sort();
}

function bindingProjection(value, kind, native) {
  const claim = kind === 'PersistentVolumeClaim';
  const id = objectId(kind, value, claim);
  const spec = value.spec;
  check(object(spec) && ['Bound', 'Pending', 'Available', 'Lost', 'Released', 'Failed'].includes(value.status?.phase),
    'missing native volume binding facts');
  const common = { accessModes: accessModes(spec.accessModes),
    ...(spec.volumeMode === undefined ? {} : {
      volumeMode: text(spec.volumeMode, /^(?:Filesystem|Block)$/, 'invalid native volume mode'),
    }) };
  const boundClaim = claim && spec.volumeName ? { volumeName: text(spec.volumeName, NAME, 'invalid bound volume name') } : {};
  const ref = !claim && spec.claimRef ? {
    claimRef: {
      name: text(spec.claimRef.name, NAME, 'invalid bound claim name'),
      namespace: text(spec.claimRef.namespace, NAME, 'invalid bound claim namespace'),
      ...(spec.claimRef.uid === undefined ? {} : {
        uid: text(spec.claimRef.uid, UID, 'invalid bound claim UID'),
      }),
    },
  } : {};
  const backing = !claim ? {
    persistentVolumeReclaimPolicy: text(spec.persistentVolumeReclaimPolicy, /^(?:Retain|Delete|Recycle)$/, 'invalid reclaim policy'),
    ...(spec.nfs ? { nfs: nfsProjection(spec.nfs, native) } : {}),
  } : {};
  return { ...id, spec: { ...common, ...boundClaim, ...ref, ...backing },
    status: { phase: value.status.phase, ...(claim && value.status.accessModes !== undefined
      ? { accessModes: accessModes(value.status.accessModes) } : {}) } };
}

function policyProjection(policy) {
  const id = objectId('NetworkPolicy', policy, true);
  const spec = policy.spec;
  const selector = spec?.podSelector;
  check(object(selector) && Object.keys(selector).every(key => ['matchLabels', 'matchExpressions'].includes(key)),
    'unknown NetworkPolicy selector');
  const matchLabels = selector.matchLabels;
  check(matchLabels === undefined || object(matchLabels) && Object.keys(matchLabels).length <= 64 &&
    Object.entries(matchLabels).every(([key, value]) => match(LABEL_KEY, key) && match(LABEL_VALUE, value)),
  'invalid NetworkPolicy selector labels');
  const expressions = array(selector.matchExpressions ?? [], 64, 'unbounded NetworkPolicy expressions')
    .map(entry => {
      const key = text(entry?.key, LABEL_KEY, 'invalid NetworkPolicy expression key');
      const operator = text(entry?.operator, /^(?:In|NotIn|Exists|DoesNotExist)$/, 'invalid NetworkPolicy expression operator');
      const values = array(entry.values ?? [], 64, 'unbounded NetworkPolicy expression values');
      check(values.every(value => match(LABEL_VALUE, value)) && new Set(values).size === values.length &&
        (['In', 'NotIn'].includes(operator) ? values.length > 0 : values.length === 0),
      'invalid NetworkPolicy expression values');
      return { key, operator, ...(values.length ? { values: [...values].sort() } : {}) };
    });
  const policyTypes = spec.policyTypes;
  check(policyTypes === undefined || Array.isArray(policyTypes) && policyTypes.length > 0 &&
    new Set(policyTypes).size === policyTypes.length && policyTypes.every(item => ['Ingress', 'Egress'].includes(item)),
  'invalid NetworkPolicy directions');
  const directions = {};
  for (const family of ['ingress', 'egress']) {
    if (spec[family] !== undefined) {
      const rules = array(spec[family], 256, 'unbounded NetworkPolicy rules');
      directions[family] = rules.length ? [{}] : [];
    }
  }
  return { ...id, spec: {
    podSelector: { ...(matchLabels === undefined ? {} : { matchLabels }),
      ...(expressions.length ? { matchExpressions: expressions } : {}) },
    ...(policyTypes ? { policyTypes: [...policyTypes].sort() } : {}), ...directions,
  } };
}

function verifyFence(fence) {
  const topology = requireIssueEnvironmentTopology(fence?.environment_id);
  const expected = { environment_id: topology.environment_id, owner_issue: fence.owner_issue,
    allocation_id: fence.allocation_id, release_revision: fence.release_revision, gitops_revision: fence.gitops_revision,
    claim_uid: topology.claim_uid, volume_name: topology.volume_name, volume_uid: topology.volume_uid };
  check(isDeepStrictEqual(expected, fence) && POSITIVE(fence.owner_issue) && match(ISSUE_ALLOCATION_ID, fence.allocation_id) &&
    match(SHA, fence.release_revision) && match(SHA, fence.gitops_revision),
  'invalid exact allocation, release, GitOps and storage fence');
  return topology;
}

function jobProjection(jobs, topology) {
  check(object(jobs) && Object.keys(jobs).every(role => ['cleanup', 'credential'].includes(role)),
    'invalid optional native Job fences');
  const result = {};
  const identities = [];
  for (const [role, item] of Object.entries(jobs)) {
    const prefix = role === 'cleanup' ? 'cln' : 'crd';
    check(object(item) && Object.keys(item).every(key => ['name', 'uid', 'pod_uid'].includes(key)) &&
      typeof item.name === 'string' && item.name.startsWith('n-' + prefix + '-') &&
      item.name.endsWith(topology.name_suffix) && /^[a-f0-9]{32}$/.test(item.name.slice(6, -topology.name_suffix.length)) &&
      match(UID, item.uid) && (item.pod_uid === undefined || match(UID, item.pod_uid)),
    'invalid native Job name or UID for this slot');
    result[role] = { name: item.name, uid: item.uid, ...(item.pod_uid ? { pod_uid: item.pod_uid } : {}) };
    identities.push(item.uid, ...(item.pod_uid ? [item.pod_uid] : []));
  }
  check(new Set(identities).size === identities.length, 'duplicate native Job or Pod UID');
  return result;
}

function unpaged(value, native) {
  if (!native || Array.isArray(value)) return value;
  check(object(value) && ['List', 'PodList', 'PersistentVolumeClaimList',
    'PersistentVolumeList', 'NetworkPolicyList'].includes(value.kind) &&
    !value.metadata?.continue && (value.metadata?.remainingItemCount ?? 0) === 0 &&
    Array.isArray(value.items), 'native inventory was paginated or incomplete');
  return value.items;
}

function approvedHostMounts(entries, pods) {
  const byUid = new Map(pods.map(pod => [pod.metadata.uid, pod]));
  const keys = new Set();
  return array(entries ?? [], 1024, 'unbounded disjoint host mounts').map(entry => {
    check(object(entry) && Object.keys(entry).sort().join(',') === 'pod_uid,volume_name' &&
      match(UID, entry.pod_uid) && match(NAME, entry.volume_name), 'invalid disjoint host mount identity');
    const pod = byUid.get(entry.pod_uid);
    const volume = pod?.spec.volumes.find(volume => volume.name === entry.volume_name);
    const mounted = ['containers', 'initContainers', 'ephemeralContainers'].some(family =>
      pod?.spec[family]?.some(container => container.volumeMounts?.some(mount => mount.name === entry.volume_name)));
    const key = entry.pod_uid + '/' + entry.volume_name;
    check(pod?.spec.nodeName && volume?.hostPath && mounted && !['Succeeded', 'Failed'].includes(pod.status?.phase) &&
      !keys.has(key), 'unobserved or duplicate host mount identity');
    keys.add(key);
    return entry;
  }).sort((a, b) => (a.pod_uid + '/' + a.volume_name).localeCompare(b.pod_uid + '/' + b.volume_name, 'en'));
}

function validateScope(input, topology, native) {
  const pods = projectSet(unpaged(input?.pods, native), pod => podProjection(pod, native), 'Pod consumer inventory');
  const claims = projectSet(unpaged(input?.claims, native), claim => bindingProjection(claim, 'PersistentVolumeClaim', native),
    'PVC binding inventory');
  const volumes = projectSet(unpaged(input?.volumes, native), volume => bindingProjection(volume, 'PersistentVolume', native),
    'PV backing inventory');
  const networkPolicies = projectSet(unpaged(input?.networkPolicies, native), policyProjection, 'NetworkPolicy coverage', 512);
  const nfs_server_aliases = array(input?.nfs_server_aliases, 16, 'invalid NFS alias coverage')
    .map(value => native ? hostId(value) : text(value, ALIAS, 'raw NFS alias is prohibited')).sort();
  check(nfs_server_aliases.length > 0 && new Set(nfs_server_aliases).size === nfs_server_aliases.length &&
    networkPolicies.length > 0 && networkPolicies.every(policy => policy.metadata.namespace === topology.namespace),
  'incomplete alias or namespace policy coverage');
  const namedClaim = claims.find(item => item.metadata.namespace === topology.namespace && item.metadata.name === topology.claim);
  const namedVolume = volumes.find(item => item.metadata.name === topology.volume_name);
  check(namedClaim?.metadata.uid === topology.claim_uid && namedVolume?.metadata.uid === topology.volume_uid &&
    namedClaim.spec.volumeName === topology.volume_name && namedClaim.status.phase === 'Bound' &&
    namedVolume.status.phase === 'Bound' && namedVolume.spec.persistentVolumeReclaimPolicy === 'Retain' &&
    namedVolume.spec.claimRef?.uid === topology.claim_uid && namedVolume.spec.claimRef?.name === topology.claim &&
    namedVolume.spec.claimRef?.namespace === topology.namespace &&
    nfs_server_aliases.includes(namedVolume.spec.nfs?.server),
  'complete scope must identify the approved Bound claim and NFS backing');
  const pvcByName = new Map(claims.map(item => [metadataKey(item), item]));
  const pvByName = new Map(volumes.map(item => [item.metadata.name, item]));
  for (const pod of pods) {
    if (['Succeeded', 'Failed'].includes(pod.status?.phase)) continue;
    const mounted = new Set(['containers', 'initContainers', 'ephemeralContainers'].flatMap(family =>
      (pod.spec[family] ?? []).flatMap(item => [...(item.volumeMounts ?? []), ...(item.volumeDevices ?? [])]
        .map(mount => mount.name))));
    for (const volume of pod.spec.volumes) {
      if (!mounted.has(volume.name) || !volume.persistentVolumeClaim) continue;
      const pvc = pvcByName.get(pod.metadata.namespace + '/' + volume.persistentVolumeClaim.claimName);
      check(pvc && (!pvc.spec.volumeName || pvByName.has(pvc.spec.volumeName)),
        'consumer references an omitted PVC or PV backing');
    }
  }
  return { pods, claims, volumes, networkPolicies, nfs_server_aliases,
    disjoint_host_mounts: approvedHostMounts(input.disjoint_host_mounts, pods) };
}

// Local operator helper. The input claims complete approved observations;
// the function rejects unsafe shape and transports only required facts.
export function buildIssueEnvironmentPlatformReceiptInput(input) {
  const topology = verifyFence(input.fence);
  check(isDeepStrictEqual(input.coverage, COVERAGE), 'explicit exhaustive platform coverage required');
  canonicalTimestamp(input.observed_at);
  const envelope = {
    schema_version: 1, kind: KIND, fence: input.fence, observed_at: input.observed_at,
    coverage: COVERAGE, jobs: jobProjection(input.jobs ?? {}, topology), scope: validateScope(input, topology, true),
  };
  return pack(canonicalJson(envelope));
}

function dispatchBytes(receipt) {
  return Buffer.byteLength(JSON.stringify({ action: 'release-proof', platform_receipt: receipt }));
}

function pack(receipt) {
  const size = Buffer.byteLength(receipt);
  check(size <= MAX_DECODED_BYTES, 'complete receipt exceeds decoded transport bounds');
  if (size <= MAX_BYTES && dispatchBytes(receipt) <= MAX_DISPATCH_BYTES) return receipt;
  const encoded = canonicalJson({ encoding: PACKED,
    receipt: gzipSync(receipt, { level: 9 }).toString('base64url') });
  check(Buffer.byteLength(encoded) <= MAX_BYTES && dispatchBytes(encoded) <= MAX_DISPATCH_BYTES,
    'complete receipt exceeds compact transport bounds after compression');
  return encoded;
}

function parseJSON(text) {
  try { return JSON.parse(text); }
  catch { throw new Error('Issue environment platform receipt: invalid receipt JSON'); }
}

function unpack(text) {
  const parsed = parseJSON(text);
  if (!object(parsed) || !Object.hasOwn(parsed, 'encoding')) return { envelope: parsed, input: text };
  check(parsed.encoding === PACKED && Object.keys(parsed).sort().join(',') === 'encoding,receipt' &&
    match(/^[A-Za-z0-9_-]+$/, parsed.receipt) && canonicalJson(parsed) === text,
  'invalid compressed receipt encoding');
  const archive = Buffer.from(parsed.receipt, 'base64url');
  check(archive.toString('base64url') === parsed.receipt, 'noncanonical compressed receipt bytes');
  let input;
  try {
    const decoded = gunzipSync(archive, { maxOutputLength: MAX_DECODED_BYTES });
    input = new TextDecoder('utf-8', { fatal: true }).decode(decoded);
  } catch {
    throw new Error('Issue environment platform receipt: invalid compressed data or decoded transport bound exceeded');
  }
  return { envelope: parseJSON(input), input };
}

function decode(event) {
  check(object(event?.inputs) && event.inputs.action === 'release-proof' &&
    Object.entries(event.inputs).every(([key, value]) => ['action', 'platform_receipt'].includes(key) || value === ''),
  'operator receipt requires the exact release-proof dispatch input');
  const encoded = event.inputs.platform_receipt;
  check(typeof encoded === 'string' && Buffer.byteLength(encoded) > 0 &&
    Buffer.byteLength(encoded) <= MAX_BYTES && dispatchBytes(encoded) <= MAX_DISPATCH_BYTES,
  'missing or unbounded compact receipt transport');
  const { envelope, input } = unpack(encoded);
  check(object(envelope) && envelope.schema_version === 1 && envelope.kind === KIND &&
    Object.keys(envelope).sort().join(',') === 'coverage,fence,jobs,kind,observed_at,schema_version,scope' &&
    isDeepStrictEqual(envelope.coverage, COVERAGE), 'invalid receipt schema or incomplete coverage');
  const topology = verifyFence(envelope.fence);
  let canonical;
  try { canonical = canonicalJson(envelope); }
  catch { throw new Error('Issue environment platform receipt: invalid canonical JSON structure'); }
  check(canonical === input, 'receipt input must use canonical compact JSON');
  return { envelope, topology, input };
}

export function selectIssueEnvironmentPlatformReceiptEnvironment(event) {
  return decode(event).topology.environment_id;
}

function nativeRef(item, name) {
  check(item?.ref === 'refs/heads/' + name && item.object?.type === 'commit' && match(SHA, item.object.sha),
    'cannot pin protected ' + name + ' branch');
  return item.object.sha;
}

export async function authenticateIssueEnvironmentPlatformReceipt({ event, env = process.env, expected, get, now = Date.now }) {
  const { envelope, topology, input } = decode(event);
  check(typeof get === 'function' && env.GITHUB_ACTIONS === 'true' &&
    env.GITHUB_REPOSITORY === REPOSITORY && env.GITHUB_EVENT_NAME === 'workflow_dispatch' &&
    env.GITHUB_REF === 'refs/heads/main' && env.GITHUB_WORKFLOW_REF === REPOSITORY + '/' + WORKFLOW + '@refs/heads/main' &&
    env.GITHUB_ACTOR_ID === String(ISSUE_ENVIRONMENT_PLATFORM_OPERATOR_ID) && env.GITHUB_RUN_ATTEMPT === '1' &&
    match(SHA, env.GITHUB_SHA) && env.GITHUB_WORKFLOW_SHA === env.GITHUB_SHA &&
    ['refs/heads/main', 'main'].includes(event.ref) && event.repository?.full_name === REPOSITORY && event.sender?.id === ISSUE_ENVIRONMENT_PLATFORM_OPERATOR_ID,
  'only the trusted owner main workflow dispatch attempt is eligible');
  const runId = Number(env.GITHUB_RUN_ID);
  check(POSITIVE(runId) && String(runId) === env.GITHUB_RUN_ID, 'invalid exact workflow run identity');
  const fence = envelope.fence;
  check(expected && Object.entries(fence).every(([key, value]) => expected[key] === value),
    'receipt does not match the exact current release fence');
  const scope = validateScope(envelope.scope, topology, false);
  const jobs = jobProjection(envelope.jobs, topology);
  check(isDeepStrictEqual(scope, envelope.scope) && isDeepStrictEqual(jobs, envelope.jobs),
    'noncanonical or unredacted platform inventory');
  canonicalTimestamp(envelope.observed_at);
  const [run, workflow, main] = await Promise.all([
    get('actions/runs/' + runId + '/attempts/1'), get('actions/workflows/deploy-issue-environment.yml'),
    get('git/ref/heads/main'),
  ]);
  check(run?.id === runId && run.run_attempt === 1 && run.event === 'workflow_dispatch' &&
    run.status === 'in_progress' && run.actor?.id === ISSUE_ENVIRONMENT_PLATFORM_OPERATOR_ID && run.triggering_actor?.id === ISSUE_ENVIRONMENT_PLATFORM_OPERATOR_ID &&
    POSITIVE(workflow?.id) && run.workflow_id === workflow.id && run.path === WORKFLOW && workflow.path === WORKFLOW &&
    run.repository?.full_name === REPOSITORY && run.head_repository?.full_name === REPOSITORY &&
    run.head_sha === env.GITHUB_SHA && run.head_branch === 'main', 'native run does not match the trusted owner workflow');
  const mainTip = nativeRef(main, 'main');
  if (mainTip !== run.head_sha) {
    const ancestry = await get('compare/' + run.head_sha + '...' + mainTip + '?per_page=1');
    check(ancestry?.status === 'ahead' && ancestry.merge_base_commit?.sha === run.head_sha,
      'native workflow run is outside protected main ancestry');
  }
  const gitops = nativeRef(await get('git/ref/heads/gitops'), 'gitops');
  check(gitops === fence.gitops_revision, 'GitOps advanced after the operator observation');
  const proof = {
    scope: { ...fence, complete: true, observed_at: envelope.observed_at, ...scope }, jobs,
    source: { repository: REPOSITORY, workflow_id: workflow.id, run_id: runId, run_attempt: 1,
      actor_id: ISSUE_ENVIRONMENT_PLATFORM_OPERATOR_ID, head_sha: run.head_sha, dispatched_at: run.created_at, receipt_sha256: hash(input) },
  };
  assertIssueEnvironmentPlatformReceiptFresh(proof, { now });
  return proof;
}

export function assertIssueEnvironmentPlatformReceiptFresh(proof, { now = Date.now } = {}) {
  const observed = canonicalTimestamp(proof?.scope?.observed_at);
  const dispatched = canonicalTimestamp(proof?.source?.dispatched_at);
  const checked = now();
  check(Number.isFinite(checked) && observed <= dispatched && dispatched <= checked &&
    checked - observed <= ISSUE_ENVIRONMENT_PLATFORM_RECEIPT_MAX_AGE, 'operator receipt is stale, future-dated or post-dispatch');
}

export function redactIssueEnvironmentPlatformNativeStorage({ volume, pods }) {
  return {
    volume: { ...volume, spec: { ...volume.spec, nfs: nfsProjection(volume.spec.nfs, true) } },
    pods: pods.map(pod => ({ ...pod, spec: { ...pod.spec, ...(pod.spec.volumes ? {
      volumes: pod.spec.volumes.map(volumeSource => volumeSource.nfs
        ? { ...volumeSource, nfs: { ...volumeSource.nfs, ...nfsProjection(volumeSource.nfs, true) } }
        : volumeSource),
    } : {}) } })),
  };
}

export function verifyIssueEnvironmentPlatformNativeReadback(proof, observations) {
  const scope = proof.scope;
  const topology = requireIssueEnvironmentTopology(scope.environment_id);
  const claim = bindingProjection(observations.claim, 'PersistentVolumeClaim', true);
  const volume = bindingProjection(observations.volume, 'PersistentVolume', true);
  const local = projectSet(observations.pods, pod => podProjection(pod, true), 'native namespaced Pods');
  check(isDeepStrictEqual(claim, scope.claims.find(item => metadataKey(item) === metadataKey(claim))) &&
    isDeepStrictEqual(volume, scope.volumes.find(item => metadataKey(item) === metadataKey(volume))) &&
    isDeepStrictEqual(local, scope.pods.filter(item => item.metadata.namespace === topology.namespace)),
  'native claim, named PV or namespaced Pod inventory drift');
  const role = observations.job_role;
  if (role !== undefined) {
    const expected = proof.jobs[role];
    const actual = observations.job?.metadata;
    check(['cleanup', 'credential'].includes(role) && expected && actual?.namespace === topology.namespace &&
      actual.name === expected.name && actual.uid === expected.uid &&
      actual.annotations?.['nession.dev/allocation-id'] === scope.allocation_id &&
      actual.annotations?.['nession.dev/release-revision'] === scope.release_revision,
    'native release Job name, UID or allocation fence drift');
    if (expected.pod_uid) {
      const candidates = observations.pods.filter(pod => (pod.metadata.ownerReferences ?? []).some(owner =>
        owner.kind === 'Job' && owner.uid === expected.uid && owner.name === expected.name && owner.controller === true));
      check(candidates.length === 1 && candidates[0].metadata.uid === expected.pod_uid,
        'native release Job Pod UID drift');
    }
  }
  return { verified: true, ...redactIssueEnvironmentPlatformNativeStorage(observations) };
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  try {
    const [operation, file, ...extra] = process.argv.slice(2);
    check(['build', 'dispatch-input'].includes(operation) && file && !extra.length,
      'usage: issue-environment-platform-receipt.mjs build|dispatch-input OPERATOR_INPUT.json');
    const stat = lstatSync(file);
    check(stat.isFile() && stat.size > 0 && stat.size <= 16 * 1024 * 1024,
      'expected a bounded private operator input file');
    let operatorInput;
    try { operatorInput = JSON.parse(readFileSync(file, 'utf8')); }
    catch { throw new Error('Issue environment platform receipt: invalid local operator JSON'); }
    const receipt = buildIssueEnvironmentPlatformReceiptInput(operatorInput);
    const encoded = operation === 'build' ? receipt :
      JSON.stringify({ action: 'release-proof', platform_receipt: receipt });
    check(Buffer.byteLength(encoded) <= MAX_DISPATCH_BYTES, 'encoded GitHub dispatch input exceeds platform bounds');
    process.stdout.write(encoded + '\n');
  } catch (error) {
    // Never expose raw JSON, native command errors or filesystem paths.
    const prefix = 'Issue environment platform receipt: ';
    console.error(error?.message?.startsWith(prefix) ? error.message : prefix + 'local projection failed');
    process.exitCode = 1;
  }
}
