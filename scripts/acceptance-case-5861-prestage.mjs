#!/usr/bin/env node
// #5861 SC-06: trusted main-only read-only GitHub Code Search pre-stage for the
// isolated private synthetic canary repository (`BestNathan/nession-memory-canary`).
// No token or secret is ever serialized into the snapshot or passed to Case code.
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import { performance } from 'node:perf_hooks';
import { pathToFileURL } from 'node:url';

export const CANARY_REPO = 'BestNathan/nession-memory-canary';
export const CANARY_REPO_NAME = 'nession-memory-canary';
export const PROMOTED_FILE_PATH = 'memory/fact/project/canary-cjk-en-main.md';
export const SEED_MAIN_SHA = '1ea1cc97cb904ed8c72c98d207e7c1aadc1f3cd4';
export const MAX_CODE_SEARCH_BYTES = 350 * 1024;
export const EN_MAIN_SENTINEL = 'CANARY_MAIN_CJK_EN_5861';
export const CJK_MAIN_SENTINEL = '记忆系统分片检索基准';
export const STAGING_ONLY_SENTINEL = 'CANARY_STAGING_ONLY_SENTINEL_5861';
export const ARCHIVE_ONLY_SENTINEL = 'CANARY_ARCHIVE_ONLY_SENTINEL_5861';
export const SCHEMA_VERSION = 1;
export const SNAPSHOT_KIND = 'nession_5861_sc06_canary_code_search_snapshot_v1';

const API_BASE = 'https://api.github.com';
const REPO_ROOT = '/repos/' + CANARY_REPO;
const SHA_RE = /^[0-9a-f]{40}$/;
const MAX_BODY_BYTES = 6 * 1024 * 1024;
const REQUEST_TIMEOUT_MS = 25_000;
const REQUIRED_BRANCHES = ['main', 'staging', 'archive'];

const APPROVED_REPO_ROUTES = new Set([
  REPO_ROOT,
  REPO_ROOT + '/branches?per_page=100',
  REPO_ROOT + '/commits/main',
  REPO_ROOT + '/contents/' + PROMOTED_FILE_PATH + '?ref=main',
]);

const CODE_SEARCH_QUERIES = [
  { key: 'main_en', term: EN_MAIN_SENTINEL, expectHit: true },
  { key: 'main_cjk', term: CJK_MAIN_SENTINEL, expectHit: true },
  { key: 'staging_only', term: STAGING_ONLY_SENTINEL, expectHit: false },
  { key: 'archive_only', term: ARCHIVE_ONLY_SENTINEL, expectHit: false },
];

const TOKEN_LEAK_PATTERNS = [
  /ghs_[A-Za-z0-9_]{8,}/,
  /ghp_[A-Za-z0-9_]{8,}/,
  /gho_[A-Za-z0-9_]{8,}/,
  /ghu_[A-Za-z0-9_]{8,}/,
  /github_pat_[A-Za-z0-9_]{8,}/,
  /BEGIN RSA PRIVATE KEY/,
  /BEGIN PRIVATE KEY/,
  /Authorization/i,
  /Bearer\s+/i,
];

function searchRoute(term) {
  const query = term + ' repo:' + CANARY_REPO;
  return '/search/code?q=' + encodeURIComponent(query) + '&per_page=10';
}

export function selectedCase(selection) {
  assert.ok(Array.isArray(selection) && selection.length <= 100,
    'invalid trusted Case selection');
  return selection.some((entry) =>
    entry && Number(entry.issue) === 5861 && entry.criterion === 'SC-06');
}

