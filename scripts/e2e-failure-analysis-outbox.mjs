#!/usr/bin/env node
// #2327: bounded outbox executor for authenticated E2E failure analysis.
// The workflow is only a router; this trusted script owns the durable
// write-ahead intent, the explicit `gh workflow run` POST, the bounded
// downstream observation, the durable acknowledgment and the safety blocks.
// It never edits the Store outside the existing ledger transitions, never
// creates a Bug (the publisher is the sole Bug writer) and never treats a
// partial run inventory as proof of absence.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

import { publish } from './run-store-cas-push.mjs';
import { inventoryFromPages } from './e2e-failure-analysis-run-inventory.mjs';
import {
  attempt, ambiguous, blocked, inventory as storeInventory, linkBug, localFailure,
  plan, reconcile, record, retryable,
} from './e2e-failure-analysis-dispatch.mjs';
import { readFailureAdmission, recordE2EFailureObservation } from './lib/agent/orchestration/e2e-failure-ledger.mjs';
import { analysisTitle } from './lib/agent/orchestration/e2e-failure-dispatch.mjs';
import { analysisMarker, existingBugDecision, fingerprintMarker, fingerprintLabel, mergeBugInventories } from './lib/agent/publisher/e2e-failure-bug.mjs';

const REPO = 'BestNathan/nession';
const REF = 'main';
const WORKFLOW_FILE = 'agent-e2e-failure-analysis.yml';
const STORE_REF = 'agent-store';
const DIGEST = /^[a-f0-9]{64}$/;
const ANALYSIS_ID = /^[a-f0-9]{64}:[1-9][0-9]*$/;
const PAGE_SIZE = 100;
const MAX_PAGES = 10;
const MAX_LIMIT = 64;
const LOCAL_PRE_POST = [
  'not a git repository', 'unknown flag', 'required flag', 'flag needs an argument',
  'invalid argument', 'must provide', 'usage: gh', 'accepts 0 arg',
];
function fail(message) { throw new Error('e2e failure analysis outbox: ' + message); }
function positive(value) { return Number.isSafeInteger(value) && value > 0; }
function redact(value) {
  return String(value ?? '')
    .replace(/gh[pousr]_[A-Za-z0-9_]+/g, '<redacted-token>')
    .replace(/github_pat_[A-Za-z0-9_]+/g, '<redacted-token>')
    .replace(/x-access-token:[^@\s]+/g, 'x-access-token:<redacted>')
    .replace(/\s+/g, ' ')
    .slice(0, 600);
}
function git(store, args, { allowFailure = false, input = undefined } = {}) {
  const result = spawnSync('git', ['-C', store, ...args], {
    encoding: 'utf8', maxBuffer: 16 * 1024 * 1024,
    env: { ...process.env, GIT_TERMINAL_PROMPT: '0', GIT_NO_REPLACE_OBJECTS: '1' },
    input,
  });
  if (result.error || result.status !== 0) {
    if (allowFailure) return null;
    fail('git ' + args[0] + ' failed');
  }
  return result.stdout.trim();
}
function gh(args) {
  const bin = process.env.GH_BIN || 'gh';
  const result = spawnSync(bin, args, {
    encoding: 'utf8', maxBuffer: 64 * 1024 * 1024,
    env: { ...process.env, GH_PROMPT_DISABLED: '1', GH_TOKEN: process.env.GH_TOKEN ?? '' },
  });
  if (result.error) {
    const error = new Error('gh invocation failed: ' + redact(result.error.message));
    error.stdout = '';
    error.stderr = '';
    throw error;
  }
  if (result.status !== 0) {
    const error = new Error('gh ' + args.slice(0, 2).join(' ') + ' failed with exit ' + result.status);
    error.stdout = result.stdout ?? '';
    error.stderr = result.stderr ?? '';
    throw error;
  }
  return result.stdout;
}
function ghJson(args) {
  const text = gh(args);
  try { return JSON.parse(text); } catch { fail('gh returned invalid JSON'); }
}
function sleep(ms) {
  if (ms <= 0) return;
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}
function parseFlags(args) {
  const flags = {};
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index];
    if (!arg.startsWith('--')) fail('unexpected argument: ' + arg);
    const name = arg.slice(2);
    const value = args[index + 1];
    if (value === undefined || value.startsWith('--')) fail('missing value for --' + name);
    if (Object.hasOwn(flags, name)) fail('duplicate flag --' + name);
    flags[name] = value;
    index += 1;
  }
  return flags;
}
function storeHead(store) { return git(store, ['rev-parse', 'HEAD']); }
function refreshStore(store) {
  git(store, ['fetch', '--no-tags', '--depth=1', 'origin', STORE_REF]);
  git(store, ['reset', '--hard', 'FETCH_HEAD']);
}
function persist(store, message) {
  try {
    git(store, ['add', '-A']);
    execFileSync(process.execPath,
      [path.join(path.dirname(fileURLToPath(import.meta.url)), 'run-store-integrity.mjs'),
        'staged', STORE_REF, store],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 16 * 1024 * 1024 });
    const staged = git(store, ['diff', '--cached', '--quiet'], { allowFailure: true });
    if (staged !== null) return { ok: true, commit: storeHead(store), replay: false };
    git(store, ['-c', 'user.name=nession-store-writer',
      '-c', 'user.email=nession-store-writer@users.noreply.github.com',
      'commit', '-m', message]);
    const receipt = publish(STORE_REF, store);
    return { ok: true, commit: receipt.commit_sha, replay: receipt.replayed === true };
  } catch (error) {
    return { ok: false, error: redact(error instanceof Error ? error.message : error) };
  }
}
function persistOrRefresh(store, message) {
  const result = persist(store, message);
  if (!result.ok) refreshStore(store);
  return result;
}

function fetchInventory(repo) {
  const pages = [];
  let fetchError = null;
  for (let page = 1; page <= MAX_PAGES; page += 1) {
    try {
      // The workflow is dispatched only with --ref main. Filtering at the API
      // keeps an unrelated feature-branch manual dispatch from making the
      // trusted-main inventory permanently invalid; validateAnalysisRun still
      // rejects any non-main record defensively.
      pages.push(ghJson(['api',
        `repos/${repo}/actions/workflows/${WORKFLOW_FILE}/runs?event=workflow_dispatch&branch=main&per_page=${PAGE_SIZE}&page=${page}`]));
    } catch (error) {
      fetchError = redact(error.stderr || error.message);
      break;
    }
    const fetched = pages.reduce((count, item) => count + (item.workflow_runs?.length ?? 0), 0);
    if (fetched >= (pages.at(-1).total_count ?? 0)) break;
    if ((pages.at(-1).workflow_runs?.length ?? 0) < PAGE_SIZE) break;
  }
  if (fetchError) {
    return { schema_version: 1, kind: 'e2e_failure_analysis_run_inventory',
      complete: false, reason: 'page_fetch_failed: ' + fetchError, runs: [], fetched: 0 };
  }
  return inventoryFromPages(pages);
}

