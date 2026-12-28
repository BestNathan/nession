#!/usr/bin/env node

import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { createRequire } from 'node:module';

import {
  aggregateVerifierResults,
  discoverCases,
  parseCaseYaml,
  validateCaseAgainstAcceptanceContext,
  validateCaseManifest,
} from '../e2e/acceptance/contract/cases.mjs';

import { nativeManagerEnvironment } from '../e2e/acceptance/evaluator/native-manager-environment.mjs';

let cases = 0;
function ok(fn) {
  fn();
  cases += 1;
}
function rejects(fn, pattern) {
  assert.throws(fn, pattern);
  cases += 1;
}
function writeCase(root, issue, criterion, manifest, files = ['verify.js']) {
  const dir = path.join(root, String(issue), criterion);
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, 'case.yaml'), manifest);
  for (const file of files) fs.writeFileSync(path.join(dir, file), 'process.stdout.write("{}\\n");\n');
  return dir;
}

const validYaml = [
  'schema_version: 1',
  'issue: 1474',
  'criterion: SC-03',
  'stage: pre-merge',
  'runtime: full-stack-local',
  'verifiers:',
  '  - type: protocol',
  '    entry: verify.js',
  'result_policy: all-pass',
  '',
].join('\n');

ok(() => {
  const parsed = parseCaseYaml(validYaml);
  assert.equal(parsed.issue, 1474);
  assert.deepEqual(parsed.verifiers, [{ type: 'protocol', entry: 'verify.js' }]);
});

const root = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-acceptance-cases-'));
try {
  const dir = writeCase(root, 1474, 'SC-03', validYaml);
  ok(() => {
    const found = discoverCases(root);
    assert.equal(found.length, 1);
    assert.equal(found[0].manifest.criterion, 'SC-03');
  });

  rejects(
    () => validateCaseManifest({ ...parseCaseYaml(validYaml), stage: 'production' }, dir),
    /unsupported case stage/,
  );
  rejects(
    () => validateCaseManifest({
      ...parseCaseYaml(validYaml),
      verifiers: [{ type: 'shell', entry: 'verify.js' }],
    }, dir),
    /unsupported verifier type/,
  );
  rejects(
    () => validateCaseManifest({
      ...parseCaseYaml(validYaml),
      verifiers: [{ type: 'protocol', entry: '../escape.js' }],
    }, dir),
    /stay inside/,
  );
  rejects(
    () => validateCaseManifest({
      ...parseCaseYaml(validYaml),
      verifiers: [{ type: 'protocol', entry: 'missing.js' }],
    }, dir),
    /missing verifier entry/,
  );
  rejects(
    () => validateCaseManifest({ ...parseCaseYaml(validYaml), criterion: 'SC-04' }, dir),
    /does not match manifest criterion/,
  );

  // The native host lane is explicit trusted Case metadata in the sibling
  // host.json file. Only an isolated post-merge standard runtime Case on a
  // macOS-capable platform may prefer the self-hosted ARM64 runner; hosted
  // stays the safe default, and case.yaml itself rejects a duplicate host field.
  const selfHostedYaml = [
    'schema_version: 1',
    'issue: 1475',
    'criterion: SC-01',
    'stage: post-merge',
    'platform: both',
    'runtime: full-stack-local',
    'verifiers:',
    '  - type: runtime',
    '    entry: verify.js',
    'result_policy: all-pass',
    '',
  ].join('\n');
  const hostDir = writeCase(root, 1475, 'SC-01', selfHostedYaml);
  const hostPath = path.join(hostDir, 'host.json');
  const setHost = value => fs.writeFileSync(hostPath, JSON.stringify({ host: value }) + '\n');
  ok(() => {
    assert.equal(validateCaseManifest(parseCaseYaml(selfHostedYaml), hostDir).host, 'github-hosted');
    setHost('self-hosted');
    const parsed = validateCaseManifest(parseCaseYaml(selfHostedYaml), hostDir);
    assert.equal(parsed.host, 'self-hosted');
    assert.equal(validateCaseManifest(parseCaseYaml(validYaml), dir).host, 'github-hosted');
    fs.unlinkSync(hostPath);
  });
  rejects(
    () => validateCaseManifest(parseCaseYaml(selfHostedYaml
      .replace('platform: both', 'platform: both\nhost: self-hosted')), hostDir),
    /unsupported case manifest field: host/,
  );
  setHost('windows');
  rejects(
    () => validateCaseManifest(parseCaseYaml(selfHostedYaml), hostDir),
    /unsupported case host/,
  );
  fs.writeFileSync(hostPath, '{"host":"self-hosted","extra":true}\n');
  rejects(
    () => validateCaseManifest(parseCaseYaml(selfHostedYaml), hostDir),
    /unsupported Case host metadata field/,
  );
  setHost('self-hosted');
  rejects(
    () => validateCaseManifest(parseCaseYaml(selfHostedYaml
      .replace('platform: both', 'platform: linux')), hostDir),
    /requires a macOS-capable platform/,
  );
  rejects(
    () => validateCaseManifest(parseCaseYaml(selfHostedYaml
      .replace('stage: post-merge', 'stage: staging')), hostDir),
    /requires stage post-merge/,
  );
  rejects(
    () => validateCaseManifest(parseCaseYaml(selfHostedYaml
      .replace('runtime: full-stack-local',
        'runner: live-cli\nruntime: full-stack-local')), hostDir),
    /requires runner standard/,
  );
  rejects(
    () => validateCaseManifest(parseCaseYaml(selfHostedYaml
      .replace('runtime: full-stack-local',
        'isolation: shared\nruntime: full-stack-local')), hostDir),
    /requires isolated runtime/,
  );
  fs.unlinkSync(hostPath);

  ok(() => assert.equal(
    aggregateVerifierResults([{ result: 'Pass' }, { result: 'Pass' }]),
    'Pass',
  ));
  ok(() => assert.equal(
    aggregateVerifierResults([{ result: 'Pass' }, { result: 'Pending' }]),
    'Pending',
  ));
  ok(() => assert.equal(
    aggregateVerifierResults([{ result: 'Pass' }, { result: 'Fail' }]),
    'Fail',
  ));
  ok(() => assert.equal(
    aggregateVerifierResults([{ result: 'Pass' }, { result: 'Error' }]),
    'Error',
  ));
  ok(() => assert.equal(aggregateVerifierResults([]), 'Pending'));

  const manifest = validateCaseManifest(parseCaseYaml(validYaml), dir);
  const context = {
    issue: { number: 1474 },
    stage: 'pre-merge',
    criteria: [{ criterion: 'SC-03', text: 'SC-03 protocol-only verifier works' }],
  };
  ok(() => {
    const criterion = validateCaseAgainstAcceptanceContext(manifest, context);
    assert.equal(criterion.criterion, 'SC-03');
  });
  rejects(
    () => validateCaseAgainstAcceptanceContext(manifest, { ...context, stage: 'staging' }),
    /does not match trusted stage/,
  );
  rejects(
    () => validateCaseAgainstAcceptanceContext(manifest, { ...context, issue: { number: 1 } }),
    /does not match trusted Acceptance context/,
  );
  rejects(
    () => validateCaseAgainstAcceptanceContext(manifest, { ...context, criteria: [] }),
    /absent from trusted/,
  );

  const badRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-acceptance-cases-bad-'));
  try {
    writeCase(
      badRoot,
      1474,
      'SC-03',
      validYaml.replace('issue: 1474', 'issue: 9999'),
    );
    rejects(() => discoverCases(badRoot), /does not match manifest issue/);
  } finally {
    fs.rmSync(badRoot, { recursive: true, force: true });
  }
} finally {
  fs.rmSync(root, { recursive: true, force: true });
}

