// Select from immutable Git objects and enforce clean-worktree direct execution.
// Local workspace policy runs first; pre-commit verifies the pinned staged tree
// with no unstaged/untracked changes, and pre-push runs directly in the clean
// current worktree matching HEAD without creating temporary clones.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { changedPaths, planFromTree, repositoryGit, stagedRange } from './impact.mjs';
import { planExecutionScopes } from './scope.mjs';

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

function cleanHookEnv({keepIndex = false} = {}) {
  const env = {...process.env};
  for (const key of git(root, ['rev-parse', '--local-env-vars']).split('\n')) {
    if (!key) continue;
    if (keepIndex && key === 'GIT_INDEX_FILE') continue;
    delete env[key];
  }
  delete env.NESSION_PRE_COMMIT_STAGED;
  delete env.NESSION_INDEX_TREE;
  delete env.NESSION_GATE_SCOPE_FILE;
  delete env.NESSION_GATE_SCOPE_TREE;
  return env;
}

function verifyCleanWorktree(mode, phase) {
  const env = cleanHookEnv({keepIndex: mode === 'commit'});
  const result = spawnSync('bash', ['./scripts/check-dev-workspace.sh', mode, '--clean-only'], {
    cwd: root, env, encoding: 'utf8',
  });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    const detail = (result.stderr || result.stdout || '').trim();
    throw Error(`Worktree cleanliness ${phase} check failed (${mode}): ${detail || 'dirty or unreadable worktree'}`);
  }
}

function staged() {
  const {base, head} = stagedRange(root);
  if (process.env.NESSION_INDEX_TREE && process.env.NESSION_INDEX_TREE !== head) {
    throw Error('Git index changed after the hook pinned its source; retry the commit');
  }
  const {decisions, selectedIds, diff} = plan(base, head);
  const workspaceStatus = run(root, [workspaceGate], cleanHookEnv({keepIndex: true}));
  if (workspaceStatus !== 0) return workspaceStatus;

  const contentIds = selectedIds.filter(id => id !== workspaceGate);
  const verify = (phase) => {
    const range = stagedRange(root);
    if (range.head !== head || range.base !== base) throw Error('Staged source changed; retry the commit');
    verifyCleanWorktree('commit', phase);
  };
  verify('pre-check');
  let result = 0;
  if (contentIds.length) {
    let scopePaths = null;
    let scopeDiffStatus = 'unverified';
    if (diff.status === 'verified') {
      try {
        scopePaths = changedPaths(root, base, head);
        scopeDiffStatus = 'verified';
      } catch {
        scopePaths = null;
        scopeDiffStatus = 'unverified';
      }
    }
    const scopeEmptyIntegration = decisions.some(d => d.reason === 'empty-integration-policy');
    const executionScopes = planExecutionScopes({
      sourceRoot: root,
      base,
      head,
      paths: scopePaths,
      diffStatus: scopeDiffStatus,
      emptyIntegration: scopeEmptyIntegration,
      forceFull: process.env.NESSION_GATE_SCOPE_MODE === 'full',
      forceReason: process.env.NESSION_GATE_SCOPE_MODE === 'full' ? 'env-override-full' : null,
    });
    const scopeDir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-gate-scope-'));
    const scopeFile = path.join(scopeDir, 'scope.json');
    try {
      fs.writeFileSync(scopeFile, JSON.stringify(executionScopes) + '\n', {mode: 0o600});
      result = run(root, contentIds, {
        ...process.env,
        NESSION_PRE_COMMIT_STAGED: '1',
        NESSION_INDEX_TREE: head,
        NESSION_GATE_SCOPE_FILE: scopeFile,
        NESSION_GATE_SCOPE_TREE: head,
      });
    } finally {
      fs.rmSync(scopeDir, {recursive: true, force: true});
    }
  }
  verify('post-check');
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
  const currentHead = git(root, ['rev-parse', '--verify', 'HEAD^{commit}']);
  const bindings = [];
  const parsed = [];
  const distinctHeads = new Set();

  const lines = records.split('\n');
  if (lines.at(-1) === '') lines.pop();
  for (const line of lines) {
    const fields = /^(.+) ([0-9a-f]+) (\S+) ([0-9a-f]+)$/.exec(line);
    if (!fields) throw Error('Invalid Git pre-push ref update');
    const [, localRef, localOid, remoteRef, remoteOid] = fields;
    if (localRef.startsWith('-') || localOid.length !== width || remoteOid.length !== width) {
      throw Error('Invalid Git pre-push ref update');
    }
    if (localOid === zero) {
      throw Error(
        `Unsupported pre-push ref deletion (${localRef} -> ${remoteRef}): direct-worktree pre-push only verifies commits matching current HEAD (${currentHead}). Delete remote branches through GitHub PR/UI or a documented administrative path.`,
      );
    }
    // Git supplies the raw object ID for annotated tags. Compare it before
    // peeling to a commit for content checks, including every alias in a push.
    bindings.push({source: localRef, oid: localOid, lookup: pushSourceLookup(localRef)});
    const head = git(root, ['rev-parse', '--verify', localOid + '^{commit}']);
    distinctHeads.add(head);
    parsed.push({localRef, head, remoteOid});
  }

  if (distinctHeads.size > 1) {
    throw Error(
      `Unsupported multi-source push (${[...distinctHeads].join(', ')}): direct-worktree pre-push only verifies a single commit matching current HEAD (${currentHead}). Push each branch from its own clean linked worktree.`,
    );
  }
  for (const {localRef, head} of parsed) {
    if (head !== currentHead) {
      throw Error(
        `Unsupported non-HEAD push (${localRef} resolves to ${head}, but current worktree HEAD is ${currentHead}): check out the target branch in a clean linked worktree and push from there.`,
      );
    }
  }

  let decisionsMap = null;
  let scopeInitialized = false;
  let scopeBase = null;
  let scopePaths = null;
  let scopeDiffStatus = 'unverified';
  let scopeEmptyIntegration = false;
  const include = (base, head) => {
    const {decisions, selectedIds, diff} = plan(base, head);
    if (!decisionsMap) decisionsMap = new Map(decisions.map(({id}) => [id, false]));
    for (const id of selectedIds) decisionsMap.set(id, true);
    if (diff.status !== 'verified') {
      scopeInitialized = true;
      scopeDiffStatus = 'unverified';
      scopePaths = null;
      return;
    }
    try {
      const rangePaths = changedPaths(root, base, head);
      if (!scopeInitialized) {
        scopeInitialized = true;
        scopeBase = base;
        scopePaths = rangePaths;
        scopeDiffStatus = 'verified';
      } else if (scopeDiffStatus === 'verified') {
        scopePaths = [...new Set([...(scopePaths ?? []), ...rangePaths])].sort();
      }
      if (decisions.some(d => d.reason === 'empty-integration-policy')) scopeEmptyIntegration = true;
    } catch {
      scopeInitialized = true;
      scopeDiffStatus = 'unverified';
      scopePaths = null;
    }
  };

  for (const {localRef, head, remoteOid} of parsed) {
    let base = null;
    if (remoteOid === zero) base = pushBase(localRef, head);
    else {
      try { base = git(root, ['rev-parse', '--verify', remoteOid + '^{commit}']); }
      catch { /* missing remote object requires the full suite */ }
    }
    include(base, head);
  }
  if (!parsed.length) {
    include(currentHead, currentHead);
  }
  const contentIds = [...decisionsMap]
    .filter(([id, required]) => required && id !== workspaceGate)
    .map(([id]) => id);
  const executionScopes = planExecutionScopes({
    sourceRoot: root,
    base: scopeBase,
    head: currentHead,
    paths: scopePaths,
    diffStatus: scopeDiffStatus,
    emptyIntegration: scopeEmptyIntegration,
    forceFull: process.env.NESSION_GATE_SCOPE_MODE === 'full',
    forceReason: process.env.NESSION_GATE_SCOPE_MODE === 'full' ? 'env-override-full' : null,
  });
  return {head: currentHead, contentIds, bindings, executionScopes};
}

