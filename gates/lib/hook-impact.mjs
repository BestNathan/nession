// Select from immutable Git objects. Local workspace policy needs the pushing
// checkout; all content checks run on the specific index or commit they prove.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { planFromTree, repositoryGit, stagedRange } from './impact.mjs';

const root = process.cwd();
const stage = process.argv[2];
const workspaceGate = stage === 'pre-push' ? 'dev-workspace-push' : 'dev-workspace-commit';
const git = (dir, args) => repositoryGit(dir, args).toString('utf8').trimEnd();

function plan(base, head) {
  const result = planFromTree({policyRoot: root, sourceRoot: root, policySha: head, base, head,
    suites: [stage], context: stage, fallbackOnUnknownDiff: stage === 'pre-push'});
  if (!result.selectedIds.includes(workspaceGate)) throw Error('Missing required workspace Gate ' + workspaceGate);
  if (result.diff.status === 'unverified') console.error('Unverified push diff; checking the full pre-push suite for ' + head);
  return result;
}

function run(cwd, ids, env = process.env) {
  if (!ids.length) return 0;
  const result = spawnSync('./gates/run', ids, {cwd, env, stdio: 'inherit'});
  if (result.error) throw result.error;
  return result.status === 0 || result.status === 1 ? result.status : 2;
}

function staged() {
  const {base, head} = stagedRange(root);
  if (process.env.NESSION_INDEX_TREE && process.env.NESSION_INDEX_TREE !== head) {
    throw Error('Git index changed after the hook pinned its source; retry the commit');
  }
  const {selectedIds} = plan(base, head);
  const verify = () => {
    const range = stagedRange(root);
    if (range.head !== head || range.base !== base) throw Error('Staged source changed; retry the commit');
  };
  verify();
  const result = run(root, selectedIds, {...process.env, NESSION_PRE_COMMIT_STAGED: '1', NESSION_INDEX_TREE: head});
  verify();
  return result;
}

function pushBase(localRef, head) {
  // Use the existing stacked-branch/reflog policy. Arguments never become
  // shell source, including branch names from the pre-push wire format.
  const result = spawnSync('bash', ['-c', '. ./scripts/lib/git-diff-base.sh; resolve_diff_base "$1" "$2"',
    'resolve-diff-base', localRef, head], {cwd: root, encoding: 'utf8'});
  if (result.status !== 0) return null;
  const match = /^(creation_point|staging) ([0-9a-f]+)$/.exec(result.stdout.trim());
  if (!match) return null;
  console.error('New branch ' + localRef + ': diff from ' + match[1] + ' ' + match[2]);
  return match[2];
}

function pushSourceLookup(source) {
  if (source.startsWith('refs/')) {
    try {
      git(root, ['check-ref-format', source]);
      return ['show-ref', '--verify', '--hash', source];
    } catch (error) {
      if (error.status !== 1) throw error;
      // A full revision expression such as refs/heads/topic~1 is also valid.
    }
  }
  return ['rev-parse', '--verify', '--end-of-options', source];
}

function verifyPushSources(bindings) {
  for (const {source, oid, lookup} of bindings) {
    let current;
    try { current = git(root, lookup); } catch { /* missing ref or unreadable revision */ }
    if (current !== oid) throw Error('Push source changed or disappeared: ' + source + '; retry the push');
  }
}

function pushPlans(records) {
  const format = git(root, ['rev-parse', '--show-object-format']);
  const width = {sha1: 40, sha256: 64}[format];
  if (!width) throw Error('Unsupported Git object format');
  const zero = '0'.repeat(width);
  const sources = new Map();
  const bindings = [];
  const current = () => git(root, ['rev-parse', '--verify', 'HEAD^{commit}']);
  const include = (base, head) => {
    const {decisions, selectedIds} = plan(base, head);
    if (!sources.has(head)) sources.set(head, new Map(decisions.map(({id}) => [id, false])));
    for (const id of selectedIds) sources.get(head).set(id, true);
  };
  const lines = records.split('\n');
  if (lines.at(-1) === '') lines.pop();
  for (const line of lines) {
    const fields = /^(.+) ([0-9a-f]+) (\S+) ([0-9a-f]+)$/.exec(line);
    if (!fields) throw Error('Invalid Git pre-push ref update');
    const [, localRef, localOid, , remoteOid] = fields;
    if (localRef.startsWith('-') || localOid.length !== width || remoteOid.length !== width) {
      throw Error('Invalid Git pre-push ref update');
    }
    // Git supplies the raw object ID for annotated tags. Compare it before
    // peeling to a commit for content checks, including every alias in a push.
    if (localOid !== zero) bindings.push({source:localRef, oid:localOid, lookup:pushSourceLookup(localRef)});
    // Deletions have no proposed tree. Preserve the full-suite fallback on a
    // pinned local HEAD as in the historical unprovable-diff policy.
    const head = localOid === zero ? current() : git(root, ['rev-parse', '--verify', localOid + '^{commit}']);
    let base = null;
    if (localOid !== zero && remoteOid === zero) base = pushBase(localRef, head);
    else if (localOid !== zero) {
      try { base = git(root, ['rev-parse', '--verify', remoteOid + '^{commit}']); }
      catch { /* missing remote object requires the full suite */ }
    }
    include(base, head);
  }
  if (!lines.length) {
    const head = current();
    include(head, head);
  }
  return {sources, bindings};
}

