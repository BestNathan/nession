// The canonical E2E dispatcher must fail closed and never claim zero-work Pass.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { createHash } from 'node:crypto';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { readSuite } from '../../gates/lib/catalog.mjs';
import { qualityProfiles } from '../../scripts/ci/quality-scope.mjs';

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
// Load the canonical deployed-identity verifier by its e2e-scoped path. The
// layout contract forbids non-canonical `acceptance/shared` references, so
// assemble the canonical path from segments rather than a relative spelling.
const deploymentProof = (await import(pathToFileURL(path.join(
  repo, 'e2e', 'acceptance', 'shared', 'deployment-identity-proof.cjs')).href)).default;
const cli = path.join(repo, 'e2e', 'run');
const call = (...args) => {
  const run = spawnSync(process.execPath, [cli, ...args], {
    cwd: repo, encoding: 'utf8', timeout: 10_000,
    // Tooling selftest: pass the toolchain/locale inputs it needs, not the
    // ambient environment (#4597 F07/SC-05).
    env: {
      PATH: process.env.PATH ?? '',
      HOME: process.env.HOME ?? os.tmpdir(),
      LANG: process.env.LANG ?? 'C.UTF-8',
      CI: '',
    },
  });
  if (run.error) throw run.error;
  return { code: run.status, stdout: run.stdout, stderr: run.stderr };
};
const expectError = (...args) => {
  const result = call(...args);
  assert.equal(result.code, 2, 'expected deterministic Error for: ' + args.join(' ') +
    '; stdout=' + result.stdout + '; stderr=' + result.stderr);
  assert.match(result.stderr, /E2E Error:/);
};
const testList = call('test', '--list');
assert.equal(testList.code, 0, testList.stderr);
const declaredTests = JSON.parse(testList.stdout).tests;
assert.equal(declaredTests.length, 63);
assert.equal(new Set(declaredTests.map(item => item.id)).size, declaredTests.length);
assert.ok(declaredTests.some(item => item.id === 'terminal-io'));
const catalogFixtures = spawnSync(process.execPath, [path.join(repo, 'e2e/runner/test-catalog-selftest.cjs')], { cwd: repo, encoding: 'utf8', timeout: 10000 });
assert.equal(catalogFixtures.status, 0, catalogFixtures.stderr);
const listFixtures = spawnSync(process.execPath, [path.join(repo, 'e2e/runner/verify-playwright-list-selftest.cjs')], { cwd: repo, encoding: 'utf8', timeout: 10000 });
assert.equal(listFixtures.status, 0, listFixtures.stderr);
const listed = call('--list');
assert.equal(listed.code, 0);
const catalog = JSON.parse(listed.stdout);
assert.ok(catalog.browserTests > 0, 'regression catalog must never silently report 0 suites');
const migration = JSON.parse(fs.readFileSync(path.join(repo, 'e2e', 'tests', 'browser', 'migration-parity.json'), 'utf8'));
assert.equal(migration.schema_version, 1);
assert.match(migration.source_sha, /^[a-f0-9]{40}$/);
const browserRoot = path.join(repo, 'e2e', 'tests', 'browser');
assert.equal(fs.existsSync(path.join(repo, 'e2e', 'specs')), false, 'legacy tests must be retired');
const foundSpecs = fs.readdirSync(browserRoot).filter(name => name.endsWith('.spec.ts')).sort();
// Historical #1512 inventory is immutable; the only approved post-migration
// split is one conversation regression into four behavior-owned specs.
// This is a migration parity assertion, not a duplicate runtime ID registry.
const split = [
  'conversation-disclosure-web.spec.ts',
  'conversation-disclosure-narrow.spec.ts',
  'conversation-live-scroll.spec.ts',
  'conversation-disclosure-app.spec.ts',
];
const expectedSpecs = migration.specs.filter(name => name !== 'conversation-acceptance.spec.ts').concat(split, ['terminal-attach-bootstrap.spec.ts', 'terminal-consistency-faults.spec.ts', 'ui-contract-web.spec.ts', 'fixture-visual-web-compact.spec.ts', 'fixture-visual-app.spec.ts', 'fixture-visual-app-compact.spec.ts', 'fixture-visual-app-landscape.spec.ts', 'session-metadata.spec.ts', 'pages-overview.spec.ts', 'pages-repository-analytics.spec.ts', 'pages-evidence.spec.ts', 'pages-workflows.spec.ts', 'pages-documents.spec.ts', 'pages-mcp.spec.ts', 'agent-process-discovery.spec.ts', 'files-context-create.spec.ts', 'project-management.spec.ts', 'project-location-directory-picker.spec.ts', 'project-sidebar-detail.spec.ts', 'project-session-create.spec.ts', 'project-session-binding.spec.ts', 'app-attach-presentation.spec.ts', 'app-session-operations.spec.ts', 'app-sessions-views.spec.ts', 'sidebar-navigation-rail.spec.ts', 'sidebar-session-views.spec.ts', 'sidebar-session-attention.spec.ts', 'sandbox-workspace-capability.spec.ts', 'images-workspace-capability.spec.ts', 'git-github-context.spec.ts', 'mcp-oauth-authorize-csp.spec.ts', 'mcp-apps-readonly-workspace.spec.ts', 'chrome-workspace.spec.ts', 'agy-account-manager.spec.ts', 'timer-workspace.spec.ts', 'agent-lifecycle-removal.spec.ts', 'native-coding-agent-workspace.spec.ts', 'ai-resources-workspace.spec.ts']).sort();
assert.deepEqual(foundSpecs, expectedSpecs, 'regression spec dropped or drifted during semantic split');
assert.equal(catalog.browserTests, expectedSpecs.length, 'catalog may not silently omit specs');
const snapshotRoot = path.join(browserRoot, '__snapshots__');
// The manifest pins the current approved baseline bytes. They move only with a canonical
// `--update-snapshots=all` run and the matching manifest update; a file-ID split must not.
const visualDir = name => /^web-compact-/.test(name) ? 'fixture-visual-web-compact.spec.ts'
  : /^app-.*-375-linux\.png$/.test(name) ? 'fixture-visual-app-compact.spec.ts'
  : /^app-.*-844x390-linux\.png$/.test(name) ? 'fixture-visual-app-landscape.spec.ts'
  : /^app-/.test(name) ? 'fixture-visual-app.spec.ts' : 'fixture-visual.spec.ts';
