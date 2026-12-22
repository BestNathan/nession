import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { canonicalJson, payloadDigest } from './snapshot.mjs';
import { dayWindow } from './history.mjs';
import { SEMANTIC_IDENTITY, SEMANTIC_VERSION } from './semantic.mjs';
import { SEMANTIC_SERIES } from './series.mjs';
import {
  ANALYTICS_SUMMARY_SCHEMA_VERSION,
  buildAnalyticsSummaryFromRecords,
  loadAnalyticsSummaryFromStore,
  selectPreferredAnalyticsSummary,
  unavailableAnalyticsSummary,
  validateAnalyticsSummary,
} from './summary.mjs';
import {
  buildStagedProjection,
  refreshAnalyticsProjection,
  renderSvg,
} from '../generate-repo-metrics.mjs';
import { loadRepositoryAnalyticsSummary } from '../../pages/scripts/repository-analytics.mjs';
import { makeProjection, validateProjection } from '../../pages/scripts/project.mjs';

const SHA_A = 'a'.repeat(40);
const SHA_B = 'b'.repeat(40);
const FIXTURE_2026_12_21_SHA = 'fa97dcc4815d749113fe141e51188a4853f4ae53';

function makeDailyRecord({
  date,
  commit = SHA_A,
  series = SEMANTIC_SERIES,
  semanticIdentity = SEMANTIC_IDENTITY,
  groups,
  regularFiles = 10,
  trackedEntries = 10,
  directories = 3,
  diagnostics = { parse_error: 0, parser_unavailable: 0, unclassified_lines: 0 },
  qualityStatus = 'partial',
}) {
  const sumField = (field) => groups.reduce((n, g) => n + g[field], 0);
  const total = {
    physical: sumField('physical'),
    code: sumField('code'),
    comment_only: sumField('comment_only'),
    blank: sumField('blank'),
    unknown: sumField('unknown'),
    inline_comment: sumField('inline_comment'),
  };
  const unclassifiedPhysical = groups
    .filter((g) => g.purpose === 'unclassified')
    .reduce((n, g) => n + g.physical, 0);
  const fullDiagnostics = { ...diagnostics, unclassified_lines: unclassifiedPhysical };
  const fileGroups = groups.map((g, idx) => ({
    language: g.language,
    content_kind: g.content_kind,
    origin: g.origin,
    module: g.module,
    purpose: g.purpose,
    text_files: idx === 0 ? Math.max(1, regularFiles - (groups.length - 1)) : 1,
  }));
  const textFiles = fileGroups.reduce((n, g) => n + g.text_files, 0);
  const symlinks = Math.max(0, trackedEntries - regularFiles);
  const binaryFiles = Math.max(0, regularFiles - textFiles);
  const payload = {
    schema_version: 1,
    series,
    date,
    timezone: 'Asia/Shanghai',
    cutoff: new Date(dayWindow(date).end).toISOString(),
    provenance: 'reconstructed',
    reconstruction_algorithm: 'first-parent-committer-prefix-v1',
    semantic_identity: semanticIdentity,
    source: { commit, tree: commit, baseline: null },
    stock: {
      tracked_entries: trackedEntries,
      regular_files: regularFiles,
      blob_bytes: Math.max(1, total.physical * 20),
      directories,
      physical_lines: total.physical,
      blank_lines: total.blank,
      by_kind: {
        text: textFiles,
        binary: binaryFiles,
        unknown: 0,
        symlink: symlinks,
        gitlink: 0,
        lfs_pointer: 0,
      },
      by_extension: [
        {
          category: 'extension',
          extension: '.rs',
          entries: trackedEntries,
          text_files: textFiles,
          blob_bytes: Math.max(1, total.physical * 20),
          physical_lines: total.physical,
          blank_lines: total.blank,
        },
      ],
      semantic: {
        version: SEMANTIC_VERSION,
        total,
        groups,
        file_groups: fileGroups,
        diagnostics: fullDiagnostics,
      },
    },
    delta: null,
    flow: {
      commits: 1,
      additions: 10,
      deletions: 2,
      binary_or_nontext_changes: 0,
      rename_records: 0,
      changed_file_records: 1,
      churn: 12,
      net: 8,
      semantics: 'git-first-parent-physical-numstat-v1',
      semantic: {
        semantics: 'git-first-parent-semantic-line-map-v1',
        additions: { physical: 0, code: 0, comment_only: 0, blank: 0, unknown: 0, inline_comment: 0 },
        deletions: { physical: 0, code: 0, comment_only: 0, blank: 0, unknown: 0, inline_comment: 0 },
        groups: [],
        nontext_changes: 0,
        reclassified_lines: 0,
      },
    },
    quality: {
      status: qualityStatus,
      inventory: 'measured',
      language: 'partial',
      purpose: 'partial',
      reason: 'semantic_coverage_and_flow_incomplete',
    },
  };
  const record = { payload, sha256: payloadDigest(payload) };
  const path = `repository/daily/${date.replaceAll('-', '/')}/${series}.json`;
  return { path, record, bytes: Buffer.from(canonicalJson(record) + '\n', 'utf8') };
}

