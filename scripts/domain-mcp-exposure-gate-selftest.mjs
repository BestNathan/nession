#!/usr/bin/env node
// Deterministic positive/negative selftest for scripts/domain-mcp-exposure-gate.mjs (#5887).

import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const GATE_SCRIPT = path.join(SCRIPT_DIR, 'domain-mcp-exposure-gate.mjs');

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
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-domain-mcp-exposure-'));
  writeFile(
    root,
    'crates/nession-server/src/server/handler/routes.rs',
    `server_routes!(handler, msg, payload;
    "server.env.list" => "server.env.list" => 1 => Query => handler.handle_env_list(msg).await,
    "server.work.list" => "server.work.list" => 1 => Query => handler.handle_work_list(msg).await,
    "server.work.delete" => "server.work.delete" => 1 => Inline => handler.handle_work_delete(msg).await,
    "server.timer.list" => "server.timer.list" => 1 => Query => handler.handle_timer_list(msg).await,
    "server.auth" => "server.auth" => 1 => Ordered => handler.handle_auth(msg).await,
    "server.session.sandbox.context" => "server.session.sandbox.context" => 1 => Query => handler.handle_sandbox(msg).await,
);
`,
  );
  writeFile(root, 'crates/nession-server/src/server/handler/server_env_list_v1.rs', '// fixture\n');
  writeFile(root, 'crates/nession-server/src/server/handler/server_work_list_v1.rs', '// fixture\n');
  writeFile(root, 'crates/nession-server/src/server/handler/server_timer_list_v1.rs', '// fixture\n');
  writeFile(root, 'crates/nession-server/src/server/handler/server_auth_v1.rs', '// fixture\n');
  writeFile(root, 'crates/nession-server/src/server/handler/server_session_sandbox_context_v1.rs', '// fixture\n');

  const ownerContracts = {
    schema_version: 1,
    owners: [
      {
        owner_id: 'nession-chrome',
        tools: [{ name: 'nession_chrome_list' }],
      },
    ],
  };
  writeFile(root, 'crates/nession-mcp/catalog/mcp-owner-contracts.v1.json', JSON.stringify(ownerContracts, null, 2));

  const canonicalCatalog = {
    schema_version: 1,
    tools: [
      { name: 'nession_server_env_list' },
      { name: 'nession_server_work_list' },
      { name: 'nession_chrome_list' },
    ],
  };
  writeFile(root, 'crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json', JSON.stringify(canonicalCatalog, null, 2));

  const ledger = {
    schema_version: 1,
    domains: [
      {
        domain: 'auth',
        source: 'server_route',
        protocol_prefixes: ['server.auth'],
        status: 'intentionally_omitted',
        mcp_tools: [],
        tracking_issues: [],
        rationale: 'Transport authentication stays strictly at the HTTP/OAuth boundary.',
      },
      {
        domain: 'chrome',
        source: 'extension_relay',
        owner_id: 'nession-chrome',
        protocol_prefixes: ['chrome.'],
        status: 'exposed',
        mcp_tools: ['nession_chrome_list'],
        tracking_issues: [],
        rationale: 'Extension-contributed Chrome tools relayed via server.mcp.tool.call.',
      },
      {
        domain: 'env',
        source: 'server_route',
        protocol_prefixes: ['server.env.'],
        status: 'exposed',
        mcp_tools: ['nession_server_env_list'],
        tracking_issues: [],
        rationale: 'All env operations are exposed over MCP.',
      },
      {
        domain: 'sandbox',
        source: 'server_route',
        protocol_prefixes: ['server.session.sandbox.'],
        status: 'intentionally_omitted',
        mcp_tools: [],
        tracking_issues: [],
        rationale: 'Interactive sandbox controls remain Web/CLI operator-only.',
      },
      {
        domain: 'timer',
        source: 'server_route',
        protocol_prefixes: ['server.timer.'],
        status: 'planned',
        mcp_tools: [],
        tracking_issues: ['#5884'],
        rationale: 'Timer MCP exposure is planned and tracked in #5884.',
      },
      {
        domain: 'work',
        source: 'server_route',
        protocol_prefixes: ['server.work.'],
        status: 'partial',
        mcp_tools: ['nession_server_work_list'],
        omitted_operations: ['server.work.delete'],
        tracking_issues: [],
        rationale: 'Destructive delete operations remain intentionally excluded from MCP.',
      },
    ],
  };
  writeFile(root, 'crates/nession-mcp/catalog/domain-mcp-exposure.v1.json', JSON.stringify(ledger, null, 2));
  return { root, ledger, ownerContracts, canonicalCatalog };
}

function withFixture(fn) {
  const ctx = makeBaseFixture();
  try {
    fn(ctx);
  } finally {
    fs.rmSync(ctx.root, { recursive: true, force: true });
  }
}

let passed = 0;
function caseTest(name, fn) {
  withFixture(fn);
  passed++;
  console.log(`  ok - ${name}`);
}

