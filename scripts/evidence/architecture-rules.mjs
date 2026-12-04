// Architecture invariants for the Unified Evidence Infrastructure (#4892).
//
// Collection is source/type oriented. An Issue number may scope a query or
// select a read-only historical data binding; it must never select a
// collection implementation, and no second envelope path may be reintroduced
// behind a wrapper. This module is the deterministic detector; the Gate
// adapter and architecture-selftest own proof that it rejects violations.

import path from 'node:path';
import { SOURCE_BINDINGS } from './bindings.mjs';

const EVIDENCE_TREE = /^scripts\/evidence\//;
const DATA_FILE = /(?:^|\/)(?:bindings|migration-ledger|selftest|architecture-rules|architecture-selftest)\.mjs$/;

// Shared source modules that generic providers may call directly. Every other
// historical `*-evidence|readback|receipt|recovery|proof` module is reachable
// only through its data binding and codec.
export const GENERIC_SOURCE_MODULES = Object.freeze(new Set([
  'acceptance-ci-evidence.mjs',
  'acceptance-e2e-lineage.mjs',
  'acceptance-cross-issue-receipt.mjs',
  'acceptance-case-readback-evidence.mjs',
  'acceptance-historical-case-replay.mjs',
  'acceptance-main-full-failure-bug-evidence.mjs',
  'acceptance-main-periodic-full-evidence.mjs',
  'acceptance-pr-ci-triad.mjs',
  'acceptance-pr-web-quality-receipt.mjs',
  'acceptance-telemetry-recovery-proof.mjs',
  'acceptance-telemetry-regression-proof.mjs',
  'repository-analytics-acceptance-evidence.mjs',
  'verification-full-regression-evidence.mjs',
  'issue-e2e-contract.mjs',
]));

const BOUND_OWNER_MODULES = new Set(SOURCE_BINDINGS
  .map((binding) => String(binding.owner ?? '').split('/').pop())
  .filter(Boolean));

const DATA_BINDING_MODULE = /^acceptance-.*(?:evidence|readback|receipt|recovery|proof)\.mjs$/;
const VALIDATOR_PREFIX = /^(?:valid|verified|is|has|assert|parse|enforce|may|invalidated|can)[A-Z0-9_]/;
const CONSTANT_NAME = /^[A-Z][A-Z0-9_]+$/;

export const COLLECTION_VERBS = /^(?:collect|get|read|load|fetch|query|observe|scan|resolve)/;

