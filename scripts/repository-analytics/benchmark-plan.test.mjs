import { test } from 'node:test';
import assert from 'node:assert/strict';
import { chunkDates, dateShift, evaluateBudget, HARD_COLD_DAY_ELAPSED_MS, HARD_PROCESS_TREE_RSS_KIB } from './benchmark-plan.mjs';

test('benchmark dates and 90-day batching are fixed, contiguous and bounded', () => {
  assert.equal(dateShift('2024-02-28', 1), '2024-02-29');
  assert.equal(dateShift('2024-02-29', 1), '2024-03-01');
  assert.equal(dateShift('2026-12-02', -89), '2026-09-04');
  const chunks = chunkDates('2026-09-04', '2026-12-02');
  assert.equal(chunks.length, 13);
  assert.equal(chunks[0][0], '2026-09-04');
  assert.equal(chunks.at(-1)[1], '2026-12-02');
  for (let i = 0; i < chunks.length; i++) {
    assert.ok(chunks[i][0] <= chunks[i][1]);
    assert.equal(dateShift(chunks[i][0], 6) >= chunks[i][1], true);
    if (i) assert.equal(dateShift(chunks[i - 1][1], 1), chunks[i][0]);
  }
  assert.throws(() => chunkDates('2026-12-02', '2026-12-01'), /not ascending/);
  assert.throws(() => dateShift('2026-02-30', 0), /invalid benchmark date/);
});

test('hard budgets and optimization targets stay distinct', () => {
  const base = { median_elapsed_ms: 1000, max_tree_rss_kib: 100 };
  assert.equal(evaluateBudget('cold-day', base).verdict, 'pass');
  assert.deepEqual(evaluateBudget('cold-day', { ...base, median_elapsed_ms: HARD_COLD_DAY_ELAPSED_MS + 1 }).hard_violations, ['cold_day_elapsed']);
  assert.equal(evaluateBudget('cold-day', { ...base, median_elapsed_ms: HARD_COLD_DAY_ELAPSED_MS + 1 }).verdict, 'fail_hard');
  assert.deepEqual(evaluateBudget('warm-day', { ...base, max_tree_rss_kib: HARD_PROCESS_TREE_RSS_KIB + 1 }).hard_violations, ['process_tree_rss']);
  assert.deepEqual(evaluateBudget('cold-full-stock', { ...base, median_elapsed_ms: 15_001 }).target_misses, ['cold_full_semantic_15s']);
  assert.equal(evaluateBudget('cold-full-stock', { ...base, median_elapsed_ms: 15_001 }).verdict, 'miss_target');
  assert.deepEqual(evaluateBudget('warm-full-stock', { ...base, median_elapsed_ms: 1_001 }).target_misses, ['warm_stock_1s']);
  assert.deepEqual(evaluateBudget('warm-day', { ...base, median_elapsed_ms: 30_001 }).target_misses, ['warm_day_30s']);
});
