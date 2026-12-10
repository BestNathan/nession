#!/usr/bin/env node
// Single owner for composing a main -> Staging integration tree. The controller
// (staging-branch-convergence.mjs) mints the two-parent integration head with
// this module; qualification, E2E selection and source attestation verify that
// head with the same module instead of re-deriving weaker tree predicates.
//
// #4140: a two-parent integration head composes two independently regenerated
// copies of the machine-owned test-runtime catalog, so the union tree can never
// be a textual merge of them: Git reports exactly one content conflict on that
// generated path while every authored path merges cleanly. The only permitted
// resolution regenerates the catalog from the exact composed tree with the
// trusted Main-pinned generator. Every other situation stays a real conflict
// for the Agent repair path.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {execFileSync} from 'node:child_process';

const SHA = /^[0-9a-f]{40}$/;
export const COMPOSED_INVENTORY = 'docs/engineering/test-runtime-inventory.json';
export const INVENTORY_GENERATOR = 'scripts/test-runtime-inventory.mjs';

function reject(message) {
  throw new Error('staging convergence composition: ' + message);
}

function gitAt(gitDir, args, options = {}) {
  return execFileSync('git', ['-C', gitDir, ...args], {
    encoding: 'utf8', maxBuffer: 8 * 1024 * 1024,
    stdio: ['ignore', 'pipe', 'pipe'], ...options,
  }).trim();
}

// Parse `git merge-tree --write-tree [--name-only]` output. A clean merge
// prints the result tree. A conflicted merge prints the result tree (with
// conflict markers), one conflicted path per line, a blank line, then the
// conflict messages; any other shape is rejected rather than guessed at.
export function parseMergeTreeOutput(output, status) {
  const lines = String(output ?? '').split('\n');
  const tree = (lines[0] ?? '').trim().split(/\s+/)[0];
  if (!SHA.test(tree)) reject('invalid Git merge-tree result');
  if (status === 0) return { tree, conflict: false, paths: [] };
  if (status !== 1) reject('Git merge-tree failed without a conflict status');
  const paths = [];
  for (let i = 1; i < lines.length; i += 1) {
    const line = lines[i];
    if (line === '') break;
    if (!line || /^(Auto-merging |CONFLICT \(|error:)/.test(line))
      reject('unrecognized Git merge-tree conflict listing');
    paths.push(line);
    if (paths.length > 32) reject('unbounded Git merge-tree conflict inventory');
  }
  if (!paths.length) reject('Git merge-tree reported a conflict without conflict paths');
  return { tree, conflict: true, paths: [...new Set(paths)] };
}

export function mergeTreeResult(gitDir, laneSha, mainSha) {
  if (typeof gitDir !== 'string' || !fs.existsSync(gitDir))
    reject('invalid local Git checkout for composed merge-tree');
  if (!SHA.test(laneSha) || !SHA.test(mainSha)) reject('invalid Git merge-tree parent');
  let output, status = 0;
  try {
    output = gitAt(gitDir, ['merge-tree', '--write-tree', '--name-only', laneSha, mainSha]);
  } catch (error) {
    if (error.status !== 1) throw error;
    status = 1;
    output = String(error.stdout ?? '').trim();
  }
  return parseMergeTreeOutput(output, status);
}

function treeEntry(gitDir, treeish, file) {
  const entry = gitAt(gitDir, ['ls-tree', treeish, '--', file]);
  if (!entry) return null;
  const match = /^(100644|100755|120000) (blob|commit) ([0-9a-f]{40})\t(.+)$/.exec(entry);
  if (!match || match[4] !== file) reject('unrecognized Git tree entry for ' + file);
  return { mode: match[1], type: match[2], blob: match[3] };
}

// The generator reads its inputs from the materialized tree. A symlink whose
// real target leaves that tree would let lane-controlled content read runner
// files (including checkout credentials) into the catalog we publish, so the
// resolution is refused before the generator runs. Relative in-tree links are
// normal in this repository.
function assertContainedSymlinks(dir) {
  const root = fs.realpathSync(dir);
  const pending = [dir];
  let seen = 0;
  while (pending.length) {
    const current = pending.pop();
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      if (entry.name === 'node_modules' || entry.name === '.git') continue;
      const full = path.join(current, entry.name);
      if (entry.isSymbolicLink()) {
        let resolved;
        try {
          resolved = fs.realpathSync(full);
        } catch {
          reject('composed tree contains a dangling symlink: ' +
            path.relative(dir, full));
        }
        const rel = path.relative(root, resolved);
        if (rel === '..' || rel.startsWith('..' + path.sep) || path.isAbsolute(rel))
          reject('composed tree contains a symlink escaping the tree: ' +
            path.relative(dir, full));
        seen += 1;
        if (seen > 4096) reject('unbounded symlink inventory in composed tree');
      } else if (entry.isDirectory()) {
        pending.push(full);
      }
    }
  }
}

