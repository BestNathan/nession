#!/usr/bin/env node
// Deterministic positive and negative fixture selftest for scripts/mcp-compat-gate.mjs (#5677).

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const GATE_SCRIPT = path.join(SCRIPT_DIR, 'mcp-compat-gate.mjs');

function makeFixture({
  workspaceVersion = '1.6.0',
  baselineNames = ['nession_alpha', 'nession_alpha_old'],
  extensionTools = [
    {
      name: 'nession_ext_read',
      provider: 'ext',
      description: 'Read extension resource.',
      input_schema: { type: 'object', properties: { agent_id: { type: 'string' } } },
      output_schema: { type: 'object', properties: { state: { type: 'string' } } },
    },
  ],
  lifecycleTools = [
    { name: 'nession_alpha', owner: 'baseline', status: 'active', since: '1.0.0' },
    {
      name: 'nession_alpha_old',
      owner: 'baseline',
      status: 'deprecated',
      replacement: 'nession_alpha',
      since: '1.6.0',
      removal_version: '1.8.0',
      action: 'refresh_tools_and_migrate',
      message: 'Use nession_alpha.',
    },
    {
      name: 'nession_alpha_ancient',
      owner: 'baseline',
      status: 'retired',
      replacement: 'nession_alpha',
      since: '1.0.0',
      removal_version: '1.2.0',
      action: 'refresh_tools_and_migrate',
      message: 'Retired after 2 releases.',
    },
    {
      name: 'nession_alpha_sec_retired',
      owner: 'baseline',
      status: 'retired',
      replacement: 'nession_alpha',
      since: '1.6.0',
      removal_version: '1.6.0',
      action: 'refresh_tools_and_migrate',
      message: 'Retired under approved security exception.',
      security_exception: 'https://github.com/BestNathan/nession/issues/5546',
    },
    { name: 'nession_ext_read', owner: 'ext', status: 'active', since: '1.0.0' },
  ],
  toolRs = 'pub fn definition() { notice.format_description(self.description()); }\n',
  hintsRs = [
    'pub struct ProtocolHint {',
    '    pub kind: ProtocolHintKind,',
    '    pub removal_version: Option<String>,',
    '}',
    'pub struct DeprecationNotice {',
    '    pub deprecated: bool,',
    '    pub removal_version: String,',
    '}',
  ].join('\n'),
  outputStruct = 'pub struct AlphaOutput {\n    pub ok: bool,\n}\n',
} = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mcp-compat-gate-'));
  const write = (rel, content) => {
    const abs = path.join(dir, rel);
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    fs.writeFileSync(abs, content);
  };
  write('Cargo.toml', `[workspace.package]\nversion = "${workspaceVersion}"\n`);
  write(
    'crates/nession-mcp/src/tools/mod.rs',
    `pub const TOOL_NAMES: &[&str] = &[\n${baselineNames.map((n) => `    "${n}",`).join('\n')}\n];\n`,
  );
  write('crates/nession-mcp/src/tools/nession_alpha.rs', outputStruct);
  write('crates/nession-mcp/src/tool.rs', toolRs);
  write('crates/nession-protocol/src/kernel/hints.rs', hintsRs);
  write(
    'crates/nession-mcp/catalog/mcp-owner-contracts.v1.json',
    JSON.stringify({
      schema_version: 1,
      owners: [{ owner_id: 'ext', retired_tools: [], tools: extensionTools }],
    }),
  );
  write(
    'crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json',
    JSON.stringify({
      schema_version: 1,
      default_compatibility_window_releases: 2,
      tools: lifecycleTools,
    }),
  );
  return dir;
}