function existingBug(repo, fingerprint, analysisId, boundIssue = null) {
  try {
    // Dual read: fixed source label plus the legacy hint. A durable binding
    // additionally requires direct exact-marker readback, even without labels.
    const collections = ['source:e2e', fingerprintLabel(fingerprint)].map(label => {
      const pages = ghJson(['api', `repos/${repo}/issues?state=all&labels=${encodeURIComponent(label)}&per_page=100`,
        '--paginate', '--slurp']);
      if (!Array.isArray(pages) || pages.length === 0 || !pages.every(Array.isArray)) {
        fail('incomplete existing Bug inventory');
      }
      return pages.flat();
    });
    if (boundIssue != null) {
      if (!Number.isSafeInteger(boundIssue) || boundIssue < 1) fail('invalid durable Bug binding');
      const direct = ghJson(['api', `repos/${repo}/issues/${boundIssue}`]);
      if (direct?.number !== boundIssue || direct.pull_request) fail('invalid bound Issue readback');
      collections.push([direct]);
    }
    let issues = mergeBugInventories(collections);
    // Labels are only discovery hints. In the absence of a match or durable
    // binding, enumerate the complete REST collection before concluding that
    // no prior issue exists (including an unlabelled historical issue).
    if (boundIssue == null && !issues.some(issue => issue.body.includes(fingerprintMarker(fingerprint)))) {
      const pages = ghJson(['api', `repos/${repo}/issues?state=all&per_page=100`, '--paginate', '--slurp']);
      if (!Array.isArray(pages) || pages.length === 0 || pages.length > 200 ||
          !pages.every(Array.isArray)) fail('incomplete full Bug inventory');
      const matching = pages.flat().filter(issue => !issue?.pull_request &&
        typeof issue?.body === 'string' && issue.body.includes(fingerprintMarker(fingerprint)));
      issues = mergeBugInventories([issues, matching]);
    }
    return existingBugDecision({ issues, fingerprint, analysisId, boundIssue });
  } catch (error) {
    return { action: 'BLOCKED', reason: 'existing Bug lookup failed: ' +
      redact(error.stderr || error.message) };
  }
}

function isLocalPrePost(error) {
  const text = (String(error.stderr ?? '') + ' ' + String(error.stdout ?? '')).toLowerCase();
  return LOCAL_PRE_POST.some((needle) => text.includes(needle));
}

function matchingRun(inventory, analysisId, excluded = new Set()) {
  if (!inventory || !Array.isArray(inventory.runs)) return [];
  const title = analysisTitle(analysisId);
  return inventory.runs.filter((run) => run.display_title === title && !excluded.has(run.id));
}

// A retry keeps the same analysis id, so the previous attempt's run still
// matches the title. It is history, not the run this attempt created.
function previousRunIds(state) {
  const ids = new Set();
  for (const run of [state?.last_failed_run, state?.dispatch_run]) {
    if (Number.isSafeInteger(run?.run_id) && run.run_id > 0) ids.add(run.run_id);
  }
  return ids;
}

export function runOutbox(options) {
  const {
    store, mode, repo, ref, admissionResult, fingerprint, reason, limit,
    wakeRunId, wakeAttempt, now, summaryOut, observeAttempts, observeDelayMs,
  } = options;
  if (!path.isAbsolute(store) || !fs.statSync(store).isDirectory()) fail('absolute existing Store checkout required');
  if (repo !== REPO) fail('untrusted repository');
  if (ref !== REF) fail('untrusted ref');
  if (!['inventory', 'ingest', 'redrive'].includes(mode)) fail('invalid mode');
  if (!positive(wakeRunId) || !positive(wakeAttempt)) fail('invalid wake run identity');
  if (!Number.isFinite(Date.parse(now))) fail('invalid clock');
  if (!Number.isSafeInteger(limit) || limit < 1 || limit > MAX_LIMIT) fail('invalid bound');
  if (mode === 'redrive' && (typeof reason !== 'string' || reason.trim().length < 8 ||
      reason.trim().length > 500)) fail('redrive requires a bounded authorization reason');
  const summary = {
    schema_version: 1, kind: 'e2e_failure_analysis_outbox_run', mode,
    generated_at: now, repo, ref, wake: { run_id: wakeRunId, attempt: wakeAttempt },
    store_head_before: storeHead(store), inventory: null, outcomes: [],
    deferred: 0, partial_failure: false,
  };
  const context = { store, repo, ref, mode, wakeRunId, wakeAttempt, now,
    observeAttempts, observeDelayMs, summary };
  const candidates = selectCandidates(options);
  summary.deferred = candidates.deferred;
  for (const candidate of candidates.fingerprints) {
    const outcome = processFingerprint(candidate, context);
    summary.outcomes.push(outcome);
  }
  summary.counts = summary.outcomes.reduce((counts, outcome) => {
    counts[outcome.result] = (counts[outcome.result] ?? 0) + 1;
    return counts;
  }, {});
  summary.partial_failure = summary.outcomes.some((outcome) =>
    ['ERROR', 'PERSIST_FAILED', 'LOCAL_FAILURE', 'DISPATCH_UNCERTAIN'].includes(outcome.result));
  summary.store_head_after = storeHead(store);
  if (summaryOut) fs.writeFileSync(summaryOut, JSON.stringify(summary, null, 2) + '\n');
  return summary;
}

function selectCandidates(options) {
  const { store, mode, admissionResult, fingerprint, limit, now, wakeRunId, wakeAttempt } = options;
  if (mode === 'inventory') {
    const result = storeInventory({ store, now });
    const entries = fingerprint
      ? result.entries.filter((entry) => entry.fingerprint === fingerprint)
      : result.entries;
    return { fingerprints: entries.map((entry) => entry.fingerprint), deferred: 0, entries };
  }
  if (mode === 'redrive') {
    if (fingerprint !== undefined) {
      if (!/^e2e1:[a-f0-9]{64}$/.test(fingerprint)) fail('invalid fingerprint');
      return { fingerprints: [fingerprint], deferred: 0 };
    }
    const entries = storeInventory({ store, now }).entries
      .filter((entry) => ['DISPATCH', 'RECONCILE'].includes(entry.decision.action))
      .sort((a, b) => Date.parse(a.lease_expires_at) - Date.parse(b.lease_expires_at));
    return { fingerprints: entries.slice(0, limit).map((entry) => entry.fingerprint),
      deferred: Math.max(0, entries.length - limit) };
  }
  if (!admissionResult) fail('ingest requires --admission-result');
  const batch = JSON.parse(fs.readFileSync(admissionResult, 'utf8'));
  if (batch?.kind !== 'e2e_failure_admission_batch' || !Array.isArray(batch.outcomes)) {
    fail('invalid admission result');
  }
  const seen = new Set();
  const selected = [];
  for (const outcome of batch.outcomes) {
    if (!['ANALYSIS_CLAIMED', 'ADMISSION_RECONCILE_REQUIRED'].includes(outcome?.status)) continue;
    if (!/^e2e1:[a-f0-9]{64}$/.test(outcome.fingerprint ?? '')) fail('invalid admission fingerprint');
    if (seen.has(outcome.fingerprint)) continue;
    seen.add(outcome.fingerprint);
    selected.push(outcome.fingerprint);
  }
  return { fingerprints: selected.slice(0, limit),
    deferred: Math.max(0, selected.length - limit) };
}

function candidateInventory(context) {
  if (!context.summary.inventory) {
    context.summary.inventory = fetchInventory(context.repo);
  }
  return context.summary.inventory;
}

