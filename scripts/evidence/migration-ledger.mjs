// Mechanically verifiable collector migration ledger (#4892).
//
// The prior #4859 inventory had 19 top-level rows. One row grouped the
// historical post-merge Issue adapters; that row is expanded below into one
// row per historical collector/Issue binding so the ledger is per-collector,
// not a grouped list. Every former collector now has an explicit owner:
// a generic source provider, or a data binding executed by one. The
// `legacy.ci-evidence-envelope` provider and the `acceptance-ci-evidence.mjs
// collect` CLI are deleted, not wrapped.

import { SOURCE_BINDINGS } from './bindings.mjs';

// Every Issue that selected a real historical post-merge adapter. The first
// group is the #4859 grouped row plus #1725 (a hidden reporter-E2E branch);
// the second group is reachable only through `shouldCollect*` predicates and
// was missing from the old grouped inventory entirely.
const HISTORICAL_ADAPTER_ISSUES = Object.freeze([
  1690, 1725, 1749, 1818, 1850, 1853, 1866, 1876, 1907, 1946, 1977, 2018, 2358,
  2461, 2741, 2817, 2824, 2855, 3042, 3072, 3145, 3224, 3433, 3773, 3843,
  4012, 4059, 4124, 4160, 4174, 4192, 4241, 4253, 4342, 4448, 4477, 4672,
  2010, 2038, 2041, 2045, 2056, 2063, 2073, 2225, 3156, 3235, 4113, 4118, 4297,
]);

// A few historical adapters were generalized into ordinary source providers
// rather than a receipt-specific codec.
const GENERIC_HISTORICAL_PROVIDERS = Object.freeze(new Map([
  [1866, Object.freeze(['ci.actions', 'case.e2e'])],
  [2461, Object.freeze(['store.records', 'ci.actions'])],
]));

export const BASELINE_INVENTORY_ROWS = 19;
export const EXPANDED_HISTORICAL_ISSUE_ROWS = HISTORICAL_ADAPTER_ISSUES.length;
export const BINDING_ROWS = SOURCE_BINDINGS.length;

const BASELINE_ROWS = Object.freeze([
  row('pr-required-quality', 'scripts/acceptance-pr-web-quality-receipt.mjs',
    'migrated-to-provider', ['ci.pr-quality'], [], [], { applicability: ['pr'] }),
  row('pr-web-quality', 'scripts/acceptance-pr-web-quality-receipt.mjs',
    'migrated-to-provider', ['ci.pr-quality'], [], [], { applicability: ['pr'] }),
  row('pr-tooling-quality', 'scripts/acceptance-pr-web-quality-receipt.mjs',
    'migrated-to-provider', ['ci.pr-quality'], [], [], { applicability: ['pr'] }),
  row('pr-rust-quality', 'scripts/acceptance-pr-web-quality-receipt.mjs',
    'migrated-to-provider', ['ci.pr-quality'], [], [], { applicability: ['pr'] }),
  row('pr-ci-triad', 'scripts/acceptance-pr-ci-triad.mjs',
    'migrated-to-provider', ['ci.pr-ci-triad'], [], [], { applicability: ['pr'] }),
  row('pr-quality-cost-2917', 'scripts/acceptance-pr-quality-cost-study.mjs',
    'migrated-to-binding', ['ci.actions'], ['pr-quality-cost-2917'], [2917], { applicability: ['pr'] }),
  row('pr-qwen-fixture-3001', 'scripts/acceptance-qwen-3001-pr-evidence.mjs',
    'migrated-to-binding', ['store.records'], ['pr-qwen-original-review-3001'], [3001], { applicability: ['pr'] }),
  row('pr-pages-e2e-3195', 'scripts/acceptance-pr-pages-e2e-evidence.mjs',
    'migrated-to-binding', ['deployment.lane'], ['pr-pages-protocol-3195'], [3195], { applicability: ['pr'] }),
  row('pr-browser-repair-4117', 'scripts/acceptance-4117-pr-evidence.mjs',
    'migrated-to-binding', ['case.e2e'], ['pr-browser-repair-4117'], [4117], { applicability: ['pr'] }),
  row('pr-pages-migration-4448', 'scripts/acceptance-pr-pages-migration-evidence.mjs',
    'migrated-to-binding', ['deployment.lane'], ['pr-pages-migration-4448'], [4448], { applicability: ['pr'] }),
  row('pr-secret-routing-4533', 'scripts/acceptance-pr-quality-cost-study.mjs',
    'migrated-to-binding', ['ci.actions'], ['pr-secret-routing-4533'], [4533], { applicability: ['pr'] }),
  row('pr-original-staging-batch-2984', 'scripts/acceptance-staging-batch-pr-evidence.mjs',
    'migrated-to-binding', ['deployment.lane'], ['pr-original-staging-batch-2984'], [2984], { applicability: ['pr'] }),
  row('post-merge-direct-and-pr-runs', 'scripts/acceptance-ci-evidence.mjs',
    'migrated-to-provider', ['ci.actions'], []),
  row('post-merge-e2e-receipts', 'scripts/e2e-selected-run-receipt.mjs',
    'migrated-to-provider', ['ci.actions', 'case.e2e'], []),
  row('post-merge-case-readbacks', 'scripts/acceptance-case-readback-evidence.mjs',
    'migrated-to-provider', ['case.e2e'], []),
  row('deployment-attestations', 'scripts/deployment-identity-collect.mjs',
    'migrated-to-provider', ['deployment.lane'], []),
  row('agent-telemetry-and-store', 'scripts/acceptance-ci-evidence.mjs',
    'migrated-to-provider', ['store.records'], []),
  row('acceptance-sources-manifest', 'scripts/acceptance-sources.mjs',
    'retained-read-only-provider', ['source.acceptance-manifest'], [], [], { applicability: ['pr'] }),
]);

