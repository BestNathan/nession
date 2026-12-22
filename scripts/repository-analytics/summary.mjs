// Canonical versioned Repository Analytics V2 summary projection.
// Single owner consumed by both README telemetry (metrics.json + SVGs) and
// Pages public projections so both surfaces always agree for the same
// canonical closed-day snapshot.
import { execFileSync } from 'node:child_process';
import {
  COUNTS,
  DAILY_PATH,
  LANGUAGES,
  PURPOSES,
  SHA,
  count,
  require,
  validateStoredRecord,
  validDate,
} from './record.mjs';
import { SEMANTIC_SERIES, isSemanticSeries } from './series.mjs';
import { dayWindow } from './history.mjs';
import { closedDays } from './reconcile.mjs';
import { canonicalJson } from './snapshot.mjs';

export const ANALYTICS_SUMMARY_SCHEMA_VERSION = 1;
export const ANALYTICS_STALE_AFTER_HOURS = 36;
export const ANALYTICS_HISTORY_WINDOW_DAYS = 30;
export const ENGINEERING_PURPOSES = Object.freeze([
  'automation',
  'gate',
  'deployment',
  'pages',
  'tooling',
  'ci_cd',
]);
const ENGINEERING_PURPOSE_SET = new Set(ENGINEERING_PURPOSES);
const DIGEST = /^[0-9a-f]{64}$/;
const DAY_MS = 86_400_000;

function round4(value) {
  return Math.round(value * 10000) / 10000;
}

function round1(value) {
  return Math.round(value * 10) / 10;
}

function shiftDate(date, deltaDays) {
  const ms = Date.parse(`${date}T00:00:00Z`) + deltaDays * DAY_MS;
  return new Date(ms).toISOString().slice(0, 10);
}

function daysBetween(earlierDate, laterDate) {
  return Math.round(
    (Date.parse(`${laterDate}T00:00:00Z`) - Date.parse(`${earlierDate}T00:00:00Z`)) / DAY_MS,
  );
}

function shareOf(numerator, denominator) {
  if (!Number.isSafeInteger(numerator) || !Number.isSafeInteger(denominator) || denominator <= 0) {
    return null;
  }
  return round4(numerator / denominator);
}

function semanticIdentityKey(payload) {
  if (!payload?.semantic_identity || typeof payload.semantic_identity !== 'object') return null;
  return canonicalJson(payload.semantic_identity);
}

function extractPurpose(groups, totalCode) {
  let product = 0;
  let test = 0;
  let engineering = 0;
  let unclassified = 0;
  const otherMap = new Map();

  for (const g of groups) {
    const code = g.code;
    if (g.purpose === 'product') product += code;
    else if (g.purpose === 'test') test += code;
    else if (ENGINEERING_PURPOSE_SET.has(g.purpose)) engineering += code;
    else if (g.purpose === 'unclassified') unclassified += code;
    else if (code > 0) {
      otherMap.set(g.purpose, (otherMap.get(g.purpose) ?? 0) + code);
    }
  }

  const other = [...otherMap.entries()]
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map(([name, code]) => ({ name, code, share: shareOf(code, totalCode) }));
  const other_total = other.reduce((sum, item) => sum + item.code, 0);

  require(
    product + test + engineering + unclassified + other_total === totalCode,
    'purpose buckets do not reconcile with recognized SLOC',
  );

  const buckets = [
    { key: 'product', label: 'Product', code: product, share: shareOf(product, totalCode) },
    { key: 'test', label: 'Test', code: test, share: shareOf(test, totalCode) },
    { key: 'engineering', label: 'Engineering', code: engineering, share: shareOf(engineering, totalCode) },
    { key: 'unclassified', label: 'Unclassified', code: unclassified, share: shareOf(unclassified, totalCode) },
  ];
  if (other_total > 0) {
    buckets.push({ key: 'other', label: 'Other', code: other_total, share: shareOf(other_total, totalCode) });
  }

  return {
    product,
    test,
    engineering,
    unclassified,
    other_total,
    other,
    buckets,
  };
}

