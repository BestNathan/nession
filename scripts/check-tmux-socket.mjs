#!/usr/bin/env node
// Single-process static checker for tmux socket isolation (#5796).
// Invoked by scripts/check-tmux-socket.sh; see that file for rule rationale.

import fs from 'node:fs';
import path from 'node:path';

const RED = '\x1b[0;31m';
const GREEN = '\x1b[0;32m';
const YELLOW = '\x1b[1;33m';
const NC = '\x1b[0m';

const CHOKEPOINT = 'crates/nession-tmux/src/process.rs';

const SHELL_EXEMPT = new Set([
  'scripts/check-tmux-socket.sh',
  'scripts/check-tmux-socket.mjs',
  'scripts/check-tmux-socket-selftest.sh',
]);

const SHELL_EXT_RE = /\.(?:sh|ts|js|yaml|yml)$/;
const RUST_COMMENT_RE = /^\s*(?:\/\/|\*)/;
const SHELL_OR_RUST_COMMENT_RE = /^\s*(?:#|\/\/|\*)/;

const RULE_1AC_RE = /(?:^|[^A-Za-z0-9_])(?:Command|CommandBuilder)::new\(\s*"[^"]*tmux/;
const RULE_1B_RE = /(?:^|[^A-Za-z0-9_])(?:Command|CommandBuilder)::new\(\s*[^"\s]/;

const RULE_2_RE = /(?:^|[^A-Za-z0-9_./-])tmux\s+[a-z-]/;
const RULE_2_PROSE_RE = /tmux\s+(?:installed|sessions?|server|socket|commands?|version|is|does|may|not|conf)/;
const RULE_2_HAS_S_RE = /-S\s|'-S'/;
const RULE_2_VERSION_RE = /tmux\s+-V(?:\s|$|["'])/;

const RULE_3_RE = /TMUX_TMPDIR\s*[=:]|(?:^|[^_A-Za-z0-9])(?:env|var|set_var)\(\s*"TMUX_TMPDIR"/;

const codepointCompare = (a, b) => (a < b ? -1 : a > b ? 1 : 0);

function parseArgs(argv) {
  let list = false;
  let root = process.cwd();

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--list') {
      list = true;
    } else if (arg === '--root') {
      if (i + 1 >= argv.length || !argv[i + 1]) {
        console.error('error: --root requires a directory argument');
        process.exit(2);
      }
      root = argv[++i];
    } else if (arg.startsWith('--root=')) {
      const value = arg.slice('--root='.length);
      if (!value) {
        console.error('error: --root requires a directory argument');
        process.exit(2);
      }
      root = value;
    } else {
      console.error(`error: unknown argument: ${arg}`);
      process.exit(2);
    }
  }

  let stat;
  try {
    stat = fs.statSync(root);
  } catch {
    console.error(`error: --root directory does not exist: ${root}`);
    process.exit(2);
  }
  if (!stat.isDirectory()) {
    console.error(`error: --root path is not a directory: ${root}`);
    process.exit(2);
  }

  return { list, root: path.resolve(root) };
}

function walkFiles(rootDir, subdir, matcher, skipDirs, out) {
  const start = path.join(rootDir, subdir);
  let stat;
  try {
    stat = fs.lstatSync(start);
  } catch {
    return;
  }
  if (!stat.isDirectory()) return;

  const stack = [start];
  while (stack.length > 0) {
    const dir = stack.pop();
    let entries;
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const entry of entries) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        if (skipDirs && skipDirs.has(entry.name)) continue;
        stack.push(full);
      } else if (entry.isFile()) {
        const relPath = path.relative(rootDir, full).split(path.sep).join('/');
        if (matcher(relPath)) out.push(relPath);
      }
    }
  }
}

function collectRustFiles(rootDir) {
  const files = [];
  walkFiles(rootDir, 'crates', (rel) => rel.endsWith('.rs'), null, files);
  files.sort(codepointCompare);
  return files;
}

function collectShellFiles(rootDir) {
  const files = [];
  const skip = new Set(['node_modules']);
  const matcher = (rel) => SHELL_EXT_RE.test(rel);
  walkFiles(rootDir, 'scripts', matcher, skip, files);
  walkFiles(rootDir, 'e2e', matcher, skip, files);
  walkFiles(rootDir, 'deploy', matcher, skip, files);
  files.sort(codepointCompare);

  const justfilePath = path.join(rootDir, 'justfile');
  try {
    if (fs.statSync(justfilePath).isFile()) {
      files.push('justfile');
    }
  } catch {
    // justfile absent in this root
  }
  return files;
}

function splitLines(content) {
  const trimmed = content.endsWith('\r\n')
    ? content.slice(0, -2)
    : content.endsWith('\n')
      ? content.slice(0, -1)
      : content;
  if (!trimmed) return [];
  return trimmed.split(/\r?\n/);
}

function main() {
  const { list, root } = parseArgs(process.argv.slice(2));
  const rustFiles = collectRustFiles(root);
  const shellFiles = collectShellFiles(root);

  if (list) {
    process.stdout.write(`── Rust (chokepoint: ${CHOKEPOINT}) ──\n`);
    for (const file of rustFiles) process.stdout.write(`${file}\n`);
    process.stdout.write('── Shell / TS ──\n');
    for (const file of shellFiles) process.stdout.write(`${file}\n`);
    process.exit(0);
  }

  const rule1Findings = [];
  const rule2Findings = [];
  const rule3Findings = [];

  for (const file of rustFiles) {
    if (file === CHOKEPOINT) continue;
    const content = fs.readFileSync(path.join(root, file), 'utf8');
    if (!/tmux/i.test(content)) continue;

    const lines = splitLines(content);
    const hasTmuxTmpdir = content.includes('TMUX_TMPDIR');

    for (let i = 0; i < lines.length; i++) {
      const text = lines[i];
      if (RUST_COMMENT_RE.test(text)) continue;

      if (RULE_1AC_RE.test(text)) {
        rule1Findings.push({
          file,
          line: i + 1,
          rule: 'tmux spawned outside the chokepoint (rule 1a/1c)',
          text,
          fix: 'build it with crate::tmux::cmd::global().tokio() / .std() / .pty() — those add -S <socket>',
        });
      }

      if (RULE_1B_RE.test(text)) {
        let exempted = false;
        const start = i > 3 ? i - 3 : 0;
        for (let j = start; j <= i; j++) {
          if (lines[j].includes('not-tmux')) {
            exempted = true;
            break;
          }
        }
        if (!exempted) {
          rule1Findings.push({
            file,
            line: i + 1,
            rule: 'process spawned from a variable in a tmux file (rule 1b)',
            text,
            fix: 'if this spawns tmux, use crate::tmux::cmd::global(); otherwise mark the line // not-tmux: <reason>',
          });
        }
      }

      if (hasTmuxTmpdir && RULE_3_RE.test(text)) {
        rule3Findings.push({
          file,
          line: i + 1,
          rule: 'TMUX_TMPDIR does not isolate anything (rule 3)',
          text,
          fix: 'use an explicit -S <socket path>; TMUX_TMPDIR is ignored whenever $TMUX is set',
        });
      }
    }
  }

  for (const file of shellFiles) {
    if (SHELL_EXEMPT.has(file)) continue;
    const content = fs.readFileSync(path.join(root, file), 'utf8');
    if (!/tmux/i.test(content)) continue;

    const lines = splitLines(content);
    const hasTmuxTmpdir = content.includes('TMUX_TMPDIR');

    for (let i = 0; i < lines.length; i++) {
      const text = lines[i];
      if (SHELL_OR_RUST_COMMENT_RE.test(text)) continue;

      if (
        RULE_2_RE.test(text) &&
        !RULE_2_PROSE_RE.test(text) &&
        !RULE_2_HAS_S_RE.test(text) &&
        !RULE_2_VERSION_RE.test(text)
      ) {
        rule2Findings.push({
          file,
          line: i + 1,
          rule: 'tmux invoked without -S (rule 2)',
          text,
          fix: "pass -S <absolute socket path>; without it this lands on the user's default tmux socket",
        });
      }

      if (hasTmuxTmpdir && RULE_3_RE.test(text)) {
        rule3Findings.push({
          file,
          line: i + 1,
          rule: 'TMUX_TMPDIR does not isolate anything (rule 3)',
          text,
          fix: 'use an explicit -S <socket path>; TMUX_TMPDIR is ignored whenever $TMUX is set',
        });
      }
    }
  }

  const findings = [...rule1Findings, ...rule2Findings, ...rule3Findings];
  for (const f of findings) {
    process.stdout.write(`${RED}✗${NC} ${f.file}:${f.line}\n`);
    process.stdout.write(`    ${YELLOW}${f.rule}${NC}\n`);
    process.stdout.write(`    ${f.text.replace(/^\s+/, '')}\n`);
    process.stdout.write(`    ${GREEN}fix:${NC} ${f.fix}\n\n`);
  }

  if (findings.length === 0) {
    process.stdout.write(`${GREEN}tmux socket isolation OK ✓${NC}\n`);
    process.exit(0);
  }

  process.stdout.write(`${RED}${findings.length} tmux-socket violation(s)${NC}\n`);
  process.stdout.write(`${YELLOW}Every tmux call must be addressed with an explicit -S. See\n`);
  process.stdout.write(`"tmux socket 隔离" in CLAUDE.md and crates/nession-tmux/src/process.rs.${NC}\n`);
  process.exit(1);
}

main();
