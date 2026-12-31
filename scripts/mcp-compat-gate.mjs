#!/usr/bin/env node
// Deterministic MCP tool compatibility, SSOT schema, and Skills zero-drift Gate (#5677, #5819).
//
// Enforces:
//   1. Every live baseline/extension tool is tracked in the checked-in lifecycle
//      ledger; active tools cannot disappear without a >= 2-release deprecation
//      window unless an approved `security_exception` reference is recorded.
//   2. Deprecated/retired tools cannot be retired earlier than their declared
//      `removal_version`, and deprecated tools cannot remain overdue past their
//      declared `removal_version` (unless a valid `security_exception` is set).
//   3. Deprecated tools declare `replacement` (pointing to an active tool),
//      valid SemVer `since` / `removal_version`, `action`, `message`, and use
//      the standardized `[DEPRECATED ...]` description prefix.
//   4. Non-business `hints` never leak into `outputSchema` or baseline `*Output`
//      structs, and all lifecycle/hint wire fields are `snake_case`.
//   5. All-64 SSOT parity between live registries, lifecycle ledger, owner
//      contracts, and `mcp-canonical-catalog.v1.json` (including retired
//      tombstones, prerequisites, and call examples).
//   6. Strict connector-safe JSON Schema normalization and complete input/output
//      property documentation across every canonical and extension tool schema,
//      plus example conformance validation.
//   7. Zero drift across `skills/nession/**` and `crates/*/skills/**`: no
//      unadvertised `nession_*` tool references, no undocumented live tools,
//      all fenced JSON blocks parse cleanly, and tool-tagged call examples
//      conform to the canonical `inputSchema`.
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
const UUID_RE = /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;
const SKILL_TOOL_TOKEN_RE = /(?<![A-Za-z0-9_@])nession_[a-z0-9_]+/g;
const JSON_FENCE_RE = /```json\s*\r?\n([\s\S]*?)```/g;
const SECURITY_EXCEPTION_RE =
  /^(?:https:\/\/github\.com\/BestNathan\/nession\/issues\/\d+|GHSA-[0-9a-z]{4}-[0-9a-z]{4}-[0-9a-z]{4})$/;
const DISALLOWED_SCHEMA_KEYS = ['$defs', 'definitions', '$ref', 'const', 'oneOf'];
const DISALLOWED_NUMERIC_FORMATS = new Set([
  'int8',
  'int16',
  'int32',
  'int64',
  'uint',
  'uint8',
  'uint16',
  'uint32',
  'uint64',
  'float',
  'double',
]);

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

function isPlainObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function checkSnakeCaseKeys(obj, context, errors) {
  if (!isPlainObject(obj)) return;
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

function hasNonEmptyDescription(node) {
  return isPlainObject(node) && typeof node.description === 'string' && node.description.trim().length > 0;
}

function stringBranchHasMinLength(schema) {
  if (!isPlainObject(schema)) return false;
  if (schema.type === 'string') {
    return typeof schema.minLength === 'number' && schema.minLength >= 1;
  }
  if (Array.isArray(schema.anyOf)) {
    const stringBranches = schema.anyOf.filter((b) => isPlainObject(b) && b.type === 'string');
    if (stringBranches.length === 0) return false;
    return stringBranches.every(
      (b) => typeof b.minLength === 'number' && b.minLength >= 1,
    );
  }
  return false;
}

function validateSchemaNode(node, isInput, context, errors) {
  if (!isPlainObject(node)) return;

  for (const key of DISALLOWED_SCHEMA_KEYS) {
    if (key in node) {
      errors.push(`${context}: disallowed connector schema keyword \`${key}\``);
    }
  }

  if (Array.isArray(node.type)) {
    errors.push(`${context}: array \`type\` is disallowed; use \`anyOf\` for nullable schemas`);
  }

  if (typeof node.format === 'string' && DISALLOWED_NUMERIC_FORMATS.has(node.format)) {
    errors.push(`${context}: non-standard Rust numeric format \`${node.format}\` is disallowed`);
  }

  if (Array.isArray(node.anyOf)) {
    for (let i = 0; i < node.anyOf.length; i++) {
      const branch = node.anyOf[i];
      if (isPlainObject(branch) && 'anyOf' in branch) {
        errors.push(`${context}.anyOf[${i}]: nested \`anyOf\` is disallowed`);
      }
      validateSchemaNode(branch, isInput, `${context}.anyOf[${i}]`, errors);
    }
  }

  const isObjectSchema = node.type === 'object' || isPlainObject(node.properties);
  if (isObjectSchema && isInput) {
    if (node.additionalProperties !== false) {
      errors.push(`${context}: input object schema must set \`additionalProperties: false\``);
    }
    if (!isPlainObject(node.properties)) {
      errors.push(`${context}: input object schema must declare \`properties\` object`);
    }
    if (!Array.isArray(node.required)) {
      errors.push(`${context}: input object schema must declare explicit \`required\` array`);
    } else if (isPlainObject(node.properties)) {
      for (const req of node.required) {
        if (typeof req !== 'string' || !(req in node.properties)) {
          errors.push(`${context}: required key \`${req}\` is missing from \`properties\``);
        }
      }
    }
  }

  if (isPlainObject(node.properties)) {
    for (const [propName, propSchema] of Object.entries(node.properties)) {
      if (!hasNonEmptyDescription(propSchema)) {
        errors.push(`${context}.properties.${propName}: missing non-empty \`description\``);
      }
      validateSchemaNode(propSchema, isInput, `${context}.properties.${propName}`, errors);
    }
  }

  if (isPlainObject(node.items)) {
    validateSchemaNode(node.items, isInput, `${context}.items`, errors);
  }
  if (isPlainObject(node.additionalProperties)) {
    validateSchemaNode(node.additionalProperties, isInput, `${context}.additionalProperties`, errors);
  }
}

function validateToolSchemas(toolName, inputSchema, outputSchema, sourceLabel, errors) {
  if (!isPlainObject(inputSchema)) {
    errors.push(`${sourceLabel} tool \`${toolName}\`: missing object input schema`);
  } else {
    validateSchemaNode(inputSchema, true, `${sourceLabel}:${toolName}.input`, errors);
    if (
      isPlainObject(inputSchema.properties) &&
      'agent_id' in inputSchema.properties &&
      !stringBranchHasMinLength(inputSchema.properties.agent_id)
    ) {
      errors.push(
        `${sourceLabel}:${toolName}.input.properties.agent_id: must enforce \`minLength >= 1\``,
      );
    }
  }

  if (!isPlainObject(outputSchema)) {
    errors.push(`${sourceLabel} tool \`${toolName}\`: missing object output schema`);
  } else {
    validateSchemaNode(outputSchema, false, `${sourceLabel}:${toolName}.output`, errors);
  }
}

function valueHasType(value, expected) {
  switch (expected) {
    case 'object':
      return isPlainObject(value);
    case 'array':
      return Array.isArray(value);
    case 'string':
      return typeof value === 'string';
    case 'integer':
      return typeof value === 'number' && Number.isInteger(value);
    case 'number':
      return typeof value === 'number' && Number.isFinite(value);
    case 'boolean':
      return typeof value === 'boolean';
    case 'null':
      return value === null;
    default:
      return false;
  }
}

function deepEqualJson(a, b) {
  if (a === b) return true;
  if (typeof a !== typeof b || a === null || b === null) return false;
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
    return a.every((item, idx) => deepEqualJson(item, b[idx]));
  }
  if (typeof a === 'object') {
    const keysA = Object.keys(a);
    const keysB = Object.keys(b);
    if (keysA.length !== keysB.length) return false;
    return keysA.every((k) => Object.prototype.hasOwnProperty.call(b, k) && deepEqualJson(a[k], b[k]));
  }
  return false;
}

