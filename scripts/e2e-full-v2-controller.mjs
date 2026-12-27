#!/usr/bin/env node
// Owner: #4580. Canonical Full Regression V2 controller CLI and fixture suite.
// Pure orchestration/planning entrypoint; does not hold Store writer secrets,
// invoke LLM models, deploy production, or mutate GitHub Issues directly.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  DEFAULT_RUNTIME_PROFILE,
  DEFAULT_SUITE_CONTRACT_ID,
  REPOSITORY,
  authorizePurpose,
  authorizeReleaseQualification,
  canShareActiveExecution,
  computeExecutionId,
  computeRequestId,
  makeExecution,
  makeRequest,
  validateExecution,
  validateRequest,
} from './lib/full-regression-v2/schema.mjs';
import {
  admitRequest,
  createControllerState,
  recordTerminalCadence,
  resolveCadenceConfig,
  selectNextExecution,
  verifyNonBlockingOrdinaryGates,
} from './lib/full-regression-v2/schedule.mjs';
import {
  DEFAULT_LIMITS,
  acknowledgeDispatch,
  advanceRetryWait,
  buildStorePaths,
  reconcileExecution,
  recordTerminalOutcome,
  reserveDispatchOutbox,
} from './lib/full-regression-v2/reconcile.mjs';
import { ensureAndEvaluateRelease } from './lib/full-regression-v2/release.mjs';
import {
  authenticateFailureObservation,
  classifyNonPassOutcome,
  evaluateFixVerification,
  evaluateFlakyEscalation,
  planFixVerification,
  reconcileFailureLedgerEntry,
} from './lib/full-regression-v2/failure-intake.mjs';
import {
  buildBoundedMetrics,
  buildOperationalProjection,
  deriveActualVerdict,
  validateMetricLabels,
} from './lib/full-regression-v2/projection.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, '..');

