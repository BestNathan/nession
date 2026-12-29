import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  TIMELINE_MAX_EVENTS,
  createInitialState,
  drillDownTarget,
  fetchRunLog,
  fetchRunTimeline,
  sanitizeLogText,
  truncateTimelineHeadTail,
} from './app.js';

const dir = path.dirname(fileURLToPath(import.meta.url));

test('sanitizeLogText strips known token prefixes', () => {
  const out = sanitizeLogText('auth ghp_secret123 and sk-proj456 ok');
  assert.equal(out, 'auth [REDACTED] and [REDACTED] ok');
});

test('truncateTimelineHeadTail preserves head and tail up to max 64', () => {
  const items = Array.from({ length: 80 }, (_, i) => ({ seq: i }));
  const res = truncateTimelineHeadTail(items, TIMELINE_MAX_EVENTS);
  assert.equal(res.truncated, true);
  assert.equal(res.events.length, TIMELINE_MAX_EVENTS);
  assert.equal(res.events[0].seq, 0);
  assert.equal(res.events[res.events.length - 1].seq, 79);
});

test('agent offline returns honest agent_offline while Server 3-line summary remains readable', () => {
  const state = createInitialState('offline');
  const tl = fetchRunTimeline(state, 'run-409');
  const lg = fetchRunLog(state, 'run-409');
  assert.equal(tl.available, false);
  assert.equal(tl.unavailable_reason, 'agent_offline');
  assert.equal(lg.available, false);
  assert.equal(lg.unavailable_reason, 'agent_offline');
  const run = state.runs.find((r) => r.run_id === 'run-409');
  assert.equal(run.failure_summary.split('\n').length, 3);
});

test('pruned_locally state never fabricates events or logs', () => {
  const state = createInitialState('online');
  assert.equal(fetchRunTimeline(state, 'run-301').unavailable_reason, 'pruned_locally');
  assert.equal(fetchRunLog(state, 'run-301').unavailable_reason, 'pruned_locally');
});

test('fetchRunLog redacts secrets and supports level/query filters', () => {
  const state = createInitialState('online');
  const all = fetchRunLog(state, 'run-408', { level: 'all' });
  assert.equal(all.lines.some((l) => l.msg.includes('ghp_')), false);
  assert.equal(all.lines.some((l) => l.msg.includes('[REDACTED]')), true);
  const errs = fetchRunLog(state, 'run-408', { level: 'error' });
  assert.equal(errs.lines.length, 1);
  assert.equal(errs.lines[0].level, 'error');
});

test('drillDownTarget routes live sessions to Open Session and reclaimed to View Conversation', () => {
  const state = createInitialState('online');
  assert.equal(drillDownTarget(state.runs.find((r) => r.run_id === 'run-410')).kind, 'open_session');
  assert.equal(drillDownTarget(state.runs.find((r) => r.run_id === 'run-408')).kind, 'view_conversation');
});

test('static frame & IA contracts stay valid', () => {
  const html = fs.readFileSync(path.join(dir, 'index.html'), 'utf8');
  const js = fs.readFileSync(path.join(dir, 'app.js'), 'utf8');
  assert.match(html, /data-nession-prototype-frame="v1"/);
  assert.equal((html.match(/data-nession-gallery-link/g) || []).length, 1);
  assert.equal((html.match(/data-nession-source-link/g) || []).length, 1);
  assert.doesNotMatch(js, /window\.innerWidth/);
});
