import assert from 'node:assert/strict';
import { readFileSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import vm from 'node:vm';

const dir = dirname(fileURLToPath(import.meta.url));
const root = dirname(dir);

const html = readFileSync(join(dir, 'index.html'), 'utf8');
const css = readFileSync(join(dir, 'styles.css'), 'utf8');
const js = readFileSync(join(dir, 'app.js'), 'utf8');
const readme = readFileSync(join(dir, 'README.md'), 'utf8');

// 1. Required sibling files exist
for (const file of ['index.html', 'styles.css', 'app.js', 'README.md']) {
  assert.ok(existsSync(join(dir, file)), `missing ${file}`);
}

// 2. Shared presentation frame v1 contract
assert.match(html, /<body\b[^>]*\bdata-nession-prototype-frame="v1"/i, 'missing v1 frame body attr');
assert.equal(
  [...html.matchAll(/<a\s+data-nession-gallery-link\s+href="\.\.\/\.\.\/#\/prototypes"[^>]*>/gi)].length,
  1,
  'must have exactly one gallery link',
);
assert.equal(
  [...html.matchAll(/<a\b(?=[^>]*\bdata-nession-source-link(?:\s|>))(?=[^>]*\bhref="[^"]*")[^>]*>/gi)].length,
  1,
  'must have exactly one source link',
);
assert.ok(html.includes('../prototype-frame-2758/frame.css'), 'must reference shared frame.css');
assert.ok(html.includes('../prototype-frame-2758/frame.js'), 'must reference shared frame.js');

// 3. Security & Pages CSP hygiene: no iframes, no external CDNs, no secrets
assert.doesNotMatch(html, /<iframe\b/i, 'must never use iframe');
assert.doesNotMatch(js, /<iframe\b/i, 'js must never inject iframe');
assert.doesNotMatch(html, /https?:\/\/(?:cdn\.|unpkg\.com|cdnjs\.|fonts\.googleapis)/i, 'no external CDN');
assert.ok(css.includes('--nession-workspace-background'), 'must include canonical --nession-* tokens');

// 4. JS parses cleanly in V8
new vm.Script(js, { filename: 'chrome-workspace-5310/app.js' });

// 5. Gallery and root README catalog include chrome-workspace-5310
const gallery = readFileSync(join(root, 'index.html'), 'utf8');
const rootReadme = readFileSync(join(root, 'README.md'), 'utf8');
assert.ok(gallery.includes('./chrome-workspace-5310/index.html'), 'gallery index.html must link chrome-workspace-5310');
assert.ok(rootReadme.includes('chrome-workspace-5310/index.html'), 'root README.md must link chrome-workspace-5310');

// 6. README documents fixture crop and fidelity boundaries
assert.match(readme, /fixture crop/i, 'README must label Web preview as fixture crop');
assert.match(readme, /5308/, 'README must document #5308 extension popup');

console.log('chrome-workspace-5310 smoke checks passed (6/6 assertions).');
