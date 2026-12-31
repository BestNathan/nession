// Impact planning reads Git objects and static declarations. It never invokes a Gate.
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createMemoryPolicyTree, readCatalog, readSuite, matchesPattern } from './catalog.mjs';

const objectId = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;
const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
const maxBuffer = 32 * 1024 * 1024;
// Object reads belong to the explicitly named checkout. Hook-local variables
// select a different Git/index/object database even in the presence of -C.
// Keep the caller's config-file locations (e.g. safe.directory on CI).
export function repositoryGit(root, args, input) {
  return runGit(root, args, input);
}

function runGit(root, args, input, indexFile) {
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (key.startsWith('GIT_') && !['GIT_CONFIG_NOSYSTEM', 'GIT_CONFIG_GLOBAL', 'GIT_CONFIG_SYSTEM'].includes(key)) {
      delete env[key];
    }
  }
  env.LC_ALL = 'C';
  env.GIT_NO_LAZY_FETCH = '1';
  env.GIT_TERMINAL_PROMPT = '0';
  if (indexFile) env.GIT_INDEX_FILE = indexFile;
  return execFileSync('git', ['--no-replace-objects', '-C', root, ...args], {
    env, input, maxBuffer, stdio: ['pipe', 'pipe', 'pipe'],
  });
}

function requireTrees(repo, ids) {
  if (ids.some(id => typeof id !== 'string' || !objectId.test(id))) {
    throw Error('Expected full Git object ID');
  }
  // Git accepts blobs for git diff, annotated tags for ls-tree, and accepts
  // abbreviated SHA-256 IDs. None establishes the requested tree identity.
  const objects = repositoryGit(repo, ['cat-file', '--batch-check=%(objectname) %(objecttype)'],
    ids.join('\n') + '\n').toString('ascii').trimEnd().split('\n');
  for (const [i, id] of ids.entries()) {
    if (objects[i] !== id + ' commit' && objects[i] !== id + ' tree') {
      throw Error(`Expected exact Git commit or tree: ${id}`);
    }
  }
}
export const digest = value => createHash('sha256').update(JSON.stringify(value)).digest('hex');

function records(raw) {
  if (!raw.length) return [];
  if (raw.at(-1) !== 0) throw Error('Truncated Git path list');
  return decoder.decode(raw.subarray(0, -1)).split('\0');
}

// Only regular catalog blobs are accepted. Candidate-controlled archives,
// paths, filters, symlinks and executables never participate in discovery.
function loadPolicyTree(repo, sha) {
  requireTrees(repo, [sha]);
  const files = [];
  let totalBytes = 0;
  let count = 0;
  for (const [directory, extension] of [['checks', '.sh'], ['suites', '.gates']]) {
    // Walk only the immediate children of the two catalog directories. Git
    // refuses a symlink/blob in place of the directory, before any filesystem IO.
    const tree = `${sha}:gates/${directory}`;
    for (const entry of records(repositoryGit(repo, ['ls-tree', '--full-tree', '-lz', tree]))) {
      if (++count > 4096) throw Error('Gate catalog exceeds static file limit');
      const tab = entry.indexOf('\t');
      const name = entry.slice(tab + 1);
      const header = entry.slice(0, tab).trim().split(/\s+/);
      const [mode, type, oid, size] = header;
      if (!name.endsWith(extension)) continue;
      const id = name.slice(0, -extension.length);
      const filename = `gates/${directory}/${name}`;
      if (tab < 0 || header.length !== 4 || !/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(id) ||
          !['100644', '100755'].includes(mode) || type !== 'blob' ||
          oid.length !== sha.length || !objectId.test(oid) || !/^(0|[1-9][0-9]*)$/.test(size)) {
        throw Error('Invalid catalog entry: ' + JSON.stringify(filename));
      }
      const bytes = Number(size);
      totalBytes += bytes;
      if (bytes > 1024 * 1024 || totalBytes > maxBuffer / 2) throw Error('Gate catalog exceeds static size limit');
      files.push({directory, id, filename, mode, oid, size: bytes});
    }
  }
  const bytes = files.length
    ? repositoryGit(repo, ['cat-file', '--batch'], files.map(f => f.oid + '\n').join(''))
    : Buffer.alloc(0);
  const checks = new Map();
  const suites = new Map();
  let offset = 0;
  for (const file of files) {
    const end = bytes.indexOf(10, offset);
    if (end < 0 || bytes.toString('latin1', offset, end) !== file.oid + ' blob ' + file.size) {
      throw Error('Incomplete Git policy object');
    }
    const next = end + 1 + file.size;
    if (bytes[next] !== 10) throw Error('Incomplete Git policy content');
    const body = bytes.subarray(end + 1, next);
    const hash = createHash(file.oid.length === 40 ? 'sha1' : 'sha256');
    if (hash.update('blob ' + file.size + '\0').update(body).digest('hex') !== file.oid) {
      throw Error('Catalog blob does not match its object ID');
    }
    file.body = body;
    if (file.directory === 'checks') checks.set(file.id, { filename: file.filename, mode: file.mode, oid: file.oid, size: file.size, body });
    else suites.set(file.id, { filename: file.filename, mode: file.mode, oid: file.oid, size: file.size, body });
    offset = next + 1;
  }
  if (offset !== bytes.length) throw Error('Unexpected policy object data');
  return { policyTree: createMemoryPolicyTree({ checks, suites }), files };
}

