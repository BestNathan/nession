import { spawnSync } from 'node:child_process';

import { requireIssueEnvironmentTopology } from './development-environment-topology.mjs';
import { ISSUE_ALLOCATION_ID, issueSlotCredentialBaseName } from './issue-environment-contract.mjs';
import { requiredRolesForEnvironment } from './deployment-identity-policy.mjs';
import {
  ISSUE_ENVIRONMENT_PLATFORM_RECEIPT_MAX_AGE, verifyIssueEnvironmentPlatformNativeReadback,
} from './issue-environment-platform-receipt.mjs';

const SHA = /^[a-f0-9]{40}$/;
const NAME = /^[a-z0-9](?:[a-z0-9.-]{0,251}[a-z0-9])?$/;
const UID = /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$/;
const ALIAS = /^[a-zA-Z0-9.:-]{1,253}$/;
const UTC = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{3})?Z$/;
const LIMITS = Object.freeze({ timeout: 12000, maxBuffer: 8 * 1024 * 1024 });
const MAX_OBJECTS = 4096;
const CLUSTER = ['--all-namespaces'];

const matches = (pattern, value) => typeof value === 'string' && pattern.test(value);

export class IssueEnvironmentPlatformScopePending extends Error {
  constructor(reason) {
    super('Issue environment release readback: Pending authenticated platform ' + reason);
  }
}

function fail(message) {
  throw new Error('Issue environment release readback: ' + message);
}