function extractOrigin(groups, totalCode) {
  const counts = { authored: 0, generated: 0, vendor: 0, unknown: 0 };
  for (const g of groups) {
    require(Object.hasOwn(counts, g.origin), `unexpected origin category: ${g.origin}`);
    counts[g.origin] += g.code;
  }
  require(
    counts.authored + counts.generated + counts.vendor + counts.unknown === totalCode,
    'origin buckets do not reconcile with recognized SLOC',
  );
  return {
    ...counts,
    generated_share: shareOf(counts.generated, totalCode),
  };
}

function extractLanguage(groups, totalCode) {
  const byName = new Map();
  for (const g of groups) {
    if (g.code <= 0) continue;
    byName.set(g.language, (byName.get(g.language) ?? 0) + g.code);
  }
  const by_language = [...byName.entries()]
    .sort((a, b) => (b[1] - a[1]) || (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0))
    .map(([name, code]) => ({ name, code, share: shareOf(code, totalCode) }));

  const rust = byName.get('Rust') ?? 0;
  const js = (byName.get('JavaScript') ?? 0) + (byName.get('JSX') ?? 0);
  const ts = (byName.get('TypeScript') ?? 0) + (byName.get('TSX') ?? 0);
  const shell = byName.get('Shell') ?? 0;
  const accounted = rust + js + ts + shell;
  const other = totalCode - accounted;
  require(other >= 0, 'language display buckets exceed recognized SLOC');

  const display = [
    { key: 'rust', label: 'Rust', code: rust, share: shareOf(rust, totalCode) },
    { key: 'js', label: 'JS', code: js, share: shareOf(js, totalCode) },
    { key: 'ts_tsx', label: 'TS+TSX', code: ts, share: shareOf(ts, totalCode) },
    { key: 'shell', label: 'Shell', code: shell, share: shareOf(shell, totalCode) },
  ];
  if (other > 0) {
    display.push({ key: 'other', label: 'Other', code: other, share: shareOf(other, totalCode) });
  }

  return {
    denominator: totalCode,
    display,
    by_language,
  };
}

function extractDayStockPoint(record) {
  const p = record.payload;
  const s = p.stock;
  const m = s.semantic;
  const purpose = extractPurpose(m.groups, m.total.code);
  return {
    date: p.date,
    series: p.series,
    identity: semanticIdentityKey(p),
    source_sha: p.source.commit,
    recognized_sloc: m.total.code,
    product_sloc: purpose.product,
    test_sloc: purpose.test,
    physical_lines: s.physical_lines,
  };
}

function buildStockDelta(latestPoint, baselineEntry, baselineDate) {
  if (!baselineEntry || baselineEntry.status !== 'measured') {
    return {
      kind: 'stock_delta',
      baseline_date: baselineDate,
      comparable: false,
      recognized_sloc: null,
      product_sloc: null,
      test_sloc: null,
      physical_lines: null,
    };
  }
  return {
    kind: 'stock_delta',
    baseline_date: baselineDate,
    comparable: true,
    recognized_sloc: latestPoint.recognized_sloc - baselineEntry.recognized_sloc,
    product_sloc: latestPoint.product_sloc - baselineEntry.product_sloc,
    test_sloc: latestPoint.test_sloc - baselineEntry.test_sloc,
    physical_lines: latestPoint.physical_lines - baselineEntry.physical_lines,
  };
}