function processFingerprint(fingerprintValue, context) {
  const { store, now, wakeRunId, wakeAttempt, mode, summary } = context;
  const dispatchMode = mode === 'redrive' ? 'manual' : 'wake';
  const base = { fingerprint: fingerprintValue };
  try {
    const admission = readFailureAdmission(store, fingerprintValue);
    if (!admission.state) return { ...base, result: 'NOOP', reason: 'unknown fingerprint admission' };
    if (admission.state.publication_intent) return {...base,result:'WAIT',reason:'durable CREATE intent requires publisher reconciliation'};
    const planned = plan({ store, fingerprint: fingerprintValue, now, mode: dispatchMode });
    base.analysis_id = admission.state.analysis_id;
    base.state_version = admission.version;
    base.planned_action = planned.action;
    if (planned.action === 'DISPATCH') return dispatchCandidate(fingerprintValue, planned, context, base, admission.state);
    if (planned.action === 'RECONCILE') {
      const runInventory = candidateInventory(context);
      summary.inventory = runInventory;
      const reconciled = reconcile({ store, fingerprint: fingerprintValue,
        inventory: runInventory, now, mode: dispatchMode });
      base.planned_action = reconciled.action;
      if (reconciled.action === 'DISPATCH') return dispatchCandidate(fingerprintValue, reconciled, context, base, admission.state);
      if (reconciled.action === 'ADOPT') return adoptCandidate(fingerprintValue, reconciled, context, base);
      if (reconciled.action === 'RETRY') {
        const receipt = retryable({ store, fingerprint: fingerprintValue, wakeRunId, wakeAttempt,
          reason: reconciled.reason, runId: reconciled.run_id, runAttempt: reconciled.run_attempt,
          mode: dispatchMode, now });
        const persisted = persistOrRefresh(store, `e2e: mark analysis retryable ${fingerprintValue} ${wakeRunId}`);
        if (!persisted.ok) return { ...base, result: 'PERSIST_FAILED', reason: persisted.error,
          next_eligible_at: receipt.next_eligible_at };
        return { ...base, result: 'RETRY_DEFERRED', reason: reconciled.reason,
          run_id: reconciled.run_id, run_attempt: reconciled.run_attempt,
          next_eligible_at: receipt.next_eligible_at };
      }
      if (reconciled.action === 'BLOCKED') return blockCandidate(fingerprintValue, reconciled.reason, context, base);
      return { ...base, result: reconciled.action === 'WAIT' ? 'WAIT' : 'NOOP',
        reason: reconciled.reason };
    }
    if (planned.action === 'BLOCKED') return blockCandidate(fingerprintValue, planned.reason, context, base);
    if (planned.action === 'WAIT') return { ...base, result: 'WAIT', reason: planned.reason };
    return { ...base, result: 'ERROR', reason: planned.reason };
  } catch (error) {
    return { ...base, result: 'ERROR', reason: redact(error instanceof Error ? error.message : error) };
  }
}

function blockCandidate(fingerprintValue, reason, context, base) {
  const { store, now, wakeRunId, wakeAttempt, mode } = context;
  const receipt = blocked({ store, fingerprint: fingerprintValue, wakeRunId, wakeAttempt,
    reason, mode: mode === 'redrive' ? 'manual' : 'wake', now });
  const persisted = persistOrRefresh(store, `e2e: record blocked failure dispatch ${fingerprintValue} ${wakeRunId}`);
  if (!persisted.ok) return { ...base, result: 'PERSIST_FAILED', reason: persisted.error };
  return { ...base, result: 'BLOCKED', reason };
}

function adoptCandidate(fingerprintValue, decision, context, base) {
  const { store, wakeRunId, wakeAttempt, mode, now } = context;
  const receipt = record({ store, fingerprint: fingerprintValue, runId: decision.run_id,
    runAttempt: decision.run_attempt, wakeRunId, wakeAttempt,
    mode: mode === 'redrive' ? 'manual' : 'wake', now });
  const persisted = persistOrRefresh(store, `e2e: adopt analysis run ${decision.run_id}/${decision.run_attempt} ${fingerprintValue}`);
  if (!persisted.ok) return { ...base, result: 'PERSIST_FAILED', reason: persisted.error,
    run_id: decision.run_id, run_attempt: decision.run_attempt };
  return { ...base, result: 'ADOPTED', reason: decision.reason,
    run_id: decision.run_id, run_attempt: decision.run_attempt,
    run_status: decision.run_status, run_conclusion: decision.run_conclusion ?? null,
    replayed: receipt.replayed === true };
}

function dispatchCandidate(fingerprintValue, decision, context, base, state) {
  const { store, repo, ref, wakeRunId, wakeAttempt, mode, now, observeAttempts, observeDelayMs } = context;
  const dispatchMode = mode === 'redrive' ? 'manual' : 'wake';
  const excludedRuns = previousRunIds(state);
  const expectedId = fingerprintValue.slice(5) + ':' + String(decision.analysis_id ?? '').split(':')[1];
  if (!decision.request || decision.request.fingerprint !== fingerprintValue ||
      !ANALYSIS_ID.test(decision.analysis_id ?? '') || decision.analysis_id !== expectedId) {
    // The request identity is re-validated by the analysis workflow; fail closed
    // here before any external effect.
    return { ...base, result: 'BLOCKED', reason: 'bounded analysis request does not match the claim' };
  }
  const bug = existingBug(repo, fingerprintValue, decision.analysis_id, state.bug_issue ?? state.prior_bug_issue ?? null);
  if (bug.action === 'BLOCKED') return blockCandidate(fingerprintValue, bug.reason, context, base);
  if (bug.action === 'LINK') {
    const receipt = linkBug({ store, fingerprint: fingerprintValue, wakeRunId, wakeAttempt,
      bugIssue: bug.bug_issue, mode: dispatchMode, now });
    const persisted = persistOrRefresh(store, `e2e: link existing Bug #${bug.bug_issue} ${fingerprintValue} ${wakeRunId}`);
    if (!persisted.ok) return { ...base, result: 'PERSIST_FAILED', reason: persisted.error };
    return { ...base, result: 'LINKED_EXISTING_BUG', reason: 'verified existing Bug suppressed the model call',
      bug_issue: bug.bug_issue, state_version: receipt.state_version };
  }
  if (bug.prior_bug_issue !== undefined) base.prior_bug_issue = bug.prior_bug_issue;
  // Write-ahead intent is durable BEFORE the POST. A failed persist means no
  // external effect and no dispatch.
  attempt({ store, fingerprint: fingerprintValue, wakeRunId, wakeAttempt,
    reason: mode === 'redrive' ? 'manual redrive' : 'intake claim', mode: dispatchMode, now });
  const attempted = persistOrRefresh(store,
    `e2e: record analysis dispatch attempt ${decision.analysis_id} ${wakeRunId}`);
  if (!attempted.ok) return { ...base, result: 'PERSIST_FAILED', reason: attempted.error };
  let post;
  try {
    gh(['workflow', 'run', WORKFLOW_FILE, '--repo', repo, '--ref', ref,
      '-f', 'analysis_id=' + decision.analysis_id,
      '-f', 'request_json=' + JSON.stringify(decision.request)]);
    post = { ok: true };
  } catch (error) {
    post = { ok: false, error };
  }
  if (!post.ok) {
    const detail = redact(post.error.stderr || post.error.message);
    const local = isLocalPrePost(post.error);
    const receipt = local
      ? localFailure({ store, fingerprint: fingerprintValue, wakeRunId, wakeAttempt,
        reason: 'local pre-POST invocation failed: ' + detail,
        mode: dispatchMode, now })
      : ambiguous({ store, fingerprint: fingerprintValue, wakeRunId, wakeAttempt,
        reason: 'dispatch outcome is uncertain: ' + detail,
        mode: dispatchMode, now });
    const persisted = persistOrRefresh(store,
      `e2e: record ${local ? 'local' : 'uncertain'} dispatch outcome ${fingerprintValue} ${wakeRunId}`);
    if (!persisted.ok) return { ...base, result: 'PERSIST_FAILED', reason: persisted.error };
    return { ...base, result: local ? 'LOCAL_FAILURE' : 'DISPATCH_UNCERTAIN',
      reason: detail, next_eligible_at: local ? receipt.next_eligible_at : undefined };
  }
  // Observe the exact downstream run for a bounded window. Presence is safe to
  // adopt even from a partial page; absence is not actionable here.
  let observed = null;
  let duplicate = null;
  for (let index = 0; index < Math.max(1, observeAttempts); index += 1) {
    if (index > 0) sleep(observeDelayMs);
    const runInventory = fetchInventory(repo);
    const matches = matchingRun(runInventory, decision.analysis_id, excludedRuns);
    if (matches.length === 1) { observed = matches[0]; break; }
    if (matches.length > 1) { duplicate = matches; break; }
  }
  if (duplicate) {
    return blockCandidate(fingerprintValue, 'duplicate downstream analysis runs exist',
      context, base);
  }
  if (observed) {
    if (observed.status === 'completed' && observed.conclusion !== 'success') {
      if (['cancelled', 'stale', 'skipped', 'action_required'].includes(observed.conclusion)) {
        return blockCandidate(fingerprintValue,
          'analysis run ended ' + String(observed.conclusion), context, base);
      }
      const receipt = retryable({ store, fingerprint: fingerprintValue, wakeRunId, wakeAttempt,
        reason: 'analysis run ended ' + String(observed.conclusion), runId: observed.id,
        runAttempt: observed.attempt, mode: dispatchMode, now });
      const persisted = persistOrRefresh(store,
        `e2e: mark observed failed analysis retryable ${fingerprintValue} ${wakeRunId}`);
      if (!persisted.ok) return { ...base, result: 'PERSIST_FAILED', reason: persisted.error };
      return { ...base, result: 'RETRY_DEFERRED', reason: receipt.reason,
        run_id: observed.id, run_attempt: observed.attempt,
        run_conclusion: observed.conclusion, next_eligible_at: receipt.next_eligible_at };
    }
    return adoptCandidate(fingerprintValue, { action: 'ADOPT', reason: 'downstream run observed',
      run_id: observed.id, run_attempt: observed.attempt, run_status: observed.status,
      run_conclusion: observed.conclusion }, context, base);
  }
  const receipt = ambiguous({ store, fingerprint: fingerprintValue, wakeRunId, wakeAttempt,
    reason: 'dispatch POST succeeded but the downstream run was not observable yet',
    mode: dispatchMode, now });
  const persisted = persistOrRefresh(store,
    `e2e: record ambiguous analysis dispatch ${fingerprintValue} ${wakeRunId}`);
  if (!persisted.ok) return { ...base, result: 'PERSIST_FAILED', reason: persisted.error };
  return { ...base, result: 'DISPATCHED_RECONCILE',
    reason: 'dispatch POST succeeded; a later complete inventory will adopt the run',
    analysis_id: decision.analysis_id };
}