function runSc01Fixtures() {
  const shaA = 'a'.repeat(40);
  const shaB = 'b'.repeat(40);
  const digest = 'sha256:' + 'c'.repeat(64);
  const now = '2026-12-28T00:00:00Z';

  // Stable request/execution identity across replay.
  const r1 = makeRequest({
    purpose: 'production_release',
    sourceEventIdentity: { release_id: 'v1.8.0', target_sha: shaA },
    requestedAt: now,
    targetRef: 'main',
    targetSha: shaA,
  });
  const r1Replay = makeRequest({
    purpose: 'production_release',
    sourceEventIdentity: { target_sha: shaA, release_id: 'v1.8.0' },
    requestedAt: now,
    targetRef: 'main',
    targetSha: shaA,
  });
  assert.equal(r1.request_id, r1Replay.request_id);
  assert.equal(
    computeRequestId({ purpose: 'manual', sourceEventIdentity: { release_id: 'v1.8.0', target_sha: shaA } }) !== r1.request_id,
    true,
  );
  assert.throws(() => makeRequest({
    purpose: 'main_periodic',
    sourceEventIdentity: { tick: 1 },
    requestedAt: now,
    targetRef: 'main',
    targetSha: 'main',
  }), /40-character/);

  const execId = computeExecutionId({ targetSha: shaA });
  assert.equal(execId, computeExecutionId({
    repository: REPOSITORY,
    targetSha: shaA,
    suiteContractId: DEFAULT_SUITE_CONTRACT_ID,
    runtimeProfile: DEFAULT_RUNTIME_PROFILE,
    forceGeneration: 0,
  }));
  assert.notEqual(execId, computeExecutionId({ targetSha: shaB }));
  assert.notEqual(execId, computeExecutionId({ targetSha: shaA, suiteContractId: 'other-contract' }));
  assert.notEqual(execId, computeExecutionId({ targetSha: shaA, runtimeProfile: 'macos-15-w1' }));
  assert.notEqual(execId, computeExecutionId({ targetSha: shaA, forceGeneration: 1 }));

  // Tampered request_id / execution_id rejected.
  assert.throws(() => validateRequest({ ...r1, request_id: '0'.repeat(64) }), /request_id/);
  const baseExec = makeExecution({
    targetSha: shaA,
    declaredTargetRef: 'main',
    requestIds: [r1.request_id],
    sourceEvent: 'workflow_dispatch',
    releaseEligible: true,
    enqueuedAt: now,
  });
  assert.throws(() => validateExecution({ ...baseExec, execution_id: '0'.repeat(64) }), /digest mismatch/);

  // Purpose authorization positive and negative cases.
  const okAuth = authorizePurpose({
    request: r1,
    sourceContext: {
      repository: REPOSITORY,
      target_sha: shaA,
      reachable_from_ref: true,
      workflow_head_branch: 'main',
      target_declared_ref: 'main',
      event: 'workflow_dispatch',
      release_eligible_dispatch: true,
    },
  });
  assert.equal(okAuth.authorized, true);
  assert.equal(authorizePurpose({
    request: r1,
    sourceContext: {
      repository: REPOSITORY,
      target_sha: shaA,
      reachable_from_ref: true,
      workflow_head_branch: 'main',
      target_declared_ref: 'main',
      event: 'schedule',
    },
  }).reason, 'SCHEDULE_ONLY_NOT_RELEASE_ELIGIBLE');
  assert.equal(authorizePurpose({
    request: r1,
    sourceContext: {
      repository: REPOSITORY,
      target_sha: shaA,
      reachable_from_ref: true,
      workflow_head_branch: 'main',
      target_declared_ref: 'staging',
      event: 'workflow_dispatch',
      release_eligible_dispatch: true,
    },
  }).reason, 'RELEASE_DISPATCH_TARGET_NOT_MAIN');

  // Force generation requires authorization + reason.
  const forcedReq = makeRequest({
    purpose: 'manual',
    sourceEventIdentity: { comment_id: 99 },
    requestedAt: now,
    targetRef: 'main',
    targetSha: shaA,
    forceGeneration: 1,
    forceReason: 'reverify suspected flake',
  });
  assert.equal(authorizePurpose({
    request: forcedReq,
    sourceContext: {
      repository: REPOSITORY,
      target_sha: shaA,
      reachable_from_ref: true,
      manual_auth_source: 'owner_dispatch',
      force_authorized: false,
    },
  }).reason, 'UNAUTHORIZED_FORCE_GENERATION');

  // Release qualification positive and negative (stale epoch, forged digest, schedule-only, wrong SHA).
  const completedExec = {
    ...baseExec,
    state: 'completed',
    version: 3,
    epoch: 2,
    run_id: 7001,
    run_attempt: 1,
    checked_out_sha: shaA,
    outcome: 'pass',
    artifact_digest: digest,
    ended_at: now,
  };
  const validReceipt = {
    repository: REPOSITORY,
    run_id: 7001,
    run_attempt: 1,
    target_sha: shaA,
    digest,
    expired: false,
    all_catalog_ids_executed: true,
    skipped: 0,
    flaky: 0,
    unexpected: 0,
  };
  const qualOk = authorizeReleaseQualification({
    request: r1,
    execution: completedExec,
    artifactReceipt: validReceipt,
    expectedEpoch: 2,
    now,
  });
  assert.equal(qualOk.authorized, true);
  assert.equal(qualOk.qualification.decision, 'PASS');
  assert.equal(authorizeReleaseQualification({
    request: r1,
    execution: { ...completedExec, source_event: 'schedule', release_eligible: false },
    artifactReceipt: validReceipt,
    now,
  }).reason, 'SCHEDULE_ONLY_REJECTED');
  assert.equal(authorizeReleaseQualification({
    request: r1,
    execution: completedExec,
    artifactReceipt: validReceipt,
    expectedEpoch: 3,
    now,
  }).reason, 'STALE_EPOCH');
  assert.equal(authorizeReleaseQualification({
    request: r1,
    execution: completedExec,
    artifactReceipt: { ...validReceipt, digest: 'sha256:' + 'f'.repeat(64) },
    now,
  }).reason, 'FORGED_OR_MISMATCHED_ARTIFACT_DIGEST');
  assert.equal(authorizeReleaseQualification({
    request: r1,
    execution: { ...completedExec, checked_out_sha: shaB },
    artifactReceipt: validReceipt,
    now,
  }).reason, 'CHECKOUT_SHA_MISMATCH');
  assert.equal(authorizeReleaseQualification({
    request: r1,
    execution: completedExec,
    artifactReceipt: { ...validReceipt, flaky: 1 },
    now,
  }).reason, 'INCOMPLETE_OR_NON_PASS_CATALOG_REPORT');
  assert.equal(canShareActiveExecution({
    request: r1,
    execution: { ...baseExec, source_event: 'schedule', release_eligible: false },
  }).shareable, false);
}

