#!/usr/bin/env node
// Isolated repository-analytics benchmark. Every scenario run is a fresh
// process with an explicit store lifecycle; this parent samples the whole
// process tree (scenario + Git children + parser workers) and never treats a
// single process maxRSS as the process-tree footprint.
import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { cpus, release as osRelease, tmpdir, totalmem } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { performance } from 'node:perf_hooks';
import { payloadDigest } from './canonical.mjs';

const SAMPLE_MS = 200;
const GIB = 1024 * 1024; // KiB per GiB
const SCENARIO = fileURLToPath(new URL('./benchmark-scenario.mjs', import.meta.url));
const DAY = 86_400_000;

function parseArgs(argv) {
  const allowed = new Set(['--repo', '--head', '--parser-dir', '--to', '--date', '--runs', '--scenarios', '--out', '--work-dir']);
  const options = new Map();
  for (let i = 0; i < argv.length; i += 2) {
    const [key, value] = argv.slice(i, i + 2);
    if (!allowed.has(key) || !value || value.startsWith('--') || options.has(key)) throw Error('invalid benchmark argument: ' + key);
    options.set(key, value);
  }
  for (const key of ['--head', '--parser-dir', '--to']) if (!options.has(key)) throw Error('missing ' + key);
  const runs = Number(options.get('--runs') ?? 3);
  if (!Number.isSafeInteger(runs) || runs < 1 || runs > 9) throw Error('benchmark runs must be 1..9');
  return { options, runs };
}

function dateShift(date, days) {
  const stamp = Date.parse(date + 'T00:00:00Z');
  if (!Number.isFinite(stamp)) throw Error('invalid benchmark date');
  return new Date(stamp + days * DAY).toISOString().slice(0, 10);
}

function cpuSample() {
  if (process.platform === 'linux' && existsSync('/proc')) {
    const rows = [];
    for (const name of readdirSync('/proc')) {
      if (!/^\d+$/.test(name)) continue;
      try {
        const status = readFileSync('/proc/' + name + '/status', 'utf8');
        const ppid = /^PPid:\s+(\d+)/m.exec(status), rss = /^VmRSS:\s+(\d+)/m.exec(status);
        if (ppid && rss) rows.push([Number(name), Number(ppid[1]), Number(rss[1])]);
      } catch { /* process exited between readdir and read */ }
    }
    return rows;
  }
  const raw = execFileSync('ps', ['-axo', 'pid=,ppid=,rss='], { encoding: 'utf8', timeout: 10_000 });
  return raw.trim().split('\n').map(line => line.trim().split(/\s+/).map(Number));
}

function treeRss(rootPid) {
  const rows = cpuSample();
  const children = new Map();
  const rss = new Map();
  for (const [pid, ppid, kib] of rows) {
    rss.set(pid, kib);
    if (!children.has(ppid)) children.set(ppid, []);
    children.get(ppid).push(pid);
  }
  if (!rss.has(rootPid)) return { tree: 0, single: 0 };
  let tree = 0, single = 0;
  const stack = [rootPid];
  while (stack.length) {
    const pid = stack.pop();
    const kib = rss.get(pid) ?? 0;
    tree += kib;
    if (kib > single) single = kib;
    for (const child of children.get(pid) ?? []) stack.push(child);
  }
  return { tree, single };
}

function sampler(rootPid) {
  let maxTree = 0, maxSingle = 0, samples = 0;
  const sample = () => {
    try {
      const { tree, single } = treeRss(rootPid);
      samples++;
      if (tree > maxTree) maxTree = tree;
      if (single > maxSingle) maxSingle = single;
    } catch { /* sampling is diagnostic; a transient ps failure is not a run failure */ }
  };
  sample();
  const timer = setInterval(sample, SAMPLE_MS);
  timer.unref?.();
  return {
    stop() { clearInterval(timer); return { max_tree_rss_kib: maxTree, max_single_rss_kib: maxSingle, samples }; },
  };
}

