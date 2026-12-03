#!/usr/bin/env node
// #2327: deterministic dispatch planning for one claimed failure fingerprint.
// This module owns the decision (dispatch / wait / reconcile / block) and the
// bounded Agent request. It performs no GitHub call, no Store write and no
// model call; the trusted outbox records intent, dispatches, then commits the
// observed run identity.
import assert from 'node:assert/strict';

const REPO = 'BestNathan/nession';
const DIGEST = /^[a-f0-9]{64}$/;
const TITLE_PREFIX = 'E2E Failure Analysis ';
export const MAX_DISPATCH_ATTEMPTS = 3;
// A same-title run created before this attempt's write-ahead POST cannot be the
// effect of that POST. Two minutes absorbs runner/GitHub clock skew while still
// separating attempts.
const ATTEMPT_BOUNDARY_SKEW_MS = 2 * 60 * 1000;

function fail(message) { throw new Error('e2e failure dispatch: ' + message); }
function attemptsOf(state) {
  const value = state?.dispatch_intent?.attempts;
  return Number.isSafeInteger(value) && value >= 0 ? value : 0;
}
function analysisId(state) {
  const digest = String(state?.fingerprint ?? '').replace(/^e2e1:/, '');
  if (!DIGEST.test(digest) || !Number.isSafeInteger(state?.epoch) || state.epoch < 1) {
    fail('invalid analysis identity');
  }
  return digest + ':' + state.epoch;
}
function leaseOf(state) {
  const lease = Date.parse(state?.lease_expires_at ?? '');
  if (!Number.isFinite(lease)) fail('missing claim lease');
  return lease;
}
// Retry after a proven-local failure or a failed analysis run is bounded and
// backed off; a crash/ambiguous POST is handled by the lease and inventory, not
// by elapsed time alone.
export function retryDelayMs(attempts) {
  const count = Number.isSafeInteger(attempts) && attempts > 0 ? attempts : 1;
  return Math.min(2 * 60 * 60 * 1000, 15 * 60 * 1000 * 2 ** (count - 1));
}
export function analysisIdFor(state) { return analysisId(state); }
export function analysisTitle(analysisIdValue) { return TITLE_PREFIX + analysisIdValue; }
export function dispatchAttempts(state) { return attemptsOf(state); }