function runSc02Fixtures() {
  const sha1 = '1'.repeat(40);
  const sha2 = '2'.repeat(40);
  const sha3 = '3'.repeat(40);
  const cfg = resolveCadenceConfig({ E2E_STAGING_LANE_INTERVALS_JSON: '{"staging-canary":4}' });
  assert.equal(cfg.main, 12);
  assert.equal(cfg.staging, 2);
  assert.equal(cfg.lanes['staging-canary'], 4);

  const state = createControllerState();
  const t0 = '2026-12-28T00:00:00Z';

  // Main periodic admission and interval enforcement.
  const m1 = makeRequest({
    purpose: 'main_periodic',
    sourceEventIdentity: { tick: t0 },
    requestedAt: t0,
    targetRef: 'main',
    targetSha: sha1,
  });
  const adm1 = admitRequest(state, m1, { now: t0, cadenceConfig: cfg });
  assert.equal(adm1.action, 'ENQUEUED');
  // Duplicate delivery becomes no-op.
  assert.equal(admitRequest(state, m1, { now: t0, cadenceConfig: cfg }).action, 'DUPLICATE_REQUEST_NOOP');
  // Compatible waiter attaches to active execution.
  const manualSameSha = makeRequest({
    purpose: 'manual',
    sourceEventIdentity: { comment_id: 10 },
    requestedAt: '2026-12-28T00:05:00Z',
    targetRef: 'main',
    targetSha: sha1,
  });
  const attached = admitRequest(state, manualSameSha, { now: '2026-12-28T00:05:00Z', cadenceConfig: cfg });
  assert.equal(attached.action, 'ATTACHED_WAITER');
  assert.equal(attached.execution.execution_id, adm1.execution.execution_id);
  // Release cannot attach to schedule-only execution; gets its own release-eligible execution.
  const relSameSha = makeRequest({
    purpose: 'production_release',
    sourceEventIdentity: { release_id: 'v1.8.0' },
    requestedAt: '2026-12-28T00:06:00Z',
    targetRef: 'main',
    targetSha: sha1,
  });
  const relAdm = admitRequest(state, relSameSha, { now: '2026-12-28T00:06:00Z', cadenceConfig: cfg });
  assert.equal(relAdm.action, 'ENQUEUED');
  assert.notEqual(relAdm.execution.execution_id, adm1.execution.execution_id);
  assert.equal(relAdm.execution.release_eligible, true);

  // Terminal no-op (not_executed) must NOT reset cadence or count as Pass.
  recordTerminalCadence(state, { ...adm1.execution, outcome: 'not_executed' }, { endedAt: '2026-12-28T00:10:00Z' });
  assert.equal(state.cadence.main.last_actual_scheduled_terminal_at, null);
  // Actual terminal failure resets executed cadence, NOT last_verified_pass_at.
  recordTerminalCadence(state, { ...adm1.execution, outcome: 'fail' }, { endedAt: '2026-12-28T01:00:00Z' });
  assert.equal(state.cadence.main.last_actual_scheduled_terminal_at, '2026-12-28T01:00:00.000Z');
  assert.equal(state.cadence.main.last_verified_pass_at, null);
  const mTooSoon = makeRequest({
    purpose: 'main_periodic',
    sourceEventIdentity: { tick: '2026-12-28T06:00:00Z' },
    requestedAt: '2026-12-28T06:00:00Z',
    targetRef: 'main',
    targetSha: sha2,
  });
  assert.equal(admitRequest(state, mTooSoon, { now: '2026-12-28T06:00:00Z', cadenceConfig: cfg }).eligibility.decision, 'NOT_DUE');

  // Staging attestation mismatch / ahead check.
  const stgReq = makeRequest({
    purpose: 'staging_periodic',
    sourceEventIdentity: { tick: t0, lane: 'staging' },
    requestedAt: t0,
    targetRef: 'staging',
    targetSha: sha2,
    lane: 'staging',
  });
  const staleRes = admitRequest(state, stgReq, {
    now: t0,
    mainSha: sha1,
    cadenceConfig: cfg,
    laneFacts: {
      staging: { ready: true, attested: true, desired_sha: sha3, deployed_sha: sha2, ahead: 1, behind: 0, registered_ref: 'staging' },
    },
  });
  assert.equal(staleRes.eligibility.decision, 'STALE_ATTESTATION');

  // Priority ordering + non-preemptive single active executor + burst starvation bound.
  const qState = createControllerState();
  const pReq = makeRequest({ purpose: 'main_periodic', sourceEventIdentity: { p: 1 }, requestedAt: '2026-12-28T00:00:00Z', targetRef: 'main', targetSha: sha1 });
  const rReq = makeRequest({ purpose: 'production_release', sourceEventIdentity: { r: 1 }, requestedAt: '2026-12-28T00:01:00Z', targetRef: 'main', targetSha: sha2 });
  const fReq = makeRequest({ purpose: 'repair_verify', sourceEventIdentity: { f: 1 }, requestedAt: '2026-12-28T00:02:00Z', targetRef: 'main', targetSha: sha3 });
  admitRequest(qState, pReq, { now: '2026-12-28T00:00:00Z', cadenceConfig: cfg });
  admitRequest(qState, rReq, { now: '2026-12-28T00:01:00Z', cadenceConfig: cfg });
  admitRequest(qState, fReq, { now: '2026-12-28T00:02:00Z', cadenceConfig: cfg });

  const pick1 = selectNextExecution(qState, { now: '2026-12-28T00:05:00Z', maxReleaseBurst: 2 });
  assert.equal(pick1.selected.target_sha, sha2);
  pick1.selected.state = 'running';
  assert.equal(selectNextExecution(qState, { now: '2026-12-28T00:06:00Z' }).action, 'EXECUTOR_BUSY');
  pick1.selected.state = 'completed';
  pick1.selected.outcome = 'pass';

  // Burst cap promotes waiting periodic request so it is never starved.
  qState.consecutive_release_dispatches = 2;
  const pickFair = selectNextExecution(qState, { now: '2026-12-28T00:10:00Z', maxReleaseBurst: 2 });
  assert.equal(pickFair.reason, 'RELEASE_BURST_CAP_PERIODIC_FAIRNESS');
  assert.equal(pickFair.selected.target_sha, sha1);

  // Verify ordinary PR/Quality/Issue gates remain non-blocking (#3465).
  const nb = verifyNonBlockingOrdinaryGates(REPO_ROOT);
  assert.equal(nb.non_blocking, true, 'ordinary gates must not include e2e-playwright: ' + nb.violations.join(','));
}

