#!/usr/bin/env node
// #2327: trusted-store CLI for the E2E failure dispatch outbox. It reads the
// durable admission projection, plans the bounded Agent request, records the
// write-ahead attempt/acknowledgment and reconciles an ambiguous POST against a
// complete downstream run inventory. It performs no dispatch itself (the
// trusted outbox executes the POST).
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  markFailureAnalysisRetryable, markFailureDispatchAmbiguous, markFailureDispatchAttempt,
  markFailureDispatchLocalFailure, readFailureAdmission, readFailureObservation,
  recordE2EFailureObservation, recordFailureDispatchBlocked, recordFailureDispatchCommitted,
  recordFailureExistingBugLink,
} from './lib/agent/orchestration/e2e-failure-ledger.mjs';
import {
  buildAnalysisRequest, planFailureDispatch, reconcileFailureDispatch,
} from './lib/agent/orchestration/e2e-failure-dispatch.mjs';

function fail(message) { throw new Error('e2e failure analysis dispatch: ' + message); }
function requestFor(store, fingerprint, state) {
  const latest = state?.latest_observation;
  if (!latest) fail('claimed fingerprint has no observation identity');
  const observation = readFailureObservation(store, fingerprint, latest.run_id, latest.run_attempt);
  return buildAnalysisRequest({ state, observation });
}
function nowOf(value) {
  const now = value ?? new Date().toISOString();
  if (!Number.isFinite(Date.parse(now))) fail('invalid clock');
  return now;
}

export function plan({ store, fingerprint, now = new Date().toISOString(), mode = 'wake' }) {
  const admission = readFailureAdmission(store, fingerprint);
  const decision = planFailureDispatch({ state: admission.state, now, mode });
  if (!['DISPATCH', 'RECONCILE'].includes(decision.action)) {
    return { ...decision, fingerprint, state_version: admission.version };
  }
  const request = requestFor(store, fingerprint, admission.state);
  return { ...decision, fingerprint, state_version: admission.version, request };
}

export function reconcile({ store, fingerprint, inventory, now = new Date().toISOString(), mode = 'wake' }) {
  const admission = readFailureAdmission(store, fingerprint);
  const planned = planFailureDispatch({ state: admission.state, now, mode });
  let decision = planned.action === 'RECONCILE'
    ? reconcileFailureDispatch({ state: admission.state, inventory, now, mode })
    : planned;
  if (decision.action === 'DISPATCH') {
    decision = { ...decision, request: requestFor(store, fingerprint, admission.state) };
  }
  return { ...decision, fingerprint, state_version: admission.version };
}

export function attempt({ store, fingerprint, wakeRunId, wakeAttempt = 1,
  reason = 'pending durable claim', mode = 'wake', now = new Date().toISOString() }) {
  const receipt = markFailureDispatchAttempt(store, fingerprint, {
    now: nowOf(now), wakeRunId, wakeAttempt, reason, mode,
  });
  return { action: 'ATTEMPT_RECORDED', fingerprint, analysis_id: receipt.state.analysis_id,
    state_version: receipt.version, attempts: receipt.state.dispatch_intent.attempts };
}

export function ambiguous({ store, fingerprint, wakeRunId, wakeAttempt = 1,
  reason = 'dispatch outcome is uncertain', mode = 'wake', now = new Date().toISOString() }) {
  const receipt = markFailureDispatchAmbiguous(store, fingerprint, {
    now: nowOf(now), wakeRunId, wakeAttempt, reason, mode,
  });
  return { action: 'RECONCILE_REQUIRED', fingerprint, analysis_id: receipt.state.analysis_id,
    state_version: receipt.version, replayed: receipt.replayed === true };
}

export function localFailure({ store, fingerprint, wakeRunId, wakeAttempt = 1,
  reason, mode = 'wake', now = new Date().toISOString() }) {
  const receipt = markFailureDispatchLocalFailure(store, fingerprint, {
    now: nowOf(now), wakeRunId, wakeAttempt, reason, mode,
  });
  return { action: 'LOCAL_FAILURE_RETRYABLE', fingerprint, analysis_id: receipt.state.analysis_id,
    state_version: receipt.version, next_eligible_at: receipt.state.lease_expires_at };
}