// The durable claim is written before any external dispatch. Only a pending
// intent with no prior attempt may dispatch inside a live lease; a durable
// write-ahead `dispatching` intent or an expired lease must be reconciled
// against a complete downstream run inventory first.
export function planFailureDispatch({ state, now = new Date().toISOString(), mode = 'wake' }) {
  if (!Number.isFinite(Date.parse(now))) fail('invalid clock');
  if (!['wake', 'manual'].includes(mode)) fail('invalid dispatch mode');
  if (!state) return { action: 'WAIT', reason: 'no admission state' };
  if (state.status === 'issue_linked') {
    return { action: 'WAIT', reason: 'linked to an existing Bug', bug_issue: state.bug_issue ?? null };
  }
  if (state.status === 'analyzed') return { action: 'WAIT', reason: 'analysis already recorded' };
  const intent = state.dispatch_intent?.status ?? null;
  if (intent === 'committed' || intent === 'acknowledged') {
    if (state.status === 'in_flight') {
      // The run was adopted while still active. Re-check the complete run
      // inventory on a later wake/redrive so a terminal failure becomes a
      // bounded retry (or an explicit block) instead of stranding the claim as
      // permanently committed. A still-active or successful run is idempotently
      // re-adopted by the same identity.
      return { action: 'RECONCILE', reason: 'committed dispatch needs terminal run verification',
        analysis_id: analysisId(state), run_id: state.dispatch_run?.run_id ?? null };
    }
    return { action: 'WAIT', reason: 'dispatch already committed', analysis_id: analysisId(state),
      run_id: state.dispatch_run?.run_id ?? null };
  }
  if (intent === 'dispatching') {
    return { action: 'RECONCILE', reason: 'durable dispatch attempt has no acknowledgment',
      analysis_id: analysisId(state) };
  }
  if (intent === 'reconcile') {
    return { action: 'RECONCILE', reason: 'ambiguous dispatch needs a run search', analysis_id: analysisId(state) };
  }
  if (state.status === 'retryable_failure') {
    if (attemptsOf(state) >= MAX_DISPATCH_ATTEMPTS && mode !== 'manual') {
      return { action: 'BLOCKED', reason: 'bounded analysis attempts exhausted',
        analysis_id: analysisId(state), attempts: attemptsOf(state) };
    }
    if (mode !== 'manual' && Date.parse(now) < leaseOf(state)) {
      return { action: 'WAIT', reason: 'analysis retry backoff', analysis_id: analysisId(state) };
    }
    return { action: 'DISPATCH', reason: 'retryable analysis failure', analysis_id: analysisId(state) };
  }
  if (state.status !== 'claimed' && state.status !== 'in_flight') {
    return { action: 'ERROR', reason: 'unsupported admission status: ' + state.status };
  }
  if (intent !== 'pending') {
    return { action: 'ERROR', reason: 'unsupported dispatch intent: ' + String(intent) };
  }
  if (attemptsOf(state) >= MAX_DISPATCH_ATTEMPTS && mode !== 'manual') {
    return { action: 'BLOCKED', reason: 'bounded analysis attempts exhausted',
      analysis_id: analysisId(state), attempts: attemptsOf(state) };
  }
  if (Date.parse(now) < leaseOf(state)) {
    // A fresh claim legitimately dispatches inside its admission lease. After a
    // prior attempt the live lease is a fence for a possibly-landed POST. Only
    // an explicitly authorized manual redrive of a *proven-local* failure may
    // bypass its backoff; ambiguous attempts always wait.
    if (attemptsOf(state) === 0) {
      return { action: 'DISPATCH', reason: 'pending durable claim', analysis_id: analysisId(state) };
    }
    if (mode === 'manual' && state.last_decision?.action === 'LOCAL_FAILURE_RETRYABLE') {
      return { action: 'DISPATCH', reason: 'manual redrive of a proven local failure',
        analysis_id: analysisId(state) };
    }
    return { action: 'WAIT', reason: 'dispatch attempt within the claim lease', analysis_id: analysisId(state) };
  }
  return { action: 'RECONCILE', reason: 'claim lease expired', analysis_id: analysisId(state) };
}

function assertInventory(inventory) {
  if (!inventory || inventory.kind !== 'e2e_failure_analysis_run_inventory' ||
      inventory.schema_version !== 1 || typeof inventory.complete !== 'boolean' ||
      !Array.isArray(inventory.runs)) {
    fail('validated analysis run inventory is required');
  }
}
function matchingRuns(inventory, analysisIdValue) {
  const expected = analysisTitle(analysisIdValue);
  return inventory.runs.filter((run) => run?.display_title === expected);
}
// Runs from earlier attempts carry the same analysis id because the epoch does
// not change on retry. They are history, not evidence about the current
// attempt, and must not turn a legitimate retry into a duplicate.
function previousAttemptRunIds(state) {
  const ids = new Set();
  for (const run of [state?.last_failed_run, state?.dispatch_run]) {
    if (Number.isSafeInteger(run?.run_id) && run.run_id > 0) ids.add(run.run_id);
  }
  return ids;
}
function committedRun(state) {
  const intent = state?.dispatch_intent?.status;
  if (intent !== 'committed' && intent !== 'acknowledged') return null;
  const run = state?.dispatch_run;
  if (!run || !Number.isSafeInteger(run.run_id) || run.run_id < 1) {
    fail('committed dispatch has no run identity');
  }
  return run;
}

