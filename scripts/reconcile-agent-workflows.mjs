#!/usr/bin/env node
// Issue #4482/#4525 — trusted-main Agent Workflow V2 Reconcile entrypoint.
//
// Plan mode is read-only: it scans existing durable Issue states fairly,
// observes authenticated facts through the production fact observer and asks
// the canonical lifecycle owner for the next eligible decision. It performs no
// Store write, dispatch, publication, merge or Acceptance verdict.
//
// The exported artifact is a safe diagnostic projection only. The private
// next-state plan is never serialized.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { readIssueWorkflowState } from './lib/agent/orchestration/state-store.mjs';
import { githubFetcher } from './lib/agent/github-read.mjs';
import { freezeCiObligation } from './lib/agent/workflow/ci-barrier.mjs';
import { collectExactCheckEvidence } from './lib/agent/workflow/ci-evidence.mjs';
import { resolveCiDeclarations } from './lib/agent/workflow/ci-policy.mjs';
import { buildReconcileTelemetry } from './lib/agent/workflow/telemetry.mjs';
import { normalizeReconcileWake, reconcileOnce } from './lib/agent/workflow/reconcile.mjs';
import {
  createFactObserver, createProductionObserverPorts,
} from './lib/agent/workflow/facts.mjs';
import { rotationSeed, scanLifecycleCandidates } from './lib/agent/workflow/scan.mjs';
import {
  assertSafeDiagnosticPayload, projectReconcileDiagnostic,
} from './lib/agent/workflow/diagnostic.mjs';
import {
  createAuthorizedStart, createProductionApplyComposition, createRemoteStorePort,
} from './lib/agent/workflow/apply.mjs';
import { AdoptionRejected, adoptOrdinaryPull, assertAdoptedPull, observeIndependentReview } from './lib/agent/workflow/adoption.mjs';
import { createProductionEffects } from './lib/agent/workflow/production-effects.mjs';
import { deriveDispatchKey } from './lib/agent/orchestration/controller-dispatch.mjs';

const REPO = 'BestNathan/nession';
const REF = 'agent-store';
const SHA40 = /^[a-f0-9]{40}$/;

function fail(message) {
  throw new Error('Agent Reconcile: ' + message);
}
function git(root, args) {
  try {
    return execFileSync('git', ['-C', root, ...args], {
      encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'],
      timeout: 45000, maxBuffer: 8 * 1024 * 1024,
      env: { ...process.env, GIT_TERMINAL_PROMPT: '0', GIT_NO_REPLACE_OBJECTS: '1' },
    }).trim();
  } catch {
    // The remote URL may contain a credential; never print git stderr.
    fail('git ' + args[0] + ' failed');
  }
}
function cloneStore(remote) {
  if (typeof remote !== 'string' || !remote.trim() || /\s/.test(remote)) {
    fail('trusted Store remote required');
  }
  const parent = fs.mkdtempSync(path.join(os.tmpdir(), 'agent-reconcile-v2-'));
  const checkout = path.join(parent, 'store');
  try {
    execFileSync('git', ['clone', '--no-tags', '--single-branch', '--branch', REF,
      '--', remote, checkout], {
      encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'],
      timeout: 45000, maxBuffer: 8 * 1024 * 1024,
      env: { ...process.env, GIT_TERMINAL_PROMPT: '0', GIT_NO_REPLACE_OBJECTS: '1' },
    });
    if (git(checkout, ['symbolic-ref', '--short', 'HEAD']) !== REF) {
      fail('not an agent-store checkout');
    }
    return { parent, checkout };
  } catch (error) {
    fs.rmSync(parent, { recursive: true, force: true });
    if (error.message.startsWith('Agent Reconcile:')) throw error;
    fail('authenticated agent-store ref unavailable');
  }
}
function storePort(root) {
  return {
    async load(issue) {
      const record = readIssueWorkflowState(root, issue);
      return { state: record.state, version: record.version, digest: record.digest };
    },
    async cas() {
      fail('plan mode cannot write the Store');
    },
  };
}
async function collectCi({ fetchGitHub, state, now }) {
  if (!SHA40.test(state.thread?.head_sha ?? '')) return null;
  if (!['ci_checking', 'reviewing', 'evaluating', 'accepting',
    'waiting_merge', 'post_merge_acceptance'].includes(state.phase)) return null;
  if (state.pr == null || !Number.isSafeInteger(state.pr.number) ||
      !SHA40.test(state.pr.base_sha ?? '')) return null;
  const pr = await fetchGitHub('pulls/' + state.pr.number);
  if (pr?.head?.sha !== state.thread.head_sha || pr?.base?.sha !== state.pr.base_sha ||
      typeof pr?.base?.ref !== 'string' || !pr.base.ref ||
      pr.base.ref.length > 200 || pr.base.ref.startsWith('/') ||
      pr.base.ref.split('/').includes('..')) {
    // A stale/fork/moved PR binding is never turned into a smaller obligation.
    return null;
  }
  // Trusted policy owners freeze the expected set BEFORE any check-run is
  // read: server-side required contexts, Quality family scope, browser
  // applicability. A policy read failure propagates and is recorded as an
  // unavailable observation by the reconcile loop.
  const declarations = await resolveCiDeclarations({
    fetchGitHub, branch: pr.base.ref, pullNumber: state.pr.number,
    // Issue-selected browser applicability is fail-closed until its trusted
    // selector is wired into this plan-only observer.
    e2e: 'unknown', cases: 'unknown',
  });
  const obligation = freezeCiObligation({
    head_sha: state.thread.head_sha, base_sha: state.pr.base_sha, checks: declarations,
  });
  const ci = await collectExactCheckEvidence({
    fetchGitHub, repository: REPO, obligation,
    head_sha: state.thread.head_sha, base_sha: state.pr.base_sha,
    observed_at: now(),
    pull: state.adoption == null ? null : {
      number: state.pr.number, base_sha: state.pr.base_sha,
      repository_id: state.adoption.repository_id,
    },
  });
  return { verified: true, ...ci };
}

