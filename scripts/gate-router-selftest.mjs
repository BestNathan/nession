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

const pushLine = (base, head, ref = 'refs/heads/main') => ref + ' ' + head + ' ' + ref + ' ' + base + '\n';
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
if (process.env.FIXTURE_CHANGE_INDEX && !process.argv.includes('dev-workspace-push')) {
  execFileSync('git', ['update-index', '--force-remove', 'fixture-marker']);
}
appendFileSync(process.env.GATE_ROUTER_CAPTURE, JSON.stringify({ ids: process.argv.slice(2),
  cwd: process.cwd(), head: execFileSync('git', ['rev-parse', 'HEAD'], {encoding:'utf8'}).trim(),
  marker: readFileSync('fixture-marker','utf8') }) + '\\n');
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
  const multi = hook('pre-push', pushLine(base, rust) + pushLine(base, web) + pushLine(base, rust, 'refs/heads/alias'));
  selected(multi, ['rust-clippy', 'rust-test-unit', 'web-typecheck', 'web-test-unit']);
  assert.equal(multi.runs.length, 3);
  assert.deepEqual(multi.runs[0].ids, ['dev-workspace-push']);
  assert.equal(multi.runs[0].marker, 'unstaged');
  assert.deepEqual(multi.runs.slice(1).map(run => [run.head,run.marker]), [[rust, 'rust revision'], [web, 'web revision']]);
  for (const run of multi.runs.slice(1)) assert.notEqual(run.cwd, multi.runs[0].cwd);
  assert.ok(!multi.runs[1].ids.includes('web-test-unit') && !multi.runs[2].ids.includes('rust-test-unit'));

  git('reset', '--hard', rust);
  write('web/src/App.tsx', 'export default 0');
  const combined = commit('both sources');
  const union = hook('pre-push', pushLine(rust, combined) + pushLine(web, combined, 'refs/heads/alias'));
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
