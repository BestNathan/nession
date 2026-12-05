#!/usr/bin/env node
// #2327: trusted-store CLI for Bug publication. It re-validates the stored
// diagnosis against the durable claim, builds the canonical Bug/comment draft
// and records the ledger link. The workflow owns the GitHub Issue write.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createHash } from 'node:crypto';

import {
  readFailureAdmission, readFailureObservation, findCurrentFailureObservation, currentSelectedFailureReplay, currentSelectedReplayRelevance, recordE2EFailureObservation,
  recordFailureAnalysisLinked, recordFailureDispatchCommitted, recordFailurePublicationDeferred, recordFailurePublicationIntent, cancelFailurePublicationBeforePost,
} from './lib/agent/orchestration/e2e-failure-ledger.mjs';
import { buildAnalysisRequest } from './lib/agent/orchestration/e2e-failure-dispatch.mjs';
import {
  analysisMarker, bugDraft, existingBugState, findExistingBug, fingerprintLabel, fingerprintMarker, recurrenceComment, validateDiagnosisForPublication,
} from './lib/agent/publisher/e2e-failure-bug.mjs';
import { e2eFailureAnalysisResult } from './lib/agent/tasks/e2e-failure-analysis.mjs';

function fail(message) { throw new Error('e2e failure analysis publish: ' + message); }

export function plan({ store, fingerprint, analysisRun, diagnosis, issues, currentSha }) {
  if (!/^[a-f0-9]{40}$/.test(currentSha ?? '')) fail('current protected main SHA is required');
  const admission = readFailureAdmission(store, fingerprint);
  const state = admission.state;
  if (!state) return { action: 'SKIP', reason: 'unknown fingerprint admission', fingerprint };
  if (!['in_flight', 'analyzed'].includes(state.status)) {
    return { action: 'SKIP', reason: 'claim is not awaiting a diagnosis: ' + state.status,
      fingerprint, state_version: admission.version };
  }
  if (state.publication_intent) return {action:'BLOCKED_CREATE',fingerprint,reason:'durable CREATE intent requires reconciliation'};
  const dispatched = state.dispatch_run;
  if (!dispatched || dispatched.run_id !== analysisRun?.id || dispatched.run_attempt !== analysisRun?.attempt) {
    fail('analysis run is not the committed dispatch for this claim');
  }
  const latest = state.latest_observation;
  if (!latest) fail('claim has no observation identity');
  const observation = readFailureObservation(store, fingerprint, latest.run_id, latest.run_attempt);
  const request = buildAnalysisRequest({ state, observation });
  const bound = validateDiagnosisForPublication({ diagnosis, request, analysisRun });
  const existing = findExistingBug({ issues, fingerprint,
    boundIssue: state.bug_issue ?? state.prior_bug_issue ?? null });
  const sourceSha = request.source.target_sha;
  const existingState = existing ? existingBugState(existing) : null;
  if (existing && !['open', 'closed'].includes(existingState)) fail('existing Bug state is unknown');
  // Historical observations may be attached to an open Bug as history, but
  // cannot create or reopen a repair obligation without current E2E evidence.
  const currentFailure = sourceSha === currentSha ? {
    run_id: request.source.run_id, run_attempt: request.source.run_attempt, target_sha: currentSha,
    completed_at: request.source.completed_at, artifact_digest: observation.artifact.digest,
  } : (currentSelectedFailureReplay(store, fingerprint, currentSha) ?? findCurrentFailureObservation(store, fingerprint, currentSha));
  if ((!existing || existingState === 'closed') && !currentFailure) {
    const relevance=currentSelectedReplayRelevance(store,fingerprint,currentSha);
    return { action: 'DEFER_REPLAY', reason: relevance==='not-reproduced-current'?
      'comparable selected replay did not reproduce historical failure; no CREATE or REOPEN':
      'historical observation needs comparable current E2E evidence',current_relevance:relevance,
      fingerprint, analysis_id: bound.analysis_id, state_version: admission.version,
      source_sha: sourceSha, current_sha: currentSha, issue_number: existing?.number ?? null };
  }
  if (!existing) {
    const draft = bugDraft({ bound, currentFailure });
    return { action: 'CREATE', fingerprint, analysis_id: bound.analysis_id,
      state_version: admission.version, current_sha: currentSha, source_sha: sourceSha, current_failure: currentFailure, draft };
  }
  if (!Number.isSafeInteger(existing.number) || existing.number < 1) fail('invalid existing Bug');
  return { action: existingState === 'open' ? 'COMMENT' : 'REOPEN',
    fingerprint, analysis_id: bound.analysis_id, state_version: admission.version,
    issue_number: existing.number, current_sha: currentSha, source_sha: sourceSha, current_failure: currentFailure,
    comment: recurrenceComment({ bound, currentFailure }) };
}

