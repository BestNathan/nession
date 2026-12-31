#!/usr/bin/env node
// Deterministic MCP tool compatibility lifecycle Gate (#5677).
//
// Enforces:
//   1. Every live baseline/extension tool is tracked in the checked-in lifecycle
//      ledger; active tools cannot disappear without a >= 2-release deprecation
//      window unless an approved `security_exception` reference is recorded.
//   2. Deprecated/retired tools cannot be retired earlier than their declared
//      `removal_version` (unless a valid `security_exception` is recorded).
//   3. Deprecated tools declare `replacement` (pointing to an active tool),
//      valid SemVer `since` / `removal_version`, `action`, `message`, and use
//      the standardized `[DEPRECATED ...]` description prefix.
//   4. Non-business `hints` never leak into `outputSchema` or baseline `*Output`
//      structs, and all lifecycle/hint wire fields are `snake_case`.
//
// Exit codes (fail closed):
//   0 = PASS
//   1 = FAIL (invariant violation)
//   2 = ERROR (missing/unreadable inputs)

import fs from 'node:fs';
import path from 'node:path';

const DEFAULT_MIN_WINDOW_RELEASES = 2;
const SEMVER_RE = /^(\d+)\.(\d+)\.(\d+)$/;
const SNAKE_CASE_RE = /^[a-z][a-z0-9_]*$/;
const SECURITY_EXCEPTION_RE =
  /^(?:https:\/\/github\.com\/BestNathan\/nession\/issues\/\d+|GHSA-[0-9a-z]{4}-[0-9a-z]{4}-[0-9a-z]{4})$/;

function parseArgs(argv) {
  let root = process.cwd();
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === '--root') {
      const next = argv[i + 1];
      if (!next) {
        console.error('ERROR: --root requires a directory path');
        process.exit(2);
      }
      root = path.resolve(next);
      i++;
    } else {
      console.error(`ERROR: unknown argument: ${argv[i]}`);
      process.exit(2);
    }
  }
  return { root };
}

function readRequired(root, relPath) {
  const abs = path.join(root, relPath);
  try {
    return fs.readFileSync(abs, 'utf8');
  } catch (error) {
    console.error(`ERROR: cannot read ${relPath}: ${error.message}`);
    process.exit(2);
  }
}

function parseJsonRequired(root, relPath) {
  const text = readRequired(root, relPath);
  try {
    return JSON.parse(text);
  } catch (error) {
    console.error(`ERROR: invalid JSON in ${relPath}: ${error.message}`);
    process.exit(2);
  }
}

function parseSemver(version) {
  if (typeof version !== 'string') return null;
  const match = SEMVER_RE.exec(version.trim());
  if (!match) return null;
  return [Number(match[1]), Number(match[2]), Number(match[3])];
}

function compareSemver(a, b) {
  for (let i = 0; i < 3; i++) {
    if (a[i] !== b[i]) return a[i] - b[i];
  }
  return 0;
}

function meetsReleaseWindow(since, removal, minWindow) {
  if (removal[0] > since[0]) return true;
  if (removal[0] < since[0]) return false;
  return removal[1] - since[1] >= minWindow;
}

function extractWorkspaceVersion(cargoToml) {
  const sectionMatch = /\[workspace\.package\]([\s\S]*?)(?:\n\[|$)/.exec(cargoToml);
  if (!sectionMatch) {
    console.error('ERROR: Cargo.toml is missing [workspace.package]');
    process.exit(2);
  }
  const versionMatch = /^\s*version\s*=\s*"([^"]+)"/m.exec(sectionMatch[1]);
  if (!versionMatch) {
    console.error('ERROR: Cargo.toml [workspace.package] is missing version');
    process.exit(2);
  }
  return versionMatch[1];
}

function extractBaselineToolNames(toolsModRs) {
  const match = /pub const TOOL_NAMES:\s*&\[&str\]\s*=\s*&\[([\s\S]*?)\];/.exec(toolsModRs);
  if (!match) {
    console.error('ERROR: could not locate TOOL_NAMES in crates/nession-mcp/src/tools/mod.rs');
    process.exit(2);
  }
  const names = [];
  for (const item of match[1].matchAll(/"([^"]+)"/g)) {
    names.push(item[1]);
  }
  return names;
}