export function readPolicyTree(repo, sha) {
  return loadPolicyTree(repo, sha).policyTree;
}

export function withPolicyTree(repo, sha, callback, { inMemory = false } = {}) {
  const { policyTree, files } = loadPolicyTree(repo, sha);
  if (inMemory) {
    return callback(policyTree);
  }
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-impact-'));
  try {
    for (const dir of ['gates/checks', 'gates/suites']) fs.mkdirSync(path.join(root, dir), {recursive:true});
    for (const file of files) {
      fs.writeFileSync(path.join(root, file.filename), file.body,
        {flag: 'wx', mode: file.mode === '100755' ? 0o755 : 0o644});
    }
    return callback(root);
  } finally {
    fs.rmSync(root, {recursive: true, force: true});
  }
}

export function changedPaths(root, base, head) {
  requireTrees(root, [base, head]);
  return records(repositoryGit(root, ['diff', '--no-ext-diff', '--no-textconv', '--no-relative', '--ignore-submodules=none', '--no-renames',
    '--name-only', '-z', base, head, '--']));
}

function twoParentCommit(root, oid) {
  if (repositoryGit(root, ['cat-file', '-t', oid]).toString().trim() !== 'commit') return false;
  // Read the immutable parent headers. A shallow rev-list can omit parents
  // from its traversal even though their IDs are present in the commit.
  const commit = repositoryGit(root, ['cat-file', 'commit', oid]).toString('latin1');
  const end = commit.indexOf('\n\n');
  if (end < 0) throw Error('Invalid Git commit header');
  return commit.slice(0, end).split('\n').filter(line => line.startsWith('parent ')).length === 2;
}

export function selectImpact(candidates, paths, {emptyIntegration = false} = {}) {
  if (paths !== null && (!Array.isArray(paths) || paths.some(p => typeof p !== 'string' ||
      p.includes('\0') || p.split('/').some(s => !s || s === '.' || s === '..')))) {
    throw Error('Invalid repository-relative diff path');
  }
  const ordered = paths === null ? [] : [...new Set(paths)].sort();
  return candidates.map(({id, mode, inputs, implicitInputs, requires}) => {
    if (!['strict', 'loose', 'always'].includes(mode)) throw Error('Unknown match mode: ' + mode);
    const matching = patterns => ordered.filter(p => patterns.some(pattern => matchesPattern(pattern, p)));
    const implicit = matching(implicitInputs);
    const explicit = matching(inputs);
    const matchedPaths = [...new Set([...implicit, ...explicit])].sort();
    let reason;
    if (paths === null) reason = 'unverified-diff';
    else if (emptyIntegration && !ordered.length) reason = 'empty-integration-policy';
    else if (mode === 'always') reason = 'always';
    else if (implicit.length) reason = 'implicit-input-match';
    else if (explicit.length) reason = 'input-match';
    else if (!ordered.length) reason = 'verified-empty';
    else if (mode === 'loose') reason = 'loose-fallback';
    else reason = 'strict-no-match';
    const decision = ['verified-empty','strict-no-match'].includes(reason) ? 'not_applicable' : 'required';
    return {id, decision, mode, matchedPaths, reason, requires};
  });
}