const ISSUE_CONDITION = /\bissue(?:Number|_number|number)?\b\s*(?:===|!==|==|!=)\s*['"]?\d{2,5}['"]?/;
const ISSUE_SWITCH = /\bswitch\s*\(\s*(?:[A-Za-z_$][\w$]*\.)?issue(?:Number|_number|number)?\s*\)/;
const ISSUE_MEMBERSHIP = /\bissues\s*\.\s*(?:includes|indexOf|some|find)\s*\(/;
const ISSUE_ALLOWLIST = /\b(?:issue|issues|issueNumbers)\s*[:=]\s*\[[^\]]*\d{3,5}/;
// A numeric-key map is another way to route collection by Issue ID without an
// explicit equality/allowlist expression.
const ISSUE_KEY_MAP = /[{,]\s*\d{3,5}\s*:\s*(?:['"`]|function\b|async\b|[A-Za-z_$])/;

const LEGACY_ENVELOPE_MARKERS = [
  'legacy.ci-evidence-envelope',
  'createLegacyCiEvidenceEnvelopeProvider',
];

const LEGACY_CLI_MARKERS = [
  'collectCommand',
  'collect-pr-quality',
  'collect-pr-fixture',
  'collect-pr-secret-routing',
];

export function basename(file) {
  return String(file ?? '').split('/').pop();
}

export function parseImports(source) {
  const imports = [];
  const pattern = /import\s+([\s\S]*?)\s+from\s+['"]([^'"]+)['"]/g;
  for (const match of String(source ?? '').matchAll(pattern)) {
    const clause = match[1].trim();
    const modulePath = match[2];
    const names = [];
    const named = /\{([\s\S]*?)\}/.exec(clause);
    if (named) {
      for (const part of named[1].split(',')) {
        const [name, alias] = part.trim().split(/\s+as\s+/);
        if (name) names.push(name);
        if (alias) names.push(alias.trim());
      }
    }
    const defaultImport = /^([A-Za-z_$][\w$]*)\s*(?:,|$)/.exec(clause);
    if (defaultImport && !/^\*/.test(clause)) names.push(defaultImport[1]);
    const namespace = /\*\s+as\s+([A-Za-z_$][\w$]*)/.exec(clause);
    if (namespace) names.push(namespace[1]);
    imports.push({ modulePath, names });
  }
  return imports;
}

function lineOf(source, index) {
  return String(source ?? '').slice(0, index).split('\n').length;
}

function push(violations, file, rule, detail, line = 1) {
  violations.push({ file, rule, detail, line });
}

function isDataBindingModule(modulePath) {
  const base = basename(modulePath);
  if (GENERIC_SOURCE_MODULES.has(base)) return false;
  return BOUND_OWNER_MODULES.has(base) || DATA_BINDING_MODULE.test(base);
}

function scanIssueRouting(file, text, violations) {
  for (const [regex, detail] of [
    [ISSUE_CONDITION, 'Issue number selects collection behavior'],
    [ISSUE_SWITCH, 'Issue number switch selects collection behavior'],
    [ISSUE_MEMBERSHIP, 'Issue membership check selects collection behavior'],
    [ISSUE_ALLOWLIST, 'Issue allowlist selects collection behavior'],
    [ISSUE_KEY_MAP, 'numeric-key map selects collection behavior'],
  ]) {
    const match = regex.exec(text);
    if (match) {
      push(violations, file, 'issue-routing', detail + ': ' + match[0],
        lineOf(text, match.index));
    }
  }
}

function scanImports(file, text, violations) {
  if (/(?:^|\/)codecs\.mjs$/.test(file)) return; // The one allowed binding->owner bridge.
  for (const entry of parseImports(text)) {
    if (!isDataBindingModule(entry.modulePath)) continue;
    for (const name of entry.names) {
      if (VALIDATOR_PREFIX.test(name) || CONSTANT_NAME.test(name)) continue;
      push(violations, file, 'direct-collector-import',
        'provider/consumer imports ' + name + ' from data-binding module ' +
        entry.modulePath + '; only codecs.mjs may invoke bound collectors');
    }
  }
}

function isEvidenceProviderSource(file) {
  // Only registered source providers are subject to the dependency rule. The
  // canonical entrypoint/context/projection modules may consume the binding
  // table and generic sources directly; they are still covered by the
  // Issue-routing and direct-collector-import scans.
  return /^scripts\/evidence\/providers\/[^/]+\.mjs$/.test(file);
}

function scanProviderDependencies(file, text, violations) {
  if (!isEvidenceProviderSource(file)) return;
  for (const entry of parseImports(text)) {
    if (!entry.modulePath.startsWith('.')) continue;
    const resolved = path.posix.normalize(
      path.posix.join(path.posix.dirname(file), entry.modulePath));
    // The only permitted bridge surfaces: provider data selection and the
    // one binding executor. Re-exporting/wrapping an owner collector through
    // these modules is still a dedicated collection path.
    if (resolved === 'scripts/evidence/bindings.mjs') {
      for (const name of entry.names) {
        if (name !== 'bindingsFor') {
          push(violations, file, 'binding-surface',
            'provider imports ' + name + ' from bindings.mjs; only bindingsFor data selection is allowed');
        }
      }
      continue;
    }
    if (resolved === 'scripts/evidence/codecs.mjs') {
      for (const name of entry.names) {
        if (name !== 'executeBindings') {
          push(violations, file, 'codec-surface',
            'provider imports ' + name + ' from codecs.mjs; only executeBindings is allowed');
        }
      }
      continue;
    }
    if (resolved.startsWith('scripts/evidence/')) continue;
    if (!resolved.startsWith('scripts/')) continue;
    const base = basename(resolved);
    if (GENERIC_SOURCE_MODULES.has(base)) continue;
    if (isDataBindingModule(resolved) &&
        entry.names.every((name) => VALIDATOR_PREFIX.test(name) || CONSTANT_NAME.test(name))) {
      continue;
    }
    push(violations, file, 'provider-dependency',
      'provider imports ' + entry.names.join(',') + ' from non-generic source ' + resolved);
  }
}

function scanLegacyMarkers(file, text, violations) {
  for (const marker of LEGACY_ENVELOPE_MARKERS) {
    if (text.includes(marker) &&
        !/(?:^|\/)migration-ledger\.mjs$/.test(file) &&
        !/(?:^|\/)selftest\.mjs$/.test(file)) {
      push(violations, file, 'legacy-envelope',
        'retired parallel envelope path marker: ' + marker,
        lineOf(text, text.indexOf(marker)));
    }
  }
  for (const marker of LEGACY_CLI_MARKERS) {
    if (text.includes(marker)) {
      push(violations, file, 'legacy-cli',
        'retired per-Issue collector CLI/route marker: ' + marker,
        lineOf(text, text.indexOf(marker)));
    }
  }
}

function scanCompatibilityProjection(file, text, violations) {
  if (/(?:^|\/)(?:index|acceptance-ci-evidence)\.mjs$/.test(file)) return;
  const call = /\bnormalizeCiEvidence\s*\(/.exec(text);
  if (call) {
    push(violations, file, 'compat-projection',
      'only the canonical entrypoint may derive the compatibility envelope',
      lineOf(text, call.index));
  }
  const build = /\bbuildLegacyCiEvidence\s*\(/.exec(text);
  if (build && !/(?:^|\/)selftest\.mjs$/.test(file)) {
    push(violations, file, 'compat-projection',
      'compatibility envelope must be returned by the canonical provider run',
      lineOf(text, build.index));
  }
}

function scanWorkflow(file, text, violations) {
  const forbidden = [
    ['collect-pr-', 'per-Issue PR collector command'],
    ['ci_evidence_file=', 'workflow-side evidence file routing'],
    ['Unsupported PR-stage collector Issue', 'per-Issue PR collector switch'],
    ["inputs.issue_number == '", 'per-Issue workflow condition'],
    ['Collect trusted GitHub Actions evidence', 'separate evidence collection step'],
  ];
  for (const [marker, detail] of forbidden) {
    if (text.includes(marker)) {
      push(violations, file, 'workflow-routing', detail + ': ' + marker,
        lineOf(text, text.indexOf(marker)));
    }
  }
  const issueBranch = /ISSUE_NUMBER[}"]*\s*==\s*[0-9]+/.exec(text);
  if (issueBranch) {
    push(violations, file, 'workflow-routing',
      'per-Issue shell routing: ' + issueBranch[0],
      lineOf(text, issueBranch.index));
  }
}

function scanExecutor(file, text, violations) {
  const forbidden = [
    ['implicitCiEvidenceFile', 'implicit evidence file selection'],
    ['originalStagingPrEvidence', 'original staging PR evidence special route'],
  ];
  for (const [marker, detail] of forbidden) {
    if (text.includes(marker)) {
      push(violations, file, 'executor-legacy-read', detail + ': ' + marker,
        lineOf(text, text.indexOf(marker)));
    }
  }
  if (/readFileSync\s*\(\s*ciEvidenceFile|JSON\.parse\s*\(\s*[\w.]*ciEvidenceFile/.test(text)) {
    push(violations, file, 'executor-legacy-read',
      'executor must never read a collector-produced evidence file');
  }
  if (!text.includes('collectCanonicalEvidence(') ||
      !text.includes('await populateCanonicalEvidence(context)')) {
    push(violations, file, 'executor-provider-entry',
      'prepare must collect through the canonical provider entrypoint');
  }
  if (!text.includes("ciEvidenceFile !== '-'")) {
    push(violations, file, 'executor-compat-contract',
      'a legacy positional evidence path must be explicitly accepted-and-ignored');
  }
}

function scanOwnerCli(file, text, violations) {
  const cli = /(?:mode|command)\s*(?:===|!==|==|!=)\s*['"]collect['"]/.exec(text);
  if (cli) {
    push(violations, file, 'owner-cli',
      'Issue-specific collector still exposes a collect CLI: ' + cli[0],
      lineOf(text, cli.index));
  }
}

function scanCliOnlySelfTest(file, text, violations) {
  if (!/(?:^|\/)acceptance-ci-evidence\.mjs$/.test(file)) return;
  if (!/command\s*===\s*'self-test'/.test(text)) {
    push(violations, file, 'cli-surface',
      'acceptance-ci-evidence.mjs must expose self-test as its only command');
  }
}

export function scanEvidenceArchitecture(sources) {
  const violations = [];
  for (const source of sources) {
    const file = String(source?.file ?? '');
    const text = String(source?.text ?? '');
    if (!file) continue;
    if (DATA_FILE.test(file)) continue;
    if (/\/providers\/[^/]*issue[-_]?\d{2,5}/i.test(file)) {
      push(violations, file, 'issue-provider-name',
        'a provider file/module may not be named after an Issue');
    }
    if (EVIDENCE_TREE.test(file)) {
      scanIssueRouting(file, text, violations);
    }
    if (EVIDENCE_TREE.test(file) || file === 'scripts/acceptance-executor.mjs') {
      scanImports(file, text, violations);
    }
    if (EVIDENCE_TREE.test(file)) scanProviderDependencies(file, text, violations);
    if (EVIDENCE_TREE.test(file) ||
        file === 'scripts/acceptance-executor.mjs' ||
        file === 'scripts/acceptance-ci-evidence.mjs' ||
        /^\.github\/workflows\//.test(file)) {
      scanLegacyMarkers(file, text, violations);
      scanCompatibilityProjection(file, text, violations);
    }
    if (file === 'scripts/acceptance-executor.mjs') scanExecutor(file, text, violations);
    if (/^\.github\/workflows\/agent-sc-acceptance\.yml$/.test(file)) {
      scanWorkflow(file, text, violations);
    }
    scanOwnerCli(file, text, violations);
    scanCliOnlySelfTest(file, text, violations);
  }
  return violations;
}
