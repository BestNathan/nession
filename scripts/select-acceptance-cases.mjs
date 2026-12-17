#!/usr/bin/env node
// Canonical trusted workflow selector for source-aligned Acceptance Cases.
// Source checkout supplies *data* (Case manifests), not trust or SC eligibility.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { discoverCases, CASE_HOSTS, CASE_PLATFORMS, CASE_RUNNERS, REMOTE_STAGING_PROFILE } from '../e2e/acceptance/contract/cases.mjs';
import { buildAcceptanceContext } from './acceptance-executor.mjs';
import { acceptancePlan, acceptancePlanSection, canonicalAcceptanceStage } from './acceptance-plan.mjs';
import { validateCaseSelection } from './acceptance-case-selection-contract.mjs';

const SELF = fileURLToPath(import.meta.url);

export function selectTrustedCases({
  issueNumbers, issues, stage, targetSha, runId, requested = '',
  runtime = '', platform = '', runner = '', host = '',
  sourceCaseRoot, deploymentBinding = null,
}) {
  if (!Array.isArray(issueNumbers) || !Array.isArray(issues)) throw new Error('Issue inputs must be arrays');
  if (!/^[0-9a-f]{40}$/i.test(targetSha)) throw new Error('target must be an exact 40-byte hexadecimal SHA');
  if (platform && !CASE_PLATFORMS.has(platform)) throw new Error('unsupported Acceptance platform: ' + platform);
  if (runner && !CASE_RUNNERS.has(runner)) throw new Error('unsupported Acceptance runner: ' + runner);
  if (host && !CASE_HOSTS.has(host)) throw new Error('unsupported Acceptance host: ' + host);
  if (host && platform !== 'macos') throw new Error('Acceptance host routing requires platform=macos');
  const manifests = discoverCases(sourceCaseRoot).map(({ manifest }) => manifest);
  const manifestByKey = new Map(
    manifests.map((item) => [item.issue + '/' + item.criterion, item]),
  );
  const selected = manifests
    .filter((item) => item.runtime !== REMOTE_STAGING_PROFILE)
    .filter((item) => issueNumbers.includes(Number(item.issue)))
    .filter((item) => canonicalAcceptanceStage(item.stage) === canonicalAcceptanceStage(stage))
    .filter((item) => !requested || item.criterion === requested)
    .filter((item) => !runtime || item.runtime === runtime)
    .filter((item) => !platform || item.platform === platform || item.platform === 'both')
    .filter((item) => !runner || item.runner === runner)
    .filter((item) => !host || item.host === host)
    .map(({ issue, criterion, platform: platformName, runner: runnerName, host: hostName, runtime: runtimeName, verifiers }) => ({
      issue, criterion, platform: platformName, runner: runnerName, host: hostName, runtime: runtimeName,
      needs_browser: verifiers.some((item) => item.type === 'browser'),
    }));
  // A `when: deployed` criterion carries a `post-merge` compatibility Case,
  // but the executor only makes it eligible with an authenticated deployment
  // binding for its environment. Without one — every ordinary push — the Case
  // is not selectable; selecting it anyway would fail each main push as
  // "wrong-stage/unknown" once the Issue merges.
  const selectable = deploymentBinding
    ? selected
    : selected.filter((item) => {
      const issue = issues.find((candidate) => Number(candidate.number) === Number(item.issue));
      const plan = issue ? acceptancePlan(issue.body) : null;
      return plan?.get(item.criterion)?.when !== 'deployed';
    });
  const selectedKeys = new Set(selectable.map((item) => item.issue + '/' + item.criterion));
  const expected = [];
  for (const issueNumber of issueNumbers) {
    const issue = issues.find((item) => Number(item.number) === issueNumber);
    if (!issue) throw new Error('missing trusted Issue contract #' + issueNumber);
    const context = buildAcceptanceContext(issue, stage, {
      targetRef: targetSha, runId, method: 'case', deploymentBinding,
    });
    const explicit = acceptancePlanSection(issue.body) !== null;
    for (const criterion of context.criteria) {
      const key = issueNumber + '/' + criterion.criterion;
      // A Case declared for another OS belongs to that platform's job; every
      // platform covers only its own Cases. A genuinely missing Case is still
      // expected on both platforms and fails closed there.
      const manifest = manifestByKey.get(key);
      if (platform && manifest && manifest.platform !== platform && manifest.platform !== 'both') continue;
      // A Case declared for another runner lane belongs to that lane. The
      // standard lane must not report a live-CLI Case missing (and vice
      // versa); a genuinely absent Case is still expected in its own lane.
      if (runner && manifest && manifest.runner !== runner) continue;
      // A Case declared for another macOS host lane belongs to that lane. The
      // hosted lane must not report a self-hosted-eligible Case missing (and
      // vice versa); a genuinely absent Case still fails closed.
      if (host && platform === 'macos' && manifest && manifest.host !== host) continue;
      // Explicit Case-method obligations must be present. Historical issues
      // without a declared Method retain only their existing source Cases:
      // forcing a Case for all legacy Agent-validated SCs would break them.
      if (explicit || selectedKeys.has(key)) expected.push(key);
    }
  }
  // A manual macOS dispatch schedules both host lanes. The lane that does not
  // own the requested Case is an explicit empty no-op; if the manifest is
  // missing, wrong-stage, or wrong-platform, validation below still fails.
  let hostExcludedRequested = false;
  if (requested && platform === 'macos' && host && issueNumbers.length === 1) {
    const requestedManifest = manifestByKey.get(issueNumbers[0] + '/' + requested);
    if (requestedManifest && requestedManifest.host !== host &&
        canonicalAcceptanceStage(requestedManifest.stage) === canonicalAcceptanceStage(stage) &&
        (!runtime || requestedManifest.runtime === runtime) &&
        (!runner || requestedManifest.runner === runner) &&
        (requestedManifest.platform === platform || requestedManifest.platform === 'both')) {
      hostExcludedRequested = true;
    }
  }
  const coverage = validateCaseSelection({
    stage, issueNumbers, expected, selected: selectable, requested,
    laneExcluded: hostExcludedRequested,
  });
  if (coverage.missing.length) {
    throw new Error('mandatory Case-method coverage missing: ' + coverage.missing.join(', '));
  }
  return { selected: selectable, coverage };
}