export function planFromTree({policyRoot, sourceRoot, policySha, base, head, suites,
  repo = 'local', context = 'git-range', emptyIntegration = false, ids: explicitIds = [], explain, fallbackOnUnknownDiff = false}) {
  let paths;
  try {
    paths = changedPaths(sourceRoot, base, head);
  } catch (error) {
    if (!fallbackOnUnknownDiff) throw error;
    paths = null;
  }
  const verifyIntegration = paths?.length === 0 && (emptyIntegration || twoParentCommit(sourceRoot, head));
  return withPolicyTree(policyRoot, policySha, tree => {
    const catalog = readCatalog(tree);
    const byId = new Map(catalog.gates.map(g => [g.id, g]));
    const profiles = suites.map(name => ({name, ids: readSuite(tree, name)}));
    const ids = [...new Set([...profiles.flatMap(profile => profile.ids), ...explicitIds])];
    if (!ids.length && explain) ids.push(explain);
    if (!ids.length || (explain && !ids.includes(explain))) throw Error('No matching Gate in candidate profile');
    const candidates = ids.map(id => {
      if (!byId.has(id)) throw Error('Unknown suite Gate: ' + id);
      return byId.get(id);
    });
    const decisions = selectImpact(candidates, paths, {emptyIntegration: verifyIntegration});
    const plan = {schemaVersion: 1, repo, context, policySha, catalogDigest: digest({catalog, profiles, explicitIds}),
      base, head, diff: paths === null ? {status: 'unverified', provenance: 'unavailable', digest: null, pathCount: null} :
      {status: 'verified', provenance: 'git-diff-no-renames-z',
        digest: digest([...new Set(paths)].sort()), pathCount: paths.length},
      suites, explicitIds, decisions, selectedIds: decisions.filter(d => d.decision === 'required').map(d => d.id)};
    return {...plan, planDigest: digest(plan)};
  }, { inMemory: true });
}

export function stagedRange(root) {
  let indexFile;
  if (process.env.GIT_INDEX_FILE) {
    const worktree = dir => fs.realpathSync(repositoryGit(dir, ['rev-parse', '--show-toplevel']).toString().trimEnd());
    if (worktree(root) !== worktree(process.cwd())) throw Error('Alternate index belongs to another worktree');
    indexFile = path.resolve(process.env.GIT_INDEX_FILE);
    if (!fs.statSync(indexFile).isFile()) throw Error('Unreadable alternate Git index');
  }
  const head = runGit(root, ['write-tree'], undefined, indexFile).toString().trim();
  let base;
  try {
    base = repositoryGit(root, ['rev-parse', '--verify', 'HEAD^{commit}']).toString().trim();
  } catch (error) {
    // Only an unborn symbolic branch is a valid empty baseline.
    const ref = repositoryGit(root, ['symbolic-ref', 'HEAD']).toString().trim();
    let unborn = false;
    try { repositoryGit(root, ['show-ref', '--verify', '--quiet', ref]); }
    catch (missing) { if (missing.status !== 1) throw missing; unborn = true; }
    if (!unborn) throw error;
    base = repositoryGit(root, ['hash-object', '-w', '-t', 'tree', '--stdin'], '').toString().trim();
  }
  return {base, head};
}
