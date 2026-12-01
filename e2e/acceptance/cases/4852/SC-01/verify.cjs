'use strict';
// #4852 SC-01: the trusted verification-tier matrix classifies product Skill
// bundles under `skills/` as a known shared build input (the Rust/native
// `include_bytes!` asset class owned by `scripts/ci/quality-scope.mjs`). A
// skills-only diff needs no audit, keeps an integration floor and reports the
// `rust` build component; a diff that also touches classified code keeps its
// components without an audit, while a look-alike path outside `skills/` and
// every genuinely unclassified path still fail closed.
const fs = require('node:fs');
const path = require('node:path');
const {
  run, checked, targetSha,
} = require('../../../shared/control-mode-cases.cjs');

const root = path.resolve(__dirname, '../../../../..');

run(({ evidence }) => {
  const sha = targetSha();
  checked('node', ['scripts/verification-tier-policy.mjs', 'self-test'], 30000);

  const policy = fs.readFileSync(path.join(root, 'scripts/verification-tier-policy.mjs'), 'utf8');
  if (!policy.includes('skills\\/') || !policy.includes('embedded-skill-asset')) {
    throw new Error('the verification-tier policy does not classify the skills/ bundle tree as an embedded build input');
  }

  const replay = `
import { assessChangedPaths } from './scripts/verification-tier-policy.mjs';
const skill = assessChangedPaths(['skills/nession/SKILL.md']);
const bundle = assessChangedPaths(['skills/nession/SKILL.md', 'skills/nession/references/mcp.md']);
const merged = assessChangedPaths([
  'skills/nession/SKILL.md',
  'skills/nession/references/mcp.md',
  'crates/nession-mcp/src/canonical.rs',
  'e2e/acceptance/cases/4852/SC-01/verify.cjs',
]);
const similar = assessChangedPaths(['skills-other/SKILL.md']);
const unknown = assessChangedPaths(['terraform/main.tf']);
const fail = (message) => { throw new Error(message); };
if (skill.needsAudit) fail('a skills-only diff required an audit');
if (skill.floor !== 'verification:integration') fail('a skills-only diff did not raise the integration floor');
if (JSON.stringify(skill.components) !== JSON.stringify(['rust']))
  fail('a skills-only diff did not classify as the Rust build component');
if (!skill.reasons.some(reason => reason.startsWith('embedded-skill-asset:')))
  fail('a skills-only diff did not report the embedded Skill asset input');
if (bundle.needsAudit || bundle.floor !== 'verification:integration')
  fail('a multi-file product Skill diff did not classify as a known build input');
if (merged.needsAudit)
  fail('a merged diff that includes skills/ still required an audit');
if (!similar.needsAudit)
  fail('a look-alike path outside skills/ no longer fails closed');
if (!unknown.needsAudit)
  fail('an unclassified path no longer fails closed');
console.log(JSON.stringify({
  skill: { floor: skill.floor, needs_audit: skill.needsAudit, components: skill.components, reasons: skill.reasons },
  bundle: { floor: bundle.floor, needs_audit: bundle.needsAudit, components: bundle.components },
  merged: { floor: merged.floor, needs_audit: merged.needsAudit, components: merged.components },
  similar: { needs_audit: similar.needsAudit },
  unknown: { needs_audit: unknown.needsAudit },
}));
`;
  const output = checked('node', ['--input-type=module', '-e', replay], 30000).trim();
  const parsed = JSON.parse(output.split('\n').filter(Boolean).pop());

  evidence.push({
    type: 'runtime',
    value: 'exact SHA ' + sha + ': the verification-tier self-test passes; a skills-only diff is ' +
      parsed.skill.floor + ' with the ' + parsed.skill.components.join('+') +
      ' build component and the embedded-skill-asset reason, and needs no audit',
  });
  evidence.push({
    type: 'runtime',
    value: 'a merged diff containing skills/ plus crate/e2e paths stays audit-free at floor ' +
      parsed.merged.floor + ', while skills-other/SKILL.md and a genuinely unclassified path still ' +
      'require an audit (fail-closed preserved)',
  });
  return 'product Skill bundles under skills/ are a known embedded Rust build input for the verification-tier matrix; look-alike and unclassified paths still fail closed';
});
