// Owner: #4580 SC-03. Full Regression V2 state machine, durable write-ahead
// outbox, lease/fencing token enforcement, crash recovery and CAS path helpers.
// Pure reducer + deterministic recovery decisions; zero network or secret access.
import { createHash } from 'node:crypto';
import { SHA40, SHA256_DIGEST, SHA256_HEX, TERMINAL_OUTCOMES, validateExecution } from './schema.mjs';

export const DEFAULT_LIMITS = Object.freeze({
  maxActive: 1,
  executionTimeoutMs: 65 * 60_000,
  dispatchAckLeaseMs: 5 * 60_000,
  maxInfraRetries: 2,
  retryBackoffMs: Object.freeze([5 * 60_000, 15 * 60_000]),
});

const ALLOWED_TRANSITIONS = Object.freeze({
  queued: ['dispatching', 'completed', 'blocked'],
  dispatching: ['dispatched', 'running', 'retry_wait', 'blocked', 'completed'],
  dispatched: ['running', 'ingesting', 'completed', 'retry_wait', 'blocked'],
  running: ['ingesting', 'completed', 'retry_wait', 'blocked'],
  ingesting: ['completed', 'retry_wait', 'blocked'],
  retry_wait: ['queued', 'blocked'],
  blocked: [],
  completed: [],
});

export function buildStorePaths({ kind, id, version, sha, attempt }) {
  if (kind === 'request') {
    if (!SHA256_HEX.test(String(id ?? ''))) throw new Error('full-regression-v2: invalid request store id');
    return {
      head: `full-regression/v2/requests/${id}/head.json`,
      state: `full-regression/v2/requests/${id}/states/${String(version).padStart(8, '0')}.json`,
    };
  }
  if (kind === 'execution') {
    if (!SHA256_HEX.test(String(id ?? ''))) throw new Error('full-regression-v2: invalid execution store id');
    return {
      head: `full-regression/v2/executions/${id}/head.json`,
      state: `full-regression/v2/executions/${id}/states/${String(version).padStart(8, '0')}.json`,
    };
  }
  if (kind === 'controller') {
    return {
      head: 'full-regression/v2/controller/head.json',
      state: `full-regression/v2/controller/states/${String(version).padStart(8, '0')}.json`,
    };
  }
  if (kind === 'observation') {
    if (!SHA40.test(String(sha ?? '')) || !SHA256_HEX.test(String(id ?? '')) || !Number.isSafeInteger(attempt) || attempt < 1) {
      throw new Error('full-regression-v2: invalid observation path arguments');
    }
    return {
      record: `runs/${sha}/full-regression-v2/${id}-${attempt}.json`,
    };
  }
  throw new Error('full-regression-v2: unknown store path kind');
}

function makeFencingToken(executionId, epoch, attempt) {
  return createHash('sha256')
    .update(`${executionId}:${epoch}:${attempt}`)
    .digest('hex')
    .slice(0, 24);
}

function assertCasAndEpoch(execution, { expectedVersion, fencingToken = null, requireFence = false }) {
  if (expectedVersion != null && execution.version !== expectedVersion) {
    return { ok: false, reason: 'CAS_CONFLICT', expected: execution.version, got: expectedVersion };
  }
  if (requireFence && execution.fencing_token !== fencingToken) {
    return { ok: false, reason: 'STALE_EPOCH_FENCED', expected: execution.fencing_token, got: fencingToken };
  }
  return { ok: true };
}

function transition(execution, nextState, patch = {}) {
  const allowed = ALLOWED_TRANSITIONS[execution.state] ?? [];
  if (!allowed.includes(nextState)) {
    throw new Error(`full-regression-v2: forbidden execution transition ${execution.state} -> ${nextState}`);
  }
  return validateExecution({
    ...execution,
    ...patch,
    state: nextState,
    version: execution.version + 1,
  });
}