export function validateRoute(route) {
  assert.equal(typeof route, 'string', 'route must be a string');
  assert.ok(route.startsWith('/'), 'route must be root-relative');
  assert.ok(!/(?:^|\/)\.\.(?:\/|$)/.test(route), 'path traversal rejected');
  assert.ok(!route.includes('#'), 'fragment rejected in route');
  assert.ok(!/[\r\n\0]/.test(route), 'control character rejected in route');
  if (APPROVED_REPO_ROUTES.has(route)) return route;
  if (route.startsWith('/search/code?')) {
    const parsed = new URL(API_BASE + route);
    assert.equal(parsed.pathname, '/search/code', 'unapproved search path');
    assert.equal(parsed.searchParams.get('per_page'), '10',
      'search route must bound per_page=10');
    const keys = [...parsed.searchParams.keys()].sort();
    assert.deepEqual(keys, ['per_page', 'q'], 'unexpected search query parameters');
    const q = parsed.searchParams.get('q') || '';
    assert.ok(q.includes('repo:' + CANARY_REPO),
      'search query must be scoped to ' + CANARY_REPO);
    return route;
  }
  throw new Error('unapproved GitHub read route: ' + route);
}

export function assertNoTokenLeak(serialized, tokens = []) {
  assert.equal(typeof serialized, 'string', 'snapshot payload must be serialized string');
  for (const token of tokens) {
    if (typeof token === 'string' && token.length >= 6 && serialized.includes(token)) {
      throw new Error('refusing to emit snapshot containing credential material');
    }
  }
  for (const pattern of TOKEN_LEAK_PATTERNS) {
    if (pattern.test(serialized)) {
      throw new Error('refusing to emit snapshot matching forbidden credential pattern: ' + pattern);
    }
  }
}

function oneLine(value) {
  return String(value ?? '').replace(/[\r\n]+/g, ' ').trim();
}

function readHeader(headers, name) {
  if (!headers) return '';
  if (typeof headers.get === 'function') {
    return String(headers.get(name) ?? '');
  }
  const lower = name.toLowerCase();
  for (const [k, v] of Object.entries(headers)) {
    if (k.toLowerCase() === lower) return String(v ?? '');
  }
  return '';
}

function isRateLimited(status, headers) {
  if (status === 429) return true;
  if (status === 403) {
    const remaining = readHeader(headers, 'x-ratelimit-remaining');
    const retryAfter = readHeader(headers, 'retry-after');
    if (remaining === '0' || retryAfter !== '') return true;
  }
  return false;
}

function baseSnapshot({ targetSha, capturedAt, status, prerequisite = null, failureReason = null, canaryRepo = null, codeSearch = null }) {
  return {
    schema_version: SCHEMA_VERSION,
    kind: SNAPSHOT_KIND,
    issue: 5861,
    criterion: 'SC-06',
    repository: CANARY_REPO,
    target_sha: targetSha,
    captured_at: capturedAt,
    status,
    prerequisite,
    failure_reason: failureReason,
    canary_repo: canaryRepo,
    code_search: codeSearch,
  };
}

function buildLatencySummary(queries) {
  const values = Object.values(queries);
  const latencies = values.map((q) => q.latency_ms);
  return {
    total_latency_ms: latencies.reduce((sum, v) => sum + v, 0),
    max_latency_ms: latencies.length ? Math.max(...latencies) : 0,
    queries_executed: values.length,
  };
}

async function fetchJson(route, token, fetchImpl) {
  validateRoute(route);
  const response = await fetchImpl(API_BASE + route, {
    method: 'GET',
    headers: {
      Accept: 'application/vnd.github+json',
      Authorization: 'Bearer ' + token,
      'X-GitHub-Api-Version': '2022-11-28',
      'User-Agent': 'nession-trusted-case5861-prestage',
    },
    signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
  });
  const status = response.status;
  const headers = response.headers;
  const text = await response.text();
  if (text.length > MAX_BODY_BYTES) {
    throw new Error('unbounded native GitHub response for ' + route);
  }
  let body = null;
  if (text.length > 0 && status >= 200 && status < 300) {
    body = JSON.parse(text);
  }
  return { ok: Boolean(response.ok), status, headers, body };
}

