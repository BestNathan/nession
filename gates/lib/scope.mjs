#!/usr/bin/env node
// Unified Level-2 in-Gate execution scope planner and verifier (#5777 M1).
//
// Invariants:
// - One canonical owner for `executionScopes` and `scopeDigest` shared by local
//   `gates/lib/hook-impact.mjs` and trusted CI `scripts/ci/quality-plan.mjs`.
// - Direct `./gates/run <gate-id>` without `NESSION_GATE_SCOPE_FILE` always
//   defaults to `mode: "full"`.
// - `NESSION_GATE_SCOPE_MODE=full` unconditionally forces `mode: "full"`.
// - Missing, unreadable, corrupt, digest-mismatched, or HEAD-mismatched scope
//   files always fail closed to `mode: "full"` with an explicit reason.
//
// CLI:
//   node gates/lib/scope.mjs resolve --gate <gate-id> [--repo-root <dir>] [--format=json|tsv]
//   node gates/lib/scope.mjs plan --base <sha> --head <sha> [--source-root <dir>] [--output <file>] [--force-full]
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { changedPaths, digest } from './impact.mjs';
import { planE2eScope } from './scope-e2e.mjs';
import { planRustScope } from './scope-rust.mjs';
import { planWebScope } from './scope-web.mjs';

export const SCOPE_SCHEMA_VERSION = 1;
export const SCOPE_KIND = 'nession.gate-scope.v1';

export const GLOBAL_PLANNER_FALLBACK_PATHS = Object.freeze([
  'gates/lib/scope.mjs',
  'gates/lib/impact.mjs',
  'gates/lib/catalog.mjs',
  'gates/lib/hook-impact.mjs',
  'gates/run',
  'gates/lib/common.sh',
  'scripts/ci/quality-plan.mjs',
]);

const FULL_RUST = (reason) => ({
  mode: 'full',
  reason,
  matchedFiles: [],
  changedCrates: null,
  targetOnly: false,
  clippyPackages: null,
  unitPackages: null,
  unitEmpty: false,
  integrationMode: 'full',
  integrationPackages: null,
  integrationTargets: null,
  coverageCrates: null,
});

const FULL_WEB = (reason) => ({
  mode: 'full',
  reason,
  eslintMode: 'full',
  eslintReason: reason,
  matchedFiles: [],
  affectedFileCount: null,
  unitTestFiles: null,
  integrationTestFiles: null,
  coverageInclude: null,
  eslintFiles: null,
});

const FULL_E2E = (reason) => ({
  mode: 'full',
  reason,
  specs: null,
  coreSmokeSpecs: [],
  matchedDomains: [],
});

function sealScope(payload) {
  return { ...payload, scopeDigest: digest(payload) };
}

