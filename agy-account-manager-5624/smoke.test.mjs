import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const dir = path.dirname(fileURLToPath(import.meta.url));
const html = fs.readFileSync(path.join(dir, 'index.html'), 'utf8');
const js = fs.readFileSync(path.join(dir, 'app.js'), 'utf8');
const css = fs.readFileSync(path.join(dir, 'styles.css'), 'utf8');
const readme = fs.readFileSync(path.join(dir, 'README.md'), 'utf8');

// 1. Presentation frame & provenance contract
assert.match(html, /data-nession-prototype-frame="v1"/, 'must opt into prototype frame v1');
assert.equal((html.match(/data-nession-gallery-link/g) || []).length, 1, 'exactly one gallery link');
assert.equal((html.match(/data-nession-source-link/g) || []).length, 1, 'exactly one source link');
assert.match(html, /\.\.\/prototype-frame-2758\/frame\.css/, 'must use shared frame.css');
assert.match(html, /\.\.\/prototype-frame-2758\/frame\.js/, 'must use shared frame.js');

// 2. Responsive handoff uses np:resize on device, never outer window.innerWidth
assert.match(js, /addEventListener\('np:resize'/, 'must listen to np:resize');
assert.doesNotMatch(js, /window\.innerWidth/, 'must not rely on outer window.innerWidth');

// 3. Single AppPageHeader owner in App mode, existing Workspace tabs preserved
assert.match(js, /data-testid="app-page-header"/, 'App mode must render single AppPageHeader');
assert.match(js, /label: 'Conversations'/, 'must preserve existing Conversations tab');
assert.match(js, /label: 'Accounts'/, 'must include Accounts tab');

// 4. Core #5624 interaction contracts: explicit import consent, unknown identity, in-use refusal, tombstones
assert.match(js, /data-testid="import-consent-dialog"/, 'must include explicit import consent dialog');
assert.match(js, /Identity unknown \(provisional\)/, 'must surface unknown/provisional identity');
assert.match(js, /agy_account_in_use/, 'must refuse removing in-use account');
assert.match(js, /tombstones\.push/, 'must record tombstone on removal');
assert.match(js, /Discovered/, 'must display separate Discovered count');
assert.match(js, /Verified/, 'must display separate Verified count');
assert.match(js, /Usable \(ACP\)/, 'must display separate Usable (ACP) count');

// 5. Security & synthetic-only hygiene: no raw home paths or real OAuth tokens
for (const [name, content] of [['html', html], ['js', js], ['css', css], ['readme', readme]]) {
  assert.doesNotMatch(content, /\/Users\/|\/home\//, `${name} must not contain raw host paths`);
  assert.doesNotMatch(content, /ya29\.|AIza[0-9A-Za-z_-]{20,}/, `${name} must not contain real tokens`);
}

console.log('agy-account-manager-5624 smoke tests passed (16 assertions).');
