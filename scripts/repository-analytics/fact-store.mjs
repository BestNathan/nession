import { createHash } from 'node:crypto';
import { existsSync, statSync } from 'node:fs';
import { canonicalJson, payloadDigest } from './canonical.mjs';
import { validateLineMap } from './line-map.mjs';

// Bump when the persisted fact payload or its validation semantics change.
// Keys embed the version, so old rows become unreachable misses instead of
// silently feeding a new analyzer with an old fact.
export const FACT_FORMAT_VERSION = 2;
export const PHYSICAL_FORMAT_VERSION = 2;
export const SYNTAX_FORMAT_VERSION = 2;
export const PATH_FORMAT_VERSION = 1;
export const DEFAULT_DISK_QUOTA = 512 * 1024 * 1024;
export const DEFAULT_PAGE_CACHE = 24 * 1024 * 1024;
const KINDS = new Set(['text', 'binary', 'unknown', 'lfs_pointer']);
const ENCODINGS = new Set(['utf-8', 'utf-8-bom']);
// 'unsupported' is the persisted null-parser line map used by flow facts.
const SYNTAX_STATUS = new Set(['parsed', 'parse_error', 'unsupported']);

const physicalPolicy = Object.freeze({
  version: PHYSICAL_FORMAT_VERSION,
  encoding: 'utf-8-fatal-bom',
  line_break: 'lf-only',
  nul_binary: true,
  lfs_pointer: 'strict-v1',
  control_bytes: 'unknown',
  signals: ['shebang_language', 'generated_marker', 'bom'],
});

export const PHYSICAL_POLICY_DIGEST = createHash('sha256').update(canonicalJson(physicalPolicy)).digest('hex');
export const PHYSICAL_POLICY = physicalPolicy;

export function factKey(parts) {
  return createHash('sha256').update(canonicalJson({ fact_format: FACT_FORMAT_VERSION, ...parts })).digest('hex');
}

export function physicalKey(oid) {
  if (typeof oid !== 'string' || !/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(oid)) throw Error('invalid physical fact object id');
  return factKey({ layer: 'physical', oid, policy: PHYSICAL_POLICY_DIGEST });
}

export function parserBundleDigest(versions, analyzer) {
  return createHash('sha256').update(canonicalJson({ versions, analyzer })).digest('hex');
}

export function syntaxKey(physical, language, parserDigest) {
  if (typeof physical !== 'string' || typeof language !== 'string' || typeof parserDigest !== 'string') throw Error('invalid syntax fact key');
  return factKey({ layer: 'syntax', physical, language, parser: parserDigest });
}

export function pathKey({ physical = null, syntax = null, pathDigest, mode, rulesDigest }) {
  if (typeof pathDigest !== 'string' || typeof mode !== 'string' || typeof rulesDigest !== 'string') throw Error('invalid path fact key');
  return factKey({ layer: 'path', physical, syntax, path_digest: pathDigest, mode, rules: rulesDigest });
}

function safeCount(n) {
  return Number.isSafeInteger(n) && n >= 0;
}

function validSignals(signals) {
  return signals && typeof signals === 'object' && !Array.isArray(signals) &&
    (signals.shebang_language === null || typeof signals.shebang_language === 'string') &&
    typeof signals.generated_marker === 'boolean' && typeof signals.bom === 'boolean';
}

function decodeJson(value, label) {
  try { return JSON.parse(value); } catch { throw Error('invalid cached ' + label); }
}

function validatePhysical(fact) {
  if (!fact || typeof fact.oid !== 'string' || !/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(fact.oid)) throw Error('invalid physical fact identity');
  if (!KINDS.has(fact.kind) || (fact.encoding !== null && !ENCODINGS.has(fact.encoding)) || fact.quality !== 'measured') throw Error('invalid physical fact');
  if (!safeCount(fact.bytes)) throw Error('invalid physical byte count');
  if (fact.kind === 'text') {
    if (!fact.lines || !safeCount(fact.lines.physical) || !safeCount(fact.lines.blank) || fact.lines.blank > fact.lines.physical) throw Error('invalid physical line counts');
    if (!validSignals(fact.signals)) throw Error('invalid physical signals');
  } else if (fact.lines !== null || fact.signals !== null) throw Error('non-text physical fact carries line data');
  return fact;
}

