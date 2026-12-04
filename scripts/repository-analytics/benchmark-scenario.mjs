#!/usr/bin/env node
// One isolated benchmark scenario process. The parent samples this process
// tree; this process only reports its own work, counters and canonical digest
// so cold and warm runs can be compared byte-for-byte.
import { statSync } from 'node:fs';
import { resolve } from 'node:path';
import { performance } from 'node:perf_hooks';
import { createAnalyticsPipeline } from './pipeline.mjs';
import { collectRange } from './snapshot.mjs';
import { payloadDigest } from './canonical.mjs';
import { gitStatsSnapshot, resetGitStats } from './git-stats.mjs';
import { SEMANTIC_IDENTITY } from './semantic.mjs';

function args(argv) {
  const allowed = new Set(['--mode', '--repo', '--head', '--parser-dir', '--fact-store', '--from', '--to']);
  const out = new Map();
  for (let i = 0; i < argv.length; i += 2) {
    const [key, value] = argv.slice(i, i + 2);
    if (!allowed.has(key) || !value || value.startsWith('--') || out.has(key)) throw Error('invalid benchmark argument: ' + key);
    out.set(key, value);
  }
  return out;
}

function sizeOf(file) {
  try { return statSync(file).size; } catch { return 0; }
}

function memory(analyzerMaxRssKib) {
  const usage = process.memoryUsage();
  return {
    rss_kib: Math.round(usage.rss / 1024),
    max_rss_kib: process.resourceUsage().maxRSS,
    heap_used_kib: Math.round(usage.heapUsed / 1024),
    heap_total_kib: Math.round(usage.heapTotal / 1024),
    external_kib: Math.round(usage.external / 1024),
    array_buffers_kib: Math.round(usage.arrayBuffers / 1024),
    worker_max_rss_kib: analyzerMaxRssKib,
  };
}

function costs() {
  const usage = process.resourceUsage();
  return { user_ms: Math.round(usage.userCPUTime / 1000), system_ms: Math.round(usage.systemCPUTime / 1000) };
}

function summarizeRecords(records) {
  let additions = 0, deletions = 0, churn = 0, commits = 0, changed = 0, renames = 0, nontext = 0, semanticNontext = 0, reclassified = 0;
  let tracked = 0, physical = 0, semanticCode = 0, unclassified = 0, parseErrors = 0, parserUnavailable = 0;
  for (const { payload } of records) {
    additions += payload.flow?.additions ?? 0;
    deletions += payload.flow?.deletions ?? 0;
    churn += payload.flow?.churn ?? 0;
    commits += payload.flow?.commits ?? 0;
    changed += payload.flow?.changed_file_records ?? 0;
    renames += payload.flow?.rename_records ?? 0;
    nontext += payload.flow?.binary_or_nontext_changes ?? 0;
    semanticNontext += payload.flow?.semantic?.nontext_changes ?? 0;
    reclassified += payload.flow?.semantic?.reclassified_lines ?? 0;
    // The last measured day owns the cumulative stock and semantic totals.
    if (payload.stock) {
      tracked = payload.stock.tracked_entries;
      physical = payload.stock.physical_lines;
      semanticCode = payload.stock.semantic?.total?.code ?? 0;
      unclassified = payload.stock.semantic?.diagnostics?.unclassified_lines ?? 0;
      parseErrors = payload.stock.semantic?.diagnostics?.parse_error ?? 0;
      parserUnavailable = payload.stock.semantic?.diagnostics?.parser_unavailable ?? 0;
    }
  }
  return { additions, deletions, churn, commits, changed_file_records: changed, rename_records: renames, binary_or_nontext_changes: nontext, semantic_nontext_changes: semanticNontext, reclassified_lines: reclassified, stock_tracked_entries: tracked, stock_physical_lines: physical, semantic_code_lines: semanticCode, unclassified_lines: unclassified, parse_errors: parseErrors, parser_unavailable: parserUnavailable };
}

const options = args(process.argv.slice(2));
const mode = options.get('--mode');
if (!['full', 'day', 'batch'].includes(mode)) throw Error('benchmark mode must be full, day or batch');
const cwd = resolve(options.get('--repo') ?? '.');
const head = options.get('--head');
const parserDir = options.get('--parser-dir');
const factStore = options.get('--fact-store');
if (!head || !parserDir || !factStore) throw Error('benchmark scenario requires --head, --parser-dir and --fact-store');

resetGitStats();
const started = performance.now();
let pipeline = null;
let digest = null;
const metrics = {};
let work = null;
let dates = [];
try {
  pipeline = createAnalyticsPipeline({ cwd, parserDir, factStore: factStore === 'none' ? null : resolve(factStore) });
  if (mode === 'full') {
    const snapshot = pipeline.stockEngine.full(head, metrics);
    dates = [];
    work = {
      tracked_entries: snapshot.totals.tracked_entries,
      regular_files: snapshot.totals.regular_files,
      text_files: snapshot.totals.by_kind.text,
      blob_bytes: snapshot.totals.blob_bytes,
      physical_lines: snapshot.totals.physical_lines,
      blank_lines: snapshot.totals.blank_lines,
      semantic_diagnostics: snapshot.semantic.diagnostics,
      groups: snapshot.semantic.groups.length,
      file_groups: snapshot.semantic.file_groups.length,
      cache_digest: payloadDigest(snapshot),
    };
    digest = payloadDigest({ semantic_identity: SEMANTIC_IDENTITY, commit: snapshot.commit, tree: snapshot.tree, totals: snapshot.totals, semantic: snapshot.semantic });
  } else {
    const from = options.get('--from');
    const to = options.get('--to');
    if (!from || !to) throw Error('benchmark day/batch scenario requires --from and --to');
    const onlyDates = mode === 'day' ? [from] : null;
    if (mode === 'day' && from !== to) throw Error('day scenario expects --from equal to --to');
    const records = collectRange({ cwd, head, from, to, onlyDates,
      inventoryCollector: pipeline.inventoryCollector, semanticCollector: pipeline.semanticCollector,
      semanticIdentity: pipeline.semanticIdentity, semanticFlowCollector: pipeline.semanticFlowCollector,
      stockEngine: pipeline.stockEngine, metrics });
    dates = records.map(record => record.payload.date);
    const measured = records.filter(record => record.payload.quality.status === 'partial');
    work = { dates: dates.length, measured: measured.length, ...summarizeRecords(measured) };
    digest = payloadDigest(records.map(record => ({ date: record.payload.date, sha256: record.sha256 })));
  }
  const elapsed = performance.now() - started;
  const stats = pipeline.stats();
  const storeRef = pipeline.store;
  const dbFile = factStore === 'none' ? null : resolve(factStore);
  pipeline.close();
  pipeline = null;
  const output = {
    schema: 1,
    mode,
    source_sha: head,
    dates,
    elapsed_ms: Math.round(elapsed),
    cpu: costs(),
    memory: memory(stats.analyzer?.max_worker_rss_kib ?? 0),
    git: gitStatsSnapshot(),
    store: { kind: storeRef.kind, stats: { ...storeRef.stats }, file_bytes: dbFile ? sizeOf(dbFile) : 0, wal_bytes: dbFile ? sizeOf(dbFile + '-wal') : 0 },
    resolver: stats.resolver,
    analyzer: stats.analyzer,
    work,
    phases: metrics,
    digest,
  };
  process.stdout.write(JSON.stringify(output) + '\n');
} finally {
  pipeline?.close();
}
