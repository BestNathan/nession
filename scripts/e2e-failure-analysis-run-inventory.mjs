#!/usr/bin/env node
// #2327: complete-inventory proof for the E2E failure analysis workflow. The
// caller fetches every page from GitHub; this module validates the response
// identity and proves whether the search saw the whole workflow history. A
// partial, truncated, duplicated or malformed inventory never authorizes a
// dispatch retry.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const REPO = 'BestNathan/nession';
const WORKFLOW_PATH = '.github/workflows/agent-e2e-failure-analysis.yml';
const TITLE_PREFIX = 'E2E Failure Analysis ';
const ANALYSIS_ID = /^[a-f0-9]{64}:[1-9][0-9]*$/;
const STATUSES = new Set(['queued', 'in_progress', 'completed', 'waiting', 'requested', 'pending']);
const CONCLUSION = new Set(['success', 'failure', 'neutral', 'cancelled', 'skipped',
  'timed_out', 'action_required', 'stale', 'startup_failure', null]);
function fail(message) { throw new Error('e2e failure analysis run inventory: ' + message); }
function positive(value) { return Number.isSafeInteger(value) && value > 0; }

function incomplete(reason, runs = [], extra = {}) {
  return { schema_version: 1, kind: 'e2e_failure_analysis_run_inventory',
    complete: false, reason, runs, ...extra };
}

export function validateAnalysisRun(run) {
  if (!run || typeof run !== 'object' || Array.isArray(run)) fail('invalid run record');
  if (!positive(run.id) || !positive(run.run_attempt)) fail('invalid run identity');
  if (run.path !== WORKFLOW_PATH) fail('run is not from the failure analysis workflow');
  if (run.event !== 'workflow_dispatch') fail('run is not an explicit dispatch');
  if (run.head_branch !== 'main') fail('run is not on trusted main');
  if (run.repository?.full_name !== REPO) fail('run repository is not trusted');
  if (!STATUSES.has(run.status)) fail('unknown run status');
  if (!CONCLUSION.has(run.conclusion ?? null)) fail('unknown run conclusion');
  if (run.display_title !== null && run.display_title !== undefined &&
      typeof run.display_title !== 'string') fail('invalid display title');
  const title = String(run.display_title ?? '');
  if (title.startsWith(TITLE_PREFIX)) {
    const analysisId = title.slice(TITLE_PREFIX.length);
    if (!ANALYSIS_ID.test(analysisId)) fail('invalid analysis id in display title');
  }
  return {
    id: run.id,
    attempt: run.run_attempt,
    display_title: title,
    analysis_id: title.startsWith(TITLE_PREFIX) ? title.slice(TITLE_PREFIX.length) : null,
    event: run.event,
    status: run.status,
    conclusion: run.conclusion ?? null,
    head_branch: run.head_branch,
    path: run.path,
    repository: run.repository.full_name,
    head_sha: typeof run.head_sha === 'string' ? run.head_sha : null,
    created_at: run.created_at ?? null,
    updated_at: run.updated_at ?? null,
  };
}

export function inventoryFromPages(pages) {
  if (!Array.isArray(pages) || pages.length === 0) return incomplete('no response pages');
  let totalCount = null;
  let fetched = 0;
  let reason = 'fetched_all';
  const runs = [];
  const seen = new Set();
  for (const page of pages) {
    if (!page || typeof page !== 'object' || Array.isArray(page) ||
        !Number.isSafeInteger(page.total_count) || page.total_count < 0 ||
        !Array.isArray(page.workflow_runs)) {
      return incomplete('malformed response page', runs, { total_count: totalCount, fetched });
    }
    if (totalCount === null) totalCount = page.total_count;
    else if (totalCount !== page.total_count) {
      reason = 'total_count_changed_during_pagination';
      totalCount = Math.max(totalCount, page.total_count);
    }
    for (const raw of page.workflow_runs) {
      let run;
      try { run = validateAnalysisRun(raw); }
      catch (error) { return incomplete('invalid run record: ' + error.message, runs,
        { total_count: totalCount, fetched }); }
      const identity = run.id + ':' + run.attempt;
      if (seen.has(identity)) return incomplete('duplicate run record', runs,
        { total_count: totalCount, fetched });
      seen.add(identity);
      runs.push(run);
      fetched += 1;
    }
  }
  if (fetched < totalCount) {
    return incomplete('truncated_inventory', runs, { total_count: totalCount, fetched });
  }
  if (reason !== 'fetched_all') {
    return incomplete(reason, runs, { total_count: totalCount, fetched });
  }
  return { schema_version: 1, kind: 'e2e_failure_analysis_run_inventory',
    complete: true, reason: 'fetched_all', total_count: totalCount, fetched, runs };
}