export async function collectCanarySnapshot({
  targetSha,
  token,
  tokenOutcome = '',
  fetchImpl = globalThis.fetch,
  nowIso = () => new Date().toISOString(),
  nowMs = () => performance.now(),
}) {
  assert.match(String(targetSha || ''), SHA_RE, 'targetSha must be a 40-char lowercase hex SHA');
  const capturedAt = nowIso();
  const normalizedToken = typeof token === 'string' ? token.trim() : '';
  const normalizedOutcome = String(tokenOutcome || '').trim();

  if (!normalizedToken || (normalizedOutcome && normalizedOutcome !== 'success')) {
    return baseSnapshot({
      targetSha,
      capturedAt,
      status: 'pending',
      prerequisite: {
        code: 'app_not_installed_on_canary_repo',
        app_id_variable: 'RUN_STORE_WRITER_APP_ID',
        target_repository: CANARY_REPO,
        token_mint_outcome: normalizedOutcome || 'missing',
        required_permissions: { contents: 'read', metadata: 'read' },
        message: oneLine(
          'Scoped App token unavailable for ' + CANARY_REPO +
          ' (outcome=' + (normalizedOutcome || 'missing') +
          '); install RUN_STORE_WRITER_APP_ID on ' + CANARY_REPO_NAME +
          ' with contents:read and metadata:read.',
        ),
      },
    });
  }

  // 1. Repository metadata
  const repoResp = await fetchJson(REPO_ROOT, normalizedToken, fetchImpl);
  if ([401, 403, 404].includes(repoResp.status)) {
    return baseSnapshot({
      targetSha,
      capturedAt,
      status: 'pending',
      prerequisite: {
        code: 'canary_repo_access_denied',
        app_id_variable: 'RUN_STORE_WRITER_APP_ID',
        target_repository: CANARY_REPO,
        http_status: repoResp.status,
        required_permissions: { contents: 'read', metadata: 'read' },
        message: oneLine(
          'GitHub denied read access to ' + CANARY_REPO + ' (HTTP ' + repoResp.status +
          '); verify App installation and repository scope.',
        ),
      },
    });
  }
  if (!repoResp.ok || !repoResp.body || typeof repoResp.body !== 'object') {
    throw new Error('canary repo metadata read failed: HTTP ' + repoResp.status);
  }
  const repoBody = repoResp.body;
  const repoFullName = String(repoBody.full_name ?? '');
  const isPrivate = repoBody.private === true;
  const defaultBranch = String(repoBody.default_branch ?? '');

  // 2. Branches
  const branchesResp = await fetchJson(REPO_ROOT + '/branches?per_page=100', normalizedToken, fetchImpl);
  if ([401, 403, 404].includes(branchesResp.status)) {
    return baseSnapshot({
      targetSha,
      capturedAt,
      status: 'pending',
      prerequisite: {
        code: 'canary_repo_access_denied',
        app_id_variable: 'RUN_STORE_WRITER_APP_ID',
        target_repository: CANARY_REPO,
        http_status: branchesResp.status,
        required_permissions: { contents: 'read', metadata: 'read' },
        message: oneLine('GitHub denied branches read on ' + CANARY_REPO + ' (HTTP ' + branchesResp.status + ').'),
      },
    });
  }
  if (!branchesResp.ok || !Array.isArray(branchesResp.body)) {
    throw new Error('canary branches read failed: HTTP ' + branchesResp.status);
  }
  const branchShas = {};
  for (const branch of branchesResp.body) {
    if (branch && typeof branch.name === 'string' && typeof branch.commit?.sha === 'string') {
      branchShas[branch.name] = branch.commit.sha;
    }
  }

  // 3. Main commit metadata
  const commitResp = await fetchJson(REPO_ROOT + '/commits/main', normalizedToken, fetchImpl);
  if ([401, 403, 404].includes(commitResp.status)) {
    return baseSnapshot({
      targetSha,
      capturedAt,
      status: 'pending',
      prerequisite: {
        code: 'canary_repo_access_denied',
        app_id_variable: 'RUN_STORE_WRITER_APP_ID',
        target_repository: CANARY_REPO,
        http_status: commitResp.status,
        required_permissions: { contents: 'read', metadata: 'read' },
        message: oneLine('GitHub denied main commit read on ' + CANARY_REPO + ' (HTTP ' + commitResp.status + ').'),
      },
    });
  }
  if (!commitResp.ok || !commitResp.body || typeof commitResp.body !== 'object') {
    throw new Error('canary main commit read failed: HTTP ' + commitResp.status);
  }
  const mainSha = String(commitResp.body.sha ?? '');
  const mainCommitMessage = oneLine(commitResp.body.commit?.message ?? commitResp.body.message ?? '');
  const mainCommitParents = Array.isArray(commitResp.body.parents)
    ? commitResp.body.parents.map((p) => String(p?.sha ?? '')).filter(Boolean)
    : [];

  // 4. Promoted file on main
  const contentsResp = await fetchJson(
    REPO_ROOT + '/contents/' + PROMOTED_FILE_PATH + '?ref=main',
    normalizedToken,
    fetchImpl,
  );
  if ([401, 403].includes(contentsResp.status)) {
    return baseSnapshot({
      targetSha,
      capturedAt,
      status: 'pending',
      prerequisite: {
        code: 'canary_repo_access_denied',
        app_id_variable: 'RUN_STORE_WRITER_APP_ID',
        target_repository: CANARY_REPO,
        http_status: contentsResp.status,
        required_permissions: { contents: 'read', metadata: 'read' },
        message: oneLine('GitHub denied contents read on ' + CANARY_REPO + ' (HTTP ' + contentsResp.status + ').'),
      },
    });
  }

  let promotedFile = {
    path: PROMOTED_FILE_PATH,
    present: false,
    http_status: contentsResp.status,
    git_blob_sha: null,
    size_bytes: 0,
    content_sha256: null,
    within_350kib_cap: false,
    has_en_sentinel: false,
    has_cjk_sentinel: false,
  };
  if (contentsResp.status === 200 && contentsResp.body && typeof contentsResp.body === 'object') {
    const rawContent = String(contentsResp.body.content ?? '');
    const encoding = String(contentsResp.body.encoding ?? '');
    if (encoding !== 'base64') {
      throw new Error('unexpected contents encoding for promoted canary file: ' + encoding);
    }
    const decodedBuf = Buffer.from(rawContent.replace(/\s+/g, ''), 'base64');
    if (decodedBuf.length > MAX_BODY_BYTES) {
      throw new Error('decoded promoted canary file exceeded safety bound');
    }
    const reportedSize = Number(contentsResp.body.size);
    const sizeMatches = Number.isSafeInteger(reportedSize) && reportedSize === decodedBuf.length;
    const sizeBytes = sizeMatches ? reportedSize : decodedBuf.length;
    const decodedText = decodedBuf.toString('utf8');
    promotedFile = {
      path: String(contentsResp.body.path ?? PROMOTED_FILE_PATH),
      present: true,
      http_status: 200,
      git_blob_sha: typeof contentsResp.body.sha === 'string' ? contentsResp.body.sha : null,
      size_bytes: sizeBytes,
      reported_size_matches: sizeMatches,
      content_sha256: 'sha256:' + crypto.createHash('sha256').update(decodedBuf).digest('hex'),
      within_350kib_cap: sizeBytes > 0 && sizeBytes < MAX_CODE_SEARCH_BYTES,
      has_en_sentinel: decodedText.includes(EN_MAIN_SENTINEL),
      has_cjk_sentinel: decodedText.includes(CJK_MAIN_SENTINEL),
    };
  } else if (contentsResp.status !== 404) {
    throw new Error('canary promoted file read failed: HTTP ' + contentsResp.status);
  }

  const canaryRepo = {
    full_name: repoFullName,
    private: isPrivate,
    default_branch: defaultBranch,
    seed_main_sha: SEED_MAIN_SHA,
    branches: Object.fromEntries(
      REQUIRED_BRANCHES.map((name) => [name, branchShas[name] ?? null]),
    ),
    main_sha: mainSha,
    main_commit_message: mainCommitMessage,
    main_commit_parents: mainCommitParents,
    promoted_file: promotedFile,
  };

  // 5. GitHub Code Search queries (read-only) with latency measurement
  const queries = {};
  for (const spec of CODE_SEARCH_QUERIES) {
    const queryString = spec.term + ' repo:' + CANARY_REPO;
    const route = searchRoute(spec.term);
    const startMs = nowMs();
    const resp = await fetchJson(route, normalizedToken, fetchImpl);
    const latencyMs = Math.max(0, Math.round(nowMs() - startMs));

    if (isRateLimited(resp.status, resp.headers)) {
      const retryAfter = readHeader(resp.headers, 'retry-after') || null;
      const rateLimitReset = readHeader(resp.headers, 'x-ratelimit-reset') || null;
      queries[spec.key] = {
        key: spec.key,
        query: queryString,
        http_status: resp.status,
        latency_ms: latencyMs,
        total_count: null,
        incomplete_results: null,
        matched_paths: [],
        matched_repositories: [],
        matched_target_file: false,
      };
      return baseSnapshot({
        targetSha,
        capturedAt,
        status: 'pending',
        canaryRepo,
        codeSearch: {
          queries,
          latency_summary: buildLatencySummary(queries),
        },
        prerequisite: {
          code: 'code_search_rate_limited',
          app_id_variable: 'RUN_STORE_WRITER_APP_ID',
          target_repository: CANARY_REPO,
          http_status: resp.status,
          failed_query: spec.key,
          retry_after: retryAfter,
          ratelimit_reset: rateLimitReset,
          message: oneLine(
            'GitHub Code Search rate-limited on query ' + spec.key +
            ' (HTTP ' + resp.status +
            (retryAfter ? ', retry-after=' + retryAfter : '') +
            (rateLimitReset ? ', reset=' + rateLimitReset : '') + ').',
          ),
        },
      });
    }

    if ([401, 403, 404].includes(resp.status)) {
      queries[spec.key] = {
        key: spec.key,
        query: queryString,
        http_status: resp.status,
        latency_ms: latencyMs,
        total_count: null,
        incomplete_results: null,
        matched_paths: [],
        matched_repositories: [],
        matched_target_file: false,
      };
      return baseSnapshot({
        targetSha,
        capturedAt,
        status: 'pending',
        canaryRepo,
        codeSearch: {
          queries,
          latency_summary: buildLatencySummary(queries),
        },
        prerequisite: {
          code: 'code_search_access_denied',
          app_id_variable: 'RUN_STORE_WRITER_APP_ID',
          target_repository: CANARY_REPO,
          http_status: resp.status,
          failed_query: spec.key,
          required_permissions: { contents: 'read', metadata: 'read' },
          message: oneLine(
            'GitHub denied Code Search access on query ' + spec.key +
            ' (HTTP ' + resp.status + ').',
          ),
        },
      });
    }

    if (!resp.ok || !resp.body || typeof resp.body !== 'object' || !Array.isArray(resp.body.items)) {
      throw new Error('unexpected Code Search response for ' + spec.key + ': HTTP ' + resp.status);
    }

    const items = resp.body.items.slice(0, 10);
    const matchedPaths = items.map((item) => String(item?.path ?? '')).filter(Boolean);
    const matchedRepositories = items.map((item) => String(item?.repository?.full_name ?? '')).filter(Boolean);
    const totalCount = Number(resp.body.total_count);
    assert.ok(Number.isSafeInteger(totalCount) && totalCount >= 0,
      'invalid total_count in Code Search response for ' + spec.key);

    queries[spec.key] = {
      key: spec.key,
      query: queryString,
      http_status: 200,
      latency_ms: latencyMs,
      total_count: totalCount,
      incomplete_results: Boolean(resp.body.incomplete_results),
      matched_paths: matchedPaths,
      matched_repositories: matchedRepositories,
      matched_target_file: items.some(
        (item) => item?.path === PROMOTED_FILE_PATH && item?.repository?.full_name === CANARY_REPO,
      ),
    };
  }

  const codeSearch = {
    queries,
    latency_summary: buildLatencySummary(queries),
  };

  // 6. Hard failure checks (security, branch layout, size cap, branch-leak invariants)
  const failures = [];
  if (repoFullName !== CANARY_REPO) failures.push('unexpected canary repository full_name: ' + repoFullName);
  if (!isPrivate) failures.push('canary repository must be private');
  if (defaultBranch !== 'main') failures.push('canary default_branch must be main, got ' + defaultBranch);
  for (const name of REQUIRED_BRANCHES) {
    if (!SHA_RE.test(String(canaryRepo.branches[name] ?? ''))) {
      failures.push('missing required canary branch: ' + name);
    }
  }
  if (!promotedFile.present) {
    failures.push('promoted file missing on main: ' + PROMOTED_FILE_PATH);
  } else {
    if (promotedFile.reported_size_matches === false) {
      failures.push('promoted file reported size does not match decoded content length');
    }
    if (!promotedFile.within_350kib_cap) {
      failures.push('promoted file exceeds <350 KiB Code Search cap: ' + promotedFile.size_bytes + ' bytes');
    }
    if (!promotedFile.has_en_sentinel) {
      failures.push('promoted file missing EN sentinel ' + EN_MAIN_SENTINEL);
    }
    if (!promotedFile.has_cjk_sentinel) {
      failures.push('promoted file missing CJK sentinel ' + CJK_MAIN_SENTINEL);
    }
  }
  for (const q of Object.values(queries)) {
    for (const repo of q.matched_repositories) {
      if (repo !== CANARY_REPO) {
        failures.push('foreign repository in Code Search results for ' + q.key + ': ' + repo);
      }
    }
  }
  if (queries.staging_only.total_count > 0) {
    failures.push('staging-only sentinel leaked into Code Search index: total_count=' + queries.staging_only.total_count);
  }
  if (queries.archive_only.total_count > 0) {
    failures.push('archive-only sentinel leaked into Code Search index: total_count=' + queries.archive_only.total_count);
  }

  if (failures.length > 0) {
    return baseSnapshot({
      targetSha,
      capturedAt,
      status: 'fail',
      failureReason: oneLine(failures.join('; ')),
      canaryRepo,
      codeSearch,
    });
  }

  // 7. Indexing completeness / lag checks (Pending, never fabricated Pass)
  const incompleteKeys = Object.values(queries)
    .filter((q) => q.incomplete_results)
    .map((q) => q.key);
  if (incompleteKeys.length > 0) {
    return baseSnapshot({
      targetSha,
      capturedAt,
      status: 'pending',
      canaryRepo,
      codeSearch,
      prerequisite: {
        code: 'code_search_incomplete_results',
        target_repository: CANARY_REPO,
        incomplete_queries: incompleteKeys,
        message: oneLine(
          'GitHub Code Search returned incomplete_results=true for: ' + incompleteKeys.join(', ') +
          '; repository indexing has not stabilized yet.',
        ),
      },
    });
  }

  const unindexed = [];
  if (queries.main_en.total_count === 0 || !queries.main_en.matched_target_file) {
    unindexed.push('main_en');
  }
  if (queries.main_cjk.total_count === 0 || !queries.main_cjk.matched_target_file) {
    unindexed.push('main_cjk');
  }
  if (unindexed.length > 0) {
    return baseSnapshot({
      targetSha,
      capturedAt,
      status: 'pending',
      canaryRepo,
      codeSearch,
      prerequisite: {
        code: 'code_search_not_yet_indexed',
        target_repository: CANARY_REPO,
        unindexed_queries: unindexed,
        message: oneLine(
          'Promoted main file is not yet indexed by GitHub Code Search for: ' +
          unindexed.join(', ') + '; re-run after async indexing lag completes.',
        ),
      },
    });
  }

  return baseSnapshot({
    targetSha,
    capturedAt,
    status: 'pass',
    canaryRepo,
    codeSearch,
  });
}