export function reserveDispatchOutbox(execution, { now, expectedVersion, leaseMs = DEFAULT_LIMITS.dispatchAckLeaseMs }) {
  const cas = assertCasAndEpoch(execution, { expectedVersion });
  if (!cas.ok) return { ok: false, ...cas, execution };
  if (execution.state !== 'queued') {
    return { ok: false, reason: 'NOT_QUEUED', execution };
  }
  const nowMs = Date.parse(now);
  if (!Number.isFinite(nowMs)) throw new Error('full-regression-v2: invalid reserve timestamp');
  const nextEpoch = execution.epoch + 1;
  const fencingToken = makeFencingToken(execution.execution_id, nextEpoch, execution.attempt);
  const outboxActionId = `outbox:${execution.execution_id.slice(0, 16)}:${nextEpoch}:${execution.attempt}`;
  const updated = transition(execution, 'dispatching', {
    epoch: nextEpoch,
    fencing_token: fencingToken,
    outbox_action_id: outboxActionId,
    lease_expires_at: new Date(nowMs + leaseMs).toISOString(),
    started_at: execution.started_at ?? new Date(nowMs).toISOString(),
  });
  return { ok: true, action: 'OUTBOX_RESERVED', execution: updated, fencing_token: fencingToken, outbox_action_id: outboxActionId };
}

export function acknowledgeDispatch(execution, { expectedVersion, fencingToken, runId, runAttempt, now }) {
  // Duplicate delivery for the exact same already-acknowledged run is an idempotent no-op.
  if (['dispatched', 'running', 'ingesting', 'completed'].includes(execution.state) &&
      execution.run_id === runId && execution.run_attempt === runAttempt) {
    return { ok: true, action: 'DUPLICATE_ACK_NOOP', execution };
  }
  const cas = assertCasAndEpoch(execution, { expectedVersion, fencingToken, requireFence: true });
  if (!cas.ok) return { ok: false, ...cas, execution };
  if (execution.state !== 'dispatching') {
    return { ok: false, reason: 'INVALID_ACK_STATE', execution };
  }
  if (!Number.isSafeInteger(runId) || runId < 1 || !Number.isSafeInteger(runAttempt) || runAttempt < 1) {
    throw new Error('full-regression-v2: invalid runId/runAttempt on dispatch ack');
  }
  const updated = transition(execution, 'dispatched', {
    run_id: runId,
    run_attempt: runAttempt,
    started_at: execution.started_at ?? now,
    lease_expires_at: null,
  });
  return { ok: true, action: 'DISPATCH_ACKNOWLEDGED', execution: updated };
}

function scheduleInfraRetryOrBlock(execution, { now, reason, limits = DEFAULT_LIMITS }) {
  const nextRetryCount = (execution.retry_count ?? 0) + 1;
  const nowMs = Date.parse(now);
  if (nextRetryCount > limits.maxInfraRetries) {
    const blocked = transition(execution, 'blocked', {
      blocked_reason: `INFRA_RETRY_EXHAUSTED:${reason}`,
      ended_at: new Date(nowMs).toISOString(),
      lease_expires_at: null,
    });
    return { ok: true, action: 'BLOCKED', reason: blocked.blocked_reason, execution: blocked };
  }
  const backoffMs = limits.retryBackoffMs[nextRetryCount - 1] ?? limits.retryBackoffMs.at(-1);
  const updated = transition(execution, 'retry_wait', {
    retry_count: nextRetryCount,
    next_retry_at: new Date(nowMs + backoffMs).toISOString(),
    lease_expires_at: null,
    blocked_reason: reason,
  });
  return { ok: true, action: 'SCHEDULED_INFRA_RETRY', reason, execution: updated };
}

export function advanceRetryWait(execution, { now, expectedVersion }) {
  const cas = assertCasAndEpoch(execution, { expectedVersion });
  if (!cas.ok) return { ok: false, ...cas, execution };
  if (execution.state !== 'retry_wait') {
    return { ok: false, reason: 'NOT_IN_RETRY_WAIT', execution };
  }
  if (Date.parse(now) < Date.parse(execution.next_retry_at)) {
    return { ok: true, action: 'RETRY_BACKOFF_PENDING', execution };
  }
  const updated = transition(execution, 'queued', {
    attempt: execution.attempt + 1,
    run_id: null,
    run_attempt: null,
    fencing_token: null,
    outbox_action_id: null,
    next_retry_at: null,
    blocked_reason: null,
  });
  return { ok: true, action: 'REQUEUED_NEW_ATTEMPT', execution: updated };
}