function bindingsForIssue(issue) {
  return SOURCE_BINDINGS.filter((binding) => binding.issues?.includes(issue));
}

function providerIdsForBindings(bindings) {
  return [...new Set(bindings.map((binding) => binding.provider))].sort();
}

function historicalRow(issue) {
  const bindings = bindingsForIssue(issue);
  const providerIds = bindings.length
    ? providerIdsForBindings(bindings)
    : [...(GENERIC_HISTORICAL_PROVIDERS.get(issue) ?? [])];
  const owner = bindings.length
    ? bindings[0].owner
    : providerIds.map((id) => providerOwner(id)).find(Boolean) ??
      'scripts/evidence/source-context.mjs';
  const stages = [...new Set(bindings.flatMap((binding) => binding.stages))].sort();
  return row('historical-' + issue, owner,
    bindings.length ? 'migrated-to-binding' : 'migrated-to-provider',
    providerIds, bindings.map((binding) => binding.id), [issue], {
      applicability: stages.length ? stages : ['post-merge'],
      source_identity: bindings.length
        ? 'historical Issue-scoped data binding over an authenticated source'
        : 'generic authenticated source provider',
      parity_fixture: bindings.length
        ? 'binding:' + bindings[0].id
        : 'scripts/evidence/architecture-selftest.mjs',
      current_consumers: 'Acceptance Agent through context.ci_evidence and evidence_summary',
      old_evidence_shape: 'per-Issue collector JSON/file branch',
      source_authority: 'trusted-main read-only GitHub/Git/Store authentication',
      generic_replacement: providerIds.join(',') +
        (bindings.length ? ' + binding codec' : ' source provider'),
      deleted_files_or_branches:
        'per-Issue collector workflow/CLI branch and duplicate file selection removed',
    });
}

function providerOwner(providerId) {
  const owners = {
    'ci.actions': 'scripts/evidence/providers/ci-actions.mjs',
    'ci.chrome-canary': 'scripts/evidence/providers/chrome-canary.mjs',
    'ci.chrome-native-extension': 'scripts/evidence/providers/chrome-native-extension.mjs',
    'git.lineage': 'scripts/evidence/providers/git-lineage.mjs',
    'case.e2e': 'scripts/evidence/providers/case-e2e.mjs',
    'deployment.lane': 'scripts/evidence/providers/deployment-lane.mjs',
    'store.records': 'scripts/evidence/providers/store-records.mjs',
    'knowledge.publication': 'scripts/evidence/providers/knowledge-publication.mjs',
    'artifact.provenance': 'scripts/evidence/providers/artifact-provenance.mjs',
  };
  return owners[providerId];
}

const EXPLICIT_LEDGER_ROWS = Object.freeze([
  ...BASELINE_ROWS,
  row('chrome-linux-canary', 'scripts/evidence/providers/chrome-canary.mjs',
    'retained-read-only-provider', ['ci.chrome-canary'], [], [], { applicability: ['pr'] }),
  row('native-chrome-extension', 'scripts/evidence/providers/chrome-native-extension.mjs',
    'retained-read-only-provider', ['ci.chrome-native-extension'], [], [], { applicability: ['pr'] }),
  row('quality-attempt-history', 'scripts/evidence/quality-history.mjs',
    'retained-read-only-provider', ['artifact.provenance'], ['quality-attempt-4927','quality-attempt-4932'], [4921],
    { applicability: ['post-merge'] }),
  row('quality-activation-health', 'scripts/ci/quality-plan-review.mjs',
    'retained-read-only-provider', ['artifact.provenance'], ['quality-activation-4936'], [4921],
    { applicability: ['post-merge'] }),
  row('automatic-quality-registry-history', 'scripts/evidence/quality-registry-history.mjs',
    'retained-read-only-provider', ['artifact.provenance'], ['automatic-quality-activation-5137'], [5137],
    { applicability: ['post-merge'] }),
  row('exact-workflow-jobs', 'scripts/evidence/workflow-job.mjs',
    'retained-read-only-provider', ['ci.actions'],
    ['cloudflare-staging-plan-4868', 'cloudflare-production-plan-4868',
      'cloudflare-bootstrap-inventory-4868'], [4868], { applicability: ['post-merge'] }),
  row('protected-quality-preflight-replay', 'scripts/evidence/quality-preflight-replay.mjs',
    'retained-read-only-provider', ['ci.actions'], ['protected-quality-preflight-5101'], [5101],
    { applicability: ['post-merge'] }),
  ...HISTORICAL_ADAPTER_ISSUES.map(historicalRow),
]);

