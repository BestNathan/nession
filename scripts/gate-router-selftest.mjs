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
const capture = path.join(temp, 'executions.jsonl');
const env = {...process.env, GATE_ROUTER_CAPTURE: capture, GIT_CONFIG_GLOBAL: os.devNull, GIT_CONFIG_NOSYSTEM: '1'};
for (const key of Object.keys(env)) {
  if (key.startsWith('GIT_') && !key.startsWith('GIT_CONFIG_')) delete env[key];
  if (key.startsWith('NESSION_PRE_COMMIT') || key === 'NESSION_INDEX_TREE') delete env[key];
  if (key === 'NSESSION_BUILD_CACHE_COMMON_DIR' || key === 'CARGO_INCREMENTAL' || key === 'CARGO_TARGET_DIR') delete env[key];
}
const git = (...args) => execFileSync('git', args, {cwd: repo, env, encoding: 'utf8'}).trim();
const write = (relative, value) => {
  const file = path.join(repo, relative);
  fs.mkdirSync(path.dirname(file), {recursive: true});
  fs.writeFileSync(file, value);
};

function hook(stage, input = '', overrides = {}) {
  fs.rmSync(capture, {force: true});
  const result = spawnSync('bash', ['.githooks/' + stage], {
    cwd: repo, env: {...env, ...overrides}, input, encoding: 'utf8', timeout: 30000,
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
  for (const file of ['.githooks', 'gates/checks', 'gates/suites', 'gates/route', 'gates/lib/catalog.mjs',
    'gates/lib/impact.mjs', 'gates/lib/hook-impact.mjs', 'scripts/lib/git-diff-base.sh']) {
    fs.cpSync(path.join(root, file), path.join(repo, file), {recursive: true});
  }
  // Capture actual selection and execution cwd/SHA without invoking real
  // compilers here. The staged-index fixture below exercises the full runner.
  write('gates/run', `#!/usr/bin/env node
const { appendFileSync, readFileSync } = require('node:fs');
const { execFileSync } = require('node:child_process');
if (process.env.FIXTURE_MOVE_REF && !process.argv.includes('dev-workspace-push')) {
  execFileSync('git', ['-C', process.env.FIXTURE_PUSH_REPO, 'update-ref', process.env.FIXTURE_MOVE_REF, process.env.FIXTURE_NEW_OBJECT]);
}
if (process.env.FIXTURE_CHANGE_INDEX && !process.argv.includes('dev-workspace-push')) {
  execFileSync('git', ['update-index', '--force-remove', 'fixture-marker']);
}
appendFileSync(process.env.GATE_ROUTER_CAPTURE, JSON.stringify({ ids: process.argv.slice(2),
  cwd: process.cwd(), head: execFileSync('git', ['rev-parse', 'HEAD'], {encoding:'utf8'}).trim(),
  marker: readFileSync('fixture-marker','utf8'),
  cacheCommonDir: process.env.NSESSION_BUILD_CACHE_COMMON_DIR ?? null,
  cargoIncremental: process.env.CARGO_INCREMENTAL ?? null,
  cargoTargetDir: process.env.CARGO_TARGET_DIR ?? null }) + '\\n');
`);
  fs.chmodSync(path.join(repo, 'gates/run'), 0o755);
  write('fixture-marker', 'baseline');
  git('init', '-q', '-b', 'main');
  git('config', 'user.name', 'Gate fixture');
  git('config', 'user.email', 'gate-fixture@example.invalid');
  git('config', 'core.hooksPath', os.devNull);
  git('config', 'diff.renames', 'true');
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
    selected(hook('pre-push', pushLine(base, head)), ['dev-workspace-push', ...prePush],
      [...excluded, 'rust-test-integration', 'web-coverage', 'design-system-full']);
  }

  // Source identity and union: the two proposed commits differ from HEAD,
  // from the unstaged marker, and from each other. Duplicate refs test a SHA once.
  git('reset', '--hard', base);
  write('fixture-marker', 'rust revision');
  write('crates/demo/src/main.rs', 'fn main() {}');
  const rust = commit('rust revision');
  git('reset', '--hard', base);
  write('fixture-marker', 'web revision');
  write('web/src/App.tsx', 'export default 0');
  const web = commit('web revision');
  git('reset', '--hard', base);
  write('fixture-marker', 'unstaged');
  const rustRef = 'refs/heads/rust', webRef = 'refs/heads/web', alias = 'refs/heads/alias';
  git('update-ref', rustRef, rust);
  git('update-ref', webRef, web);
  git('update-ref', alias, rust);
  const records = pushLine(base, rust, rustRef, rustRef) + pushLine(base, web, webRef, webRef) +
    pushLine(base, rust, alias, alias);
  const multi = hook('pre-push', records);
  selected(multi, ['rust-clippy', 'rust-test-unit', 'web-typecheck', 'web-test-unit']);
  assert.equal(multi.runs.length, 3);
  assert.deepEqual(multi.runs[0].ids, ['dev-workspace-push']);
  assert.equal(multi.runs[0].marker, 'unstaged');
  assert.deepEqual(multi.runs.slice(1).map(run => [run.head,run.marker]), [[rust, 'rust revision'], [web, 'web revision']]);
  for (const run of multi.runs.slice(1)) assert.notEqual(run.cwd, multi.runs[0].cwd);
  assert.ok(!multi.runs[1].ids.includes('web-test-unit') && !multi.runs[2].ids.includes('rust-test-unit'));

  // Ephemeral pre-push snapshots must inherit the repository's canonical Git
  // common dir for sccache scope sharing, disable incremental compilation by
  // default inside the disposable snapshot only, and never share CARGO_TARGET_DIR.
  const expectedCommonDir = fs.realpathSync(path.join(repo, '.git'));
  assert.equal(multi.runs[0].cacheCommonDir, null, 'workspace gate should not mutate normal worktree cache common dir');
  assert.equal(multi.runs[0].cargoIncremental, null, 'workspace gate should not force CARGO_INCREMENTAL=0 on normal worktrees');
  for (const run of multi.runs.slice(1)) {
    assert.equal(run.cacheCommonDir, expectedCommonDir, 'pre-push snapshot must inherit canonical repo git common dir');
    assert.equal(run.cargoIncremental, '0', 'pre-push one-shot snapshot must disable Cargo incremental compilation by default');
    assert.equal(run.cargoTargetDir, null, 'pre-push snapshot must keep its own isolated Cargo target directory');
  }
  const explicitInc = hook('pre-push', pushLine(base, rust), {CARGO_INCREMENTAL: '1'});
  selected(explicitInc, ['rust-clippy', 'rust-test-unit']);
  assert.equal(explicitInc.runs[1].cargoIncremental, '1', 'pre-push snapshot must respect explicit caller CARGO_INCREMENTAL override');

  // Linked worktrees must propagate the exact same repository common dir to
  // their pre-push snapshots as the main worktree.
  const linked = path.join(temp, 'linked-worktree');
  git('worktree', 'add', '-q', '--detach', linked, rust);
  fs.rmSync(capture, {force: true});
  const linkedPush = spawnSync('bash', ['.githooks/pre-push'], {
    cwd: linked, env, input: pushLine(base, rust), encoding: 'utf8', timeout: 30000,
  });
  assert.ifError(linkedPush.error);
  assert.equal(linkedPush.status, 0, linkedPush.stdout + linkedPush.stderr);
  const linkedRuns = fs.readFileSync(capture, 'utf8').trim().split('\n').map(line => JSON.parse(line));
  assert.equal(linkedRuns.length, 2);
  assert.equal(linkedRuns[1].cacheCommonDir, expectedCommonDir, 'linked worktree pre-push snapshot must inherit main repo git common dir');
  assert.equal(linkedRuns[1].cargoIncremental, '0', 'linked worktree pre-push snapshot must disable incremental compilation');
  assert.notEqual(linkedRuns[1].cwd, fs.realpathSync(linked), 'linked worktree pre-push must still run in an isolated snapshot');
  git('worktree', 'remove', '--force', linked);

  const move = (ref, oid) => ({FIXTURE_PUSH_REPO:repo, FIXTURE_MOVE_REF:ref, FIXTURE_NEW_OBJECT:oid});
  const moved = hook('pre-push', records, move(alias, web));
  assert.equal(moved.status, 2, 'an alias advanced during content verification must block the whole push');
  assert.match(moved.log, /Push source changed or disappeared/);
  assert.ok(moved.runs.some(run => run.cwd !== repo), 'fixture must move the ref during a content Gate');
  const stale = hook('pre-push', records);
  assert.equal(stale.status, 2, 'an advertised named ref already pointing elsewhere must block before execution');
  assert.equal(stale.runs.length, 0);
  git('update-ref', '-d', alias);
  assert.equal(hook('pre-push', records).status, 2, 'a missing named ref cannot be treated as its dangling SHA');
  git('tag', '-a', 'checked-tag', rust, '-m', 'original');
  git('tag', '-a', 'other-tag', rust, '-m', 'different tag at the same commit');
  const tag = git('rev-parse', 'refs/tags/checked-tag');
  const tagRecords = pushLine(base, tag, 'refs/tags/checked-tag', 'refs/tags/published');
  const tagged = hook('pre-push', tagRecords);
  selected(tagged, ['rust-test-unit']);
  assert.equal(tagged.runs.at(-1).head, rust);
  assert.equal(hook('pre-push', tagRecords, move('refs/tags/checked-tag', git('rev-parse', 'other-tag'))).status, 2,
    'replacing an annotated tag with another tag at the same commit must invalidate the push');
  selected(hook('pre-push', pushLine(base, '0'.repeat(base.length), '(delete)')), readSuite(root, 'pre-push'));

  git('reset', '--hard', rust);
  write('web/src/App.tsx', 'export default 0');
  const combined = commit('both sources');
  git('update-ref', alias, combined);
  selected(hook('pre-push', pushLine(base, rust, 'HEAD~1')), ['rust-test-unit']);
  const union = hook('pre-push', pushLine(rust, combined, 'HEAD') + pushLine(web, combined, alias, alias));
  selected(union, ['rust-clippy', 'web-test-unit']);
  assert.equal(union.runs.length, 2, 'same source must execute its selected Gate union exactly once');
  const ordered = readSuite(root, 'pre-push').filter(id => union.runs[1].ids.includes(id));
  assert.deepEqual(union.runs[1].ids, ordered, 'multi-ref union must preserve suite order');

  // Missing remote object cannot be interpreted as an empty diff. Malformed
  // ref input or an unreadable source cannot prove a push and must block it.
  const missing = '1'.repeat(base.length);
  const full = hook('pre-push', pushLine(missing, rust));
  selected(full, readSuite(root, 'pre-push'));
  assert.match(full.log, /Unverified push diff/);
  assert.equal(hook('pre-push', pushLine(base, missing)).status, 2);
  assert.equal(hook('pre-push', pushLine(base, rust), {FIXTURE_CHANGE_INDEX: '1'}).status, 2,
    'a Gate that changes the source index invalidates its source proof');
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

  console.log('Hook routing passed for staged inputs, independent push sources, multi-ref and unknown diff, stacked branch, NUL paths and suite mutations');
} finally {
  fs.rmSync(temp, {recursive:true, force:true});
}

execFileSync(process.execPath, [path.join(root, 'scripts/gate-staged-snapshot-selftest.mjs')], {
  cwd: root, env, stdio: 'inherit', timeout: 180000,
});
