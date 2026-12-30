#!/usr/bin/env node
// Static check: test code must not share state between test *runs*.
//
// Two test runs overlap routinely here — several git worktrees coexist, and CI
// can run while a developer runs tests locally. State shared between runs makes
// them fight, and the resulting failures look random.
//
// Single-process Node.js implementation invoked by scripts/check-test-isolation.sh.
// Preserves 100% parity for Rules 1, 2, 3, 4, 5, 6, 7, 9, and 10, `--list`,
// and `scripts/test-runtime-inventory.mjs --check`, and adds `--root <dir>`.
// Walks each repository root directory once and reads each file at most once.

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const RED = '\x1b[0;31m';
const GREEN = '\x1b[0;32m';
const YELLOW = '\x1b[1;33m';
const NC = '\x1b[0m';

const RULE1_PORT_RE = /^\s*let (port|_port) *(:[^=]*)?= *[0-9]+ *;/;
const RULE1_SERVER_RE = /WebSocketServer::new|AgentServer::new|TcpListener::bind/;
const RULE1_BIND_ADDR_RE = /(bind|listen_address)[^0-9]*"127\.0\.0\.1:[0-9]*[1-9][0-9]*"/;
const RULE1_BIND_ADDR_SKIP_RE = /^\s*(?:\/\/|\*|assert)/;
const RULE1_BIND_FMT_RE = /(bind|listen_address)[^"]*format!\("127\.0\.0\.1:\{/;
const RULE1_BIND_FMT_HELPER_RE = /fn start_mock_server_on|fn .*_on\(/;

const RULE2_FIXED_TMP_RE = /temp_dir\(\)\.join\("/;
const RULE2_FIXED_TMP_SKIP_RE = /^\s*(?:\/\/|\*)/;
const RULE2_COUNTER_RE = /static COUNTER: AtomicU64/;

const RULE3_CALL_RE = /nession_home\(\)|runtime_dir\(\)|ensure_runtime_dir\(\)|agent_sessions_dir\(\)|agent_claude_bindings_dir\(\)|agent_env_bindings_dir\(\)|server_db_path\(\)/;
// Preserve original single-S spelling (`NESION_HOME|NESION_RUNTIME_DIR`) for 100% parity.
const RULE3_ROOT_RE = /NESION_HOME|NESION_RUNTIME_DIR|test_runtime|with_root|runRoot|sanitizedEnv/;
const RULE3_ASSERT_RE = /assert(_eq|_ne)?!/;

const RULE4_NEEDLE = 'NESSON_TMUX_SOCKET';
const RULE4_EXCLUDED_FILES = new Set([
  'crates/nession-agent/src/tmux/cmd.rs',
  'scripts/check-test-isolation.sh',
  'scripts/check-test-isolation.mjs',
  'scripts/check-test-isolation-selftest.sh',
  'scripts/test-runtime-inventory.mjs',
]);

const RULE5_ENV_RE = /\bstd::env::(set|remove)_var/;
const RULE6_E2E_RE = /ws:\/\/(localhost|127\.0\.0\.1):(19090|19091|19092)|http:\/\/localhost:4173|\/tmp\/nession-e2e/;
const RULE7_NEEDLE = 'SessionMetadataStore::new';
const RULE9_RM_RE = /rmSync\(\s*(process\.env|options\??\.|options\.)/;
const RULE10_NEEDLE = '...process.env';

const COMMENT_SKIP_RE = /^\s*(?:\/\/|\/\*|\*)/;

const RULE6_EXTS = new Set(['.ts', '.js', '.cjs']);
const RULE9_10_EXTS = new Set(['.js', '.mjs', '.cjs', '.ts']);

const CFG_TEST_BUF = Buffer.from('#[cfg(test)]');
const RULE4_BUF = Buffer.from(RULE4_NEEDLE);
const RULE5_BUF = Buffer.from('std::env::');
const RULE7_BUF = Buffer.from(RULE7_NEEDLE);
const RULE9_BUF = Buffer.from('rmSync(');
const RULE10_BUF = Buffer.from(RULE10_NEEDLE);
const RULE6_NEEDLES = ['19090', '19091', '19092', '4173', '/tmp/nession-e2e'].map((s) => Buffer.from(s));

function usage() {
  console.error('Usage: check-test-isolation.sh [--list] [--root <dir>] [--check-inventory]');
}

function parseArgs(argv) {
  let listMode = false;
  let rootExplicit = false;
  let checkInventoryExplicit = false;
  let root = process.cwd();

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--list') {
      listMode = true;
    } else if (arg === '--check-inventory') {
      checkInventoryExplicit = true;
    } else if (arg === '--root') {
      if (i + 1 >= argv.length) {
        console.error('error: --root requires a directory argument');
        usage();
        process.exit(2);
      }
      root = argv[i + 1];
      rootExplicit = true;
      i += 1;
    } else if (arg.startsWith('--root=')) {
      root = arg.slice('--root='.length);
      if (!root) {
        console.error('error: --root requires a non-empty directory argument');
        usage();
        process.exit(2);
      }
      rootExplicit = true;
    } else if (arg === '-h' || arg === '--help') {
      usage();
      process.exit(0);
    } else {
      console.error(`error: unknown argument: ${arg}`);
      usage();
      process.exit(2);
    }
  }

  let resolvedRoot;
  try {
    resolvedRoot = path.resolve(root);
    const stat = fs.statSync(resolvedRoot);
    if (!stat.isDirectory()) {
      console.error(`error: --root path is not a directory: ${root}`);
      process.exit(2);
    }
  } catch {
    console.error(`error: --root directory does not exist: ${root}`);
    process.exit(2);
  }

  return { listMode, rootExplicit, checkInventoryExplicit, root: resolvedRoot };
}

function toPosixRel(root, absPath) {
  const rel = path.relative(root, absPath);
  return path.sep === '/' ? rel : rel.split(path.sep).join('/');
}

function walkDir(root, relTargets, out) {
  const visit = (absDir) => {
    let entries;
    try {
      entries = fs.readdirSync(absDir, { withFileTypes: true });
    } catch {
      return;
    }
    for (let i = 0; i < entries.length; i += 1) {
      const entry = entries[i];
      const name = entry.name;
      if (name === 'node_modules' || name === '.git') continue;
      const full = path.join(absDir, name);
      if (entry.isDirectory()) {
        visit(full);
      } else if (entry.isFile()) {
        out.push(toPosixRel(root, full));
      }
    }
  };

  for (let i = 0; i < relTargets.length; i += 1) {
    const absTarget = path.join(root, relTargets[i]);
    let stat;
    try {
      stat = fs.lstatSync(absTarget);
    } catch {
      continue;
    }
    if (stat.isDirectory()) {
      visit(absTarget);
    } else if (stat.isFile()) {
      out.push(toPosixRel(root, absTarget));
    }
  }
}

function splitLines(text) {
  const lines = text.split('\n');
  if (lines.length > 0 && lines[lines.length - 1] === '') lines.pop();
  return lines;
}

function findTestModuleStart(lines) {
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    if (/^\s*#\[cfg\(test\)\]\s*mod /.test(line)) return i + 1;
    if (/^\s*#\[cfg\(test\)\]\s*$/.test(line)) {
      const nextLine = i + 1 < lines.length ? lines[i + 1] : '';
      i += 1;
      if (/^\s*(pub )?mod /.test(nextLine)) return i;
    }
  }
  return null;
}

function spawnInventoryCheck(root) {
  const script = path.join(root, 'scripts', 'test-runtime-inventory.mjs');
  return new Promise((resolve) => {
    let stdout = '';
    let stderr = '';
    const child = spawn(process.execPath, [script, '--check'], {
      cwd: root,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });
    child.on('error', (err) => {
      resolve({ status: 1, stdout, stderr: `${stderr}${err.message}\n` });
    });
    child.on('close', (code) => {
      resolve({ status: code ?? 1, stdout, stderr });
    });
  });
}

function formatFinding(file, lineNo, rule, text, fix) {
  return [
    `${RED}✗${NC} ${file}:${lineNo}`,
    `    ${YELLOW}${rule}${NC}`,
    `    ${text.replace(/^\s+/, '')}`,
    `    ${GREEN}fix:${NC} ${fix}`,
    '',
  ];
}

function scanRegion(file, start, fullText, lines, bucket) {
  const hasServer = RULE1_SERVER_RE.test(fullText);
  const hasRule3 = RULE3_CALL_RE.test(fullText) && !RULE3_ROOT_RE.test(fullText);
  const startIdx = Math.max(0, start - 1);

  // Rule 1a: hardcoded port literal
  for (let i = startIdx; i < lines.length; i += 1) {
    const line = lines[i];
    if (RULE1_PORT_RE.test(line)) {
      bucket.push(
        ...formatFinding(
          file,
          i + 1,
          'hardcoded port literal (rule 1)',
          line,
          'bind("127.0.0.1:0") and return listener.local_addr(); for an address nothing listens on, use a free_port() helper',
        ),
      );
    }
  }

  // Rule 1b: hardcoded bind address
  if (hasServer) {
    for (let i = startIdx; i < lines.length; i += 1) {
      const line = lines[i];
      if (RULE1_BIND_ADDR_RE.test(line) && !RULE1_BIND_ADDR_SKIP_RE.test(line)) {
        bucket.push(
          ...formatFinding(
            file,
            i + 1,
            'hardcoded bind address (rule 1)',
            line,
            'use "127.0.0.1:0" so the OS assigns the port',
          ),
        );
      }
    }
  }

  // Rule 1c: bind on a caller-supplied port
  for (let i = startIdx; i < lines.length; i += 1) {
    const line = lines[i];
    if (RULE1_BIND_FMT_RE.test(line)) {
      let allowed = false;
      const from = Math.max(0, i - 12);
      for (let j = from; j <= i; j += 1) {
        if (RULE1_BIND_FMT_HELPER_RE.test(lines[j])) {
          allowed = true;
          break;
        }
      }
      if (!allowed) {
        bucket.push(
          ...formatFinding(
            file,
            i + 1,
            'bind on a caller-supplied port (rule 1)',
            line,
            'bind "127.0.0.1:0" instead, or name the helper *_on() if it deliberately re-binds a free_port()',
          ),
        );
      }
    }
  }

  // Rule 2a: fixed name in the shared temp dir
  for (let i = startIdx; i < lines.length; i += 1) {
    const line = lines[i];
    if (RULE2_FIXED_TMP_RE.test(line) && !RULE2_FIXED_TMP_SKIP_RE.test(line)) {
      bucket.push(
        ...formatFinding(
          file,
          i + 1,
          'fixed name in the shared temp dir (rule 2)',
          line,
          'use tempfile::tempdir() and keep the TempDir alive; its path is unique per run',
        ),
      );
    }
  }

  // Rule 2b: time+counter path
  for (let i = startIdx; i < lines.length; i += 1) {
    const line = lines[i];
    if (RULE2_COUNTER_RE.test(line)) {
      bucket.push(
        ...formatFinding(
          file,
          i + 1,
          'time+counter path is not unique across processes (rule 2)',
          line,
          'use tempfile::tempdir(); two processes starting in the same second produce the same name',
        ),
      );
    }
  }

  // Rule 3: production path resolver without an owned root
  if (hasRule3) {
    for (let i = startIdx; i < lines.length; i += 1) {
      const line = lines[i];
      if (RULE3_CALL_RE.test(line)) {
        let inAssert = false;
        const from = Math.max(0, i - 3);
        for (let j = from; j <= i; j += 1) {
          if (RULE3_ASSERT_RE.test(lines[j])) {
            inAssert = true;
            break;
          }
        }
        if (!inAssert) {
          bucket.push(
            ...formatFinding(
              file,
              i + 1,
              'production path resolver without an owned root (rule 3)',
              line,
              'set NESION_HOME/NESION_RUNTIME_DIR (the harness does) or pass an explicit with_root/tempdir root',
            ),
          );
        }
      }
    }
  }
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  const { root, listMode, rootExplicit, checkInventoryExplicit } = opts;

  if (listMode) {
    const cratesFiles = [];
    walkDir(root, ['crates'], cratesFiles);
    const testRegions = [];
    const srcRegions = [];
    for (let i = 0; i < cratesFiles.length; i += 1) {
      const file = cratesFiles[i];
      if (!file.endsWith('.rs')) continue;
      if (file.includes('/tests/')) testRegions.push(`${file}:1`);
      if (file.includes('/src/')) {
        const buf = fs.readFileSync(path.join(root, file));
        if (!buf.includes(CFG_TEST_BUF)) continue;
        const start = findTestModuleStart(splitLines(buf.toString('utf8')));
        if (start !== null) srcRegions.push(`${file}:${start}`);
      }
    }
    if (testRegions.length > 0) process.stdout.write(`${testRegions.join('\n')}\n`);
    if (srcRegions.length > 0) process.stdout.write(`${srcRegions.join('\n')}\n`);
    return;
  }

  const inventoryScript = path.join(root, 'scripts', 'test-runtime-inventory.mjs');
  const runInventory =
    (!rootExplicit || checkInventoryExplicit) &&
    process.env.NSESSION_TEST_ISOLATION_SELFTEST !== '1' &&
    fs.existsSync(inventoryScript);

  // Overlap the inventory check with the static scan to minimize wall-clock latency.
  const inventoryPromise = runInventory ? spawnInventoryCheck(root) : null;

  // Single directory walk across all scanned roots.
  const allFiles = [];
  walkDir(root, ['crates', 'scripts', 'e2e', '.github'], allFiles);

  const buckets = {
    r123Test: [],
    r123Src: [],
    r4: [],
    r5: [],
    r6: [],
    r7: [],
    r9: [],
    r10: [],
  };

  for (let i = 0; i < allFiles.length; i += 1) {
    const file = allFiles[i];
    const ext = path.extname(file);

    const isCrateRs = file.startsWith('crates/') && ext === '.rs';
    const isTestFile = isCrateRs && file.includes('/tests/');
    const isSrcFile = isCrateRs && file.includes('/src/');
    const checkRule4 = !file.startsWith('docs/') && !RULE4_EXCLUDED_FILES.has(file);
    const checkRule6 =
      RULE6_EXTS.has(ext) &&
      (file.startsWith('e2e/tests/') ||
        file.startsWith('e2e/helpers/') ||
        file.startsWith('e2e/pages/') ||
        file.startsWith('e2e/acceptance/cases/'));
    const checkRule9 =
      RULE9_10_EXTS.has(ext) &&
      (file.startsWith('e2e/runner/') ||
        file.startsWith('e2e/acceptance/') ||
        file === 'e2e/globalSetup.ts' ||
        file === 'e2e/runtime.ts');
    const checkRule10 =
      RULE9_10_EXTS.has(ext) &&
      (file.startsWith('e2e/runner/') ||
        file === 'e2e/globalSetup.ts' ||
        file === 'e2e/runtime.ts');

    if (!isTestFile && !isSrcFile && !checkRule4 && !checkRule6 && !checkRule9 && !checkRule10) {
      continue;
    }

    // Read each file at most once.
    const buf = fs.readFileSync(path.join(root, file));
    let text = null;
    let lines = null;
    const ensureText = () => {
      if (text === null) text = buf.toString('utf8');
      return text;
    };
    const ensureLines = () => {
      if (lines === null) lines = splitLines(ensureText());
      return lines;
    };

    // Rules 1, 2, 3 (test regions)
    if (isTestFile) {
      scanRegion(file, 1, ensureText(), ensureLines(), buckets.r123Test);
    }
    if (isSrcFile && buf.includes(CFG_TEST_BUF)) {
      const start = findTestModuleStart(ensureLines());
      if (start !== null) {
        scanRegion(file, start, ensureText(), ensureLines(), buckets.r123Src);
      }
    }

    // Rule 4: misspelled tmux-socket override (repo-wide)
    if (checkRule4 && buf.includes(RULE4_BUF)) {
      const ls = ensureLines();
      for (let j = 0; j < ls.length; j += 1) {
        const line = ls[j];
        if (line.includes(RULE4_NEEDLE) && !COMMENT_SKIP_RE.test(line)) {
          buckets.r4.push(
            ...formatFinding(
              file,
              j + 1,
              'misspelled tmux-socket override (rule 4)',
              line,
              'use NESION_TMUX_SOCKET (the resolver reads only that name); the tmux-socket chokepoint diagnoses the misspelling',
            ),
          );
        }
      }
    }

    // Rule 5: process-global env mutation in integration tests
    if (isTestFile && buf.includes(RULE5_BUF)) {
      const ls = ensureLines();
      for (let j = 0; j < ls.length; j += 1) {
        const line = ls[j];
        if (RULE5_ENV_RE.test(line) && !COMMENT_SKIP_RE.test(line)) {
          buckets.r5.push(
            ...formatFinding(
              file,
              j + 1,
              'process-global env mutation in an integration test (rule 5)',
              line,
              'use an explicit-input seam, a child-local env, or a focused unit test with a serialized guard',
            ),
          );
        }
      }
    }

    // Rule 6: fixed E2E/Acceptance endpoints and roots
    if (checkRule6 && RULE6_NEEDLES.some((n) => buf.includes(n))) {
      const t = ensureText();
      if (RULE6_E2E_RE.test(t)) {
        const ls = ensureLines();
        for (let j = 0; j < ls.length; j += 1) {
          const line = ls[j];
          if (RULE6_E2E_RE.test(line) && !COMMENT_SKIP_RE.test(line)) {
            buckets.r6.push(
              ...formatFinding(
                file,
                j + 1,
                'fixed E2E endpoint or run root (rule 6)',
                line,
                'import E2E_SERVER_URL/E2E_AGENT_URL/E2E_WEB_ORIGIN/E2E_RUN_DIR from e2e/runtime.ts; the run owns a leased port block and a private root',
              ),
            );
          }
        }
      }
    }

    // Rule 7: SessionMetadataStore uses the production default
    if (isTestFile && buf.includes(RULE7_BUF)) {
      const ls = ensureLines();
      for (let j = 0; j < ls.length; j += 1) {
        const line = ls[j];
        if (line.includes(RULE7_NEEDLE) && !COMMENT_SKIP_RE.test(line)) {
          buckets.r7.push(
            ...formatFinding(
              file,
              j + 1,
              'SessionMetadataStore::new in an integration test (rule 7)',
              line,
              'use SessionMetadataStore::with_root with the test tempdir; the default writes into ~/.nession/agent/sessions',
            ),
          );
        }
      }
    }

    // Rule 9: recursive deletion from ambient input
    if (checkRule9 && buf.includes(RULE9_BUF)) {
      const t = ensureText();
      if (RULE9_RM_RE.test(t)) {
        const ls = ensureLines();
        for (let j = 0; j < ls.length; j += 1) {
          const line = ls[j];
          if (RULE9_RM_RE.test(line) && !COMMENT_SKIP_RE.test(line)) {
            buckets.r9.push(
              ...formatFinding(
                file,
                j + 1,
                'recursive deletion of ambient or caller-supplied path (rule 9)',
                line,
                'verify the run-root manifest/owner first (assertOwnedPath/removeRunRoot) and delete only an owned path',
              ),
            );
          }
        }
      }
    }

    // Rule 10: harness spreads the ambient environment
    if (checkRule10 && buf.includes(RULE10_BUF)) {
      const ls = ensureLines();
      for (let j = 0; j < ls.length; j += 1) {
        const line = ls[j];
        if (line.includes(RULE10_NEEDLE) && !COMMENT_SKIP_RE.test(line)) {
          buckets.r10.push(
            ...formatFinding(
              file,
              j + 1,
              'harness spreads process.env into a child (rule 10)',
              line,
              'build the child environment with sanitizedEnv(runRoot, tmuxSocket, overrides) from e2e/runner/runtime/test-runtime.js',
            ),
          );
        }
      }
    }
  }

  const output = [
    ...buckets.r123Test,
    ...buckets.r123Src,
    ...buckets.r4,
    ...buckets.r5,
    ...buckets.r6,
    ...buckets.r7,
    ...buckets.r9,
    ...buckets.r10,
  ];
  let findings = output.length / 5;

  if (output.length > 0) {
    process.stdout.write(`${output.join('\n')}\n`);
  }

  // Wait for overlapped inventory check, if started.
  if (inventoryPromise) {
    const inv = await inventoryPromise;
    if (inv.stdout) process.stdout.write(inv.stdout);
    if (inv.stderr) process.stderr.write(inv.stderr);
    if (inv.status !== 0) {
      findings += 1;
    }
  }

  if (findings === 0) {
    console.log(`${GREEN}Test isolation OK ✓${NC}`);
    return;
  }

  console.log(`${RED}${findings} test-isolation violation(s)${NC}`);
  console.log(`${YELLOW}Background: scripts/check-test-concurrency.sh runs every test binary`);
  console.log(`twice at once and shows what these cause. See "测试并发安全" in CLAUDE.md.${NC}`);
  process.exitCode = 1;
}

main().catch((err) => {
  console.error(err);
  process.exitCode = 2;
});
