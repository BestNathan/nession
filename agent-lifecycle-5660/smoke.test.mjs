import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const dir = path.dirname(fileURLToPath(import.meta.url));
const html = fs.readFileSync(path.join(dir, 'index.html'), 'utf8');
const css = fs.readFileSync(path.join(dir, 'styles.css'), 'utf8');
const js = fs.readFileSync(path.join(dir, 'app.js'), 'utf8');
const readme = fs.readFileSync(path.join(dir, 'README.md'), 'utf8');

test('structured presentation frame v1 and required publisher slots exist', () => {
  assert.match(html, /<body data-nession-prototype-frame="v1">/);
  assert.equal((html.match(/data-nession-gallery-link/g) || []).length, 1);
  assert.equal((html.match(/data-nession-source-link/g) || []).length, 1);
  assert.match(html, /\.\.\/prototype-frame-2758\/frame\.css/);
  assert.match(html, /\.\.\/prototype-frame-2758\/frame\.js/);
  assert.doesNotMatch(js, /manifest\.json/, 'prototype script must never rewrite publisher source anchor');
});

test('non-modal anchored menu and single detail header ownership are declared', () => {
  assert.match(html, /id="agent-menu"[^>]*role="menu"[^>]*aria-modal="false"/);
  assert.equal((html.match(/data-testid="agent-detail-header"/g) || []).length, 1);
  assert.equal((html.match(/data-testid="agent-detail-back"/g) || []).length, 1);
  assert.match(html, /data-testid="needs-attention-section"/);
  assert.match(html, /data-testid="sidebar-agents-region"/);
});

test('uses official --nession-* tokens and preserves App 44px touch targets', () => {
  assert.match(css, /--nession-background:/);
  assert.match(css, /--nession-destructive:/);
  assert.match(css, /--nession-shell-sidebar-width:\s*246px/);
  assert.match(css, /--nession-shell-rail-width:\s*56px/);
  assert.match(css, /\[data-experience="app"\][\s\S]*min-height:\s*44px/);
});

test('implements server-fenced preview, blockers, idempotency, conflict, and tombstone semantics', () => {
  assert.match(js, /server\.agent\.get/);
  assert.match(js, /server\.agent\.remove\.preview/);
  assert.match(js, /server\.agent\.remove/);
  assert.match(js, /STALE_CONNECTIVITY_GENERATION/);
  assert.match(js, /STALE_REVISION/);
  assert.match(js, /BLOCKERS_PRESENT/);
  assert.match(js, /idempotencyStore/);
  assert.match(js, /agent_removed_requires_reenrollment/);
  assert.match(js, /Unavailable/);
});

test('contains no secrets or live endpoints and documents fidelity gaps', () => {
  assert.doesNotMatch(html + js, /ghp_|sk-|Bearer\s+[A-Za-z0-9]{20,}/);
  assert.match(readme, /Mock/);
  assert.match(readme, /05be9e1160/);
  assert.match(readme, /WebLayout/);
  assert.match(readme, /AppLayout/);
});