function issueBody(stage, withPlan = false) {
  const codeFence = String.fromCharCode(96).repeat(3);
  return [
    '## Success Criteria', '- [ ] SC-01 case obligation', '- [ ] SC-02 agent observation', '',
    '## Acceptance Report', '| Criterion | Stage | Result | Evidence |',
    '|---|---|---|---|',
    '| SC-01 | ' + stage + ' | Pending | awaiting run |',
    '| SC-02 | ' + stage + ' | Pending | awaiting run |', '',
    ...(withPlan ? [
      '## Acceptance Plan', codeFence + 'yaml', 'acceptance:',
      '  SC-01:', '    when: merged', '    branch: staging', '    method: case',
      '  SC-02:', '    when: merged', '    branch: staging', '    method: agent',
      codeFence, '',
    ] : []),
    '## Product alignment', '- [x] aligned', '**Status:** Approved',
  ].join('\n');
}

function postMergeIssueBody() {
  const codeFence = String.fromCharCode(96).repeat(3);
  return [
    '## Success Criteria', '- [ ] SC-01 case obligation', '- [ ] SC-02 agent observation', '',
    '## Acceptance Report', '| Criterion | Result | Evidence |',
    '|---|---|---|',
    '| SC-01 | Pending | awaiting main run |',
    '| SC-02 | Pending | awaiting main run |', '',
    '## Acceptance Plan', codeFence + 'yaml', 'acceptance:',
    '  SC-01:', '    when: merged', '    branch: main', '    method: case',
    '  SC-02:', '    when: merged', '    branch: main', '    method: agent',
    codeFence, '',
    '## Product alignment', '- [x] aligned', '**Status:** Approved',
  ].join('\n');
}

function deployedIssueBody() {
  const codeFence = String.fromCharCode(96).repeat(3);
  return [
    '## Success Criteria', '- [ ] SC-01 deployed case', '',
    '## Acceptance Report', '| Criterion | Result | Evidence |',
    '|---|---|---|',
    '| SC-01 | Pending | awaiting deployment |', '',
    '## Acceptance Plan', codeFence + 'yaml', 'acceptance:',
    '  SC-01:', '    when: deployed', '    environment: staging', '    method: case',
    codeFence, '',
    '## Product alignment', '- [x] aligned', '**Status:** Approved',
  ].join('\n');
}

