#!/usr/bin/env node
// #2327: deterministic Bug publication contract for an authenticated E2E
// failure diagnosis. This module owns the diagnosis re-validation, the hidden
// fingerprint identity, the Bug/comment draft and the Issue-contract check. It
// performs no GitHub call, Store write or model call; the trusted publisher
// workflow creates/updates the Issue and records the ledger link.
import assert from 'node:assert/strict';
import { auditIssue } from '../../../issue-contract.mjs';
import { e2eFailureAnalysisResult } from '../tasks/e2e-failure-analysis.mjs';

const REPO = 'BestNathan/nession';
const ANALYSIS_NAME = 'Agent / E2E Failure Analysis';
const ANALYSIS_PATH = '.github/workflows/agent-e2e-failure-analysis.yml';
const TITLE_PREFIX = 'E2E Failure Analysis ';
const ANALYSIS_ID = /^([a-f0-9]{64}):([1-9][0-9]*)$/;
const AREA_BY_PREFIX = [
  ['web/', 'web'], ['e2e/', 'test'], ['scripts/', 'ci'], ['docs/', 'documentation'],
  ['crates/nession-agent/', 'agent'], ['crates/nession-server/', 'server'],
  ['crates/nession-protocol/', 'protocol'], ['crates/nession-cli/', 'cli'],
];

function fail(message) { throw new Error('e2e failure bug publisher: ' + message); }
function digestOf(fingerprint) {
  if (typeof fingerprint !== 'string' || !/^e2e1:[a-f0-9]{64}$/.test(fingerprint)) fail('invalid fingerprint');
  return fingerprint.slice(5);
}

export function fingerprintLabel(fingerprint) {
  return 'e2e-fp-' + digestOf(fingerprint).slice(0, 16);
}

export function fingerprintMarker(fingerprint) {
  return '<!-- nession-e2e-failure-fingerprint: ' + fingerprint + ' -->';
}

export function analysisMarker(analysisId) {
  if (!ANALYSIS_ID.test(analysisId)) fail('invalid analysis id');
  return '<!-- nession-e2e-failure-analysis: ' + analysisId + ' -->';
}

// Re-run the canonical bounded schema against the trusted request and require
// the stored diagnosis to be byte-identical after re-validation. The Agent run
// must be the authenticated main dispatch that carries the same analysis id.
export function validateDiagnosisForPublication({ diagnosis, request, analysisRun }) {
  if (!diagnosis || diagnosis.kind !== 'e2e_failure_diagnosis') fail('not a stored diagnosis record');
  const model = {
    failure_category: diagnosis.failure_category,
    failed_test_ids: [...diagnosis.failed_test_ids],
    expected: diagnosis.expected,
    actual: diagnosis.actual,
    evidence: diagnosis.evidence.map((item) => ({ type: item.type, ref: item.ref, note: item.note })),
    suspected_locations: diagnosis.suspected_locations.map((item) => ({
      path: item.path, line: item.line, reason: item.reason })),
    causal_hypothesis: { ...diagnosis.causal_hypothesis },
    reproducible_steps: [...diagnosis.reproducible_steps],
    proposed_regression_test: diagnosis.proposed_regression_test
      ? { ...diagnosis.proposed_regression_test } : null,
    candidate_issues: [...diagnosis.candidate_issues],
    unknowns: [...diagnosis.unknowns],
  };
  const revalidated = e2eFailureAnalysisResult(request, JSON.stringify(model));
  assert.deepEqual(JSON.parse(JSON.stringify(revalidated)), JSON.parse(JSON.stringify(diagnosis)));

  const run = analysisRun;
  if (!run || run.name !== ANALYSIS_NAME || run.path !== ANALYSIS_PATH ||
      run.event !== 'workflow_dispatch' || run.head_branch !== 'main' ||
      run.repository?.full_name !== REPO || run.conclusion !== 'success' ||
      !Number.isSafeInteger(run.id) || run.id < 1 ||
      !Number.isSafeInteger(run.attempt) || run.attempt < 1) {
    fail('analysis run is not an authenticated completed main dispatch');
  }
  const title = String(run.display_title ?? '');
  if (!title.startsWith(TITLE_PREFIX)) fail('analysis run does not carry an analysis id');
  const id = title.slice(TITLE_PREFIX.length).trim();
  const match = ANALYSIS_ID.exec(id);
  if (!match || match[1] !== digestOf(diagnosis.fingerprint)) {
    fail('analysis run id does not bind the diagnosis fingerprint');
  }
  return Object.freeze({ analysis_id: id, epoch: Number(match[2]), diagnosis, request,
    analysis_run: { id: run.id, attempt: run.attempt, url: run.html_url ?? null } });
}