export function unavailableAnalyticsSummary({ now = Date.now(), publishedAt = null } = {}) {
  const nowMs = typeof now === 'number' ? now : Date.parse(now);
  require(Number.isFinite(nowMs), 'invalid analytics summary clock');
  const published = publishedAt ?? new Date(nowMs).toISOString();
  require(Number.isFinite(Date.parse(published)), 'invalid published_at timestamp');
  const expectedLatest = closedDays(nowMs, 1)[0];

  return {
    schema_version: ANALYTICS_SUMMARY_SCHEMA_VERSION,
    status: 'unavailable',
    series: null,
    snapshot_date: null,
    cutoff: null,
    timezone: 'Asia/Shanghai',
    provenance: 'unavailable',
    source_sha: null,
    source_digest: null,
    published_at: new Date(published).toISOString(),
    freshness: {
      state: 'unavailable',
      expected_latest_date: expectedLatest,
      lag_days: null,
      stale_after_hours: ANALYTICS_STALE_AFTER_HOURS,
      age_hours: null,
    },
    quality: {
      status: 'unavailable',
      inventory: 'unavailable',
      language: 'unavailable',
      purpose: 'unavailable',
      reason: 'no_valid_closed_day_record',
    },
    inventory: null,
    lines: null,
    purpose: null,
    origin: null,
    language: null,
    ratios: null,
    diagnostics: null,
    history: {
      window_days: ANALYTICS_HISTORY_WINDOW_DAYS,
      days: [],
      deltas: {
        d7: buildStockDelta(null, null, null),
        d30: buildStockDelta(null, null, null),
      },
    },
  };
}

// Pure projection from validated raw daily records ({ path, bytes } or parsed
// { record, path }). Rejects malformed records so invalid input can never
// overwrite valid published assets.
export function buildAnalyticsSummaryFromRecords(entries, { now = Date.now(), publishedAt = null } = {}) {
  const nowMs = typeof now === 'number' ? now : Date.parse(now);
  require(Number.isFinite(nowMs), 'invalid analytics summary clock');
  const published = new Date(publishedAt ?? nowMs).toISOString();
  require(Array.isArray(entries), 'records list must be an array');

  const byDate = new Map();
  for (const entry of entries) {
    require(entry && typeof entry.path === 'string', 'invalid record entry');
    const bytes = Buffer.isBuffer(entry.bytes)
      ? entry.bytes
      : Buffer.from(canonicalJson(entry.record) + '\n', 'utf8');
    // Strict canonical validation: digest, schema, series, cutoff, line partition.
    validateStoredRecord(bytes, entry.path);
    const record = JSON.parse(bytes.toString('utf8'));
    const p = record.payload;
    if (!isSemanticSeries(p.series)) continue;
    // Closed-day cutoff policy: ignore any record whose day has not closed by nowMs.
    if (dayWindow(p.date).end > nowMs) continue;
    require(!byDate.has(p.date), `duplicate daily record for ${p.date}`);
    byDate.set(p.date, record);
  }

  // Select the latest valid measured closed-day semantic record.
  const measuredDates = [...byDate.entries()]
    .filter(([, rec]) => rec.payload.quality?.status === 'partial' && rec.payload.stock?.semantic)
    .map(([date]) => date)
    .sort();

  if (!measuredDates.length) {
    return unavailableAnalyticsSummary({ now: nowMs, publishedAt: published });
  }

  const latestDate = measuredDates.at(-1);
  const latest = byDate.get(latestDate);
  const p = latest.payload;
  const s = p.stock;
  const m = s.semantic;
  const total = m.total;

  // Core invariants:
  require(
    total.physical === total.code + total.comment_only + total.blank + total.unknown,
    'physical line partition invariant failed',
  );
  require(total.inline_comment <= total.code, 'inline comment overlaps code invariant failed');

  const expectedLatest = closedDays(nowMs, 1)[0];
  const lagDays = Math.max(0, daysBetween(latestDate, expectedLatest));
  const ageHours = round1(Math.max(0, (nowMs - Date.parse(p.cutoff)) / 3_600_000));
  const isStale = lagDays >= 2 || (lagDays >= 1 && ageHours > ANALYTICS_STALE_AFTER_HOURS);
  const freshnessState = isStale ? 'stale' : 'fresh';

  const purpose = extractPurpose(m.groups, total.code);
  const origin = extractOrigin(m.groups, total.code);
  const language = extractLanguage(m.groups, total.code);
  const latestPoint = extractDayStockPoint(latest);

  const classifyHistoryDate = (date) => {
    const rec = byDate.get(date);
    if (!rec || rec.payload.quality?.status !== 'partial' || !rec.payload.stock?.semantic) {
      return {
        date,
        status: 'missing',
        series: null,
        source_sha: null,
        recognized_sloc: null,
        product_sloc: null,
        test_sloc: null,
        physical_lines: null,
      };
    }
    const rp = rec.payload;
    if (rp.series !== p.series || semanticIdentityKey(rp) !== latestPoint.identity) {
      return {
        date,
        status: 'incompatible',
        series: rp.series,
        source_sha: null,
        recognized_sloc: null,
        product_sloc: null,
        test_sloc: null,
        physical_lines: null,
      };
    }
    const pt = extractDayStockPoint(rec);
    return {
      date,
      status: 'measured',
      series: pt.series,
      source_sha: pt.source_sha,
      recognized_sloc: pt.recognized_sloc,
      product_sloc: pt.product_sloc,
      test_sloc: pt.test_sloc,
      physical_lines: pt.physical_lines,
    };
  };

  const days = Array.from({ length: ANALYTICS_HISTORY_WINDOW_DAYS }, (_, idx) => {
    const date = shiftDate(latestDate, idx - (ANALYTICS_HISTORY_WINDOW_DAYS - 1));
    return classifyHistoryDate(date);
  });

  const date7 = shiftDate(latestDate, -7);
  const date30 = shiftDate(latestDate, -30);
  const deltas = {
    d7: buildStockDelta(latestPoint, classifyHistoryDate(date7), date7),
    d30: buildStockDelta(latestPoint, classifyHistoryDate(date30), date30),
  };

  const summary = {
    schema_version: ANALYTICS_SUMMARY_SCHEMA_VERSION,
    status: isStale ? 'stale' : 'available',
    series: p.series,
    snapshot_date: latestDate,
    cutoff: p.cutoff,
    timezone: p.timezone,
    provenance: p.provenance,
    source_sha: p.source.commit,
    source_digest: latest.sha256,
    published_at: published,
    freshness: {
      state: freshnessState,
      expected_latest_date: expectedLatest,
      lag_days: lagDays,
      stale_after_hours: ANALYTICS_STALE_AFTER_HOURS,
      age_hours: ageHours,
    },
    quality: {
      status: p.quality.status,
      inventory: p.quality.inventory,
      language: p.quality.language,
      purpose: p.quality.purpose,
      reason: p.quality.reason,
    },
    inventory: {
      physical_lines: s.physical_lines,
      tracked_entries: s.tracked_entries,
      regular_files: s.regular_files,
      directories: s.directories,
    },
    lines: {
      physical: total.physical,
      code: total.code,
      comment_only: total.comment_only,
      blank: total.blank,
      unknown: total.unknown,
      inline_comment: total.inline_comment,
    },
    purpose,
    origin,
    language,
    ratios: {
      test_to_product: purpose.product > 0 ? round4(purpose.test / purpose.product) : null,
      recognized_share: total.physical > 0 ? round4(total.code / total.physical) : null,
    },
    diagnostics: {
      parse_error: m.diagnostics.parse_error,
      parser_unavailable: m.diagnostics.parser_unavailable,
      unclassified_lines: m.diagnostics.unclassified_lines,
    },
    history: {
      window_days: ANALYTICS_HISTORY_WINDOW_DAYS,
      days,
      deltas,
    },
  };

  return validateAnalyticsSummary(summary);
}