function bytesOf(value) {
  return value instanceof Uint8Array ? value : Buffer.from(value);
}

function syntaxDigest(payload, map) {
  return createHash('sha256').update(canonicalJson(payload)).update(map).digest('hex');
}

function validateSyntax(row) {
  if (!SYNTAX_STATUS.has(row.status) || !safeCount(row.physical)) throw Error('invalid syntax fact');
  const map = bytesOf(row.line_map);
  validateLineMap(map, row.physical);
  const diagnostics = decodeJson(row.diagnostics, 'syntax diagnostics');
  if (!diagnostics || !safeCount(diagnostics.unclassified_lines)) throw Error('invalid syntax diagnostics');
  const payload = { physical_key: row.physical_key, language: row.language, parser: row.parser, status: row.status, physical: row.physical, diagnostics };
  if (syntaxDigest(payload, map) !== row.digest) throw Error('syntax fact digest mismatch');
  return { status: row.status, physical: row.physical, lineMap: map, diagnostics };
}

class MemoryStore {
  constructor({ maxBytes = Infinity } = {}) {
    this.kind = 'memory';
    this.maxBytes = maxBytes;
    this.bytes = 0;
    this.tables = { physical: new Map(), syntax: new Map(), path: new Map() };
    this.stats = this.freshStats();
  }
  freshStats() {
    return { physical_hits: 0, physical_misses: 0, syntax_hits: 0, syntax_misses: 0, path_hits: 0, path_misses: 0, corrupt: 0, writes: 0, evictions: 0, bytes: 0, pages: 0 };
  }
  get physicalHits() { return this.stats.physical_hits; }
  remember(table, key, value, size = 1) {
    const maps = this.tables[table];
    if (maps.has(key)) { this.bytes -= maps.get(key).size; }
    maps.set(key, { value, size });
    this.bytes += size;
    while (this.bytes > this.maxBytes && maps.size > 1) {
      const [oldKey, old] = maps.entries().next().value;
      maps.delete(oldKey); this.bytes -= old.size; this.stats.evictions++;
    }
    this.stats.writes++;
  }
  getPhysical(key) {
    const row = this.tables.physical.get(key);
    if (!row) { this.stats.physical_misses++; return null; }
    try { validatePhysical(row.value); this.stats.physical_hits++; return row.value; }
    catch { this.tables.physical.delete(key); this.stats.corrupt++; return null; }
  }
  putPhysical(key, fact) {
    validatePhysical(fact);
    this.remember('physical', key, fact, 1 + (fact.kind === 'text' ? 1 : 0));
  }
  getSyntax(key) {
    const row = this.tables.syntax.get(key);
    if (!row) { this.stats.syntax_misses++; return null; }
    try {
      const value = row.value;
      const payload = { physical_key: value.physicalKey, language: value.language, parser: value.parser, status: value.status, physical: value.physical, diagnostics: value.diagnostics };
      if (syntaxDigest(payload, value.lineMap) !== value.digest) throw Error('syntax fact digest mismatch');
      validateLineMap(value.lineMap, value.physical);
      this.stats.syntax_hits++; return value;
    } catch { this.tables.syntax.delete(key); this.stats.corrupt++; return null; }
  }
  putSyntax(key, fact) {
    validateLineMap(fact.lineMap, fact.physical);
    const payload = { physical_key: fact.physicalKey, language: fact.language, parser: fact.parser, status: fact.status, physical: fact.physical, diagnostics: fact.diagnostics };
    const stored = { ...fact, digest: syntaxDigest(payload, fact.lineMap) };
    this.remember('syntax', key, stored, 32 + stored.lineMap.length);
  }
  getPath(key) {
    const row = this.tables.path.get(key);
    if (!row) { this.stats.path_misses++; return null; }
    try {
      const { digest, ...value } = row.value;
      if (payloadDigest(value) !== digest) throw Error('path fact digest mismatch');
      this.stats.path_hits++; return row.value;
    } catch { this.tables.path.delete(key); this.stats.corrupt++; return null; }
  }
  putPath(key, fact) {
    const stored = { ...fact, digest: payloadDigest(fact) };
    this.remember('path', key, stored, 4);
  }
  close() { this.stats.bytes = this.bytes; }
}

