// Read-only AWS EventBridge Scheduler deployment & delivery evidence codec (#5378).
//
// Re-authenticates the protected `scheduler` orphan branch state, the AWS
// EventBridge Scheduler reconcile run/jobs/artifact receipt on `scheduler`,
// and every real scheduled delivery run on `main` via GitHub's immutable
// Actions REST API. Fail-closed: any missing/forged/wrong-branch/wrong-event
// or incomplete receipt returns null (never fabricated or promoted).
import assert from 'node:assert/strict';

const FULL_SHA = /^[0-9a-f]{40}$/;

function isPositiveInt(value) {
  return Number.isSafeInteger(value) && value >= 1;
}

function validateReconcileRun(run, expected, repository) {
  if (!run || typeof run !== 'object') return false;
  return (
    run.id === expected.runId &&
    run.run_attempt === expected.attempt &&
    run.path === expected.workflowPath &&
    run.event === expected.event &&
    run.head_branch === expected.headBranch &&
    String(run.head_sha ?? '').toLowerCase() === expected.headSha.toLowerCase() &&
    run.status === 'completed' &&
    run.conclusion === 'success' &&
    run.repository?.full_name === repository &&
    run.head_repository?.full_name === repository
  );
}

function validateReconcileJobs(jobsPayload, expected) {
  const jobs = Array.isArray(jobsPayload?.jobs) ? jobsPayload.jobs : null;
  if (!jobs || jobs.length === 0) return null;
  const verified = [];
  for (const reqJob of expected.requiredJobs ?? []) {
    const match = jobs.find(
      (job) =>
        job?.run_id === expected.runId &&
        job?.run_attempt === expected.attempt &&
        String(job?.head_sha ?? '').toLowerCase() === expected.headSha.toLowerCase() &&
        job?.name === reqJob.name &&
        job?.status === 'completed' &&
        job?.conclusion === 'success' &&
        Array.isArray(job?.steps),
    );
    if (!match) return null;
    const passedSteps = new Set(
      match.steps
        .filter((step) => step?.status === 'completed' && step?.conclusion === 'success')
        .map((step) => step.name),
    );
    if (!reqJob.requiredSteps.every((name) => passedSteps.has(name))) return null;
    verified.push({
      job_id: match.id,
      name: match.name,
      conclusion: match.conclusion,
      required_steps: [...reqJob.requiredSteps],
    });
  }
  return verified;
}

function validateReconcileArtifact(artifactsPayload, expected) {
  const artifacts = Array.isArray(artifactsPayload?.artifacts) ? artifactsPayload.artifacts : null;
  if (!artifacts) return null;
  const artifact = artifacts.find(
    (item) =>
      item?.name === expected.artifactName &&
      item?.expired === false &&
      isPositiveInt(item?.size_in_bytes) &&
      item?.workflow_run?.id === expected.runId &&
      item?.workflow_run?.head_branch === expected.headBranch &&
      String(item?.workflow_run?.head_sha ?? '').toLowerCase() === expected.headSha.toLowerCase(),
  );
  if (!artifact) return null;
  return {
    artifact_id: artifact.id,
    name: artifact.name,
    size_in_bytes: artifact.size_in_bytes,
    ...(typeof artifact.digest === 'string' && artifact.digest ? { digest: artifact.digest } : {}),
  };
}

function validateDeliveryRun(run, spec, repository) {
  if (!run || typeof run !== 'object') return null;
  const allowedConclusions = Array.isArray(spec.allowedConclusions) && spec.allowedConclusions.length > 0
    ? spec.allowedConclusions
    : ['success'];
  if (
    run.id !== spec.runId ||
    run.run_attempt !== spec.attempt ||
    run.path !== '.github/workflows/' + spec.workflow ||
    run.event !== spec.event ||
    run.head_branch !== 'main' ||
    !FULL_SHA.test(String(run.head_sha ?? '').toLowerCase()) ||
    run.status !== 'completed' ||
    !allowedConclusions.includes(run.conclusion) ||
    run.repository?.full_name !== repository ||
    run.head_repository?.full_name !== repository
  ) {
    return null;
  }
  return {
    schedule_id: spec.scheduleId,
    workflow: spec.workflow,
    event: run.event,
    run_id: run.id,
    run_attempt: run.run_attempt,
    head_sha: String(run.head_sha).toLowerCase(),
    head_branch: run.head_branch,
    status: run.status,
    conclusion: run.conclusion,
    created_at: run.created_at ?? null,
    updated_at: run.updated_at ?? null,
    ...(spec.upstreamIssue ? { pre_existing_upstream_issue: spec.upstreamIssue } : {}),
  };
}

