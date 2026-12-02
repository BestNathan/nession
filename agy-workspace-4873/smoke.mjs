import fs from 'node:fs';
import path from 'node:path';
import assert from 'node:assert/strict';

const dir = path.dirname(new URL(import.meta.url).pathname);
const html = fs.readFileSync(path.join(dir, 'index.html'), 'utf8');
const js = fs.readFileSync(path.join(dir, 'app.js'), 'utf8');
const css = fs.readFileSync(path.join(dir, 'styles.css'), 'utf8');
const readme = fs.readFileSync(path.join(dir, 'README.md'), 'utf8');

// 1. Frame contract
assert.match(html, /data-nession-prototype-frame="v1"/, 'must opt into v1 presentation frame');
assert.match(html, /data-nession-gallery-link/, 'must expose gallery anchor');
assert.match(html, /data-nession-source-link/, 'must expose source anchor');
assert.match(html, /data-np-size="1180"/, 'must include Web 1180');
assert.match(html, /data-np-size="1024"/, 'must include Web 1024');
assert.match(html, /data-np-size="390"/, 'must include App 390');
assert.match(html, /data-np-size="375"/, 'must include App 375');

// 2. Required scenarios & boundaries
for (const scenario of ['bound-idle', 'busy', 'approval', 'stale-cursor', 'absent', 'unobservable', 'ambiguous']) {
  assert.ok(html.includes(`data-scenario="${scenario}"`), `missing scenario button: ${scenario}`);
  assert.ok(js.includes(scenario), `missing scenario state: ${scenario}`);
}

// 3. No login / OAuth / Profile UX inside product
assert.ok(!/Log in with Google|Sign in|OAuth login|Profile selector/i.test(js), 'product mock must not render login/Profile UI');

// 4. Single App header owner
assert.match(js, /data-app-header-owner="single"/, 'App mode must declare single header owner');
assert.ok(css.includes('.ns-app-header'), 'styles must include single App header');
assert.ok(readme.includes('#4873'), 'README must reference Issue #4873');

console.log('agy-workspace-4873 smoke test passed (all assertions ok)');
