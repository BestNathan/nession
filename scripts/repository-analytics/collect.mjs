#!/usr/bin/env node
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { collectRange, canonicalJson } from './snapshot.mjs';
import { collectInventory } from './inventory.mjs';
import { collectSemantic } from './semantic-collector.mjs';
import { semanticFlow } from './semantic-flow.mjs';
import { loadParsers, PARSER_VERSIONS } from './tree-parser.mjs';

function parseArgs(args) {
  const allowed = new Set(['--head', '--from', '--to', '--out', '--repo', '--parser-dir']);
  const options = new Map();
  for (let i = 0; i < args.length; i += 2) {
    const [key, value] = args.slice(i, i + 2);
    if (!allowed.has(key) || !value || value.startsWith('--') || options.has(key)) throw Error('invalid or repeated argument: ' + key);
    options.set(key, value);
  }
  for (const key of ['--head', '--from', '--to', '--out']) if (!options.has(key)) throw Error('missing ' + key);
  return options;
}

try {
  const options = parseArgs(process.argv.slice(2));
  const parse = options.has('--parser-dir') ? loadParsers(options.get('--parser-dir')) : null;
  const records = collectRange({ cwd: resolve(options.get('--repo') ?? '.'), head: options.get('--head'), from: options.get('--from'), to: options.get('--to'), inventoryCollector: collectInventory,
    semanticCollector: parse ? (cwd, inventory, cache) => collectSemantic(cwd, inventory, parse, cache) : null,
    semanticIdentity: parse ? PARSER_VERSIONS : null,
    semanticFlowCollector: parse ? (cwd, resolution, cache) => semanticFlow(cwd, resolution, parse, cache) : null });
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
  console.log('Wrote or verified ' + records.length + (parse ? ' local semantic preview records (partial coverage).' : ' local preview records (semantic metrics unavailable).'));
} catch (error) {
  console.error('Repository analytics preview failed: ' + error.message);
  process.exitCode = 1;
}
