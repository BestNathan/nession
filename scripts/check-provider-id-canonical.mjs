#!/usr/bin/env node
// Static drift Gate (#5886): enforces CodingAgentProviderId as the single
// canonical provider identity owner and forbids new hardcoded "claude-code"
// provider-routing literals or competing provider-ID enums outside the sole
// canonical compatibility boundary.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const DEFAULT_ROOT = path.resolve(SCRIPT_DIR, '..');

const CANONICAL_OWNER_REL = 'crates/nession-protocol/src/contracts/coding_agent/provider_id.rs';
// Non-provider-routing scope enums that already use canonical claude/codex/agy
// alongside a non-provider `Global` scope (MCP config & Skill targets).
const ALLOWED_SCOPED_ADAPTER_ENUMS = new Set([
  'crates/nession-protocol/src/contracts/mcp_config/v1.rs::McpAdapterId',
  'crates/nession-protocol/src/contracts/skills/v1.rs::SkillAdapterId',
]);
const GOVERNED_SRC_ROOTS = [
  'crates/nession-protocol/src',
  'crates/nession-coding-agent/src',
  'crates/nession-agent/src',
  'crates/nession-server/src',
  'crates/nession-claude-code/src',
  'crates/nession-codex/src',
  'crates/nession-agy/src',
  'crates/nession-client/src',
];

function parseArgs(argv) {
  let root = DEFAULT_ROOT;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--root') {
      const next = argv[i + 1];
      if (!next) {
        console.error('provider-id-canonical: --root requires a directory path');
        process.exit(2);
      }
      root = path.resolve(next);
      i += 1;
    } else if (arg === '--help' || arg === '-h') {
      console.log('Usage: node scripts/check-provider-id-canonical.mjs [--root <dir>]');
      process.exit(0);
    } else {
      console.error(`provider-id-canonical: unknown argument: ${arg}`);
      process.exit(2);
    }
  }
  return { root };
}

function isTestFile(relPosix) {
  return (
    relPosix.includes('/tests/') ||
    relPosix.endsWith('/tests.rs') ||
    relPosix.endsWith('_tests.rs') ||
    relPosix.endsWith('_test.rs')
  );
}

function collectRsFiles(absDir, rootDir, out) {
  if (!fs.existsSync(absDir)) return;
  const entries = fs.readdirSync(absDir, { withFileTypes: true });
  entries.sort((a, b) => a.name.localeCompare(b.name));
  for (const entry of entries) {
    const abs = path.join(absDir, entry.name);
    if (entry.isDirectory()) {
      collectRsFiles(abs, rootDir, out);
    } else if (entry.isFile() && entry.name.endsWith('.rs')) {
      const rel = path.relative(rootDir, abs).split(path.sep).join('/');
      if (!isTestFile(rel)) {
        out.push({ abs, rel });
      }
    }
  }
}

/**
 * Strip Rust comments and inline `#[cfg(test)]` items while preserving line
 * numbers and exact string/byte/raw-string literals in production code.
 */
