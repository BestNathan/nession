#!/usr/bin/env node
// Trusted verification tier vocabulary and risk floor. Labels are intentions,
// never CI/SC verdicts; a mutable Issue label is not a signed execution ticket.
import assert from 'node:assert/strict';
import { pathToFileURL } from 'node:url';

export const VERIFICATION_TIERS = Object.freeze([
  'verification:scoped',
  'verification:integration',
  'verification:full',
]);
const RANK = Object.freeze({
  'verification:scoped': 1,
  'verification:integration': 2,
  'verification:full': 3,
});
const SHA = /^[0-9a-f]{40}$/;
// Container build context and deployment runtime inputs are explicitly L2,
// not unaudited unknown paths. Keep root Dockerfile variants narrow.
const DEPLOYMENT_INPUT = /^(?:deploy\/|Dockerfile(?:\.[A-Za-z0-9_-]+)*$)/;

function names(issue) {
  return (issue?.labels ?? []).map(label =>
    typeof label === 'string' ? label : label?.name).filter(Boolean);
}

// Legacy Issues without a tier remain valid. Multiple tiers are *not* a default.
export function readVerificationTier(issue) {
  const hits = names(issue).filter(label => Object.hasOwn(RANK, label));
  if (hits.length > 1) throw new Error('conflicting verification tier labels: ' + hits.join(', '));
  return { tier: hits[0] ?? VERIFICATION_TIERS[0], explicit: hits.length === 1 };
}

export function combineVerificationTiers(...tiers) {
  if (!tiers.length || tiers.some(t => !Object.hasOwn(RANK, t))) {
    throw new Error('invalid verification tier');
  }
  return tiers.reduce((a,b) => RANK[a] >= RANK[b] ? a : b);
}

// This is a minimum impact floor, not a replacement for Issue E2E selection.
// Unknown paths require an Audit review; they must not produce "not required".
export function assessChangedPaths(paths) {
  if (!Array.isArray(paths) || !paths.length ||
      paths.some(p => typeof p !== 'string' || !p || p.startsWith('/') || p.includes('..'))) {
    throw new Error('unverified changed paths');
  }
  let floor = VERIFICATION_TIERS[0];
  const reasons = [];
  const components = new Set();
  let unknown = false;
  for (const p of paths) {
    // Repository documentation is not a runtime/build input wherever it lives.
    // The canonical instruction files include `.github/AGENTS.md` (with its
    // CLAUDE.md compatibility link); leaving them unclassified made every
    // merged PR that touched scope guidance fail the merge-selection audit
    // even though it could not affect E2E (#2478). The root `AGENTS.md` is the
    // same kind of instruction metadata and was the remaining omission. Root
    // ignore rules are the same kind of repository metadata and cannot affect
    // a browser runtime.
    if (/^(docs\/|\.claude\/|\.gitignore$|AGENTS\.md$|README\.md$|CHANGELOG\.md$|\.github\/[^/]+\.md$)/.test(p)) continue;
    if (/^(plugins\/product\/nession\/|scripts\/agent-plugins\/)/.test(p)) {
      components.add('product-plugin');
      floor = VERIFICATION_TIERS[1];
      reasons.push('product-plugin-release-input:' + p);
    } else if (/^extensions\/chrome\//.test(p)) {
      // First-party Chrome MV3 extension runtime under extensions/chrome/ is a
      // known native runtime input owned by Gate chrome-native-linux
      // (`gates/checks/chrome-native-linux.sh`), not an unaudited unknown path
      // (#5719).
      components.add('chrome-extension');
      floor = VERIFICATION_TIERS[1];
      reasons.push('chrome-extension-runtime:' + p);
    } else if (/^skills\//.test(p)) {
      // Product Skill bundles are not documentation: `include_bytes!` compiles
      // every published file into the Rust/native binaries (the canonical
      // classification is `scripts/ci/quality-scope.mjs`'s `embedded-skill-asset`
      // rule). They are a known shared build input with an integration floor,
      // not an unknown path that needs an out-of-band Audit decision (#4852).
      components.add('rust');
    } else if (/^crates\/nession-(agent|server|protocol|common)\//.test(p)) {
      components.add('agent-server-protocol');
    } else if (/^web\//.test(p)) {
      components.add('web');
    } else if (/^e2e\//.test(p)) {
      components.add('e2e');
    } else if (/^design\//.test(p)) {
      // Design sources, generated tokens and design validation scripts are a
      // build input: the Web bundle imports design/generated, and design
      // gates decide visual evidence. They are a known component, not an
      // unknown path requiring an Audit decision.
      components.add('design');
    } else if (/^pages\//.test(p)) {
      // The public Pages app is its own runtime/build component (#1782).
      components.add('pages');
    } else if (DEPLOYMENT_INPUT.test(p)) {
      components.add('deployment');
    } else if (/^\.github\/workflows\//.test(p)) {
      components.add('workflow');
    } else if (['.dockerignore', '.pnpmfile.cjs', 'package.json', 'pnpm-lock.yaml', 'pnpm-workspace.yaml'].includes(p)) {
      components.add('build-policy');
      floor = VERIFICATION_TIERS[1];
      reasons.push('root-build-input:' + p);
    } else if (/^\.githooks\/(?:pre-commit|pre-push)$/.test(p)) {
      // Narrow, audited repository Git hooks participate in developer/CI
      // quality policy; do not classify arbitrary .githooks/* as known-safe.
      components.add('build-policy');
    } else if (/^(scripts\/|gates\/|automation\/|Cargo\.|justfile$)/.test(p)) {
      components.add('build-policy');
    } else if (/^crates\//.test(p)) {
      components.add('rust');
    } else {
      unknown = true;
    }
    if (DEPLOYMENT_INPUT.test(p) ||
      /^(crates\/nession-(protocol|common)\/|scripts\/(issue-e2e|acceptance-|requirement-acceptance)|e2e\/runner\/|\.github\/workflows\/(e2e-|acceptance-|ci-quality))/.test(p)) {
      floor = VERIFICATION_TIERS[1];
      reasons.push('shared-contract-or-test-infrastructure:' + p);
    }
    // A product Skill change ships in the Agent/Server binaries even though
    // the browser E2E plan may have no browser-obligation; it must never be
    // verified at the scoped floor by path classification alone (#4852).
    if (/^skills\//.test(p)) {
      floor = VERIFICATION_TIERS[1];
      reasons.push('embedded-skill-asset:' + p);
    }
  }
  if (components.size > 1) {
    floor = VERIFICATION_TIERS[1];
    reasons.push('cross-component-diff');
  }
  if (unknown) {
    floor = VERIFICATION_TIERS[1];
    reasons.push('unclassified-change-requires-audit');
  }
  return { floor, reasons: [...new Set(reasons)], components: [...components].sort(), needsAudit: unknown };
}