export async function readSchedulerDeliveryEvidence({
  binding: { observation },
  get,
  repository: targetRepository,
}) {
  const { repository, schedulerBranch, reconcile, deliveries, expectedScheduleCount } =
    observation ?? {};
  if (!repository || repository !== targetRepository) return null;
  if (typeof get !== 'function') return null;
  if (!schedulerBranch || typeof schedulerBranch !== 'string') return null;
  if (!reconcile || typeof reconcile !== 'object') return null;
  if (
    !isPositiveInt(reconcile.runId) ||
    !isPositiveInt(reconcile.attempt) ||
    !FULL_SHA.test(String(reconcile.headSha ?? '').toLowerCase()) ||
    !reconcile.workflowPath ||
    !reconcile.event ||
    !reconcile.headBranch ||
    !reconcile.artifactName ||
    !reconcile.region
  ) {
    return null;
  }
  if (!Array.isArray(deliveries) || deliveries.length === 0) return null;
  const requiredCount = isPositiveInt(expectedScheduleCount) ? expectedScheduleCount : deliveries.length;
  if (deliveries.length !== requiredCount) return null;

  const seenSchedules = new Set();
  for (const spec of deliveries) {
    if (
      !spec ||
      typeof spec.scheduleId !== 'string' ||
      !spec.scheduleId ||
      seenSchedules.has(spec.scheduleId) ||
      typeof spec.workflow !== 'string' ||
      !spec.workflow ||
      !['workflow_dispatch', 'repository_dispatch'].includes(spec.event) ||
      !isPositiveInt(spec.runId) ||
      !isPositiveInt(spec.attempt)
    ) {
      return null;
    }
    seenSchedules.add(spec.scheduleId);
  }

  const branchInfo = await get('/repos/' + repository + '/branches/' + encodeURIComponent(schedulerBranch));
  if (
    branchInfo?.name !== schedulerBranch ||
    branchInfo?.protected !== true ||
    !FULL_SHA.test(String(branchInfo?.commit?.sha ?? '').toLowerCase())
  ) {
    return null;
  }

  const actions = '/repos/' + repository + '/actions';
  const reconcileRun = await get(
    actions + '/runs/' + reconcile.runId + '/attempts/' + reconcile.attempt,
  );
  if (!validateReconcileRun(reconcileRun, reconcile, repository)) return null;

  const reconcileJobsPayload = await get(
    actions + '/runs/' + reconcile.runId + '/attempts/' + reconcile.attempt + '/jobs?per_page=100',
  );
  const verifiedJobs = validateReconcileJobs(reconcileJobsPayload, reconcile);
  if (!verifiedJobs) return null;

  const artifactsPayload = await get(
    actions + '/runs/' + reconcile.runId + '/artifacts?per_page=100',
  );
  const verifiedArtifact = validateReconcileArtifact(artifactsPayload, reconcile);
  if (!verifiedArtifact) return null;

  const verifiedDeliveries = [];
  for (const spec of deliveries) {
    const run = await get(actions + '/runs/' + spec.runId + '/attempts/' + spec.attempt);
    const verified = validateDeliveryRun(run, spec, repository);
    if (!verified) return null;
    verifiedDeliveries.push(verified);
  }

  return {
    kind: 'verified_scheduler_delivery_v1',
    repository,
    scheduler_branch: {
      name: branchInfo.name,
      protected: true,
      head_sha: String(branchInfo.commit.sha).toLowerCase(),
    },
    reconcile: {
      run_id: reconcileRun.id,
      run_attempt: reconcileRun.run_attempt,
      workflow_path: reconcileRun.path,
      event: reconcileRun.event,
      head_branch: reconcileRun.head_branch,
      head_sha: String(reconcileRun.head_sha).toLowerCase(),
      conclusion: reconcileRun.conclusion,
      region: reconcile.region,
      expected_enabled_count: requiredCount,
      jobs: verifiedJobs,
      receipt_artifact: verifiedArtifact,
    },
    verified_delivery_count: verifiedDeliveries.length,
    deliveries: verifiedDeliveries,
  };
}