// Canonical Driver self-tests must keep their actual relocation in the gate.
ok(() => {
  assert.equal(fs.existsSync(path.join(process.cwd(), 'acceptance', 'verifiers')), false,
    'old verifier driver directory must not survive canonical migration');
  const moved = path.join(process.cwd(), 'e2e', 'runner', 'drivers', 'browser-report.mjs');
  const run = spawnSync(process.execPath, [moved, 'self-test'], {
    cwd: process.cwd(), encoding: 'utf8', timeout: 5000,
  });
  assert.equal(run.status, 0, 'relocated Driver contract failed: ' + run.stderr);
  // Keep the canonical Driver gate aligned with its expanded negative fixtures.
  assert.match(run.stdout, /14 positive\/negative fixtures passed/);
});

// Real source Case discovery is part of the mandatory canonical contract.
const repoRoot = path.resolve(process.cwd());
const canonicalRoot = path.join(repoRoot, 'e2e', 'acceptance', 'cases');
ok(() => {
  assert.equal(fs.existsSync(path.join(repoRoot, 'acceptance')), false,
    'legacy root acceptance/ must not survive canonical source migration');
  const discovered = discoverCases(canonicalRoot);
  assert.ok(discovered.length >= 12, 'canonical Case discovery must never silently be empty');
  for (const criterion of ['SC-02', 'SC-04']) {
    const item = discovered.find(x => x.manifest.issue === 5178 && x.manifest.criterion === criterion);
    assert.ok(item, 'missing #5178 ' + criterion);
    assert.equal(item.manifest.host, 'self-hosted', '#5178 ' + criterion + ' prefers the isolated self-hosted macOS lane');
  }
  const launchdCase = discovered.find(x => x.manifest.issue === 5178 && x.manifest.criterion === 'SC-05');
  assert.ok(launchdCase, 'missing #5178 SC-05');
  assert.equal(launchdCase.manifest.host, 'github-hosted', '#5178 SC-05 must stay on the clean hosted launchd lane');

  // The self-hosted macOS lane keeps its native host isolation contract:
  // ARM64 runner labels, trusted-main target verification before checkout,
  // no host package/service-manager mutation, and a separate hosted launchd
  // lane whose safety guard is intact.
  const workflowText = fs.readFileSync(path.join(repoRoot, '.github', 'workflows',
    'acceptance-cases.yml'), 'utf8');
  const checkSelfHostedLane = text => {
    const section = text.split('\n  execute-macos-self-hosted:\n')[1]
      ?.split('\n  execute-macos:\n')[0] ?? '';
    assert.ok(section.includes('runs-on: [self-hosted, macOS, ARM64, hs-mac]'),
      'self-hosted lane must require the isolated ARM64 hs-mac runner labels');
    const guard = section.indexOf('- name: Verify trusted target and isolated self-hosted runner');
    const checkout = section.indexOf('- name: Checkout exact target SHA');
    assert.ok(guard > 0 && checkout > guard,
      'self-hosted trusted target guard must precede target checkout');
    assert.ok(section.includes('[[ "${RUNNER_ENVIRONMENT}" == "self-hosted" ]]') &&
      section.includes('uname -s') && section.includes('uname -m') &&
      section.includes('compare/${TARGET_SHA}...main'),
    'self-hosted lane must verify runner environment, macOS ARM64 and trusted main ancestry');
    assert.ok(section.includes('ACCEPTANCE_HOST: self-hosted'),
      'self-hosted lane must select only declared self-hosted Cases');
    assert.ok(section.includes('Refuse native service-manager authorization on the self-hosted runner'),
      'self-hosted lane must refuse native service-manager authorization');
    assert.ok(!section.includes('brew install tmux'),
      'self-hosted lane must not install packages onto the shared host');
    assert.ok(!section.includes('NESION_ACCEPTANCE_ISOLATED_SERVICE_MANAGER=1'),
      'self-hosted lane must not grant the disposable service-manager environment');
    assert.ok(section.includes('name: acceptance-case-results-macos-self-hosted-'),
      'self-hosted results need a distinct source-bound artifact');
    const hosted = text.split('\n  execute-macos:\n')[1]
      ?.split('\n  wake-comment-ingest:\n')[0] ?? '';
    assert.ok(hosted.includes('runs-on: macos-15-intel') &&
      hosted.includes('ACCEPTANCE_HOST: github-hosted') &&
      hosted.includes('- name: Authorize isolated native launchd Case'),
    'clean hosted macOS launchd/Intel lane must remain intact');
    assert.ok(text.includes('needs: [execute, execute-macos, execute-macos-self-hosted]'),
      'comment wake must wait for all platform and host jobs');
    return true;
  };
  assert.equal(checkSelfHostedLane(workflowText), true);
  for (const [mutated, reason] of [
    [workflowText.replace('runs-on: [self-hosted, macOS, ARM64, hs-mac]', 'runs-on: macos-15-intel'),
      /isolated ARM64 hs-mac runner labels/],
    [workflowText.replace('- name: Verify trusted target and isolated self-hosted runner',
      '- name: Removed target guard'), /trusted target guard must precede/],
    [workflowText.replace('compare/${TARGET_SHA}...main', 'compare/main...main'),
      /verify runner environment/],
    [workflowText.replace('ACCEPTANCE_HOST: self-hosted', 'ACCEPTANCE_HOST: github-hosted'),
      /select only declared self-hosted Cases/],
    [workflowText.replace('Refuse native service-manager authorization on the self-hosted runner',
      'Authorize native service manager'), /must refuse native service-manager/],
    [workflowText.replace(/(execute-macos-self-hosted:[\s\S]*?- name: Verify tmux on the isolated self-hosted runner)/,
      '$1\n          brew install tmux'), /must not install packages/],
    [workflowText.replace('needs: [execute, execute-macos, execute-macos-self-hosted]',
      'needs: [execute, execute-macos]'), /comment wake must wait/],
  ]) {
    assert.throws(() => checkSelfHostedLane(mutated), reason);
  }
  const sharedScenario = path.join(repoRoot,'e2e','acceptance','shared','terminal-scenario-evidence.cjs');
  const sharedResult = spawnSync(process.execPath,['--check',sharedScenario],{
    cwd:repoRoot,encoding:'utf8',timeout:5000,
  });
  assert.equal(sharedResult.status,0,
    'shared Terminal Scenario Case helper syntax invalid: '+sharedResult.stderr);
  // Guard syntax of every in-tree JavaScript verifier before stage execution.
  // A malformed new Case must fail the PR gate rather than fail only on push.
  for (const item of discovered) {
    for (const verifier of item.manifest.verifiers) {
      if (!/\.(?:cjs|mjs|js)$/.test(verifier.entry)) continue;
      const file = path.join(item.dir, verifier.entry);
      const result = spawnSync(process.execPath, ['--check', file], {
        cwd: repoRoot, encoding: 'utf8', timeout: 5000,
      });
      assert.equal(result.status, 0,
        'Case verifier syntax invalid: ' + item.manifest.issue + '/' +
        item.manifest.criterion + '/' + verifier.entry + ': ' + result.stderr);
    }
  }
});
ok(() => {
  const verifier = path.join(canonicalRoot, '1520', 'SC-04', 'verify.js');
  const result = spawnSync(process.execPath, [verifier, '--self-test'], {
    cwd: repoRoot, encoding: 'utf8', timeout: 5000,
  });
  assert.equal(result.status, 0, 'staging merge parent parser self-test failed: ' + result.stderr);
  assert.match(result.stdout, /raw-object proof self-test passed/);
});
// SC-11 must use the canonical CLI and reject an omitted exact source SHA.
ok(() => {
  const env = {
    ...process.env,
    NESSION_ACCEPTANCE_TRUSTED_ROOT: repoRoot,
    NESSION_ACCEPTANCE_TARGET_SHA: 'a'.repeat(40),
  };
  const command = "const x=require('./e2e/acceptance/shared/infrastructure-contract.js');" +
    "console.log(JSON.stringify(x.verifyInfrastructureCriterion('SC-11')))";
  const positive = spawnSync(process.execPath, ['-e', command], {
    cwd: repoRoot, env, encoding: 'utf8', timeout: 5000,
  });
  assert.equal(positive.status, 0, 'SC-11 must accept canonical dispatch: ' + positive.stderr);
  assert.equal(JSON.parse(positive.stdout).status, 'pass');
  const fixture = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-sc11-negative-'));
  try {
    const folder = path.join(fixture, '.github', 'workflows');
    fs.mkdirSync(folder, { recursive: true });
    const original = fs.readFileSync(path.join(repoRoot, '.github',
      'workflows', 'acceptance-cases.yml'), 'utf8');
    const dollar = String.fromCharCode(36);
    // #1866 Phase B: the batch invocation carries the exact SHA directly. The
    // negative swaps it for the retired --target-sha spelling, so the workflow
    // still runs but SC-11 must refuse it.
    const exact = '--sha "' + dollar + '{TARGET_SHA}"';
    const missing = '--target-sha "' + dollar + '{TARGET_SHA}"';
    assert.ok(original.includes(exact), 'canonical SHA assertion fixture absent');
    // Both platform jobs carry the canonical line; the negative must remove
    // every occurrence or the remaining macOS job would satisfy the check.
    fs.writeFileSync(path.join(folder, 'acceptance-cases.yml'),
      original.replaceAll(exact, missing));
    const negative = spawnSync(process.execPath, ['-e', command], {
      cwd: repoRoot, env: { ...env, NESSION_ACCEPTANCE_TRUSTED_ROOT: fixture },
      encoding: 'utf8', timeout: 5000,
    });
    assert.notEqual(negative.status, 0, 'missing SHA must be rejected');
    assert.match(negative.stderr, /manual and automatic paths share the exact SHA/);
  } finally {
    fs.rmSync(fixture, { recursive: true, force: true });
  }
});

