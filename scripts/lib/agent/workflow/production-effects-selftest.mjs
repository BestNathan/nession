// Issue #4482 — deterministic positive/negative fixtures for production effects composition.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createLifecycleState } from './contract.mjs';
import { createProductionEffects } from './production-effects.mjs';

const registry = JSON.parse(fs.readFileSync('automation/agents/registry.json', 'utf8'));
const root = fs.mkdtempSync(path.join(os.tmpdir(), 'agent-prod-effects-'));
const SHA = 'a'.repeat(40);
const BASE = 'b'.repeat(40);
const HEAD = 'c'.repeat(40);
const SIGNING_KEY = Buffer.alloc(32, 42);

function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) {
    c ^= b;
    for (let i = 0; i < 8; i++) c = (c >>> 1) ^ ((c & 1) ? 0xedb88320 : 0);
  }
  return (c ^ 0xffffffff) >>> 0;
}
function makeStoredZip(name, obj) {
  const raw = Buffer.from(JSON.stringify(obj));
  const fname = Buffer.from(name);
  const crc = crc32(raw);
  const local = Buffer.alloc(30);
  local.writeUInt32LE(0x04034b50, 0); local.writeUInt16LE(20, 4);
  local.writeUInt32LE(crc, 14); local.writeUInt32LE(raw.length, 18);
  local.writeUInt32LE(raw.length, 22); local.writeUInt16LE(fname.length, 26);
  const central = Buffer.alloc(46);
  central.writeUInt32LE(0x02014b50, 0); central.writeUInt16LE((3 << 8) | 20, 4);
  central.writeUInt16LE(20, 6); central.writeUInt32LE(crc, 16);
  central.writeUInt32LE(raw.length, 20); central.writeUInt32LE(raw.length, 24);
  central.writeUInt16LE(fname.length, 28); central.writeUInt32LE((0o100644 << 16) >>> 0, 38);
  const start = Buffer.concat([local, fname, raw]);
  const index = Buffer.concat([central, fname]);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0); eocd.writeUInt16LE(1, 8); eocd.writeUInt16LE(1, 10);
  eocd.writeUInt32LE(index.length, 12); eocd.writeUInt32LE(start.length, 16);
  return Buffer.concat([start, index, eocd]);
}

