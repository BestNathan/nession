import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { openFactStore, physicalKey, syntaxKey } from './fact-store.mjs';
import { createFactResolver } from './fact-resolver.mjs';
import { payloadDigest } from './canonical.mjs';
import { classifyBlob } from './inventory.mjs';

const fake = (calls) => (language, text) => {
  calls.count++;
  if (language !== 'Rust') return null;
  return { comments: [], tests: [], purposeSupported: true };
};

function fixture() {
  const cwd = mkdtempSync(join(tmpdir(), 'fact-store-'));
  const git = (...args) => execFileSync('git', args, { cwd, stdio: ['ignore', 'pipe', 'pipe'] }).toString().trim();
  git('init', '-b', 'main');
  git('config', 'user.name', 'fixture');
  git('config', 'user.email', 'fixture@example.invalid');
  writeFileSync(join(cwd, 'a.rs'), 'fn a() {}\n// comment\n');
  git('add', '-A');
  git('commit', '-m', 'fixture');
  return { cwd, sha: git('rev-parse', 'HEAD') };
}

test('persistent physical and syntax facts survive a process-style reopen', () => {
  const { DatabaseSync } = (() => { try { return process.getBuiltinModule('node:sqlite'); } catch { return {}; } })();
  if (!DatabaseSync) return; // Node 24 owns the persistent store contract.
  const { cwd, sha } = fixture();
  const db = join(cwd, 'facts.sqlite');
  try {
    const calls1 = { count: 0 };
    const store1 = openFactStore(db);
    const resolver1 = createFactResolver({ cwd, store: store1, analyzer: fake(calls1) });
    const inv1 = resolver1.inventory(sha);
    const sem1 = resolver1.semantic(inv1);
    const digest1 = payloadDigest({ inventory: inv1.files.map(f => [f.path, f.oid, f.lines]), semantic: sem1 });
    assert.ok(resolver1.stats.unique_blobs_read > 0);
    assert.equal(calls1.count, 1);
    store1.close();

    const calls2 = { count: 0 };
    const store2 = openFactStore(db);
    const resolver2 = createFactResolver({ cwd, store: store2, analyzer: fake(calls2) });
    const inv2 = resolver2.inventory(sha);
    assert.equal(resolver2.stats.unique_blobs_read, 0, 'warm inventory must not read a blob');
    assert.equal(store2.stats.physical_hits > 0, true);
    const sem2 = resolver2.semantic(inv2);
    assert.equal(calls2.count, 0, 'warm semantic must not call the analyzer');
    assert.equal(store2.stats.syntax_hits > 0, true);
    assert.equal(store2.stats.path_hits > 0, true, 'warm path facts are reused');
    assert.equal(payloadDigest({ inventory: inv2.files.map(f => [f.path, f.oid, f.lines]), semantic: sem2 }), digest1);

    // A corrupt syntax digest is a miss, not a silently accepted fact: the
    // resolver re-parses and produces the identical canonical aggregate.
    const raw = new DatabaseSync(db);
    raw.exec("UPDATE syntax_facts SET digest='corrupt'");
    raw.close();
    const calls3 = { count: 0 };
    const store3 = openFactStore(db);
    const resolver3 = createFactResolver({ cwd, store: store3, analyzer: fake(calls3) });
    const inv3 = resolver3.inventory(sha);
    const sem3 = resolver3.semantic(inv3);
    assert.equal(calls3.count, 1, 'corrupt syntax fact is recomputed');
    assert.equal(store3.stats.corrupt, 1);
    assert.equal(payloadDigest({ inventory: inv3.files.map(f => [f.path, f.oid, f.lines]), semantic: sem3 }), digest1);
    store3.close();
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
});

test('stale format versions and corrupt physical digests are discarded and recomputed', () => {
  const { DatabaseSync } = (() => { try { return process.getBuiltinModule('node:sqlite'); } catch { return {}; } })();
  if (!DatabaseSync) return;
  const { cwd, sha } = fixture();
  const db = join(cwd, 'facts.sqlite');
  try {
    const store1 = openFactStore(db);
    const resolver1 = createFactResolver({ cwd, store: store1, analyzer: fake({ count: 0 }) });
    const inv = resolver1.inventory(sha);
    const sem = resolver1.semantic(inv);
    const digest1 = payloadDigest({ inventory: inv.files.map(f => [f.path, f.oid, f.lines]), semantic: sem });
    store1.close();
    const raw = new DatabaseSync(db);
    raw.exec('UPDATE physical_facts SET format_version=0');
    raw.close();
    const calls = { count: 0 };
    const store2 = openFactStore(db);
    const resolver2 = createFactResolver({ cwd, store: store2, analyzer: fake(calls) });
    const inv2 = resolver2.inventory(sha);
    assert.ok(resolver2.stats.unique_blobs_read > 0, 'stale physical format forces a blob re-read');
    const sem2 = resolver2.semantic(inv2);
    assert.equal(payloadDigest({ inventory: inv2.files.map(f => [f.path, f.oid, f.lines]), semantic: sem2 }), digest1);
    store2.close();
    const raw2 = new DatabaseSync(db);
    raw2.exec("UPDATE physical_facts SET digest='corrupt'");
    raw2.close();
    const store3 = openFactStore(db);
    const resolver3 = createFactResolver({ cwd, store: store3, analyzer: fake({ count: 0 }) });
    const inv3 = resolver3.inventory(sha);
    assert.ok(resolver3.stats.unique_blobs_read > 0, 'corrupt physical digest forces a blob re-read');
    assert.equal(store3.stats.corrupt, 1);
    assert.equal(payloadDigest({ inventory: inv3.files.map(f => [f.path, f.oid, f.lines]), semantic: resolver3.semantic(inv3) }), digest1);
    store3.close();
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
});

test('memory store enforces its byte budget by eviction, never by wrong facts', () => {
  const store = openFactStore(null, { memoryBytes: 4 });
  for (let i = 0; i < 20; i++) store.putPhysical('k' + i, { oid: 'a'.repeat(40), bytes: i, encoding: null, kind: 'binary', lines: null, signals: null, quality: 'measured' });
  assert.ok(store.stats.evictions > 0);
  assert.ok(store.stats.bytes <= 4);
  const hit = store.getPhysical('k19');
  assert.equal(hit.bytes, 19);
});

test('physical and syntax keys bind OID, policy and language independently', () => {
  const oid = 'b'.repeat(40);
  assert.notEqual(physicalKey(oid), physicalKey('c'.repeat(40)));
  assert.notEqual(syntaxKey(physicalKey(oid), 'Rust', 'parser-a'), syntaxKey(physicalKey(oid), 'Rust', 'parser-b'));
  assert.notEqual(syntaxKey(physicalKey(oid), 'Rust', 'parser-a'), syntaxKey(physicalKey(oid), 'TSX', 'parser-a'));
  const fact = { oid, bytes: 2, encoding: null, kind: 'text', lines: { physical: 1, blank: 0 }, signals: { shebang: null, generated_marker: false }, quality: 'measured' };
  assert.equal(classifyBlob(Buffer.from('x\n')).kind, 'text');
  assert.equal(payloadDigest(fact), payloadDigest({ ...fact }));
});
