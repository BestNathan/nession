import assert from 'node:assert/strict';
import { test } from 'node:test';
import { CLEANUP_FENCE } from './issue-environment-cleanup-observe.mjs';
import { SHARED_RWX_STAGING_01 } from './development-environment-topology.mjs';
import { deletionOptions, planJobReclamation, reconcileArchivedJobs } from './issue-environment-job-reclaim.mjs';

const uid = number => '11111111-1111-4111-8111-' + String(number).padStart(12, '0');
const revision = 'a'.repeat(40);
const jobName = 'n-cln-' + 'f'.repeat(32) + '-staging-01-isolated';

function fixture() {
  const receipt = {
    schema_version: 1, kind: 'nession_issue_environment_release',
    environment_id: 'staging-01', owner_issue: 5342, allocation_id: uid(1), release_revision: revision,
    observed_gitops_revision: revision, credential_transition_id: 'sha256:' + '0'.repeat(64),
    claim_uid: SHARED_RWX_STAGING_01.claim_uid, volume_uid: SHARED_RWX_STAGING_01.volume_uid,
    volume_name: SHARED_RWX_STAGING_01.volume_name,
    cleanup_job_uid: uid(2), cleanup_pod_uid: uid(3), credential_job_uid: uid(4), credential_pod_uid: uid(5),
    workloads_removed: true, data_reset: true, access_revoked: true, evidence_retained: true,
  };
  const app = 'nession-staging-01-shared-rwx';
  const job = { apiVersion: 'batch/v1', kind: 'Job',
    metadata: { namespace: 'nession', name: jobName, uid: uid(2), resourceVersion: '12',
      annotations: { ...Object.fromEntries(Object.entries(CLEANUP_FENCE).map(([field, key]) => [key, String(receipt[field])])),
        'argocd.argoproj.io/tracking-id': app + ':batch/Job:nession/' + jobName,
        'argocd.argoproj.io/sync-options': 'Prune=false',
      } },
    status: { conditions: [{ type: 'Complete', status: 'True' }] } };
  return {
    receipt, revision, job, pool: { slots: [{ environment_id: 'staging-01', state: 'free' }] },
    pods: [{ metadata: { namespace: 'nession', name: jobName + '-abc', uid: uid(3),
      ownerReferences: [{ uid: uid(2), kind: 'Job', apiVersion: 'batch/v1', controller: true, name: jobName }] },
    status: { phase: 'Succeeded' } }],
    applications: [{ metadata: { name: app },
      spec: { source: { repoURL: 'https://github.com/BestNathan/nession.git', targetRevision: 'gitops',
        path: 'environments/staging-01/shared-rwx' },
      destination: { namespace: 'nession', server: 'https://kubernetes.default.svc' } },
      status: { sync: { revision, status: 'OutOfSync' }, reconciledAt: '2026-12-15T03:45:00Z',
        resources: [{ namespace: 'nession', group: 'batch', kind: 'Job', name: jobName, requiresPruning: true }] } }],
  };
}

test('completed archived execution requires exact receipt and requests foreground deletion by UID and resource version', () => {
  const input = fixture();
  const plan = planJobReclamation(input);
  assert.equal(plan.pods[0].uid, uid(3));
  assert.deepEqual(deletionOptions(plan), { apiVersion: 'v1', kind: 'DeleteOptions', propagationPolicy: 'Foreground',
    preconditions: { uid: uid(2), resourceVersion: '12' } });
  input.job.metadata.uid = uid(9);
  assert.equal(planJobReclamation(input), undefined);
});

test('terminal superseded failure requires recorded attempt and preserves only bounded diagnostics', () => {
  const input = fixture();
  input.job.metadata.uid = uid(6);
  input.pods[0].metadata.ownerReferences[0].uid = uid(6);
  input.pods[0].status = { phase: 'Failed', containerStatuses: [
    { state: { terminated: { exitCode: 1, message: 'private' } } },
  ] };
  input.job.status.conditions = [{ type: 'Failed', status: 'True', reason: 'BackoffLimitExceeded', message: 'private' }];
  assert.equal(planJobReclamation(input), undefined);
  input.receipt.superseded_jobs = [{ role: 'cleanup', name: jobName, uid: uid(6) }];
  const plan = planJobReclamation(input);
  assert.equal(plan.reason, 'BackoffLimitExceeded');
  assert.deepEqual(plan.pods[0].exits, [{ exit_code: 1, signal: 0 }]);
  assert.ok(!JSON.stringify(plan).includes('private'));
  input.job.status.conditions[0].type = 'FailureTarget';
  assert.equal(planJobReclamation(input), undefined);
});

test('active, unknown, stale, or desired Jobs stay in the cluster', () => {
  const mutations = [
    f => { f.pool.slots[0] = { environment_id: 'staging-01', state: 'allocated', owner_issue: 5342, allocation_id: uid(1) }; },
    f => { f.receipt = undefined; },
    f => { f.job.metadata.annotations[CLEANUP_FENCE.release_revision] = 'b'.repeat(40); },
    f => { f.pods[0].status.phase = 'Running'; },
    f => { f.applications[0].status.sync.revision = 'b'.repeat(40); },
    f => { f.applications[0].status.resources[0].requiresPruning = false; },
    f => { f.applications[0].operation = { sync: {} }; },
    f => { f.applications.push({ status: { resources: f.applications[0].status.resources } }); },
  ];
  for (const mutate of mutations) {
    const input = fixture();
    mutate(input);
    assert.equal(planJobReclamation(input), undefined);
  }
});

test('audits before delete, retries partial failures and leaves a replacement UID alone', () => {
  const input = fixture();
  const selected = [{ name: jobName, uid: uid(2) }, { name: 'gone', uid: uid(9) }];
  const events = [];
  let live = input.job;
  let failure = true;
  const operator = {
    snapshot: () => ({ ...input, readReceipt: () => input.receipt }),
    currentRevision: () => revision,
    readJob: name => name === jobName ? live : null,
    audit: ({ result }) => events.push(result),
    remove: () => {
      events.push('delete');
      if (failure) throw Error('API denied delete');
      live = null;
    },
  };
  const run = () => reconcileArchivedJobs(operator, selected, true).map(outcome => outcome.result);
  assert.deepEqual(run(), ['ERROR', 'ABSENT']);
  assert.deepEqual(events, ['DELETE_INTENT', 'delete']);
  failure = false;
  assert.deepEqual(run(), ['DELETE_ACCEPTED', 'ABSENT']);
  assert.deepEqual(run(), ['ABSENT', 'ABSENT']);
  live = { ...input.job, metadata: { ...input.job.metadata, uid: uid(9) } };
  assert.deepEqual(run(), ['UID_CHANGED', 'ABSENT']);
});