export function selfTest() {
  assert.equal(selectedCase([{ issue: 5861, criterion: 'SC-06' }]), true);
  assert.equal(selectedCase([{ issue: '5861', criterion: 'SC-06' }]), true);
  assert.equal(selectedCase([{ issue: 5861, criterion: 'SC-05' }]), false);
  assert.equal(selectedCase([{ issue: 3072, criterion: 'SC-01' }]), false);
  assert.equal(validateRoute(REPO_ROOT), REPO_ROOT);
  assert.equal(validateRoute(searchRoute(EN_MAIN_SENTINEL)), searchRoute(EN_MAIN_SENTINEL));
  assert.throws(() => validateRoute('/repos/BestNathan/nession'));
  assert.throws(() => validateRoute('/repos/' + CANARY_REPO + '/contents/../../secrets'));
  assert.throws(() => validateRoute('/search/code?q=' + encodeURIComponent('foo repo:BestNathan/nession') + '&per_page=10'));
  assert.throws(() => validateRoute('/repos/' + CANARY_REPO + '#frag'));
  assert.throws(() => validateRoute('/repos/' + CANARY_REPO + '\nInjected: true'));
  assert.throws(() => assertNoTokenLeak('{"x":"my-secret-tok"}', ['my-secret-tok']));
  assert.throws(() => assertNoTokenLeak('{"x":"ghs_1234567890abcdef"}', []));
  assert.throws(() => assertNoTokenLeak('{"x":"Bearer abc"}', []));
  assertNoTokenLeak('{"status":"pending","message":"ok"}', ['my-secret-tok']);
  console.log('case5861 trusted canary Code Search pre-stage self-test: pass');
}