// Positive fixture
caseTest('compliant ledger passes', ({ root }) => {
  const res = runGate(root);
  assert.equal(res.status, 0, res.output);
  assert.match(res.output, /PASS/);
});

// Negative 1: unregistered new Server domain in routes.rs
caseTest('unregistered new Server route domain fails closed', ({ root }) => {
  const routesPath = path.join(root, 'crates/nession-server/src/server/handler/routes.rs');
  const src = fs.readFileSync(routesPath, 'utf8').replace(
    ');',
    '    "server.billing.list" => "server.billing.list" => 1 => Query => handler.handle_billing(msg).await,\n);',
  );
  fs.writeFileSync(routesPath, src, 'utf8');
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /unregistered Server route domain "billing"/);
});

// Negative 2: dangling / non-existent MCP tool name
caseTest('dangling MCP tool name fails closed', ({ root, ledger }) => {
  ledger.domains.find((d) => d.domain === 'env').mcp_tools.push('nession_nonexistent_tool');
  writeFile(root, 'crates/nession-mcp/catalog/domain-mcp-exposure.v1.json', JSON.stringify(ledger, null, 2));
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /dangling MCP tool "nession_nonexistent_tool"/);
});

// Negative 3: intentionally_omitted missing rationale
caseTest('intentionally_omitted without rationale fails closed', ({ root, ledger }) => {
  ledger.domains.find((d) => d.domain === 'auth').rationale = '';
  writeFile(root, 'crates/nession-mcp/catalog/domain-mcp-exposure.v1.json', JSON.stringify(ledger, null, 2));
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /domain "auth": status "intentionally_omitted" requires a rationale/);
});

// Negative 4: planned missing tracking_issues
caseTest('planned without tracking_issues fails closed', ({ root, ledger }) => {
  ledger.domains.find((d) => d.domain === 'timer').tracking_issues = [];
  writeFile(root, 'crates/nession-mcp/catalog/domain-mcp-exposure.v1.json', JSON.stringify(ledger, null, 2));
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /domain "timer": status "planned" requires at least one tracking_issues/);
});

// Negative 5: partial missing both rationale and tracking_issues
caseTest('partial without rationale or tracking_issues fails closed', ({ root, ledger }) => {
  const work = ledger.domains.find((d) => d.domain === 'work');
  work.rationale = 'short';
  work.tracking_issues = [];
  writeFile(root, 'crates/nession-mcp/catalog/domain-mcp-exposure.v1.json', JSON.stringify(ledger, null, 2));
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /domain "work": status "partial" requires a non-empty rationale/);
});

// Negative 6: extension owner tool omitted from ledger
caseTest('omitted extension owner tool fails closed', ({ root, ownerContracts, canonicalCatalog }) => {
  ownerContracts.owners[0].tools.push({ name: 'nession_chrome_new_tool' });
  canonicalCatalog.tools.push({ name: 'nession_chrome_new_tool' });
  writeFile(root, 'crates/nession-mcp/catalog/mcp-owner-contracts.v1.json', JSON.stringify(ownerContracts, null, 2));
  writeFile(root, 'crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json', JSON.stringify(canonicalCatalog, null, 2));
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /nession_chrome_new_tool.*missing from domain "chrome"/);
});

// Negative 7: duplicate tool claimed by two domains
caseTest('duplicate tool claim across domains fails closed', ({ root, ledger }) => {
  ledger.domains.find((d) => d.domain === 'work').mcp_tools.push('nession_server_env_list');
  writeFile(root, 'crates/nession-mcp/catalog/domain-mcp-exposure.v1.json', JSON.stringify(ledger, null, 2));
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /tool "nession_server_env_list": claimed by both/);
});

// Negative 8: stale server_route domain in ledger not in routes.rs
caseTest('stale server_route domain fails closed', ({ root, ledger }) => {
  ledger.domains.push({
    domain: 'ghost',
    source: 'server_route',
    protocol_prefixes: ['server.ghost.'],
    status: 'intentionally_omitted',
    mcp_tools: [],
    tracking_issues: [],
    rationale: 'Ghost domain no longer present in server routes.',
  });
  writeFile(root, 'crates/nession-mcp/catalog/domain-mcp-exposure.v1.json', JSON.stringify(ledger, null, 2));
  const res = runGate(root);
  assert.equal(res.status, 1, res.output);
  assert.match(res.output, /stale server_route domain "ghost"/);
});

// Error fixture: missing ledger file exits 2
caseTest('missing ledger file exits with ERROR (2)', ({ root }) => {
  fs.rmSync(path.join(root, 'crates/nession-mcp/catalog/domain-mcp-exposure.v1.json'));
  const res = runGate(root);
  assert.equal(res.status, 2, res.output);
  assert.match(res.output, /ERROR: cannot read/);
});

console.log(`domain-mcp-exposure-contract-selftest: PASS (${passed} fixtures)`);