// Reconcile an ambiguous/expired attempt against the authoritative run
// inventory. Completeness is part of the input contract: a partial, failed or
// truncated search never proves absence and can never authorize a POST.
export function reconcileFailureDispatch({ state, inventory, now = new Date().toISOString(), mode = 'wake' }) {
  if (!Number.isFinite(Date.parse(now))) fail('invalid clock');
  assertInventory(inventory);
  if (state?.status === 'issue_linked') {
    return { action: 'WAIT', reason: 'linked to an existing Bug', bug_issue: state.bug_issue ?? null };
  }
  if (state?.status === 'analyzed') return { action: 'WAIT', reason: 'analysis already recorded' };
  const analysisIdValue = analysisId(state);
  if (inventory.complete !== true) {
    return { action: 'BLOCKED', reason: 'analysis run inventory is incomplete: ' +
      String(inventory.reason ?? 'unknown'), analysis_id: analysisIdValue };
  }
  const committed = committedRun(state);
  let matches = matchingRuns(inventory, analysisIdValue);
  if (committed) {
    // A committed dispatch is verified against its exact recorded run, never a
    // same-title run from another attempt.
    matches = matches.filter((run) => run.id === committed.run_id);
    if (!matches.length) {
      return { action: 'BLOCKED', reason: 'committed analysis run is absent from the complete inventory',
        analysis_id: analysisIdValue, run_id: committed.run_id };
    }
    if (matches[0].attempt !== committed.run_attempt) {
      return { action: 'BLOCKED', reason: 'committed analysis run attempt changed',
        analysis_id: analysisIdValue, run_id: committed.run_id,
        expected_attempt: committed.run_attempt, observed_attempt: matches[0].attempt };
    }
  } else {
    const previous = previousAttemptRunIds(state);
    matches = matches.filter((run) => !previous.has(run.id));
    // An unacknowledged attempt cannot have created a run before its own
    // write-ahead POST. Excluding older same-title history keeps a recovered
    // run index from reading past attempts as an external duplicate, while a
    // genuinely concurrent or repeated run after the attempt still blocks.
    const attemptedAt = Date.parse(state?.dispatch_intent?.last_attempt?.at ?? '');
    if (Number.isFinite(attemptedAt)) {
      matches = matches.filter((run) => {
        const created = Date.parse(run.created_at ?? '');
        return !Number.isFinite(created) || created + ATTEMPT_BOUNDARY_SKEW_MS >= attemptedAt;
      });
    }
  }
  if (matches.length > 1) {
    return { action: 'BLOCKED', reason: 'duplicate downstream analysis runs exist',
      analysis_id: analysisIdValue,
      run_ids: matches.map((run) => run.id).sort((a, b) => a - b) };
  }
  if (matches.length === 1) {
    const run = matches[0];
    if (run.status !== 'completed') {
      return { action: 'ADOPT', reason: 'downstream analysis run already exists',
        analysis_id: analysisIdValue, run_id: run.id, run_attempt: run.attempt,
        run_status: run.status, run_conclusion: run.conclusion ?? null };
    }
    if (run.conclusion === 'success') {
      return { action: 'ADOPT', reason: 'completed successful analysis run already exists',
        analysis_id: analysisIdValue, run_id: run.id, run_attempt: run.attempt,
        run_status: run.status, run_conclusion: run.conclusion };
    }
    if (['cancelled', 'stale', 'skipped', 'action_required'].includes(run.conclusion)) {
      return { action: 'BLOCKED', reason: 'analysis run ended ' + String(run.conclusion),
        analysis_id: analysisIdValue, run_id: run.id, run_attempt: run.attempt,
        run_conclusion: run.conclusion };
    }
    if (attemptsOf(state) >= MAX_DISPATCH_ATTEMPTS && mode !== 'manual') {
      return { action: 'BLOCKED', reason: 'bounded analysis attempts exhausted after ' +
        String(run.conclusion), analysis_id: analysisIdValue, run_id: run.id,
        run_attempt: run.attempt, run_conclusion: run.conclusion };
    }
    return { action: 'RETRY', reason: 'analysis run ended ' + String(run.conclusion),
      analysis_id: analysisIdValue, run_id: run.id, run_attempt: run.attempt,
      run_conclusion: run.conclusion };
  }
  const lease = leaseOf(state);
  if (Date.parse(now) < lease) {
    // No run proves the original POST never landed, but the lease may still
    // cover an in-flight dispatch notification. Even an authorized manual
    // redrive never races an active ambiguity fence.
    return { action: 'WAIT', reason: 'ambiguous dispatch within the claim lease' };
  }
  return { action: 'DISPATCH', reason: 'no downstream run in a complete inventory',
    analysis_id: analysisIdValue };
}

