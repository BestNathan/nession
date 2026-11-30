#!/usr/bin/env node
/**
 * Dependency-free source smoke for the #4711 prototype.
 *
 * It checks the review-frame contract and the presence of the product's own
 * state hooks. It does not claim browser, layout or production verification;
 * the README records the Chromium walkthrough separately.
 */
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const html = readFileSync(join(here, 'index.html'), 'utf8');
const js = readFileSync(join(here, 'app.js'), 'utf8');
const css = readFileSync(join(here, 'styles.css'), 'utf8');
const failures = [];

function requireText(haystack, needle, label) {
  if (!haystack.includes(needle)) failures.push(`${label}: missing ${needle}`);
}

requireText(html, 'data-nession-prototype-frame="v1"', 'frame opt-in');
requireText(html, 'data-np-root', 'review root');
requireText(html, 'data-np-device', 'device viewport');
requireText(html, 'data-np-size="1180"', 'Web preset');
requireText(html, 'data-np-size="390"', 'App preset');
requireText(html, 'data-np-reset', 'reset control');
requireText(html, '../prototype-frame-2758/frame.css', 'shared frame css');
requireText(html, '../prototype-frame-2758/frame.js', 'shared frame js');
requireText(html, 'data-nession-gallery-link', 'gallery anchor');
requireText(html, 'data-nession-source-link', 'source anchor');
requireText(html, 'issues/4711', 'requirement link');
requireText(html, 'data-scenario="outdated"', 'outdated scenario');
requireText(html, 'data-scenario="conflict"', 'conflict scenario');
requireText(js, 'externalCommit', 'external invalidation fixture');
requireText(js, 'peekHostPreserved', 'in-place invalidation evidence');
requireText(js, 'materialized', 'applied-value state');
requireText(js, 'conflictArmed', 'draft conflict state');
requireText(css, '#product [hidden]', 'hidden ownership');
requireText(css, '--nession-shell-space-2', 'token-backed spacing');

const forbidden = ['http://', 'https://cdn.', '<script src="https://', 'transform:scale'];
for (const value of forbidden) {
  if (html.includes(value)) failures.push(`unexpected external/scale dependency: ${value}`);
}
if (!js.includes("const mode = width < 600 ? 'app' : 'web'")) {
  failures.push('device-width composition switch is missing');
}

if (failures.length > 0) {
  console.error(failures.join('\n'));
  process.exit(1);
}
console.log('session-env-capsule-4711 smoke: frame contract and product states present');
