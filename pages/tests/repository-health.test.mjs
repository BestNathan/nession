import test from 'node:test';
import assert from 'node:assert/strict';
import {createElement} from 'react';
import {renderToStaticMarkup} from 'react-dom/server';
import {RepositoryPage} from '../src/features/repository/RepositoryPage.tsx';

const main = 'a'.repeat(40), ancestor = 'b'.repeat(40);
const measured = '2026-12-15T03:00:00.000Z';
const metric = (overrides) => ({
  status: 'fresh', sha: main, measured_at: measured, run_id: 100, outcome: 'success',
  value: 100, pass_rate: 1, skipped: 0, availability_reason: 'verified_sample',
  applicability: 'current', applicability_reason: 'exact_sha', age_hours: 1, overdue: false,
  latest_outcome: 'success', latest_run_id: 100,
  ...overrides,
});
const health = {
  'rust-test-unit': metric({
    status: 'stale', sha: ancestor, run_id: 100, latest_run_id: 100,
    value: 4228, pass_rate: 1, skipped: 2,
    applicability: 'unchanged', applicability_reason: 'inputs_unchanged', age_hours: 30, overdue: true,
  }),
  'rust-test-integration': metric({
    status: 'unavailable', sha: null, measured_at: null, run_id: null, outcome: null,
    value: null, pass_rate: null, skipped: null,
    availability_reason: 'rejected_or_incomplete_report',
    applicability: 'unavailable', applicability_reason: 'no_sample', age_hours: null, overdue: null,
    latest_outcome: 'success', latest_run_id: 101,
  }),
  'rust-coverage': metric({
    status: 'unavailable', sha: null, measured_at: null, run_id: null, outcome: null,
    value: null, pass_rate: null, skipped: null,
    availability_reason: 'no_sample',
    applicability: 'unavailable', applicability_reason: 'no_sample', age_hours: null, overdue: null,
    latest_outcome: 'cancelled', latest_run_id: 102,
  }),
  'web-test-unit': metric({value: 0, pass_rate: 0, run_id: 103, latest_run_id: 103}),
  'web-test-integration': metric({value: 2132, pass_rate: 1, run_id: 104, latest_run_id: 104}),
  'web-coverage': metric({value: 0.85, pass_rate: null, skipped: null, run_id: 105, latest_run_id: 105}),
  'e2e-playwright': metric({
    status: 'unavailable', sha: null, measured_at: null, run_id: null, outcome: null,
    value: null, pass_rate: null, skipped: null,
    availability_reason: 'discovery_incomplete',
    applicability: 'unavailable', applicability_reason: 'no_sample', age_hours: null, overdue: null,
    latest_outcome: 'cancelled', latest_run_id: 106,
  }),
};
const snapshot = {
  generated_at: measured,
  repository: {
    available: true,
    sha: main,
    generated_at: measured,
    freshness: { state: 'fresh' },
    health,
    observed: {
      unit: { status: 'complete', measured_domains: 2, expected_domains: 2, mixed_revision: true, total: 4228, known_subtotal: 4228, passed: 4226, failed: 0, skipped: 2, pass_rate: 1, oldest_measured_at: measured, newest_measured_at: measured },
      integration: { status: 'partial', measured_domains: 1, expected_domains: 2, mixed_revision: false, total: null, known_subtotal: 2132, passed: null, failed: null, skipped: null, pass_rate: null, oldest_measured_at: measured, newest_measured_at: measured },
      e2e: { status: 'unavailable', measured_domains: 0, expected_domains: 1, mixed_revision: false, total: null, known_subtotal: null, passed: null, failed: null, skipped: null, pass_rate: null, oldest_measured_at: null, newest_measured_at: null },
      all: { status: 'partial', measured_domains: 3, expected_domains: 5, mixed_revision: true, total: null, known_subtotal: 6360, passed: null, failed: null, skipped: null, pass_rate: null, oldest_measured_at: measured, newest_measured_at: measured },
    },
    current: {
      loc: 12345, files: 100, tests: null, rust_coverage: null,
      web_coverage: 0.85, protocol_units: 58, unit_pass: 1,
    },
    efficiency: {
      commits_7d: 5, additions_7d: 10, deletions_7d: 2, merged_7d: 1,
    },
  },
};

test('RepositoryPage renders mixed-revision observed aggregates, partial subtotals, applicability, overdue, nulls, zero, and source links', () => {
  const html = renderToStaticMarkup(createElement(RepositoryPage, { snapshot }));
  for (const runId of [100, 101, 102, 103, 104, 105, 106]) {
    assert.ok(html.includes('href="https://github.com/BestNathan/nession/actions/runs/' + runId + '"'),
      'missing source link for run ' + runId);
  }
  assert.ok(html.includes('Latest observed tests'));
  assert.ok(html.includes('known 6,360 (3/5)'));
  assert.ok(html.includes('partial subtotal, not total · mixed revisions'));
  assert.ok(html.includes('100%'));
  assert.ok(html.includes('mixed revisions · excludes skipped (2 skipped)'));
  assert.ok(html.includes('inputs unchanged'));
  assert.ok(html.includes('overdue'));
  assert.ok(html.includes('rejected/incomplete report'));
  assert.ok(html.includes('discovery incomplete'));
  assert.ok(html.includes('stale · bbbbbbbbbbbb'));
  assert.ok(html.includes('fresh · aaaaaaaaaaaa'));
  assert.ok(html.includes('latest attempt <a'));
  assert.ok(html.includes('>cancelled</a>'));
  assert.ok(html.includes('>N/A</strong>'), 'unavailable metrics must render N/A, not zero');
  assert.ok(!html.includes('N/A tests'));
  assert.ok(html.includes('0 tests'));
  assert.ok(html.includes('85%'));
  assert.ok(html.includes('href="https://github.com/BestNathan/nession/tree/metrics"'));
});
