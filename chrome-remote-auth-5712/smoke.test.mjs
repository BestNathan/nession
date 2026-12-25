import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const dir = dirname(fileURLToPath(import.meta.url));
const html = await readFile(resolve(dir, 'index.html'), 'utf8');
const css = await readFile(resolve(dir, 'styles.css'), 'utf8');
const js = await readFile(resolve(dir, 'app.js'), 'utf8');

// 1. Structured prototype frame v1 & required gallery/source slots
assert.match(html, /<body\s+data-nession-prototype-frame="v1">/, 'must opt into frame v1');
assert.equal([...html.matchAll(/<a\s+data-nession-gallery-link\s+href="\.\.\/\.\.\/#\/prototypes"/g)].length, 1, 'exactly one gallery link');
assert.equal([...html.matchAll(/<a\b[^>]*\bdata-nession-source-link\b[^>]*\bhref="[^"]+"/g)].length, 1, 'exactly one source link');
assert.ok(html.includes('../prototype-frame-2758/frame.css'), 'reuses shared frame.css');
assert.ok(html.includes('../prototype-frame-2758/frame.js'), 'reuses shared frame.js');
assert.ok(!/manifest\.json/.test(js), 'must not fetch manifest.json or rewrite source link');

// 2. External harness & companion stay strictly outside #product
const productIdx = html.indexOf('<div id="product"');
const companionIdx = html.indexOf('class="cra-companion"');
const scenarioIdx = html.indexOf('data-cra-scenario');
assert.ok(productIdx > 0 && scenarioIdx < productIdx, 'scenario controls must be outside #product');
assert.ok(companionIdx > productIdx, 'extension popup companion must be outside #product');

// 3. Required viewports & surfaces present
for (const size of ['1180', '1024', '390', '375']) {
  assert.ok(html.includes(`data-np-size="${size}"`), `missing viewport preset ${size}`);
}
for (const surface of ['workspace', 'mcp-trusted', 'mcp-handoff']) {
  assert.ok(html.includes(`data-cra-surface="${surface}"`), `missing surface ${surface}`);
}

// 4. CSS does not override .np-* frame selectors or use window.innerWidth for layout
assert.ok(!/^\.np-/m.test(css), 'must not override .np-* review frame selectors');
assert.ok(!/window\.innerWidth/.test(js), 'must drive mode from np:resize / device width, not window.innerWidth');
assert.ok(/np:resize/.test(js), 'must listen to np:resize');

// 5. No iframe usage for remote page capture
assert.ok(!/<iframe/i.test(html) && !/createElement\(['"]iframe/i.test(js), 'must never render remote pages in an iframe');

// 6. All #5712 key scenarios & fail-closed states present
for (const token of [
  'connected-request',
  'cross-origin',
  'remembered-policy',
  'permission-missing',
  'offline-reconnect',
  'pending-timeout',
  'unsupported-legacy',
  'local_setup_required',
  'handoff-to-nession',
  'Allow once',
  'Always allow',
  'Deny',
  'Revoke',
]) {
  assert.ok(js.includes(token), `missing required scenario/action: ${token}`);
}

console.log('chrome-remote-auth-5712 smoke: 6/6 assertion groups passed');