function argValue(argv, name) {
  const index = argv.indexOf(name);
  if (index < 0) return null;
  const value = argv[index + 1];
  if (value == null || value.startsWith('--')) fail('missing value for ' + name);
  return value;
}

function parseAllowedIssues(raw) {
  if (typeof raw !== 'string' || !raw.trim()) return new Set();
  const parsed = new Set();
  for (const part of raw.split(',')) {
    const trimmed = part.trim();
    if (!/^[1-9][0-9]*$/.test(trimmed)) fail('invalid AGENT_RECONCILE_V2_ALLOWED_ISSUES entry');
    parsed.add(Number(trimmed));
  }
  return parsed;
}

function requireApplyActivation(hint) {
  if (process.env.AGENT_RECONCILE_V2_ENABLED !== 'true' ||
      process.env.AGENT_RECONCILE_V2_APPLY_ENABLED !== 'true') {
    fail('--apply is not activated (separately authorized SC-06 canary required)');
  }
  if (hint == null) {
    fail('--apply requires an explicit single --issue N selection');
  }
  const allowed = parseAllowedIssues(process.env.AGENT_RECONCILE_V2_ALLOWED_ISSUES ?? '');
  if (!allowed.has(hint)) {
    fail('--apply refused: Issue #' + hint + ' is not in AGENT_RECONCILE_V2_ALLOWED_ISSUES');
  }
  return { enabled: true, apply: true, explicitSelection: true };
}

async function runGatedAdoption({ argv, hint, now }) {
  requireApplyActivation(hint);
  if (process.env.AGENT_RECONCILE_V2_ADOPT_ENABLED !== 'true' ||
      process.env.GITHUB_REPOSITORY !== REPO || process.env.GITHUB_REF !== 'refs/heads/main' ||
      process.env.GITHUB_EVENT_NAME !== 'workflow_dispatch') fail('adoption is not activated');
  const store = createRemoteStorePort({ remote: process.env.AGENT_STORE_CONTROLLER_REMOTE });
  try {
    const result = await adoptOrdinaryPull({
      fetchGitHub: githubFetcher(process.env.GH_TOKEN, { repository: REPO }),
      store, registry: JSON.parse(fs.readFileSync('automation/agents/registry.json', 'utf8')),
      issue: hint, pull: Number(argValue(argv, '--pull')),
      head: argValue(argv, '--head-sha'), base: argValue(argv, '--base-sha'),
      runId: Number(process.env.GITHUB_RUN_ID), attempt: Number(process.env.GITHUB_RUN_ATTEMPT),
      policySha: process.env.GITHUB_SHA, now: now(),
    });
    console.log(JSON.stringify(result, null, 2));
  } finally {
    await store.close();
  }
}

