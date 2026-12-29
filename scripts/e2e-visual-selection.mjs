#!/usr/bin/env node
// Canonical owner for scoped visual Gate selection, fail-closed execution
// verification, and bounded receipts (#4841).
//
// Why this exists: PR #4809 (staging -> main) modified shared shell, Session
// presentation, App/Web layout, and fixture code while touching only
// `e2e/tests/browser/fixture-env.spec.ts`. Neither `promotionE2ESelection` nor
// `BROWSER_DESIGN_IDS` ran any `fixture-visual*` spec, so 17 screenshot drifts
// surfaced later in Main Full Regression run 46599119412.
//
// This module owns ONE affected-area taxonomy mapping repository paths to a
// bounded visual Gate family (`none` | `web` | `app` | `all`), validated
// against `e2e/runner/test-catalog.cjs`. It never expands ordinary PRs to the
// full browser suite, never maintains a second source-file -> test-ID table,
// and never invokes `--update-snapshots`.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { summarize } from '../e2e/runner/selected-report.mjs';
import { classifyChangedPaths } from './e2e-full-applicability.mjs';
import { planDigest } from './issue-e2e-plan.mjs';

const require = createRequire(import.meta.url);
const testCatalog = require('../e2e/runner/test-catalog.cjs');

const REPO = 'BestNathan/nession';
const SHA = /^[0-9a-f]{40}$/;
const HEX64 = /^[0-9a-f]{64}$/;
const ID = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
const POSITIVE_INT = (value) => Number.isSafeInteger(value) && value > 0;
const NONNEG_INT = (value) => Number.isSafeInteger(value) && value >= 0;

export const VISUAL_RECEIPT_PREFIX = 'E2E_VISUAL_SCOPED_RECEIPT_V1 ';
export const VISUAL_RECEIPT_KIND = 'e2e_visual_scoped';
export const VISUAL_WORKFLOW = '.github/workflows/e2e-tests.yml';
export const VISUAL_WORKFLOW_NAME = 'E2E / Tests';
export const VISUAL_JOB_NAME = 'e2e';
export const VISUAL_EVENTS = Object.freeze(['pull_request', 'push']);
export const VISUAL_COALESCED_STEP = 'Verify scoped visual Gate from the single E2E run';
export const VISUAL_STANDALONE_STEP = 'Run scoped visual Gate (standalone)';
export const VISUAL_NON_APPLICABLE_STEP = 'Emit non-applicable scoped visual Gate receipt';

// Bounded visual Gate families. `all` dynamically includes any additional
// `fixture-visual*` spec discovered by `e2e/runner/test-catalog.cjs` so new
// visual baselines cannot silently escape conservative selection.
export const VISUAL_FAMILIES = Object.freeze({
  none: Object.freeze([]),
  web: Object.freeze(['fixture-visual', 'fixture-visual-web-compact']),
  app: Object.freeze([
    'fixture-visual-app',
    'fixture-visual-app-compact',
    'fixture-visual-app-landscape',
  ]),
});

export const VISUAL_AREAS = Object.freeze([
  'non-visual',
  'app-layout',
  'web-layout',
  'shared-rendering',
  'shared-styles-tokens-fonts',
  'fixture-data',
  'snapshot-test-infra',
  'unknown-rendering',
  'unknown',
]);

const ALL_FAMILY_AREAS = new Set([
  'shared-rendering',
  'shared-styles-tokens-fonts',
  'fixture-data',
  'snapshot-test-infra',
  'unknown-rendering',
  'unknown',
]);

const ROOT_JS_MANIFESTS = new Set([
  'package.json',
  'pnpm-lock.yaml',
  'pnpm-workspace.yaml',
  '.pnpmfile.cjs',
]);

const WEB_BUILD_MANIFESTS = new Set([
  'web/index.html',
  'web/src/index.css',
  'web/vite.config.ts',
  'web/package.json',
  'web/pnpm-lock.yaml',
  'web/tsconfig.json',
  'web/tsconfig.node.json',
  'web/components.json',
]);

const WEB_BUILD_CI_SCRIPTS = new Set([
  'scripts/ci/web-preview-parity.mjs',
  'scripts/ci/web-build-artifact.mjs',
  'scripts/ci/try-web-build-reuse.sh',
]);

const VISUAL_INFRA_EXACT_PATHS = new Set([
  'e2e/tests/browser/migration-parity.json',
  'e2e/helpers/fixtureVisual.ts',
  'e2e/helpers/capsule.ts',
  'e2e/playwright.config.ts',
  'e2e/globalSetup.ts',
  'e2e/runtime.ts',
  'e2e/package.json',
  'e2e/pnpm-lock.yaml',
  'e2e/run',
  'e2e/runner/test-catalog.cjs',
  'e2e/runner/selected-report.mjs',
  'scripts/e2e-visual-selection.mjs',
  'gates/checks/e2e-visual-scoped.sh',
  'gates/checks/e2e-playwright.sh',
  'gates/checks/design-system-browser.sh',
  'gates/lib/web-preview.sh',
  'gates/suites/e2e.gates',
  '.github/workflows/e2e-tests.yml',
]);

const NON_VISUAL_ROOT_FILES = new Set([
  'Cargo.toml',
  'Cargo.lock',
  'rust-toolchain.toml',
  'justfile',
  '.mcp.json',
  '.gitignore',
  '.dockerignore',
  'Dockerfile',
  'e2e/playwright.pages.config.ts',
  'e2e/pagesGlobalSetup.mjs',
  'e2e/.gitignore',
  'web/.gitignore',
  'web/.node-version',
  'web/eslint.config.js',
]);

const SHARED_RENDERING_EXACT_FILES = new Set([
  'web/src/App.tsx',
  'web/src/main.tsx',
  'web/src/types.ts',
  'web/src/vite-env.d.ts',
]);

const SHARED_RENDERING_PREFIXES = Object.freeze([
  'web/src/app/',
  'web/src/components/',
  'web/src/capabilities/',
  'web/src/product/',
  'web/src/platform/',
  'web/src/shared/',
  'web/src/extensions/',
  'web/src/generated/',
]);

const NON_VISUAL_PREFIXES = Object.freeze([
  'crates/',
  '.cargo/',
  'e2e/acceptance/',
  'e2e/scenarios/',
  'e2e/pages/',
  'e2e/helpers/',
  'e2e/runner/',
  'pages/',
  '.github/workflows/',
  '.github/actions/',
  'scripts/',
  'gates/',
  '.claude/',
  '.agents/',
  '.githooks/',
  'deploy/',
  'extensions/',
  'plugins/',
  'skills/',
]);

function sha256Json(value) {
  return createHash('sha256').update(JSON.stringify(value)).digest('hex');
}

function isDocPath(file) {
  return file.endsWith('.md') || file.startsWith('docs/') || file.startsWith('web/docs/');
}

function isVisualSpecPath(file) {
  return /^e2e\/tests\/browser\/fixture-visual(?:-[a-z0-9-]+)?\.spec\.ts$/.test(file);
}

function isWebTestOrLintPath(file) {
  return (
    file.startsWith('web/src/test/') ||
    /^web\/src\/(?:.*\/)?__tests__\//.test(file) ||
    file.startsWith('web/eslint-plugin-nession/') ||
    file === 'web/eslint.config.js' ||
    file === 'web/.gitignore' ||
    file === 'web/.node-version'
  );
}