export function retryable({ store, fingerprint, wakeRunId, wakeAttempt = 1,
  reason, runId, runAttempt, mode = 'wake', now = new Date().toISOString() }) {
  const receipt = markFailureAnalysisRetryable(store, fingerprint, {
    now: nowOf(now), wakeRunId, wakeAttempt, reason, runId, runAttempt, mode,
  });
  return { action: 'ANALYSIS_RETRYABLE', fingerprint, analysis_id: receipt.state.analysis_id,
    state_version: receipt.version, next_eligible_at: receipt.state.lease_expires_at };
}

export function linkBug({ store, fingerprint, wakeRunId, wakeAttempt = 1,
  bugIssue, reason = 'verified existing Bug', mode = 'wake', now = new Date().toISOString() }) {
  const receipt = recordFailureExistingBugLink(store, fingerprint, {
    now: nowOf(now), wakeRunId, wakeAttempt, bugIssue, reason, mode,
  });
  return { action: 'EXISTING_BUG_LINKED', fingerprint, analysis_id: receipt.state.analysis_id,
    state_version: receipt.version, bug_issue: bugIssue };
}

export function blocked({ store, fingerprint, wakeRunId, wakeAttempt = 1,
  reason, mode = 'wake', now = new Date().toISOString(), nextEligibleAt = null }) {
  const receipt = recordFailureDispatchBlocked(store, fingerprint, {
    now: nowOf(now), wakeRunId, wakeAttempt, reason, mode, nextEligibleAt,
  });
  return { action: 'BLOCKED', fingerprint, state_version: receipt.version,
    replayed: receipt.replayed === true };
}

export function record({ store, fingerprint, runId, runAttempt, wakeRunId,
  wakeAttempt = 1, mode = 'wake', now = new Date().toISOString() }) {
  const receipt = recordFailureDispatchCommitted(store, fingerprint, {
    now: nowOf(now), runId, runAttempt, wakeRunId, wakeAttempt, mode,
  });
  return { action: 'COMMITTED', fingerprint, analysis_id: receipt.state.analysis_id,
    state_version: receipt.version, run_id: runId, run_attempt: runAttempt,
    replayed: receipt.replayed === true };
}

// Read-only projection over every fingerprint head in the Store. It never
// mutates state and never dispatches; it is the audit/inventory surface used
// before and after a bounded recovery.
export function inventory({ store, now = new Date().toISOString() }) {
  const nowValue = nowOf(now);
  const root = path.join(store, 'e2e-failures');
  const entries = [];
  if (fs.existsSync(root)) {
    for (const name of fs.readdirSync(root).sort()) {
      if (!/^[a-f0-9]{64}$/.test(name)) continue;
      const headPath = path.join(root, name, 'head.json');
      if (!fs.existsSync(headPath)) continue;
      const head = JSON.parse(fs.readFileSync(headPath, 'utf8'));
      const state = JSON.parse(fs.readFileSync(path.join(store, head.path), 'utf8'));
      const fingerprint = 'e2e1:' + name;
      const decision = planFailureDispatch({ state, now: nowValue });
      entries.push({
        fingerprint,
        analysis_id: state.analysis_id,
        head_version: head.version,
        status: state.status,
        epoch: state.epoch,
        lease_expires_at: state.lease_expires_at,
        lease_expired: Date.parse(nowValue) >= Date.parse(state.lease_expires_at),
        dispatch_intent: state.dispatch_intent?.status ?? null,
        attempts: Number.isSafeInteger(state.dispatch_intent?.attempts)
          ? state.dispatch_intent.attempts : 0,
        dispatch_run: state.dispatch_run ?? null,
        bug_issue: state.bug_issue ?? null,
        latest_observation: state.latest_observation ?? null,
        last_decision: state.last_decision ?? null,
        decision: { action: decision.action, reason: decision.reason },
      });
    }
  }
  return { schema_version: 1, kind: 'e2e_failure_dispatch_inventory',
    generated_at: nowValue, entries };
}

