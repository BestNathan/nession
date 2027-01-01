#!/usr/bin/env node
// Deterministic positive/negative selftest for scripts/cross-boundary-handshake-gate.mjs (#5887).

import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const GATE_SCRIPT = path.join(SCRIPT_DIR, 'cross-boundary-handshake-gate.mjs');

function runGate(root) {
  try {
    const stdout = execFileSync(process.execPath, [GATE_SCRIPT, '--root', root], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    return { status: 0, output: stdout };
  } catch (error) {
    return {
      status: typeof error.status === 'number' ? error.status : 2,
      output: `${error.stdout ?? ''}${error.stderr ?? ''}`,
    };
  }
}

function writeFile(root, relPath, content) {
  const abs = path.join(root, relPath);
  fs.mkdirSync(path.dirname(abs), { recursive: true });
  fs.writeFileSync(abs, content, 'utf8');
}

function makeBaseFixture() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-handshake-gate-'));
  writeFile(root, 'Cargo.toml', '[workspace.package]\nversion = "1.10.0"\nedition = "2021"\n');
  writeFile(root, 'web/package.json', JSON.stringify({ name: 'nession-web', version: '1.10.0' }, null, 2));
  writeFile(root, 'extensions/chrome/manifest.json', JSON.stringify({ manifest_version: 3, name: 'Nession' }, null, 2));
  writeFile(root, 'extensions/chrome/package.json', JSON.stringify({ name: '@nession/chrome-extension', version: '1.10.0' }, null, 2));
  writeFile(
    root,
    'extensions/chrome/build.mjs',
    `const webPkg = JSON.parse(readFileSync("../../web/package.json"));
const define = { __NESSION_EXTENSION_VERSION__: extensionVersion, __NESSION_COMPATIBLE_VERSION__: compatibleNession };
const out = { ...manifest, version: extensionVersion };
`,
  );
  writeFile(root, 'extensions/chrome/src/messages.ts', 'export const BRIDGE_PROTOCOL_VERSION = 2;\n');
  writeFile(
    root,
    'extensions/chrome/src/background.ts',
    `function evaluateCompatibility(reply: Record<string, unknown>, requireExplicit: boolean): CompatibilityStatus {
  if (reply.compatible === false) return "upgrade_required";
  if (agentBridgeProtocolVersion !== BRIDGE_PROTOCOL_VERSION) return "upgrade_required";
  if (agentVersion !== COMPATIBLE_NESSION) return "upgrade_required";
  if (requireExplicit) return "upgrade_required";
  return "compatible";
}
const attach = { supports_extension_reload: true };
const inventory = { supports_extension_reload: true };
function runCommand() {
  if (compatibility === "upgrade_required") return "chrome_extension_upgrade_required";
}
`,
  );
  writeFile(root, 'extensions/chrome/src/native.ts', 'if (record.type === "reload_extension") { onReload?.(record); }\n');
  writeFile(
    root,
    'crates/nession-chrome/src/auth.rs',
    `pub const BRIDGE_PROTOCOL_VERSION: u32 = 2;
impl ExternalRemoteControlCapabilities {
  pub fn is_protocol_compatible(&self) -> bool {
    self.bridge_protocol_version == Some(BRIDGE_PROTOCOL_VERSION)
      && self.compatible_nession.as_deref() == Some(self.expected_agent_version())
  }
  pub fn readiness(&self, connected: bool, paired: bool) -> ChromeRemoteReadiness {
    if !self.is_protocol_compatible() {
      return ChromeRemoteReadiness::UpgradeRequired;
    }
    ChromeRemoteReadiness::Ready
  }
}
`,
  );
  writeFile(
    root,
    'crates/nession-chrome-bridge/src/local.rs',
    `enum Request {
  Attach {
    #[serde(default)]
    supports_extension_reload: bool,
  },
  Inventory {
    #[serde(default)]
    supports_extension_reload: Option<bool>,
  },
}
`,
  );
  writeFile(
    root,
    'crates/nession-chrome-bridge/src/endpoint.rs',
    `match request {
  Request::ReloadExtensions { .. } => {
    for live in auth.active.values() {
      if !live.supports_extension_reload {
        unsupported_profiles += 1;
        continue;
      }
      if live.reload_tx.try_send(notice).is_ok() {
        notified_profiles += 1;
      }
    }
  }
}
`,
  );
  writeFile(root, 'crates/nession-cli/src/args.rs', '#[command(version = env!("CARGO_PKG_VERSION"))]\n');
  writeFile(root, 'crates/nession-cli/src/main.rs', 'println!("nession {}", env!("CARGO_PKG_VERSION"));\n');
  writeFile(
    root,
    'crates/nession-cli/src/commands/chrome/managed/mod.rs',
    `pub(super) async fn compatible(version: &str) -> Result<()> {
  ensure!(version == env!("CARGO_PKG_VERSION"));
  ensure!(running == version);
  ensure!(agent.identity.release_version.as_deref() == Some(version));
  Ok(())
}
`,
  );
  writeFile(
    root,
    'crates/nession-mcp/src/protocol.rs',
    `pub const MODERN_PROTOCOL_VERSION: &str = "2026-07-28";
pub const LEGACY_PROTOCOL_VERSION: &str = "2025-03-26";
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &[MODERN_PROTOCOL_VERSION, LEGACY_PROTOCOL_VERSION];
`,
  );
  writeFile(
    root,
    'crates/nession-mcp/src/service.rs',
    `impl ServerHandler for RegistryServer {
  fn get_info(&self) -> ServerConfig {
    ServerConfig::new(capabilities)
      .with_server_info(Implementation::new(protocol::SERVER_NAME, env!("CARGO_PKG_VERSION")))
  }
  async fn initialize(&self, req: Init) -> Result<InitResult, McpError> {
    let mut result = self.negotiate_initialize(&req)?;
    if !serves_knowledge(Some(&result.protocol_version)) {
      result.capabilities.resources = None;
      result.capabilities.extensions = None;
    }
    Ok(result)
  }
  fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
    Cow::Owned(vec![ProtocolVersion::V_2026_07_28, ProtocolVersion::V_2025_03_26])
  }
}
`,
  );
  writeFile(
    root,
    'crates/nession-mcp/src/remote.rs',
    `async fn create_project_session(&self) -> Result<(), ToolError> {
  let info = connection.get_server_info().await?;
  let supported = nession_protocol::resolve(id, ScopedSessionCreate::VERSIONS, manifest).is_ok();
  if !supported {
    return Err(ToolError::unsupported("tool_contract_incompatible", "upgrade"));
  }
  Ok(())
}
`,
  );
  writeFile(
    root,
    'crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json',
    JSON.stringify({ workspace_version: '1.10.0', protocol_versions: ['2026-07-28', '2025-03-26'] }, null, 2),
  );
  return root;
}

