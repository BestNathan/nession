#!/usr/bin/env node
// Owner: #4580 SC-07 / SC-08. Live shadow-parity, controlled trusted-controller
// canary (CAS outbox -> single correlated Full -> idempotent wake -> verified
// receipt) and read-only historical red Full replay with fix correlation.
//
// Zero permission expansion: this script only runs inside the existing
// trusted-main `E2E / Full Reconcile` (read-only) and `E2E / Full Failure
// Intake` (existing scoped Store App writer) jobs. It never creates Issues,
// dispatches LLM models, deploys production, or modifies existing history.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  DEFAULT_INTERVALS,
  FULL_WORKFLOW_PATH,
  config as readCadenceConfig,
  inspectMainFullHistory,
  mainScheduleDecision,
} from './e2e-regression-policy.mjs';
import { attestFullRegression } from './verification-full-regression-evidence.mjs';
import { publish as casPublish } from './run-store-cas-push.mjs';
import {
  DEFAULT_RUNTIME_PROFILE,
  DEFAULT_SUITE_CONTRACT_ID,
  REPOSITORY,
  SHA256_DIGEST,
  SHA40,
  computeExecutionId,
  makeExecution,
  makeRequest,
} from './lib/full-regression-v2/schema.mjs';
import {
  createControllerState,
  evaluatePeriodicEligibility,
} from './lib/full-regression-v2/schedule.mjs';
import {
  acknowledgeDispatch,
  buildStorePaths,
  reconcileExecution,
  recordTerminalOutcome,
  reserveDispatchOutbox,
} from './lib/full-regression-v2/reconcile.mjs';
import {
  evaluateFixVerification,
  planFixVerification,
  reconcileFailureLedgerEntry,
} from './lib/full-regression-v2/failure-intake.mjs';
import { buildOperationalProjection } from './lib/full-regression-v2/projection.mjs';
import {
  attestFullV2Canary,
  attestFullV2Replay,
  attestFullV2ShadowParity,
} from './evidence/full-failure-intake.mjs';
import { buildEvidence } from './evidence/contract.mjs';
import { buildEvidenceModelSummary } from './evidence/projections.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const INTEGRITY_SCRIPT = path.join(HERE, 'run-store-integrity.mjs');
const FULL_PREFIX = 'E2E_FULL_PER_ID_V1 ';
const TITLE_RE =
  /^Full Reconcile mode=(shadow|canary|replay);target=([0-9a-f]{40});source=(none|[1-9][0-9]*)\/([1-9][0-9]*);fix=(none|[0-9a-f]{40})$/;

export const SHADOW_PARITY_PREFIX = 'FULL_V2_SHADOW_PARITY_V1 ';
export const CANARY_RECEIPT_PREFIX = 'FULL_V2_CANARY_RECEIPT_V1 ';
export const REPLAY_RECEIPT_PREFIX = 'FULL_V2_REPLAY_RECEIPT_V1 ';

const sha256 = (data) => createHash('sha256').update(data).digest('hex');
const jsonBytes = (value) => JSON.stringify(value, null, 2) + '\n';
const positive = (n) => Number.isSafeInteger(n) && n > 0;

function sleep(ms) {
  if (ms <= 0) return;
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

function parseFlags(args) {
  const out = {};
  for (let i = 0; i < args.length; i += 1) {
    const key = args[i];
    if (!key.startsWith('--')) throw new Error('e2e-full-v2-live: unexpected arg ' + key);
    const value = args[i + 1];
    if (value === undefined || value.startsWith('--')) {
      throw new Error('e2e-full-v2-live: missing value for ' + key);
    }
    const name = key.slice(2);
    if (Object.hasOwn(out, name)) throw new Error('e2e-full-v2-live: duplicate flag ' + key);
    out[name] = value;
    i += 1;
  }
  return out;
}

export function parseReconcileTitle(title) {
  if (typeof title !== 'string') throw new Error('invalid reconcile title');
  const match = TITLE_RE.exec(title);
  if (!match) throw new Error('malformed Full Reconcile run-name: ' + title);
  const [, mode, targetSha, sourceRunRaw, sourceAttemptRaw, fixRaw] = match;
  if (mode === 'replay' && sourceRunRaw === 'none') {
    throw new Error('replay mode requires an exact source run ID');
  }
  return {
    mode,
    target_sha: targetSha,
    source_run_id: sourceRunRaw === 'none' ? null : Number(sourceRunRaw),
    source_attempt: Number(sourceAttemptRaw),
    fix_sha: fixRaw === 'none' ? null : fixRaw,
  };
}

function git(root, args, { allowFailure = false } = {}) {
  const res = spawnSync('git', ['-C', root, ...args], {
    encoding: 'utf8',
    maxBuffer: 16 * 1024 * 1024,
    env: { ...process.env, GIT_TERMINAL_PROMPT: '0', GIT_NO_REPLACE_OBJECTS: '1' },
  });
  if (res.error || res.status !== 0) {
    if (allowFailure) return null;
    throw new Error('e2e-full-v2-live: git ' + args[0] + ' failed');
  }
  return res.stdout.trim();
}

function headSha(root) {
  if (!root || !fs.existsSync(root)) return null;
  return git(root, ['rev-parse', 'HEAD'], { allowFailure: true });
}

function readJsonIfExists(file) {
  if (!file || !fs.existsSync(file)) return null;
  return JSON.parse(fs.readFileSync(file, 'utf8'));
}

function writeFileExact(file, obj) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, jsonBytes(obj), 'utf8');
}

function writeImmutable(file, obj) {
  const content = jsonBytes(obj);
  if (fs.existsSync(file)) {
    const existing = fs.readFileSync(file, 'utf8');
    if (existing !== content) {
      throw new Error('e2e-full-v2-live: immutable record collision at ' + file);
    }
    return false;
  }
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, content, 'utf8');
  return true;
}

function writeCasRecord(storeRoot, { kind, id, stateObj, attempt = 1 }) {
  const paths = buildStorePaths({ kind, id, version: stateObj.version, attempt });
  const stateAbs = path.join(storeRoot, paths.state);
  const headAbs = path.join(storeRoot, paths.head);
  const stateText = jsonBytes(stateObj);
  writeImmutable(stateAbs, stateObj);
  writeFileExact(headAbs, {
    version: stateObj.version,
    path: paths.state,
    sha256: sha256(stateText),
  });
  return paths;
}

function readCasHead(storeRoot, { kind, id }) {
  const headPath = path.join(storeRoot, buildStorePaths({ kind, id, version: 1 }).head);
  const head = readJsonIfExists(headPath);
  if (!head) return null;
  const stateAbs = path.join(storeRoot, head.path);
  const state = readJsonIfExists(stateAbs);
  if (!state) throw new Error('e2e-full-v2-live: missing CAS state target ' + head.path);
  return { head, state };
}

function commitAndCasPush(storeRef, storeRoot, message, publishFn = casPublish) {
  git(storeRoot, ['add', '-A']);
  execFileSync(process.execPath, [INTEGRITY_SCRIPT, 'staged', storeRef, storeRoot], {
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
    maxBuffer: 16 * 1024 * 1024,
  });
  const clean = git(storeRoot, ['diff', '--cached', '--quiet'], { allowFailure: true });
  if (clean !== null) {
    return { changed: false, commit_sha: headSha(storeRoot) };
  }
  git(storeRoot, [
    '-c', 'user.name=nession-store-writer',
    '-c', 'user.email=nession-store-writer@users.noreply.github.com',
    'commit', '-m', message,
  ]);
  const receipt = publishFn(storeRef, storeRoot);
  return { changed: true, commit_sha: receipt.commit_sha };
}

