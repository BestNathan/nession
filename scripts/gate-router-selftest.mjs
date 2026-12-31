import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { readCatalog, readSuite } from '../gates/lib/catalog.mjs';
import { selectImpact } from '../gates/lib/impact.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'gate-router-'));
const repo = path.join(temp, 'repo');
const hookTmp = path.join(temp, 'hook-tmp');
const capture = path.join(temp, 'executions.jsonl');
fs.mkdirSync(hookTmp);
const env = {
  ...process.env,
  GATE_ROUTER_CAPTURE: capture,
  GIT_CONFIG_GLOBAL: os.devNull,
  GIT_CONFIG_NOSYSTEM: '1',
};
for (const key of Object.keys(env)) {
  if (key.startsWith('GIT_') && !key.startsWith('GIT_CONFIG_')) delete env[key];
  if (key.startsWith('NESSION_PRE_COMMIT') || key === 'NESSION_INDEX_TREE') delete env[key];
  if (['CARGO_INCREMENTAL', 'CI', 'NESSION_GATE_SCOPE_FILE', 'NESSION_GATE_SCOPE_TREE', 'NESSION_GATE_SCOPE_MODE'].includes(key)) delete env[key];
}
const git = (...args) => execFileSync('git', args, {cwd: repo, env, encoding: 'utf8'}).trim();
const write = (relative, value) => {
  const file = path.join(repo, relative);
  fs.mkdirSync(path.dirname(file), {recursive: true});
  fs.writeFileSync(file, value);
};

function hook(stage, input = '', overrides = {}, cwd = repo) {
  fs.rmSync(capture, {force: true});
  const result = spawnSync('bash', ['.githooks/' + stage], {
    cwd, env: {...env, TMPDIR: hookTmp, ...overrides}, input, encoding: 'utf8', timeout: 30000,
  });
  assert.ifError(result.error);
  const runs = fs.existsSync(capture) ? fs.readFileSync(capture, 'utf8').trim().split('\n').map(line => JSON.parse(line)) : [];
  return {runs, ids: runs.flatMap(r => r.ids), status: result.status, log: result.stdout + result.stderr};
}

const pushLine = (base, head, source = head, remote = 'refs/heads/main') => [source, head, remote, base].join(' ') + '\n';
function selected(result, yes, no = []) {
  assert.equal(result.status, 0, result.log);
  for (const id of yes) assert.ok(result.ids.includes(id), 'missing ' + id + ' in ' + result.ids);
  for (const id of no) assert.ok(!result.ids.includes(id), 'unexpected ' + id + ' in ' + result.ids);
}
function commit(subject) {
  git('add', '-A');
  git('commit', '-qm', subject);
  return git('rev-parse', 'HEAD');
}