function runKubectl(args, limits) {
  if (!process.env.KUBECONFIG) fail('protected Kubernetes observer kubeconfig is required');
  return spawnSync('kubectl', args, { ...limits, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
}

async function native(kubectl, args) {
  try {
    const result = await kubectl(['--request-timeout=10s', ...args], LIMITS);
    if (result && !result.error && Number.isInteger(result.status) && typeof result.stdout === 'string' &&
        Buffer.byteLength(result.stdout) <= LIMITS.maxBuffer) return result;
  } catch {
    // Native output may contain private cluster topology. Keep failures bounded.
  }
  fail('bounded native Kubernetes request failed');
}

// One release advance observes the cleanup and credential Job in the same
// process, seconds apart, through the same pinned observer channel. The RBAC
// matrix is a property of that channel, not of the release state, so an exact
// duplicate probe adds no evidence and is answered once. The cache is scoped to
// the channel and keyed by the full probe tuple: a different verb, resource,
// flag set or expectation still executes, and a failed probe is never stored.
const authorityCache = new WeakMap();

async function authorize(kubectl, verb, resource, flags, allowed) {
  let answered = authorityCache.get(kubectl);
  if (!answered) authorityCache.set(kubectl, answered = new Set());
  const probe = JSON.stringify([verb, resource, flags, allowed]);
  if (answered.has(probe)) return;
  const result = await native(kubectl, ['auth', 'can-i', verb, resource, ...flags]);
  const answer = result.stdout.trim();
  if (!(result.status === 0 && answer === 'yes') && !(result.status === 1 && answer === 'no')) {
    fail('could not verify observer permission for ' + verb + ' ' + resource);
  }
  if ((answer === 'yes') !== allowed) {
    fail((allowed ? 'observer lacks required permission for ' : 'observer is overprivileged for ') + verb + ' ' + resource);
  }
  answered.add(probe);
}

async function verifyAuthority(kubectl, topology, deploymentNames, credentialName, jobName) {
  const namespace = ['--namespace', topology.namespace];
  await authorize(kubectl, 'get', 'persistentvolumes/' + topology.volume_name, CLUSTER, true);
  await authorize(kubectl, 'get', 'persistentvolumeclaims/' + topology.claim, namespace, true);
  for (const name of deploymentNames) await authorize(kubectl, 'get', 'deployments.apps/' + name, namespace, true);
  await authorize(kubectl, 'list', 'pods', namespace, true);
  if (jobName) await authorize(kubectl, 'get', 'jobs.batch/' + jobName, namespace, true);

  for (const name of ['nession-data', 'nession-claude-home']) {
    await authorize(kubectl, 'get', 'persistentvolumes/' + name, CLUSTER, false);
  }
  const bootstrapCredential = 'nession-slot-auth' + topology.name_suffix;
  for (const verb of ['get', 'list', 'watch']) {
    await authorize(kubectl, verb, 'persistentvolumes', CLUSTER, false);
    for (const resource of ['secrets', 'sealedsecrets.bitnami.com']) {
      await authorize(kubectl, verb, resource, namespace, false);
      await authorize(kubectl, verb, resource + '/' + credentialName, namespace, false);
      await authorize(kubectl, verb, resource + '/' + bootstrapCredential, namespace, false);
    }
  }
  await authorize(kubectl, 'list', 'pods', CLUSTER, false);
  await authorize(kubectl, 'list', 'persistentvolumeclaims', CLUSTER, false);
  await authorize(kubectl, 'create', 'jobs.batch', namespace, false);
  await authorize(kubectl, 'create', 'pods', [...namespace, '--subresource=exec'], false);
}

async function get(kubectl, resource, args) {
  const result = await native(kubectl, ['get', resource, ...args, '-o', 'json']);
  if (result.status !== 0) fail('native read unavailable for ' + resource);
  try { return JSON.parse(result.stdout); }
  catch { fail('native read returned invalid JSON for ' + resource); }
}

function metadata(item, kind, namespaced) {
  const meta = item?.metadata;
  if (item?.kind !== kind || !matches(NAME, meta?.name) || !matches(UID, meta?.uid) ||
      typeof meta.resourceVersion !== 'string' || !meta.resourceVersion || meta.resourceVersion.length > 128 ||
      (namespaced ? !matches(NAME, meta.namespace) : Boolean(meta.namespace))) {
    fail('invalid native identity in ' + kind + ' inventory');
  }
  return meta;
}

async function named(kubectl, resource, kind, name, namespace, uid, allowMissing = false) {
  const flags = [name, ...(namespace ? ['--namespace', namespace] : []), ...(allowMissing ? ['--ignore-not-found'] : [])];
  let item;
  if (allowMissing) {
    const result = await native(kubectl, ['get', resource, ...flags, '-o', 'json']);
    if (result.status !== 0) fail('native read unavailable for ' + resource);
    if (!result.stdout.trim()) return null;
    try { item = JSON.parse(result.stdout); }
    catch { fail('native read returned invalid JSON for ' + resource); }
  } else {
    item = await get(kubectl, resource, flags);
  }
  const meta = metadata(item, kind, Boolean(namespace));
  if (meta.name !== name || meta.namespace !== namespace || (uid !== undefined && meta.uid !== uid)) {
    fail('native identity does not match the requested ' + kind);
  }
  return item;
}

function inventory(items, kind, namespaced, limit = MAX_OBJECTS) {
  if (!Array.isArray(items) || items.length > limit) fail('missing or unbounded ' + kind + ' inventory');
  const objects = new Map();
  for (const item of items) {
    const meta = metadata(item, kind, namespaced);
    const key = namespaced ? meta.namespace + '/' + meta.name : meta.name;
    if (objects.has(key)) fail('duplicate ' + kind + ' inventory identity');
    objects.set(key, item);
  }
  return objects;
}

function combine(platform, live, kind, namespace) {
  for (const [key, item] of platform) {
    if (namespace && item.metadata.namespace === namespace && !live.has(key)) {
      fail('platform and native ' + kind + ' scope drift');
    }
  }
  for (const [key, item] of live) {
    const other = platform.get(key)?.metadata;
    if (other && (other.uid !== item.metadata.uid || other.resourceVersion !== item.metadata.resourceVersion)) {
      fail('platform and native ' + kind + ' identity drift');
    }
    platform.set(key, item);
  }
  if (platform.size > MAX_OBJECTS) fail('unbounded merged ' + kind + ' inventory');
  return [...platform.values()];
}

async function authenticateScope(readPlatformScope, checkpoint) {
  let proof;
  try { proof = await readPlatformScope(checkpoint); }
  catch { throw new IssueEnvironmentPlatformScopePending('consumer and network scope is unavailable'); }
  const { scope = proof } = proof ?? {};
  const at = Date.parse(scope?.observed_at);
  const age = Date.now() - at;
  if (scope?.complete !== true || !matches(UTC, scope.observed_at) || !Number.isFinite(at) ||
      age < 0 || age > ISSUE_ENVIRONMENT_PLATFORM_RECEIPT_MAX_AGE || Object.entries(checkpoint).some(([key, value]) => scope[key] !== value)) {
    throw new IssueEnvironmentPlatformScopePending('consumer and network scope is stale, incomplete or mismatched');
  }
  const aliases = scope.nfs_server_aliases;
  if (!Array.isArray(aliases) || aliases.length > 16 || aliases.some(alias => !matches(ALIAS, alias))) {
    throw new IssueEnvironmentPlatformScopePending('NFS alias inventory is unavailable');
  }
  return { scope, proof };
}

// The enclosing protected GitOps workflow authenticates the caller and pins
// the current releasing checkpoint before using the read-only kubeconfig.
// readPlatformScope is a trusted authority adapter, not workflow input. Its
// normalized projection must prove complete live consumer and policy scope.
export async function readIssueEnvironmentReleaseObservations(expected, { kubectl = runKubectl, readPlatformScope } = {}) {
  if (typeof readPlatformScope !== 'function') {
    throw new IssueEnvironmentPlatformScopePending('consumer and network scope is unavailable');
  }
  const { environment_id, owner_issue, allocation_id, release_revision, gitops_revision,
    claim_uid, volume_name, volume_uid, job_name, job_uid } = expected ?? {};
  const topology = requireIssueEnvironmentTopology(environment_id);
  const namespace = ['--namespace', topology.namespace];
  const releaseJob = new RegExp('^n-(?:cln|crd)-[a-f0-9]{32}' + topology.name_suffix + '$');
  if (!Number.isSafeInteger(owner_issue) || owner_issue <= 0 ||
      !matches(ISSUE_ALLOCATION_ID, allocation_id) || !matches(SHA, release_revision) || !matches(SHA, gitops_revision) ||
      claim_uid !== topology.claim_uid || volume_name !== topology.volume_name || volume_uid !== topology.volume_uid)
    fail('invalid registered release checkpoint');
  if ((job_name !== undefined && !matches(releaseJob, job_name)) ||
      (job_uid !== undefined && (!job_name || !matches(UID, job_uid)))) fail('invalid exact release Job selector');

  const checkpoint = Object.freeze({ environment_id, owner_issue, allocation_id, release_revision, gitops_revision,
    claim_uid, volume_name, volume_uid });
  const { scope, proof } = await authenticateScope(readPlatformScope, checkpoint);
  const jobRole = job_name ? (job_name.startsWith('n-cln-') ? 'cleanup' : 'credential') : undefined;
  const jobFence = proof.jobs?.[jobRole];
  if (proof.source && (jobRole ? jobFence && jobFence.name !== job_name : Object.keys(proof.jobs).length !== 0)) {
    throw new IssueEnvironmentPlatformScopePending('receipt does not identify the exact release Job');
  }

  const deploymentNames = requiredRolesForEnvironment(environment_id).map(role => 'nession-' + role + topology.name_suffix);
  const credentialName = issueSlotCredentialBaseName(allocation_id) + topology.name_suffix;
  await verifyAuthority(kubectl, topology, deploymentNames, credentialName, job_name);

  const claim = await named(kubectl, 'persistentvolumeclaims', 'PersistentVolumeClaim', topology.claim, topology.namespace, claim_uid);
  const volume = await named(kubectl, 'persistentvolumes', 'PersistentVolume', topology.volume_name, undefined, volume_uid);
  const deployments = [];
  for (const name of deploymentNames) deployments.push(await named(kubectl, 'deployments.apps', 'Deployment', name, topology.namespace));
  const list = await get(kubectl, 'pods', [...namespace, '--chunk-size=0']);
  if (!['List', 'PodList'].includes(list?.kind) || list.metadata?.continue || (list.metadata?.remainingItemCount ?? 0) !== 0) {
    fail('partial native Pod inventory');
  }
  const pods = inventory(list.items, 'Pod', true);
  if ([...pods.values()].some(pod => pod.metadata.namespace !== topology.namespace)) fail('native Pod inventory escaped its namespace');
  const exactJobUid = jobFence?.uid ?? job_uid;
  const job = job_name && await named(kubectl, 'jobs.batch', 'Job', job_name, topology.namespace, exactJobUid, !exactJobUid);
  if (proof.source && job && !jobFence) {
    throw new IssueEnvironmentPlatformScopePending('receipt lacks the native release Job identity');
  }
  let matchedVolume = volume;
  let matchedPods = pods;
  if (proof.source) {
    const complete = job?.status?.conditions?.some(condition => condition.type === 'Complete' && condition.status === 'True');
    if (complete && !jobFence?.pod_uid) {
      throw new IssueEnvironmentPlatformScopePending('receipt lacks the completed release Pod UID');
    }
    try {
      const verified = verifyIssueEnvironmentPlatformNativeReadback(
        proof, { claim, volume, pods: [...pods.values()], job, job_role: job ? jobRole : undefined },
      );
      matchedVolume = verified.volume;
      matchedPods = inventory(verified.pods, 'Pod', true);
    } catch {
      throw new IssueEnvironmentPlatformScopePending('native resource identities changed since the operator observation');
    }
  }
  if (Date.now() - Date.parse(scope.observed_at) > ISSUE_ENVIRONMENT_PLATFORM_RECEIPT_MAX_AGE) {
    throw new IssueEnvironmentPlatformScopePending('receipt expired during native readback');
  }
  const networkPolicies = [...inventory(scope.networkPolicies, 'NetworkPolicy', true, 512).values()];
  if (networkPolicies.some(policy => policy.metadata.namespace !== topology.namespace)) fail('platform NetworkPolicy inventory escaped its namespace');
  return {
    expected: { ...expected, nfs_server_aliases: [...scope.nfs_server_aliases] }, claim, volume: matchedVolume, deployments, networkPolicies,
    pods: combine(inventory(scope.pods, 'Pod', true), matchedPods, 'Pod', topology.namespace),
    claims: combine(inventory(scope.claims, 'PersistentVolumeClaim', true), inventory([claim], 'PersistentVolumeClaim', true), 'PVC'),
    volumes: combine(inventory(scope.volumes, 'PersistentVolume', false), inventory([matchedVolume], 'PersistentVolume', false), 'PV'),
    ...(job ? { job } : {}),
    ...(proof.source ? {
      disjoint_host_mounts: scope.disjoint_host_mounts, trusted_platform_scope: true,
      platformSource: { ...proof.source, observed_at: scope.observed_at },
    } : {}),
  };
}
