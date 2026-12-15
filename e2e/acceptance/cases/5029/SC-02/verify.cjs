'use strict';
// #5029 SC-02: the actual protected-main cutover.
//
// Post-merge Case at the exact target main SHA. It re-authenticates, from
// public immutable records, the canary cutover PR's squash merge, the
// retained staging-only product PRs/commits, the required candidate checks on
// the exact head, one accepted exact-HEAD staging-01 deployment (store index
// + record + Deploy / Identity Run/Attempt/Job/step), and the two real
// admission denials for missing and stale deployment proof. It also executes
// the exact target tree's deterministic admission negative fixtures and
// proves that the legacy convergence controller created no integration PR
// after the cutover.
//
// Until the controlled Canary executes, CANARY stays `pending`; the executor
// replaces it with the completed record set (see
// docs/engineering/single-trunk-canary-issue.md) and the Case re-validates
// every named record instead of trusting the manifest.
const assert = require('node:assert/strict');
const path = require('node:path');
const { execFileSync } = require('node:child_process');

const {
  api, requiredCheck, requiredStatus, pull,
  assertAncestor, assertSquashMerged, assertDeploymentRecord,
  assertAdmissionDenied, runReadback, emitPending, SHA,
} = require('../../../shared/single-trunk-readback.cjs');
const { targetSha } = require('../../../shared/mcp-cases.cjs');

const ROOT = path.resolve(__dirname, '../../../../..');
const ADMISSION_WORKFLOW = '.github/workflows/deploy-issue-environment.yml';

// Completed shape:
// {
//   status: 'complete',
//   store_revision: '<40hex acceptance-results commit>',
//   cutover: { pr, head_sha, merge_sha, merged_at },
//   retained: [ { pr, merge_sha } ],
//   admission: {
//     issue, pr, head_sha,
//     denied_missing: { run_id, run_attempt },
//     denied_stale: { run_id, run_attempt },
//     accepted: { index_path, record_path },
//   },
//   integration_prs_after: '<ISO merged_at of the cutover>',
// }
const CANARY = Object.freeze({
  status: 'complete',
  store_revision: '330c5a47b9396aad84ca0f6062468a90a613962d',
  cutover: {
    pr: 5297,
    head_sha: 'd62a1557f642a0b070a8ca8f8c9b100f3c0d75da',
    merge_sha: 'ebcbcadf41f68ccc1510c1c2434d5d337ab9377b',
    merged_at: '2026-12-11T12:57:22Z',
  },
  retained: [
    {
      pr: 5285,
      merge_sha: 'fe0715091565fdbd6f016c728ce7b20914186030',
    },
  ],
  admission: {
    issue: 5317,
    pr: 5319,
    head_sha: 'c10dff807e49196eb0541946ef1ae498cce4b74e',
    denied_missing: { run_id: 49430671534, run_attempt: 1 },
    denied_stale: { run_id: 49449415594, run_attempt: 1 },
    accepted: {
      index_path: 'indexes/by-sha/c10dff807e49196eb0541946ef1ae498cce4b74e/deployment/49453856278-1-staging-01.json',
      record_path: 'runs/2026-12-15/49453856278-1/deployment/staging-01.json',
    },
  },
  integration_prs_after: '2026-12-11T12:57:22Z',
});

function admissionFixtures() {
  const output = execFileSync('node', ['--test', 'scripts/issue-environment-admission.test.mjs'], {
    cwd: ROOT,
    encoding: 'utf8',
    timeout: 120000,
    env: { ...process.env, GH_TOKEN: '', GITHUB_TOKEN: '' },
  });
  for (const name of [
    'legacy, malformed, failed, mismatched, and untrusted receipts cannot admit product code',
    'only a verified, unambiguous owning Issue authorizes the lookup',
    'historical proof for the exact Issue and head survives release without authorizing its replacement',
  ]) {
    assert.ok(output.includes('✔ ' + name) || output.includes('ok ' + name),
      'admission fixture did not pass: ' + name);
  }
  return 'the exact target tree re-ran the issue-environment admission fixtures: ' +
    'missing, stale, mismatched and untrusted proof are denied';
}