// Intent marker is independent of issue prose and never model-authored.
function intentMarker(id) {
  if (!/^[a-f0-9]{64}$/.test(id??'')) fail('invalid publication intent identity');
  return '<!-- nession-e2e-publication-intent: '+id+' -->';
}
function exactMarker(body,marker) {
  return typeof body==='string' && body.split(/\r?\n/).filter(line=>line===marker).length===1;
}
export function prepareCreate({store,publicationPlan,now}) {
  const p=publicationPlan;
  if(p?.action!=='CREATE'||!p.draft||!exactMarker(p.draft.body,fingerprintMarker(p.fingerprint))||
     !exactMarker(p.draft.body,analysisMarker(p.analysis_id))||
     p.draft.body.includes('nession-e2e-publication-intent:')||
     !p.current_failure||p.current_failure.target_sha!==p.current_sha)fail('invalid CREATE plan');
  const draftDigest=createHash('sha256').update(JSON.stringify(p.draft)).digest('hex');
  const result=recordFailurePublicationIntent(store,p.fingerprint,{analysisId:p.analysis_id,
    expectedVersion:p.state_version,currentSha:p.current_sha,draftDigest,now});
  return {intent_id:result.intent.id,marker:intentMarker(result.intent.id),state_version:result.version};
}
export function reconcileCreate({store,fingerprint,analysisId,issues}) {
  const state=readFailureAdmission(store,fingerprint).state;
  if(!state?.publication_intent)return {action:'NONE'};
  const intent=state.publication_intent;
  if(state.analysis_id!==analysisId)return {action:'BLOCKED_CREATE',reason:'analysis epoch mismatch'};
  const marker=intentMarker(intent.id);
  const matches=issues.filter(i=>typeof i.body==='string'&&
    (i.body.includes(fingerprintMarker(fingerprint))||i.body.includes(marker)));
  if(matches.length!==1)return {action:'BLOCKED_CREATE',reason:'uncertain CREATE: no unique Issue; do not repeat POST',intent_id:intent.id};
  const issue=matches[0];
  if(existingBugState(issue)!=='open'||!Number.isSafeInteger(issue.number)||issue.number<1||
     !exactMarker(issue.body,marker)||!exactMarker(issue.body,fingerprintMarker(fingerprint))||
     !exactMarker(issue.body,analysisMarker(analysisId)))return {action:'BLOCKED_CREATE',reason:'uncertain CREATE marker or state mismatch',intent_id:intent.id};
  return {action:'ADOPT_CREATE',issue_number:issue.number,intent_id:intent.id};
}