// Read canonical daily records from a pinned Git commit on the metrics store
// (plus optional newly staged bytes during an atomic analytics publish).
export function loadAnalyticsSummaryFromStore(
  storeRoot,
  commitRef = 'HEAD',
  { now = Date.now(), publishedAt = null, extraEntries = [] } = {},
) {
  if (!storeRoot) {
    return unavailableAnalyticsSummary({ now, publishedAt });
  }
  const git = (args) =>
    execFileSync('git', ['-C', storeRoot, ...args], {
      maxBuffer: 8 * 1024 * 1024,
      timeout: 20000,
      env: { ...process.env, GIT_NO_REPLACE_OBJECTS: '1', GIT_OPTIONAL_LOCKS: '0' },
      stdio: ['ignore', 'pipe', 'pipe'],
    });

  let raw;
  try {
    const resolved = git(['rev-parse', '--verify', `${commitRef}^{commit}`]).toString('utf8').trim();
    require(SHA.test(resolved), 'invalid store commit reference');
    raw = git(['ls-tree', '-r', '-z', '-l', resolved, '--', 'repository/daily/']);
  } catch (error) {
    if (error?.status === 128) {
      if (!extraEntries.length) return unavailableAnalyticsSummary({ now, publishedAt });
      return buildAnalyticsSummaryFromRecords(extraEntries, { now, publishedAt });
    }
    throw error;
  }

  const files = [];
  for (const item of raw.toString('utf8').split('\0').filter(Boolean)) {
    const fields = /^100644 blob ([a-f0-9]{40}) +(\d+)\t(.+)$/.exec(item);
    require(fields, 'invalid daily Store entry');
    const [, oid, size, path] = fields;
    const match = DAILY_PATH.exec(path);
    require(match, 'invalid daily Store path');
    const [, y, m, d, series] = match;
    const date = [y, m, d].join('-');
    require(validDate(date) && Number(size) <= 1024 * 1024, 'invalid daily file size/date');
    if (series !== SEMANTIC_SERIES) continue;
    files.push({ oid, date, path });
  }

  // Merge any extraEntries (e.g. staged records not yet committed in storeRoot).
  const extraByPath = new Map();
  for (const extra of extraEntries) {
    const match = DAILY_PATH.exec(extra.path);
    require(match, 'invalid staged daily Store path');
    if (match[4] !== SEMANTIC_SERIES) continue;
    extraByPath.set(extra.path, extra);
  }

  // Bound reads to the latest 45 days (covers 30-day window + 30d delta baseline).
  const allDates = new Set(files.map((f) => f.date));
  for (const path of extraByPath.keys()) {
    const m = DAILY_PATH.exec(path);
    allDates.add([m[1], m[2], m[3]].join('-'));
  }
  const sortedDates = [...allDates].sort();
  if (!sortedDates.length) {
    return unavailableAnalyticsSummary({ now, publishedAt });
  }
  const latestDate = sortedDates.at(-1);
  const earliestNeeded = shiftDate(latestDate, -45);

  const entries = [];
  const seenPaths = new Set();
  for (const f of files) {
    if (f.date < earliestNeeded) continue;
    if (extraByPath.has(f.path)) continue;
    seenPaths.add(f.path);
    entries.push({ path: f.path, bytes: git(['cat-file', 'blob', f.oid]) });
  }
  for (const [path, extra] of extraByPath.entries()) {
    const m = DAILY_PATH.exec(path);
    const date = [m[1], m[2], m[3]].join('-');
    if (date < earliestNeeded) continue;
    if (seenPaths.has(path)) continue;
    entries.push(extra);
  }

  return buildAnalyticsSummaryFromRecords(entries, { now, publishedAt });
}

