// Advances one fenced release in the existing serialized GitOps writer.
import { requireIssueEnvironmentTopology } from './development-environment-topology.mjs';
import { ISSUE_ALLOCATION_ID, transitionPool, validatePool } from './issue-environment-lifecycle.mjs';
import { issueEnvironmentCleanupJobName, renderIssueEnvironmentCleanupJob } from './issue-environment-cleanup-job.mjs';
import { CLEANUP_FENCE, verifyIssueEnvironmentCleanup } from './issue-environment-cleanup-observe.mjs';
import { IssueEnvironmentPlatformScopePending } from './issue-environment-release-observe.mjs';
import { ISSUE_ENVIRONMENT_PLATFORM_RECEIPT_MAX_AGE } from './issue-environment-platform-receipt.mjs';

const SHA = /^[a-f0-9]{40}$/;
const DIGEST = /^sha256:[a-f0-9]{64}$/;
const EXECUTION = /^[a-f0-9]{64}$/;
const UID = /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$/;
const isPositive = value => Number.isSafeInteger(value) && value > 0;

function supersededJobs(checkpoint, role, name, job, fence) {
  const previous = checkpoint?.superseded_jobs ?? [];
  if (!name || jobCondition(job) !== 'failed') return previous;
  check(job.metadata?.name === name && UID.test(job.metadata?.uid ?? '') &&
    Object.entries(CLEANUP_FENCE).every(([field, key]) => job.metadata.annotations?.[key] === String(fence[field])),
    'superseded release Job must have its observed name and UID');
  return [...previous, { role, name, uid: job.metadata.uid }];
}

function check(condition, message) {
  if (!condition) throw new Error('Issue environment release: ' + message);
}

function identitiesMatch(receipt, expected) {
  return receipt && Object.entries(expected).every(([key, value]) => receipt[key] === value);
}

function distinctIdentities(...values) {
  return values.every(value => UID.test(value ?? '')) && new Set(values).size === values.length;
}

export function issueEnvironmentReleaseFence(slot, gitopsRevision) {
  const topology = requireIssueEnvironmentTopology(slot?.environment_id);
  check(slot.state === 'releasing' &&
    isPositive(slot.owner_issue) && ISSUE_ALLOCATION_ID.test(slot.allocation_id ?? '') &&
    SHA.test(gitopsRevision ?? '') && DIGEST.test(slot.credential_digest ?? '') &&
    DIGEST.test(slot.revocation_digest ?? '') && slot.credential_digest !== slot.revocation_digest,
  'require the current releasing allocation and its rotated credential');
  const checkpoint = slot.release;
  if (checkpoint) {
    check(SHA.test(checkpoint.revision ?? '') && isPositive(checkpoint.cleanup_attempt) &&
      (checkpoint.cleanup_deadline === undefined || isPositive(checkpoint.cleanup_deadline)) &&
      (checkpoint.cleanup === undefined && checkpoint.credential_attempt === undefined ||
        distinctIdentities(checkpoint.cleanup?.job_uid, checkpoint.cleanup?.pod_uid) &&
        isPositive(checkpoint.credential_attempt)), 'invalid release checkpoint in GitOps');
  }
  return {
    environment_id: slot.environment_id, owner_issue: slot.owner_issue, allocation_id: slot.allocation_id,
    release_revision: checkpoint?.revision ?? gitopsRevision, gitops_revision: gitopsRevision,
    claim_uid: topology.claim_uid, volume_name: topology.volume_name, volume_uid: topology.volume_uid,
  };
}

export function releaseIdentity(fence) {
  const { environment_id, owner_issue, allocation_id, release_revision } = fence;
  return { environment_id, owner_issue, allocation_id, release_revision };
}