// Read-only migration inventory. A full marker plus the exact Store binding
// establishes identity; neither an old hash prefix nor a shared Run proves a
// common cause. The caller supplies the complete repository Issue inventory.
export function migrationDryRun({ issues, readBinding, candidateCohorts = [] }) {
  if (!Array.isArray(issues) || typeof readBinding !== 'function') fail('invalid migration inventory');
  if (!Array.isArray(candidateCohorts) || candidateCohorts.some(cohort => !Number.isSafeInteger(cohort?.issue) || cohort.issue < 1 || !Number.isSafeInteger(cohort.source_run_id) || cohort.source_run_id < 1)) fail('invalid candidate cohort input');
  const rows = [];
  const owners = new Map();
  const seenIssues = new Set();
  for (const issue of issues) {
    if (!Number.isSafeInteger(issue?.number) || issue.number < 1 ||
        seenIssues.has(issue.number)) fail('invalid or duplicate migration Issue');
    seenIssues.add(issue.number);
    const body = String(issue.body ?? '');
    const labels = (issue.labels ?? []).map(label => typeof label === 'string' ? label : label.name);
    const legacy = labels.filter(label => /^e2e-fp-[a-f0-9]{16}$/.test(label));
    const markers = [...body.matchAll(/^<!-- nession-e2e-failure-fingerprint: (e2e1:[a-f0-9]{64}) -->\r?$/gm)].map(match => match[1]);
    if (!legacy.length && !markers.length) continue;
    if (!['open', 'closed'].includes(existingBugState(issue))) fail('invalid migration Issue state');
    if (!markers.length || new Set(markers).size !== markers.length) {
      rows.push({ issue: issue.number, title: issue.title ?? null, legacy_labels: legacy,
        disposition: 'blocked', reason: 'missing or duplicate full fingerprint marker', action: 'retain labels; reconcile identity' });
      continue;
    }
    for (const fp of markers) {
      const prior = owners.get(fp);
      if (prior != null) fail('fingerprint appears on multiple migration Issues: ' + prior + ', ' + issue.number);
      owners.set(fp, issue.number);
      const state = readBinding(fp);
      const matches = state?.fingerprint === fp && state?.bug_issue === issue.number &&
        Number.isSafeInteger(state.epoch) && state.epoch > 0;
      const source = matches ? state.first_source ?? null : null;
      const legacyMatches = legacy.every(label => markers.some(marker => fingerprintLabel(marker) === label));
      const ready = matches && legacyMatches && labels.includes('source:e2e');
      rows.push({ issue: issue.number, title: issue.title ?? null, state: existingBugState(issue),
        fingerprint: fp, epoch: matches ? state.epoch : null, legacy_labels: legacy,
        fixed_source_label: labels.includes('source:e2e'), store_binding: state?.bug_issue ?? null,
        original_source: source, latest_observation: matches ? state.latest_observation ?? null : null,
        observed_kind: labels.find(label => label.startsWith('e2e-failure:')) ?? null,
        cause_certainty: 'unknown', current_relevance: 'unverified',
        disposition: ready ? 'identity_verified_replay_or_evidence_pending' : 'blocked',
        candidate_cohorts: [],
        action: ready ? 'retain evidence and Issue; obtain comparable current replay' :
          'retain labels; reconcile binding, marker or source label' });
    }
  }
  // Candidate cohort data is supplied by the caller, never hard-coded in the
  // generic collector. A shared source run does not authorize association.
  for (const row of rows) {
    row.candidate_cohorts = candidateCohorts.filter(cohort => seenIssues.has(cohort.issue) &&
      cohort.source_run_id === row.original_source?.run_id).map(cohort => cohort.issue);
  }
  return { schema_version: 1, kind: 'e2e_fingerprint_migration_dry_run',
    rows: rows.sort((a,b) => a.issue-b.issue || String(a.fingerprint).localeCompare(String(b.fingerprint))),
    identity_ready: rows.length > 0 && rows.every(row => row.disposition === 'identity_verified_replay_or_evidence_pending'),
    label_retirement_authorized: false,
    note: 'Read-only identity audit; not a live replay, incident association, closure, or cutover authorization.' };
}

