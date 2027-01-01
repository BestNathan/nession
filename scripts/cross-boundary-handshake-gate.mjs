#!/usr/bin/env node
// Deterministic Cross-Boundary Handshake & Capability-Negotiation Gate (#5887).
//
// Enforces across Chrome extension <-> nession-chrome-bridge, CLI, and MCP:
//   1. Single-source release versions; no hardcoded "0.1.0" placeholders.
//   2. Single-source protocol version constants across binary boundaries.
//   3. Explicit fail-closed mismatch handling (upgrade_required / refuse, never silent ready).
//   4. Capability-gated optional push frames and era-scoped capabilities.
//
// Exit codes (fail closed):
//   0 = PASS
//   1 = FAIL (invariant violation)
//   2 = ERROR (missing/unreadable/malformed required input or bad arguments)

import fs from 'node:fs';
import path from 'node:path';

const SEMVER_RE = /^(\d+)\.(\d+)\.(\d+)(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;
const PLACEHOLDER_VERSION = '0.1.0';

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

function extractCargoWorkspaceVersion(cargoToml) {
  const section = /\[workspace\.package\]([\s\S]*?)(?:\n\[|$)/.exec(cargoToml);
  if (!section) return null;
  const ver = /^version\s*=\s*"([^"]+)"/m.exec(section[1]);
  return ver ? ver[1] : null;
}

function toMv3Version(raw) {
  const m = SEMVER_RE.exec(String(raw ?? '').trim());
  if (!m) return null;
  return `${Number(m[1])}.${Number(m[2])}.${Number(m[3])}`;
}

function extractFunctionBody(src, headerRegex) {
  const match = headerRegex.exec(src);
  if (!match) return null;
  const braceStart = src.indexOf('{', match.index + match[0].length - 1);
  if (braceStart === -1) return null;
  let depth = 0;
  for (let i = braceStart; i < src.length; i++) {
    const ch = src[i];
    if (ch === '{') depth++;
    else if (ch === '}') {
      depth--;
      if (depth === 0) return src.slice(braceStart, i + 1);
    }
  }
  return null;
}