export async function runSchedulerDeliverySelfTest() {
  const repo = 'BestNathan/nession';
  const schedSha = 'f'.repeat(40);
  const mainSha = 'a'.repeat(40);
  const baseObservation = {
    repository: repo,
    schedulerBranch: 'scheduler',
    expectedScheduleCount: 2,
    reconcile: {
      runId: 9001,
      attempt: 1,
      workflowPath: '.github/workflows/automation-scheduler-reconcile.yml',
      event: 'push',
      headBranch: 'scheduler',
      headSha: schedSha,
      artifactName: 'scheduler-reconcile-receipt-9001-1',
      region: 'ap-southeast-2',
      requiredJobs: [
        { name: 'validate', requiredSteps: ['Run deterministic scheduler unit tests'] },
        { name: 'reconcile', requiredSteps: ['Configure AWS credentials (OIDC preferred)', 'Reconcile full scheduler state and write redacted receipt'] },
      ],
    },
    deliveries: [
      { scheduleId: 'metrics-repository', workflow: 'metrics-repository.yml', event: 'repository_dispatch', runId: 9101, attempt: 1, allowedConclusions: ['success'] },
      { scheduleId: 'deploy-pages', workflow: 'deploy-pages.yml', event: 'workflow_dispatch', runId: 9102, attempt: 1, allowedConclusions: ['success'] },
    ],
  };

  function makeFixtures(overrides = {}) {
    const map = new Map([
      ['/repos/' + repo + '/branches/scheduler', { name: 'scheduler', protected: true, commit: { sha: schedSha } }],
      ['/repos/' + repo + '/actions/runs/9001/attempts/1', {
        id: 9001, run_attempt: 1, path: '.github/workflows/automation-scheduler-reconcile.yml',
        event: 'push', head_branch: 'scheduler', head_sha: schedSha,
        status: 'completed', conclusion: 'success',
        repository: { full_name: repo }, head_repository: { full_name: repo },
      }],
      ['/repos/' + repo + '/actions/runs/9001/attempts/1/jobs?per_page=100', {
        jobs: [
          {
            id: 1, run_id: 9001, run_attempt: 1, head_sha: schedSha, name: 'validate',
            status: 'completed', conclusion: 'success',
            steps: [{ name: 'Run deterministic scheduler unit tests', status: 'completed', conclusion: 'success' }],
          },
          {
            id: 2, run_id: 9001, run_attempt: 1, head_sha: schedSha, name: 'reconcile',
            status: 'completed', conclusion: 'success',
            steps: [
              { name: 'Configure AWS credentials (OIDC preferred)', status: 'completed', conclusion: 'success' },
              { name: 'Reconcile full scheduler state and write redacted receipt', status: 'completed', conclusion: 'success' },
            ],
          },
        ],
      }],
      ['/repos/' + repo + '/actions/runs/9001/artifacts?per_page=100', {
        artifacts: [{
          id: 55, name: 'scheduler-reconcile-receipt-9001-1', expired: false, size_in_bytes: 2048,
          digest: 'sha256:abc123',
          workflow_run: { id: 9001, head_branch: 'scheduler', head_sha: schedSha },
        }],
      }],
      ['/repos/' + repo + '/actions/runs/9101/attempts/1', {
        id: 9101, run_attempt: 1, path: '.github/workflows/metrics-repository.yml',
        event: 'repository_dispatch', head_branch: 'main', head_sha: mainSha,
        status: 'completed', conclusion: 'success',
        repository: { full_name: repo }, head_repository: { full_name: repo },
      }],
      ['/repos/' + repo + '/actions/runs/9102/attempts/1', {
        id: 9102, run_attempt: 1, path: '.github/workflows/deploy-pages.yml',
        event: 'workflow_dispatch', head_branch: 'main', head_sha: mainSha,
        status: 'completed', conclusion: 'success',
        repository: { full_name: repo }, head_repository: { full_name: repo },
      }],
    ]);
    for (const [k, v] of Object.entries(overrides)) map.set(k, v);
    return async (endpoint) => map.get(endpoint) ?? null;
  }

  // Positive case: full provenance passes
  const ok = await readSchedulerDeliveryEvidence({
    binding: { observation: baseObservation },
    get: makeFixtures(),
    repository: repo,
  });
  assert.equal(ok?.kind, 'verified_scheduler_delivery_v1');
  assert.equal(ok?.verified_delivery_count, 2);
  assert.equal(ok?.scheduler_branch?.protected, true);
  assert.equal(ok?.reconcile?.receipt_artifact?.name, 'scheduler-reconcile-receipt-9001-1');

  // Fail-closed negatives:
  // 1. Unprotected scheduler branch
  assert.equal(await readSchedulerDeliveryEvidence({
    binding: { observation: baseObservation },
    get: makeFixtures({ ['/repos/' + repo + '/branches/scheduler']: { name: 'scheduler', protected: false, commit: { sha: schedSha } } }),
    repository: repo,
  }), null);
  // 2. Reconcile run on wrong branch or failed conclusion
  assert.equal(await readSchedulerDeliveryEvidence({
    binding: { observation: baseObservation },
    get: makeFixtures({
      ['/repos/' + repo + '/actions/runs/9001/attempts/1']: {
        id: 9001, run_attempt: 1, path: '.github/workflows/automation-scheduler-reconcile.yml',
        event: 'push', head_branch: 'main', head_sha: schedSha,
        status: 'completed', conclusion: 'success',
        repository: { full_name: repo }, head_repository: { full_name: repo },
      },
    }),
    repository: repo,
  }), null);
  // 3. Expired receipt artifact
  assert.equal(await readSchedulerDeliveryEvidence({
    binding: { observation: baseObservation },
    get: makeFixtures({
      ['/repos/' + repo + '/actions/runs/9001/artifacts?per_page=100']: {
        artifacts: [{
          id: 55, name: 'scheduler-reconcile-receipt-9001-1', expired: true, size_in_bytes: 2048,
          workflow_run: { id: 9001, head_branch: 'scheduler', head_sha: schedSha },
        }],
      },
    }),
    repository: repo,
  }), null);
  // 4. Delivery run triggered by native schedule instead of repository_dispatch
  assert.equal(await readSchedulerDeliveryEvidence({
    binding: { observation: baseObservation },
    get: makeFixtures({
      ['/repos/' + repo + '/actions/runs/9101/attempts/1']: {
        id: 9101, run_attempt: 1, path: '.github/workflows/metrics-repository.yml',
        event: 'schedule', head_branch: 'main', head_sha: mainSha,
        status: 'completed', conclusion: 'success',
        repository: { full_name: repo }, head_repository: { full_name: repo },
      },
    }),
    repository: repo,
  }), null);
  // 5. Delivery run from fork or non-main branch
  assert.equal(await readSchedulerDeliveryEvidence({
    binding: { observation: baseObservation },
    get: makeFixtures({
      ['/repos/' + repo + '/actions/runs/9102/attempts/1']: {
        id: 9102, run_attempt: 1, path: '.github/workflows/deploy-pages.yml',
        event: 'workflow_dispatch', head_branch: 'feature', head_sha: mainSha,
        status: 'completed', conclusion: 'success',
        repository: { full_name: repo }, head_repository: { full_name: repo },
      },
    }),
    repository: repo,
  }), null);
  // 6. Duplicate schedule ID rejected
  assert.equal(await readSchedulerDeliveryEvidence({
    binding: {
      observation: {
        ...baseObservation,
        deliveries: [baseObservation.deliveries[0], baseObservation.deliveries[0]],
      },
    },
    get: makeFixtures(),
    repository: repo,
  }), null);
}