function createGithubIo() {
  const ghBin = process.env.GH_BIN || 'gh';
  const runGh = (args, maxBuffer = 64 * 1024 * 1024) => {
    const res = spawnSync(ghBin, args, {
      encoding: 'utf8',
      maxBuffer,
      env: { ...process.env, GH_PROMPT_DISABLED: '1', GH_TOKEN: process.env.GH_TOKEN || '' },
    });
    if (res.error || res.status !== 0) {
      throw new Error('e2e-full-v2-live: gh failed (' + args.slice(0, 3).join(' ') + '): ' +
        String(res.stderr || res.error?.message || '').slice(0, 300));
    }
    return res.stdout;
  };
  return {
    getJson: async (apiPath) => JSON.parse(runGh(['api', apiPath])),
    getText: async (apiPath) =>
      runGh(['api', '--allow-escape-sequences', apiPath], 16 * 1024 * 1024)
        .replace(/\u001b\[[0-9;]*m/g, ''),
    dispatchFull: async ({ targetSha }) => {
      runGh([
        'workflow', 'run', 'e2e-full-regression.yml',
        '--repo', REPOSITORY,
        '--ref', 'main',
        '-f', 'mode=full',
        '-f', 'target_ref=main',
        '-f', 'target_sha=' + targetSha,
      ]);
    },
    isAncestor: async (repoRoot, olderSha, newerSha) => {
      const res = spawnSync('git', ['-C', repoRoot, 'merge-base', '--is-ancestor', olderSha, newerSha], {
        stdio: 'ignore',
      });
      return res.status === 0;
    },
    sleep,
  };
}

function isTargetMainFullRun(run, targetSha) {
  if (!run || String(run.path ?? '').replace(/@refs\/[^\s]+$/, '') !== FULL_WORKFLOW_PATH) return false;
  if (run.repository?.full_name !== REPOSITORY || run.head_repository?.full_name !== REPOSITORY) return false;
  if (run.head_branch !== 'main') return false;
  const title = String(run.display_title ?? run.name ?? '');
  if (title === `Convergence Full main@${targetSha}`) return true;
  if (title === `Manual Admission main@${targetSha}`) return true;
  return false;
}

function summarizeAgentStoreLedger(agentStoreRoot, nowIso) {
  const counts = {
    total_fingerprints: 0,
    issue_linked: 0,
    claimed_active: 0,
    claimed_expired: 0,
    reconcile_required: 0,
    other: 0,
    v2_requests: 0,
    v2_executions: 0,
  };
  if (!agentStoreRoot || !fs.existsSync(agentStoreRoot)) return counts;
  const nowMs = Date.parse(nowIso);
  const failDir = path.join(agentStoreRoot, 'e2e-failures');
  if (fs.existsSync(failDir)) {
    for (const entry of fs.readdirSync(failDir)) {
      if (!/^[a-f0-9]{64}$/.test(entry)) continue;
      counts.total_fingerprints += 1;
      const head = readJsonIfExists(path.join(failDir, entry, 'head.json'));
      const state = head?.path ? readJsonIfExists(path.join(agentStoreRoot, head.path)) : null;
      if (!state) { counts.other += 1; continue; }
      if (state.status === 'issue_linked') counts.issue_linked += 1;
      else if (state.status === 'claimed' || state.status === 'in_flight') {
        const exp = Date.parse(state.lease_expires_at ?? '');
        if (Number.isFinite(exp) && nowMs > exp) counts.claimed_expired += 1;
        else counts.claimed_active += 1;
      } else {
        counts.other += 1;
      }
      if (state.dispatch_intent?.status === 'reconcile') counts.reconcile_required += 1;
    }
  }
  const v2ReqDir = path.join(agentStoreRoot, 'full-regression/v2/requests');
  if (fs.existsSync(v2ReqDir)) {
    counts.v2_requests = fs.readdirSync(v2ReqDir).filter(x => /^[a-f0-9]{64}$/.test(x)).length;
  }
  const v2ExecDir = path.join(agentStoreRoot, 'full-regression/v2/executions');
  if (fs.existsSync(v2ExecDir)) {
    counts.v2_executions = fs.readdirSync(v2ExecDir).filter(x => /^[a-f0-9]{64}$/.test(x)).length;
  }
  return counts;
}

export function computeShadowParity({
  targetSha,
  mainHistory,
  mainDecision,
  stagingRuns = [],
  agentStoreRoot = null,
  env = process.env,
  now = new Date().toISOString(),
}) {
  if (!SHA40.test(String(targetSha ?? ''))) throw new Error('invalid targetSha for shadow parity');
  const cfg = readCadenceConfig(env);
  const state = createControllerState();
  if (mainHistory?.lastScheduledFullCompletedAt) {
    state.cadence.main.last_actual_scheduled_terminal_at = mainHistory.lastScheduledFullCompletedAt;
  }
  const req = makeRequest({
    purpose: 'main_periodic',
    sourceEventIdentity: { kind: 'shadow_parity', target_sha: targetSha, at: now },
    requestedAt: now,
    targetRef: 'main',
    targetSha,
  });
  const v2Eligibility = evaluatePeriodicEligibility(state, req, { now, cadenceConfig: cfg });
  const legacyInFlight = mainHistory?.fullInFlight === true;
  const legacyEffective = legacyInFlight ? 'FULL_IN_FLIGHT' : mainDecision.decision;
  const v2Effective = legacyInFlight ? 'FULL_IN_FLIGHT' : v2Eligibility.decision;
  const deltas = [];
  if (legacyEffective !== v2Effective) {
    deltas.push(`decision mismatch: legacy=${legacyEffective} v2=${v2Effective}`);
  }
  if ((mainDecision.next_due_at ?? null) !== (v2Eligibility.next_due_at ?? null) && !legacyInFlight) {
    deltas.push(`next_due_at mismatch: legacy=${mainDecision.next_due_at} v2=${v2Eligibility.next_due_at}`);
  }
  const ledger = summarizeAgentStoreLedger(agentStoreRoot, now);
  const projection = buildOperationalProjection({ state, now });
  return {
    schema_version: 1,
    kind: 'full_v2_shadow_parity_receipt',
    repository: REPOSITORY,
    target_sha: targetSha,
    observed_at: now,
    interval_hours: { main: cfg.main ?? DEFAULT_INTERVALS.main, staging: cfg.staging ?? DEFAULT_INTERVALS.staging },
    legacy_main: {
      decision: legacyEffective,
      run: mainDecision.run === true,
      full_in_flight: legacyInFlight,
      in_flight_run_id: mainHistory?.inFlightRunId ?? null,
      last_full_completed_at: mainDecision.last_full_completed_at ?? null,
      next_due_at: mainDecision.next_due_at ?? null,
    },
    v2_main: {
      decision: v2Effective,
      eligible: v2Eligibility.eligible === true && !legacyInFlight,
      reason: legacyInFlight ? 'FULL_IN_FLIGHT' : v2Eligibility.reason,
      next_due_at: v2Eligibility.next_due_at ?? null,
    },
    staging_recent_runs: stagingRuns.slice(0, 5).map(r => ({
      run_id: r.id,
      status: r.status,
      conclusion: r.conclusion ?? null,
      head_sha: r.head_sha,
      created_at: r.created_at,
    })),
    agent_store_ledger: ledger,
    projection_summary: projection.summary,
    deltas,
    parity: deltas.length === 0,
  };
}

function parsePerIdFromLog(log) {
  const lines = String(log ?? '').split(/\r?\n/).filter(l => l.includes(FULL_PREFIX));
  if (lines.length !== 1) return null;
  const raw = lines[0].slice(lines[0].indexOf(FULL_PREFIX) + FULL_PREFIX.length).trim();
  return JSON.parse(raw);
}

async function inspectExactMainFullRun({ io, targetSha, run }) {
  const jobsRes = await io.getJson(`/repos/${REPOSITORY}/actions/runs/${run.id}/attempts/${run.run_attempt}/jobs?per_page=100`);
  const fullJob = (jobsRes?.jobs ?? []).find(j => j.name === 'full') ?? null;
  if (!fullJob) return { run, fullJob: null, skipped: true };
  if (fullJob.conclusion === 'skipped') return { run, fullJob, skipped: true };
  const active = ['queued', 'in_progress', 'waiting', 'pending', 'requested'].includes(fullJob.status);
  if (active) return { run, fullJob, active: true, skipped: false };
  if (run.status === 'completed' && run.conclusion === 'success' && fullJob.conclusion === 'success') {
    const [log, artRes] = await Promise.all([
      io.getText(`/repos/${REPOSITORY}/actions/jobs/${fullJob.id}/logs`),
      io.getJson(`/repos/${REPOSITORY}/actions/runs/${run.id}/artifacts?per_page=100`),
    ]);
    const attested = attestFullRegression({ targetSha, run, job: fullJob, log });
    const artifact = (artRes?.artifacts ?? []).find(a =>
      a.name === `full-regression-${run.id}-${run.run_attempt}` &&
      a.expired === false &&
      a.workflow_run?.id === run.id &&
      SHA256_DIGEST.test(String(a.digest ?? '')),
    );
    if (!artifact) {
      return { run, fullJob, active: false, skipped: false, incomplete_reason: 'MISSING_OR_EXPIRED_ARTIFACT' };
    }
    return {
      run,
      fullJob,
      active: false,
      skipped: false,
      verified_pass: true,
      attested,
      per_id: parsePerIdFromLog(log),
      artifact_id: artifact.id,
      artifact_digest: artifact.digest,
    };
  }
  return { run, fullJob, active: false, skipped: false, verified_pass: false };
}

function makeCanaryRequest(targetSha, now) {
  return makeRequest({
    purpose: 'manual',
    sourceEventIdentity: { kind: 'full_v2_canary', target_sha: targetSha },
    requestedAt: now,
    targetRef: 'main',
    targetSha,
    suiteContractId: DEFAULT_SUITE_CONTRACT_ID,
    runtimeProfile: DEFAULT_RUNTIME_PROFILE,
  });
}

export async function executeCanary({
  targetSha,
  requestRunId,
  requestAttempt = 1,
  wakeRunId,
  wakeAttempt = 1,
  agentStoreRoot,
  acceptanceStoreRoot,
  now = new Date().toISOString(),
  io,
  publishFn = casPublish,
  pollAttempts = 6,
  pollDelayMs = 5000,
}) {
  if (!SHA40.test(String(targetSha ?? ''))) throw new Error('invalid canary targetSha');
  const agentBefore = headSha(agentStoreRoot);
  const acceptanceBefore = headSha(acceptanceStoreRoot);
  const request = makeCanaryRequest(targetSha, now);
  const executionId = computeExecutionId({ targetSha });
  const existingReq = readCasHead(agentStoreRoot, { kind: 'request', id: request.request_id });
  const existingExec = readCasHead(agentStoreRoot, { kind: 'execution', id: executionId });
  const receiptRel = buildStorePaths({
    kind: 'observation',
    id: executionId,
    sha: targetSha,
    attempt: existingExec?.state?.attempt ?? 1,
  }).record;
  const receiptAbs = path.join(acceptanceStoreRoot, receiptRel);

  const baseReceipt = (extra) => ({
    schema_version: 1,
    kind: 'full_v2_canary_receipt',
    repository: REPOSITORY,
    target_sha: targetSha,
    consumer_run_id: wakeRunId,
    consumer_run_attempt: wakeAttempt,
    request_run_id: requestRunId,
    request_run_attempt: requestAttempt,
    request_id: request.request_id,
    execution_id: executionId,
    agent_store_before_sha: agentBefore,
    agent_store_after_sha: headSha(agentStoreRoot),
    acceptance_results_before_sha: acceptanceBefore,
    acceptance_results_after_sha: headSha(acceptanceStoreRoot),
    acceptance_receipt_path: fs.existsSync(receiptAbs) ? receiptRel : null,
    ...extra,
  });

  // Case 1: Already verified & persisted immutably in both Stores -> idempotent no-op reuse.
  if (existingExec?.state?.state === 'completed' &&
      existingExec.state.outcome === 'pass' &&
      fs.existsSync(receiptAbs)) {
    const saved = JSON.parse(fs.readFileSync(receiptAbs, 'utf8'));
    return baseReceipt({
      action: 'REUSED_VERIFIED_RECEIPT',
      dispatched_count: 0,
      verdict: 'PASS',
      all_catalog_ids_passed: true,
      fencing_token: existingExec.state.fencing_token,
      outbox_action_id: existingExec.state.outbox_action_id,
      correlated_run_id: existingExec.state.run_id,
      correlated_run_attempt: existingExec.state.run_attempt,
      id_count: saved.id_count ?? null,
      tests: saved.tests ?? null,
      assertions: saved.assertions ?? null,
      artifact_digest: existingExec.state.artifact_digest,
    });
  }

  // Query bounded recent Main Full runs matching exact targetSha.
  const listRes = await io.getJson(
    `/repos/${REPOSITORY}/actions/workflows/e2e-full-regression.yml/runs?branch=main&per_page=30`,
  );
  const candidates = (listRes?.workflow_runs ?? [])
    .filter(r => isTargetMainFullRun(r, targetSha))
    .sort((a, b) => b.id - a.id);

  let inspected = [];
  for (const run of candidates) {
    const info = await inspectExactMainFullRun({ io, targetSha, run });
    if (!info.skipped) inspected.push(info);
  }

  const passedRun = inspected.find(i => i.verified_pass === true) ?? null;
  const activeRun = inspected.find(i => i.active === true) ?? null;

  // Case 2: Completed verified all-Pass exact-main-SHA Full exists -> persist immutable receipts.
  if (passedRun) {
    let exec = existingExec?.state ?? makeExecution({
      targetSha,
      declaredTargetRef: 'main',
      requestIds: [request.request_id],
      sourceEvent: passedRun.run.event,
      releaseEligible: false,
      enqueuedAt: now,
      priority: 200,
    });
    if (exec.state === 'queued') {
      const reserved = reserveDispatchOutbox(exec, { now, expectedVersion: exec.version });
      if (!reserved.ok) throw new Error('canary reserve failed: ' + reserved.reason);
      exec = reserved.execution;
      writeCasRecord(agentStoreRoot, { kind: 'execution', id: executionId, stateObj: exec });
    }
    if (exec.state === 'dispatching') {
      const acked = acknowledgeDispatch(exec, {
        expectedVersion: exec.version,
        fencingToken: exec.fencing_token,
        runId: passedRun.run.id,
        runAttempt: passedRun.run.run_attempt,
        now,
      });
      if (!acked.ok) throw new Error('canary ack failed: ' + acked.reason);
      exec = acked.execution;
      writeCasRecord(agentStoreRoot, { kind: 'execution', id: executionId, stateObj: exec });
    }
    if (exec.state !== 'completed') {
      const done = recordTerminalOutcome(exec, {
        expectedVersion: exec.version,
        outcome: 'pass',
        checkedOutSha: targetSha,
        artifactDigest: passedRun.artifact_digest,
        endedAt: passedRun.fullJob.completed_at ?? now,
        runId: passedRun.run.id,
        runAttempt: passedRun.run.run_attempt,
      });
      if (!done.ok) throw new Error('canary terminal failed: ' + done.reason);
      exec = done.execution;
      writeCasRecord(agentStoreRoot, { kind: 'execution', id: executionId, stateObj: exec });
    }
    const reqState = {
      ...(existingReq?.state ?? request),
      execution_id: executionId,
      state: 'satisfied',
      disposition: 'VERIFIED_PASS',
      reason: 'EXACT_MAIN_ALL_ID_PASS',
    };
    const nextReqVersion = (existingReq?.head?.version ?? 0) + 1;
    // Request state uses full-regression/v2/requests/<id>/states/<ver>.json.
    writeCasRecord(agentStoreRoot, {
      kind: 'request',
      id: request.request_id,
      stateObj: { ...reqState, version: nextReqVersion },
    });
    const ctrlHead = readCasHead(agentStoreRoot, { kind: 'controller', id: 'global' });
    const nextCtrlVersion = (ctrlHead?.head?.version ?? 0) + 1;
    writeCasRecord(agentStoreRoot, {
      kind: 'controller',
      id: 'global',
      stateObj: {
        schema_version: 1,
        kind: 'full_v2_controller_state',
        version: nextCtrlVersion,
        updated_at: now,
        last_execution_id: executionId,
        last_verdict: 'PASS',
        last_target_sha: targetSha,
      },
    });
    commitAndCasPush(
      'agent-store',
      agentStoreRoot,
      `e2e-v2: record verified canary Pass ${targetSha.slice(0, 10)} run ${passedRun.run.id}/${passedRun.run.run_attempt}`,
      publishFn,
    );

    const obsRel = buildStorePaths({
      kind: 'observation',
      id: executionId,
      sha: targetSha,
      attempt: exec.attempt,
    }).record;
    const obsObj = {
      schema_version: 1,
      kind: 'full_regression_v2_canary_receipt',
      repository: REPOSITORY,
      target_sha: targetSha,
      request_id: request.request_id,
      execution_id: executionId,
      attempt: exec.attempt,
      fencing_token: exec.fencing_token,
      outbox_action_id: exec.outbox_action_id,
      correlated_run_id: passedRun.run.id,
      correlated_run_attempt: passedRun.run.run_attempt,
      source_event: passedRun.run.event,
      id_count: passedRun.attested.id_count,
      tests: passedRun.attested.tests,
      assertions: passedRun.attested.assertions,
      catalog_digest: passedRun.attested.catalog_digest,
      artifact_id: passedRun.artifact_id,
      artifact_digest: passedRun.artifact_digest,
      status: 'Pass',
      verified_at: now,
    };
    writeImmutable(path.join(acceptanceStoreRoot, obsRel), obsObj);
    commitAndCasPush(
      'acceptance-results',
      acceptanceStoreRoot,
      `e2e-v2: append canary verified receipt ${passedRun.run.id}/${passedRun.run.run_attempt}`,
      publishFn,
    );
    return baseReceipt({
      action: 'INGESTED_VERIFIED_RECEIPT',
      dispatched_count: 0,
      verdict: 'PASS',
      all_catalog_ids_passed: true,
      fencing_token: exec.fencing_token,
      outbox_action_id: exec.outbox_action_id,
      correlated_run_id: passedRun.run.id,
      correlated_run_attempt: passedRun.run.run_attempt,
      id_count: passedRun.attested.id_count,
      tests: passedRun.attested.tests,
      assertions: passedRun.attested.assertions,
      artifact_digest: passedRun.artifact_digest,
      acceptance_receipt_path: obsRel,
    });
  }

  // Case 3: Compatible exact-SHA Full run is already active -> attach/reuse, never double-dispatch.
  if (activeRun) {
    let exec = existingExec?.state ?? null;
    if (exec && exec.state === 'dispatching') {
      const acked = acknowledgeDispatch(exec, {
        expectedVersion: exec.version,
        fencingToken: exec.fencing_token,
        runId: activeRun.run.id,
        runAttempt: activeRun.run.run_attempt,
        now,
      });
      if (acked.ok && acked.action === 'DISPATCH_ACKNOWLEDGED') {
        exec = acked.execution;
        writeCasRecord(agentStoreRoot, { kind: 'execution', id: executionId, stateObj: exec });
        commitAndCasPush(
          'agent-store',
          agentStoreRoot,
          `e2e-v2: correlate active canary run ${activeRun.run.id}/${activeRun.run.run_attempt}`,
          publishFn,
        );
      }
    }
    return baseReceipt({
      action: 'ATTACHED_IN_FLIGHT',
      dispatched_count: 0,
      verdict: 'IN_FLIGHT',
      all_catalog_ids_passed: false,
      fencing_token: exec?.fencing_token ?? null,
      outbox_action_id: exec?.outbox_action_id ?? null,
      correlated_run_id: activeRun.run.id,
      correlated_run_attempt: activeRun.run.run_attempt,
      id_count: null,
      tests: null,
      assertions: null,
      artifact_digest: null,
    });
  }

  // Case 4: No run exists yet and no active dispatching lease -> reserve outbox CAS BEFORE dispatch.
  if (!existingExec || existingExec.state.state === 'queued') {
    const baseExec = existingExec?.state ?? makeExecution({
      targetSha,
      declaredTargetRef: 'main',
      requestIds: [request.request_id],
      sourceEvent: 'workflow_dispatch',
      releaseEligible: false,
      enqueuedAt: now,
      priority: 200,
    });
    if (!existingExec) {
      writeCasRecord(agentStoreRoot, { kind: 'execution', id: executionId, stateObj: baseExec });
    }
    const reserved = reserveDispatchOutbox(baseExec, { now, expectedVersion: baseExec.version });
    if (!reserved.ok) throw new Error('canary reserve outbox failed: ' + reserved.reason);
    const reservedExec = reserved.execution;
    writeCasRecord(agentStoreRoot, { kind: 'execution', id: executionId, stateObj: reservedExec });
    writeCasRecord(agentStoreRoot, {
      kind: 'request',
      id: request.request_id,
      stateObj: {
        ...request,
        execution_id: executionId,
        state: 'admitted',
        disposition: 'ENQUEUED',
        reason: 'OUTBOX_RESERVED',
        version: (existingReq?.head?.version ?? 0) + 1,
      },
    });
    // Outbox reservation MUST be durably CAS-committed BEFORE any external API dispatch.
    commitAndCasPush(
      'agent-store',
      agentStoreRoot,
      `e2e-v2: reserve canary outbox ${executionId.slice(0, 12)} for ${targetSha.slice(0, 10)}`,
      publishFn,
    );

    await io.dispatchFull({ targetSha });

    let correlated = null;
    for (let attemptIdx = 0; attemptIdx < pollAttempts; attemptIdx += 1) {
      if (attemptIdx > 0) io.sleep(pollDelayMs);
      const afterRes = await io.getJson(
        `/repos/${REPOSITORY}/actions/workflows/e2e-full-regression.yml/runs?branch=main&per_page=20`,
      );
      const found = (afterRes?.workflow_runs ?? [])
        .filter(r => isTargetMainFullRun(r, targetSha) && r.display_title === `Convergence Full main@${targetSha}`)
        .sort((a, b) => b.id - a.id)[0] ?? null;
      if (found) { correlated = found; break; }
    }

    let finalExec = reservedExec;
    if (correlated) {
      const acked = acknowledgeDispatch(reservedExec, {
        expectedVersion: reservedExec.version,
        fencingToken: reserved.fencing_token,
        runId: correlated.id,
        runAttempt: correlated.run_attempt,
        now,
      });
      if (!acked.ok) throw new Error('canary ack after dispatch failed: ' + acked.reason);
      finalExec = acked.execution;
      writeCasRecord(agentStoreRoot, { kind: 'execution', id: executionId, stateObj: finalExec });
      commitAndCasPush(
        'agent-store',
        agentStoreRoot,
        `e2e-v2: acknowledge canary dispatch run ${correlated.id}/${correlated.run_attempt}`,
        publishFn,
      );
    }
    return baseReceipt({
      action: correlated ? 'DISPATCHED_CORRELATED_RUN' : 'DISPATCHED_PENDING_CORRELATION',
      dispatched_count: 1,
      verdict: 'IN_FLIGHT',
      all_catalog_ids_passed: false,
      fencing_token: reserved.fencing_token,
      outbox_action_id: reserved.outbox_action_id,
      correlated_run_id: correlated?.id ?? null,
      correlated_run_attempt: correlated?.run_attempt ?? null,
      id_count: null,
      tests: null,
      assertions: null,
      artifact_digest: null,
    });
  }

  // Case 5: Existing dispatching/failed/blocked state -> reconcile honestly without blind re-dispatch.
  const rec = reconcileExecution(existingExec.state, {
    now,
    inventory: {
      complete: true,
      truncated: false,
      runs: inspected.map(i => ({
        execution_id: executionId,
        attempt: existingExec.state.attempt,
        fencing_token: existingExec.state.fencing_token,
        run_id: i.run.id,
        run_attempt: i.run.run_attempt,
        status: i.run.status,
      })),
    },
  });
  return baseReceipt({
    action: rec.action,
    dispatched_count: 0,
    verdict: rec.execution.state === 'blocked' ? 'BLOCKED' : rec.execution.outcome === 'fail' ? 'FAIL' : 'IN_FLIGHT',
    all_catalog_ids_passed: false,
    fencing_token: rec.execution.fencing_token ?? null,
    outbox_action_id: rec.execution.outbox_action_id ?? null,
    correlated_run_id: rec.execution.run_id ?? null,
    correlated_run_attempt: rec.execution.run_attempt ?? null,
    id_count: null,
    tests: null,
    assertions: null,
    artifact_digest: rec.execution.artifact_digest ?? null,
  });
}

export async function executeHistoricalReplay({
  targetSha,
  sourceRunId,
  sourceAttempt = 1,
  fixSha,
  requestRunId,
  requestAttempt = 1,
  wakeRunId,
  wakeAttempt = 1,
  agentStoreRoot,
  acceptanceStoreRoot,
  repoRoot = process.cwd(),
  now = new Date().toISOString(),
  io,
  publishFn = casPublish,
}) {
  if (!SHA40.test(String(targetSha ?? ''))) throw new Error('invalid replay targetSha');
  if (!SHA40.test(String(fixSha ?? ''))) throw new Error('invalid replay fixSha');
  if (!positive(sourceRunId) || !positive(sourceAttempt)) throw new Error('invalid historical source run/attempt');

  const agentBefore = headSha(agentStoreRoot);
  const acceptanceBefore = headSha(acceptanceStoreRoot);

  // 1. Authenticate the historical red Full run via GitHub REST.
  const sourceRun = await io.getJson(`/repos/${REPOSITORY}/actions/runs/${sourceRunId}/attempts/${sourceAttempt}`);
  assert.equal(sourceRun?.id, sourceRunId, 'source run ID mismatch');
  assert.equal(sourceRun?.run_attempt, sourceAttempt, 'source run attempt mismatch');
  assert.equal(sourceRun?.repository?.full_name, REPOSITORY, 'untrusted source repository');
  assert.equal(sourceRun?.path?.replace(/@refs\/[^\s]+$/, ''), FULL_WORKFLOW_PATH, 'wrong source workflow');
  assert.equal(sourceRun?.conclusion, 'failure', 'historical replay source must be a completed failure');

  // 2. Read immutable observation(s) from agent-store (READ-ONLY).
  const obsDir = path.join(agentStoreRoot, 'e2e-failure-observations');
  const prefix = `${sourceRunId}-${sourceAttempt}-`;
  const obsFiles = fs.existsSync(obsDir)
    ? fs.readdirSync(obsDir).filter(f => f.startsWith(prefix) && f.endsWith('.json')).sort()
    : [];
  if (obsFiles.length === 0) {
    throw new Error(`no immutable agent-store observation found for ${sourceRunId}/${sourceAttempt}`);
  }
  const primaryObs = JSON.parse(fs.readFileSync(path.join(obsDir, obsFiles[0]), 'utf8'));
  const fpDigest = primaryObs.fingerprint.replace(/^e2e1:/, '');
  const headPath = path.join(agentStoreRoot, 'e2e-failures', fpDigest, 'head.json');
  const ledgerHead = readJsonIfExists(headPath);
  if (!ledgerHead) throw new Error('missing ledger head for ' + primaryObs.fingerprint);
  const ledgerState = readJsonIfExists(path.join(agentStoreRoot, ledgerHead.path));
  if (!ledgerState) throw new Error('missing ledger state for ' + ledgerHead.path);

  // Verify ledger reconciliation policy on the linked entry and on one sampled expired claim.
  const sig = primaryObs.failure_signatures?.[0];
  const incomingObs = sig ? {
    test_id: sig.test_id,
    kind: sig.kind,
    assertion_code: sig.signature.assertion_code,
    stable_frame: sig.signature.stable_frame,
    affected_invariant: sig.signature.affected_invariant,
    environment_specific: sig.signature.environment_specific,
  } : null;
  const linkedDecision = incomingObs
    ? reconcileFailureLedgerEntry({ existingState: ledgerState, incomingObservation: incomingObs, now })
    : { action: 'NO_SIGNATURE', duplicate_agent_allowed: false };
  const ledgerSummary = summarizeAgentStoreLedger(agentStoreRoot, now);

  // 3. Verify fix ancestry (source_sha -> fixSha -> targetSha) and exact-target Full Pass receipt.
  const sourceToFix = await io.isAncestor(repoRoot, sourceRun.head_sha, fixSha);
  const fixToTarget = await io.isAncestor(repoRoot, fixSha, targetSha);
  const ancestryVerified = sourceToFix && fixToTarget;

  const listRes = await io.getJson(
    `/repos/${REPOSITORY}/actions/workflows/e2e-full-regression.yml/runs?branch=main&per_page=30`,
  );
  let targetFull = null;
  for (const run of (listRes?.workflow_runs ?? []).filter(r => isTargetMainFullRun(r, targetSha)).sort((a, b) => b.id - a.id)) {
    const info = await inspectExactMainFullRun({ io, targetSha, run });
    if (info.verified_pass) { targetFull = info; break; }
  }

  let fixVerification = { action: 'PENDING', resolved: false, issue_closure_authorized: false, reason: 'NO_EXACT_TARGET_FULL_PASS' };
  if (targetFull && sig) {
    const plan = planFixVerification({
      fingerprintState: { fingerprint: primaryObs.fingerprint, covered_ids: [sig.test_id] },
      fixMerge: { merge_sha: targetSha, bug_issue: ledgerState.bug_issue ?? 1 },
      requestedAt: now,
    });
    fixVerification = evaluateFixVerification({
      verificationPlan: plan,
      ancestryVerified,
      fullReceipt: {
        target_sha: targetSha,
        results: targetFull.per_id?.results ?? [],
        observed_fingerprints: [],
      },
    });
  }

  // Verify agent-store stayed strictly untouched.
  const agentAfter = headSha(agentStoreRoot);
  if (agentBefore !== agentAfter) {
    throw new Error('historical replay must never mutate agent-store');
  }

  // 4. Append immutable replay receipt to acceptance-results (idempotent on exact bytes).
  const relPath = `runs/${targetSha}/full-regression-v2/replay-${sourceRunId}-${sourceAttempt}.json`;
  const receipt = {
    schema_version: 1,
    kind: 'full_v2_replay_receipt',
    repository: REPOSITORY,
    target_sha: targetSha,
    consumer_run_id: wakeRunId,
    consumer_run_attempt: wakeAttempt,
    request_run_id: requestRunId,
    request_run_attempt: requestAttempt,
    source_run_id: sourceRunId,
    source_run_attempt: sourceAttempt,
    source_sha: sourceRun.head_sha,
    fix_sha: fixSha,
    fingerprint: primaryObs.fingerprint,
    covered_test_id: sig?.test_id ?? null,
    observation_count: obsFiles.length,
    ledger_before: {
      head_version: ledgerHead.version,
      status: ledgerState.status,
      bug_issue: ledgerState.bug_issue ?? null,
      dispatch_run_id: ledgerState.dispatch_run?.run_id ?? null,
    },
    ledger_after: {
      head_version: ledgerHead.version,
      status: ledgerState.status,
      bug_issue: ledgerState.bug_issue ?? null,
      dispatch_run_id: ledgerState.dispatch_run?.run_id ?? null,
    },
    ledger_summary: ledgerSummary,
    reconcile_decision: linkedDecision.action,
    ancestry_verified: ancestryVerified,
    target_full_run_id: targetFull?.run.id ?? null,
    target_full_run_attempt: targetFull?.run.run_attempt ?? null,
    target_full_artifact_digest: targetFull?.artifact_digest ?? null,
    fix_verification: fixVerification,
    duplicate_issue_dispatches: 0,
    duplicate_provider_dispatches: 0,
    synthetic_provider_pass: false,
    issue_closure_authorized: false,
    agent_store_before_sha: agentBefore,
    agent_store_after_sha: agentAfter,
    acceptance_receipt_path: relPath,
    verified_at: now,
  };
  writeImmutable(path.join(acceptanceStoreRoot, relPath), receipt);
  commitAndCasPush(
    'acceptance-results',
    acceptanceStoreRoot,
    `e2e-v2: append historical replay receipt ${sourceRunId}/${sourceAttempt} at ${targetSha.slice(0, 10)}`,
    publishFn,
  );
  return {
    ...receipt,
    acceptance_results_before_sha: acceptanceBefore,
    acceptance_results_after_sha: headSha(acceptanceStoreRoot),
  };
}

function initTempStore(root, branchName) {
  fs.mkdirSync(root, { recursive: true });
  execFileSync('git', ['-C', root, 'init', '-b', branchName], { stdio: 'ignore' });
  execFileSync('git', ['-C', root, 'config', 'user.name', 'test'], { stdio: 'ignore' });
  execFileSync('git', ['-C', root, 'config', 'user.email', 'test@local'], { stdio: 'ignore' });
  fs.writeFileSync(path.join(root, 'README.md'), 'init\n');
  execFileSync('git', ['-C', root, 'add', 'README.md'], { stdio: 'ignore' });
  execFileSync('git', ['-C', root, 'commit', '-m', 'init'], { stdio: 'ignore' });
}

async function selfTest() {
  // 1. Title parser positive/negative.
  const sha = 'a'.repeat(40);
  const fix = 'b'.repeat(40);
  assert.deepEqual(
    parseReconcileTitle(`Full Reconcile mode=replay;target=${sha};source=51969319164/1;fix=${fix}`),
    { mode: 'replay', target_sha: sha, source_run_id: 51969319164, source_attempt: 1, fix_sha: fix },
  );
  assert.deepEqual(
    parseReconcileTitle(`Full Reconcile mode=canary;target=${sha};source=none/1;fix=none`),
    { mode: 'canary', target_sha: sha, source_run_id: null, source_attempt: 1, fix_sha: null },
  );
  assert.throws(() => parseReconcileTitle(`Full Reconcile mode=replay;target=${sha};source=none/1;fix=none`));
  assert.throws(() => parseReconcileTitle(`Full Reconcile mode=invalid;target=${sha};source=none/1;fix=none`));
  assert.throws(() => parseReconcileTitle('Full Reconcile mode=canary;target=main;source=none/1;fix=none'));

  // 2. Shadow parity positive & mismatch.
  const parityOk = computeShadowParity({
    targetSha: sha,
    mainHistory: { lastScheduledFullCompletedAt: '2026-12-27T19:07:26.000Z', fullInFlight: false },
    mainDecision: { decision: 'NOT_DUE', run: false, last_full_completed_at: '2026-12-27T19:07:26.000Z', next_due_at: '2026-12-28T07:07:26.000Z' },
    now: '2026-12-28T00:07:56.000Z',
  });
  assert.equal(parityOk.parity, true);
  assert.equal(parityOk.v2_main.decision, 'NOT_DUE');
  const parityDiff = computeShadowParity({
    targetSha: sha,
    mainHistory: { lastScheduledFullCompletedAt: '2026-12-27T19:07:26.000Z', fullInFlight: false },
    mainDecision: { decision: 'ELIGIBLE', run: true, last_full_completed_at: '2026-12-27T19:07:26.000Z', next_due_at: '2026-12-28T07:07:26.000Z' },
    now: '2026-12-28T00:07:56.000Z',
  });
  assert.equal(parityDiff.parity, false);

  // 3. Full 4-wake canary lifecycle + historical replay in isolated temp Git repos.
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'full-v2-live-'));
  try {
    const agentRoot = path.join(tmp, 'agent-store');
    const accRoot = path.join(tmp, 'acceptance-results');
    initTempStore(agentRoot, 'agent-store');
    initTempStore(accRoot, 'acceptance-results');
    const noopPublish = (ref, root) => ({ commit_sha: headSha(root), replayed: false });
    const digest = 'sha256:' + 'd'.repeat(64);
    const catalogDigest = 'e'.repeat(64);
    let dispatched = 0;
    let remoteRuns = [];
    let fullJobState = 'in_progress';
    const perId = {
      schema_version: 1,
      kind: 'e2e_full_per_id',
      status: 'Pass',
      sha,
      run_id: 9001,
      run_attempt: 1,
      catalog_digest: catalogDigest,
      id_count: 1,
      tests: 1,
      assertions: 2,
      results: [{ id: 'project-session-create', result: 'Pass', discovered: 1, passed: 1, failed: 0, skipped: 0, flaky: 0, assertions: 2 }],
    };
    const mockIo = {
      sleep: () => {},
      isAncestor: async () => true,
      dispatchFull: async () => {
        dispatched += 1;
        remoteRuns = [{
          id: 9001, run_attempt: 1, path: FULL_WORKFLOW_PATH,
          repository: { full_name: REPOSITORY }, head_repository: { full_name: REPOSITORY },
          head_branch: 'main', head_sha: sha, event: 'workflow_dispatch',
          display_title: `Convergence Full main@${sha}`, name: `Convergence Full main@${sha}`,
          status: 'in_progress', conclusion: null,
        }];
      },
      getJson: async (apiPath) => {
        if (apiPath.includes('/workflows/e2e-full-regression.yml/runs')) return { workflow_runs: remoteRuns };
        if (apiPath.includes('/runs/9001/attempts/1/jobs')) {
          return {
            jobs: [{
              id: 90011, name: 'full', run_id: 9001, run_attempt: 1, head_sha: sha,
              status: fullJobState === 'success' ? 'completed' : 'in_progress',
              conclusion: fullJobState === 'success' ? 'success' : null,
              completed_at: '2026-12-28T01:00:00Z',
              steps: [
                'Resolve immutable branch/SHA target',
                'Run full canonical Playwright suite at pinned SHA',
                'Verify complete per-ID assertions',
              ].map(name => ({ name, status: 'completed', conclusion: 'success' })),
            }],
          };
        }
        if (apiPath.includes('/runs/9001/artifacts')) {
          return { artifacts: [{ id: 77, name: 'full-regression-9001-1', expired: false, digest, workflow_run: { id: 9001 } }] };
        }
        if (apiPath.includes('/runs/5001/attempts/1')) {
          return {
            id: 5001, run_attempt: 1, path: FULL_WORKFLOW_PATH,
            repository: { full_name: REPOSITORY }, head_repository: { full_name: REPOSITORY },
            head_branch: 'main', head_sha: 'c'.repeat(40), status: 'completed', conclusion: 'failure',
          };
        }
        throw new Error('unexpected mock GET: ' + apiPath);
      },
      getText: async () => `${FULL_PREFIX}${JSON.stringify(perId)}\n`,
    };

    // Wake 1: dispatch + outbox CAS + correlation.
    const w1 = await executeCanary({
      targetSha: sha, requestRunId: 101, wakeRunId: 201,
      agentStoreRoot: agentRoot, acceptanceStoreRoot: accRoot,
      now: '2026-12-28T00:10:00Z', io: mockIo, publishFn: noopPublish, pollAttempts: 2, pollDelayMs: 0,
    });
    assert.equal(w1.action, 'DISPATCHED_CORRELATED_RUN');
    assert.equal(w1.dispatched_count, 1);
    assert.equal(w1.correlated_run_id, 9001);
    assert.equal(dispatched, 1);

    // Wake 2: in-flight idempotent attach (zero second dispatch).
    const w2 = await executeCanary({
      targetSha: sha, requestRunId: 102, wakeRunId: 202,
      agentStoreRoot: agentRoot, acceptanceStoreRoot: accRoot,
      now: '2026-12-28T00:15:00Z', io: mockIo, publishFn: noopPublish,
    });
    assert.equal(w2.action, 'ATTACHED_IN_FLIGHT');
    assert.equal(w2.dispatched_count, 0);
    assert.equal(dispatched, 1);

    // Wake 3: Full passes -> verify receipt & write immutable agent-store + acceptance-results.
    remoteRuns[0].status = 'completed';
    remoteRuns[0].conclusion = 'success';
    fullJobState = 'success';
    const w3 = await executeCanary({
      targetSha: sha, requestRunId: 103, wakeRunId: 203,
      agentStoreRoot: agentRoot, acceptanceStoreRoot: accRoot,
      now: '2026-12-28T01:05:00Z', io: mockIo, publishFn: noopPublish,
    });
    assert.equal(w3.action, 'INGESTED_VERIFIED_RECEIPT');
    assert.equal(w3.verdict, 'PASS');
    assert.equal(w3.all_catalog_ids_passed, true);
    assert.equal(w3.dispatched_count, 0);

    // Wake 4: terminal reuse (zero second dispatch, zero Store collision).
    const w4 = await executeCanary({
      targetSha: sha, requestRunId: 104, wakeRunId: 204,
      agentStoreRoot: agentRoot, acceptanceStoreRoot: accRoot,
      now: '2026-12-28T01:10:00Z', io: mockIo, publishFn: noopPublish,
    });
    assert.equal(w4.action, 'REUSED_VERIFIED_RECEIPT');
    assert.equal(w4.dispatched_count, 0);
    assert.equal(dispatched, 1);

    // Seed read-only historical observation + ledger entry and verify replay.
    const fpHex = 'f'.repeat(64);
    const obsPath = path.join(agentRoot, `e2e-failure-observations/5001-1-${fpHex}.json`);
    const stPath = path.join(agentRoot, `e2e-failures/${fpHex}/states/00000001.json`);
    const hdPath = path.join(agentRoot, `e2e-failures/${fpHex}/head.json`);
    writeFileExact(obsPath, {
      fingerprint: 'e2e1:' + fpHex,
      failure_signatures: [{
        test_id: 'project-session-create',
        kind: 'assertion_failed',
        signature: {
          assertion_code: 'playwright_unexpected',
          stable_frame: 'project-session-create.spec.ts:335:58',
          affected_invariant: 'project-session-create',
          environment_specific: false,
        },
      }],
    });
    writeFileExact(stPath, {
      schema_version: 1, kind: 'e2e_failure_admission_state',
      fingerprint: 'e2e1:' + fpHex, version: 1, epoch: 1, status: 'issue_linked',
      bug_issue: 5717, analysis_id: `${fpHex}:1`, lease_expires_at: '2026-12-28T00:00:00Z',
    });
    writeFileExact(hdPath, { version: 1, path: `e2e-failures/${fpHex}/states/00000001.json`, sha256: '0'.repeat(64) });
    git(agentRoot, ['add', '-A']);
    git(agentRoot, ['commit', '-m', 'seed historical']);

    const rep = await executeHistoricalReplay({
      targetSha: sha, sourceRunId: 5001, sourceAttempt: 1, fixSha: fix,
      requestRunId: 301, wakeRunId: 401,
      agentStoreRoot: agentRoot, acceptanceStoreRoot: accRoot,
      repoRoot: tmp, now: '2026-12-28T01:20:00Z', io: mockIo, publishFn: noopPublish,
    });
    assert.equal(rep.agent_store_before_sha, rep.agent_store_after_sha);
    assert.equal(rep.duplicate_issue_dispatches, 0);
    assert.equal(rep.duplicate_provider_dispatches, 0);
    assert.equal(rep.synthetic_provider_pass, false);
    assert.equal(rep.issue_closure_authorized, false);
    assert.equal(rep.fix_verification.resolved, true);

    // Exercise generic evidence attestors directly.
    const consumerBase = {
      id: 203, run_attempt: 1, head_sha: sha, head_branch: 'main',
      event: 'workflow_run', status: 'completed', conclusion: 'success', workflow_id: 99,
      path: '.github/workflows/e2e-full-failure-ingest.yml',
      repository: { full_name: REPOSITORY }, head_repository: { full_name: REPOSITORY },
    };
    const attestedCanary = attestFullV2Canary({
      repo: REPOSITORY, sha, consumer: consumerBase,
      consumerJobs: { total_count: 1, jobs: [{ id: 555, name: 'v2-canary', run_id: 203, run_attempt: 1, head_sha: sha, status: 'completed', conclusion: 'success', steps: [{ name: 'Execute trusted V2 canary controller', status: 'completed', conclusion: 'success' }] }] },
      log: `${CANARY_RECEIPT_PREFIX}${JSON.stringify(w3)}\n`,
    });
    assert.equal(attestedCanary.receipt.verdict, 'PASS');
    const attestedReplay = attestFullV2Replay({
      repo: REPOSITORY, sha, consumer: { ...consumerBase, id: 401 },
      consumerJobs: { total_count: 1, jobs: [{ id: 556, name: 'v2-replay', run_id: 401, run_attempt: 1, head_sha: sha, status: 'completed', conclusion: 'success', steps: [{ name: 'Execute trusted historical replay', status: 'completed', conclusion: 'success' }] }] },
      log: `${REPLAY_RECEIPT_PREFIX}${JSON.stringify(rep)}\n`,
    });
    assert.equal(attestedReplay.receipt.duplicate_issue_dispatches, 0);
    const attestedShadow = attestFullV2ShadowParity({
      repo: REPOSITORY, sha,
      consumer: { ...consumerBase, id: 501, event: 'workflow_dispatch', path: '.github/workflows/e2e-full-reconcile.yml' },
      consumerJobs: { total_count: 1, jobs: [{ id: 557, name: 'shadow', run_id: 501, run_attempt: 1, head_sha: sha, status: 'completed', conclusion: 'success', steps: [{ name: 'Run read-only shadow parity check', status: 'completed', conclusion: 'success' }] }] },
      log: `${SHADOW_PARITY_PREFIX}${JSON.stringify(parityOk)}\n`,
    });
    assert.equal(attestedShadow.receipt.parity, true);

    // Descendant-main consumers are accepted when receipt.target_sha matches, rejected when mismatched.
    const descSha = '1'.repeat(40);
    const otherSha = '2'.repeat(40);
    const attestedDescCanary = attestFullV2Canary({
      repo: REPOSITORY, sha,
      consumer: { ...consumerBase, id: 204, head_sha: descSha },
      consumerJobs: { total_count: 1, jobs: [{ id: 558, name: 'v2-canary', run_id: 204, run_attempt: 1, head_sha: descSha, status: 'completed', conclusion: 'success', steps: [{ name: 'Execute trusted V2 canary controller', status: 'completed', conclusion: 'success' }] }] },
      log: `${CANARY_RECEIPT_PREFIX}${JSON.stringify(w3)}\n`,
    });
    assert.equal(attestedDescCanary.receipt.target_sha, sha);
    const attestedDescReplay = attestFullV2Replay({
      repo: REPOSITORY, sha,
      consumer: { ...consumerBase, id: 402, head_sha: descSha },
      consumerJobs: { total_count: 1, jobs: [{ id: 559, name: 'v2-replay', run_id: 402, run_attempt: 1, head_sha: descSha, status: 'completed', conclusion: 'success', steps: [{ name: 'Execute trusted historical replay', status: 'completed', conclusion: 'success' }] }] },
      log: `${REPLAY_RECEIPT_PREFIX}${JSON.stringify(rep)}\n`,
    });
    assert.equal(attestedDescReplay.receipt.target_sha, sha);
    assert.throws(() => attestFullV2Canary({
      repo: REPOSITORY, sha: otherSha,
      consumer: { ...consumerBase, id: 204, head_sha: descSha },
      consumerJobs: { total_count: 1, jobs: [{ id: 558, name: 'v2-canary', run_id: 204, run_attempt: 1, head_sha: descSha, status: 'completed', conclusion: 'success', steps: [{ name: 'Execute trusted V2 canary controller', status: 'completed', conclusion: 'success' }] }] },
      log: `${CANARY_RECEIPT_PREFIX}${JSON.stringify(w3)}\n`,
    }), /v2-canary receipt mismatch/);
    assert.throws(() => attestFullV2Replay({
      repo: REPOSITORY, sha: otherSha,
      consumer: { ...consumerBase, id: 402, head_sha: descSha },
      consumerJobs: { total_count: 1, jobs: [{ id: 559, name: 'v2-replay', run_id: 402, run_attempt: 1, head_sha: descSha, status: 'completed', conclusion: 'success', steps: [{ name: 'Execute trusted historical replay', status: 'completed', conclusion: 'success' }] }] },
      log: `${REPLAY_RECEIPT_PREFIX}${JSON.stringify(rep)}\n`,
    }), /v2-replay receipt mismatch/);
    assert.throws(() => attestFullV2Canary({
      repo: REPOSITORY, sha,
      consumer: { ...consumerBase, id: 204, head_sha: descSha },
      consumerJobs: { total_count: 1, jobs: [{ id: 558, name: 'v2-canary', run_id: 204, run_attempt: 1, head_sha: sha, status: 'completed', conclusion: 'success', steps: [{ name: 'Execute trusted V2 canary controller', status: 'completed', conclusion: 'success' }] }] },
      log: `${CANARY_RECEIPT_PREFIX}${JSON.stringify(w3)}\n`,
    }), /v2-canary step did not succeed/);

    // End-to-end Evidence envelope (secret-key check) + model summary projection.
    assert.equal('fencing_token' in attestedCanary.receipt, false);
    assert.equal(attestedCanary.receipt.fencing_id, w3.fencing_token);
    const evBase = (id, runId, observation_type, receipt, overrides = {}) => buildEvidence({
      kind: 'source.observation',
      subject: { repository: REPOSITORY, sha, kind: 'workflow_job', id: String(id) },
      producer: 'ci-actions',
      source: { kind: 'github.api', locator: { repository: REPOSITORY, endpoint: `/repos/${REPOSITORY}/actions/runs/${runId}/attempts/1` } },
      relation: { kind: 'exact_target', target_sha: sha },
      observed_at: '2026-12-28T03:35:00.000Z',
      authoritative: true,
      payload: { observation_type, status: 'verified', receipt },
      ...overrides,
    });
    const evCanary = evBase(555, 203, 'full_v2_controller_canary', attestedCanary.receipt);
    const evReplay = evBase(556, 401, 'full_v2_historical_replay', attestedReplay.receipt);
    const evShadow = evBase(557, 501, 'full_v2_shadow_parity', attestedShadow.receipt);
    const evUnauth = evBase(558, 502, 'full_v2_controller_canary', attestedCanary.receipt, { authoritative: false });
    const evMismatch = evBase(559, 503, 'full_v2_historical_replay', { ...attestedReplay.receipt, target_sha: otherSha });
    const summary = buildEvidenceModelSummary({
      schema_version: 1,
      query: { repository: REPOSITORY, stage: 'post-merge', target_sha: sha },
      providers: [],
      evidence: [evCanary, evReplay, evShadow, evUnauth, evMismatch],
    });
    const byId = new Map(summary.facts.map(f => [f.subject.id, f.facts]));
    assert.equal(byId.get('555').receipt.verdict, 'PASS');
    assert.equal(byId.get('555').receipt.all_catalog_ids_passed, true);
    assert.equal(byId.get('555').receipt.id_count, 1);
    assert.equal(byId.get('555').receipt.tests, 1);
    assert.equal(byId.get('555').receipt.assertions, 2);
    assert.equal(byId.get('555').receipt.correlated_run_id, 9001);
    assert.equal(byId.get('555').receipt.fencing_id, w3.fencing_token);
    assert.equal('fencing_token' in byId.get('555').receipt, false);
    assert.equal(byId.get('556').receipt.ledger_before.bug_issue, 5717);
    assert.equal(byId.get('556').receipt.ledger_after.bug_issue, 5717);
    assert.equal(byId.get('556').receipt.fix_verification.resolved, true);
    assert.equal(byId.get('556').receipt.duplicate_issue_dispatches, 0);
    assert.equal(byId.get('557').receipt.parity, true);
    assert.equal(byId.get('558').receipt, undefined);
    assert.equal(byId.get('559').receipt, undefined);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
  console.log('e2e-full-v2-live self-test: PASS (title parser, shadow parity, 4-wake canary, replay, generic attestors)');
}