function main() {
  const { root } = parseArgs(process.argv.slice(2));
  const errors = [];

  // Load all required boundary files up front so missing inputs exit 2 (fail closed).
  const cargoToml = readRequired(root, 'Cargo.toml');
  const webPkg = parseJsonRequired(root, 'web/package.json');
  const chromeManifest = parseJsonRequired(root, 'extensions/chrome/manifest.json');
  const chromePkg = parseJsonRequired(root, 'extensions/chrome/package.json');
  const chromeBuild = readRequired(root, 'extensions/chrome/build.mjs');
  const chromeMessages = readRequired(root, 'extensions/chrome/src/messages.ts');
  const chromeBackground = readRequired(root, 'extensions/chrome/src/background.ts');
  const chromeNative = readRequired(root, 'extensions/chrome/src/native.ts');
  const chromeAuthRs = readRequired(root, 'crates/nession-chrome/src/auth.rs');
  const bridgeEndpointRs = readRequired(root, 'crates/nession-chrome-bridge/src/endpoint.rs');
  const bridgeLocalRs = readRequired(root, 'crates/nession-chrome-bridge/src/local.rs');
  const cliArgsRs = readRequired(root, 'crates/nession-cli/src/args.rs');
  const cliMainRs = readRequired(root, 'crates/nession-cli/src/main.rs');
  const cliChromeManagedRs = readRequired(root, 'crates/nession-cli/src/commands/chrome/managed/mod.rs');
  const mcpProtocolRs = readRequired(root, 'crates/nession-mcp/src/protocol.rs');
  const mcpServiceRs = readRequired(root, 'crates/nession-mcp/src/service.rs');
  const mcpRemoteRs = readRequired(root, 'crates/nession-mcp/src/remote.rs');
  const mcpCatalog = parseJsonRequired(root, 'crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json');

  // 1. Single-source workspace version & zero 0.1.0 placeholders
  const rustVer = extractCargoWorkspaceVersion(cargoToml);
  const webVer = typeof webPkg?.version === 'string' ? webPkg.version : null;

  if (!rustVer || !SEMVER_RE.test(rustVer)) {
    errors.push('Cargo.toml: missing or invalid [workspace.package].version');
  } else if (rustVer === PLACEHOLDER_VERSION) {
    errors.push(`Cargo.toml: [workspace.package].version must not be placeholder "${PLACEHOLDER_VERSION}"`);
  }

  if (!webVer || !SEMVER_RE.test(webVer)) {
    errors.push('web/package.json: missing or invalid version');
  } else if (webVer === PLACEHOLDER_VERSION) {
    errors.push(`web/package.json: version must not be placeholder "${PLACEHOLDER_VERSION}"`);
  }

  if (rustVer && webVer && rustVer !== webVer) {
    errors.push(`version drift: Cargo.toml=${rustVer} != web/package.json=${webVer}`);
  }

  const expectedMv3 = rustVer ? toMv3Version(rustVer) : null;
  if (Object.hasOwn(chromeManifest, 'version')) {
    if (chromeManifest.version === PLACEHOLDER_VERSION) {
      errors.push(`extensions/chrome/manifest.json: hardcoded placeholder version "${PLACEHOLDER_VERSION}" is forbidden`);
    } else if (expectedMv3 && chromeManifest.version !== expectedMv3) {
      errors.push(`extensions/chrome/manifest.json: version "${chromeManifest.version}" drifts from MV3 workspace version "${expectedMv3}"`);
    }
  }

  if (typeof chromePkg?.version !== 'string' || !SEMVER_RE.test(chromePkg.version)) {
    errors.push('extensions/chrome/package.json: missing or invalid version');
  } else if (chromePkg.version === PLACEHOLDER_VERSION) {
    errors.push(`extensions/chrome/package.json: placeholder version "${PLACEHOLDER_VERSION}" is forbidden`);
  }

  if (chromeBuild.includes(`"${PLACEHOLDER_VERSION}"`) || chromeBuild.includes(`'${PLACEHOLDER_VERSION}'`)) {
    errors.push(`extensions/chrome/build.mjs: hardcoded placeholder version "${PLACEHOLDER_VERSION}" is forbidden`);
  }
  for (const snippet of [
    '../../web/package.json',
    '__NESSION_EXTENSION_VERSION__',
    '__NESSION_COMPATIBLE_VERSION__',
    'version: extensionVersion',
  ]) {
    if (!chromeBuild.includes(snippet)) {
      errors.push(`extensions/chrome/build.mjs: missing single-source version wiring "${snippet}"`);
    }
  }

  if (!cliArgsRs.includes('version = env!("CARGO_PKG_VERSION")')) {
    errors.push('crates/nession-cli/src/args.rs: CLI version must come from env!("CARGO_PKG_VERSION")');
  }
  if (!cliMainRs.includes('env!("CARGO_PKG_VERSION")')) {
    errors.push('crates/nession-cli/src/main.rs: CLI version banner must come from env!("CARGO_PKG_VERSION")');
  }
  if (cliArgsRs.includes(`"${PLACEHOLDER_VERSION}"`) || cliMainRs.includes(`"${PLACEHOLDER_VERSION}"`)) {
    errors.push(`crates/nession-cli/src/{args,main}.rs: hardcoded placeholder version "${PLACEHOLDER_VERSION}" is forbidden`);
  }

  if (!/Implementation::new\(\s*protocol::SERVER_NAME,\s*env!\("CARGO_PKG_VERSION"\),?\s*\)/.test(mcpServiceRs)) {
    errors.push('crates/nession-mcp/src/service.rs: Implementation::new must report env!("CARGO_PKG_VERSION")');
  }
  if (mcpCatalog?.workspace_version === PLACEHOLDER_VERSION) {
    errors.push(`crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json: placeholder workspace_version "${PLACEHOLDER_VERSION}" is forbidden`);
  } else if (rustVer && mcpCatalog?.workspace_version !== rustVer) {
    errors.push(`crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json: workspace_version=${mcpCatalog?.workspace_version} != Cargo.toml=${rustVer}`);
  }

  // 2. Single-source protocol version constants across boundaries
  const tsProtoMatch = /export\s+const\s+BRIDGE_PROTOCOL_VERSION\s*=\s*(\d+)\s*;/.exec(chromeMessages);
  const rsProtoMatch = /pub\s+const\s+BRIDGE_PROTOCOL_VERSION\s*:\s*u32\s*=\s*(\d+)\s*;/.exec(chromeAuthRs);
  if (!tsProtoMatch) {
    errors.push('extensions/chrome/src/messages.ts: missing export const BRIDGE_PROTOCOL_VERSION = <N>;');
  }
  if (!rsProtoMatch) {
    errors.push('crates/nession-chrome/src/auth.rs: missing pub const BRIDGE_PROTOCOL_VERSION: u32 = <N>;');
  }
  if (tsProtoMatch && rsProtoMatch) {
    const tsProto = Number(tsProtoMatch[1]);
    const rsProto = Number(rsProtoMatch[1]);
    if (tsProto !== rsProto) {
      errors.push(`BRIDGE_PROTOCOL_VERSION drift: extensions/chrome/src/messages.ts=${tsProto} != crates/nession-chrome/src/auth.rs=${rsProto}`);
    } else if (tsProto < 2) {
      errors.push(`BRIDGE_PROTOCOL_VERSION must be >= 2 (got ${tsProto})`);
    }
  }

  const modernMatch = /pub\s+const\s+MODERN_PROTOCOL_VERSION\s*:\s*&str\s*=\s*"([^"]+)"\s*;/.exec(mcpProtocolRs);
  const legacyMatch = /pub\s+const\s+LEGACY_PROTOCOL_VERSION\s*:\s*&str\s*=\s*"([^"]+)"\s*;/.exec(mcpProtocolRs);
  if (!modernMatch || !legacyMatch) {
    errors.push('crates/nession-mcp/src/protocol.rs: missing MODERN_PROTOCOL_VERSION or LEGACY_PROTOCOL_VERSION');
  } else {
    const expectedMcpVersions = [modernMatch[1], legacyMatch[1]];
    if (!/SUPPORTED_PROTOCOL_VERSIONS:\s*&\[&str\]\s*=\s*&\[\s*MODERN_PROTOCOL_VERSION\s*,\s*LEGACY_PROTOCOL_VERSION\s*\]/.test(mcpProtocolRs)) {
      errors.push('crates/nession-mcp/src/protocol.rs: SUPPORTED_PROTOCOL_VERSIONS must reference MODERN_PROTOCOL_VERSION and LEGACY_PROTOCOL_VERSION');
    }
    for (const ver of expectedMcpVersions) {
      const enumVariant = `ProtocolVersion::V_${ver.replaceAll('-', '_')}`;
      if (!mcpServiceRs.includes(enumVariant)) {
        errors.push(`crates/nession-mcp/src/service.rs: supported_protocol_versions() missing ${enumVariant}`);
      }
    }
    if (
      !Array.isArray(mcpCatalog?.protocol_versions) ||
      mcpCatalog.protocol_versions.length !== expectedMcpVersions.length ||
      expectedMcpVersions.some((v, idx) => mcpCatalog.protocol_versions[idx] !== v)
    ) {
      errors.push(`crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json: protocol_versions drifts from [${expectedMcpVersions.join(', ')}]`);
    }
  }

  // 3. Explicit fail-closed mismatch handling (never silent ready)
  const isCompatBody = extractFunctionBody(chromeAuthRs, /pub\s+fn\s+is_protocol_compatible\s*\([^)]*\)\s*->\s*bool\s*\{/);
  if (!isCompatBody) {
    errors.push('crates/nession-chrome/src/auth.rs: missing is_protocol_compatible()');
  } else {
    if (!isCompatBody.includes('bridge_protocol_version == Some(BRIDGE_PROTOCOL_VERSION)')) {
      errors.push('crates/nession-chrome/src/auth.rs: is_protocol_compatible() must require exact BRIDGE_PROTOCOL_VERSION match');
    }
    if (!isCompatBody.includes('compatible_nession.as_deref() == Some(self.expected_agent_version())')) {
      errors.push('crates/nession-chrome/src/auth.rs: is_protocol_compatible() must require exact compatible_nession match');
    }
  }

  const readinessBody = extractFunctionBody(chromeAuthRs, /pub\s+fn\s+readiness\s*\([^)]*\)\s*->\s*ChromeRemoteReadiness\s*\{/);
  if (!readinessBody) {
    errors.push('crates/nession-chrome/src/auth.rs: missing readiness()');
  } else {
    const compatGuardIdx = readinessBody.indexOf('!self.is_protocol_compatible()');
    const upgradeIdx = compatGuardIdx >= 0 ? readinessBody.indexOf('ChromeRemoteReadiness::UpgradeRequired', compatGuardIdx) : -1;
    const readyIdx = readinessBody.indexOf('ChromeRemoteReadiness::Ready');
    if (compatGuardIdx === -1 || upgradeIdx === -1) {
      errors.push('crates/nession-chrome/src/auth.rs: readiness() must fail closed with ChromeRemoteReadiness::UpgradeRequired when !self.is_protocol_compatible()');
    } else if (readyIdx !== -1 && upgradeIdx > readyIdx) {
      errors.push('crates/nession-chrome/src/auth.rs: UpgradeRequired guard must run before returning ChromeRemoteReadiness::Ready');
    }
  }

  const evalCompatBody = extractFunctionBody(chromeBackground, /function\s+evaluateCompatibility\s*\([^)]*\)\s*:\s*CompatibilityStatus\s*\{/);
  if (!evalCompatBody) {
    errors.push('extensions/chrome/src/background.ts: missing evaluateCompatibility()');
  } else {
    for (const check of [
      'reply.compatible === false',
      'agentBridgeProtocolVersion !== BRIDGE_PROTOCOL_VERSION',
      'agentVersion !== COMPATIBLE_NESSION',
      'if (requireExplicit) return "upgrade_required"',
    ]) {
      if (!evalCompatBody.includes(check)) {
        errors.push(`extensions/chrome/src/background.ts: evaluateCompatibility() missing fail-closed guard "${check}"`);
      }
    }
  }
  if (!chromeBackground.includes('if (compatibility === "upgrade_required")') || !chromeBackground.includes('chrome_extension_upgrade_required')) {
    errors.push('extensions/chrome/src/background.ts: must refuse commands with chrome_extension_upgrade_required when compatibility === "upgrade_required"');
  }

  const cliCompatBody = extractFunctionBody(cliChromeManagedRs, /pub\(super\)\s+async\s+fn\s+compatible\s*\([^)]*\)[^{]*\{/);
  if (!cliCompatBody) {
    errors.push('crates/nession-cli/src/commands/chrome/managed/mod.rs: missing compatible()');
  } else {
    for (const snippet of [
      'version == env!("CARGO_PKG_VERSION")',
      'running == version',
      'agent.identity.release_version.as_deref() == Some(version)',
    ]) {
      if (!cliCompatBody.includes(snippet)) {
        errors.push(`crates/nession-cli/src/commands/chrome/managed/mod.rs: compatible() missing fail-closed check "${snippet}"`);
      }
    }
  }
  if (cliChromeManagedRs.includes(`"${PLACEHOLDER_VERSION}"`)) {
    errors.push(`crates/nession-cli/src/commands/chrome/managed/mod.rs: hardcoded placeholder version "${PLACEHOLDER_VERSION}" is forbidden`);
  }

  const mcpCreateBody = extractFunctionBody(mcpRemoteRs, /async\s+fn\s+create_project_session\s*\([^)]*\)[^{]*\{/);
  if (!mcpCreateBody) {
    errors.push('crates/nession-mcp/src/remote.rs: missing create_project_session()');
  } else {
    for (const snippet of [
      'get_server_info()',
      'nession_protocol::resolve(',
      'ScopedSessionCreate::VERSIONS',
      'tool_contract_incompatible',
    ]) {
      if (!mcpCreateBody.includes(snippet)) {
        errors.push(`crates/nession-mcp/src/remote.rs: create_project_session() missing fail-closed negotiation check "${snippet}"`);
      }
    }
  }

  // 4. Capability-gated optional push frames & era-scoped capabilities
  if (!/supports_extension_reload\s*:\s*bool/.test(bridgeLocalRs) || !/supports_extension_reload\s*:\s*Option<bool>/.test(bridgeLocalRs)) {
    errors.push('crates/nession-chrome-bridge/src/local.rs: Attach/Inventory must declare supports_extension_reload capability field');
  }
  if (!/#\[serde\(default\)\]\s*supports_extension_reload\s*:\s*bool/.test(bridgeLocalRs)) {
    errors.push('crates/nession-chrome-bridge/src/local.rs: Attach.supports_extension_reload must default false via #[serde(default)] for legacy extensions');
  }

  const reloadBody = extractFunctionBody(bridgeEndpointRs, /Request::ReloadExtensions\s*\{[^}]*\}\s*(?:if\s+[^{]+)?=>\s*\{/);
  if (!reloadBody) {
    errors.push('crates/nession-chrome-bridge/src/endpoint.rs: missing Request::ReloadExtensions handler');
  } else {
    const gateIdx = reloadBody.indexOf('if !live.supports_extension_reload');
    const sendIdx = reloadBody.indexOf('reload_tx.try_send');
    if (gateIdx === -1 || sendIdx === -1 || gateIdx > sendIdx) {
      errors.push('crates/nession-chrome-bridge/src/endpoint.rs: Request::ReloadExtensions must gate reload_tx.try_send behind if !live.supports_extension_reload');
    }
    if (!reloadBody.includes('unsupported_profiles += 1')) {
      errors.push('crates/nession-chrome-bridge/src/endpoint.rs: Request::ReloadExtensions must count unsupported legacy profiles instead of pushing');
    }
  }

  const reloadAdvertCount = (chromeBackground.match(/supports_extension_reload\s*:\s*true/g) ?? []).length;
  if (reloadAdvertCount < 2) {
    errors.push(`extensions/chrome/src/background.ts: must advertise supports_extension_reload: true on both attach and inventory (found ${reloadAdvertCount})`);
  }
  if (!chromeNative.includes('record.type === "reload_extension"')) {
    errors.push('extensions/chrome/src/native.ts: must explicitly dispatch reload_extension push frames');
  }

  const mcpInitBody = extractFunctionBody(mcpServiceRs, /async\s+fn\s+initialize\s*\([^)]*\)[^{]*\{/);
  if (!mcpInitBody) {
    errors.push('crates/nession-mcp/src/service.rs: missing initialize()');
  } else {
    for (const snippet of [
      'if !serves_knowledge(Some(&result.protocol_version))',
      'result.capabilities.resources = None',
      'result.capabilities.extensions = None',
    ]) {
      if (!mcpInitBody.includes(snippet)) {
        errors.push(`crates/nession-mcp/src/service.rs: initialize() missing era capability gate "${snippet}"`);
      }
    }
  }

  if (errors.length === 0) {
    console.log(
      `cross-boundary-handshake-contract: PASS (version=${rustVer}, bridge_protocol=${tsProtoMatch[1]}, mcp_protocols=[${modernMatch[1]}, ${legacyMatch[1]}])`,
    );
    return;
  }

  console.error(`cross-boundary-handshake-contract: FAIL (${errors.length} violation(s))`);
  for (const err of errors) {
    console.error(`  - ${err}`);
  }
  console.error('Owner: scripts/cross-boundary-handshake-gate.mjs + extensions/chrome + crates/nession-chrome-bridge + crates/nession-cli + crates/nession-mcp');
  console.error('Repair: derive versions from Cargo.toml/web/package.json, keep protocol constants synchronized, fail closed on mismatch, and gate push frames on explicit capability advertisement.');
  process.exit(1);
}

main();
