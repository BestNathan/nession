#!/usr/bin/env node
// Declarative Playwright E2E domain-to-spec scoper (#5777 M5c / SC-06).
//
// Invariants:
// - Consumes `classifyChangedPaths` and `categorizeChangedPath` from
//   `scripts/e2e-full-applicability.mjs` (one canonical applicability owner).
// - Dynamically validates `CORE_SMOKE_SPECS` and every mapped spec ID against
//   `e2e/runner/test-catalog.cjs` at runtime; missing catalog or invalid spec
//   ID always fails closed to `mode: "full"`.
// - `tooling-only` changes return `mode: "scoped", specs: []` without needing
//   `e2e/tests/browser/` on disk (safe for minimal fixture repos).
// - Shared Web shell/layout/protocol/auth/transport/components, backend
//   crates, design/skills, build/deploy configs, E2E runner/helper/fixture
//   contract files, and any unmapped risk-bearing path always fail closed to
//   `mode: "full"` with an explicit reason.
import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import {
  categorizeChangedPath,
  classifyChangedPaths,
} from '../../scripts/e2e-full-applicability.mjs';

const require = createRequire(import.meta.url);

export const CORE_SMOKE_SPECS = Object.freeze([
  'login',
  'session-lifecycle',
]);

export const E2E_DOMAIN_RULES = Object.freeze([
  {
    domain: 'timers',
    prefixes: Object.freeze(['web/src/capabilities/timers/']),
    specs: Object.freeze(['timer-workspace']),
  },
  {
    domain: 'chrome',
    prefixes: Object.freeze(['web/src/capabilities/chrome/']),
    specs: Object.freeze(['chrome-workspace']),
  },
  {
    domain: 'images',
    prefixes: Object.freeze(['web/src/capabilities/images/']),
    specs: Object.freeze(['images-workspace-capability']),
  },
  {
    domain: 'sandbox',
    prefixes: Object.freeze(['web/src/capabilities/sandbox/']),
    specs: Object.freeze(['sandbox-workspace-capability']),
  },
  {
    domain: 'git',
    prefixes: Object.freeze(['web/src/capabilities/git/']),
    specs: Object.freeze(['git-github-context', 'fixture-git']),
  },
  {
    domain: 'files',
    prefixes: Object.freeze(['web/src/capabilities/files/']),
    specs: Object.freeze(['files-context-create', 'jsonl-preview-geometry']),
  },
  {
    domain: 'env',
    prefixes: Object.freeze(['web/src/capabilities/env/']),
    specs: Object.freeze(['fixture-env']),
  },
  {
    domain: 'agy',
    prefixes: Object.freeze(['web/src/capabilities/agy/']),
    specs: Object.freeze(['agy-account-manager', 'native-coding-agent-workspace']),
  },
  {
    domain: 'ai-resources',
    prefixes: Object.freeze(['web/src/capabilities/ai-resources/']),
    specs: Object.freeze(['ai-resources-workspace']),
  },
  {
    domain: 'mcp-ui',
    prefixes: Object.freeze(['web/src/capabilities/mcp-ui/']),
    specs: Object.freeze(['mcp-apps-readonly-workspace', 'mcp-oauth-authorize-csp']),
  },
  {
    domain: 'coding-agent-conversation',
    prefixes: Object.freeze([
      'web/src/capabilities/coding-agent/',
      'web/src/capabilities/claude-code/',
      'web/src/shared/ai-conversation/',
    ]),
    specs: Object.freeze([
      'native-coding-agent-workspace',
      'conversation-disclosure-app',
      'conversation-disclosure-narrow',
      'conversation-disclosure-web',
      'conversation-list-state',
      'conversation-live-scroll',
      'conversation-motion',
      'conversation-scroll',
      'conversation-thread-state',
      'transcript-geometry',
    ]),
  },
  {
    domain: 'project',
    prefixes: Object.freeze([
      'web/src/capabilities/project/',
      'web/src/product/project/',
    ]),
    specs: Object.freeze([
      'project-location-directory-picker',
      'project-management',
      'project-session-binding',
      'project-session-create',
      'project-sidebar-detail',
    ]),
  },
  {
    domain: 'terminal',
    prefixes: Object.freeze([
      'web/src/product/terminal/',
      'web/src/platform/terminal-runtime/',
    ]),
    specs: Object.freeze([
      'terminal-attach-bootstrap',
      'terminal-consistency-faults',
      'terminal-io',
      'attach-critical-path',
      'app-attach-presentation',
    ]),
  },
  {
    domain: 'telemetry',
    prefixes: Object.freeze(['web/src/capabilities/telemetry/']),
    specs: Object.freeze(['agent-process-discovery']),
  },
  {
    domain: 'pages',
    prefixes: Object.freeze(['pages/']),
    specs: Object.freeze([
      'pages-documents',
      'pages-evidence',
      'pages-mcp',
      'pages-overview',
      'pages-repository-analytics',
      'pages-workflows',
    ]),
  },
]);