async function observeCi({ observation, fetchGitHub, state, now }) {
  if (state.adoption != null) {
    if (observation.pr?.state !== 'open' || observation.pr.head_sha !== state.pr.head_sha ||
        observation.pr.base_sha !== state.pr.base_sha) return { ...observation, ci: null };

    const main = await fetchGitHub('branches/main');
    if (main?.protected !== true || main.commit?.sha !== state.adoption.policy_sha) {
      return { ...observation, adoption_invalid: true, ci: null };
    }
    try {
      assertAdoptedPull(await fetchGitHub('pulls/' + state.pr.number), state);
    } catch (error) {
      if (!(error instanceof AdoptionRejected)) throw error;
      return { ...observation, adoption_invalid: true, ci: null };
    }
  }
  const ci = await collectCi({ fetchGitHub, state, now });
  const result = { ...observation, ci };
  if (state.adoption != null && state.phase === 'evaluating' &&
      observation.pr?.state === 'open' && ci?.status === 'pass' &&
      ci.digest === state.ci?.digest && state.review?.outcome === 'approved') {
    result.github_review = await observeIndependentReview({
      fetchGitHub, state, approvedId: Number(process.env.AGENT_ADOPTION_REVIEWER_ID),
    });
  }
  return result;
}

async function runGatedStart({ hint, baseSha, now }) {
  const activation = { ...requireApplyActivation(hint), v2Start: true };
  if (!SHA40.test(baseSha ?? '')) fail('--start requires a 40-hex --base-sha');
  const remote = process.env.AGENT_STORE_CONTROLLER_REMOTE;
  const readToken = process.env.GH_TOKEN ?? process.env.GITHUB_TOKEN;
  const issuerRunId = Number(process.env.GITHUB_RUN_ID ?? 0);
  if (!remote) fail('trusted Store remote required for --start');
  if (!readToken || readToken.length < 8) fail('read-only GitHub token required for --start');
  if (!Number.isSafeInteger(issuerRunId) || issuerRunId < 1) {
    fail('positive GITHUB_RUN_ID required for --start');
  }
  const fetchGitHub = githubFetcher(readToken, { repository: REPO });
  const issueRecord = await fetchGitHub('issues/' + hint);
  const labels = Array.isArray(issueRecord?.labels) ?
    issueRecord.labels.map((l) => typeof l === 'string' ? l : l?.name) : [];
  if (issueRecord?.number !== hint || issueRecord?.state !== 'open' ||
      issueRecord?.pull_request != null || !labels.includes('ai:enabled')) {
    fail('--start refused: Issue #' + hint + ' must be an open non-PR Issue with ai:enabled');
  }
  const registry = JSON.parse(fs.readFileSync('automation/agents/registry.json', 'utf8'));
  const store = createRemoteStorePort({ remote });
  try {
    const start = createAuthorizedStart({ store, registry, activation, now: now() });
    const started = await start({
      issue: hint,
      base_sha: baseSha,
      developer_sha: baseSha,
      developer: 'dev-qwen-01',
      reviewer: 'review-qwen-01',
      acceptor: 'accept-qwen-01',
      authority: {
        repository: REPO,
        event: 'workflow_dispatch',
        permission: 'write',
        ref: 'refs/heads/main',
        run_id: issuerRunId,
      },
    });
    const output = {
      schema_version: 1,
      kind: 'agent_workflow_v2_reconcile_start',
      mode: 'start',
      issue: started.issue,
      version: started.version,
      thread_id: started.thread_id,
      action_id: started.action_id,
    };
    console.log(JSON.stringify(output, null, 2));
  } finally {
    await store.close();
  }
}