function maskNonProductionCode(source) {
  const n = source.length;
  const out = new Array(n);
  let i = 0;

  const copyNewlineOnly = (start, end) => {
    for (let k = start; k < end; k += 1) {
      out[k] = source[k] === '\n' ? '\n' : ' ';
    }
  };

  // Track whether we are skipping a `#[cfg(test)]` block.
  let pendingCfgTest = false;
  let skippingItem = false;
  let skipBraceDepth = 0;
  let skipSawBrace = false;

  while (i < n) {
    const ch = source[i];
    const next = i + 1 < n ? source[i + 1] : '';

    // Line comments.
    if (ch === '/' && next === '/') {
      const start = i;
      while (i < n && source[i] !== '\n') i += 1;
      copyNewlineOnly(start, i);
      continue;
    }

    // Nested block comments.
    if (ch === '/' && next === '*') {
      const start = i;
      let depth = 1;
      i += 2;
      while (i < n && depth > 0) {
        if (source[i] === '/' && source[i + 1] === '*') {
          depth += 1;
          i += 2;
        } else if (source[i] === '*' && source[i + 1] === '/') {
          depth -= 1;
          i += 2;
        } else {
          i += 1;
        }
      }
      copyNewlineOnly(start, i);
      continue;
    }

    // Raw strings: r"...", r#"..."#, br"...", br#"..."#.
    if (
      ch === 'r' ||
      (ch === 'b' && next === 'r')
    ) {
      let j = ch === 'b' ? i + 2 : i + 1;
      let hashes = 0;
      while (j < n && source[j] === '#') {
        hashes += 1;
        j += 1;
      }
      if (j < n && source[j] === '"') {
        const prev = i > 0 ? source[i - 1] : '';
        if (!/[A-Za-z0-9_]/.test(prev)) {
          const start = i;
          i = j + 1;
          const closing = '"' + '#'.repeat(hashes);
          while (i < n && !source.startsWith(closing, i)) {
            i += 1;
          }
          if (i < n) i += closing.length;
          if (skippingItem) {
            copyNewlineOnly(start, i);
          } else {
            for (let k = start; k < i; k += 1) out[k] = source[k];
          }
          continue;
        }
      }
    }

    // Normal/byte string literal.
    if (ch === '"' || (ch === 'b' && next === '"')) {
      const prev = i > 0 ? source[i - 1] : '';
      if (ch === '"' || !/[A-Za-z0-9_]/.test(prev)) {
        const start = i;
        i = ch === 'b' ? i + 2 : i + 1;
        while (i < n) {
          if (source[i] === '\\') {
            i += 2;
          } else if (source[i] === '"') {
            i += 1;
            break;
          } else {
            i += 1;
          }
        }
        if (skippingItem) {
          copyNewlineOnly(start, i);
        } else {
          for (let k = start; k < i; k += 1) out[k] = source[k];
        }
        continue;
      }
    }

    // Char literal (avoid breaking brace counts on '{' / '}' and lifetimes 'a).
    if (ch === "'" || (ch === 'b' && next === "'")) {
      const start = i;
      const offset = ch === 'b' ? 2 : 1;
      if (start + offset < n) {
        if (source[start + offset] === '\\') {
          let j = start + offset + 2;
          while (j < n && source[j] !== "'" && source[j] !== '\n' && j - start < 10) j += 1;
          if (j < n && source[j] === "'") {
            i = j + 1;
            if (skippingItem) {
              copyNewlineOnly(start, i);
            } else {
              for (let k = start; k < i; k += 1) out[k] = source[k];
            }
            continue;
          }
        } else if (start + offset + 1 < n && source[start + offset + 1] === "'") {
          i = start + offset + 2;
          if (skippingItem) {
            copyNewlineOnly(start, i);
          } else {
            for (let k = start; k < i; k += 1) out[k] = source[k];
          }
          continue;
        }
      }
    }

    // Detect `#[cfg(test)]` (ignoring outer/inner attrs between it and the item).
    if (!skippingItem && ch === '#' && next === '[') {
      const slice = source.slice(i, Math.min(n, i + 40));
      if (/^#\[\s*cfg\s*\(\s*test\s*\)\s*\]/.test(slice)) {
        const close = source.indexOf(']', i);
        if (close !== -1) {
          pendingCfgTest = true;
          copyNewlineOnly(i, close + 1);
          i = close + 1;
          continue;
        }
      }
    }

    if (pendingCfgTest) {
      if (/\s/.test(ch)) {
        out[i] = ch === '\n' ? '\n' : ' ';
        i += 1;
        continue;
      }
      // Keep consuming additional attributes attached to the same test item.
      if (ch === '#' && next === '[') {
        let depth = 0;
        const start = i;
        while (i < n) {
          if (source[i] === '[') depth += 1;
          else if (source[i] === ']') {
            depth -= 1;
            i += 1;
            if (depth === 0) break;
            continue;
          }
          i += 1;
        }
        copyNewlineOnly(start, i);
        continue;
      }
      pendingCfgTest = false;
      skippingItem = true;
      skipBraceDepth = 0;
      skipSawBrace = false;
    }

    if (skippingItem) {
      out[i] = ch === '\n' ? '\n' : ' ';
      if (ch === '{') {
        skipBraceDepth += 1;
        skipSawBrace = true;
      } else if (ch === '}') {
        skipBraceDepth = Math.max(0, skipBraceDepth - 1);
        if (skipSawBrace && skipBraceDepth === 0) {
          skippingItem = false;
        }
      } else if (ch === ';' && !skipSawBrace) {
        skippingItem = false;
      }
      i += 1;
      continue;
    }

    out[i] = ch;
    i += 1;
  }

  return out.join('');
}

function lineNumberAt(text, index) {
  let line = 1;
  for (let i = 0; i < index; i += 1) {
    if (text[i] === '\n') line += 1;
  }
  return line;
}

function snippetAt(text, lineNum) {
  const lines = text.split('\n');
  return (lines[lineNum - 1] ?? '').trim();
}

function isAllowedNonRoutingOwnerLiteral(rawLine) {
  const trimmed = rawLine.trim();
  return (
    trimmed.includes('CLAUDE_SKILL_OWNER') ||
    /\bowner_id\s*:\s*"claude-code"/.test(trimmed) ||
    /\bowner\s*:\s*"claude-code"/.test(trimmed)
  );
}