export function recordTerminalOutcome(execution, {
  expectedVersion,
  fencingToken = null,
  outcome,
  checkedOutSha = null,
  artifactDigest = null,
  endedAt,
  reason = null,
  runId = execution.run_id,
  runAttempt = execution.run_attempt,
}) {
  if (!TERMINAL_OUTCOMES.includes(outcome)) {
    throw new Error('full-regression-v2: invalid terminal outcome: ' + outcome);
  }
  // Immutable terminal state: duplicate delivery of same terminal fact is no-op;
  // conflicting attempt to overwrite terminal outcome is rejected.
  if (execution.state === 'completed') {
    if (execution.outcome === outcome &&
        execution.run_id === runId &&
        execution.run_attempt === runAttempt &&
        execution.artifact_digest === artifactDigest) {
      return { ok: true, action: 'DUPLICATE_TERMINAL_NOOP', execution };
    }
    return { ok: false, reason: 'IMMUTABLE_TERMINAL_CONFLICT', execution };
  }
  const cas = assertCasAndEpoch(execution, {
    expectedVersion,
    fencingToken,
    requireFence: execution.state === 'dispatching' && fencingToken !== null,
  });
  if (!cas.ok) return { ok: false, ...cas, execution };
  // Never allow forging pass without verified checkout SHA and artifact digest.
  if (outcome === 'pass') {
    if (checkedOutSha !== execution.target_sha || !SHA256_DIGEST.test(String(artifactDigest ?? ''))) {
      return { ok: false, reason: 'CANNOT_FORGE_PASS_WITHOUT_ATTESTED_SHA_AND_DIGEST', execution };
    }
  }
  const updated = transition(execution, 'completed', {
    outcome,
    checked_out_sha: checkedOutSha,
    artifact_digest: artifactDigest,
    run_id: runId,
    run_attempt: runAttempt,
    ended_at: endedAt,
    lease_expires_at: null,
    blocked_reason: reason,
  });
  return { ok: true, action: 'TERMINAL_RECORDED', outcome, execution: updated };
}