function isWebStyleOrFontPath(file) {
  return file.startsWith('web/') && /\.(css|scss|woff|woff2|ttf|otf)$/i.test(file);
}

function canonicalVisualPlanDigest(plan) {
  return sha256Json({
    schema_version: plan.schema_version,
    kind: plan.kind,
    base_sha: plan.base_sha,
    head_sha: plan.head_sha,
    applicable: plan.applicable,
    visual_family: plan.visual_family,
    areas: plan.areas,
    reason: plan.reason,
    selected_ids: plan.selected_ids,
  });
}

export function discoverCatalogIds(repoRoot) {
  return testCatalog.discover(path.join(repoRoot, 'e2e', 'tests')).map((entry) => entry.id);
}

export function resolveVisualFamilyIds(family, catalogIds) {
  if (!Array.isArray(catalogIds) || catalogIds.length === 0) {
    throw new Error('visual family resolution requires a non-empty canonical E2E catalog');
  }
  const available = new Set(catalogIds);
  if (family === 'none') return [];
  if (family === 'web' || family === 'app') {
    const ids = [...VISUAL_FAMILIES[family]].sort();
    for (const id of ids) {
      if (!available.has(id)) {
        throw new Error(`canonical visual spec missing from catalog: ${id}`);
      }
    }
    return ids;
  }
  if (family === 'all') {
    const ids = new Set([...VISUAL_FAMILIES.web, ...VISUAL_FAMILIES.app]);
    for (const id of ids) {
      if (!available.has(id)) {
        throw new Error(`canonical visual spec missing from catalog: ${id}`);
      }
    }
    for (const id of catalogIds) {
      if (id.startsWith('fixture-visual')) ids.add(id);
    }
    return [...ids].sort();
  }
  throw new Error(`invalid visual family: ${String(family)}`);
}

// Single canonical affected-area classification for visual regression routing.
export function categorizeVisualPath(file) {
  if (typeof file !== 'string' || !file || /[\r\n\0]/.test(file)) return 'unknown';

  // Documentation never changes rendered pixels.
  if (isDocPath(file)) return 'non-visual';

  // Snapshot, visual spec, Playwright harness, and visual Gate infrastructure.
  if (
    file.startsWith('e2e/tests/browser/__snapshots__/') ||
    isVisualSpecPath(file) ||
    file.startsWith('e2e/helpers/ui-assert/') ||
    file.startsWith('e2e/runner/runtime/') ||
    VISUAL_INFRA_EXACT_PATHS.has(file)
  ) {
    return 'snapshot-test-infra';
  }

  // Global styles, design tokens, fonts, and Web build inputs.
  if (
    file.startsWith('design/') ||
    file.startsWith('web/public/') ||
    WEB_BUILD_MANIFESTS.has(file) ||
    ROOT_JS_MANIFESTS.has(file) ||
    WEB_BUILD_CI_SCRIPTS.has(file) ||
    isWebStyleOrFontPath(file)
  ) {
    return 'shared-styles-tokens-fonts';
  }

  // Fixture data consumed by visual specs (unit/integration tests excluded below).
  if (
    (file.startsWith('web/src/app/fixture/') && !isWebTestOrLintPath(file)) ||
    file.startsWith('e2e/fixtures/')
  ) {
    return 'fixture-data';
  }

  // Non-visual Web tests and ESLint/ignore config.
  if (isWebTestOrLintPath(file)) return 'non-visual';

  // Experience-scoped layouts select bounded visual families.
  if (file.startsWith('web/src/app/experiences/app/')) return 'app-layout';
  if (file.startsWith('web/src/app/experiences/web/')) return 'web-layout';

  // Shared rendering, shell, Session presentation, capabilities, primitives.
  if (
    SHARED_RENDERING_EXACT_FILES.has(file) ||
    SHARED_RENDERING_PREFIXES.some((prefix) => file.startsWith(prefix))
  ) {
    return 'shared-rendering';
  }

  // Unknown path under web/ conservatively selects all visual specs.
  if (file.startsWith('web/')) return 'unknown-rendering';

  // Known non-visual repository surfaces.
  if (
    NON_VISUAL_ROOT_FILES.has(file) ||
    file.startsWith('Dockerfile.') ||
    /^e2e\/tests\/browser\/[a-z0-9-]+\.spec\.ts$/.test(file) ||
    NON_VISUAL_PREFIXES.some((prefix) => file.startsWith(prefix))
  ) {
    return 'non-visual';
  }

  // Unrecognized path outside known surfaces fails closed to all visual specs.
  return 'unknown';
}

export function classifyVisualImpact(paths) {
  if (!Array.isArray(paths) || paths.length === 0) {
    return {
      applicable: true,
      visual_family: 'all',
      areas: ['unknown'],
      reason: 'no-verifiable-change-scope',
      changed_paths: [],
    };
  }
  for (const file of paths) {
    if (typeof file !== 'string' || !file || /[\r\n\0]/.test(file)) {
      return {
        applicable: true,
        visual_family: 'all',
        areas: ['unknown'],
        reason: 'unrecognized-changed-path',
        changed_paths: paths.slice(0, 50),
      };
    }
  }
  const entries = paths.map((file) => ({ file, area: categorizeVisualPath(file) }));
  const impacting = entries.filter((entry) => entry.area !== 'non-visual');
  if (impacting.length === 0) {
    return {
      applicable: false,
      visual_family: 'none',
      areas: ['non-visual'],
      reason: 'no-visual-impact',
      changed_paths: paths.slice(0, 50),
    };
  }
  const areaSet = new Set(impacting.map((entry) => entry.area));
  const areas = [...areaSet].sort();
  let visualFamily;
  let reason;
  if (areas.some((area) => ALL_FAMILY_AREAS.has(area))) {
    visualFamily = 'all';
    reason = areaSet.has('unknown')
      ? 'unknown-path-conservative-all-visual'
      : areaSet.has('unknown-rendering')
        ? 'unknown-rendering-conservative-all-visual'
        : areaSet.has('snapshot-test-infra')
          ? 'snapshot-or-test-infra-change'
          : areaSet.has('shared-styles-tokens-fonts')
            ? 'shared-styles-tokens-or-fonts-change'
            : areaSet.has('fixture-data')
              ? 'fixture-data-change'
              : 'shared-rendering-change';
  } else if (areaSet.has('app-layout') && areaSet.has('web-layout')) {
    visualFamily = 'all';
    reason = 'app-and-web-layout-change';
  } else if (areaSet.has('app-layout')) {
    visualFamily = 'app';
    reason = 'app-layout-change';
  } else if (areaSet.has('web-layout')) {
    visualFamily = 'web';
    reason = 'web-layout-change';
  } else {
    visualFamily = 'all';
    reason = 'conservative-all-visual';
  }
  return {
    applicable: true,
    visual_family: visualFamily,
    areas,
    reason,
    changed_paths: impacting.map((entry) => entry.file).slice(0, 50),
  };
}