async function main() {
  const command = process.argv[2];
  const flags = parseFlags(process.argv.slice(3));
  if (command === 'self-test') {
    await selfTest();
    return;
  }
  const io = createGithubIo();
  if (command === 'shadow-parity') {
    const targetSha = flags['target-sha'];
    const agentStoreRoot = flags['agent-store'] || null;
    const now = new Date().toISOString();
    const cfg = readCadenceConfig(process.env);
    const history = await inspectMainFullHistory({
      repo: REPOSITORY,
      currentRunId: Number(process.env.GITHUB_RUN_ID || 1),
      get: io.getJson,
    });
    const decision = mainScheduleDecision({
      now,
      intervalHours: cfg.main,
      lastFullCompletedAt: history.lastScheduledFullCompletedAt,
      fullInFlight: history.fullInFlight,
    });
    const stagingRes = await io.getJson(`/repos/${REPOSITORY}/actions/workflows/e2e-staging-lanes.yml/runs?branch=main&per_page=5`);
    const receipt = computeShadowParity({
      targetSha,
      mainHistory: history,
      mainDecision: decision,
      stagingRuns: stagingRes?.workflow_runs ?? [],
      agentStoreRoot,
      now,
    });
    if (flags.out) writeFileExact(flags.out, receipt);
    console.log(SHADOW_PARITY_PREFIX + JSON.stringify(receipt));
    return;
  }
  if (command === 'canary') {
    const receipt = await executeCanary({
      targetSha: flags['target-sha'],
      requestRunId: Number(flags['request-run-id']),
      requestAttempt: Number(flags['request-attempt'] || 1),
      wakeRunId: Number(process.env.GITHUB_RUN_ID),
      wakeAttempt: Number(process.env.GITHUB_RUN_ATTEMPT || 1),
      agentStoreRoot: flags['agent-store'],
      acceptanceStoreRoot: flags['acceptance-store'],
      io,
    });
    if (flags.out) writeFileExact(flags.out, receipt);
    console.log(CANARY_RECEIPT_PREFIX + JSON.stringify(receipt));
    return;
  }
  if (command === 'replay') {
    const receipt = await executeHistoricalReplay({
      targetSha: flags['target-sha'],
      sourceRunId: Number(flags['source-run-id']),
      sourceAttempt: Number(flags['source-attempt'] || 1),
      fixSha: flags['fix-sha'],
      requestRunId: Number(flags['request-run-id']),
      requestAttempt: Number(flags['request-attempt'] || 1),
      wakeRunId: Number(process.env.GITHUB_RUN_ID),
      wakeAttempt: Number(process.env.GITHUB_RUN_ATTEMPT || 1),
      agentStoreRoot: flags['agent-store'],
      acceptanceStoreRoot: flags['acceptance-store'],
      repoRoot: flags['repo-root'] || process.cwd(),
      io,
    });
    if (flags.out) writeFileExact(flags.out, receipt);
    console.log(REPLAY_RECEIPT_PREFIX + JSON.stringify(receipt));
    return;
  }
  throw new Error('usage: self-test | shadow-parity | canary | replay');
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((error) => {
    console.error('e2e-full-v2-live: ' + (error instanceof Error ? error.message : String(error)));
    process.exitCode = 2;
  });
}