try {
  fs.mkdirSync(repo);
  for (const file of ['.githooks', '.gitignore', 'gates/checks', 'gates/suites', 'gates/route', 'gates/lib/catalog.mjs',
    'gates/lib/impact.mjs', 'gates/lib/hook-impact.mjs', 'gates/lib/scope.mjs', 'gates/lib/scope-rust.mjs',
    'gates/lib/scope-web.mjs', 'gates/lib/scope-e2e.mjs', 'scripts/e2e-full-applicability.mjs',
    'scripts/lib/git-diff-base.sh', 'scripts/check-dev-workspace.sh']) {
    fs.cpSync(path.join(root, file), path.join(repo, file), {recursive: true});
  }
  // Capture actual selection, execution cwd/SHA, and reused target marker
  // without invoking real compilers here. The staged-index fixture below
  // exercises the full runner.
  write('gates/run', `#!/usr/bin/env node
const { appendFileSync, existsSync, readFileSync, writeFileSync } = require('node:fs');
const { execFileSync } = require('node:child_process');
const isWorkspace = process.argv.includes('dev-workspace-push') || process.argv.includes('dev-workspace-commit');
if (process.env.FIXTURE_FAIL_WORKSPACE && isWorkspace) {
  process.exit(Number(process.env.FIXTURE_FAIL_WORKSPACE));
}
if (!isWorkspace) {
  if (process.env.FIXTURE_MOVE_REF) {
    execFileSync('git', ['-C', process.env.FIXTURE_PUSH_REPO, 'update-ref', process.env.FIXTURE_MOVE_REF, process.env.FIXTURE_NEW_OBJECT]);
  }
  if (process.env.FIXTURE_CHANGE_INDEX) {
    execFileSync('git', ['update-index', '--force-remove', 'fixture-marker']);
  }
  if (process.env.FIXTURE_MUTATE_TRACKED) {
    writeFileSync('fixture-marker', 'concurrently-mutated');
  }
  if (process.env.FIXTURE_CREATE_UNTRACKED) {
    writeFileSync('concurrent-untracked.txt', 'surprise');
  }
  if (process.env.FIXTURE_CREATE_FORBIDDEN_IGNORED) {
    writeFileSync('.env', 'CONCURRENT=1\\n');
  }
  if (process.env.FIXTURE_MOVE_HEAD) {
    execFileSync('git', ['reset', '--soft', process.env.FIXTURE_MOVE_HEAD]);
  }
}
const targetMarker = existsSync('target/reuse-marker') ? readFileSync('target/reuse-marker', 'utf8') : null;
const scopeFile = process.env.NESSION_GATE_SCOPE_FILE ?? null;
const scopeContent = scopeFile && existsSync(scopeFile) ? JSON.parse(readFileSync(scopeFile, 'utf8')) : null;
appendFileSync(process.env.GATE_ROUTER_CAPTURE, JSON.stringify({ ids: process.argv.slice(2),
  cwd: process.cwd(), head: execFileSync('git', ['rev-parse', 'HEAD'], {encoding:'utf8'}).trim(),
  marker: readFileSync('fixture-marker','utf8'), targetMarker,
  cargoIncremental: process.env.CARGO_INCREMENTAL ?? null,
  rustcWrapper: process.env.RUSTC_WRAPPER ?? null,
  scopeFile, scopeContent, scopeTree: process.env.NESSION_GATE_SCOPE_TREE ?? null, scopeModeEnv: process.env.NESSION_GATE_SCOPE_MODE ?? null }) + '\\n');
if (!isWorkspace && process.env.FIXTURE_FAIL_CONTENT) {
  process.exit(Number(process.env.FIXTURE_FAIL_CONTENT));
}
`);
  fs.chmodSync(path.join(repo, 'gates/run'), 0o755);
  write('fixture-marker', 'baseline');
  git('init', '-q', '-b', 'main');
  git('config', 'user.name', 'Gate fixture');
  git('config', 'user.email', 'gate-fixture@example.invalid');
  git('config', 'core.hooksPath', os.devNull);
  git('config', 'diff.renames', 'true');
  const realRepo = fs.realpathSync(repo);

  // Some scenarios mutate existing production definitions. Start each case
  // independently at the same committed source and build its own Git diff.
  const base = commit('baseline');
  const scenarios = [
    ['README.md', ['instruction-contract'], ['instruction-contract'], ['rust-test-unit']],
    ['docs/AGENTS.md', ['instruction-contract'], ['instruction-contract']],
    ['crates/nession-agent/src/lib.rs', ['rust-format', 'test-isolation', 'tmux-socket-isolation', 'protocol-integrity'], ['rust-clippy', 'rust-test-unit']],
    ['web/src/App.tsx', ['web-eslint', 'design-system-fast'], ['web-typecheck', 'web-test-unit']],
    ['scripts/protocol-gate.mjs', ['protocol-integrity'], ['protocol-integrity', 'protocol-integrity-selftest'], ['protocol-codegen-drift']],
    ['gates/checks/tmux-socket-isolation.sh', ['tmux-socket-isolation'], ['gate-runtime-contract', 'gate-router-contract']],
    ['scripts/check-test-isolation.sh', ['test-isolation'], ['test-isolation-selftest']],
    ['scripts/server-handler-concurrency-selftest.mjs', [], ['server-handler-concurrency-selftest'], ['server-handler-locality']],
    ['scripts/check-dev-workspace.sh', [], ['dev-workspace-selftest']],
    ['scripts/filtered-test.sh', [], ['rust-test-unit'], ['rust-clippy', 'web-test-unit']],
    ['scripts/filtered-web-test.sh', [], ['web-test-unit'], ['rust-test-unit', 'web-typecheck']],
    ['gates/route', ['rust-format', 'web-eslint'], ['gate-runtime-contract', 'gate-router-contract', 'pre-push-diff-base-selftest']],
  ];
  for (const [file, preCommit, prePush, excluded = []] of scenarios) {
    git('reset', '--hard', base);
    fs.mkdirSync(path.dirname(path.join(repo, file)), {recursive: true});
    fs.appendFileSync(path.join(repo, file), '\n# fixture edit\n');
    git('add', '--', file);
    selected(hook('pre-commit'), ['dev-workspace-commit', ...preCommit], ['rust-clippy', 'rust-test-unit', 'web-test-unit']);
    const head = commit(file);
    const pushed = hook('pre-push', pushLine(base, head));
    selected(pushed, ['dev-workspace-push', ...prePush],
      [...excluded, 'rust-test-integration', 'web-coverage', 'design-system-full']);
    for (const run of pushed.runs) {
      assert.equal(run.cwd, realRepo, 'pre-push must execute directly in the current worktree');
    }
  }

  // Direct execution in current worktree: reuse target/ build outputs, never
  // create temporary nession-push-* clones, and reject dirty worktrees before
  // running content Gates.
  git('reset', '--hard', base);
  write('fixture-marker', 'rust revision');
  write('crates/demo/src/main.rs', 'fn main() {}');
  const rust = commit('rust revision');
  git('reset', '--hard', base);
  write('fixture-marker', 'web revision');
  write('web/src/App.tsx', 'export default 0');
  const web = commit('web revision');
  git('reset', '--hard', rust);
  write('target/reuse-marker', 'incremental-target-ok');
  write('web/node_modules/pkg/index.js', 'module.exports = 1;\n');
  const directPush = hook('pre-push', pushLine(base, rust, 'HEAD'));
  selected(directPush, ['dev-workspace-push', 'rust-clippy', 'rust-test-unit'], ['web-test-unit']);
  assert.equal(directPush.runs.length, 2);
  assert.equal(directPush.runs[0].cwd, realRepo);
  assert.equal(directPush.runs[0].cargoIncremental, null, 'workspace gate should not force CARGO_INCREMENTAL');
  assert.equal(directPush.runs[1].cwd, realRepo, 'content Gates must run directly in current worktree');
  assert.equal(directPush.runs[1].cargoIncremental, null, 'local pre-push must preserve incremental Cargo compilation');
  assert.equal(directPush.runs[1].targetMarker, 'incremental-target-ok', 'pre-push must reuse existing target/ build outputs');
  const pushClones = fs.readdirSync(hookTmp).filter(name => name.startsWith('nession-push-'));
  assert.deepEqual(pushClones, [], 'pre-push must not create temporary clone directories');

  // Explicit caller CARGO_INCREMENTAL overrides and CI default + RUSTC_WRAPPER="" stay preserved.
  const explicitInc = hook('pre-push', pushLine(base, rust, 'HEAD'), {CARGO_INCREMENTAL: '1'});
  selected(explicitInc, ['dev-workspace-push', 'rust-clippy', 'rust-test-unit']);
  assert.equal(explicitInc.runs[1].cargoIncremental, '1', 'pre-push must respect explicit caller CARGO_INCREMENTAL=1');
  const ciWrapper = hook('pre-push', pushLine(base, rust, 'HEAD'), {CI: 'true', RUSTC_WRAPPER: ''});
  selected(ciWrapper, ['dev-workspace-push', 'rust-clippy', 'rust-test-unit']);
  assert.equal(ciWrapper.runs[1].rustcWrapper, '', 'pre-push must leave CI RUSTC_WRAPPER="" unchanged');
  assert.equal(ciWrapper.runs[1].cargoIncremental, '0', 'CI pre-push defaults CARGO_INCREMENTAL=0 even with empty RUSTC_WRAPPER');

  // Gate failure propagates exit 1 cleanly when the worktree remains clean.
  const failedContent = hook('pre-push', pushLine(base, rust, 'HEAD'), {FIXTURE_FAIL_CONTENT: '1'});
  assert.equal(failedContent.status, 1, 'content Gate failure must return exit 1');
  assert.equal(failedContent.runs.length, 2);

  // First gate failure stops immediately without running content Gates.
  const failedWorkspace = hook('pre-push', pushLine(base, rust, 'HEAD'), {FIXTURE_FAIL_WORKSPACE: '1'});
  assert.equal(failedWorkspace.status, 1);
  assert.equal(failedWorkspace.runs.length, 0, 'workspace gate failure must stop before content Gates');

  // Non-HEAD, multi-source, and deletion pushes are explicitly rejected.
  const rustRef = 'refs/heads/rust', webRef = 'refs/heads/web', alias = 'refs/heads/alias';
  git('update-ref', rustRef, rust);
  git('update-ref', webRef, web);
  git('update-ref', alias, rust);
  const nonHead = hook('pre-push', pushLine(base, web, webRef, webRef));
  assert.equal(nonHead.status, 2, 'non-HEAD push must be rejected');
  assert.match(nonHead.log, /Unsupported non-HEAD push/);
  assert.equal(nonHead.runs.length, 0);

  const multiSource = hook('pre-push', pushLine(base, rust, rustRef, rustRef) + pushLine(base, web, webRef, webRef));
  assert.equal(multiSource.status, 2, 'multi-source push must be rejected');
  assert.match(multiSource.log, /Unsupported multi-source push/);
  assert.equal(multiSource.runs.length, 0);

  const deletion = hook('pre-push', pushLine(base, '0'.repeat(base.length), '(delete)'));
  assert.equal(deletion.status, 2, 'ref deletion push must be rejected');
  assert.match(deletion.log, /Unsupported pre-push ref deletion/);
  assert.equal(deletion.runs.length, 0);

  // Concurrent mutations during pre-push must fail closed (exit 2).
  const move = (ref, oid) => ({FIXTURE_PUSH_REPO: repo, FIXTURE_MOVE_REF: ref, FIXTURE_NEW_OBJECT: oid});
  const sameHeadRecords = pushLine(base, rust, rustRef, rustRef) + pushLine(base, rust, alias, alias);
  const moved = hook('pre-push', sameHeadRecords, move(alias, web));
  assert.equal(moved.status, 2, 'an alias advanced during content verification must block the push');
  assert.match(moved.log, /Push source changed or disappeared/);
  const stale = hook('pre-push', sameHeadRecords);
  assert.equal(stale.status, 2, 'an advertised named ref already pointing elsewhere must block before execution');
  assert.equal(stale.runs.length, 0);
  git('update-ref', '-d', alias);
  assert.equal(hook('pre-push', sameHeadRecords).status, 2, 'a missing named ref cannot be treated as its dangling SHA');

  git('tag', '-a', 'checked-tag', rust, '-m', 'original');
  git('tag', '-a', 'other-tag', rust, '-m', 'different tag at the same commit');
  const tag = git('rev-parse', 'refs/tags/checked-tag');
  const tagRecords = pushLine(base, tag, 'refs/tags/checked-tag', 'refs/tags/published');
  const tagged = hook('pre-push', tagRecords);
  selected(tagged, ['rust-test-unit']);
  assert.equal(tagged.runs.at(-1).head, rust);
  assert.equal(hook('pre-push', tagRecords, move('refs/tags/checked-tag', git('rev-parse', 'other-tag'))).status, 2,
    'replacing an annotated tag with another tag at the same commit must invalidate the push');

  // Tracked edit, untracked file, unauthorized ignored file, index edit, and HEAD move during pre-push.
  const mutatedTracked = hook('pre-push', pushLine(base, rust, 'HEAD'), {FIXTURE_MUTATE_TRACKED: '1'});
  assert.equal(mutatedTracked.status, 2, 'concurrent tracked file edit must fail closed');
  assert.match(mutatedTracked.log, /post-check/);
  git('checkout', '--', 'fixture-marker');

  const createdUntracked = hook('pre-push', pushLine(base, rust, 'HEAD'), {FIXTURE_CREATE_UNTRACKED: '1'});
  assert.equal(createdUntracked.status, 2, 'concurrent untracked file creation must fail closed');
  assert.ok(fs.existsSync(path.join(repo, 'concurrent-untracked.txt')), 'hook must never delete user files');
  fs.rmSync(path.join(repo, 'concurrent-untracked.txt'));

  const createdForbiddenIgnored = hook('pre-push', pushLine(base, rust, 'HEAD'), {FIXTURE_CREATE_FORBIDDEN_IGNORED: '1'});
  assert.equal(createdForbiddenIgnored.status, 2, 'concurrent unauthorized ignored file must fail closed');
  fs.rmSync(path.join(repo, '.env'));

  const movedHead = hook('pre-push', pushLine(base, rust, 'HEAD'), {FIXTURE_MOVE_HEAD: base});
  assert.equal(movedHead.status, 2, 'concurrent HEAD change must fail closed');
  git('reset', '--hard', rust);

  // Multi-ref push pointing to the same current HEAD computes the Gate union once in suite order.
  write('web/src/App.tsx', 'export default 0');
  const combined = commit('both sources');
  git('update-ref', alias, combined);
  const union = hook('pre-push', pushLine(rust, combined, 'HEAD') + pushLine(web, combined, alias, alias));
  selected(union, ['rust-clippy', 'web-test-unit']);
  assert.equal(union.runs.length, 2, 'same source must execute its selected Gate union exactly once');
  const ordered = readSuite(root, 'pre-push').filter(id => union.runs[1].ids.includes(id));
  assert.deepEqual(union.runs[1].ids, ordered, 'multi-ref union must preserve suite order');

  // Linked worktree direct execution check.
  const linked = path.join(temp, 'linked-worktree');
  git('worktree', 'add', '-q', '-b', 'fix/linked-direct', linked, rust);
  write('../linked-worktree/target/reuse-marker', 'linked-target-ok');
  const linkedPush = hook('pre-push', pushLine(base, rust, 'refs/heads/fix/linked-direct'), {}, linked);
  selected(linkedPush, ['dev-workspace-push', 'rust-clippy', 'rust-test-unit']);
  assert.equal(linkedPush.runs[1].cwd, fs.realpathSync(linked));
  assert.equal(linkedPush.runs[1].cargoIncremental, null, 'local linked worktree pre-push must preserve incremental Cargo compilation');
  assert.equal(linkedPush.runs[1].targetMarker, 'linked-target-ok');
  git('worktree', 'remove', '--force', linked);

  // Missing remote object cannot be interpreted as an empty diff. Malformed
  // ref input or an unreadable source cannot prove a push and must block it.
  git('reset', '--hard', rust);
  const missing = '1'.repeat(base.length);
  const full = hook('pre-push', pushLine(missing, rust));
  selected(full, readSuite(root, 'pre-push'));
  assert.match(full.log, /Unverified push diff/);
  assert.equal(hook('pre-push', pushLine(base, missing)).status, 2);
  assert.equal(hook('pre-push', pushLine(base, rust), {FIXTURE_CHANGE_INDEX: '1'}).status, 2,
    'a Gate that changes the source index invalidates its source proof');
  git('reset', '--hard', rust);
  assert.equal(hook('pre-push', 'malformed ref update\n').status, 2);
  assert.equal(hook('pre-commit', '', {GIT_INDEX_FILE: temp}).status, 2);

  // New stacked branch starts at the first parent's tip. Repeating the
  // parent's Rust work on its Web-only child would violate branch-local scope.
  git('reset', '--hard', rust);
  git('checkout', '-qb', 'stacked');
  write('web/src/child.tsx', 'export default 1');
  const child = commit('stacked child');
  selected(hook('pre-push', pushLine('0'.repeat(base.length), child, 'refs/heads/stacked')),
    ['web-test-unit'], ['rust-test-unit']);

  // A regular filename can contain whitespace and newlines. Git must return
  // both sides of its rename, even when the destination has no Rust ownership.
  git('reset', '--hard', base);
  const before = 'crates/demo/tabs\tand\nspaces.rs', after = 'moved\nfile';
  write(before, 'the same bytes\n');
  const renameBase = commit('old owner');
  git('mv', before, after);
  selected(hook('pre-commit'), ['rust-format', 'test-isolation']);
  const renamed = commit('renamed');
  selected(hook('pre-push', pushLine(renameBase, renamed)), ['rust-clippy', 'rust-test-unit']);

  // A broken diff implementation with rename detection enabled must fail
  // the deletion assertion. Make the mutation part of this fixture baseline
  // so shared-runtime edits themselves do not select every Gate.
  git('reset', '--hard', renameBase);
  const analyzer = 'gates/lib/impact.mjs';
  const original = fs.readFileSync(path.join(repo, analyzer), 'utf8');
  assert.ok(original.includes("'--no-renames'"));
  write(analyzer, original.replace("'--no-renames',", ''));
  const badBase = commit('mutated diff acquisition');
  git('mv', before, after);
  assert.throws(() => selected(hook('pre-commit'), ['rust-format']), /missing rust-format/);
  const badRename = commit('rename with broken analyzer');
  assert.throws(() => selected(hook('pre-push', pushLine(badBase, badRename)), ['rust-clippy']), /missing rust-clippy/);

  // Negative registration, actual hook suite and declaration data.
  git('reset', '--hard', base);
  write('gates/suites/pre-push.gates', 'dev-workspace-push\nunregistered-gate\n');
  const invalid = commit('invalid suite');
  assert.equal(hook('pre-push', pushLine(base, invalid)).status, 2);
  const suite = 'gates/suites/pre-push.gates';
  for (const [id, owner] of [['protocol-integrity-selftest', 'scripts/protocol-gate.mjs'],
    ['gate-router-contract', 'gates/route']]) {
    git('reset', '--hard', base);
    const fullSuite = fs.readFileSync(path.join(repo, suite), 'utf8');
    write(suite, fullSuite.replace('\n' + id + '\n', '\n'));
    const narrow = commit('drop ' + id);
    fs.appendFileSync(path.join(repo, owner), '\n# fixture\n');
    const changed = commit('change owner');
    assert.throws(() => selected(hook('pre-push', pushLine(narrow, changed)), [id]), /missing/);
  }

  const instruction = readCatalog(root).gates.find(gate => gate.id === 'instruction-contract');
  for (const file of ['AGENTS.md', 'some/deep/CLAUDE.md', '.agents/skills', '.claude/skills/added/SKILL.md']) {
    assert.equal(selectImpact([instruction], [file])[0].reason, 'input-match');
    assert.equal(selectImpact([{...instruction, inputs: []}], [file])[0].reason, 'loose-fallback');
  }

  // #5777 SC-01: pre-push passes a sealed NESSION_GATE_SCOPE_FILE bound to HEAD,
  // honors NESSION_GATE_SCOPE_MODE=full, and fails closed on unverified base.
  git('reset', '--hard', base);
  write('docs/scope-check.md', '# scope check\n');
  const scopeHead = commit('scope check');
  const scopedPush = hook('pre-push', pushLine(base, scopeHead));
  assert.equal(scopedPush.status, 0, scopedPush.log);
  const contentRun = scopedPush.runs.find(r => !r.ids.includes('dev-workspace-push'));
  assert.ok(contentRun?.scopeFile, 'pre-push must pass NESSION_GATE_SCOPE_FILE');
  assert.equal(contentRun.scopeContent?.kind, 'nession.gate-scope.v1');
  assert.equal(contentRun.scopeContent?.head, scopeHead);
  assert.equal(contentRun.scopeContent?.mode, 'scoped');
  assert.match(contentRun.scopeContent?.scopeDigest ?? '', /^[a-f0-9]{64}$/);
  assert.equal(fs.existsSync(contentRun.scopeFile), false, 'temp scope file must be cleaned up after pre-push');

  const forcedFull = hook('pre-push', pushLine(base, scopeHead), { NESSION_GATE_SCOPE_MODE: 'full' });
  assert.equal(forcedFull.status, 0, forcedFull.log);
  const fullRun = forcedFull.runs.find(r => !r.ids.includes('dev-workspace-push'));
  assert.equal(fullRun?.scopeContent?.mode, 'full');
  assert.equal(fullRun?.scopeContent?.reason, 'env-override-full');

  const unverifiedPush = hook('pre-push', pushLine('f'.repeat(40), scopeHead));
  assert.equal(unverifiedPush.status, 0, unverifiedPush.log);
  const unverifiedRun = unverifiedPush.runs.find(r => !r.ids.includes('dev-workspace-push'));
  assert.equal(unverifiedRun?.scopeContent?.mode, 'full');
  assert.equal(unverifiedRun?.scopeContent?.reason, 'unverified-diff');

  verifyPreCommitScopeAndCargo(base, rust); console.log('Hook routing passed for clean-worktree direct execution, target reuse, non-HEAD/multi-source/deletion rejection, concurrent mutations, stacked branch, NUL paths, scope binding and suite mutations');
} finally {
  fs.rmSync(temp, {recursive:true, force:true});
}

