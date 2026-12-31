import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import test from 'node:test';
import { readCatalog, readSuite } from './catalog.mjs';
import { changedPaths, planFromTree, readPolicyTree, withPolicyTree } from './impact.mjs';

const modulePath = new URL('./impact.mjs', import.meta.url).href;
const catalogPath = fileURLToPath(new URL('../checks/rust-format.sh', import.meta.url));
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('GIT_')));
env.GIT_CONFIG_GLOBAL = os.devNull;
env.GIT_CONFIG_NOSYSTEM = '1';

function repository(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'impact-source-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const git = (...args) => execFileSync('git', ['-C', root, ...args], { encoding: 'utf8', env }).trim();
  git('init', '-q');
  fs.mkdirSync(path.join(root, 'gates/checks'), { recursive: true });
  fs.mkdirSync(path.join(root, 'gates/suites'));
  fs.copyFileSync(catalogPath, path.join(root, 'gates/checks/rust-format.sh'));
  fs.writeFileSync(path.join(root, 'gates/suites/fixture.gates'), 'rust-format\n');
  git('add', '.');
  return { root, git, initialTree: git('write-tree') };
}

function invoke(root, script, args, overrides) {
  return execFileSync(process.execPath, ['--input-type=module', '-e', script, ...args], {
    cwd: root, env: { ...env, ...overrides }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'],
  });
}

test('foreign hook variables cannot redirect explicit source or policy repository', t => {
  const source = repository(t), foreign = repository(t);
  fs.writeFileSync(path.join(source.root, 'tracked-only-here'), 'source');
  source.git('add', 'tracked-only-here');
  const head = source.git('write-tree');
  const foreignGit = path.join(foreign.root, '.git');
  const script = `import {changedPaths, withPolicyTree} from ${JSON.stringify(modulePath)};
    const [root, base, head] = process.argv.slice(1);
    withPolicyTree(root, head, () => console.log(JSON.stringify(changedPaths(root, base, head))));`;
  const paths = invoke(foreign.root, script, [source.root, source.initialTree, head], {
    GIT_DIR: foreignGit, GIT_COMMON_DIR: foreignGit, GIT_WORK_TREE: foreign.root,
    GIT_INDEX_FILE: path.join(foreignGit, 'index'), GIT_OBJECT_DIRECTORY: path.join(foreignGit, 'objects'),
  });
  assert.deepEqual(JSON.parse(paths), ['tracked-only-here']);
});

test('staged operation honors its same-worktree alternate index', t => {
  const repo = repository(t);
  const alternate = path.join(repo.root, 'alternate.index');
  fs.copyFileSync(path.join(repo.root, '.git/index'), alternate);
  fs.writeFileSync(path.join(repo.root, 'staged-in-alternate'), 'staged');
  const run = (...args) => execFileSync('git', ['-C', repo.root, ...args], {
    env: { ...env, GIT_INDEX_FILE: alternate }, encoding: 'utf8',
  }).trim();
  run('add', 'staged-in-alternate');
  const expected = run('write-tree');
  assert.notEqual(expected, repo.git('write-tree'));
  const script = `import {stagedRange} from ${JSON.stringify(modulePath)};
    console.log(stagedRange(process.cwd()).head);`;
  assert.equal(invoke(repo.root, script, [], { GIT_INDEX_FILE: 'alternate.index' }).trim(), expected);
});

test('blob endpoints and special catalog files cannot produce a verified plan', t => {
  const repo = repository(t);
  const blob = repo.git('rev-parse', repo.initialTree + ':gates/suites/fixture.gates');
  assert.throws(() => changedPaths(repo.root, blob, blob));
  fs.symlinkSync('rust-format.sh', path.join(repo.root, 'gates/checks/alias.sh'));
  repo.git('add', '.');
  assert.throws(() => withPolicyTree(repo.root, repo.git('write-tree'), () => {}), /catalog entry/);
});

test('an empty two-parent source keeps full verification without caller classification', t => {
  const repo = repository(t);
  const commit = (...parents) => repo.git('-c', 'user.name=Fixture', '-c', 'user.email=f@example.invalid',
    'commit-tree', repo.initialTree, ...parents.flatMap(id => ['-p', id]), '-m', 'integration fixture');
  const base = commit(), branch = commit(base);
  const merge = commit(base, branch);
  const options = { policyRoot: repo.root, sourceRoot: repo.root, policySha: base, base, suites: ['fixture'] };
  assert.equal(planFromTree({ ...options, head: branch }).decisions[0].reason, 'verified-empty');
  assert.equal(planFromTree({ ...options, head: merge }).decisions[0].reason, 'empty-integration-policy');
});

