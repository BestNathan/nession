'use strict';
// #5860 SC-06: source-aligned Acceptance Case verifying the isolated local bare
// Git + LocalCasAdapter + loopback mock S3 harness test in `nession-memory`.
// Uses only synthetic fixtures, an isolated run-owned temp directory cleaned up
// on exit, and zero real GitHub credentials, remote pushes, or user history.
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const REPO_ROOT = path.resolve(__dirname, '../../../../..');
const HARNESS_TEST_FILE = 'crates/nession-memory/tests/sc06_e2e_local_harness.rs';
const HARNESS_TEST_NAME = 'local_bare_git_cas_and_mock_s3_harness_handles_over_16mib_and_zst';
const CARGO_TIMEOUT_MS = 540_000;

const REQUIRED_HARNESS_SNIPPETS = [
  ['>16 MiB synthetic transcript', '18 * 1024 * 1024'],
  ['single-segment cap constant', 'DEFAULT_SEGMENT_MAX_BYTES'],
  ['single-segment cap assertion', 'seg.logical_bytes <='],
  ['simulated .jsonl.zst Codex rollout', '.jsonl.zst'],
  ['zstd encoding of Codex rollout', 'zstd::stream::encode_all'],
  ['resume-without-reupload no-op cycle', 'BatchOutcome::SkippedNoOp'],
  ['zero new segments on repeat cycle', 'r2.stats.segments_created, 0'],
  ['single commit ref count assertion', 'count_commits_on_ref'],
  ['LocalCasAdapter coverage', 'LocalCasAdapter'],
  ['S3CompatibleAdapter mock coverage', 'S3CompatibleAdapter'],
  ['idempotent initial put outcome', 'PutOutcome::Created'],
  ['idempotent retry put outcome', 'PutOutcome::AlreadyExists'],
  ['bare repo pack size measurement', 'measure_bare_repo_bytes'],
  ['pack-size bound assertion', 'packed_bytes < big_raw_bytes / 4'],
  ['noop local credential provider', 'NoopLocalCredentialProvider'],
  ['static mock credential provider', 'StaticMockCredentialProvider'],
  ['loopback-only mock HTTP listener', '127.0.0.1:0'],
];

const SENSITIVE_ENV_KEYS = [
  'GH_TOKEN',
  'GITHUB_TOKEN',
  'GITHUB_API_TOKEN',
  'AWS_ACCESS_KEY_ID',
  'AWS_SECRET_ACCESS_KEY',
  'AWS_SESSION_TOKEN',
  'AWS_PROFILE',
  'AWS_SHARED_CREDENTIALS_FILE',
  'AWS_CONFIG_FILE',
  'SSH_AUTH_SOCK',
  'HTTP_PROXY',
  'HTTPS_PROXY',
  'ALL_PROXY',
  'http_proxy',
  'https_proxy',
  'all_proxy',
];

function oneLine(text) {
  return String(text ?? '').replace(/[\r\n]+/g, ' ').trim();
}

function resolveTargetSha() {
  const envSha = String(process.env.NESSION_ACCEPTANCE_TARGET_SHA || '').trim();
  const headResult = spawnSync('git', ['rev-parse', 'HEAD'], {
    cwd: REPO_ROOT,
    encoding: 'utf8',
    timeout: 15_000,
  });
  const headSha = headResult.status === 0 ? String(headResult.stdout || '').trim() : '';

  if (envSha) {
    assert.match(envSha, /^[0-9a-f]{40}$/, 'NESSION_ACCEPTANCE_TARGET_SHA must be a 40-char hex SHA');
    assert.equal(headResult.status, 0, 'failed to resolve checkout HEAD via git rev-parse HEAD');
    assert.equal(headSha, envSha, 'checkout HEAD does not match NESSION_ACCEPTANCE_TARGET_SHA');
    return envSha;
  }
  return /^[0-9a-f]{40}$/.test(headSha) ? headSha : 'local-unpinned';
}

function verifyHarnessCoverage() {
  const fullPath = path.join(REPO_ROOT, HARNESS_TEST_FILE);
  assert.ok(fs.existsSync(fullPath), 'missing harness test file: ' + HARNESS_TEST_FILE);
  const source = fs.readFileSync(fullPath, 'utf8');
  for (const [label, snippet] of REQUIRED_HARNESS_SNIPPETS) {
    assert.ok(source.includes(snippet), `harness missing ${label} (${snippet})`);
  }
}