function validateSchemaInstance(schema, value, pointer = '$') {
  if (!isPlainObject(schema)) return null;

  if (Array.isArray(schema.anyOf)) {
    const matched = schema.anyOf.some((branch) => validateSchemaInstance(branch, value, pointer) === null);
    if (!matched) {
      return `${pointer}: value does not match any \`anyOf\` branch`;
    }
    return null;
  }

  if (typeof schema.type === 'string' && !valueHasType(value, schema.type)) {
    return `${pointer}: expected type \`${schema.type}\``;
  }

  if (Array.isArray(schema.enum) && !schema.enum.some((candidate) => deepEqualJson(candidate, value))) {
    return `${pointer}: value is not in allowed enum ${JSON.stringify(schema.enum)}`;
  }

  if (typeof value === 'string') {
    const charLen = [...value].length;
    if (typeof schema.minLength === 'number' && charLen < schema.minLength) {
      return `${pointer}: string length ${charLen} is below minLength ${schema.minLength}`;
    }
    if (typeof schema.maxLength === 'number' && charLen > schema.maxLength) {
      return `${pointer}: string length ${charLen} exceeds maxLength ${schema.maxLength}`;
    }
    if (typeof schema.pattern === 'string') {
      let re;
      try {
        re = new RegExp(schema.pattern);
      } catch (error) {
        return `${pointer}: invalid schema regex \`${schema.pattern}\`: ${error.message}`;
      }
      if (!re.test(value)) {
        return `${pointer}: string \`${value}\` does not match pattern \`${schema.pattern}\``;
      }
    }
    if (schema.format === 'uuid' && !UUID_RE.test(value)) {
      return `${pointer}: string \`${value}\` is not a valid UUID`;
    }
  }

  if (typeof value === 'number') {
    if (typeof schema.minimum === 'number' && value < schema.minimum) {
      return `${pointer}: number ${value} is below minimum ${schema.minimum}`;
    }
    if (typeof schema.maximum === 'number' && value > schema.maximum) {
      return `${pointer}: number ${value} exceeds maximum ${schema.maximum}`;
    }
  }

  if (Array.isArray(value)) {
    if (typeof schema.minItems === 'number' && value.length < schema.minItems) {
      return `${pointer}: array length ${value.length} is below minItems ${schema.minItems}`;
    }
    if (typeof schema.maxItems === 'number' && value.length > schema.maxItems) {
      return `${pointer}: array length ${value.length} exceeds maxItems ${schema.maxItems}`;
    }
    if (isPlainObject(schema.items)) {
      for (let i = 0; i < value.length; i++) {
        const err = validateSchemaInstance(schema.items, value[i], `${pointer}[${i}]`);
        if (err) return err;
      }
    }
  }

  if (isPlainObject(value)) {
    const props = isPlainObject(schema.properties) ? schema.properties : {};
    if (Array.isArray(schema.required)) {
      for (const req of schema.required) {
        if (!Object.prototype.hasOwnProperty.call(value, req)) {
          return `${pointer}: missing required property \`${req}\``;
        }
      }
    }
    for (const [k, v] of Object.entries(value)) {
      if (Object.prototype.hasOwnProperty.call(props, k)) {
        const err = validateSchemaInstance(props[k], v, `${pointer}.${k}`);
        if (err) return err;
      } else if (schema.additionalProperties === false) {
        return `${pointer}: unexpected additional property \`${k}\``;
      } else if (isPlainObject(schema.additionalProperties)) {
        const err = validateSchemaInstance(schema.additionalProperties, v, `${pointer}.${k}`);
        if (err) return err;
      }
    }
  }

  return null;
}

function collectMarkdownFiles(dir, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      collectMarkdownFiles(full, out);
    } else if (entry.isFile() && entry.name.endsWith('.md')) {
      out.push(full);
    }
  }
  return out;
}

