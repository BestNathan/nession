// Owner: #4580 SC-02. Scheduling policy, real in-flight dedup, waiter attachment,
// priority queue with release burst / aging bounds, and #3465 nonblocking check.
// Reuses e2e-regression-policy.mjs as the single cadence/eligibility owner.
import fs from 'node:fs';
import path from 'node:path';
import {
  DEFAULT_INTERVALS,
  config as readCadenceConfig,
  stagingEligibility,
} from '../../e2e-regression-policy.mjs';
import {
  PRIORITY_BY_PURPOSE,
  canShareActiveExecution,
  computeExecutionId,
  makeExecution,
  validateRequest,
} from './schema.mjs';

export const DEFAULT_SCHEDULE_POLICY = Object.freeze({
  mainIntervalHours: DEFAULT_INTERVALS.main,
  stagingIntervalHours: DEFAULT_INTERVALS.staging,
  maxActive: 1,
  maxReleaseBurst: 2,
  periodicAgingMs: 6 * 3600_000,
  passFreshnessMs: 12 * 3600_000,
});

export function createControllerState() {
  return {
    schema_version: 1,
    requests: {},
    executions: {},
    cadence: {
      main: {
        last_actual_scheduled_terminal_at: null,
        last_verified_pass_at: null,
        last_failed_at: null,
        last_terminal_outcome: null,
      },
      staging: {},
    },
    consecutive_release_dispatches: 0,
    version: 1,
  };
}

function getLaneCadence(state, lane) {
  if (!state.cadence.staging[lane]) {
    state.cadence.staging[lane] = {
      last_actual_scheduled_terminal_at: null,
      last_verified_pass_at: null,
      last_failed_at: null,
      last_terminal_outcome: null,
    };
  }
  return state.cadence.staging[lane];
}

export function resolveCadenceConfig(env = process.env) {
  return readCadenceConfig(env);
}

export function recordTerminalCadence(state, execution, { endedAt, periodicCoalesced = false, lane = null }) {
  const endedMs = Date.parse(endedAt);
  if (!Number.isFinite(endedMs)) {
    throw new Error('full-regression-v2: invalid terminal endedAt timestamp');
  }
  const iso = new Date(endedMs).toISOString();
  const isNoOp = ['not_executed', 'incomplete'].includes(execution.outcome);
  const requests = (execution.request_ids ?? []).map(id => state.requests[id]).filter(Boolean);
  const hasMainPeriodic = requests.some(r => r.purpose === 'main_periodic') || periodicCoalesced;
  const stagingLanes = [...new Set(
    requests.filter(r => r.purpose === 'staging_periodic' && r.lane).map(r => r.lane),
  )];
  if (lane && !stagingLanes.includes(lane) && execution.declared_target_ref !== 'main') {
    stagingLanes.push(lane);
  }

  const updateScope = (scope) => {
    if (!isNoOp) {
      scope.last_actual_scheduled_terminal_at = iso;
      scope.last_terminal_outcome = execution.outcome;
    }
    if (execution.outcome === 'pass') {
      scope.last_verified_pass_at = iso;
    } else if (['fail', 'flaky', 'infra_error'].includes(execution.outcome)) {
      scope.last_failed_at = iso;
    }
  };

  if (hasMainPeriodic) {
    updateScope(state.cadence.main);
  }
  for (const laneId of stagingLanes) {
    updateScope(getLaneCadence(state, laneId));
  }
  return state;
}