class SqliteStore {
  constructor(DatabaseSync, file, { pageCache = DEFAULT_PAGE_CACHE, diskQuota = DEFAULT_DISK_QUOTA } = {}) {
    this.kind = 'sqlite';
    this.file = file;
    this.diskQuota = diskQuota;
    this.db = new DatabaseSync(file);
    this.db.exec('PRAGMA journal_mode=WAL');
    this.db.exec('PRAGMA synchronous=NORMAL');
    this.db.exec('PRAGMA busy_timeout=5000');
    this.db.exec('PRAGMA foreign_keys=ON');
    this.db.exec('PRAGMA cache_size=-' + Math.max(1024, Math.floor(pageCache / 1024)));
    try { this.db.exec('PRAGMA auto_vacuum=INCREMENTAL'); } catch { /* existing database keeps its mode */ }
    this.db.exec(`CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
      CREATE TABLE IF NOT EXISTS physical_facts (key TEXT PRIMARY KEY, oid TEXT NOT NULL, bytes INTEGER NOT NULL, encoding TEXT, kind TEXT NOT NULL, physical INTEGER, blank INTEGER, signals TEXT, quality TEXT NOT NULL, digest TEXT NOT NULL, format_version INTEGER NOT NULL, last_used INTEGER NOT NULL);
      CREATE TABLE IF NOT EXISTS syntax_facts (key TEXT PRIMARY KEY, physical_key TEXT NOT NULL, language TEXT NOT NULL, parser TEXT NOT NULL, status TEXT NOT NULL, physical INTEGER NOT NULL, line_map BLOB NOT NULL, diagnostics TEXT NOT NULL, digest TEXT NOT NULL, format_version INTEGER NOT NULL, last_used INTEGER NOT NULL);
      CREATE TABLE IF NOT EXISTS path_facts (key TEXT PRIMARY KEY, physical_key TEXT, syntax_key TEXT, path_digest TEXT NOT NULL, mode TEXT NOT NULL, classification TEXT NOT NULL, counts TEXT NOT NULL, diagnostics TEXT NOT NULL, digest TEXT NOT NULL, format_version INTEGER NOT NULL, last_used INTEGER NOT NULL);`);
    this.metaSet = this.db.prepare('INSERT OR REPLACE INTO meta(key,value) VALUES(?,?)');
    this.metaSet.run('fact_format', String(FACT_FORMAT_VERSION));
    this.physicalGet = this.db.prepare('SELECT * FROM physical_facts WHERE key=?');
    this.physicalPut = this.db.prepare('INSERT OR REPLACE INTO physical_facts(key,oid,bytes,encoding,kind,physical,blank,signals,quality,digest,format_version,last_used) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)');
    this.physicalDelete = this.db.prepare('DELETE FROM physical_facts WHERE key=?');
    this.physicalTouch = this.db.prepare('UPDATE physical_facts SET last_used=? WHERE key=?');
    this.syntaxGet = this.db.prepare('SELECT * FROM syntax_facts WHERE key=?');
    this.syntaxPut = this.db.prepare('INSERT OR REPLACE INTO syntax_facts(key,physical_key,language,parser,status,physical,line_map,diagnostics,digest,format_version,last_used) VALUES(?,?,?,?,?,?,?,?,?,?,?)');
    this.syntaxDelete = this.db.prepare('DELETE FROM syntax_facts WHERE key=?');
    this.syntaxTouch = this.db.prepare('UPDATE syntax_facts SET last_used=? WHERE key=?');
    this.pathGet = this.db.prepare('SELECT * FROM path_facts WHERE key=?');
    this.pathPut = this.db.prepare('INSERT OR REPLACE INTO path_facts(key,physical_key,syntax_key,path_digest,mode,classification,counts,diagnostics,digest,format_version,last_used) VALUES(?,?,?,?,?,?,?,?,?,?,?)');
    this.prunePhysical = this.db.prepare('DELETE FROM physical_facts WHERE last_used < ?');
    this.pruneSyntax = this.db.prepare('DELETE FROM syntax_facts WHERE last_used < ?');
    this.stats = { physical_hits: 0, physical_misses: 0, syntax_hits: 0, syntax_misses: 0, path_hits: 0, path_misses: 0, corrupt: 0, writes: 0, evictions: 0, bytes: 0, pages: 0 };
    this.enforceBudget();
  }
  now() { return Date.now(); }
  getPhysical(key) {
    const row = this.physicalGet.get(key);
    if (!row) { this.stats.physical_misses++; return null; }
    try {
      if (row.format_version !== PHYSICAL_FORMAT_VERSION) throw Error('stale physical fact');
      const payload = { oid: row.oid, bytes: row.bytes, encoding: row.encoding, kind: row.kind, lines: row.kind === 'text' ? { physical: row.physical, blank: row.blank } : null, signals: row.signals === null ? null : decodeJson(row.signals, 'signals'), quality: row.quality };
      if (payloadDigest(payload) !== row.digest) throw Error('physical fact digest mismatch');
      validatePhysical(payload);
      this.physicalTouch.run(this.now(), key);
      this.stats.physical_hits++;
      return payload;
    } catch { this.physicalDelete.run(key); this.stats.corrupt++; return null; }
  }
  putPhysical(key, fact) {
    validatePhysical(fact);
    const payload = { oid: fact.oid, bytes: fact.bytes, encoding: fact.encoding, kind: fact.kind, lines: fact.lines, signals: fact.signals, quality: fact.quality };
    this.physicalPut.run(key, payload.oid, payload.bytes, payload.encoding, payload.kind, payload.lines?.physical ?? null, payload.lines?.blank ?? null, payload.signals === null ? null : canonicalJson(payload.signals), payload.quality, payloadDigest(payload), PHYSICAL_FORMAT_VERSION, this.now());
    this.stats.writes++;
  }
  getSyntax(key) {
    const row = this.syntaxGet.get(key);
    if (!row) { this.stats.syntax_misses++; return null; }
    try {
      if (row.format_version !== SYNTAX_FORMAT_VERSION) throw Error('stale syntax fact');
      const value = validateSyntax(row);
      this.syntaxTouch.run(this.now(), key);
      this.stats.syntax_hits++;
      return value;
    } catch { this.syntaxDelete.run(key); this.stats.corrupt++; return null; }
  }
  putSyntax(key, fact) {
    validateLineMap(fact.lineMap, fact.physical);
    const payload = { physical_key: fact.physicalKey, language: fact.language, parser: fact.parser, status: fact.status, physical: fact.physical, diagnostics: fact.diagnostics };
    this.syntaxPut.run(key, fact.physicalKey, fact.language, fact.parser, fact.status, fact.physical, fact.lineMap, canonicalJson(fact.diagnostics), syntaxDigest(payload, fact.lineMap), SYNTAX_FORMAT_VERSION, this.now());
    this.stats.writes++;
  }
  getPath(key) {
    const row = this.pathGet.get(key);
    if (!row) { this.stats.path_misses++; return null; }
    try {
      if (row.format_version !== PATH_FORMAT_VERSION) throw Error('stale path fact');
      const value = { physicalKey: row.physical_key, syntaxKey: row.syntax_key, pathDigest: row.path_digest, mode: row.mode, classification: decodeJson(row.classification, 'classification'), counts: decodeJson(row.counts, 'path counts'), diagnostics: decodeJson(row.diagnostics, 'path diagnostics') };
      if (payloadDigest(value) !== row.digest) throw Error('path fact digest mismatch');
      this.stats.path_hits++;
      return value;
    } catch { this.db.prepare('DELETE FROM path_facts WHERE key=?').run(key); this.stats.corrupt++; return null; }
  }
  putPath(key, fact) {
    const value = { physicalKey: fact.physicalKey ?? null, syntaxKey: fact.syntaxKey ?? null, pathDigest: fact.pathDigest, mode: fact.mode, classification: fact.classification, counts: fact.counts, diagnostics: fact.diagnostics };
    this.pathPut.run(key, value.physicalKey, value.syntaxKey, value.pathDigest, value.mode, canonicalJson(value.classification), canonicalJson(value.counts), canonicalJson(value.diagnostics), payloadDigest(value), PATH_FORMAT_VERSION, this.now());
    this.stats.writes++;
  }
  enforceBudget() {
    const pages = Number(this.db.prepare('PRAGMA page_count').get().page_count);
    const size = Number(this.db.prepare('PRAGMA page_size').get().page_size);
    this.stats.pages = pages;
    this.stats.bytes = pages * size;
    if (this.stats.bytes <= this.diskQuota) return;
    // Evict the oldest half by last_used; never block a run on a full cache.
    const keep = Math.floor(pages / 2);
    const cutoff = this.db.prepare('SELECT last_used FROM physical_facts ORDER BY last_used DESC LIMIT 1 OFFSET ?').get(keep)?.last_used;
    if (cutoff !== undefined) {
      const a = this.prunePhysical.run(cutoff), b = this.pruneSyntax.run(cutoff);
      this.stats.evictions += Number(a.changes) + Number(b.changes);
    }
    try { this.db.exec('PRAGMA incremental_vacuum'); } catch { /* best effort */ }
    const after = Number(this.db.prepare('PRAGMA page_count').get().page_count) * size;
    this.stats.bytes = after;
  }
  close() {
    try { this.enforceBudget(); this.db.exec('PRAGMA wal_checkpoint(TRUNCATE)'); } catch { /* close still releases the handle */ }
    if (existsSync(this.file)) this.stats.bytes = statSync(this.file).size;
    this.db.close();
  }
}