function runSc03Fixtures() {
  const sha = '4'.repeat(40);
  const digest = 'sha256:' + '5'.repeat(64);
  const t0 = '2026-12-28T00:00:00Z';
  const exec0 = makeExecution({ targetSha: sha, requestIds: ['1'.repeat(64)], enqueuedAt: t0 });

  // Store CAS path helpers.
  const reqPaths = buildStorePaths({ kind: 'request', id: '2'.repeat(64), version: 3 });
  assert.equal(reqPaths.state, `full-regression/v2/requests/${'2'.repeat(64)}/states/00000003.json`);
  assert.equal(buildStorePaths({ kind: 'observation', id: exec0.execution_id, sha, attempt: 1 }).record,
    `runs/${sha}/full-regression-v2/${exec0.execution_id}-1.json`);

  // Reserve outbox + CAS conflict rejection.
  assert.equal(reserveDispatchOutbox(exec0, { now: t0, expectedVersion: 99 }).reason, 'CAS_CONFLICT');
  const reserved = reserveDispatchOutbox(exec0, { now: t0, expectedVersion: 1 });
  assert.equal(reserved.ok, true);
  assert.equal(reserved.execution.state, 'dispatching');

  // Truncated inventory blocks instead of blind retry.
  const truncated = reconcileExecution(reserved.execution, {
    now: '2026-12-28T00:06:00Z',
    inventory: { complete: false, truncated: true, runs: [] },
  });
  assert.equal(truncated.execution.state, 'blocked');
  assert.equal(truncated.reason, 'INVENTORY_TRUNCATED');

  // Ambiguous multiple matching runs blocks instead of double-dispatch.
  const ambiguous = reconcileExecution(reserved.execution, {
    now: '2026-12-28T00:06:00Z',
    inventory: {
      complete: true,
      truncated: false,
      runs: [
        { execution_id: exec0.execution_id, attempt: 1, fencing_token: reserved.fencing_token, run_id: 101, run_attempt: 1, status: 'in_progress' },
        { execution_id: exec0.execution_id, attempt: 1, fencing_token: reserved.fencing_token, run_id: 102, run_attempt: 1, status: 'in_progress' },
      ],
    },
  });
  assert.equal(ambiguous.execution.state, 'blocked');
  assert.equal(ambiguous.reason, 'AMBIGUOUS_DISPATCH_MATCH');

  // Crash-after-dispatch / lost ack adopts exact correlated run.
  const adopted = reconcileExecution(reserved.execution, {
    now: '2026-12-28T00:06:00Z',
    inventory: {
      complete: true,
      truncated: false,
      runs: [
        { execution_id: exec0.execution_id, attempt: 1, fencing_token: reserved.fencing_token, run_id: 101, run_attempt: 1, status: 'in_progress' },
      ],
    },
  });
  assert.equal(adopted.action, 'ADOPTED_CORRELATED_RUN');
  assert.equal(adopted.execution.run_id, 101);
  // Stale owner fencing rejected.
  assert.equal(acknowledgeDispatch(reserved.execution, {
    expectedVersion: reserved.execution.version,
    fencingToken: 'stale-token',
    runId: 999,
    runAttempt: 1,
    now: t0,
  }).reason, 'STALE_EPOCH_FENCED');

  // Crash-before-dispatch schedules bounded infra retry with 5m backoff and exhausts after maxInfraRetries.
  const retry1 = reconcileExecution(reserved.execution, {
    now: '2026-12-28T00:06:00Z',
    inventory: { complete: true, truncated: false, runs: [] },
  });
  assert.equal(retry1.action, 'SCHEDULED_INFRA_RETRY');
  assert.equal(retry1.execution.state, 'retry_wait');
  assert.equal(advanceRetryWait(retry1.execution, { now: '2026-12-28T00:07:00Z', expectedVersion: retry1.execution.version }).action, 'RETRY_BACKOFF_PENDING');
  const requeued = advanceRetryWait(retry1.execution, { now: '2026-12-28T00:12:00Z', expectedVersion: retry1.execution.version });
  assert.equal(requeued.action, 'REQUEUED_NEW_ATTEMPT');
  assert.equal(requeued.execution.attempt, 2);
  const exhausted = reconcileExecution(
    { ...reserved.execution, retry_count: DEFAULT_LIMITS.maxInfraRetries },
    { now: '2026-12-28T00:06:00Z', inventory: { complete: true, truncated: false, runs: [] } },
  );
  assert.equal(exhausted.execution.state, 'blocked');

  // Duplicate ack and immutable terminal protection; cannot forge Pass.
  const acked = acknowledgeDispatch(reserved.execution, {
    expectedVersion: reserved.execution.version,
    fencingToken: reserved.fencing_token,
    runId: 201,
    runAttempt: 1,
    now: t0,
  });
  assert.equal(acked.execution.state, 'dispatched');
  assert.equal(acknowledgeDispatch(acked.execution, {
    expectedVersion: acked.execution.version,
    fencingToken: reserved.fencing_token,
    runId: 201,
    runAttempt: 1,
    now: t0,
  }).action, 'DUPLICATE_ACK_NOOP');
  assert.equal(recordTerminalOutcome(acked.execution, {
    expectedVersion: acked.execution.version,
    outcome: 'pass',
    checkedOutSha: '0'.repeat(40),
    artifactDigest: digest,
    endedAt: '2026-12-28T00:30:00Z',
  }).reason, 'CANNOT_FORGE_PASS_WITHOUT_ATTESTED_SHA_AND_DIGEST');
  const skipped = reconcileExecution(acked.execution, {
    now: '2026-12-28T00:30:00Z',
    inventory: { run: { run_id: 201, run_attempt: 1, status: 'completed', conclusion: 'success', full_job_conclusion: 'skipped' } },
  });
  assert.equal(skipped.execution.outcome, 'not_executed');
  const cancelled = reconcileExecution(acked.execution, {
    now: '2026-12-28T00:30:00Z',
    inventory: { run: { run_id: 201, run_attempt: 1, status: 'completed', conclusion: 'cancelled' } },
  });
  assert.equal(cancelled.execution.outcome, 'cancelled');
  const apiOutage = reconcileExecution(acked.execution, {
    now: '2026-12-28T00:30:00Z',
    inventory: { api_outage: true },
  });
  assert.equal(apiOutage.action, 'API_OUTAGE_DEFER');
  const term = recordTerminalOutcome(acked.execution, {
    expectedVersion: acked.execution.version,
    outcome: 'pass',
    checkedOutSha: sha,
    artifactDigest: digest,
    endedAt: '2026-12-28T00:30:00Z',
  });
  assert.equal(recordTerminalOutcome(term.execution, {
    expectedVersion: term.execution.version,
    outcome: 'pass',
    checkedOutSha: sha,
    artifactDigest: digest,
    endedAt: '2026-12-28T00:30:00Z',
  }).action, 'DUPLICATE_TERMINAL_NOOP');
  assert.equal(recordTerminalOutcome(term.execution, {
    expectedVersion: term.execution.version,
    outcome: 'fail',
    checkedOutSha: sha,
    artifactDigest: digest,
    endedAt: '2026-12-28T00:31:00Z',
  }).reason, 'IMMUTABLE_TERMINAL_CONFLICT');
}

