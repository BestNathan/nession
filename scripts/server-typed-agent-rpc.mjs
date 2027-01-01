#!/usr/bin/env node
// Ratcheting static Gate for #5885: forbid newly added raw
// `.agent_command_with_timeout(` Value call sites in `crates/nession-server/src/`.
//
// Existing legacy call sites are pinned in
// `gates/baselines/server-typed-agent-rpc-baseline.json`. The baseline is
// shrink-only: new files, increased counts, and stale (higher-than-actual)
// entries all fail closed so migrated slots cannot silently regress.
//
// Usage:
//   node scripts/server-typed-agent-rpc.mjs              # verify repository
//   node scripts/server-typed-agent-rpc.mjs --ratchet    # shrink baseline only
//   node scripts/server-typed-agent-rpc.mjs --self-test  # run deterministic fixtures

import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const DEFAULT_ROOT = process.cwd();
const SCAN_DIR = 'crates/nession-server/src';
const BASELINE_REL = 'gates/baselines/server-typed-agent-rpc-baseline.json';
const BRIDGE_FILE = 'crates/nession-server/src/server/agent_rpc.rs';
const BRIDGE_MAX = 1;
const DELEGATE_FILE = 'crates/nession-server/src/server/handler/mod.rs';
const DELEGATE_RE =
  /\bself\.agent_command_with_timeout\(\s*agent_id\s*,\s*msg_type\s*,\s*payload\s*,\s*Duration::from_secs\(10\)\s*\)/g;
const CALL_RE = /\.agent_command_with_timeout\s*\(/g;

function isTestPath(relPath) {
  const normalized = relPath.split(path.sep).join('/');
  return (
    normalized.includes('/tests/') ||
    normalized.endsWith('/tests.rs') ||
    normalized.endsWith('_test.rs')
  );
}

function walkRustFiles(root, relDir, out = []) {
  const absDir = path.join(root, relDir);
  if (!fs.existsSync(absDir)) return out;
  for (const entry of fs.readdirSync(absDir, { withFileTypes: true })) {
    const rel = path.posix.join(relDir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name === 'tests' || entry.name === 'target') continue;
      walkRustFiles(root, rel, out);
    } else if (entry.isFile() && entry.name.endsWith('.rs') && !isTestPath(rel)) {
      out.push(rel);
    }
  }
  return out.sort();
}

/**
 * Blank out Rust comments, string literals (including raw strings), and char
 * literals while preserving newlines and length.
 */
function maskRustNonCode(source) {
  const out = [];
  let i = 0;
  const n = source.length;
  while (i < n) {
    const c = source[i];
    const next = source[i + 1];

    // Line comment.
    if (c === '/' && next === '/') {
      while (i < n && source[i] !== '\n') {
        out.push(' ');
        i += 1;
      }
      continue;
    }
    // Block comment (supports nesting).
    if (c === '/' && next === '*') {
      let depth = 1;
      out.push(' ', ' ');
      i += 2;
      while (i < n && depth > 0) {
        if (source[i] === '/' && source[i + 1] === '*') {
          depth += 1;
          out.push(' ', ' ');
          i += 2;
        } else if (source[i] === '*' && source[i + 1] === '/') {
          depth -= 1;
          out.push(' ', ' ');
          i += 2;
        } else {
          out.push(source[i] === '\n' ? '\n' : ' ');
          i += 1;
        }
      }
      continue;
    }
    // Raw string literal: r"...", r#"..."#, br#"..."#.
    if (
      (c === 'r' && (next === '"' || next === '#')) ||
      (c === 'b' && next === 'r' && (source[i + 2] === '"' || source[i + 2] === '#'))
    ) {
      let j = i + (c === 'b' ? 2 : 1);
      let hashes = 0;
      while (j < n && source[j] === '#') {
        hashes += 1;
        j += 1;
      }
      if (source[j] === '"') {
        const closing = '"' + '#'.repeat(hashes);
        while (i <= j) {
          out.push(source[i] === '\n' ? '\n' : ' ');
          i += 1;
        }
        while (i < n) {
          if (source.startsWith(closing, i)) {
            for (let k = 0; k < closing.length; k += 1) out.push(' ');
            i += closing.length;
            break;
          }
          out.push(source[i] === '\n' ? '\n' : ' ');
          i += 1;
        }
        continue;
      }
    }
    // Normal string literal (and byte string b"...").
    if (c === '"' || (c === 'b' && next === '"')) {
      if (c === 'b') {
        out.push(' ');
        i += 1;
      }
      out.push(' ');
      i += 1;
      while (i < n) {
        if (source[i] === '\\' && i + 1 < n) {
          out.push(' ', source[i + 1] === '\n' ? '\n' : ' ');
          i += 2;
          continue;
        }
        if (source[i] === '"') {
          out.push(' ');
          i += 1;
          break;
        }
        out.push(source[i] === '\n' ? '\n' : ' ');
        i += 1;
      }
      continue;
    }
    // Character literal (avoid treating lifetimes like `'static` as chars).
    if (c === "'") {
      if (next === '\\') {
        const end = source.indexOf("'", i + 2);
        if (end !== -1 && end - i <= 10) {
          while (i <= end) {
            out.push(' ');
            i += 1;
          }
          continue;
        }
      } else if (i + 2 < n && source[i + 2] === "'") {
        out.push(' ', ' ', ' ');
        i += 3;
        continue;
      }
    }

    out.push(c);
    i += 1;
  }
  return out.join('');
}