// Durable pending work must remain discoverable even after the original
// analysis run falls outside GitHub's recent-run window. Only current
// matching failures are eligible; a classifier replay is not E2E evidence.
export function deferredPublicationCandidates({ store, currentSha, limit = 20 }) {
  if (!/^[a-f0-9]{40}$/.test(currentSha ?? '') || !Number.isSafeInteger(limit) || limit < 1 || limit > 64) fail('invalid deferred publication scan');
  const dir = path.join(store, 'e2e-failures');
  if (!fs.existsSync(dir)) return [];
  const stat = fs.lstatSync(dir);
  if (!stat.isDirectory() || stat.isSymbolicLink()) fail('unsafe failure ledger directory');
  const result = [];
  for (const key of fs.readdirSync(dir).filter(name => /^[a-f0-9]{64}$/.test(name)).sort()) {
    const fp = 'e2e1:' + key;
    const state = readFailureAdmission(store, fp).state;
    if (!state || (!state.publication_intent && state.publication_triage?.status !== 'replay_pending') ||
        !['in_flight','analyzed'].includes(state.status) || state.dispatch_intent?.status !== 'committed') continue;
    const current = state.publication_intent ? null : (currentSelectedFailureReplay(store,fp,currentSha) ?? findCurrentFailureObservation(store, fp, currentSha));
    if (!state.publication_intent && !current) continue;
    const run = state.dispatch_run;
    if (!Number.isSafeInteger(run?.run_id) || run.run_id < 1 ||
        !Number.isSafeInteger(run?.run_attempt) || run.run_attempt < 1) fail('invalid deferred analysis run identity');
    result.push({ fingerprint: fp, run_id: run.run_id, run_attempt: run.run_attempt,
      source_sha: currentSha, evidence_run_id: current?.run_id ?? null,
      deferred_at: state.publication_intent?.at ?? state.publication_triage.at });
  }
  return result.sort((a,b) => Date.parse(a.deferred_at)-Date.parse(b.deferred_at) ||
    a.run_id-b.run_id).slice(0,limit);
}

export function record({ store, fingerprint, analysisId, bugIssue, intentId = null }) {
  const receipt = recordFailureAnalysisLinked(store, fingerprint, { analysisId, bugIssue, intentId });
  return { action: 'LINKED', fingerprint, analysis_id: analysisId,
    bug_issue: bugIssue, state_version: receipt.version };
}

// The publisher never closes a Bug; it only creates, comments or reopens. A
// trusted closer must call this policy, which requires the record's verified
// fixed SHA to be bound to a trusted replay AND an authorized acceptance
// receipt for the same fingerprint and exact SHA. Anything else is rejected.
// The self-test below pins both the publisher's action set and every refusal.
export const PUBLISH_ACTIONS = Object.freeze(['CREATE', 'COMMENT', 'REOPEN']);

export function authorizedBugClosure({ state, acceptance } = {}) {
  if (!state || typeof state !== 'object' || Array.isArray(state)) {
    return { allowed: false, reason: 'missing admission state' };
  }
  if (state.status !== 'resolved' || state.verified_fix !== true) {
    return { allowed: false, reason: 'fix is not verified' };
  }
  const fixedSha = String(state.fixed_sha ?? '');
  const replay = state.verified_fix_replay;
  if (!/^[a-f0-9]{40}$/.test(fixedSha) || !replay ||
      String(replay.sha ?? '') !== fixedSha || replay.verified !== true) {
    return { allowed: false, reason: 'fixed SHA is not bound to a trusted replay' };
  }
  if (!acceptance || typeof acceptance !== 'object' || Array.isArray(acceptance)) {
    return { allowed: false, reason: 'missing authorized acceptance receipt' };
  }
  if (acceptance.authorized !== true ||
      acceptance.fingerprint !== state.fingerprint ||
      String(acceptance.sha ?? '') !== fixedSha ||
      acceptance.result !== 'Pass' ||
      !Number.isSafeInteger(acceptance.run_id) || acceptance.run_id < 1 ||
      !Number.isSafeInteger(acceptance.run_attempt) || acceptance.run_attempt < 1) {
    return { allowed: false, reason: 'acceptance receipt is not authorized for this fixed SHA' };
  }
  return { allowed: true, fingerprint: state.fingerprint, fixed_sha: fixedSha,
    acceptance_run_id: acceptance.run_id, acceptance_run_attempt: acceptance.run_attempt };
}

