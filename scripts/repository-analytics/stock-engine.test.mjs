import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { chmodSync, mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { openFactStore } from './fact-store.mjs';
import { createFactResolver } from './fact-resolver.mjs';
import { createStockEngine } from './stock-engine.mjs';
import { canonicalJson } from './canonical.mjs';

test('incremental stock path index and aggregates equal the full oracle across a DAG', () => {
  const cwd = mkdtempSync(join(tmpdir(), 'stock-engine-'));
  let stamp = '2024-02-27T16:00:00Z';
  const git = (...args) => execFileSync('git', args, { cwd, env: { ...process.env, GIT_AUTHOR_DATE: stamp, GIT_COMMITTER_DATE: stamp }, stdio: ['ignore', 'pipe', 'pipe'] }).toString().trim();
  const commit = (message = 'fixture') => { git('add', '-A'); git('commit', '--allow-empty', '-m', message); return git('rev-parse', 'HEAD'); };
  const parse = (language, text) => {
    if (language !== 'Rust') return null;
    return { comments: [], tests: [], purposeSupported: true };
  };
  const store = openFactStore(null);
  const resolver = createFactResolver({ cwd, store, analyzer: parse });
  const engine = createStockEngine({ cwd, store, resolver });
  const oracle = (sha) => {
    const fresh = createStockEngine({ cwd, store, resolver });
    const snapshot = fresh.full(sha);
    return canonicalJson({ totals: snapshot.totals, semantic: snapshot.semantic });
  };
  const chain = [];
  try {
    git('init', '-b', 'main'); git('config', 'user.name', 'fixture'); git('config', 'user.email', 'fixture@example.invalid');
    mkdirSync(join(cwd, 'src'), { recursive: true });
    writeFileSync(join(cwd, 'README.md'), '# one\ntwo\n\n'.replace('\n\n', '\n'));
    writeFileSync(join(cwd, 'src/a.rs'), 'fn a() {}\n// c\n');
    writeFileSync(join(cwd, 'bin.dat'), Buffer.from([0, 1, 2]));
    chain.push(commit('root'));
    stamp = '2024-02-28T16:00:00Z';
    writeFileSync(join(cwd, 'src/a.rs'), 'fn a() {}\n// changed\nfn extra() {}\n');
    writeFileSync(join(cwd, 'src/b.rs'), 'fn b() {}\n');
    mkdirSync(join(cwd, 'docs'));
    renameSync(join(cwd, 'README.md'), join(cwd, 'docs/README.md'));
    chain.push(commit('modify add rename'));
    stamp = '2024-02-29T16:00:00Z';
    chain.push(commit('empty day'));
    stamp = '2024-03-01T16:00:00Z';
    rmSync(join(cwd, 'bin.dat'));
    writeFileSync(join(cwd, 'empty.rs'), '');
    chmodSync(join(cwd, 'src/b.rs'), 0o755);
    writeFileSync(join(cwd, 'src/b.rs'), 'fn b() {}\nfn c() {}\n');
    chain.push(commit('delete add mode change'));
    const retained = [];
    for (const sha of chain) {
      const incremental = engine.advance(sha);
      retained.push({ sha, snapshot: incremental });
      assert.equal(incremental.commit, sha);
      assert.equal(canonicalJson({ totals: incremental.totals, semantic: incremental.semantic }), oracle(sha), 'incremental snapshot differs from full oracle at ' + sha);
      assert.equal(incremental.totals.physical_lines, incremental.totals.blank_lines + incremental.semantic.total.code + incremental.semantic.total.comment_only + incremental.semantic.total.unknown);
      // Directory references survive add/remove and never go negative.
      assert.ok(incremental.totals.directories >= 0);
    }
    // A snapshot is the immutable value hashed into a record payload; a later
    // advance must never change an earlier snapshot's canonical bytes, or a
    // multi-day reconcile emits a payload whose sha256 no longer matches.
    for (const { sha, snapshot } of retained) {
      assert.equal(canonicalJson({ totals: snapshot.totals, semantic: snapshot.semantic }), oracle(sha), 'snapshot mutated after later advances at ' + sha);
    }
    // Replaying the same commit is idempotent.
    const last = engine.snapshot();
    assert.equal(canonicalJson(engine.advance(chain.at(-1))), canonicalJson(last));
  } finally {
    store.close();
    rmSync(cwd, { recursive: true, force: true });
  }
});