/**
 * Strip `#[cfg(test)]` items (modules/functions/impls ending with `{ ... }` or `;`).
 */
function stripCfgTestItems(code) {
  const re = /#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]/g;
  const chars = code.split('');
  let match;
  while ((match = re.exec(code)) !== null) {
    let i = re.lastIndex;
    // Skip whitespace and stacked attributes before the item body.
    while (i < chars.length) {
      while (i < chars.length && /\s/.test(chars[i])) i += 1;
      if (chars[i] === '#') {
        let depth = 0;
        while (i < chars.length) {
          if (chars[i] === '[') depth += 1;
          else if (chars[i] === ']') {
            depth -= 1;
            if (depth === 0) {
              i += 1;
              break;
            }
          }
          i += 1;
        }
        continue;
      }
      break;
    }
    // Walk to item terminator (`;` or balanced `{ ... }`).
    let braceDepth = 0;
    let sawBrace = false;
    while (i < chars.length) {
      const ch = chars[i];
      if (ch === '{') {
        braceDepth += 1;
        sawBrace = true;
      } else if (ch === '}') {
        braceDepth -= 1;
        if (sawBrace && braceDepth === 0) {
          for (let k = match.index; k <= i; k += 1) {
            if (chars[k] !== '\n') chars[k] = ' ';
          }
          re.lastIndex = i + 1;
          break;
        }
      } else if (ch === ';' && !sawBrace) {
        for (let k = match.index; k <= i; k += 1) {
          if (chars[k] !== '\n') chars[k] = ' ';
        }
        re.lastIndex = i + 1;
        break;
      }
      i += 1;
    }
  }
  return chars.join('');
}

function countRawCallsInFile(relPath, source) {
  const code = stripCfgTestItems(maskRustNonCode(source));
  const matches = code.match(CALL_RE) ?? [];
  let count = matches.length;
  let bridgeCalls = 0;
  let delegateCalls = 0;

  if (relPath === BRIDGE_FILE) {
    bridgeCalls = count;
    return { count: 0, bridgeCalls, delegateCalls };
  }
  if (relPath === DELEGATE_FILE) {
    const delegates = code.match(DELEGATE_RE) ?? [];
    delegateCalls = delegates.length;
    count = Math.max(0, count - delegateCalls);
  }
  return { count, bridgeCalls, delegateCalls };
}

function scanRepository(root) {
  const files = walkRustFiles(root, SCAN_DIR);
  const counts = {};
  const errors = [];
  let bridgeCalls = 0;

  for (const rel of files) {
    const source = fs.readFileSync(path.join(root, rel), 'utf8');
    const result = countRawCallsInFile(rel, source);
    if (rel === BRIDGE_FILE) {
      bridgeCalls = result.bridgeCalls;
      if (bridgeCalls > BRIDGE_MAX) {
        errors.push(
          `${BRIDGE_FILE}: authorized bridge allows at most ${BRIDGE_MAX} raw agent_command_with_timeout call, found ${bridgeCalls}`,
        );
      }
    }
    if (result.count > 0) {
      counts[rel] = result.count;
    }
  }
  const total = Object.values(counts).reduce((sum, n) => sum + n, 0);
  return { counts, total, bridgeCalls, errors, scannedFiles: files.length };
}

