'use strict';
// #5719 SC-01: the trusted verification-tier matrix classifies first-party
// Chrome MV3 extension files under `extensions/chrome/` as a known native
// runtime input owned by `Gate chrome-native-linux`. Single-file, multi-file,
// and cross-component (PR #5716-shaped) diffs require no out-of-band Audit
// decision while look-alike paths outside `extensions/chrome/` and genuinely
// unclassified paths still fail closed.
const fs = require('node:fs');
const path = require('node:path');
const {
  run, checked, targetSha,
} = require('../../../shared/control-mode-cases.cjs');

const root = path.resolve(__dirname, '../../../../..');

run(({ evidence }) => {
  const sha = targetSha();
  checked('node', ['scripts/verification-tier-policy.mjs', 'self-test'], 30000);
  checked('node', ['scripts/issue-e2e-merge-selection.mjs', 'self-test'], 30000);

  const policy = fs.readFileSync(path.join(root, 'scripts/verification-tier-policy.mjs'), 'utf8');
  if (!policy.includes('extensions\\/chrome\\/') || !policy.includes('chrome-extension-runtime')) {
    throw new Error('the verification-tier policy does not classify extensions/chrome/ as a known native runtime input');
  }

  const replay = `
import { assessChangedPaths } from './scripts/verification-tier-policy.mjs';
const single = assessChangedPaths(['extensions/chrome/src/background.ts']);
const bundle = assessChangedPaths([
  'extensions/chrome/README.md',
  'extensions/chrome/popup.css',
  'extensions/chrome/popup.html',
  'extensions/chrome/src/background.ts',
  'extensions/chrome/src/commands.ts',
  'extensions/chrome/src/messages.ts',
  'extensions/chrome/src/popup.ts',
  'extensions/chrome/test/browser.test.mjs',
]);
const merged = assessChangedPaths([
  'extensions/chrome/src/background.ts',
  'extensions/chrome/test/browser.test.mjs',
  'crates/nession-chrome/src/auth.rs',
  'web/src/capabilities/chrome/ChromePlugin.ts',
  'e2e/tests/browser/chrome-workspace.spec.ts',
  'e2e/acceptance/cases/5719/SC-01/verify.cjs',
]);
const otherExt = assessChangedPaths(['extensions/other/manifest.json']);
const lookAlike = assessChangedPaths(['extensions-other/chrome/manifest.json']);
const unknown = assessChangedPaths(['terraform/main.tf']);
const fail = (message) => { throw new Error(message); };
if (single.needsAudit) fail('a single extensions/chrome file required an audit');
if (single.floor !== 'verification:integration') fail('extensions/chrome did not raise the integration floor');
if (JSON.stringify(single.components) !== JSON.stringify(['chrome-extension']))
  fail('extensions/chrome did not report the chrome-extension component');
if (!single.reasons.some(reason => reason.startsWith('chrome-extension-runtime:')))
  fail('extensions/chrome did not report the chrome-extension-runtime reason');
if (bundle.needsAudit || bundle.floor !== 'verification:integration')
  fail('a multi-file extensions/chrome diff required an audit or lowered floor');
if (merged.needsAudit || merged.floor !== 'verification:integration')
  fail('a PR #5716-shaped cross-component diff required an audit');
if (!otherExt.needsAudit) fail('extensions/other/manifest.json no longer fails closed');
if (!lookAlike.needsAudit) fail('extensions-other/chrome/manifest.json no longer fails closed');
if (!unknown.needsAudit) fail('terraform/main.tf no longer fails closed');
console.log(JSON.stringify({
  single: { floor: single.floor, needs_audit: single.needsAudit, components: single.components },
  bundle: { floor: bundle.floor, needs_audit: bundle.needsAudit, components: bundle.components },
  merged: { floor: merged.floor, needs_audit: merged.needsAudit, components: merged.components },
  otherExt: { needs_audit: otherExt.needsAudit },
  lookAlike: { needs_audit: lookAlike.needsAudit },
  unknown: { needs_audit: unknown.needsAudit },
}));
`;
  const output = checked('node', ['--input-type=module', '-e', replay], 30000).trim();
  const parsed = JSON.parse(output.split('\n').filter(Boolean).pop());

  evidence.push({
    type: 'runtime',
    value: 'exact SHA ' + sha + ': verification-tier and merge-selection self-tests pass; ' +
      'extensions/chrome single-file and multi-file diffs classify as ' + parsed.single.components.join('+') +
      ' at floor ' + parsed.single.floor + ' with chrome-extension-runtime reason and needs_audit=false',
  });
  evidence.push({
    type: 'runtime',
    value: 'a PR #5716-shaped diff (extensions/chrome + crates + web + e2e) stays audit-free at floor ' +
      parsed.merged.floor + ', while extensions/other/manifest.json, extensions-other/chrome/manifest.json, ' +
      'and terraform/main.tf still fail closed (needs_audit=true)',
  });
  return 'extensions/chrome runtime paths are classified as a known native runtime input; look-alike and unclassified paths still fail closed';
});