// Build the bounded request the read-only analysis Agent receives. Evidence is
// the trusted sanitized signature, never raw logs, trace text or Issue prose.
export function buildAnalysisRequest({ state, observation }) {
  if (!state || typeof state !== 'object') fail('admission state is required');
  if (!observation || observation.kind !== 'e2e_failure_admission_observation' ||
      observation.fingerprint !== state.fingerprint) fail('observation does not match the claim');
  const source = observation.source;
  if (!source || source.repository !== REPO ||
      source.workflow_path !== '.github/workflows/e2e-full-regression.yml') {
    fail('observation is not from the trusted Full Regression workflow');
  }
  const branch = String(source.branch ?? '');
  const environment = /^[a-z][a-z0-9-]{0,62}$/.test(branch) ? branch : 'main';
  const failed = [];
  const evidence = [];
  for (const item of observation.failure_signatures ?? []) {
    if (!item || typeof item.test_id !== 'string') fail('invalid failure signature');
    failed.push({ id: item.test_id, kind: String(item.kind || 'unknown') });
    if (item.actionable === true && item.signature) {
      const signature = item.signature;
      evidence.push({
        type: 'log',
        ref: 'signature:' + item.test_id,
        excerpt: 'kind=' + item.kind + '; code=' + String(signature.assertion_code ?? '') +
          '; frame=' + String(signature.stable_frame ?? '') +
          '; invariant=' + String(signature.affected_invariant ?? ''),
      });
    }
  }
  if (!failed.length) fail('no failed tests to analyse');
  return {
    source: {
      repository: REPO,
      workflow_name: 'E2E / Full Regression',
      run_id: source.run_id,
      run_attempt: source.run_attempt,
      target_sha: source.target_sha,
      environment_id: environment,
      completed_at: source.completed_at,
    },
    fingerprint: state.fingerprint,
    failed_tests: failed.slice(0, 64),
    evidence: evidence.slice(0, 8),
    candidate_issues: [],
  };
}