function loadBaseline(root) {
  const abs = path.join(root, BASELINE_REL);
  if (!fs.existsSync(abs)) {
    throw new Error(`missing baseline manifest: ${BASELINE_REL}`);
  }
  let parsed;
  try {
    parsed = JSON.parse(fs.readFileSync(abs, 'utf8'));
  } catch (err) {
    throw new Error(`corrupt baseline manifest ${BASELINE_REL}: ${err.message}`);
  }
  if (
    !parsed ||
    typeof parsed !== 'object' ||
    Array.isArray(parsed) ||
    parsed.schema_version !== 1 ||
    !Number.isInteger(parsed.max_total) ||
    parsed.max_total < 0 ||
    !parsed.entries ||
    typeof parsed.entries !== 'object' ||
    Array.isArray(parsed.entries)
  ) {
    throw new Error(`invalid baseline manifest schema in ${BASELINE_REL}`);
  }

  const keys = Object.keys(parsed.entries);
  const sortedKeys = [...keys].sort();
  if (JSON.stringify(keys) !== JSON.stringify(sortedKeys)) {
    throw new Error(`${BASELINE_REL}: entries keys must be sorted lexicographically`);
  }

  let sum = 0;
  for (const key of keys) {
    const val = parsed.entries[key];
    if (!Number.isInteger(val) || val <= 0) {
      throw new Error(`${BASELINE_REL}: entry \`${key}\` must be a positive integer, got ${val}`);
    }
    if (!key.startsWith(`${SCAN_DIR}/`) || !key.endsWith('.rs')) {
      throw new Error(`${BASELINE_REL}: entry \`${key}\` must be a .rs file under ${SCAN_DIR}/`);
    }
    sum += val;
  }
  if (parsed.max_total !== sum) {
    throw new Error(
      `${BASELINE_REL}: max_total (${parsed.max_total}) does not match sum of entries (${sum})`,
    );
  }
  return parsed;
}

function checkRepository(root) {
  let baseline;
  try {
    baseline = loadBaseline(root);
  } catch (err) {
    return { status: 'error', errors: [err.message] };
  }

  const scan = scanRepository(root);
  const errors = [...scan.errors];

  for (const [file, baseCount] of Object.entries(baseline.entries)) {
    if (!fs.existsSync(path.join(root, file))) {
      errors.push(`${BASELINE_REL}: stale baseline entry for missing file \`${file}\` (count ${baseCount})`);
    }
  }

  const allFiles = new Set([
    ...Object.keys(baseline.entries),
    ...Object.keys(scan.counts),
  ]);
  for (const file of [...allFiles].sort()) {
    const actual = scan.counts[file] ?? 0;
    const expected = baseline.entries[file] ?? 0;
    if (expected === 0 && actual > 0) {
      errors.push(
        `${file}: found ${actual} untyped agent_command_with_timeout call site(s) not in baseline; use ConnectionHandler::call_agent_typed<Spec> instead`,
      );
    } else if (actual > expected) {
      errors.push(
        `${file}: untyped agent_command_with_timeout count increased from ${expected} to ${actual}; use ConnectionHandler::call_agent_typed<Spec> instead`,
      );
    } else if (actual < expected) {
      errors.push(
        `${file}: baseline is stale (${expected} -> ${actual}); run \`node scripts/server-typed-agent-rpc.mjs --ratchet\` to shrink ${BASELINE_REL}`,
      );
    }
  }

  if (scan.total > baseline.max_total) {
    errors.push(
      `total untyped agent_command_with_timeout calls increased from ${baseline.max_total} to ${scan.total}`,
    );
  } else if (scan.total < baseline.max_total && errors.length === 0) {
    errors.push(
      `baseline max_total is stale (${baseline.max_total} -> ${scan.total}); run --ratchet`,
    );
  }

  if (errors.length > 0) {
    return { status: 'fail', errors, scan, baseline };
  }
  return { status: 'pass', errors: [], scan, baseline };
}