function withFixture(fn) {
  const root = makeBaseFixture();
  try {
    fn(root);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}

let passed = 0;
function caseTest(name, fn) {
  withFixture(fn);
  passed++;
  console.log(`  ok - ${name}`);
}

// Positive fixture
caseTest('compliant cross-boundary handshake passes', (root) => {
  const res = runGate(root);
  assert.equal(res.status, 0, res.output);
  assert.match(res.output, /PASS/);
});

// Negative 1: hardcoded 0.1.0 in extensions/chrome/manifest.json
caseTest('placeholder 0.1.0 in Chrome manifest.json fails closed', (root) => {
  writeFile(root, 'extensions/chrome/manifest.json', JSON.stringify({ manifest_version: 3, name: 'Nession', version: '0.1.0' }, null, 2));
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /manifest\.json.*0\.1\.0/);
});

// Negative 2: placeholder 0.1.0 in extensions/chrome/package.json
caseTest('placeholder 0.1.0 in Chrome package.json fails closed', (root) => {
  writeFile(root, 'extensions/chrome/package.json', JSON.stringify({ name: '@nession/chrome-extension', version: '0.1.0' }, null, 2));
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /package\.json.*0\.1\.0/);
});

// Negative 3: BRIDGE_PROTOCOL_VERSION mismatch
caseTest('BRIDGE_PROTOCOL_VERSION drift fails closed', (root) => {
  writeFile(root, 'extensions/chrome/src/messages.ts', 'export const BRIDGE_PROTOCOL_VERSION = 3;\n');
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /BRIDGE_PROTOCOL_VERSION drift/);
});