function selfTest() {
  const fingerprint = 'e2e1:' + 'a'.repeat(64);
  const claimed = {
    schema_version: 1, kind: 'e2e_failure_admission_state', fingerprint,
    version: 1, epoch: 1, status: 'claimed', analysis_id: 'a'.repeat(64) + ':1',
    lease_expires_at: '2026-10-25T10:15:00Z',
    dispatch_intent: { id: 'a'.repeat(64) + ':1', status: 'pending' },
  };
  const now = '2026-10-25T10:00:00Z';
  assert.deepEqual(planFailureDispatch({ state: claimed, now }).action, 'DISPATCH');
  assert.equal(planFailureDispatch({ state: { ...claimed, lease_expires_at: '2026-10-25T09:59:59Z' }, now }).action,
    'RECONCILE');
  assert.equal(planFailureDispatch({ state: { ...claimed, status: 'in_flight',
    dispatch_intent: { ...claimed.dispatch_intent, status: 'committed' },
    dispatch_run: { run_id: 77, run_attempt: 1 } }, now }).action, 'RECONCILE',
  'an adopted in-flight run must be terminally re-verified on a later wake');
  assert.equal(planFailureDispatch({ state: { ...claimed, status: 'issue_linked' }, now }).action, 'WAIT');
  assert.equal(planFailureDispatch({ state: { ...claimed, status: 'analyzed' }, now }).action, 'WAIT');
  assert.equal(planFailureDispatch({ state: { ...claimed, status: 'mystery' }, now }).action, 'ERROR');
  assert.equal(planFailureDispatch({ state: { ...claimed,
    dispatch_intent: { ...claimed.dispatch_intent, status: 'reconcile' } }, now }).action, 'RECONCILE');
  // A write-ahead attempt without an acknowledgment may have landed; a live
  // lease waits, an expired lease reconciles.
  const attempted = { ...claimed,
    dispatch_intent: { ...claimed.dispatch_intent, status: 'dispatching', attempts: 1 } };
  assert.equal(planFailureDispatch({ state: attempted, now }).action, 'RECONCILE');
  const localFailure = { ...claimed,
    dispatch_intent: { ...claimed.dispatch_intent, status: 'pending', attempts: 1 },
    lease_expires_at: '2026-10-25T10:05:00Z' };
  assert.equal(planFailureDispatch({ state: localFailure, now }).action, 'WAIT');
  assert.equal(planFailureDispatch({ state: localFailure, now: '2026-10-25T10:06:00Z' }).action,
    'RECONCILE');
  assert.equal(planFailureDispatch({ state: localFailure, now, mode: 'manual' }).action,
    'WAIT', 'a pending attempt without a proven-local decision is still an ambiguity fence');
  assert.equal(planFailureDispatch({ state: { ...localFailure,
    last_decision: { action: 'LOCAL_FAILURE_RETRYABLE', reason: 'local gh failure',
      at: '2026-10-25T10:00:00Z' } }, now, mode: 'manual' }).action,
  'DISPATCH', 'manual redrive may bypass a proven-local failure backoff');
  const retryable = { ...claimed, status: 'retryable_failure',
    dispatch_intent: { ...claimed.dispatch_intent, status: 'pending', attempts: 1 },
    lease_expires_at: '2026-10-25T10:05:00Z' };
  assert.equal(planFailureDispatch({ state: retryable, now }).action, 'WAIT');
  assert.equal(planFailureDispatch({ state: retryable, now: '2026-10-25T10:06:00Z' }).action,
    'DISPATCH');
  assert.equal(planFailureDispatch({ state: retryable, now, mode: 'manual' }).action, 'DISPATCH');
  const exhausted = { ...retryable, dispatch_intent: { ...retryable.dispatch_intent, attempts: 3 } };
  assert.equal(planFailureDispatch({ state: exhausted, now: '2026-10-25T10:06:00Z' }).action,
    'BLOCKED');
  assert.equal(planFailureDispatch({ state: exhausted, now: '2026-10-25T10:06:00Z',
    mode: 'manual' }).action, 'DISPATCH');

  const inventory = (runs, complete = true) => ({
    schema_version: 1, kind: 'e2e_failure_analysis_run_inventory', complete,
    reason: complete ? 'fetched_all' : 'truncated', runs,
  });
  const analysisId = 'a'.repeat(64) + ':1';
  const run = (overrides = {}) => ({ id: 4242, attempt: 1, display_title: 'E2E Failure Analysis ' + analysisId,
    event: 'workflow_dispatch', status: 'in_progress', conclusion: null, head_branch: 'main', ...overrides });
  const reconciled = (state, runs, complete = true, extra = {}) => reconcileFailureDispatch({
    state, inventory: inventory(runs, complete), now: '2026-10-25T12:00:00Z', ...extra });
  assert.equal(reconciled(attempted, [run()]).action, 'ADOPT');
  assert.equal(reconciled(attempted, [run({ status: 'completed', conclusion: 'success' })]).action,
    'ADOPT');
  assert.equal(reconciled(attempted, [run({ status: 'completed', conclusion: 'failure' })]).action,
    'RETRY');
  assert.equal(reconciled(attempted, [run({ status: 'completed', conclusion: 'cancelled' })]).action,
    'BLOCKED');
  assert.equal(reconciled(attempted, [run(), run({ id: 4243 })]).action, 'BLOCKED');
  assert.equal(reconciled(attempted, [], false).action, 'BLOCKED');
  assert.equal(reconciled(attempted, []).action, 'DISPATCH');
  assert.equal(reconciled(attempted, [], true, { now: '2026-10-25T09:00:00Z' }).action, 'WAIT');
  assert.equal(reconciled({ ...attempted, status: 'retryable_failure',
    dispatch_intent: { ...attempted.dispatch_intent, attempts: 3 } },
  [run({ status: 'completed', conclusion: 'failure' })]).action, 'BLOCKED');
  // A retry keeps the analysis id, so the previous failed run still matches the
  // title. A new attempt must exclude that history, while a committed run is
  // verified by its exact recorded identity.
  const retryAttempt = { ...retryable,
    dispatch_intent: { ...retryable.dispatch_intent, status: 'dispatching', attempts: 2 },
    dispatch_run: null, last_failed_run: { run_id: 4242, run_attempt: 1 } };
  assert.equal(reconciled(retryAttempt, [run({ status: 'completed', conclusion: 'failure' }),
    run({ id: 4343 })]).action, 'ADOPT');
  assert.equal(reconciled(retryAttempt, [run({ status: 'completed', conclusion: 'failure' }),
    run({ id: 4343, status: 'completed', conclusion: 'failure' })]).action, 'RETRY');
  assert.equal(reconciled(retryAttempt, [run({ status: 'completed', conclusion: 'failure' })]).action,
    'DISPATCH', 'only the prior failed run remains; the current attempt is absent');
  assert.equal(reconciled(retryAttempt, [run({ status: 'completed', conclusion: 'failure' }),
    run({ id: 4343 }), run({ id: 4344 })]).action, 'BLOCKED',
  'duplicate current-attempt runs still block');
  // A late observation may have rebuilt history, or a recovered index may show
  // earlier attempts under the same title. Runs created before this attempt's
  // write-ahead POST cannot be its effect and must not read as duplicates.
  const boundaryAttempt = { ...retryAttempt,
    last_failed_run: null,
    dispatch_intent: { ...retryAttempt.dispatch_intent, attempts: 1,
      last_attempt: { at: '2026-10-25T12:00:00Z' } } };
  const oldRun = run({ id: 4242, status: 'completed', conclusion: 'failure',
    created_at: '2026-10-25T11:00:00Z' });
  const currentRun = run({ id: 4343, status: 'completed', conclusion: 'success',
    created_at: '2026-10-25T12:00:30Z' });
  assert.equal(reconciled(boundaryAttempt, [oldRun, currentRun]).action, 'ADOPT');
  assert.equal(reconciled(boundaryAttempt, [oldRun, currentRun, run({ id: 4344,
    status: 'completed', conclusion: 'success', created_at: '2026-10-25T12:01:00Z' })]).action,
  'BLOCKED', 'two runs created after the attempt boundary still block');
  assert.equal(reconciled(boundaryAttempt, [oldRun]).action, 'DISPATCH',
    'an expired attempt with no run at/after its boundary may dispatch a fresh attempt');
  const committedState = { ...claimed, status: 'in_flight',
    dispatch_intent: { ...claimed.dispatch_intent, status: 'committed', attempts: 2 },
    dispatch_run: { run_id: 4343, run_attempt: 1 },
    last_failed_run: { run_id: 4242, run_attempt: 1 } };
  assert.equal(reconciled(committedState, [run({ status: 'completed', conclusion: 'failure' }),
    run({ id: 4343, status: 'completed', conclusion: 'success' })]).action, 'ADOPT',
  'the committed run is verified by exact id even when an older failed run shares the title');
  assert.equal(reconciled(committedState, [run({ status: 'completed', conclusion: 'failure' })]).action,
    'BLOCKED', 'a committed run absent from a complete inventory is not replaced by an older run');
  assert.equal(reconciled(committedState, [run({ id: 4343, attempt: 2, status: 'in_progress' })]).action,
    'BLOCKED', 'a changed committed run attempt needs explicit verification');

  const observation = {
    schema_version: 1, kind: 'e2e_failure_admission_observation',
    source: { repository: 'BestNathan/nession',
      workflow_path: '.github/workflows/e2e-full-regression.yml', event: 'schedule',
      branch: 'main', conclusion: 'failure', run_id: 40170599831, run_attempt: 1,
      target_sha: '1'.repeat(40), completed_at: '2026-10-25T06:51:28Z' },
    artifact: { id: 1, digest: 'sha256:' + 'b'.repeat(64) },
    fingerprint,
    classification: 'candidate_test_failure',
    result_ids: ['terminal-attach'],
    failure_signatures: [{ test_id: 'terminal-attach', kind: 'assertion_failed', actionable: true,
      signature: { assertion_code: 'playwright_unexpected',
        stable_frame: 'web/src/terminal/Terminal.spec.ts:42',
        affected_invariant: 'terminal-attach', environment_specific: false } }],
  };
  const request = buildAnalysisRequest({ state: claimed, observation });
  assert.equal(request.fingerprint, fingerprint);
  assert.equal(request.source.run_id, 40170599831);
  assert.equal(request.source.environment_id, 'main');
  assert.deepEqual(request.failed_tests, [{ id: 'terminal-attach', kind: 'assertion_failed' }]);
  assert.equal(request.evidence.length, 1);
  assert.match(request.evidence[0].excerpt, /frame=web\/src\/terminal\/Terminal\.spec\.ts:42/);
  assert.throws(() => buildAnalysisRequest({ state: claimed,
    observation: { ...observation, fingerprint: 'e2e1:' + 'c'.repeat(64) } }), /does not match/);
  assert.throws(() => buildAnalysisRequest({ state: claimed,
    observation: { ...observation, failure_signatures: [] } }), /no failed tests/);
  console.log('e2e failure dispatch policy: claim, lease, reconcile, retry and bounded request fixtures passed');
}

if (process.argv[1] && import.meta.url === new URL('file://' + process.argv[1]).href) {
  if (process.argv[2] === 'self-test') selfTest();
  else throw new Error('usage: e2e-failure-dispatch.mjs self-test');
}
