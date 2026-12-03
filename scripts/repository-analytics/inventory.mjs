import { execFileSync } from 'node:child_process';
import { posix } from 'node:path';
import { TextDecoder } from 'node:util';
import { recordGitCall } from './git-stats.mjs';

const shaPattern = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
const limit = 64 * 1024 * 1024;
const batchLimit = 8 * 1024 * 1024;

function git(cwd, args, input, maxBuffer = limit + 1024 * 1024) {
  return recordGitCall(execFileSync('git', args, {
    cwd, input, maxBuffer, timeout: 120_000,
    env: { ...process.env, GIT_NO_REPLACE_OBJECTS: '1', GIT_OPTIONAL_LOCKS: '0' },
    stdio: ['pipe', 'pipe', 'pipe'],
  }));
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

// Path classification needs only a bounded header, never the whole blob:
// a shebang identifies extensionless scripts and the generated marker lives
// in the first 4K characters. Persist these facts (not the source) so a warm
// inventory can classify paths without reading any blob.
export function detectSignals(text) {
  const header = text.slice(0, 4096);
  return {
    shebang_language: /^#![^\n]*\b(?:bash|sh|zsh)\b/.test(header) ? 'Shell' : /^#![^\n]*\bpython[\d.]*\b/.test(header) ? 'Python' : null,
    generated_marker: /^\s*(?:\/\/|#|\/\*)[^\n]*\b(?:automatically generated|do not edit|@generated)\b/i.test(header),
    bom: text.startsWith('\ufeff'),
  };
}

export function classifyBlob(bytes) {
  if (bytes.includes(0)) return { kind: 'binary', encoding: null, lines: null, signals: null };
  const decoded = decode(bytes);
  if (decoded === null) return { kind: 'unknown', encoding: null, lines: null, signals: null };
  if (/^version https:\/\/git-lfs\.github\.com\/spec\/v1\r?\noid sha256:[0-9a-f]{64}\r?\nsize (?:0|[1-9]\d*)\r?\n?$/.test(decoded)) {
    return { kind: 'lfs_pointer', encoding: 'utf-8', lines: null, signals: null };
  }
  if (/[\x01-\x08\x0b\x0c\x0e-\x1f\x7f]/.test(decoded)) return { kind: 'unknown', encoding: null, lines: null, signals: null };
  const signals = detectSignals(decoded);
  return { kind: 'text', encoding: signals.bom ? 'utf-8-bom' : 'utf-8', lines: physicalLineCounts(decoded), signals };
}

function treeEntries(cwd, commit) {  const entries = records(git(cwd, ['ls-tree', '-r', '-z', '-l', '--full-tree', commit]));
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
  const declared = entries.reduce((n, e) => n + (e.size ?? 0), 0);
  const maxBuffer = Math.max(batchLimit, declared) + 1024 * 1024;
  const data = git(cwd, ['cat-file', '--batch'], Buffer.from(entries.map(e => e.oid).join('\n') + '\n'), maxBuffer);
  let offset = 0;
  const output = [];
  for (const entry of entries) {
    const end = data.indexOf(10, offset);
    const header = end < 0 ? '' : data.subarray(offset, end).toString('ascii');
    const match = /^([0-9a-f]+) blob (0|[1-9]\d*)$/.exec(header);
    if (!match || match[1] !== entry.oid || (entry.size !== undefined && entry.size !== null && Number(match[2]) !== entry.size)) throw Error(`invalid blob response for ${entry.oid}`);
    const size = Number(match[2]);
    if (!Number.isSafeInteger(size) || size > limit) throw Error('blob exceeds inventory byte budget: ' + entry.oid);
    const start = end + 1;
    offset = start + size + 1;
    if (offset > data.length || data[offset - 1] !== 10) throw Error('truncated Git blob');
    output.push([entry.oid, transform(data.subarray(start, offset - 1))]);
  }
  if (offset !== data.length) throw Error('unexpected trailing Git batch bytes');
  return output;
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
    if (batch.length >= 512 || (batch.length && bytes + file.size > batchLimit)) flush();
    batch.push(file); bytes += file.size;
  }
  flush();
}

// Bounded raw-byte reads for an explicit file set. Only misses are passed
// here, so a warm Fact Store performs zero blob reads. The batch is capped by
// declared bytes; a single larger blob is read alone with its own buffer cap.
export function readBlobBytes(cwd, files, visit) {
  const groups = new Map();
  for (const file of files) {
    if (!groups.has(file.oid)) groups.set(file.oid, []);
    groups.get(file.oid).push(file);
  }
  let batch = [], bytes = 0;
  const seen = new Set();
  const flush = () => {
    if (!batch.length) return;
    for (const [oid, data] of readBatch(cwd, batch, value => value)) {
      for (const file of groups.get(oid)) visit(file, data);
    }
    batch = []; bytes = 0; seen.clear();
  };
  for (const file of files) {
    if (seen.has(file.oid)) continue;
    if (!Number.isSafeInteger(file.size) || file.size < 0) throw Error('bounded blob read requires a declared size: ' + file.oid);
    if (file.size > limit) throw Error('blob exceeds inventory byte budget: ' + file.oid);
    if (batch.length >= 512 || (batch.length && bytes + file.size > batchLimit)) flush();
    batch.push(file); seen.add(file.oid); bytes += file.size;
  }
  flush();
}

export function readBlobTexts(cwd, files, visit) {
  readBlobBytes(cwd, files, (file, bytes) => {
    const text = decode(bytes);
    if (text === null) throw Error('text blob is no longer valid UTF-8: ' + file.oid);
    visit(file, text);
  });
}

export function readTreeEntries(cwd, commit) {
  if (!shaPattern.test(commit)) throw Error('a full immutable commit SHA is required');
  if (git(cwd, ['rev-parse', '--verify', `${commit}^{commit}`]).toString().trim() !== commit) throw Error('input is not a commit SHA');
  return { tree: git(cwd, ['rev-parse', `${commit}^{tree}`]).toString().trim(), entries: treeEntries(cwd, commit) };
}

export function blobSizes(cwd, oids) {
  const unique = [...new Set(oids)];
  if (!unique.length) return new Map();
  const data = git(cwd, ['cat-file', '--batch-check'], Buffer.from(unique.join('\n') + '\n')).toString('ascii');
  const sizes = new Map();
  for (const line of data.split('\n')) {
    if (!line) continue;
    const match = /^([0-9a-f]+) (blob|tree|commit) (0|[1-9]\d*)$/.exec(line);
    if (!match || !unique.includes(match[1])) throw Error('invalid Git batch-check response');
    sizes.set(match[1], match[2] === 'commit' ? null : Number(match[3]));
  }
  if (sizes.size !== unique.length) throw Error('Git batch-check omitted an object');
  return sizes;
}
