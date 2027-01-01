'use strict';
// #5861 SC-06: strictly uncredentialed post-merge Acceptance Case verifying the
// trusted-main pre-staged GitHub Code Search snapshot for the private synthetic
// canary repo `BestNathan/nession-memory-canary`. Never fabricates Pass when
// the snapshot is missing, unindexed, rate-limited, or lacks App installation.
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const REPO_ROOT = path.resolve(__dirname, '../../../../..');
const CANARY_REPO = 'BestNathan/nession-memory-canary';
const PROMOTED_FILE_PATH = 'memory/fact/project/canary-cjk-en-main.md';
const MAX_CODE_SEARCH_BYTES = 350 * 1024;
const EN_MAIN_SENTINEL = 'CANARY_MAIN_CJK_EN_5861';
const CJK_MAIN_SENTINEL = '记忆系统分片检索基准';
const STAGING_ONLY_SENTINEL = 'CANARY_STAGING_ONLY_SENTINEL_5861';
const ARCHIVE_ONLY_SENTINEL = 'CANARY_ARCHIVE_ONLY_SENTINEL_5861';
const SNAPSHOT_KIND = 'nession_5861_sc06_canary_code_search_snapshot_v1';
const SHA_RE = /^[0-9a-f]{40}$/;

const FORBIDDEN_ENV_KEYS = [
  'NESSION_5861_CANARY_TOKEN',
  'RUN_STORE_WRITER_APP_PRIVATE_KEY',
  'GH_TOKEN',
  'GITHUB_TOKEN',
];

const EXPECTED_TOP_KEYS = [
  'schema_version',
  'kind',
  'issue',
  'criterion',
  'repository',
  'target_sha',
  'captured_at',
  'status',
  'prerequisite',
  'failure_reason',
  'canary_repo',
  'code_search',
].sort();

const TOKEN_LEAK_PATTERNS = [
  /ghs_[A-Za-z0-9_]{8,}/,
  /ghp_[A-Za-z0-9_]{8,}/,
  /gho_[A-Za-z0-9_]{8,}/,
  /ghu_[A-Za-z0-9_]{8,}/,
  /github_pat_[A-Za-z0-9_]{8,}/,
  /PRIVATE KEY/,
  /Bearer\s+/i,
];

function oneLine(value) {
  return String(value ?? '').replace(/[\r\n]+/g, ' ').trim();
}

function emit(payload, exitCode = 0) {
  process.stdout.write(JSON.stringify(payload) + '\n');
  if (exitCode !== 0) process.exitCode = exitCode;
}

function assertNoLeakedCredentialsInEnv() {
  for (const key of FORBIDDEN_ENV_KEYS) {
    const val = process.env[key];
    if (typeof val === 'string' && val.trim().length > 0) {
      throw new Error('credential leaked into uncredentialed Case environment: ' + key);
    }
  }
}

function resolveTargetSha() {
  const envSha = String(process.env.NESSION_ACCEPTANCE_TARGET_SHA || '').trim();
  const headSha = String(
    execFileSync('git', ['rev-parse', 'HEAD'], { cwd: REPO_ROOT, encoding: 'utf8', timeout: 15_000 }),
  ).trim();
  if (envSha) {
    assert.match(envSha, SHA_RE, 'NESSION_ACCEPTANCE_TARGET_SHA must be a 40-char lowercase hex SHA');
    assert.equal(headSha, envSha, 'checkout HEAD does not match NESSION_ACCEPTANCE_TARGET_SHA');
    return { targetSha: envSha, pinned: true };
  }
  return { targetSha: SHA_RE.test(headSha) ? headSha : 'local-unpinned', pinned: false };
}

function formatQueryEvidence(queries) {
  if (!queries || typeof queries !== 'object') return 'queries=none';
  return ['main_en', 'main_cjk', 'staging_only', 'archive_only']
    .filter((key) => queries[key] && typeof queries[key] === 'object')
    .map((key) => {
      const q = queries[key];
      return key + '(http=' + q.http_status + ',hits=' + q.total_count +
        ',incomplete=' + q.incomplete_results + ',latency_ms=' + q.latency_ms + ')';
    })
    .join(' ');
}