execFileSync(process.execPath, [path.join(root, 'scripts/gate-staged-snapshot-selftest.mjs')], {
  cwd: root, env, stdio: 'inherit', timeout: 180000,
});

function verifyPreCommitScopeAndCargo(base, rust) {
  // #5836 SC-04: explicit local 0 and CI override 1 overrides remain honored.
  git('reset', '--hard', rust);
  const explicitZero = hook('pre-push', pushLine(base, rust, 'HEAD'), {CARGO_INCREMENTAL: '0'});
  selected(explicitZero, ['dev-workspace-push', 'rust-clippy', 'rust-test-unit']);
  assert.equal(explicitZero.runs[1].cargoIncremental, '0', 'pre-push must respect explicit caller CARGO_INCREMENTAL=0');
  const ciOverride = hook('pre-push', pushLine(base, rust, 'HEAD'), {CI: 'true', CARGO_INCREMENTAL: '1'});
  selected(ciOverride, ['dev-workspace-push', 'rust-clippy', 'rust-test-unit']);
  assert.equal(ciOverride.runs[1].cargoIncremental, '1', 'CI pre-push must respect explicit caller CARGO_INCREMENTAL=1');

  // #5836 SC-01: pre-commit passes a sealed NESSION_GATE_SCOPE_FILE + NESSION_GATE_SCOPE_TREE
  // bound to the pinned staged tree so web-eslint scopes to staged changed files.
  git('reset', '--hard', base);
  write('web/src/App.tsx', 'export default 42;\n');
  git('add', 'web/src/App.tsx');
  const stagedTree = git('write-tree');
  const scopedCommit = hook('pre-commit');
  selected(scopedCommit, ['dev-workspace-commit', 'web-eslint']);
  const commitContent = scopedCommit.runs.find(r => !r.ids.includes('dev-workspace-commit'));
  assert.ok(commitContent?.scopeFile, 'pre-commit must pass NESSION_GATE_SCOPE_FILE');
  assert.equal(commitContent.scopeTree, stagedTree, 'pre-commit must pass NESSION_GATE_SCOPE_TREE matching write-tree');
  assert.equal(commitContent.scopeContent?.kind, 'nession.gate-scope.v1');
  assert.equal(commitContent.scopeContent?.head, stagedTree);
  assert.equal(commitContent.scopeContent?.mode, 'scoped');
  assert.equal(commitContent.scopeContent?.domains?.web?.eslintMode, 'scoped');
  assert.ok(commitContent.scopeContent?.domains?.web?.eslintFiles?.includes('src/App.tsx'));
  assert.match(commitContent.scopeContent?.scopeDigest ?? '', /^[a-f0-9]{64}$/);
  assert.equal(fs.existsSync(commitContent.scopeFile), false, 'temp scope file must be cleaned up after pre-commit');

  const fullCommit = hook('pre-commit', '', { NESSION_GATE_SCOPE_MODE: 'full' });
  selected(fullCommit, ['dev-workspace-commit', 'web-eslint']);
  const fullCommitContent = fullCommit.runs.find(r => !r.ids.includes('dev-workspace-commit'));
  assert.equal(fullCommitContent?.scopeContent?.mode, 'full');
  assert.equal(fullCommitContent?.scopeContent?.reason, 'env-override-full');
}