// A parent L3 Issue does NOT infect a small child merely mentioned by "Refs".
// A full parent gate becomes due only on an explicit closing/milestone action.
export function planVerification({ issues = [], closingIssueNumbers = [], changedPaths,
  audit = null, fullMilestone = false } = {}) {
  const impact = assessChangedPaths(changedPaths);
  const closing = new Set(closingIssueNumbers);
  const tiers = [impact.floor];
  const fullIssues = [];
  for (const issue of issues) {
    const { tier } = readVerificationTier(issue);
    if (tier === VERIFICATION_TIERS[2]) {
      if (closing.has(issue.number) && fullMilestone) {
        fullIssues.push(issue.number);
        tiers.push(tier);
      }
    } else {
      tiers.push(tier);
    }
  }
  // Audit result is only a *proposal*. Its caller must authenticate the SHA,
  // source run/attempt, issue binding and policy digest before trusting it.
  if (audit != null) {
    if (!audit.verified || !SHA.test(audit.target_sha ?? '') ||
        !Object.hasOwn(RANK, audit.tier)) {
      throw new Error('unverified verification audit');
    }
    if (audit.tier === VERIFICATION_TIERS[2]) {
      if (audit.fullApproved === true) tiers.push(audit.tier);
      else tiers.push(VERIFICATION_TIERS[1]);
    } else tiers.push(audit.tier);
  }
  const effectiveTier = combineVerificationTiers(...tiers);
  return {
    schema_version: 1, effective_tier: effectiveTier, changed_path_floor: impact.floor,
    reasons: impact.reasons, components: impact.components,
    needs_audit: impact.needsAudit && !audit,
    full_required: fullIssues.length > 0 || audit?.fullApproved === true && audit.tier === VERIFICATION_TIERS[2],
    full_issue_numbers: fullIssues.sort((a,b) => a-b),
  };
}