function ratchetBaseline(root) {
  const baseline = loadBaseline(root);
  const scan = scanRepository(root);
  if (scan.errors.length > 0) {
    throw new Error(scan.errors.join('\n'));
  }

  const regressions = [];
  for (const [file, actual] of Object.entries(scan.counts)) {
    const expected = baseline.entries[file] ?? 0;
    if (actual > expected) {
      regressions.push(`${file}: cannot ratchet up (${expected} -> ${actual})`);
    }
  }
  if (regressions.length > 0) {
    throw new Error(regressions.join('\n'));
  }

  const nextEntries = {};
  for (const file of Object.keys(scan.counts).sort()) {
    nextEntries[file] = scan.counts[file];
  }
  const next = {
    schema_version: 1,
    max_total: scan.total,
    entries: nextEntries,
  };
  fs.writeFileSync(path.join(root, BASELINE_REL), JSON.stringify(next, null, 2) + '\n');
  return next;
}

function writeFixtureTree(files, baseline) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-typed-rpc-selftest-'));
  for (const [rel, content] of Object.entries(files)) {
    const abs = path.join(dir, rel);
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    fs.writeFileSync(abs, content);
  }
  if (baseline !== null) {
    const abs = path.join(dir, BASELINE_REL);
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    const text = typeof baseline === 'string' ? baseline : JSON.stringify(baseline, null, 2) + '\n';
    fs.writeFileSync(abs, text);
  }
  return dir;
}