test('in-memory policy tree matches disk materialization and writes no temp files', t => {
  const repo = repository(t);
  const diskCatalog = withPolicyTree(repo.root, repo.initialTree, root => ({
    catalog: readCatalog(root),
    suite: readSuite(root, 'fixture'),
  }));
  const memCatalog = withPolicyTree(repo.root, repo.initialTree, tree => ({
    catalog: readCatalog(tree),
    suite: readSuite(tree, 'fixture'),
  }), { inMemory: true });
  assert.deepEqual(memCatalog, diskCatalog);
  const directTree = readPolicyTree(repo.root, repo.initialTree);
  assert.deepEqual(readCatalog(directTree), diskCatalog.catalog);
  assert.deepEqual(readSuite(directTree, 'fixture'), diskCatalog.suite);

  const isolatedTmp = fs.mkdtempSync(path.join(os.tmpdir(), 'impact-no-disk-'));
  t.after(() => fs.rmSync(isolatedTmp, { recursive: true, force: true }));
  const script = `import fs from 'node:fs';
    import os from 'node:os';
    import { planFromTree, withPolicyTree } from ${JSON.stringify(modulePath)};
    const [repoRoot, sha] = process.argv.slice(1);
    const before = fs.readdirSync(os.tmpdir()).filter(n => n.startsWith('nession-impact-'));
    const plan = planFromTree({ policyRoot: repoRoot, sourceRoot: repoRoot, policySha: sha, base: sha, head: sha, suites: ['fixture'] });
    withPolicyTree(repoRoot, sha, () => {}, { inMemory: true });
    const after = fs.readdirSync(os.tmpdir()).filter(n => n.startsWith('nession-impact-'));
    console.log(JSON.stringify({ before, after, planDigest: plan.planDigest }));`;
  const origMkdtemp = `import fs from 'node:fs';
    import { planFromTree, withPolicyTree } from ${JSON.stringify(modulePath)};
    const [repoRoot, sha] = process.argv.slice(1);
    let mkdtempCalls = 0;
    const real = fs.mkdtempSync;
    fs.mkdtempSync = (...args) => { mkdtempCalls++; return real(...args); };
    const plan = planFromTree({ policyRoot: repoRoot, sourceRoot: repoRoot, policySha: sha, base: sha, head: sha, suites: ['fixture'] });
    withPolicyTree(repoRoot, sha, () => {}, { inMemory: true });
    console.log(JSON.stringify({ mkdtempCalls, planDigest: plan.planDigest }));`;
  const out = JSON.parse(invoke(repo.root, origMkdtemp, [repo.root, repo.initialTree], { TMPDIR: isolatedTmp }));
  assert.equal(out.mkdtempCalls, 0, 'in-memory policy tree must not create temp directories');
  assert.match(out.planDigest, /^[a-f0-9]{64}$/);
  const leaked = JSON.parse(invoke(repo.root, script, [repo.root, repo.initialTree], { TMPDIR: isolatedTmp }));
  assert.deepEqual(leaked.before, []);
  assert.deepEqual(leaked.after, []);
  assert.equal(leaked.planDigest, out.planDigest);

  // Fail-closed guards remain identical in inMemory mode.
  const blob = repo.git('rev-parse', repo.initialTree + ':gates/suites/fixture.gates');
  assert.throws(() => withPolicyTree(repo.root, blob, () => {}, { inMemory: true }));
  fs.symlinkSync('rust-format.sh', path.join(repo.root, 'gates/checks/alias.sh'));
  repo.git('add', '.');
  assert.throws(() => withPolicyTree(repo.root, repo.git('write-tree'), () => {}, { inMemory: true }), /catalog entry/);
  repo.git('rm', '-q', '--cached', 'gates/checks/alias.sh');
  fs.rmSync(path.join(repo.root, 'gates/checks/alias.sh'));
  fs.chmodSync(path.join(repo.root, 'gates/checks/rust-format.sh'), 0o644);
  repo.git('add', 'gates/checks/rust-format.sh');
  assert.throws(() => withPolicyTree(repo.root, repo.git('write-tree'), tree => readCatalog(tree), { inMemory: true }), /executable/);
});