function runScenario({ cwd, args, label }) {
  return new Promise((resolvePromise, reject) => {
    const child = spawn(process.execPath, [SCENARIO, ...args], { cwd, stdio: ['ignore', 'pipe', 'pipe'], env: { ...process.env, NODE_OPTIONS: '' } });
    const sample = sampler(child.pid);
    let stdout = '', stderr = '';
    child.stdout.on('data', chunk => { if (stdout.length < 1024 * 1024) stdout += chunk; });
    child.stderr.on('data', chunk => { if (stderr.length < 256 * 1024) stderr += chunk; });
    child.on('error', error => { sample.stop(); reject(Error(label + ' could not spawn: ' + error.message)); });
    child.on('close', code => {
      const rss = sample.stop();
      if (code !== 0) return reject(Error(label + ' exited with ' + code + ': ' + stderr.trim().split('\n').slice(-6).join(' | ')));
      let result;
      try { result = JSON.parse(stdout); } catch { return reject(Error(label + ' returned invalid JSON')); }
      const own = result.memory?.max_rss_kib ?? 0;
      resolvePromise({ ...result, process_tree: { ...rss, max_tree_rss_kib: Math.max(rss.max_tree_rss_kib, own), max_single_rss_kib: Math.max(rss.max_single_rss_kib, own) } });
    });
  });
}

const { options, runs } = parseArgs(process.argv.slice(2));
const cwd = resolve(options.get('--repo') ?? '.');
const head = options.get('--head');
const parserDir = resolve(options.get('--parser-dir'));
const to = options.get('--to');
const day = options.get('--date') ?? to;
const workDir = resolve(options.get('--work-dir') ?? join(tmpdir(), 'repo-analytics-bench-' + process.pid));
const outPath = options.get('--out') ? resolve(options.get('--out')) : null;
const selected = new Set((options.get('--scenarios') ?? '').split(',').filter(Boolean));
const specs = [
  { name: 'cold-full-stock', mode: 'full', store: 'fresh', dates: null },
  { name: 'warm-full-stock', mode: 'full', store: 'warm', dates: null },
  { name: 'cold-day', mode: 'day', store: 'fresh', dates: [day] },
  { name: 'warm-day', mode: 'day', store: 'warm', dates: [day] },
  { name: 'cold-3day', mode: 'batch', store: 'fresh', dates: [dateShift(day, -2), day] },
  { name: 'cold-7day', mode: 'batch', store: 'fresh', dates: [dateShift(day, -6), day] },
  { name: '90day-batched', mode: 'batched90', store: 'fresh', dates: [dateShift(day, -89), day] },
].filter(spec => !selected.size || selected.has(spec.name));
if (!specs.length) throw Error('no benchmark scenarios selected');
if (head.length !== 40 || !/^[0-9a-f]{40}$/.test(head)) throw Error('benchmark requires a full 40-character source commit SHA');
mkdirSync(workDir, { recursive: true });

function scenarioArgs(spec, storePath) {
  const args = ['--mode', spec.mode === 'batched90' ? 'batch' : spec.mode, '--repo', cwd, '--head', head, '--parser-dir', parserDir, '--fact-store', storePath];
  if (spec.mode === 'day') args.push('--from', spec.dates[0], '--to', spec.dates[0]);
  if (spec.mode === 'batch') args.push('--from', spec.dates[0], '--to', spec.dates[1]);
  return args;
}

function storeFor(spec, run) {
  const dir = join(workDir, spec.name, spec.store === 'fresh' ? 'run-' + run : 'warm');
  if (spec.store === 'fresh') rmSync(dir, { recursive: true, force: true });
  mkdirSync(dir, { recursive: true });
  return join(dir, 'facts.sqlite');
}

function chunkDates(from, to) {
  const chunks = [];
  let start = from;
  while (true) {
    const end = dateShift(start, 6);
    chunks.push([start, end > to ? to : end]);
    if (end >= to) break;
    start = dateShift(end, 1);
  }
  return chunks;
}

