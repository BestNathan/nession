import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { collectInventory } from './inventory.mjs';
import { collectSemantic } from './semantic-collector.mjs';

test('semantic facts use immutable blob bytes, preserve repeated paths and count empty files', () => {
  const cwd = mkdtempSync(join(tmpdir(), 'semantic-fixture-'));
  const git = (...args) => execFileSync('git', args, { cwd, stdio: ['ignore', 'pipe', 'pipe'] }).toString().trim();
  try {
    git('init'); git('config', 'user.name', 'test'); git('config', 'user.email', 'test@example.invalid');
    mkdirSync(join(cwd, 'web/src'), {recursive: true});
    writeFileSync(join(cwd, 'web/src/a.ts'), 'const x = 1; // comment\n');
    writeFileSync(join(cwd, 'web/src/a.test.ts'), 'const x = 1; // comment\n');
    writeFileSync(join(cwd, 'empty.rs'), ''); writeFileSync(join(cwd, 'README.md'), '# heading\n');
    git('add', '.'); git('commit', '-m', 'fixture');
    const inv = collectInventory(cwd, git('rev-parse', 'HEAD'));
    writeFileSync(join(cwd, 'web/src/a.ts'), 'dirty');
    let calls = 0;
    const parse = (language, text) => { calls++; return language === 'TypeScript' ? {comments: [{start: text.indexOf('//'), end: text.length - 1}], tests: [], purposeSupported: false} : null; };
    const cache = new Map();
    const result = collectSemantic(cwd, inv, parse, cache);
    assert.equal(result.total.physical, 3); assert.equal(result.total.code, 2); assert.equal(result.total.unknown, 1);
    assert.equal(result.total.inline_comment, 2); assert.equal(result.file_groups.reduce((n, g) => n + g.text_files, 0), 4);
    assert.equal(result.groups.find(g => g.purpose === 'test').code, 1);
    assert.equal(result.groups.find(g => g.purpose === 'unclassified').code, 1);
    assert.equal(calls, 4); assert.deepEqual(collectSemantic(cwd, inv, parse, cache), result); assert.equal(calls, 4);
  } finally { rmSync(cwd, { recursive: true, force: true }); }
});
