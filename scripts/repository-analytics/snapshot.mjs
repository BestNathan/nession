import { dayWindow, mainline, resolveDay, physicalFlow } from './history.mjs';
import { canonicalJson, payloadDigest } from './canonical.mjs';
import { INVENTORY_SERIES, SEMANTIC_SERIES } from './series.mjs';

export { canonicalJson, payloadDigest };

const DAY = 86_400_000;
const counters = () => ({ entries: 0, text_files: 0, blob_bytes: 0, physical_lines: 0, blank_lines: 0 });
const add = (target, f) => {
  target.entries++;
  target.blob_bytes += f.size ?? 0;
  if (f.kind === 'text') {
    target.text_files++;
    target.physical_lines += f.lines.physical;
    target.blank_lines += f.lines.blank;
  }
};

export function summarizeInventory(inventory) {
  const groups = new Map();
  const total = counters();
  for (const f of inventory.files) {
    // Extension is not a language classification. Preserve undecodable paths
    // separately, and use tuples instead of untrusted JSON property names.
    const category = f.path === null ? 'unknown_path' : f.extension === null ? 'no_extension' : 'extension';
    const extension = category === 'extension' ? f.extension : null;
    const key = JSON.stringify([category, extension]);
    if (!groups.has(key)) groups.set(key, { category, extension, ...counters() });
    add(groups.get(key), f);
    add(total, f);
  }
  const { totals } = inventory;
  if (total.entries !== totals.tracked_entries || total.blob_bytes !== totals.blob_bytes || total.text_files !== totals.by_kind.text || total.physical_lines !== totals.physical_lines || total.blank_lines !== totals.blank_lines) throw Error('inventory aggregate does not reconcile');
  return { ...totals, by_extension: [...groups.entries()].sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0).map(([, value]) => value) };
}

export function datesBetween(from, to, now = Date.now()) {
  const first = dayWindow(from), last = dayWindow(to);
  if (last.start < first.start || last.end > now) throw Error('range must contain only closed days in ascending order');
  const count = (last.start - first.start) / DAY + 1;
  if (count > 90) throw Error('range exceeds 90-day batch budget');
  return Array.from({ length: count }, (_, i) => new Date(first.start + 8 * 3_600_000 + i * DAY).toISOString().slice(0, 10));
}

export function collectRange({ cwd, head, from, to, onlyDates = null, now = Date.now(), inventoryCollector, semanticCollector = null, semanticIdentity = null, semanticFlowCollector = null, stockEngine = null, metrics = null }) {
  if (typeof inventoryCollector !== 'function') throw Error('inventory collector required');
  if (Boolean(semanticCollector) !== Boolean(semanticIdentity) || Boolean(semanticCollector) !== Boolean(semanticFlowCollector)) throw Error('semantic collector, identity and flow must be supplied together');
  const range = datesBetween(from, to, now);
  if (onlyDates !== null && (!Array.isArray(onlyDates) || !onlyDates.length || new Set(onlyDates).size !== onlyDates.length || onlyDates.some(d => !range.includes(d)))) throw Error('invalid selected dates');
  const dates = onlyDates === null ? range : range.filter(d => onlyDates.includes(d));
  const chain = mainline(cwd, head);
  const cache = new Map(), semanticCache = new Map(), flowCache = new Map();
  let previous = null;
  function stockAt(sha) {
    if (sha === null) return null;
    if (previous?.commit === sha) return previous;
    if (stockEngine) {
      // Incremental owner: full oracle on first use, raw tree deltas after.
      const started = performance.now();
      const snapshot = stockEngine.advance(sha, metrics);
      if (metrics) metrics.stock_ms = (metrics.stock_ms ?? 0) + Math.round(performance.now() - started);
      if (snapshot.commit !== sha) throw Error('stock engine returned another revision');
      previous = { commit: sha, tree: snapshot.tree, totals: { ...snapshot.totals, semantic: snapshot.semantic } };
      return previous;
    }
    const inventory = inventoryCollector(cwd, sha, { cache });
    if (inventory.commit !== sha) throw Error('collector returned another revision');
    const totals = summarizeInventory(inventory);
    if (semanticCollector) totals.semantic = semanticCollector(cwd, inventory, semanticCache);
    previous = { commit: sha, tree: inventory.tree, totals };
    return previous;
  }
  return dates.map(date => {
    const resolved = resolveDay(chain, date, now);
    const baseline = resolved.status === 'complete' ? stockAt(resolved.baseline) : null;
    const stock = resolved.status === 'complete' ? stockAt(resolved.commit) : null;
    // Before the repository's root there is no previous snapshot; delta is
    // absent rather than presenting a synthetic zero-stock repository.
    const delta = stock && baseline ? Object.fromEntries(['tracked_entries', 'regular_files', 'blob_bytes', 'directories', 'physical_lines', 'blank_lines'].map(k => [k, stock.totals[k] - baseline.totals[k]])) : null;
    const flowStarted = performance.now();
    const flow = physicalFlow(cwd, resolved);
    if (metrics) metrics.physical_flow_ms = (metrics.physical_flow_ms ?? 0) + Math.round(performance.now() - flowStarted);
    if(flow&&semanticFlowCollector){
      const semanticStarted = performance.now();
      flow.semantic=semanticFlowCollector(cwd,resolved,flowCache);
      if (metrics) metrics.semantic_flow_ms = (metrics.semantic_flow_ms ?? 0) + Math.round(performance.now() - semanticStarted);
    }
    const payload = { schema_version: 1, series: semanticCollector ? SEMANTIC_SERIES : INVENTORY_SERIES, date, timezone: resolved.timezone,
      cutoff: resolved.cutoff, provenance: resolved.provenance, reconstruction_algorithm: resolved.algorithm,
      source: stock ? { commit: stock.commit, tree: stock.tree, baseline: resolved.baseline } : null,
      stock: stock?.totals ?? null, delta, flow,
      quality: { status: resolved.status === 'complete' ? 'partial' : resolved.status,
        inventory: stock ? 'measured' : 'unavailable', language: 'unavailable', purpose: 'unavailable',
        reason: resolved.reason ?? (stock ? 'semantic_analysis_not_implemented' : 'before_repository_root') } };
    if (semanticCollector) {
      payload.semantic_identity = semanticIdentity;
      if (stock) {
        payload.quality.language = 'partial';
        payload.quality.purpose = 'partial';
        payload.quality.reason = 'semantic_coverage_and_flow_incomplete';
      }
    }
    return { payload, sha256: payloadDigest(payload) };
  });
}
