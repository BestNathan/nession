import { execFileSync } from 'node:child_process';
import { posix } from 'node:path';
import { TextDecoder } from 'node:util';

const shaPattern = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
const limit = 64 * 1024 * 1024;
const kinds = ['text', 'binary', 'unknown', 'symlink', 'gitlink', 'lfs_pointer'];

function git(cwd, args, input) {
  return execFileSync('git', args, {
    cwd, input, maxBuffer: limit + 1024 * 1024, timeout: 120_000,
    env: { ...process.env, GIT_NO_REPLACE_OBJECTS: '1', GIT_OPTIONAL_LOCKS: '0' },
    stdio: ['pipe', 'pipe', 'pipe'],
  });
}

function decode(bytes) {
  try { return decoder.decode(bytes); } catch { return null; }
}

function records(bytes) {
  const output = [];
  let start = 0;
  for (let i = 0; i < bytes.length; i++) {
    if (bytes[i] !== 0) continue;
    output.push(bytes.subarray(start, i));
    start = i + 1;
  }
  if (start !== bytes.length) throw Error('unterminated Git tree entry');
  return output;
}

export function physicalLineCounts(text) {
  if (text === '') return { physical: 0, blank: 0 };
  const lines = text.split('\n');
  if (text.endsWith('\n')) lines.pop();
  return { physical: lines.length, blank: lines.filter(line => line.trim() === '').length };
}

export function classifyBlob(bytes) {
  if (bytes.includes(0)) return { kind: 'binary', encoding: null, lines: null };
  const decoded = decode(bytes);
  if (decoded === null) return { kind: 'unknown', encoding: null, lines: null };
  if (/^version https:\/\/git-lfs\.github\.com\/spec\/v1\r?\noid sha256:[0-9a-f]{64}\r?\nsize (?:0|[1-9]\d*)\r?\n?$/.test(decoded)) {
    return { kind: 'lfs_pointer', encoding: 'utf-8', lines: null };
  }
  if (/[\x01-\x08\x0b\x0c\x0e-\x1f\x7f]/.test(decoded)) return { kind: 'unknown', encoding: null, lines: null };
  const bom = decoded.startsWith('\ufeff');
  return { kind: 'text', encoding: bom ? 'utf-8-bom' : 'utf-8', lines: physicalLineCounts(decoded) };
}

function treeEntries(cwd, commit) {
  const entries = records(git(cwd, ['ls-tree', '-r', '-z', '-l', '--full-tree', commit]));
  return entries.map(record => {
    const tab = record.indexOf(9);
    if (tab < 0) throw Error('invalid Git tree entry');
    const match = /^(100644|100755|120000|160000) (blob|commit) ([0-9a-f]+) +(-|\d+)$/.exec(record.subarray(0, tab).toString('ascii'));
    if (!match || !shaPattern.test(match[3])) throw Error('unsupported Git tree entry');
    const [, mode, type, oid, rawSize] = match;
    const pathBytes = record.subarray(tab + 1);
    const path = decode(pathBytes);
    const size = rawSize === '-' ? null : Number(rawSize);
    if ((mode === '160000') !== (type === 'commit') || (type === 'commit') !== (size === null) || (size !== null && !Number.isSafeInteger(size))) throw Error('inconsistent Git tree entry');
    return { path, path_base64: pathBytes.toString('base64'), mode, oid, size };
  });
}

function readBatch(cwd, entries, transform = classifyBlob) {
  if (!entries.length) return [];
  const data = git(cwd, ['cat-file', '--batch'], Buffer.from(entries.map(e => e.oid).join('\n') + '\n'));
  let offset = 0;
  const output = [];
  for (const entry of entries) {
    const end = data.indexOf(10, offset);
    if (end < 0 || data.subarray(offset, end).toString('ascii') !== `${entry.oid} blob ${entry.size}`) throw Error(`invalid blob response for ${entry.oid}`);
    const start = end + 1;
    offset = start + entry.size + 1;
    if (offset > data.length || data[offset - 1] !== 10) throw Error('truncated Git blob');
    output.push([entry.oid, transform(data.subarray(start, offset - 1))]);
  }
  if (offset !== data.length) throw Error('unexpected trailing Git batch bytes');
  return output;
}

export function collectInventory(cwd, commit, { cache = new Map() } = {}) {
  if (!shaPattern.test(commit)) throw Error('a full immutable commit SHA is required');
  if (git(cwd, ['rev-parse', '--verify', `${commit}^{commit}`]).toString().trim() !== commit) throw Error('input is not a commit SHA');
  const tree = git(cwd, ['rev-parse', `${commit}^{tree}`]).toString().trim();
  const entries = treeEntries(cwd, commit);
  const pending = new Map();
  for (const e of entries) {
    if (e.mode === '160000' || e.mode === '120000' || cache.has(e.oid)) continue;
    if (e.size > limit) throw Error(`blob exceeds inventory byte budget: ${e.oid}`);
    pending.set(e.oid, e);
  }
  let batch = [], bytes = 0;
  function flush() {
    for (const [oid, fact] of readBatch(cwd, batch)) cache.set(oid, fact);
    batch = []; bytes = 0;
  }
  for (const e of pending.values()) {
    if (batch.length >= 512 || bytes + e.size > limit) flush();
    batch.push(e); bytes += e.size;
  }
  flush();
  const files = entries.map(e => {
    const fact = e.mode === '160000' ? { kind: 'gitlink', encoding: null, lines: null }
      : e.mode === '120000' ? { kind: 'symlink', encoding: null, lines: null } : cache.get(e.oid);
    if (!fact) throw Error(`missing blob fact: ${e.oid}`);
    return { ...e, extension: e.path === null ? null : posix.extname(e.path).toLowerCase() || null, ...fact };
  });
  const totals = { tracked_entries: files.length, regular_files: 0, blob_bytes: 0, directories: 0, physical_lines: 0, blank_lines: 0, by_kind: Object.fromEntries(kinds.map(k => [k, 0])) };
  const dirs = new Set();
  for (const f of files) {
    totals.by_kind[f.kind]++;
    if (f.mode === '100644' || f.mode === '100755') totals.regular_files++;
    totals.blob_bytes += f.size ?? 0;
    totals.physical_lines += f.lines?.physical ?? 0;
    totals.blank_lines += f.lines?.blank ?? 0;
    const p = Buffer.from(f.path_base64, 'base64');
    for (let i = 0; i < p.length; i++) if (p[i] === 47) dirs.add(p.subarray(0, i).toString('base64'));
  }
  totals.directories = dirs.size;
  return { schema_version: 1, commit, tree, totals, files };
}

// Visit the original Git bytes for text files in bounded batches. Repeated
// blobs are read once per visit, but every distinct path receives a fact.
export function visitTextBlobs(cwd, files, visit) {
  const groups = new Map();
  for (const file of files) {
    if (file.kind !== 'text') continue;
    if (file.size > limit) throw Error('text blob exceeds byte budget: ' + file.oid);
    if (!groups.has(file.oid)) groups.set(file.oid, []);
    groups.get(file.oid).push(file);
  }
  let batch = [], bytes = 0;
  const flush = () => {
    for (const [oid, text] of readBatch(cwd, batch, decode)) {
      if (text === null) throw Error('text blob is no longer valid UTF-8: ' + oid);
      for (const file of groups.get(oid)) visit(file, text);
    }
    batch = []; bytes = 0;
  };
  for (const group of groups.values()) {
    const file = group[0];
    if (batch.length >= 512 || bytes + file.size > limit) flush();
    batch.push(file); bytes += file.size;
  }
  flush();
}