function runSc05Fixtures() {
  const sha = '6'.repeat(40);
  const priorSha = '7'.repeat(40);
  const digest = 'sha256:' + '8'.repeat(64);
  const now = '2026-12-28T00:00:00Z';

  // Schedule-only run cannot qualify; ensure-and-wait requests a production_release run.
  const schedOnly = ensureAndEvaluateRelease({
    sha,
    runs: [{
      id: 1, run_attempt: 1, path: '.github/workflows/e2e-full-regression.yml',
      repository: { full_name: REPOSITORY }, head_repository: { full_name: REPOSITORY },
      head_branch: 'main', head_sha: sha, event: 'schedule',
      display_title: `Full Regression main@${sha}`, status: 'completed', conclusion: 'success',
    }],
    now,
  });
  assert.equal(schedOnly.action, 'ENSURE_REQUEST');
  assert.equal(schedOnly.reason, 'SCHEDULE_ONLY_CANNOT_QUALIFY_ENSURE_RELEASE_RUN');
  assert.equal(schedOnly.publish_authorized, false);

  // Staging-targeted dispatch sharing head_sha is ignored; triggers ensure request.
  const stagingOnly = ensureAndEvaluateRelease({
    sha,
    runs: [{
      id: 2, run_attempt: 1, path: '.github/workflows/e2e-full-regression.yml',
      repository: { full_name: REPOSITORY }, head_repository: { full_name: REPOSITORY },
      head_branch: 'main', head_sha: sha, event: 'workflow_dispatch',
      display_title: `Convergence Full staging@${priorSha}`, status: 'completed', conclusion: 'success',
    }],
    now,
  });
  assert.equal(stagingOnly.action, 'ENSURE_REQUEST');
  assert.equal(stagingOnly.publish_authorized, false);

  // Prior SHA run cannot satisfy current release SHA.
  assert.equal(ensureAndEvaluateRelease({
    sha,
    runs: [{
      id: 3, run_attempt: 1, path: '.github/workflows/e2e-full-regression.yml',
      repository: { full_name: REPOSITORY }, head_repository: { full_name: REPOSITORY },
      head_branch: 'main', head_sha: priorSha, event: 'workflow_dispatch',
      display_title: `Convergence Full main@${priorSha}`, status: 'completed', conclusion: 'success',
    }],
    now,
  }).action, 'ENSURE_REQUEST');

  // Active compatible release-eligible execution returns WAITING with queue-aware budget.
  const waitState = createControllerState();
  const relReq = makeRequest({
    purpose: 'production_release',
    sourceEventIdentity: { release_id: 'v1.8.0' },
    requestedAt: now,
    targetRef: 'main',
    targetSha: sha,
  });
  admitRequest(waitState, relReq, { now });
  const waiting = ensureAndEvaluateRelease({ sha, controllerState: waitState, now });
  assert.equal(waiting.action, 'WAITING');
  assert.equal(waiting.publish_authorized, false);
  assert.ok(waiting.estimated_wait_ms > 0);

  // Valid Main exact-SHA run with verified steps and non-expired artifact passes gate
  // while keeping publish_authorized=false (external publication stays behind independent gate).
  const okRun = {
    id: 4, run_attempt: 1, path: '.github/workflows/e2e-full-regression.yml',
    repository: { full_name: REPOSITORY }, head_repository: { full_name: REPOSITORY },
    head_branch: 'main', head_sha: sha, event: 'workflow_dispatch',
    display_title: `Convergence Full main@${sha}`, status: 'completed', conclusion: 'success',
  };
  const okJobs = [{
    name: 'full', run_id: 4, run_attempt: 1, head_sha: sha, status: 'completed', conclusion: 'success',
    steps: [
      'Resolve immutable branch/SHA target',
      'Run full canonical Playwright suite at pinned SHA',
      'Verify complete per-ID assertions',
      'Preserve full regression report',
    ].map(name => ({ name, status: 'completed', conclusion: 'success' })),
  }];
  const okArtifacts = [{
    id: 40, name: 'full-regression-4-1', expired: false, size_in_bytes: 1024, digest, workflow_run: { id: 4 },
  }];
  const pass = ensureAndEvaluateRelease({ sha, runs: [okRun], jobs: okJobs, artifacts: okArtifacts, now });
  assert.equal(pass.action, 'SATISFIED');
  assert.equal(pass.independent_gate_passed, true);
  assert.equal(pass.publish_authorized, false);

  // Expired artifact fails closed.
  assert.equal(ensureAndEvaluateRelease({
    sha, runs: [okRun], jobs: okJobs,
    artifacts: [{ ...okArtifacts[0], expired: true }], now,
  }).decision, 'ERROR');
  // Failed Full fails closed.
  assert.equal(ensureAndEvaluateRelease({
    sha, runs: [{ ...okRun, conclusion: 'failure' }], jobs: okJobs, artifacts: okArtifacts, now,
  }).decision, 'FAIL');
}