export function planExecutionScopes({
  sourceRoot,
  base,
  head,
  paths,
  diffStatus = 'verified',
  emptyIntegration = false,
  forceFull = false,
  forceReason = null,
  rustOptions = {},
}) {
  const orderedPaths = paths === null ? null : [...new Set(paths)].sort();

  const makeGlobalFull = (reason) => sealScope({
    schemaVersion: SCOPE_SCHEMA_VERSION,
    kind: SCOPE_KIND,
    base: base ?? null,
    head: head ?? null,
    mode: 'full',
    reason,
    diffStatus: orderedPaths === null ? 'unverified' : diffStatus,
    changedPathsCount: orderedPaths === null ? null : orderedPaths.length,
    domains: {
      rust: FULL_RUST(reason),
      web: FULL_WEB(reason),
      e2e: FULL_E2E(reason),
    },
  });

  if (forceFull) {
    return makeGlobalFull(forceReason || 'forced-full-override');
  }
  if (diffStatus !== 'verified' || orderedPaths === null) {
    return makeGlobalFull('unverified-diff');
  }
  if (emptyIntegration) {
    return makeGlobalFull('empty-integration-policy');
  }
  const plannerHit = orderedPaths.find(p => GLOBAL_PLANNER_FALLBACK_PATHS.includes(p));
  if (plannerHit) {
    return makeGlobalFull(`global-scope-planner-change:${plannerHit}`);
  }

  let rust;
  try {
    rust = planRustScope({ sourceRoot, base, paths: orderedPaths, ...rustOptions });
  } catch (error) {
    rust = FULL_RUST(`rust-scope-error:${String(error.message || error).slice(0, 120)}`);
  }

  let web;
  try {
    web = planWebScope({ sourceRoot, paths: orderedPaths });
  } catch (error) {
    web = FULL_WEB(`web-scope-error:${String(error.message || error).slice(0, 120)}`);
  }

  let e2e;
  try {
    e2e = planE2eScope({ sourceRoot, paths: orderedPaths });
  } catch (error) {
    e2e = FULL_E2E(`e2e-scope-error:${String(error.message || error).slice(0, 120)}`);
  }

  const topMode = (rust.mode === 'full' && web.mode === 'full' && e2e.mode === 'full')
    ? 'full'
    : 'scoped';
  const topReason = topMode === 'full' ? 'all-domains-full' : 'impact-scoped';

  return sealScope({
    schemaVersion: SCOPE_SCHEMA_VERSION,
    kind: SCOPE_KIND,
    base: base ?? null,
    head: head ?? null,
    mode: topMode,
    reason: topReason,
    diffStatus: 'verified',
    changedPathsCount: orderedPaths.length,
    domains: { rust, web, e2e },
  });
}

// Verify either a standalone `nession.gate-scope.v1` JSON object OR a CI
// `quality-impact.json` report carrying `{ reportDigest, head, executionScopes, scopeDigest }`.
export function verifyExecutionScopes(raw, { expectedHead, forceFullEnv } = {}) {
  const failClosed = (reason, extra = {}) => ({
    valid: false,
    mode: 'full',
    reason,
    head: expectedHead ?? null,
    scopeDigest: null,
    scope: null,
    ...extra,
  });

  if (forceFullEnv === 'full') {
    return {
      valid: true,
      mode: 'full',
      reason: 'env-override-full',
      head: expectedHead ?? null,
      scopeDigest: null,
      scope: null,
    };
  }
  if (raw === null || raw === undefined) {
    return failClosed('no-scope-file');
  }

  let parsed;
  try {
    parsed = typeof raw === 'string' ? JSON.parse(raw) : raw;
  } catch {
    return failClosed('corrupt-scope-file');
  }
  if (!parsed || typeof parsed !== 'object') {
    return failClosed('corrupt-scope-file');
  }

  let scope = parsed;
  // Detect CI `quality-impact.json` envelope and verify its outer seal first.
  if (Object.hasOwn(parsed, 'executionScopes')) {
    const { reportDigest, ...reportPayload } = parsed;
    if (typeof reportDigest !== 'string' || !/^[a-f0-9]{64}$/.test(reportDigest)) {
      return failClosed('missing-report-digest');
    }
    if (digest(reportPayload) !== reportDigest) {
      return failClosed('report-digest-mismatch');
    }
    if (expectedHead && parsed.head !== expectedHead) {
      return failClosed('report-head-mismatch');
    }
    scope = parsed.executionScopes;
    if (!scope || typeof scope !== 'object') {
      return failClosed('missing-execution-scopes');
    }
    if (parsed.scopeDigest !== scope.scopeDigest) {
      return failClosed('envelope-scope-digest-mismatch');
    }
  }

  if (scope.schemaVersion !== SCOPE_SCHEMA_VERSION || scope.kind !== SCOPE_KIND) {
    return failClosed('unsupported-scope-schema');
  }
  const { scopeDigest, ...payload } = scope;
  if (typeof scopeDigest !== 'string' || !/^[a-f0-9]{64}$/.test(scopeDigest)) {
    return failClosed('missing-scope-digest');
  }
  if (digest(payload) !== scopeDigest) {
    return failClosed('scope-digest-mismatch');
  }
  if (!expectedHead || scope.head !== expectedHead) {
    return failClosed('head-mismatch');
  }
  if (!['scoped', 'full'].includes(scope.mode)) {
    return failClosed('invalid-scope-mode');
  }
  if (!scope.domains || typeof scope.domains !== 'object') {
    return failClosed('missing-scope-domains');
  }

  return {
    valid: true,
    mode: scope.mode,
    reason: scope.reason,
    head: scope.head,
    scopeDigest,
    scope,
  };
}