// Canonical manifest type=browser is the trusted dependency declaration.
// A runtime Case invoking the Terminal Scenario transitively must list a real
// Browser verifier, so the main-owned Case selector provisions Playwright.
ok(() => {
  const workflow = fs.readFileSync(path.join(repoRoot, '.github', 'workflows',
    'acceptance-cases.yml'), 'utf8');
  assert.match(workflow,
    /- name: Install browser verifier runtime\s+if: steps\.select\.outputs\.needs_browser == 'true'/);
  // #2525: Browser runtime binaries are cached, and the runner's pinned
  // Ubuntu image is checked by a real launch. Requiring --with-deps here would
  // reintroduce an unbounded apt mirror fetch on every CI execution.
  assert.match(workflow, /PLAYWRIGHT_BROWSERS_PATH: \$\{\{ github\.workspace \}\}\/\.cache\/ms-playwright/);
  assert.match(workflow,
    /- uses: actions\/cache@v4\s+if: steps\.select\.outputs\.needs_browser == 'true'/);
  assert.match(workflow,
    /- name: Install browser verifier runtime[\s\S]*?cd workspace\/e2e\s+pnpm --dir \.\. --filter nession-e2e --fail-if-no-match install --frozen-lockfile\s+pnpm exec playwright install chromium\s/);
  assert.doesNotMatch(workflow, /(?:pnpm exec|npx) playwright install chromium --with-deps/);
  assert.match(workflow, /chromium\.launch\(\{ timeout: 30000 \}\)/);
  assert.match(workflow, /node trusted\/scripts\/select-acceptance-cases\.mjs select/);
  const selector = fs.readFileSync(path.join(repoRoot, 'scripts', 'select-acceptance-cases.mjs'), 'utf8');
  assert.match(selector, /needs_browser: verifiers\.some\(\(item\) => item\.type === 'browser'\)/);
  for (const n of ['01','02','03','04']) {
    const caseDir = path.join(canonicalRoot, '1498', 'SC-' + n);
    const item = discoverCases(canonicalRoot).find(x =>
      x.manifest.issue === 1498 && x.manifest.criterion === 'SC-' + n);
    assert.ok(item, 'missing staged Scenario Case SC-' + n);
    assert.ok(item.manifest.verifiers.some(v => v.type === 'browser'),
      'SC-' + n + ' must declare real Playwright dependency');
    assert.ok(fs.existsSync(path.join(caseDir, 'verify.spec.js')));
  }
});

