import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { payloadDigest } from './snapshot.mjs';

const cli = fileURLToPath(new URL('./collect.mjs', import.meta.url));

test('daily CLI produces deterministic partial records and refuses conflicting output', () => {
  const dir = mkdtempSync(join(tmpdir(), 'analytics-cli-'));
  const cwd = join(dir, 'repo'), out = join(dir, 'output');
  mkdirSync(cwd);
  const git = (...args) => execFileSync('git', args, { cwd, env: { ...process.env, GIT_AUTHOR_DATE: stamp, GIT_COMMITTER_DATE: stamp }, stdio: ['ignore', 'pipe', 'pipe'] }).toString().trim();
  let stamp = '2024-02-27T16:00:00Z';
  try {
    git('init', '-b', 'main'); git('config', 'user.email', 'test@example.invalid'); git('config', 'user.name', 'test');
    writeFileSync(join(cwd, 'a.rs'), 'a\n\n'); git('add', '.'); git('commit', '-m', 'root');
    stamp = '2024-02-28T16:00:00Z';
    writeFileSync(join(cwd, 'a.rs'), 'a\n\nb\n'); git('add', '.'); git('commit', '-m', 'second');
    const sha = git('rev-parse', 'HEAD');
    const run = () => execFileSync(process.execPath, [cli, '--repo', cwd, '--head', sha, '--from', '2024-02-28', '--to', '2024-03-01', '--out', out], { stdio: ['ignore', 'pipe', 'pipe'] });
    run();
    const dates = ['2024-02-28', '2024-02-29', '2024-03-01'];
    const bytes = () => dates.map(d => readFileSync(join(out, d + '.json'), 'utf8'));
    const before = bytes();
    writeFileSync(join(cwd, 'a.rs'), 'dirty checkout must not affect results');
    run(); assert.deepEqual(bytes(), before);
    const records = before.map(s => JSON.parse(s));
    for (const record of records) assert.equal(payloadDigest(record.payload), record.sha256);
    const values = records.map(r => r.payload);
    assert.deepEqual(values.map(v => v.stock.physical_lines), [2, 3, 3]);
    assert.deepEqual(values.map(v => v.flow.churn), [2, 1, 0]);
    assert.deepEqual(values.map(v => v.delta?.physical_lines ?? null), [null, 1, 0]);
    assert.ok(values.every(v => v.quality.status === 'partial' && v.quality.language === 'unavailable'));
    writeFileSync(join(out, dates[1] + '.json'), 'conflict');
    assert.throws(run, /conflicting or unwritable preview/);
    assert.equal(readFileSync(join(out, dates[1] + '.json'), 'utf8'), 'conflict');
  } finally { rmSync(dir, { recursive: true, force: true }); }
});