export function resolveGateScope(gateId, verified) {
  const base = {
    gateId,
    head: verified.head,
    scopeDigest: verified.scopeDigest,
  };
  if (!verified.valid || !verified.scope || verified.mode === 'full') {
    return {
      ...base,
      mode: 'full',
      reason: verified.reason,
      empty: false,
      packages: [],
      targets: [],
      files: [],
      coverageInclude: [],
      summary: 'full',
    };
  }

  const { rust, web, e2e } = verified.scope.domains;

  if (gateId === 'rust-clippy') {
    if (!rust || rust.mode !== 'scoped') {
      return { ...base, mode: 'full', reason: rust?.reason ?? 'missing-rust-scope', empty: false, packages: [], summary: 'full' };
    }
    const pkgs = rust.clippyPackages ?? [];
    return {
      ...base,
      mode: 'scoped',
      reason: rust.reason,
      empty: pkgs.length === 0,
      packages: pkgs,
      summary: pkgs.length ? `packages:${pkgs.join(',')}` : 'empty',
    };
  }

  if (gateId === 'rust-test-unit') {
    if (!rust || rust.mode !== 'scoped') {
      return { ...base, mode: 'full', reason: rust?.reason ?? 'missing-rust-scope', empty: false, packages: [], summary: 'full' };
    }
    const pkgs = rust.unitEmpty ? [] : (rust.unitPackages ?? []);
    return {
      ...base,
      mode: 'scoped',
      reason: rust.unitEmpty && rust.targetOnly ? 'integration-target-only' : rust.reason,
      empty: pkgs.length === 0,
      packages: pkgs,
      summary: pkgs.length ? `packages:${pkgs.join(',')}` : 'empty',
    };
  }

  if (gateId === 'rust-test-integration') {
    if (!rust || rust.mode !== 'scoped') {
      return { ...base, mode: 'full', reason: rust?.reason ?? 'missing-rust-scope', empty: false, packages: [], targets: [], summary: 'full' };
    }
    if (rust.integrationMode === 'empty') {
      return { ...base, mode: 'scoped', reason: rust.reason, empty: true, packages: [], targets: [], summary: 'empty' };
    }
    if (rust.integrationMode === 'targets') {
      const targets = (rust.integrationTargets ?? []).map(t => `${t.package}:${t.target}`);
      return {
        ...base,
        mode: 'scoped',
        reason: rust.reason,
        empty: targets.length === 0,
        packages: rust.integrationPackages ?? [],
        targets,
        summary: targets.length ? `targets:${targets.join(',')}` : 'empty',
      };
    }
    const pkgs = rust.integrationPackages ?? [];
    return {
      ...base,
      mode: 'scoped',
      reason: rust.reason,
      empty: pkgs.length === 0,
      packages: pkgs,
      targets: [],
      summary: pkgs.length ? `packages:${pkgs.join(',')}` : 'empty',
    };
  }

  if (gateId === 'rust-coverage') {
    if (!rust || rust.mode !== 'scoped') {
      return { ...base, mode: 'full', reason: rust?.reason ?? 'missing-rust-scope', empty: false, packages: [], summary: 'full' };
    }
    const crates = rust.coverageCrates ?? [];
    return {
      ...base,
      mode: 'scoped',
      reason: crates.length ? rust.reason : 'scoped_no_threshold_crates',
      empty: crates.length === 0,
      packages: crates,
      summary: crates.length ? `crates:${crates.join(',')}` : 'no_threshold_crates',
    };
  }

  if (gateId === 'web-eslint') {
    if (!web || web.eslintMode !== 'scoped' || !Array.isArray(web.eslintFiles)) {
      return { ...base, mode: 'full', reason: web?.eslintReason ?? web?.reason ?? 'missing-web-scope', empty: false, files: [], summary: 'full' };
    }
    const files = web.eslintFiles;
    return {
      ...base,
      mode: 'scoped',
      reason: web.eslintReason,
      empty: files.length === 0,
      files,
      summary: files.length ? `files:${files.length}` : 'empty',
    };
  }

  if (gateId === 'web-test-unit') {
    if (!web || web.mode !== 'scoped') {
      return { ...base, mode: 'full', reason: web?.reason ?? 'missing-web-scope', empty: false, files: [], summary: 'full' };
    }
    const files = web.unitTestFiles ?? [];
    return {
      ...base,
      mode: 'scoped',
      reason: web.reason,
      empty: files.length === 0,
      files,
      summary: files.length ? `unit:${files.length}` : 'empty',
    };
  }

  if (gateId === 'web-test-integration') {
    if (!web || web.mode !== 'scoped') {
      return { ...base, mode: 'full', reason: web?.reason ?? 'missing-web-scope', empty: false, files: [], summary: 'full' };
    }
    const files = web.integrationTestFiles ?? [];
    return {
      ...base,
      mode: 'scoped',
      reason: web.reason,
      empty: files.length === 0,
      files,
      summary: files.length ? `integration:${files.length}` : 'empty',
    };
  }

  if (gateId === 'web-coverage') {
    if (!web || web.mode !== 'scoped') {
      return { ...base, mode: 'full', reason: web?.reason ?? 'missing-web-scope', empty: false, files: [], coverageInclude: [], summary: 'full' };
    }
    const include = web.coverageInclude ?? [];
    const testFiles = [...new Set([...(web.unitTestFiles ?? []), ...(web.integrationTestFiles ?? [])])].sort();
    // Important: if production source files are in `coverageInclude` even with
    // zero matching tests, DO NOT treat as empty — Vitest must run and fail at 0%!
    return {
      ...base,
      mode: 'scoped',
      reason: web.reason,
      empty: include.length === 0,
      files: testFiles,
      coverageInclude: include,
      summary: include.length ? `coverage:${include.length}_sources:${testFiles.length}_tests` : 'empty',
    };
  }

  if (gateId === 'e2e-playwright') {
    if (!e2e || e2e.mode !== 'scoped') {
      return { ...base, mode: 'full', reason: e2e?.reason ?? 'missing-e2e-scope', empty: false, specs: [], summary: 'full' };
    }
    const specs = e2e.specs ?? [];
    return {
      ...base,
      mode: 'scoped',
      reason: e2e.reason,
      empty: specs.length === 0,
      specs,
      summary: specs.length ? `specs:${specs.length}` : 'empty',
    };
  }

  return { ...base, mode: 'full', reason: 'unscoped-gate', empty: false, summary: 'full' };
}