function areaOf(diagnosis) {
  for (const location of diagnosis.suspected_locations) {
    const prefix = AREA_BY_PREFIX.find(([start]) => location.path.startsWith(start));
    if (prefix) return prefix[1];
  }
  return 'ci';
}

// V1 diagnoses carry hypotheses, not verified causes. Derive the visible
// symptom only from authenticated request fields, never from model prose.
const OBSERVED_KIND = Object.freeze({
  assertion_failed: { symptom: 'assertion failed', label: 'e2e-failure:assertion' },
  test_timeout: { symptom: 'test timed out', label: 'e2e-failure:timeout' },
  harness_error: { symptom: 'test harness error', label: 'e2e-failure:reporting' },
  environment_error: { symptom: 'test environment error', label: 'e2e-failure:setup' },
});
const UNKNOWN_OBSERVED_KIND = Object.freeze({ symptom: 'failure observed', label: 'e2e-failure:unknown' });
const VISUAL_SURFACE = Object.freeze({
  'fixture-visual': 'Web Visual Fixture',
  'fixture-visual-web-compact': 'Web Compact Fixture',
  'fixture-visual-app': 'App Visual Fixture',
  'fixture-visual-app-compact': 'App Compact Fixture',
  'fixture-visual-app-landscape': 'App Landscape Fixture',
});

function observedFailure(request, testIds) {
  const tests = request.failed_tests.filter((item) => testIds.includes(item.id));
  const kinds = [...new Set(tests.map((item) => Object.hasOwn(OBSERVED_KIND, item.kind) ? OBSERVED_KIND[item.kind] : UNKNOWN_OBSERVED_KIND))];
  const symptom = kinds.length === 0 ? UNKNOWN_OBSERVED_KIND.symptom : kinds.length === 1 ? kinds[0].symptom : 'multiple failures observed';
  const failureLabel = kinds.length === 1 ? kinds[0].label : UNKNOWN_OBSERVED_KIND.label;
  const single = testIds.length === 1 ? testIds[0] : null;
  const surface = single ? (Object.hasOwn(VISUAL_SURFACE, single) ? VISUAL_SURFACE[single] : 'E2E ' + single) : 'E2E' + (testIds.length ? ' ' + testIds.slice(0, 3).join(', ') : '');
  // Only a bounded source frame in a host-supplied signature is eligible.
  // A visual spec can contain functional assertions or capture failures.
  const frames = new Set();
  for (const item of request.evidence ?? []) {
    if (!single || item.type !== 'log' || item.ref !== 'signature:' + single) continue;
    const match = /(?:^|;\s*)frame=([A-Za-z0-9_./-]+\.spec\.[jt]sx?:[0-9]+(?::[0-9]+)?)(?=\s*;|$)/.exec(item.excerpt);
    if (match) frames.add(match[1].split('/').at(-1));
  }
  const frame = frames.size === 1 ? [...frames][0] : null;
  const title = ('Bug: ' + surface + ' — ' + symptom + (frame ? ' at ' + frame : '') +
    '; investigation needed').slice(0, 240);
  return { title, symptom, frame, surface, failureLabel };
}