// Negative 4: Rust readiness() skips UpgradeRequired guard
caseTest('missing UpgradeRequired guard in Rust readiness() fails closed', (root) => {
  writeFile(
    root,
    'crates/nession-chrome/src/auth.rs',
    `pub const BRIDGE_PROTOCOL_VERSION: u32 = 2;
impl ExternalRemoteControlCapabilities {
  pub fn is_protocol_compatible(&self) -> bool {
    self.bridge_protocol_version == Some(BRIDGE_PROTOCOL_VERSION)
      && self.compatible_nession.as_deref() == Some(self.expected_agent_version())
  }
  pub fn readiness(&self, connected: bool, paired: bool) -> ChromeRemoteReadiness {
    ChromeRemoteReadiness::Ready
  }
}
`,
  );
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /readiness\(\) must fail closed/);
});

// Negative 5: Chrome extension evaluateCompatibility drops upgrade_required
caseTest('missing upgrade_required branch in evaluateCompatibility fails closed', (root) => {
  const file = path.join(root, 'extensions/chrome/src/background.ts');
  fs.writeFileSync(file, fs.readFileSync(file, 'utf8').replace('if (requireExplicit) return "upgrade_required";', 'return "compatible";'), 'utf8');
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /evaluateCompatibility\(\) missing fail-closed guard/);
});

// Negative 6: bridge endpoint removes supports_extension_reload push gate
caseTest('ungated reload_extension push frame fails closed', (root) => {
  writeFile(
    root,
    'crates/nession-chrome-bridge/src/endpoint.rs',
    `match request {
  Request::ReloadExtensions { .. } => {
    for live in auth.active.values() {
      if live.reload_tx.try_send(notice).is_ok() {
        notified_profiles += 1;
      }
      unsupported_profiles += 1;
    }
  }
}
`,
  );
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /must gate reload_tx\.try_send behind if !live\.supports_extension_reload/);
});

// Negative 7: CLI compatible() loses CARGO_PKG_VERSION check
caseTest('CLI compatible() dropping CARGO_PKG_VERSION check fails closed', (root) => {
  writeFile(
    root,
    'crates/nession-cli/src/commands/chrome/managed/mod.rs',
    `pub(super) async fn compatible(version: &str) -> Result<()> {
  ensure!(version == "0.1.0");
  ensure!(running == version);
  ensure!(agent.identity.release_version.as_deref() == Some(version));
  Ok(())
}
`,
  );
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /compatible\(\) missing fail-closed check/);
});

// Negative 8: MCP service.rs drops legacy era capability trim & remote.rs drops negotiation
caseTest('MCP era gate and negotiation checks fail closed', (root) => {
  const svcPath = path.join(root, 'crates/nession-mcp/src/service.rs');
  fs.writeFileSync(svcPath, fs.readFileSync(svcPath, 'utf8').replace('result.capabilities.extensions = None;', ''), 'utf8');
  const remPath = path.join(root, 'crates/nession-mcp/src/remote.rs');
  fs.writeFileSync(remPath, fs.readFileSync(remPath, 'utf8').replace('tool_contract_incompatible', 'ignored'), 'utf8');
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /capabilities\.extensions = None/);
  assert.match(res.output, /tool_contract_incompatible/);
});

// Negative 9: MCP catalog workspace_version drift
caseTest('MCP canonical catalog workspace_version drift fails closed', (root) => {
  writeFile(
    root,
    'crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json',
    JSON.stringify({ workspace_version: '1.9.0', protocol_versions: ['2026-07-28', '2025-03-26'] }, null, 2),
  );
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /workspace_version=1\.9\.0 != Cargo\.toml=1\.10\.0/);
});

// Error fixture: missing Cargo.toml exits 2
caseTest('missing Cargo.toml exits with ERROR (2)', (root) => {
  fs.rmSync(path.join(root, 'Cargo.toml'));
  const res = runGate(root);
  assert.equal(res.status, 2, res.output);
  assert.match(res.output, /ERROR: cannot read/);
});

console.log(`cross-boundary-handshake-contract-selftest: PASS (${passed} fixtures)`);