// The PR's check-run head SHA must also be the SHA actually checked out
// when a protocol/browser Case produces provenance. GitHub's default PR
// merge-ref checkout has a different SHA and cannot prove that invariant.
ok(() => {
  const smoke = fs.readFileSync(path.join(repoRoot, '.github', 'workflows',
    'acceptance-case-smoke.yml'), 'utf8');
  assert.ok(smoke.includes('branches: [staging, main]'),
    'main-target promotions must run real source Case Smoke');
  assert.ok(smoke.includes('ref: ${{ github.event.pull_request.head.sha || github.sha }}'),
    'Case Smoke must execute exact source head, not synthetic PR merge SHA');
  assert.match(smoke, /persist-credentials: false/,
    'untrusted verifier code must not inherit checkout write credentials');
});

// Exact PR-head checks must not execute GitHub's synthetic merge checkout.
// Inspect each real checkout step rather than assuming a fixed number of
// checkouts: a new isolated CI job may add a correctly pinned checkout.
ok(() => {
  const expected='ref: ${{ github.event.pull_request.head.sha || github.sha }}';
  const scopeHead='ref: ${{ needs.scope.outputs.head }}';
  const scopePolicy='ref: ${{ needs.scope.outputs.policy }}';
  const pinnedPolicy='ref: ${{ steps.policy.outputs.sha }}';
  function assertExactSourceCheckouts(source, workflow, minimum) {
    const jobs=source.split(/^jobs:\s*$/m)[1].split(/^  ([a-z][a-z0-9-]*):\s*$/m);
    let sourceCheckouts=0;
    for(let i=1;i<jobs.length;i+=2) {
      const job=jobs[i], body=jobs[i+1], quality=workflow==='ci-quality.yml';
      const [config,...steps]=body.split(/^      - /m);
      if(quality && job==='scope') {
        assert.match(config,/^      head: \$\{\{ steps\.changed\.outputs\.head \}\}$/m,'wrong exact source output');
        assert.match(config,/^      policy: \$\{\{ steps\.policy\.outputs\.sha \}\}$/m,'wrong protected policy output');
      }
      for(const step of steps) {
        if(!/^(?:        )?uses: actions\/checkout@/m.test(step)) continue;
        const withBlock=step.match(/^        with:\s*\n((?:^          [^\n]*\n?)+)/m)?.[1] ?? '';
        const fields=withBlock.trimEnd().split('\n').map(l=>l.trim());
        const refs=fields.filter(l=>l.startsWith('ref:'));
        const dest=fields.filter(l=>l.startsWith('path:'));
        const policyDir=dest.length===1 && dest[0]==='path: trusted';
        const check=workflow+' '+job+' checkout';
        assert.ok(dest.length<=1 && !fields.some(l=>l.startsWith('repository:')),check+' must use the event repository');
        let accepted;
        if(quality && ((job==='scope' || job==='gate') && policyDir || job==='atomic-receipts')) {
          accepted=job==='scope' ? pinnedPolicy : scopePolicy;
        } else if(workflow==='e2e-tests.yml' && job==='e2e' && policyDir && step.startsWith('name: Checkout trusted E2E planning code\n')) {
          accepted='ref: main';
        } else {
          sourceCheckouts++;
          const scoped=quality && job!=='scope' && refs[0]===scopeHead;
          accepted=scoped ? scopeHead : expected;
          assert.ok(!policyDir,check+' cannot replace the trusted planning directory with source');
        }
        assert.deepEqual(refs,[accepted],check+' must checkout exact PR head or its designated protected policy');
        assert.deepEqual(fields.filter(l=>l.startsWith('persist-credentials:')),['persist-credentials: false'],
          check+' cannot retain write credentials');
      }
    }
    assert.ok(sourceCheckouts>=minimum,workflow+' must retain source checkouts');
  }
  for(const [workflow,minimum] of [['ci-quality.yml',4],['e2e-tests.yml',1],['e2e-scenario-smoke.yml',1]]){
    const source=fs.readFileSync(path.join(repoRoot,'.github','workflows',workflow),'utf8');
    assertExactSourceCheckouts(source,workflow,minimum);
    if(workflow==='ci-quality.yml') {
      for(const [from,to,reason] of [
        [scopeHead,scopePolicy,/must checkout exact PR head/],
        [pinnedPolicy,'ref: main',/designated protected policy/],
        [scopePolicy,scopeHead,/designated protected policy/],
        ['head: ${{ steps.changed.outputs.head }}','head: ${{ github.sha }}',/wrong exact source output/],
        ['policy: ${{ steps.policy.outputs.sha }}','policy: ${{ steps.changed.outputs.head }}',/wrong protected policy output/],
      ]) assert.throws(()=>assertExactSourceCheckouts(source.replace(from,to),workflow,minimum),reason);
    }
    // Negative fixtures prove the rule still rejects a vulnerable checkout,
    // regardless of the number of correctly pinned jobs.
    assert.throws(()=>assertExactSourceCheckouts(source.replace(expected,'ref: refs/heads/main'),workflow,minimum),
      /must checkout exact PR head/);
    assert.throws(()=>assertExactSourceCheckouts(source.replace(expected,
      'ref: refs/heads/main\n          # '+expected),workflow,minimum),
      /must checkout exact PR head/);
    assert.throws(()=>assertExactSourceCheckouts(source.replace('persist-credentials: false','persist-credentials: true'),workflow,minimum),
      /cannot retain write credentials/);
  }
  const e2e=fs.readFileSync(path.join(repoRoot,'.github','workflows','e2e-tests.yml'),'utf8');
  assert.ok(e2e.includes('NESSION_TARGET_SHA: ${{ github.event.pull_request.head.sha || github.sha }}'));
});

