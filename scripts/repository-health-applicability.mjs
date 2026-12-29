// Canonical applicability, wall-clock age, and labeled mixed-revision observed
// aggregation for Repository Health (#5357).
//
// Invariants:
// - Applicability reuses existing Gate (`gates/lib/impact.mjs`, `gates/lib/catalog.mjs`)
//   and Full E2E (`scripts/e2e-full-applicability.mjs`) input contracts. Never
//   invents a parallel path regex registry.
// - Conservative fail-closed: only marks `unchanged` when input equivalence is
//   proven across both measured and target trees; contract changes, loose/always
//   uncertainties, missing trees, or exceeded diff budgets yield `changed`/`unknown`.
// - Age/overdue is independent of applicability and always computed when timestamps exist.
// - Mixed-revision aggregates are strictly labeled `latest_observed` dashboard
//   projections, never exact-SHA CI/Acceptance admission proof.
import assert from 'node:assert/strict';
import { readCatalog } from '../gates/lib/catalog.mjs';
import { changedPaths, digest, selectImpact, withPolicyTree } from '../gates/lib/impact.mjs';
import { classifyChangedPaths } from './e2e-full-applicability.mjs';

export const MAX_APPLICABILITY_DIFF_PATHS = 2000;

export const DEFAULT_CADENCE_HOURS = Object.freeze({
  'rust-test-unit': 24,
  'rust-test-integration': 24,
  'rust-coverage': 24,
  'web-test-unit': 24,
  'web-test-integration': 24,
  'web-coverage': 24,
  'e2e-playwright': 24,
});

export const APPLICABILITY_STATES = Object.freeze([
  'current',
  'unchanged',
  'changed',
  'unknown',
  'unavailable',
]);

export const APPLICABILITY_REASONS = Object.freeze([
  'exact_sha',
  'inputs_unchanged',
  'inputs_changed',
  'contract_changed',
  'loose_or_always_uncertain',
  'unknown_dependency_closure',
  'missing_tree',
  'diff_budget_exceeded',
  'no_sample',
]);

export const AVAILABILITY_REASONS = Object.freeze([
  'verified_sample',
  'no_sample',
  'rejected_or_incomplete_report',
  'discovery_incomplete',
  'not_applicable',
]);

const SHA40 = /^[a-f0-9]{40}$/;

function gateContractSignature(gate) {
  return digest({
    id: gate.id,
    mode: gate.mode,
    inputs: gate.inputs,
    implicitInputs: gate.implicitInputs,
  });
}

function readGateFromTree(repo, sha, gateId) {
  return withPolicyTree(repo, sha, (root) => {
    const catalog = readCatalog(root);
    return catalog.gates.find((g) => g.id === gateId) ?? null;
  });
}

export function evaluateAge(sample, generatedAt, key, cadenceMap = DEFAULT_CADENCE_HOURS) {
  const expected_cadence_hours = Number.isFinite(cadenceMap?.[key]) && cadenceMap[key] > 0
    ? cadenceMap[key]
    : (DEFAULT_CADENCE_HOURS[key] ?? 24);
  const measuredMs = Date.parse(sample?.measured_at ?? '');
  const nowMs = Date.parse(generatedAt ?? '');
  if (!sample || !Number.isFinite(measuredMs) || !Number.isFinite(nowMs)) {
    return { hours: null, expected_cadence_hours, overdue: null };
  }
  const diffHours = (nowMs - measuredMs) / 3600000;
  // Allow up to 10 minutes of clock skew before treating age as unavailable.
  if (diffHours < -1 / 6) {
    return { hours: null, expected_cadence_hours, overdue: null };
  }
  const hours = Math.round(Math.max(diffHours, 0) * 10) / 10;
  return {
    hours,
    expected_cadence_hours,
    overdue: hours > expected_cadence_hours,
  };
}