function checkSkillsZeroDrift(root, canonicalByName, errors) {
  const coreSkillDir = path.join(root, 'skills/nession');
  if (!fs.existsSync(coreSkillDir)) {
    console.error('ERROR: cannot find required Skill directory skills/nession');
    process.exit(2);
  }
  const skillRoots = [coreSkillDir];
  const cratesDir = path.join(root, 'crates');
  if (fs.existsSync(cratesDir)) {
    for (const entry of fs.readdirSync(cratesDir, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue;
      const candidate = path.join(cratesDir, entry.name, 'skills');
      if (fs.existsSync(candidate)) {
        skillRoots.push(candidate);
      }
    }
  }

  const mdFiles = skillRoots.flatMap((dir) => collectMarkdownFiles(dir)).sort();
  if (mdFiles.length === 0) {
    errors.push('skills: no markdown files found under skills/nession or crates/*/skills');
    return;
  }

  const documentedTools = new Set();

  for (const absFile of mdFiles) {
    const relFile = path.relative(root, absFile).replaceAll(path.sep, '/');
    const text = fs.readFileSync(absFile, 'utf8');

    for (const match of text.matchAll(SKILL_TOOL_TOKEN_RE)) {
      const token = match[0];
      if (token.endsWith('_')) continue; // wildcard prefix such as `nession_chrome_`
      if (!canonicalByName.has(token)) {
        errors.push(`${relFile}: references unadvertised tool \`${token}\``);
      } else {
        documentedTools.add(token);
      }
    }

    for (const match of text.matchAll(JSON_FENCE_RE)) {
      const rawJson = match[1].trim();
      let parsed;
      try {
        parsed = JSON.parse(rawJson);
      } catch (error) {
        errors.push(`${relFile}: invalid fenced JSON block: ${error.message}`);
        continue;
      }
      if (
        isPlainObject(parsed) &&
        typeof parsed.tool === 'string' &&
        isPlainObject(parsed.arguments) &&
        canonicalByName.has(parsed.tool)
      ) {
        const canonicalTool = canonicalByName.get(parsed.tool);
        const validationError = validateSchemaInstance(canonicalTool.inputSchema, parsed.arguments);
        if (validationError) {
          errors.push(
            `${relFile}: JSON example for \`${parsed.tool}\` violates inputSchema (${validationError})`,
          );
        }
      }
    }
  }

  for (const toolName of canonicalByName.keys()) {
    if (!documentedTools.has(toolName)) {
      errors.push(`skills: live tool \`${toolName}\` is not documented in any shipped Skill`);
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
  const canonicalCatalog = parseJsonRequired(
    root,
    'crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json',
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
      // Check C (owner contracts): strict connector schema & docs.
      validateToolSchemas(
        tool.name,
        tool.input_schema,
        tool.output_schema,
        'mcp-owner-contracts',
        errors,
      );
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

  // 3. Enforce per-entry compatibility window, overdue deprecation, retirement, and metadata rules.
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
      } else {
        if (since && !meetsReleaseWindow(since, removal, minWindow) && !validSecurityException) {
          errors.push(
            `deprecated tool \`${name}\` has < ${minWindow}-release window (${entry.since} -> ${entry.removal_version}) without approved \`security_exception\``,
          );
        }
        // Check A: overdue/stale deprecation at or past removal_version.
        if (currentVersion && compareSemver(currentVersion, removal) >= 0 && !validSecurityException) {
          errors.push(
            `deprecated tool \`${name}\` has overdue deprecation (removal_version ${entry.removal_version} <= workspace version ${currentVersionRaw}) without approved \`security_exception\``,
          );
        }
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

  // 5. Check B & C: All-64 SSOT canonical catalog parity + strict connector schemas + example validation.
  const canonicalByName = new Map();
  if (canonicalCatalog.schema_version !== 1) {
    errors.push(
      `mcp-canonical-catalog.v1.json: unsupported schema_version ${canonicalCatalog.schema_version}`,
    );
  }
  const canonicalTools = Array.isArray(canonicalCatalog.tools) ? canonicalCatalog.tools : null;
  if (!canonicalTools) {
    errors.push('mcp-canonical-catalog.v1.json: `tools` must be an array');
  } else {
    const expectedTotal = baselineLive.size + extensionLive.size;
    if (canonicalTools.length !== expectedTotal) {
      errors.push(
        `mcp-canonical-catalog.v1.json: tool count mismatch (canonical=${canonicalTools.length}, live=${expectedTotal})`,
      );
    }
    if (
      typeof canonicalCatalog.tool_count === 'number' &&
      canonicalCatalog.tool_count !== canonicalTools.length
    ) {
      errors.push(
        `mcp-canonical-catalog.v1.json: \`tool_count\` (${canonicalCatalog.tool_count}) does not match \`tools.length\` (${canonicalTools.length})`,
      );
    }

    for (const tool of canonicalTools) {
      if (!isPlainObject(tool) || typeof tool.name !== 'string' || !tool.name.trim()) {
        errors.push('mcp-canonical-catalog.v1.json: entry has empty or missing `name`');
        continue;
      }
      if (canonicalByName.has(tool.name)) {
        errors.push(`mcp-canonical-catalog.v1.json: duplicate tool \`${tool.name}\``);
        continue;
      }
      canonicalByName.set(tool.name, tool);

      const expectedOwner = baselineLive.has(tool.name)
        ? 'baseline'
        : extensionLive.get(tool.name)?.owner;
      if (!expectedOwner) {
        errors.push(
          `mcp-canonical-catalog.v1.json: tool \`${tool.name}\` is not present in live registry`,
        );
      } else if (tool.owner !== expectedOwner) {
        errors.push(
          `mcp-canonical-catalog.v1.json: tool \`${tool.name}\` owner mismatch (canonical=\`${tool.owner}\`, live=\`${expectedOwner}\`)`,
        );
      }

      const ledgerEntry = ledgerByName.get(tool.name);
      if (!ledgerEntry) {
        errors.push(
          `mcp-canonical-catalog.v1.json: tool \`${tool.name}\` is missing from lifecycle ledger`,
        );
      } else if (ledgerEntry.status === 'retired') {
        errors.push(
          `mcp-canonical-catalog.v1.json: retired tool \`${tool.name}\` must not appear in live \`tools\``,
        );
      } else if (tool.lifecycle?.status !== ledgerEntry.status) {
        errors.push(
          `mcp-canonical-catalog.v1.json: tool \`${tool.name}\` lifecycle status mismatch (canonical=\`${tool.lifecycle?.status}\`, ledger=\`${ledgerEntry.status}\`)`,
        );
      }

      const outProps = tool.outputSchema?.properties;
      if (isPlainObject(outProps)) {
        if ('hints' in outProps) {
          errors.push(
            `canonical tool \`${tool.name}\` outputSchema leaks non-business field \`hints\``,
          );
        }
        if ('deprecation' in outProps) {
          errors.push(
            `canonical tool \`${tool.name}\` outputSchema leaks non-business field \`deprecation\``,
          );
        }
      }

      validateToolSchemas(
        tool.name,
        tool.inputSchema,
        tool.outputSchema,
        'mcp-canonical-catalog',
        errors,
      );

      if (!Array.isArray(tool.examples) || tool.examples.length === 0) {
        errors.push(`canonical tool \`${tool.name}\`: must declare at least one call example`);
      } else {
        for (let i = 0; i < tool.examples.length; i++) {
          const ex = tool.examples[i];
          if (!isPlainObject(ex) || !isPlainObject(ex.arguments)) {
            errors.push(`canonical tool \`${tool.name}\`: examples[${i}] must be an object with \`arguments\``);
            continue;
          }
          if (typeof ex.label !== 'string' || !ex.label.trim()) {
            errors.push(`canonical tool \`${tool.name}\`: examples[${i}] is missing \`label\``);
          }
          if (typeof ex.description !== 'string' || !ex.description.trim()) {
            errors.push(`canonical tool \`${tool.name}\`: examples[${i}] is missing \`description\``);
          }
          const validationError = validateSchemaInstance(tool.inputSchema, ex.arguments);
          if (validationError) {
            errors.push(
              `canonical tool \`${tool.name}\`: examples[${i}] (\`${ex.label ?? '?'}\`) violates inputSchema (${validationError})`,
            );
          }
        }
      }
    }

    for (const tool of canonicalTools) {
      if (!isPlainObject(tool) || typeof tool.name !== 'string') continue;
      if (!Array.isArray(tool.prerequisites)) {
        errors.push(`canonical tool \`${tool.name}\`: \`prerequisites\` must be an array`);
      } else {
        for (const prereq of tool.prerequisites) {
          if (typeof prereq !== 'string' || !canonicalByName.has(prereq)) {
            errors.push(
              `canonical tool \`${tool.name}\`: prerequisite \`${prereq}\` is not a known live tool`,
            );
          }
        }
      }
    }

    for (const name of baselineLive) {
      if (!canonicalByName.has(name)) {
        errors.push(`live baseline tool \`${name}\` is missing from mcp-canonical-catalog.v1.json`);
      }
    }
    for (const name of extensionLive.keys()) {
      if (!canonicalByName.has(name)) {
        errors.push(`live extension tool \`${name}\` is missing from mcp-canonical-catalog.v1.json`);
      }
    }
  }

  const canonicalRetired = Array.isArray(canonicalCatalog.retired_tools)
    ? canonicalCatalog.retired_tools
    : null;
  if (!canonicalRetired) {
    errors.push('mcp-canonical-catalog.v1.json: `retired_tools` must be an array');
  } else {
    const ledgerRetired = new Set(
      [...ledgerByName.values()]
        .filter((entry) => entry.status === 'retired')
        .map((entry) => entry.name),
    );
    const catalogRetired = new Set();
    for (const entry of canonicalRetired) {
      if (!isPlainObject(entry) || typeof entry.name !== 'string' || !entry.name.trim()) {
        errors.push('mcp-canonical-catalog.v1.json: `retired_tools` entry missing `name`');
        continue;
      }
      if (catalogRetired.has(entry.name)) {
        errors.push(
          `mcp-canonical-catalog.v1.json: duplicate retired tool \`${entry.name}\``,
        );
      }
      catalogRetired.add(entry.name);
      if (!ledgerRetired.has(entry.name)) {
        errors.push(
          `mcp-canonical-catalog.v1.json: retired tool \`${entry.name}\` is not \`retired\` in lifecycle ledger`,
        );
      }
    }
    for (const name of ledgerRetired) {
      if (!catalogRetired.has(name)) {
        errors.push(
          `retired ledger tool \`${name}\` is missing from mcp-canonical-catalog.v1.json \`retired_tools\``,
        );
      }
    }
  }

  // 6. Check D: Skills zero-drift across skills/nession/** and crates/*/skills/**.
  checkSkillsZeroDrift(root, canonicalByName, errors);

  if (errors.length > 0) {
    console.error(`mcp-compat-gate: FAILED (${errors.length} violation(s))`);
    for (const err of errors) {
      console.error(`  - ${err}`);
    }
    process.exit(1);
  }

  console.log(
    `mcp-compat-gate: PASS (version=${currentVersionRaw}, baseline=${baselineLive.size}, extension=${extensionLive.size}, canonical=${canonicalByName.size}, ledger=${ledgerByName.size})`,
  );
}

main();