function buildPlanRecord({ baseSha, headSha, classification, catalogIds }) {
  const selectedIds = resolveVisualFamilyIds(classification.visual_family, catalogIds);
  const plan = {
    schema_version: 1,
    kind: VISUAL_RECEIPT_KIND + '_plan',
    base_sha: baseSha,
    head_sha: headSha,
    applicable: classification.applicable,
    visual_family: classification.visual_family,
    areas: classification.areas,
    reason: classification.reason,
    selected_ids: selectedIds,
    selected_count: selectedIds.length,
    changed_paths: classification.changed_paths,
  };
  return { ...plan, plan_digest: canonicalVisualPlanDigest(plan) };
}

function git(repoRoot, args) {
  return execFileSync('git', args, {
    cwd: repoRoot,
    encoding: 'utf8',
    maxBuffer: 8 * 1024 * 1024,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
}

export function planFromGit({ repoRoot, baseSha, headSha, catalogIds = null }) {
  if (!SHA.test(String(headSha ?? ''))) {
    throw new Error('visual selection plan requires an exact 40-character head SHA');
  }
  const actualHead = git(repoRoot, ['rev-parse', 'HEAD']).trim();
  if (actualHead !== headSha) {
    throw new Error(`visual selection HEAD mismatch: requested ${headSha}, checkout ${actualHead}`);
  }
  const resolvedCatalog = catalogIds ?? discoverCatalogIds(repoRoot);
  if (
    !SHA.test(String(baseSha ?? '')) ||
    baseSha === '0'.repeat(40) ||
    baseSha === headSha
  ) {
    return buildPlanRecord({
      baseSha: null,
      headSha,
      classification: {
        applicable: true,
        visual_family: 'all',
        areas: ['unknown'],
        reason: 'unverifiable-change-scope',
        changed_paths: [],
      },
      catalogIds: resolvedCatalog,
    });
  }
  let paths;
  try {
    git(repoRoot, ['cat-file', '-e', `${baseSha}^{commit}`]);
    const raw = git(repoRoot, ['diff', '--no-renames', '--name-only', '-z', baseSha, headSha]);
    paths = raw ? raw.split('\0').filter(Boolean) : [];
  } catch {
    return buildPlanRecord({
      baseSha: null,
      headSha,
      classification: {
        applicable: true,
        visual_family: 'all',
        areas: ['unknown'],
        reason: 'unverifiable-change-scope',
        changed_paths: [],
      },
      catalogIds: resolvedCatalog,
    });
  }
  const classification = classifyVisualImpact(paths);
  return buildPlanRecord({ baseSha, headSha, classification, catalogIds: resolvedCatalog });
}

export function validateVisualPlan(plan) {
  if (!plan || plan.schema_version !== 1 || plan.kind !== VISUAL_RECEIPT_KIND + '_plan') {
    throw new Error('invalid visual selection plan header');
  }
  if (!SHA.test(String(plan.head_sha ?? ''))) {
    throw new Error('invalid visual selection plan head_sha');
  }
  if (plan.base_sha !== null && !SHA.test(String(plan.base_sha ?? ''))) {
    throw new Error('invalid visual selection plan base_sha');
  }
  if (typeof plan.applicable !== 'boolean') {
    throw new Error('invalid visual selection plan applicable flag');
  }
  if (!['none', 'web', 'app', 'all'].includes(plan.visual_family)) {
    throw new Error('invalid visual selection plan visual_family');
  }
  if (!Array.isArray(plan.areas) || plan.areas.length === 0 ||
      plan.areas.some((area) => !VISUAL_AREAS.includes(area))) {
    throw new Error('invalid visual selection plan areas');
  }
  if (typeof plan.reason !== 'string' || !plan.reason.trim()) {
    throw new Error('invalid visual selection plan reason');
  }
  if (!Array.isArray(plan.selected_ids) ||
      plan.selected_ids.some((id) => !ID.test(String(id))) ||
      new Set(plan.selected_ids).size !== plan.selected_ids.length ||
      plan.selected_count !== plan.selected_ids.length) {
    throw new Error('invalid visual selection plan selected_ids');
  }
  if (plan.applicable) {
    if (plan.visual_family === 'none' || plan.selected_ids.length === 0) {
      throw new Error('applicable visual plan must select at least one visual spec');
    }
  } else if (plan.visual_family !== 'none' || plan.selected_ids.length !== 0) {
    throw new Error('non-applicable visual plan must select zero specs and family=none');
  }
  if (!HEX64.test(String(plan.plan_digest ?? '')) ||
      canonicalVisualPlanDigest(plan) !== plan.plan_digest) {
    throw new Error('visual selection plan digest mismatch');
  }
  return plan;
}

// Verify executed Playwright output using the single canonical report owner
// (`e2e/runner/selected-report.mjs`). Fails closed on zero/missing selected IDs,
// skipped/flaky/failed tests, zero executed assertions, or SHA mismatch.
export function verifyVisualExecution({ plan, report, assertions, sha, actualSha }) {
  validateVisualPlan(plan);
  if (!plan.applicable || plan.selected_ids.length === 0) {
    throw new Error('cannot verify visual execution for a non-applicable or empty visual plan');
  }
  if (!SHA.test(String(sha ?? '')) || !SHA.test(String(actualSha ?? ''))) {
    throw new Error('visual Gate verification requires exact 40-character SHAs');
  }
  if (sha !== actualSha) {
    throw new Error(`visual Gate SHA mismatch: requested ${sha}, checkout ${actualSha}`);
  }
  if (plan.head_sha !== sha) {
    throw new Error(`visual plan SHA mismatch: plan ${plan.head_sha}, target ${sha}`);
  }
  if (!report || !Array.isArray(report.suites) || report.stats == null) {
    throw new Error('missing Playwright JSON report for visual Gate verification');
  }
  if (!assertions || assertions.schema_version !== 1 ||
      assertions.kind !== 'playwright_assertion_steps' ||
      !Array.isArray(assertions.tests)) {
    throw new Error('missing or invalid Playwright assertion receipt for visual Gate verification');
  }

  const selectedSet = new Set(plan.selected_ids);
  const projectedAssertions = {
    schema_version: assertions.schema_version,
    kind: assertions.kind,
    tests: assertions.tests.filter((row) => selectedSet.has(row?.id)),
  };

  const canonicalBaseSha = plan.base_sha ?? '0'.repeat(40);
  const syntheticPlan = {
    schema_version: 1,
    kind: 'issue_e2e_selection',
    base_sha: canonicalBaseSha,
    target_sha: sha,
    issues: [],
    selected: plan.selected_ids.map((id) => ({ id, owners: [] })),
    mode: 'selected',
  };
  syntheticPlan.plan_digest = planDigest(syntheticPlan);

  const summary = summarize(syntheticPlan, report, projectedAssertions);
  const failed = summary.results.filter((row) =>
    row.result !== 'Pass' ||
    row.discovered <= 0 ||
    row.passed !== row.discovered ||
    row.failed > 0 ||
    row.skipped > 0 ||
    row.flaky > 0 ||
    row.assertions <= 0
  );
  if (summary.status !== 'Pass' || failed.length > 0) {
    const detail = failed.map((row) =>
      `${row.id}:${row.result}(discovered=${row.discovered},passed=${row.passed},failed=${row.failed},skipped=${row.skipped},flaky=${row.flaky},assertions=${row.assertions})`
    ).join(', ');
    throw new Error(`scoped visual Gate verification failed: ${detail || summary.status}`);
  }

  const executedIds = summary.results.map((row) => row.id).sort();
  const expectedIds = [...plan.selected_ids].sort();
  assert.deepEqual(executedIds, expectedIds, 'executed visual IDs differ from selected visual IDs');

  const testsPassed = summary.results.reduce((acc, row) => acc + row.passed, 0);
  const totalAssertions = summary.results.reduce((acc, row) => acc + row.assertions, 0);
  if (testsPassed <= 0 || totalAssertions <= 0) {
    throw new Error('scoped visual Gate recorded zero passed tests or zero assertions');
  }

  return {
    selected_ids: expectedIds,
    executed_ids: executedIds,
    selected_count: expectedIds.length,
    executed_count: executedIds.length,
    tests_passed: testsPassed,
    assertions: totalAssertions,
    results: summary.results,
  };
}

export function makeVisualScopedReceipt({
  env = process.env,
  runId = env?.GITHUB_RUN_ID,
  runAttempt = env?.GITHUB_RUN_ATTEMPT,
  workflow = VISUAL_WORKFLOW,
  plan,
  mode,
  execution = null,
}) {
  validateVisualPlan(plan);
  const parsedRun = Number(runId);
  const parsedAttempt = Number(runAttempt);
  if (!POSITIVE_INT(parsedRun) || !POSITIVE_INT(parsedAttempt)) {
    throw new Error('visual Gate receipt requires positive run_id and run_attempt');
  }
  const repository = env?.GITHUB_REPOSITORY || REPO;
  if (plan.applicable) {
    if (!['coalesced', 'standalone'].includes(mode)) {
      throw new Error(`invalid execution mode for applicable visual receipt: ${String(mode)}`);
    }
    if (!execution) {
      throw new Error('applicable visual receipt requires verified execution counters');
    }
    const receipt = {
      schema_version: 1,
      kind: VISUAL_RECEIPT_KIND,
      repository,
      workflow,
      run_id: parsedRun,
      run_attempt: parsedAttempt,
      base_sha: plan.base_sha,
      head_sha: plan.head_sha,
      applicable: true,
      visual_family: plan.visual_family,
      areas: [...plan.areas].sort(),
      reason: plan.reason,
      mode,
      selected_ids: [...execution.selected_ids].sort(),
      executed_ids: [...execution.executed_ids].sort(),
      selected_count: execution.selected_count,
      executed_count: execution.executed_count,
      tests_passed: execution.tests_passed,
      assertions: execution.assertions,
      status: 'pass',
    };
    return validateVisualScopedReceipt(receipt);
  }
  const receipt = {
    schema_version: 1,
    kind: VISUAL_RECEIPT_KIND,
    repository,
    workflow,
    run_id: parsedRun,
    run_attempt: parsedAttempt,
    base_sha: plan.base_sha,
    head_sha: plan.head_sha,
    applicable: false,
    visual_family: 'none',
    areas: [...plan.areas].sort(),
    reason: plan.reason,
    mode: 'not-applicable',
    selected_ids: [],
    executed_ids: [],
    selected_count: 0,
    executed_count: 0,
    tests_passed: 0,
    assertions: 0,
    status: 'not-applicable',
  };
  return validateVisualScopedReceipt(receipt);
}

const RECEIPT_KEYS = new Set([
  'schema_version',
  'kind',
  'repository',
  'workflow',
  'run_id',
  'run_attempt',
  'base_sha',
  'head_sha',
  'applicable',
  'visual_family',
  'areas',
  'reason',
  'mode',
  'selected_ids',
  'executed_ids',
  'selected_count',
  'executed_count',
  'tests_passed',
  'assertions',
  'status',
]);

export function validateVisualScopedReceipt(receipt) {
  if (!receipt || typeof receipt !== 'object' ||
      receipt.schema_version !== 1 ||
      receipt.kind !== VISUAL_RECEIPT_KIND ||
      receipt.repository !== REPO ||
      typeof receipt.workflow !== 'string' || !receipt.workflow.startsWith('.github/workflows/') ||
      !POSITIVE_INT(receipt.run_id) ||
      !POSITIVE_INT(receipt.run_attempt) ||
      (receipt.base_sha !== null && !SHA.test(String(receipt.base_sha ?? ''))) ||
      !SHA.test(String(receipt.head_sha ?? '')) ||
      typeof receipt.applicable !== 'boolean' ||
      !['none', 'web', 'app', 'all'].includes(receipt.visual_family) ||
      !Array.isArray(receipt.areas) || receipt.areas.length === 0 ||
      receipt.areas.some((area) => !VISUAL_AREAS.includes(area)) ||
      typeof receipt.reason !== 'string' || !receipt.reason.trim() ||
      !['coalesced', 'standalone', 'not-applicable'].includes(receipt.mode) ||
      !Array.isArray(receipt.selected_ids) ||
      !Array.isArray(receipt.executed_ids) ||
      receipt.selected_ids.some((id) => !ID.test(String(id))) ||
      receipt.executed_ids.some((id) => !ID.test(String(id))) ||
      !NONNEG_INT(receipt.selected_count) ||
      !NONNEG_INT(receipt.executed_count) ||
      !NONNEG_INT(receipt.tests_passed) ||
      !NONNEG_INT(receipt.assertions) ||
      !['pass', 'not-applicable'].includes(receipt.status)) {
    throw new Error('invalid scoped visual Gate receipt');
  }
  if (Object.keys(receipt).some((key) => !RECEIPT_KEYS.has(key))) {
    throw new Error('unexpected scoped visual Gate receipt fields');
  }
  if (receipt.selected_count !== receipt.selected_ids.length ||
      receipt.executed_count !== receipt.executed_ids.length ||
      new Set(receipt.selected_ids).size !== receipt.selected_ids.length ||
      new Set(receipt.executed_ids).size !== receipt.executed_ids.length) {
    throw new Error('scoped visual Gate receipt ID counts are inconsistent');
  }
  if (receipt.applicable) {
    if (receipt.status !== 'pass' ||
        receipt.visual_family === 'none' ||
        !['coalesced', 'standalone'].includes(receipt.mode) ||
        receipt.selected_ids.length === 0 ||
        receipt.executed_ids.length !== receipt.selected_ids.length ||
        JSON.stringify([...receipt.selected_ids].sort()) !== JSON.stringify([...receipt.executed_ids].sort()) ||
        receipt.tests_passed <= 0 ||
        receipt.assertions <= 0) {
      throw new Error('applicable scoped visual Gate receipt must prove executed visual tests');
    }
  } else {
    if (receipt.status !== 'not-applicable' ||
        receipt.visual_family !== 'none' ||
        receipt.mode !== 'not-applicable' ||
        receipt.selected_ids.length !== 0 ||
        receipt.executed_ids.length !== 0 ||
        receipt.tests_passed !== 0 ||
        receipt.assertions !== 0) {
      throw new Error('non-applicable scoped visual Gate receipt must not claim Pass or executions');
    }
  }
  return receipt;
}

export function parseVisualScopedReceiptLog(log) {
  if (typeof log !== 'string' || log.length > 4 * 1024 * 1024) {
    throw new Error('invalid scoped visual Gate log size');
  }
  const candidates = log.split(/\r?\n/)
    .filter((line) => line.includes(VISUAL_RECEIPT_PREFIX));
  if (candidates.length === 0) return null;
  if (candidates.length !== 1) {
    throw new Error('ambiguous duplicate scoped visual Gate receipt lines');
  }
  const match = candidates[0].match(/E2E_VISUAL_SCOPED_RECEIPT_V1 (\{.*\})\s*$/);
  if (!match || match[1].length > 16384) {
    throw new Error('invalid scoped visual Gate receipt framing');
  }
  return validateVisualScopedReceipt(JSON.parse(match[1]));
}

export function attestVisualScopedReceipt(receipt, run, job) {
  validateVisualScopedReceipt(receipt);
  const normalizeWorkflow = (value) => String(value ?? '').replace(/@refs\/[^\s]+$/, '');
  const steps = Array.isArray(job?.steps) ? job.steps : [];
  if (
    run?.id !== receipt.run_id ||
    run?.run_attempt !== receipt.run_attempt ||
    run?.head_sha !== receipt.head_sha ||
    !VISUAL_EVENTS.includes(run?.event) ||
    run?.name !== VISUAL_WORKFLOW_NAME ||
    normalizeWorkflow(run?.path) !== receipt.workflow ||
    run?.repository?.full_name !== REPO ||
    run?.head_repository?.full_name !== REPO ||
    run?.status !== 'completed' ||
    !['success', 'failure'].includes(run?.conclusion) ||
    job?.name !== VISUAL_JOB_NAME ||
    job?.run_id !== receipt.run_id ||
    job?.run_attempt !== receipt.run_attempt ||
    job?.head_sha !== receipt.head_sha ||
    job?.status !== 'completed' ||
    job?.conclusion !== 'success'
  ) {
    throw new Error('scoped visual Gate receipt Run/Attempt/job provenance mismatch');
  }
  if (receipt.applicable) {
    const requiredStep = receipt.mode === 'coalesced'
      ? VISUAL_COALESCED_STEP
      : VISUAL_STANDALONE_STEP;
    const matches = steps.filter((step) => step?.name === requiredStep);
    if (matches.length !== 1 || matches[0].conclusion !== 'success') {
      throw new Error(`scoped visual Gate required step mismatch: ${requiredStep}`);
    }
  } else {
    const emitMatches = steps.filter((step) => step?.name === VISUAL_NON_APPLICABLE_STEP);
    if (emitMatches.length !== 1 || emitMatches[0].conclusion !== 'success') {
      throw new Error(`scoped visual Gate non-applicable step mismatch: ${VISUAL_NON_APPLICABLE_STEP}`);
    }
    for (const execStep of [VISUAL_COALESCED_STEP, VISUAL_STANDALONE_STEP]) {
      const execMatches = steps.filter((step) => step?.name === execStep);
      if (execMatches.some((step) => step.conclusion !== 'skipped')) {
        throw new Error(`non-applicable visual receipt conflicts with executed step: ${execStep}`);
      }
    }
  }
  return Object.freeze({
    kind: 'verified_' + VISUAL_RECEIPT_KIND,
    run_id: receipt.run_id,
    run_attempt: receipt.run_attempt,
    base_sha: receipt.base_sha,
    head_sha: receipt.head_sha,
    applicable: receipt.applicable,
    visual_family: receipt.visual_family,
    mode: receipt.mode,
    selected_ids: receipt.selected_ids,
    executed_ids: receipt.executed_ids,
    tests_passed: receipt.tests_passed,
    assertions: receipt.assertions,
    status: receipt.status,
  });
}

function parseFlagArgs(argv) {
  const flags = {};
  for (let i = 0; i < argv.length; i++) {
    const token = argv[i];
    if (!token.startsWith('--')) throw new Error(`unexpected argument: ${token}`);
    const key = token.slice(2);
    const value = argv[++i];
    if (value === undefined || value.startsWith('--')) {
      throw new Error(`missing value for --${key}`);
    }
    flags[key] = value;
  }
  return flags;
}

function writeReceipt(line, receiptFile) {
  if (receiptFile) {
    if (!path.isAbsolute(receiptFile)) {
      throw new Error('--receipt must be an absolute path');
    }
    fs.mkdirSync(path.dirname(receiptFile), { recursive: true });
    fs.writeFileSync(receiptFile, line);
  }
  process.stdout.write(line);
}

function runStandaloneVisualGate({ repoRoot, planFile, sha, receiptFile }) {
  const actualSha = git(repoRoot, ['rev-parse', 'HEAD']).trim();
  const targetSha = sha || actualSha;
  if (!SHA.test(targetSha) || targetSha !== actualSha) {
    throw new Error(`standalone visual Gate SHA mismatch: requested ${targetSha}, checkout ${actualSha}`);
  }
  let plan;
  if (planFile) {
    plan = validateVisualPlan(JSON.parse(fs.readFileSync(planFile, 'utf8')));
    if (plan.head_sha !== targetSha) {
      throw new Error(`visual plan SHA mismatch: plan ${plan.head_sha}, target ${targetSha}`);
    }
    if (!plan.applicable || plan.selected_ids.length === 0) {
      throw new Error('standalone visual Gate requires an applicable non-empty visual plan');
    }
  } else {
    let baseSha = null;
    try {
      const parent = git(repoRoot, ['rev-parse', '--verify', `${targetSha}^1`]).trim();
      if (SHA.test(parent)) baseSha = parent;
    } catch { /* shallow/root checkout uses conservative standalone all */ }
    plan = buildPlanRecord({
      baseSha,
      headSha: targetSha,
      classification: {
        applicable: true,
        visual_family: 'all',
        areas: ['snapshot-test-infra'],
        reason: 'standalone-full-visual-family',
        changed_paths: [],
      },
      catalogIds: discoverCatalogIds(repoRoot),
    });
  }

  const registry = testCatalog.discover(path.join(repoRoot, 'e2e', 'tests'));
  const selectedEntries = testCatalog.select(registry, plan.selected_ids);
  const specFiles = selectedEntries.map((entry) => entry.file);

  const reporter = [
    path.join(repoRoot, 'trusted', 'scripts', 'issue-e2e-assertion-reporter.cjs'),
    path.join(repoRoot, 'scripts', 'issue-e2e-assertion-reporter.cjs'),
  ].find((candidate) => fs.existsSync(candidate) && !fs.lstatSync(candidate).isSymbolicLink());
  if (!reporter) {
    throw new Error('canonical Playwright assertion reporter is required for standalone visual Gate');
  }

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-visual-scoped-'));
  const reportFile = path.join(tmpDir, 'report.json');
  const assertionsFile = path.join(tmpDir, 'assertions.json');
  const provisionLog = path.join(tmpDir, 'provision.jsonl');
  try {
    const child = spawnSync(
      'pnpm',
      ['exec', 'playwright', 'test', ...specFiles, `--reporter=json,${reporter}`],
      {
        cwd: path.join(repoRoot, 'e2e'),
        stdio: 'inherit',
        env: {
          ...process.env,
          CI: 'true',
          E2E_RUNTIME_WEB_ONLY: '1',
          E2E_WORKERS: '1',
          NESSION_TARGET_SHA: targetSha,
          E2E_RUNTIME_PROVISION_LOG: provisionLog,
          PLAYWRIGHT_JSON_OUTPUT_FILE: reportFile,
          NESSION_E2E_ASSERTIONS_OUTPUT_FILE: assertionsFile,
        },
      },
    );
    if (child.error) throw child.error;
    if (child.status !== 0) {
      throw new Error(`standalone visual Playwright execution exited with status ${child.status}`);
    }
    if (!fs.existsSync(provisionLog)) {
      throw new Error('standalone visual Gate did not record runtime provision log');
    }
    const provisions = fs.readFileSync(provisionLog, 'utf8').trim().split(/\r?\n/).filter(Boolean);
    if (provisions.length !== 1 || !JSON.parse(provisions[0]).web_only) {
      throw new Error(`standalone visual Gate expected exactly 1 web-only runtime provision; observed ${provisions.length}`);
    }
    const report = JSON.parse(fs.readFileSync(reportFile, 'utf8'));
    const assertions = JSON.parse(fs.readFileSync(assertionsFile, 'utf8'));
    const execution = verifyVisualExecution({ plan, report, assertions, sha: targetSha, actualSha });
    const receipt = makeVisualScopedReceipt({
      plan,
      mode: 'standalone',
      execution,
      runId: process.env.GITHUB_RUN_ID || '1',
      runAttempt: process.env.GITHUB_RUN_ATTEMPT || '1',
    });
    writeReceipt(VISUAL_RECEIPT_PREFIX + JSON.stringify(receipt) + '\n', receiptFile);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

function selfTest() {
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
  const catalogIds = discoverCatalogIds(repoRoot);
  const discoveredVisualIds = catalogIds.filter((id) => id.startsWith('fixture-visual')).sort();
  const familyAll = resolveVisualFamilyIds('all', catalogIds);
  assert.deepEqual(familyAll, discoveredVisualIds, 'all visual family must match live catalog fixture-visual* IDs');
  assert.equal(familyAll.length, 5, 'expected 5 canonical fixture-visual specs');
  assert.ok(familyAll.length < catalogIds.length, 'visual family must remain strictly smaller than Full suite');
  assert.deepEqual(resolveVisualFamilyIds('web', catalogIds), ['fixture-visual', 'fixture-visual-web-compact']);
  assert.deepEqual(resolveVisualFamilyIds('app', catalogIds), [
    'fixture-visual-app',
    'fixture-visual-app-compact',
    'fixture-visual-app-landscape',
  ]);
  assert.deepEqual(resolveVisualFamilyIds('none', catalogIds), []);

  // Threshold & no-update-snapshots invariants.
  const helperText = fs.readFileSync(path.join(repoRoot, 'e2e/helpers/fixtureVisual.ts'), 'utf8');
  assert.match(helperText, /maxDiffPixelRatio:\s*0\.002/, 'fixture visual threshold must remain 0.002');
  const gatePath = path.join(repoRoot, 'gates/checks/e2e-visual-scoped.sh');
  if (fs.existsSync(gatePath)) {
    const gateText = fs.readFileSync(gatePath, 'utf8');
    assert.ok(!gateText.includes('--update-snapshots'), 'visual Gate must never auto-update snapshots');
  }

  // Cross-owner invariant: any visual-applicable path must stay applicable in e2e-full-applicability.mjs.
  const visualProbes = [
    'web/src/app/ShellMain.tsx',
    'web/src/app/Sidebar.tsx',
    'web/src/app/experiences/app/AppLayout.tsx',
    'web/src/app/experiences/web/WebLayout.tsx',
    'web/src/app/fixture/fixtureSessions.ts',
    'web/src/index.css',
    'design/tokens/color.json',
    'e2e/playwright.config.ts',
    'e2e/fixtures/server.js',
    'e2e/tests/browser/fixture-visual.spec.ts',
    'e2e/tests/browser/__snapshots__/fixture-visual.spec.ts/web-workspace-linux.png',
    'web/src/unknown-new-dir/widget.tsx',
    'unrecognized/top-level/file.xyz',
  ];
  for (const probe of visualProbes) {
    const visual = classifyVisualImpact([probe]);
    assert.equal(visual.applicable, true, `${probe} must be visually applicable`);
    const full = classifyChangedPaths([probe]);
    assert.equal(full.applicable, true, `${probe} must also stay applicable in e2e-full-applicability`);
  }

  // Exact affected-area routing fixtures.
  assert.deepEqual(
    classifyVisualImpact(['web/src/app/experiences/app/AppSessionsSurface.tsx']).visual_family,
    'app',
  );
  assert.deepEqual(
    classifyVisualImpact(['web/src/app/experiences/web/WebLayout.tsx']).visual_family,
    'web',
  );
  assert.equal(
    classifyVisualImpact([
      'web/src/app/experiences/app/AppLayout.tsx',
      'web/src/app/experiences/web/WebLayout.tsx',
    ]).visual_family,
    'all',
  );
  assert.equal(classifyVisualImpact(['web/src/app/Sidebar.tsx']).visual_family, 'all');
  assert.equal(classifyVisualImpact(['web/src/app/capsulePresence.ts']).visual_family, 'all');
  assert.equal(classifyVisualImpact(['web/src/app/fixture/fixtureSessions.ts']).visual_family, 'all');
  assert.equal(classifyVisualImpact(['e2e/fixtures/agent-config.e2e.toml']).visual_family, 'all');
  assert.equal(classifyVisualImpact(['e2e/tests/browser/__snapshots__/fixture-visual.spec.ts/web-workspace-linux.png']).visual_family, 'all');
  assert.equal(classifyVisualImpact(['e2e/playwright.config.ts']).visual_family, 'all');
  assert.equal(classifyVisualImpact(['web/src/index.css']).visual_family, 'all');
  assert.equal(classifyVisualImpact(['web/public/fonts/Inter.woff2']).visual_family, 'all');
  assert.equal(classifyVisualImpact(['design/tokens/base.json']).visual_family, 'all');
  assert.equal(classifyVisualImpact(['web/src/unmapped/NewView.tsx']).visual_family, 'all');
  assert.deepEqual(classifyVisualImpact(['web/src/unmapped/NewView.tsx']).areas, ['unknown-rendering']);
  assert.equal(classifyVisualImpact(['terraform/main.tf']).visual_family, 'all');
  assert.deepEqual(classifyVisualImpact(['terraform/main.tf']).areas, ['unknown']);
  assert.equal(classifyVisualImpact([]).applicable, true);
  assert.equal(classifyVisualImpact(['web/src/index.css\nnon-visual']).visual_family, 'all');

  // Non-visual exclusions.
  for (const nonVisual of [
    ['crates/nession-server/src/lib.rs', 'Cargo.lock'],
    ['docs/engineering/scoped-visual-gate-routing.md', 'README.md', 'web/AGENTS.md'],
    ['.github/workflows/ci-quality.yml', 'scripts/issue-e2e-plan.mjs'],
    ['web/src/app/__tests__/unit/capsulePresence.test.ts'],
    ['e2e/tests/browser/fixture-env.spec.ts'],
    ['pages/src/app/App.tsx'],
  ]) {
    const res = classifyVisualImpact(nonVisual);
    assert.equal(res.applicable, false, `${nonVisual.join(',')} must be non-visual`);
    assert.equal(res.visual_family, 'none');
  }

  // Exact #4809 replay (mixed shared rendering, App/Web layouts, fixture data, backend).
  const pr4809Sample = classifyVisualImpact([
    'crates/nession-agent/src/session/service.rs',
    'e2e/tests/browser/fixture-env.spec.ts',
    'web/src/app/ShellMain.tsx',
    'web/src/app/Sidebar.tsx',
    'web/src/app/capsulePresence.ts',
    'web/src/app/experiences/app/AppLayout.tsx',
    'web/src/app/experiences/app/AppSessionsSurface.tsx',
    'web/src/app/experiences/web/EnvWebLayout.tsx',
    'web/src/app/fixture/fixtureSessions.ts',
    'web/src/capabilities/env/components/EnvironmentPeek.tsx',
  ]);
  assert.equal(pr4809Sample.applicable, true);
  assert.equal(pr4809Sample.visual_family, 'all');
  assert.deepEqual(
    resolveVisualFamilyIds(pr4809Sample.visual_family, catalogIds),
    discoveredVisualIds,
  );

  // Real Git repo exact-head diff fixture (including rename web CSS -> docs).
  const tmpRepo = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-visual-plan-git-'));
  try {
    const localGit = (...args) => git(tmpRepo, args).trim();
    localGit('init', '-q');
    localGit('config', 'user.name', 'CI Fixture');
    localGit('config', 'user.email', 'ci@example.invalid');
    fs.mkdirSync(path.join(tmpRepo, 'web', 'src'), { recursive: true });
    fs.mkdirSync(path.join(tmpRepo, 'crates', 'a'), { recursive: true });
    fs.mkdirSync(path.join(tmpRepo, 'docs'), { recursive: true });
    fs.writeFileSync(path.join(tmpRepo, 'web', 'src', 'index.css'), ':root {}\n');
    fs.writeFileSync(path.join(tmpRepo, 'crates', 'a', 'lib.rs'), 'pub fn a() {}\n');
    localGit('add', '.');
    localGit('commit', '-qm', 'base');
    const base = localGit('rev-parse', 'HEAD');

    // Rename web/src/index.css -> docs/old.md must stay applicable.
    localGit('mv', 'web/src/index.css', 'docs/old.md');
    localGit('commit', '-qm', 'rename css to docs');
    const renameHead = localGit('rev-parse', 'HEAD');
    const renamePlan = planFromGit({ repoRoot: tmpRepo, baseSha: base, headSha: renameHead, catalogIds });
    assert.equal(renamePlan.applicable, true, 'rename out of web/ must remain visually applicable');
    assert.equal(renamePlan.visual_family, 'all');
    assert.equal(renamePlan.selected_count, 5);

    // Backend-only commit returns non-applicable.
    fs.writeFileSync(path.join(tmpRepo, 'crates', 'a', 'lib.rs'), 'pub fn a() { 1; }\n');
    localGit('add', '.');
    localGit('commit', '-qm', 'backend only');
    const backendHead = localGit('rev-parse', 'HEAD');
    const backendPlan = planFromGit({ repoRoot: tmpRepo, baseSha: renameHead, headSha: backendHead, catalogIds });
    assert.equal(backendPlan.applicable, false);
    assert.equal(backendPlan.visual_family, 'none');
    assert.equal(backendPlan.selected_count, 0);

    // Missing/unverifiable base fails closed to all visual specs.
    const unknownBasePlan = planFromGit({ repoRoot: tmpRepo, baseSha: '0'.repeat(40), headSha: backendHead, catalogIds });
    assert.equal(unknownBasePlan.applicable, true);
    assert.equal(unknownBasePlan.visual_family, 'all');
    assert.equal(unknownBasePlan.reason, 'unverifiable-change-scope');
  } finally {
    fs.rmSync(tmpRepo, { recursive: true, force: true });
  }

  // Fail-closed execution verification & receipt tests.
  const baseSha = 'a'.repeat(40);
  const headSha = 'b'.repeat(40);
  const appPlan = buildPlanRecord({
    baseSha,
    headSha,
    classification: classifyVisualImpact(['web/src/app/experiences/app/AppLayout.tsx']),
    catalogIds,
  });
  const makeEntry = (id, status = 'passed', assertionsCount = 2) => ({
    spec: {
      title: id,
      file: `e2e/tests/browser/${id}.spec.ts`,
      line: 10,
      tests: [{
        status: status === 'passed' ? 'expected' : status === 'skipped' ? 'skipped' : status === 'flaky' ? 'flaky' : 'unexpected',
        results: [{ retry: 0, status: status === 'passed' ? 'passed' : status === 'skipped' ? 'skipped' : 'failed' }],
      }],
    },
    proof: {
      id,
      title: id,
      line: 10,
      retry: 0,
      status: status === 'passed' ? 'passed' : status === 'skipped' ? 'skipped' : 'failed',
      assertions: assertionsCount,
    },
  });
  const buildReport = (entries, extraProofs = []) => ({
    report: { stats: {}, suites: entries.map((e) => ({ file: e.spec.file, specs: [e.spec] })) },
    assertions: {
      schema_version: 1,
      kind: 'playwright_assertion_steps',
      tests: [...entries.map((e) => e.proof), ...extraProofs],
    },
  });

  const okEntries = appPlan.selected_ids.map((id) => makeEntry(id, 'passed', 3));
  // Unrelated assertion row outside visual selection (e.g. coalesced design/Issue ID) must be filtered cleanly.
  const okRun = buildReport(okEntries, [makeEntry('login', 'passed', 1).proof]);
  const verified = verifyVisualExecution({
    plan: appPlan,
    report: okRun.report,
    assertions: okRun.assertions,
    sha: headSha,
    actualSha: headSha,
  });
  assert.equal(verified.executed_count, 3);
  assert.equal(verified.tests_passed, 3);
  assert.equal(verified.assertions, 9);

  // Negative execution fixtures.
  assert.throws(() => verifyVisualExecution({ plan: appPlan, ...buildReport(okEntries.slice(1)), sha: headSha, actualSha: headSha }));
  assert.throws(() => verifyVisualExecution({ plan: appPlan, ...buildReport([makeEntry('fixture-visual-app', 'skipped'), ...okEntries.slice(1)]), sha: headSha, actualSha: headSha }));
  assert.throws(() => verifyVisualExecution({ plan: appPlan, ...buildReport([makeEntry('fixture-visual-app', 'flaky'), ...okEntries.slice(1)]), sha: headSha, actualSha: headSha }));
  assert.throws(() => verifyVisualExecution({ plan: appPlan, ...buildReport([makeEntry('fixture-visual-app', 'failed'), ...okEntries.slice(1)]), sha: headSha, actualSha: headSha }));
  assert.throws(() => verifyVisualExecution({ plan: appPlan, ...buildReport([makeEntry('fixture-visual-app', 'passed', 0), ...okEntries.slice(1)]), sha: headSha, actualSha: headSha }));
  assert.throws(() => verifyVisualExecution({ plan: appPlan, ...okRun, sha: baseSha, actualSha: headSha }), /SHA mismatch/);

  // Receipt creation, parsing, and attestation.
  const env = { GITHUB_REPOSITORY: REPO, GITHUB_RUN_ID: '101', GITHUB_RUN_ATTEMPT: '1' };
  const receipt = makeVisualScopedReceipt({ env, plan: appPlan, mode: 'coalesced', execution: verified });
  const line = VISUAL_RECEIPT_PREFIX + JSON.stringify(receipt) + '\n';
  assert.deepEqual(parseVisualScopedReceiptLog(line), receipt);
  assert.throws(() => parseVisualScopedReceiptLog(line + line), /duplicate/);
  assert.throws(() => parseVisualScopedReceiptLog(VISUAL_RECEIPT_PREFIX + '{"bad":'), /framing/);

  const ghRun = {
    id: 101,
    run_attempt: 1,
    head_sha: headSha,
    event: 'pull_request',
    name: VISUAL_WORKFLOW_NAME,
    path: VISUAL_WORKFLOW,
    repository: { full_name: REPO },
    head_repository: { full_name: REPO },
    status: 'completed',
    conclusion: 'success',
  };
  const ghJob = {
    name: VISUAL_JOB_NAME,
    run_id: 101,
    run_attempt: 1,
    head_sha: headSha,
    status: 'completed',
    conclusion: 'success',
    steps: [{ name: VISUAL_COALESCED_STEP, conclusion: 'success' }],
  };
  assert.equal(attestVisualScopedReceipt(receipt, ghRun, ghJob).status, 'pass');
  assert.throws(() => attestVisualScopedReceipt(receipt, { ...ghRun, head_sha: baseSha }, ghJob), /mismatch/);
  assert.throws(() => attestVisualScopedReceipt(receipt, ghRun, { ...ghJob, steps: [{ name: VISUAL_COALESCED_STEP, conclusion: 'skipped' }] }), /step mismatch/);

  // Non-applicable receipt must never claim Pass.
  const nonAppPlan = buildPlanRecord({
    baseSha,
    headSha,
    classification: classifyVisualImpact(['crates/nession-server/src/lib.rs']),
    catalogIds,
  });
  const nonAppReceipt = makeVisualScopedReceipt({ env, plan: nonAppPlan, mode: 'not-applicable' });
  assert.equal(nonAppReceipt.status, 'not-applicable');
  assert.equal(nonAppReceipt.executed_count, 0);
  assert.throws(() => validateVisualScopedReceipt({ ...nonAppReceipt, status: 'pass' }), /must not claim Pass/);
  assert.throws(() => validateVisualScopedReceipt({ ...nonAppReceipt, tests_passed: 1 }), /must not claim Pass/);
  assert.equal(attestVisualScopedReceipt(nonAppReceipt, ghRun, {
    ...ghJob,
    steps: [
      { name: VISUAL_NON_APPLICABLE_STEP, conclusion: 'success' },
      { name: VISUAL_COALESCED_STEP, conclusion: 'skipped' },
      { name: VISUAL_STANDALONE_STEP, conclusion: 'skipped' },
    ],
  }).status, 'not-applicable');
  assert.throws(() => attestVisualScopedReceipt(nonAppReceipt, ghRun, {
    ...ghJob,
    steps: [
      { name: VISUAL_NON_APPLICABLE_STEP, conclusion: 'success' },
      { name: VISUAL_COALESCED_STEP, conclusion: 'success' },
    ],
  }), /conflicts with executed step/);

  console.log('e2e-visual-selection: taxonomy, #4809 replay, git rename, fail-closed verify and receipt fixtures passed');
}

function main() {
  const [command, ...rest] = process.argv.slice(2);
  if (command === 'self-test') return selfTest();

  if (command === 'plan') {
    const flags = parseFlagArgs(rest);
    const repoRoot = path.resolve(flags['repo-root'] || process.cwd());
    const plan = planFromGit({ repoRoot, baseSha: flags.base || '', headSha: flags.head || '' });
    if (flags.out) {
      if (!path.isAbsolute(flags.out)) throw new Error('--out must be an absolute path');
      fs.mkdirSync(path.dirname(flags.out), { recursive: true });
      fs.writeFileSync(flags.out, JSON.stringify(plan, null, 2) + '\n');
    } else {
      process.stdout.write(JSON.stringify(plan, null, 2) + '\n');
    }
    return;
  }

  if (command === 'verify') {
    const flags = parseFlagArgs(rest);
    const repoRoot = path.resolve(flags['repo-root'] || process.cwd());
    if (!flags.plan || !flags.report || !flags.assertions || !flags.sha) {
      throw new Error('usage: verify --plan FILE --report FILE --assertions FILE --sha SHA [--receipt FILE]');
    }
    const plan = validateVisualPlan(JSON.parse(fs.readFileSync(flags.plan, 'utf8')));
    const report = JSON.parse(fs.readFileSync(flags.report, 'utf8'));
    const assertions = JSON.parse(fs.readFileSync(flags.assertions, 'utf8'));
    const actualSha = git(repoRoot, ['rev-parse', 'HEAD']).trim();
    const execution = verifyVisualExecution({ plan, report, assertions, sha: flags.sha, actualSha });
    const receipt = makeVisualScopedReceipt({
      plan,
      mode: 'coalesced',
      execution,
      runId: process.env.GITHUB_RUN_ID || '1',
      runAttempt: process.env.GITHUB_RUN_ATTEMPT || '1',
    });
    writeReceipt(VISUAL_RECEIPT_PREFIX + JSON.stringify(receipt) + '\n', flags.receipt);
    return;
  }

  if (command === 'run') {
    const flags = parseFlagArgs(rest);
    const repoRoot = path.resolve(flags['repo-root'] || process.cwd());
    runStandaloneVisualGate({
      repoRoot,
      planFile: flags.plan || '',
      sha: flags.sha || '',
      receiptFile: flags.receipt || '',
    });
    return;
  }

  if (command === 'emit-non-applicable') {
    const flags = parseFlagArgs(rest);
    if (!flags.plan || !flags.sha) {
      throw new Error('usage: emit-non-applicable --plan FILE --sha SHA [--receipt FILE]');
    }
    const plan = validateVisualPlan(JSON.parse(fs.readFileSync(flags.plan, 'utf8')));
    if (plan.applicable) {
      throw new Error('cannot emit non-applicable receipt for an applicable visual plan');
    }
    if (plan.head_sha !== flags.sha) {
      throw new Error(`visual plan SHA mismatch: plan ${plan.head_sha}, target ${flags.sha}`);
    }
    const receipt = makeVisualScopedReceipt({
      plan,
      mode: 'not-applicable',
      runId: process.env.GITHUB_RUN_ID || '1',
      runAttempt: process.env.GITHUB_RUN_ATTEMPT || '1',
    });
    writeReceipt(VISUAL_RECEIPT_PREFIX + JSON.stringify(receipt) + '\n', flags.receipt);
    return;
  }

  throw new Error('usage: e2e-visual-selection.mjs self-test | plan | verify | run | emit-non-applicable');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    main();
  } catch (error) {
    console.error('e2e-visual-selection: ' + (error instanceof Error ? error.message : String(error)));
    process.exitCode = 1;
  }
}
