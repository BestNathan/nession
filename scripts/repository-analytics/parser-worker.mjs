// Independent parser worker. Native grammars are loaded in a child process;
// the parent sends bounded batches and never receives an AST. Every batch
// exits, so native memory is released at a file boundary even when V8 would
// keep it alive in a long-lived thread.
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import { loadParsers, PARSER_VERSIONS } from './tree-parser.mjs';
import { partitionLineMap } from './semantic.mjs';

const MAX_REQUEST = 64 * 1024 * 1024;

function memory() {
  const usage = process.memoryUsage();
  return {
    rss_kib: Math.round(usage.rss / 1024),
    heap_used_kib: Math.round(usage.heapUsed / 1024),
    heap_total_kib: Math.round(usage.heapTotal / 1024),
    external_kib: Math.round(usage.external / 1024),
    array_buffers_kib: Math.round(usage.arrayBuffers / 1024),
    max_rss_kib: process.resourceUsage().maxRSS,
  };
}

export function runWorkerRequest(request) {
  if (request?.schema !== 1 || typeof request.parser_dir !== 'string' || !Array.isArray(request.items)) throw Error('invalid parser worker request');
  const parse = loadParsers(resolve(request.parser_dir));
  const results = [];
  for (const item of request.items) {
    if (!item || typeof item.id !== 'string' || typeof item.language !== 'string' || typeof item.text !== 'string') throw Error('invalid parser worker item');
    const parsed = parse(item.language, item.text);
    const status = !parsed ? 'unsupported' : parsed.error ? 'parse_error' : 'parsed';
    const map = partitionLineMap(item.text, parsed);
    results.push({
      id: item.id,
      status,
      physical: map.length,
      map_base64: Buffer.from(map).toString('base64'),
      diagnostics: status === 'parse_error' ? { reason: parsed?.reason ?? 'tree_error' } : {},
    });
  }
  return { schema: 1, results, versions: PARSER_VERSIONS, ...memory() };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const input = readFileSync(0);
    if (input.length === 0 || input.length > MAX_REQUEST) throw Error('parser worker request exceeds input budget');
    const response = runWorkerRequest(JSON.parse(input.toString('utf8')));
    process.stdout.write(JSON.stringify(response));
  } catch (error) {
    console.error('repository analytics parser worker failed: ' + error.stack);
    process.exitCode = 1;
  }
}

// The parent-side adapter. Batches are bounded by UTF-16 input bytes and file
// count; each batch is a fresh child process (single worker, never parallel).
export function createWorkerAnalyzer({ parserDir, nodePath = process.execPath, batchBytes = 8 * 1024 * 1024, batchFiles = 512, timeoutMs = 240_000, maxBuffer = 128 * 1024 * 1024 } = {}) {
  if (typeof parserDir !== 'string' || !parserDir) throw Error('parser directory is required');
  const worker = fileURLToPath(new URL('./parser-worker.mjs', import.meta.url));
  const stats = { batches: 0, worker_restarts: 0, parse_calls: 0, max_worker_rss_kib: 0, worker_time_ms: 0, input_bytes: 0, output_bytes: 0 };
  function runBatch(items) {
    const request = JSON.stringify({ schema: 1, parser_dir: parserDir, items });
    const started = performance.now();
    const child = spawnSync(nodePath, [worker], {
      input: request,
      maxBuffer,
      timeout: timeoutMs,
      env: { ...process.env, NODE_OPTIONS: '' },
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    stats.worker_time_ms += Math.round(performance.now() - started);
    stats.input_bytes += Buffer.byteLength(request);
    if (child.error) throw Error('parser worker could not run: ' + child.error.message, { cause: child.error });
    if (child.status !== 0) throw Error('parser worker failed with status ' + child.status + ': ' + String(child.stderr).slice(-2000));
    let response;
    try { response = JSON.parse(child.stdout.toString('utf8')); } catch { throw Error('parser worker returned invalid JSON'); }
    if (response?.schema !== 1 || !Array.isArray(response.results)) throw Error('invalid parser worker response');
    stats.output_bytes += child.stdout.length;
    stats.parse_calls += items.length;
    stats.max_worker_rss_kib = Math.max(stats.max_worker_rss_kib, response.rss_kib ?? 0);
    const expected = new Set(items.map(item => item.id));
    const output = new Map();
    for (const result of response.results) {
      if (!expected.delete(result.id) || output.has(result.id)) throw Error('parser worker returned an unexpected result');
      const map = Buffer.from(result.map_base64, 'base64');
      if (map.length !== result.physical) throw Error('parser worker returned a mismatched line map');
      output.set(result.id, { status: result.status, lineMap: map, physical: result.physical, diagnostics: result.diagnostics ?? {} });
    }
    if (expected.size) throw Error('parser worker omitted input');
    stats.batches++;
    stats.worker_restarts++;
    return output;
  }
  function analyze(items) {
    if (!Array.isArray(items)) throw Error('parser analyzer input must be an array');
    const output = new Map();
    let batch = [], bytes = 0;
    const flush = () => {
      if (!batch.length) return;
      for (const [id, result] of runBatch(batch)) output.set(id, result);
      batch = []; bytes = 0;
    };
    for (const item of items) {
      if (output.has(item.id) || batch.some(existing => existing.id === item.id)) throw Error('duplicate parser analyzer id');
      const size = item.text.length * 2 + 256;
      if (size > batchBytes) {
        flush();
        for (const [id, result] of runBatch([item])) output.set(id, result);
        continue;
      }
      if (batch.length >= batchFiles || (batch.length && bytes + size > batchBytes)) flush();
      batch.push(item); bytes += size;
    }
    flush();
    return output;
  }
  return { analyze, stats, versions: PARSER_VERSIONS };
}