function inventorySummary(options) {
  const { store, now, repo } = options;
  if (options.fingerprint !== undefined && !/^e2e1:[a-f0-9]{64}$/.test(options.fingerprint)) {
    fail('invalid fingerprint');
  }
  const result = storeInventory({ store, now });
  const entries = options.fingerprint
    ? result.entries.filter((entry) => entry.fingerprint === options.fingerprint)
    : result.entries;
  const runs = fetchInventory(repo);
  for (const entry of entries) {
    entry.matching_runs = entry.analysis_id
      ? matchingRun(runs, entry.analysis_id).map((run) => ({
        id: run.id, attempt: run.attempt, status: run.status, conclusion: run.conclusion,
      }))
      : [];
  }
  return { schema_version: 1, kind: 'e2e_failure_analysis_outbox_inventory',
    generated_at: now, store_head: storeHead(store),
    run_inventory: { complete: runs.complete, reason: runs.reason,
      total_count: runs.total_count, fetched: runs.fetched },
    entries };
}

function selfTest() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'e2e-failure-outbox-'));
  const remote = path.join(root, 'agent-store.git');
  const seed = path.join(root, 'seed');
  const store = path.join(root, 'store');
  const nonGit = path.join(root, 'non-git-cwd');
  const mockDir = path.join(root, 'mock');
  const mockBin = path.join(root, 'bin');
  const script = fileURLToPath(import.meta.url);
  const gitEnv = { ...process.env, GIT_TERMINAL_PROMPT: '0' };
  const run = (args, extraEnv = {}) => execFileSync(process.execPath, [script, 'run', ...args], {
    cwd: nonGit, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...process.env, PATH: mockBin + ':' + process.env.PATH, MOCK_GH_DIR: mockDir, ...extraEnv },
  });
  const runAllowFailure = (args, extraEnv = {}) => spawnSync(process.execPath, [script, 'run', ...args], {
    cwd: nonGit, encoding: 'utf8',
    env: { ...process.env, PATH: mockBin + ':' + process.env.PATH, MOCK_GH_DIR: mockDir, ...extraEnv },
  });
  const calls = () => fs.existsSync(path.join(mockDir, 'calls.log'))
    ? fs.readFileSync(path.join(mockDir, 'calls.log'), 'utf8').trim().split('\n').filter(Boolean)
      .map((line) => JSON.parse(line)) : [];
  const workflowCalls = () => calls().filter((args) => args[0] === 'workflow' && args[1] === 'run');
  const state = (fingerprintValue) => {
    const head = JSON.parse(fs.readFileSync(path.join(store, 'e2e-failures',
      fingerprintValue.slice(5), 'head.json'), 'utf8'));
    return JSON.parse(fs.readFileSync(path.join(store, head.path), 'utf8'));
  };
  const writePages = (pages) => fs.writeFileSync(path.join(mockDir, 'pages.json'),
    JSON.stringify(pages) + '\n');
  const writeIssues = (issues) => fs.writeFileSync(path.join(mockDir, 'issues.json'),
    JSON.stringify(issues) + '\n');
  const writeFailures = (failures) => fs.writeFileSync(path.join(mockDir, 'workflow-failures.json'),
    JSON.stringify(failures) + '\n');
  const claim = (observation, now) => recordE2EFailureObservation(store, observation, { now });
  try {
    fs.mkdirSync(remote); fs.mkdirSync(seed); fs.mkdirSync(nonGit);
    fs.mkdirSync(mockDir); fs.mkdirSync(mockBin);
    execFileSync('git', ['init', '--bare', remote], { env: gitEnv });
    execFileSync('git', ['init', seed], { env: gitEnv });
    fs.writeFileSync(path.join(seed, 'README.md'), '# test agent store\n');
    execFileSync('git', ['-C', seed, 'add', 'README.md'], { env: gitEnv });
    execFileSync('git', ['-C', seed, '-c', 'user.name=test', '-c', 'user.email=test@example.com',
      'commit', '-m', 'seed'], { env: gitEnv });
    execFileSync('git', ['-C', seed, 'branch', '-M', 'agent-store'], { env: gitEnv });
    execFileSync('git', ['-C', seed, 'remote', 'add', 'origin', 'file://' + remote], { env: gitEnv });
    execFileSync('git', ['-C', seed, 'push', 'origin', 'agent-store'], { env: gitEnv });
    execFileSync('git', ['clone', '--branch', 'agent-store', 'file://' + remote, store], { env: gitEnv });
    execFileSync('git', ['-C', store, 'config', 'user.name', 'test'], { env: gitEnv });
    execFileSync('git', ['-C', store, 'config', 'user.email', 'test@example.com'], { env: gitEnv });
    fs.writeFileSync(path.join(mockBin, 'gh'), [
      '#!/usr/bin/env node',
      "const fs=require('fs'),path=require('path'),cp=require('child_process');",
      "const dir=process.env.MOCK_GH_DIR,args=process.argv.slice(2);",
      "fs.appendFileSync(path.join(dir,'calls.log'),JSON.stringify(args)+'\\n');",
      "if(args[0]==='api'&&args[1].includes('/issues?')){",
      " const hook=path.join(dir,'concurrent.json');",
      " if(fs.existsSync(hook)){cp.execFileSync(process.execPath,[path.join(dir,'concurrent.mjs')],{stdio:'ignore'});}",
      " if(!args.includes('--paginate')||!args.includes('--slurp'))process.exit(2);",
      " const issues=JSON.parse(fs.readFileSync(path.join(dir,'issues.json'),'utf8'));",
      " const matching=args[1].includes('labels=')?issues.filter(issue=>!issue.unlabelled):issues;",
      " process.stdout.write(JSON.stringify([[],matching]));process.exit(0);}",
      "if(args[0]==='api'){const m=(args[1]||'').match(/[?&]page=(\\d+)/);const p=m?Number(m[1]):1;",
      " const pages=JSON.parse(fs.readFileSync(path.join(dir,'pages.json'),'utf8'));",
      " const data=pages[p-1]||{total_count:pages.reduce((n,x)=>n+(x.workflow_runs||[]).length,0),workflow_runs:[]};",
      " process.stdout.write(JSON.stringify(data));process.exit(0);}",

      "if(args[0]==='workflow'&&args[1]==='run'){",
      " const failures=fs.existsSync(path.join(dir,'workflow-failures.json'))?JSON.parse(fs.readFileSync(path.join(dir,'workflow-failures.json'),'utf8')):[];",
      " const next=failures.shift();fs.writeFileSync(path.join(dir,'workflow-failures.json'),JSON.stringify(failures));",
      " if(next){process.stderr.write(next);process.exit(1);} process.exit(0);}",
      "process.stderr.write('mock gh unexpected: '+JSON.stringify(args));process.exit(2);",
      ''].join('\n'), { mode: 0o755 });
    fs.chmodSync(path.join(mockBin, 'gh'), 0o755);
    const ledgerPath = fileURLToPath(new URL('./lib/agent/orchestration/e2e-failure-ledger.mjs',
      import.meta.url));
    fs.writeFileSync(path.join(mockDir, 'concurrent.mjs'), [
      "import fs from 'node:fs';",
      "import path from 'node:path';",
      "import { execFileSync } from 'node:child_process';",
      "import { recordFailureDispatchBlocked } from " + JSON.stringify(ledgerPath) + ";",
      "const dir=process.env.MOCK_GH_DIR;",
      "const config=JSON.parse(fs.readFileSync(path.join(dir,'concurrent.json'),'utf8'));",
      "const tmp=fs.mkdtempSync(path.join(dir,'concurrent-'));",
      "const git=(...args)=>execFileSync('git',args,{encoding:'utf8',stdio:['ignore','pipe','pipe']});",
      "git('clone','--branch','agent-store','file://'+config.remote,tmp);",
      "recordFailureDispatchBlocked(tmp,config.fingerprint,{now:config.now,reason:'concurrent writer',wakeRunId:999});",
      "git('-C',tmp,'add','-A');",
      "git('-C',tmp,'-c','user.name=concurrent','-c','user.email=concurrent@example.com','commit','-m','test: concurrent state');",
      "git('-C',tmp,'push','origin','agent-store');",
      "fs.rmSync(tmp,{recursive:true,force:true});",
      "fs.rmSync(path.join(dir,'concurrent.json'));",
      ''].join('\n'));
    writeIssues([]);
    writePages([{ total_count: 0, workflow_runs: [] }]);
    writeFailures([]);

    const observation = (runId, testId, assertion, frame) => ({
      authenticated: true,
      source: { repository: REPO, workflow_path: '.github/workflows/e2e-full-regression.yml',
        event: 'schedule', branch: 'main', conclusion: 'failure', run_id: runId,
        run_attempt: 1, target_sha: 'a'.repeat(40), completed_at: '2026-12-01T07:40:00Z' },
      artifact: { id: 700 + runId % 100, digest: 'sha256:' + 'b'.repeat(64) },
      classification: 'candidate_test_failure',
      results: [{ test_id: testId, kind: 'assertion_failed', actionable: true,
        assertion_code: assertion, stable_frame: frame, affected_invariant: testId,
        environment_specific: false }],
    });
    const firstObservation = observation(46599119412, 'terminal-attach',
      'expected terminal buffer continuity', 'web/src/terminal/Attach.spec.ts:42');
    const first = claim(firstObservation, '2026-12-01T08:00:00Z');
    const baseline = () => {
      execFileSync('git', ['-C', store, 'add', '-A'], { env: gitEnv });
      execFileSync('git', ['-C', store, 'commit', '-m', 'test: seed claims'], { env: gitEnv });
      execFileSync('git', ['-C', store, 'push', 'origin', 'agent-store'], { env: gitEnv });
    };
    baseline();
    // Read-only inventory never mutates the Store: same HEAD, no gh POST.
    const inventoryHead = git(store, ['rev-parse', 'HEAD']);
    run(['--store', store, '--mode', 'inventory', '--repo', REPO, '--ref', REF,
      '--wake-run-id', '899', '--summary-out', path.join(root, 'inventory.json')],
    { GITHUB_RUN_ID: '', GITHUB_RUN_ATTEMPT: '' });
    const inventoryData = JSON.parse(fs.readFileSync(path.join(root, 'inventory.json'), 'utf8'));
    assert.equal(inventoryData.kind, 'e2e_failure_analysis_outbox_inventory');
    assert.equal(inventoryData.entries.length, 1);
    assert.equal(inventoryData.entries[0].fingerprint, first.fingerprint);
    assert.equal(git(store, ['rev-parse', 'HEAD']), inventoryHead,
      'inventory mode must not write the Store');
    assert.equal(workflowCalls().length, 0, 'inventory mode must not dispatch');
    const admission = path.join(root, 'admission.json');
    fs.writeFileSync(admission, JSON.stringify({ schema_version: 1,
      kind: 'e2e_failure_admission_batch', source_run_id: 46599119412, source_attempt: 1,
      outcomes: [{ status: 'ANALYSIS_CLAIMED', fingerprint: first.fingerprint,
        analysis_id: first.analysis_id }] }));
    const summary1 = run(['--store', store, '--mode', 'ingest', '--repo', REPO, '--ref', REF,
      '--admission-result', admission, '--wake-run-id', '900', '--wake-attempt', '1',
      '--limit', '10', '--observe-attempts', '1', '--now', '2026-12-01T08:05:00Z',
      '--summary-out', path.join(root, 'summary1.json')]);
    const summary1Data = JSON.parse(fs.readFileSync(path.join(root, 'summary1.json'), 'utf8'));
    assert.equal(summary1Data.outcomes[0].result, 'DISPATCHED_RECONCILE');
    assert.equal(workflowCalls().length, 1);
    const firstCall = workflowCalls()[0];
    assert.equal(firstCall[2], WORKFLOW_FILE);
    assert.ok(firstCall.includes('--repo') && firstCall.includes(REPO));
    assert.ok(firstCall.includes('--ref') && firstCall.includes(REF));
    assert.ok(firstCall.some((arg) => arg === 'analysis_id=' + first.analysis_id));
    assert.ok(firstCall.some((arg) => arg.startsWith('request_json={')));
    assert.equal(state(first.fingerprint).dispatch_intent.status, 'reconcile');
    assert.equal(state(first.fingerprint).dispatch_intent.attempts, 1);
    // Re-entry over the same admission result adopts the existing run instead
    // of posting again.
    writePages([{ total_count: 1, workflow_runs: [{
      id: 4242, run_attempt: 1, path: '.github/workflows/agent-e2e-failure-analysis.yml',
      event: 'workflow_dispatch', head_branch: 'main', repository: { full_name: REPO },
      status: 'in_progress', conclusion: null,
      display_title: 'E2E Failure Analysis ' + first.analysis_id,
      head_sha: 'c'.repeat(40), created_at: '2026-12-01T08:05:30Z',
    }] }]);
    const summary2 = run(['--store', store, '--mode', 'redrive', '--repo', REPO, '--ref', REF,
      '--fingerprint', first.fingerprint, '--reason', 'bounded adoption after fix',
      '--wake-run-id', '901', '--limit', '1', '--observe-attempts', '1',
      '--now', '2026-12-01T09:10:00Z',
      '--summary-out', path.join(root, 'summary2.json')]);
    const summary2Data = JSON.parse(fs.readFileSync(path.join(root, 'summary2.json'), 'utf8'));
    assert.equal(summary2Data.outcomes[0].result, 'ADOPTED');
    assert.equal(workflowCalls().length, 1, 're-entry must not duplicate the provider invocation');
    assert.equal(state(first.fingerprint).dispatch_intent.status, 'committed');
    assert.equal(state(first.fingerprint).dispatch_run.run_id, 4242);
    // An adopted run that fails later must be terminally re-verified, not left
    // committed forever. The complete inventory turns it into a bounded retry
    // without a second POST or a lost original attempt.
    writePages([{ total_count: 1, workflow_runs: [{
      id: 4242, run_attempt: 1, path: '.github/workflows/agent-e2e-failure-analysis.yml',
      event: 'workflow_dispatch', head_branch: 'main', repository: { full_name: REPO },
      status: 'completed', conclusion: 'failure',
      display_title: 'E2E Failure Analysis ' + first.analysis_id,
      head_sha: 'c'.repeat(40), created_at: '2026-12-01T08:05:30Z',
    }] }]);
    const lateFailure = run(['--store', store, '--mode', 'redrive', '--repo', REPO, '--ref', REF,
      '--fingerprint', first.fingerprint, '--reason', 'late analysis failure recovery check',
      '--wake-run-id', '913', '--limit', '1', '--observe-attempts', '1',
      '--now', '2026-12-01T09:20:00Z',
      '--summary-out', path.join(root, 'summary2b.json')]);
    const summary2b = JSON.parse(fs.readFileSync(path.join(root, 'summary2b.json'), 'utf8'));
    assert.equal(summary2b.outcomes[0].result, 'RETRY_DEFERRED');
    assert.equal(state(first.fingerprint).status, 'retryable_failure');
    assert.equal(state(first.fingerprint).dispatch_intent.status, 'pending');
    assert.equal(workflowCalls().length, 1, 'a late failure must not trigger a blind re-POST');

    // Truncated inventory blocks without a POST.
    const second = claim(observation(46599119413, 'session-lifecycle',
      'expected session lifecycle transition', 'web/src/session/Lifecycle.spec.ts:18'),
    '2026-12-01T08:00:00Z');
    attempt({ store, fingerprint: second.fingerprint, wakeRunId: 902,
      now: '2026-12-01T08:01:00Z' });
    baseline();
    writePages([{ total_count: 5, workflow_runs: [] }]);
    const readOnlyBefore = git(store, ['rev-parse', 'HEAD']);
    const summary3 = run(['--store', store, '--mode', 'redrive', '--repo', REPO, '--ref', REF,
      '--fingerprint', second.fingerprint, '--reason', 'bounded inventory proof check',
      '--wake-run-id', '902', '--limit', '1', '--observe-attempts', '1',
      '--now', '2026-12-01T09:10:00Z',
      '--summary-out', path.join(root, 'summary3.json')]);
    const summary3Data = JSON.parse(fs.readFileSync(path.join(root, 'summary3.json'), 'utf8'));
    assert.equal(summary3Data.outcomes[0].result, 'BLOCKED');
    assert.match(summary3Data.outcomes[0].reason, /truncated/);
    assert.equal(workflowCalls().length, 1);
    assert.notEqual(git(store, ['rev-parse', 'HEAD']), readOnlyBefore,
      'a blocked decision is durably audited');
    assert.equal(state(second.fingerprint).last_decision.action, 'BLOCKED');

    // Crash after a durable attempt: a completed matching run is adopted, not
    // dispatched again.
    const third = claim(observation(46599119414, 'terminal-input',
      'expected terminal input echo', 'web/src/terminal/Input.spec.ts:31'),
    '2026-12-01T08:00:00Z');
    baseline();
    const thirdAttempt = attempt({ store, fingerprint: third.fingerprint, wakeRunId: 903,
      now: '2026-12-01T08:01:00Z' });
    assert.equal(thirdAttempt.action, 'ATTEMPT_RECORDED');
    baseline();
    writePages([{ total_count: 1, workflow_runs: [{
      id: 4343, run_attempt: 1, path: '.github/workflows/agent-e2e-failure-analysis.yml',
      event: 'workflow_dispatch', head_branch: 'main', repository: { full_name: REPO },
      status: 'completed', conclusion: 'success',
      display_title: 'E2E Failure Analysis ' + third.analysis_id,
      head_sha: 'c'.repeat(40), created_at: '2026-12-01T08:02:00Z',
    }] }]);
    const summary4 = run(['--store', store, '--mode', 'redrive', '--repo', REPO, '--ref', REF,
      '--fingerprint', third.fingerprint, '--reason', 'crash-after-post adoption check',
      '--wake-run-id', '904', '--limit', '1', '--observe-attempts', '1',
      '--now', '2026-12-01T09:10:00Z',
      '--summary-out', path.join(root, 'summary4.json')]);
    const summary4Data = JSON.parse(fs.readFileSync(path.join(root, 'summary4.json'), 'utf8'));
    assert.equal(summary4Data.outcomes[0].result, 'ADOPTED');
    assert.equal(workflowCalls().length, 1);
    assert.equal(state(third.fingerprint).dispatch_run.run_id, 4343);

    // A verified existing Bug suppresses the model call and links instead.
    const fourth = claim(observation(46599119415, 'terminal-reconnect',
      'expected websocket reconnect after drop', 'web/src/terminal/Reconnect.spec.ts:27'),
    '2026-12-01T08:00:00Z');
    baseline();
    writeIssues([{ number: 5151, state: 'OPEN', unlabelled: true,
      body: 'existing\n<!-- nession-e2e-failure-fingerprint: ' + fourth.fingerprint + ' -->\n' +
        analysisMarker(fourth.analysis_id) }]);
    writePages([{ total_count: 0, workflow_runs: [] }]);
    const summary5 = run(['--store', store, '--mode', 'redrive', '--repo', REPO, '--ref', REF,
      '--fingerprint', fourth.fingerprint, '--reason', 'verified existing Bug link check',
      '--wake-run-id', '905', '--limit', '1', '--observe-attempts', '1',
      '--now', '2026-12-01T08:05:00Z',
      '--summary-out', path.join(root, 'summary5.json')]);
    const summary5Data = JSON.parse(fs.readFileSync(path.join(root, 'summary5.json'), 'utf8'));
    assert.equal(summary5Data.outcomes[0].result, 'LINKED_EXISTING_BUG');
    assert.equal(workflowCalls().length, 1);
    assert.equal(state(fourth.fingerprint).status, 'issue_linked');
    assert.equal(state(fourth.fingerprint).bug_issue, 5151);
    assert.ok(calls().some(args => args[0] === 'api' && args[1] === `repos/${REPO}/issues?state=all&per_page=100`),
      'unlabelled Issue must be discovered by the complete inventory fallback');
    writeIssues([]);

    // A proven-local failure is retryable and never classified as an uncertain
    // remote effect.
    const fifth = claim(observation(46599119416, 'terminal-resize',
      'expected terminal resize acknowledgement', 'web/src/terminal/Resize.spec.ts:44'),
    '2026-12-01T08:00:00Z');
    baseline();
    writePages([{ total_count: 0, workflow_runs: [] }]);
    writeFailures(['failed to run git: fatal: not a git repository (or any of the parent directories): .git']);
    const failed = runAllowFailure(['--store', store, '--mode', 'redrive', '--repo', REPO, '--ref', REF,
      '--fingerprint', fifth.fingerprint, '--reason', 'local command failure classification check',
      '--wake-run-id', '906', '--limit', '1', '--observe-attempts', '1',
      '--now', '2026-12-01T08:05:00Z',
      '--summary-out', path.join(root, 'summary6.json')]);
    assert.equal(failed.status, 1);
    const summary6 = JSON.parse(fs.readFileSync(path.join(root, 'summary6.json'), 'utf8'));
    assert.equal(summary6.outcomes[0].result, 'LOCAL_FAILURE');
    assert.equal(state(fifth.fingerprint).last_decision.action, 'LOCAL_FAILURE_RETRYABLE');
    assert.equal(state(fifth.fingerprint).dispatch_intent.status, 'pending');
    assert.equal(workflowCalls().length, 2);
    writeFailures([]);
    const retried = run(['--store', store, '--mode', 'redrive', '--repo', REPO, '--ref', REF,
      '--fingerprint', fifth.fingerprint, '--reason', 'manual retry after proven local failure',
      '--wake-run-id', '907', '--limit', '1', '--observe-attempts', '1',
      '--now', '2030-01-01T00:00:00Z',
      '--summary-out', path.join(root, 'summary7.json')]);
    const summary7 = JSON.parse(fs.readFileSync(path.join(root, 'summary7.json'), 'utf8'));
    assert.equal(summary7.outcomes[0].result, 'DISPATCHED_RECONCILE');
    assert.equal(workflowCalls().length, 3);

    // Partial failure: the first POST is uncertain, the second succeeds; both
    // effects are retained and the process reports an honest partial status.
    const sixth = claim(observation(46599119417, 'terminal-focus',
      'expected terminal focus handling', 'web/src/terminal/Focus.spec.ts:12'),
    '2026-12-01T08:00:00Z');
    const seventh = claim(observation(46599119418, 'terminal-paste',
      'expected terminal paste handling', 'web/src/terminal/Paste.spec.ts:15'),
    '2026-12-01T08:00:00Z');
    baseline();
    writePages([{ total_count: 0, workflow_runs: [] }]);
    writeFailures(['dial tcp 140.82.112.6:443: connection reset by peer', '']);
    const partialAdmission = path.join(root, 'admission-partial.json');
    fs.writeFileSync(partialAdmission, JSON.stringify({ schema_version: 1,
      kind: 'e2e_failure_admission_batch', source_run_id: 46599119412, source_attempt: 1,
      outcomes: [
        { status: 'ANALYSIS_CLAIMED', fingerprint: sixth.fingerprint },
        { status: 'ANALYSIS_CLAIMED', fingerprint: seventh.fingerprint },
      ] }));
    const partial = runAllowFailure(['--store', store, '--mode', 'ingest', '--repo', REPO, '--ref', REF,
      '--admission-result', partialAdmission, '--wake-run-id', '908', '--limit', '10',
      '--observe-attempts', '1', '--now', '2026-12-01T08:05:00Z',
      '--summary-out', path.join(root, 'summary8.json')]);
    assert.equal(partial.status, 1);
    const summary8 = JSON.parse(fs.readFileSync(path.join(root, 'summary8.json'), 'utf8'));
    assert.equal(summary8.partial_failure, true);
    assert.deepEqual(summary8.outcomes.map((outcome) => outcome.result),
      ['DISPATCH_UNCERTAIN', 'DISPATCHED_RECONCILE']);
    assert.equal(state(sixth.fingerprint).dispatch_intent.status, 'reconcile');
    assert.equal(state(seventh.fingerprint).dispatch_intent.status, 'reconcile');
    writeFailures([]);

    // Duplicate matching downstream runs are a triage block, never a guess.
    const eighth = claim(observation(46599119419, 'terminal-scroll',
      'expected terminal scroll retention', 'web/src/terminal/Scroll.spec.ts:33'),
    '2026-12-01T08:00:00Z');
    baseline();
    attempt({ store, fingerprint: eighth.fingerprint, wakeRunId: 909, now: '2026-12-01T08:01:00Z' });
    baseline();
    const duplicateRun = (id) => ({
      id, run_attempt: 1, path: '.github/workflows/agent-e2e-failure-analysis.yml',
      event: 'workflow_dispatch', head_branch: 'main', repository: { full_name: REPO },
      status: 'in_progress', conclusion: null,
      display_title: 'E2E Failure Analysis ' + eighth.analysis_id,
      head_sha: 'c'.repeat(40), created_at: '2026-12-01T08:02:00Z',
    });
    writePages([{ total_count: 2, workflow_runs: [duplicateRun(5001), duplicateRun(5002)] }]);
    const summary9 = run(['--store', store, '--mode', 'redrive', '--repo', REPO, '--ref', REF,
      '--fingerprint', eighth.fingerprint, '--reason', 'duplicate run triage check',
      '--wake-run-id', '910', '--limit', '1', '--observe-attempts', '1',
      '--now', '2026-12-01T09:10:00Z',
      '--summary-out', path.join(root, 'summary9.json')]);
    const summary9Data = JSON.parse(fs.readFileSync(path.join(root, 'summary9.json'), 'utf8'));
    assert.equal(summary9Data.outcomes[0].result, 'BLOCKED');
    assert.match(summary9Data.outcomes[0].reason, /duplicate downstream analysis runs/);
    assert.equal(workflowCalls().length, 5);

    // A stale local epoch cannot overwrite a concurrent Store transition. The
    // mock gh hook pushes a newer state version before the attempt persist; the
    // outbox must lose the CAS, refresh, and never POST.
    const ninth = claim(observation(46599119420, 'terminal-selection',
      'expected terminal selection retention', 'web/src/terminal/Selection.spec.ts:51'),
    '2026-12-01T08:00:00Z');
    baseline();
    writePages([{ total_count: 0, workflow_runs: [] }]);
    fs.writeFileSync(path.join(mockDir, 'concurrent.json'), JSON.stringify({
      remote, fingerprint: ninth.fingerprint, now: '2026-12-01T08:04:00Z',
    }));
    const stale = runAllowFailure(['--store', store, '--mode', 'redrive', '--repo', REPO, '--ref', REF,
      '--fingerprint', ninth.fingerprint, '--reason', 'stale CAS epoch regression check',
      '--wake-run-id', '911', '--limit', '1', '--observe-attempts', '1',
      '--now', '2026-12-01T08:05:00Z',
      '--summary-out', path.join(root, 'summary10.json')]);
    assert.equal(stale.status, 1);
    const summary10 = JSON.parse(fs.readFileSync(path.join(root, 'summary10.json'), 'utf8'));
    assert.equal(summary10.outcomes[0].result, 'PERSIST_FAILED');
    assert.equal(workflowCalls().length, 5, 'a stale CAS must not dispatch');
    assert.equal(state(ninth.fingerprint).last_decision.reason, 'concurrent writer');
    assert.equal(state(ninth.fingerprint).version, 2);

    // A closed Bug from a prior epoch must not block the new epoch: the
    // publisher reopens the one canonical fingerprint Bug. Only a current-epoch
    // Bug suppresses the model call (covered by the LINK fixture above).
    const tenth = claim(observation(46599119421, 'terminal-copy',
      'expected terminal copy behavior', 'web/src/terminal/Copy.spec.ts:19'),
    '2026-12-01T08:00:00Z');
    baseline();
    writeIssues([{ number: 6161, state: 'CLOSED',
      body: 'prior epoch\n' + fingerprintMarker(tenth.fingerprint) + '\n' +
        analysisMarker(tenth.analysis_id.split(':')[0] + ':2') }]);
    const reopened = run(['--store', store, '--mode', 'redrive', '--repo', REPO, '--ref', REF,
      '--fingerprint', tenth.fingerprint, '--reason', 'prior closed Bug recurrence check',
      '--wake-run-id', '912', '--limit', '1', '--observe-attempts', '1',
      '--now', '2030-01-01T00:00:00Z',
      '--summary-out', path.join(root, 'summary11.json')]);
    const summary11 = JSON.parse(fs.readFileSync(path.join(root, 'summary11.json'), 'utf8'));
    assert.equal(summary11.outcomes[0].result, 'DISPATCHED_RECONCILE');
    assert.equal(summary11.outcomes[0].prior_bug_issue, 6161);
    assert.equal(workflowCalls().length, 6, 'a prior-epoch closed Bug must not suppress the new analysis');
    writeIssues([]);

    // A manual retry after the late analysis failure must ignore the previous
    // failed run (same analysis id) and adopt the new attempt's run instead of
    // treating the pair as an external duplicate.
    const retryRun = (id, status, conclusion = null, attempt = 1) => ({
      id, run_attempt: attempt, path: '.github/workflows/agent-e2e-failure-analysis.yml',
      event: 'workflow_dispatch', head_branch: 'main', repository: { full_name: REPO },
      status, conclusion, display_title: 'E2E Failure Analysis ' + first.analysis_id,
      head_sha: 'c'.repeat(40), created_at: '2026-12-01T09:25:00Z',
    });
    writePages([{ total_count: 2, workflow_runs: [
      { ...retryRun(4242, 'completed', 'failure'), created_at: '2026-12-01T08:01:00Z' },
      retryRun(5252, 'in_progress'),
    ] }]);
    const summary2c = run(['--store', store, '--mode', 'redrive', '--repo', REPO, '--ref', REF,
      '--fingerprint', first.fingerprint, '--reason', 'retry after late analysis failure',
      '--wake-run-id', '914', '--limit', '1', '--observe-attempts', '1',
      '--now', '2026-12-01T09:30:00Z',
      '--summary-out', path.join(root, 'summary2c.json')]);
    const summary2cData = JSON.parse(fs.readFileSync(path.join(root, 'summary2c.json'), 'utf8'));
    assert.equal(summary2cData.outcomes[0].result, 'ADOPTED');
    assert.equal(summary2cData.outcomes[0].run_id, 5252);
    assert.equal(workflowCalls().length, 7, 'a bounded manual retry posts exactly once');
    assert.equal(state(first.fingerprint).dispatch_intent.attempts, 2);
    assert.equal(state(first.fingerprint).dispatch_run.run_id, 5252);
    assert.equal(state(first.fingerprint).last_decision.by, 'manual');
    // A committed retry is re-verified by its exact run id; the older failed
    // run must not be adopted as the current attempt.
    writePages([{ total_count: 2, workflow_runs: [
      { ...retryRun(4242, 'completed', 'failure'), created_at: '2026-12-01T08:01:00Z' },
      { ...retryRun(5252, 'completed', 'failure'), created_at: '2026-12-01T09:25:00Z' },
    ] }]);
    const summary2d = run(['--store', store, '--mode', 'redrive', '--repo', REPO, '--ref', REF,
      '--fingerprint', first.fingerprint, '--reason', 're-verify committed retry run',
      '--wake-run-id', '915', '--limit', '1', '--observe-attempts', '1',
      '--now', '2026-12-01T09:40:00Z',
      '--summary-out', path.join(root, 'summary2d.json')]);
    const summary2dData = JSON.parse(fs.readFileSync(path.join(root, 'summary2d.json'), 'utf8'));
    assert.equal(summary2dData.outcomes[0].result, 'RETRY_DEFERRED');
    assert.equal(workflowCalls().length, 7, 'terminal verification must not re-POST');
    assert.equal(state(first.fingerprint).dispatch_intent.attempts, 2);
    assert.equal(state(first.fingerprint).last_failed_run.run_id, 5252);
    assert.equal(state(first.fingerprint).last_decision.by, 'manual');

    console.log('e2e failure analysis outbox self-test: PASS');
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}

