import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  ARCHIVE_ONLY_SENTINEL,
  CANARY_REPO,
  CJK_MAIN_SENTINEL,
  EN_MAIN_SENTINEL,
  MAX_CODE_SEARCH_BYTES,
  PROMOTED_FILE_PATH,
  SEED_MAIN_SHA,
  STAGING_ONLY_SENTINEL,
  assertNoTokenLeak,
  collectCanarySnapshot,
  selectedCase,
  validateRoute,
} from './acceptance-case-5861-prestage.mjs';
import { preStagedSnapshotEnvironment } from '../e2e/acceptance/evaluator/prestage-snapshot-environment.mjs';
import { selectTrustedCases } from './select-acceptance-cases.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const VERIFY_SCRIPT = path.join(ROOT, 'e2e', 'acceptance', 'cases', '5861', 'SC-06', 'verify.cjs');
const CASES_ROOT = path.join(ROOT, 'e2e', 'acceptance', 'cases');
const TARGET_SHA = 'a'.repeat(40);
const STAGING_SHA = '3abd2b2db4ac55225ac8fb5f9ca0cf616aeca7f6';
const ARCHIVE_SHA = 'c3c3e9516d24d07dcca157126b80dbdbc7859d96';
const MOCK_TOKEN = 'mock_canary_installation_token_value_for_tests_only';
const SAMPLE_PROMOTED_TEXT =
  '---\nmemory_id: canary-001\nkind: fact\n---\n\n' +
  EN_MAIN_SENTINEL + '\n' +
  CJK_MAIN_SENTINEL + '\n';

function jsonResponse(status, body, headers = {}) {
  const hdrs = new Headers(headers);
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: hdrs,
    async text() {
      return typeof body === 'string' ? body : JSON.stringify(body);
    },
  };
}

function makeMockFetch(overrides = {}) {
  const contentBuf = Buffer.from(overrides.promotedContent ?? SAMPLE_PROMOTED_TEXT, 'utf8');
  const fileSize = overrides.reportedSize ?? contentBuf.length;
  const repoPrivate = overrides.private ?? true;
  const defaultBranch = overrides.defaultBranch ?? 'main';
  const branches = overrides.branches ?? [
    { name: 'main', commit: { sha: SEED_MAIN_SHA } },
    { name: 'staging', commit: { sha: STAGING_SHA } },
    { name: 'archive', commit: { sha: ARCHIVE_SHA } },
  ];
  const searchResponses = overrides.searchResponses ?? {
    main_en: jsonResponse(200, {
      total_count: 1,
      incomplete_results: false,
      items: [{ path: PROMOTED_FILE_PATH, repository: { full_name: CANARY_REPO } }],
    }),
    main_cjk: jsonResponse(200, {
      total_count: 1,
      incomplete_results: false,
      items: [{ path: PROMOTED_FILE_PATH, repository: { full_name: CANARY_REPO } }],
    }),
    staging_only: jsonResponse(200, {
      total_count: 0,
      incomplete_results: false,
      items: [],
    }),
    archive_only: jsonResponse(200, {
      total_count: 0,
      incomplete_results: false,
      items: [],
    }),
  };

  const calls = [];
  const fetchImpl = async (url, init = {}) => {
    assert.equal(init.method, 'GET', 'prestage must only issue GET requests');
    calls.push({ url, method: init.method });
    const parsed = new URL(url);
    const route = parsed.pathname + parsed.search;

    if (overrides.onRoute) {
      const custom = overrides.onRoute(route, parsed);
      if (custom) return custom;
    }

    if (route === '/repos/' + CANARY_REPO) {
      return overrides.repoResponse ?? jsonResponse(200, {
        full_name: overrides.repoFullName ?? CANARY_REPO,
        private: repoPrivate,
        default_branch: defaultBranch,
      });
    }
    if (route === '/repos/' + CANARY_REPO + '/branches?per_page=100') {
      return overrides.branchesResponse ?? jsonResponse(200, branches);
    }
    if (route === '/repos/' + CANARY_REPO + '/commits/main') {
      return overrides.commitResponse ?? jsonResponse(200, {
        sha: SEED_MAIN_SHA,
        parents: [{ sha: 'cbdc1bd11a1882d52442a8053494cd12c012ab09' }],
        commit: { message: 'feat(canary): promote synthetic CJK/EN record from staging to main' },
      });
    }
    if (route === '/repos/' + CANARY_REPO + '/contents/' + PROMOTED_FILE_PATH + '?ref=main') {
      return overrides.contentsResponse ?? jsonResponse(200, {
        path: PROMOTED_FILE_PATH,
        sha: 'b8124274719f870d28ff240716a0dace310b04f8',
        size: fileSize,
        encoding: 'base64',
        content: contentBuf.toString('base64'),
      });
    }
    if (parsed.pathname === '/search/code') {
      const q = parsed.searchParams.get('q') || '';
      if (q.startsWith(EN_MAIN_SENTINEL)) return searchResponses.main_en;
      if (q.startsWith(CJK_MAIN_SENTINEL)) return searchResponses.main_cjk;
      if (q.startsWith(STAGING_ONLY_SENTINEL)) return searchResponses.staging_only;
      if (q.startsWith(ARCHIVE_ONLY_SENTINEL)) return searchResponses.archive_only;
    }
    throw new Error('unexpected mock fetch route: ' + route);
  };
  return { fetchImpl, calls };
}