function selfTest() {
  const root = fs.mkdtempSync(path.join(process.env.RUNNER_TEMP || '/tmp', 'acceptance-selector-'));
  try {
    const dir = path.join(root, '42', 'SC-01'); fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, 'case.yaml'),
      'schema_version: 1\nissue: 42\ncriterion: SC-01\nstage: staging\nruntime: full-stack-local\nverifiers:\n  - type: runtime\n    entry: verify.js\nresult_policy: all-pass\n');
    fs.writeFileSync(path.join(dir, 'verify.js'), '// fixture verifier');
    const base = { issueNumbers: [42], stage: 'staging', targetSha: 'a'.repeat(40),
      runId: 10, sourceCaseRoot: root };
    const issue = { number: 42, title: 'Fixture', body: issueBody('staging', true) };
    const selected = selectTrustedCases({ ...base, issues: [issue] });
    assert.deepEqual(selected.coverage.expected, ['42/SC-01']);
    assert.equal(selected.selected.length, 1);
    assert.equal(selected.selected[0].needs_browser, false);
    assert.throws(() => selectTrustedCases({ ...base, issues: [issue], runtime: 'wrong' }),
      /no source-aligned Cases selected|mandatory Case-method coverage missing/);
    assert.throws(() => selectTrustedCases({ ...base, issues: [issue], requested: 'SC-02' }),
      /manual Case selection missing/);
    fs.rmSync(dir, { recursive: true });
    assert.throws(() => selectTrustedCases({ ...base, issues: [issue] }), /no source-aligned Cases selected/);
    const legacy = { ...issue, body: issueBody('staging') };
    assert.equal(selectTrustedCases({ ...base, issues: [legacy] }).coverage.status, 'not-applicable');
    assert.throws(() => selectTrustedCases({ ...base, issues: [issue], targetSha: 'main' }), /exact/);

    // A macOS-only Case belongs to the macOS job; the Linux job must not
    // require it and the macOS job must select exactly it. An unknown platform
    // fails closed instead of silently running on either OS.
    const macDir = path.join(root, '44', 'SC-01'); fs.mkdirSync(macDir, { recursive: true });
    fs.writeFileSync(path.join(macDir, 'case.yaml'),
      'schema_version: 1\nissue: 44\ncriterion: SC-01\nstage: staging\nplatform: macos\nruntime: full-stack-local\nverifiers:\n  - type: runtime\n    entry: verify.js\nresult_policy: all-pass\n');
    fs.writeFileSync(path.join(macDir, 'verify.js'), '// macOS fixture verifier');
    const macIssue = { number: 44, title: 'macOS fixture', body: issueBody('staging', true) };
    const macBase = { ...base, issueNumbers: [44], issues: [macIssue] };
    const linuxJob = selectTrustedCases({ ...macBase, platform: 'linux' });
    assert.equal(linuxJob.selected.length, 0);
    assert.equal(linuxJob.coverage.status, 'not-applicable');
    const macJob = selectTrustedCases({ ...macBase, platform: 'macos' });
    assert.deepEqual(macJob.coverage.expected, ['44/SC-01']);
    assert.equal(macJob.selected.length, 1);
    assert.equal(macJob.selected[0].platform, 'macos');
    assert.equal(selectTrustedCases(macBase).selected.length, 1);
    assert.throws(() => selectTrustedCases({ ...macBase, platform: 'windows' }),
      /unsupported Acceptance platform/);

    // One dual-native Case must be selected independently by both OS jobs;
    // neither platform may silently mark it Not Required.
    const bothDir = path.join(root, '45', 'SC-01');
    fs.mkdirSync(bothDir, { recursive: true });
    fs.writeFileSync(path.join(bothDir, 'case.yaml'),
      'schema_version: 1\nissue: 45\ncriterion: SC-01\nstage: staging\nplatform: both\nruntime: full-stack-local\nverifiers:\n  - type: runtime\n    entry: verify.js\nresult_policy: all-pass\n');
    fs.writeFileSync(path.join(bothDir, 'verify.js'), '// dual-native fixture');
    const bothIssue = { ...issue, number: 45, body: issueBody('staging', true) };
    for (const os of ['linux', 'macos']) {
      const selectedBoth = selectTrustedCases({
        ...base, issueNumbers: [45], issues: [bothIssue], platform: os,
      });
      assert.deepEqual(selectedBoth.coverage.expected, ['45/SC-01']);
      assert.equal(selectedBoth.selected.length, 1);
      assert.equal(selectedBoth.selected[0].platform, 'both');
    }

    // A live-CLI Case belongs to the credentialed lane. The standard lane
    // must not select it or report it missing, and the live lane must select
    // exactly it; an unknown runner fails closed.
    const liveDir = path.join(root, '46', 'SC-01');
    fs.mkdirSync(liveDir, { recursive: true });
    fs.writeFileSync(path.join(liveDir, 'case.yaml'),
      'schema_version: 1\nissue: 46\ncriterion: SC-01\nstage: staging\nrunner: live-cli\nruntime: full-stack-local\nverifiers:\n  - type: runtime\n    entry: verify.js\nresult_policy: all-pass\n');
    fs.writeFileSync(path.join(liveDir, 'verify.js'), '// live CLI fixture');
    const liveIssue = { ...issue, number: 46, body: issueBody('staging', true) };
    const liveBase = { ...base, issueNumbers: [46], issues: [liveIssue] };
    const standardLane = selectTrustedCases({ ...liveBase, runner: 'standard' });
    assert.equal(standardLane.selected.length, 0);
    assert.equal(standardLane.coverage.status, 'not-applicable');
    const liveLane = selectTrustedCases({ ...liveBase, runner: 'live-cli' });
    assert.deepEqual(liveLane.coverage.expected, ['46/SC-01']);
    assert.equal(liveLane.selected.length, 1);
    assert.equal(liveLane.selected[0].runner, 'live-cli');
    assert.throws(() => selectTrustedCases({ ...liveBase, runner: 'windows' }),
      /unsupported Acceptance runner/);

    // A macOS-capable Case may prefer the self-hosted ARM64 lane while
    // keeping the default hosted/clean lane for launchd, clean-identity and
    // Intel-specific Cases. Each host lane selects only its own Cases, and a
    // manual request for a Case owned by the other lane is an explicit
    // no-op on this lane rather than a false missing failure.
    const selfDir = path.join(root, '47', 'SC-01');
    fs.mkdirSync(selfDir, { recursive: true });
    fs.writeFileSync(path.join(selfDir, 'case.yaml'),
      'schema_version: 1\nissue: 47\ncriterion: SC-01\nstage: post-merge\nplatform: both\nruntime: full-stack-local\nverifiers:\n  - type: runtime\n    entry: verify.js\nresult_policy: all-pass\n');
    fs.writeFileSync(path.join(selfDir, 'host.json'), JSON.stringify({ host: 'self-hosted' }) + '\n');
    fs.writeFileSync(path.join(selfDir, 'verify.js'), '// self-hosted macOS fixture');
    const selfIssue = { ...issue, number: 47, body: postMergeIssueBody() };
    const selfBase = {
      ...base, issueNumbers: [47], issues: [selfIssue], stage: 'post-merge', platform: 'macos',
    };
    const selfHostedLane = selectTrustedCases({ ...selfBase, host: 'self-hosted' });
    assert.deepEqual(selfHostedLane.coverage.expected, ['47/SC-01']);
    assert.equal(selfHostedLane.selected.length, 1);
    assert.equal(selfHostedLane.selected[0].host, 'self-hosted');
    const hostedLane = selectTrustedCases({ ...selfBase, host: 'github-hosted' });
    assert.equal(hostedLane.selected.length, 0);
    assert.equal(hostedLane.coverage.status, 'not-applicable');
    assert.equal(selectTrustedCases({ ...selfBase, host: 'github-hosted', requested: 'SC-01' })
      .coverage.status, 'not-applicable');
    assert.throws(() => selectTrustedCases({ ...selfBase, host: 'self-hosted', requested: 'SC-02' }),
      /manual Case selection missing/);
    const legacyMac = selectTrustedCases({ ...macBase, platform: 'macos', host: 'github-hosted' });
    assert.equal(legacyMac.selected.length, 1);
    assert.equal(legacyMac.selected[0].host, 'github-hosted');
    assert.equal(selectTrustedCases({ ...macBase, platform: 'macos', host: 'self-hosted', requested: 'SC-01' })
      .coverage.status, 'not-applicable');
    assert.throws(() => selectTrustedCases({ ...macBase, platform: 'macos', host: 'windows' }),
      /unsupported Acceptance host/);
    assert.throws(() => selectTrustedCases({ ...macBase, platform: 'linux', host: 'github-hosted' }),
      /host routing requires platform=macos/);

    // A `when: deployed` criterion's post-merge compatibility Case exists in
    // the tree, but without an authenticated binding the executor makes the
    // criterion ineligible — the selector must not count the Case as
    // unexpected on an ordinary push, and must select it only for its own
    // attested environment.
    const deployedDir = path.join(root, '43', 'SC-01'); fs.mkdirSync(deployedDir, { recursive: true });
    fs.writeFileSync(path.join(deployedDir, 'case.yaml'),
      'schema_version: 1\nissue: 43\ncriterion: SC-01\nstage: post-merge\nruntime: full-stack-local\nverifiers:\n  - type: runtime\n    entry: verify.js\nresult_policy: all-pass\n');
    fs.writeFileSync(path.join(deployedDir, 'verify.js'), '// deployed fixture verifier');
    const deployedIssue = { number: 43, title: 'Deployed fixture', body: deployedIssueBody() };
    const postBase = { ...base, issueNumbers: [43], stage: 'post-merge' };
    const plain = selectTrustedCases({ ...postBase, issues: [deployedIssue] });
    assert.equal(plain.selected.length, 0);
    assert.equal(plain.coverage.status, 'not-applicable');
    const bound = selectTrustedCases({ ...postBase, issues: [deployedIssue],
      deploymentBinding: { environment_id: 'staging', attested: true } });
    assert.deepEqual(bound.coverage.expected, ['43/SC-01']);
    assert.equal(bound.selected.length, 1);
    assert.throws(() => selectTrustedCases({ ...postBase, issues: [deployedIssue],
      deploymentBinding: { environment_id: 'production', attested: true } }),
    /wrong-stage\/unknown|no source-aligned Cases/);
    fs.writeFileSync(path.join(deployedDir, 'case.yaml'),
      'schema_version: 1\nissue: 43\ncriterion: SC-01\nstage: post-merge\nruntime: remote-staging\nverifiers:\n  - type: protocol\n    entry: assertion.json\nresult_policy: all-pass\n');
    fs.writeFileSync(path.join(deployedDir, 'assertion.json'), '{"operation":"mcp-catalog"}');
    assert.equal(selectTrustedCases({ ...postBase, issues: [deployedIssue] }).selected.length, 0);
    assert.throws(() => selectTrustedCases({ ...postBase, issues: [deployedIssue],
      deploymentBinding: { environment_id: 'staging', attested: true } }),
    /coverage missing|no source-aligned Cases/);
    console.log('trusted Acceptance Case selection: method separation, platform/runner/host routing, '
      + 'missing coverage, and deployed-binding negatives passed');
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}

