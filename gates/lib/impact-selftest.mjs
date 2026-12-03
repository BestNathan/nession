import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import test from 'node:test';
import {readCatalog, readSuite} from './catalog.mjs';
import {selectImpact} from './impact.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const gates = readCatalog(root).gates;
const byId = new Map(gates.map(g => [g.id, g]));
const required = decisions => decisions.filter(d => d.decision === 'required').map(d => d.id);
const idsFor = paths => required(selectImpact(gates, paths));

// Authenticated Git comparison 241151f..61a2886, Quality run 47049172636.
const tooling4917 = [
  '.github/workflows/e2e-full-classifier-replay.yml',
  '.github/workflows/e2e-full-failure-ingest.yml',
  'scripts/acceptance-executor.mjs', 'scripts/acceptance-intake-predicates.mjs',
  'scripts/acceptance-plan.mjs', 'scripts/e2e-full-applicability.mjs',
  'scripts/e2e-full-failure-ingest.mjs', 'scripts/evidence/full-failure-intake.mjs',
  'scripts/evidence/providers/ci-actions.mjs', 'scripts/issue-lifecycle-reconcile.mjs',
  'scripts/workflow-conventions.mjs',
];
const rust = ['rust-format','rust-clippy','rust-test-unit','rust-test-integration','rust-coverage'];
const web = ['web-eslint','web-typecheck','web-test-unit','web-test-integration','web-coverage'];
test('historical #4917, #4663 and #4533 tooling diffs exclude unrelated heavy Gates', () => {
  const ids = idsFor(tooling4917);
  for (const id of ['evidence-architecture','workflow-conventions','tmux-socket-isolation']) {
    assert.ok(ids.includes(id), id);
  }
  const seal = ['.github/workflows/deploy-seal-gitops-secret.yml',
    'scripts/ci/seal-gitops-secret.mjs','scripts/ci/seal-gitops-secret.test.mjs'];
  assert.ok(idsFor(seal).includes('gitops-seal-required-selftest'));
  for (const diff of [tooling4917, ['.mcp.json'], seal]) {
    assert.deepEqual(idsFor(diff).filter(id => [...rust, ...web].includes(id)), []);
  }
});

test('positive source and build dependencies, own Gate changes and mixed monotonic union', () => {
  for (const [file, expected] of [
    ['crates/nession-agent/src/lib.rs', rust], ['Cargo.toml', rust],
    ['skills/nession/SKILL.md', ['rust-test-unit','rust-clippy']],
    ['README.md', ['rust-test-integration']], ['web/src/App.tsx', web],
    ['crates/nession-protocol/src/lib.rs', ['protocol-codegen-drift','rust-test-unit']],
    ['gates/checks/rust-format.sh', ['rust-format']],
    ['gates/lib/common.sh', [...rust,...web]],
  ]) {
    const selected = idsFor([file]);
    for (const id of expected) assert.ok(selected.includes(id), file + ' needs ' + id);
  }
  assert.ok(!idsFor(['gates/checks/rust-format.sh']).includes('rust-clippy'));
  const left = ['crates/nession-protocol/src/lib.rs'], right = ['web/src/App.tsx'];
  assert.deepEqual(new Set(idsFor([...left, ...right])), new Set([...idsFor(left), ...idsFor(right)]));
});

test('empty, unverified, invalid, loose fallback and hook profiles remain distinguishable', () => {
  const unknown = ['new/unregistered'];
  const checks = [byId.get('rust-format'), byId.get('dev-workspace-commit'),
    {...byId.get('rust-clippy'), mode:'loose'}];
  assert.deepEqual(selectImpact(checks, unknown).map(d => d.reason), ['strict-no-match','always','loose-fallback']);
  assert.deepEqual(required(selectImpact(checks, [])), ['dev-workspace-commit']);
  assert.ok(selectImpact(checks, [], {emptyIntegration:true}).every(d => d.reason === 'empty-integration-policy'));
  assert.ok(selectImpact(checks, null).every(d => d.reason === 'unverified-diff'));
  assert.throws(() => selectImpact(checks, ['../unknown']), /diff path/);
  const commit = readSuite(root, 'pre-commit').map(id => byId.get(id));
  assert.ok(!required(selectImpact(commit, ['web/src/App.tsx'])).includes('web-test-unit'));
});