function resolveGeneratedInventory(gitDir, merge, laneSha, mainSha) {
  if (merge.paths.length !== 1 || merge.paths[0] !== COMPOSED_INVENTORY) return null;
  const laneEntry = treeEntry(gitDir, laneSha, COMPOSED_INVENTORY);
  const mainEntry = treeEntry(gitDir, mainSha, COMPOSED_INVENTORY);
  const mergedEntry = treeEntry(gitDir, merge.tree, COMPOSED_INVENTORY);
  if (laneEntry?.mode !== '100644' || laneEntry.type !== 'blob' ||
      mainEntry?.mode !== '100644' || mainEntry.type !== 'blob' ||
      mergedEntry?.mode !== '100644' || mergedEntry.type !== 'blob')
    return null; // delete/modify, add/add type or mode conflicts are not regenerable
  // The composed tree must carry exactly the trusted Main generator. Executing
  // a lane-authored script here would run branch code in the credentialed
  // controller, and a divergent generator has no single current catalog.
  const composedGenerator = treeEntry(gitDir, merge.tree, INVENTORY_GENERATOR);
  const trustedGenerator = treeEntry(gitDir, mainSha, INVENTORY_GENERATOR);
  if (composedGenerator?.mode !== '100644' || composedGenerator.type !== 'blob' ||
      trustedGenerator?.mode !== '100644' || trustedGenerator.type !== 'blob' ||
      composedGenerator.blob !== trustedGenerator.blob)
    return null;
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-composed-inventory-'));
  const indexDir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-composed-index-'));
  const indexFile = path.join(indexDir, 'index');
  try {
    // Materialize the exact merge-tree result (conflict markers included) so
    // the generator observes the real composed tree, not either parent.
    execFileSync('bash', ['-c',
      'git -C "$1" archive --format=tar "$2" | tar -x -C "$3"',
      'bash', gitDir, merge.tree, dir], { stdio: ['ignore', 'ignore', 'pipe'] });
    assertContainedSymlinks(dir);
    // Execute only the byte-identical trusted Main generator, with a minimal
    // environment that carries no repository, workflow or dispatch credential.
    const generator = execFileSync('git', ['-C', gitDir, 'show',
      mainSha + ':' + INVENTORY_GENERATOR], { encoding: 'utf8', maxBuffer: 8 * 1024 * 1024 });
    fs.mkdirSync(path.dirname(path.join(dir, INVENTORY_GENERATOR)), { recursive: true });
    fs.writeFileSync(path.join(dir, INVENTORY_GENERATOR), generator);
    execFileSync(process.execPath, [path.join(dir, INVENTORY_GENERATOR)], {
      cwd: dir,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
      timeout: 120000,
      env: { PATH: process.env.PATH || '/usr/local/bin:/usr/bin:/bin', HOME: dir, TMPDIR: dir },
    });
    const generated = fs.readFileSync(path.join(dir, COMPOSED_INVENTORY), 'utf8');
    let parsed;
    try {
      parsed = JSON.parse(generated);
    } catch {
      reject('composed test-runtime inventory is not valid JSON');
    }
    if (!parsed || typeof parsed !== 'object' ||
        parsed.generated_by !== INVENTORY_GENERATOR ||
        !parsed.summary || !Number.isSafeInteger(parsed.summary.unresolved) ||
        parsed.summary.unresolved !== 0)
      reject('composed test-runtime inventory is not a settled generated catalog');
    if (JSON.stringify(parsed, null, 2) + '\n' !== generated)
      reject('composed test-runtime inventory is not canonical');
    const blob = execFileSync('git', ['-C', gitDir, 'hash-object', '-w', '--stdin'],
      { input: generated, encoding: 'utf8' }).trim();
    if (!SHA.test(blob)) reject('invalid generated inventory blob');
    const indexEnv = { ...process.env, GIT_INDEX_FILE: indexFile };
    gitAt(gitDir, ['read-tree', merge.tree], { env: indexEnv });
    gitAt(gitDir, ['update-index', '--add', '--cacheinfo',
      '100644,' + blob + ',' + COMPOSED_INVENTORY], { env: indexEnv });
    const resolved = gitAt(gitDir, ['write-tree'], { env: indexEnv });
    if (!SHA.test(resolved)) reject('invalid resolved composed tree');
    // The resolution may replace only the one generated blob: every authored
    // path must remain byte-identical to the trusted merge-tree composition.
    const changed = gitAt(gitDir, ['diff-tree', '--no-commit-id', '--name-status',
      '-r', merge.tree, resolved]).split('\n').filter(Boolean);
    if (changed.length !== 1 || changed[0] !== 'M\t' + COMPOSED_INVENTORY)
      reject('composed inventory resolution changed unrelated paths');
    return resolved;
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
    fs.rmSync(indexDir, { recursive: true, force: true });
  }
}

// The one composition predicate: a clean merge is its tree; a conflict is
// resolvable ONLY when it is exactly the generated catalog and the trusted
// resolution succeeds. Readers compare the returned tree to the exact
// integration head, which also proves the head differs from the raw merge-tree
// composition only at that generated path.
export function integrationTree(gitDir, laneSha, mainSha) {
  const merge = mergeTreeResult(gitDir, laneSha, mainSha);
  if (!merge.conflict) return { tree: merge.tree };
  const resolved = resolveGeneratedInventory(gitDir, merge, laneSha, mainSha);
  if (resolved === null) return { conflict: true, paths: merge.paths };
  return { tree: resolved, resolved_generated_inventory: true };
}
