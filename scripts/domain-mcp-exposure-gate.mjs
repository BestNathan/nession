#!/usr/bin/env node
// Deterministic Server Domain-to-MCP Exposure Ledger Gate (#5887).
//
// Cross-checks:
//   - crates/nession-server/src/server/handler/routes.rs (server_routes!)
//   - crates/nession-server/src/server/handler/server_*.rs handler files
//   - crates/nession-mcp/catalog/domain-mcp-exposure.v1.json
//   - crates/nession-mcp/catalog/mcp-owner-contracts.v1.json
//   - crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json
//
// Exit codes (fail closed):
//   0 = PASS
//   1 = FAIL (invariant violation)
//   2 = ERROR (missing/unreadable/malformed required input or bad arguments)

import fs from 'node:fs';
import path from 'node:path';

const LEDGER_PATH = 'crates/nession-mcp/catalog/domain-mcp-exposure.v1.json';
const OWNER_CONTRACTS_PATH = 'crates/nession-mcp/catalog/mcp-owner-contracts.v1.json';
const CANONICAL_CATALOG_PATH = 'crates/nession-mcp/catalog/mcp-canonical-catalog.v1.json';
const ROUTES_PATH = 'crates/nession-server/src/server/handler/routes.rs';
const HANDLER_DIR = 'crates/nession-server/src/server/handler';

const VALID_STATUSES = new Set(['exposed', 'partial', 'intentionally_omitted', 'planned']);
const VALID_SOURCES = new Set(['server_route', 'extension_relay']);
const DOMAIN_RE = /^[a-z][a-z0-9-]*$/;
const ISSUE_REF_RE = /^#\d+$/;
const ROUTE_ENTRY_RE = /"(server\.[a-z0-9.-]+)"\s*=>\s*"(server\.[a-z0-9.-]+)"\s*=>\s*(\d+)/g;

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

function listHandlerFiles(root) {
  const abs = path.join(root, HANDLER_DIR);
  try {
    return fs.readdirSync(abs).filter((f) => f.startsWith('server_') && f.endsWith('.rs')).sort();
  } catch (error) {
    console.error(`ERROR: cannot list ${HANDLER_DIR}: ${error.message}`);
    process.exit(2);
  }
}

function routeDomain(unitId) {
  if (unitId.startsWith('server.session.sandbox.')) return 'sandbox';
  return unitId.split('.')[1];
}

function handlerFileDomain(fileName) {
  if (fileName.startsWith('server_agy_account_')) return 'agy-account';
  if (fileName.startsWith('server_mcp_config_')) return 'mcp-config';
  if (fileName.startsWith('server_session_sandbox_')) return 'sandbox';
  return fileName.split('_')[1];
}

function hasValidIssueRefs(list) {
  return Array.isArray(list) && list.length > 0 && list.every((item) => typeof item === 'string' && ISSUE_REF_RE.test(item));
}

function hasValidRationale(value) {
  return typeof value === 'string' && value.trim().length >= 15;
}