function runCase(name, opts, expectedStatus, expectedSubstring) {
  const dir = makeFixture(opts);
  try {
    const res = spawnSync(process.execPath, [GATE_SCRIPT, '--root', dir], {
      encoding: 'utf8',
    });
    assert.equal(
      res.status,
      expectedStatus,
      `${name}: expected exit ${expectedStatus}, got ${res.status}\nstdout: ${res.stdout}\nstderr: ${res.stderr}`,
    );
    if (expectedSubstring) {
      const combined = `${res.stdout}\n${res.stderr}`;
      assert.ok(
        combined.includes(expectedSubstring),
        `${name}: expected output to include "${expectedSubstring}", got:\n${combined}`,
      );
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

runCase('positive compliant fixture', {}, 0, 'PASS');

runCase(
  'unannounced removal of active tool',
  { baselineNames: ['nession_alpha_old'] },
  1,
  'removed without a >= 2-release deprecation window',
);

runCase(
  'short deprecation window without security exception',
  {
    lifecycleTools: [
      { name: 'nession_alpha', owner: 'baseline', status: 'active', since: '1.0.0' },
      {
        name: 'nession_alpha_old',
        owner: 'baseline',
        status: 'deprecated',
        replacement: 'nession_alpha',
        since: '1.6.0',
        removal_version: '1.7.0',
        action: 'refresh_tools_and_migrate',
        message: 'Too short.',
      },
      { name: 'nession_ext_read', owner: 'ext', status: 'active', since: '1.0.0' },
    ],
  },
  1,
  '< 2-release window',
);

runCase(
  'premature retirement before removal_version',
  {
    workspaceVersion: '1.6.0',
    baselineNames: ['nession_alpha'],
    lifecycleTools: [
      { name: 'nession_alpha', owner: 'baseline', status: 'active', since: '1.0.0' },
      {
        name: 'nession_alpha_old',
        owner: 'baseline',
        status: 'retired',
        replacement: 'nession_alpha',
        since: '1.6.0',
        removal_version: '1.8.0',
        action: 'refresh_tools_and_migrate',
        message: 'Removed early.',
      },
      { name: 'nession_ext_read', owner: 'ext', status: 'active', since: '1.0.0' },
    ],
  },
  1,
  'removed prematurely',
);

runCase(
  'deprecated tool missing replacement and removal_version',
  {
    lifecycleTools: [
      { name: 'nession_alpha', owner: 'baseline', status: 'active', since: '1.0.0' },
      {
        name: 'nession_alpha_old',
        owner: 'baseline',
        status: 'deprecated',
        since: '1.6.0',
        action: 'refresh_tools_and_migrate',
        message: 'Incomplete metadata.',
      },
      { name: 'nession_ext_read', owner: 'ext', status: 'active', since: '1.0.0' },
    ],
  },
  1,
  'missing required `replacement`',
);

runCase(
  'deprecated extension tool missing [DEPRECATED ...] prefix',
  {
    lifecycleTools: [
      { name: 'nession_alpha', owner: 'baseline', status: 'active', since: '1.0.0' },
      {
        name: 'nession_alpha_old',
        owner: 'baseline',
        status: 'deprecated',
        replacement: 'nession_alpha',
        since: '1.6.0',
        removal_version: '1.8.0',
        action: 'refresh_tools_and_migrate',
        message: 'Use nession_alpha.',
      },
      {
        name: 'nession_ext_read',
        owner: 'ext',
        status: 'deprecated',
        replacement: 'nession_alpha',
        since: '1.6.0',
        removal_version: '1.8.0',
        action: 'refresh_tools_and_migrate',
        message: 'Use nession_alpha.',
      },
    ],
  },
  1,
  'must start with `[DEPRECATED `',
);

runCase(
  'hints leaked into extension output_schema',
  {
    extensionTools: [
      {
        name: 'nession_ext_read',
        provider: 'ext',
        description: 'Read extension resource.',
        input_schema: { type: 'object', properties: { agent_id: { type: 'string' } } },
        output_schema: {
          type: 'object',
          properties: { state: { type: 'string' }, hints: { type: 'array' } },
        },
      },
    ],
  },
  1,
  'leaks non-business field `hints`',
);

runCase(
  'hints leaked into baseline Output struct',
  {
    outputStruct: 'pub struct AlphaOutput {\n    pub ok: bool,\n    pub hints: Vec<String>,\n}\n',
  },
  1,
  'leaks non-business field `hints`',
);

runCase(
  'non-snake_case field in ProtocolHint',
  {
    hintsRs: [
      'pub struct ProtocolHint {',
      '    pub removalVersion: Option<String>,',
      '}',
      'pub struct DeprecationNotice {',
      '    pub deprecated: bool,',
      '}',
    ].join('\n'),
  },
  1,
  'is not snake_case',
);

runCase(
  'invalid security_exception string',
  {
    baselineNames: ['nession_alpha'],
    lifecycleTools: [
      { name: 'nession_alpha', owner: 'baseline', status: 'active', since: '1.0.0' },
      {
        name: 'nession_alpha_old',
        owner: 'baseline',
        status: 'retired',
        replacement: 'nession_alpha',
        since: '1.6.0',
        removal_version: '1.6.0',
        action: 'refresh_tools_and_migrate',
        message: 'Refactor waiver.',
        security_exception: 'just-a-refactor',
      },
      { name: 'nession_ext_read', owner: 'ext', status: 'active', since: '1.0.0' },
    ],
  },
  1,
  'invalid `security_exception`',
);

runCase(
  'stale deprecated removal_version past workspace version',
  {
    workspaceVersion: '1.9.0',
  },
  1,
  'stale scheduled `removal_version` 1.8.0 at workspace version 1.9.0',
);

console.log('mcp-compat-gate-selftest: 11 positive and negative fixtures passed');
