import assert from 'node:assert/strict';
import { chmodSync, cpSync, existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { checkRegisteredInputs, matchesPattern, readCatalog, readSuite, validatePattern } from './catalog.mjs';

function gate(id) {
  return `#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "\${BASH_SOURCE[0]}")" && pwd -P)"
source "\${GATE_DIR}/../lib/common.sh"
GATE_ID='${id}'
GATE_NAME='Gate fixture'
GATE_COMMAND='fixture'
GATE_SUCCESS='passed'
GATE_FAILURE='failed'
GATE_REPAIR='repair'
GATE_OWNER='owner'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'crates/**/*.rs'
  'path with spaces'
)
GATE_REQUIRES=('node' 'git')
gate_check() {
  return 0
}
gate_main "$@"
`;
}

function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), 'gate-catalog-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const checks = join(root, 'gates/checks');
  const suites = join(root, 'gates/suites');
  mkdirSync(checks, { recursive: true });
  mkdirSync(suites);
  const check = join(checks, 'alpha.sh');
  writeFileSync(check, gate('alpha'), { mode: 0o755 });
  writeFileSync(join(suites, 'example.gates'), '# fixture\nalpha\n');
  return { root, check, checks, suites };
}

test('catalog reads literal declarations and never invokes candidate code', t => {
  const { root, checks, check } = fixture(t);
  const marker = join(root, 'executed');
  writeFileSync(check, gate('alpha').replace('gate_main "$@"', `touch '${marker}'\ngate_main "$@"`));
  for (const id of ['aardvark', 'aardvark-test']) {
    writeFileSync(join(checks, `${id}.sh`), gate(id), { mode: 0o755 });
  }
  const catalog = readCatalog(root);
  assert.equal(catalog.schemaVersion, 1);
  assert.deepEqual(catalog.gates.map(({ id }) => id), ['aardvark', 'aardvark-test', 'alpha']);
  const alpha = catalog.gates.at(-1);
  assert.deepEqual(alpha.inputs, ['crates/**/*.rs', 'path with spaces']);
  assert.deepEqual([...alpha.requires].sort(), ['git', 'node']);
  assert.ok(alpha.implicitInputs.includes('gates/checks/alpha.sh'));
  assert.ok(alpha.implicitInputs.includes('gates/lib/common.sh'));
  assert.ok(!alpha.implicitInputs.includes('gates/checks/aardvark.sh'));
  assert.ok(!existsSync(marker));
});

test('incomplete, ambiguous, dynamic, or unsupported declarations are errors', t => {
  const { root, check } = fixture(t);
  const source = gate('alpha');
  for (const [from, to] of [
    ["GATE_MATCH_MODE='strict'", ''],
    ["GATE_MATCH_MODE='strict'", "GATE_MATCH_MODE='optional'"],
    ["GATE_MATCH_MODE='strict'", "GATE_MATCH_MODE='loose'\nGATE_MATCH_MODE='strict'"],
    ['GATE_INPUTS=(', 'IGNORED=('],
    ["  'crates/**/*.rs'", "  '../src/**'"],
    ["  'crates/**/*.rs'", "  'crates/**.rs'"],
    ["  'crates/**/*.rs'", "  'crates/**/*.rs' 'crates/**/*.rs'"],
    ["GATE_REQUIRES=('node' 'git')", ''],
    ["'node' 'git'", "'new-capability'"],
    ["'node' 'git'", '"$USER"'],
    ["GATE_ID='alpha'", "GATE_ID='omega'"],
    ['gate_main "$@"', "GATE_MATCH_MODE='always'\ngate_main \"$@\""],
    ['gate_main "$@"', ''],
  ]) {
    writeFileSync(check, source.replace(from, to));
    assert.throws(() => readCatalog(root), undefined, to);
  }
  chmodSync(check, 0o644);
  assert.throws(() => readCatalog(root), /executable/);
});

test('candidate catalog and suite reject symlinks including ancestor directories', t => {
  const { root, check, checks, suites } = fixture(t);
  symlinkSync(check, join(checks, 'beta.sh'));
  assert.throws(() => readCatalog(root), /regular|symbolic/);
  rmSync(join(checks, 'beta.sh'));
  cpSync(checks, join(root, 'outside'), { recursive: true });
  rmSync(checks, { recursive: true });
  symlinkSync(join(root, 'outside'), checks);
  assert.throws(() => readCatalog(root), /directory|symbolic/);
  symlinkSync(check, join(suites, 'unsafe.gates'));
  assert.throws(() => readSuite(root, 'unsafe'), /regular|symbolic/);
  assert.throws(() => readSuite(root, '../bad'), /invalid/);
});

test('whole POSIX paths retain literal whitespace, case and globstar semantics', () => {
  for (const [pattern, path, expected] of [
    ['**/*.rs', 'lib.rs', true],
    ['**/*.rs', 'crates/src/lib.rs', true],
    ['crates/**/*.rs', 'crates/lib.rs', true],
    ['crates/*.rs', 'crates/src/lib.rs', false],
    ['crates/*.rs', 'crates/.config.rs', true],
    ['crates/?.rs', 'crates/xx.rs', false],
    ['crates/*.rs', 'crates/x.RS', false],
    ['crates/*.rs', 'crates/a\nb\tc.rs', true],
    ['foo/**', 'foobar/a', false],
    ['path with spaces', 'path with spaces', true],
  ]) assert.equal(matchesPattern(pattern, path), expected, JSON.stringify([pattern, path]));
  for (const invalid of ['!x', '/', '../x', './x', 'a//b', 'a/**b', 'a/{b,c}', '[ab]', 'x\\y']) {
    assert.throws(() => validatePattern(invalid), undefined, invalid);
  }
});

test('strict adapter must register its literal checker and fixture inputs', t => {
  const { root, check } = fixture(t);
  mkdirSync(join(root, 'tools'));
  writeFileSync(join(root, 'tools/detector.mjs'), '');
  const source = gate('alpha').replace('return 0', 'gate_run_invariant node tools/detector.mjs');
  writeFileSync(check, source);
  assert.throws(() => checkRegisteredInputs(root, readCatalog(root)), /alpha.*tools\/detector.mjs/);
  writeFileSync(check, source.replace("'path with spaces'", "'tools/**'"));
  checkRegisteredInputs(root, readCatalog(root));
});