function selfTest() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'e2e-failure-publish-'));
  try {
    const now = '2026-10-25T10:00:00Z';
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
    const claim = recordE2EFailureObservation(root, observation, { now });
    const fingerprint = claim.fingerprint;
    recordFailureDispatchCommitted(root, fingerprint, { now, runId: 77, runAttempt: 1,
      wakeRunId: 88, wakeAttempt: 1 });
    const request = {
      source: { repository: 'BestNathan/nession', workflow_name: 'E2E / Full Regression',
        run_id: 40170599831, run_attempt: 1, target_sha: '1'.repeat(40),
        environment_id: 'main', completed_at: '2026-10-25T06:51:28Z' },
      fingerprint,
      failed_tests: [{ id: 'terminal-attach', kind: 'assertion_failed' }],
      evidence: [{ type: 'log', ref: 'signature:terminal-attach',
        excerpt: 'kind=assertion_failed; frame=web/src/terminal/Terminal.spec.ts:42' }],
      candidate_issues: [],
    };
    const diagnosis = e2eFailureAnalysisResult(request, JSON.stringify({
      failure_category: 'product_regression', failed_test_ids: ['terminal-attach'],
      expected: 'buffer equals 42', actual: 'buffer equals 41',
      evidence: [{ type: 'log', ref: 'signature:terminal-attach', note: 'signature' }],
      suspected_locations: [{ path: 'web/src/terminal/Terminal.tsx', line: 120, reason: 'render' }],
      causal_hypothesis: { summary: 'render truncates the final line', confidence: 'medium', status: 'hypothesis' },
      reproducible_steps: ['attach once'], proposed_regression_test: null,
      candidate_issues: [], unknowns: [],
    }));
    const analysisRun = { id: 77, attempt: 1, name: 'Agent / E2E Failure Analysis',
      path: '.github/workflows/agent-e2e-failure-analysis.yml', event: 'workflow_dispatch',
      head_branch: 'main', repository: { full_name: 'BestNathan/nession' },
      conclusion: 'success', display_title: 'E2E Failure Analysis ' + fingerprint.slice(5) + ':1',
      html_url: 'https://github.com/BestNathan/nession/actions/runs/77' };
    const currentSha = request.source.target_sha;
    const created = plan({ store: root, fingerprint, analysisRun, diagnosis, issues: [], currentSha });
    assert.equal(created.action, 'CREATE');
    const historical = plan({ store: root, fingerprint, analysisRun, diagnosis, issues: [], currentSha: 'e'.repeat(40) });
    assert.equal(historical.action, 'DEFER_REPLAY');
    assert.equal(historical.source_sha, currentSha);
    const deferred = recordFailurePublicationDeferred(root, fingerprint, {
      analysisId: historical.analysis_id, sourceSha: historical.source_sha, currentSha: historical.current_sha, now });
    assert.equal(deferred.state.publication_triage.status, 'replay_pending');
    assert.equal(deferred.state.status, 'in_flight');
    assert.equal(recordFailurePublicationDeferred(root, fingerprint, {
      analysisId: historical.analysis_id, sourceSha: historical.source_sha, currentSha: historical.current_sha, now }).replayed, true);
    assert.throws(() => recordFailurePublicationDeferred(root, fingerprint, {
      analysisId: historical.analysis_id, sourceSha: 'f'.repeat(40), currentSha: historical.current_sha, now }), /does not bind/);
    assert.throws(() => plan({ store: root, fingerprint, analysisRun, diagnosis, issues: [] }), /current protected main SHA/);
    assert.ok(created.draft.body.includes('fingerprint: ' + fingerprint));
    const marker = '<!-- nession-e2e-failure-fingerprint: ' + fingerprint + ' -->';
    const commented = plan({ store: root, fingerprint, analysisRun, diagnosis, currentSha,
      issues: [{ number: 9, state: 'OPEN', body: marker }] });
    assert.equal(commented.action, 'COMMENT');
    assert.equal(commented.issue_number, 9);
    assert.match(commented.comment, /no additional analysis Agent was invoked/);
    const reopened = plan({ store: root, fingerprint, analysisRun, diagnosis, currentSha,
      issues: [{ number: 9, state: 'CLOSED', body: marker }] });
    assert.equal(reopened.action, 'REOPEN');
    assert.equal(plan({ store: root, fingerprint, analysisRun, diagnosis, currentSha: 'e'.repeat(40),
      issues: [{ number: 9, state: 'CLOSED', body: marker }] }).action, 'DEFER_REPLAY');
    assert.equal(plan({ store: root, fingerprint, analysisRun, diagnosis, currentSha: 'e'.repeat(40),
      issues: [{ number: 9, state: 'OPEN', body: marker }] }).action, 'COMMENT');
    // A later independently authenticated failure at the exact current SHA
    // can qualify the same fingerprint without another model invocation.
    const newer = recordE2EFailureObservation(root, { ...observation, source: {
      ...observation.source, run_id: 40170599832, target_sha: 'e'.repeat(40),
      completed_at: '2026-10-25T10:15:00Z' } }, { now: '2026-10-25T10:16:00Z' });
    assert.equal(newer.analysis_id, created.analysis_id);
    const current = plan({ store: root, fingerprint, analysisRun, diagnosis, issues: [], currentSha: 'e'.repeat(40) });
    assert.equal(current.action, 'CREATE');
    assert.equal(current.current_failure.run_id, 40170599832);
    assert.equal(deferredPublicationCandidates({ store: root, currentSha: 'e'.repeat(40) })[0].run_id, 77);
    assert.deepEqual(deferredPublicationCandidates({ store: root, currentSha: 'f'.repeat(40) }), []);
    assert.match(current.draft.body, /Current relevance: \*\*reproduced-current\*\*/);
    assert.equal(plan({ store: root, fingerprint, analysisRun, diagnosis, issues: [], currentSha: 'f'.repeat(40) }).action, 'DEFER_REPLAY');
    // A diagnosis from a different claimed run is rejected before any draft.
    assert.throws(() => plan({ store: root, fingerprint,
      analysisRun: { ...analysisRun, id: 78 }, diagnosis, issues: [], currentSha }), /not the committed dispatch/);
    const cancelled = prepareCreate({store:root,publicationPlan:current,now});
    assert.throws(()=>cancelFailurePublicationBeforePost(root,fingerprint,{analysisId:created.analysis_id,intentId:'f'.repeat(64),now}),/mismatch/);
    cancelFailurePublicationBeforePost(root,fingerprint,{analysisId:created.analysis_id,intentId:cancelled.intent_id,now});
    const replanned=plan({store:root,fingerprint,analysisRun,diagnosis,issues:[],currentSha:'e'.repeat(40)});
    const intent = prepareCreate({store:root,publicationPlan:replanned,now});
    assert.throws(()=>prepareCreate({store:root,publicationPlan:current,now}),/existing CREATE intent/);
    assert.equal(reconcileCreate({store:root,fingerprint,analysisId:created.analysis_id,issues:[]}).action,'BLOCKED_CREATE');
    assert.equal(deferredPublicationCandidates({store:root,currentSha:'f'.repeat(40)})[0].run_id,77);
    const actual={number:9,state:'open',body:current.draft.body+'\n'+intent.marker};
    assert.equal(reconcileCreate({store:root,fingerprint,analysisId:created.analysis_id,issues:[actual]}).action,'ADOPT_CREATE');
    assert.equal(reconcileCreate({store:root,fingerprint,analysisId:created.analysis_id,issues:[actual,{...actual,number:10}]}).action,'BLOCKED_CREATE');
    assert.equal(reconcileCreate({store:root,fingerprint,analysisId:created.analysis_id,issues:[{...actual,body:marker}]}).action,'BLOCKED_CREATE');
    assert.throws(()=>record({store:root,fingerprint,analysisId:created.analysis_id,bugIssue:9}),/intent mismatch/);
    const linked = record({ store: root, fingerprint, analysisId: created.analysis_id, bugIssue: 9, intentId:intent.intent_id });
    assert.equal(linked.action, 'LINKED');
    const admission = readFailureAdmission(root, fingerprint);
    assert.equal(admission.state.status, 'issue_linked');
    assert.equal(admission.state.bug_issue, 9);
    assert.equal(admission.state.publication_triage, undefined);
    assert.deepEqual(deferredPublicationCandidates({ store: root, currentSha: 'e'.repeat(40) }), []);
    assert.equal(plan({ store: root, fingerprint, analysisRun, diagnosis, issues: [], currentSha }).action, 'SKIP');
    assert.throws(() => record({ store: root, fingerprint, analysisId: created.analysis_id, bugIssue: 10 }),
      /cannot replace durable Bug binding/);
    // The publisher never emits a close action; a trusted closer must satisfy
    // the authorizedBugClosure policy (verified fixed-SHA replay + authorized
    // acceptance bound to the same fingerprint and SHA).
    const fixedSha = 'd'.repeat(40);
    const resolved = { fingerprint, status: 'resolved', verified_fix: true,
      fixed_sha: fixedSha,
      verified_fix_replay: { sha: fixedSha, verified: true, run_id: 501, run_attempt: 1 } };
    const acceptance = { authorized: true, fingerprint, sha: fixedSha, result: 'Pass',
      run_id: 601, run_attempt: 1 };
    assert.deepEqual(authorizedBugClosure({ state: resolved, acceptance }),
      { allowed: true, fingerprint, fixed_sha: fixedSha,
        acceptance_run_id: 601, acceptance_run_attempt: 1 });
    assert.equal(authorizedBugClosure({ state: resolved, acceptance: null }).reason,
      'missing authorized acceptance receipt');
    assert.equal(authorizedBugClosure({ state: resolved,
      acceptance: { ...acceptance, authorized: false } }).reason,
    'acceptance receipt is not authorized for this fixed SHA');
    assert.equal(authorizedBugClosure({ state: resolved,
      acceptance: { ...acceptance, fingerprint: 'e2e1:' + 'f'.repeat(64) } }).reason,
    'acceptance receipt is not authorized for this fixed SHA');
    assert.equal(authorizedBugClosure({ state: resolved,
      acceptance: { ...acceptance, sha: 'e'.repeat(40) } }).reason,
    'acceptance receipt is not authorized for this fixed SHA');
    assert.equal(authorizedBugClosure({ state: { ...resolved, fixed_sha: undefined },
      acceptance }).reason, 'fixed SHA is not bound to a trusted replay');
    assert.equal(authorizedBugClosure({ state: { ...resolved, verified_fix: false },
      acceptance }).reason, 'fix is not verified');
    assert.ok(!PUBLISH_ACTIONS.includes('CLOSE'), 'the publisher never closes a Bug');
    for (const action of ['CREATE', 'COMMENT', 'REOPEN']) {
      assert.ok(PUBLISH_ACTIONS.includes(action));
    }
    // Synthetic fixtures of the named backlog, not live replay evidence.
    const backlog = [4913,4937,4938,4939,4940,4941,4942,4943,4944,4945,4946,4947,4977,4978,4979];
    const bindings = new Map();
    const fixtures = backlog.map((number, index) => {
      const fp = 'e2e1:' + (index+1).toString(16).padStart(64, '0');
      const runId = number >= 4938 && number <= 4946 && number !== 4939 ? 46599119412 : 40801551641;
      bindings.set(fp, { fingerprint: fp, bug_issue: number, epoch: 1, first_source: { run_id: runId, run_attempt: 1 } });
      return { number, title: 'synthetic backlog fixture', state: 'open', body: fingerprintMarker(fp),
        labels: ['source:e2e', fingerprintLabel(fp)] };
    });
    const report = migrationDryRun({ issues: [...fixtures, { number: 4840, state: 'open', body: 'manual cohort' }],
      readBinding: fp => bindings.get(fp), candidateCohorts: [{ issue: 4840, source_run_id: 46599119412 }] });
    assert.equal(report.rows.length, 15);
    assert.ok(report.identity_ready);
    assert.equal(report.label_retirement_authorized, false);
    assert.equal(report.rows.filter(row => row.candidate_cohorts.includes(4840)).length, 8);
    assert.ok(report.rows.every(row => row.current_relevance === 'unverified' && row.cause_certainty === 'unknown'));
    const badReport = migrationDryRun({ issues: fixtures, readBinding: () => null });
    assert.equal(badReport.identity_ready, false);
    assert.throws(() => migrationDryRun({ issues: [fixtures[0], { ...fixtures[0], number: 9999 }],
      readBinding: fp => bindings.get(fp) }), /multiple migration Issues/);
    console.log('e2e failure analysis publish closure policy self-test: passed');
    console.log('e2e failure analysis publish CLI self-test: passed');
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}