const TSV_UNSAFE = /[\t\r\n]/;

function sanitizeTsvScalar(value) {
  return String(value ?? '').replace(/[\t\r\n]+/g, ' ');
}

export function formatScopeTsv(resolved) {
  const listFields = [
    ['package', resolved.packages ?? []],
    ['target', resolved.targets ?? []],
    ['file', resolved.files ?? []],
    ['coverage_include', resolved.coverageInclude ?? []],
    ['spec', resolved.specs ?? []],
  ];
  for (const [, items] of listFields) {
    if (items.some(item => TSV_UNSAFE.test(String(item ?? '')))) {
      return [
        'mode\tfull',
        'reason\ttsv-unsafe-path',
        'empty\tfalse',
        'scopeDigest\t',
        'summary\tfull',
      ].join('\n') + '\n';
    }
  }
  const lines = [
    `mode\t${sanitizeTsvScalar(resolved.mode)}`,
    `reason\t${sanitizeTsvScalar(resolved.reason)}`,
    `empty\t${resolved.empty ? 'true' : 'false'}`,
    `scopeDigest\t${sanitizeTsvScalar(resolved.scopeDigest ?? '')}`,
    `summary\t${sanitizeTsvScalar(resolved.summary)}`,
  ];
  for (const [key, items] of listFields) {
    for (const item of items) {
      lines.push(`${key}\t${item}`);
    }
  }
  return lines.join('\n') + '\n';
}

