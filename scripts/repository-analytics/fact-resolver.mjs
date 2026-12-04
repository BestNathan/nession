// Unified fact resolution. Stock, flow and daily collection all consume these
// facts; only physical/syntax misses ever read a blob. All results carry an
// explicit quality or status so unknown is never presented as zero.
import { posix } from 'node:path';
import { blobSizes, classifyBlob, readBlobBytes, readBlobTexts, readTreeEntries } from './inventory.mjs';
import { PARSER_VERSIONS } from './tree-parser.mjs';
import { SEMANTIC_VERSION, classifyPathSignals, partitionLineMap } from './semantic.mjs';
import { forEachRun, lineHasInlineComment, lineKindName, linePurpose } from './line-map.mjs';
import { mapPhysicalStore, parserBundleDigest, pathKey, physicalKey, syntaxKey } from './fact-store.mjs';
import { payloadDigest } from './canonical.mjs';

export const SYNTAX_ANALYZER_VERSION = 'syntax-ranges-v2';
export const PARSER_SUPPORTED = new Set(['Rust', 'Shell', 'TypeScript', 'TSX', 'JavaScript', 'JSX']);
export const PARSER_DIGEST = parserBundleDigest(PARSER_VERSIONS, SYNTAX_ANALYZER_VERSION);
// Path facts bind the semantic rule generation; a semantic bump invalidates
// them together with the syntax layer instead of silently keeping old policy.
export const PATH_RULES_DIGEST = parserBundleDigest({ semantic: SEMANTIC_VERSION }, 'path-rules-v1');
const LINE_KEYS = ['physical', 'code', 'comment_only', 'blank', 'unknown', 'inline_comment'];
const GROUP_KEYS = ['language', 'content_kind', 'origin', 'module', 'purpose'];
// Null-parser line maps are path-independent, so they are cached under a
// dedicated pseudo-language and never collide with a real grammar fact.
const NULL_LANGUAGE = 'none';
const counts = () => Object.fromEntries(LINE_KEYS.map(key => [key, 0]));
const order = (a, b) => a < b ? -1 : a > b ? 1 : 0;
const keyOf = row => GROUP_KEYS.map(key => row[key]).join('\u0001');
const dimsOf = classification => ({ language: classification.language, content_kind: classification.content_kind, origin: classification.origin, module: classification.module });

function chunkItems(items, keyOfItem, limit = 8 * 1024 * 1024) {
  const out = [];
  let batch = [], bytes = 0;
  for (const item of items) {
    const size = keyOfItem(item);
    if (batch.length && bytes + size > limit) { out.push(batch); batch = []; bytes = 0; }
    batch.push(item); bytes += size;
  }
  if (batch.length) out.push(batch);
  return out;
}

// Per-file semantic contribution. StockEngine subtracts and adds these
// contributions; semantic() sums the same owner. A line map is never
// re-derived by two implementations.
export function fileContribution({ file, classification, syntax }) {
  const dims = dimsOf(classification);
  const groups = new Map();
  const diagnostics = { parser_unavailable: 0, parse_error: 0, unclassified_lines: 0 };
  const base = keyOf(dims) + '\u0001';
  const add = (purpose, bucket) => {
    const key = base + purpose;
    if (!groups.has(key)) groups.set(key, { ...dims, purpose, ...counts() });
    const target = groups.get(key);
    for (const field of LINE_KEYS) target[field] += bucket[field];
  };
  if (syntax) {
    if (syntax.status === 'parse_error') diagnostics.parse_error = 1;
    const runs = new Map();
    forEachRun(syntax.lineMap, (byte, start, end) => {
      const purpose = linePurpose(classification, byte);
      const n = end - start;
      if (!runs.has(purpose)) runs.set(purpose, counts());
      const bucket = runs.get(purpose);
      const kind = lineKindName(byte);
      bucket.physical += n; bucket[kind] += n;
      if (lineHasInlineComment(byte)) bucket.inline_comment += n;
      if (purpose === 'unclassified') diagnostics.unclassified_lines += n;
    });
    for (const [purpose, bucket] of runs) add(purpose, bucket);
  } else {
    diagnostics.parser_unavailable = 1;
    if (file.lines.physical > 0) {
      const bucket = counts();
      bucket.physical = file.lines.physical;
      bucket.blank = file.lines.blank;
      bucket.unknown = file.lines.physical - file.lines.blank;
      const purpose = classification.purpose === 'product' ? 'unclassified' : classification.purpose;
      if (purpose === 'unclassified') diagnostics.unclassified_lines = file.lines.physical;
      add(purpose, bucket);
    }
  }
  return { groups: [...groups.values()], fileGroup: { ...dims, purpose: classification.purpose }, diagnostics };
}