function createIsolatedEnv(runDir) {
  const tmpDir = path.join(runDir, 'tmp');
  const homeDir = path.join(runDir, 'home');
  const configDir = path.join(runDir, 'config');
  const cacheDir = path.join(runDir, 'cache');
  const dataDir = path.join(runDir, 'data');
  const stateDir = path.join(runDir, 'state');
  for (const dir of [tmpDir, homeDir, configDir, cacheDir, dataDir, stateDir]) {
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  }
  const gitConfigGlobal = path.join(runDir, 'gitconfig');
  const gitConfigSystem = path.join(runDir, 'gitconfig-system');
  fs.writeFileSync(gitConfigGlobal, '');
  fs.writeFileSync(gitConfigSystem, '');

  const env = { ...process.env };
  const originalHome = env.HOME;
  if (!env.CARGO_HOME && originalHome) env.CARGO_HOME = path.join(originalHome, '.cargo');
  if (!env.RUSTUP_HOME && originalHome) env.RUSTUP_HOME = path.join(originalHome, '.rustup');

  for (const key of SENSITIVE_ENV_KEYS) {
    delete env[key];
  }

  env.HOME = homeDir;
  env.TMPDIR = tmpDir;
  env.TEMP = tmpDir;
  env.TMP = tmpDir;
  env.XDG_CONFIG_HOME = configDir;
  env.XDG_CACHE_HOME = cacheDir;
  env.XDG_DATA_HOME = dataDir;
  env.XDG_STATE_HOME = stateDir;
  env.GIT_CONFIG_GLOBAL = gitConfigGlobal;
  env.GIT_CONFIG_SYSTEM = gitConfigSystem;
  env.GIT_CONFIG_NOSYSTEM = '1';
  env.GIT_TERMINAL_PROMPT = '0';
  env.NO_PROXY = '127.0.0.1,localhost';
  env.no_proxy = '127.0.0.1,localhost';
  env.RUSTC_WRAPPER = '';

  return env;
}

function main() {
  const targetSha = resolveTargetSha();
  verifyHarnessCoverage();

  const runDir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-5860-sc06-'));
  fs.chmodSync(runDir, 0o700);
  try {
    const env = createIsolatedEnv(runDir);
    const args = ['test', '-p', 'nession-memory', '--test', 'sc06_e2e_local_harness', '--', '--nocapture'];
    const result = spawnSync('cargo', args, {
      cwd: REPO_ROOT,
      env,
      encoding: 'utf8',
      timeout: CARGO_TIMEOUT_MS,
      maxBuffer: 16 * 1024 * 1024,
    });
    if (result.error) {
      throw new Error('cargo invocation failed: ' + result.error.message);
    }
    if (result.signal) {
      throw new Error('cargo test terminated by signal ' + result.signal);
    }
    const combined = String(result.stdout || '') + '\n' + String(result.stderr || '');
    if (result.status !== 0) {
      throw new Error(`cargo test exited ${result.status}: ${oneLine(combined.slice(-2000))}`);
    }
    assert.ok(combined.includes('running 1 test'), 'expected cargo test to report running 1 test');
    assert.ok(
      combined.includes(`test ${HARNESS_TEST_NAME} ... ok`),
      `expected test ${HARNESS_TEST_NAME} ... ok in cargo output`,
    );
    const summaryMatch = combined.match(
      /test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in ([0-9.]+s)/,
    );
    assert.ok(summaryMatch, 'missing passing cargo test summary line');
    const elapsed = summaryMatch[1];

    const out = {
      status: 'pass',
      summary: oneLine(
        `Issue #5860 SC-06 isolated local bare Git, LocalCasAdapter, and loopback mock S3 harness passed (${elapsed}) with zero real credentials or remote pushes.`,
      ),
      evidence: [
        {
          type: 'runtime',
          value: oneLine(
            `target_sha=${targetSha}; command=cargo ${args.join(' ')}; exit_code=0; duration=${elapsed}; isolated_tmp=cleaned`,
          ),
        },
        {
          type: 'test',
          value: oneLine(
            `${HARNESS_TEST_FILE}::${HARNESS_TEST_NAME} ... ok (1 passed; 0 failed; 0 ignored); verified >16 MiB single-segment cap, .jsonl.zst Codex rollout, resume-without-reupload no-op cycle, LocalCasAdapter+mock-S3 idempotent retry, and pack-size bounds`,
          ),
        },
      ],
    };
    process.stdout.write(JSON.stringify(out) + '\n');
  } finally {
    fs.rmSync(runDir, { recursive: true, force: true });
  }
}

try {
  main();
} catch (error) {
  const message = oneLine(error && error.message ? error.message : error);
  const out = {
    status: 'fail',
    summary: message.slice(0, 1000),
    evidence: [
      {
        type: 'runtime',
        value: oneLine(`SC-06 verification failed: ${message}`).slice(0, 500),
      },
    ],
  };
  process.stdout.write(JSON.stringify(out) + '\n');
  process.exitCode = 1;
}
