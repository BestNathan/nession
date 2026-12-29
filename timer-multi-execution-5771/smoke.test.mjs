import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  applyRunEvent,
  applyWorkerRevisionUpdate,
  createInitialState,
  keepSessionFence,
  triggerTimerRun,
  validateExecutionBinding,
} from './app.js';

const dir = path.dirname(fileURLToPath(import.meta.url));

test('validateExecutionBinding rejects duplicate model/account_ref fields', () => {
  const err1 = validateExecutionBinding({ type: 'worker_execution', worker_id: 'w1', version_mode: 'follow_latest', model: 'opus' });
  assert.ok(err1.some((e) => e.includes('model')));
  const err2 = validateExecutionBinding({ type: 'session_submit_execution', target_session: 's1', target_instance_id: 'i1', prompt: 'hi', account_ref: 'a1' });
  assert.ok(err2.some((e) => e.includes('account_ref')));
});

test('worker update re-materializes follow_latest timers and keeps pinned timers unchanged', () => {
  const state = createInitialState('healthy');
  const { updated, skippedPinned } = applyWorkerRevisionUpdate(state, 'worker-pr-review');
  assert.deepEqual(updated, ['timer-nightly-review']);
  assert.deepEqual(skippedPinned, ['timer-pinned-audit']);
  assert.equal(state.timers.find((t) => t.timer_id === 'timer-nightly-review').materialized.worker_revision, 4);
  assert.equal(state.timers.find((t) => t.timer_id === 'timer-pinned-audit').materialized.worker_revision, 3);
});

test('offline lease allows offline_allowed timers and blocks online_required timers', () => {
  const state = createInitialState('offline');
  const okRes = triggerTimerRun(state, 'timer-nightly-review');
  assert.equal(okRes.ok, true);
  assert.equal(okRes.run.status, 'running');
  const blockedRes = triggerTimerRun(state, 'timer-pinned-audit');
  assert.equal(blockedRes.ok, false);
  assert.equal(blockedRes.run.status, 'blocked');
});

test('session_submit_execution refuses busy target and never auto-reclaims', () => {
  const busy = createInitialState('busy');
  const refused = triggerTimerRun(busy, 'timer-standup-ping');
  assert.equal(refused.ok, false);
  assert.equal(refused.run.status, 'blocked');
  assert.equal(refused.run.cleanup_status, 'not_applicable');

  const ok = createInitialState('healthy');
  const started = triggerTimerRun(ok, 'timer-standup-ping');
  assert.equal(started.ok, true);
  assert.equal(started.run.runtime_instance_id, 'rt-claude-aa11');
  const timer = ok.timers.find((t) => t.timer_id === 'timer-standup-ping');
  applyRunEvent(timer, 'complete');
  assert.equal(timer.runs[0].cleanup_status, 'not_applicable');
  assert.equal(timer.runs[0].keep_session, true);
});

test('QuietTerminal never completes, keep_session fences reclaim, and Queue dequeues next run', () => {
  const state = createInitialState('healthy');
  const timer = state.timers.find((t) => t.timer_id === 'timer-nightly-review');
  const first = triggerTimerRun(state, timer.timer_id);
  const second = triggerTimerRun(state, timer.timer_id);
  assert.equal(first.run.status, 'running');
  assert.equal(second.run.status, 'scheduled');

  applyRunEvent(timer, 'quiet-terminal');
  assert.equal(first.run.status, 'running');

  assert.equal(keepSessionFence(timer, first.run.run_id), true);
  const fin = applyRunEvent(timer, 'complete');
  assert.equal(first.run.status, 'completed');
  assert.equal(first.run.cleanup_status, 'detached_keep_session');
  assert.equal(fin.dequeued, second.run.run_id);
  assert.equal(second.run.status, 'running');
});

test('static frame & IA contracts stay valid', () => {
  const html = fs.readFileSync(path.join(dir, 'index.html'), 'utf8');
  const js = fs.readFileSync(path.join(dir, 'app.js'), 'utf8');
  assert.match(html, /data-nession-prototype-frame="v1"/);
  assert.equal((html.match(/data-nession-gallery-link/g) || []).length, 1);
  assert.equal((html.match(/data-nession-source-link/g) || []).length, 1);
  assert.doesNotMatch(js, /window\.innerWidth/);
});