function selfTest() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'e2e-failure-dispatch-'));
  try {
    const observation = {
      authenticated: true,
      source: { repository: 'BestNathan/nession',
        workflow_path: '.github/workflows/e2e-full-regression.yml', event: 'schedule',
        branch: 'main', conclusion: 'failure', run_id: 40170599831, run_attempt: 1,
        target_sha: '1'.repeat(40), completed_at: '2026-10-25T06:51:28Z',
        acceptance_record_path: 'runs/' + '1'.repeat(40) + '/full-regression/40170599831-1.json' },
      artifact: { id: 123, digest: 'sha256:' + 'b'.repeat(64) },
      classification: 'candidate_test_failure',
      results: [{ test_id: 'terminal-attach', kind: 'assertion_failed', actionable: true,
        assertion_code: 'playwright_unexpected',
        stable_frame: 'web/src/terminal/Terminal.spec.ts:42',
        affected_invariant: 'terminal-attach', environment_specific: false }],
    };
    const now = '2026-10-25T10:00:00Z';
    const recorded = recordE2EFailureObservation(root, observation, { now });
    assert.equal(recorded.status, 'ANALYSIS_CLAIMED');
    const fingerprint = recorded.fingerprint;
    const first = plan({ store: root, fingerprint, now });
    assert.equal(first.action, 'DISPATCH');
    assert.equal(first.request.source.run_id, 40170599831);
    assert.equal(first.request.failed_tests[0].id, 'terminal-attach');
    const inventoryOf = (runs, complete = true) => ({
      schema_version: 1, kind: 'e2e_failure_analysis_run_inventory',
      complete, reason: complete ? 'fetched_all' : 'truncated', runs,
    });
    const analysisTitle = 'E2E Failure Analysis ' + first.analysis_id;
    const run = (overrides = {}) => ({ id: 4242, attempt: 1, display_title: analysisTitle,
      event: 'workflow_dispatch', status: 'in_progress', conclusion: null,
      head_branch: 'main', path: '.github/workflows/agent-e2e-failure-analysis.yml',
      repository: 'BestNathan/nession', ...overrides });
    const adopted = reconcile({ store: root, fingerprint,
      inventory: inventoryOf([run()]), now: '2026-10-25T12:00:00Z' });
    assert.equal(adopted.action, 'ADOPT');
    assert.equal(adopted.run_id, 4242);
    // A fresh pending claim is a dispatch decision, not a reconcile one.
    assert.equal(reconcile({ store: root, fingerprint, inventory: inventoryOf([]), now }).action,
      'DISPATCH');
    // A complete inventory with no run and an expired lease retries; a partial
    // inventory never does.
    assert.equal(reconcile({ store: root, fingerprint,
      inventory: inventoryOf([], false), now: '2026-10-25T12:00:00Z' }).action, 'BLOCKED');
    const attempted = attempt({ store: root, fingerprint, wakeRunId: 900, now });
    assert.equal(attempted.action, 'ATTEMPT_RECORDED');
    assert.equal(plan({ store: root, fingerprint, now }).action, 'RECONCILE');
    const ambiguousResult = ambiguous({ store: root, fingerprint, wakeRunId: 900, now });
    assert.equal(ambiguousResult.action, 'RECONCILE_REQUIRED');
    assert.equal(plan({ store: root, fingerprint, now }).action, 'RECONCILE');
    assert.equal(reconcile({ store: root, fingerprint, inventory: inventoryOf([]),
      now: '2026-10-25T10:30:00Z' }).action, 'WAIT');
    assert.equal(reconcile({ store: root, fingerprint, inventory: inventoryOf([]),
      now: '2026-10-25T12:00:00Z' }).action, 'DISPATCH');
    assert.equal(reconcile({ store: root, fingerprint,
      inventory: inventoryOf([run({ status: 'completed', conclusion: 'success' })]),
      now: '2026-10-25T12:00:00Z' }).action, 'ADOPT');
    assert.equal(reconcile({ store: root, fingerprint,
      inventory: inventoryOf([run({ status: 'completed', conclusion: 'failure' })]),
      now: '2026-10-25T12:00:00Z' }).action, 'RETRY');
    const committed = record({ store: root, fingerprint,
      runId: 4242, runAttempt: 1, wakeRunId: 901, now });
    assert.equal(committed.action, 'COMMITTED');
    assert.equal(plan({ store: root, fingerprint, now }).action, 'RECONCILE');
    assert.equal(reconcile({ store: root, fingerprint,
      inventory: inventoryOf([run({ status: 'completed', conclusion: 'success' })]), now }).action,
    'ADOPT', 'a committed successful run is re-adopted idempotently');
    assert.equal(reconcile({ store: root, fingerprint,
      inventory: inventoryOf([run({ status: 'completed', conclusion: 'failure' })]), now }).action,
    'RETRY', 'a committed run that failed later becomes a bounded retry');
    assert.throws(() => record({ store: root, fingerprint, runId: 4243, runAttempt: 1,
      wakeRunId: 902, now }), /already committed/);
    const retry = retryable({ store: root, fingerprint, wakeRunId: 903,
      reason: 'analysis run ended failure', runId: 4242, runAttempt: 1,
      now: '2026-10-25T12:01:00Z' });
    assert.equal(retry.action, 'ANALYSIS_RETRYABLE');
    assert.equal(plan({ store: root, fingerprint, now: '2026-10-25T12:02:00Z' }).action, 'WAIT');
    assert.equal(plan({ store: root, fingerprint, now: '2026-10-25T13:00:00Z' }).action, 'DISPATCH');

    const otherObservation = { ...observation,
      source: { ...observation.source, run_id: 40170599832, completed_at: '2026-10-25T07:51:28Z' },
      results: [{ ...observation.results[0], test_id: 'session-lifecycle',
        assertion_code: 'unexpected session transition',
        stable_frame: 'web/src/session/Lifecycle.spec.ts:18',
        affected_invariant: 'session-lifecycle' }] };
    const other = recordE2EFailureObservation(root, otherObservation,
      { now: '2026-10-25T10:00:00Z' });
    const linked = linkBug({ store: root, fingerprint: other.fingerprint,
      wakeRunId: 904, bugIssue: 77, now });
    assert.equal(linked.action, 'EXISTING_BUG_LINKED');
    assert.equal(plan({ store: root, fingerprint: other.fingerprint, now }).action, 'WAIT');

    const thirdObservation = { ...observation,
      source: { ...observation.source, run_id: 40170599833, completed_at: '2026-10-25T07:51:28Z' },
      results: [{ ...observation.results[0], test_id: 'terminal-input',
        assertion_code: 'unexpected terminal input echo',
        stable_frame: 'web/src/terminal/Input.spec.ts:31',
        affected_invariant: 'terminal-input' }] };
    const third = recordE2EFailureObservation(root, thirdObservation,
      { now: '2026-10-25T10:00:00Z' });
    attempt({ store: root, fingerprint: third.fingerprint, wakeRunId: 905, now });
    const local = localFailure({ store: root, fingerprint: third.fingerprint,
      wakeRunId: 905, reason: 'local pre-POST invocation failed', now });
    assert.equal(local.action, 'LOCAL_FAILURE_RETRYABLE');
    const inventoryEntries = inventory({ store: root, now }).entries;
    assert.equal(inventoryEntries.length, 3);
    assert.ok(inventoryEntries.some((entry) => entry.last_decision?.action === 'LOCAL_FAILURE_RETRYABLE'));
    assert.ok(inventoryEntries.every((entry) => typeof entry.head_version === 'number'));
    console.log('e2e failure analysis dispatch CLI self-test: passed');
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}