function summaryText(value) {
  // Model values are evidence leads, not Markdown or metadata instructions.
  return String(value ?? 'Unavailable').replace(/[&<>@`]/g, (ch) =>
    ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '@': '&#64;', '`': '&#96;' })[ch]);
}

function impactOf(diagnosis) {
  switch (diagnosis.failure_category) {
    case 'product_regression':
      return 'The authenticated failure affects applicable E2E qualification. The proposed product-regression classification is a hypothesis, not a verified product defect. Unrelated Issues are not blocked.';
    case 'environment_or_setup':
      return 'Suspected environment/CI setup impact; confirm the cause before assigning a repair. No product defect is established.';
    case 'infrastructure_timeout':
      return 'Suspected infrastructure timeout; confirm with runtime evidence. No product defect is established.';
    case 'harness_or_reporting':
      return 'Suspected harness/reporting impact; preserve the failure evidence and confirm the failing boundary.';
    case 'test_flake':
      return 'Suspected test flake; comparable replay is required to distinguish non-determinism from a persistent defect.';
    default:
      return 'The failure was observed but repeatability and cause are unverified; investigate before any product-defect claim.';
  }
}

export function bugDraft({ bound, currentFailure = null }) {
  const { diagnosis, request, analysis_run: run, analysis_id: analysisId } = bound;
  const testIds = diagnosis.failed_test_ids;
  const observed = observedFailure(request, testIds);
  const title = observed.title;
  const steps = diagnosis.reproducible_steps.length
    ? diagnosis.reproducible_steps.map((step) => '- ' + step).join('\n')
    : '- No deterministic local steps: rely on the authenticated run evidence below.';
  const locations = diagnosis.suspected_locations.length
    ? diagnosis.suspected_locations.map((item) =>
      '- `' + item.path + (item.line ? ':' + item.line : '') + '` — ' + item.reason).join('\n')
    : '- Not localized by the available evidence.';
  const unknowns = diagnosis.unknowns.length
    ? diagnosis.unknowns.map((item) => '- ' + item).join('\n')
    : '- None recorded.';
  const regression = diagnosis.proposed_regression_test
    ? '- Add or adjust `' + diagnosis.proposed_regression_test.path + '` asserting: ' +
      diagnosis.proposed_regression_test.assertion
    : '- No narrow regression test was proposed; triage the evidence first.';
  const e2eIds = testIds.filter((id) => /^[a-z0-9][a-z0-9-]*$/.test(id));
  const e2eRegression = e2eIds.length
    ? e2eIds.map((id) => '- ' + id).join('\n')
    : '- none: the failing test id is not a browser spec stem; the run evidence is authoritative.';
  const body = [
    fingerprintMarker(diagnosis.fingerprint),
    analysisMarker(analysisId),
    '',
    '## Description',
    '',
    '**Failure summary:** ' + observed.surface + ' — ' + observed.symptom + (observed.frame ? ' at ' + observed.frame : '') + '.',
    '',
    '- Cause: **unknown / not verified**; see the bounded hypothesis below.',
    currentFailure ? '- Current relevance: **reproduced-current**; [matching failure receipt](https://github.com/' + REPO + '/actions/runs/' + currentFailure.run_id + '/attempts/' + currentFailure.run_attempt + ') at `' + currentFailure.target_sha + '`.' :
      '- Current relevance: **unverified**; compare with a current source-aligned replay or equivalent authenticated evidence.',
    '- Analysis-reported expected: ' + summaryText(diagnosis.expected),
    '- Analysis-reported actual: ' + summaryText(diagnosis.actual),
    '- Next action: obtain the exact assertion/error output, inspect evidence and verify current relevance before choosing a fix.',
    '',
    'An authenticated E2E / Full Regression run failed for `' + testIds.join('`, `') + '`.',
    '',
    '- Source run: `' + request.source.run_id + '/' + request.source.run_attempt + '`',
    '- Target SHA: `' + request.source.target_sha + '`',
    '- Environment: `' + request.source.environment_id + '`',
    '- Source completed at: `' + request.source.completed_at + '`',
    '- Source evidence: [original run/attempt](https://github.com/' + REPO + '/actions/runs/' + request.source.run_id + '/attempts/' + request.source.run_attempt + ')',
    '- Proposed failure category (hypothesis): `' + diagnosis.failure_category + '`',
    '- Fingerprint: `' + diagnosis.fingerprint + '` (epoch ' + bound.epoch + ')',
    '',
    '## Reproduction',
    '',
    steps,
    '',
    '## Investigation Status',
    '',
    'A read-only analysis Agent produced a bounded **hypothesis**, not a verified root cause.',
    '',
    '- Hypothesis (confidence `' + diagnosis.causal_hypothesis.confidence + '`): ' +
      diagnosis.causal_hypothesis.summary,
    '- Evidence:',
    ...(diagnosis.evidence.length
      ? diagnosis.evidence.map((item) => '  - `' + item.type + '` `' + item.ref + '` — ' + item.note)
      : ['  - The authenticated run and its failure signatures (no model-readable logs were supplied).']),
    '- Unknowns:',
    ...unknowns.split('\n').map((line) => (line.startsWith('- ') ? '  ' + line : line)),
    '',
    '## Impact',
    '',
    impactOf(diagnosis),
    '',
    '## Fix Direction',
    '',
    regression,
    '',
    'After a fix, replay the selected E2E at the fixed SHA and link the passing receipt here; a closed Bug may only be closed through trusted acceptance.',
    '',
    '## Location',
    '',
    locations,
    '',
    '## Evidence',
    '',
    '- Failed Full Regression run: `' + request.source.run_id + '/' + request.source.run_attempt + '`',
    '- Analysis run: `' + run.id + '/' + run.attempt + '`' + (run.url ? ' (' + run.url + ')' : ''),
    '- Analysis id: `' + analysisId + '`',
    '',
    '### Success Criteria',
    '',
    '- [ ] SC-01 The failing behavior in `' + testIds.join('`, `') +
      '` is restored at the fixing SHA, proven by the selected E2E replay and trusted acceptance.',
    '',
    '## Acceptance Plan',
    '',
    '```yaml',
    'acceptance:',
    '  SC-01:',
    '    when: pr',
    '    method: agent',
    '```',
    '',
    '## Acceptance Report',
    '',
    '| Criterion | Result | Evidence |',
    '| --- | --- | --- |',
    '| SC-01 | Pending | awaiting the fixing SHA and selected E2E replay |',
    '',
    '## E2E Verification',
    '',
    '### New',
    '- none: this Bug records an existing failing test, not a new browser behavior.',
    '',
    '### Regression',
    e2eRegression,
    '',
    '## E2E Report',
    '',
    '| ID | Type | Result | Evidence |',
    '| --- | --- | --- | --- |',
    ...(e2eIds.length
      ? e2eIds.map((id) => '| ' + id + ' | Regression | Pending | - |')
      : []),
    '',
    '## Product alignment',
    '',
    '- [x] Does this move Nession toward VISION.md? Yes: trustworthy failure evidence keeps parallel delivery safe.',
    '- [x] Does it obey PRINCIPLE.md? Yes: the suspected cause is a labeled hypothesis, never a fabricated verdict.',
    '- [x] Were relevant docs/design/* sources checked? No UI/design change is asserted.',
    '- [x] Is any deviation explicit? None.',
    '',
    '---',
    '**Status:** Approved',
  ].join('\n');
  const issue = {
    title, body,
    // Both trusted readers must be deployed before this cutover (#4995).
    // The complete fingerprint remains in the immutable ledger and full marker.
    labels: ['bug', areaOf(diagnosis), 'source:e2e', observed.failureLabel, 'cause:unknown',
      'triage:needs-evidence', 'verification:scoped'],
    createdAt: new Date().toISOString(),
  };
  const audit = auditIssue(issue);
  if (!audit.ok) fail('published Bug draft fails the issue contract: ' + audit.errors.join('; '));
  return issue;
}

// Only the hidden, publisher-written marker identifies a Bug. A matching title
// or Issue prose is not proof (one root cause may surface in several tests).
// During dual-read migration the same Issue may arrive from both label
// collections. Deduplicate only identical readbacks; concurrent changes or
// contradictory copies require reconciliation, not a new CREATE.
export function mergeBugInventories(collections) {
  if (!Array.isArray(collections) || !collections.length) fail('missing Bug inventory');
  const byNumber = new Map();
  for (const issues of collections) {
    if (!Array.isArray(issues)) fail('invalid Bug inventory');
    for (const issue of issues) {
      if (issue?.pull_request) continue;
      if (!Number.isSafeInteger(issue?.number) || issue.number < 1 ||
          !['open', 'closed'].includes(existingBugState(issue)) ||
          (issue.body != null && typeof issue.body !== 'string')) fail('invalid Issue readback');
      const row = { number: issue.number, state: existingBugState(issue), body: issue.body ?? '' };
      const prior = byNumber.get(row.number);
      if (prior && (prior.body !== row.body || prior.state !== row.state)) fail('Issue changed during lookup');
      byNumber.set(row.number, row);
    }
  }
  return [...byNumber.values()];
}

// A quoted, inline or duplicated marker is not a canonical identity. Do not
// treat it as absence either: an ambiguous marker blocks publication.
function matchingCanonicalMarker(issue,marker) {
  if(typeof issue?.body!=='string'||!issue.body.includes(marker))return false;
  if(issue.body.split(/\r?\n/).filter(line=>line===marker).length!==1||
     issue.body.split(marker).length!==2)fail('malformed or duplicate canonical marker; reconciliation required');
  return true;
}

export function findExistingBug({ issues, fingerprint, boundIssue = null }) {
  if (!Array.isArray(issues)) fail('issues must be an array');
  const marker = fingerprintMarker(fingerprint);
  const matches = issues.filter(issue => matchingCanonicalMarker(issue,marker));
  if (matches.length > 1) fail('multiple existing Bugs share a fingerprint; reconciliation required');
  if (boundIssue != null && (!Number.isSafeInteger(boundIssue) || boundIssue < 1 ||
      matches[0]?.number !== boundIssue)) fail('durable Bug binding missing or mismatched; reconciliation required');
  return matches[0] ?? null;
}

// `gh issue list --json state` emits the GitHub REST enum (`OPEN`/`CLOSED`);
// the publisher/outbox policy is expressed in lowercase. Normalize at this one
// owner so no caller re-implements the casing rule.
export function existingBugState(issue) {
  return String(issue?.state ?? '').toLowerCase();
}

// Decide whether the trusted outbox may invoke the analysis Agent for this
// exact epoch. One canonical Bug per fingerprint is reused across epochs: a
// prior-epoch Bug (open or closed) does not suppress a new analysis, it is
// commented/reopened by the publisher. Only a Bug carrying the *current*
// analysis marker proves this epoch was already diagnosed; a closed current
// Bug while the Store claim is still live is inconsistent and needs triage.
export function existingBugDecision({ issues, fingerprint, analysisId, boundIssue = null }) {
  if (!Array.isArray(issues)) fail('issues must be an array');
  const marker = fingerprintMarker(fingerprint);
  const currentMarker = analysisMarker(analysisId);
  const matches = issues.filter(issue => matchingCanonicalMarker(issue,marker));
  const states = new Map();
  for (const issue of matches) {
    if (!Number.isSafeInteger(issue.number) || issue.number < 1) fail('invalid existing Bug');
    const state = existingBugState(issue);
    if (!['open', 'closed'].includes(state)) fail('existing Bug state is unknown');
    states.set(issue.number, state);
  }
  if (boundIssue != null && (!Number.isSafeInteger(boundIssue) || boundIssue < 1 ||
      !matches.some(issue => issue.number === boundIssue))) {
    return { action: 'BLOCKED', reason: 'durable Bug binding missing or mismatched; reconciliation required' };
  }
  if (matches.length === 0) return { action: 'PROCEED' };
  if (matches.length > 1) return { action: 'BLOCKED', reason: 'multiple existing Bugs share a fingerprint',
    issue_numbers: matches.map((issue) => issue.number).sort((a, b) => a - b) };
  const current = matches.filter(issue => matchingCanonicalMarker(issue,currentMarker));
  if (current.length === 1) {
    const issue = current[0];
    if (states.get(issue.number) === 'open') return { action: 'LINK', bug_issue: issue.number };
    return { action: 'BLOCKED', reason: 'current analysis Bug is closed but the Store claim is not resolved',
      bug_issue: issue.number };
  }
  // A prior-epoch Bug already owns this fingerprint; the publisher will add a
  // recurrence comment or reopen it after this new epoch's diagnosis.
  return { action: 'PROCEED', prior_bug_issue: matches[0].number };
}

export function recurrenceComment({ bound, currentFailure = null }) {
  const { diagnosis, request, analysis_run: run, analysis_id: analysisId } = bound;
  return [
    analysisMarker(analysisId),
    '',
    '## Recurrence evidence',
    '',
    '- Source run: `' + request.source.run_id + '/' + request.source.run_attempt + '`',
    '- Target SHA: `' + request.source.target_sha + '`',
    '- Environment: `' + request.source.environment_id + '`',
    '- Analysis run: `' + run.id + '/' + run.attempt + '`' + (run.url ? ' (' + run.url + ')' : ''),
    '- Fingerprint epoch: ' + bound.epoch + ' (`' + diagnosis.fingerprint + '`)',
    '',
    currentFailure ? 'Current failure: [matching receipt](https://github.com/' + REPO + '/actions/runs/' + currentFailure.run_id + '/attempts/' + currentFailure.run_attempt + ') at `' + currentFailure.target_sha + '`.' :
      'Current relevance is unverified; this is historical evidence, not proof of a current defect.',
    '',
    'This observation was attached to the existing Bug; no additional analysis Agent was invoked by the publisher for the same unresolved fingerprint.',
  ].join('\n');
}

function selfTest() {
  const request = {
    source: { repository: REPO, workflow_name: 'E2E / Full Regression',
      run_id: 40170599831, run_attempt: 1, target_sha: '1'.repeat(40),
      environment_id: 'main', completed_at: '2026-10-25T06:51:28Z' },
    fingerprint: 'e2e1:' + 'a'.repeat(64),
    failed_tests: [{ id: 'terminal-attach', kind: 'assertion_failed' }],
    evidence: [{ type: 'log', ref: 'signature:terminal-attach',
      excerpt: 'kind=assertion_failed; frame=web/src/terminal/Terminal.spec.ts:42' }],
    candidate_issues: [],
  };
  const diagnosis = e2eFailureAnalysisResult(request, JSON.stringify({
    failure_category: 'product_regression',
    failed_test_ids: ['terminal-attach'],
    expected: 'buffer equals 42', actual: 'buffer equals 41',
    evidence: [{ type: 'log', ref: 'signature:terminal-attach', note: 'assertion signature' }],
    suspected_locations: [{ path: 'web/src/terminal/Terminal.tsx', line: 120, reason: 'render path' }],
    causal_hypothesis: { summary: 'render truncates the final line', confidence: 'medium', status: 'hypothesis' },
    reproducible_steps: ['attach once'],
    proposed_regression_test: { path: 'e2e/tests/browser/terminal-attach.spec.ts', assertion: 'buffer equals 42' },
    candidate_issues: [], unknowns: ['whether the truncation is time-dependent'],
  }));
  const analysisRun = { id: 77, attempt: 1, name: ANALYSIS_NAME, path: ANALYSIS_PATH,
    event: 'workflow_dispatch', head_branch: 'main',
    repository: { full_name: REPO }, conclusion: 'success',
    display_title: TITLE_PREFIX + 'a'.repeat(64) + ':1',
    html_url: 'https://github.com/BestNathan/nession/actions/runs/77' };
  const bound = validateDiagnosisForPublication({ diagnosis, request, analysisRun });
  assert.equal(bound.analysis_id, 'a'.repeat(64) + ':1');
  const draft = bugDraft({ bound });
  assert.equal(draft.labels.includes('bug'), true);
  assert.equal(draft.labels.includes('web'), true);
  assert.ok(draft.labels.includes('source:e2e'));
  assert.ok(draft.labels.includes('cause:unknown'));
  assert.ok(draft.labels.includes('triage:needs-evidence'));
  assert.ok(draft.labels.includes('e2e-failure:assertion'));
  assert.equal(observedFailure({ failed_tests: [{ id: 'terminal-attach', kind: 'test_timeout' }] }, ['terminal-attach']).failureLabel, 'e2e-failure:timeout');
  assert.equal(observedFailure({ failed_tests: [{ id: 'terminal-attach', kind: 'constructor' }] }, ['terminal-attach']).failureLabel, 'e2e-failure:unknown');
  assert.ok(!draft.labels.some(label => label.startsWith('e2e-fp-')), 'new publications must not create fingerprint labels');
  assert.equal(draft.title, 'Bug: E2E terminal-attach — assertion failed at Terminal.spec.ts:42; investigation needed');
  assert.match(draft.body, /Cause: \*\*unknown \/ not verified\*\*/);
  assert.match(draft.body, /Analysis-reported expected: buffer equals 42/);
  assert.match(draft.body, /Analysis-reported actual: buffer equals 41/);
  assert.doesNotMatch(draft.title, /product regression|render truncates/);
  assert.equal(observedFailure({ failed_tests: [{ id: 'fixture-visual-app', kind: 'assertion_failed' }], evidence: [] }, ['fixture-visual-app']).title,
    'Bug: App Visual Fixture — assertion failed; investigation needed');
  assert.equal(summaryText('<!---->@example'), '&lt;!----&gt;&#64;example');
  assert.match(draft.body, /## Investigation Status/);
  assert.doesNotMatch(draft.body, /## Root Cause/);
  assert.match(draft.body, /read-only analysis Agent produced a bounded \*\*hypothesis\*\*/);
  assert.ok(auditIssue(draft).ok, 'draft must satisfy the Issue contract');

  // A tampered diagnosis, a foreign analysis run and a mismatched id all fail closed.
  assert.throws(() => validateDiagnosisForPublication({
    diagnosis: { ...diagnosis, failed_test_ids: ['other'] }, request, analysisRun,
  }), /not in the supplied context/);
  assert.throws(() => validateDiagnosisForPublication({
    diagnosis, request, analysisRun: { ...analysisRun, event: 'push' },
  }), /authenticated completed main dispatch/);
  assert.throws(() => validateDiagnosisForPublication({
    diagnosis, request,
    analysisRun: { ...analysisRun, display_title: TITLE_PREFIX + 'b'.repeat(64) + ':1' },
  }), /does not bind/);
  const marker = fingerprintMarker(diagnosis.fingerprint);
  const existing = { number: 9, state: 'open', body: 'unrelated\n' + marker };
  assert.equal(findExistingBug({ issues: [existing], fingerprint: diagnosis.fingerprint }).number, 9);
  assert.throws(()=>findExistingBug({issues:[{...existing,body:'> '+marker}],fingerprint:diagnosis.fingerprint}),/malformed or duplicate/);
  assert.throws(()=>findExistingBug({issues:[{...existing,body:marker+'\n'+marker}],fingerprint:diagnosis.fingerprint}),/malformed or duplicate/);
  assert.deepEqual(mergeBugInventories([[existing], [{ ...existing, state: 'OPEN' }]]), [existing]);
  assert.throws(() => mergeBugInventories([[existing], [{ ...existing, state: 'closed' }]]), /changed during lookup/);
  assert.throws(() => findExistingBug({ issues: [], fingerprint: diagnosis.fingerprint, boundIssue: 9 }), /durable Bug binding/);
  assert.equal(existingBugDecision({ issues: [], fingerprint: diagnosis.fingerprint,
    analysisId: bound.analysis_id, boundIssue: 9 }).action, 'BLOCKED');
  const colliding = 'e2e1:' + 'a'.repeat(16) + 'b'.repeat(48);
  assert.equal(fingerprintLabel(colliding), fingerprintLabel(diagnosis.fingerprint));
  assert.equal(findExistingBug({ issues: [{ ...existing, body: fingerprintMarker(colliding) }],
    fingerprint: diagnosis.fingerprint }), null);
  assert.throws(() => findExistingBug({ issues: [existing, { ...existing, number: 10 }],
    fingerprint: diagnosis.fingerprint }), /multiple existing Bugs/);
  assert.equal(findExistingBug({ issues: [{ number: 10, body: 'same title only' }],
    fingerprint: diagnosis.fingerprint }), null);
  const currentMarker = analysisMarker(bound.analysis_id);
  const priorMarker = analysisMarker('a'.repeat(64) + ':2');
  assert.deepEqual(existingBugDecision({ issues: [], fingerprint: diagnosis.fingerprint,
    analysisId: bound.analysis_id }), { action: 'PROCEED' });
  assert.deepEqual(existingBugDecision({ issues: [
    { number: 9, state: 'OPEN', body: marker + '\n' + currentMarker }],
  fingerprint: diagnosis.fingerprint, analysisId: bound.analysis_id }),
  { action: 'LINK', bug_issue: 9 });
  assert.equal(existingBugDecision({ issues: [
    { number: 9, state: 'CLOSED', body: marker + '\n' + currentMarker }],
  fingerprint: diagnosis.fingerprint, analysisId: bound.analysis_id }).action, 'BLOCKED');
  // A prior-epoch Bug does not suppress the new epoch; the publisher reuses it.
  for (const state of ['OPEN', 'CLOSED']) {
    assert.deepEqual(existingBugDecision({ issues: [
      { number: 9, state, body: marker + '\n' + priorMarker }],
    fingerprint: diagnosis.fingerprint, analysisId: bound.analysis_id }),
    { action: 'PROCEED', prior_bug_issue: 9 }, 'prior-epoch ' + state + ' Bug must not block a recurrence');
  }
  assert.equal(existingBugDecision({ issues: [
    { number: 9, state: 'OPEN', body: marker + '\n' + currentMarker },
    { number: 10, state: 'OPEN', body: marker + '\n' + currentMarker }],
  fingerprint: diagnosis.fingerprint, analysisId: bound.analysis_id }).action, 'BLOCKED');
  assert.throws(() => existingBugDecision({ issues: [
    { number: 9, state: 'MYSTERY', body: marker }],
  fingerprint: diagnosis.fingerprint, analysisId: bound.analysis_id }), /state is unknown/);
  const comment = recurrenceComment({ bound });
  assert.match(comment, /40170599831\/1/);
  assert.match(comment, /no additional analysis Agent was invoked/);
  console.log('e2e failure Bug publisher contract: draft, dedup and negative fixtures passed');
}

if (process.argv[1] && import.meta.url === new URL('file://' + process.argv[1]).href) {
  if (process.argv[2] === 'self-test') selfTest();
  else throw new Error('usage: e2e-failure-bug.mjs self-test');
}