export function reconcileExecution(execution, {
  now,
  inventory = null,
  expectedVersion = execution.version,
  limits = DEFAULT_LIMITS,
}) {
  const cas = assertCasAndEpoch(execution, { expectedVersion });
  if (!cas.ok) return { ok: false, ...cas, execution };
  if (execution.state === 'completed' || execution.state === 'blocked') {
    return { ok: true, action: 'TERMINAL_NOOP', execution };
  }
  const nowMs = Date.parse(now);
  if (!Number.isFinite(nowMs)) throw new Error('full-regression-v2: invalid reconcile timestamp');

  if (execution.state === 'retry_wait') {
    return advanceRetryWait(execution, { now, expectedVersion });
  }

  // Reconcile dispatching state (handles crash-before-dispatch, crash-after-dispatch,
  // lost acknowledgment, expired lease takeover, truncated/ambiguous inventory).
  if (execution.state === 'dispatching') {
    const leaseExpired = execution.lease_expires_at != null && nowMs > Date.parse(execution.lease_expires_at);
    if (!leaseExpired) {
      return { ok: true, action: 'LEASE_ACTIVE_WAIT', execution };
    }
    if (!inventory || inventory.complete !== true || inventory.truncated === true) {
      const blocked = transition(execution, 'blocked', {
        blocked_reason: 'INVENTORY_TRUNCATED',
        lease_expires_at: null,
      });
      return { ok: true, action: 'BLOCKED', reason: 'INVENTORY_TRUNCATED', execution: blocked };
    }
    const matches = (inventory.runs ?? []).filter(r =>
      r.execution_id === execution.execution_id &&
      r.attempt === execution.attempt &&
      r.fencing_token === execution.fencing_token,
    );
    if (matches.length > 1) {
      const blocked = transition(execution, 'blocked', {
        blocked_reason: 'AMBIGUOUS_DISPATCH_MATCH',
        lease_expires_at: null,
      });
      return { ok: true, action: 'BLOCKED', reason: 'AMBIGUOUS_DISPATCH_MATCH', execution: blocked };
    }
    if (matches.length === 1) {
      // Crash-after-dispatch / lost acknowledgment: adopt exact correlated run without re-dispatching.
      const run = matches[0];
      const nextState = run.status === 'completed' ? 'ingesting' : 'running';
      const adopted = transition(execution, nextState, {
        run_id: run.run_id,
        run_attempt: run.run_attempt,
        lease_expires_at: null,
      });
      return { ok: true, action: 'ADOPTED_CORRELATED_RUN', execution: adopted };
    }
    // Bounded complete inventory shows zero matching runs: crash-before-dispatch.
    return scheduleInfraRetryOrBlock(execution, {
      now,
      reason: 'EXPIRED_LEASE_NO_EXTERNAL_EFFECT',
      limits,
    });
  }

  // Reconcile dispatched / running / ingesting states (handles missing callback,
  // cancellation, job skip, missing artifact, timeout, API outage).
  if (['dispatched', 'running', 'ingesting'].includes(execution.state)) {
    if (inventory?.api_outage === true) {
      return { ok: true, action: 'API_OUTAGE_DEFER', reason: 'API_OUTAGE', execution };
    }
    const run = inventory?.run ?? null;
    if (!run) {
      if (execution.started_at && nowMs - Date.parse(execution.started_at) > limits.executionTimeoutMs) {
        return scheduleInfraRetryOrBlock(execution, { now, reason: 'MISSING_CALLBACK_TIMEOUT', limits });
      }
      return { ok: true, action: 'AWAITING_RUN_STATE', execution };
    }
    if (run.status !== 'completed') {
      if (execution.started_at && nowMs - Date.parse(execution.started_at) > limits.executionTimeoutMs) {
        const timedOut = transition(execution, 'completed', {
          outcome: 'infra_error',
          ended_at: new Date(nowMs).toISOString(),
          blocked_reason: 'EXECUTION_TIMEOUT',
        });
        return { ok: true, action: 'TERMINAL_RECORDED', outcome: 'infra_error', execution: timedOut };
      }
      if (execution.state === 'dispatched' && run.status === 'in_progress') {
        const running = transition(execution, 'running', { run_id: run.run_id, run_attempt: run.run_attempt });
        return { ok: true, action: 'RUN_IN_PROGRESS', execution: running };
      }
      return { ok: true, action: 'RUN_ACTIVE_WAIT', execution };
    }

    // Completed run: classify typed terminal outcome; never forge pass.
    if (run.conclusion === 'cancelled') {
      return recordTerminalOutcome(execution, {
        expectedVersion: execution.version,
        outcome: 'cancelled',
        endedAt: run.completed_at ?? now,
        reason: 'RUNNER_CANCELLED',
        runId: run.run_id,
        runAttempt: run.run_attempt,
      });
    }
    if (run.full_job_conclusion === 'skipped') {
      return recordTerminalOutcome(execution, {
        expectedVersion: execution.version,
        outcome: 'not_executed',
        endedAt: run.completed_at ?? now,
        reason: 'FULL_JOB_SKIPPED',
        runId: run.run_id,
        runAttempt: run.run_attempt,
      });
    }
    if (run.artifact_missing === true) {
      return recordTerminalOutcome(execution, {
        expectedVersion: execution.version,
        outcome: 'incomplete',
        endedAt: run.completed_at ?? now,
        reason: 'MISSING_ARTIFACT',
        runId: run.run_id,
        runAttempt: run.run_attempt,
      });
    }
    if (run.conclusion === 'success') {
      if (run.checked_out_sha !== execution.target_sha || !SHA256_DIGEST.test(String(run.artifact_digest ?? ''))) {
        return recordTerminalOutcome(execution, {
          expectedVersion: execution.version,
          outcome: 'incomplete',
          endedAt: run.completed_at ?? now,
          reason: 'UNVERIFIED_SUCCESS_RECEIPT',
          runId: run.run_id,
          runAttempt: run.run_attempt,
        });
      }
      return recordTerminalOutcome(execution, {
        expectedVersion: execution.version,
        outcome: 'pass',
        checkedOutSha: run.checked_out_sha,
        artifactDigest: run.artifact_digest,
        endedAt: run.completed_at ?? now,
        runId: run.run_id,
        runAttempt: run.run_attempt,
      });
    }
    if (run.flaky_only === true) {
      return recordTerminalOutcome(execution, {
        expectedVersion: execution.version,
        outcome: 'flaky',
        checkedOutSha: run.checked_out_sha ?? null,
        artifactDigest: run.artifact_digest ?? null,
        endedAt: run.completed_at ?? now,
        reason: 'FLAKY_NOT_PASS',
        runId: run.run_id,
        runAttempt: run.run_attempt,
      });
    }
    if (run.infra_error === true) {
      return scheduleInfraRetryOrBlock(execution, { now, reason: run.reason ?? 'INFRA_ERROR', limits });
    }
    // Assertion failure is NEVER infra-retried automatically.
    return recordTerminalOutcome(execution, {
      expectedVersion: execution.version,
      outcome: 'fail',
      checkedOutSha: run.checked_out_sha ?? null,
      artifactDigest: run.artifact_digest ?? null,
      endedAt: run.completed_at ?? now,
      reason: run.reason ?? 'ASSERTION_FAILURE',
      runId: run.run_id,
      runAttempt: run.run_attempt,
    });
  }

  return { ok: true, action: 'NO_ACTION', execution };
}