async function runGatedApply({ hint, wake, maxRepairRounds, now }) {
  const activation = requireApplyActivation(hint);
  const remote = process.env.AGENT_STORE_CONTROLLER_REMOTE;
  const actionsToken = process.env.ACTIONS_DISPATCH_TOKEN ?? process.env.GH_TOKEN ?? process.env.GITHUB_TOKEN;
  const readToken = process.env.GH_TOKEN ?? process.env.GITHUB_TOKEN ?? actionsToken;
  const privateKey = process.env.STORE_WRITER_PRIVATE_KEY;
  const issuerRunId = Number(process.env.GITHUB_RUN_ID ?? 0);
  if (!remote) fail('trusted Store remote required for --apply');
  if (!actionsToken || actionsToken.length < 8) fail('scoped Actions token required for --apply');
  if (typeof privateKey !== 'string' || !privateKey.trim()) {
    fail('STORE_WRITER_PRIVATE_KEY required for --apply');
  }
  if (!Number.isSafeInteger(issuerRunId) || issuerRunId < 1) {
    fail('positive GITHUB_RUN_ID required for --apply');
  }
  const registry = JSON.parse(fs.readFileSync('automation/agents/registry.json', 'utf8'));
  const signingKey = deriveDispatchKey(privateKey);
  const store = createRemoteStorePort({ remote });
  try {
    const loaded = await store.load(hint);
    if (loaded.state == null) fail('Issue has no durable lifecycle state');
    const fetchGitHub = githubFetcher(readToken, { repository: REPO });
    const factObserver = createFactObserver({
      ports: createProductionObserverPorts({ token: readToken, storeRoot: store.checkoutPath }),
      now,
    });
    const observer = {
      async observe({ issue, state, wake: activeWake }) {
        const observation = await factObserver.observe({ issue, state, wake: activeWake });
        return observeCi({ observation, fetchGitHub, state, now });
      },
      async legacyPr({ issue, state }) {
        return factObserver.legacyPr({ issue, state });
      },
    };
    const effects = createProductionEffects({
      actionsToken, signingKey, issuerRunId, registry, storeRoot: store.checkoutPath, now,
    });
    const config = maxRepairRounds == null ? {} : { max_repair_rounds: maxRepairRounds };
    const runtime = createProductionApplyComposition({
      store, effects, observer, registry, activation, config,
    });
    const summary = await runtime.reconcile({ issue: hint, wake, apply: true });
    const after = await store.load(hint);
    const result = projectReconcileDiagnostic({ summary, state: after.state ?? loaded.state });
    const telemetryState = after.state?.schema_version === 2 ? after.state : null;
    const telemetry = telemetryState == null ? [] : [buildReconcileTelemetry({
      summary, state: telemetryState, now: now(),
    })];
    const output = {
      schema_version: 1,
      kind: 'agent_workflow_v2_reconcile_plan',
      mode: 'apply',
      wake: { source: wake.source, reason: wake.reason },
      cursor: { requested: null, next: null },
      processes: 1,
      results: [result],
      telemetry,
    };
    assertSafeDiagnosticPayload(output);
    console.log(JSON.stringify(output, null, 2));
  } finally {
    signingKey.fill(0);
    await store.close();
  }
}

