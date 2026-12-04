// Pure planning and budget rules for the isolated benchmark. Keeping these
// out of the CLI lets fixtures prove dates, batching and budget verdicts
// without provisioning native grammars.
const DAY = 86_400_000;
export const HARD_PROCESS_TREE_RSS_KIB = 1024 * 1024;
export const HARD_COLD_DAY_ELAPSED_MS = 5 * 60_000;
export const TARGET_ELAPSED_MS = Object.freeze({
  'cold-full-stock': 15_000,
  'warm-full-stock': 1_000,
  'warm-day': 30_000,
});
const TARGET_LABELS = Object.freeze({
  'cold-full-stock': 'cold_full_semantic_15s',
  'warm-full-stock': 'warm_stock_1s',
  'warm-day': 'warm_day_30s',
});

export function dateShift(date, days) {
  if (typeof date !== 'string' || !/^\d{4}-\d{2}-\d{2}$/.test(date)) throw Error('invalid benchmark date');
  const stamp = Date.parse(date + 'T00:00:00Z');
  if (!Number.isFinite(stamp) || new Date(stamp).toISOString().slice(0, 10) !== date) throw Error('invalid benchmark date');
  if (!Number.isSafeInteger(days)) throw Error('invalid benchmark day offset');
  return new Date(stamp + days * DAY).toISOString().slice(0, 10);
}

export function chunkDates(from, to, size = 7) {
  if (!Number.isSafeInteger(size) || size < 1 || size > 90) throw Error('invalid benchmark batch size');
  if (dateShift(from, 0) > dateShift(to, 0)) throw Error('benchmark range is not ascending');
  const chunks = [];
  let start = from;
  while (true) {
    const end = dateShift(start, size - 1);
    chunks.push([start, end > to ? to : end]);
    if (end >= to) break;
    start = dateShift(end, 1);
  }
  return chunks;
}

export function evaluateBudget(name, { median_elapsed_ms, max_tree_rss_kib }) {
  if (!Number.isSafeInteger(median_elapsed_ms) || !Number.isSafeInteger(max_tree_rss_kib) || max_tree_rss_kib < 0) throw Error('invalid benchmark measurement');
  const hard = [];
  if (max_tree_rss_kib > HARD_PROCESS_TREE_RSS_KIB) hard.push('process_tree_rss');
  if (name === 'cold-day' && median_elapsed_ms > HARD_COLD_DAY_ELAPSED_MS) hard.push('cold_day_elapsed');
  const targets = [];
  const target = TARGET_ELAPSED_MS[name];
  if (target !== undefined && median_elapsed_ms > target) targets.push(TARGET_LABELS[name]);
  return { hard_violations: hard, target_misses: targets, verdict: hard.length ? 'fail_hard' : targets.length ? 'miss_target' : 'pass' };
}
