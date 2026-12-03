import { execFileSync } from 'node:child_process';
import { recordGitCall } from './git-stats.mjs';

const DAY = 86_400_000;
const OFFSET = 8 * 3_600_000;
const SHA = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;

function git(cwd, args, attributeSource = null) {
  return recordGitCall(execFileSync('git', args, {
    cwd, maxBuffer: 64 * 1024 * 1024, timeout: 120_000,
    env: { ...process.env, GIT_NO_REPLACE_OBJECTS: '1', GIT_OPTIONAL_LOCKS: '0', ...(attributeSource ? {GIT_ATTR_SOURCE: attributeSource} : {}) },
    stdio: ['ignore', 'pipe', 'pipe'],
  }));
}

export function dayWindow(date) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) throw Error('expected YYYY-MM-DD');
  const utc = Date.parse(date + 'T00:00:00Z');
  if (!Number.isFinite(utc) || new Date(utc).toISOString().slice(0, 10) !== date) throw Error('invalid calendar date');
  return { date, timezone: 'Asia/Shanghai', start: utc - OFFSET, end: utc - OFFSET + DAY };
}

export function mainline(cwd, head) {
  if (!SHA.test(head) || git(cwd, ['rev-parse', '--verify', head + '^{commit}']).toString().trim() !== head) throw Error('full commit SHA required');
  if (git(cwd, ['rev-parse', '--is-shallow-repository']).toString().trim() !== 'false') throw Error('history requires a non-shallow repository');
  const rows = git(cwd, ['log', '--first-parent', '--reverse', '--format=%H %ct %P', head]).toString('ascii').trim().split('\n');
  let parent = null;
  return rows.map(row => {
    const [sha, seconds, firstParent] = row.split(' ');
    const timestamp = Number(seconds) * 1000;
    if (!SHA.test(sha) || !Number.isSafeInteger(timestamp) || (firstParent || null) !== parent) throw Error('incomplete first-parent chain');
    const result = { sha, parent, timestamp };
    parent = sha;
    return result;
  });
}

// Commit timestamps are not ref-update events. Reconstruct a contiguous
// prefix, and refuse a boundary that a non-monotonic timestamp crosses.
function prefixAt(chain, cutoff) {
  let length = 0;
  while (length < chain.length && chain[length].timestamp < cutoff) length++;
  if (chain.slice(length).some(commit => commit.timestamp < cutoff)) return { ambiguous: true, length: null };
  return { ambiguous: false, length };
}

export function resolveDay(chain, date, now = Date.now()) {
  const window = dayWindow(date);
  const common = { date, timezone: window.timezone, cutoff: new Date(window.end).toISOString(), provenance: 'reconstructed', algorithm: 'first-parent-committer-prefix-v1' };
  if (window.end > now) return { ...common, status: 'unavailable', provenance: 'unavailable', reason: 'day_not_closed' };
  const start = prefixAt(chain, window.start), end = prefixAt(chain, window.end);
  if (start.ambiguous || end.ambiguous) return { ...common, status: 'unavailable', provenance: 'unavailable', reason: 'non_monotonic_boundary' };
  if (end.length === 0) return { ...common, status: 'not_applicable', commit: null, baseline: null, edges: [] };
  const selected = chain.slice(start.length, end.length);
  return { ...common, status: 'complete', commit: chain[end.length - 1].sha,
    baseline: start.length ? chain[start.length - 1].sha : null,
    edges: selected.map(({ sha, parent }) => ({ sha, parent })),
    non_monotonic_timestamps: chain.slice(1, end.length).filter((c, i) => c.timestamp < chain[i].timestamp).length };
}

function readField(buf, offset) {
  const end = buf.indexOf(0, offset);
  if (end < 0) throw Error('unterminated numstat field');
  return [buf.subarray(offset, end), end + 1];
}

// NUL-delimited numstat has an empty path before the two raw rename paths.
export function parseNumstat(buf) {
  const rows = [];
  let offset = 0;
  while (offset < buf.length) {
    let field;
    [field, offset] = readField(buf, offset);
    const a = field.indexOf(9), b = field.indexOf(9, a + 1);
    if (a < 1 || b <= a + 1) throw Error('invalid numstat record');
    const plus = field.subarray(0, a).toString('ascii'), minus = field.subarray(a + 1, b).toString('ascii');
    let before = null, after = field.subarray(b + 1);
    if (!after.length) {
      [before, offset] = readField(buf, offset);
      [after, offset] = readField(buf, offset);
      if (!before.length || !after.length) throw Error('empty rename path');
    }
    const binary = plus === '-' && minus === '-';
    if (!binary && (!/^\d+$/.test(plus) || !/^\d+$/.test(minus) || !Number.isSafeInteger(Number(plus)) || !Number.isSafeInteger(Number(minus)))) throw Error('invalid numstat counts');
    rows.push({ additions: binary ? null : Number(plus), deletions: binary ? null : Number(minus), binary,
      path_base64: after.toString('base64'), previous_path_base64: before?.toString('base64') ?? null });
  }
  return rows;
}

export function edgeChanges(cwd, edge) {
  const { sha, parent } = edge;
  if (!SHA.test(sha) || (parent !== null && !SHA.test(parent))) throw Error('invalid edge SHA');
  const actual = git(cwd, ['show', '-s', '--format=%P', sha]).toString().trim().split(' ')[0] || null;
  if (actual !== parent) throw Error('edge is not first parent');
  const flags = ['--numstat', '-z', '-r', '--no-commit-id', '--no-ext-diff', '--no-textconv', '--diff-algorithm=myers', '--no-indent-heuristic', '-M50%', '-l0'];
  // This is Git physical numstat, not SLOC or canonical file-kind analysis.
  const args = parent ? ['diff-tree', ...flags, parent, sha] : ['diff-tree', '--root', ...flags, sha];
  // The after-tree supplies .gitattributes, never the mutable checkout.
  // The raw-blob inventory intentionally does not apply textconv, EOL
  // filters, or attribute overrides. Git physical flow has its own semantics.
  return parseNumstat(git(cwd, args, sha));
}

export function physicalFlow(cwd, resolution) {
  if (resolution.status !== 'complete') return null;
  const total = { commits: resolution.edges.length, additions: 0, deletions: 0, binary_or_nontext_changes: 0, rename_records: 0, changed_file_records: 0 };
  for (const edge of resolution.edges) {
    for (const row of edgeChanges(cwd, edge)) {
      total.changed_file_records++;
      if (row.previous_path_base64 !== null) total.rename_records++;
      if (row.binary) total.binary_or_nontext_changes++;
      else { total.additions += row.additions; total.deletions += row.deletions; }
    }
  }
  const churn = total.additions + total.deletions;
  if (!Number.isSafeInteger(churn)) throw Error('numstat exceeds safe integer budget');
  return { ...total, churn, net: total.additions - total.deletions, semantics: 'git-first-parent-physical-numstat-v1' };
}