async function execute(spec, storePath, run) {
  const label = spec.name + ' run ' + run;
  if (spec.mode === 'batched90') {
    const chunks = chunkDates(spec.dates[0], spec.dates[1]);
    const children = [];
    const wall = performance.now();
    let maxTree = 0, maxSingle = 0, samples = 0;
    for (const [from, to] of chunks) {
      const result = await runScenario({ cwd, args: scenarioArgs({ mode: 'batch', dates: [from, to] }, storePath), label: label + ' [' + from + '..' + to + ']' });
      children.push(result);
      maxTree = Math.max(maxTree, result.process_tree.max_tree_rss_kib);
      maxSingle = Math.max(maxSingle, result.process_tree.max_single_rss_kib);
      samples += result.process_tree.samples;
    }
    const sum = key => children.reduce((n, child) => n + (typeof key === 'function' ? key(child) : child[key] ?? 0), 0);
    return {
      schema: 1, mode: 'batched90', source_sha: head, dates: [spec.dates[0], spec.dates[1]], batches: chunks.length,
      elapsed_ms: sum('elapsed_ms'), wall_ms: Math.round(performance.now() - wall),
      cpu: { user_ms: sum(child => child.cpu.user_ms), system_ms: sum(child => child.cpu.system_ms) },
      git: { calls: sum(child => child.git.calls), stdout_bytes: sum(child => child.git.stdout_bytes) },
      store: children.at(-1).store,
      resolver: { blob_bytes_read: sum(child => child.resolver.blob_bytes_read), unique_blobs_read: sum(child => child.resolver.unique_blobs_read), syntax_batches: sum(child => child.resolver.syntax_batches) },
      analyzer: children.reduce((acc, child) => {
        for (const key of ['batches', 'worker_restarts', 'parse_calls', 'worker_time_ms', 'input_bytes', 'output_bytes']) acc[key] += child.analyzer?.[key] ?? 0;
        acc.max_worker_rss_kib = Math.max(acc.max_worker_rss_kib, child.analyzer?.max_worker_rss_kib ?? 0);
        return acc;
      }, { batches: 0, worker_restarts: 0, parse_calls: 0, worker_time_ms: 0, input_bytes: 0, output_bytes: 0, max_worker_rss_kib: 0 }),
      work: { dates: sum(child => child.work.dates), measured: sum(child => child.work.measured), additions: sum(child => child.work.additions), deletions: sum(child => child.work.deletions), churn: sum(child => child.work.churn), commits: sum(child => child.work.commits), changed_file_records: sum(child => child.work.changed_file_records), rename_records: sum(child => child.work.rename_records) },
      digest: payloadDigest(children.map(child => child.digest)),
      process_tree: { max_tree_rss_kib: maxTree, max_single_rss_kib: maxSingle, samples },
    };
  }
  return runScenario({ cwd, args: scenarioArgs(spec, storePath), label });
}

const report = {
  schema_version: 1,
  generated_at: new Date().toISOString(),
  source_sha: head,
  dates: { to, day, first: specs.reduce((min, spec) => spec.dates && spec.dates[0] < min ? spec.dates[0] : min, day) },
  runs,
  sample_ms: SAMPLE_MS,
  runner: { platform: process.platform, arch: process.arch, release: osRelease(), node: process.version, cpus: cpus().length, total_memory_bytes: totalmem() },
  fact_store_root: workDir,
  scenarios: [],
};