function verifyPassedSnapshot(snapshot) {
  const repo = snapshot.canary_repo;
  assert.ok(repo && typeof repo === 'object' && !Array.isArray(repo), 'missing canary_repo in pass snapshot');
  assert.equal(repo.full_name, CANARY_REPO, 'unexpected canary repo full_name');
  assert.equal(repo.private, true, 'canary repo must be private');
  assert.equal(repo.default_branch, 'main', 'canary default_branch must be main');
  assert.ok(repo.branches && typeof repo.branches === 'object', 'missing canary branches');
  for (const name of ['main', 'staging', 'archive']) {
    assert.match(String(repo.branches[name] ?? ''), SHA_RE, 'missing valid SHA for branch ' + name);
  }
  assert.match(String(repo.main_sha ?? ''), SHA_RE, 'missing valid main_sha');

  const file = repo.promoted_file;
  assert.ok(file && typeof file === 'object', 'missing promoted_file metadata');
  assert.equal(file.path, PROMOTED_FILE_PATH, 'unexpected promoted file path');
  assert.equal(file.present, true, 'promoted file must be present on main');
  assert.equal(file.http_status, 200, 'promoted file HTTP status must be 200');
  assert.ok(Number.isSafeInteger(file.size_bytes) && file.size_bytes > 0 && file.size_bytes < MAX_CODE_SEARCH_BYTES,
    'promoted file size must be >0 and <350 KiB');
  assert.equal(file.within_350kib_cap, true, 'promoted file must satisfy <350 KiB cap');
  assert.equal(file.has_en_sentinel, true, 'promoted file missing EN sentinel');
  assert.equal(file.has_cjk_sentinel, true, 'promoted file missing CJK sentinel');
  assert.match(String(file.content_sha256 ?? ''), /^sha256:[0-9a-f]{64}$/, 'missing valid promoted file sha256');

  const cs = snapshot.code_search;
  assert.ok(cs && typeof cs === 'object' && cs.queries && typeof cs.queries === 'object',
    'missing code_search results in pass snapshot');
  const q = cs.queries;
  const specs = [
    ['main_en', EN_MAIN_SENTINEL, true],
    ['main_cjk', CJK_MAIN_SENTINEL, true],
    ['staging_only', STAGING_ONLY_SENTINEL, false],
    ['archive_only', ARCHIVE_ONLY_SENTINEL, false],
  ];
  for (const [key, term, expectHit] of specs) {
    const entry = q[key];
    assert.ok(entry && typeof entry === 'object', 'missing Code Search query result: ' + key);
    assert.equal(entry.key, key, 'mismatched query key: ' + key);
    assert.equal(entry.query, term + ' repo:' + CANARY_REPO, 'unexpected query string for ' + key);
    assert.equal(entry.http_status, 200, 'query ' + key + ' must be HTTP 200');
    assert.equal(entry.incomplete_results, false, 'query ' + key + ' must have incomplete_results=false');
    assert.ok(Number.isSafeInteger(entry.latency_ms) && entry.latency_ms >= 0,
      'query ' + key + ' must record non-negative latency_ms');
    assert.ok(Number.isSafeInteger(entry.total_count) && entry.total_count >= 0,
      'query ' + key + ' must record non-negative total_count');
    assert.ok(Array.isArray(entry.matched_repositories), 'query ' + key + ' missing matched_repositories');
    for (const matchedRepo of entry.matched_repositories) {
      assert.equal(matchedRepo, CANARY_REPO, 'foreign repository matched in query ' + key);
    }
    if (expectHit) {
      assert.ok(entry.total_count >= 1, 'expected >=1 hit for ' + key + ', got ' + entry.total_count);
      assert.equal(entry.matched_target_file, true, 'expected ' + key + ' to match ' + PROMOTED_FILE_PATH);
    } else {
      assert.equal(entry.total_count, 0, 'expected 0 hits for non-default branch sentinel ' + key);
    }
  }
}