ok(() => {
  const helper = path.join(repoRoot, 'e2e', 'acceptance', 'shared',
    'staging-continuity-proof.cjs');
  const result = spawnSync(process.execPath, [helper, 'self-test'], {
    cwd: repoRoot, encoding: 'utf8', timeout: 5000,
  });
  assert.equal(result.status, 0,
    'GitHub merge-parent shallow-checkout proof failed: ' + result.stderr);
  assert.match(result.stdout, /6 positive\/negative fixtures passed/);
});

// #2525 / #2596: prove browser checks fail CLOSED, not merely that a cache
// restores. This exercises the actual launch expressions checked into each
// workflow against an isolated @playwright/test mock: corrupt executables and
// missing system libraries must never translate to a green browser setup.
//
// One browser environment for every visual comparison: the pinned runner image
// supplies the launch libraries, the probe proves them, and no call site
// installs Playwright's --with-deps package set (its fonts made Full
// Regression render a baseline one pixel differently, #2596).
ok(() => {
  const names = [
    'e2e-tests.yml',
    'acceptance-case-smoke.yml',
    'e2e-scenario-smoke.yml',
    'acceptance-cases.yml',
    'e2e-full-regression.yml',
  ];
  const fixture = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-playwright-probe-'));
  const moduleDir = path.join(fixture, 'node_modules', '@playwright', 'test');
  fs.mkdirSync(moduleDir, { recursive: true });
  fs.writeFileSync(path.join(moduleDir, 'index.js'), [
    "'use strict';",
    'exports.chromium = { launch: async () => {',
    '  if (process.env.NESSION_BROWSER_MOCK_ERROR)',
    '    throw Error(process.env.NESSION_BROWSER_MOCK_ERROR);',
    '  return { close: async () => {} };',
    '} };',
  ].join('\n'));
  try {
    for (const name of names) {
      const workflow = fs.readFileSync(path.join(repoRoot, '.github', 'workflows', name), 'utf8');
      assert.match(workflow,
        /PLAYWRIGHT_BROWSERS_PATH: \$\{\{ github\.workspace \}\}\/\.cache\/ms-playwright/,
        name + ' must install and run the same absolute cached browser');
      const probes = [...workflow.matchAll(/node -e '([^'\n]*chromium\.launch[^'\n]*)'/g)];
      assert.equal(probes.length, 1, name + ' must have one real Chromium launch probe');
      assert.match(workflow, /pnpm exec playwright install chromium\s/,
        name + ' must provision matching binary even after a cache miss');
      assert.doesNotMatch(workflow, /(?:pnpm exec|npx) playwright install chromium --with-deps/,
        name + ' must not install the --with-deps package set');
      for (const [failure, expected] of [
        ['', 0],
        ['ENOENT: browser executable missing/corrupt', 1],
        ['error while loading shared libraries: libmissing.so', 1],
      ]) {
        const result = spawnSync(process.execPath, ['-e', probes[0][1]], {
          cwd: fixture,
          env: { ...process.env, NESSION_BROWSER_MOCK_ERROR: failure },
          encoding: 'utf8',
          timeout: 5000,
        });
        assert.equal(result.status, expected,
          name + ' accepted a failed Chromium probe: ' + (result.stderr || result.error));
        if (expected !== 0) assert.match(result.stderr, new RegExp(failure.split(':')[0]));
      }
    }
  } finally {
    fs.rmSync(fixture, { recursive: true, force: true });
  }
});

