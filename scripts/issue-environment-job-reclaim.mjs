// Operator half of the trusted release reconcile. Cluster credentials stay with
// the operator. The GitOps writer supplies the durable release receipt.
import { execFileSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { CLEANUP_FENCE } from './issue-environment-cleanup-observe.mjs';
import { ISSUE_ALLOCATION_ID, validatePool } from './issue-environment-lifecycle.mjs';
import { lookupIssueEnvironmentTopology } from './development-environment-topology.mjs';

const repository = 'https://github.com/BestNathan/nession.git';
const namespace = 'nession';
const sha = /^[a-f0-9]{40}$/;
const uid = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/;
const name = /^[a-z0-9][a-z0-9-]{0,62}$/;
const phase = new Set(['Succeeded', 'Failed']);
const legacy = new Map([
  ['368a1043-3461-4c43-ae7c-144074c8e5cc', ['nession-slot-reset-56aa19de8484-staging-01-isolated', 'staging-01/shared-rwx']],
  ['afac3126-1c50-49a4-a81b-280e76c1daba', ['nession-slot-storage-bootstrap-staging-01-isolated', 'staging-01/shared-rwx']],
  ['b613f4af-6012-41b3-ae66-390f445e0185', ['nession-slot-storage-diagnostic-staging-01-isolated', 'staging-01/shared-rwx']],
  ['d4b25cb1-7aca-462c-a0ac-90e4f5d80abb', ['nession-slot-storage-proof-staging-01-isolated', 'staging-01/shared-rwx']],
  ['3b254b0b-1d04-4bdb-b3e8-2f00e0791623', ['nession-staging-02-storage-bootstrap', 'staging-02/storage-bootstrap']],
  ['a6dae369-1865-41a8-b1d7-b4f322a94356', ['nession-image-pull-benchmark', 'staging-ocicdn/nession', 'nession-staging-ocicdn']],
]);
const historicalAttempts = new Map([
  ['e6075711-53b3-4517-9f6c-ac9de7a54c94', 'n-cln-3b6bb5fa8c7aae3e3d250148b68d2906-staging-02-isolated'],
  ['a5dec5b9-c973-43c6-9ea1-28e6f7f70389', 'n-cln-978f72a41c429633bd77c6007dcfa746-staging-02-isolated'],
  ['4f87013f-219b-47b6-ae43-ba6bafecbb3e', 'n-cln-fef8a3abf8eff7610f0991ef5b256c7e-staging-01-isolated'],
]);

function terminal(job) {
  const states = (job.status?.conditions ?? []).filter(condition => condition.status === 'True');
  if ((job.status?.active ?? 0) !== 0) return;
  const complete = states.some(condition => condition.type === 'Complete');
  const failed = states.some(condition => condition.type === 'Failed');
  if (complete !== failed) return complete ? 'Complete' : 'Failed';
}

function observedAbsent(applications, appName, path, jobName, revision) {
  const owner = applications.find(app => app.metadata?.name === appName);
  const source = owner?.spec?.source;
  const status = owner?.status;
  if (!owner || owner.metadata.deletionTimestamp || owner.operation || owner.spec.sources?.length ||
      source?.repoURL !== repository || source.targetRevision !== 'gitops' || source.path !== path ||
      owner.spec.destination?.namespace !== namespace || owner.spec.destination.server !== 'https://kubernetes.default.svc' ||
      status?.sync?.revision !== revision ||
      !['Synced', 'OutOfSync'].includes(status.sync.status) || !status.reconciledAt ||
      status.operationState?.phase === 'Running' || status.operationState?.phase === 'Terminating' ||
      status.conditions?.some(condition => /Error$/.test(condition.type)) ||
      !Array.isArray(status.resources)) return false;
  return applications.every(app => !app.status?.resources?.some(resource =>
    resource.group === 'batch' && resource.kind === 'Job' && resource.namespace === namespace &&
    resource.name === jobName && (app !== owner || resource.requiresPruning !== true)));
}

export function planJobReclamation({ pool, revision, receipt, job, pods, applications }) {
  validatePool(pool.slots);
  const metadata = job.metadata;
  const state = terminal(job);
  if (!state || job.kind !== 'Job' || job.apiVersion !== 'batch/v1' || !sha.test(revision) ||
      metadata?.namespace !== namespace || !name.test(metadata.name) || !uid.test(metadata.uid) ||
      !metadata.resourceVersion || metadata.deletionTimestamp || metadata.ownerReferences?.length) return;
  const annotations = metadata.annotations ?? {};
  const topology = lookupIssueEnvironmentTopology(annotations[CLEANUP_FENCE.environment_id]);
  let appName, path, role, podUid;
  if (topology) {
    appName = topology.argo_app;
    path = topology.overlay_path.replace(/\/kustomization\.yaml$/, '');
    role = new RegExp('^n-cln-[0-9a-f]{32}' + topology.name_suffix + '$').test(metadata.name) ? 'cleanup'
      : new RegExp('^n-crd-[0-9a-f]{32}' + topology.name_suffix + '$').test(metadata.name) ? 'credential' : null;
    if (!role || !receipt || receipt.schema_version !== 1 || receipt.kind !== 'nession_issue_environment_release' ||
        !ISSUE_ALLOCATION_ID.test(receipt.allocation_id) || !sha.test(receipt.release_revision) ||
        !sha.test(receipt.observed_gitops_revision) ||
        receipt.claim_uid !== topology.claim_uid || receipt.volume_name !== topology.volume_name ||
        receipt.volume_uid !== topology.volume_uid || !/^sha256:[a-f0-9]{64}$/.test(receipt.credential_transition_id) ||
        !Number.isSafeInteger(receipt.owner_issue) || receipt.owner_issue < 1 ||
        !Object.entries(CLEANUP_FENCE).every(([field, key]) => annotations[key] === String(receipt[field])) ||
        pool.slots.some(slot => slot.allocation_id === receipt.allocation_id) ||
        !['workloads_removed', 'data_reset', 'access_revoked', 'evidence_retained'].every(key => receipt[key] === true) ||
        !['cleanup_job_uid', 'credential_job_uid', 'cleanup_pod_uid', 'credential_pod_uid'].every(key => uid.test(receipt[key])) ||
        new Set(['cleanup_job_uid', 'credential_job_uid', 'cleanup_pod_uid', 'credential_pod_uid'].map(key => receipt[key])).size !== 4 ||
        annotations['argocd.argoproj.io/sync-options'] !== 'Prune=false') return;
    if (state === 'Complete') {
      if (receipt[role + '_job_uid'] !== metadata.uid) return;
      podUid = receipt[role + '_pod_uid'];
    } else if (metadata.uid === receipt.cleanup_job_uid || metadata.uid === receipt.credential_job_uid ||
        !(receipt.superseded_jobs?.some(attempt =>
          attempt.name === metadata.name && attempt.uid === metadata.uid && attempt.role === role) ||
          role === 'cleanup' && historicalAttempts.get(metadata.uid) === metadata.name)) return;
    if (role === 'credential' && (!['cleanup_job_uid', 'cleanup_pod_uid'].every(field =>
      annotations['nession.dev/' + field.replaceAll('_', '-')] === receipt[field]) ||
      (state === 'Complete' && annotations['nession.dev/credential-transition-id'] !== receipt.credential_transition_id))) return;
  } else {
    const entry = legacy.get(metadata.uid);
    if (entry?.[0] !== metadata.name || Object.values(CLEANUP_FENCE).some(key => annotations[key])) return;
    [, path, appName = 'nession-' + path.replace('/', '-')] = entry;
    path = 'environments/' + path;
  }
  if (annotations['argocd.argoproj.io/tracking-id'] !== appName + ':batch/Job:nession/' + metadata.name ||
      !observedAbsent(applications, appName, path, metadata.name, revision)) return;

  const owned = [];
  for (const pod of pods) {
    const owners = pod.metadata?.ownerReferences ?? [];
    if (!owners.some(owner => owner.uid === metadata.uid)) continue;
    if (owners.length !== 1 || !owners.some(owner => owner.controller && owner.apiVersion === 'batch/v1' &&
        owner.kind === 'Job' && owner.name === metadata.name) ||
        pod.metadata.namespace !== namespace || !uid.test(pod.metadata.uid) || !name.test(pod.metadata.name) ||
        !phase.has(pod.status?.phase) || (podUid && pod.metadata.uid !== podUid)) return;
    // Keep exit codes and signals. Free-form messages and logs can include
    // credential material, storage paths or user content.
    const statuses = [...(pod.status.initContainerStatuses ?? []), ...(pod.status.containerStatuses ?? [])];
    owned.push({ name: pod.metadata.name, uid: pod.metadata.uid, phase: pod.status.phase,
      exits: statuses.flatMap(item => {
        const end = item.state?.terminated;
        return Number.isInteger(end?.exitCode) ? [{ exit_code: end.exitCode, signal: end.signal ?? 0 }] : [];
      }) });
  }
  const reason = (job.status.conditions ?? []).find(condition =>
    condition.type === state && condition.status === 'True')?.reason;
  return { namespace, name: metadata.name, uid: metadata.uid, resourceVersion: metadata.resourceVersion,
    allocation: receipt?.allocation_id, role, state,
    reason: ['BackoffLimitExceeded', 'DeadlineExceeded', 'PodFailurePolicy', 'CompletionsReached'].includes(reason) ? reason : undefined,
    pods: owned, revision };
}

export function deletionOptions(plan) {
  return { apiVersion: 'v1', kind: 'DeleteOptions', propagationPolicy: 'Foreground',
    preconditions: { uid: plan.uid, resourceVersion: plan.resourceVersion } };
}

export function reconcileArchivedJobs({ snapshot, currentRevision, readJob, audit, remove }, candidates, apply) {
  const outcomes = [];
  for (const candidate of candidates) {
    try {
      const state = snapshot();
      const job = readJob(candidate.name);
      if (!job || job.metadata.uid !== candidate.uid) {
        outcomes.push({ ...candidate, result: job ? 'UID_CHANGED' : 'ABSENT' });
        continue;
      }
      const plan = planJobReclamation({ ...state, job, receipt: state.readReceipt(job) });
      if (!plan || currentRevision() !== plan.revision) {
        outcomes.push({ ...candidate, result: 'HELD' });
        continue;
      }
      if (apply) {
        audit({ result: 'DELETE_INTENT', ...plan });
        if (currentRevision() !== plan.revision) throw new Error('GitOps changed after audit');
        remove(plan, deletionOptions(plan));
        audit({ result: 'DELETE_ACCEPTED', ...plan });
      }
      outcomes.push({ ...plan, result: apply ? 'DELETE_ACCEPTED' : 'ELIGIBLE' });
    } catch (error) {
      console.error('Could not reconcile ' + candidate.name + ': ' + error.message.split('\n')[0]);
      outcomes.push({ ...candidate, result: 'ERROR' });
    }
  }
  return outcomes;
}

function run() {
  const [mode, auditFile, ...selected] = process.argv.slice(2);
  if (!['plan', 'apply'].includes(mode) || (mode === 'apply' && (!auditFile || !selected.length)))
    throw new Error('usage: issue-environment-job-reclaim.mjs plan | apply AUDIT.jsonl NAME=UID ...');
  const command = (program, args, options) =>
    execFileSync(program, args, { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, ...options }).trim();
  const kube = (args, options) => command('kubectl', ['--request-timeout=20s', ...args], options);
  const list = (ns, resource) => JSON.parse(kube(['-n', ns, 'get', resource, '-o', 'json'])).items;
  const git = (...args) => command('git', args);
  const ref = 'refs/heads/gitops';
  const currentRevision = () => git('ls-remote', repository, ref).split('\t')[0];
  const revision = currentRevision();
  if (!sha.test(revision) || revision !== git('rev-parse', 'refs/remotes/origin/gitops'))
    throw new Error('fetch current origin/gitops in the dedicated worktree');
  const jsonAt = path => JSON.parse(git('show', revision + ':' + path));
  const pool = jsonAt('environments/issue-pool.json');
  const receiptFiles = new Set(git('ls-tree', '-r', '--name-only', revision, 'environments/issue-environment-releases').split('\n'));
  const readReceipt = job => {
    const allocation = job.metadata.annotations?.[CLEANUP_FENCE.allocation_id];
    if (!ISSUE_ALLOCATION_ID.test(allocation ?? '')) return;
    const path = 'environments/issue-environment-releases/' + allocation + '.json';
    if (!receiptFiles.has(path)) return;
    const receipt = jsonAt(path);
    if (receipt.allocation_id === allocation) return receipt;
  };
  const snapshot = () => ({
    pool, revision, readReceipt, applications: list('argocd', 'applications.argoproj.io'), pods: list(namespace, 'pods'),
  });
  const readJob = jobName => {
    const raw = kube(['-n', namespace, 'get', 'job', jobName, '-o', 'json', '--ignore-not-found']);
    return raw ? JSON.parse(raw) : null;
  };
  const candidates = mode === 'plan' ? list(namespace, 'jobs').map(job => ({
    name: job.metadata.name, uid: job.metadata.uid,
  })) : selected.map(pair => {
    const [jobName, jobUid, extra] = pair.split('=');
    if (extra !== undefined || !name.test(jobName ?? '') || !uid.test(jobUid ?? '')) throw new Error('expected NAME=UID');
    return { name: jobName, uid: jobUid };
  });
  const outcomes = reconcileArchivedJobs({
    snapshot, currentRevision, readJob,
    audit: record => appendFileSync(auditFile, JSON.stringify({ at: new Date().toISOString(), ...record }) + '\n',
      { mode: 0o600, flush: true }),
    remove: (plan, options) => kube(['delete', '--raw', '/apis/batch/v1/namespaces/nession/jobs/' + plan.name, '-f', '-'],
      { input: JSON.stringify(options) }),
  }, candidates, mode === 'apply');
  for (const result of outcomes) console.log(JSON.stringify(result));
  if (outcomes.some(outcome => ['ERROR', 'UID_CHANGED'].includes(outcome.result) ||
      mode === 'apply' && outcome.result === 'HELD')) process.exitCode = 1;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) run();