const expectedSnapshotPaths = Object.keys(migration.baseline_png_blobs).map(relative =>
  path.join(snapshotRoot, visualDir(path.basename(relative)), path.basename(relative))).sort();
const actualSnapshotPaths = fs.readdirSync(snapshotRoot, { withFileTypes: true })
  .filter(entry => entry.isDirectory())
  .flatMap(entry => fs.readdirSync(path.join(snapshotRoot, entry.name))
    .filter(name => name.endsWith('.png')).map(name => path.join(snapshotRoot, entry.name, name))).sort();
assert.deepEqual(actualSnapshotPaths, expectedSnapshotPaths, 'visual snapshot set changed after semantic split');
assert.equal(actualSnapshotPaths.length, 50, 'all 50 snapshot PNG blobs are retained');
for (const [relative, expectedSha] of Object.entries(migration.baseline_png_blobs)) {
  const filename = path.resolve(snapshotRoot, visualDir(path.basename(relative)), path.basename(relative));
  assert.ok(filename.startsWith(snapshotRoot + path.sep), 'snapshot path escaped browser tree');
  assert.equal(fs.lstatSync(filename).isSymbolicLink(), false, 'snapshots must be real files');
  const bytes = fs.readFileSync(filename);
  const actual = createHash('sha1').update('blob ' + bytes.length + '\0').update(bytes).digest('hex');
  assert.equal(actual, expectedSha, 'visual baseline bytes changed: ' + relative);
}

