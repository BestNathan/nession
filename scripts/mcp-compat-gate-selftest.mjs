#!/usr/bin/env node
// Deterministic positive and negative fixture selftest for scripts/mcp-compat-gate.mjs (#5677, #5819).

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const GATE_SCRIPT = path.join(SCRIPT_DIR, 'mcp-compat-gate.mjs');

function defaultInputSchema(withAgentId = true) {
  const properties = withAgentId
    ? {
        agent_id: {
          type: 'string',
          minLength: 1,
          description: 'Target Agent identifier.',
        },
      }
    : {
        name: {
          type: 'string',
          minLength: 1,
          description: 'Resource name.',
        },
      };
  return {
    type: 'object',
    additionalProperties: false,
    required: withAgentId ? ['agent_id'] : ['name'],
    properties,
  };
}

function defaultOutputSchema() {
  return {
    type: 'object',
    additionalProperties: false,
    required: ['state'],
    properties: {
      state: {
        type: 'string',
        description: 'Result state.',
      },
    },
  };
}

function defaultExample(withAgentId = true) {
  return [
    {
      label: 'basic',
      description: 'Valid example call.',
      arguments: withAgentId ? { agent_id: 'agent-1' } : { name: 'demo' },
    },
  ];
}

function makeDefaultCanonicalCatalog({
  workspaceVersion,
  baselineNames,
  extensionTools,
  lifecycleTools,
}) {
  const ledgerByName = new Map(lifecycleTools.map((t) => [t.name, t]));
  const tools = [];
  for (const name of baselineNames) {
    const entry = ledgerByName.get(name) ?? { name, owner: 'baseline', status: 'active', since: '1.0.0' };
    tools.push({
      name,
      owner: 'baseline',
      routing: 'agent',
      lifecycle: entry,
      description: `Baseline tool ${name}.`,
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: false, openWorldHint: false },
      prerequisites: [],
      examples: defaultExample(false),
      inputSchema: defaultInputSchema(false),
      outputSchema: defaultOutputSchema(),
    });
  }
  for (const ext of extensionTools) {
    const entry = ledgerByName.get(ext.name) ?? {
      name: ext.name,
      owner: ext.provider,
      status: 'active',
      since: '1.0.0',
    };
    tools.push({
      name: ext.name,
      owner: ext.provider,
      routing: 'agent',
      lifecycle: entry,
      description: ext.description,
      annotations: { readOnlyHint: true, destructiveHint: false, idempotentHint: false, openWorldHint: false },
      prerequisites: [],
      examples: defaultExample(true),
      inputSchema: ext.input_schema,
      outputSchema: ext.output_schema,
    });
  }
  const retired_tools = lifecycleTools.filter((t) => t.status === 'retired');
  return {
    schema_version: 1,
    workspace_version: workspaceVersion,
    protocol_versions: ['2026-07-28', '2025-03-26'],
    catalog_fingerprint: 'sha256:0000000000000000000000000000000000000000000000000000000000000000',
    tool_count: tools.length,
    tools,
    retired_tools,
  };
}

