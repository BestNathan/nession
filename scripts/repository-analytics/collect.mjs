#!/usr/bin/env node
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { collectRange, canonicalJson } from './snapshot.mjs';
import { createAnalyticsPipeline } from './pipeline.mjs';

function parseArgs(args) {
  const allowed = new Set(['--head', '--from', '--to', '--out', '--repo', '--parser-dir', '--fact-store']);
  const options = new Map();
  for (let i = 0; i < args.length; i += 2) {
    const [key, value] = args.slice(i, i + 2);
    if (!allowed.has(key) || !value || value.startsWith('--') || options.has(key)) throw Error('invalid or repeated argument: ' + key);
    options.set(key, value);
  }
  for (const key of ['--head', '--from', '--to', '--out']) if (!options.has(key)) throw Error('missing ' + key);
  return options;
}

let pipeline = null;
try {
  const options = parseArgs(process.argv.slice(2));
  const cwd = resolve(options.get('--repo') ?? '.');
  const parserDir = options.has('--parser-dir') ? resolve(options.get('--parser-dir')) : null;
  // The fact store is a rebuildable cache: a missing path upgrades to a
  // persistent SQLite store, and null keeps an in-memory preview store.
  pipeline = createAnalyticsPipeline({ cwd, parserDir, factStore: options.get('--fact-store') ?? null });
  const configured = pipeline.semanticCollector !== null;
  const records = collectRange({ cwd, head: options.get('--head'), from: options.get('--from'), to: options.get('--to'),
    inventoryCollector: pipeline.inventoryCollector, semanticCollector: pipeline.semanticCollector,
    semanticIdentity: pipeline.semanticIdentity, semanticFlowCollector: pipeline.semanticFlowCollector,
    stockEngine: pipeline.stockEngine });
  const out = resolve(options.get('--out'));
  mkdirSync(out, { recursive: true });
  // Local preview only. A canonical Store writer must validate the schema,
  // enforce path policy and publish atomically using its own CAS protocol.
  for (const record of records) {
    const path = resolve(out, record.payload.date + '.json');
    const bytes = canonicalJson(record) + '\n';
    try { writeFileSync(path, bytes, { flag: 'wx', mode: 0o600 }); }
    catch (error) {
      if (error.code !== 'EEXIST' || readFileSync(path, 'utf8') !== bytes) throw Error('conflicting or unwritable preview: ' + path, { cause: error });
    }
  }
  console.log('Wrote or verified ' + records.length + (configured ? ' local semantic preview records (partial coverage).' : ' local preview records (semantic metrics unavailable).'));
  console.log('Analytics pipeline stats: ' + JSON.stringify(pipeline.stats()));
} catch (error) {
  console.error('Repository analytics preview failed: ' + error.message);
  process.exitCode = 1;
} finally {
  pipeline?.close();
}