try {
  for (const spec of specs) {
    const measured = [];
    if (spec.store === 'warm') {
      // Populate the persistent store once from a separate process; measured
      // warm runs then start without any prior in-process cache.
      const storePath = storeFor(spec, 0);
      await execute(spec, storePath, 'warmup');
    }
    for (let run = 1; run <= runs; run++) {
      const storePath = spec.store === 'fresh' ? storeFor(spec, run) : join(workDir, spec.name, 'warm', 'facts.sqlite');
      measured.push(await execute(spec, storePath, run));
    }
    const elapsed = measured.map(r => r.elapsed_ms).sort((a, b) => a - b);
    const median = elapsed[Math.floor(elapsed.length / 2)];
    const entry = {
      name: spec.name,
      mode: spec.mode,
      dates: spec.dates,
      runs: measured.map((result, index) => ({
        run: index + 1,
        elapsed_ms: result.elapsed_ms,
        wall_ms: result.wall_ms ?? result.elapsed_ms,
        max_tree_rss_kib: result.process_tree.max_tree_rss_kib,
        max_single_rss_kib: result.process_tree.max_single_rss_kib,
        digest: result.digest,
        parse_calls: result.analyzer?.parse_calls ?? 0,
        blobs_read: result.resolver?.unique_blobs_read ?? 0,
        blob_bytes_read: result.resolver?.blob_bytes_read ?? 0,
        store: result.store,
        git: result.git,
        work: result.work,
        batches: result.batches ?? 1,
      })),
      median_elapsed_ms: median,
      max_elapsed_ms: elapsed.at(-1),
      max_tree_rss_kib: Math.max(...measured.map(r => r.process_tree.max_tree_rss_kib)),
      max_single_rss_kib: Math.max(...measured.map(r => r.process_tree.max_single_rss_kib)),
      digest_stable: new Set(measured.map(r => r.digest)).size === 1,
    };
    const hard = [];
    if (entry.max_tree_rss_kib > GIB) hard.push('process_tree_rss');
    if (spec.name === 'cold-day' && entry.median_elapsed_ms > 5 * 60_000) hard.push('cold_day_elapsed');
    const targets = [];
    if (spec.name === 'cold-full-stock' && entry.median_elapsed_ms > 15_000) targets.push('cold_full_semantic_15s');
    if (spec.name === 'warm-full-stock' && entry.median_elapsed_ms > 1_000) targets.push('warm_stock_1s');
    if (spec.name === 'warm-day' && entry.median_elapsed_ms > 30_000) targets.push('warm_day_30s');
    entry.budget = { hard_violations: hard, target_misses: targets, verdict: hard.length ? 'fail_hard' : targets.length ? 'miss_target' : 'pass' };
    report.scenarios.push(entry);
    const rss = Math.round(entry.max_tree_rss_kib / 1024) + 'MiB';
    console.log(`${spec.name}: median ${entry.median_elapsed_ms}ms max ${entry.max_elapsed_ms}ms treeRSS ${rss} → ${entry.budget.verdict}${hard.length ? ' [' + hard.join(',') + ']' : ''}${targets.length ? ' targets:' + targets.join(',') : ''}`);
  }
  // Same fixed inputs must produce one canonical digest across cold and warm
  // processes (SC-05). Compare across scenario variants with identical work.
  const pairs = [['cold-full-stock', 'warm-full-stock'], ['cold-day', 'warm-day']];
  const pairsMatch = {};
  for (const [cold, warm] of pairs) {
    const a = report.scenarios.find(s => s.name === cold), b = report.scenarios.find(s => s.name === warm);
    if (a && b) pairsMatch[cold + '=' + warm] = a.runs[0].digest === b.runs[0].digest;
  }
  report.digest_consistency = { pairs: pairsMatch, stable: report.scenarios.every(s => s.digest_stable) && Object.values(pairsMatch).every(Boolean) };
  report.budgets = {
    hard: { process_tree_rss_kib: GIB, cold_day_elapsed_ms: 5 * 60_000 },
    targets: { cold_full_semantic_ms: 15_000, warm_stock_ms: 1_000, warm_day_ms: 30_000 },
    failed: report.scenarios.filter(s => s.budget.verdict === 'fail_hard').map(s => s.name),
    missed_targets: report.scenarios.filter(s => s.budget.verdict === 'miss_target').map(s => s.name),
  };
} finally {
  if (outPath) {
    mkdirSync(dirname(outPath), { recursive: true });
    writeFileSync(outPath, JSON.stringify(report, null, 2) + '\n');
    console.log('Benchmark report: ' + outPath);
  }
  if (!options.has('--work-dir')) rmSync(workDir, { recursive: true, force: true });
}

if (!report.digest_consistency?.stable) {
  console.error('benchmark digest inconsistency');
  process.exitCode = 3;
} else if (report.budgets?.failed.length) {
  console.error('benchmark hard budget exceeded: ' + report.budgets.failed.join(','));
  process.exitCode = 2;
}