export function evaluatePeriodicEligibility(state, request, context) {
  const cfg = context.cadenceConfig ?? resolveCadenceConfig({});
  const nowMs = Date.parse(context.now);
  if (!Number.isFinite(nowMs)) throw new Error('full-regression-v2: invalid evaluation timestamp');

  if (request.purpose === 'main_periodic') {
    const scope = state.cadence.main;
    const intervalHours = cfg.main;
    if (!scope.last_actual_scheduled_terminal_at) {
      return { eligible: true, decision: 'ELIGIBLE', reason: 'NO_SCHEDULED_FULL_HISTORY', interval_hours: intervalHours, next_due_at: new Date(nowMs).toISOString() };
    }
    const lastMs = Date.parse(scope.last_actual_scheduled_terminal_at);
    const nextMs = lastMs + intervalHours * 3600_000;
    if (nowMs >= nextMs) {
      return { eligible: true, decision: 'ELIGIBLE', reason: 'INTERVAL_ELAPSED', interval_hours: intervalHours, next_due_at: new Date(nextMs).toISOString() };
    }
    return { eligible: false, decision: 'NOT_DUE', reason: 'INTERVAL_NOT_ELAPSED', interval_hours: intervalHours, next_due_at: new Date(nextMs).toISOString() };
  }

  if (request.purpose === 'staging_periodic') {
    const lane = request.lane;
    const laneInfo = context.laneFacts?.[lane];
    if (!laneInfo) {
      return { eligible: false, decision: 'BLOCKED', reason: 'MISSING_LANE_FACTS' };
    }
    if (laneInfo.desired_sha && laneInfo.deployed_sha && laneInfo.desired_sha !== laneInfo.deployed_sha) {
      return { eligible: false, decision: 'STALE_ATTESTATION', reason: 'DESIRED_OBSERVED_SHA_MISMATCH' };
    }
    if (laneInfo.registered_ref && laneInfo.registered_ref !== request.target_ref) {
      return { eligible: false, decision: 'BLOCKED', reason: 'REGISTERED_LANE_REF_MISMATCH' };
    }
    const base = stagingEligibility({
      ready: laneInfo.ready === true,
      attested: laneInfo.attested === true,
      mainSha: context.mainSha,
      deployedSha: request.target_sha,
      ahead: laneInfo.ahead,
      behind: laneInfo.behind,
    });
    if (!base.eligible) {
      return { eligible: false, decision: base.decision, reason: base.reason };
    }
    const intervalHours = cfg.lanes?.[lane] ?? cfg.staging;
    const scope = getLaneCadence(state, lane);
    if (!scope.last_actual_scheduled_terminal_at) {
      return { eligible: true, decision: 'ADMIT', reason: 'NO_LANE_HISTORY', interval_hours: intervalHours, next_due_at: new Date(nowMs).toISOString() };
    }
    const lastMs = Date.parse(scope.last_actual_scheduled_terminal_at);
    const nextMs = lastMs + intervalHours * 3600_000;
    if (nowMs >= nextMs) {
      return { eligible: true, decision: 'ADMIT', reason: 'INTERVAL_ELAPSED', interval_hours: intervalHours, next_due_at: new Date(nextMs).toISOString() };
    }
    return { eligible: false, decision: 'NOT_DUE', reason: 'INTERVAL_NOT_ELAPSED', interval_hours: intervalHours, next_due_at: new Date(nextMs).toISOString() };
  }

  // release, repair_verify, and authorized manual bypass periodic intervals,
  // never dedup or integrity checks.
  return { eligible: true, decision: 'ELIGIBLE', reason: 'BYPASS_PERIODIC_INTERVAL' };
}

function findCompatibleCompletedPass(state, request, now, freshnessMs) {
  const nowMs = Date.parse(now);
  for (const exec of Object.values(state.executions)) {
    if (exec.state !== 'completed' || exec.outcome !== 'pass') continue;
    if (exec.repository !== request.repository) continue;
    if (exec.target_sha !== request.target_sha) continue;
    if (exec.suite_contract_id !== request.suite_contract_id) continue;
    if (exec.runtime_profile !== request.runtime_profile) continue;
    if ((exec.force_generation ?? 0) !== (request.force_generation ?? 0)) continue;
    if (!exec.ended_at || nowMs - Date.parse(exec.ended_at) > freshnessMs) continue;
    if (request.purpose === 'production_release') {
      if (exec.source_event === 'schedule' || exec.release_eligible !== true || exec.declared_target_ref !== 'main') {
        continue;
      }
    }
    // Periodic repeated runs when due require a fresh cadence generation rather than
    // reusing an older periodic pass indefinitely.
    if (request.purpose === 'main_periodic' || request.purpose === 'staging_periodic') {
      continue;
    }
    return exec;
  }
  return null;
}

