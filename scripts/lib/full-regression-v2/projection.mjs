// Owner: #4580 SC-09. Read-only operational evidence projection and bounded-
// dimension metrics builder. Keeps Actions job conclusion distinct from actual
// Full verdict and rejects high-cardinality labels (SHA/run/issue/URL/secret).
import { PURPOSES, SHA40, VERDICTS } from './schema.mjs';

const FORBIDDEN_LABEL_KEYS = new Set([
  'sha', 'target_sha', 'commit', 'run_id', 'run_attempt', 'issue', 'issue_number',
  'pr', 'pr_number', 'url', 'trace', 'token', 'secret', 'error_message', 'fingerprint',
]);
const ALLOWED_LABEL_KEYS = new Set(['purpose', 'outcome', 'reason_class', 'lane_class']);
const ALLOWED_LANE_CLASSES = new Set(['main', 'staging', 'release', 'manual', 'unknown']);
const ALLOWED_OUTCOMES = new Set([
  'not_due', 'in_flight', 'not_executed', 'pass', 'fail', 'flaky', 'infra_error', 'cancelled', 'incomplete', 'blocked',
]);
const ALLOWED_REASON_CLASSES = new Set([
  'none', 'interval', 'dedup', 'superseded', 'retry', 'lease_expired',
  'inventory_truncated', 'ambiguous_match', 'assertion', 'flaky', 'infra', 'attestation', 'other',
]);

export function deriveActualVerdict({ execution = null, request = null }) {
  if (!execution) {
    if (request?.disposition === 'NOT_DUE') return 'NOT_DUE';
    if (request?.state === 'blocked') return 'BLOCKED';
    if (request?.disposition === 'SKIPPED_NOT_AHEAD') return 'NOT_EXECUTED';
    return 'NOT_EXECUTED';
  }
  if (execution.state === 'blocked') return 'BLOCKED';
  if (['queued', 'dispatching', 'dispatched', 'running', 'ingesting', 'retry_wait'].includes(execution.state)) {
    return 'IN_FLIGHT';
  }
  if (execution.state === 'completed') {
    if (execution.outcome === 'pass') return 'PASS';
    if (execution.outcome === 'fail') return 'FAIL';
    if (execution.outcome === 'flaky') return 'FLAKY';
    if (execution.outcome === 'infra_error') return 'INFRA_ERROR';
    if (execution.outcome === 'not_executed' || execution.outcome === 'cancelled' || execution.outcome === 'incomplete') {
      return 'NOT_EXECUTED';
    }
  }
  return 'BLOCKED';
}

export function buildOperationalProjection({ state, failureLinks = {}, now }) {
  const nowMs = Date.parse(now);
  if (!Number.isFinite(nowMs)) throw new Error('full-regression-v2: invalid projection timestamp');
  const queueOrder = Object.values(state.executions ?? {})
    .filter(e => e.state === 'queued')
    .sort((a, b) =>
      (b.priority ?? 0) - (a.priority ?? 0) ||
      Date.parse(a.enqueued_at) - Date.parse(b.enqueued_at) ||
      a.execution_id.localeCompare(b.execution_id),
    )
    .map(e => e.execution_id);

  const items = Object.values(state.requests ?? {}).map(req => {
    const exec = req.execution_id ? state.executions?.[req.execution_id] ?? null : null;
    const verdict = deriveActualVerdict({ execution: exec, request: req });
    const qPos = exec && exec.state === 'queued' ? queueOrder.indexOf(exec.execution_id) : -1;
    const laneKey = req.purpose === 'staging_periodic' ? req.lane : 'main';
    const scope = req.purpose === 'staging_periodic'
      ? state.cadence?.staging?.[req.lane]
      : state.cadence?.main;
    const lastPassAt = scope?.last_verified_pass_at ?? null;
    const failureInfo = exec ? failureLinks[exec.execution_id] ?? null : null;
    return {
      purpose: req.purpose,
      target_ref: req.target_ref,
      target_sha: req.target_sha,
      lane: laneKey ?? null,
      queue_position: qPos >= 0 ? qPos : null,
      queue_age_ms: req.requested_at ? Math.max(0, nowMs - Date.parse(req.requested_at)) : null,
      execution_id: exec?.execution_id ?? null,
      run_id: exec?.run_id ?? null,
      run_attempt: exec?.run_attempt ?? null,
      // Explicitly separate Actions workflow conclusion from actual Full verdict.
      actions_conclusion: exec?.actions_conclusion ?? null,
      actual_verdict: verdict,
      last_verified_pass_at: lastPassAt,
      last_verified_pass_age_ms: lastPassAt ? Math.max(0, nowMs - Date.parse(lastPassAt)) : null,
      next_due_at: req.next_due_at ?? null,
      failure_fingerprint: failureInfo?.fingerprint ?? null,
      bug_issue: failureInfo?.bug_issue ?? null,
      retry_count: exec?.retry_count ?? 0,
      recovery_state: exec?.state === 'retry_wait'
        ? 'RETRY_WAIT'
        : exec?.state === 'blocked'
          ? 'BLOCKED'
          : 'NONE',
      blocked_reason: exec?.blocked_reason ?? (req.state === 'blocked' ? req.reason : null),
    };
  });

  for (const item of items) {
    if (!VERDICTS.includes(item.actual_verdict)) {
      throw new Error('full-regression-v2: invalid projected verdict');
    }
  }

  return {
    schema_version: 1,
    kind: 'full_regression_v2_operational_projection',
    generated_at: new Date(nowMs).toISOString(),
    summary: {
      total_requests: items.length,
      in_flight: items.filter(i => i.actual_verdict === 'IN_FLIGHT').length,
      not_executed: items.filter(i => i.actual_verdict === 'NOT_EXECUTED').length,
      pass: items.filter(i => i.actual_verdict === 'PASS').length,
      fail: items.filter(i => i.actual_verdict === 'FAIL').length,
      flaky: items.filter(i => i.actual_verdict === 'FLAKY').length,
      infra_error: items.filter(i => i.actual_verdict === 'INFRA_ERROR').length,
      blocked: items.filter(i => i.actual_verdict === 'BLOCKED').length,
    },
    items,
  };
}