function parseFlags(args) {
  const flags = {};
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index];
    if (!arg.startsWith('--')) fail('unexpected argument: ' + arg);
    const name = arg.slice(2);
    const value = args[index + 1];
    if (value === undefined || value.startsWith('--')) fail('missing value for --' + name);
    flags[name] = value;
    index += 1;
  }
  return flags;
}

function main() {
  const [command, ...args] = process.argv.slice(2);
  if (command === 'self-test') return selfTest();
  if (command === 'plan') {
    const [store, fingerprint, out, ...rest] = args;
    if (!store || !fingerprint || !out) fail('usage: plan STORE FINGERPRINT OUT [--now ISO] [--mode wake|manual]');
    const flags = parseFlags(rest);
    fs.writeFileSync(out, JSON.stringify(plan({ store, fingerprint,
      now: flags.now ?? new Date().toISOString(), mode: flags.mode ?? 'wake' }), null, 2) + '\n');
    return;
  }
  if (command === 'reconcile') {
    const [store, fingerprint, inventoryFile, out, ...rest] = args;
    if (!store || !fingerprint || !inventoryFile || !out) {
      fail('usage: reconcile STORE FINGERPRINT INVENTORY OUT [--now ISO] [--mode wake|manual]');
    }
    const flags = parseFlags(rest);
    const inventoryValue = JSON.parse(fs.readFileSync(inventoryFile, 'utf8'));
    fs.writeFileSync(out, JSON.stringify(reconcile({ store, fingerprint, inventory: inventoryValue,
      now: flags.now ?? new Date().toISOString(), mode: flags.mode ?? 'wake' }), null, 2) + '\n');
    return;
  }
  const [store, fingerprint, ...rest] = args;
  if (!store || !fingerprint) fail('usage: ' + command + ' STORE FINGERPRINT --flags');
  const flags = parseFlags(rest);
  const wakeRunId = Number(flags['wake-run-id']);
  const wakeAttempt = flags['wake-attempt'] === undefined ? 1 : Number(flags['wake-attempt']);
  const now = flags.now ?? new Date().toISOString();
  if (command === 'attempt') {
    process.stdout.write(JSON.stringify(attempt({ store, fingerprint, wakeRunId, wakeAttempt,
      reason: flags.reason, mode: flags.mode, now })) + '\n');
    return;
  }
  if (command === 'ambiguous') {
    process.stdout.write(JSON.stringify(ambiguous({ store, fingerprint, wakeRunId, wakeAttempt,
      reason: flags.reason, mode: flags.mode, now })) + '\n');
    return;
  }
  if (command === 'local-failure') {
    process.stdout.write(JSON.stringify(localFailure({ store, fingerprint, wakeRunId, wakeAttempt,
      reason: flags.reason, mode: flags.mode, now })) + '\n');
    return;
  }
  if (command === 'retryable') {
    process.stdout.write(JSON.stringify(retryable({ store, fingerprint, wakeRunId, wakeAttempt,
      reason: flags.reason, runId: Number(flags['run-id']), runAttempt: Number(flags['run-attempt']),
      now })) + '\n');
    return;
  }
  if (command === 'link-bug') {
    process.stdout.write(JSON.stringify(linkBug({ store, fingerprint, wakeRunId, wakeAttempt,
      bugIssue: Number(flags['bug-issue']), reason: flags.reason, mode: flags.mode, now })) + '\n');
    return;
  }
  if (command === 'blocked') {
    process.stdout.write(JSON.stringify(blocked({ store, fingerprint, wakeRunId, wakeAttempt,
      reason: flags.reason, mode: flags.mode, now,
      nextEligibleAt: flags['next-eligible-at'] ?? null })) + '\n');
    return;
  }
  if (command === 'record') {
    process.stdout.write(JSON.stringify(record({ store, fingerprint,
      runId: Number(flags['run-id']), runAttempt: Number(flags['run-attempt']),
      wakeRunId, wakeAttempt, now })) + '\n');
    return;
  }
  if (command === 'inventory') {
    const out = flags.out;
    if (!out) fail('usage: inventory STORE --out FILE [--now ISO]');
    fs.writeFileSync(out, JSON.stringify(inventory({ store, now }), null, 2) + '\n');
    return;
  }
  fail('unknown command: ' + command);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    main();
  } catch (error) {
    console.error('e2e-failure-analysis-dispatch: ' + (error instanceof Error ? error.message : String(error)));
    if (process.env.DEBUG) console.error(error instanceof Error ? error.stack : '');
    process.exitCode = 2;
  }
}