function main() {
  const [command, ...args] = process.argv.slice(2);
  if (command === 'self-test') return selfTest();
  if (command !== 'run') fail('usage: run --store DIR --mode inventory|ingest|redrive --repo R --ref main ...');
  const flags = parseFlags(args);
  if (!flags.store) fail('--store is required');
  const mode = flags.mode ?? 'inventory';
  const now = flags.now ?? new Date().toISOString();
  const limit = Number(flags.limit ?? (mode === 'redrive' ? 1 : mode === 'inventory' ? 1000 : 64));
  const options = {
    store: flags.store,
    mode,
    repo: flags.repo,
    ref: flags.ref,
    admissionResult: flags['admission-result'],
    fingerprint: flags.fingerprint,
    reason: flags.reason,
    limit,
    wakeRunId: Number(flags['wake-run-id'] ?? process.env.GITHUB_RUN_ID ?? 0),
    wakeAttempt: Number(flags['wake-attempt'] ?? process.env.GITHUB_RUN_ATTEMPT ?? 1),
    now,
    summaryOut: flags['summary-out'],
    observeAttempts: Number(flags['observe-attempts'] ?? 3),
    observeDelayMs: Number(flags['observe-delay-ms'] ?? 3000),
  };
  if (mode === 'inventory') {
    const summary = inventorySummary(options);
    if (options.summaryOut) fs.writeFileSync(options.summaryOut, JSON.stringify(summary, null, 2) + '\n');
    process.stdout.write(JSON.stringify(summary) + '\n');
    return;
  }
  const summary = runOutbox(options);
  process.stdout.write(JSON.stringify(summary) + '\n');
  if (summary.partial_failure) process.exitCode = 1;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { main(); } catch (error) {
    console.error('e2e-failure-analysis-outbox: ' + (error instanceof Error ? error.message : String(error)));
    if (process.env.DEBUG) console.error(error instanceof Error ? error.stack : '');
    process.exitCode = 2;
  }
}
