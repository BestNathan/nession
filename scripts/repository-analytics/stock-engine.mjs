// Incremental stock engine. A full snapshot is the oracle; subsequent day-end
// snapshots apply a raw tree delta to a path index, reversible counters and
// directory ancestor references. Flow remains a separate first-parent owner.
import { execFileSync } from 'node:child_process';
import { posix } from 'node:path';
import { blobSizes } from './inventory.mjs';
import { fileContribution } from './fact-resolver.mjs';
import { SEMANTIC_VERSION } from './semantic.mjs';
import { parseRawChanges } from './semantic-flow.mjs';
import { recordGitCall } from './git-stats.mjs';

const KINDS = ['text', 'binary', 'unknown', 'symlink', 'gitlink', 'lfs_pointer'];
const LINE_KEYS = ['physical', 'code', 'comment_only', 'blank', 'unknown', 'inline_comment'];
const counters = () => Object.fromEntries(LINE_KEYS.map(key => [key, 0]));
const order = (a, b) => a < b ? -1 : a > b ? 1 : 0;
const groupKey = row => ['language', 'content_kind', 'origin', 'module', 'purpose'].map(key => row[key]).join('\u0001');

function git(cwd, args) {
  return recordGitCall(execFileSync('git', args, { cwd, maxBuffer: 64 * 1024 * 1024, timeout: 120_000, env: { ...process.env, GIT_NO_REPLACE_OBJECTS: '1', GIT_OPTIONAL_LOCKS: '0' }, stdio: ['ignore', 'pipe', 'pipe'] }));
}