function makeFixture({
  workspaceVersion = '1.6.0',
  baselineNames = ['nession_alpha', 'nession_alpha_old'],
  extensionTools = [
    {
      name: 'nession_ext_read',
      provider: 'ext',
      description: 'Read extension resource.',
      input_schema: defaultInputSchema(true),
      output_schema: defaultOutputSchema(),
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
  canonicalCatalog = undefined,
  skillFiles = undefined,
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
  const catalogDoc =
    canonicalCatalog ??
    makeDefaultCanonicalCatalog({
      workspaceVersion,
      baselineNames,
      extensionTools,
      lifecycleTools,
    });
  write('crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json', JSON.stringify(catalogDoc));

  const defaultSkillDoc = [
    '# Nession',
    '',
    'Tools: ' + [...baselineNames, ...extensionTools.map((t) => t.name)].join(', '),
    '',
    '```json',
    JSON.stringify({ tool: 'nession_alpha', arguments: { name: 'demo' } }, null, 2),
    '```',
    '',
  ].join('\n');
  const filesToWrite = skillFiles ?? { 'skills/nession/SKILL.md': defaultSkillDoc };
  for (const [rel, content] of Object.entries(filesToWrite)) {
    write(rel, content);
  }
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

let count = 0;
function check(name, opts, expectedStatus, expectedSubstring) {
  runCase(name, opts, expectedStatus, expectedSubstring);
  count += 1;
}

// ── Original 10 fixtures (#5677) ────────────────────────────────────────────
check('positive compliant fixture', {}, 0, 'PASS');

check(
  'unannounced removal of active tool',
  { baselineNames: ['nession_alpha_old'] },
  1,
  'removed without a >= 2-release deprecation window',
);

check(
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

check(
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

check(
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

check(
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

check(
  'hints leaked into extension output_schema',
  {
    extensionTools: [
      {
        name: 'nession_ext_read',
        provider: 'ext',
        description: 'Read extension resource.',
        input_schema: defaultInputSchema(true),
        output_schema: {
          type: 'object',
          properties: {
            state: { type: 'string', description: 'State.' },
            hints: { type: 'array', description: 'Leaked hints.' },
          },
        },
      },
    ],
  },
  1,
  'leaks non-business field `hints`',
);

check(
  'hints leaked into baseline Output struct',
  {
    outputStruct: 'pub struct AlphaOutput {\n    pub ok: bool,\n    pub hints: Vec<String>,\n}\n',
  },
  1,
  'leaks non-business field `hints`',
);

check(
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

check(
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

// ── New #5819 fixtures (Checks A–D) ─────────────────────────────────────────
check(
  'Check A: overdue deprecation past removal_version fails',
  {
    workspaceVersion: '1.9.0',
  },
  1,
  'overdue deprecation',
);

check(
  'Check A: stale deprecation equal to workspace version fails',
  {
    workspaceVersion: '1.8.0',
  },
  1,
  'overdue deprecation',
);

check(
  'Check A: overdue deprecation with valid security_exception passes',
  {
    workspaceVersion: '1.9.0',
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
        message: 'Waived temporary extension.',
        security_exception: 'https://github.com/BestNathan/nession/issues/5819',
      },
      { name: 'nession_ext_read', owner: 'ext', status: 'active', since: '1.0.0' },
    ],
  },
  0,
  'PASS',
);

check(
  'Check B: canonical catalog drift (missing tool)',
  {
    canonicalCatalog: {
      schema_version: 1,
      workspace_version: '1.6.0',
      tool_count: 1,
      tools: [
        {
          name: 'nession_alpha',
          owner: 'baseline',
          lifecycle: { name: 'nession_alpha', owner: 'baseline', status: 'active', since: '1.0.0' },
          prerequisites: [],
          examples: defaultExample(false),
          inputSchema: defaultInputSchema(false),
          outputSchema: defaultOutputSchema(),
        },
      ],
      retired_tools: [],
    },
  },
  1,
  'tool count mismatch',
);

check(
  'Check C: disallowed $defs / $ref in extension input schema',
  {
    extensionTools: [
      {
        name: 'nession_ext_read',
        provider: 'ext',
        description: 'Read extension resource.',
        input_schema: {
          ...defaultInputSchema(true),
          $defs: { Extra: { type: 'string' } },
        },
        output_schema: defaultOutputSchema(),
      },
    ],
  },
  1,
  'disallowed connector schema keyword `$defs`',
);

check(
  'Check C: disallowed oneOf and const in extension input schema',
  {
    extensionTools: [
      {
        name: 'nession_ext_read',
        provider: 'ext',
        description: 'Read extension resource.',
        input_schema: {
          type: 'object',
          additionalProperties: false,
          required: ['agent_id'],
          properties: {
            agent_id: { type: 'string', minLength: 1, description: 'Agent id.' },
            mode: {
              description: 'Mode selector.',
              oneOf: [{ const: 'a' }, { const: 'b' }],
            },
          },
        },
        output_schema: defaultOutputSchema(),
      },
    ],
  },
  1,
  'disallowed connector schema keyword `oneOf`',
);

check(
  'Check C: missing additionalProperties false on input object',
  {
    extensionTools: [
      {
        name: 'nession_ext_read',
        provider: 'ext',
        description: 'Read extension resource.',
        input_schema: {
          type: 'object',
          required: ['agent_id'],
          properties: {
            agent_id: { type: 'string', minLength: 1, description: 'Agent id.' },
          },
        },
        output_schema: defaultOutputSchema(),
      },
    ],
  },
  1,
  'must set `additionalProperties: false`',
);

check(
  'Check C: missing property description in output schema',
  {
    extensionTools: [
      {
        name: 'nession_ext_read',
        provider: 'ext',
        description: 'Read extension resource.',
        input_schema: defaultInputSchema(true),
        output_schema: {
          type: 'object',
          properties: {
            state: { type: 'string' },
          },
        },
      },
    ],
  },
  1,
  'missing non-empty `description`',
);

check(
  'Check C: invalid example fails schema validation',
  {
    canonicalCatalog: (() => {
      const cat = makeDefaultCanonicalCatalog({
        workspaceVersion: '1.6.0',
        baselineNames: ['nession_alpha', 'nession_alpha_old'],
        extensionTools: [
          {
            name: 'nession_ext_read',
            provider: 'ext',
            description: 'Read extension resource.',
            input_schema: defaultInputSchema(true),
            output_schema: defaultOutputSchema(),
          },
        ],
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
          { name: 'nession_ext_read', owner: 'ext', status: 'active', since: '1.0.0' },
        ],
      });
      cat.tools[0].examples = [
        { label: 'bad', description: 'Empty required field.', arguments: { name: '' } },
      ];
      return cat;
    })(),
  },
  1,
  'violates inputSchema',
);

check(
  'Check D: unadvertised nession_* reference in Skill fails',
  {
    skillFiles: {
      'skills/nession/SKILL.md':
        'Tools: nession_alpha, nession_alpha_old, nession_ext_read, nession_agy_status\n',
    },
  },
  1,
  'references unadvertised tool `nession_agy_status`',
);

check(
  'Check D: undocumented live tool missing from all Skills fails',
  {
    skillFiles: {
      'skills/nession/SKILL.md': 'Tools: nession_alpha, nession_alpha_old\n',
    },
  },
  1,
  'live tool `nession_ext_read` is not documented',
);

check(
  'Check D: invalid fenced JSON block in Skill fails',
  {
    skillFiles: {
      'skills/nession/SKILL.md':
        'Tools: nession_alpha, nession_alpha_old, nession_ext_read\n\n```json\n{ invalid json }\n```\n',
    },
  },
  1,
  'invalid fenced JSON block',
);

console.log(`mcp-compat-gate-selftest: ${count} positive and negative fixtures passed`);
