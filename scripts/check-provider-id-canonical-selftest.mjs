#!/usr/bin/env node
// Deterministic positive/negative regression fixtures for
// scripts/check-provider-id-canonical.mjs (#5886 SC-03).
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const CHECKER = path.join(SCRIPT_DIR, 'check-provider-id-canonical.mjs');

const CANONICAL_OWNER = `
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodingAgentProviderId {
    #[serde(rename = "claude", alias = "claude-code")]
    Claude,
    #[serde(rename = "codex")]
    Codex,
    #[serde(rename = "agy")]
    Agy,
}
`;

function writeFixture(root, files) {
  for (const [rel, content] of Object.entries(files)) {
    const abs = path.join(root, rel);
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    fs.writeFileSync(abs, content, 'utf8');
  }
}

function runChecker(root) {
  try {
    const stdout = execFileSync(process.execPath, [CHECKER, '--root', root], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    return { status: 0, output: stdout };
  } catch (err) {
    return {
      status: typeof err.status === 'number' ? err.status : 2,
      output: `${err.stdout ?? ''}${err.stderr ?? ''}`,
    };
  }
}

function withTempRoot(fn) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'provider-id-canonical-selftest-'));
  try {
    fn(dir);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

// Positive fixture: canonical owner + allowed non-routing identifiers + comments/tests.
withTempRoot((root) => {
  writeFixture(root, {
    'crates/nession-protocol/src/contracts/coding_agent/provider_id.rs': CANONICAL_OWNER,
    'crates/nession-claude-code/src/skill_assets.rs': `
pub const CLAUDE_SKILL_OWNER: &str = "claude-code";
pub fn pkg_name() -> &'static str { "nession-claude-code" }
pub fn npm_pkg() -> &'static str { "@anthropic-ai/claude-code" }
pub fn unit_id() -> &'static str { "claude-code.read" }
pub struct OwnerMeta {
    pub owner: &'static str,
    pub owner_id: &'static str,
}
pub fn owner_field() -> OwnerMeta {
    // Legacy spelling "claude-code" in comments is allowed.
    OwnerMeta {
        owner: "claude-code",
        owner_id: "claude-code",
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn compat_fixture_allows_legacy_literal() {
        let brace = '{';
        assert_eq!(brace, '{');
        assert_eq!("claude-code", "claude-code");
    }
}
pub fn after_cfg_test() -> &'static str { "claude" }
`,
    'crates/nession-agent/src/tests/compat.rs': `
pub fn fixture() -> &'static str { "claude-code" }
`,
    'crates/nession-server/src/worker/launcher.rs': `
pub fn canonical() -> &'static str { "claude" }
`,
  });

  const res = runChecker(root);
  assert.equal(res.status, 0, `expected positive fixture to pass, got:\n${res.output}`);
});

const negativeCases = [
  {
    name: 'hardcoded "claude-code" return in activity provider',
    files: {
      'crates/nession-protocol/src/contracts/coding_agent/provider_id.rs': CANONICAL_OWNER,
      'crates/nession-agent/src/session/activity/claude.rs': `
pub fn id() -> &'static str { "claude-code" }
`,
    },
    expectedRule: 'no-hardcoded-claude-code-routing-literal',
  },
  {
    name: 'hardcoded "claude-code" in JSON schema enum array',
    files: {
      'crates/nession-protocol/src/contracts/coding_agent/provider_id.rs': CANONICAL_OWNER,
      'crates/nession-agent/src/timer/session_executor.rs': `
pub fn schema() -> Vec<&'static str> {
    vec!["claude-code", "codex", "agy"]
}
`,
    },
    expectedRule: 'no-hardcoded-claude-code-routing-literal',
  },
  {
    name: 'hardcoded byte literal b"claude-code" in timer contract',
    files: {
      'crates/nession-protocol/src/contracts/coding_agent/provider_id.rs': CANONICAL_OWNER,
      'crates/nession-protocol/src/contracts/timer/v1.rs': `
pub const fn check(s: &str) -> bool {
    matches!(s.as_bytes(), b"claude-code")
}
`,
    },
    expectedRule: 'no-hardcoded-claude-code-routing-literal',
  },
  {
    name: 'hardcoded serde rename "claude-code" outside canonical owner',
    files: {
      'crates/nession-protocol/src/contracts/coding_agent/provider_id.rs': CANONICAL_OWNER,
      'crates/nession-protocol/src/contracts/worker/v1.rs': `
#[derive(serde::Deserialize)]
pub struct LegacyInput {
    #[serde(rename = "claude-code")]
    pub legacy: bool,
}
`,
    },
    expectedRule: 'no-hardcoded-claude-code-routing-literal',
  },
  {
    name: 'competing WorkerProviderId enum',
    files: {
      'crates/nession-protocol/src/contracts/coding_agent/provider_id.rs': CANONICAL_OWNER,
      'crates/nession-protocol/src/contracts/worker/v1.rs': `
pub enum WorkerProviderId {
    ClaudeCode,
    Codex,
    Agy,
}
`,
    },
    expectedRule: 'no-competing-provider-id-enum',
  },
  {
    name: 'competing LocalAgentKind enum without ProviderId suffix',
    files: {
      'crates/nession-protocol/src/contracts/coding_agent/provider_id.rs': CANONICAL_OWNER,
      'crates/nession-agent/src/local.rs': `
enum LocalAgentKind {
    Claude,
    Codex,
    Agy,
}
`,
    },
    expectedRule: 'no-competing-provider-id-enum',
  },
  {
    name: 'violation placed AFTER an inline #[cfg(test)] block',
    files: {
      'crates/nession-protocol/src/contracts/coding_agent/provider_id.rs': CANONICAL_OWNER,
      'crates/nession-agent/src/session/events.rs': `
#[cfg(test)]
mod tests {
    fn ok() { let _ = "claude-code"; }
}
pub fn leaked() -> &'static str { "claude-code" }
`,
    },
    expectedRule: 'no-hardcoded-claude-code-routing-literal',
  },
  {
    name: 'missing canonical owner file',
    files: {
      'crates/nession-agent/src/ok.rs': `pub fn ok() -> &'static str { "claude" }\n`,
    },
    expectedRule: 'canonical-owner-integrity',
  },
];

for (const tc of negativeCases) {
  withTempRoot((root) => {
    writeFixture(root, tc.files);
    const res = runChecker(root);
    assert.equal(
      res.status,
      1,
      `expected negative case "${tc.name}" to exit 1, got ${res.status}:\n${res.output}`
    );
    assert.ok(
      res.output.includes(tc.expectedRule),
      `expected rule "${tc.expectedRule}" for "${tc.name}", got:\n${res.output}`
    );
  });
}

console.log(
  `provider-id-canonical-selftest: PASS (1 positive + ${negativeCases.length} negative fixtures verified)`
);