function main() {
  const [command, ...args] = process.argv.slice(2);
  if (command === 'self-test') return selfTest();
  if (command === 'plan') {
    const [store, fingerprint, analysisRunFile, diagnosisFile, issuesFile, out, currentSha, protocol] = args;
    if (!store || !fingerprint || !analysisRunFile || !diagnosisFile || !issuesFile || !out) {
      fail('usage: plan STORE FINGERPRINT ANALYSIS_RUN_JSON DIAGNOSIS_JSON ISSUES_JSON OUT CURRENT_MAIN_SHA');
    }
    const result = plan({
      store, fingerprint, currentSha,
      analysisRun: JSON.parse(fs.readFileSync(analysisRunFile, 'utf8')),
      diagnosis: JSON.parse(fs.readFileSync(diagnosisFile, 'utf8')),
      issues: JSON.parse(fs.readFileSync(issuesFile, 'utf8')),
    });
    if(result.action==='CREATE'&&protocol!=='intent-v1'){
      result.action='BLOCKED_CREATE';
      result.reason='publisher workflow has not activated the durable intent protocol';
      delete result.draft;
    }
    fs.writeFileSync(out, JSON.stringify(result, null, 2) + '\n');
    return;
  }
  if (command === 'prepare-create') {
    const [store,planFile,out]=args;
    const result=prepareCreate({store,publicationPlan:JSON.parse(fs.readFileSync(planFile,'utf8'))});
    fs.writeFileSync(out,JSON.stringify(result,null,2)+'\n');
    return;
  }
  if (command === 'cancel-before-post') {
    const [store,fingerprint,analysisId,intentId]=args;
    cancelFailurePublicationBeforePost(store,fingerprint,{analysisId,intentId});
    return;
  }
  if (command === 'reconcile-create') {
    const [store,fingerprint,analysisId,issuesFile,out]=args;
    const result=reconcileCreate({store,fingerprint,analysisId,issues:JSON.parse(fs.readFileSync(issuesFile,'utf8'))});
    fs.writeFileSync(out,JSON.stringify(result,null,2)+'\n');
    return;
  }
  if (command === 'migration-dry-run') {
    const [store, issuesFile, out, cohortsFile] = args;
    if (!store || !issuesFile || !out) fail('usage: migration-dry-run STORE ISSUES_JSON OUT');
    const result = migrationDryRun({ issues: JSON.parse(fs.readFileSync(issuesFile, 'utf8')),
      candidateCohorts: cohortsFile ? JSON.parse(fs.readFileSync(cohortsFile, 'utf8')) : [],
      readBinding: fp => readFailureAdmission(store, fp).state });
    fs.writeFileSync(out, JSON.stringify(result, null, 2) + '\n');
    return;
  }
  if (command === 'defer') {
    const [store, fingerprint, analysisId, sourceSha, currentSha] = args;
    if (!store || !fingerprint || !analysisId || !sourceSha || !currentSha) fail('usage: defer STORE FINGERPRINT ANALYSIS_ID SOURCE_SHA CURRENT_SHA');
    const receipt = recordFailurePublicationDeferred(store, fingerprint, { analysisId, sourceSha, currentSha });
    process.stdout.write(JSON.stringify({ action: 'DEFER_REPLAY', fingerprint, state_version: receipt.version, replayed: receipt.replayed === true }) + '\n');
    return;
  }
  if (command === 'record') {
    const [store, fingerprint, analysisId, bugIssue, intentId = null] = args;
    if (!store || !fingerprint || !analysisId) fail('usage: record STORE FINGERPRINT ANALYSIS_ID BUG_ISSUE');
    process.stdout.write(JSON.stringify(record({
      store, fingerprint, analysisId, bugIssue: Number(bugIssue), intentId,
    })) + '\n');
    return;
  }
  fail('usage: self-test | plan STORE FINGERPRINT ANALYSIS_RUN_JSON DIAGNOSIS_JSON ISSUES_JSON OUT CURRENT_MAIN_SHA | record STORE FINGERPRINT ANALYSIS_ID BUG_ISSUE');
}

if (process.argv[1] && path.resolve(process.argv[1]) === new URL(import.meta.url).pathname) {
  try {
    main();
  } catch (error) {
    console.error('e2e-failure-analysis-publish: ' + (error instanceof Error ? error.message : String(error)));
    process.exitCode = 2;
  }
}