function checkCanonicalOwner(root, violations) {
  const abs = path.join(root, CANONICAL_OWNER_REL);
  if (!fs.existsSync(abs)) {
    violations.push({
      rule: 'canonical-owner-integrity',
      file: CANONICAL_OWNER_REL,
      line: 1,
      snippet: '<missing file>',
      message: 'canonical CodingAgentProviderId owner file is missing',
    });
    return;
  }
  const text = fs.readFileSync(abs, 'utf8');
  if (!/pub\s+enum\s+CodingAgentProviderId\b/.test(text)) {
    violations.push({
      rule: 'canonical-owner-integrity',
      file: CANONICAL_OWNER_REL,
      line: 1,
      snippet: '<missing enum>',
      message: 'canonical owner file must declare `pub enum CodingAgentProviderId`',
    });
  }
  if (!/#\[\s*serde\s*\([^)]*rename\s*=\s*"claude"[^)]*alias\s*=\s*"claude-code"[^)]*\)\]/.test(text)) {
    violations.push({
      rule: 'canonical-owner-integrity',
      file: CANONICAL_OWNER_REL,
      line: 1,
      snippet: '<missing legacy serde alias>',
      message:
        'CodingAgentProviderId::Claude must declare explicit `#[serde(rename = "claude", alias = "claude-code")]` compatibility alias',
    });
  }
}

function checkFile(file, violations) {
  if (file.rel === CANONICAL_OWNER_REL) return;
  const raw = fs.readFileSync(file.abs, 'utf8');
  const masked = maskNonProductionCode(raw);

  // Rule 1: forbid exact "claude-code" / b"claude-code" / r"claude-code" routing literals.
  const literalRe = /(?<![A-Za-z0-9_])(?:b?r(#*)"claude-code"\1|b?"claude-code")/g;
  let match;
  while ((match = literalRe.exec(masked)) !== null) {
    const line = lineNumberAt(raw, match.index);
    const snippet = snippetAt(raw, line);
    if (isAllowedNonRoutingOwnerLiteral(snippet)) {
      continue;
    }
    violations.push({
      rule: 'no-hardcoded-claude-code-routing-literal',
      file: file.rel,
      line,
      snippet,
      message:
        'hardcoded "claude-code" routing literal outside canonical compatibility owner; use CodingAgentProviderId',
    });
  }

  // Rule 2: forbid competing ProviderId enums or enums duplicating Claude/Codex/Agy variants.
  const enumRe = /\benum\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>]*>)?\s*(?:where[^{]*)?\{/g;
  while ((match = enumRe.exec(masked)) !== null) {
    const enumName = match[1];
    const line = lineNumberAt(raw, match.index);
    const braceStart = match.index + match[0].length - 1;
    let depth = 1;
    let j = braceStart + 1;
    while (j < masked.length && depth > 0) {
      if (masked[j] === '{') depth += 1;
      else if (masked[j] === '}') depth -= 1;
      j += 1;
    }
    const body = masked.slice(braceStart + 1, Math.max(braceStart + 1, j - 1));
    const hasClaude = /\b(?:Claude|ClaudeCode)\b/.test(body);
    const hasCodex = /\bCodex\b/.test(body);
    const hasAgy = /\bAgy\b/.test(body);
    const familyCount = (hasClaude ? 1 : 0) + (hasCodex ? 1 : 0) + (hasAgy ? 1 : 0);

    if (
      (enumName.endsWith('ProviderId') || familyCount >= 2) &&
      !ALLOWED_SCOPED_ADAPTER_ENUMS.has(`${file.rel}::${enumName}`)
    ) {
      violations.push({
        rule: 'no-competing-provider-id-enum',
        file: file.rel,
        line,
        snippet: snippetAt(raw, line),
        message: `competing provider enum \`${enumName}\` outside canonical owner; converge onto CodingAgentProviderId`,
      });
    }
  }
}

function main() {
  const { root } = parseArgs(process.argv.slice(2));
  if (!fs.existsSync(root) || !fs.statSync(root).isDirectory()) {
    console.error(`provider-id-canonical: root directory does not exist: ${root}`);
    process.exit(2);
  }

  const violations = [];
  checkCanonicalOwner(root, violations);

  const files = [];
  for (const relRoot of GOVERNED_SRC_ROOTS) {
    collectRsFiles(path.join(root, relRoot), root, files);
  }
  for (const file of files) {
    checkFile(file, violations);
  }

  if (violations.length > 0) {
    console.error(
      `provider-id-canonical: FAILED (${violations.length} violation(s)) — canonical owner: ${CANONICAL_OWNER_REL}`
    );
    for (const v of violations) {
      console.error(`  [${v.rule}] ${v.file}:${v.line}: ${v.message}`);
      console.error(`    ${v.snippet}`);
    }
    console.error(
      'Repair: consume CodingAgentProviderId from crates/nession-protocol/src/contracts/coding_agent/provider_id.rs instead of hardcoding "claude-code" or declaring local provider enums.'
    );
    process.exit(1);
  }

  console.log(
    `provider-id-canonical: PASS (${files.length} production Rust files checked against ${CANONICAL_OWNER_REL})`
  );
}

main();