async function completed(canary, target) {
  assert.match(canary.store_revision, SHA, 'missing pinned store revision');
  assert.ok(canary.cutover && canary.admission && Array.isArray(canary.retained),
    'incomplete canary record set');
  assert.ok(Number.isFinite(Date.parse(canary.cutover.merged_at)),
    'cutover merged_at is invalid');
  await assertAncestor(canary.cutover.merge_sha, target);

  // The cutover is an ordinary product PR merged with a squash commit.
  const merged = await assertSquashMerged(
    canary.cutover.pr, canary.cutover.head_sha, canary.cutover.merge_sha);
  assert.equal(merged.merged_at, canary.cutover.merged_at);

  // Required candidate checks on the exact cutover head. The qualification
  // context is a commit status published by its trusted workflow owner; the
  // Quality aggregates are check runs from the trusted Actions App.
  const checks = [
    await requiredCheck(canary.cutover.head_sha, 'rust-check'),
    await requiredCheck(canary.cutover.head_sha, 'web-check'),
    await requiredStatus(canary.cutover.head_sha, 'nession/convergence-qualification'),
  ];

  // Staging-only product changes retained on main.
  for (const retained of canary.retained) {
    const value = await pull(retained.pr);
    assert.equal(value.merged, true, 'retained PR ' + retained.pr + ' is not merged');
    assert.equal(value.base?.ref, 'main');
    assert.equal(value.merge_commit_sha, retained.merge_sha);
    await assertAncestor(retained.merge_sha, target);
    const body = String(value.body || '');
    assert.match(body, /\b(?:refs|closes|fixes|implements|addresses)\s+#[1-9][0-9]*/i,
      'retained PR ' + retained.pr + ' lost its Issue association');
  }

  // Exact-HEAD deployment evidence: one accepted record, two real denials.
  const admission = canary.admission;
  assert.ok(admission.denied_missing && admission.denied_stale,
    'missing/stale denial records are required');
  const missing = await assertAdmissionDenied(
    admission.denied_missing.run_id, admission.denied_missing.run_attempt,
    ADMISSION_WORKFLOW);
  const stale = await assertAdmissionDenied(
    admission.denied_stale.run_id, admission.denied_stale.run_attempt,
    ADMISSION_WORKFLOW);
  assert.notEqual(missing.id, stale.id, 'the two denials are the same Run');
  const accepted = await assertDeploymentRecord({
    revision: canary.store_revision,
    indexPath: admission.accepted.index_path,
    recordPath: admission.accepted.record_path,
    headSha: admission.head_sha,
    issueNumber: admission.issue,
    environment: 'staging-01',
  });
  for (const denial of [missing, stale]) {
    assert.ok(Date.parse(denial.created_at) < Date.parse(accepted.stored.item.observed_at),
      'a denial was not observed before the accepted exact-HEAD deployment');
  }

  // The legacy convergence controller created no integration PR afterwards.
  const since = Date.parse(canary.integration_prs_after);
  assert.ok(Number.isFinite(since), 'integration_prs_after is invalid');
  const inventory = await api('pulls?state=all&sort=created&direction=desc&per_page=100');
  assert.ok(Array.isArray(inventory) && inventory.length <= 100);
  const recent = inventory.filter((item) => Date.parse(item.created_at) >= since);
  if (inventory.length === 100 && recent.length === 100) {
    assert.fail('the merged-PR inventory is unbounded; narrow the cutover window');
  }
  const publisher = recent.filter((item) =>
    item.user?.login === 'nession-publisher[bot]');
  for (const item of publisher) {
    const head = String(item.head?.ref || '');
    const base = String(item.base?.ref || '');
    assert.ok(!((head === 'staging' && base === 'main') ||
      (head.startsWith('chore/staging-sync-') && base === 'staging')),
      'legacy convergence created integration PR #' + item.number + ' after the cutover');
  }

  const fixtures = admissionFixtures();
  return { checks, accepted, missing, stale, fixtures, merged };
}

async function main() {
  const target = targetSha();
  if (CANARY.status !== 'complete') {
    emitPending(CANARY.reason ||
      'The controlled cutover canary record set is not complete');
    return;
  }
  await runReadback(async ({ evidence }) => {
    const facts = await completed(CANARY, target);
    for (const check of facts.checks) {
      evidence.push({
        type: 'runtime',
        value: 'required candidate check ' + check.context + ' = ' +
          (check.state || check.conclusion) + ' on ' + CANARY.cutover.head_sha,
      });
    }
    evidence.push({
      type: 'runtime',
      value: 'cutover PR #' + CANARY.cutover.pr + ' squash-merged ' +
        CANARY.cutover.head_sha + ' as ' + CANARY.cutover.merge_sha,
    });
    evidence.push({
      type: 'runtime',
      value: 'accepted deployment: ' +
        'https://github.com/BestNathan/nession/actions/runs/' +
        facts.accepted.index.source.run_id + '/attempts/' +
        facts.accepted.index.source.run_attempt +
        ' index ' + CANARY.admission.accepted.index_path +
        ' record ' + CANARY.admission.accepted.record_path,
    });
    evidence.push({
      type: 'runtime',
      value: 'denied missing proof Run ' + facts.missing.id +
        ' and denied stale proof Run ' + facts.stale.id +
        ' both failed the owner-dispatched admission job before the exact-HEAD deployment',
    });
    evidence.push({ type: 'runtime', value: facts.fixtures });
    evidence.push({
      type: 'runtime',
      value: 'no nession-publisher integration PR was created after ' +
        CANARY.integration_prs_after + '; retained ' +
        CANARY.retained.length + ' staging-only product PR record(s) on main',
    });
    return 'Protected-main cutover held: squash-merged ordinary PR, exact candidate ' +
      'checks, exact-HEAD deployment accepted only with authenticated proof, ' +
      'missing/stale proof denied, and the legacy convergence writers idle.';
  });
}

main().catch((error) => {
  process.stderr.write(String(error && error.stack ? error.stack : error) + '\n');
  process.exitCode = 1;
});