export function admitRequest(state, inputRequest, context = {}) {
  const request = validateRequest({ ...inputRequest });
  const now = context.now ?? request.requested_at;
  const freshnessMs = context.passFreshnessMs ?? DEFAULT_SCHEDULE_POLICY.passFreshnessMs;

  // Duplicate event delivery is an idempotent no-op.
  if (state.requests[request.request_id]) {
    return {
      action: 'DUPLICATE_REQUEST_NOOP',
      request: state.requests[request.request_id],
      execution: state.requests[request.request_id].execution_id
        ? state.executions[state.requests[request.request_id].execution_id] ?? null
        : null,
    };
  }

  // Periodic interval & staging attestation/ancestry eligibility check.
  if (request.purpose === 'main_periodic' || request.purpose === 'staging_periodic') {
    const eligibility = evaluatePeriodicEligibility(state, request, { ...context, now });
    if (!eligibility.eligible) {
      const rejected = {
        ...request,
        state: eligibility.decision === 'BLOCKED' ? 'blocked' : 'waiting',
        disposition: eligibility.decision,
        reason: eligibility.reason,
      };
      state.requests[request.request_id] = rejected;
      return { action: 'DEFERRED_OR_SKIPPED', eligibility, request: rejected, execution: null };
    }
  }

  // Supersede obsolete unstarted periodic requests for the same scope when a newer SHA arrives.
  if (request.purpose === 'main_periodic' || request.purpose === 'staging_periodic') {
    for (const existing of Object.values(state.requests)) {
      if (existing.purpose !== request.purpose) continue;
      if (request.purpose === 'staging_periodic' && existing.lane !== request.lane) continue;
      if (existing.target_sha === request.target_sha) continue;
      if (!['requested', 'admitted', 'waiting'].includes(existing.state)) continue;
      const linked = existing.execution_id ? state.executions[existing.execution_id] : null;
      if (linked && linked.state !== 'queued') continue;
      existing.state = 'superseded';
      existing.disposition = 'SUPERSEDED_BY_NEWER_SHA';
      existing.reason = 'superseded by ' + request.target_sha;
      if (linked && linked.state === 'queued') {
        const remainingIds = linked.request_ids.filter(id => id !== existing.request_id);
        linked.request_ids = remainingIds;
        if (remainingIds.length === 0) {
          linked.state = 'completed';
          linked.outcome = 'not_executed';
          linked.ended_at = now;
          linked.blocked_reason = 'SUPERSEDED_BY_NEWER_SHA';
        }
      }
    }
  }

  // Check if an existing fresh verified Pass can satisfy this non-periodic request.
  const reusable = (request.force_generation ?? 0) === 0
    ? findCompatibleCompletedPass(state, request, now, freshnessMs)
    : null;
  if (reusable) {
    const satisfied = {
      ...request,
      state: 'satisfied',
      execution_id: reusable.execution_id,
      disposition: 'REUSED_VERIFIED_PASS',
      reason: 'FRESH_COMPATIBLE_PASS_RECEIPT',
    };
    state.requests[request.request_id] = satisfied;
    if (!reusable.request_ids.includes(request.request_id)) {
      reusable.request_ids.push(request.request_id);
    }
    return { action: 'REUSED_RECEIPT', request: satisfied, execution: reusable };
  }

  // Real cross-purpose in-flight dedup: attach waiter to any compatible active execution.
  const candidateExecutionId = computeExecutionId({
    repository: request.repository,
    targetSha: request.target_sha,
    suiteContractId: request.suite_contract_id,
    runtimeProfile: request.runtime_profile,
    forceGeneration: request.force_generation ?? 0,
  });
  const existingExec = state.executions[candidateExecutionId];
  if (existingExec) {
    const share = canShareActiveExecution({ request, execution: existingExec });
    if (share.shareable) {
      const attached = {
        ...request,
        state: 'attached',
        execution_id: existingExec.execution_id,
        disposition: 'ATTACHED_TO_ACTIVE',
        reason: share.reason,
      };
      state.requests[request.request_id] = attached;
      if (!existingExec.request_ids.includes(request.request_id)) {
        existingExec.request_ids.push(request.request_id);
      }
      existingExec.priority = Math.max(existingExec.priority ?? 0, request.priority ?? PRIORITY_BY_PURPOSE[request.purpose]);
      return { action: 'ATTACHED_WAITER', request: attached, execution: existingExec };
    }
  }

  // For periodic re-runs against the same already-completed SHA (when due), or
  // release requests blocked from sharing a schedule-only active run, isolate
  // the new execution key using a distinct monotonic generation.
  let execForceGeneration = request.force_generation ?? 0;
  let executionId = candidateExecutionId;
  while (state.executions[executionId] &&
    !canShareActiveExecution({ request, execution: state.executions[executionId] }).shareable) {
    execForceGeneration += 1;
    executionId = computeExecutionId({
      repository: request.repository,
      targetSha: request.target_sha,
      suiteContractId: request.suite_contract_id,
      runtimeProfile: request.runtime_profile,
      forceGeneration: execForceGeneration,
    });
  }

  const releaseEligible = request.purpose === 'production_release' ||
    (request.target_ref === 'main' && context.releaseEligibleDispatch === true);
  const exec = makeExecution({
    repository: request.repository,
    targetSha: request.target_sha,
    declaredTargetRef: request.target_ref,
    suiteContractId: request.suite_contract_id,
    runtimeProfile: request.runtime_profile,
    forceGeneration: execForceGeneration,
    requestIds: [request.request_id],
    sourceEvent: context.sourceEvent ?? (request.purpose === 'main_periodic' ? 'schedule' : 'workflow_dispatch'),
    releaseEligible,
    enqueuedAt: now,
    priority: request.priority ?? PRIORITY_BY_PURPOSE[request.purpose],
  });

  const admitted = {
    ...request,
    state: 'admitted',
    execution_id: exec.execution_id,
    disposition: 'ENQUEUED',
    reason: 'ADMITTED_NEW_EXECUTION',
  };
  state.requests[request.request_id] = admitted;
  state.executions[exec.execution_id] = exec;
  return { action: 'ENQUEUED', request: admitted, execution: exec };
}