function runSelfTest() {
  let cases = 0;

  // 1. Live repository passes baseline check.
  const live = checkRepository(DEFAULT_ROOT);
  assert.equal(live.status, 'pass', `live repo failed check: ${live.errors.join('; ')}`);
  cases += 1;

  const baseFiles = {
    'crates/nession-server/src/server/agent_rpc.rs':
      'impl ConnectionHandler { async fn call(&self) { let _ = self.agent_command_with_timeout("a", "w", p, d).await; } }\n',
    'crates/nession-server/src/server/handler/legacy.rs':
      'async fn f(h: &ConnectionHandler) { let _ = h.agent_command_with_timeout("a", "w", p, d).await; }\n',
    'crates/nession-server/src/worker/launcher.rs':
      'async fn f(h: &ConnectionHandler) { let _ = h.call_agent_typed::<S>("a", &r, d).await; }\n',
    'crates/nession-server/src/server/handler/mod.rs':
      'async fn agent_command(&self) { self.agent_command_with_timeout(agent_id, msg_type, payload, Duration::from_secs(10)).await }\n',
  };
  const baseManifest = {
    schema_version: 1,
    max_total: 1,
    entries: {
      'crates/nession-server/src/server/handler/legacy.rs': 1,
    },
  };

  function withFixture(files, manifest, fn) {
    const dir = writeFixtureTree(files, manifest);
    try {
      fn(dir);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }

  // 2. Clean fixture passes (comments, strings, cfg(test), single bridge & delegate ignored).
  withFixture(
    {
      ...baseFiles,
      'crates/nession-server/src/server/handler/clean.rs': `
        // self.agent_command_with_timeout("a", "w", p, d)
        const DOC: &str = "foo.agent_command_with_timeout(a)";
        #[cfg(test)]
        mod tests {
          fn t() { h.agent_command_with_timeout("a", "w", p, d); }
        }
      `,
    },
    baseManifest,
    (dir) => {
      const res = checkRepository(dir);
      assert.equal(res.status, 'pass', res.errors.join('; '));
    },
  );
  cases += 1;

  // 3. New file with raw call rejected.
  withFixture(
    {
      ...baseFiles,
      'crates/nession-server/src/server/handler/new_raw.rs':
        'async fn g(h: &ConnectionHandler) { let _ = h.agent_command_with_timeout("a", "w", p, d).await; }\n',
    },
    baseManifest,
    (dir) => {
      const res = checkRepository(dir);
      assert.equal(res.status, 'fail');
      assert.ok(res.errors.some((e) => e.includes('new_raw.rs') && e.includes('not in baseline')));
    },
  );
  cases += 1;

  // 4. Existing baselined file increasing count rejected.
  withFixture(
    {
      ...baseFiles,
      'crates/nession-server/src/server/handler/legacy.rs':
        baseFiles['crates/nession-server/src/server/handler/legacy.rs'] +
        'async fn f2(h: &ConnectionHandler) { let _ = h.agent_command_with_timeout("a", "w2", p, d).await; }\n',
    },
    baseManifest,
    (dir) => {
      const res = checkRepository(dir);
      assert.equal(res.status, 'fail');
      assert.ok(res.errors.some((e) => e.includes('increased from 1 to 2')));
    },
  );
  cases += 1;

  // 5. Migrated file (worker/launcher.rs) reintroducing raw call rejected.
  withFixture(
    {
      ...baseFiles,
      'crates/nession-server/src/worker/launcher.rs':
        'async fn f(h: &ConnectionHandler) { let _ = h.agent_command_with_timeout("a", "w", p, d).await; }\n',
    },
    baseManifest,
    (dir) => {
      const res = checkRepository(dir);
      assert.equal(res.status, 'fail');
      assert.ok(res.errors.some((e) => e.includes('worker/launcher.rs')));
    },
  );
  cases += 1;

  // 6. Stale baseline rejected (forces ratchet down).
  withFixture(
    {
      ...baseFiles,
      'crates/nession-server/src/server/handler/legacy.rs': 'async fn f() {}\n',
    },
    baseManifest,
    (dir) => {
      const res = checkRepository(dir);
      assert.equal(res.status, 'fail');
      assert.ok(res.errors.some((e) => e.includes('baseline is stale')));
    },
  );
  cases += 1;

  // 7. Corrupt baseline and max_total mismatch rejected (fail-closed ERROR).
  withFixture(baseFiles, '{ not valid json', (dir) => {
    const res = checkRepository(dir);
    assert.equal(res.status, 'error');
    assert.ok(res.errors.some((e) => e.includes('corrupt baseline')));
  });
  withFixture(
    baseFiles,
    { ...baseManifest, max_total: 99 },
    (dir) => {
      const res = checkRepository(dir);
      assert.equal(res.status, 'error');
      assert.ok(res.errors.some((e) => e.includes('max_total')));
    },
  );
  cases += 1;

  // 8. Bridge cap: 2nd raw call in agent_rpc.rs rejected.
  withFixture(
    {
      ...baseFiles,
      'crates/nession-server/src/server/agent_rpc.rs':
        'fn a() { self.agent_command_with_timeout(1); self.agent_command_with_timeout(2); }\n',
    },
    baseManifest,
    (dir) => {
      const res = checkRepository(dir);
      assert.equal(res.status, 'fail');
      assert.ok(res.errors.some((e) => e.includes('authorized bridge allows at most 1')));
    },
  );
  cases += 1;

  console.log(`server-typed-agent-rpc self-test OK (${cases} fixtures passed)`);
}

try {
  if (process.argv.includes('--self-test')) {
    runSelfTest();
  } else if (process.argv.includes('--init-baseline')) {
    const scan = scanRepository(DEFAULT_ROOT);
    if (scan.errors.length > 0) {
      console.error('server-typed-agent-rpc ERROR:\n' + scan.errors.join('\n'));
      process.exit(2);
    }
    const next = {
      schema_version: 1,
      max_total: scan.total,
      entries: Object.fromEntries(Object.keys(scan.counts).sort().map((k) => [k, scan.counts[k]])),
    };
    const abs = path.join(DEFAULT_ROOT, BASELINE_REL);
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    fs.writeFileSync(abs, JSON.stringify(next, null, 2) + '\n');
    console.log(
      `server-typed-agent-rpc baseline initialized: ${Object.keys(next.entries).length} files, ${next.max_total} raw calls`,
    );
  } else if (process.argv.includes('--ratchet')) {
    const next = ratchetBaseline(DEFAULT_ROOT);
    console.log(
      `server-typed-agent-rpc baseline ratcheted: ${Object.keys(next.entries).length} files, ${next.max_total} raw calls`,
    );
  } else {
    const res = checkRepository(DEFAULT_ROOT);
    if (res.status === 'error') {
      console.error('server-typed-agent-rpc ERROR:');
      for (const e of res.errors) console.error(' - ' + e);
      process.exit(2);
    }
    if (res.status === 'fail') {
      console.error('server-typed-agent-rpc FAIL:');
      for (const e of res.errors) console.error(' - ' + e);
      console.error(
        'Repair: migrate new calls to ConnectionHandler::call_agent_typed<Spec> or shrink the baseline with --ratchet.',
      );
      process.exit(1);
    }
    console.log(
      `server-typed-agent-rpc OK (${Object.keys(res.scan.counts).length} legacy files, ${res.scan.total} raw calls, ${res.scan.bridgeCalls} bridge call)`,
    );
  }
} catch (err) {
  console.error('server-typed-agent-rpc ERROR: ' + err.message);
  process.exit(2);
}