function makeFixture20261221() {
  return makeDailyRecord({
    date: '2026-12-21',
    commit: FIXTURE_2026_12_21_SHA,
    regularFiles: 6675,
    trackedEntries: 6687,
    directories: 2229,
    diagnostics: { parse_error: 18, parser_unavailable: 1671, unclassified_lines: 0 },
    groups: [
      { language: 'Rust', content_kind: 'source', origin: 'authored', module: 'crates/nession-server', purpose: 'product', physical: 260000, code: 193638, comment_only: 36362, blank: 30000, unknown: 0, inline_comment: 200 },
      { language: 'Rust', content_kind: 'source', origin: 'authored', module: 'crates/nession-server', purpose: 'test', physical: 230000, code: 194759, comment_only: 20241, blank: 15000, unknown: 0, inline_comment: 100 },
      { language: 'JavaScript', content_kind: 'source', origin: 'authored', module: 'scripts', purpose: 'automation', physical: 60000, code: 49076, comment_only: 5924, blank: 5000, unknown: 0, inline_comment: 50 },
      { language: 'JavaScript', content_kind: 'source', origin: 'authored', module: 'gates', purpose: 'gate', physical: 20000, code: 15425, comment_only: 2575, blank: 2000, unknown: 0, inline_comment: 20 },
      { language: 'JavaScript', content_kind: 'source', origin: 'authored', module: 'deploy', purpose: 'deployment', physical: 15000, code: 10548, comment_only: 2452, blank: 2000, unknown: 0, inline_comment: 10 },
      { language: 'JavaScript', content_kind: 'source', origin: 'authored', module: 'pages', purpose: 'pages', physical: 12000, code: 8937, comment_only: 1563, blank: 1500, unknown: 0, inline_comment: 10 },
      { language: 'JavaScript', content_kind: 'source', origin: 'authored', module: 'scripts', purpose: 'tooling', physical: 7000, code: 5195, comment_only: 805, blank: 1000, unknown: 0, inline_comment: 10 },
      { language: 'JavaScript', content_kind: 'source', origin: 'authored', module: 'e2e', purpose: 'test', physical: 215000, code: 189227, comment_only: 15773, blank: 10000, unknown: 0, inline_comment: 100 },
      { language: 'TypeScript', content_kind: 'source', origin: 'authored', module: 'web', purpose: 'product', physical: 100000, code: 60000, comment_only: 25000, blank: 15000, unknown: 0, inline_comment: 100 },
      { language: 'TypeScript', content_kind: 'source', origin: 'generated', module: 'web', purpose: 'product', physical: 8029, code: 6029, comment_only: 1000, blank: 1000, unknown: 0, inline_comment: 0 },
      { language: 'TypeScript', content_kind: 'source', origin: 'authored', module: 'web', purpose: 'unclassified', physical: 82216, code: 69216, comment_only: 8000, blank: 5000, unknown: 0, inline_comment: 100 },
      { language: 'TSX', content_kind: 'source', origin: 'authored', module: 'web', purpose: 'product', physical: 65000, code: 53971, comment_only: 6029, blank: 5000, unknown: 0, inline_comment: 80 },
      { language: 'TSX', content_kind: 'source', origin: 'authored', module: 'web', purpose: 'test', physical: 30000, code: 24827, comment_only: 2673, blank: 2500, unknown: 0, inline_comment: 20 },
      { language: 'TSX', content_kind: 'source', origin: 'authored', module: 'web', purpose: 'unclassified', physical: 8605, code: 5605, comment_only: 1500, blank: 1500, unknown: 0, inline_comment: 10 },
      { language: 'Shell', content_kind: 'source', origin: 'authored', module: 'scripts', purpose: 'unclassified', physical: 18759, code: 12759, comment_only: 4000, blank: 2000, unknown: 0, inline_comment: 21 },
      { language: 'Markdown', content_kind: 'documentation', origin: 'authored', module: 'docs', purpose: 'knowledge', physical: 247122, code: 0, comment_only: 1655, blank: 6042, unknown: 239425, inline_comment: 0 },
    ],
  });
}