export async function main() {
  selfTest();
  if (process.argv[2] === '--self-test') return;
  assert.equal(process.env.GITHUB_EVENT_NAME, 'push',
    'trusted canary pre-stage is restricted to protected main push');
  assert.equal(process.env.GITHUB_REF, 'refs/heads/main',
    'trusted canary pre-stage is restricted to protected main ref');
  const sha = process.env.NESSION_CASE_TARGET_SHA;
  assert.match(sha || '', SHA_RE, 'NESSION_CASE_TARGET_SHA must be exact 40-char hex SHA');
  assert.equal(sha, process.env.GITHUB_SHA,
    'trusted canary pre-stage requires exact main push checkout');
  const file = process.env.NESSION_CASE_SELECTION;
  const output = process.env.NESSION_CASE_SOURCE_SNAPSHOT;
  assert.ok(file && output, 'missing trusted Case selection / output path');
  const selection = JSON.parse(fs.readFileSync(file, 'utf8'));
  if (!selectedCase(selection)) {
    console.log('case5861 canary Code Search pre-stage not applicable');
    return;
  }
  const token = process.env.NESSION_5861_CANARY_TOKEN || '';
  const tokenOutcome = process.env.NESSION_5861_APP_TOKEN_OUTCOME || '';
  const snapshot = await collectCanarySnapshot({
    targetSha: sha,
    token,
    tokenOutcome,
  });
  const serialized = JSON.stringify(snapshot, null, 2) + '\n';
  assertNoTokenLeak(serialized, token ? [token] : []);
  fs.writeFileSync(output, serialized, { mode: 0o600, flag: 'wx' });
  const latency = snapshot.code_search?.latency_summary?.total_latency_ms;
  console.log(
    'Trusted read-only canary Code Search snapshot staged for 5861/SC-06 at ' + sha +
    ': status=' + snapshot.status +
    (snapshot.prerequisite?.code ? ' prerequisite=' + snapshot.prerequisite.code : '') +
    (typeof latency === 'number' ? ' total_latency_ms=' + latency : ''),
  );
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  });
}