export function validateAnalyticsSummary(summary) {
  require(summary && typeof summary === 'object' && !Array.isArray(summary), 'invalid analytics summary');
  require(summary.schema_version === ANALYTICS_SUMMARY_SCHEMA_VERSION, 'unsupported analytics summary schema_version');
  require(['available', 'stale', 'unavailable'].includes(summary.status), 'invalid analytics summary status');
  require(summary.timezone === 'Asia/Shanghai', 'invalid analytics summary timezone');
  require(typeof summary.published_at === 'string' && Number.isFinite(Date.parse(summary.published_at)), 'invalid published_at');
  require(summary.freshness && ['fresh', 'stale', 'unavailable'].includes(summary.freshness.state), 'invalid freshness state');
  require(validDate(summary.freshness.expected_latest_date), 'invalid expected_latest_date');
  require(summary.history && summary.history.window_days === ANALYTICS_HISTORY_WINDOW_DAYS && Array.isArray(summary.history.days), 'invalid history');

  if (summary.status === 'unavailable') {
    require(
      summary.series === null &&
      summary.snapshot_date === null &&
      summary.source_sha === null &&
      summary.source_digest === null &&
      summary.inventory === null &&
      summary.lines === null &&
      summary.purpose === null &&
      summary.origin === null &&
      summary.language === null,
      'unavailable summary carries measurements',
    );
    return summary;
  }

  require(summary.series === SEMANTIC_SERIES, 'unsupported analytics summary series');
  require(validDate(summary.snapshot_date), 'invalid snapshot_date');
  require(summary.cutoff === new Date(dayWindow(summary.snapshot_date).end).toISOString(), 'snapshot cutoff mismatch');
  require(SHA.test(summary.source_sha ?? ''), 'invalid source_sha');
  require(DIGEST.test(summary.source_digest ?? ''), 'invalid source_digest');
  require(summary.provenance === 'reconstructed', 'invalid provenance');

  const inv = summary.inventory;
  const lines = summary.lines;
  require(
    inv &&
    count(inv.physical_lines) &&
    count(inv.tracked_entries) &&
    count(inv.regular_files) &&
    count(inv.directories) &&
    inv.regular_files <= inv.tracked_entries,
    'invalid summary inventory',
  );
  require(
    lines &&
    COUNTS.every((k) => count(lines[k])) &&
    lines.physical === inv.physical_lines &&
    lines.physical === lines.code + lines.comment_only + lines.blank + lines.unknown &&
    lines.inline_comment <= lines.code,
    'invalid summary line counts',
  );

  const p = summary.purpose;
  require(
    p &&
    [p.product, p.test, p.engineering, p.unclassified, p.other_total].every(count) &&
    p.product + p.test + p.engineering + p.unclassified + p.other_total === lines.code &&
    Array.isArray(p.other) &&
    p.other.every((x) => PURPOSES.has(x.name) && count(x.code) && x.code > 0) &&
    p.other.reduce((n, x) => n + x.code, 0) === p.other_total,
    'invalid summary purpose breakdown',
  );

  const o = summary.origin;
  require(
    o &&
    [o.authored, o.generated, o.vendor, o.unknown].every(count) &&
    o.authored + o.generated + o.vendor + o.unknown === lines.code,
    'invalid summary origin breakdown',
  );

  const lang = summary.language;
  require(
    lang &&
    lang.denominator === lines.code &&
    Array.isArray(lang.display) &&
    Array.isArray(lang.by_language) &&
    lang.by_language.every((x) => LANGUAGES.has(x.name) && count(x.code) && x.code > 0) &&
    lang.by_language.reduce((n, x) => n + x.code, 0) === lines.code &&
    lang.display.reduce((n, x) => n + x.code, 0) === lines.code,
    'invalid summary language breakdown',
  );

  require(summary.history.days.length === ANALYTICS_HISTORY_WINDOW_DAYS, 'history must span 30 calendar days');
  for (const key of ['d7', 'd30']) {
    const d = summary.history.deltas?.[key];
    require(d && d.kind === 'stock_delta' && typeof d.comparable === 'boolean', `invalid ${key} delta`);
    if (!d.comparable) {
      require(
        d.recognized_sloc === null && d.product_sloc === null && d.test_sloc === null && d.physical_lines === null,
        `non-comparable ${key} delta carries numbers`,
      );
    }
  }
  return summary;
}

// Monotonic merge helper: never roll back a valid newer closed-day snapshot
// when concurrent health and analytics writers publish.
export function selectPreferredAnalyticsSummary(candidate, previous) {
  const validCandidate = candidate ? validateAnalyticsSummary(candidate) : null;
  let validPrevious = null;
  if (previous) {
    try {
      validPrevious = validateAnalyticsSummary(previous);
    } catch {
      validPrevious = null;
    }
  }
  if (!validCandidate || validCandidate.status === 'unavailable') {
    return validPrevious && validPrevious.status !== 'unavailable' ? validPrevious : validCandidate;
  }
  if (!validPrevious || validPrevious.status === 'unavailable') {
    return validCandidate;
  }
  if (validPrevious.snapshot_date > validCandidate.snapshot_date) {
    return validPrevious;
  }
  if (
    validPrevious.snapshot_date === validCandidate.snapshot_date &&
    validPrevious.source_digest === validCandidate.source_digest &&
    Date.parse(validPrevious.published_at) > Date.parse(validCandidate.published_at)
  ) {
    return validPrevious;
  }
  return validCandidate;
}