function checkSnakeCaseKeys(obj, context, errors) {
  if (!obj || typeof obj !== 'object' || Array.isArray(obj)) return;
  for (const key of Object.keys(obj)) {
    if (!SNAKE_CASE_RE.test(key)) {
      errors.push(`${context}: key \`${key}\` is not snake_case`);
    }
  }
}

function extractStructFields(source, structName) {
  const re = new RegExp(`pub struct ${structName}\\s*\\{([\\s\\S]*?)\\n\\}`);
  const match = re.exec(source);
  if (!match) return null;
  const fields = [];
  for (const line of match[1].split(/\r?\n/)) {
    const fieldMatch = /^\s*(?:pub\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*:/.exec(line);
    if (fieldMatch) {
      fields.push(fieldMatch[1]);
    }
  }
  return fields;
}

function checkOutputStructsForHintsLeakage(root, errors) {
  const toolsDir = path.join(root, 'crates/nession-mcp/src/tools');
  let entries;
  try {
    entries = fs.readdirSync(toolsDir);
  } catch (error) {
    console.error(`ERROR: cannot read crates/nession-mcp/src/tools: ${error.message}`);
    process.exit(2);
  }
  for (const file of entries) {
    if (!file.endsWith('.rs')) continue;
    const text = fs.readFileSync(path.join(toolsDir, file), 'utf8');
    for (const match of text.matchAll(/struct\s+([A-Za-z0-9_]*Output)\s*\{([\s\S]*?)\n\}/g)) {
      const structName = match[1];
      const body = match[2];
      if (/^\s*(?:pub(?:\([^)]*\))?\s+)?hints\s*:/m.test(body)) {
        errors.push(
          `crates/nession-mcp/src/tools/${file}: ${structName} leaks non-business field \`hints\``,
        );
      }
    }
  }
}