// Inputs come from independent trusted native and Store readers. The writer
// reads its pool again under the same GitOps transaction before persisting.
export function bindIssueEnvironmentRelease(pool, issue, fence, proof) {
  validatePool(pool.slots);
  const slot = pool.slots.find(candidate => candidate.environment_id === fence.environment_id);
  const current = issueEnvironmentReleaseFence(slot, fence.gitops_revision);
  check(identitiesMatch(fence, current) && issue?.number === slot.owner_issue &&
    ['open', 'closed'].includes(issue.state) && slot.release?.cleanup && slot.release.credential_attempt,
  'proof must target the current releasing allocation and checkpoint');

  const { cleanup, credentials, expectedCredentialTransition, retained, platformSource } = proof;
  const identity = releaseIdentity(current);
  check(identitiesMatch(cleanup, { ...identity, ...slot.release.cleanup, workloads_removed: true, data_reset: true }),
    'cleanup receipt does not match the release checkpoint');
  check(DIGEST.test(expectedCredentialTransition ?? '') && identitiesMatch(credentials, {
    ...identity, credential_transition_id: expectedCredentialTransition, cleanup_job_uid: cleanup.job_uid,
    cleanup_pod_uid: cleanup.pod_uid, access_revoked: true,
  }) && distinctIdentities(cleanup.job_uid, cleanup.pod_uid, credentials?.job_uid, credentials?.pod_uid),
  'credential receipt does not match the release checkpoint and cleanup Job');
  check(Array.isArray(retained) && retained.every(item =>
    EXECUTION.test(item?.execution_id ?? '') && SHA.test(item.source_sha ?? '') && SHA.test(item.gitops_revision ?? '')) &&
    new Set(retained.map(item => item.execution_id)).size === retained.length,
  'retention receipt must identify the preserved Store executions');

  const receipt = {
    schema_version: 1, kind: 'nession_issue_environment_release', ...identity,
    observed_gitops_revision: fence.gitops_revision,
    claim_uid: fence.claim_uid, volume_name: fence.volume_name, volume_uid: fence.volume_uid,
    cleanup_job_uid: cleanup.job_uid, cleanup_pod_uid: cleanup.pod_uid,
    credential_job_uid: credentials.job_uid, credential_pod_uid: credentials.pod_uid,
    credential_transition_id: expectedCredentialTransition,
    workloads_removed: true, data_reset: true, access_revoked: true, evidence_retained: true,
    ...(slot.release.superseded_jobs?.length ? { superseded_jobs: slot.release.superseded_jobs } : {}),
    ...(platformSource ? { platform_proof: platformSource } : {}),
    ...(slot.release.cleanup_platform_proof ? {
      cleanup_platform_proof: slot.release.cleanup_platform_proof,
      cleanup_deadline: slot.release.cleanup_deadline,
    } : {}),
    retained_deployments: retained.map(({ execution_id, source_sha, gitops_revision }) =>
      ({ execution_id, source_sha, gitops_revision })),
  };
  return { ...transitionPool(pool.slots, {
    action: 'complete-release', issue, allocation_id: slot.allocation_id, cleanup: receipt,
  }), receipt };
}

function jobCondition(job) {
  for (const condition of job?.status?.conditions ?? []) {
    if (condition.status !== 'True') continue;
    if (condition.type === 'Failed' || condition.type === 'FailureTarget') return 'failed';
    if (condition.type === 'Complete') return 'complete';
  }
  return 'pending';
}

function replaceRelease(pool, slot, checkpoint, job, resource) {
  const revised = { ...slot, release: checkpoint };
  return {
    slots: pool.slots.map(candidate => candidate === slot ? revised : candidate),
    slot: revised, result: 'RELEASE_STEP_STAGED', job, resource,
  };
}

function releasingSlot(slots, environmentId) {
  return slots.find(slot => slot.state === 'releasing' &&
    (environmentId === undefined || slot.environment_id === environmentId));
}