function selfTest() {
  const issue = (number, label) => ({ number, labels: label ? [{name:label}] : [] });
  assert.deepEqual(readVerificationTier(issue(1)), { tier: 'verification:scoped', explicit: false });
  assert.equal(readVerificationTier(issue(2, VERIFICATION_TIERS[2])).tier, VERIFICATION_TIERS[2]);
  assert.throws(() => readVerificationTier({labels: VERIFICATION_TIERS}), /conflicting/);
  assert.equal(assessChangedPaths(['crates/nession-agent/src/a.rs']).floor, VERIFICATION_TIERS[0]);
  assert.equal(assessChangedPaths(['crates/nession-agent/src/a.rs','web/src/App.tsx']).floor, VERIFICATION_TIERS[1]);
  assert.equal(assessChangedPaths(['.github/workflows/acceptance-cases.yml']).floor, VERIFICATION_TIERS[1]);
  // #2566: all root Dockerfile variants and canonical deploy scripts are
  // known high-risk build/deploy inputs, not no-op metadata or unknowns.
  const deployment = [
    'Dockerfile.agent', 'Dockerfile.agent.prebuilt',
    'Dockerfile.server', 'Dockerfile.server.prebuilt',
    'deploy/docker-compose.yml', 'deploy/entrypoint-agent.sh',
    'deploy/entrypoint-server.sh', 'deploy/render-server-config.sh',
  ];
  for (const p of deployment) {
    const outcome = assessChangedPaths([p]);
    assert.equal(outcome.needsAudit, false, p);
    assert.equal(outcome.floor, VERIFICATION_TIERS[1], p);
    assert.deepEqual(outcome.components, ['deployment'], p);
  }
  assert.equal(assessChangedPaths([...deployment,'web/src/terminalConfig.ts']).needsAudit, false);
  assert.equal(assessChangedPaths(['Dockerfile.unknown/child']).needsAudit, true);
  assert.throws(() => assessChangedPaths(['deploy/../untrusted']), /unverified/);
  assert.equal(assessChangedPaths(['container/Dockerfile.server']).needsAudit, true);
  assert.equal(assessChangedPaths(['pages/scripts/build.mjs']).needsAudit, false);
  assert.deepEqual(assessChangedPaths(['pages/scripts/build.mjs']).components,['pages']);
  // Design sources/generated tokens are a build input, not an unknown path.
  assert.equal(assessChangedPaths(['design/scripts/visual-vocabulary-source.mjs']).needsAudit, false);
  assert.deepEqual(assessChangedPaths(['design/scripts/visual-vocabulary-source.mjs']).components,['design']);
  assert.equal(assessChangedPaths(['web/src/a.ts','design/scripts/x.mjs']).floor,
    VERIFICATION_TIERS[1]);
  assert.equal(assessChangedPaths(['pages/scripts/build.mjs','e2e/helpers/pagesStandalone.ts']).floor,
    VERIFICATION_TIERS[1]);
  assert.equal(assessChangedPaths(['unmapped/file']).needsAudit, true);
  // Scope documentation under .github/ is documentation, not an audited path.
  assert.equal(assessChangedPaths(['.github/AGENTS.md']).needsAudit, false);
  assert.deepEqual(assessChangedPaths(['.github/AGENTS.md']).components, []);
  assert.equal(assessChangedPaths(['.github/AGENTS.md', '.github/CLAUDE.md']).floor,
    VERIFICATION_TIERS[0]);
  // The root instruction surface is the same kind of documentation. A merged
  // PR that registers a scoped owner there must not require an E2E audit.
  assert.equal(assessChangedPaths(['AGENTS.md']).needsAudit, false);
  assert.deepEqual(assessChangedPaths(['AGENTS.md']).components, []);
  assert.equal(assessChangedPaths(['AGENTS.md']).floor, VERIFICATION_TIERS[0]);
  // Product Skill bundles are `include_bytes!` inputs of the Rust/native
  // binaries (see `scripts/ci/quality-scope.mjs`): a known build component
  // with an integration floor, not an unaudited unknown path. Classifying
  // them must not force a merged-SHA E2E audit (#4852).
  const plugin = assessChangedPaths(['plugins/product/nession/metadata.json']);
  assert.deepEqual(plugin.components, ['product-plugin']);
  assert.equal(plugin.floor, VERIFICATION_TIERS[1]);
  assert.equal(plugin.needsAudit, false);
  const skill = assessChangedPaths(['skills/nession/SKILL.md']);
  assert.equal(skill.needsAudit, false);
  assert.deepEqual(skill.components, ['rust']);
  assert.equal(skill.floor, VERIFICATION_TIERS[1]);
  assert.match(skill.reasons.join(','), /embedded-skill-asset:/);
  // Only the `skills/` bundle tree is a known input; a look-alike path
  // outside it must still require an audit.
  assert.equal(assessChangedPaths(['skills-other/SKILL.md']).needsAudit, true);
  // First-party Chrome MV3 extension runtime under extensions/chrome/ is a
  // known native runtime input owned by Gate chrome-native-linux (#5719).
  const extSingle = assessChangedPaths(['extensions/chrome/src/background.ts']);
  assert.equal(extSingle.needsAudit, false);
  assert.equal(extSingle.floor, VERIFICATION_TIERS[1]);
  assert.deepEqual(extSingle.components, ['chrome-extension']);
  assert.match(extSingle.reasons.join(','), /chrome-extension-runtime:/);
  const extMulti = assessChangedPaths([
    'extensions/chrome/README.md',
    'extensions/chrome/popup.html',
    'extensions/chrome/test/browser.test.mjs',
  ]);
  assert.equal(extMulti.needsAudit, false);
  assert.equal(extMulti.floor, VERIFICATION_TIERS[1]);
  assert.deepEqual(extMulti.components, ['chrome-extension']);
  const extCross = assessChangedPaths([
    'extensions/chrome/src/background.ts',
    'crates/nession-chrome/src/auth.rs',
    'web/src/capabilities/chrome/ChromePlugin.ts',
  ]);
  assert.equal(extCross.needsAudit, false);
  assert.equal(extCross.floor, VERIFICATION_TIERS[1]);
  assert.deepEqual(extCross.components, ['chrome-extension', 'rust', 'web']);
  // Look-alike paths outside extensions/chrome/ must still fail closed.
  assert.equal(assessChangedPaths(['extensions/other/manifest.json']).needsAudit, true);
  assert.equal(assessChangedPaths(['extensions-other/chrome/manifest.json']).needsAudit, true);
  // Only the root file is instruction metadata; the rule must not turn every
  // same-named file in an unmapped directory into a known-safe path.
  assert.equal(assessChangedPaths(['unmapped/AGENTS.md']).needsAudit, true);
  assert.equal(assessChangedPaths(['.githooks/pre-commit','.githooks/pre-push']).needsAudit,false);
  assert.equal(assessChangedPaths(['.githooks/pre-commit','.github/workflows/ci-quality.yml']).floor,
    VERIFICATION_TIERS[1]);
  assert.equal(assessChangedPaths(['.githooks/arbitrary-hook']).needsAudit,true);
  // Root ignore rules are repository metadata; they cannot affect E2E.
  for (const input of ['.dockerignore', '.pnpmfile.cjs', 'package.json', 'pnpm-lock.yaml', 'pnpm-workspace.yaml']) {
    const result = assessChangedPaths([input]);
    assert.equal(result.needsAudit, false);
    assert.equal(result.floor, VERIFICATION_TIERS[1]);
    assert.equal(assessChangedPaths([input + '.bak']).needsAudit, true);
  }
  assert.equal(assessChangedPaths(['.gitignore']).needsAudit, false);
  assert.deepEqual(assessChangedPaths(['.gitignore']).components, []);
  assert.equal(assessChangedPaths(['.gitignore']).floor, VERIFICATION_TIERS[0]);
  // Non-documentation governance files still fail closed.
  assert.equal(assessChangedPaths(['.github/CODEOWNERS']).needsAudit, true);
  assert.equal(assessChangedPaths(['.github/ISSUE_TEMPLATE/bug.md']).needsAudit, true);
  assert.throws(() => assessChangedPaths([]), /unverified/);
  const parent = issue(1645, VERIFICATION_TIERS[2]);
  const child = issue(1953, VERIFICATION_TIERS[0]);
  const base = { issues:[parent,child], changedPaths:['web/src/Terminal.tsx'] };
  assert.equal(planVerification(base).full_required, false);
  assert.equal(planVerification({...base,closingIssueNumbers:[1645]}).full_required, false);
  assert.equal(planVerification({...base,closingIssueNumbers:[1645],fullMilestone:true}).full_required, true);
  assert.equal(planVerification({...base,closingIssueNumbers:[1953],fullMilestone:true}).full_required, false);
  assert.throws(() => planVerification({...base,audit:{tier:'verification:scoped',verified:false,target_sha:'a'.repeat(40)}}), /unverified/);
  const verified = {tier:'verification:full',verified:true,target_sha:'a'.repeat(40)};
  assert.equal(planVerification({...base,audit:verified}).full_required, false);
  assert.equal(planVerification({...base,audit:{...verified,fullApproved:true}}).full_required, true);
  assert.equal(combineVerificationTiers(VERIFICATION_TIERS[0],VERIFICATION_TIERS[1]),VERIFICATION_TIERS[1]);
  console.log('verification-tier-policy: conflict, scoped defaults, risk floor, full milestone and audit negatives passed');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (process.argv[2] !== 'self-test') throw new Error('usage: verification-tier-policy.mjs self-test');
  selfTest();
}