function runSc06Fixtures() {
  const sha = '9'.repeat(40);
  const digest = 'sha256:' + 'a'.repeat(64);
  const now = '2026-12-28T00:00:00Z';

  // Accept main/staging/release + authorized manual; reject unauthorized manual.
  assert.equal(authenticateFailureObservation({
    source: { repository: REPOSITORY, purpose: 'staging_periodic', lane: 'staging', run_id: 1, run_attempt: 1, artifact_digest: digest, completed_at: now },
    execution: { target_sha: sha, outcome: 'fail' },
    reportSummary: { failed: 1, flaky: 0 },
  }).accepted, true);
  assert.equal(authenticateFailureObservation({
    source: { repository: REPOSITORY, purpose: 'manual', run_id: 2, run_attempt: 1, artifact_digest: digest, completed_at: now },
    execution: { target_sha: sha, outcome: 'fail' },
    reportSummary: { failed: 1, flaky: 0 },
  }).reason, 'MANUAL_SCOPE_NOT_AUTHORIZED');
  assert.equal(authenticateFailureObservation({
    source: { repository: REPOSITORY, purpose: 'manual', run_id: 3, run_attempt: 1, artifact_digest: digest, completed_at: now },
    execution: { target_sha: sha, outcome: 'flaky' },
    reportSummary: { failed: 0, flaky: 1 },
    manualAuthorization: { opt_in: true, trusted_context_validated: true },
  }).observation.classification, 'flaky_only');

  // Distinct classifications.
  assert.equal(classifyNonPassOutcome({ failed: 0, flaky: 2 }).classification, 'flaky_only');
  assert.equal(classifyNonPassOutcome({ infraError: true }).route, 'ci_owner');
  assert.equal(classifyNonPassOutcome({ cancelled: true }).classification, 'cancelled');
  assert.equal(classifyNonPassOutcome({ notExecuted: true }).classification, 'not_executed');
  assert.equal(classifyNonPassOutcome({ failed: 1 }).classification, 'assertion_failed');

  // Flaky escalation thresholds never override release all-Pass.
  const flaky1 = evaluateFlakyEscalation({ occurrences: [{ flaky: true, observed_at: now }], now });
  assert.equal(flaky1.visible, true);
  assert.equal(flaky1.escalate, false);
  const flaky2 = evaluateFlakyEscalation({
    occurrences: [
      { flaky: true, observed_at: '2026-12-27T00:00:00Z' },
      { flaky: false, observed_at: '2026-12-27T12:00:00Z' },
      { flaky: true, observed_at: now },
    ],
    now,
  });
  assert.equal(flaky2.escalate, true);
  assert.equal(flaky2.release_all_pass_override, false);

  // Cross-lane dedup + expired claim recovery + existing Bug correlation.
  const obs = {
    test_id: 'pages-overview',
    kind: 'assertion_failed',
    assertion_code: 'playwright_unexpected',
    stable_frame: 'pages-overview.spec.ts:12:5',
    affected_invariant: 'pages-overview',
    environment_specific: false,
  };
  const expiredClaim = reconcileFailureLedgerEntry({
    existingState: {
      fingerprint: 'e2e1:' + 'd'.repeat(64),
      version: 1,
      epoch: 1,
      status: 'claimed',
      lease_expires_at: '2026-12-27T00:00:00Z',
      dispatch_intent: { status: 'reconcile' },
    },
    incomingObservation: obs,
    now,
  });
  // Verify exact fingerprint match path for expired recovery.
  const firstClaim = reconcileFailureLedgerEntry({ existingState: null, incomingObservation: obs, now });
  assert.equal(firstClaim.action, 'CLAIM_NEW');
  assert.equal(firstClaim.ai_enabled_implicit, false);
  assert.equal(firstClaim.duplicate_agent_allowed, false);
  const realExpired = reconcileFailureLedgerEntry({
    existingState: {
      fingerprint: firstClaim.fingerprint,
      version: 1,
      epoch: 1,
      status: 'claimed',
      lease_expires_at: '2026-12-27T00:00:00Z',
      dispatch_intent: { status: 'reconcile' },
    },
    incomingObservation: obs,
    now,
  });
  assert.equal(realExpired.action, 'RECONCILE_EXPIRED_CLAIM');
  assert.equal(realExpired.recovery_state, 'ADMISSION_RECONCILE_REQUIRED');
  assert.equal(expiredClaim.action, 'TRIAGE_REQUIRED');

  const linkedBug = reconcileFailureLedgerEntry({
    existingState: null,
    incomingObservation: obs,
    linkedIssue: { verified: true, fingerprint: firstClaim.fingerprint, issue_number: 4581, state: 'open' },
    now,
  });
  assert.equal(linkedBug.action, 'LINK_EXISTING_BUG_NO_AGENT');
  assert.equal(linkedBug.bug_issue, 4581);

  // Fix-SHA verification loop: resolves fingerprint on fresh Pass, never authorizes Issue closure.
  const fixPlan = planFixVerification({
    fingerprintState: { fingerprint: firstClaim.fingerprint, covered_ids: ['pages-overview'] },
    fixMerge: { merge_sha: sha, bug_issue: 4581 },
    requestedAt: now,
  });
  assert.equal(fixPlan.issue_closure_authorized, false);
  const resolved = evaluateFixVerification({
    verificationPlan: fixPlan,
    ancestryVerified: true,
    fullReceipt: {
      target_sha: sha,
      results: [{ id: 'pages-overview', result: 'Pass', failed: 0, skipped: 0, flaky: 0 }],
      observed_fingerprints: ['e2e1:' + 'e'.repeat(64)],
    },
  });
  assert.equal(resolved.action, 'RESOLVE_FINGERPRINT');
  assert.equal(resolved.resolved, true);
  assert.equal(resolved.issue_closure_authorized, false);
  assert.equal(resolved.independent_failures_kept_open.length, 1);

  const recurred = evaluateFixVerification({
    verificationPlan: fixPlan,
    ancestryVerified: true,
    currentEpoch: 1,
    fullReceipt: {
      target_sha: sha,
      results: [{ id: 'pages-overview', result: 'Fail', failed: 1, skipped: 0, flaky: 0 }],
      observed_fingerprints: [firstClaim.fingerprint],
    },
  });
  assert.equal(recurred.action, 'CLAIM_RECURRENCE');
  assert.equal(recurred.new_epoch, 2);
}

