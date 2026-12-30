import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  createInitialState,
  defaultWorktreeBaseDir,
  dispatchSession,
  evaluateLocationDelete,
  evaluateWorktreeRemoval,
  resolveWorktreePath,
} from './app.js';

const dir = path.dirname(fileURLToPath(import.meta.url));

test('defaultWorktreeBaseDir uses external directory outside repo', () => {
  assert.equal(defaultWorktreeBaseDir('loc-mac-main'), '~/.nession/worktrees/loc-mac-main');
  const state = createInitialState('healthy');
  const loc = state.locations[0];
  assert.equal(resolveWorktreePath(loc, 'feat/5787'), '~/.nession/worktrees/loc-mac-main/feat-5787');
});

test('root_protection=forbid_direct refuses direct checkout and forces worktree', () => {
  const state = createInitialState('healthy');
  const blocked = dispatchSession(state, { locationId: 'loc-mac-main', checkoutMode: 'direct', sessionName: 's1' });
  assert.equal(blocked.ok, false);
  assert.match(blocked.error, /forbid_direct/);

  const ok = dispatchSession(state, { locationId: 'loc-mac-main', checkoutMode: 'new_worktree', sessionName: 's2', branch: 'feat/test' });
  assert.equal(ok.ok, true);
  assert.match(ok.worktree.path, /^~\/\.nession\/worktrees\/loc-mac-main\//);
});

test('fetch_before_worktree fails closed when remote fetch is offline', () => {
  const state = createInitialState('fetch-offline');
  const res = dispatchSession(state, { locationId: 'loc-mac-main', checkoutMode: 'new_worktree', sessionName: 's3', branch: 'feat/stale' });
  assert.equal(res.ok, false);
  assert.match(res.error, /fetch failed/i);
});

test('Worktree 1:N attachment and all 4 safety gates', () => {
  const state = createInitialState('healthy');
  const loc = state.locations[0];
  const attach1 = dispatchSession(state, { locationId: 'loc-mac-main', checkoutMode: 'attach_worktree', sessionName: 'runner-1', worktreeId: 'wt-clean' });
  const attach2 = dispatchSession(state, { locationId: 'loc-mac-main', checkoutMode: 'attach_worktree', sessionName: 'runner-2', worktreeId: 'wt-clean' });
  assert.equal(attach1.ok && attach2.ok, true);
  const wtClean = loc.git.worktrees.find((w) => w.worktree_id === 'wt-clean');
  assert.equal(wtClean.bound_sessions.length, 2);

  assert.equal(evaluateWorktreeRemoval(wtClean, ['runner-1', 'runner-2']).code, 'retained_active_sibling');
  assert.equal(evaluateWorktreeRemoval(loc.git.worktrees.find((w) => w.worktree_id === 'wt-dirty'), []).code, 'retained_dirty');
  assert.equal(evaluateWorktreeRemoval(loc.git.worktrees.find((w) => w.worktree_id === 'wt-unpushed'), []).code, 'retained_unpushed');
  assert.equal(evaluateWorktreeRemoval(loc.git.worktrees.find((w) => w.worktree_id === 'wt-ext'), []).code, 'not_managed');
  assert.equal(evaluateWorktreeRemoval(wtClean, []).allowed, true);
});

test('Managed Location blocks delete when in_use and exposes no host path', () => {
  const busyState = createInitialState('managed-in-use');
  const busyManaged = busyState.locations.find((l) => l.kind === 'managed');
  assert.equal(busyManaged.path, undefined);
  assert.equal(evaluateLocationDelete(busyManaged).allowed, false);

  const okState = createInitialState('healthy');
  assert.equal(evaluateLocationDelete(okState.locations.find((l) => l.kind === 'managed')).allowed, true);
});

test('non-Git location refuses worktree creation', () => {
  const state = createInitialState('non-git');
  const res = dispatchSession(state, { locationId: 'loc-mac-main', checkoutMode: 'new_worktree', sessionName: 's4' });
  assert.equal(res.ok, false);
  assert.match(res.error, /Non-Git/);
});

test('static frame & IA contracts stay valid', () => {
  const html = fs.readFileSync(path.join(dir, 'index.html'), 'utf8');
  const js = fs.readFileSync(path.join(dir, 'app.js'), 'utf8');
  assert.match(html, /data-nession-prototype-frame="v1"/);
  assert.equal((html.match(/data-nession-gallery-link/g) || []).length, 1);
  assert.equal((html.match(/data-nession-source-link/g) || []).length, 1);
  assert.doesNotMatch(js, /window\.innerWidth/);
});