function selfTest() {
  const sha = 'a'.repeat(40);
  const run = (overrides = {}) => ({
    id: 7001, run_attempt: 1, path: WORKFLOW_PATH, event: 'workflow_dispatch',
    head_branch: 'main', repository: { full_name: REPO }, status: 'completed',
    conclusion: 'success', display_title: TITLE_PREFIX + 'b'.repeat(64) + ':1',
    head_sha: sha, created_at: '2026-10-25T10:00:00Z', updated_at: '2026-10-25T10:05:00Z',
    ...overrides,
  });
  const complete = inventoryFromPages([{ total_count: 2, workflow_runs: [
    run(), run({ id: 7002, status: 'in_progress', conclusion: null }),
  ] }]);
  assert.equal(complete.complete, true);
  assert.equal(complete.fetched, 2);
  assert.equal(complete.runs[0].analysis_id, 'b'.repeat(64) + ':1');
  const truncated = inventoryFromPages([{ total_count: 5, workflow_runs: [run()] }]);
  assert.equal(truncated.complete, false);
  assert.equal(truncated.reason, 'truncated_inventory');
  assert.equal(inventoryFromPages([]).complete, false);
  assert.equal(inventoryFromPages([{ total_count: 1 }]).reason, 'malformed response page');
  assert.equal(inventoryFromPages([{ total_count: 1, workflow_runs: [run()] },
    { total_count: 2, workflow_runs: [run({ id: 7002 })] }]).reason,
  'total_count_changed_during_pagination');
  assert.equal(inventoryFromPages([{ total_count: 1, workflow_runs: [run()] },
    { total_count: 1, workflow_runs: [run()] }]).reason, 'duplicate run record');
  for (const bad of [
    run({ path: '.github/workflows/other.yml' }),
    run({ event: 'push' }),
    run({ head_branch: 'staging' }),
    run({ repository: { full_name: 'other/nession' } }),
    run({ status: 'mystery' }),
    run({ conclusion: 'mystery' }),
    run({ display_title: TITLE_PREFIX + 'not-an-analysis-id' }),
    run({ id: 0 }),
  ]) {
    const result = inventoryFromPages([{ total_count: 1, workflow_runs: [bad] }]);
    assert.equal(result.complete, false, 'invalid run must not prove a complete inventory');
  }
  // A foreign, non-matching title is a valid run record but contributes no match.
  const unrelated = inventoryFromPages([{ total_count: 1, workflow_runs: [
    run({ display_title: 'manual investigation', event: 'workflow_dispatch' }),
  ] }]);
  assert.equal(unrelated.complete, true);
  assert.equal(unrelated.runs[0].analysis_id, null);
  console.log('e2e failure analysis run inventory self-test: PASS');
}

function main() {
  const [command, ...args] = process.argv.slice(2);
  if (command === 'self-test') return selfTest();
  if (command === 'verify') {
    const [pagesDir, out] = args;
    if (!pagesDir || !out) fail('usage: verify PAGES_DIR OUT');
    if (!fs.statSync(pagesDir).isDirectory()) fail('pages directory required');
    const files = fs.readdirSync(pagesDir)
      .filter((name) => /^page-[1-9][0-9]*\.json$/.test(name))
      .sort((a, b) => Number(a.slice(5, -5)) - Number(b.slice(5, -5)));
    if (!files.length) fail('no page-*.json files');
    const pages = files.map((name) => JSON.parse(fs.readFileSync(path.join(pagesDir, name), 'utf8')));
    fs.writeFileSync(out, JSON.stringify(inventoryFromPages(pages), null, 2) + '\n');
    return;
  }
  fail('usage: self-test | verify PAGES_DIR OUT');
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { main(); } catch (error) {
    console.error('e2e-failure-analysis-run-inventory: ' + (error instanceof Error ? error.message : String(error)));
    process.exitCode = 2;
  }
}