// A new binding is admitted by a protected-maintenance policy PR, which may
// not also edit this non-policy inventory. Derive the ledger row from the
// binding declaration itself so the binding -> row coverage invariant holds
// without a second, review-only edit. Explicit rows above remain exact.
const explicitBindingIds = new Set(EXPLICIT_LEDGER_ROWS
  .flatMap((entry) => entry.binding_ids));

function derivedBindingRow(binding) {
  return row('binding-' + binding.id, binding.owner, 'migrated-to-binding',
    [binding.provider], [binding.id], binding.issues ?? [], {
      applicability: [...new Set(binding.stages)].sort(),
      source_identity: 'data binding over ' + binding.provider,
      parity_fixture: 'binding:' + binding.id,
      source_authority: 'trusted-main read-only source authentication',
      generic_replacement: binding.provider + ' + binding codec',
      deleted_files_or_branches:
        'per-Issue collector workflow/CLI branch and duplicate file selection removed',
    });
}

const DERIVED_BINDING_ROWS = Object.freeze(SOURCE_BINDINGS
  .filter((binding) => !explicitBindingIds.has(binding.id))
  .map(derivedBindingRow));

export const COLLECTOR_MIGRATION_LEDGER = Object.freeze([
  ...EXPLICIT_LEDGER_ROWS,
  ...DERIVED_BINDING_ROWS,
]);

function row(id, owner, disposition, providers, bindings, issues = [], extra = {}) {
  return Object.freeze({
    id,
    owner,
    disposition,
    provider_ids: Object.freeze(providers),
    binding_ids: Object.freeze(bindings),
    scoped_issues: Object.freeze(issues),
    source_family: providers.join('+'),
    applicability: Object.freeze(extra.applicability ?? ['pr', 'staging', 'post-merge']),
    source_identity: extra.source_identity ?? 'authenticated source owner',
    parity_fixture: extra.parity_fixture ?? 'scripts/evidence/selftest.mjs',
    current_consumers: extra.current_consumers ??
      'Acceptance Agent through context.ci_evidence and evidence_summary',
    old_evidence_shape: extra.old_evidence_shape ??
      'acceptance_ci_evidence compatibility field',
    source_authority: extra.source_authority ??
      'trusted-main read-only source authentication',
    generic_replacement: extra.generic_replacement ??
      (providers.join(',') + (bindings.length ? ' + binding codec' : ' source provider')),
    deleted_files_or_branches: extra.deleted_files_or_branches ?? 'none (retained owner)',
    residual_reason: extra.residual_reason ?? null,
    legacy_collector_removed: id !== 'acceptance-sources-manifest',
  });
}

// Compatibility export for older selftests/docs during the migration.
export const LEGACY_COLLECTOR_INVENTORY = COLLECTOR_MIGRATION_LEDGER;

export function ledgerDiagnostics() {
  const missingProviders = COLLECTOR_MIGRATION_LEDGER
    .filter((entry) => entry.disposition !== 'migrated-to-binding' &&
      entry.provider_ids.length === 0);
  const bindingIds = new Set(SOURCE_BINDINGS.map((binding) => binding.id));
  const missingBindings = COLLECTOR_MIGRATION_LEDGER
    .flatMap((entry) => entry.binding_ids)
    .filter((id) => !bindingIds.has(id));
  const groupedIssueRows = COLLECTOR_MIGRATION_LEDGER
    .filter((entry) => entry.scoped_issues.length > 1);
  return {
    baseline_inventory_rows: BASELINE_INVENTORY_ROWS,
    ledger_rows: COLLECTOR_MIGRATION_LEDGER.length,
    expanded_historical_issue_rows: EXPANDED_HISTORICAL_ISSUE_ROWS,
    binding_rows: BINDING_ROWS,
    derived_binding_rows: DERIVED_BINDING_ROWS.length,
    grouped_issue_rows: groupedIssueRows.map((entry) => entry.id),
    missing_providers: missingProviders.map((entry) => entry.id),
    missing_bindings: [...new Set(missingBindings)],
  };
}