export async function advanceIssueEnvironmentRelease({ pool, gitopsRevision, attemptId, environmentId }, {
  observe, readIssue, readRetention, credentialProof,
}) {
  validatePool(pool.slots);
  const slot = releasingSlot(pool.slots, environmentId);
  if (!slot) return { slots: pool.slots, slot: null, result: 'NO_RELEASES' };
  const topology = requireIssueEnvironmentTopology(slot.environment_id);
  const fence = issueEnvironmentReleaseFence(slot, gitopsRevision);
  const issue = await readIssue(slot.owner_issue);
  check(issue?.number === slot.owner_issue && ['open', 'closed'].includes(issue.state), 'invalid native Issue');
  check(isPositive(attemptId), 'require an exact trusted release Run ID');
  const checkpoint = slot.release;
  const pending = { slots: pool.slots, slot, result: 'RELEASE_OBSERVATION_PENDING' };
  const registry = { pool, gitops_revision: fence.release_revision };

  const cleanupName = checkpoint && issueEnvironmentCleanupJobName(fence.allocation_id, checkpoint.cleanup_attempt);
  const observation = await observe({ ...fence, ...(cleanupName ? { job_name: cleanupName + topology.name_suffix } : {}) });
  const expiredMissingJob = checkpoint?.cleanup_deadline && !checkpoint.cleanup && !observation.job &&
    observation.platformSource && Date.now() >= checkpoint.cleanup_deadline * 1000;
  const cleanupState = expiredMissingJob ? 'failed' : jobCondition(observation.job);
  if (checkpoint && cleanupState === 'pending') return pending;
  if (!checkpoint || cleanupState === 'failed') {
    check(!checkpoint?.cleanup, 'completed cleanup proof changed after credential verification was staged');
    if (checkpoint?.cleanup_attempt === attemptId) return pending;
    const retained = await readRetention(slot);
    check(Array.isArray(retained), 'deployment evidence retention must be checked before cleanup');
    const deadline = observation.platformSource && Math.floor(
      (Date.parse(observation.platformSource.observed_at) + ISSUE_ENVIRONMENT_PLATFORM_RECEIPT_MAX_AGE) / 1000,
    );
    const job = renderIssueEnvironmentCleanupJob({
      ...observation, ...registry, cleanup_attempt_id: attemptId, cleanup_deadline: deadline,
    });
    return replaceRelease(pool, slot, {
      revision: fence.release_revision, cleanup_attempt: attemptId,
      superseded_jobs: supersededJobs(checkpoint, 'cleanup', cleanupName && cleanupName + topology.name_suffix, observation.job, fence),
      ...(deadline ? { cleanup_deadline: deadline, cleanup_platform_proof: observation.platformSource } : {}),
    }, job, 'cleanup');
  }

  const credentialsInput = { ...registry, expected: releaseIdentity(fence), networkPolicies: observation.networkPolicies };
  let credentialObservation, credentialName;
  if (checkpoint.credential_attempt) {
    const jobName = credentialProof.jobName({ ...credentialsInput,
      cleanup: { ...releaseIdentity(fence), ...checkpoint.cleanup, data_reset: true, workloads_removed: true },
      credential_attempt_id: checkpoint.credential_attempt,
    });
    credentialName = jobName + topology.name_suffix;
    credentialObservation = await observe({ ...fence, job_name: credentialName });
    if (credentialObservation.job && jobCondition(credentialObservation.job) === 'pending') return pending;
    if (!credentialObservation.job && !credentialObservation.platformSource) return pending;
  }
  const cleanupJob = renderIssueEnvironmentCleanupJob({
    ...observation, ...registry, cleanup_attempt_id: checkpoint.cleanup_attempt, cleanup_deadline: checkpoint.cleanup_deadline,
  });
  const spec = cleanupJob.spec.template.spec;
  const container = spec.containers[0];
  const cleanup = verifyIssueEnvironmentCleanup({ ...observation, expected: {
    ...fence, job_name: cleanupName + topology.name_suffix, job_uid: observation.job?.metadata?.uid,
    service_account: spec.serviceAccountName + topology.name_suffix, image: container.image,
    command: container.command, args: container.args,
  } });
  const credentialState = credentialObservation?.platformSource && !credentialObservation.job
    ? 'failed' : jobCondition(credentialObservation?.job);
  if (!checkpoint.credential_attempt || credentialState === 'failed') {
    if (checkpoint.credential_attempt === attemptId) return pending;
    check(!checkpoint.cleanup || identitiesMatch(cleanup, checkpoint.cleanup), 'credential retry cannot change the cleanup receipt');
    const job = credentialProof.renderJob({ ...credentialsInput, cleanup, credential_attempt_id: attemptId });
    return replaceRelease(pool, slot, { ...checkpoint, cleanup: { job_uid: cleanup.job_uid, pod_uid: cleanup.pod_uid },
      superseded_jobs: supersededJobs(checkpoint, 'credential', credentialName, credentialObservation?.job, fence),
      credential_attempt: attemptId }, job, 'credential');
  }
  const inputs = { ...credentialsInput, cleanup, credential_attempt_id: checkpoint.credential_attempt };
  const credentials = credentialProof.verify({ ...inputs, ...credentialObservation, expected: {
    ...inputs.expected, job_uid: credentialObservation.job?.metadata?.uid,
  } });
  const retained = await readRetention(slot);
  return bindIssueEnvironmentRelease(pool, issue, fence, {
    cleanup, credentials, expectedCredentialTransition: credentialProof.transitionId(inputs), retained,
    platformSource: credentialObservation.platformSource,
  });
}

export async function planIssueEnvironmentReleaseStep(inputs, services) {
  try {
    return await advanceIssueEnvironmentRelease(inputs, services);
  } catch (error) {
    if (!(error instanceof IssueEnvironmentPlatformScopePending)) throw error;
    const { slots } = inputs.pool;
    return { slots, slot: releasingSlot(slots, inputs.environmentId), result: 'RELEASE_QUARANTINED' };
  }
}