function main() {
  const { root } = parseArgs(process.argv.slice(2));
  const routesSrc = readRequired(root, ROUTES_PATH);
  const handlerFiles = listHandlerFiles(root);
  const ledger = parseJsonRequired(root, LEDGER_PATH);
  const ownerContracts = parseJsonRequired(root, OWNER_CONTRACTS_PATH);
  const canonicalCatalog = parseJsonRequired(root, CANONICAL_CATALOG_PATH);

  const routeDomains = new Set();
  const routeUnits = new Set();
  ROUTE_ENTRY_RE.lastIndex = 0;
  let match;
  while ((match = ROUTE_ENTRY_RE.exec(routesSrc)) !== null) {
    routeUnits.add(match[1]);
    routeDomains.add(routeDomain(match[1]));
  }
  if (routeDomains.size === 0) {
    console.error(`ERROR: parsed zero server_routes! entries from ${ROUTES_PATH}`);
    process.exit(2);
  }

  const handlerDomains = new Set(handlerFiles.map(handlerFileDomain));

  if (!ownerContracts || !Array.isArray(ownerContracts.owners)) {
    console.error(`ERROR: ${OWNER_CONTRACTS_PATH} missing owners array`);
    process.exit(2);
  }
  if (!canonicalCatalog || !Array.isArray(canonicalCatalog.tools)) {
    console.error(`ERROR: ${CANONICAL_CATALOG_PATH} missing tools array`);
    process.exit(2);
  }

  const liveTools = new Set();
  for (const tool of canonicalCatalog.tools) {
    if (!tool || typeof tool.name !== 'string' || !tool.name) {
      console.error(`ERROR: ${CANONICAL_CATALOG_PATH} contains a tool without a valid name`);
      process.exit(2);
    }
    liveTools.add(tool.name);
  }

  const ownerToolMap = new Map();
  for (const owner of ownerContracts.owners) {
    if (!owner || typeof owner.owner_id !== 'string' || !Array.isArray(owner.tools)) {
      console.error(`ERROR: ${OWNER_CONTRACTS_PATH} contains a malformed owner entry`);
      process.exit(2);
    }
    const set = new Set();
    for (const tool of owner.tools) {
      if (!tool || typeof tool.name !== 'string' || !tool.name) {
        console.error(`ERROR: ${OWNER_CONTRACTS_PATH} owner ${owner.owner_id} contains a malformed tool`);
        process.exit(2);
      }
      set.add(tool.name);
    }
    ownerToolMap.set(owner.owner_id, set);
  }

  const errors = [];

  if (!ledger || ledger.schema_version !== 1 || !Array.isArray(ledger.domains) || ledger.domains.length === 0) {
    errors.push(`${LEDGER_PATH}: must declare schema_version=1 and a non-empty domains array`);
  } else {
    const ledgerByDomain = new Map();
    const ledgerByOwner = new Map();
    const claimedTools = new Map();

    for (const entry of ledger.domains) {
      if (!entry || typeof entry !== 'object') {
        errors.push(`${LEDGER_PATH}: domain entry must be an object`);
        continue;
      }
      const { domain, source, owner_id: ownerId, status, mcp_tools: mcpTools, tracking_issues: trackingIssues, rationale } = entry;
      if (typeof domain !== 'string' || !DOMAIN_RE.test(domain)) {
        errors.push(`${LEDGER_PATH}: invalid domain name: ${JSON.stringify(domain)}`);
        continue;
      }
      if (ledgerByDomain.has(domain)) {
        errors.push(`${LEDGER_PATH}: duplicate domain entry "${domain}"`);
        continue;
      }
      ledgerByDomain.set(domain, entry);

      if (!VALID_SOURCES.has(source)) {
        errors.push(`domain "${domain}": invalid source ${JSON.stringify(source)} (expected server_route | extension_relay)`);
      }
      if (source === 'extension_relay') {
        if (typeof ownerId !== 'string' || !ownerId) {
          errors.push(`domain "${domain}": extension_relay entry must declare owner_id`);
        } else if (ledgerByOwner.has(ownerId)) {
          errors.push(`domain "${domain}": duplicate extension_relay owner_id "${ownerId}"`);
        } else {
          ledgerByOwner.set(ownerId, entry);
        }
      }

      if (!VALID_STATUSES.has(status)) {
        errors.push(`domain "${domain}": invalid status ${JSON.stringify(status)}`);
        continue;
      }

      if (!Array.isArray(mcpTools)) {
        errors.push(`domain "${domain}": mcp_tools must be an array`);
        continue;
      }

      if (trackingIssues !== undefined) {
        if (!Array.isArray(trackingIssues) || !trackingIssues.every((item) => typeof item === 'string' && ISSUE_REF_RE.test(item))) {
          errors.push(`domain "${domain}": tracking_issues entries must match #<number>`);
        }
      }

      const localSeen = new Set();
      for (const toolName of mcpTools) {
        if (typeof toolName !== 'string' || !toolName) {
          errors.push(`domain "${domain}": mcp_tools contains non-string or empty entry`);
          continue;
        }
        if (localSeen.has(toolName)) {
          errors.push(`domain "${domain}": duplicate MCP tool "${toolName}"`);
          continue;
        }
        localSeen.add(toolName);

        if (claimedTools.has(toolName)) {
          errors.push(`tool "${toolName}": claimed by both "${claimedTools.get(toolName)}" and "${domain}"`);
        } else {
          claimedTools.set(toolName, domain);
        }

        if (!liveTools.has(toolName)) {
          errors.push(`domain "${domain}": dangling MCP tool "${toolName}" not present in ${CANONICAL_CATALOG_PATH}`);
        }
        if (source === 'extension_relay' && typeof ownerId === 'string' && ownerToolMap.has(ownerId)) {
          if (!ownerToolMap.get(ownerId).has(toolName)) {
            errors.push(`domain "${domain}": dangling extension MCP tool "${toolName}" not present under owner "${ownerId}" in ${OWNER_CONTRACTS_PATH}`);
          }
        }
      }

      if (status === 'exposed') {
        if (mcpTools.length === 0) {
          errors.push(`domain "${domain}": status "exposed" requires at least one tool in mcp_tools`);
        }
      } else if (status === 'partial') {
        if (mcpTools.length === 0) {
          errors.push(`domain "${domain}": status "partial" requires at least one tool in mcp_tools`);
        }
        if (!hasValidRationale(rationale) && !hasValidIssueRefs(trackingIssues)) {
          errors.push(`domain "${domain}": status "partial" requires a non-empty rationale (>=15 chars) or tracking_issues (#<number>)`);
        }
      } else if (status === 'intentionally_omitted') {
        if (mcpTools.length !== 0) {
          errors.push(`domain "${domain}": status "intentionally_omitted" must have empty mcp_tools`);
        }
        if (!hasValidRationale(rationale)) {
          errors.push(`domain "${domain}": status "intentionally_omitted" requires a rationale (>=15 chars)`);
        }
      } else if (status === 'planned') {
        if (mcpTools.length !== 0) {
          errors.push(`domain "${domain}": status "planned" must have empty mcp_tools`);
        }
        if (!hasValidIssueRefs(trackingIssues)) {
          errors.push(`domain "${domain}": status "planned" requires at least one tracking_issues entry matching #<number>`);
        }
        if (!hasValidRationale(rationale)) {
          errors.push(`domain "${domain}": status "planned" requires a rationale (>=15 chars)`);
        }
      }
    }

    for (const domain of [...routeDomains].sort()) {
      const entry = ledgerByDomain.get(domain);
      if (!entry) {
        errors.push(`unregistered Server route domain "${domain}" discovered in ${ROUTES_PATH} (add it to ${LEDGER_PATH})`);
      } else if (entry.source !== 'server_route') {
        errors.push(`Server route domain "${domain}" must declare source "server_route" in ${LEDGER_PATH}`);
      }
    }

    for (const domain of [...handlerDomains].sort()) {
      if (!ledgerByDomain.has(domain)) {
        errors.push(`unregistered Server handler domain "${domain}" discovered from server_*.rs in ${HANDLER_DIR} (add it to ${LEDGER_PATH})`);
      }
    }

    for (const [domain, entry] of ledgerByDomain.entries()) {
      if (entry.source === 'server_route' && !routeDomains.has(domain)) {
        errors.push(`stale server_route domain "${domain}" in ${LEDGER_PATH} has no matching entries in ${ROUTES_PATH}`);
      }
    }

    for (const [ownerId, tools] of ownerToolMap.entries()) {
      const entry = ledgerByOwner.get(ownerId);
      if (!entry) {
        errors.push(`unregistered extension owner "${ownerId}" from ${OWNER_CONTRACTS_PATH} (add an extension_relay entry in ${LEDGER_PATH})`);
        continue;
      }
      const listed = new Set(Array.isArray(entry.mcp_tools) ? entry.mcp_tools : []);
      for (const toolName of [...tools].sort()) {
        if (!listed.has(toolName)) {
          errors.push(`extension owner "${ownerId}" tool "${toolName}" in ${OWNER_CONTRACTS_PATH} is missing from domain "${entry.domain}" in ${LEDGER_PATH}`);
        }
      }
    }

    for (const toolName of [...liveTools].sort()) {
      if (!claimedTools.has(toolName)) {
        errors.push(`unattributed live MCP tool "${toolName}" from ${CANONICAL_CATALOG_PATH} is not claimed by any domain in ${LEDGER_PATH}`);
      }
    }

    if (errors.length === 0) {
      console.log(
        `domain-mcp-exposure-contract: PASS (${routeDomains.size} server domains, ${ownerToolMap.size} extension owners, ${ledgerByDomain.size} ledger domains, ${routeUnits.size} server routes, ${liveTools.size} live MCP tools accounted for)`,
      );
      return;
    }
  }

  console.error(`domain-mcp-exposure-contract: FAIL (${errors.length} violation(s))`);
  for (const err of errors) {
    console.error(`  - ${err}`);
  }
  console.error(`Owner: ${LEDGER_PATH} + scripts/domain-mcp-exposure-gate.mjs`);
  console.error(`Repair: register every Server/extension domain, list exact live tool names from ${CANONICAL_CATALOG_PATH}/${OWNER_CONTRACTS_PATH}, and supply rationale or #<issue> refs.`);
  process.exit(1);
}

main();