function main() {
  const { root } = parseArgs(process.argv.slice(2));
  const errors = [];

  const cargoToml = readRequired(root, 'Cargo.toml');
  const currentVersionRaw = extractWorkspaceVersion(cargoToml);
  const currentVersion = parseSemver(currentVersionRaw);
  if (!currentVersion) {
    errors.push(`Cargo.toml workspace version \`${currentVersionRaw}\` is not valid SemVer`);
  }

  const lifecycle = parseJsonRequired(
    root,
    'crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json',
  );
  const ownerContracts = parseJsonRequired(
    root,
    'crates/nession-mcp/catalog/mcp-owner-contracts.v1.json',
  );
  const toolsModRs = readRequired(root, 'crates/nession-mcp/src/tools/mod.rs');
  const toolRs = readRequired(root, 'crates/nession-mcp/src/tool.rs');
  const hintsRs = readRequired(root, 'crates/nession-protocol/src/kernel/hints.rs');

  // 1. Validate ledger document structure and snake_case keys.
  checkSnakeCaseKeys(lifecycle, 'mcp-tool-lifecycle.v1.json', errors);
  if (lifecycle.schema_version !== 1) {
    errors.push(`mcp-tool-lifecycle.v1.json: unsupported schema_version ${lifecycle.schema_version}`);
  }
  const minWindow =
    typeof lifecycle.default_compatibility_window_releases === 'number'
      ? lifecycle.default_compatibility_window_releases
      : DEFAULT_MIN_WINDOW_RELEASES;
  if (minWindow < DEFAULT_MIN_WINDOW_RELEASES) {
    errors.push(
      `mcp-tool-lifecycle.v1.json: default_compatibility_window_releases (${minWindow}) must be >= ${DEFAULT_MIN_WINDOW_RELEASES}`,
    );
  }
  if (!Array.isArray(lifecycle.tools)) {
    errors.push('mcp-tool-lifecycle.v1.json: `tools` must be an array');
  }

  const ledgerByName = new Map();
  for (const entry of Array.isArray(lifecycle.tools) ? lifecycle.tools : []) {
    checkSnakeCaseKeys(entry, `lifecycle entry \`${entry?.name ?? '?'}\``, errors);
    if (!entry || typeof entry.name !== 'string' || !entry.name.trim()) {
      errors.push('lifecycle entry has an empty or missing `name`');
      continue;
    }
    if (ledgerByName.has(entry.name)) {
      errors.push(`lifecycle ledger duplicates tool \`${entry.name}\``);
      continue;
    }
    ledgerByName.set(entry.name, entry);
  }

  // 2. Build live tool inventories.
  const baselineLive = new Set(extractBaselineToolNames(toolsModRs));
  const extensionLive = new Map();
  for (const owner of Array.isArray(ownerContracts.owners) ? ownerContracts.owners : []) {
    for (const tool of Array.isArray(owner.tools) ? owner.tools : []) {
      extensionLive.set(tool.name, { owner: owner.owner_id, tool });
      // Rule 4a: no `hints` or `deprecation` leakage in extension output_schema.
      const props = tool.output_schema?.properties;
      if (props && typeof props === 'object') {
        if ('hints' in props) {
          errors.push(
            `extension tool \`${tool.name}\` output_schema leaks non-business field \`hints\``,
          );
        }
        if ('deprecation' in props) {
          errors.push(
            `extension tool \`${tool.name}\` output_schema leaks non-business field \`deprecation\``,
          );
        }
      }
    }
  }

  // Rule 1a: every live tool must appear in the ledger as active or deprecated.
  for (const name of baselineLive) {
    const entry = ledgerByName.get(name);
    if (!entry) {
      errors.push(`live baseline tool \`${name}\` is missing from mcp-tool-lifecycle.v1.json`);
    } else if (entry.status === 'retired') {
      errors.push(`live baseline tool \`${name}\` is marked \`retired\` in lifecycle ledger`);
    } else if (entry.owner !== 'baseline') {
      errors.push(`baseline tool \`${name}\` has wrong owner \`${entry.owner}\` in lifecycle ledger`);
    }
  }
  for (const [name, { owner }] of extensionLive.entries()) {
    const entry = ledgerByName.get(name);
    if (!entry) {
      errors.push(`live extension tool \`${name}\` is missing from mcp-tool-lifecycle.v1.json`);
    } else if (entry.status === 'retired') {
      errors.push(`live extension tool \`${name}\` is marked \`retired\` in lifecycle ledger`);
    } else if (entry.owner !== owner) {
      errors.push(
        `extension tool \`${name}\` owner mismatch: ledger=\`${entry.owner}\` catalog=\`${owner}\``,
      );
    }
  }

  // Check tool.rs wires `[DEPRECATED ...]` prefix via `format_description`.
  if (!toolRs.includes('notice.format_description(')) {
    errors.push(
      'crates/nession-mcp/src/tool.rs must apply notice.format_description() for deprecated tools',
    );
  }

  // 3. Enforce per-entry compatibility window, retirement, and metadata rules.
  for (const [name, entry] of ledgerByName.entries()) {
    const status = entry.status;
    if (!['active', 'deprecated', 'retired'].includes(status)) {
      errors.push(`tool \`${name}\` has invalid lifecycle status \`${status}\``);
      continue;
    }
    const since = parseSemver(entry.since);
    if (!since) {
      errors.push(`tool \`${name}\` has invalid \`since\` SemVer \`${entry.since}\``);
    }

    const isLive =
      entry.owner === 'baseline' ? baselineLive.has(name) : extensionLive.has(name);

    if (status === 'active' && !isLive) {
      errors.push(
        `active tool \`${name}\` was removed without a >= ${minWindow}-release deprecation window`,
      );
    }
    if (status === 'deprecated' && !isLive) {
      errors.push(
        `deprecated tool \`${name}\` is missing from live registry before completing its compatibility window`,
      );
    }

    const hasSecurityExceptionField =
      typeof entry.security_exception === 'string' && entry.security_exception.trim().length > 0;
    const validSecurityException =
      hasSecurityExceptionField && SECURITY_EXCEPTION_RE.test(entry.security_exception.trim());
    if (hasSecurityExceptionField && !validSecurityException) {
      errors.push(
        `tool \`${name}\` has invalid \`security_exception\` reference \`${entry.security_exception}\``,
      );
    }

    if (status === 'deprecated') {
      if (typeof entry.replacement !== 'string' || !entry.replacement.trim()) {
        errors.push(`deprecated tool \`${name}\` is missing required \`replacement\``);
      } else {
        const replacement = ledgerByName.get(entry.replacement);
        if (!replacement || replacement.status !== 'active') {
          errors.push(
            `deprecated tool \`${name}\` points to non-active replacement \`${entry.replacement}\``,
          );
        }
      }
      if (typeof entry.action !== 'string' || !entry.action.trim()) {
        errors.push(`deprecated tool \`${name}\` is missing required \`action\``);
      }
      if (typeof entry.message !== 'string' || !entry.message.trim()) {
        errors.push(`deprecated tool \`${name}\` is missing required \`message\``);
      }
      const removal = parseSemver(entry.removal_version);
      if (!removal) {
        errors.push(
          `deprecated tool \`${name}\` is missing valid SemVer \`removal_version\` (\`${entry.removal_version}\`)`,
        );
      } else if (since && !meetsReleaseWindow(since, removal, minWindow) && !validSecurityException) {
        errors.push(
          `deprecated tool \`${name}\` has < ${minWindow}-release window (${entry.since} -> ${entry.removal_version}) without approved \`security_exception\``,
        );
      } else if (currentVersion && compareSemver(currentVersion, removal) >= 0) {
        errors.push(
          `deprecated tool \`${name}\` has stale scheduled \`removal_version\` ${entry.removal_version} at workspace version ${currentVersionRaw}; retire it or extend \`removal_version\` to a future release`,
        );
      }
      if (extensionLive.has(name)) {
        const desc = extensionLive.get(name).tool.description ?? '';
        if (!desc.startsWith('[DEPRECATED ')) {
          errors.push(
            `deprecated extension tool \`${name}\` description must start with \`[DEPRECATED \``,
          );
        }
      }
    }

    if (status === 'retired') {
      const removal = parseSemver(entry.removal_version);
      if (!removal) {
        errors.push(
          `retired tool \`${name}\` is missing valid SemVer \`removal_version\` (\`${entry.removal_version}\`)`,
        );
      } else {
        if (since && !meetsReleaseWindow(since, removal, minWindow) && !validSecurityException) {
          errors.push(
            `retired tool \`${name}\` bypassed the ${minWindow}-release window (${entry.since} -> ${entry.removal_version}) without approved \`security_exception\``,
          );
        }
        if (currentVersion && compareSemver(currentVersion, removal) < 0 && !validSecurityException) {
          errors.push(
            `retired tool \`${name}\` was removed prematurely at workspace version ${currentVersionRaw} (scheduled removal_version ${entry.removal_version})`,
          );
        }
      }
    }
  }

  // 4. Verify baseline `*Output` structs do not leak `hints`, and `hints.rs` stays snake_case.
  checkOutputStructsForHintsLeakage(root, errors);
  for (const structName of ['ProtocolHint', 'DeprecationNotice']) {
    const fields = extractStructFields(hintsRs, structName);
    if (!fields || fields.length === 0) {
      errors.push(`crates/nession-protocol/src/kernel/hints.rs: missing struct ${structName}`);
      continue;
    }
    for (const field of fields) {
      if (!SNAKE_CASE_RE.test(field)) {
        errors.push(
          `crates/nession-protocol/src/kernel/hints.rs: ${structName}.${field} is not snake_case`,
        );
      }
    }
  }

  if (errors.length > 0) {
    console.error(`mcp-compat-gate: FAILED (${errors.length} violation(s))`);
    for (const err of errors) {
      console.error(`  - ${err}`);
    }
    process.exit(1);
  }

  console.log(
    `mcp-compat-gate: PASS (version=${currentVersionRaw}, baseline=${baselineLive.size}, extension=${extensionLive.size}, ledger=${ledgerByName.size})`,
  );
}

main();
