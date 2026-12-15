import test from 'node:test';
import assert from 'node:assert/strict';
import {createElement} from 'react';
import {renderToStaticMarkup} from 'react-dom/server';
import {RepositoryPage} from '../src/features/repository/RepositoryPage.tsx';

const main = 'a'.repeat(40), ancestor = 'b'.repeat(40);
const measured = '2026-12-15T03:00:00.000Z';
const metric = (overrides) => ({
  status: 'fresh', sha: main, measured_at: measured, run_id: 100, outcome: 'success',
  value: 100, pass_rate: 1, latest_outcome: 'success', latest_run_id: 100,
  ...overrides,
});
const health = {
  'rust-test-unit': metric({}),
  'rust-test-integration': metric({
    status: 'stale', sha: ancestor, run_id: 101, latest_run_id: 101,
    value: 50, pass_rate: 1,
  }),
  'rust-coverage': metric({
    status: 'unavailable', sha: null, measured_at: null, run_id: null, outcome: null,
    value: null, pass_rate: null, latest_outcome: 'cancelled', latest_run_id: 102,
  }),
  'web-test-unit': metric({value: 0, pass_rate: 0, run_id: 103, latest_run_id: 103}),
  'web-test-integration': metric({value: 40, pass_rate: 1, run_id: 104, latest_run_id: 104}),
  'web-coverage': metric({value: 0.85, pass_rate: null, run_id: 105, latest_run_id: 105}),
  'e2e-playwright': metric({
    status: 'unavailable', sha: null, measured_at: null, run_id: null, outcome: null,
    value: null, pass_rate: null, latest_outcome: 'cancelled', latest_run_id: 106,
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
    current: {
      loc: 12345, files: 100, tests: null, rust_coverage: null,
      web_coverage: 0.85, protocol_units: 58, unit_pass: null,
    },
    efficiency: {
      commits_7d: 5, additions_7d: 10, deletions_7d: 2, merged_7d: 1,
    },
  },
};

test('RepositoryPage renders independent health states, nulls, and source links', () => {
  const html = renderToStaticMarkup(createElement(RepositoryPage, { snapshot }));
  for (const runId of [100, 101, 103, 104, 105, 106]) {
    assert.ok(html.includes('href="https://github.com/BestNathan/nession/actions/runs/' + runId + '"'),
      'missing source link for run ' + runId);
  }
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