function pushed() {
  const {head, contentIds, bindings, executionScopes} = pushPlans(fs.readFileSync(0, 'utf8'));
  verifyPushSources(bindings);

  const workspaceStatus = run(root, [workspaceGate]);
  if (workspaceStatus !== 0) return workspaceStatus;

  const headTree = git(root, ['rev-parse', '--verify', head + '^{tree}']);
  const verifyState = (phase) => {
    verifyPushSources(bindings);
    if (git(root, ['rev-parse', '--verify', 'HEAD^{commit}']) !== head) {
      throw Error(`Worktree HEAD changed during pre-push ${phase}; retry the push`);
    }
    if (git(root, ['rev-parse', '--verify', 'HEAD^{tree}']) !== headTree) {
      throw Error(`Worktree HEAD tree changed during pre-push ${phase}; retry the push`);
    }
    if (git(root, ['write-tree']) !== headTree) {
      throw Error(`Git index diverged from HEAD during pre-push ${phase}; retry the push`);
    }
    verifyCleanWorktree('push', phase);
  };

  verifyState('pre-check');
  let status = 0;
  if (contentIds.length) {
    const scopeDir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-gate-scope-'));
    const scopeFile = path.join(scopeDir, 'scope.json');
    try {
      fs.writeFileSync(scopeFile, JSON.stringify(executionScopes) + '\n', {mode: 0o600});
      console.error('Pre-push ' + head + ': verifying ' + contentIds.length +
        ' content Gates directly in current worktree (scope=' + executionScopes.mode +
        ', reason=' + executionScopes.reason + ')');
      const contentEnv = cleanHookEnv();
      if (!contentEnv.CARGO_INCREMENTAL) delete contentEnv.CARGO_INCREMENTAL;
      if (contentEnv.CI === 'true') {
        contentEnv.CARGO_INCREMENTAL ??= '0';
      }
      contentEnv.NESSION_GATE_SCOPE_FILE = scopeFile;
      status = run(root, contentIds, contentEnv);
    } finally {
      fs.rmSync(scopeDir, {recursive: true, force: true});
    }
  }
  verifyState('post-check');
  return status;
}

try {
  process.exitCode = stage === 'pre-commit' ? staged() : pushed();
} catch (error) {
  console.error('[ERROR] ' + stage + ' impact: ' + error.message);
  process.exitCode = 2;
}
