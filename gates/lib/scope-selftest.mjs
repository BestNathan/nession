// Deterministic contract tests for unified Level-2 execution scoping (#5777).
// Covers:
// - M1: scope.mjs digest sealing, HEAD binding, CI envelope verification,
//       env override, missing/corrupt/tampered fail-closed fallbacks, empty-net
//       two-parent merge fallback, global planner fallback.
// - M2/M4: scope-web.mjs static reverse-import graph, alias/barrel/CSS/vi.mock,
//          comment stripping preserving strings, dynamic import fail-closed,
//          cross-language protocol contracts -> web/src/generated/**,
//          W-A coverageInclude + exclude filtering, test-only import seeding,
//          live web/src sanity.
// - M3: scope-rust.mjs transitive norm/build + 1-hop dev closure vs symmetric
//       cycle blowup, Cargo.toml base+head union, integration target-only
//       precision with scoped_empty unit route, explicit embedded asset mapping,
//       unmapped asset fail-closed, global fallbacks, acyclicity checker.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { digest, repositoryGit } from './impact.mjs';
import {
  formatScopeTsv,
  planExecutionScopes,
  resolveGateScope,
  verifyExecutionScopes,
} from './scope.mjs';
import {
  buildWebImportGraph,
  extractWebSpecifiers,
  planWebScope,
  stripComments,
} from './scope-web.mjs';
import {
  CORE_SMOKE_SPECS,
  E2E_DOMAIN_RULES,
  planE2eScope,
  validateE2eDomainCatalog,
} from './scope-e2e.mjs';
import {
  computeRustClosure,
  parseCargoTomlDeps,
  planRustScope,
  verifyWorkspaceGraphAcyclic,
} from './scope-rust.mjs';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const SHA_A = 'a'.repeat(40);
const SHA_B = 'b'.repeat(40);

function writeFiles(root, files) {
  for (const [rel, content] of Object.entries(files)) {
    const full = path.join(root, rel);
    fs.mkdirSync(path.dirname(full), { recursive: true });
    fs.writeFileSync(full, content);
  }
}

function makeTempDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

// ── M1: scope.mjs unified planner & verifier ──────────────────────────────────

test('scope: direct invocation without scope file fails closed to full', () => {
  const verified = verifyExecutionScopes(null, { expectedHead: SHA_B });
  assert.equal(verified.valid, false);
  assert.equal(verified.mode, 'full');
  assert.equal(verified.reason, 'no-scope-file');
  const resolved = resolveGateScope('rust-test-unit', verified);
  assert.equal(resolved.mode, 'full');
  assert.equal(resolved.empty, false);
});