export function createStockEngine({ cwd, store, resolver }) {
  if (!resolver) throw Error('stock engine requires a fact resolver');
  let current = null, currentTree = null;
  const paths = new Map(), dirs = new Map(), extensions = new Map();
  const totals = { tracked_entries: 0, regular_files: 0, blob_bytes: 0, directories: 0, physical_lines: 0, blank_lines: 0, by_kind: Object.fromEntries(KINDS.map(kind => [kind, 0])) };
  const semantic = { total: counters(), groups: new Map(), fileGroups: new Map(), diagnostics: { parser_unavailable: 0, parse_error: 0, unclassified_lines: 0 } };

  function addCounters(target, source, sign = 1) {
    for (const key of LINE_KEYS) {
      target[key] += source[key] * sign;
      if (target[key] < 0) throw Error('stock aggregate underflow: ' + key);
    }
  }

  function extensionEntry(file) {
    const category = file.path === null ? 'unknown_path' : file.extension === null ? 'no_extension' : 'extension';
    const key = JSON.stringify([category, file.extension]);
    if (!extensions.has(key)) extensions.set(key, { category, extension: category === 'extension' ? file.extension : null, entries: 0, text_files: 0, blob_bytes: 0, physical_lines: 0, blank_lines: 0 });
    return extensions.get(key);
  }

  function ancestors(file) {
    const bytes = Buffer.from(file.path_base64, 'base64');
    const out = [];
    for (let i = 0; i < bytes.length; i++) if (bytes[i] === 47) out.push(bytes.subarray(0, i).toString('base64'));
    return out;
  }

  function applySemantic(file, sign) {
    if (file.kind !== 'text') return;
    const contribution = fileContribution({ file, classification: file.classification, syntax: file.syntax });
    for (const group of contribution.groups) {
      const key = groupKey(group);
      const target = semantic.groups.get(key);
      if (sign > 0) {
        if (!target) semantic.groups.set(key, { ...counters(), ...group });
        else addCounters(semantic.groups.get(key), group, 1);
        addCounters(semantic.total, group, 1);
      } else {
        if (!target) throw Error('missing semantic group during stock subtraction');
        addCounters(target, group, -1);
        addCounters(semantic.total, group, -1);
        if (LINE_KEYS.every(field => target[field] === 0)) semantic.groups.delete(key);
      }
    }
    const fk = groupKey(contribution.fileGroup);
    const fileGroup = semantic.fileGroups.get(fk);
    if (sign > 0) {
      if (!fileGroup) semantic.fileGroups.set(fk, { ...contribution.fileGroup, text_files: 1 });
      else fileGroup.text_files++;
    } else {
      if (!fileGroup) throw Error('missing semantic file group during stock subtraction');
      fileGroup.text_files--;
      if (fileGroup.text_files < 0) throw Error('semantic file group underflow');
      if (fileGroup.text_files === 0) semantic.fileGroups.delete(fk);
    }
    for (const field of Object.keys(semantic.diagnostics)) {
      semantic.diagnostics[field] += contribution.diagnostics[field] * sign;
      if (semantic.diagnostics[field] < 0) throw Error('semantic diagnostic underflow');
    }
  }

  function apply(file, sign) {
    const key = file.path_base64;
    if (sign > 0) {
      if (paths.has(key)) throw Error('duplicate stock path');
      paths.set(key, file);
    } else {
      const existing = paths.get(key);
      if (!existing) throw Error('missing stock path');
      paths.delete(key);
    }
    totals.tracked_entries += sign;
    if (file.mode === '100644' || file.mode === '100755') totals.regular_files += sign;
    totals.blob_bytes += (file.size ?? 0) * sign;
    totals.physical_lines += (file.lines?.physical ?? 0) * sign;
    totals.blank_lines += (file.lines?.blank ?? 0) * sign;
    totals.by_kind[file.kind] += sign;
    for (const value of [totals.tracked_entries, totals.regular_files, totals.blob_bytes, totals.physical_lines, totals.blank_lines, ...Object.values(totals.by_kind)]) {
      if (value < 0) throw Error('stock totals underflow');
    }
    const ext = extensionEntry(file);
    ext.entries += sign; ext.blob_bytes += (file.size ?? 0) * sign;
    ext.physical_lines += (file.lines?.physical ?? 0) * sign; ext.blank_lines += (file.lines?.blank ?? 0) * sign;
    if (file.kind === 'text') ext.text_files += sign;
    if (ext.entries === 0) extensions.delete(JSON.stringify([ext.category, ext.extension]));
    for (const ancestor of ancestors(file)) {
      dirs.set(ancestor, (dirs.get(ancestor) ?? 0) + sign);
      if (dirs.get(ancestor) <= 0) dirs.delete(ancestor);
    }
    applySemantic(file, sign);
  }

  function reset() {
    paths.clear(); dirs.clear(); extensions.clear();
    Object.assign(totals, { tracked_entries: 0, regular_files: 0, blob_bytes: 0, directories: 0, physical_lines: 0, blank_lines: 0, by_kind: Object.fromEntries(KINDS.map(kind => [kind, 0])) });
    semantic.total = counters(); semantic.groups.clear(); semantic.fileGroups.clear();
    Object.assign(semantic.diagnostics, { parser_unavailable: 0, parse_error: 0, unclassified_lines: 0 });
  }

  function full(commit, metrics = null) {
    const started = performance.now();
    const inv = resolver.inventory(commit);
    if (metrics) metrics.inventory_ms = Math.round(performance.now() - started);
    const resolving = performance.now();
    const rows = resolver.resolveRows(inv);
    if (metrics) metrics.resolve_ms = Math.round(performance.now() - resolving);
    const byFile = new Map(rows.map(row => [row.file, row]));
    reset();
    const applying = performance.now();
    for (const file of inv.files) {
      const row = byFile.get(file);
      apply({ ...file, classification: row?.classification ?? null, syntax: row?.syntax ?? null }, 1);
    }
    totals.directories = dirs.size;
    if (metrics) metrics.apply_ms = Math.round(performance.now() - applying);
    current = commit; currentTree = inv.tree;
    return snapshot();
  }

  function snapshot() {
    const byExtension = [...extensions.entries()].sort(([a], [b]) => order(a, b)).map(([, value]) => value);
    const groups = [...semantic.groups.values()].sort((a, b) => order(a.language, b.language) || order(a.content_kind, b.content_kind) || order(a.origin, b.origin) || order(a.module, b.module) || order(a.purpose, b.purpose));
    const fileGroups = [...semantic.fileGroups.values()].sort((a, b) => order(a.language, b.language) || order(a.content_kind, b.content_kind) || order(a.origin, b.origin) || order(a.module, b.module) || order(a.purpose, b.purpose));
    if (totals.physical_lines !== semantic.total.physical || totals.blank_lines !== semantic.total.blank) throw Error('stock semantic totals do not reconcile');
    // A snapshot is an immutable value consumed by record payload digests.
    // The engine keeps mutating its live counters/maps during later advances,
    // so every nested counter object must be copied here; aliasing them would
    // change an earlier day's payload bytes after its sha256 was computed.
    return {
      commit: current,
      tree: currentTree,
      totals: { ...totals, directories: dirs.size, by_kind: { ...totals.by_kind }, by_extension: byExtension.map(value => ({ ...value })) },
      semantic: { version: SEMANTIC_VERSION, total: { ...semantic.total }, groups: groups.map(group => ({ ...group })), file_groups: fileGroups.map(group => ({ ...group })), diagnostics: { ...semantic.diagnostics } },
    };
  }

  function advance(commit, metrics = null) {
    if (!current) return full(commit, metrics);
    if (current === commit) return snapshot();
    let ancestor = true;
    try { git(cwd, ['merge-base', '--is-ancestor', current, commit]); } catch { ancestor = false; }
    if (!ancestor) return full(commit, metrics);
    const diffStarted = performance.now();
    const raw = git(cwd, ['diff-tree', '-r', '--raw', '-z', '--no-commit-id', '--no-abbrev', '--no-renames', '--no-ext-diff', '--no-textconv', current, commit]);
    const rows = parseRawChanges(raw);
    if (metrics) metrics.diff_ms = Math.round(performance.now() - diffStarted);
    const factsStarted = performance.now();
    const sides = [];
    for (const row of rows) if (row.after && ['100644', '100755'].includes(row.after.mode)) sides.push(row.after);
    const resolved = sides.length ? resolver.flowFacts(sides) : new Map();
    const sizeOids = [];
    for (const row of rows) if (row.after && !['100644', '100755'].includes(row.after.mode)) sizeOids.push(row.after.oid);
    const sizes = sizeOids.length ? blobSizes(cwd, sizeOids) : new Map();
    if (metrics) metrics.facts_ms = Math.round(performance.now() - factsStarted);
    const applyStarted = performance.now();
    for (const row of rows) {
      if (row.before) apply(paths.get(row.before.path_base64) ?? (() => { throw Error('stock delta removes an unknown path'); })(), -1);
      if (!row.after) continue;
      const side = row.after;
      const extension = side.path === null ? null : posix.extname(side.path).toLowerCase() || null;
      if (!['100644', '100755'].includes(side.mode)) {
        const kind = side.mode === '120000' ? 'symlink' : 'gitlink';
        apply({ ...side, size: kind === 'gitlink' ? 0 : sizes.get(side.oid) ?? 0, extension, kind, encoding: null, lines: null, signals: null, quality: 'measured', classification: null, syntax: null }, 1);
        continue;
      }
      const fact = resolved.get(side.oid + '|' + side.path_base64);
      if (!fact || !fact.physical) throw Error('stock delta is missing a physical fact');
      const physical = fact.physical;
      if (physical.kind !== 'text') {
        apply({ ...side, size: physical.bytes, extension, kind: physical.kind, encoding: physical.encoding, lines: null, signals: null, quality: 'measured', classification: null, syntax: null }, 1);
      } else {
        if (fact.lineMap.length !== physical.lines.physical) throw Error('stock delta semantic length mismatch');
        apply({ ...side, size: physical.bytes, extension, kind: 'text', encoding: physical.encoding, lines: physical.lines, signals: physical.signals, quality: 'measured', classification: fact.classification, syntax: fact.status === 'unsupported' ? null : { status: fact.status, lineMap: fact.lineMap } }, 1);
      }
    }
    current = commit; currentTree = git(cwd, ['rev-parse', commit + '^{tree}']).toString().trim();
    if (metrics) metrics.apply_ms = Math.round(performance.now() - applyStarted);
    return snapshot();
  }

  return { full, advance, snapshot, get commit() { return current; } };
}
