import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, renameSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { dayWindow, mainline, resolveDay, parseNumstat, physicalFlow } from './history.mjs';

const now = Date.parse('2026-12-08T00:00:00Z');
test('UTC+8 half-open day and ambiguity', () => {
  const w = dayWindow('2026-12-02');
  assert.equal(new Date(w.start).toISOString(), '2026-12-01T16:00:00.000Z');
  assert.equal(new Date(w.end).toISOString(), '2026-12-02T16:00:00.000Z');
  assert.throws(() => dayWindow('2026-02-30'), /calendar/);
  const chain = [{ sha: 'a', parent: null, timestamp: w.start }, { sha: 'b', parent: 'a', timestamp: w.end }];
  assert.equal(resolveDay(chain, w.date, now).commit, 'a');
  assert.equal(resolveDay(chain, w.date, w.end - 1).reason, 'day_not_closed');
  assert.equal(resolveDay([...chain, { sha: 'c', parent: 'b', timestamp: w.end - 1 }], w.date, now).reason, 'non_monotonic_boundary');
});

test('numstat byte-safe rename and binary records', () => {
  const raw = Buffer.concat([Buffer.from('1\t2\ta\tb\n\0' + '0\t0\t\0old\0new\0' + '-\t-\t'), Buffer.from([255, 0])]);
  const rows = parseNumstat(raw);
  assert.equal(Buffer.from(rows[0].path_base64, 'base64').toString(), 'a\tb\n');
  assert.equal(Buffer.from(rows[1].previous_path_base64, 'base64').toString(), 'old');
  assert.equal(rows[2].binary, true);
  assert.deepEqual(Buffer.from(rows[2].path_base64, 'base64'), Buffer.from([255]));
  assert.throws(() => parseNumstat(Buffer.from('1\t2\tbad')), /unterminated/);
});

test('root, repeated edits, merge, pure rename and empty day', () => {
  const cwd = mkdtempSync(join(tmpdir(), 'history-fixture-'));
  const git = (...args) => execFileSync('git', args, { cwd, stdio: ['ignore', 'pipe', 'pipe'], env: { ...process.env, GIT_AUTHOR_DATE: stamp, GIT_COMMITTER_DATE: stamp } }).toString().trim();
  let stamp = '2026-12-01T16:00:00Z';
  function commit(message, date) { stamp = date; git('add', '-A'); git('commit', '-m', message); return git('rev-parse', 'HEAD'); }
  try {
    git('init', '-b', 'main'); git('config', 'user.email', 'test@example.invalid'); git('config', 'user.name', 'test');
    writeFileSync(join(cwd, 'a.rs'), 'a\n'); const root = commit('root', stamp);
    git('checkout', '-b', 'side'); writeFileSync(join(cwd, 'side.ts'), 'x\ny\n'); commit('side', '2026-12-02T02:00:00Z');
    git('checkout', 'main'); writeFileSync(join(cwd, 'a.rs'), 'a\nb\n'); commit('add', '2026-12-02T03:00:00Z');
    writeFileSync(join(cwd, 'a.rs'), 'a\n'); commit('remove', '2026-12-02T04:00:00Z');
    renameSync(join(cwd, 'a.rs'), join(cwd, 'renamed.rs')); commit('rename', '2026-12-02T05:00:00Z');
    stamp = '2026-12-02T06:00:00Z'; git('merge', '--no-ff', 'side', '-m', 'merge'); const head = git('rev-parse', 'HEAD');
    const chain = mainline(cwd, head); assert.equal(chain.length, 5); assert.equal(chain[0].sha, root);
    const day = resolveDay(chain, '2026-12-02', now); assert.equal(day.commit, head); assert.equal(day.baseline, null);
    const flow = physicalFlow(cwd, day); assert.equal(flow.commits, 5); assert.equal(flow.additions, 4); assert.equal(flow.deletions, 1); assert.equal(flow.churn, 5); assert.equal(flow.rename_records, 1);
    const empty = resolveDay(chain, '2026-12-03', now); assert.equal(empty.commit, head); assert.equal(empty.baseline, head); assert.equal(physicalFlow(cwd, empty).churn, 0);
    assert.equal(resolveDay(chain, '2026-12-01', now).status, 'not_applicable');
  } finally { rmSync(cwd, { recursive: true, force: true }); }
});