function readHead(repoRoot) {
  try {
    const top = execFileSync('git', ['-C', repoRoot, 'rev-parse', '--show-toplevel'], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    }).trim();
    if (fs.realpathSync(top) !== fs.realpathSync(repoRoot)) return null;
    return execFileSync('git', ['-C', repoRoot, 'rev-parse', '--verify', 'HEAD^{commit}'], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    }).trim();
  } catch {
    return null;
  }
}

function parseArg(args, name) {
  const idx = args.indexOf(name);
  if (idx < 0) return null;
  return args[idx + 1] ?? null;
}

function parseFormat(args) {
  let format = 'json';
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg.startsWith('--format=')) {
      format = arg.slice('--format='.length);
    } else if (arg === '--format') {
      if (i + 1 >= args.length) throw new Error('missing value for --format');
      format = args[++i];
    }
  }
  if (format !== 'json' && format !== 'tsv') {
    throw new Error(`unsupported --format: ${format} (expected json or tsv)`);
  }
  return format;
}

function main() {
  const [cmd, ...args] = process.argv.slice(2);
  if (cmd === 'resolve') {
    const gateId = parseArg(args, '--gate');
    const repoRoot = parseArg(args, '--repo-root') ?? process.cwd();
    const format = parseFormat(args);
    if (!gateId) throw new Error('usage: scope.mjs resolve --gate <gate-id> [--repo-root <dir>] [--format=json|tsv]');
    const forceFullEnv = process.env.NESSION_GATE_SCOPE_MODE;
    const scopeFile = process.env.NESSION_GATE_SCOPE_FILE;
    const gitHead = readHead(repoRoot);
    const stagedTree = process.env.NESSION_GATE_SCOPE_TREE;
    const expectedHead = gitHead ?? (/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(stagedTree ?? '') ? stagedTree : null);
    let raw = null;
    if (forceFullEnv !== 'full' && scopeFile) {
      try {
        raw = fs.readFileSync(scopeFile, 'utf8');
      } catch {
        raw = ''; // triggers corrupt-scope-file fail-closed fallback
      }
    }
    const verified = verifyExecutionScopes(raw, { expectedHead, forceFullEnv });
    if (!verified.valid && scopeFile) {
      console.error(`[scope] fail-closed to full for ${gateId}: ${verified.reason}`);
    }
    const resolved = resolveGateScope(gateId, verified);
    if (format === 'tsv') {
      process.stdout.write(formatScopeTsv(resolved));
    } else {
      process.stdout.write(JSON.stringify(resolved) + '\n');
    }
    return;
  }

  if (cmd === 'plan') {
    const base = parseArg(args, '--base');
    const head = parseArg(args, '--head');
    const sourceRoot = parseArg(args, '--source-root') ?? process.cwd();
    const output = parseArg(args, '--output');
    const forceFull = args.includes('--force-full') || process.env.NESSION_GATE_SCOPE_MODE === 'full';
    if (!base || !head) throw new Error('usage: scope.mjs plan --base <sha> --head <sha> [--source-root <dir>] [--output <file>] [--force-full]');
    let paths = null;
    let diffStatus = 'verified';
    try {
      paths = changedPaths(sourceRoot, base, head);
    } catch {
      paths = null;
      diffStatus = 'unverified';
    }
    const scope = planExecutionScopes({ sourceRoot, base, head, paths, diffStatus, forceFull });
    const json = JSON.stringify(scope, null, 2) + '\n';
    if (output) fs.writeFileSync(output, json);
    else process.stdout.write(json);
    return;
  }

  throw new Error('usage: scope.mjs resolve|plan ...');
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    main();
  } catch (error) {
    console.error(`[ERROR] scope: ${error.message}`);
    process.exit(2);
  }
}