export function validateMetricLabels(labels) {
  if (!labels || typeof labels !== 'object' || Array.isArray(labels)) {
    throw new Error('full-regression-v2: metric labels must be an object');
  }
  for (const [key, value] of Object.entries(labels)) {
    if (FORBIDDEN_LABEL_KEYS.has(key)) {
      throw new Error(`full-regression-v2: forbidden high-cardinality metric label key: ${key}`);
    }
    if (!ALLOWED_LABEL_KEYS.has(key)) {
      throw new Error(`full-regression-v2: unknown metric label key: ${key}`);
    }
    const str = String(value ?? '');
    if (SHA40.test(str) || /^[0-9]+$/.test(str) || /https?:\/\//.test(str) || str.startsWith('e2e1:')) {
      throw new Error(`full-regression-v2: forbidden high-cardinality metric label value for ${key}`);
    }
    if (key === 'purpose' && !PURPOSES.includes(str)) {
      throw new Error(`full-regression-v2: invalid purpose label value: ${str}`);
    }
    if (key === 'lane_class' && !ALLOWED_LANE_CLASSES.has(str)) {
      throw new Error(`full-regression-v2: invalid lane_class label value: ${str}`);
    }
    if (key === 'outcome' && !ALLOWED_OUTCOMES.has(str)) {
      throw new Error(`full-regression-v2: invalid outcome label value: ${str}`);
    }
    if (key === 'reason_class' && !ALLOWED_REASON_CLASSES.has(str)) {
      throw new Error(`full-regression-v2: invalid reason_class label value: ${str}`);
    }
  }
  return labels;
}

export function buildBoundedMetrics({ state, now }) {
  const nowMs = Date.parse(now);
  if (!Number.isFinite(nowMs)) throw new Error('full-regression-v2: invalid metrics timestamp');
  const counters = new Map();
  const bump = (name, labels, delta = 1) => {
    validateMetricLabels(labels);
    const key = name + '|' + JSON.stringify(Object.entries(labels).sort());
    const entry = counters.get(key) ?? { name, labels, value: 0 };
    entry.value += delta;
    counters.set(key, entry);
  };

  for (const req of Object.values(state.requests ?? {})) {
    const laneClass = req.purpose === 'staging_periodic'
      ? 'staging'
      : req.purpose === 'production_release'
        ? 'release'
        : req.purpose === 'manual'
          ? 'manual'
          : 'main';
    bump('full_v2_requests_total', { purpose: req.purpose, lane_class: laneClass });
    if (req.state === 'admitted') bump('full_v2_admitted_total', { purpose: req.purpose, lane_class: laneClass });
    if (req.state === 'attached') bump('full_v2_dedup_attached_total', { purpose: req.purpose, lane_class: laneClass });
    if (req.state === 'superseded') bump('full_v2_superseded_total', { purpose: req.purpose, reason_class: 'superseded' });
  }

  for (const exec of Object.values(state.executions ?? {})) {
    const outcome = exec.state === 'completed'
      ? exec.outcome
      : exec.state === 'blocked'
        ? 'blocked'
        : 'in_flight';
    const reasonClass = exec.blocked_reason?.includes('INVENTORY_TRUNCATED')
      ? 'inventory_truncated'
      : exec.blocked_reason?.includes('AMBIGUOUS_DISPATCH_MATCH')
        ? 'ambiguous_match'
        : exec.blocked_reason?.includes('EXPIRED_LEASE')
          ? 'lease_expired'
          : outcome === 'flaky'
            ? 'flaky'
            : outcome === 'fail'
              ? 'assertion'
              : outcome === 'infra_error'
                ? 'infra'
                : 'none';
    bump('full_v2_executions_total', { outcome, reason_class: reasonClass });
    if ((exec.retry_count ?? 0) > 0) {
      bump('full_v2_recoveries_total', { outcome, reason_class: 'retry' }, exec.retry_count);
    }
  }

  return {
    schema_version: 1,
    kind: 'full_regression_v2_bounded_metrics',
    generated_at: new Date(nowMs).toISOString(),
    series: [...counters.values()],
  };
}