// Open the persistent Fact Store. `path: null` returns an in-memory store so
// callers can explicitly disable persistence without changing semantics.
export function openFactStore(path, { DatabaseSync = null, pageCache = DEFAULT_PAGE_CACHE, diskQuota = DEFAULT_DISK_QUOTA, memoryBytes = Infinity } = {}) {
  if (path === null || path === undefined) return new MemoryStore({ maxBytes: memoryBytes });
  let Db = DatabaseSync;
  if (!Db) {
    try { ({ DatabaseSync: Db } = process.getBuiltinModule('node:sqlite')); }
    catch { throw Error('node:sqlite is unavailable; Node 24 or newer is required for the persistent Fact Store'); }
  }
  return new SqliteStore(Db, path, { pageCache, diskQuota });
}

export function storeStats(store) {
  return { ...store.stats, kind: store.kind };
}

export function resetStats(store) {
  for (const key of Object.keys(store.stats)) if (typeof store.stats[key] === 'number') store.stats[key] = 0;
}

// Explicit in-memory adapters. The Map adapter preserves the historical
// `collectInventory(cwd, commit, {cache: Map})` contract while routing through
// the same FactResolver used in production.
export function mapPhysicalStore(map) {
  if (!(map instanceof Map)) throw Error('physical cache must be a Map');
  const stats = { physical_hits: 0, physical_misses: 0, syntax_hits: 0, syntax_misses: 0, path_hits: 0, path_misses: 0, corrupt: 0, writes: 0, evictions: 0, bytes: 0, pages: 0 };
  return {
    kind: 'map', stats,
    getPhysical(key) {
      const fact = map.get(key);
      if (!fact) { stats.physical_misses++; return null; }
      try { validatePhysical(fact); stats.physical_hits++; return fact; }
      catch { map.delete(key); stats.corrupt++; return null; }
    },
    putPhysical(key, fact) { validatePhysical(fact); map.set(key, fact); stats.writes++; },
    getSyntax() { stats.syntax_misses++; return null; },
    putSyntax() { throw Error('the physical Map adapter cannot store syntax facts'); },
    getPath() { stats.path_misses++; return null; },
    putPath() { throw Error('the physical Map adapter cannot store path facts'); },
    close() {},
  };
}

export { MemoryStore, SqliteStore };

// Adapter for local fixtures that only need a bounded in-memory syntax cache.
export function mapSyntaxStore(map) {
  if (!(map instanceof Map)) throw Error('syntax cache must be a Map');
  const store = new MemoryStore();
  store.tables.syntax = map;
  return store;
}
