#!/usr/bin/env node

import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { ancestor, execution, mergeHealth } from './collect-repo-health.mjs';
import { aggregateObservedTests } from './repository-health-applicability.mjs';
import { DAILY_PATH } from './repository-analytics/record.mjs';
import {
  loadAnalyticsSummaryFromStore,
  selectPreferredAnalyticsSummary,
  unavailableAnalyticsSummary,
  validateAnalyticsSummary,
} from './repository-analytics/summary.mjs';
import { dirname, extname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const DAY_MS = 24 * 60 * 60 * 1000;
const SOURCE_EXTENSIONS = new Set([
  '.rs',
  '.ts',
  '.tsx',
  '.js',
  '.jsx',
  '.mjs',
  '.cjs',
  '.css',
  '.scss',
  '.html',
  '.sh',
  '.py',
  '.sql',
]);
const EXCLUDED_SEGMENTS = new Set([
  '.claude',
  'node_modules',
  'target',
  'dist',
  'coverage',
  'vendor',
  'generated',
  '__snapshots__',
  'screenshots',
  'test-results',
]);

function fail(message, fix) {
  throw new Error(`${message}\n  Fix: ${fix}`);
}

function git(args, repo = null) {
  const command = repo ? ['-C', repo, ...args] : args;
  try {
    return execFileSync('git', command, {
      encoding: 'utf8',
      maxBuffer: 32 * 1024 * 1024,
      stdio: ['ignore', 'pipe', 'pipe'],
    }).trim();
  } catch (error) {
    fail(
      `git ${args.join(' ')} failed${error?.stderr ? `: ${String(error.stderr).trim()}` : ''}`,
      'run from a full-history checkout of main.',
    );
  }
}

function isAncestorAt(repo, earlier, later) {
  if (!/^[a-f0-9]{40}$/.test(String(earlier ?? '')) ||
      !/^[a-f0-9]{40}$/.test(String(later ?? ''))) return false;
  try {
    git(['merge-base', '--is-ancestor', earlier, later], repo);
    return true;
  } catch {
    return false;
  }
}

function normalizePath(file) {
  return file.replaceAll('\\', '/').replace(/^\.\//, '');
}

function isSourcePath(file) {
  const normalized = normalizePath(file);
  if (
    normalized
      .split('/')
      .some((segment) => EXCLUDED_SEGMENTS.has(segment))
  ) {
    return false;
  }
  return SOURCE_EXTENSIONS.has(extname(normalized).toLowerCase());
}

function countPhysicalLines(text) {
  if (!text.length) return 0;
  const newlineCount = (text.match(/\n/g) ?? []).length;
  return newlineCount + (text.endsWith('\n') ? 0 : 1);
}

function trackedSourceFiles() {
  const raw = execFileSync('git', ['ls-files', '-z'], {
    encoding: 'utf8',
    maxBuffer: 32 * 1024 * 1024,
  });
  return raw.split('\0').filter(Boolean).filter(isSourcePath);
}

function sourceStats(cutoffIso) {
  const files = trackedSourceFiles();
  let loc = 0;
  for (const file of files) {
    loc += countPhysicalLines(readFileSync(file, 'utf8'));
  }

  const baselineBeforeCutoff = git([
    'rev-list',
    '-1',
    `--before=${cutoffIso}`,
    'HEAD',
  ]);
  const roots = git(['rev-list', '--max-parents=0', 'HEAD'])
    .split('\n')
    .filter(Boolean);
  const baseline = baselineBeforeCutoff || roots.at(-1);

  if (!baseline) {
    fail(
      'could not determine a churn baseline commit',
      'verify the checkout contains at least one commit.',
    );
  }

  const numstat = git([
    'diff',
    '--numstat',
    '--no-renames',
    `${baseline}..HEAD`,
  ]);

  let additions = 0;
  let deletions = 0;
  for (const line of numstat.split('\n')) {
    if (!line) continue;
    const [addedRaw, deletedRaw, ...pathParts] = line.split('\t');
    const file = pathParts.join('\t');

    if (!isSourcePath(file)) continue;
    if (!/^\d+$/.test(addedRaw) || !/^\d+$/.test(deletedRaw)) continue;

    additions += Number(addedRaw);
    deletions += Number(deletedRaw);
  }

  return {
    repository: { loc, files: files.length },
    churn: { additions, deletions, baseline },
  };
}

function commitStats(cutoff7dIso, cutoff30dIso) {
  return {
    total: Number(git(['rev-list', '--count', 'HEAD'])),
    last_7d: Number(
      git(['rev-list', '--count', `--since=${cutoff7dIso}`, 'HEAD']),
    ),
    last_30d: Number(
      git(['rev-list', '--count', `--since=${cutoff30dIso}`, 'HEAD']),
    ),
  };
}

async function githubJson(path, token) {
  const response = await fetch(`https://api.github.com${path}`, {
    headers: {
      Accept: 'application/vnd.github+json',
      Authorization: `Bearer ${token}`,
      'User-Agent': 'nession-repo-metrics',
      'X-GitHub-Api-Version': '2022-11-28',
    },
  });

  if (!response.ok) {
    fail(
      `GitHub API ${path} returned ${response.status}: ${(await response.text()).slice(0, 300)}`,
      'verify GITHUB_TOKEN repository read permissions.',
    );
  }

  return response.json();
}

async function searchCount(repository, qualifier, token) {
  const query = `repo:${repository} ${qualifier}`;
  const payload = await githubJson(
    `/search/issues?q=${encodeURIComponent(query)}&per_page=1`,
    token,
  );
  return payload.total_count ?? 0;
}

async function issueAndPrStats(
  repository,
  cutoff7dIso,
  cutoff30dIso,
  token,
) {
  const [
    issuesTotal,
    issuesOpen,
    issuesCreated7d,
    issuesClosed7d,
    issuesCreated30d,
    issuesClosed30d,
    prsTotal,
    prsOpen,
    prsCreated7d,
    prsMerged7d,
    prsCreated30d,
    prsMerged30d,
  ] = await Promise.all([
    searchCount(repository, 'is:issue', token),
    searchCount(repository, 'is:issue is:open', token),
    searchCount(repository, `is:issue created:>=${cutoff7dIso}`, token),
    searchCount(repository, `is:issue closed:>=${cutoff7dIso}`, token),
    searchCount(repository, `is:issue created:>=${cutoff30dIso}`, token),
    searchCount(repository, `is:issue closed:>=${cutoff30dIso}`, token),
    searchCount(repository, 'is:pr', token),
    searchCount(repository, 'is:pr is:open', token),
    searchCount(repository, `is:pr created:>=${cutoff7dIso}`, token),
    searchCount(repository, `is:pr is:merged merged:>=${cutoff7dIso}`, token),
    searchCount(repository, `is:pr created:>=${cutoff30dIso}`, token),
    searchCount(repository, `is:pr is:merged merged:>=${cutoff30dIso}`, token),
  ]);

  return {
    issues: {
      total: issuesTotal,
      open: issuesOpen,
      created_7d: issuesCreated7d,
      closed_7d: issuesClosed7d,
      created_30d: issuesCreated30d,
      closed_30d: issuesClosed30d,
    },
    pull_requests: {
      total: prsTotal,
      open: prsOpen,
      created_7d: prsCreated7d,
      merged_7d: prsMerged7d,
      created_30d: prsCreated30d,
      merged_30d: prsMerged30d,
    },
  };
}

// #4346: filtered Actions counts may cap at 2,500. Only counts below
// 2,000 are accepted as exact. Partition into adjacent, inclusive UTC-second
// intervals; adaptive width is a scheduling hint, never evidence of a count.
// One serial reader bounds concurrency and counts actual HTTP attempts as
// well as logical probes. No partial result may reach the publisher.
const ACTIONS_COUNT_LIMITS = Object.freeze({
  probes:512, attempts:600, deadlineMs:480000, requestMs:15000,
  maxRetryMs:15000, retries:2,
});
function createWorkflowCountReader({
  transport=fetch, clock=Date.now,
  sleep=ms=>new Promise(resolve=>setTimeout(resolve,ms)),
  limits=ACTIONS_COUNT_LIMITS,
}={}) {
  const deadline=clock()+limits.deadlineMs;
  let attempts=0;
  const read=async (endpoint,token)=>{
    for(let retry=0;;retry++){
      const remaining=deadline-clock();
      if(remaining<=0 || attempts>=limits.attempts)
        fail('Actions count transport budget exhausted','retry a new protected publisher run; no partial count.');
      attempts++;
      let response;
      try {
        response=await transport('https://api.github.com'+endpoint,{
          headers:{Accept:'application/vnd.github+json',
            Authorization:'Bearer '+token,'User-Agent':'nession-repo-metrics',
            'X-GitHub-Api-Version':'2022-11-28'},
          signal:AbortSignal.timeout(Math.max(1,Math.min(limits.requestMs,remaining))),
        });
      } catch(error) {
        if(!(error instanceof TypeError || ['TimeoutError','AbortError'].includes(error?.name)))
          throw error;
        if(retry>=limits.retries)fail('Actions count transport retries exhausted','inspect network availability.');
      }
      if(response?.ok) {
        // Malformed successful payloads are permanent evidence failures, not
        // transient transport errors. Do not retry the JSON parser.
        return await response.json();
      }
      const status=response?.status;
      const retryAfter=response?.headers.get('Retry-After');
      const exhausted=response?.headers.get('X-RateLimit-Remaining')==='0';
      const rateLimited=status===429 || (status===403&&(exhausted||retryAfter!=null));
      if(response && !rateLimited && !(status>=500&&status<=599))
        fail('Actions count HTTP '+status,'verify repository read permissions and API response.');
      if(retry>=limits.retries)
        fail('Actions count HTTP retries exhausted','retry a new publisher run; no partial count.');
      let wait=1000*2**retry;
      if(retryAfter!=null){
        if(!/^\d+$/.test(retryAfter)||!Number.isSafeInteger(Number(retryAfter)))
          fail('invalid Actions Retry-After','refuse an unbounded or malformed retry.');
        wait=Math.max(wait,Number(retryAfter)*1000);
      } else if(exhausted){
        const reset=response.headers.get('X-RateLimit-Reset');
        if(!/^\d+$/.test(reset??'')||!Number.isSafeInteger(Number(reset)))
          fail('invalid Actions rate-limit reset','retry a new publisher run.');
        wait=Math.max(wait,Number(reset)*1000-clock());
      } else if(rateLimited) {
        fail('Actions secondary rate limit without bounded Retry-After','retry a new publisher run later.');
      }
      if(wait>limits.maxRetryMs||wait>=deadline-clock())
        fail('Actions count retry exceeds deadline','retry a new publisher run later.');
      await sleep(wait);
    }
  };
  return {read,attempts:()=>attempts};
}

export async function workflowStats(repository, cutoff7dMs, cutoff30dMs, token,
  nowMs = Date.now(), getJson = null, onDiagnostics = null) {
  if(!/^[a-zA-Z0-9_.-]+\/[a-zA-Z0-9_.-]+$/.test(repository) ||
     ![cutoff7dMs,cutoff30dMs,nowMs].every(Number.isFinite) ||
     cutoff30dMs >= cutoff7dMs || cutoff7dMs > nowMs)
    fail('invalid Actions workflow-count window',
      'provide ordered absolute UTC timestamps for 30d/7d.');
  const start7 = Math.ceil(cutoff7dMs/1000);
  const start30 = Math.ceil(cutoff30dMs/1000);
  const end = Math.floor(nowMs/1000);
  const format = sec => new Date(sec*1000).toISOString().replace('.000Z','Z');
  const reader=getJson?null:createWorkflowCountReader();
  const request=getJson??reader.read;
  const diagnostics={probes:0,by_window:{last_7d:0,rest_of_30d:0,older:0},
    capped_probes:0,max_split_depth:0,started_at:Date.now()};
  const meta=await request('/repos/'+repository,token);
  const createdAt=Date.parse(meta?.created_at??'');
  if(!Number.isFinite(createdAt)||createdAt>nowMs)
    fail('invalid repository creation metadata','verify the authenticated repository response.');
  const startAll=Math.max(0,Math.floor(createdAt/1000));
  const threshold=2000,target=1500,day=86400;
  const countWindow=async (startSec,endSec,width,window)=>{
    let cursor=Math.max(startSec,startAll),total=0,depth=0;
    while(cursor<=endSec){
      const last=Math.min(endSec,cursor+width-1),span=last-cursor+1;
      if(diagnostics.probes>=ACTIONS_COUNT_LIMITS.probes)
        fail('GitHub Actions count probe budget exhausted','use independently authenticated incremental history; do not truncate.');
      diagnostics.probes++;
      diagnostics.by_window[window]++;
      diagnostics.max_split_depth=Math.max(diagnostics.max_split_depth,depth);
      const range=format(cursor)+'..'+format(last);
      const endpoint='/repos/'+repository+'/actions/runs?per_page=1&created='+encodeURIComponent(range);
      const payload=await request(endpoint,token);
      if(!Number.isSafeInteger(payload?.total_count)||payload.total_count<0||
         !Array.isArray(payload.workflow_runs)||
         payload.workflow_runs.length!==(payload.total_count>0?1:0))
        fail('invalid GitHub Actions count response','restore authenticated GitHub run-list metadata.');
      if(payload.total_count>0){
        const created=Date.parse(payload.workflow_runs[0].created_at);
        if(!Number.isFinite(created)||created<cursor*1000||created>last*1000)
          fail('workflow-count response is not scoped to the requested range','verify GitHub created-time filter and source provenance.');
      }
      const count=payload.total_count;
      if(count>=threshold){
        diagnostics.capped_probes++;
        if(span===1)
          fail('GitHub count cap reached within a single UTC second','use an independently authenticated per-run durable log; do not truncate.');
        width=Math.max(1,Math.floor(span/2));
        depth++;
        continue; // Requery same start, never accumulate a capped probe.
      }
      total+=count;
      if(!Number.isSafeInteger(total))fail('Actions workflow count overflow','retain exact integer counts.');
      cursor=last+1;
      // Exact previous density guides the next interval only. Empty periods
      // grow geometrically; a sudden burst shrinks safely without skipping.
      width=Math.max(1,Math.min(365*day,Math.floor(span*Math.min(4,Math.max(0.5,target/Math.max(count,1))))));
      depth=0;
    }
    return total;
  };
  const last_7d=await countWindow(start7,end,day,'last_7d');
  const rest=await countWindow(start30,start7-1,day,'rest_of_30d');
  const older=await countWindow(startAll,start30-1,7*day,'older');
  const last_30d=last_7d+rest,total=last_30d+older;
  if(![last_7d,last_30d,total].every(Number.isSafeInteger))
    fail('Actions activity count overflow','retain exact integer counts.');
  const {started_at,...details}=diagnostics;
  const proof={...details,http_attempts:reader?reader.attempts():details.probes+1,
    max_concurrency:1,elapsed_ms:Date.now()-started_at,
    utc_window:{start:format(startAll),end:format(end)}};
  if(onDiagnostics)onDiagnostics(proof);
  else console.log('Actions count diagnostics: '+JSON.stringify(proof));
  return {total,last_7d,last_30d};
}

function readSnapshot(path) {
  if (!path || !existsSync(path)) return {};
  return JSON.parse(readFileSync(path, 'utf8'));
}

function loadHealth(candidateFile, previousFile, sha, generatedAt, sourceRepo = process.cwd()) {
  const previous = readSnapshot(previousFile);
  const candidates = readSnapshot(candidateFile);
  const prevHealth = [3, 4].includes(previous.schema_version) ? previous.health : {};
  return mergeHealth(prevHealth, candidates, sha, ancestor, { generatedAt, sourceRepo });
}

function protocolStats() {
  let text;
  try {
    text = execFileSync('node', ['scripts/protocol-gate.mjs', '--json'], {
      encoding: 'utf8',
      maxBuffer: 16 * 1024 * 1024,
    });
  } catch (error) {
    fail(
      `protocol catalog collection failed${error?.stderr ? `: ${String(error.stderr).trim()}` : ''}`,
      'run `node scripts/protocol-gate.mjs --json` and fix the protocol gate.',
    );
  }

  try {
    return JSON.parse(text);
  } catch {
    fail(
      'protocol gate --json returned invalid JSON',
      'keep --json output machine-readable with no log prefix.',
    );
  }
}

function sampleOf(health, key) { return health[key]?.sample ?? null; }
function executionOf(group) {
  return {
    passed: group.passed,
    failed: group.failed,
    skipped: group.skipped,
    pass_rate: group.pass_rate,
  };
}
function assembleRepository(source, health, protocols, sha = null, analytics = null) {
  const ru = sampleOf(health, 'rust-test-unit');
  const ri = sampleOf(health, 'rust-test-integration');
  const wu = sampleOf(health, 'web-test-unit');
  const wi = sampleOf(health, 'web-test-integration');
  const e = sampleOf(health, 'e2e-playwright');
  const observed = aggregateObservedTests(health);
  const tests = {
    unit: {
      total: observed.unit.total,
      known_subtotal: observed.unit.known_subtotal,
      rust: ru?.value.total ?? null,
      web: wu?.value.total ?? null,
      status: observed.unit.status,
      mixed_revision: observed.unit.mixed_revision,
    },
    integration: {
      total: observed.integration.total,
      known_subtotal: observed.integration.known_subtotal,
      rust: ri?.value.total ?? null,
      web: wi?.value.total ?? null,
      status: observed.integration.status,
      mixed_revision: observed.integration.mixed_revision,
    },
    e2e: {
      total: observed.e2e.total,
      playwright: e?.value.total ?? null,
      status: observed.e2e.status,
    },
    total: observed.all.total,
    observed,
    inventory: {
      status: 'unavailable',
      reason: 'no_static_case_inventory',
      source_sha: sha,
    },
  };
  const missingCoverage = { status: 'unavailable', lines: { covered: null, total: null, rate: null } };
  return {
    source,
    tests,
    execution: {
      unit: executionOf(observed.unit),
      integration: executionOf(observed.integration),
      e2e: executionOf(observed.e2e),
    },
    coverage: {
      rust: sampleOf(health, 'rust-coverage')?.value ?? missingCoverage,
      web: sampleOf(health, 'web-coverage')?.value ?? missingCoverage,
    },
    protocols,
    ...(analytics ? { analytics } : {}),
  };
}
function slotTag(slot) {
  if (!slot) return '';
  const app = slot.applicability?.state;
  const overdue = slot.age?.overdue === true;
  if (slot.status === 'unavailable' || app === 'unavailable') return ' · N/A';
  const parts = [];
  if (app && app !== 'current') parts.push(app);
  else if (!app && slot.status === 'stale') parts.push('stale');
  if (overdue) parts.push('overdue');
  return parts.length ? ' · ' + parts.join(' · ') : '';
}
function healthTag(metrics, ...keys) {
  if (!metrics.health) return '';
  if (keys.length === 1) return slotTag(metrics.health[keys[0]]);
  const slots = keys.map((k) => metrics.health[k]);
  if (slots.some((s) => !s || s.status === 'unavailable')) return ' · partial';
  if (slots.some((s) => s.age?.overdue === true)) return ' · overdue';
  if (slots.some((s) => s.applicability?.state === 'changed')) return ' · changed';
  if (slots.some((s) => s.applicability?.state === 'unknown')) return ' · unknown';
  return '';
}

function formatNumber(value) {
  return value == null || !Number.isFinite(value) ? 'N/A' : new Intl.NumberFormat('en-US').format(value);
}

function formatPercent(value) {
  return value == null || !Number.isFinite(Number(value))
    ? 'N/A'
    : `${Math.round(Number(value) * 100)}%`;
}

function formatShare(value) {
  return value == null || !Number.isFinite(Number(value))
    ? 'N/A'
    : `${(Number(value) * 100).toFixed(1)}%`;
}

function formatRatio(value) {
  return value == null || !Number.isFinite(Number(value))
    ? 'N/A'
    : `${Number(value).toFixed(2)}x`;
}

function formatCompactDelta(value) {
  if (value == null || !Number.isFinite(Number(value))) return 'N/A';
  const num = Number(value);
  const sign = num > 0 ? '+' : num < 0 ? '−' : '±';
  const abs = Math.abs(num);
  if (abs >= 10000) {
    return `${sign}${(abs / 1000).toFixed(1)}k`;
  }
  return `${sign}${formatNumber(abs)}`;
}

function renderAnalyticsSection(analytics, palette, topY) {
  const safe = analytics ?? unavailableAnalyticsSummary({ now: Date.UTC(2026, 0, 1) });
  const measured = safe.status !== 'unavailable' && safe.inventory && safe.lines && safe.purpose && safe.origin && safe.language;
  const headerY = topY + 20;
  const cardsY = topY + 34;
  const panelsY = topY + 118;

  let statusBadge = 'unavailable';
  let statusColor = palette.muted;
  if (measured) {
    const qualityPart = safe.quality?.status === 'partial'
      ? `partial · ${formatNumber(safe.lines.unknown)} unknown`
      : (safe.quality?.status ?? 'measured');
    if (safe.status === 'stale' || safe.freshness?.state === 'stale') {
      statusBadge = `stale (${safe.snapshot_date}) · ${qualityPart}`;
      statusColor = palette.amber;
    } else {
      statusBadge = qualityPart;
      statusColor = palette.amber;
    }
  }

  const rightMeta = measured
    ? `closed day ${safe.snapshot_date} · ${safe.source_sha.slice(0, 7)} · ${safe.series}` +
      ` · err ${formatNumber(safe.diagnostics?.parse_error ?? 0)}` +
      ` · no-parser ${formatNumber(safe.diagnostics?.parser_unavailable ?? 0)}`
    : 'no valid closed-day V2 snapshot · legacy LOC never substituted';

  const d7 = safe.history?.deltas?.d7;
  const d30 = safe.history?.deltas?.d30;

  const kpiCards = measured
    ? [
        {
          label: 'Physical Lines',
          primary: formatNumber(safe.inventory.physical_lines),
          secondary: `${formatNumber(safe.inventory.regular_files)} regular · ${formatNumber(safe.inventory.tracked_entries)} tracked`,
        },
        {
          label: 'Recognized SLOC',
          primary: formatNumber(safe.lines.code),
          secondary: `${safe.quality?.status === 'partial' ? 'partial · ' : ''}${formatShare(safe.ratios?.recognized_share)} · ${formatNumber(safe.lines.unknown)} unk`,
          kind: 'accent',
        },
        {
          label: 'Product SLOC',
          primary: formatNumber(safe.purpose.product),
          secondary: `${formatShare(safe.purpose.buckets[0]?.share)} · 7d ${formatCompactDelta(d7?.comparable ? d7.product_sloc : null)} · 30d ${formatCompactDelta(d30?.comparable ? d30.product_sloc : null)}`,
          kind: 'accent',
        },
        {
          label: 'Test SLOC',
          primary: formatNumber(safe.purpose.test),
          secondary: `${formatShare(safe.purpose.buckets[1]?.share)} · 7d ${formatCompactDelta(d7?.comparable ? d7.test_sloc : null)} · 30d ${formatCompactDelta(d30?.comparable ? d30.test_sloc : null)}`,
          kind: 'accent',
        },
        {
          label: 'Test / Product',
          primary: formatRatio(safe.ratios?.test_to_product),
          secondary: 'SLOC size ratio (not coverage)',
          kind: 'accent',
        },
      ]
    : [
        { label: 'Physical Lines', primary: 'N/A', secondary: 'no valid closed-day record' },
        { label: 'Recognized SLOC', primary: 'N/A', secondary: 'partial V2 analytics unavailable' },
        { label: 'Product SLOC', primary: 'N/A', secondary: 'stock 7d N/A · 30d N/A' },
        { label: 'Test SLOC', primary: 'N/A', secondary: 'stock 7d N/A · 30d N/A' },
        { label: 'Test / Product', primary: 'N/A', secondary: 'SLOC size ratio (not coverage)' },
      ];

  const kpiSvg = kpiCards
    .map((card, index) => renderCard(card, index, cardsY, palette, {}))
    .join('');

  // Panel 1: Purpose stacked bar + orthogonal generated SLOC annotation
  const purposeColors = {
    product: palette.accent,
    test: palette.green,
    engineering: palette.amber,
    unclassified: palette.muted,
    other: palette.purple,
  };
  let purposePanelContent = `<text x="206" y="${panelsY + 66}" text-anchor="middle" class="secondary">Purpose breakdown unavailable (N/A)</text>`;
  if (measured) {
    const barX = 28;
    const barY = panelsY + 30;
    const barW = 356;
    const barH = 12;
    const denom = safe.lines.code;
    let cursorX = barX;
    const segments = denom > 0
      ? safe.purpose.buckets.map((bucket) => {
          const w = (bucket.code / denom) * barW;
          const seg = `<rect x="${cursorX.toFixed(2)}" y="${barY}" width="${Math.max(0, w).toFixed(2)}" height="${barH}" fill="${purposeColors[bucket.key] ?? palette.purple}"/>`;
          cursorX += w;
          return seg;
        }).join('')
      : `<rect x="${barX}" y="${barY}" width="${barW}" height="${barH}" fill="${palette.border}"/>`;

    const legendItems = [
      { key: 'product', label: 'Product', code: safe.purpose.product, share: safe.purpose.buckets[0]?.share },
      { key: 'test', label: 'Test', code: safe.purpose.test, share: safe.purpose.buckets[1]?.share },
      { key: 'engineering', label: 'Eng', code: safe.purpose.engineering, share: safe.purpose.buckets[2]?.share },
      { key: 'unclassified', label: 'Unclass', code: safe.purpose.unclassified, share: safe.purpose.buckets[3]?.share },
    ];
    const legendSvg = legendItems.map((item, idx) => {
      const col = idx % 2;
      const row = Math.floor(idx / 2);
      const lx = 28 + col * 180;
      const ly = panelsY + 62 + row * 17;
      return (
        `<circle cx="${lx + 4}" cy="${ly - 3}" r="3.5" fill="${purposeColors[item.key]}"/>` +
        `<text x="${lx + 12}" y="${ly}" class="secondary">${xml(`${item.label} ${formatNumber(item.code)} (${formatShare(item.share)})`)}</text>`
      );
    }).join('');

    const otherNote = safe.purpose.other_total > 0
      ? ` · Other ${formatNumber(safe.purpose.other_total)}`
      : '';
    const originFooter = `Authored ${formatNumber(safe.origin.authored)} · Gen ${formatNumber(safe.origin.generated)} (${formatShare(safe.origin.generated_share)}, orthogonal)${otherNote}`;
    purposePanelContent =
      `<text x="384" y="${panelsY + 19}" text-anchor="end" class="secondary">${xml(`gen ${formatNumber(safe.origin.generated)} (${formatShare(safe.origin.generated_share)})`)}</text>` +
      `<clipPath id="purpose-bar-clip"><rect x="${barX}" y="${barY}" width="${barW}" height="${barH}" rx="4"/></clipPath>` +
      `<g clip-path="url(#purpose-bar-clip)">${segments}</g>` +
      legendSvg +
      `<text x="28" y="${panelsY + 104}" class="secondary">${xml(originFooter)}</text>`;
  }

  // Panel 2: Language distribution (Rust, JS, TS+TSX, Shell, Other if nonzero)
  let langPanelContent = `<text x="591" y="${panelsY + 66}" text-anchor="middle" class="secondary">Language distribution unavailable (N/A)</text>`;
  if (measured) {
    const langColors = {
      rust: palette.amber,
      js: palette.green,
      ts_tsx: palette.accent,
      shell: palette.purple,
      other: palette.muted,
    };
    const rows = safe.language.display;
    const rowStep = rows.length > 4 ? 16 : 20;
    const startY = panelsY + 34;
    const barX = 472;
    const barMaxW = 148;
    const denom = safe.language.denominator;
    const rowsSvg = rows.map((row, idx) => {
      const ry = startY + idx * rowStep;
      const fillW = denom > 0 ? Math.max(row.code > 0 ? 2 : 0, (row.code / denom) * barMaxW) : 0;
      const valueText = `${formatNumber(row.code)} (${formatShare(row.share)})`;
      return (
        `<text x="418" y="${ry + 7}" class="secondary">${xml(row.label)}</text>` +
        `<rect x="${barX}" y="${ry}" width="${barMaxW}" height="8" rx="3" fill="${palette.border}" opacity="0.45"/>` +
        (fillW > 0 ? `<rect x="${barX}" y="${ry}" width="${fillW.toFixed(2)}" height="8" rx="3" fill="${langColors[row.key] ?? palette.muted}"/>` : '') +
        `<text x="764" y="${ry + 7}" text-anchor="end" class="secondary">${xml(valueText)}</text>`
      );
    }).join('');
    langPanelContent =
      `<text x="764" y="${panelsY + 19}" text-anchor="end" class="secondary">${xml(`inline cmt ${formatNumber(safe.lines.inline_comment)}`)}</text>` +
      rowsSvg;
  }

  // Panel 3: 30-day stock trend (recognized, test, product) with broken lines on missing dates
  const trendRight = measured
    ? `stock Δ7d ${formatCompactDelta(d7?.comparable ? d7.recognized_sloc : null)} · Δ30d ${formatCompactDelta(d30?.comparable ? d30.recognized_sloc : null)}`
    : 'stock Δ7d N/A · Δ30d N/A';
  let trendPanelContent = `<text x="975" y="${panelsY + 66}" text-anchor="middle" class="secondary">Insufficient comparable history (N/A)</text>`;
  const historyDays = safe.history?.days ?? [];
  const measuredDays = historyDays.filter((d) => d.status === 'measured');
  if (measured && measuredDays.length > 0) {
    const plotX = 798;
    const plotY = panelsY + 28;
    const plotW = 354;
    const plotH = 54;
    const allVals = measuredDays.flatMap((d) => [d.recognized_sloc, d.product_sloc, d.test_sloc]);
    const minVal = Math.min(...allVals);
    const maxVal = Math.max(...allVals);
    const span = Math.max(1, maxVal - minVal);
    const denomX = Math.max(1, historyDays.length - 1);
    const xAt = (i) => plotX + (i / denomX) * plotW;
    const yAt = (v) => plotY + plotH - ((v - minVal) / span) * (plotH - 6) - 3;

    const buildSeries = (field, color) => {
      let pathD = '';
      let inSegment = false;
      const dots = [];
      for (let i = 0; i < historyDays.length; i++) {
        const d = historyDays[i];
        if (d.status !== 'measured' || d[field] == null) {
          inSegment = false;
          continue;
        }
        const px = xAt(i).toFixed(1);
        const py = yAt(d[field]).toFixed(1);
        const prevMeasured = i > 0 && historyDays[i - 1].status === 'measured';
        const nextMeasured = i + 1 < historyDays.length && historyDays[i + 1].status === 'measured';
        if (!prevMeasured && !nextMeasured) {
          dots.push(`<circle cx="${px}" cy="${py}" r="2.2" fill="${color}"/>`);
        }
        pathD += `${inSegment ? ' L' : ' M'}${px},${py}`;
        inSegment = true;
      }
      return (pathD ? `<path d="${pathD.trim()}" fill="none" stroke="${color}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>` : '') + dots.join('');
    };

    const firstDate = historyDays[0]?.date?.slice(5) ?? '';
    const lastDate = historyDays.at(-1)?.date?.slice(5) ?? '';
    const hasGaps = measuredDays.length < historyDays.length;
    const footerRight = `${firstDate}→${lastDate}${hasGaps ? ' · gaps break line' : ' · 30d closed'}`;

    trendPanelContent =
      `<line x1="${plotX}" y1="${plotY + plotH}" x2="${plotX + plotW}" y2="${plotY + plotH}" stroke="${palette.border}"/>` +
      `<line x1="${plotX}" y1="${plotY + Math.round(plotH / 2)}" x2="${plotX + plotW}" y2="${plotY + Math.round(plotH / 2)}" stroke="${palette.border}" stroke-dasharray="3 3" opacity="0.6"/>` +
      buildSeries('recognized_sloc', palette.accent) +
      buildSeries('test_sloc', palette.green) +
      buildSeries('product_sloc', palette.purple) +
      `<circle cx="802" cy="${panelsY + 101}" r="3" fill="${palette.accent}"/><text x="809" y="${panelsY + 104}" class="secondary">Rec</text>` +
      `<circle cx="842" cy="${panelsY + 101}" r="3" fill="${palette.green}"/><text x="849" y="${panelsY + 104}" class="secondary">Test</text>` +
      `<circle cx="886" cy="${panelsY + 101}" r="3" fill="${palette.purple}"/><text x="893" y="${panelsY + 104}" class="secondary">Prod</text>` +
      `<text x="1152" y="${panelsY + 104}" text-anchor="end" class="secondary">${xml(footerRight)}</text>`;
  }

  return (
    `<text x="16" y="${headerY}" class="group">CODEBASE ANALYTICS (V2)</text>` +
    `<text x="206" y="${headerY}" font-size="11" font-weight="600" fill="${statusColor}">${xml(statusBadge)}</text>` +
    `<text x="1164" y="${headerY}" text-anchor="end" class="subtitle">${xml(rightMeta)}</text>` +
    kpiSvg +
    `<g><rect x="16" y="${panelsY}" width="380" height="114" rx="10" fill="${palette.card}" stroke="${palette.border}"/>` +
    `<text x="28" y="${panelsY + 19}" class="label">PURPOSE · RECOGNIZED SLOC</text>${purposePanelContent}</g>` +
    `<g><rect x="406" y="${panelsY}" width="370" height="114" rx="10" fill="${palette.card}" stroke="${palette.border}"/>` +
    `<text x="418" y="${panelsY + 19}" class="label">LANGUAGES · RECOGNIZED SLOC</text>${langPanelContent}</g>` +
    `<g><rect x="786" y="${panelsY}" width="378" height="114" rx="10" fill="${palette.card}" stroke="${palette.border}"/>` +
    `<text x="798" y="${panelsY + 19}" class="label">30D STOCK TREND</text>` +
    `<text x="1152" y="${panelsY + 19}" text-anchor="end" class="secondary">${xml(trendRight)}</text>${trendPanelContent}</g>`
  );
}

function xml(value) {
  return String(value)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&apos;');
}

function renderCard(card, index, y, palette, metrics) {
  const width = 1180;
  const margin = 16;
  const gap = 10;
  const cardWidth = (width - margin * 2 - gap * 4) / 5;
  const cardHeight = 72;
  const x = margin + index * (cardWidth + gap);

  let primary = xml(card.primary);
  const primaryColor =
    card.kind === 'accent' ? palette.accent : palette.text;

  if (card.kind === 'churn') {
    primary =
      `<tspan fill="${palette.green}">+${xml(formatNumber(metrics.efficiency.source_churn.additions))}</tspan>` +
      `<tspan fill="${palette.muted}"> / </tspan>` +
      `<tspan fill="${palette.red}">−${xml(formatNumber(metrics.efficiency.source_churn.deletions))}</tspan>`;
  }

  return (
    `<g><rect x="${x}" y="${y}" width="${cardWidth}" height="${cardHeight}" rx="10" fill="${palette.card}" stroke="${palette.border}"/>` +
    `<text x="${x + 13}" y="${y + 20}" class="label">${xml(card.label)}</text>` +
    `<text x="${x + 13}" y="${y + 45}" class="primary" fill="${primaryColor}">${primary}</text>` +
    `<text x="${x + 13}" y="${y + 63}" class="secondary">${xml(card.secondary)}</text></g>`
  );
}

export function renderSvg(metrics, theme) {
  const dark = theme === 'dark';
  const palette = dark
    ? {
        bg: '#0d1117',
        card: '#161b22',
        border: '#30363d',
        text: '#e6edf3',
        muted: '#8b949e',
        accent: '#58a6ff',
        green: '#3fb950',
        red: '#f85149',
        amber: '#d29922',
        purple: '#bc8cff',
      }
    : {
        bg: '#ffffff',
        card: '#f6f8fa',
        border: '#d0d7de',
        text: '#1f2328',
        muted: '#57606a',
        accent: '#0969da',
        green: '#1a7f37',
        red: '#cf222e',
        amber: '#9a6700',
        purple: '#8250df',
      };

  const repository = metrics.repository;
  const efficiency = metrics.efficiency;
  const analyticsTopY = 314;
  const sourcesDividerY = 556;
  const sourcesTopY = 574;
  const svgHeight = 608;

  const sourceNames = [
    ['rust-test-unit', 'Rust unit'],
    ['rust-test-integration', 'Rust integration'],
    ['rust-coverage', 'Rust coverage'],
    ['web-test-unit', 'Web unit'],
    ['web-test-integration', 'Web integration'],
    ['web-coverage', 'Web coverage'],
    ['e2e-playwright', 'Full E2E'],
  ];
  const sourceLink = (key, label, x, y) => {
    const slot = metrics.health?.[key];
    const sample = slot?.sample;
    const runId = Number.isSafeInteger(sample?.run_id) && sample.run_id > 0 ? sample.run_id : null;
    const app = slot?.applicability?.state;
    const status = slot?.status ?? 'unavailable';
    const stateLabel = status === 'unavailable' ? 'unavailable' : (app && app !== 'current' ? app : (status === 'fresh' ? '' : status));
    const overdue = slot?.age?.overdue === true ? ' · overdue' : '';
    const suffix = (stateLabel ? ` · ${stateLabel}` : '') + overdue;
    const text = xml(`${label}: ${runId ?? 'N/A'}${suffix}`);
    return runId
      ? `<a href="https://github.com/BestNathan/nession/actions/runs/${runId}" target="_blank">` +
        `<text x="${x}" y="${y}" class="source">${text}</text></a>`
      : `<text x="${x}" y="${y}" class="source source-na">${text}</text>`;
  };
  const sourceRows = [sourceNames.slice(0, 4), sourceNames.slice(4)];
  const sourcesSvg = sourceRows
    .map((row, rowIndex) =>
      row.map(([key, label], index) =>
        sourceLink(key, label, 86 + index * 270, sourcesTopY + rowIndex * 18)).join(''))
    .join('');

  const obs = repository.tests.observed;
  const obsAll = obs?.all;
  const testsPrimary = obsAll
    ? (obsAll.status === 'complete'
      ? `${formatNumber(obsAll.total)} observed${obsAll.mixed_revision ? ' · mixed' : ''}`
      : obsAll.status === 'partial'
        ? `known ${formatNumber(obsAll.known_subtotal)} (${obsAll.measured_domains}/${obsAll.expected_domains})`
        : 'N/A')
    : `${formatNumber(repository.tests.total)} total`;
  const groupCountText = (group, fallback) => {
    if (!group) return formatNumber(fallback);
    if (group.status === 'complete') return formatNumber(group.total);
    if (group.status === 'partial') return `${formatNumber(group.known_subtotal)} (${group.measured_domains}/${group.expected_domains})`;
    return 'N/A';
  };
  const groupPassText = (group, fallback) => {
    if (!group) return formatPercent(fallback);
    if (group.status === 'partial') return `N/A (${group.measured_domains}/${group.expected_domains})`;
    return formatPercent(group.pass_rate);
  };
  const mixedHealthSuffix = (obs?.unit?.mixed_revision || obs?.integration?.mixed_revision) ? ' · mixed' : '';
  const totalSkipped = [obs?.unit, obs?.integration, obs?.e2e]
    .filter((g) => g?.status === 'complete' && Number.isSafeInteger(g.skipped))
    .reduce((n, g) => n + g.skipped, 0);
  const skippedSuffix = totalSkipped > 0 ? ` · ${formatNumber(totalSkipped)} skip` : '';

  const repositoryCards = [
    {
      label: 'Source',
      primary: `${formatNumber(repository.source.loc)} LOC`,
      secondary: `${formatNumber(repository.source.files)} tracked files`,
    },
    {
      label: obs ? 'Latest Observed Tests' : 'Tests',
      primary: testsPrimary,
      secondary:
        `U ${groupCountText(obs?.unit, repository.tests.unit.total)} · ` +
        `I ${groupCountText(obs?.integration, repository.tests.integration.total)} · ` +
        `E2E ${groupCountText(obs?.e2e, repository.tests.e2e.total)}`,
      kind: 'accent',
    },
    {
      label: 'Coverage',
      primary: `Rust ${formatPercent(repository.coverage.rust.lines.rate)}${healthTag(metrics, 'rust-coverage')}`,
      secondary: `Web ${formatPercent(repository.coverage.web.lines.rate)}${healthTag(metrics, 'web-coverage')}`,
      kind: 'accent',
    },
    {
      label: 'Test Health',
      primary:
        `U ${groupPassText(obs?.unit, repository.execution.unit.pass_rate)} · ` +
        `I ${groupPassText(obs?.integration, repository.execution.integration.pass_rate)}${mixedHealthSuffix}`,
      secondary: `E2E ${groupPassText(obs?.e2e, repository.execution.e2e.pass_rate)}${healthTag(metrics, 'e2e-playwright')}${skippedSuffix}`,
      kind: 'accent',
    },
    {
      label: 'Protocols',
      primary: `${formatNumber(repository.protocols.units.total)} units`,
      secondary:
        `server ${formatNumber(repository.protocols.units.server)} · ` +
        `agent ${formatNumber(repository.protocols.units.agent)} · ` +
        `other ${formatNumber(repository.protocols.units.other)}`,
      kind: 'accent',
    },
  ];

  const efficiencyCards = [
    {
      label: 'Code Churn · 7d',
      primary: '',
      secondary:
        `30d +${formatNumber(efficiency.source_churn_30d.additions)} / ` +
        `−${formatNumber(efficiency.source_churn_30d.deletions)}`,
      kind: 'churn',
    },
    {
      label: 'Commits',
      primary: formatNumber(efficiency.commits.total),
      secondary:
        `+${formatNumber(efficiency.commits.last_7d)} 7d · ` +
        `+${formatNumber(efficiency.commits.last_30d)} 30d`,
      kind: 'accent',
    },
    {
      label: 'Issues',
      primary: `${formatNumber(efficiency.issues.open)} open`,
      secondary:
        `7d +${formatNumber(efficiency.issues.created_7d)}/−${formatNumber(efficiency.issues.closed_7d)} · ` +
        `30d +${formatNumber(efficiency.issues.created_30d)}/−${formatNumber(efficiency.issues.closed_30d)}`,
      kind: 'accent',
    },
    {
      label: 'Pull Requests',
      primary: `${formatNumber(efficiency.pull_requests.open)} open`,
      secondary:
        `7d +${formatNumber(efficiency.pull_requests.created_7d)}/${formatNumber(efficiency.pull_requests.merged_7d)}m · ` +
        `30d +${formatNumber(efficiency.pull_requests.created_30d)}/${formatNumber(efficiency.pull_requests.merged_30d)}m`,
      kind: 'accent',
    },
    {
      label: 'Workflow Activity',
      primary: formatNumber(efficiency.workflow_runs.total),
      secondary:
        `+${formatNumber(efficiency.workflow_runs.last_7d)} 7d · ` +
        `+${formatNumber(efficiency.workflow_runs.last_30d)} 30d`,
      kind: 'accent',
    },
  ];

  const repositorySvg = repositoryCards
    .map((card, index) =>
      renderCard(card, index, 82, palette, metrics),
    )
    .join('');
  const efficiencySvg = efficiencyCards
    .map((card, index) =>
      renderCard(card, index, 226, palette, metrics),
    )
    .join('');

  const updated = new Date(metrics.generated_at)
    .toISOString()
    .replace('.000Z', 'Z');
  const analyticsSvg = renderAnalyticsSection(repository.analytics, palette, analyticsTopY);

  return `<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="1180" height="${svgHeight}" viewBox="0 0 1180 ${svgHeight}" role="img" aria-labelledby="title desc">
  <title id="title">Nession Repository Telemetry</title>
  <desc id="desc">Current repository health, rolling seven-day and thirty-day engineering efficiency, and canonical Repository Analytics V2 codebase metrics for Nession.</desc>
  <style>
    text { font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Helvetica, Arial, sans-serif; }
    .heading { font-size: 18px; font-weight: 650; fill: ${palette.text}; }
    .group { font-size: 11px; font-weight: 700; letter-spacing: .8px; fill: ${palette.text}; }
    .meta, .subtitle, .label, .secondary { fill: ${palette.muted}; }
    .meta, .subtitle, .label { font-size: 11px; }
    .label { font-weight: 600; }
    .primary { font-size: 18px; font-weight: 700; }
    .secondary { font-size: 10px; }
    .source { font-size: 10px; fill: ${palette.accent}; }
    .source-na { fill: ${palette.muted}; }
  </style>
  <rect width="1180" height="${svgHeight}" rx="14" fill="${palette.bg}" stroke="${palette.border}"/>
  <text x="16" y="28" class="heading">Repository Telemetry</text>
  <text x="1164" y="28" text-anchor="end" class="meta">main · ${xml(metrics.commit_sha ?? 'unavailable')} · updated ${xml(updated)}</text>

  <text x="16" y="55" class="group">REPOSITORY METRICS</text>
  <text x="1164" y="55" text-anchor="end" class="subtitle">current structure &amp; health</text>
  ${repositorySvg}

  <line x1="16" y1="177" x2="1164" y2="177" stroke="${palette.border}"/>

  <text x="16" y="200" class="group">ENGINEERING EFFICIENCY</text>
  <text x="1164" y="200" text-anchor="end" class="subtitle">rolling 7d / 30d · throughput &amp; repository flow</text>
  ${efficiencySvg}

  <line x1="16" y1="310" x2="1164" y2="310" stroke="${palette.border}"/>
  ${analyticsSvg}

  <line x1="16" y1="${sourcesDividerY}" x2="1164" y2="${sourcesDividerY}" stroke="${palette.border}"/>
  <text x="16" y="${sourcesTopY}" class="group">SOURCES</text>
  ${sourcesSvg}
</svg>
`;
}

async function runSelfTest() {
  const checks = [
    [isSourcePath('crates/nession-server/src/main.rs'), true],
    [isSourcePath('web/src/generated/protocol.ts'), false],
    [countPhysicalLines('a\nb\n'), 2],
    [countPhysicalLines(''), 0],
  ];

  for (const [actual, expected] of checks) {
    if (actual !== expected) {
      fail(
        'self-test failed: source accounting',
        'fix repository source filters.',
      );
    }
  }

  const fixture = {
    generated_at: '2026-09-29T00:00:00.000Z',
    repository: {
      source: { loc: 12345, files: 100 },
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
    },
    efficiency: {
      source_churn: { additions: 500, deletions: 300 },
      source_churn_30d: { additions: 1800, deletions: 1200 },
      commits: { total: 1000, last_7d: 50, last_30d: 210 },
      issues: {
        open: 20,
        created_7d: 10,
        closed_7d: 8,
        created_30d: 42,
        closed_30d: 36,
      },
      pull_requests: {
        open: 2,
        created_7d: 30,
        merged_7d: 28,
        created_30d: 112,
        merged_30d: 105,
      },
      workflow_runs: { total: 3000, last_7d: 400, last_30d: 1500 },
    },
  };

  // Reproduce GitHub's real 2,500 filtered-count ceiling. An unpartitioned
  // 30d query returns 2,500 even though there are 11,800 actual runs.
  const now=Date.parse('2026-10-15T00:00:00Z');
  const cutoff7=now-7*DAY_MS,cutoff30=now-30*DAY_MS;
  const events=[];
  for(let day=0;day<10;day++)
    for(let i=0;i<1180;i++)
      events.push(now-Math.floor((day+0.5)*DAY_MS));
  // Older-than-30d runs prove the composed all-time total includes them.
  for(let i=0;i<100;i++)
    events.push(now-Math.floor((34.5+i/100)*DAY_MS));
  const requested=[];
  const meta=endpoint=>{
    if(endpoint==='/repos/BestNathan/nession')
      return {created_at:new Date(now-40*DAY_MS).toISOString()};
    return null;
  };
  const cappedMetadata=async endpoint=>{
    requested.push(endpoint);
    const metadata=meta(endpoint);
    if(metadata)return metadata;
    if(!endpoint.includes('created='))
      return {total_count:12345,workflow_runs:[{created_at:new Date(now).toISOString()}]};
    const range=decodeURIComponent(endpoint.split('created=')[1]);
    const [from,to]=range.split('..').map(Date.parse);
    const selected=events.filter(ms=>ms>=from&&ms<=to);
    return {total_count:Math.min(2500,selected.length),
      workflow_runs:selected.length?[{created_at:new Date(selected[0]).toISOString()}]:[]};
  };
  const counts=await workflowStats('BestNathan/nession',cutoff7,cutoff30,
    'fixture-token',now,cappedMetadata);
  assert.deepEqual(counts,{total:11900,last_7d:8260,last_30d:11800});
  assert.ok(requested.length>5);
  assert.ok(requested.some(x=>x.includes('per_page=1&created=')));
  assert.ok(!requested.some(x=>x.includes('&page=')));
  assert.deepEqual(await workflowStats('BestNathan/nession',cutoff7,cutoff30,
    'fixture-token',now,async endpoint=>meta(endpoint)??{total_count:0,workflow_runs:[]}),
  {total:0,last_7d:0,last_30d:0});
  await assert.rejects(()=>workflowStats('BestNathan/nession',cutoff7,cutoff30,
    'fixture-token',now,async endpoint=>meta(endpoint)??{
      total_count:endpoint.includes('created=')?100:1000,
      workflow_runs:[{created_at:'2026-01-01T00:00:00Z'}],
    }),/not scoped/);
  // A capped single API response can never argue with the composed sums: the
  // unfiltered total_count is no longer read at all (see the fixture above).
  await assert.rejects(()=>workflowStats('foreign/repo',cutoff7,cutoff30,
    'fixture-token',now,async()=>({total_count:'12000'})),
  /invalid repository creation metadata/);
  // Even when all >=2,000 matching runs have identical second timestamps,
  // never claim the capped count is precise.
  await assert.rejects(()=>workflowStats('BestNathan/nession',cutoff7,cutoff30,
    'fixture-token',now,async endpoint=>meta(endpoint)??{
      total_count:endpoint.includes('created=')?2500:3000,
      workflow_runs:[{created_at:new Date(now-1000).toISOString()}],
    }),/cap reached|not scoped/);

  // Measured production cohort (Metrics Store a87c9d3d, 2026-11-24):
  // 167,536 total, 40,813/7d, 117,520/30d. Synthetic distribution is
  // intentionally bursty in the older interval; exact counts are known
  // independently of the simulated capped endpoint.
  const liveEnd=Date.parse('2026-11-24T05:03:09Z')/1000;
  const liveStart=Date.parse('2026-06-27T09:03:56Z')/1000;
  const day=86400,live7=liveEnd-7*day,live30=liveEnd-30*day;
  const liveEvents=[];
  const spread=(from,to,count)=>{
    for(let n=0;n<count;n++)liveEvents.push(from+Math.floor((n+0.5)*(to-from+1)/count));
  };
  spread(live7,liveEnd,40813);
  spread(live30,live7-1,76707);
  for(let n=0;n<25;n++){
    const from=liveStart+n*3*day+10*3600;
    spread(from,from+2*3600,2000+(n<16?1:0));
  }
  liveEvents.sort((a,b)=>a-b);
  function lower(value){
    let a=0,b=liveEvents.length;
    while(a<b){const m=(a+b)>>>1;if(liveEvents[m]<value)a=m+1;else b=m;}
    return a;
  }
  const exact=(from,to)=>lower(to+1)-lower(from);
  let baselineQueries=0;
  function oldBinary(from,to){
    baselineQueries++;
    const n=exact(from,to);
    if(n<2000)return n;
    const mid=Math.floor((from+to)/2);
    return oldBinary(from,mid)+oldBinary(mid+1,to);
  }
  assert.equal(oldBinary(live7,liveEnd)+oldBinary(live30,live7-1)+oldBinary(liveStart,live30-1),167536);
  assert.ok(baselineQueries>256);
  let diagnostic,active=0,peak=0;
  const measuredReader=async endpoint=>{
    active++;peak=Math.max(peak,active);
    try{
      await Promise.resolve();
      if(endpoint==='/repos/BestNathan/nession')
        return {created_at:new Date(liveStart*1000).toISOString()};
      const [from,to]=decodeURIComponent(endpoint.split('created=')[1]).split('..').map(x=>Date.parse(x)/1000);
      const n=exact(from,to);
      return {total_count:Math.min(2500,n),
        workflow_runs:n?[{created_at:new Date(liveEvents[lower(from)]*1000).toISOString()}]:[]};
    }finally{active--;}
  };
  assert.deepEqual(await workflowStats('BestNathan/nession',live7*1000,live30*1000,'fixture-token',
    liveEnd*1000,measuredReader,d=>diagnostic=d),
    {total:167536,last_7d:40813,last_30d:117520});
  assert.equal(peak,1);
  assert.ok(diagnostic.probes<baselineQueries&&diagnostic.probes<=ACTIONS_COUNT_LIMITS.probes);
  assert.equal(diagnostic.http_attempts,diagnostic.probes+1);
  console.log('Measured cohort fixture: baseline '+baselineQueries+', adaptive '+diagnostic.probes+' probes');

  // Transport contract: actual retry attempts, fatal errors and deadline.
  let clock=0,calls=0;
  const limits={...ACTIONS_COUNT_LIMITS,attempts:3,deadlineMs:10000};
  const response=(status,headers={},body={ok:true})=>({status,ok:status===200,
    headers:{get:name=>headers[name]??null},json:async()=>body});
  const transport=createWorkflowCountReader({limits,clock:()=>clock,
    sleep:async ms=>{clock+=ms;},
    transport:async()=>++calls===1?response(429,{'Retry-After':'2'}):response(200)});
  assert.deepEqual(await transport.read('/fixture','token'),{ok:true});
  assert.equal(transport.attempts(),2);assert.equal(clock,2000);
  const fatal=createWorkflowCountReader({limits,clock:()=>0,
    transport:async()=>response(401)});
  await assert.rejects(()=>fatal.read('/fixture','token'),/HTTP 401/);
  assert.equal(fatal.attempts(),1);
  const malformed=createWorkflowCountReader({limits,clock:()=>0,
    transport:async()=>response(429,{'Retry-After':'invalid'})});
  await assert.rejects(()=>malformed.read('/fixture','token'),/invalid Actions Retry-After/);
  assert.equal(malformed.attempts(),1);
  const exhausted=createWorkflowCountReader({limits:{...limits,attempts:1},clock:()=>0,
    sleep:async()=>{},transport:async()=>response(503)});
  await assert.rejects(()=>exhausted.read('/fixture','token'),/transport budget exhausted/);
  assert.equal(exhausted.attempts(),1);
  const deadline=createWorkflowCountReader({limits,clock:()=>0,
    transport:async()=>response(429,{'Retry-After':'60'})});
  await assert.rejects(()=>deadline.read('/fixture','token'),/retry exceeds deadline/);
  assert.equal(deadline.attempts(),1);
  const badJson=createWorkflowCountReader({limits,clock:()=>0,
    transport:async()=>({...response(200),json:async()=>{throw new SyntaxError('invalid JSON');}})});
  await assert.rejects(()=>badJson.read('/fixture','token'),/invalid JSON/);
  assert.equal(badJson.attempts(),1);

  const missing=assembleRepository({loc:1,files:1},{},{units:{total:0}});
  assert.equal(missing.tests.total,null);
  assert.equal(missing.tests.observed.all.status,'unavailable');
  assert.equal(missing.tests.inventory.status,'unavailable');
  assert.equal(missing.execution.unit.pass_rate,null);
  assert.equal(missing.coverage.rust.lines.rate,null);
  assert.equal(formatNumber(null),'N/A');
  const shaA='a'.repeat(40),shaB='b'.repeat(40),shaC='c'.repeat(40);
  const sampleFor=(key,source,measuredAt,runId,passed=10,failed=0,skipped=0)=>({
    schema_version:1,repository:'BestNathan/nession',gate_id:key,scope:'full',source_sha:source,
    run_id:runId,run_attempt:1,workflow_id:2,job_id:3,measured_at:measuredAt,
    outcome:failed>0?'failure':'success',
    completeness:'complete',report_digest:'d'.repeat(64),value:execution(passed,failed,skipped),
  });
  // Mixed-revision incident fixture (SC-03): 4228 + 2127 = 6355 unit (100% pass),
  // missing Rust integration -> partial known 9047 across 4/5, total/pass_rate null.
  const mixed=assembleRepository({},{
    'rust-test-unit':{sample:sampleFor('rust-test-unit',shaA,'2026-12-15T09:50:00Z',1,4228,0,0)},
    'web-test-unit':{sample:sampleFor('web-test-unit',shaB,'2026-12-15T08:00:00Z',2,2127,0,0)},
    'web-test-integration':{sample:sampleFor('web-test-integration',shaB,'2026-12-15T08:05:00Z',3,2132,0,0)},
    'e2e-playwright':{sample:sampleFor('e2e-playwright',shaC,'2026-12-15T04:00:00Z',4,560,0,0)},
  },{},shaB);
  assert.equal(mixed.tests.unit.total,6355);
  assert.equal(mixed.tests.unit.mixed_revision,true);
  assert.equal(mixed.tests.unit.rust,4228);
  assert.equal(mixed.tests.unit.web,2127);
  assert.equal(mixed.execution.unit.pass_rate,1);
  assert.equal(mixed.tests.integration.total,null);
  assert.equal(mixed.tests.integration.known_subtotal,2132);
  assert.equal(mixed.execution.integration.pass_rate,null);
  assert.equal(mixed.tests.total,null);
  assert.equal(mixed.tests.observed.all.status,'partial');
  assert.equal(mixed.tests.observed.all.known_subtotal,9047);
  assert.equal(mixed.tests.observed.all.measured_domains,4);
  assert.equal(mixed.tests.observed.all.expected_domains,5);
  assert.equal(mixed.tests.observed.all.mixed_revision,true);
  const attemptFor=(key,source,measuredAt,runId,outcome='success')=>({
    source_sha:source,workflow_id:2,run_id:runId,run_attempt:1,job_id:3,measured_at:measuredAt,outcome,
  });
  const snapshotHealthFor=(samples)=>({
    'rust-test-unit':{sample:samples.rust??null,latest_attempt:samples.rustAttempt??null},
    'web-test-unit':{sample:samples.web??null,latest_attempt:samples.webAttempt??null},
  });
  const candidateSnapshot=(sha,generatedAt,health)=>({
    schema_version:4,health,repository_name:'BestNathan/nession',branch:'main',
    commit_sha:sha,generated_at:generatedAt,
    repository:{source:{loc:12345,files:100},protocols:{units:{total:58,server:21,agent:29,other:8}}},
    efficiency:fixture.efficiency,
  });
  const isAB=(a,b)=>a===b||(a===shaA&&b===shaB);
  // Migrate schema 3 previous snapshot -> schema 4 preserving authenticated samples.
  const previousSnapshot={
    schema_version:3,commit_sha:shaA,generated_at:'2026-12-15T00:00:00.000Z',
    health:snapshotHealthFor({
      rust:sampleFor('rust-test-unit',shaA,'2026-12-15T00:00:00Z',1,10),
      web:sampleFor('web-test-unit',shaA,'2026-12-15T00:00:00Z',2,20),
      rustAttempt:attemptFor('rust-test-unit',shaA,'2026-12-15T00:00:00Z',1),
      webAttempt:attemptFor('web-test-unit',shaA,'2026-12-15T00:00:00Z',2),
    }),
  };
  const candidate={
    ...candidateSnapshot(shaB,'2026-12-15T02:00:00.000Z',snapshotHealthFor({
      web:sampleFor('web-test-unit',shaB,'2026-12-15T02:00:00Z',3,25),
      webAttempt:attemptFor('web-test-unit',shaB,'2026-12-15T02:00:00Z',3),
    })),
  };
  const staged=buildStagedProjection(candidate,previousSnapshot,shaB,isAB);
  assert.equal(staged.skipped,false);
  assert.equal(staged.metrics.schema_version,4);
  assert.deepEqual(buildStagedProjection(candidate,previousSnapshot,shaB,isAB).files,
    staged.files,'repeated projection of the same evidence must be deterministic');
  assert.equal(staged.files['metrics.json'],`${JSON.stringify(staged.metrics,null,2)}\n`);
  assert.equal(staged.metrics.health['rust-test-unit'].sample.source_sha,shaA);
  assert.equal(staged.metrics.health['rust-test-unit'].sample.run_id,1);
  assert.equal(staged.metrics.health['web-test-unit'].sample.source_sha,shaB);
  assert.equal(staged.metrics.health['web-test-unit'].latest_attempt.run_id,3);
  assert.equal(staged.metrics.health['rust-test-unit'].status,'stale');
  assert.equal(staged.metrics.health['rust-test-unit'].applicability.state,'unknown');
  assert.equal(staged.metrics.health['rust-test-unit'].age.hours,2);
  assert.equal(staged.metrics.health['web-test-unit'].status,'fresh');
  assert.equal(staged.metrics.health['web-test-unit'].applicability.state,'current');
  assert.equal(staged.metrics.repository.tests.unit.total,35);
  assert.equal(staged.metrics.repository.tests.unit.mixed_revision,true);
  assert.equal(staged.metrics.repository.tests.observed.all.status,'partial');
  assert.equal(staged.metrics.repository.tests.observed.all.known_subtotal,35);
  assert.deepEqual(Object.keys(staged.metrics.health['web-test-unit']).sort(),
    ['age','applicability','availability','discovery','latest_attempt','revision','sample','status']);
  const svgMixed = renderSvg(staged.metrics, 'light');
  assert.ok(svgMixed.includes(`main · ${shaB} · updated 2026-12-15T02:00:00Z`));
  assert.ok(svgMixed.includes('href="https://github.com/BestNathan/nession/actions/runs/1"'));
  assert.ok(svgMixed.includes('href="https://github.com/BestNathan/nession/actions/runs/3"'));
  assert.ok(svgMixed.includes('Rust unit: 1 · unknown'));
  assert.ok(svgMixed.includes('Web unit: 3'));
  assert.ok(svgMixed.includes('Rust coverage: N/A · unavailable'));
  assert.ok(svgMixed.includes('known 35 (2/5)'));
  assert.ok(svgMixed.includes('U 100% · I N/A · mixed'));
  assert.ok(svgMixed.includes('Rust N/A'));
  // Late older measurement at the same source cannot replace newer evidence.
  const newerPrevious={
    ...candidateSnapshot(shaB,'2026-12-15T03:00:00.000Z',snapshotHealthFor({
      web:sampleFor('web-test-unit',shaB,'2026-12-15T03:00:00Z',8,30),
      webAttempt:attemptFor('web-test-unit',shaB,'2026-12-15T03:00:00Z',8),
    })),
  };
  const lateCandidate=candidateSnapshot(shaB,'2026-12-15T03:01:00.000Z',snapshotHealthFor({
    web:sampleFor('web-test-unit',shaB,'2026-12-15T01:00:00Z',9,31),
  }));
  const late=buildStagedProjection(lateCandidate,newerPrevious,shaB,isAB);
  assert.equal(late.metrics.health['web-test-unit'].sample.run_id,8);
  assert.equal(late.metrics.health['web-test-unit'].latest_attempt.run_id,8);
  // Missing/expired candidate evidence retains the compact verified snapshot;
  // no array/archive/cursor is introduced.
  const retained=buildStagedProjection(
    {...candidateSnapshot(shaB,'2026-12-15T04:00:00.000Z',snapshotHealthFor({})),
      health:{'rust-test-unit':{sample:null,latest_attempt:attemptFor('rust-test-unit',shaB,'2026-12-15T04:00:00Z',11,'cancelled')}}},
    previousSnapshot,shaB,isAB);
  assert.equal(retained.metrics.health['rust-test-unit'].sample.run_id,1);
  assert.equal(retained.metrics.health['web-test-unit'].sample.run_id,2);
  assert.equal(retained.metrics.health['rust-test-unit'].latest_attempt.outcome,'cancelled');
  assert.equal(Array.isArray(retained.metrics.health['rust-test-unit'].sample),false);
  assert.equal(JSON.stringify(retained.metrics.health).includes('"[\\"'),false);
  // Newer source or newer same-source generation skips stale candidates.
  const staleSource=buildStagedProjection(
    candidateSnapshot(shaA,'2026-12-15T05:00:00.000Z',{}),newerPrevious,shaA,isAB);
  assert.equal(staleSource.skipped,true);
  const staleGeneration=buildStagedProjection(
    candidateSnapshot(shaB,'2026-12-15T01:00:00.000Z',{}),newerPrevious,shaB,isAB);
  assert.equal(staleGeneration.skipped,true);

  const svg = renderSvg(fixture, 'dark');
  for (const required of [
    'REPOSITORY METRICS',
    'ENGINEERING EFFICIENCY',
    'Rust 84%',
    'server 21',
    '+500',
    '30d +1,800 / −1,200',
    '+210 30d',
  ]) {
    if (!svg.includes(required)) {
      fail(
        `self-test failed: SVG missing ${required}`,
        'fix layered SVG rendering.',
      );
    }
  }

  await runRepoMetricsCasSelfTest(fixture);
  console.log('✓ Repository Metrics generator self-test passed');
}

// End-to-end publisher/CAS contention proof for #5312 SC-05. Uses disposable
// bare Git remotes only; never calls GitHub APIs or touches real Store refs.
function runRepoMetricsCasSelfTest(fixture) {
  const tmp=mkdtempSync(join(tmpdir(),'repo-metrics-cas-'));
  try {
    const cleanEnv=extra=>{
      const env={...process.env};
      for(const key of ['GIT_DIR','GIT_WORK_TREE','GIT_INDEX_FILE','GIT_COMMON_DIR',
        'GIT_OBJECT_DIRECTORY','GIT_ALTERNATE_OBJECT_DIRECTORIES','GITHUB_EVENT_PATH'])
        delete env[key];
      return {...env,GIT_TERMINAL_PROMPT:'0',GIT_NO_REPLACE_OBJECTS:'1',...extra};
    };
    const git=(cwd,args,extra={})=>execFileSync('git',['-C',cwd,...args],{
      encoding:'utf8',stdio:['ignore','pipe','pipe'],env:cleanEnv(extra),
    }).trim();
    const init=dir=>{
      mkdirSync(dir);
      git(dir,['init','-q','-b','main']);
      git(dir,['config','user.name','Repository Metrics Self Test']);
      git(dir,['config','user.email','metrics-selftest@users.noreply.github.com']);
      return dir;
    };
    const source=init(join(tmp,'source'));
    writeFileSync(join(source,'source.txt'),'one\n');
    git(source,['add','source.txt']);
    git(source,['commit','-q','-m','source A']);
    const sourceA=git(source,['rev-parse','HEAD']);
    writeFileSync(join(source,'source.txt'),'two\n');
    git(source,['commit','-q','-am','source B']);
    const sourceB=git(source,['rev-parse','HEAD']);
    const isRealAncestor=(a,b)=>a===b||(a===sourceA&&b===sourceB);
    const sample=(key,sourceSha,measuredAt,runId,passed)=>({
      schema_version:1,repository:'BestNathan/nession',gate_id:key,scope:'full',
      source_sha:sourceSha,run_id:runId,run_attempt:1,workflow_id:2,job_id:3,
      measured_at:measuredAt,outcome:'success',completeness:'complete',
      report_digest:'e'.repeat(64),value:execution(passed,0,0),
    });
    const attempt=(sourceSha,measuredAt,runId)=>({
      source_sha:sourceSha,workflow_id:2,run_id:runId,run_attempt:1,job_id:3,
      measured_at:measuredAt,outcome:'success',
    });
    const candidate=(sha,generatedAt,health)=>({
      schema_version:4,health,repository_name:'BestNathan/nession',branch:'main',
      commit_sha:sha,generated_at:generatedAt,
      repository:{source:{loc:12345,files:100},
        protocols:{units:{total:58,server:21,agent:29,other:8}}},
      efficiency:fixture.efficiency,
    });
    const remote=join(tmp,'metrics.git');
    mkdirSync(remote);
    git(remote,['init','--bare','-q']);
    const seed=init(join(tmp,'seed'));
    git(seed,['remote','add','origin',remote]);
    const seedCandidate=candidate(sourceA,'2026-12-15T00:00:00.000Z',{
      'rust-test-unit':{sample:sample('rust-test-unit',sourceA,'2026-12-15T00:00:00Z',1,10),
        latest_attempt:attempt(sourceA,'2026-12-15T00:00:00Z',1)},
      'web-test-unit':{sample:sample('web-test-unit',sourceA,'2026-12-15T00:00:00Z',2,20),
        latest_attempt:attempt(sourceA,'2026-12-15T00:00:00Z',2)},
    });
    const seedStaged=buildStagedProjection(seedCandidate,
      {schema_version:3,health:{}},sourceA,isRealAncestor);
    assert.equal(seedStaged.skipped,false);
    writeProjection(seedStaged.metrics,seed);
    git(seed,['add','metrics.json','repo-metrics-light.svg','repo-metrics-dark.svg']);
    git(seed,['commit','-q','-m','metrics: seed']);
    git(seed,['push','-q','origin','HEAD:refs/heads/metrics']);
    const seedHead=git(remote,['rev-parse','refs/heads/metrics']);
    const cloneMetrics=name=>{
      const dir=join(tmp,name);
      execFileSync('git',['clone','-q','-b','metrics',remote,dir],{
        encoding:'utf8',stdio:['ignore','pipe','pipe'],env:cleanEnv(),
      });
      git(dir,['config','user.name','Repository Metrics Self Test']);
      git(dir,['config','user.email','metrics-selftest@users.noreply.github.com']);
      return dir;
    };
    const receipts=join(tmp,'receipts');
    const publisher=fileURLToPath(new URL('./run-store-cas-push.mjs',import.meta.url));
    const verifier=fileURLToPath(new URL('./run-store-receipt-verify.mjs',import.meta.url));
    const casArgs=(repo,candidateFile)=>[
      'metrics',repo,'--metrics-candidate',candidateFile,'--source-repo',source];
    const casEnv=(sha,extra={})=>cleanEnv({
      GITHUB_REPOSITORY:'BestNathan/nession',GITHUB_RUN_ID:'9002',
      GITHUB_RUN_ATTEMPT:'1',GITHUB_SHA:sha,GITHUB_EVENT_NAME:'schedule',
      GITHUB_WORKFLOW_REF:'BestNathan/nession/.github/workflows/metrics-repository.yml@refs/heads/main',
      GITHUB_WORKSPACE:source,RUN_STORE_RECEIPT_DIR:receipts,...extra,
    });
    const runCas=(repo,candidateFile,sha)=>JSON.parse(execFileSync(process.execPath,
      [publisher,...casArgs(repo,candidateFile)],{
        encoding:'utf8',stdio:['ignore','pipe','pipe'],env:casEnv(sha),
      }).trim());
    const prepareCandidateCommit=(name,candidateValue,previousSnapshot,sourceSha)=>{
      const repo=cloneMetrics(name);
      const staged=buildStagedProjection(candidateValue,previousSnapshot,sourceSha,isRealAncestor);
      assert.equal(staged.skipped,false);
      writeProjection(staged.metrics,repo);
      git(repo,['add','metrics.json','repo-metrics-light.svg','repo-metrics-dark.svg']);
      assert.notEqual(git(repo,['status','--porcelain']),'');
      git(repo,['commit','-q','-m','metrics: candidate']);
      const file=join(tmp,name+'.json');
      writeFileSync(file,JSON.stringify(candidateValue,null,2)+'\n');
      return {repo,file};
    };
    const remoteMetrics=commit=>JSON.parse(
      git(remote,['show',commit+':metrics.json']));
    const remoteFileNames=commit=>git(remote,['ls-tree','-r','--name-only',commit])
      .split('\n').filter(Boolean).sort();
    const receiptFiles=()=>existsSync(receipts)?readdirSync(receipts)
      .filter(name=>name.endsWith('.json')).map(name=>JSON.parse(
        readFileSync(join(receipts,name),'utf8'))):[];

    // Two independent collectors staged from the same old remote snapshot.
    // Publishing them sequentially must merge per-key measurements, not reject
    // or roll back the newer evidence. Publishing source B after the old source
    // A snapshot also models a dropped scheduled wake: the next reconciliation
    // discovers and merges current evidence without any cursor or history scan.
    const candidate1=candidate(sourceB,'2026-12-15T02:00:00.000Z',{
      'rust-test-unit':{sample:sample('rust-test-unit',sourceB,'2026-12-15T02:00:00Z',10,12),
        latest_attempt:attempt(sourceB,'2026-12-15T02:00:00Z',10)},
    });
    const one=prepareCandidateCommit('one',candidate1,seedStaged.metrics,sourceB);
    const published1=runCas(one.repo,one.file,sourceB);
    assert.equal(published1.replayed,false);
    assert.equal(published1.projection_reconciled,true);
    assert.notEqual(published1.commit_sha,seedHead);
    assert.equal(git(remote,['show','-s','--format=%P',published1.commit_sha]),seedHead);
    const metrics1=remoteMetrics(published1.commit_sha);
    assert.equal(metrics1.health['rust-test-unit'].sample.source_sha,sourceB);
    assert.equal(metrics1.health['rust-test-unit'].sample.run_id,10);
    assert.equal(metrics1.health['web-test-unit'].sample.source_sha,sourceA);
    assert.equal(metrics1.health['web-test-unit'].sample.run_id,2);
    assert.equal(metrics1.health['rust-test-unit'].status,'fresh');
    assert.equal(metrics1.health['web-test-unit'].status,'stale');

    const candidate2=candidate(sourceB,'2026-12-15T03:00:00.000Z',{
      'web-test-unit':{sample:sample('web-test-unit',sourceB,'2026-12-15T03:00:00Z',20,21),
        latest_attempt:attempt(sourceB,'2026-12-15T03:00:00Z',20)},
    });
    const two=prepareCandidateCommit('two',candidate2,seedStaged.metrics,sourceB);
    // An unrelated Metrics writer appends its own projection before this
    // candidate publishes; the CAS commit must preserve that history and file.
    const other=cloneMetrics('other-writer');
    writeFileSync(join(other,'agent-metrics.json'),'{"schema_version":1,"owner":"other"}\n');
    git(other,['add','agent-metrics.json']);
    git(other,['commit','-q','-m','metrics: unrelated agent telemetry projection']);
    git(other,['push','-q','origin','HEAD:refs/heads/metrics']);
    const agentHead=git(remote,['rev-parse','refs/heads/metrics']);
    assert.notEqual(agentHead,published1.commit_sha);
    const published2=runCas(two.repo,two.file,sourceB);
    assert.equal(published2.replayed,false);
    assert.equal(published2.projection_reconciled,true);
    assert.equal(git(remote,['show','-s','--format=%P',published2.commit_sha]),agentHead);
    const metrics2=remoteMetrics(published2.commit_sha);
    assert.equal(metrics2.health['rust-test-unit'].sample.run_id,10);
    assert.equal(metrics2.health['web-test-unit'].sample.run_id,20);
    assert.equal(metrics2.health['web-test-unit'].status,'fresh');
    assert.equal(git(remote,['show',published2.commit_sha+':agent-metrics.json']),
      '{"schema_version":1,"owner":"other"}');
    assert.deepEqual(remoteFileNames(published2.commit_sha),
      ['agent-metrics.json','metrics.json','repo-metrics-dark.svg','repo-metrics-light.svg']);

    // Stale projection replay: remote advanced to a newer source generation
    // while this candidate was queued. Reuse remote bytes -> no extra commit,
    // no per-run archive, and an idempotent receipt binding remote bytes.
    const three=cloneMetrics('three');
    writeProjection(buildStagedProjection(candidate1,seedStaged.metrics,sourceB,
      isRealAncestor).metrics,three);
    git(three,['add','metrics.json','repo-metrics-light.svg','repo-metrics-dark.svg']);
    assert.notEqual(git(three,['status','--porcelain']),'');
    git(three,['commit','-q','-m','metrics: stale queued projection']);
    const staleCandidateFile=join(tmp,'stale-generation.json');
    writeFileSync(staleCandidateFile,JSON.stringify(candidate1,null,2)+'\n');
    const replayed=runCas(three,staleCandidateFile,sourceB);
    assert.equal(replayed.replayed,true);
    assert.equal(replayed.commit_sha,published2.commit_sha);
    assert.equal(replayed.projection_reconciled,true);
    assert.equal(git(remote,['rev-parse','refs/heads/metrics']),published2.commit_sha);
    const replayReceipt=receiptFiles().find(x=>x.commit_sha===published2.commit_sha&&
      x.status==='idempotent-replay');
    assert.ok(replayReceipt);
    const replayVerified=JSON.parse(execFileSync(process.execPath,
      [verifier,join(receipts,readdirSync(receipts).find(name=>{
        const value=JSON.parse(readFileSync(join(receipts,name),'utf8'));
        return value.commit_sha===published2.commit_sha&&
          value.status==='idempotent-replay';
      })),three,'metrics'],{
        encoding:'utf8',stdio:['ignore','pipe','pipe'],env:cleanEnv(),
      }).trim());
    assert.equal(replayVerified.checked_records,replayReceipt.records.length);
    assert.equal(replayVerified.commit_sha,published2.commit_sha);

    // Stale source after main advanced: skip the old projection regardless of a
    // newer candidate generated_at, and keep the newer retained measurements.
    git(source,['checkout','-q','--detach',sourceA]);
    try {
      const staleSourceCandidate=candidate(sourceA,'2026-12-15T09:00:00.000Z',{
        'rust-test-unit':{sample:sample('rust-test-unit',sourceA,'2026-12-15T09:00:00Z',30,13),
          latest_attempt:attempt(sourceA,'2026-12-15T09:00:00Z',30)},
      });
      const staleSourceStaged=buildStagedProjection(staleSourceCandidate,
        {schema_version:3,health:{}},sourceA,
        (a,b)=>a===b||(a===sourceA&&b===sourceB));
      assert.equal(staleSourceStaged.skipped,false);
      const four=cloneMetrics('four');
      writeProjection(staleSourceStaged.metrics,four);
      git(four,['add','metrics.json','repo-metrics-light.svg','repo-metrics-dark.svg']);
      git(four,['commit','-q','-m','metrics: stale source candidate']);
      const staleSourceFile=join(tmp,'stale-source.json');
      writeFileSync(staleSourceFile,JSON.stringify(staleSourceCandidate,null,2)+'\n');
      const skipped=runCas(four,staleSourceFile,sourceA);
      assert.equal(skipped.replayed,true);
      assert.equal(skipped.commit_sha,published2.commit_sha);
      assert.equal(remoteMetrics(published2.commit_sha)
        .health['rust-test-unit'].sample.run_id,10);
    } finally {
      git(source,['checkout','-q','main']);
    }

    // Bounded retry: reject the first server-side push, then complete on the
    // second attempt with the same candidate and linear remote ancestry.
    const hook=join(remote,'hooks','pre-receive');
    const marker=join(tmp,'reject-once');
    writeFileSync(hook,`#!/bin/sh
if [ ! -f '${marker}' ]; then
  : > '${marker}'
  echo 'fixture reject once' >&2
  exit 1
fi
exit 0
`);
    chmodSync(hook,0o755);
    const candidate3=candidate(sourceB,'2026-12-15T04:00:00.000Z',{
      'web-test-unit':{sample:sample('web-test-unit',sourceB,'2026-12-15T04:00:00Z',40,22),
        latest_attempt:attempt(sourceB,'2026-12-15T04:00:00Z',40)},
    });
    const five=prepareCandidateCommit('five',candidate3,metrics2,sourceB);
    const retried=runCas(five.repo,five.file,sourceB);
    assert.equal(retried.replayed,false);
    assert.equal(retried.attempt,2);
    assert.equal(git(remote,['show','-s','--format=%P',retried.commit_sha]),
      published2.commit_sha);
    assert.equal(remoteMetrics(retried.commit_sha)
      .health['web-test-unit'].sample.run_id,40);

    // Exhaustion fails closed at the configured bounded attempt count.
    writeFileSync(hook,"#!/bin/sh\necho 'fixture reject always' >&2\nexit 1\n");
    chmodSync(hook,0o755);
    const candidate4=candidate(sourceB,'2026-12-15T05:00:00.000Z',{
      'web-test-unit':{sample:sample('web-test-unit',sourceB,'2026-12-15T05:00:00Z',50,23),
        latest_attempt:attempt(sourceB,'2026-12-15T05:00:00Z',50)},
    });
    const six=prepareCandidateCommit('six',candidate4,
      remoteMetrics(retried.commit_sha),sourceB);
    let exhausted=false;
    try {
      runCas(six.repo,six.file,sourceB);
    } catch(error) {
      exhausted=true;
      assert.match(String(error.stderr??''),/bounded CAS retry exhausted/);
    }
    assert.equal(exhausted,true);
    assert.equal(git(remote,['rev-parse','refs/heads/metrics']),retried.commit_sha);
  } finally {
    rmSync(tmp,{recursive:true,force:true});
  }
}

export const PROJECTION_FILES = Object.freeze([
  'metrics.json',
  'repo-metrics-light.svg',
  'repo-metrics-dark.svg',
]);
function projectionFiles(metrics) {
  return {
    'metrics.json': `${JSON.stringify(metrics, null, 2)}\n`,
    'repo-metrics-light.svg': renderSvg(metrics, 'light'),
    'repo-metrics-dark.svg': renderSvg(metrics, 'dark'),
  };
}
function writeProjection(metrics, outputDir) {
  mkdirSync(outputDir, { recursive: true });
  for (const [name, content] of Object.entries(projectionFiles(metrics))) {
    writeFileSync(resolve(outputDir, name), content);
  }
}
// Pure stage merge: the owner of monotonic replacement and per-key health
// retention. Both the initial stage and a CAS contention retry consume this
// same projection so the published bytes are identical for identical inputs.
export function buildStagedProjection(candidate, previous, sha, isAncestor = ancestor, options = {}) {
  assert.ok(candidate && typeof candidate === 'object' && !Array.isArray(candidate));
  assert.ok(previous && typeof previous === 'object' && !Array.isArray(previous));
  assert.ok([3, 4].includes(candidate.schema_version), 'unsupported candidate schema_version');
  assert.equal(candidate.repository_name, 'BestNathan/nession');
  assert.equal(candidate.branch, 'main');
  assert.equal(candidate.commit_sha, sha);
  assert.ok(Number.isFinite(Date.parse(candidate.generated_at)));
  // Another publisher may have completed while this read-only collection was
  // queued. Never replace a newer projection or roll back its evidence.
  if (previous.commit_sha && previous.commit_sha !== sha &&
      isAncestor(sha, previous.commit_sha)) {
    return { skipped: true, message: 'A newer source projection is already published' };
  }
  if (previous.commit_sha === sha &&
      Date.parse(previous.generated_at) > Date.parse(candidate.generated_at)) {
    return { skipped: true, message: 'A newer projection at this source is already published' };
  }
  const prevHealth = [3, 4].includes(previous.schema_version) ? previous.health : {};
  const health = mergeHealth(prevHealth, candidate.health, sha, isAncestor, {
    generatedAt: candidate.generated_at,
    sourceRepo: options.sourceRepo ?? null,
    cadenceHours: options.cadenceHours,
    maxDiffPaths: options.maxDiffPaths,
  });
  let analytics = options.analyticsSummary ?? candidate.repository?.analytics ?? null;
  if (!analytics && options.metricsStore) {
    analytics = loadAnalyticsSummaryFromStore(
      options.metricsStore,
      options.metricsStoreRef ?? 'HEAD',
      { now: candidate.generated_at, publishedAt: candidate.generated_at },
    );
  }
  const mergedAnalytics = selectPreferredAnalyticsSummary(analytics, previous.repository?.analytics ?? null);
  const metrics = {
    ...candidate,
    schema_version: 4,
    health,
    repository: assembleRepository(candidate.repository.source, health,
      candidate.repository.protocols, sha, mergedAnalytics),
  };
  return { skipped: false, metrics, files: projectionFiles(metrics) };
}
function sameAnalyticsContent(a, b) {
  if (!a || !b) return false;
  const { published_at: _pa, ...restA } = a;
  const { published_at: _pb, ...restB } = b;
  return JSON.stringify(restA) === JSON.stringify(restB);
}
// Independent analytics-only projection refresh: preserves last-good health,
// efficiency, commit_sha and generated_at verbatim while updating only
// repository.analytics and re-rendering metrics.json + light/dark SVGs.
export function refreshAnalyticsProjection({ previous, analyticsSummary }) {
  assert.ok(previous && typeof previous === 'object' && !Array.isArray(previous),
    'invalid previous metrics snapshot for analytics-only refresh');
  assert.ok([3, 4].includes(previous.schema_version),
    'unsupported previous metrics schema_version for analytics-only refresh');
  assert.ok(previous.repository && typeof previous.repository === 'object',
    'previous metrics snapshot missing repository section');
  const validated = validateAnalyticsSummary(analyticsSummary);
  const prevAnalytics = previous.repository?.analytics ?? null;
  const preferred = selectPreferredAnalyticsSummary(validated, prevAnalytics);
  if (sameAnalyticsContent(preferred, prevAnalytics)) {
    return { skipped: true, message: 'Repository analytics summary is already up to date', metrics: previous };
  }
  const metrics = {
    ...previous,
    repository: {
      ...previous.repository,
      analytics: preferred,
    },
  };
  return { skipped: false, metrics, files: projectionFiles(metrics) };
}
// A CAS contention retry re-reads the latest remote snapshot and rebuilds the
// projection from the unchanged candidate. History/ancestry and applicability
// are checked in the source main checkout, not in the orphan metrics clone.
export function reconcileRepoMetricsProjection({
  candidate,
  previous,
  sourceRepo,
  metricsStore = null,
  metricsStoreRef = 'HEAD',
}) {
  assert.ok(typeof sourceRepo === 'string' && sourceRepo.length > 0 &&
    !sourceRepo.startsWith('-'), 'invalid source repository');
  assert.ok(previous && typeof previous === 'object' && !Array.isArray(previous),
    'invalid previous metrics snapshot');
  const sha = git(['rev-parse', 'HEAD'], sourceRepo);
  const analyticsSummary = metricsStore
    ? loadAnalyticsSummaryFromStore(metricsStore, metricsStoreRef, {
        now: candidate.generated_at,
        publishedAt: candidate.generated_at,
      })
    : null;
  const staged = buildStagedProjection(candidate, previous, sha,
    (earlier, later) => isAncestorAt(sourceRepo, earlier, later),
    { sourceRepo, analyticsSummary });
  return staged.skipped
    ? { skipped: true, message: staged.message }
    : { skipped: false, files: staged.files };
}
function readStagedDailyEntries(storeDir) {
  const raw = execFileSync('git', ['-C', storeDir, 'diff', '--cached', '--name-only', '-z'], {
    encoding: 'utf8',
    maxBuffer: 8 * 1024 * 1024,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  const entries = [];
  for (const path of raw.split('\0').filter(Boolean)) {
    if (!DAILY_PATH.test(path)) continue;
    const bytes = execFileSync('git', ['-C', storeDir, 'show', `:${path}`], {
      maxBuffer: 4 * 1024 * 1024,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    entries.push({ path, bytes });
  }
  return entries;
}
function stageProjection(candidateFile, previousFile, outputDir) {
  const candidate=readSnapshot(candidateFile),previous=readSnapshot(previousFile);
  const sha=git(['rev-parse','HEAD']);
  const metricsStore = process.env.METRICS_STORE_DIR || (existsSync(join(dirname(resolve(previousFile)), '.git')) ? dirname(resolve(previousFile)) : null);
  const staged=buildStagedProjection(candidate,previous,sha,ancestor,{
    sourceRepo:process.cwd(),
    metricsStore,
    metricsStoreRef:'HEAD',
  });
  if(staged.skipped){
    console.log(staged.message);
    return;
  }
  writeProjection(staged.metrics,outputDir);
}
function runRefreshAnalytics(storeDir, outputDir) {
  const absStore = resolve(storeDir);
  const previousFile = join(absStore, 'metrics.json');
  if (!existsSync(previousFile)) {
    fail('metrics.json missing in metrics store', 'initialize repository health projection before analytics refresh.');
  }
  const previous = readSnapshot(previousFile);
  const now = process.env.METRICS_NOW ? new Date(process.env.METRICS_NOW) : new Date();
  if (Number.isNaN(now.getTime())) {
    fail(`METRICS_NOW is invalid: ${process.env.METRICS_NOW}`, 'provide a valid ISO-8601 timestamp.');
  }
  const extraEntries = readStagedDailyEntries(absStore);
  const analyticsSummary = loadAnalyticsSummaryFromStore(absStore, 'HEAD', {
    now: now.getTime(),
    publishedAt: now.toISOString(),
    extraEntries,
  });
  const refreshed = refreshAnalyticsProjection({ previous, analyticsSummary });
  if (refreshed.skipped) {
    console.log(refreshed.message);
    return;
  }
  writeProjection(refreshed.metrics, resolve(outputDir || absStore));
  console.log(`✓ Repository Analytics V2 projection refreshed (${analyticsSummary.snapshot_date ?? 'unavailable'})`);
}

async function main() {
  if (process.argv[2] === '--stage') {
    const [candidate, previous, out] = process.argv.slice(3);
    assert.ok(candidate && previous && out);
    stageProjection(candidate,previous,out);
    return;
  }
  if (process.argv[2] === '--refresh-analytics') {
    const [storeDir, outDir] = process.argv.slice(3);
    assert.ok(storeDir);
    runRefreshAnalytics(storeDir, outDir);
    return;
  }
  if (process.argv.includes('--self-test')) {
    await runSelfTest();
    return;
  }

  const repository = process.env.GITHUB_REPOSITORY;
  const token = process.env.GITHUB_TOKEN;

  if (!repository) {
    fail(
      'GITHUB_REPOSITORY is not set',
      'run inside GitHub Actions or export owner/repo.',
    );
  }
  if (!token) {
    fail(
      'GITHUB_TOKEN is not set',
      'provide the workflow GITHUB_TOKEN.',
    );
  }

  const now = process.env.METRICS_NOW
    ? new Date(process.env.METRICS_NOW)
    : new Date();

  if (Number.isNaN(now.getTime())) {
    fail(
      `METRICS_NOW is invalid: ${process.env.METRICS_NOW}`,
      'provide a valid ISO-8601 timestamp.',
    );
  }

  const cutoff7d = new Date(now.getTime() - 7 * DAY_MS);
  const cutoff30d = new Date(now.getTime() - 30 * DAY_MS);
  const cutoff7dIso = cutoff7d.toISOString().replace('.000Z', 'Z');
  const cutoff30dIso = cutoff30d.toISOString().replace('.000Z', 'Z');
  const outputDir = resolve(
    process.env.METRICS_OUTPUT_DIR || 'repo-metrics-out',
  );
  const candidateFile = process.env.REPO_METRICS_HEALTH_FILE;
  const previousFile = process.env.REPO_METRICS_PREVIOUS_FILE;
  if (!candidateFile) fail('missing health discovery snapshot','run repository-health-latest.mjs first.');
  const commitSha = git(['rev-parse', 'HEAD']);

  const source7d = sourceStats(cutoff7dIso);
  const source30d = sourceStats(cutoff30dIso);
  const health = loadHealth(candidateFile, previousFile, commitSha, now.toISOString(), process.cwd());
  const protocols = protocolStats();
  const commits = commitStats(cutoff7dIso, cutoff30dIso);
  const [{ issues, pull_requests }, workflow_runs] = await Promise.all([
    issueAndPrStats(repository, cutoff7dIso, cutoff30dIso, token),
    workflowStats(repository, cutoff7d.getTime(), cutoff30d.getTime(), token,
      now.getTime()),
  ]);

  const metricsStoreDir = process.env.METRICS_STORE_DIR ||
    (previousFile && existsSync(join(dirname(resolve(previousFile)), '.git'))
      ? dirname(resolve(previousFile))
      : null);
  const analytics = metricsStoreDir
    ? loadAnalyticsSummaryFromStore(metricsStoreDir, 'HEAD', {
        now: now.getTime(),
        publishedAt: now.toISOString(),
      })
    : unavailableAnalyticsSummary({ now: now.getTime(), publishedAt: now.toISOString() });

  const metrics = {
    schema_version: 4,
    health,
    repository_name: repository,
    branch: 'main',
    commit_sha: commitSha,
    generated_at: now.toISOString(),
    repository: assembleRepository(
      source7d.repository,
      health,
      protocols,
      commitSha,
      analytics,
    ),
    efficiency: {
      window: '7d',
      window_start: cutoff7d.toISOString(),
      window_30d_start: cutoff30d.toISOString(),
      source_churn: source7d.churn,
      source_churn_30d: source30d.churn,
      commits,
      issues,
      pull_requests,
      workflow_runs,
    },
  };

  writeProjection(metrics, outputDir);
  console.log(`✓ Repository Metrics generated in ${outputDir}`);
  console.log(
    `  Repository: ${formatNumber(metrics.repository.source.loc)} LOC · ` +
      `${formatNumber(metrics.repository.tests.total)} tests · ` +
      `${formatNumber(metrics.repository.protocols.units.total)} protocol units`,
  );
  console.log(
    `  Efficiency: 7d +${formatNumber(metrics.efficiency.source_churn.additions)} / ` +
      `−${formatNumber(metrics.efficiency.source_churn.deletions)} · ` +
      `30d +${formatNumber(metrics.efficiency.source_churn_30d.additions)} / ` +
      `−${formatNumber(metrics.efficiency.source_churn_30d.deletions)} source lines`,
  );
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((error) => {
    console.error(
      `✗ Repository Metrics generation failed: ${error?.message ?? error}`,
    );
    process.exit(1);
  });
}