function runSc09Fixtures() {
  const sha = 'a'.repeat(40);
  const now = '2026-12-28T12:00:00Z';
  const state = createControllerState();
  const m1 = makeRequest({ purpose: 'main_periodic', sourceEventIdentity: { t: 1 }, requestedAt: '2026-12-28T11:00:00Z', targetRef: 'main', targetSha: sha });
  admitRequest(state, m1, { now: '2026-12-28T11:00:00Z' });
  const exec = Object.values(state.executions)[0];
  exec.state = 'completed';
  exec.outcome = 'not_executed';
  exec.actions_conclusion = 'success'; // Skipped green Actions run must NOT display as PASS.
  assert.equal(deriveActualVerdict({ execution: exec, request: state.requests[m1.request_id] }), 'NOT_EXECUTED');

  const projection = buildOperationalProjection({ state, now });
  assert.equal(projection.summary.not_executed, 1);
  assert.equal(projection.summary.pass, 0);
  assert.equal(projection.items[0].actions_conclusion, 'success');
  assert.equal(projection.items[0].actual_verdict, 'NOT_EXECUTED');

  // Bounded metrics validation rejects high-cardinality labels.
  const metrics = buildBoundedMetrics({ state, now });
  assert.ok(metrics.series.length > 0);
  assert.throws(() => validateMetricLabels({ sha }), /forbidden/);
  assert.throws(() => validateMetricLabels({ run_id: '123' }), /forbidden/);
  assert.throws(() => validateMetricLabels({ purpose: sha }), /forbidden/);
  assert.throws(() => validateMetricLabels({ outcome: '12345' }), /forbidden/);
}