function pushedContent(head, ids) {
  if (!ids.length) return 0;
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-push-'));
  const clone = path.join(temp, 'source');
  try {
    // The object store can be shared. The checkout, index, refs and build
    // outputs belong to this one source even for a non-HEAD or multi-ref push.
    git(root, ['-c', 'core.hooksPath=/dev/null', 'clone', '--quiet', '--shared', '--no-checkout', '--', root, clone]);
    git(clone, ['-c', 'core.hooksPath=/dev/null', 'checkout', '--quiet', '--detach', head]);
    for (const prefix of ['', 'web']) {
      const dir = path.join(clone, prefix);
      const installed = path.join(root, prefix, 'node_modules');
      if (fs.lstatSync(dir, {throwIfNoEntry: false})?.isDirectory() && fs.existsSync(installed) &&
          !fs.lstatSync(path.join(dir, 'node_modules'), {throwIfNoEntry: false})) {
        fs.symlinkSync(installed, path.join(dir, 'node_modules'), 'dir');
      }
    }
    const verify = () => {
      if (git(clone, ['rev-parse', 'HEAD']) !== head) throw Error('Push verification checkout changed');
      git(clone, ['diff', '--no-ext-diff', '--cached', '--quiet', head, '--']);
      git(clone, ['diff', '--no-ext-diff', '--quiet', head, '--']);
    };
    verify();
    // Inherit the pushing repository's canonical Git common directory so this
    // ephemeral `git clone --shared` snapshot shares the repository sccache
    // scope/daemon while keeping its own isolated Cargo target directory.
    // Disable Cargo incremental compilation only inside this one-shot snapshot
    // (unless explicitly overridden) so workspace libraries can reuse sccache
    // without affecting normal developer worktree incremental builds.
    const commonDir = fs.realpathSync(path.resolve(root, git(root, ['rev-parse', '--git-common-dir'])));
    const env = {...process.env};
    for (const key of git(clone, ['rev-parse', '--local-env-vars']).split('\n')) delete env[key];
    delete env.NESSION_PRE_COMMIT_STAGED;
    env.NSESSION_BUILD_CACHE_COMMON_DIR = commonDir;
    if (env.CARGO_INCREMENTAL === undefined) env.CARGO_INCREMENTAL = '0';
    const result = run(clone, ids, env);
    verify();
    return result;
  } finally {
    fs.rmSync(temp, {recursive: true, force: true});
  }
}

function pushed() {
  const {sources, bindings} = pushPlans(fs.readFileSync(0, 'utf8'));
  verifyPushSources(bindings);
  let status = run(root, [workspaceGate]);
  for (const [head, decisions] of sources) {
    const ids = [...decisions].filter(([id, required]) => required && id !== workspaceGate).map(([id]) => id);
    if (ids.length) console.error('Pre-push ' + head + ': verifying ' + ids.length + ' content Gates');
    try {
      status = Math.max(status, pushedContent(head, ids));
    } catch (error) {
      console.error('[ERROR] pre-push source ' + head + ': ' + error.message);
      status = 2;
    }
  }
  verifyPushSources(bindings);
  return status;
}

try {
  process.exitCode = stage === 'pre-commit' ? staged() : pushed();
} catch (error) {
  console.error('[ERROR] ' + stage + ' impact: ' + error.message);
  process.exitCode = 2;
}
