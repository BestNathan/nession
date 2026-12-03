import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, writeFileSync, symlinkSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { classifyBlob, physicalLineCounts } from './inventory.mjs';
import { collectInventory } from './fact-resolver.mjs';

test('physical and encoding policy', () => {
  for (const [s, expected] of [['', [0, 0]], ['a\n', [1, 0]], ['a\n\n', [2, 1]], ['a\r\n \r\nb', [3, 1]], ['a\rb', [1, 0]]]) {
    assert.deepEqual(Object.values(physicalLineCounts(s)), expected);
  }
  assert.equal(classifyBlob(Buffer.from([0])).kind, 'binary');
  assert.deepEqual(classifyBlob(Buffer.from('\ufeff')).lines, { physical: 1, blank: 1 });
  assert.equal(classifyBlob(Buffer.from([255])).kind, 'unknown');
  assert.deepEqual(classifyBlob(Buffer.from('\ufeffhello')).lines, { physical: 1, blank: 0 });
  assert.equal(classifyBlob(Buffer.from('version https://git-lfs.github.com/spec/v1\noid sha256:' + 'a'.repeat(64) + '\nsize 100\n')).kind, 'lfs_pointer');
});

test('immutable Git tree, raw paths, repeated blobs and dirty checkout', () => {
  const cwd = mkdtempSync(join(tmpdir(), 'repo-inventory-'));
  const git = (...args) => execFileSync('git', args, { cwd, stdio: ['ignore', 'pipe', 'pipe'] }).toString().trim();
  try {
    git('init'); git('config', 'user.email', 'test@example.invalid'); git('config', 'user.name', 'test');
    mkdirSync(join(cwd, 'src')); writeFileSync(join(cwd, 'src/a.rs'), 'one\n\ntwo');
    writeFileSync(join(cwd, 'src/b.rs'), 'one\n\ntwo'); writeFileSync(join(cwd, 'empty'), '');
    writeFileSync(join(cwd, 'image.bin'), Buffer.from([0, 255])); symlinkSync('src/a.rs', join(cwd, 'link'));
    writeFileSync(join(cwd, 'tab\tnewline\n.ts'), 'x\n');
    // APFS rejects non-UTF-8 names (EILSEQ); Linux CI still proves raw path bytes.
    if (process.platform === 'linux') writeFileSync(Buffer.concat([Buffer.from(cwd + '/'), Buffer.from([255])]), 'x');
    git('add', '.'); git('commit', '-m', 'fixture'); const sha = git('rev-parse', 'HEAD');
    git('update-index', '--add', '--cacheinfo', `160000,${sha},submodule`); git('commit', '-m', 'gitlink');
    const commit = git('rev-parse', 'HEAD');
    const cache = new Map(); const cold = collectInventory(cwd, commit, { cache });
    writeFileSync(join(cwd, 'src/a.rs'), 'dirty'); writeFileSync(join(cwd, 'untracked'), 'ignored');
    assert.deepEqual(collectInventory(cwd, commit, { cache }), cold);
    assert.deepEqual(collectInventory(cwd, commit), cold);
    assert.equal(cold.totals.by_kind.gitlink, 1); assert.equal(cold.totals.by_kind.symlink, 1);
    assert.equal(cold.totals.by_kind.binary, 1); assert.equal(cold.totals.directories, 1);
    assert.equal(cold.files.filter(f => f.oid === cold.files.find(f => f.path === 'src/a.rs').oid).length, 2);
    assert.equal(cold.files.find(f => f.path === 'src/a.rs').lines.physical, 3);
    assert.equal(cold.files.find(f => f.path === 'tab\tnewline\n.ts').lines.physical, 1);
    assert.equal(cold.files.filter(f => f.path === null).length, process.platform === 'linux' ? 1 : 0);
    assert.equal(cold.totals.tracked_entries, cold.files.length);
    assert.equal(Object.values(cold.totals.by_kind).reduce((a, b) => a + b, 0), cold.files.length);
    assert.equal(cold.totals.physical_lines, process.platform === 'linux' ? 8 : 7);
    assert.throws(() => collectInventory(cwd, 'HEAD'), /immutable commit/);
  } finally { rmSync(cwd, { recursive: true, force: true }); }
});