try {
  // Negative: missing token or short signing key fails closed.
  assert.throws(() => createProductionEffects({
    actionsToken: '', signingKey: SIGNING_KEY, issuerRunId: 1, registry, storeRoot: root,
  }), /dispatch token/);
  assert.throws(() => createProductionEffects({
    actionsToken: 'ghs_testtoken123', signingKey: Buffer.alloc(16), issuerRunId: 1,
    registry, storeRoot: root,
  }), /signing key/);

  const state = createLifecycleState({
    registry, issue: 4482, base_sha: SHA, developer_sha: SHA,
    developer: 'dev-qwen-01', reviewer: 'review-qwen-01', acceptor: 'accept-qwen-01',
    authority: {
      repository: 'BestNathan/nession', event: 'workflow_dispatch',
      permission: 'write', ref: 'refs/heads/main', run_id: 9001,
    },
    now: Date.parse('2026-12-17T00:00:00Z'),
  });
  const action = state.outbox[0];

  // Positive: prepareDispatch + dispatch (return_run_details) + readbackDispatch via claim ZIP.
  const calls = [];
  const claimZip = makeStoredZip('development-worker-claim.json', {
    schema_version: 1, kind: 'agent_developer_claim',
    source: { run_id: 77001, attempt: 1 },
    inputs: { action_id: action.id },
  });
  const claimDigest = createHash('sha256').update(claimZip).digest('hex');

  const fetchFn = async (url, init = {}) => {
    calls.push({ method: init.method ?? 'GET', url, body: init.body ? JSON.parse(init.body) : null });
    if (url.endsWith('/actions/workflows/agent-develop.yml/dispatches')) {
      return { ok: true, status: 200, json: async () => ({ workflow_run_id: 77001 }) };
    }
    if (url.endsWith('/actions/workflows/agent-develop.yml/runs?branch=main&event=workflow_dispatch&per_page=20')) {
      return {
        ok: true, status: 200,
        json: async () => ({
          workflow_runs: [{
            id: 77001, run_attempt: 1, head_branch: 'main',
            path: '.github/workflows/agent-develop.yml',
          }],
        }),
      };
    }
    if (url.endsWith('/actions/runs/77001/artifacts?per_page=100')) {
      return {
        ok: true, status: 200,
        json: async () => ({
          total_count: 1,
          artifacts: [{
            id: 8801, name: 'development-worker-claim-77001-1', expired: false,
            size_in_bytes: claimZip.length, digest: 'sha256:' + claimDigest,
          }],
        }),
      };
    }
    if (url.endsWith('/actions/artifacts/8801/zip')) {
      return {
        ok: true, status: 200,
        headers: new Map([['content-length', String(claimZip.length)]]),
        arrayBuffer: async () => claimZip.buffer.slice(claimZip.byteOffset, claimZip.byteOffset + claimZip.byteLength),
      };
    }
    if (url.endsWith('/actions/runs/55001/rerun-failed-jobs')) {
      return { ok: true, status: 201, json: async () => ({}) };
    }
    if (url.endsWith('/actions/runs/55001')) {
      return { ok: true, status: 200, json: async () => ({ id: 55001, run_attempt: 2 }) };
    }
    if (url.endsWith('/actions/workflows/store-agent-development-ingest.yml/dispatches')) {
      return { ok: true, status: 204, json: async () => null };
    }
    if (url.endsWith('/actions/workflows/agent-sc-acceptance.yml/dispatches')) {
      return { ok: true, status: 200, json: async () => ({ workflow_run_id: 77002 }) };
    }
    throw new Error('unexpected url: ' + url);
  };

  const effects = createProductionEffects({
    actionsToken: 'ghs_testtoken123', signingKey: SIGNING_KEY,
    issuerRunId: 9001, registry, storeRoot: root, fetchFn,
    now: () => Date.parse('2026-12-17T00:00:00Z'),
  });

  const prepared = await effects.prepareDispatch({ state, action });
  assert.equal(prepared.issuer_run_id, 9001);
  assert.match(prepared.ticket_sha256, /^[a-f0-9]{64}$/);
  const dispatched = await effects.dispatch({ state, action, prepared });
  assert.deepEqual(dispatched, { status: 'accepted', run_id: 77001, attempt: 1 });
  // Negative: second dispatch without prepareDispatch fails closed.
  await assert.rejects(effects.dispatch({ state, action, prepared }), /missing prepared dispatch plan/);

  const readback = await effects.readbackDispatch({ state, action });
  assert.deepEqual(readback, { status: 'found', run_id: 77001, attempt: 1 });

  // Positive: retryCi + readbackCiRetry authenticate attempt increment.
  const ciState = {
    ...state,
    ci: {
      head_sha: HEAD, obligation_sha256: 'd'.repeat(64), status: 'infrastructure',
      digest: 'e'.repeat(64), observed_at: 1000,
      checks: [{
        name: 'web-check', workflow: 'ci-quality.yml', conclusion: 'timed_out',
        applicability: 'applicable',
        evidence_ref: 'run:55001/attempt:1/job:12/steps:aaaaaaaaaaaaaaaaaaaaaaaa',
      }],
    },
  };
  const retried = await effects.retryCi({ state: ciState, action });
  assert.deepEqual(retried, { status: 'accepted', run_id: 55001, attempt: 2 });
  const retryReadback = await effects.readbackCiRetry({ state: ciState, action });
  assert.deepEqual(retryReadback, { status: 'found', run_id: 55001, attempt: 2 });

  // Positive: accept dispatch + reingest dispatch.
  const acc = await effects.accept({
    state, action: { id: action.id, gate: 'pr', sha: HEAD }, prepared: {},
  });
  assert.deepEqual(acc, { status: 'accepted', run_id: 77002, attempt: 1 });
  const reing = await effects.reingest({
    state, intent: { action_id: action.id, run_id: 77001, attempt: 1 },
  });
  assert.equal(reing.status, 'ambiguous'); // HTTP 204 returns no run id, never invented.

  // Negative: HTTP 500 on dispatch stays ambiguous (never blindly retried or invented).
  const failEffects = createProductionEffects({
    actionsToken: 'ghs_testtoken123', signingKey: SIGNING_KEY,
    issuerRunId: 9001, registry, storeRoot: root,
    fetchFn: async () => ({ ok: false, status: 500, json: async () => null }),
    now: () => Date.parse('2026-12-17T00:00:00Z'),
  });
  const prep2 = await failEffects.prepareDispatch({ state, action });
  const ambig = await failEffects.dispatch({ state, action, prepared: prep2 });
  assert.deepEqual(ambig, { status: 'ambiguous' });
} finally {
  SIGNING_KEY.fill(0);
  fs.rmSync(root, { recursive: true, force: true });
}

console.log('agent workflow production-effects selftest: OK');