export function evaluateApplicability(key, sample, targetSha, options = {}) {
  if (!sample || !SHA40.test(sample.source_sha ?? '')) {
    return { state: 'unavailable', reason: 'no_sample' };
  }
  if (sample.scope !== 'full' || (sample.execution_scope !== undefined && sample.execution_scope !== 'full')) {
    return { state: 'unavailable', reason: 'no_sample' };
  }
  if (!SHA40.test(targetSha ?? '')) {
    return { state: 'unknown', reason: 'missing_tree' };
  }
  if (sample.source_sha === targetSha) {
    return { state: 'current', reason: 'exact_sha' };
  }

  const repo = options.sourceRepo ?? null;
  const maxPaths = options.maxDiffPaths ?? MAX_APPLICABILITY_DIFF_PATHS;
  if (!repo) {
    return { state: 'unknown', reason: 'missing_tree' };
  }

  let paths;
  try {
    paths = changedPaths(repo, sample.source_sha, targetSha);
  } catch {
    return { state: 'unknown', reason: 'missing_tree' };
  }

  if (paths.length > maxPaths) {
    return { state: 'unknown', reason: 'diff_budget_exceeded' };
  }
  if (paths.length === 0) {
    return { state: 'unchanged', reason: 'inputs_unchanged' };
  }

  if (key === 'e2e-playwright') {
    if (paths.includes('scripts/e2e-full-applicability.mjs')) {
      return { state: 'changed', reason: 'contract_changed' };
    }
    const classification = classifyChangedPaths(paths);
    if (classification.applicable === false && classification.category === 'tooling-only') {
      return { state: 'unchanged', reason: 'inputs_unchanged' };
    }
    if (classification.category === 'unknown') {
      return { state: 'unknown', reason: 'unknown_dependency_closure' };
    }
    return { state: 'changed', reason: 'inputs_changed' };
  }

  let baseGate;
  let headGate;
  try {
    baseGate = readGateFromTree(repo, sample.source_sha, key);
    headGate = readGateFromTree(repo, targetSha, key);
  } catch {
    return { state: 'unknown', reason: 'missing_tree' };
  }

  if (!baseGate || !headGate) {
    return { state: 'unknown', reason: 'contract_changed' };
  }
  if (
    gateContractSignature(baseGate) !== gateContractSignature(headGate) ||
    paths.includes(`gates/checks/${key}.sh`) ||
    paths.some((p) => p.startsWith('gates/lib/'))
  ) {
    return { state: 'changed', reason: 'contract_changed' };
  }

  const [decision] = selectImpact([headGate], paths);
  if (!decision) {
    return { state: 'unknown', reason: 'unknown_dependency_closure' };
  }
  if (decision.reason === 'strict-no-match' || decision.reason === 'verified-empty') {
    return { state: 'unchanged', reason: 'inputs_unchanged' };
  }
  if (decision.reason === 'input-match' || decision.reason === 'implicit-input-match') {
    return { state: 'changed', reason: 'inputs_changed' };
  }
  if (decision.reason === 'always' || decision.reason === 'loose-fallback') {
    return { state: 'unknown', reason: 'loose_or_always_uncertain' };
  }
  return { state: 'unknown', reason: 'unknown_dependency_closure' };
}

export const OBSERVED_GROUPS = Object.freeze({
  unit: Object.freeze(['rust-test-unit', 'web-test-unit']),
  integration: Object.freeze(['rust-test-integration', 'web-test-integration']),
  e2e: Object.freeze(['e2e-playwright']),
  all: Object.freeze([
    'rust-test-unit',
    'web-test-unit',
    'rust-test-integration',
    'web-test-integration',
    'e2e-playwright',
  ]),
});

function isAggregatableSample(sample, expectedKey) {
  if (!sample || typeof sample !== 'object') return false;
  if (sample.gate_id !== expectedKey) return false;
  if (sample.completeness !== 'complete') return false;
  if (sample.scope !== 'full') return false;
  if (sample.execution_scope !== undefined && sample.execution_scope !== 'full') return false;
  if (sample.reused_from != null) return false;
  if (!['success', 'failure'].includes(sample.outcome)) return false;
  if (!SHA40.test(sample.source_sha ?? '')) return false;
  if (!Number.isFinite(Date.parse(sample.measured_at ?? ''))) return false;
  const v = sample.value;
  if (!v || ![v.passed, v.failed, v.skipped, v.total].every((n) => Number.isSafeInteger(n) && n >= 0)) {
    return false;
  }
  if (v.passed + v.failed + v.skipped !== v.total) return false;
  return true;
}