// #1974: a future genuine Qwen Developer Result v2 must be discoverable
// without hardcoding the immutable historical #2961 / PR #2963 fixture.
// Pure selection and syntax preflight require neither GitHub nor model tokens.
const qwenRequire=createRequire(import.meta.url);
const {selectNewestQwenProducer}=qwenRequire(
  '../e2e/acceptance/shared/qwen-live-source.cjs');
const qwenRecord=(issue,run,mode='100644')=>({
  path:'workflows/issues/'+issue+'/producer-results-v2/'+run+'-1-'+
    'a'.repeat(64)+'.json',sha:'b'.repeat(40),type:'blob',mode,size:512
});
ok(()=>{
  const records=selectNewestQwenProducer({truncated:false,tree:[
    qwenRecord(2961,42401513247),qwenRecord(4001,53000000000)
  ]});
  assert.equal(records[0].issue,4001);
  assert.equal(records[0].runId,53000000000);
  assert.equal(records[1].issue,2961);
});
rejects(()=>selectNewestQwenProducer({truncated:true,tree:[
  qwenRecord(4001,53000000000)]}),/false/);
rejects(()=>selectNewestQwenProducer({truncated:false,tree:[
  qwenRecord(4001,53000000000,'120000')]}),/100644/);
rejects(()=>selectNewestQwenProducer({truncated:false,tree:[
  qwenRecord(4001,53000000000),qwenRecord(4002,53000000001)]},
  {maxEntries:1}),/truncated/);