function makeBaseMetrics(analytics) {
  return {
    schema_version: 4,
    repository_name: 'BestNathan/nession',
    branch: 'main',
    commit_sha: SHA_B,
    generated_at: '2026-12-22T04:00:00.000Z',
    health: {},
    repository: {
      source: { loc: 999999, files: 1234 },
      tests: {
        total: 312,
        unit: { total: 220 },
        integration: { total: 64 },
        e2e: { total: 28 },
      },
      execution: {
        unit: { pass_rate: 1 },
        integration: { pass_rate: 0.99 },
        e2e: { pass_rate: 0.97 },
      },
      coverage: {
        rust: { lines: { rate: 0.84 } },
        web: { lines: { rate: 0.88 } },
      },
      protocols: {
        units: { total: 58, server: 21, agent: 29, other: 8 },
      },
      ...(analytics ? { analytics } : {}),
    },
    efficiency: {
      source_churn: { additions: 500, deletions: 300 },
      source_churn_30d: { additions: 1800, deletions: 1200 },
      commits: { total: 1000, last_7d: 50, last_30d: 210 },
      issues: { open: 20, created_7d: 10, closed_7d: 8, created_30d: 42, closed_30d: 36 },
      pull_requests: { open: 2, created_7d: 30, merged_7d: 28, created_30d: 112, merged_30d: 105 },
      workflow_runs: { total: 3000, last_7d: 400, last_30d: 1500 },
    },
  };
}