test('scope: NESSION_GATE_SCOPE_MODE=full forces full even with valid scoped file', () => {
  const tmp = makeTempDir('nession-scope-m1-');
  try {
    const scope = planExecutionScopes({
      sourceRoot: tmp,
      base: SHA_A,
      head: SHA_B,
      paths: ['docs/readme.md'],
    });
    assert.equal(scope.mode, 'scoped');
    const verified = verifyExecutionScopes(JSON.stringify(scope), {
      expectedHead: SHA_B,
      forceFullEnv: 'full',
    });
    assert.equal(verified.valid, true);
    assert.equal(verified.mode, 'full');
    assert.equal(verified.reason, 'env-override-full');
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('scope: rejects corrupt JSON, tampered digest, and HEAD mismatch', () => {
  const tmp = makeTempDir('nession-scope-tamper-');
  try {
    const scope = planExecutionScopes({
      sourceRoot: tmp,
      base: SHA_A,
      head: SHA_B,
      paths: ['docs/a.md'],
    });
    // Corrupt JSON
    const corrupt = verifyExecutionScopes('{not-json', { expectedHead: SHA_B });
    assert.equal(corrupt.mode, 'full');
    assert.equal(corrupt.reason, 'corrupt-scope-file');

    // Tampered payload
    const tampered = { ...scope, reason: 'forged' };
    const badDigest = verifyExecutionScopes(JSON.stringify(tampered), { expectedHead: SHA_B });
    assert.equal(badDigest.mode, 'full');
    assert.equal(badDigest.reason, 'scope-digest-mismatch');

    // HEAD mismatch
    const wrongHead = verifyExecutionScopes(JSON.stringify(scope), { expectedHead: SHA_A });
    assert.equal(wrongHead.mode, 'full');
    assert.equal(wrongHead.reason, 'head-mismatch');

    // Valid CI envelope check
    const envelopePayload = {
      schemaVersion: 1,
      head: SHA_B,
      executionScopes: scope,
      scopeDigest: scope.scopeDigest,
    };
    const envelope = { ...envelopePayload, reportDigest: digest(envelopePayload) };
    const okEnv = verifyExecutionScopes(JSON.stringify(envelope), { expectedHead: SHA_B });
    assert.equal(okEnv.valid, true);
    assert.equal(okEnv.mode, 'scoped');

    // Tampered CI envelope
    const badEnv = { ...envelope, head: SHA_A };
    assert.equal(verifyExecutionScopes(JSON.stringify(badEnv), { expectedHead: SHA_A }).mode, 'full');
    assert.equal(verifyExecutionScopes(JSON.stringify(badEnv), { expectedHead: SHA_A }).reason, 'report-digest-mismatch');
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('scope: unverified diff, empty-integration merge, and planner change force full', () => {
  const tmp = makeTempDir('nession-scope-fallback-');
  try {
    const unverified = planExecutionScopes({
      sourceRoot: tmp,
      base: SHA_A,
      head: SHA_B,
      paths: null,
      diffStatus: 'unverified',
    });
    assert.equal(unverified.mode, 'full');
    assert.equal(unverified.reason, 'unverified-diff');

    const emptyInt = planExecutionScopes({
      sourceRoot: tmp,
      base: SHA_A,
      head: SHA_B,
      paths: [],
      emptyIntegration: true,
    });
    assert.equal(emptyInt.mode, 'full');
    assert.equal(emptyInt.reason, 'empty-integration-policy');

    const plannerMod = planExecutionScopes({
      sourceRoot: tmp,
      base: SHA_A,
      head: SHA_B,
      paths: ['gates/lib/scope.mjs'],
    });
    assert.equal(plannerMod.mode, 'full');
    assert.match(plannerMod.reason, /^global-scope-planner-change:/);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

// ── M2/M4: scope-web.mjs static graph & W-A coverage ──────────────────────────

test('scope-web: strips comments while preserving string literals', () => {
  const src = `
    /* import(module singleton in index.ts) */
    // import(anotherDynamicExpr)
    export const label = "http://example.com /* not a comment */";
    import { foo } from '@/shared/foo';
  `;
  const cleaned = stripComments(src);
  assert.ok(!cleaned.includes('singleton'));
  assert.ok(!cleaned.includes('anotherDynamicExpr'));
  assert.ok(cleaned.includes('http://example.com /* not a comment */'));
  const parsed = extractWebSpecifiers(src, 'web/src/a.ts');
  assert.equal(parsed.hasDynamicImport, false);
  assert.deepEqual(parsed.specifiers, ['@/shared/foo']);
});

test('scope-web: resolves aliases, barrels, vi.mock, protocol trigger, and W-A excludes', () => {
  const tmp = makeTempDir('nession-scope-web-');
  try {
    writeFiles(tmp, {
      'web/tsconfig.json': JSON.stringify({
        compilerOptions: { paths: { '@/*': ['src/*'] } },
      }),
      'web/vite.config.ts': `
        export default {
          test: {
            coverage: {
              include: ['src/**/*.{ts,tsx}'],
              exclude: ['src/App.tsx', 'src/test/**'],
            },
          },
        };
      `,
      'web/src/shared/leaf.ts': 'export const leaf = 1;\n',
      'web/src/shared/index.ts': "export { leaf } from './leaf';\n",
      'web/src/shared/consumer.ts': "import { leaf } from '@/shared';\nexport const val = leaf + 1;\n",
      'web/src/shared/unrelated.ts': 'export const unrelated = 99;\n',
      'web/src/shared/__tests__/unit/consumer.test.ts':
        "import { val } from '@/shared/consumer';\nexport const t = val;\n",
      'web/src/shared/__tests__/integration/consumer.test.tsx':
        "vi.mock('@/shared/leaf', () => ({ leaf: 2 }));\n",
      'web/src/shared/__tests__/unit/unrelated.test.ts':
        "import { unrelated } from '@/shared/unrelated';\nexport const u = unrelated;\n",
      'web/src/generated/protocol/ping/v1.ts': 'export type Ping = { ok: boolean };\n',
      'web/src/App.tsx': "import { val } from '@/shared/consumer';\nexport const App = () => val;\n",
      'web/src/features/dyn.ts': "export const load = (p: string) => import(p);\n",
      'web/src/features/broken.ts': "import './does-not-exist';\n",
      'web/src/features/untested.ts': 'export const untested = () => 42;\n',
    });

    // Editing leaf.ts reaches index.ts, consumer.ts, unit + integration tests, and App.tsx
    // (App.tsx is excluded from coverageInclude via vite.config.ts!)
    const scoped = planWebScope({ sourceRoot: tmp, paths: ['web/src/shared/leaf.ts'] });
    assert.equal(scoped.mode, 'scoped');
    assert.deepEqual(scoped.unitTestFiles, ['src/shared/__tests__/unit/consumer.test.ts']);
    assert.deepEqual(scoped.integrationTestFiles, ['src/shared/__tests__/integration/consumer.test.tsx']);
    assert.deepEqual(scoped.coverageInclude, [
      'src/shared/consumer.ts',
      'src/shared/index.ts',
      'src/shared/leaf.ts',
    ]);
    assert.ok(!scoped.coverageInclude.includes('src/App.tsx'));
    assert.ok(!scoped.coverageInclude.includes('src/shared/unrelated.ts'));

    // Untested production file: unit/int tests empty, but web-coverage MUST NOT be empty!
    const untested = planWebScope({ sourceRoot: tmp, paths: ['web/src/features/untested.ts'] });
    assert.equal(untested.mode, 'scoped');
    assert.deepEqual(untested.unitTestFiles, []);
    assert.deepEqual(untested.integrationTestFiles, []);
    assert.deepEqual(untested.coverageInclude, ['src/features/untested.ts']);
    const scopeObj = planExecutionScopes({
      sourceRoot: tmp, base: SHA_A, head: SHA_B, paths: ['web/src/features/untested.ts'],
    });
    const covResolved = resolveGateScope('web-coverage', verifyExecutionScopes(scopeObj, { expectedHead: SHA_B }));
    assert.equal(covResolved.mode, 'scoped');
    assert.equal(covResolved.empty, false);
    assert.deepEqual(covResolved.coverageInclude, ['src/features/untested.ts']);

    // Protocol contract edit seeds web/src/generated/**
    const proto = planWebScope({ sourceRoot: tmp, paths: ['crates/nession-protocol/src/contracts/ping.rs'] });
    assert.equal(proto.mode, 'scoped');
    assert.equal(proto.reason, 'protocol-contracts-reverse-closure');
    assert.deepEqual(proto.coverageInclude, ['src/generated/protocol/ping/v1.ts']);

    // Dynamic import in affected graph fails closed to full
    const dyn = planWebScope({ sourceRoot: tmp, paths: ['web/src/features/dyn.ts'] });
    assert.equal(dyn.mode, 'full');
    assert.match(dyn.reason, /dynamic-import-in-affected-graph/);

    // Unresolved local import fails closed to full
    const broken = planWebScope({ sourceRoot: tmp, paths: ['web/src/features/broken.ts'] });
    assert.equal(broken.mode, 'full');
    assert.match(broken.reason, /unresolved-local-import/);

    // Global config change fails closed to full
    const globalCfg = planWebScope({ sourceRoot: tmp, paths: ['web/vite.config.ts'] });
    assert.equal(globalCfg.mode, 'full');
    assert.match(globalCfg.reason, /global-web-input/);

    // ESLint config change only forces eslintMode=full without forcing Vitest full
    const eslintCfg = planWebScope({ sourceRoot: tmp, paths: ['web/eslint.config.js'] });
    assert.equal(eslintCfg.eslintMode, 'full');
    assert.match(eslintCfg.eslintReason, /global-eslint-input/);

    // Deleted non-test source fails closed to full
    const deleted = planWebScope({ sourceRoot: tmp, paths: ['web/src/shared/deleted.ts'] });
    assert.equal(deleted.mode, 'full');
    assert.match(deleted.reason, /deleted-web-source/);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('scope-web: live web/src graph strips JSDoc import(...) comments cleanly', () => {
  const graph = buildWebImportGraph(REPO_ROOT);
  assert.ok(graph.files.length > 500);
  // None of the 4 plugin files whose JSDoc comments contain `import(...)` should be flagged dynamic.
  for (const file of [
    'web/src/capabilities/env/EnvPlugin.ts',
    'web/src/platform/server/ServerPlugin.ts',
    'web/src/product/agent/AgentsPlugin.ts',
    'web/src/product/session/SessionsPlugin.ts',
  ]) {
    if (graph.fileSet.has(file)) {
      assert.equal(graph.dynamicImports.has(file), false, `${file} comment triggered false dynamic import`);
    }
  }
});

// ── M3: scope-rust.mjs closure, target precision, asset map, acyclicity ───────

function fixtureWorkspace() {
  const packages = [
    {
      name: 'core', relDir: 'crates/core', normDeps: [], devDeps: [],
      targets: [{ name: 'core', kind: ['lib'], test: true, relSrcPath: 'src/lib.rs' }],
    },
    {
      name: 'agent', relDir: 'crates/agent', normDeps: ['core'], devDeps: ['server'],
      targets: [
        { name: 'agent', kind: ['lib'], test: true, relSrcPath: 'src/lib.rs' },
        { name: 'custom_it', kind: ['test'], test: true, relSrcPath: 'tests/custom_it.rs' },
      ],
    },
    {
      name: 'server', relDir: 'crates/server', normDeps: ['core'], devDeps: ['agent'],
      targets: [{ name: 'server', kind: ['lib'], test: true, relSrcPath: 'src/lib.rs' }],
    },
    {
      name: 'client', relDir: 'crates/client', normDeps: ['core'], devDeps: ['agent', 'server'],
      targets: [{ name: 'client', kind: ['lib'], test: true, relSrcPath: 'src/lib.rs' }],
    },
    {
      name: 'mcp', relDir: 'crates/mcp', normDeps: ['client'], devDeps: ['agent', 'server'],
      targets: [{ name: 'mcp', kind: ['lib'], test: true, relSrcPath: 'src/lib.rs' }],
    },
    {
      name: 'leaf-cli', relDir: 'crates/leaf-cli', normDeps: ['agent', 'server'], devDeps: [],
      targets: [{ name: 'leaf-cli', kind: ['bin'], test: true, relSrcPath: 'src/main.rs' }],
    },
  ];
  return {
    packages,
    byDir: new Map(packages.map(p => [p.relDir, p])),
    byName: new Map(packages.map(p => [p.name, p])),
  };
}

test('scope-rust: transitive norm/build + strictly 1-hop dev closure avoids cycle blowup', () => {
  const ws = fixtureWorkspace();
  // Editing `server`: norm rev = {server, leaf-cli}; 1-hop dev rev of {server, leaf-cli} = {agent, client, mcp}.
  const res = computeRustClosure(ws.packages, ['server']);
  assert.deepEqual(res.normClosure, ['leaf-cli', 'server']);
  assert.deepEqual(res.packages, ['agent', 'client', 'leaf-cli', 'mcp', 'server']);

  // Editing `leaf-cli`: no reverse deps at all -> blast radius 1!
  const leaf = computeRustClosure(ws.packages, ['leaf-cli']);
  assert.deepEqual(leaf.packages, ['leaf-cli']);
});

test('scope-rust: integration target-only edit routes unit to scoped_empty and exact --test target', () => {
  const ws = fixtureWorkspace();
  const plan = planRustScope({
    sourceRoot: REPO_ROOT,
    paths: ['crates/agent/tests/custom_it.rs'],
    workspaceGraph: ws,
    thresholdCrates: ['agent', 'server'],
  });
  assert.equal(plan.mode, 'scoped');
  assert.equal(plan.reason, 'integration-target-only');
  assert.equal(plan.targetOnly, true);
  assert.equal(plan.unitEmpty, true);
  assert.deepEqual(plan.clippyPackages, ['agent']);
  assert.deepEqual(plan.unitPackages, []);
  assert.equal(plan.integrationMode, 'targets');
  assert.deepEqual(plan.integrationTargets, [{ package: 'agent', target: 'custom_it' }]);
  assert.deepEqual(plan.coverageCrates, ['agent']);
});

test('scope-rust: parses Cargo.toml deps, maps embedded assets, fails closed on globals', () => {
  const parsed = parseCargoTomlDeps(`
    [dependencies]
    nession-protocol = { path = "../nession-protocol" }
    my-alias = { package = "nession-common", path = "../nession-common" }
    [dev-dependencies]
    nession-server = { path = "../nession-server" }
  `, new Set(['nession-protocol', 'nession-common', 'nession-server']));
  assert.deepEqual(parsed.normDeps, ['nession-common', 'nession-protocol']);
  assert.deepEqual(parsed.devDeps, ['nession-server']);

  const ws = {
    packages: [
      {
        name: 'nession-mcp', relDir: 'crates/nession-mcp', normDeps: [], devDeps: [],
        targets: [{ name: 'nession-mcp', kind: ['lib'], test: true, relSrcPath: 'src/lib.rs' }],
      },
    ],
    byDir: new Map([['crates/nession-mcp', {
      name: 'nession-mcp', relDir: 'crates/nession-mcp', normDeps: [], devDeps: [],
      targets: [{ name: 'nession-mcp', kind: ['lib'], test: true, relSrcPath: 'src/lib.rs' }],
    }]]),
    byName: new Map(),
  };
  const asset = planRustScope({
    sourceRoot: REPO_ROOT,
    paths: ['skills/nession/SKILL.md'],
    workspaceGraph: ws,
    thresholdCrates: [],
  });
  assert.equal(asset.mode, 'scoped');
  assert.deepEqual(asset.changedCrates, ['nession-mcp']);
  assert.deepEqual(asset.coverageCrates, []);

  // Global Cargo.lock forces full
  const lock = planRustScope({
    sourceRoot: REPO_ROOT,
    paths: ['Cargo.lock'],
    workspaceGraph: ws,
    thresholdCrates: [],
  });
  assert.equal(lock.mode, 'full');
  assert.match(lock.reason, /global-rust-input:Cargo\.lock/);
});

test('scope-rust: verifyWorkspaceGraphAcyclic detects dev cycles and accepts DAG', () => {
  const cyclic = verifyWorkspaceGraphAcyclic(fixtureWorkspace().packages);
  assert.equal(cyclic.acyclic, false);
  assert.ok(cyclic.cycles.length > 0);

  const dag = verifyWorkspaceGraphAcyclic([
    { name: 'core', normDeps: [], devDeps: [] },
    { name: 'agent', normDeps: ['core'], devDeps: [] },
    { name: 'server', normDeps: ['core'], devDeps: [] },
    { name: 'workspace-tests', normDeps: [], devDeps: ['agent', 'server'] },
  ]);
  assert.equal(dag.acyclic, true);
  assert.deepEqual(dag.cycles, []);
});

// ── M5c (SC-06): scope-e2e.mjs declarative domain mapping & fail-closed ──────

test('scope-e2e: live catalog validates every core smoke and domain spec ID', () => {
  const catalogIds = validateE2eDomainCatalog(REPO_ROOT);
  for (const id of CORE_SMOKE_SPECS) {
    assert.ok(catalogIds.has(id), `missing core smoke spec ${id}`);
  }
  for (const rule of E2E_DOMAIN_RULES) {
    for (const id of rule.specs) {
      assert.ok(catalogIds.has(id), `missing domain spec ${rule.domain}:${id}`);
    }
  }
  assert.throws(
    () => validateE2eDomainCatalog(REPO_ROOT, {
      rules: [{ domain: 'broken', prefixes: ['web/src/capabilities/timers/'], specs: ['nonexistent-spec-id'] }],
      coreSmokeSpecs: CORE_SMOKE_SPECS,
    }),
    /invalid-catalog-spec:broken:nonexistent-spec-id/,
  );
});

test('scope-e2e: routes single-domain, multi-domain, direct spec, and tooling-only edits', () => {
  const timers = planE2eScope({
    sourceRoot: REPO_ROOT,
    paths: ['web/src/capabilities/timers/TimerCard.tsx'],
  });
  assert.equal(timers.mode, 'scoped');
  assert.equal(timers.reason, 'e2e-domain-scoped');
  assert.deepEqual(timers.matchedDomains, ['timers']);
  assert.deepEqual(timers.specs, ['login', 'session-lifecycle', 'timer-workspace']);

  const multi = planE2eScope({
    sourceRoot: REPO_ROOT,
    paths: [
      'docs/notes.md',
      'web/src/capabilities/timers/TimerCard.tsx',
      'web/src/capabilities/chrome/ChromePanel.tsx',
    ],
  });
  assert.equal(multi.mode, 'scoped');
  assert.deepEqual(multi.matchedDomains, ['chrome', 'timers']);
  assert.deepEqual(multi.specs, ['chrome-workspace', 'login', 'session-lifecycle', 'timer-workspace']);

  const direct = planE2eScope({
    sourceRoot: REPO_ROOT,
    paths: ['e2e/tests/browser/chrome-workspace.spec.ts'],
  });
  assert.equal(direct.mode, 'scoped');
  assert.deepEqual(direct.specs, ['chrome-workspace', 'login', 'session-lifecycle']);

  const toolingOnly = planE2eScope({
    sourceRoot: REPO_ROOT,
    paths: ['docs/README.md'],
  });
  assert.equal(toolingOnly.mode, 'scoped');
  assert.equal(toolingOnly.reason, 'tooling-only-not-applicable');
  assert.deepEqual(toolingOnly.specs, []);

  // Works even in a minimal fixture repo without e2e/tests/browser/ on disk.
  const tmp = makeTempDir('nession-scope-e2e-min-');
  try {
    const minimalTooling = planE2eScope({ sourceRoot: tmp, paths: ['docs/a.md'] });
    assert.equal(minimalTooling.mode, 'scoped');
    assert.deepEqual(minimalTooling.specs, []);
    assert.equal(minimalTooling.reason, 'tooling-only-not-applicable');
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('scope-e2e: fails closed to full on shared shell, protocol, backend, runner, and unknown paths', () => {
  const fullTriggers = [
    'web/src/App.tsx',
    'web/src/platform/socket/client.ts',
    'web/src/components/ui/button.tsx',
    'crates/nession-server/src/lib.rs',
    'e2e/runner/test-catalog.cjs',
    'e2e/helpers/wait.ts',
    'e2e/fixtures/server.js',
    'unknown/path/file.txt',
  ];
  for (const file of fullTriggers) {
    const plan = planE2eScope({ sourceRoot: REPO_ROOT, paths: [file] });
    assert.equal(plan.mode, 'full', `${file} must fail closed to full`);
    assert.equal(plan.specs, null, `${file} must not return a partial spec list`);
  }

  // Empty paths fail closed.
  assert.equal(planE2eScope({ sourceRoot: REPO_ROOT, paths: [] }).mode, 'full');

  // NESSION_GATE_SCOPE_MODE=full overrides scoped E2E back to full.
  const scope = planExecutionScopes({
    sourceRoot: REPO_ROOT,
    base: SHA_A,
    head: SHA_B,
    paths: ['web/src/capabilities/timers/TimerCard.tsx'],
  });
  assert.equal(scope.domains.e2e.mode, 'scoped');
  const resolvedScoped = resolveGateScope('e2e-playwright', verifyExecutionScopes(JSON.stringify(scope), { expectedHead: SHA_B }));
  assert.equal(resolvedScoped.mode, 'scoped');
  assert.deepEqual(resolvedScoped.specs, ['login', 'session-lifecycle', 'timer-workspace']);
  const resolvedFull = resolveGateScope('e2e-playwright', verifyExecutionScopes(JSON.stringify(scope), { expectedHead: SHA_B, forceFullEnv: 'full' }));
  assert.equal(resolvedFull.mode, 'full');
});

test('scope-e2e: resolves relative sourceRoot from a sibling trusted/ directory identically to absolute sourceRoot', () => {
  const tmp = fs.realpathSync(makeTempDir('nession-scope-e2e-rel-'));
  const trustedDir = path.join(tmp, 'trusted');
  const sourceLink = path.join(tmp, 'source');
  fs.mkdirSync(trustedDir, { recursive: true });
  fs.symlinkSync(REPO_ROOT, sourceLink, 'dir');

  try {
    const scopeE2eUrl = pathToFileURL(path.join(REPO_ROOT, 'gates/lib/scope-e2e.mjs')).href;
    const scopeUrl = pathToFileURL(path.join(REPO_ROOT, 'gates/lib/scope.mjs')).href;
    const realRelRoot = path.relative(trustedDir, REPO_ROOT);
    const script = `
      import { loadE2eCatalogIds, validateE2eDomainCatalog, planE2eScope } from ${JSON.stringify(scopeE2eUrl)};
      import { planExecutionScopes } from ${JSON.stringify(scopeUrl)};
      const absRoot = ${JSON.stringify(REPO_ROOT)};
      const relRoot = '../source';
      const realRelRoot = ${JSON.stringify(realRelRoot)};
      const cases = [
        ['crates/nession-agent/src/runtime.rs'],
        ['web/src/capabilities/timers/TimerCard.tsx'],
      ];
      const relCatalog = [...loadE2eCatalogIds(relRoot)].sort();
      const absCatalog = [...loadE2eCatalogIds(absRoot)].sort();
      const validated = [...validateE2eDomainCatalog(relRoot)].sort();
      const results = cases.map((paths) => ({
        paths,
        relE2e: planE2eScope({ sourceRoot: relRoot, paths }),
        absE2e: planE2eScope({ sourceRoot: absRoot, paths }),
        relScope: planExecutionScopes({ sourceRoot: relRoot, base: ${JSON.stringify(SHA_A)}, head: ${JSON.stringify(SHA_B)}, paths }),
        realRelScope: planExecutionScopes({ sourceRoot: realRelRoot, base: ${JSON.stringify(SHA_A)}, head: ${JSON.stringify(SHA_B)}, paths }),
        absScope: planExecutionScopes({ sourceRoot: absRoot, base: ${JSON.stringify(SHA_A)}, head: ${JSON.stringify(SHA_B)}, paths }),
      }));
      console.log(JSON.stringify({ relCatalog, absCatalog, validated, results }));
    `;
    const output = execFileSync(process.execPath, ['--input-type=module', '-e', script], {
      cwd: trustedDir,
      encoding: 'utf8',
    });
    const payload = JSON.parse(output);
    assert.deepEqual(payload.relCatalog, payload.absCatalog);
    assert.deepEqual(payload.validated, payload.absCatalog);
    assert.ok(payload.relCatalog.length > 0, 'expected non-empty E2E catalog');

    const [rustCase, webCase] = payload.results;
    assert.equal(rustCase.relE2e.mode, 'full');
    assert.equal(rustCase.relE2e.reason, 'e2e-full-fallback:crates/nession-agent/src/runtime.rs');
    assert.deepEqual(rustCase.relE2e, rustCase.absE2e);
    assert.deepEqual(rustCase.relScope.domains.e2e, rustCase.absScope.domains.e2e);
    // Use the non-symlink relative path for full scopeDigest equality because
    // scope-rust.mjs compares cargo metadata's canonicalized manifest_path
    // against sourceRoot without realpathing symlinks.
    assert.equal(rustCase.realRelScope.scopeDigest, rustCase.absScope.scopeDigest);

    assert.equal(webCase.relE2e.mode, 'scoped');
    assert.equal(webCase.relE2e.reason, 'e2e-domain-scoped');
    assert.deepEqual(webCase.relE2e, webCase.absE2e);
    assert.equal(webCase.relScope.scopeDigest, webCase.absScope.scopeDigest);
    assert.equal(webCase.realRelScope.scopeDigest, webCase.absScope.scopeDigest);
    assert.deepEqual(webCase.relScope.domains.e2e, webCase.absScope.domains.e2e);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test('scope-e2e: trusted planFromRevisions with relative ../source matches ordinary-admission reconstructOrdinaryNativePlan', async (t) => {
  const dir = fs.realpathSync(makeTempDir('nession-scope-e2e-adm-'));
  const trustedDir = path.join(dir, 'trusted');
  const sourceDir = path.join(dir, 'source');
  fs.mkdirSync(trustedDir, { recursive: true });
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  const write = (rel, content) => {
    const dest = path.join(trustedDir, rel);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.writeFileSync(dest, content);
  };
  const copy = (rel) => {
    const dest = path.join(trustedDir, rel);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.cpSync(path.join(REPO_ROOT, rel), dest, { recursive: true });
  };

  for (const rel of [
    'gates/checks',
    'gates/suites',
    'gates/lib/catalog.mjs',
    'gates/lib/impact.mjs',
    'gates/lib/scope.mjs',
    'gates/lib/scope-rust.mjs',
    'gates/lib/scope-web.mjs',
    'gates/lib/scope-e2e.mjs',
    'gates/lib/common.sh',
    'gates/run',
    'scripts/e2e-full-applicability.mjs',
    'e2e/runner/test-catalog.cjs',
    'e2e/tests/browser',
    '.github/workflows/ci-quality.yml',
  ]) {
    copy(rel);
  }
  write('Cargo.toml', '[workspace]\nmembers = ["crates/nession-agent"]\n');
  write('crates/nession-agent/Cargo.toml', '[package]\nname = "nession-agent"\nversion = "0.1.0"\nedition = "2021"\n');
  write('crates/nession-agent/src/runtime.rs', 'pub fn tick() {}\n');

  const git = (root, ...args) => repositoryGit(root, args).toString('utf8').trim();
  git(trustedDir, 'init', '-q');
  git(trustedDir, 'config', 'user.name', 'Test');
  git(trustedDir, 'config', 'user.email', 'test@example.invalid');
  git(trustedDir, 'add', '.');
  git(trustedDir, 'commit', '-qm', 'baseline');
  const policySha = git(trustedDir, 'rev-parse', 'HEAD');

  write('crates/nession-agent/src/runtime.rs', 'pub fn tick() { let _ = 1; }\n');
  git(trustedDir, 'add', '.');
  git(trustedDir, 'commit', '-qm', 'modify runtime.rs');
  const candidateSha = git(trustedDir, 'rev-parse', 'HEAD');

  git(trustedDir, 'checkout', '-q', '--detach', policySha);
  git(trustedDir, 'worktree', 'add', '-q', '--detach', sourceDir, candidateSha);
  t.after(() => {
    try {
      git(trustedDir, 'worktree', 'remove', '--force', sourceDir);
    } catch {
      // ignore if already removed
    }
  });

  const { contract } = await import(pathToFileURL(path.join(REPO_ROOT, 'scripts/evidence/chrome-native-contract.mjs')).href);
  const { reconstructOrdinaryNativePlan } = await import(pathToFileURL(path.join(REPO_ROOT, 'scripts/ci/chrome-linux-runtime/ordinary-admission.mjs')).href);
  const qualityPlanUrl = pathToFileURL(path.join(REPO_ROOT, 'scripts/ci/quality-plan.mjs')).href;

  const input = {
    repo: contract.repository,
    event: 'pull_request',
    runId: '42',
    attempt: '1',
    base: policySha,
    head: candidateSha,
    policySha,
  };

  const script = `
    import { planFromRevisions } from ${JSON.stringify(qualityPlanUrl)};
    const report = planFromRevisions({
      ...${JSON.stringify(input)},
      policyRoot: process.cwd(),
      sourceRoot: '../source',
    });
    console.log(JSON.stringify(report));
  `;
  const scopeReport = JSON.parse(execFileSync(process.execPath, ['--input-type=module', '-e', script], {
    cwd: trustedDir,
    encoding: 'utf8',
  }));
  const reconstructed = reconstructOrdinaryNativePlan({
    policyRoot: trustedDir,
    expected: { ...input, digest: scopeReport.reportDigest },
    planAttempt: '1',
  });

  assert.equal(scopeReport.executionScopes.domains.e2e.mode, 'full');
  assert.equal(
    scopeReport.executionScopes.domains.e2e.reason,
    'e2e-full-fallback:crates/nession-agent/src/runtime.rs',
  );
  assert.equal(scopeReport.scopeDigest, reconstructed.scopeDigest);
  assert.equal(scopeReport.reportDigest, reconstructed.reportDigest);
  assert.deepEqual(scopeReport, reconstructed);
});

test('scope: formatScopeTsv and --format=tsv emit single-shot TSV and fail closed on unsafe chars', () => {
  const full = resolveGateScope('web-eslint', verifyExecutionScopes(null, { expectedHead: SHA_B }));
  assert.equal(
    formatScopeTsv(full),
    'mode\tfull\nreason\tno-scope-file\nempty\tfalse\nscopeDigest\t\nsummary\tfull\n',
  );

  const scoped = {
    gateId: 'rust-test-integration',
    head: SHA_B,
    scopeDigest: 'c'.repeat(64),
    mode: 'scoped',
    reason: 'impact\twith\ncontrol',
    empty: false,
    packages: ['nession-common', 'nession-server'],
    targets: ['nession-server:integration'],
    files: ['src/with space.tsx'],
    coverageInclude: ['src/with space.ts'],
    specs: ['login'],
    summary: 'targets:1',
  };
  assert.equal(
    formatScopeTsv(scoped),
    [
      'mode\tscoped',
      'reason\timpact with control',
      'empty\tfalse',
      `scopeDigest\t${'c'.repeat(64)}`,
      'summary\ttargets:1',
      'package\tnession-common',
      'package\tnession-server',
      'target\tnession-server:integration',
      'file\tsrc/with space.tsx',
      'coverage_include\tsrc/with space.ts',
      'spec\tlogin',
      '',
    ].join('\n'),
  );

  for (const unsafe of ['src/bad\tfile.ts', 'src/bad\nfile.ts', 'src/bad\rfile.ts']) {
    assert.equal(
      formatScopeTsv({ ...scoped, files: [unsafe] }),
      'mode\tfull\nreason\ttsv-unsafe-path\nempty\tfalse\nscopeDigest\t\nsummary\tfull\n',
    );
  }
});

test('scope: resolveGateScope web-eslint fails closed when eslintFiles is null', () => {
  const scope = {
    schemaVersion: 1,
    kind: 'nession.gate-scope.v1',
    base: SHA_A,
    head: SHA_B,
    mode: 'scoped',
    reason: 'impact-scoped',
    diffStatus: 'verified',
    changedPathsCount: 1,
    domains: {
      rust: { mode: 'full', reason: 'test' },
      web: { mode: 'full', reason: 'deleted-web-source:web/src/Gone.tsx', eslintMode: 'scoped', eslintReason: 'no-eslint-files', eslintFiles: null },
      e2e: { mode: 'full', reason: 'test' },
    },
  };
  const sealed = { ...scope, scopeDigest: digest(scope) };
  const resolved = resolveGateScope('web-eslint', verifyExecutionScopes(JSON.stringify(sealed), { expectedHead: SHA_B }));
  assert.equal(resolved.mode, 'full');
  assert.equal(resolved.empty, false);
  assert.deepEqual(resolved.files, []);
});

test('scope: CLI --format=tsv supports non-git NESSION_GATE_SCOPE_TREE and ignores it inside a real Git repo', () => {
  const tmp = makeTempDir('nession-scope-cli-');
  const nonGit = path.join(tmp, 'snapshot');
  const gitRepo = path.join(tmp, 'git-repo');
  const scopeFile = path.join(tmp, 'scope.json');
  const scopeScript = path.join(REPO_ROOT, 'gates/lib/scope.mjs');
  try {
    writeFiles(nonGit, { 'web/src/App.tsx': 'export const ok = true;\n' });
    const scope = planExecutionScopes({
      sourceRoot: nonGit,
      base: SHA_A,
      head: SHA_B,
      paths: ['web/src/App.tsx'],
    });
    fs.writeFileSync(scopeFile, JSON.stringify(scope));

    const runCli = (repoRoot, args, extraEnv = {}) => execFileSync(
      process.execPath,
      [scopeScript, 'resolve', '--gate', 'web-eslint', '--repo-root', repoRoot, ...args],
      {
        encoding: 'utf8',
        env: { ...process.env, NESSION_GATE_SCOPE_FILE: scopeFile, ...extraEnv },
        stdio: ['ignore', 'pipe', 'pipe'],
      },
    );

    const tsvEq = runCli(nonGit, ['--format=tsv'], { NESSION_GATE_SCOPE_TREE: SHA_B });
    assert.match(tsvEq, /^mode\tscoped\n/);
    assert.match(tsvEq, /\nfile\tsrc\/App\.tsx\n/);
    const tsvSpace = runCli(nonGit, ['--format', 'tsv'], { NESSION_GATE_SCOPE_TREE: SHA_B });
    assert.equal(tsvSpace, tsvEq);

    // Missing or wrong NESSION_GATE_SCOPE_TREE fails closed in non-git snapshot.
    assert.match(runCli(nonGit, ['--format=tsv'], { NESSION_GATE_SCOPE_TREE: '' }), /^mode\tfull\nreason\thead-mismatch\n/);
    assert.match(runCli(nonGit, ['--format=tsv'], { NESSION_GATE_SCOPE_TREE: SHA_A }), /^mode\tfull\nreason\thead-mismatch\n/);

    // Invalid format exits with status 2.
    assert.throws(
      () => runCli(nonGit, ['--format=xml'], { NESSION_GATE_SCOPE_TREE: SHA_B }),
      (error) => error.status === 2,
    );

    // Inside a real Git repo, real HEAD always wins over NESSION_GATE_SCOPE_TREE.
    fs.mkdirSync(gitRepo, { recursive: true });
    writeFiles(gitRepo, { 'README.md': 'test\n' });
    const gitEnv = { ...process.env, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: os.devNull };
    const g = (...args) => execFileSync('git', ['-C', gitRepo, ...args], { env: gitEnv, encoding: 'utf8' }).trim();
    g('init', '-q');
    g('config', 'user.name', 'Test');
    g('config', 'user.email', 'test@example.invalid');
    g('add', '.');
    g('commit', '-qm', 'init');
    const realHead = g('rev-parse', 'HEAD');
    assert.notEqual(realHead, SHA_B);
    const repoResult = runCli(gitRepo, ['--format=tsv'], { NESSION_GATE_SCOPE_TREE: SHA_B });
    assert.match(repoResult, /^mode\tfull\nreason\thead-mismatch\n/);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