function main() {
  assertNoLeakedCredentialsInEnv();
  const { targetSha, pinned } = resolveTargetSha();

  if (process.env.GITHUB_ACTIONS === 'true') {
    assert.equal(process.env.GITHUB_EVENT_NAME, 'push',
      'canary snapshot accepted only on canonical main push');
    assert.equal(process.env.GITHUB_REF, 'refs/heads/main',
      'canary snapshot accepted only on refs/heads/main');
  }

  const snapshotPath = String(process.env.NESSION_CASE5861_CANARY_SNAPSHOT || '').trim();
  if (!snapshotPath) {
    emit({
      status: 'pending',
      summary: oneLine('Pre-staged #5861 SC-06 canary Code Search snapshot path is absent; cannot verify Code Search recall without trusted-main prestage.'),
      evidence: [
        { type: 'runtime', value: oneLine('target_sha=' + targetSha + '; snapshot=unset; prerequisite=missing_prestage_snapshot') },
      ],
    }, 0);
    return;
  }

  if (!path.isAbsolute(snapshotPath) || snapshotPath.split(/[\\/]+/).includes('..')) {
    throw new Error('snapshot path must be an absolute normalized path');
  }

  if (!fs.existsSync(snapshotPath)) {
    emit({
      status: 'pending',
      summary: oneLine('Pre-staged #5861 SC-06 canary Code Search snapshot file does not exist; leaving SC-06 Pending.'),
      evidence: [
        { type: 'runtime', value: oneLine('target_sha=' + targetSha + '; snapshot=missing_file; prerequisite=missing_prestage_snapshot') },
      ],
    }, 0);
    return;
  }

  const rawText = fs.readFileSync(snapshotPath, 'utf8');
  for (const pattern of TOKEN_LEAK_PATTERNS) {
    if (pattern.test(rawText)) {
      throw new Error('pre-staged snapshot contains forbidden credential pattern: ' + pattern);
    }
  }

  const snapshot = JSON.parse(rawText);
  assert.ok(snapshot && typeof snapshot === 'object' && !Array.isArray(snapshot),
    'snapshot must be a JSON object');
  assert.deepEqual(Object.keys(snapshot).sort(), EXPECTED_TOP_KEYS,
    'snapshot contains unexpected or missing top-level keys');
  assert.equal(snapshot.schema_version, 1, 'unsupported snapshot schema_version');
  assert.equal(snapshot.kind, SNAPSHOT_KIND, 'unexpected snapshot kind');
  assert.equal(snapshot.issue, 5861, 'snapshot issue mismatch');
  assert.equal(snapshot.criterion, 'SC-06', 'snapshot criterion mismatch');
  assert.equal(snapshot.repository, CANARY_REPO, 'snapshot repository mismatch');
  assert.ok(Number.isFinite(Date.parse(String(snapshot.captured_at ?? ''))),
    'snapshot captured_at must be a valid ISO timestamp');
  assert.match(String(snapshot.target_sha ?? ''), SHA_RE, 'snapshot target_sha must be 40-char hex');
  if (pinned) {
    assert.equal(snapshot.target_sha, targetSha, 'stale/foreign canary snapshot target_sha');
  }

  if (snapshot.status === 'pending') {
    const prereq = snapshot.prerequisite;
    assert.ok(prereq && typeof prereq === 'object' && !Array.isArray(prereq),
      'pending snapshot must include prerequisite object');
    const code = oneLine(prereq.code || '');
    const message = oneLine(prereq.message || '');
    assert.ok(code.length > 0 && message.length > 0,
      'pending snapshot prerequisite requires non-empty code and message');
    const evidence = [
      { type: 'runtime', value: oneLine('target_sha=' + targetSha + '; repo=' + CANARY_REPO + '; status=pending; prerequisite=' + code) },
      { type: 'runtime', value: oneLine('detail=' + message).slice(0, 450) },
    ];
    if (snapshot.code_search?.queries) {
      evidence.push({ type: 'runtime', value: oneLine(formatQueryEvidence(snapshot.code_search.queries)) });
    }
    emit({
      status: 'pending',
      summary: oneLine('Issue #5861 SC-06 canary Code Search proof Pending (' + code + '): ' + message),
      evidence,
    }, 0);
    return;
  }

  if (snapshot.status === 'fail') {
    const reason = oneLine(snapshot.failure_reason || 'canary Code Search invariant failed');
    const evidence = [
      { type: 'runtime', value: oneLine('target_sha=' + targetSha + '; repo=' + CANARY_REPO + '; status=fail; reason=' + reason).slice(0, 450) },
    ];
    if (snapshot.code_search?.queries) {
      evidence.push({ type: 'runtime', value: oneLine(formatQueryEvidence(snapshot.code_search.queries)) });
    }
    emit({
      status: 'fail',
      summary: reason.slice(0, 1000),
      evidence,
    }, 1);
    return;
  }

  assert.equal(snapshot.status, 'pass', 'unsupported snapshot status: ' + snapshot.status);
  verifyPassedSnapshot(snapshot);

  const file = snapshot.canary_repo.promoted_file;
  const q = snapshot.code_search.queries;
  const summaryLatency = snapshot.code_search.latency_summary || {
    total_latency_ms: ['main_en', 'main_cjk', 'staging_only', 'archive_only']
      .reduce((acc, k) => acc + q[k].latency_ms, 0),
    max_latency_ms: Math.max(...['main_en', 'main_cjk', 'staging_only', 'archive_only']
      .map((k) => q[k].latency_ms)),
  };

  emit({
    status: 'pass',
    summary: oneLine(
      'Private synthetic canary ' + CANARY_REPO + ' verified promoted <350 KiB CJK+EN main recall with 0 staging/archive hits (total_latency_ms=' +
      summaryLatency.total_latency_ms + ', max_latency_ms=' + summaryLatency.max_latency_ms + ').',
    ),
    evidence: [
      {
        type: 'runtime',
        value: oneLine(
          'target_sha=' + targetSha + '; repo=' + CANARY_REPO + '; private=true; default_branch=main; main_sha=' +
          snapshot.canary_repo.main_sha + '; file=' + file.path + '; size_bytes=' + file.size_bytes +
          '; sha256=' + file.content_sha256,
        ),
      },
      {
        type: 'runtime',
        value: oneLine(
          formatQueryEvidence(q) + '; total_latency_ms=' + summaryLatency.total_latency_ms +
          '; max_latency_ms=' + summaryLatency.max_latency_ms,
        ),
      },
    ],
  }, 0);
}

try {
  main();
} catch (error) {
  const message = oneLine(error && error.message ? error.message : error);
  emit({
    status: 'fail',
    summary: message.slice(0, 1000),
    evidence: [
      { type: 'runtime', value: oneLine('SC-06 canary verification failed: ' + message).slice(0, 450) },
    ],
  }, 1);
}