const DIRECT_BROWSER_SPEC_RE = /^e2e\/tests\/browser\/([a-z0-9]+(?:-[a-z0-9]+)*)\.spec\.ts$/;

function fullE2e(reason) {
  return {
    mode: 'full',
    reason,
    specs: null,
    coreSmokeSpecs: [],
    matchedDomains: [],
  };
}

export function loadE2eCatalogIds(sourceRoot) {
  if (!sourceRoot) {
    throw new Error('missing-e2e-catalog');
  }
  const resolvedRoot = path.resolve(sourceRoot);
  const catalogPath = path.join(resolvedRoot, 'e2e/runner/test-catalog.cjs');
  const testRoot = path.join(resolvedRoot, 'e2e/tests/browser');
  if (!fs.existsSync(catalogPath) || !fs.existsSync(testRoot)) {
    throw new Error('missing-e2e-catalog');
  }
  const { discover } = require(catalogPath);
  const entries = discover(testRoot);
  return new Set(entries.map((entry) => entry.id));
}

export function validateE2eDomainCatalog(
  sourceRoot,
  { rules = E2E_DOMAIN_RULES, coreSmokeSpecs = CORE_SMOKE_SPECS } = {},
) {
  const catalogIds = loadE2eCatalogIds(sourceRoot);
  const missing = [];
  for (const id of coreSmokeSpecs) {
    if (!catalogIds.has(id)) missing.push({ owner: 'coreSmoke', id });
  }
  for (const rule of rules) {
    for (const id of rule.specs) {
      if (!catalogIds.has(id)) missing.push({ owner: rule.domain, id });
    }
  }
  if (missing.length) {
    const first = missing[0];
    throw new Error(`invalid-catalog-spec:${first.owner}:${first.id}`);
  }
  return catalogIds;
}

export function planE2eScope({
  sourceRoot,
  paths,
  rules = E2E_DOMAIN_RULES,
  coreSmokeSpecs = CORE_SMOKE_SPECS,
} = {}) {
  if (!Array.isArray(paths) || paths.length === 0) {
    return fullE2e('e2e-applicability-unknown');
  }

  // Evaluate canonical applicability FIRST so tooling-only diffs never require
  // e2e/tests/browser/ on disk (minimal fixture repos stay scoped empty).
  const classification = classifyChangedPaths(paths);
  if (classification.category === 'unknown') {
    return fullE2e('e2e-applicability-unknown');
  }
  if (!classification.applicable) {
    return {
      mode: 'scoped',
      reason: 'tooling-only-not-applicable',
      specs: [],
      coreSmokeSpecs: [],
      matchedDomains: [],
    };
  }

  let catalogIds;
  try {
    catalogIds = validateE2eDomainCatalog(sourceRoot, { rules, coreSmokeSpecs });
  } catch (error) {
    return fullE2e(String(error?.message || error).slice(0, 120));
  }

  const matchedDomains = new Set();
  const selectedSpecs = new Set();

  for (const file of paths) {
    if (typeof file !== 'string' || !file || /[\r\n]/.test(file)) {
      return fullE2e('e2e-applicability-unknown');
    }
    if (categorizeChangedPath(file) === 'tooling') {
      continue;
    }

    const directSpec = DIRECT_BROWSER_SPEC_RE.exec(file);
    if (directSpec) {
      const specId = directSpec[1];
      if (!catalogIds.has(specId)) {
        return fullE2e(`invalid-catalog-spec:direct:${specId}`);
      }
      matchedDomains.add(`spec:${specId}`);
      selectedSpecs.add(specId);
      continue;
    }

    const rule = rules.find((entry) => entry.prefixes.some((prefix) => file.startsWith(prefix)));
    if (!rule) {
      return fullE2e(`e2e-full-fallback:${file}`);
    }
    matchedDomains.add(rule.domain);
    for (const specId of rule.specs) {
      selectedSpecs.add(specId);
    }
  }

  if (matchedDomains.size === 0) {
    return {
      mode: 'scoped',
      reason: 'tooling-only-not-applicable',
      specs: [],
      coreSmokeSpecs: [],
      matchedDomains: [],
    };
  }

  for (const smokeId of coreSmokeSpecs) {
    selectedSpecs.add(smokeId);
  }

  return {
    mode: 'scoped',
    reason: 'e2e-domain-scoped',
    specs: [...selectedSpecs].sort(),
    coreSmokeSpecs: [...coreSmokeSpecs],
    matchedDomains: [...matchedDomains].sort(),
  };
}