export function aggregateObservedGroup(health, keys) {
  assert.ok(Array.isArray(keys) && keys.length > 0);
  const uniqueKeys = [...new Set(keys)];
  assert.equal(uniqueKeys.length, keys.length, 'observed aggregate keys must be disjoint');

  const constituents = [];
  const missing_domains = [];
  for (const key of keys) {
    const sample = health?.[key]?.sample ?? null;
    if (!isAggregatableSample(sample, key)) {
      missing_domains.push(key);
      continue;
    }
    constituents.push({
      gate_id: key,
      source_sha: sample.source_sha,
      measured_at: sample.measured_at,
      run_id: Number.isSafeInteger(sample.run_id) && sample.run_id > 0 ? sample.run_id : null,
      outcome: sample.outcome,
      total: sample.value.total,
      passed: sample.value.passed,
      failed: sample.value.failed,
      skipped: sample.value.skipped,
    });
  }

  const measured_domains = constituents.length;
  const expected_domains = keys.length;
  const source_shas = [...new Set(constituents.map((c) => c.source_sha))];
  const mixed_revision = source_shas.length > 1;
  const times = constituents.map((c) => Date.parse(c.measured_at)).sort((a, b) => a - b);
  const oldest_measured_at = times.length ? new Date(times[0]).toISOString() : null;
  const newest_measured_at = times.length ? new Date(times.at(-1)).toISOString() : null;

  if (measured_domains === 0) {
    return {
      label: 'latest_observed',
      status: 'unavailable',
      measured_domains: 0,
      expected_domains,
      missing_domains,
      mixed_revision: false,
      source_shas: [],
      oldest_measured_at: null,
      newest_measured_at: null,
      constituents: [],
      total: null,
      known_subtotal: null,
      passed: null,
      failed: null,
      skipped: null,
      pass_rate: null,
    };
  }

  const known_subtotal = constituents.reduce((sum, c) => sum + c.total, 0);

  if (measured_domains < expected_domains) {
    // Partial observation: expose clearly labeled known_subtotal, NEVER a
    // definitive total or aggregate pass rate.
    return {
      label: 'latest_observed',
      status: 'partial',
      measured_domains,
      expected_domains,
      missing_domains,
      mixed_revision,
      source_shas,
      oldest_measured_at,
      newest_measured_at,
      constituents,
      total: null,
      known_subtotal,
      passed: null,
      failed: null,
      skipped: null,
      pass_rate: null,
    };
  }

  const passed = constituents.reduce((sum, c) => sum + c.passed, 0);
  const failed = constituents.reduce((sum, c) => sum + c.failed, 0);
  const skipped = constituents.reduce((sum, c) => sum + c.skipped, 0);
  const denominator = passed + failed;
  return {
    label: 'latest_observed',
    status: 'complete',
    measured_domains,
    expected_domains,
    missing_domains: [],
    mixed_revision,
    source_shas,
    oldest_measured_at,
    newest_measured_at,
    constituents,
    total: known_subtotal,
    known_subtotal,
    passed,
    failed,
    skipped,
    pass_rate: denominator === 0 ? null : passed / denominator,
  };
}

export function aggregateObservedTests(health) {
  return {
    unit: aggregateObservedGroup(health, OBSERVED_GROUPS.unit),
    integration: aggregateObservedGroup(health, OBSERVED_GROUPS.integration),
    e2e: aggregateObservedGroup(health, OBSERVED_GROUPS.e2e),
    all: aggregateObservedGroup(health, OBSERVED_GROUPS.all),
  };
}