test('immutable Git policy and exact NUL paths survive partial staging, deletes and renames', t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gate-impact-git-'));
  t.after(() => fs.rmSync(dir, {recursive:true, force:true}));
  const env = {...process.env, GIT_CONFIG_NOSYSTEM:'1', GIT_CONFIG_GLOBAL:os.devNull};
  for (const key of Object.keys(env)) {
    if (/^GIT_(DIR|WORK_TREE|INDEX_FILE|COMMON_DIR|OBJECT_DIRECTORY|ALTERNATE_OBJECT_DIRECTORIES)$/.test(key)) delete env[key];
  }
  const git = (...args) => execFileSync('git', ['-C', dir, ...args], {env, encoding:'utf8'}).trim();
  git('init','-q');
  for (const d of ['checks','suites']) fs.mkdirSync(path.join(dir,'gates',d),{recursive:true});
  const gatePath = 'gates/checks/rust-format.sh';
  fs.copyFileSync(path.join(root,gatePath),path.join(dir,gatePath));
  fs.writeFileSync(path.join(dir,'gates/suites/fixture.gates'), 'rust-format\n');
  const before = 'crates/tab\tand\nspace name.rs', after = 'moved\nfile';
  fs.mkdirSync(path.join(dir,'crates'));
  fs.writeFileSync(path.join(dir,before), 'content');
  git('add','.');
  const base = git('write-tree');
  git('mv',before,after);
  const head = git('write-tree');
  fs.writeFileSync(path.join(dir,gatePath), 'invalid unstaged policy');
  // Child process isolates exported hook/index variables in this fixture.
  const run = (args) => execFileSync(process.execPath, [path.join(root,'gates/impact'),...args],
    {cwd:dir,env,encoding:'utf8',stdio:['ignore','pipe','pipe']});
  const options = ['--suite','fixture','--base',base,'--head',head];
  // The source repository is distinct from the executable's trusted checkout.
  const parsed = JSON.parse(run([...options,'--candidate']));
  assert.deepEqual(parsed.decisions[0].matchedPaths, [before]);
  assert.equal(parsed.diff.pathCount, 2);
  assert.deepEqual(JSON.parse(run([...options,'--candidate'])), parsed);
  assert.throws(() => run(['--suite','fixture','--candidate','--base','invalid','--head',head]));
  assert.equal(JSON.parse(run(['--staged','--suite','fixture'])).policySha, head);
  // Replay the actual compatibility router against that same staged policy.
  for (const relative of ['gates/route','gates/lib/impact.mjs','gates/lib/catalog.mjs',
    'gates/lib/compare-hook.mjs','scripts/lib/git-diff-base.sh']) {
    fs.mkdirSync(path.dirname(path.join(dir,relative)),{recursive:true});
    fs.copyFileSync(path.join(root,relative),path.join(dir,relative));
  }
  for (const stage of ['pre-commit','pre-push']) {
    fs.writeFileSync(path.join(dir,'gates/suites',stage+'.gates'),
      stage === 'pre-commit' ? 'dev-workspace-commit\nrust-format\n' : 'dev-workspace-push\nrust-clippy\n');
  }
  for (const id of ['dev-workspace-commit','dev-workspace-push','rust-clippy']) {
    fs.copyFileSync(path.join(root,'gates/checks',id+'.sh'),path.join(dir,'gates/checks',id+'.sh'));
  }
  git('add','gates/suites','gates/checks/dev-workspace-*','gates/checks/rust-clippy.sh');
  const snapshot = git('write-tree');
  const baseCommit = git('-c','user.name=Fixture','-c','user.email=f@example.invalid','commit-tree',base,'-m','base');
  git('update-ref','HEAD',baseCommit);
  const compare = (stage,input) => JSON.parse(execFileSync('bash',['gates/route',stage,'--compare'],
    {cwd:dir,env,input,encoding:'utf8',stdio:['pipe','pipe','pipe']}));
  const staged = compare('pre-commit','');
  assert.equal(staged.plans[0].policySha,snapshot);
  assert.ok(staged.atomic.includes('rust-format'));
  const source = git('-c','user.name=Fixture','-c','user.email=f@example.invalid',
    'commit-tree',snapshot,'-p',baseCommit,'-m','push');
  const push = compare('pre-push', 'refs/heads/local ' + source + ' refs/heads/remote ' + baseCommit + '\n');
  assert.ok(push.atomic.includes('rust-clippy'));
  assert.equal(push.plans[0].policySha,source);
  const unknownBase = '1'.repeat(40);
  const fallback = compare('pre-push', 'refs/heads/local ' + source + ' refs/heads/remote ' + unknownBase + '\n');
  assert.equal(fallback.status,'unverified-diff');
  assert.equal(fallback.fallback,'full-suite');
  assert.deepEqual(fallback.legacy,['dev-workspace-push','rust-clippy']);
  assert.equal(fallback.plans, undefined);
  git('add', gatePath);
  assert.throws(() => run(['--staged','--suite','fixture']));
});