function makeClock(stepMs = 15) {
  let t = 1000;
  return () => {
    const current = t;
    t += stepMs;
    return current;
  };
}

function withTempDir(fn) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-5861-test-'));
  try {
    return fn(dir);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

function runVerify(snapshotFile, extraEnv = {}) {
  const env = {
    PATH: process.env.PATH,
    HOME: process.env.HOME,
    TMPDIR: process.env.TMPDIR,
  };
  if (snapshotFile !== null) {
    env.NESSION_CASE5861_CANARY_SNAPSHOT = snapshotFile;
  }
  for (const [key, value] of Object.entries(extraEnv)) {
    if (value === undefined) delete env[key];
    else env[key] = value;
  }
  const res = spawnSync(process.execPath, [VERIFY_SCRIPT], {
    cwd: ROOT,
    env,
    encoding: 'utf8',
    timeout: 15_000,
  });
  const line = String(res.stdout || '').trim().split('\n').filter(Boolean).at(-1);
  assert.ok(line, 'verify.cjs must emit a JSON line; stderr=' + res.stderr);
  return { exitCode: res.status, result: JSON.parse(line), stderr: res.stderr };
}

test('1. missing token / App not installed returns pending with zero token leak', async () => {
  const snapshot = await collectCanarySnapshot({
    targetSha: TARGET_SHA,
    token: '',
    tokenOutcome: 'failure',
    fetchImpl: () => { throw new Error('fetch must not be called without token'); },
  });
  assert.equal(snapshot.status, 'pending');
  assert.equal(snapshot.prerequisite.code, 'app_not_installed_on_canary_repo');
  assert.equal(snapshot.prerequisite.token_mint_outcome, 'failure');
  assert.equal(snapshot.canary_repo, null);
  assert.equal(snapshot.code_search, null);

  const serialized = JSON.stringify(snapshot, null, 2) + '\n';
  assertNoTokenLeak(serialized, [MOCK_TOKEN]);

  withTempDir((dir) => {
    const file = path.join(dir, 'snapshot.json');
    fs.writeFileSync(file, serialized);
    const { exitCode, result } = runVerify(file);
    assert.equal(exitCode, 0);
    assert.equal(result.status, 'pending');
    assert.match(result.summary, /app_not_installed_on_canary_repo/);
  });
});

test('2. canary repo 403/404 returns pending canary_repo_access_denied', async () => {
  for (const status of [403, 404]) {
    const { fetchImpl } = makeMockFetch({
      repoResponse: jsonResponse(status, { message: 'Not Found' }),
    });
    const snapshot = await collectCanarySnapshot({
      targetSha: TARGET_SHA,
      token: MOCK_TOKEN,
      tokenOutcome: 'success',
      fetchImpl,
    });
    assert.equal(snapshot.status, 'pending');
    assert.equal(snapshot.prerequisite.code, 'canary_repo_access_denied');
    assert.equal(snapshot.prerequisite.http_status, status);
    assertNoTokenLeak(JSON.stringify(snapshot), [MOCK_TOKEN]);

    withTempDir((dir) => {
      const file = path.join(dir, 'snapshot.json');
      fs.writeFileSync(file, JSON.stringify(snapshot));
      const { exitCode, result } = runVerify(file);
      assert.equal(exitCode, 0);
      assert.equal(result.status, 'pending');
      assert.match(result.summary, /canary_repo_access_denied/);
    });
  }
});

test('3. unindexed or incomplete_results Code Search returns pending, never pass', async () => {
  const cases = [
    {
      name: 'main_en total_count=0',
      code: 'code_search_not_yet_indexed',
      searchResponses: {
        main_en: jsonResponse(200, { total_count: 0, incomplete_results: false, items: [] }),
        main_cjk: jsonResponse(200, {
          total_count: 1,
          incomplete_results: false,
          items: [{ path: PROMOTED_FILE_PATH, repository: { full_name: CANARY_REPO } }],
        }),
        staging_only: jsonResponse(200, { total_count: 0, incomplete_results: false, items: [] }),
        archive_only: jsonResponse(200, { total_count: 0, incomplete_results: false, items: [] }),
      },
    },
    {
      name: 'main_cjk total_count=0',
      code: 'code_search_not_yet_indexed',
      searchResponses: {
        main_en: jsonResponse(200, {
          total_count: 1,
          incomplete_results: false,
          items: [{ path: PROMOTED_FILE_PATH, repository: { full_name: CANARY_REPO } }],
        }),
        main_cjk: jsonResponse(200, { total_count: 0, incomplete_results: false, items: [] }),
        staging_only: jsonResponse(200, { total_count: 0, incomplete_results: false, items: [] }),
        archive_only: jsonResponse(200, { total_count: 0, incomplete_results: false, items: [] }),
      },
    },
    {
      name: 'incomplete_results=true',
      code: 'code_search_incomplete_results',
      searchResponses: {
        main_en: jsonResponse(200, {
          total_count: 1,
          incomplete_results: true,
          items: [{ path: PROMOTED_FILE_PATH, repository: { full_name: CANARY_REPO } }],
        }),
        main_cjk: jsonResponse(200, {
          total_count: 1,
          incomplete_results: true,
          items: [{ path: PROMOTED_FILE_PATH, repository: { full_name: CANARY_REPO } }],
        }),
        staging_only: jsonResponse(200, { total_count: 0, incomplete_results: true, items: [] }),
        archive_only: jsonResponse(200, { total_count: 0, incomplete_results: true, items: [] }),
      },
    },
  ];

  for (const tc of cases) {
    const { fetchImpl } = makeMockFetch({ searchResponses: tc.searchResponses });
    const snapshot = await collectCanarySnapshot({
      targetSha: TARGET_SHA,
      token: MOCK_TOKEN,
      tokenOutcome: 'success',
      fetchImpl,
      nowMs: makeClock(20),
    });
    assert.equal(snapshot.status, 'pending', tc.name);
    assert.equal(snapshot.prerequisite.code, tc.code, tc.name);
    assertNoTokenLeak(JSON.stringify(snapshot), [MOCK_TOKEN]);

    withTempDir((dir) => {
      const file = path.join(dir, 'snapshot.json');
      fs.writeFileSync(file, JSON.stringify(snapshot));
      const { exitCode, result } = runVerify(file);
      assert.equal(exitCode, 0, tc.name);
      assert.equal(result.status, 'pending', tc.name);
      assert.match(result.summary, new RegExp(tc.code), tc.name);
    });
  }
});

test('4. rate-limited Code Search (403 remaining=0 and 429 retry-after) returns pending', async () => {
  const rateLimitCases = [
    jsonResponse(403, { message: 'rate limit exceeded' }, { 'x-ratelimit-remaining': '0', 'x-ratelimit-reset': '1800000000' }),
    jsonResponse(429, { message: 'secondary rate limit' }, { 'retry-after': '60' }),
  ];

  for (const resp of rateLimitCases) {
    const { fetchImpl } = makeMockFetch({
      searchResponses: {
        main_en: resp,
        main_cjk: jsonResponse(200, { total_count: 0, incomplete_results: false, items: [] }),
        staging_only: jsonResponse(200, { total_count: 0, incomplete_results: false, items: [] }),
        archive_only: jsonResponse(200, { total_count: 0, incomplete_results: false, items: [] }),
      },
    });
    const snapshot = await collectCanarySnapshot({
      targetSha: TARGET_SHA,
      token: MOCK_TOKEN,
      tokenOutcome: 'success',
      fetchImpl,
      nowMs: makeClock(12),
    });
    assert.equal(snapshot.status, 'pending');
    assert.equal(snapshot.prerequisite.code, 'code_search_rate_limited');
    assert.equal(snapshot.code_search.latency_summary.queries_executed, 1);
    assertNoTokenLeak(JSON.stringify(snapshot), [MOCK_TOKEN]);
  }
});

test('5. happy path returns pass with measured latencies and zero tokens, verified by verify.cjs', async () => {
  const { fetchImpl, calls } = makeMockFetch();
  const snapshot = await collectCanarySnapshot({
    targetSha: TARGET_SHA,
    token: MOCK_TOKEN,
    tokenOutcome: 'success',
    fetchImpl,
    nowMs: makeClock(25),
  });
  assert.equal(calls.length, 8);
  assert.equal(snapshot.status, 'pass');
  assert.equal(snapshot.prerequisite, null);
  assert.equal(snapshot.failure_reason, null);
  assert.equal(snapshot.canary_repo.private, true);
  assert.equal(snapshot.canary_repo.default_branch, 'main');
  assert.equal(snapshot.canary_repo.promoted_file.within_350kib_cap, true);
  assert.equal(snapshot.canary_repo.promoted_file.has_en_sentinel, true);
  assert.equal(snapshot.canary_repo.promoted_file.has_cjk_sentinel, true);
  assert.equal(snapshot.code_search.queries.main_en.total_count, 1);
  assert.equal(snapshot.code_search.queries.main_cjk.total_count, 1);
  assert.equal(snapshot.code_search.queries.staging_only.total_count, 0);
  assert.equal(snapshot.code_search.queries.archive_only.total_count, 0);
  assert.equal(snapshot.code_search.latency_summary.queries_executed, 4);
  assert.equal(snapshot.code_search.latency_summary.total_latency_ms, 100);
  assert.equal(snapshot.code_search.latency_summary.max_latency_ms, 25);

  const serialized = JSON.stringify(snapshot, null, 2) + '\n';
  assertNoTokenLeak(serialized, [MOCK_TOKEN]);

  withTempDir((dir) => {
    const file = path.join(dir, 'snapshot.json');
    fs.writeFileSync(file, serialized);
    const { exitCode, result } = runVerify(file);
    assert.equal(exitCode, 0);
    assert.equal(result.status, 'pass');
    assert.ok(result.evidence.length >= 2);
    for (const item of result.evidence) {
      assert.equal(item.type, 'runtime');
      assert.doesNotMatch(item.value, /[\r\n]/);
    }
    assert.match(result.evidence[1].value, /total_latency_ms=100/);
  });
});

test('6. branch isolation violation (staging or archive hit > 0) fails hard', async () => {
  for (const leakedKey of ['staging_only', 'archive_only']) {
    const searchResponses = {
      main_en: jsonResponse(200, {
        total_count: 1,
        incomplete_results: false,
        items: [{ path: PROMOTED_FILE_PATH, repository: { full_name: CANARY_REPO } }],
      }),
      main_cjk: jsonResponse(200, {
        total_count: 1,
        incomplete_results: false,
        items: [{ path: PROMOTED_FILE_PATH, repository: { full_name: CANARY_REPO } }],
      }),
      staging_only: jsonResponse(200, { total_count: 0, incomplete_results: false, items: [] }),
      archive_only: jsonResponse(200, { total_count: 0, incomplete_results: false, items: [] }),
    };
    searchResponses[leakedKey] = jsonResponse(200, {
      total_count: 1,
      incomplete_results: false,
      items: [{ path: 'leaked.md', repository: { full_name: CANARY_REPO } }],
    });
    const { fetchImpl } = makeMockFetch({ searchResponses });
    const snapshot = await collectCanarySnapshot({
      targetSha: TARGET_SHA,
      token: MOCK_TOKEN,
      tokenOutcome: 'success',
      fetchImpl,
    });
    assert.equal(snapshot.status, 'fail', leakedKey);
    assert.match(snapshot.failure_reason, /leaked into Code Search index/, leakedKey);

    withTempDir((dir) => {
      const file = path.join(dir, 'snapshot.json');
      fs.writeFileSync(file, JSON.stringify(snapshot));
      const { exitCode, result } = runVerify(file);
      assert.equal(exitCode, 1, leakedKey);
      assert.equal(result.status, 'fail', leakedKey);
    });
  }
});

test('7. oversized promoted file (>=350 KiB) or non-private repo fails hard', async () => {
  const oversized = SAMPLE_PROMOTED_TEXT + 'x'.repeat(MAX_CODE_SEARCH_BYTES);
  const { fetchImpl: oversizedFetch } = makeMockFetch({ promotedContent: oversized });
  const oversizedSnapshot = await collectCanarySnapshot({
    targetSha: TARGET_SHA,
    token: MOCK_TOKEN,
    tokenOutcome: 'success',
    fetchImpl: oversizedFetch,
  });
  assert.equal(oversizedSnapshot.status, 'fail');
  assert.match(oversizedSnapshot.failure_reason, /350 KiB/);

  const { fetchImpl: publicFetch } = makeMockFetch({ private: false });
  const publicSnapshot = await collectCanarySnapshot({
    targetSha: TARGET_SHA,
    token: MOCK_TOKEN,
    tokenOutcome: 'success',
    fetchImpl: publicFetch,
  });
  assert.equal(publicSnapshot.status, 'fail');
  assert.match(publicSnapshot.failure_reason, /must be private/);

  withTempDir((dir) => {
    const f1 = path.join(dir, 'oversized.json');
    fs.writeFileSync(f1, JSON.stringify(oversizedSnapshot));
    assert.equal(runVerify(f1).exitCode, 1);

    const f2 = path.join(dir, 'public.json');
    fs.writeFileSync(f2, JSON.stringify(publicSnapshot));
    assert.equal(runVerify(f2).exitCode, 1);
  });
});

test('8. negative security and tamper checks on verify.cjs and helpers', async () => {
  // Missing env var -> pending
  const unset = runVerify(null);
  assert.equal(unset.exitCode, 0);
  assert.equal(unset.result.status, 'pending');

  // Missing file -> pending
  const missing = runVerify(path.join(os.tmpdir(), 'definitely-missing-5861-snapshot.json'));
  assert.equal(missing.exitCode, 0);
  assert.equal(missing.result.status, 'pending');

  // Build valid base pass snapshot
  const { fetchImpl } = makeMockFetch();
  const headSha = execFileSync('git', ['rev-parse', 'HEAD'], { cwd: ROOT, encoding: 'utf8' }).trim();
  const valid = await collectCanarySnapshot({
    targetSha: headSha,
    token: MOCK_TOKEN,
    tokenOutcome: 'success',
    fetchImpl,
  });
  assert.equal(valid.status, 'pass');

  withTempDir((dir) => {
    // Forged pass with 0 CJK hits -> fail
    const forged = structuredClone(valid);
    forged.code_search.queries.main_cjk.total_count = 0;
    const forgedFile = path.join(dir, 'forged.json');
    fs.writeFileSync(forgedFile, JSON.stringify(forged));
    const forgedRun = runVerify(forgedFile, { NESSION_ACCEPTANCE_TARGET_SHA: headSha });
    assert.equal(forgedRun.exitCode, 1);
    assert.equal(forgedRun.result.status, 'fail');

    // Stale target_sha -> fail
    const stale = structuredClone(valid);
    stale.target_sha = 'b'.repeat(40);
    const staleFile = path.join(dir, 'stale.json');
    fs.writeFileSync(staleFile, JSON.stringify(stale));
    const staleRun = runVerify(staleFile, { NESSION_ACCEPTANCE_TARGET_SHA: headSha });
    assert.equal(staleRun.exitCode, 1);
    assert.equal(staleRun.result.status, 'fail');
    assert.match(staleRun.result.summary, /stale\/foreign/);

    // Leaked token string in snapshot -> fail
    const leaked = structuredClone(valid);
    leaked.canary_repo.main_commit_message = 'oops ghs_1234567890abcdef';
    const leakedFile = path.join(dir, 'leaked.json');
    fs.writeFileSync(leakedFile, JSON.stringify(leaked));
    const leakedRun = runVerify(leakedFile);
    assert.equal(leakedRun.exitCode, 1);
    assert.equal(leakedRun.result.status, 'fail');
    assert.match(leakedRun.result.summary, /forbidden credential pattern/);

    // Leaked token in verify.cjs env -> fail
    const validFile = path.join(dir, 'valid.json');
    fs.writeFileSync(validFile, JSON.stringify(valid));
    const envLeak = runVerify(validFile, { GH_TOKEN: 'leaked' });
    assert.equal(envLeak.exitCode, 1);
    assert.equal(envLeak.result.status, 'fail');
    assert.match(envLeak.result.summary, /credential leaked/);

    // GITHUB_ACTIONS=true with non-push/non-main -> fail
    const badCiEvent = runVerify(validFile, {
      GITHUB_ACTIONS: 'true',
      GITHUB_EVENT_NAME: 'workflow_dispatch',
      GITHUB_REF: 'refs/heads/main',
    });
    assert.equal(badCiEvent.exitCode, 1);
    assert.equal(badCiEvent.result.status, 'fail');

    const badCiRef = runVerify(validFile, {
      GITHUB_ACTIONS: 'true',
      GITHUB_EVENT_NAME: 'push',
      GITHUB_REF: 'refs/heads/staging',
    });
    assert.equal(badCiRef.exitCode, 1);
    assert.equal(badCiRef.result.status, 'fail');
  });

  // Route & leak guards
  assert.equal(selectedCase([{ issue: 5861, criterion: 'SC-06' }]), true);
  assert.equal(selectedCase([{ issue: 5861, criterion: 'SC-05' }]), false);
  assert.throws(() => validateRoute('/repos/BestNathan/nession'));
  assert.throws(() => validateRoute('/repos/' + CANARY_REPO + '/contents/../../etc/passwd'));
  assert.throws(() => validateRoute('/search/code?q=foo%20repo:other/repo&per_page=10'));
  assert.throws(() => assertNoTokenLeak('{"tok":"' + MOCK_TOKEN + '"}', [MOCK_TOKEN]));
  assert.throws(() => assertNoTokenLeak('{"tok":"github_pat_1234567890"}', []));
});

test('9. preStagedSnapshotEnvironment forwards only path and non-secret CI identity to 5861/SC-06', () => {
  const req = {
    issueNumber: 5861,
    criterion: 'SC-06',
    stage: 'post-merge',
    targetSha: TARGET_SHA,
    verifierLane: 'standard',
    verifierType: 'runtime',
  };
  const host = {
    NESSION_CASE5861_CANARY_SNAPSHOT: '/runner/tmp/5861-canary-code-search.json',
    GITHUB_ACTIONS: 'true',
    GITHUB_EVENT_NAME: 'push',
    GITHUB_REF: 'refs/heads/main',
    NESSION_5861_CANARY_TOKEN: 'must-not-forward',
    GH_TOKEN: 'must-not-forward',
    RUN_STORE_WRITER_APP_PRIVATE_KEY: 'must-not-forward',
  };
  assert.deepEqual(preStagedSnapshotEnvironment(req, host), {
    NESSION_CASE5861_CANARY_SNAPSHOT: '/runner/tmp/5861-canary-code-search.json',
    GITHUB_ACTIONS: 'true',
    GITHUB_EVENT_NAME: 'push',
    GITHUB_REF: 'refs/heads/main',
  });
  for (const bad of [
    { issueNumber: 5860 },
    { criterion: 'SC-05' },
    { stage: 'staging' },
    { verifierLane: 'live-cli' },
    { verifierType: 'browser' },
    { targetSha: 'main' },
  ]) {
    assert.deepEqual(preStagedSnapshotEnvironment({ ...req, ...bad }, host), {});
  }
  for (const badPath of ['', 'relative/path.json', '/runner/../etc/passwd', '/tmp/a\nb.json']) {
    assert.deepEqual(
      preStagedSnapshotEnvironment(req, { ...host, NESSION_CASE5861_CANARY_SNAPSHOT: badPath }),
      {},
    );
  }
});

test('10. selectTrustedCases selects 5861/SC-06 on post-merge linux standard lane', () => {
  const fence = '`'.repeat(3);
  const issue = {
    number: 5861,
    title: 'Memory P1',
    body: [
      '## Success Criteria',
      '- [ ] SC-06 canary Code Search verification',
      '',
      '## Acceptance Report',
      '| Criterion | Result | Evidence |',
      '|---|---|---|',
      '| SC-06 | Pending | awaiting canary |',
      '',
      '## Acceptance Plan',
      fence + 'yaml',
      'acceptance:',
      '  SC-06:',
      '    when: merged',
      '    branch: main',
      '    method: case',
      fence,
      '',
      '## Product alignment',
      '- [x] aligned',
      '**Status:** Approved',
    ].join('\n'),
  };
  const selected = selectTrustedCases({
    issueNumbers: [5861],
    issues: [issue],
    stage: 'post-merge',
    targetSha: TARGET_SHA,
    runId: 1,
    platform: 'linux',
    runner: 'standard',
    sourceCaseRoot: CASES_ROOT,
  });
  assert.deepEqual(selected.coverage.missing, []);
  assert.equal(selected.coverage.status, 'selected');
  assert.equal(selected.selected.length, 1);
  assert.equal(selected.selected[0].issue, 5861);
  assert.equal(selected.selected[0].criterion, 'SC-06');
  assert.equal(selected.selected[0].needs_browser, false);
});