async function realMain(argv) {
  const adoptMode = argv.includes('--adopt');
  const startMode = argv.includes('--start');
  const applyMode = argv.includes('--apply');
  const planMode = argv.includes('--plan');
  const modes = [adoptMode, startMode, applyMode, planMode].filter(Boolean).length;
  if (modes !== 1) {
    fail('usage: --plan|--apply|--start|--adopt [--issue N] [--cursor N] [--max-issues N] [--wake-source SOURCE]');
  }
  const hintValue = argValue(argv, '--issue');
  const hint = hintValue == null ? null : Number(hintValue);
  if (hint != null && (!Number.isSafeInteger(hint) || hint < 1)) fail('invalid Issue hint');
  const source = argValue(argv, '--wake-source') ?? 'manual';
  const reason = argValue(argv, '--reason') ?? (applyMode ? 'authorized_apply' : 'operator_plan');
  const wake = normalizeReconcileWake({ source, reason, correlation_id: null });
  const now = () => Date.now();
  if (adoptMode) return runGatedAdoption({ argv, hint, now });
  if (startMode) {
    const baseSha = argValue(argv, '--base-sha');
    await runGatedStart({ hint, baseSha, now });
    return;
  }
  if (applyMode) {
    const roundsVal = argValue(argv, '--max-repair-rounds');
    const maxRepairRounds = roundsVal == null ? null : Number(roundsVal);
    if (maxRepairRounds != null && (!Number.isSafeInteger(maxRepairRounds) ||
        maxRepairRounds < 1 || maxRepairRounds > 3)) {
      fail('invalid max-repair-rounds');
    }
    await runGatedApply({ hint, wake, maxRepairRounds, now });
    return;
  }
  const cursorValue = argValue(argv, '--cursor');
  const cursor = cursorValue == null ? null : Number(cursorValue);
  if (cursor != null && (!Number.isSafeInteger(cursor) || cursor < 0)) {
    fail('invalid scan cursor');
  }
  const maxIssuesValue = argValue(argv, '--max-issues');
  const maxIssues = maxIssuesValue == null ? 20 : Number(maxIssuesValue);
  if (!Number.isSafeInteger(maxIssues) || maxIssues < 1 || maxIssues > 100) {
    fail('invalid max-issues');
  }
  const storeRootArg = argValue(argv, '--store-root');
  const storeRoot = storeRootArg == null ? null : path.resolve(storeRootArg);
  let checkout = null;
  let root = storeRoot;
  if (root == null) {
    checkout = cloneStore(process.env.AGENT_STORE_CONTROLLER_REMOTE);
    root = checkout.checkout;
  }
  const token = process.env.GH_TOKEN ?? process.env.GITHUB_TOKEN;
  if (!token) fail('read-only GitHub token required');
  try {
    const store = storePort(root);
    const seed = cursor ?? rotationSeed(process.env.GITHUB_RUN_ID ?? 0);
    const scan = hint == null ? scanLifecycleCandidates({
      storeRoot: root,
      loadState: (issue) => store.load(issue),
      cursor: seed,
      maxIssues,
    }) : null;
    const issues = hint != null ? [hint] : scan.issues.map((entry) => entry.issue);
    if (hint != null) {
      const record = await store.load(hint);
      if (record.state == null) fail('Issue has no durable lifecycle state');
    }
    const fetchGitHub = githubFetcher(token, { repository: REPO });
    const factObserver = createFactObserver({
      ports: createProductionObserverPorts({ token, storeRoot: root }),
      now,
    });
    const observer = {
      async observe({ issue, state, wake: activeWake }) {
        const observation = await factObserver.observe({
          issue, state, wake: activeWake,
        });
        return observeCi({ observation, fetchGitHub, state, now });
      },
      async legacyPr({ issue, state }) {
        return factObserver.legacyPr({ issue, state });
      },
    };
    const ports = { store, observer, effects: null };
    const results = [];
    const telemetry = [];
    for (const issue of issues) {
      const loaded = await store.load(issue);
      const summary = await reconcileOnce({
        issue, wake, ports, now: now(), apply: false,
      });
      results.push(projectReconcileDiagnostic({ summary, state: loaded.state }));
      const telemetryState = loaded.state?.schema_version === 2 ? loaded.state :
        summary.plan?.schema_version === 2 ? summary.plan : null;
      if (telemetryState != null) {
        telemetry.push(buildReconcileTelemetry({
          summary, state: telemetryState, now: now(),
        }));
      }
    }
    const output = {
      schema_version: 1,
      kind: 'agent_workflow_v2_reconcile_plan',
      mode: 'plan',
      wake: { source: wake.source, reason: wake.reason },
      cursor: {
        requested: cursor,
        next: scan == null ? null : scan.next_cursor,
      },
      processes: results.length,
      results,
      telemetry,
    };
    assertSafeDiagnosticPayload(output);
    console.log(JSON.stringify(output, null, 2));
  } finally {
    if (checkout != null) fs.rmSync(checkout.parent, { recursive: true, force: true });
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === path.resolve(process.argv[1])) {
  realMain(process.argv.slice(2)).catch((error) => {
    console.error('::error::' + error.message);
    process.exitCode = 1;
  });
}