function selfTest() {
  runSc01Fixtures();
  runSc02Fixtures();
  runSc03Fixtures();
  runSc05Fixtures();
  runSc06Fixtures();
  runSc09Fixtures();
  console.log('e2e-full-v2-controller self-test: PASS (SC-01, SC-02, SC-03, SC-05, SC-06, SC-09)');
}

function main() {
  const command = process.argv[2];
  if (command === 'self-test') {
    selfTest();
    return;
  }
  if (command === 'shadow-plan') {
    const inputPath = process.argv[3];
    const now = new Date().toISOString();
    const state = inputPath ? JSON.parse(fs.readFileSync(inputPath, 'utf8')) : createControllerState();
    const projection = buildOperationalProjection({ state, now });
    const metrics = buildBoundedMetrics({ state, now });
    console.log(JSON.stringify({ mode: 'shadow', projection, metrics }, null, 2));
    return;
  }
  if (command === 'project') {
    const inputPath = process.argv[3];
    if (!inputPath) throw new Error('usage: project STATE_JSON');
    const state = JSON.parse(fs.readFileSync(inputPath, 'utf8'));
    console.log(JSON.stringify(buildOperationalProjection({ state, now: new Date().toISOString() }), null, 2));
    return;
  }
  if (command === 'classify-failure') {
    const inputPath = process.argv[3];
    if (!inputPath) throw new Error('usage: classify-failure SUMMARY_JSON');
    const summary = JSON.parse(fs.readFileSync(inputPath, 'utf8'));
    console.log(JSON.stringify(classifyNonPassOutcome(summary), null, 2));
    return;
  }
  if (command === 'ensure-release') {
    const sha = process.argv[3];
    const inputPath = process.argv[4];
    const payload = inputPath ? JSON.parse(fs.readFileSync(inputPath, 'utf8')) : {};
    console.log(JSON.stringify(ensureAndEvaluateRelease({ sha, ...payload }), null, 2));
    return;
  }
  throw new Error('usage: self-test | shadow-plan [STATE_JSON] | project STATE_JSON | classify-failure SUMMARY_JSON | ensure-release SHA [INPUT_JSON]');
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    main();
  } catch (error) {
    console.error('e2e-full-v2-controller: ' + (error instanceof Error ? error.message : String(error)));
    process.exitCode = 2;
  }
}