function relativeLuminance(hex) {
  const raw = hex.replace('#', '');
  const [r, g, b] = [0, 2, 4]
    .map((i) => parseInt(raw.slice(i, i + 2), 16) / 255)
    .map((c) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrastRatio(fg, bg) {
  const l1 = relativeLuminance(fg);
  const l2 = relativeLuminance(bg);
  return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
}

test('SC-01: reconciles canonical 2026-12-21 fixture and enforces partition, purpose, origin, and language invariants', () => {
  const entry = makeFixture20261221();
  const summary = buildAnalyticsSummaryFromRecords([entry], {
    now: Date.parse('2026-12-22T04:00:00Z'),
  });

  assert.equal(summary.schema_version, ANALYTICS_SUMMARY_SCHEMA_VERSION);
  assert.equal(summary.status, 'available');
  assert.equal(summary.series, 'semantic-history-preview-v2');
  assert.equal(summary.snapshot_date, '2026-12-21');
  assert.equal(summary.source_sha, FIXTURE_2026_12_21_SHA);
  assert.equal(summary.freshness.state, 'fresh');
  assert.equal(summary.quality.status, 'partial');
  assert.deepEqual(summary.inventory, {
    physical_lines: 1378731,
    tracked_entries: 6687,
    regular_files: 6675,
    directories: 2229,
  });
  assert.deepEqual(summary.lines, {
    physical: 1378731,
    code: 899212,
    comment_only: 135552,
    blank: 104542,
    unknown: 239425,
    inline_comment: 831,
  });
  assert.equal(summary.purpose.product, 313638);
  assert.equal(summary.purpose.test, 408813);
  assert.equal(summary.purpose.engineering, 89181);
  assert.equal(summary.purpose.unclassified, 87580);
  assert.equal(summary.purpose.other_total, 0);
  assert.equal(summary.origin.authored, 893183);
  assert.equal(summary.origin.generated, 6029);
  assert.deepEqual(
    summary.language.display.map((d) => [d.label, d.code]),
    [
      ['Rust', 388397],
      ['JS', 278408],
      ['TS+TSX', 219648],
      ['Shell', 12759],
    ],
  );
  assert.equal(summary.diagnostics.parse_error, 18);
  assert.equal(summary.diagnostics.parser_unavailable, 1671);
  assert.equal(summary.ratios.test_to_product, 1.3035);
});

test('SC-01: preserves nonzero extra purpose categories and nonzero Other language explicitly', () => {
  const entry = makeDailyRecord({
    date: '2026-12-21',
    groups: [
      { language: 'Rust', content_kind: 'source', origin: 'authored', module: 'crates/nession-server', purpose: 'product', physical: 100, code: 80, comment_only: 10, blank: 10, unknown: 0, inline_comment: 5 },
      { language: 'Python', content_kind: 'source', origin: 'authored', module: 'docs', purpose: 'knowledge', physical: 25, code: 20, comment_only: 2, blank: 3, unknown: 0, inline_comment: 1 },
    ],
  });
  const summary = buildAnalyticsSummaryFromRecords([entry], {
    now: Date.parse('2026-12-22T04:00:00Z'),
  });
  assert.equal(summary.purpose.other_total, 20);
  assert.deepEqual(summary.purpose.other, [{ name: 'knowledge', code: 20, share: 0.2 }]);
  assert.ok(summary.language.display.some((d) => d.label === 'Other' && d.code === 20));
});

test('SC-02 & SC-03: renders deterministic dark/light SVGs with all metrics, escaped text, WCAG AA contrast, and no clipping', () => {
  const entry = makeFixture20261221();
  const summary = buildAnalyticsSummaryFromRecords([entry], {
    now: Date.parse('2026-12-22T04:00:00Z'),
  });
  const metrics = makeBaseMetrics(summary);

  for (const theme of ['dark', 'light']) {
    const svg1 = renderSvg(metrics, theme);
    const svg2 = renderSvg(metrics, theme);
    assert.equal(svg1, svg2, `${theme} SVG must be deterministic`);
    assert.ok(!svg1.includes('<script'), 'no external or inline scripts allowed');
    for (const expected of [
      'CODEBASE ANALYTICS (V2)',
      'partial · 239,425 unknown',
      'closed day 2026-12-21 · fa97dcc · semantic-history-preview-v2',
      '1,378,731',
      '6,675 regular · 6,687 tracked',
      '899,212',
      '313,638',
      '408,813',
      '1.30x',
      'SLOC size ratio (not coverage)',
      'PURPOSE · RECOGNIZED SLOC',
      'LANGUAGES · RECOGNIZED SLOC',
      '30D STOCK TREND',
      'Rust',
      'JS',
      'TS+TSX',
      'Shell',
      'Gen 6,029 (0.7%, orthogonal)',
      'REPOSITORY METRICS',
      'ENGINEERING EFFICIENCY',
      'SOURCES',
    ]) {
      assert.ok(svg1.includes(expected), `${theme} SVG missing: ${expected}`);
    }
    // Never show Other language row when Other == 0.
    assert.ok(!svg1.includes('>Other<'), `${theme} SVG should omit zero Other language row`);
    // Verify text coordinates stay within viewBox bounds (0..1180 x 0..608).
    for (const match of svg1.matchAll(/<text\b[^>]*x="([^"]+)"[^>]*y="([^"]+)"/g)) {
      const x = Number(match[1]);
      const y = Number(match[2]);
      assert.ok(x >= 0 && x <= 1180, `${theme} text x=${x} out of viewBox bounds`);
      assert.ok(y >= 0 && y <= 608, `${theme} text y=${y} out of viewBox bounds`);
    }
  }

  // Verify WCAG AA contrast (>= 4.5:1) for all dark and light card text colors.
  const darkPairs = [
    ['#e6edf3', '#161b22'],
    ['#8b949e', '#161b22'],
    ['#58a6ff', '#161b22'],
    ['#3fb950', '#161b22'],
    ['#d29922', '#161b22'],
    ['#bc8cff', '#161b22'],
  ];
  const lightPairs = [
    ['#1f2328', '#f6f8fa'],
    ['#57606a', '#f6f8fa'],
    ['#0969da', '#f6f8fa'],
    ['#1a7f37', '#f6f8fa'],
    ['#9a6700', '#f6f8fa'],
    ['#8250df', '#f6f8fa'],
  ];
  for (const [fg, bg] of [...darkPairs, ...lightPairs]) {
    assert.ok(
      contrastRatio(fg, bg) >= 4.5,
      `contrast ratio ${fg} on ${bg} (${contrastRatio(fg, bg).toFixed(2)}) below WCAG AA 4.5`,
    );
  }
});

test('SC-04: handles stale, unavailable, malformed input, missing dates, series/identity change, and zero denominator', () => {
  // 1. Stale snapshot (>36h after cutoff / >=2 days behind expected closed day).
  const oldEntry = makeFixture20261221();
  const stale = buildAnalyticsSummaryFromRecords([oldEntry], {
    now: Date.parse('2026-12-24T04:00:00Z'),
  });
  assert.equal(stale.status, 'stale');
  assert.equal(stale.freshness.state, 'stale');
  assert.equal(stale.freshness.lag_days, 2);
  const staleSvg = renderSvg(makeBaseMetrics(stale), 'dark');
  assert.ok(staleSvg.includes('stale (2026-12-21)'));

  // 2. Unavailable when no closed-day record exists (e.g. only unclosed future day).
  const futureEntry = makeDailyRecord({
    date: '2026-12-22',
    groups: [
      { language: 'Rust', content_kind: 'source', origin: 'authored', module: 'crates/nession-server', purpose: 'product', physical: 10, code: 8, comment_only: 1, blank: 1, unknown: 0, inline_comment: 0 },
    ],
  });
  const unavail = buildAnalyticsSummaryFromRecords([futureEntry], {
    now: Date.parse('2026-12-22T04:00:00Z'),
  });
  assert.equal(unavail.status, 'unavailable');
  assert.equal(unavail.inventory, null);
  const unavailSvg = renderSvg(makeBaseMetrics(unavail), 'light');
  const unavailAnalyticsSection = unavailSvg.slice(unavailSvg.indexOf('CODEBASE ANALYTICS (V2)'));
  assert.ok(unavailAnalyticsSection.includes('no valid closed-day V2 snapshot'));
  assert.ok(!unavailAnalyticsSection.includes('999,999'), 'legacy LOC must never be substituted for V2 analytics');

  // 2b. Incompatible series/semantic_identity in history breaks comparability (deltas => N/A).
  const compatLatest = makeDailyRecord({
    date: '2026-12-21',
    groups: [{ language: 'Rust', content_kind: 'source', origin: 'authored', module: 'crates/nession-server', purpose: 'product', physical: 200, code: 160, comment_only: 20, blank: 20, unknown: 0, inline_comment: 0 }],
  });
  const oldIdentity = makeDailyRecord({
    date: '2026-12-14',
    series: 'inventory-history-preview-v1',
    groups: [{ language: 'Rust', content_kind: 'source', origin: 'authored', module: 'crates/nession-server', purpose: 'product', physical: 150, code: 120, comment_only: 15, blank: 15, unknown: 0, inline_comment: 0 }],
  });
  // Inventory series record is ignored by semantic V2 summary so 7d delta is non-comparable.
  const inventoryOnlyPayload = {
    schema_version: 1,
    series: 'inventory-history-preview-v1',
    date: '2026-12-14',
    timezone: 'Asia/Shanghai',
    cutoff: new Date(dayWindow('2026-12-14').end).toISOString(),
    provenance: 'reconstructed',
    reconstruction_algorithm: 'first-parent-committer-prefix-v1',
    source: { commit: SHA_A, tree: SHA_A, baseline: null },
    stock: {
      tracked_entries: 1,
      regular_files: 1,
      blob_bytes: 20,
      directories: 0,
      physical_lines: 10,
      blank_lines: 0,
      by_kind: { text: 1, binary: 0, unknown: 0, symlink: 0, gitlink: 0, lfs_pointer: 0 },
      by_extension: [{ category: 'extension', extension: '.rs', entries: 1, text_files: 1, blob_bytes: 20, physical_lines: 10, blank_lines: 0 }],
    },
    delta: null,
    flow: { commits: 1, additions: 1, deletions: 0, binary_or_nontext_changes: 0, rename_records: 0, changed_file_records: 1, churn: 1, net: 1, semantics: 'git-first-parent-physical-numstat-v1' },
    quality: { status: 'partial', inventory: 'measured', language: 'unavailable', purpose: 'unavailable', reason: 'semantic_analysis_not_implemented' },
  };
  const invEntry = {
    path: 'repository/daily/2026/12/14/inventory-history-preview-v1.json',
    bytes: Buffer.from(canonicalJson({ payload: inventoryOnlyPayload, sha256: payloadDigest(inventoryOnlyPayload) }) + '\n', 'utf8'),
  };
  const seriesChanged = buildAnalyticsSummaryFromRecords([invEntry, compatLatest], {
    now: Date.parse('2026-12-22T04:00:00Z'),
  });
  assert.equal(seriesChanged.history.deltas.d7.comparable, false);
  assert.equal(seriesChanged.history.deltas.d7.recognized_sloc, null);
  void oldIdentity;

  // 3. Malformed record fails closed (never overwrites valid published assets).
  const tampered = { ...oldEntry, bytes: Buffer.from(oldEntry.bytes.toString('utf8').replace('899212', '899213')) };
  assert.throws(
    () => buildAnalyticsSummaryFromRecords([tampered], { now: Date.parse('2026-12-22T04:00:00Z') }),
    /digest mismatch|noncanonical|partition/,
  );

  // 4. Missing dates break polyline segments (multiple M commands) and non-comparable 7d/30d deltas => N/A.
  const day1 = makeDailyRecord({
    date: '2026-12-10',
    groups: [{ language: 'Rust', content_kind: 'source', origin: 'authored', module: 'crates/nession-server', purpose: 'product', physical: 100, code: 80, comment_only: 10, blank: 10, unknown: 0, inline_comment: 0 }],
  });
  const day2 = makeDailyRecord({
    date: '2026-12-11',
    groups: [{ language: 'Rust', content_kind: 'source', origin: 'authored', module: 'crates/nession-server', purpose: 'product', physical: 110, code: 90, comment_only: 10, blank: 10, unknown: 0, inline_comment: 0 }],
  });
  // Gap on 2026-12-12..2026-12-19
  const day3 = makeDailyRecord({
    date: '2026-12-20',
    groups: [{ language: 'Rust', content_kind: 'source', origin: 'authored', module: 'crates/nession-server', purpose: 'product', physical: 120, code: 100, comment_only: 10, blank: 10, unknown: 0, inline_comment: 0 }],
  });
  const day4 = makeDailyRecord({
    date: '2026-12-21',
    groups: [{ language: 'Rust', content_kind: 'source', origin: 'authored', module: 'crates/nession-server', purpose: 'product', physical: 130, code: 110, comment_only: 10, blank: 10, unknown: 0, inline_comment: 0 }],
  });
  const gapped = buildAnalyticsSummaryFromRecords([day1, day2, day3, day4], {
    now: Date.parse('2026-12-22T04:00:00Z'),
  });
  assert.equal(gapped.history.days.length, 30);
  assert.equal(gapped.history.days.filter((d) => d.status === 'missing').length, 26);
  assert.equal(gapped.history.deltas.d7.comparable, false);
  assert.equal(gapped.history.deltas.d7.recognized_sloc, null);
  assert.equal(gapped.history.deltas.d30.comparable, false);
  const gappedSvg = renderSvg(makeBaseMetrics(gapped), 'dark');
  assert.ok(gappedSvg.includes('gaps break line'));
  assert.ok(gappedSvg.includes('stock Δ7d N/A · Δ30d N/A'));
  // Every plotted series path must have 2 disconnected segments (two 'M' commands).
  const paths = [...gappedSvg.matchAll(/<path d="([^"]+)"/g)].map((m) => m[1]);
  assert.equal(paths.length, 3);
  for (const d of paths) {
    assert.equal((d.match(/M/g) ?? []).length, 2, 'missing dates must break line into separate M segments');
  }

  // 5. Zero denominator (code == 0 and product == 0) => shares and ratio are null / N/A.
  const zeroCode = makeDailyRecord({
    date: '2026-12-21',
    groups: [
      { language: 'Markdown', content_kind: 'documentation', origin: 'authored', module: 'docs', purpose: 'knowledge', physical: 50, code: 0, comment_only: 0, blank: 10, unknown: 40, inline_comment: 0 },
    ],
  });
  const zeroSummary = buildAnalyticsSummaryFromRecords([zeroCode], {
    now: Date.parse('2026-12-22T04:00:00Z'),
  });
  assert.equal(zeroSummary.ratios.test_to_product, null);
  assert.equal(zeroSummary.language.display[0].share, null);
  const zeroSvg = renderSvg(makeBaseMetrics(zeroSummary), 'light');
  assert.ok(zeroSvg.includes('>N/A<'));
});

test('SC-04 & SC-06: concurrent health + analytics CAS writers and analytics-only refresh preserve both domains without rollback', () => {
  const tmp = mkdtempSync(join(tmpdir(), 'analytics-cas-'));
  const cleanEnv = (extra = {}) => {
    const env = { ...process.env };
    for (const k of ['GIT_DIR', 'GIT_WORK_TREE', 'GIT_INDEX_FILE', 'GIT_COMMON_DIR', 'GIT_OBJECT_DIRECTORY', 'GITHUB_EVENT_PATH']) {
      delete env[k];
    }
    return { ...env, GIT_TERMINAL_PROMPT: '0', GIT_NO_REPLACE_OBJECTS: '1', ...extra };
  };
  const git = (cwd, args, extra = {}) =>
    execFileSync('git', ['-C', cwd, ...args], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
      env: cleanEnv(extra),
    }).trim();
  try {
    const source = join(tmp, 'source');
    mkdirSync(source);
    git(source, ['init', '-q', '-b', 'main']);
    git(source, ['config', 'user.name', 'Test']);
    git(source, ['config', 'user.email', 'test@example.invalid']);
    writeFileSync(join(source, 'a.txt'), 'v1\n');
    git(source, ['add', 'a.txt']);
    git(source, ['commit', '-q', '-m', 'main v1']);
    const mainSha = git(source, ['rev-parse', 'HEAD']);

    const remote = join(tmp, 'metrics.git');
    mkdirSync(remote);
    git(remote, ['init', '--bare', '-q']);

    const seed = join(tmp, 'seed');
    mkdirSync(seed);
    git(seed, ['init', '-q', '-b', 'metrics']);
    git(seed, ['config', 'user.name', 'Test']);
    git(seed, ['config', 'user.email', 'test@example.invalid']);
    git(seed, ['remote', 'add', 'origin', remote]);

    const day20 = makeDailyRecord({
      date: '2026-12-20',
      commit: mainSha,
      groups: [{ language: 'Rust', content_kind: 'source', origin: 'authored', module: 'crates/nession-server', purpose: 'product', physical: 100, code: 80, comment_only: 10, blank: 10, unknown: 0, inline_comment: 0 }],
    });
    const seedSummary = buildAnalyticsSummaryFromRecords([day20], { now: Date.parse('2026-12-21T04:00:00Z') });
    const seedMetrics = { ...makeBaseMetrics(seedSummary), commit_sha: mainSha, generated_at: '2026-12-21T04:00:00.000Z' };
    mkdirSync(dirname(join(seed, day20.path)), { recursive: true });
    writeFileSync(join(seed, day20.path), day20.bytes);
    writeFileSync(join(seed, 'metrics.json'), JSON.stringify(seedMetrics, null, 2) + '\n');
    writeFileSync(join(seed, 'repo-metrics-light.svg'), renderSvg(seedMetrics, 'light'));
    writeFileSync(join(seed, 'repo-metrics-dark.svg'), renderSvg(seedMetrics, 'dark'));
    git(seed, ['add', '-A']);
    git(seed, ['commit', '-q', '-m', 'metrics: seed']);
    git(seed, ['push', '-q', 'origin', 'HEAD:refs/heads/metrics']);

    // Clone two concurrent writers from the same base commit.
    const cloneStore = (name) => {
      const dir = join(tmp, name);
      execFileSync('git', ['clone', '-q', '-b', 'metrics', remote, dir], { encoding: 'utf8', env: cleanEnv() });
      git(dir, ['config', 'user.name', 'Test']);
      git(dir, ['config', 'user.email', 'test@example.invalid']);
      return dir;
    };
    const healthWriter = cloneStore('health-writer');
    const analyticsWriter = cloneStore('analytics-writer');

    // 1. Health writer pushes newer health/efficiency (generated_at 05:00Z) FIRST.
    const healthCandidate = {
      ...seedMetrics,
      generated_at: '2026-12-22T05:00:00.000Z',
      efficiency: { ...seedMetrics.efficiency, commits: { total: 1055, last_7d: 55, last_30d: 215 } },
    };
    const stagedHealth = buildStagedProjection(healthCandidate, seedMetrics, mainSha, (a, b) => a === b);
    writeFileSync(join(healthWriter, 'metrics.json'), stagedHealth.files['metrics.json']);
    writeFileSync(join(healthWriter, 'repo-metrics-light.svg'), stagedHealth.files['repo-metrics-light.svg']);
    writeFileSync(join(healthWriter, 'repo-metrics-dark.svg'), stagedHealth.files['repo-metrics-dark.svg']);
    git(healthWriter, ['add', 'metrics.json', 'repo-metrics-light.svg', 'repo-metrics-dark.svg']);
    git(healthWriter, ['commit', '-q', '-m', 'metrics: health update']);
    const healthCandidateFile = join(tmp, 'health-candidate.json');
    writeFileSync(healthCandidateFile, JSON.stringify(healthCandidate, null, 2) + '\n');

    const casScript = fileURLToPath(new URL('../run-store-cas-push.mjs', import.meta.url));
    const genScript = fileURLToPath(new URL('../generate-repo-metrics.mjs', import.meta.url));
    const casEnv = cleanEnv({
      GITHUB_REPOSITORY: 'BestNathan/nession',
      GITHUB_RUN_ID: '1001',
      GITHUB_RUN_ATTEMPT: '1',
      GITHUB_SHA: mainSha,
      GITHUB_EVENT_NAME: 'schedule',
      GITHUB_WORKFLOW_REF: 'BestNathan/nession/.github/workflows/metrics-repository.yml@refs/heads/main',
      GITHUB_WORKSPACE: source,
    });

    const resHealth = JSON.parse(
      execFileSync(process.execPath, [casScript, 'metrics', healthWriter, '--metrics-candidate', healthCandidateFile, '--source-repo', source], {
        encoding: 'utf8',
        env: casEnv,
      }).trim(),
    );
    assert.equal(resHealth.replayed, false);

    // 2. Analytics writer (started from older base!) adds day 2026-12-21 and runs
    // --refresh-analytics (no fresh tests/coverage!) + --analytics-reconcile CAS push.
    const day21 = makeDailyRecord({
      date: '2026-12-21',
      commit: mainSha,
      groups: [{ language: 'Rust', content_kind: 'source', origin: 'authored', module: 'crates/nession-server', purpose: 'product', physical: 200, code: 160, comment_only: 20, blank: 20, unknown: 0, inline_comment: 0 }],
    });
    mkdirSync(dirname(join(analyticsWriter, day21.path)), { recursive: true });
    writeFileSync(join(analyticsWriter, day21.path), day21.bytes);
    git(analyticsWriter, ['add', day21.path]);
    execFileSync(process.execPath, [genScript, '--refresh-analytics', analyticsWriter], {
      encoding: 'utf8',
      env: cleanEnv({ METRICS_NOW: '2026-12-22T06:00:00.000Z' }),
    });
    git(analyticsWriter, ['add', 'metrics.json', 'repo-metrics-light.svg', 'repo-metrics-dark.svg']);
    git(analyticsWriter, ['commit', '-q', '-m', 'metrics: append daily repository analytics']);

    const resAnalytics = JSON.parse(
      execFileSync(process.execPath, [casScript, 'metrics', analyticsWriter, '--analytics-reconcile'], {
        encoding: 'utf8',
        env: casEnv,
      }).trim(),
    );
    assert.equal(resAnalytics.replayed, false);
    assert.equal(resAnalytics.projection_reconciled, true);

    const finalMetrics = JSON.parse(git(remote, ['show', `${resAnalytics.commit_sha}:metrics.json`]));
    // Newer health/efficiency from writer 1 MUST be preserved (no rollback!).
    assert.equal(finalMetrics.generated_at, '2026-12-22T05:00:00.000Z');
    assert.equal(finalMetrics.efficiency.commits.total, 1055);
    // Newer analytics from writer 2 MUST be present with independent published_at!
    assert.equal(finalMetrics.repository.analytics.snapshot_date, '2026-12-21');
    assert.equal(finalMetrics.repository.analytics.lines.code, 160);
    assert.equal(finalMetrics.repository.analytics.published_at, '2026-12-22T06:00:00.000Z');
    // SVGs updated atomically with new analytics.
    const finalDarkSvg = git(remote, ['show', `${resAnalytics.commit_sha}:repo-metrics-dark.svg`]);
    assert.ok(finalDarkSvg.includes('closed day 2026-12-21'));
    assert.ok(finalDarkSvg.includes('1,055'));

    // SC-05: Pages and README agree for the exact same canonical snapshot commit.
    const pagesSummary = loadRepositoryAnalyticsSummary(analyticsWriter, resAnalytics.commit_sha, {
      now: Date.parse('2026-12-22T06:00:00.000Z'),
      publishedAt: '2026-12-22T06:00:00.000Z',
    });
    const readmeSummary = loadAnalyticsSummaryFromStore(analyticsWriter, resAnalytics.commit_sha, {
      now: Date.parse('2026-12-22T06:00:00.000Z'),
      publishedAt: '2026-12-22T06:00:00.000Z',
    });
    assert.deepEqual(pagesSummary, readmeSummary);
    assert.deepEqual(pagesSummary, finalMetrics.repository.analytics);

    // SC-05: Legacy Pages consumer remains 100% compatible with upgraded metrics.json.
    const pagesProj = validateProjection(
      makeProjection({
        repository: finalMetrics,
        meta: {
          generated_at: '2026-12-22T06:05:00.000Z',
          main_sha: mainSha,
          metrics_sha: resAnalytics.commit_sha,
        },
      }),
    );
    assert.equal(pagesProj.repository.available, true);
    assert.equal(pagesProj.repository.current.loc, finalMetrics.repository.source.loc);
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
});

test('SC-06: refreshAnalyticsProjection is idempotent and monotonic', () => {
  const day20 = makeDailyRecord({
    date: '2026-12-20',
    groups: [{ language: 'Rust', content_kind: 'source', origin: 'authored', module: 'crates/nession-server', purpose: 'product', physical: 100, code: 80, comment_only: 10, blank: 10, unknown: 0, inline_comment: 0 }],
  });
  const day21 = makeDailyRecord({
    date: '2026-12-21',
    groups: [{ language: 'Rust', content_kind: 'source', origin: 'authored', module: 'crates/nession-server', purpose: 'product', physical: 120, code: 100, comment_only: 10, blank: 10, unknown: 0, inline_comment: 0 }],
  });
  const s20 = buildAnalyticsSummaryFromRecords([day20], { now: Date.parse('2026-12-21T04:00:00Z') });
  const s21 = buildAnalyticsSummaryFromRecords([day20, day21], { now: Date.parse('2026-12-22T04:00:00Z') });
  const prev = makeBaseMetrics(s21);

  // Older summary cannot roll back newer snapshot_date.
  const preferred = selectPreferredAnalyticsSummary(s20, s21);
  assert.equal(preferred.snapshot_date, '2026-12-21');
  const noop = refreshAnalyticsProjection({ previous: prev, analyticsSummary: s21 });
  assert.equal(noop.skipped, true);
  assert.ok(validateAnalyticsSummary(unavailableAnalyticsSummary({ now: Date.parse('2026-12-22T04:00:00Z') })));
});