// #4285: the deployed-identity verifier must follow #4032's GHCR-only GitOps
// authority. GHCR is authoritative, ACR is the legacy witness, and any other
// registry fails closed; a GHCR-only record yields the SC's explicit Pending
// blocker instead of a false Pass or an assertion Fail.
{
  const images = (repository) => ['agent', 'server', 'ui']
    .map((role) => ({ role, repository }));
  assert.equal(deploymentProof.deploymentSourceKind(
    images('crpi-example.cn-beijing.personal.cr.aliyuncs.com/n_public/nession')), 'acr');
  assert.equal(deploymentProof.deploymentSourceKind(
    images('ghcr.io/bestnathan/nession')), 'ghcr');
  assert.equal(deploymentProof.deploymentSourceKind(
    images('registry.example.com/other')), 'unknown');
  assert.equal(deploymentProof.deploymentWitnessDecision('acr').status, 'continue');
  assert.equal(deploymentProof.deploymentWitnessDecision('ghcr').status, 'pending');
  assert.match(deploymentProof.deploymentWitnessDecision('ghcr').reason,
    /GHCR is the sole GitOps deployment registry since #4032/);
  assert.throws(() => deploymentProof.deploymentWitnessDecision('unknown'),
    /approved deployment registry/);
  assert.equal(deploymentProof.deploymentSourceKind([]), 'unknown');
}

assert.ok(catalog.cases.length > 0, 'Case catalog must discover source-aligned Cases');
assert.ok(catalog.scenarios.length > 0, 'scenario catalog must not silently disappear');
assert.equal(catalog.caseLayout, 'canonical');
assert.equal(fs.existsSync(path.join(repo, 'acceptance')), false,
  'root acceptance/ may not reappear as an alias');
assert.ok(fs.existsSync(path.join(repo, 'e2e', 'acceptance', 'contract', 'cases.mjs')),
  'canonical manifest contract must exist');

// CI must preserve a single command surface after the Case source-tree migration.
// The trusted Case selector/updater stay in the workflow, but actual execution
// must flow through ./e2e/run rather than a second legacy entrypoint.
const caseWorkflow = fs.readFileSync(
  path.join(repo, '.github', 'workflows', 'acceptance-cases.yml'), 'utf8');
// #1866 Phase B: one canonical batch invocation, not a per-Case loop. The old
// `args=(acceptance --issue-json …)` array and its while-loop are asserted
// ABSENT, so a future change cannot quietly reintroduce one provision per Case.
assert.match(caseWorkflow, /node workspace\/e2e\/run acceptance-batch/);
assert.match(caseWorkflow, /--selection "\$\{RUNNER_TEMP\}\/selected-cases\.json"/);
assert.doesNotMatch(caseWorkflow, /args=\(acceptance --issue-json/);
assert.doesNotMatch(caseWorkflow, /while read -r issue criterion profile; do/);
assert.doesNotMatch(caseWorkflow, /node workspace\/acceptance\/run-case\.mjs/);
assert.equal(fs.existsSync(path.join(repo, 'acceptance', 'run-case.mjs')), false,
  'legacy public Case runner must be retired');
assert.equal(fs.existsSync(path.join(repo, 'acceptance', 'runtime', 'full-stack.js')), false,
  'legacy Runtime alias must be retired');
assert.equal(fs.existsSync(path.join(repo,'acceptance','verifiers')),false,
  'legacy verifier driver path must be retired');
assert.ok(fs.existsSync(path.join(repo,'e2e','runner','drivers','index.mjs')));
assert.ok(fs.existsSync(path.join(repo,'e2e','runner','drivers','playwright.config.cjs')));
assert.ok(qualityProfiles.some(profile => readSuite(repo, profile).includes('e2e-browser-report-selftest')),
  'the browser report Gate must be an active PR Quality candidate');
const browserReportGate = fs.readFileSync(path.join(repo, 'gates', 'checks', 'e2e-browser-report-selftest.sh'), 'utf8');
assert.match(browserReportGate, /GATE_COMMAND='node e2e\/runner\/drivers\/browser-report\.mjs self-test'/);
assert.equal(fs.existsSync(path.join(repo, 'e2e', 'acceptance', 'evaluator', 'run-case.mjs')), true,
  'canonical internal Case evaluator must exist');
const gateRecipes = fs.readFileSync(path.join(repo, 'justfile'), 'utf8');
assert.match(gateRecipes, /check-acceptance-runtime:[\s\S]*?\.\/gates\/run acceptance-runtime-contract/);
const runtimeGate = fs.readFileSync(path.join(repo, 'gates', 'checks', 'acceptance-runtime-contract.sh'), 'utf8');
// The declared command and the executed one must not drift: the batch
// isolation contract is part of this Gate's own invariant now (#1866 SC-05).
assert.match(runtimeGate,
  /GATE_COMMAND='\.\/e2e\/run --validate && node e2e\/runner\/acceptance-batch-selftest\.mjs && node e2e\/runner\/acceptance-batch-receipt\.mjs'/);
assert.match(runtimeGate,
  /gate_run_invariant node e2e\/runner\/acceptance-batch-selftest\.mjs/);
assert.match(runtimeGate,
  /gate_run_invariant node e2e\/runner\/acceptance-batch-receipt\.mjs/);
assert.match(runtimeGate, /gate_run_invariant \.\/e2e\/run --validate/);
assert.doesNotMatch(gateRecipes, /acceptance\/runtime\/full-stack\.js/);
const acceptanceSkill = fs.readFileSync(path.join(repo, '.claude', 'skills',
  'nession-acceptance', 'SKILL.md'), 'utf8');
assert.match(acceptanceSkill, /\.\/e2e\/run acceptance/);
const acceptanceArchitecture = fs.readFileSync(path.join(repo, 'docs', 'architecture',
  'acceptance-cases.md'), 'utf8');
assert.match(acceptanceArchitecture, /e2e\/runner\/runtime\/full-stack\.js/);
// #1866 Phase B: the runtime profile is resolved per Case by the trusted
// selector and carried inside the selection, not passed as a CLI flag.
assert.match(caseWorkflow, /--selection "\$\{RUNNER_TEMP\}\/selected-cases\.json"/);
assert.match(caseWorkflow, /--sha "\$\{TARGET_SHA\}"/);
const regressionWorkflow = fs.readFileSync(
  path.join(repo, '.github', 'workflows', 'e2e-tests.yml'), 'utf8');
assert.match(regressionWorkflow, /\.\/gates\/run e2e-playwright/);
const regressionGate = fs.readFileSync(path.join(repo, 'gates', 'checks', 'e2e-playwright.sh'), 'utf8');
assert.match(regressionGate, /GATE_COMMAND='cd e2e && CI=true \.\/run test --all'/);
// #1866 SC-03: the regression Gate runs the canonical full suite through the
// shared runtime with the provision counter and JSON report wired in.
// #1876 Phase A: the same single run also produces the assertion receipt the
// independent Browser Design verdict reads.
assert.match(regressionGate,
  /gate_run_invariant bash -c 'cd e2e && CI=true E2E_RUNTIME_PROVISION_LOG="\$3" PLAYWRIGHT_JSON_OUTPUT_FILE="\$1" NESSION_E2E_ASSERTIONS_OUTPUT_FILE="\$2" \.\/run test --all'/);
// And exactly ONE Playwright run invocation: a second one would provision a
// second full stack, which is the waste this Gate contract forbids.
assert.equal((regressionGate.match(/gate_run_invariant bash -c 'cd e2e && CI=true/g) || []).length, 1,
  'the regression Gate must invoke the Playwright runtime exactly once');
const caseSmokeWorkflow = fs.readFileSync(
  path.join(repo, '.github', 'workflows', 'acceptance-case-smoke.yml'), 'utf8');
assert.match(caseSmokeWorkflow, /\.\/e2e\/run acceptance/);
const scenarioSmokeWorkflow = fs.readFileSync(
  path.join(repo, '.github', 'workflows', 'e2e-scenario-smoke.yml'), 'utf8');
assert.match(scenarioSmokeWorkflow, /\.\/e2e\/run scenario/);


const checked = call('--validate');
assert.equal(checked.code, 0);
assert.ok(JSON.parse(checked.stdout).case_count > 0);

expectError('test');
expectError('test', '--all');
expectError('test', '--id', 'terminal-io');
expectError('test', '--id', 'does-not-exist'); // CI-only: prevents unsafe local stack launch
expectError('test', '--suite', '../escape');
expectError('acceptance', '--issue', '0', '--sc', 'SC-01',
  '--sha', 'a'.repeat(40), '--stage', 'staging');
expectError('acceptance', '--issue', '1474', '--sc', 'SC-9999',
  '--sha', 'b'.repeat(40), '--stage', 'staging');
expectError('scenario', 'not-declared');
expectError('scenario', 'terminal-attach-resume');
expectError('compare', 'missing-file.json');
expectError('unknown');

const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-run-cli-selftest-'));
try {
  const left = path.join(temp, 'left.json');
  const right = path.join(temp, 'right.json');
  const fixture = (target, restored) => ({
    schema_version: 1, kind: 'e2e_scenario_observation', scenario: 'terminal-attach-resume',
    target_sha: target.repeat(40), config_sha256: 'c'.repeat(64),
    status: 'Completed', evaluation: null, observation_count: 3,
    observations: [
      { at: '2026-10-09T00:00:00.000Z', stage: 'before-reload',
        browser: { marker_count: 1, mounted: true }, backend: { marker_count: 240 } },
      { at: '2026-10-09T00:00:01.000Z', stage: 'after-reload',
        browser: { marker_count: 20, mounted: true }, backend: { marker_count: 240 } },
      { at: '2026-10-09T00:00:02.000Z', stage: 'after-reload',
        browser: { marker_count: restored, mounted: true }, backend: { marker_count: 240 } },
    ],
  });
  fs.writeFileSync(left, JSON.stringify(fixture('a', 100)));
  fs.writeFileSync(right, JSON.stringify(fixture('b', 240)));
  const compared = call('compare', left, right);
  assert.equal(compared.code, 0);
  const delta = JSON.parse(compared.stdout);
  assert.equal(delta.evaluation, null);
  assert.equal(delta.differences.some((item) => item.field === 'target_sha'), true);
  assert.equal(delta.scenario, 'terminal-attach-resume');
  assert.equal(delta.config_comparable, true);
  assert.equal(delta.left.timeline.length, 3);
  assert.equal(delta.observed_delta.final_browser_marker_count, 140);
  assert.match(delta.limitations, /not synchronized/);
  assert.equal(delta.source_comparison.same_target_sha, false);
  assert.equal(delta.source_comparison.left.independently_authenticated, false);
  assert.equal(delta.source_comparison.environment_identity, 'not-recorded');
  assert.match(delta.limitations, /not independently authenticated/);
  const sourceRecord = (target, runId) => ({
    ...fixture(target, 240), run_id: runId, run_attempt: 1, run_index: 1,
    source: { repository: 'BestNathan/nession', workflow_id: 378682095,
      run_id: runId, run_attempt: 1, event: 'pull_request',
      target_sha: target.repeat(40), scenario_tree_sha: 'a'.repeat(40),
      original_sha256: 'd'.repeat(64) },
  });
  fs.writeFileSync(left, JSON.stringify(sourceRecord('a', 101)));
  fs.writeFileSync(right, JSON.stringify(sourceRecord('b', 102)));
  const cross = call('compare', left, right);
  assert.equal(cross.code, 0);
  const comparison = JSON.parse(cross.stdout);
  assert.equal(comparison.source_comparison.left.source_fields,
    'internally-consistent-but-unverified');
  assert.equal(comparison.source_comparison.left.run_id, 101);
  assert.equal(comparison.source_comparison.right.run_id, 102);
  assert.equal(comparison.source_comparison.same_source_run, false);
  assert.equal(comparison.source_comparison.same_target_sha, false);
  assert.equal(comparison.source_comparison.left.independently_authenticated, false);
  const spoof = sourceRecord('b', 102);
  spoof.source.target_sha = 'a'.repeat(40);
  fs.writeFileSync(right, JSON.stringify(spoof));
  expectError('compare', left, right);
  const crossRun = sourceRecord('b', 102);
  crossRun.source.run_id = 999;
  fs.writeFileSync(right, JSON.stringify(crossRun));
  expectError('compare', left, right);
  // Source identity fields may be consistent yet still not authenticated.
  // This compares observations only; trusted ingestion must attest workflow_run.

  const corrupt = fixture('a', 240);
  corrupt.observations[1].browser.marker_count = -1;
  fs.writeFileSync(right, JSON.stringify(corrupt));
  expectError('compare', left, right);
  corrupt.observations[1].browser.marker_count = 20;
  corrupt.observation_count = 4;
  fs.writeFileSync(right, JSON.stringify(corrupt));
  expectError('compare', left, right);
} finally {
  fs.rmSync(temp, { recursive: true, force: true });
}
console.log('canonical E2E CLI self-test: catalog, validation, error/empty and compare contracts passed');