ok(()=>{
  for(const file of [
    'e2e/acceptance/shared/qwen-live-source.cjs',
    'e2e/acceptance/cases/1974/SC-01/verify.js',
    'e2e/acceptance/cases/1974/SC-03/verify.js',
    'e2e/acceptance/cases/1974/SC-04/verify.js',
  ]){
    const result=spawnSync(process.execPath,['--check',path.join(repoRoot,file)],{
      cwd:repoRoot,encoding:'utf8',timeout:5000
    });
    assert.equal(result.status,0,file+': '+(result.stderr||result.error));
  }
});

ok(() => {
  const combined = spawnSync(process.execPath, [
    path.join(repoRoot, 'scripts/acceptance-native-case-combine.mjs'), 'self-test',
  ], { cwd: repoRoot, encoding: 'utf8', timeout: 8000 });
  assert.equal(combined.status, 0,
    'trusted native Case pair combiner self-test failed: ' + (combined.stderr || combined.error));
  assert.match(combined.stdout, /Native pair positive\/negative tests passed/);
});

ok(() => {
  const targetSha = 'a'.repeat(40);
  const request = {
    issueNumber: 5086, criterion: 'SC-05', stage: 'post-merge', targetSha,
    verifierLane: 'standard', verifierType: 'runtime',
  };
  const host = {
    NESION_ACCEPTANCE_ISOLATED_SERVICE_MANAGER: '1',
    GITHUB_ACTIONS: 'true',
    GITHUB_EVENT_NAME: 'push',
    GITHUB_REF: 'refs/heads/main',
    RUNNER_ENVIRONMENT: 'github-hosted',
    GITHUB_WORKFLOW_REF: 'BestNathan/nession/.github/workflows/acceptance-cases.yml@refs/heads/main',
    GITHUB_SHA: targetSha,
    RUNNER_TEMP: '/runner/tmp',
    HOME: '/runner/home',
    XDG_RUNTIME_DIR: '/run/user/1001',
    DBUS_SESSION_BUS_ADDRESS: 'unix:path=/run/user/1001/bus',
    GH_TOKEN: 'must-not-pass',
  };
  assert.deepEqual(nativeManagerEnvironment(request, host, 'darwin'), {
    NESION_ACCEPTANCE_ISOLATED_SERVICE_MANAGER: '1', GITHUB_ACTIONS: 'true',
    RUNNER_TEMP: '/runner/tmp', NESSION_ACCEPTANCE_MANAGER_HOME: '/runner/home',
  });
  const linux = nativeManagerEnvironment(request, host, 'linux');
  assert.equal(linux.DBUS_SESSION_BUS_ADDRESS, 'unix:path=/run/user/1001/bus');
  assert.equal(linux.GH_TOKEN, undefined);
  assert.equal(linux.HOME, undefined);
  for (const override of [
    { NESION_ACCEPTANCE_ISOLATED_SERVICE_MANAGER: '' },
    { GITHUB_EVENT_NAME: 'workflow_dispatch' },
    { GITHUB_EVENT_NAME: 'pull_request' },
    { GITHUB_REF: 'refs/heads/staging' },
    { RUNNER_ENVIRONMENT: 'self-hosted' },
    { GITHUB_WORKFLOW_REF: 'other-workflow' },
    { GITHUB_SHA: 'b'.repeat(40) },
    { DBUS_SESSION_BUS_ADDRESS: 'unix:path=/unowned/bus' },
  ]) {
    assert.deepEqual(nativeManagerEnvironment(request, { ...host, ...override }, 'linux'), {});
  }
  for (const override of [
    { issueNumber: 5179 }, { criterion: 'SC-02' }, { stage: 'staging' },
    { verifierLane: 'live-cli' }, { verifierType: 'browser' },
  ]) {
    assert.deepEqual(nativeManagerEnvironment({ ...request, ...override }, host, 'darwin'), {});
  }
  const installerRequest = {
    issueNumber: 5178, criterion: 'SC-05', stage: 'post-merge', targetSha,
    verifierLane: 'standard', verifierType: 'runtime',
  };
  assert.deepEqual(nativeManagerEnvironment(installerRequest, host, 'darwin'), {
    NESION_ACCEPTANCE_ISOLATED_SERVICE_MANAGER: '1', GITHUB_ACTIONS: 'true',
    RUNNER_TEMP: '/runner/tmp', NESSION_ACCEPTANCE_MANAGER_HOME: '/runner/home',
  });
  const installerLinux = nativeManagerEnvironment(installerRequest, host, 'linux');
  assert.equal(installerLinux.DBUS_SESSION_BUS_ADDRESS, 'unix:path=/run/user/1001/bus');
  assert.equal(installerLinux.GH_TOKEN, undefined);
  assert.equal(installerLinux.HOME, undefined);
  for (const override of [
    { GITHUB_REF: 'refs/heads/staging' },
    { GITHUB_WORKFLOW_REF: 'BestNathan/nession/.github/workflows/acceptance-cases.yml@refs/heads/staging' },
    { GITHUB_EVENT_NAME: 'pull_request' },
    { GITHUB_EVENT_NAME: 'workflow_dispatch' },
    { RUNNER_ENVIRONMENT: 'self-hosted' },
    { GITHUB_SHA: 'b'.repeat(40) },
    { DBUS_SESSION_BUS_ADDRESS: 'unix:path=/unowned/bus' },
  ]) {
    assert.deepEqual(nativeManagerEnvironment(installerRequest, { ...host, ...override }, 'linux'), {});
  }
  for (const override of [
    { issueNumber: 4904 }, { criterion: 'SC-03' }, { stage: 'staging' },
    { verifierLane: 'live-cli' }, { verifierType: 'browser' },
  ]) {
    assert.deepEqual(nativeManagerEnvironment({ ...installerRequest, ...override }, host, 'darwin'), {});
  }
  const timerLinuxRequest = {
    issueNumber: 3808, criterion: 'SC-03', stage: 'post-merge', targetSha,
    verifierLane: 'standard', verifierType: 'runtime',
  };
  const timerLinux = nativeManagerEnvironment(timerLinuxRequest, host, 'linux');
  assert.equal(timerLinux.DBUS_SESSION_BUS_ADDRESS, 'unix:path=/run/user/1001/bus');
  assert.equal(timerLinux.NESSION_ACCEPTANCE_MANAGER_HOME, '/runner/home');
  assert.equal(timerLinux.GH_TOKEN, undefined);
  assert.equal(timerLinux.HOME, undefined);
  assert.deepEqual(nativeManagerEnvironment(timerLinuxRequest, host, 'darwin'), {});
  for (const override of [
    { GITHUB_EVENT_NAME: 'workflow_dispatch' },
    { GITHUB_EVENT_NAME: 'pull_request' },
    { RUNNER_ENVIRONMENT: 'self-hosted' },
    { GITHUB_SHA: 'b'.repeat(40) },
  ]) {
    assert.deepEqual(nativeManagerEnvironment(timerLinuxRequest, { ...host, ...override }, 'linux'), {});
  }
  assert.deepEqual(nativeManagerEnvironment({ ...timerLinuxRequest, criterion: 'SC-02' }, host, 'linux'), {});

  const timerMacRequest = {
    issueNumber: 3808, criterion: 'SC-04', stage: 'post-merge', targetSha,
    verifierLane: 'standard', verifierType: 'runtime',
  };
  assert.deepEqual(nativeManagerEnvironment(timerMacRequest, host, 'darwin'), {
    NESION_ACCEPTANCE_ISOLATED_SERVICE_MANAGER: '1', GITHUB_ACTIONS: 'true',
    RUNNER_TEMP: '/runner/tmp', NESSION_ACCEPTANCE_MANAGER_HOME: '/runner/home',
  });
  assert.deepEqual(nativeManagerEnvironment(timerMacRequest, host, 'linux'), {});
  for (const override of [
    { GITHUB_EVENT_NAME: 'workflow_dispatch' },
    { GITHUB_EVENT_NAME: 'pull_request' },
    { RUNNER_ENVIRONMENT: 'self-hosted' },
    { GITHUB_SHA: 'b'.repeat(40) },
  ]) {
    assert.deepEqual(nativeManagerEnvironment(timerMacRequest, { ...host, ...override }, 'darwin'), {});
  }
  assert.deepEqual(nativeManagerEnvironment({ ...timerMacRequest, criterion: 'SC-02' }, host, 'darwin'), {});
});

ok(() => {
  const result = spawnSync(process.execPath, ['-e', `
    const assert = require('node:assert/strict');
    const fs = require('node:fs');
    const path = require('node:path');
    const { makeDaemonFixtureRoot, removeRunRoot } = require('./e2e/acceptance/shared/persistent-daemon-cases.cjs');
    const first = makeDaemonFixtureRoot();
    const second = makeDaemonFixtureRoot();
    try {
      assert.notEqual(first, second);
      for (const root of [first, second]) {
        assert.equal(fs.statSync(root).mode & 0o777, 0o700);
        assert.ok(Buffer.byteLength(path.join(root, 'tmux.sock')) <= 103);
        assert.ok(!root.startsWith(process.env.TMPDIR));
      }
    } finally {
      removeRunRoot(first);
      removeRunRoot(second);
    }
  `], {
    cwd: repoRoot,
    env: { ...process.env, TMPDIR: '/tmp/' + 'nested-fixture-'.repeat(10) },
    encoding: 'utf8',
    timeout: 5000,
  });
  assert.equal(result.status, 0, result.stderr || result.error);
});

console.log('acceptance Case self-test: ' + cases + ' cases passed');