export function selectNextExecution(state, options = {}) {
  const now = options.now ?? new Date().toISOString();
  const nowMs = Date.parse(now);
  const maxActive = options.maxActive ?? DEFAULT_SCHEDULE_POLICY.maxActive;
  const maxReleaseBurst = options.maxReleaseBurst ?? DEFAULT_SCHEDULE_POLICY.maxReleaseBurst;
  const periodicAgingMs = options.periodicAgingMs ?? DEFAULT_SCHEDULE_POLICY.periodicAgingMs;

  const active = Object.values(state.executions).filter(e =>
    ['dispatching', 'dispatched', 'running', 'ingesting'].includes(e.state),
  );
  // Non-preemptive single active executor: never cancel an already-running execution.
  if (active.length >= maxActive) {
    return { action: 'EXECUTOR_BUSY', active_execution_ids: active.map(e => e.execution_id), selected: null };
  }

  const queued = Object.values(state.executions).filter(e => e.state === 'queued');
  if (queued.length === 0) {
    return { action: 'IDLE', active_execution_ids: active.map(e => e.execution_id), selected: null };
  }

  const isPeriodic = (exec) => exec.request_ids
    .map(id => state.requests[id])
    .filter(Boolean)
    .every(r => r.purpose === 'main_periodic' || r.purpose === 'staging_periodic');

  const agedPeriodic = queued
    .filter(exec => isPeriodic(exec) && nowMs - Date.parse(exec.enqueued_at) >= periodicAgingMs)
    .sort((a, b) => Date.parse(a.enqueued_at) - Date.parse(b.enqueued_at));

  const burstExceeded = (state.consecutive_release_dispatches ?? 0) >= maxReleaseBurst;
  const anyPeriodic = queued
    .filter(isPeriodic)
    .sort((a, b) => Date.parse(a.enqueued_at) - Date.parse(b.enqueued_at));

  let selected;
  let selectionReason;
  if (burstExceeded && anyPeriodic.length > 0) {
    selected = anyPeriodic[0];
    selectionReason = 'RELEASE_BURST_CAP_PERIODIC_FAIRNESS';
  } else if (agedPeriodic.length > 0) {
    selected = agedPeriodic[0];
    selectionReason = 'PERIODIC_AGING_STARVATION_GUARD';
  } else {
    queued.sort((a, b) =>
      (b.priority ?? 0) - (a.priority ?? 0) ||
      Date.parse(a.enqueued_at) - Date.parse(b.enqueued_at) ||
      a.execution_id.localeCompare(b.execution_id),
    );
    selected = queued[0];
    selectionReason = 'PRIORITY_OLDEST_FIRST';
  }

  const hasRelease = selected.request_ids
    .map(id => state.requests[id])
    .some(r => r?.purpose === 'production_release');
  state.consecutive_release_dispatches = hasRelease
    ? (state.consecutive_release_dispatches ?? 0) + 1
    : 0;

  return {
    action: 'DISPATCH',
    reason: selectionReason,
    queue_depth: queued.length,
    selected,
  };
}

export function verifyNonBlockingOrdinaryGates(repoRoot) {
  const suites = [
    'gates/suites/quality-tooling.gates',
    'gates/suites/quality-rust.gates',
    'gates/suites/quality-web-ci.gates',
    'gates/suites/requirement-acceptance-pr.gates',
  ];
  const violations = [];
  for (const rel of suites) {
    const file = path.join(repoRoot, rel);
    if (!fs.existsSync(file)) continue;
    const ids = fs.readFileSync(file, 'utf8')
      .split(/\r?\n/)
      .map(line => line.trim())
      .filter(line => line && !line.startsWith('#'));
    if (ids.includes('e2e-playwright')) {
      violations.push(rel);
    }
  }
  return { non_blocking: violations.length === 0, checked_suites: suites, violations };
}