export function createFactResolver({ cwd, store, analyzer = null, parserDigest = PARSER_DIGEST }) {
  if (!store) throw Error('a Fact Store (persistent or explicit in-memory) is required');
  const counters = { blob_bytes_read: 0, unique_blobs_read: 0, syntax_batches: 0, null_parser_hits: 0, null_parser_misses: 0 };
  const uniqueRead = new Set();

  function noteRead(oid, bytes) {
    if (uniqueRead.has(oid)) return;
    uniqueRead.add(oid); counters.unique_blobs_read++; counters.blob_bytes_read += bytes;
  }

  function inventory(commit) {
    const { tree, entries } = readTreeEntries(cwd, commit);
    const facts = new Map();
    const misses = new Map();
    for (const entry of entries) {
      if (entry.mode === '160000') { facts.set(entry.oid, { kind: 'gitlink', encoding: null, lines: null, signals: null, quality: 'measured' }); continue; }
      if (entry.mode === '120000') { facts.set(entry.oid, { kind: 'symlink', encoding: null, lines: null, signals: null, quality: 'measured' }); continue; }
      const fact = store.getPhysical(physicalKey(entry.oid));
      if (fact) facts.set(entry.oid, fact);
      else if (!misses.has(entry.oid)) misses.set(entry.oid, entry);
    }
    for (const chunk of chunkItems([...misses.values()], entry => entry.size)) {
      readBlobBytes(cwd, chunk, (entry, bytes) => {
        noteRead(entry.oid, bytes.length);
        const classified = classifyBlob(bytes);
        const fact = { oid: entry.oid, bytes: bytes.length, quality: 'measured', ...classified };
        store.putPhysical(physicalKey(entry.oid), fact);
        facts.set(entry.oid, fact);
      });
    }
    const files = entries.map(entry => {
      const fact = facts.get(entry.oid);
      if (!fact) throw Error('missing blob fact: ' + entry.oid);
      const extension = entry.path === null ? null : posix.extname(entry.path).toLowerCase() || null;
      return { ...entry, extension, kind: fact.kind, encoding: fact.encoding, lines: fact.lines, signals: fact.signals, quality: fact.quality };
    });
    const totals = { tracked_entries: files.length, regular_files: 0, blob_bytes: 0, directories: 0, physical_lines: 0, blank_lines: 0, by_kind: Object.fromEntries(['text', 'binary', 'unknown', 'symlink', 'gitlink', 'lfs_pointer'].map(kind => [kind, 0])) };
    const dirs = new Set();
    for (const file of files) {
      totals.by_kind[file.kind]++;
      if (file.mode === '100644' || file.mode === '100755') totals.regular_files++;
      totals.blob_bytes += file.size ?? 0;
      totals.physical_lines += file.lines?.physical ?? 0;
      totals.blank_lines += file.lines?.blank ?? 0;
      const pathBytes = Buffer.from(file.path_base64, 'base64');
      for (let i = 0; i < pathBytes.length; i++) if (pathBytes[i] === 47) dirs.add(pathBytes.subarray(0, i).toString('base64'));
    }
    totals.directories = dirs.size;
    return { schema_version: 1, commit, tree, totals, files };
  }

  function resolvePathFact(file, physical, signals) {
    const pathDigest = payloadDigest({ path: file.path_base64, mode: file.mode });
    const key = pathKey({ physical, syntax: null, pathDigest, mode: file.mode, rulesDigest: PATH_RULES_DIGEST });
    const cached = store.getPath(key);
    if (cached) return cached.classification;
    const classification = classifyPathSignals(file.path, signals ?? {});
    store.putPath(key, { physicalKey: physical, syntaxKey: null, pathDigest, mode: file.mode, classification, counts: null, diagnostics: null });
    return classification;
  }

  function resolveRows(inv) {
    const rows = [];
    const missing = new Map();
    for (const file of inv.files) {
      if (file.kind !== 'text') continue;
      const physical = physicalKey(file.oid);
      const classification = resolvePathFact(file, physical, file.signals);
      const key = PARSER_SUPPORTED.has(classification.language) ? syntaxKey(physical, classification.language, parserDigest) : null;
      const syntax = key ? store.getSyntax(key) : null;
      const row = { file, classification, physicalKey: physical, key, syntax };
      rows.push(row);
      if (key && !syntax) missing.set(key, { key, physicalKey: physical, language: classification.language, file });
    }
    if (missing.size) {
      const resolved = resolveSyntax([...missing.values()]);
      for (const row of rows) if (!row.syntax && row.key) row.syntax = resolved.get(row.key) ?? store.getSyntax(row.key);
    }
    return rows;
  }

  function semantic(inv) {
    return aggregate(inv, resolveRows(inv));
  }

  function resolveSyntax(pending) {
    const resolved = new Map();
    const byOid = new Map();
    for (const item of pending) {
      if (!byOid.has(item.file.oid)) byOid.set(item.file.oid, []);
      byOid.get(item.file.oid).push(item);
    }
    for (const chunk of chunkItems([...byOid.values()], items => items[0].file.size)) {
      const texts = new Map();
      readBlobTexts(cwd, chunk.map(items => items[0].file), (file, text) => {
        noteRead(file.oid, Buffer.byteLength(text));
        for (const item of byOid.get(file.oid) ?? []) if (!texts.has(item.key)) texts.set(item.key, { ...item, text });
      });
      if (!texts.size) continue;
      if (analyzer && typeof analyzer.analyze === 'function') {
        const items = [...texts.values()].map(item => ({ id: item.key, language: item.language, text: item.text }));
        const results = analyzer.analyze(items);
        counters.syntax_batches += analyzer.stats?.batches ?? 0;
        for (const item of texts.values()) {
          const result = results.get(item.key);
          if (!result) throw Error('syntax analyzer omitted a fact');
          if (result.status === 'unsupported') continue;
          if (result.physical !== item.file.lines.physical) throw Error('syntax fact length does not reconcile with physical lines');
          const fact = { physicalKey: item.physicalKey, language: item.language, parser: parserDigest, status: result.status, physical: result.physical, lineMap: result.lineMap, diagnostics: { parser_unavailable: 0, parse_error: result.status === 'parse_error' ? 1 : 0, unclassified_lines: 0 } };
          store.putSyntax(item.key, fact);
          resolved.set(item.key, fact);
        }
      } else if (typeof analyzer === 'function') {
        for (const item of texts.values()) {
          const parsed = analyzer(item.language, item.text);
          const status = !parsed ? 'unsupported' : parsed.error ? 'parse_error' : 'parsed';
          if (status === 'unsupported') continue;
          const lineMap = partitionLineMap(item.text, parsed);
          if (lineMap.length !== item.file.lines.physical) throw Error('syntax fact length does not reconcile with physical lines');
          const fact = { physicalKey: item.physicalKey, language: item.language, parser: parserDigest, status, physical: lineMap.length, lineMap, diagnostics: { parser_unavailable: 0, parse_error: status === 'parse_error' ? 1 : 0, unclassified_lines: 0 } };
          store.putSyntax(item.key, fact);
          resolved.set(item.key, fact);
        }
      } else {
        throw Error('a syntax analyzer is required when syntax facts are missing');
      }
    }
    return resolved;
  }

  function aggregate(inv, rows) {
    const total = counts();
    const diagnostics = { parser_unavailable: 0, parse_error: 0, unclassified_lines: 0 };
    const groups = new Map(), fileGroups = new Map();
    for (const row of rows) {
      const contribution = fileContribution(row);
      for (const group of contribution.groups) {
        const key = keyOf(group);
        if (!groups.has(key)) groups.set(key, { ...dimsOf(group), purpose: group.purpose, ...counts() });
        const target = groups.get(key);
        for (const field of LINE_KEYS) { target[field] += group[field]; total[field] += group[field]; }
      }
      const fk = keyOf(contribution.fileGroup);
      if (!fileGroups.has(fk)) fileGroups.set(fk, { ...contribution.fileGroup, text_files: 0 });
      fileGroups.get(fk).text_files++;
      for (const field of Object.keys(diagnostics)) diagnostics[field] += contribution.diagnostics[field];
    }
    if (total.physical !== inv.totals.physical_lines || total.blank !== inv.totals.blank_lines || total.physical !== total.code + total.comment_only + total.blank + total.unknown) throw Error('semantic aggregate does not reconcile with inventory');
    const sorted = map => [...map.values()].sort((a, b) => order(a.language, b.language) || order(a.content_kind, b.content_kind) || order(a.origin, b.origin) || order(a.module, b.module) || order(a.purpose, b.purpose));
    return { version: SEMANTIC_VERSION, total, groups: sorted(groups), file_groups: sorted(fileGroups), diagnostics };
  }

  // Resolve path-level facts for flow edges. Every regular-file text side
  // receives a compact line map; supported languages come from the shared
  // syntax facts, unsupported languages from a deterministic null-parser map.
  function flowFacts(files) {
    const result = new Map();
    const facts = new Map();
    const misses = new Map();
    const sides = [];
    for (const file of files) {
      const key = file.oid + '|' + file.path_base64;
      sides.push({ file, key });
      if (!['100644', '100755'].includes(file.mode)) { result.set(key, null); continue; }
      const fact = facts.get(file.oid) ?? store.getPhysical(physicalKey(file.oid));
      if (fact) facts.set(file.oid, fact);
      else if (!misses.has(file.oid)) misses.set(file.oid, file);
    }
    if (misses.size) {
      const sizes = blobSizes(cwd, [...misses.keys()]);
      const sized = [...misses.values()].map(file => {
        const size = sizes.get(file.oid);
        if (!Number.isSafeInteger(size)) throw Error('flow blob size is unavailable: ' + file.oid);
        return { ...file, size };
      });
      for (const chunk of chunkItems(sized, entry => entry.size)) {
        readBlobBytes(cwd, chunk, (entry, bytes) => {
          noteRead(entry.oid, bytes.length);
          const fact = { oid: entry.oid, bytes: bytes.length, quality: 'measured', ...classifyBlob(bytes) };
          store.putPhysical(physicalKey(entry.oid), fact);
          facts.set(entry.oid, fact);
        });
      }
    }
    const rows = [];
    const pending = new Map();
    const unsupported = new Map();
    const unsupportedMaps = new Map();
    for (const { file, key } of sides) {
      const fact = facts.get(file.oid) ?? store.getPhysical(physicalKey(file.oid));
      if (!fact) { result.set(key, null); continue; }
      if (fact.kind !== 'text') { result.set(key, { physical: fact, classification: null, lineMap: null, status: 'nontext' }); continue; }
      const physical = physicalKey(file.oid);
      const classification = resolvePathFact(file, physical, fact.signals);
      let syntax = null;
      if (PARSER_SUPPORTED.has(classification.language)) {
        const sk = syntaxKey(physical, classification.language, parserDigest);
        syntax = store.getSyntax(sk);
        if (!syntax) pending.set(sk, { key: sk, physicalKey: physical, language: classification.language, file: { ...file, size: fact.bytes, lines: fact.lines } });
      } else {
        const nullKey = syntaxKey(physical, NULL_LANGUAGE, parserDigest);
        const cached = store.getSyntax(nullKey);
        if (cached) { unsupportedMaps.set(file.oid, cached.lineMap); counters.null_parser_hits++; }
        else { unsupported.set(file.oid, { ...file, size: fact.bytes, lines: fact.lines, nullKey }); counters.null_parser_misses++; }
      }
      rows.push({ file, key, classification, syntax });
    }
    const resolved = pending.size ? resolveSyntax([...pending.values()]) : new Map();
    for (const row of rows) {
      if (row.syntax) continue;
      const sk = PARSER_SUPPORTED.has(row.classification.language) ? syntaxKey(physicalKey(row.file.oid), row.classification.language, parserDigest) : null;
      if (sk) row.syntax = resolved.get(sk) ?? store.getSyntax(sk);
    }
    if (unsupported.size) {
      for (const chunk of chunkItems([...unsupported.values()], entry => entry.size)) {
        readBlobTexts(cwd, chunk, (file, text) => {
          noteRead(file.oid, Buffer.byteLength(text));
          const lineMap = partitionLineMap(text, null);
          if (lineMap.length !== file.lines?.physical) throw Error('null-parser line map does not reconcile with physical lines');
          const fact = { physicalKey: physicalKey(file.oid), language: NULL_LANGUAGE, parser: parserDigest, status: 'unsupported', physical: lineMap.length, lineMap, diagnostics: { parser_unavailable: 0, parse_error: 0, unclassified_lines: 0 } };
          if (file.nullKey) store.putSyntax(file.nullKey, fact);
          unsupportedMaps.set(file.oid, lineMap);
        });
      }
    }
    for (const row of rows) {
      const map = row.syntax?.lineMap ?? unsupportedMaps.get(row.file.oid);
      if (!map) { result.set(row.key, null); continue; }
      result.set(row.key, { classification: row.classification, lineMap: map, status: row.syntax?.status ?? 'unsupported', physical: facts.get(row.file.oid) ?? null });
    }
    return result;
  }

  return { inventory, semantic, resolveRows, resolvePathFact, flowFacts, stats: counters, parserDigest };
}

// Compatibility entrypoint for local fixtures and legacy callers. Production
// collection uses createFactResolver directly with a persistent store.
export function collectInventory(cwd, commit, { cache = new Map(), store = null } = {}) {
  const resolver = createFactResolver({ cwd, store: store ?? mapPhysicalStore(cache) });
  return resolver.inventory(commit);
}