function main() {
  const mode = process.argv[2];
  if (mode === 'self-test') return selfTest();
  if (mode !== 'select') throw new Error('usage: select-acceptance-cases.mjs <self-test|select ROOT ISSUE_JSON_DIR SELECTED_JSON COVERAGE_JSON>');
  const [caseRoot, issueDir, selectedPath, coveragePath] = process.argv.slice(3);
  if (!caseRoot || !issueDir || !selectedPath || !coveragePath) throw new Error('missing selector paths');
  const deploymentBindingFile = process.env.DEPLOYMENT_BINDING_FILE ?? '';
  const deploymentBinding = deploymentBindingFile
    ? JSON.parse(fs.readFileSync(deploymentBindingFile, 'utf8'))
    : null;
  const issueNumbers = JSON.parse(process.env.ISSUE_NUMBERS ?? '[]').map(Number);
  const issues = issueNumbers.map(number =>
    JSON.parse(fs.readFileSync(path.join(issueDir, number + '.json'), 'utf8')));
  const { selected, coverage } = selectTrustedCases({
    issueNumbers, issues,
    stage: process.env.ACCEPTANCE_STAGE,
    targetSha: process.env.TARGET_SHA,
    runId: Number(process.env.GITHUB_RUN_ID),
    requested: process.env.MANUAL_CRITERION ?? '',
    runtime: process.env.RUNTIME_PROFILE ?? '',
    platform: process.env.ACCEPTANCE_PLATFORM ?? '',
    runner: process.env.ACCEPTANCE_RUNNER ?? '',
    host: process.env.ACCEPTANCE_HOST ?? '',
    sourceCaseRoot: caseRoot,
    deploymentBinding,
  });
  fs.writeFileSync(selectedPath, JSON.stringify(selected, null, 2) + '\n');
  fs.writeFileSync(coveragePath, JSON.stringify(coverage, null, 2) + '\n');
  console.log('Source-aligned Cases: ' + selected.length + ', coverage: ' + coverage.status);
}

if (process.argv[1] && path.resolve(process.argv[1]) === SELF) {
  try { main(); }
  catch (error) { console.error(error); process.exitCode = 1; }
}
