#!/usr/bin/env node
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import {
  DEFAULT_CADENCE_HOURS,
  aggregateObservedTests,
  evaluateAge,
  evaluateApplicability,
} from './repository-health-applicability.mjs';

function fail(message, fix) {
  throw new Error(`${message}\n  Fix: ${fix}`);
}

function gitSha() {
  return execFileSync('git', ['rev-parse', 'HEAD'], { encoding: 'utf8' }).trim();
}

export function execution(passed, failed, skipped) {
  assert.ok([passed, failed, skipped].every((n) => Number.isSafeInteger(n) && n >= 0));
  const denominator = passed + failed;
  return {
    total: passed + failed + skipped,
    passed,
    failed,
    skipped,
    pass_rate: denominator === 0 ? null : passed / denominator,
  };
}

function stripAnsi(text) {
  return text.replace(/\u001b\[[0-9;]*m/g, '');
}

function rustThresholds() {
  const text = readFileSync('scripts/check-coverage.sh', 'utf8');
  const thresholds = {};
  for (const match of text.matchAll(/\["([^"]+)"\]=(\d+)/g)) {
    thresholds[match[1]] = Number(match[2]);
  }
  if (Object.keys(thresholds).length === 0) {
    fail(
      'could not read Rust coverage crate thresholds',
      'keep THRESHOLDS in scripts/check-coverage.sh machine-readable.',
    );
  }
  return thresholds;
}

function parseRustCoverage(payload, thresholds) {
  const files = payload?.data?.[0]?.files;
  if (!Array.isArray(files)) {
    fail(
      'cargo llvm-cov JSON has no data[0].files',
      'verify cargo-llvm-cov still emits LLVM coverage JSON.',
    );
  }

  const crates = {};
  let coveredTotal = 0;
  let lineTotal = 0;

  for (const [crate, threshold] of Object.entries(thresholds)) {
    let covered = 0;
    let total = 0;
    for (const file of files) {
      const filename = String(file.filename ?? '').replaceAll('\\', '/');
      if (
        !filename.includes(`/crates/${crate}/`) ||
        filename.endsWith('/main.rs')
      ) {
        continue;
      }
      const l = file?.summary?.lines;
      assert.ok(
        Number.isSafeInteger(l?.covered) && Number.isSafeInteger(l?.count) &&
        l.covered >= 0 && l.count >= l.covered,
        'invalid LLVM coverage counts',
      );
      covered += l.covered;
      total += l.count;
    }

    assert.ok(total > 0, 'missing crate coverage');
    crates[crate] = {
      lines: {
        covered,
        total,
        rate: total === 0 ? null : covered / total,
      },
      threshold: threshold / 100,
    };
    coveredTotal += covered;
    lineTotal += total;
  }

  return {
    lines: {
      covered: coveredTotal,
      total: lineTotal,
      rate: lineTotal === 0 ? null : coveredTotal / lineTotal,
    },
    crates,
  };
}

export const KEYS = Object.freeze([
  'rust-test-unit',
  'rust-test-integration',
  'rust-coverage',
  'web-test-unit',
  'web-test-integration',
  'web-coverage',
  'e2e-playwright',
]);
export const REPO = 'BestNathan/nession';
export const SHA = /^[a-f0-9]{40}$/;
const hash = (data) => createHash('sha256').update(data).digest('hex');
const positive = (n) => Number.isSafeInteger(n) && n > 0;
const timestamp = (s) => typeof s === 'string' && Number.isFinite(Date.parse(s));

const LIBTEST_SUMMARY_RE = /^test result:\s+(ok|FAILED)\.\s+(\d+) passed;\s+(\d+) failed;\s+(\d+) ignored;\s+(\d+) measured;\s+(\d+) filtered out/gm;
const CARGO_RUNNING_RE = /^\s*Running\s+(unittests\s+)?(.+?)\s+\(([^()]+)\)\s*$/;
const MAX_DIAG_IDS = 12;

function targetIdentity(t) {
  return `${t.package}:${t.kind}:${t.target}`;
}

export function parseCargoRunningMap(text) {
  const byExe = new Map();
  const byBase = new Map();
  const ambiguousBases = new Set();
  for (const rawLine of stripAnsi(String(text ?? '')).split(/\r?\n/)) {
    const match = rawLine.match(CARGO_RUNNING_RE);
    if (!match) continue;
    const unittests = Boolean(match[1]);
    const relSrc = match[2].trim().replaceAll('\\', '/');
    const exe = match[3].trim();
    const entry = { unittests, relSrc, exe };
    byExe.set(exe, entry);
    byExe.set(resolve(exe), entry);
    const base = basename(exe);
    if (byBase.has(base)) {
      ambiguousBases.add(base);
    } else {
      byBase.set(base, entry);
    }
  }
  for (const base of ambiguousBases) byBase.delete(base);
  return { byExe, byBase };
}

function parseMetaFile(text) {
  const meta = {};
  for (const line of String(text ?? '').split(/\r?\n/)) {
    const idx = line.indexOf('=');
    if (idx <= 0) continue;
    meta[line.slice(0, idx)] = line.slice(idx + 1);
  }
  return meta;
}

function parseLibtestSummaries(text) {
  const summaries = [];
  for (const m of stripAnsi(String(text ?? '')).matchAll(LIBTEST_SUMMARY_RE)) {
    summaries.push({
      status: m[1],
      passed: Number(m[2]),
      failed: Number(m[3]),
      ignored: Number(m[4]),
      measured: Number(m[5]),
      filtered: Number(m[6]),
    });
  }
  return summaries;
}

function kindMatchesRunning(kind, unittests) {
  const isUnit = kind.includes('lib') || kind.includes('proc-macro') || kind.includes('bin');
  return unittests ? isUnit : kind.includes('test');
}

// Structured per-target Cargo report analyzer (#5357 P0).
// Binds each target's pre-filter stdout to its authoritative outer Cargo
// executable + package + source path, and reconciles 1-to-1 against the
// canonical `rust-test-route.mjs` inventory.
export function analyzeCargoStructuredReport(reportDir, inventory, rc) {
  const expectedList = Array.isArray(inventory?.targets) ? inventory.targets : [];
  const expectedCount = positive(inventory?.target_count) ? inventory.target_count : null;
  const diag = {
    kind: 'rust_target_report',
    reason: null,
    expected_targets: expectedCount,
    observed_targets: 0,
    missing_targets: [],
    duplicate_targets: [],
    unexpected_targets: [],
    ambiguous_targets: [],
    incomplete_targets: [],
    filtered_targets: [],
  };

  if (inventory?.schema !== 'nession.rust-test-route.v1' || !expectedCount || expectedList.length !== expectedCount) {
    diag.reason = 'invalid_inventory';
    return { ok: false, error: 'invalid Rust route inventory', diagnostic: diag, records: [] };
  }

  const runningPath = join(reportDir, 'cargo-running.txt');
  const targetsDir = join(reportDir, 'targets');
  if (!existsSync(runningPath) || !existsSync(targetsDir)) {
    diag.reason = 'missing_structured_report';
    return { ok: false, error: 'missing structured Rust target report', diagnostic: diag, records: [] };
  }

  const { byExe, byBase } = parseCargoRunningMap(readFileSync(runningPath, 'utf8'));
  const expectedByKey = new Map();
  const expectedByPkgSrc = new Map();
  for (const t of expectedList) {
    const id = targetIdentity(t);
    expectedByKey.set(id, t);
    if (typeof t.src_path === 'string' && t.src_path.length > 0) {
      const key = `${t.package}\u0000${t.src_path}`;
      const list = expectedByPkgSrc.get(key) ?? [];
      list.push(t);
      expectedByPkgSrc.set(key, list);
    }
  }

  const metaFiles = readdirSync(targetsDir)
    .filter((f) => f.endsWith('.meta'))
    .sort();
  diag.observed_targets = metaFiles.length;

  const seen = new Set();
  const records = [];
  for (const metaName of metaFiles) {
    const meta = parseMetaFile(readFileSync(join(targetsDir, metaName), 'utf8'));
    const outName = metaName.replace(/\.meta$/, '.out');
    const outPath = join(targetsDir, outName);
    const outText = existsSync(outPath) ? readFileSync(outPath, 'utf8') : '';
    const exe = meta.EXECUTABLE ?? '';
    const pkg = meta.PACKAGE ?? '';
    const exitCode = Number(meta.EXIT_CODE);
    const runInfo = byExe.get(exe) ?? byExe.get(resolve(exe)) ?? byBase.get(basename(exe)) ?? null;

    if (!pkg || !exe || !Number.isInteger(exitCode) || !runInfo) {
      diag.unexpected_targets.push(`${pkg || 'unknown'}:${basename(exe) || 'unknown'}`);
      continue;
    }

    const candidates = (expectedByPkgSrc.get(`${pkg}\u0000${runInfo.relSrc}`) ?? [])
      .filter((t) => kindMatchesRunning(t.kind, runInfo.unittests));
    if (candidates.length !== 1) {
      diag.unexpected_targets.push(`${pkg}:${runInfo.relSrc}`);
      continue;
    }

    const target = candidates[0];
    const id = targetIdentity(target);
    if (seen.has(id)) {
      diag.duplicate_targets.push(id);
      continue;
    }
    seen.add(id);

    const summaries = parseLibtestSummaries(outText);
    if (summaries.length === 0) {
      diag.incomplete_targets.push(id);
      continue;
    }
    if (summaries.length > 1) {
      diag.ambiguous_targets.push(id);
      if (summaries.some((s) => s.filtered !== 0)) {
        diag.filtered_targets.push(id);
      }
      continue;
    }

    const summary = summaries[0];
    if (summary.filtered !== 0) {
      diag.filtered_targets.push(id);
      continue;
    }
    if ((exitCode === 0 && summary.failed !== 0) || (exitCode !== 0 && summary.failed === 0)) {
      diag.incomplete_targets.push(id);
      continue;
    }

    records.push({
      id,
      package: target.package,
      kind: target.kind,
      target: target.target,
      exit_code: exitCode,
      passed: summary.passed,
      failed: summary.failed,
      skipped: summary.ignored,
    });
  }

  for (const id of expectedByKey.keys()) {
    if (!seen.has(id)) diag.missing_targets.push(id);
  }

  const cap = (arr) => [...new Set(arr)].sort().slice(0, MAX_DIAG_IDS);
  diag.missing_targets = cap(diag.missing_targets);
  diag.duplicate_targets = cap(diag.duplicate_targets);
  diag.unexpected_targets = cap(diag.unexpected_targets);
  diag.ambiguous_targets = cap(diag.ambiguous_targets);
  diag.incomplete_targets = cap(diag.incomplete_targets);
  diag.filtered_targets = cap(diag.filtered_targets);

  if (diag.ambiguous_targets.length) {
    diag.reason = 'ambiguous_target_summary';
    return { ok: false, error: `ambiguous/nested Rust target summaries: ${diag.ambiguous_targets.join(', ')}`, diagnostic: diag, records };
  }
  if (diag.filtered_targets.length) {
    diag.reason = 'filtered_rust_execution';
    return { ok: false, error: `filtered Rust target execution: ${diag.filtered_targets.join(', ')}`, diagnostic: diag, records };
  }
  if (diag.duplicate_targets.length) {
    diag.reason = 'duplicate_target_execution';
    return { ok: false, error: `duplicate Rust target execution: ${diag.duplicate_targets.join(', ')}`, diagnostic: diag, records };
  }
  if (diag.unexpected_targets.length) {
    diag.reason = 'unexpected_target_execution';
    return { ok: false, error: `unexpected Rust target execution: ${diag.unexpected_targets.join(', ')}`, diagnostic: diag, records };
  }
  if (diag.incomplete_targets.length) {
    diag.reason = 'incomplete_target_execution';
    return { ok: false, error: `incomplete Rust target execution: ${diag.incomplete_targets.join(', ')}`, diagnostic: diag, records };
  }
  if (diag.missing_targets.length) {
    diag.reason = 'missing_target_execution';
    return { ok: false, error: `missing Rust target execution (${diag.missing_targets.length}): ${diag.missing_targets.join(', ')}`, diagnostic: diag, records };
  }

  records.sort((a, b) => a.id.localeCompare(b.id));
  const passed = records.reduce((n, r) => n + r.passed, 0);
  const failed = records.reduce((n, r) => n + r.failed, 0);
  const skipped = records.reduce((n, r) => n + r.skipped, 0);

  if (!(rc === 0 ? failed === 0 : rc === 101 && failed > 0)) {
    diag.reason = 'unproven_rust_outcome';
    return { ok: false, error: 'unproven Rust outcome', diagnostic: diag, records };
  }

  const value = execution(passed, failed, skipped);
  if (!positive(value.total)) {
    diag.reason = 'zero_tests_observed';
    return { ok: false, error: 'zero Rust tests observed', diagnostic: diag, records };
  }

  const canonicalBytes = Buffer.from(JSON.stringify({
    schema: 'nession.rust-target-report.v1',
    mode: inventory.mode,
    targets: records,
  }));
  return { ok: true, value, reportDigest: hash(canonicalBytes), diagnostic: null, records };
}

export function parseCargoStructuredReport(reportDir, inventory, rc) {
  const analysis = analyzeCargoStructuredReport(reportDir, inventory, rc);
  if (!analysis.ok) {
    const err = new Error(analysis.error);
    err.diagnostic = analysis.diagnostic;
    throw err;
  }
  return analysis;
}

export function parseVitestReport(report, rc) {
  const { numTotalTests: total, numPassedTests: passed, numFailedTests: failed } = report;
  assert.ok([total, passed, failed].every((n) => Number.isSafeInteger(n) && n >= 0) && positive(total) && passed + failed <= total);
  assert.ok(Array.isArray(report.testResults) && report.testResults.length > 0);
  assert.equal(report.testResults.reduce((n, file) => {
    assert.ok(Array.isArray(file.assertionResults) && file.assertionResults.length > 0);
    return n + file.assertionResults.length;
  }, 0), total, 'incomplete Vitest report');
  assert.ok(rc === 0 ? failed === 0 && report.success === true : rc === 1 && failed > 0 && report.success === false,
    'unproven Vitest outcome');
  return execution(passed, failed, total - passed - failed);
}

function lineCounts(covered, total) {
  assert.ok(Number.isSafeInteger(covered) && covered >= 0 && positive(total) && covered <= total);
  return { covered, total, rate: covered / total };
}

function bounded(path, max = 128 * 1024 * 1024) {
  const b = readFileSync(path);
  assert.ok(b.length > 0 && b.length <= max, 'missing/oversized report');
  return b;
}

function parseScopeMeta() {
  const rawScope = process.env.NESSION_HEALTH_EXECUTION_SCOPE;
  const execution_scope = rawScope === 'scoped' ? 'scoped' : 'full';
  const rawDigest = process.env.NESSION_HEALTH_SCOPE_DIGEST ?? '';
  const scope_digest = /^[a-f0-9]{64}$/.test(rawDigest) ? rawDigest : null;
  const rawSummary = process.env.NESSION_HEALTH_SCOPE_SUMMARY ?? '';
  const scope_summary = rawSummary ? rawSummary.slice(0, 200) : null;
  return { execution_scope, scope_digest, scope_summary };
}

function emit(key, report, inventory, rc, out) {
  assert.ok(KEYS.includes(key) && key !== 'e2e-playwright');
  const source_sha = gitSha();
  const run_id = Number(process.env.GITHUB_RUN_ID);
  const run_attempt = Number(process.env.GITHUB_RUN_ATTEMPT);
  assert.ok(SHA.test(source_sha) && positive(run_id) && positive(run_attempt));
  const { execution_scope, scope_digest, scope_summary } = parseScopeMeta();
  const isScopedEmpty = execution_scope === 'scoped' && process.env.NESSION_HEALTH_SCOPE_EMPTY === '1';
  const result = {
    schema_version: 1,
    repository: REPO,
    gate_id: key,
    scope: execution_scope,
    execution_scope,
    scope_digest,
    scope_summary,
    source_sha,
    run_id,
    run_attempt,
    measured_at: new Date().toISOString(),
    outcome: rc === 0 ? 'success' : 'failure',
    completeness: 'unavailable',
    report_digest: null,
    value: null,
  };
  let rustDiagnostic = null;
  try {
    if (isScopedEmpty) {
      result.completeness = 'scoped_empty';
      result.report_digest = hash(JSON.stringify({ gate_id: key, execution_scope, scope_digest, scope_summary, empty: true }));
    } else if (key.startsWith('rust-test-')) {
      const inv = JSON.parse(bounded(inventory, 1024 * 1024));
      assert.equal(inv.mode, key === 'rust-test-unit' ? 'unit' : 'integration');
      assert.ok(existsSync(report) && statSync(report).isDirectory(), 'missing structured Rust report directory');
      const analysis = analyzeCargoStructuredReport(report, inv, rc);
      if (!analysis.ok) {
        rustDiagnostic = analysis.diagnostic;
        throw new Error(analysis.error);
      }
      result.value = analysis.value;
      result.report_digest = analysis.reportDigest;
    } else if (key.startsWith('web-test-')) {
      const bytes = bounded(report);
      result.value = parseVitestReport(JSON.parse(bytes), rc);
      result.report_digest = hash(bytes);
    } else if (key === 'rust-coverage') {
      assert.ok(rc === 0 || rc === 1);
      const bytes = bounded(report);
      const thresholds = rustThresholds();
      const parsedCov = execution_scope === 'scoped'
        ? parseRustCoverage(JSON.parse(bytes), Object.fromEntries(
            Object.entries(thresholds).filter(([crate]) =>
              (JSON.parse(bytes)?.data?.[0]?.files ?? []).some(f => String(f.filename ?? '').replaceAll('\\', '/').includes(`/crates/${crate}/`)))))
        : parseRustCoverage(JSON.parse(bytes), thresholds);
      result.value = {
        ...parsedCov,
        definition: hash(readFileSync('scripts/check-coverage.sh')),
      };
      result.report_digest = hash(bytes);
    } else {
      assert.equal(rc, 0, 'unproven Web coverage execution');
      const bytes = bounded(report);
      const l = JSON.parse(bytes)?.total?.lines;
      result.value = { lines: lineCounts(l?.covered, l?.total), definition: hash(readFileSync('web/vite.config.ts')) };
      result.report_digest = hash(bytes);
    }
    if (!isScopedEmpty) {
      result.completeness = 'complete';
      if (execution_scope === 'full') {
        assert.ok(validSample(result, key), 'invalid normalized measurement');
      }
    }
  } catch (error) {
    result.value = null;
    result.report_digest = null;
    result.completeness = 'unavailable';
    if (rustDiagnostic) result.diagnostic = rustDiagnostic;
    console.warn('Repository health report unavailable for ' + key + ': ' + error.message.slice(0, 180));
  }
  mkdirSync(dirname(resolve(out)), { recursive: true });
  writeFileSync(out, JSON.stringify(result) + '\n');
}

export function validSample(s, key) {
  if (!s || s.schema_version !== 1 || s.repository !== REPO || s.gate_id !== key || s.scope !== 'full' ||
     (s.execution_scope !== undefined && s.execution_scope !== 'full') ||
     !SHA.test(s.source_sha ?? '') || !positive(s.run_id) || !positive(s.run_attempt) || !timestamp(s.measured_at) ||
     !['success', 'failure'].includes(s.outcome) || s.completeness !== 'complete' ||
     !/^[a-f0-9]{64}$/.test(s.report_digest ?? '')) return false;
  try {
    const v = s.value;
    if (key.endsWith('coverage')) {
      assert.deepEqual(v.lines, lineCounts(v.lines.covered, v.lines.total));
      assert.match(v.definition, /^[a-f0-9]{64}$/);
      if (key === 'rust-coverage') {
        assert.ok(v.crates && Object.keys(v.crates).length > 0 && Object.keys(v.crates).length <= 100);
        let covered = 0;
        let total = 0;
        for (const [crate, c] of Object.entries(v.crates)) {
          assert.match(crate, /^[a-zA-Z0-9_-]+$/);
          assert.deepEqual(c.lines, lineCounts(c.lines.covered, c.lines.total));
          assert.ok(Number.isFinite(c.threshold) && c.threshold >= 0 && c.threshold <= 1);
          covered += c.lines.covered;
          total += c.lines.total;
        }
        assert.equal(covered, v.lines.covered);
        assert.equal(total, v.lines.total);
      }
    } else {
      assert.deepEqual(v, execution(v.passed, v.failed, v.skipped));
      assert.ok(positive(v.total));
      assert.equal(s.outcome === 'success', v.failed === 0);
    }
    return true;
  } catch {
    return false;
  }
}

// Strip all undeclared fields from persisted measurements. Artifacts are
// data-only and must never become a channel for arbitrary public text.
export function canonicalSample(s, key) {
  const v = s.value;
  const value = key.endsWith('coverage') ? {
    lines: lineCounts(v.lines.covered, v.lines.total),
    definition: v.definition,
    ...(key === 'rust-coverage' ? {
      crates: Object.fromEntries(Object.entries(v.crates).map(([id, c]) => [id, {
        lines: lineCounts(c.lines.covered, c.lines.total),
        threshold: c.threshold,
      }])),
    } : {}),
  } : execution(v.passed, v.failed, v.skipped);
  return {
    schema_version: 1,
    repository: REPO,
    gate_id: key,
    scope: 'full',
    execution_scope: 'full',
    ...(typeof s.scope_digest === 'string' && /^[a-f0-9]{64}$/.test(s.scope_digest) ? { scope_digest: s.scope_digest } : {}),
    ...(typeof s.scope_summary === 'string' && s.scope_summary.length ? { scope_summary: s.scope_summary.slice(0, 200) } : {}),
    source_sha: s.source_sha,
    workflow_id: s.workflow_id,
    run_id: s.run_id,
    run_attempt: s.run_attempt,
    job_id: s.job_id,
    ...(positive(s.artifact_id) ? { artifact_id: s.artifact_id } : {}),
    measured_at: s.measured_at,
    outcome: s.outcome,
    completeness: 'complete',
    report_digest: s.report_digest,
    value,
  };
}

export function ancestor(a, b) {
  if (!SHA.test(a ?? '') || !SHA.test(b ?? '')) return false;
  try {
    execFileSync('git', ['merge-base', '--is-ancestor', a, b], { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
}

export function newer(a, b, isAncestor = ancestor) {
  if (!b) return true;
  if (a.source_sha !== b.source_sha) {
    if (isAncestor(b.source_sha, a.source_sha)) return true;
    if (isAncestor(a.source_sha, b.source_sha)) return false;
  }
  return Date.parse(a.measured_at) > Date.parse(b.measured_at) ||
    (a.measured_at === b.measured_at && (a.run_id > b.run_id || (a.run_id === b.run_id && a.run_attempt > b.run_attempt)));
}

function availabilityFor(sample, latestAttempt, candidateSlot, discovery) {
  if (sample) {
    return { state: 'available', reason: 'verified_sample' };
  }
  if (candidateSlot?.availability?.reason === 'not_applicable') {
    return { state: 'unavailable', reason: 'not_applicable' };
  }
  if (
    candidateSlot?.rejected_report === true ||
    candidateSlot?.availability?.reason === 'rejected_or_incomplete_report' ||
    latestAttempt !== null
  ) {
    return { state: 'unavailable', reason: 'rejected_or_incomplete_report' };
  }
  if (discovery === 'incomplete') {
    return { state: 'unavailable', reason: 'discovery_incomplete' };
  }
  return { state: 'unavailable', reason: 'no_sample' };
}

export function mergeHealth(previous, candidates, main, isAncestor = ancestor, options = {}) {
  const result = {};
  const generatedAt = options.generatedAt ?? null;
  const cadenceMap = options.cadenceHours ?? DEFAULT_CADENCE_HOURS;
  const applicabilityOf = options.applicabilityOf ??
    ((key, sample, targetSha) => evaluateApplicability(key, sample, targetSha, {
      sourceRepo: options.sourceRepo ?? null,
      maxDiffPaths: options.maxDiffPaths,
    }));

  for (const key of KEYS) {
    const old = previous?.[key]?.sample;
    const next = candidates?.[key]?.sample;
    const valid = (x) => validSample(x, key) && positive(x.workflow_id) && positive(x.job_id) && isAncestor(x.source_sha, main);
    let sample = valid(old) ? canonicalSample(old, key) : null;
    if (valid(next) && newer(next, sample, isAncestor)) sample = canonicalSample(next, key);

    const oldAttempt = previous?.[key]?.latest_attempt;
    const nextAttempt = candidates?.[key]?.latest_attempt;
    const validAttempt = (x) => x && SHA.test(x.source_sha ?? '') && isAncestor(x.source_sha, main) &&
      positive(x.run_id) && positive(x.run_attempt) && timestamp(x.measured_at) &&
      ['success', 'failure', 'cancelled', 'timed_out', 'skipped', 'neutral', 'action_required', 'startup_failure'].includes(x.outcome);
    let latest_attempt = validAttempt(oldAttempt) ? oldAttempt : null;
    if (validAttempt(nextAttempt) && newer(nextAttempt, latest_attempt, isAncestor)) latest_attempt = nextAttempt;
    if (latest_attempt) {
      latest_attempt = {
        source_sha: latest_attempt.source_sha,
        run_id: latest_attempt.run_id,
        run_attempt: latest_attempt.run_attempt,
        workflow_id: positive(latest_attempt.workflow_id) ? latest_attempt.workflow_id : null,
        job_id: positive(latest_attempt.job_id) ? latest_attempt.job_id : null,
        measured_at: latest_attempt.measured_at,
        outcome: latest_attempt.outcome,
      };
    }

    const discovery = candidates?.[key]?.discovery === 'complete' ? 'complete' : 'incomplete';
    const availability = availabilityFor(sample, latest_attempt, candidates?.[key], discovery);
    const revision = { relation: sample ? (sample.source_sha === main ? 'exact' : 'ancestor') : 'unavailable' };
    const applicability = applicabilityOf(key, sample, main);
    const age = evaluateAge(sample, generatedAt, key, cadenceMap);

    result[key] = {
      status: sample ? (sample.source_sha === main ? 'fresh' : 'stale') : 'unavailable',
      availability,
      revision,
      applicability,
      age,
      sample,
      latest_attempt,
      discovery,
    };
  }
  return result;
}

function makeStructuredFixture(dir, runningLines, targets) {
  mkdirSync(join(dir, 'targets'), { recursive: true });
  writeFileSync(join(dir, 'cargo-running.txt'), runningLines.join('\n') + '\n');
  targets.forEach((t, idx) => {
    const stem = join(dir, 'targets', `target-${String(idx).padStart(3, '0')}`);
    writeFileSync(
      `${stem}.meta`,
      `PACKAGE=${t.package}\nMANIFEST_DIR=${t.manifestDir ?? '/tmp/ws/' + t.package}\nEXECUTABLE=${t.executable}\nEXIT_CODE=${t.exitCode ?? 0}\n`,
    );
    writeFileSync(`${stem}.out`, t.stdout ?? '');
  });
}

function selfTest() {
  const tmp = mkdtempSync(join(tmpdir(), 'repo-health-selftest-'));
  try {
    // 1. Structured per-target Rust report fixtures (SC-01):
    const inv = {
      schema: 'nession.rust-test-route.v1',
      mode: 'integration',
      target_count: 2,
      targets: [
        { package: 'pkg-a', target: 'integration', kind: 'test', src_path: 'tests/integration.rs' },
        { package: 'pkg-b', target: 'integration', kind: 'test', src_path: 'tests/integration.rs' },
      ],
    };
    const okRow = 'test result: ok. 10 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.01s';
    const failRow = 'test result: FAILED. 9 passed; 1 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.01s';
    const nestedFilteredRow = 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 42 filtered out; finished in 0.00s';
    const running = [
      '     Running tests/integration.rs (/tmp/ws/target/debug/deps/integration-111111)',
      '     Running tests/integration.rs (/tmp/ws/target/debug/deps/integration-222222)',
    ];

    // 1a. Same target names in different packages + legitimate ignored tests
    const dOk = join(tmp, 'ok');
    makeStructuredFixture(dOk, running, [
      { package: 'pkg-a', executable: '/tmp/ws/target/debug/deps/integration-111111', exitCode: 0, stdout: okRow + '\n' },
      { package: 'pkg-b', executable: '/tmp/ws/target/debug/deps/integration-222222', exitCode: 0, stdout: okRow + '\n' },
    ]);
    assert.deepEqual(parseCargoStructuredReport(dOk, inv, 0).value, execution(20, 0, 4));

    // 1b. Nested filtered child output (reproduces 39/40/1 incident and names exact offender)
    const dNested = join(tmp, 'nested');
    makeStructuredFixture(dNested, running, [
      { package: 'pkg-a', executable: '/tmp/ws/target/debug/deps/integration-111111', exitCode: 0, stdout: nestedFilteredRow + '\n' + okRow + '\n' },
      { package: 'pkg-b', executable: '/tmp/ws/target/debug/deps/integration-222222', exitCode: 0, stdout: okRow + '\n' },
    ]);
    const nestedAnalysis = analyzeCargoStructuredReport(dNested, inv, 0);
    assert.equal(nestedAnalysis.ok, false);
    assert.equal(nestedAnalysis.diagnostic.reason, 'ambiguous_target_summary');
    assert.deepEqual(nestedAnalysis.diagnostic.ambiguous_targets, ['pkg-a:test:integration']);
    assert.deepEqual(nestedAnalysis.diagnostic.filtered_targets, ['pkg-a:test:integration']);

    // 1c. Duplicate target execution
    const dDup = join(tmp, 'dup');
    makeStructuredFixture(dDup, running, [
      { package: 'pkg-a', executable: '/tmp/ws/target/debug/deps/integration-111111', exitCode: 0, stdout: okRow + '\n' },
      { package: 'pkg-a', executable: '/tmp/ws/target/debug/deps/integration-111111', exitCode: 0, stdout: okRow + '\n' },
      { package: 'pkg-b', executable: '/tmp/ws/target/debug/deps/integration-222222', exitCode: 0, stdout: okRow + '\n' },
    ]);
    assert.equal(analyzeCargoStructuredReport(dDup, inv, 0).diagnostic.reason, 'duplicate_target_execution');

    // 1d. Missing target
    const dMissing = join(tmp, 'missing');
    makeStructuredFixture(dMissing, running, [
      { package: 'pkg-a', executable: '/tmp/ws/target/debug/deps/integration-111111', exitCode: 0, stdout: okRow + '\n' },
    ]);
    const missAnalysis = analyzeCargoStructuredReport(dMissing, inv, 0);
    assert.equal(missAnalysis.ok, false);
    assert.equal(missAnalysis.diagnostic.reason, 'missing_target_execution');
    assert.deepEqual(missAnalysis.diagnostic.missing_targets, ['pkg-b:test:integration']);

    // 1e. Cancellation / crashed target (0 summaries)
    const dCancel = join(tmp, 'cancel');
    makeStructuredFixture(dCancel, running, [
      { package: 'pkg-a', executable: '/tmp/ws/target/debug/deps/integration-111111', exitCode: 0, stdout: okRow + '\n' },
      { package: 'pkg-b', executable: '/tmp/ws/target/debug/deps/integration-222222', exitCode: 130, stdout: 'running 5 tests\n' },
    ]);
    const cancelAnalysis = analyzeCargoStructuredReport(dCancel, inv, 130);
    assert.equal(cancelAnalysis.ok, false);
    assert.equal(cancelAnalysis.diagnostic.reason, 'incomplete_target_execution');
    assert.deepEqual(cancelAnalysis.diagnostic.incomplete_targets, ['pkg-b:test:integration']);

    // 1f. Complete failed execution (valid observation)
    const dFail = join(tmp, 'fail');
    makeStructuredFixture(dFail, running, [
      { package: 'pkg-a', executable: '/tmp/ws/target/debug/deps/integration-111111', exitCode: 0, stdout: okRow + '\n' },
      { package: 'pkg-b', executable: '/tmp/ws/target/debug/deps/integration-222222', exitCode: 101, stdout: failRow + '\n' },
    ]);
    assert.deepEqual(parseCargoStructuredReport(dFail, inv, 101).value, execution(19, 1, 4));

    // 1g. Same-name lib + bin in unit route
    const unitInv = {
      schema: 'nession.rust-test-route.v1',
      mode: 'unit',
      target_count: 2,
      targets: [
        { package: 'pkg-a', target: 'pkg-a', kind: 'lib', src_path: 'src/lib.rs' },
        { package: 'pkg-a', target: 'pkg-a', kind: 'bin', src_path: 'src/main.rs' },
      ],
    };
    const dUnit = join(tmp, 'unit');
    makeStructuredFixture(dUnit, [
      '     Running unittests src/lib.rs (/tmp/ws/target/debug/deps/pkg_a-aaaa11)',
      '     Running unittests src/main.rs (/tmp/ws/target/debug/deps/pkg_a-bbbb22)',
    ], [
      { package: 'pkg-a', executable: '/tmp/ws/target/debug/deps/pkg_a-aaaa11', exitCode: 0, stdout: okRow + '\n' },
      { package: 'pkg-a', executable: '/tmp/ws/target/debug/deps/pkg_a-bbbb22', exitCode: 0, stdout: 'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n' },
    ]);
    assert.deepEqual(parseCargoStructuredReport(dUnit, unitInv, 0).value, execution(10, 0, 2));

    // 2. Vitest fixtures
    const web = { numTotalTests: 2, numPassedTests: 1, numFailedTests: 1, success: false, testResults: [{ assertionResults: [{}, {}] }] };
    assert.deepEqual(parseVitestReport(web, 1), execution(1, 1, 0));
    assert.throws(() => parseVitestReport({ ...web, testResults: [] }, 1));

    // 3. Mixed-SHA observed aggregates (SC-03 — exact incident numbers + edge cases)
    const shaA = 'a'.repeat(40);
    const shaB = 'b'.repeat(40);
    const shaC = 'c'.repeat(40);
    const mkSample = (key, source_sha, measured_at, run_id, value, extra = {}) => ({
      schema_version: 1,
      repository: REPO,
      gate_id: key,
      scope: 'full',
      source_sha,
      run_id,
      run_attempt: 1,
      workflow_id: 2,
      job_id: 3,
      measured_at,
      outcome: value.failed > 0 ? 'failure' : 'success',
      completeness: 'complete',
      report_digest: 'd'.repeat(64),
      value,
      ...extra,
    });
    const incidentHealth = {
      'rust-test-unit': { sample: mkSample('rust-test-unit', shaA, '2026-12-15T09:50:00Z', 1, execution(4228, 0, 0)) },
      'web-test-unit': { sample: mkSample('web-test-unit', shaB, '2026-12-15T08:00:00Z', 2, execution(2127, 0, 0)) },
      'rust-test-integration': { sample: null },
      'web-test-integration': { sample: mkSample('web-test-integration', shaB, '2026-12-15T08:05:00Z', 3, execution(2132, 0, 0)) },
      'e2e-playwright': { sample: mkSample('e2e-playwright', shaC, '2026-12-15T04:00:00Z', 4, execution(560, 0, 0)) },
    };
    const obs = aggregateObservedTests(incidentHealth);
    assert.equal(obs.unit.status, 'complete');
    assert.equal(obs.unit.mixed_revision, true);
    assert.equal(obs.unit.total, 6355);
    assert.equal(obs.unit.pass_rate, 1);
    assert.equal(obs.integration.status, 'partial');
    assert.equal(obs.integration.total, null);
    assert.equal(obs.integration.known_subtotal, 2132);
    assert.equal(obs.integration.pass_rate, null);
    assert.equal(obs.all.status, 'partial');
    assert.equal(obs.all.measured_domains, 4);
    assert.equal(obs.all.expected_domains, 5);
    assert.equal(obs.all.total, null);
    assert.equal(obs.all.known_subtotal, 9047);
    assert.equal(obs.all.pass_rate, null);
    assert.deepEqual(obs.all.missing_domains, ['rust-test-integration']);

    // Zero denominator (all skipped) -> pass_rate null, not 100%; incompatible scope excluded
    const edgeHealth = {
      'rust-test-unit': { sample: mkSample('rust-test-unit', shaA, '2026-12-15T09:00:00Z', 1, execution(0, 0, 5)) },
      'web-test-unit': { sample: mkSample('web-test-unit', shaB, '2026-12-15T09:00:00Z', 2, execution(0, 0, 3)) },
      'rust-test-integration': { sample: mkSample('rust-test-integration', shaA, '2026-12-15T09:00:00Z', 3, execution(10, 0, 0), { scope: 'selected' }) },
      'web-test-integration': { sample: mkSample('web-test-integration', shaB, '2026-12-15T09:00:00Z', 4, execution(10, 2, 1)) },
    };
    const edgeObs = aggregateObservedTests(edgeHealth);
    assert.equal(edgeObs.unit.status, 'complete');
    assert.equal(edgeObs.unit.total, 8);
    assert.equal(edgeObs.unit.skipped, 8);
    assert.equal(edgeObs.unit.pass_rate, null);
    assert.equal(edgeObs.integration.status, 'partial');
    assert.deepEqual(edgeObs.integration.missing_domains, ['rust-test-integration']);

    // 4. Applicability + age independence fixtures on a real disposable Git repo (SC-04)
    const repo = join(tmp, 'git-app');
    mkdirSync(join(repo, 'gates/checks'), { recursive: true });
    mkdirSync(join(repo, 'gates/suites'), { recursive: true });
    mkdirSync(join(repo, 'crates/foo/src'), { recursive: true });
    mkdirSync(join(repo, 'docs'), { recursive: true });
    const git = (args) => execFileSync('git', ['-C', repo, ...args], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...process.env, GIT_TERMINAL_PROMPT: '0', GIT_NO_REPLACE_OBJECTS: '1' },
    }).trim();
    git(['init', '-q', '-b', 'main']);
    git(['config', 'user.name', 'Test']);
    git(['config', 'user.email', 'test@example.com']);
    const gateFile = (id, mode, inputs) =>
      `#!/usr/bin/env bash\nset -euo pipefail\nGATE_DIR="$(cd "$(dirname "\${BASH_SOURCE[0]}")" && pwd -P)"\nsource "\${GATE_DIR}/../lib/common.sh"\nGATE_ID='${id}'\nGATE_NAME='${id}'\nGATE_COMMAND='x'\nGATE_SUCCESS='ok'\nGATE_FAILURE='no'\nGATE_REPAIR='fix'\nGATE_OWNER='o'\nGATE_MATCH_MODE='${mode}'\nGATE_INPUTS=(${inputs})\nGATE_REQUIRES=('node')\ngate_check() {\n  :\n}\ngate_main "$@"\n`;
    writeFileSync(join(repo, 'gates/checks/rust-test-unit.sh'),
      gateFile('rust-test-unit', 'strict', "'crates/**/*.rs' 'Cargo.lock'"), { mode: 0o755 });
    writeFileSync(join(repo, 'gates/checks/web-coverage.sh'),
      gateFile('web-coverage', 'loose', "'web/**'"), { mode: 0o755 });
    writeFileSync(join(repo, 'gates/suites/quality-rust.gates'), 'rust-test-unit\n');
    writeFileSync(join(repo, 'crates/foo/src/lib.rs'), 'pub fn a() {}\n');
    writeFileSync(join(repo, 'docs/guide.md'), '# Guide\n');
    git(['add', '.']);
    git(['commit', '-q', '-m', 'base']);
    const cBase = git(['rev-parse', 'HEAD']);

    // Doc-only change: excluded by strict rust-test-unit -> unchanged; loose web-coverage -> unknown
    writeFileSync(join(repo, 'docs/guide.md'), '# Guide v2\n');
    git(['commit', '-q', '-am', 'docs only']);
    const cDocs = git(['rev-parse', 'HEAD']);

    // Relevant Rust source change
    writeFileSync(join(repo, 'crates/foo/src/lib.rs'), 'pub fn b() {}\n');
    git(['commit', '-q', '-am', 'rust change']);
    const cRust = git(['rev-parse', 'HEAD']);

    // Rename/deletion of matching input
    git(['mv', 'crates/foo/src/lib.rs', 'crates/foo/src/renamed.rs']);
    git(['commit', '-q', '-m', 'rename rust file']);
    const cRename = git(['rev-parse', 'HEAD']);

    // Contract change on rust-test-unit
    writeFileSync(join(repo, 'gates/checks/rust-test-unit.sh'),
      gateFile('rust-test-unit', 'strict', "'crates/**/*.rs' 'Cargo.lock' 'Cargo.toml'"), { mode: 0o755 });
    git(['commit', '-q', '-am', 'contract change']);
    const cContract = git(['rev-parse', 'HEAD']);

    const baseRustSample = mkSample('rust-test-unit', cBase, '2026-12-10T00:00:00Z', 1, execution(9, 0, 1));
    const baseWebCovSample = {
      ...baseRustSample,
      gate_id: 'web-coverage',
      value: { lines: lineCounts(80, 100), definition: 'e'.repeat(64) },
    };
    const baseE2eSample = mkSample('e2e-playwright', cBase, '2026-12-10T00:00:00Z', 2, execution(10, 0, 0));

    assert.deepEqual(evaluateApplicability('rust-test-unit', baseRustSample, cBase, { sourceRepo: repo }),
      { state: 'current', reason: 'exact_sha' });
    assert.deepEqual(evaluateApplicability('rust-test-unit', baseRustSample, cDocs, { sourceRepo: repo }),
      { state: 'unchanged', reason: 'inputs_unchanged' });
    assert.deepEqual(evaluateApplicability('web-coverage', baseWebCovSample, cDocs, { sourceRepo: repo }),
      { state: 'unknown', reason: 'loose_or_always_uncertain' });
    assert.deepEqual(evaluateApplicability('rust-test-unit', baseRustSample, cRust, { sourceRepo: repo }),
      { state: 'changed', reason: 'inputs_changed' });
    assert.deepEqual(evaluateApplicability('rust-test-unit', mkSample('rust-test-unit', cRust, '2026-12-10T00:00:00Z', 1, execution(9, 0, 1)), cRename, { sourceRepo: repo }),
      { state: 'changed', reason: 'inputs_changed' });
    assert.deepEqual(evaluateApplicability('rust-test-unit', baseRustSample, cContract, { sourceRepo: repo }),
      { state: 'changed', reason: 'contract_changed' });
    assert.deepEqual(evaluateApplicability('rust-test-unit', baseRustSample, cDocs, { sourceRepo: repo, maxDiffPaths: 0 }),
      { state: 'unknown', reason: 'diff_budget_exceeded' });
    assert.deepEqual(evaluateApplicability('rust-test-unit', baseRustSample, cDocs, { sourceRepo: null }),
      { state: 'unknown', reason: 'missing_tree' });
    assert.deepEqual(evaluateApplicability('e2e-playwright', baseE2eSample, cDocs, { sourceRepo: repo }),
      { state: 'unchanged', reason: 'inputs_unchanged' });
    assert.deepEqual(evaluateApplicability('e2e-playwright', baseE2eSample, cRust, { sourceRepo: repo }),
      { state: 'changed', reason: 'inputs_changed' });
    assert.deepEqual(evaluateApplicability('rust-test-unit',
      { ...baseRustSample, scope: 'scoped', execution_scope: 'scoped' }, cBase, { sourceRepo: repo }),
      { state: 'unavailable', reason: 'no_sample' });
    assert.deepEqual(evaluateApplicability('rust-test-unit',
      { ...baseRustSample, execution_scope: 'scoped' }, cBase, { sourceRepo: repo }),
      { state: 'unavailable', reason: 'no_sample' });

    // Age is independent of applicability: doc-only change is `unchanged` yet overdue after 48h!
    const mergedDocs = mergeHealth(
      { 'rust-test-unit': { sample: baseRustSample } },
      {},
      cDocs,
      (x, y) => x === y || (x === cBase && y === cDocs),
      { sourceRepo: repo, generatedAt: '2026-12-12T00:00:00Z' },
    );
    assert.equal(mergedDocs['rust-test-unit'].status, 'stale');
    assert.equal(mergedDocs['rust-test-unit'].applicability.state, 'unchanged');
    assert.equal(mergedDocs['rust-test-unit'].age.hours, 48);
    assert.equal(mergedDocs['rust-test-unit'].age.overdue, true);

    // Monotonic merge + provenance sanitization
    const isAncestor = (x, y) => x === y || (x === shaA && y === shaB);
    const sample = mkSample('rust-test-unit', shaA, '2026-12-07T00:00:00Z', 1, execution(9, 0, 1));
    const old = { 'rust-test-unit': { sample } };
    assert.equal(mergeHealth(old, {}, shaB, isAncestor)['rust-test-unit'].status, 'stale');
    assert.equal(mergeHealth(old, {}, shaA, isAncestor)['rust-test-unit'].status, 'fresh');
    assert.equal(mergeHealth({}, {}, shaB, isAncestor)['e2e-playwright'].status, 'unavailable');
    assert.equal(mergeHealth({}, {}, shaB, isAncestor)['e2e-playwright'].availability.reason, 'discovery_incomplete');
    assert.equal(mergeHealth(old, { 'rust-test-unit': { sample: { ...sample, source_sha: shaB, run_id: 2 } } }, shaB, isAncestor)['rust-test-unit'].status, 'fresh');
    assert.equal(mergeHealth(old, { 'rust-test-unit': { sample: { ...sample, repository: 'foreign/repo' } } }, shaB, isAncestor)['rust-test-unit'].sample.run_id, 1);
    assert.equal(mergeHealth(old, { 'rust-test-unit': { sample: { ...sample, source_sha: 'f'.repeat(40) } } }, shaB, isAncestor)['rust-test-unit'].sample.source_sha, shaA);
    assert.equal(mergeHealth({}, { 'rust-test-unit': { sample: { ...sample, secret: 'do not publish' } } }, shaA, isAncestor)['rust-test-unit'].sample.secret, undefined);

    // Scoped samples must NEVER pass validSample or overwrite full baselines (#5777 SC-01)
    const scopedSample = {
      ...sample,
      source_sha: shaB,
      run_id: 99,
      scope: 'scoped',
      execution_scope: 'scoped',
      scope_digest: 'e'.repeat(64),
      scope_summary: 'packages:nession-cli',
      value: execution(2, 0, 0),
    };
    assert.equal(validSample(scopedSample, 'rust-test-unit'), false);
    assert.equal(validSample({ ...sample, execution_scope: 'scoped' }, 'rust-test-unit'), false);
    const afterScoped = mergeHealth(old, { 'rust-test-unit': { sample: scopedSample } }, shaB, isAncestor);
    assert.equal(afterScoped['rust-test-unit'].sample.run_id, 1);
    assert.equal(afterScoped['rust-test-unit'].sample.value.total, 10);
    assert.equal(afterScoped['rust-test-unit'].sample.execution_scope, 'full');

    console.log('Repository health report and latest snapshot self-tests passed');
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  if (process.argv[2] === '--self-test') selfTest();
  else if (process.argv[2] === 'emit') {
    const [key, report, inventory, rc, out] = process.argv.slice(3);
    emit(key, report, inventory, Number(rc), out);
  } else {
    throw Error('usage: collect-repo-health.mjs --self-test | emit GATE REPORT INVENTORY EXIT OUTPUT');
  }
}
