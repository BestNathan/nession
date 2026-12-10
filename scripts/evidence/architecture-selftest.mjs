#!/usr/bin/env node
// Deterministic positive/negative fixtures for the #4892 evidence architecture
// Gate. It proves that dedicated Issue-specific collection paths (including
// wrapped ones) are rejected while query scope and historical data bindings
// remain allowed, and that the representative migration scenarios still hold.

import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  SOURCE_BINDINGS,
  bindingsFor,
  COLLECTOR_MIGRATION_LEDGER,
  ledgerDiagnostics,
  createDefaultEvidenceRegistry,
} from './index.mjs';
import {
  bindingEvidence,
  providerResult,
  workflowEvidence,
} from './providers/provider-helpers.mjs';
import { ignoreLegacyCollectorInvocation } from './legacy-invocation.mjs';
import { validateEvidence } from './contract.mjs';
import { getCodec, resolveCodecResult } from './codecs.mjs';
import {
  GENERIC_SOURCE_MODULES,
  parseImports,
  scanEvidenceArchitecture,
} from './architecture-rules.mjs';

import {verifyHistoricalSource} from './quality-history.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const REPO = 'BestNathan/nession';
const SHA = 'd2a53cd02ddeb470a389dcb31697873cff8a53a7';
const SHA_OTHER = 'b'.repeat(40);

function scan(file, text) {
  return scanEvidenceArchitecture([{ file, text }]);
}

function expectRule(file, text, rule) {
  const violations = scan(file, text);
  assert.ok(violations.some((violation) => violation.rule === rule),
    'expected ' + rule + ' for ' + file + ', got ' +
    JSON.stringify(violations.map((violation) => violation.rule)));
}

function expectClean(file, text) {
  const violations = scan(file, text);
  assert.deepEqual(violations, [],
    'expected no violation for ' + file + ', got ' +
    JSON.stringify(violations.map((violation) => violation.rule)));
}

const reader = {
  now: () => new Date('2026-12-02T00:00:00Z'),
};

// ---------------------------------------------------------------------------
// Positive fixtures: legitimate query scope, data binding, validator reuse,
// codec bridge, provider collection, and compatibility projection.
// ---------------------------------------------------------------------------
expectClean('scripts/evidence/bindings.mjs', `
  export const SOURCE_BINDINGS = [
    { id: 'historical-4837', family: 'ci.actions', issues: [4837, 4569],
      stages: ['pr'], codec: 'historical', field: 'x', owner: 'scripts/a.mjs' },
  ];
`);

expectClean('scripts/evidence/providers/bridge-surface.mjs', `
  import { bindingsFor } from '../bindings.mjs';
  import { executeBindings } from '../codecs.mjs';
  export function createBridge() {
    return { id: 'bridge.source', supports() { return true; },
      async collect(query) {
        const bound = await executeBindings('ci.actions', query, {}, bindingsFor('ci.actions', query));
        return { evidence: bound.results };
      } };
  }
`);

expectClean('scripts/evidence/providers/generic.mjs', `
  import { bindingsFor } from '../bindings.mjs';
  import { executeBindings } from '../codecs.mjs';
  export function createGeneric() {
    return {
      id: 'generic.source',
      supports(query) { return ['pr', 'staging', 'post-merge'].includes(query.stage); },
      async collect(query, reader, options) {
        const bindings = bindingsFor('ci.actions', query);
        const bound = await executeBindings('ci.actions', query, {}, bindings);
        return { evidence: bound.results };
      },
    };
  }
`);

expectClean('scripts/evidence/codecs.mjs', `
  import { collectHistorical } from '../acceptance-historical-4837-evidence.mjs';
  export const codecs = { historical: () => collectHistorical({}) };
`);

expectClean('scripts/evidence/providers/repository-analytics.mjs', `
  import {
    collectRepositoryAnalyticsPublication,
    repositoryAnalyticsPublicationEvidence,
  } from '../../repository-analytics-acceptance-evidence.mjs';
  export function createAnalytics() {
    return {
      id: 'store.records',
      supports(query) { return query.stage === 'post-merge'; },
      async collect(query, reader) {
        const receipt = await collectRepositoryAnalyticsPublication({ query, reader });
        return repositoryAnalyticsPublicationEvidence(query, reader, receipt);
      },
    };
  }
`);

expectClean('scripts/evidence/providers/pages.mjs', `
  import { validPagesMigrationReceipt } from '../acceptance-pr-pages-migration-evidence.mjs';
  export function createPages() {
    return { id: 'pages', supports() { return true; },
      async collect() { return { evidence: [], valid: validPagesMigrationReceipt }; } };
  }
`);

expectClean('scripts/evidence/index.mjs', `
  import { normalizeCiEvidence } from '../acceptance-ci-evidence.mjs';
  export function buildLegacyCiEvidence(query, args) {
    return normalizeCiEvidence({ ...args, targetSha: query.target_sha });
  }
`);

expectClean('scripts/acceptance-executor.mjs', `
  import { collectCanonicalEvidence } from './evidence/index.mjs';
  export async function populateCanonicalEvidence(context) {
    return collectCanonicalEvidence(context.query, {});
  }
  async function prepareCommand(ciEvidenceFile) {
    if (ciEvidenceFile && ciEvidenceFile !== '-') {
      console.log('ignoring legacy ci-evidence file');
    }
    await populateCanonicalEvidence(context);
  }
`);

expectClean('.github/workflows/agent-sc-acceptance.yml', `
  - name: Checkout immutable authenticated Provider evidence
    if: inputs.stage == 'post-merge'
    uses: actions/checkout@v4
  - name: Prepare stage-specific immutable acceptance context
    run: node scripts/acceptance-executor.mjs prepare "\${ISSUE_NUMBER}" "\${TARGET_REF}" "-"
`);

// ---------------------------------------------------------------------------
// Negative fixtures: direct, wrapped, workflow, executor and CLI paths.
// ---------------------------------------------------------------------------
expectRule('scripts/evidence/providers/pr.mjs', `
  export function createPr() {
    return { id: 'pr', supports() { return true; },
      async collect(query) {
        if (query.issue_number === 2917) return collectCostStudy(query);
        return { evidence: [] };
      } };
  }
`, 'issue-routing');

expectRule('scripts/evidence/providers/map.mjs', `
  const collectors = { 2917: collectQualityCost, 4533: collectSecretRouting };
  return collectors[query.issue_number]();
`, 'issue-routing');

expectRule('scripts/evidence/providers/switch.mjs', `
  switch (query.issue_number) { case 3001: return collectQwen(query); }
`, 'issue-routing');

expectRule('scripts/evidence/source-context.mjs', `
  const issueAllowlist = issues: [1818, 1850, 2018];
`, 'issue-routing');

expectRule('scripts/evidence/providers/direct.mjs', `
  import { collectPrRegressionEvidence } from '../acceptance-4117-pr-evidence.mjs';
  export const collect = collectPrRegressionEvidence;
`, 'direct-collector-import');

expectRule('scripts/evidence/providers/wrapped.mjs', `
  import { getOriginalStagingPr } from '../acceptance-staging-batch-pr-evidence.mjs';
  export const collect = getOriginalStagingPr;
`, 'direct-collector-import');

expectRule('scripts/evidence/providers/issue-2917.mjs', `
  export function createIssue2917Provider() { return { id: 'issue-2917' }; }
`, 'issue-provider-name');

expectRule('scripts/evidence/providers/new-helper.mjs', `
  import { getNewSpecialEvidence } from '../../acceptance-new-feature.mjs';
  export const collect = getNewSpecialEvidence;
`, 'provider-dependency');

expectRule('scripts/evidence/providers/raw-records.mjs', `
  import { validateStoredRecord } from '../../repository-analytics/record.mjs';
  export const collect = validateStoredRecord;
`, 'provider-dependency');

expectRule('scripts/evidence/providers/wrapped-codec.mjs', `
  import { collectQwen } from '../codecs.mjs';
  export const collect = collectQwen;
`, 'codec-surface');

expectRule('scripts/evidence/providers/wrapped-binding.mjs', `
  import { SOURCE_BINDINGS } from '../bindings.mjs';
  export const collect = SOURCE_BINDINGS;
`, 'binding-surface');

expectRule('scripts/evidence/providers/rebuilt-envelope.mjs', `
  import { normalizeCiEvidence } from '../acceptance-ci-evidence.mjs';
  export function build(q, args) { return normalizeCiEvidence(args); }
`, 'compat-projection');

expectRule('scripts/evidence/providers/envelope.mjs', `
  import { buildLegacyCiEvidence } from '../index.mjs';
  export function build(query, args) { return buildLegacyCiEvidence(query, args); }
`, 'compat-projection');

expectRule('scripts/evidence/registry.mjs', `
  registry.register(createLegacyCiEvidenceEnvelopeProvider());
`, 'legacy-envelope');

expectRule('scripts/acceptance-ci-evidence.mjs', `
  if (command === 'collect-pr-quality') return collectCommand();
`, 'legacy-cli');

expectRule('.github/workflows/agent-sc-acceptance.yml', `
  run: node scripts/acceptance-ci-evidence.mjs collect-pr-quality
`, 'workflow-routing');

expectRule('.github/workflows/agent-sc-acceptance.yml', `
  run: echo "ci_evidence_file=\${RUNNER_TEMP}/evidence.json" >> "\${GITHUB_ENV}"
`, 'workflow-routing');

expectRule('.github/workflows/agent-sc-acceptance.yml', `
  if: inputs.issue_number == '2917'
`, 'workflow-routing');

expectRule('.github/workflows/agent-sc-acceptance.yml', `
  if [[ "\${ISSUE_NUMBER}" == 2917 ]]; then node collect; fi
`, 'workflow-routing');

expectRule('scripts/acceptance-executor.mjs', `
  const evidence = JSON.parse(fs.readFileSync(ciEvidenceFile, 'utf8'));
`, 'executor-legacy-read');

expectRule('scripts/acceptance-executor.mjs', `
  const context = buildAcceptanceContext(issue, stage);
`, 'executor-provider-entry');

expectRule('scripts/acceptance-ci-evidence.mjs', `
  async function main() { if (command === 'collect') return collectCommand(); }
`, 'cli-surface');

expectRule('scripts/acceptance-4117-pr-evidence.mjs', `
  if (mode === 'collect') writeReceipt(process.argv[3]);
`, 'owner-cli');

// ---------------------------------------------------------------------------
// Bounded legacy invocation compatibility: old GitHub reruns may invoke the
// retired command names, but the helper is a no-op and never collects.
// ---------------------------------------------------------------------------
{
  const originalError = console.error;
  const logged = [];
  console.error = (message) => { logged.push(String(message)); };
  try {
    assert.equal(ignoreLegacyCollectorInvocation('self-test'), false);
    assert.equal(ignoreLegacyCollectorInvocation('unrelated'), false);
    assert.equal(ignoreLegacyCollectorInvocation('collect'), true);
    assert.equal(ignoreLegacyCollectorInvocation('collect-pr-quality'), true);
    assert.equal(ignoreLegacyCollectorInvocation('collect-pr-fixture'), true);
    assert.equal(ignoreLegacyCollectorInvocation('collect-pr-secret-routing'), true);
    assert.equal(logged.length, 4);
    assert.ok(logged.every((line) => /accepted-and-ignored/.test(line)));
  } finally {
    console.error = originalError;
  }
}

// ---------------------------------------------------------------------------
// Live repository scan: the actual tree must satisfy every rule.
// ---------------------------------------------------------------------------
function listFiles(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...listFiles(full));
    else if (entry.name.endsWith('.mjs')) out.push(full);
  }
  return out;
}

const liveFiles = [...new Set([
  ...listFiles(path.join(ROOT, 'scripts/evidence')),
  ...SOURCE_BINDINGS.map((binding) => path.join(ROOT, binding.owner)),
  path.join(ROOT, 'scripts/acceptance-executor.mjs'),
  path.join(ROOT, 'scripts/acceptance-ci-evidence.mjs'),
  path.join(ROOT, '.github/workflows/agent-sc-acceptance.yml'),
])];
const liveSources = liveFiles.map((file) => ({
  file: path.relative(ROOT, file).split(path.sep).join('/'),
  text: fs.readFileSync(file, 'utf8'),
}));
const liveViolations = scanEvidenceArchitecture(liveSources);
assert.deepEqual(liveViolations, [],
  'live evidence architecture violations:\n' + JSON.stringify(liveViolations, null, 2));

// ---------------------------------------------------------------------------
// Migration ledger completeness and provider/binding ownership.
// ---------------------------------------------------------------------------
const registry = createDefaultEvidenceRegistry();
for (const row of COLLECTOR_MIGRATION_LEDGER) {
  assert.ok(row.provider_ids.length > 0, 'ledger row has no owner: ' + row.id);
  for (const providerId of row.provider_ids) {
    assert.ok(registry.has(providerId), 'ledger provider not registered: ' + providerId);
  }
  for (const bindingId of row.binding_ids) {
    assert.ok(SOURCE_BINDINGS.some((binding) => binding.id === bindingId),
      'ledger binding missing: ' + bindingId);
  }
  assert.ok(row.source_family.length > 0, 'ledger row has no source family: ' + row.id);
  assert.ok(row.applicability.length > 0, 'ledger row has no applicability: ' + row.id);
  assert.ok(row.parity_fixture.length > 0, 'ledger row has no parity fixture: ' + row.id);
  assert.ok(row.deleted_files_or_branches.length > 0,
    'ledger row has no deletion evidence: ' + row.id);
  for (const field of ['current_consumers', 'old_evidence_shape',
    'source_authority', 'generic_replacement']) {
    assert.ok(row[field].length > 0, 'ledger row missing ' + field + ': ' + row.id);
  }
  if (row.scoped_issues.length > 0) {
    assert.equal(row.scoped_issues.length, 1,
      'historical rows must be per-collector, not grouped: ' + row.id);
  }
  if (row.id !== 'acceptance-sources-manifest') {
    assert.equal(row.legacy_collector_removed, true,
      'replaced dedicated collector still present: ' + row.id);
  }
}
assert.equal(registry.has('legacy.ci-evidence-envelope'), false,
  'the parallel legacy envelope provider must not be registered');
for (const binding of SOURCE_BINDINGS) {
  assert.ok(binding.id && binding.family && binding.provider && binding.owner,
    'binding is missing identity/owner: ' + binding.id);
  assert.equal(binding.provider, binding.family,
    'binding family/provider must agree: ' + binding.id);
  assert.ok(registry.has(binding.provider),
    'binding references unregistered provider: ' + binding.id);
  assert.ok(typeof getCodec(binding.codec) === 'function',
    'binding references unregistered codec: ' + binding.id + '/' + binding.codec);
  assert.ok(binding.stages.length > 0 && binding.stages.every((stage) =>
    ['pr', 'staging', 'post-merge'].includes(stage)),
  'binding has invalid stages: ' + binding.id);
  assert.ok(binding.field, 'binding has no compatibility field: ' + binding.id);
  assert.ok(fs.existsSync(path.join(ROOT, binding.owner)),
    'binding owner file missing: ' + binding.owner);
}
const ledgerProviderIds = new Set(
  COLLECTOR_MIGRATION_LEDGER.flatMap((row) => row.provider_ids));
for (const provider of registry.list()) {
  assert.ok(ledgerProviderIds.has(provider.id),
    'registered provider has no migration-ledger row: ' + provider.id);
  assert.doesNotMatch(provider.id, /(?:^|[-.])issue[-._]?\d{2,5}(?:$|[-.])/i,
    'provider id must be source/type oriented, not Issue-named: ' + provider.id);
}
const stats = ledgerDiagnostics();
assert.equal(stats.baseline_inventory_rows, 19);
// Closed PRs can lose the run mapping; every independent snapshot still has to agree.
{
  const pin = {prNumber: 7, head: SHA, base: SHA_OTHER};
  const pr = {number: 7, base: {ref:'main',sha:SHA_OTHER,repo:{full_name:REPO}},
    head: {ref:'fixture',sha:SHA,repo:{full_name:REPO}}, merge_commit_sha:'c'.repeat(40)};
  const run = {conclusion:'success',pull_requests:[],head_branch:'fixture',head_repository:{full_name:REPO}};
  const merge = {sha:pr.merge_commit_sha,parents:[{sha:SHA_OTHER},{sha:SHA}]};
  verifyHistoricalSource(pin, REPO, pr, run, merge);
  assert.throws(()=>verifyHistoricalSource(pin, REPO, pr, run, {...merge,parents:[{sha:SHA}]}));
  assert.throws(()=>verifyHistoricalSource(pin, REPO, pr, {...run,head_branch:'other'}, merge));
  assert.throws(()=>verifyHistoricalSource(pin, REPO, pr, {...run,pull_requests:undefined}, merge));
  assert.throws(()=>verifyHistoricalSource({...pin,base:SHA}, REPO, pr, run, merge));
}
const qualityHistory = COLLECTOR_MIGRATION_LEDGER.filter(row =>
  ['quality-attempt-history', 'quality-activation-health', 'protected-quality-preflight-replay',
    'automatic-quality-registry-history'].includes(row.id));
assert.equal(qualityHistory.length, 4);
// exact-workflow-jobs + one derived row per binding outside the explicit inventory.
assert.equal(stats.ledger_rows,
  19 - 1 + stats.expanded_historical_issue_rows + qualityHistory.length + 1 +
    stats.derived_binding_rows);
assert.equal(stats.expanded_historical_issue_rows, 50);
assert.deepEqual(stats.grouped_issue_rows, []);
const historicalRows = COLLECTOR_MIGRATION_LEDGER
  .filter((row) => row.id.startsWith('historical-') &&
    row.scoped_issues.length === 1);
assert.equal(historicalRows.length, stats.expanded_historical_issue_rows,
  'every grouped historical adapter must have its own ledger row');
assert.equal(new Set(historicalRows.flatMap((row) => row.scoped_issues)).size,
  stats.expanded_historical_issue_rows, 'historical adapter coverage is incomplete');
// Ledger applicability must reflect the binding's real stages (staging
// collectors are not mislabeled post-merge-only).
for (const binding of SOURCE_BINDINGS) {
  if (!binding.issues?.length) continue;
  const rows = COLLECTOR_MIGRATION_LEDGER.filter((row) =>
    row.binding_ids.includes(binding.id));
  assert.ok(rows.length > 0, 'binding has no ledger row: ' + binding.id);
  for (const stage of binding.stages) {
    assert.ok(rows.some((row) => row.applicability.includes(stage)),
      'ledger applicability omits ' + stage + ' for ' + binding.id);
  }
}

assert.deepEqual(stats.missing_providers, []);
assert.deepEqual(stats.missing_bindings, []);
const coveredIssues = new Set(COLLECTOR_MIGRATION_LEDGER
  .flatMap((row) => row.scoped_issues));
for (const binding of SOURCE_BINDINGS) {
  for (const issue of binding.issues ?? []) {
    assert.ok(coveredIssues.has(issue),
      'binding Issue scope missing from migration ledger: ' + issue);
  }
}
const referencedBindings = new Set(COLLECTOR_MIGRATION_LEDGER
  .flatMap((row) => row.binding_ids));
for (const binding of SOURCE_BINDINGS) {
  assert.ok(referencedBindings.has(binding.id),
    'binding missing from migration ledger: ' + binding.id);
}

// ---------------------------------------------------------------------------
// Representative migration scenarios.
// ---------------------------------------------------------------------------
// #4837: a generic exact-head run stays a typed workflow fact with its real
// attempt; wrong SHA and invalid attempt produce no fact, not a default 1.
const baseRun = {
  id: 4837, run_attempt: 2, name: 'CI / Quality Gate',
  path: '.github/workflows/ci-quality.yml', event: 'push',
  head_sha: SHA, status: 'completed', conclusion: 'success',
};
const query = { repository: REPO, target_sha: SHA, stage: 'post-merge' };
const fact = workflowEvidence(query, reader, baseRun, 'ci-actions');
assert.equal(fact.payload.run_attempt, 2);
assert.equal(fact.payload.head_sha, SHA);
assert.equal(validateEvidence(fact, query).ok, true);
assert.equal(workflowEvidence(query, reader, { ...baseRun, run_attempt: 0 }, 'ci-actions'), null);
assert.equal(workflowEvidence(query, reader, { ...baseRun, head_sha: SHA_OTHER }, 'ci-actions'), null);
assert.equal(workflowEvidence(query, reader, { ...baseRun, event: undefined }, 'ci-actions'), null,
  'missing event must not become an unknown authoritative fact');
assert.equal(workflowEvidence(query, reader, { ...baseRun, name: undefined }, 'ci-actions'), null,
  'missing workflow name must not be inferred');
assert.equal(workflowEvidence(query, reader, { ...baseRun, status: 'mystery' }, 'ci-actions'), null,
  'unknown status must not become an authoritative fact');
assert.equal(workflowEvidence(query, reader, { ...baseRun, conclusion: 'mystery' }, 'ci-actions'), null,
  'unknown conclusion must not become an authoritative fact');

// A skipped exact-attempt run remains an explicit skipped fact.
const skipped = workflowEvidence(query, reader,
  { ...baseRun, status: 'completed', conclusion: 'skipped' }, 'ci-actions');
assert.equal(skipped.payload.conclusion, 'skipped');
assert.equal(validateEvidence(skipped, query).ok, true);

// Partial/not-applicable providers keep isolation and truncation visible.
const partial = providerResult({ evidence: [fact], errors: ['job read failed'] });
assert.equal(partial.status, 'partial');
assert.equal(partial.coverage.truncated, true);
assert.equal(partial.retryable, true);
const notApplicable = providerResult({ evidence: [], notApplicable: 1 });
assert.equal(notApplicable.status, 'not_applicable');
const truncated = providerResult({ evidence: [fact], truncated: true });
assert.equal(truncated.coverage.truncated, true);
assert.equal(truncated.coverage.complete, false);

// Codec return shapes normalize without losing the compatibility field: the
// Pages migration codec returns { value, pagesMigrationReceipt } and must still
// populate its legacy field while feeding the typed provider observation.
const pagesReceipt = { target_sha: SHA, pages_run: { id: 1, run_attempt: 1 } };
const pagesResolved = resolveCodecResult(
  { field: 'verified_pages_migration_4448' },
  { value: pagesReceipt, pagesMigrationReceipt: pagesReceipt });
assert.equal(pagesResolved.value, pagesReceipt);
assert.equal(pagesResolved.fields.verified_pages_migration_4448, pagesReceipt);
assert.equal(pagesResolved.pagesMigrationReceipt, pagesReceipt);
const fieldsResolved = resolveCodecResult({ field: 'unused' },
  { fields: { authenticated_convergence_writer_4059: pagesReceipt } });
assert.equal(fieldsResolved.value, pagesReceipt);
assert.equal(fieldsResolved.fields.authenticated_convergence_writer_4059, pagesReceipt);
const plainValue = { head_sha: SHA };
assert.deepEqual(resolveCodecResult({ field: 'plain' }, plainValue),
  { value: plainValue, fields: { plain: plainValue }, pagesMigrationReceipt: null });

// A codec must name an imported owner; a collector call without its import is
// an unregistered/undefined path that would fail only for one historical Issue.
const undefinedCollectorCalls = (source) => {
  const imported = new Set(parseImports(source).flatMap((entry) => entry.names));
  const local = new Set([...source.matchAll(/function\s+([A-Za-z0-9_]+)/g)]
    .map((match) => match[1]));
  return [...new Set([...source.matchAll(/\b(collect[A-Z][A-Za-z0-9_]*)\s*\(/g)]
    .map((match) => match[1]))]
    .filter((name) => !imported.has(name) && !local.has(name));
};
assert.deepEqual(undefinedCollectorCalls(
  'import { collectKnown } from "./owner.mjs"; collectKnown(); collectMissing();'),
  ['collectMissing']);
assert.deepEqual(undefinedCollectorCalls(
  'import { collectKnown } from "./owner.mjs"; collectKnown();'), []);
assert.deepEqual(undefinedCollectorCalls(
  fs.readFileSync(path.join(ROOT, 'scripts/evidence/codecs.mjs'), 'utf8')), [],
  'every codec collector call must resolve to an imported or local owner');

// Qwen chain and deployment lanes are data bindings selected by Issue scope;
// a provider never branches on that Issue number.
const QWEN_ANCHOR = '2d6f729b94cf4b8a0db73d9c5a60fd1284dd79ed';
const qwenQuery = { repository: REPO, target_sha: QWEN_ANCHOR, stage: 'pr', issue_number: 3001 };
assert.ok(bindingsFor('store.records', qwenQuery)
  .some((binding) => binding.id === 'pr-qwen-original-review-3001'));
const STAGING_ANCHOR = '91af0907d508224d55e469adfa6442f440b70432';
const deployQuery = { repository: REPO, target_sha: STAGING_ANCHOR, stage: 'pr', issue_number: 2984 };
assert.ok(bindingsFor('deployment.lane', deployQuery)
  .some((binding) => binding.id === 'pr-original-staging-batch-2984'));

// Discovered historical adapters (#1725 reporter replay, #1749 telemetry
// recovery/regression) are data bindings over generic providers.
const reporterQuery = { repository: REPO, target_sha: SHA, stage: 'post-merge',
  issue_number: 1725 };
assert.ok(bindingsFor('case.e2e', reporterQuery)
  .some((binding) => binding.id === 'reporter-e2e-rerun-1725'));
const telemetryQuery = { repository: REPO, target_sha: SHA, stage: 'post-merge',
  issue_number: 1749 };
assert.ok(bindingsFor('git.lineage', telemetryQuery)
  .some((binding) => binding.id === 'telemetry-recovery-1749'));
assert.ok(bindingsFor('git.lineage', telemetryQuery)
  .some((binding) => binding.id === 'workflow-regressions-1749'));

// Missing historical binding (#4569) is an absence, not a fabricated fact.
const noBinding = bindingsFor('case.e2e',
  { repository: REPO, target_sha: SHA, stage: 'post-merge', issue_number: 4569 });
assert.equal(noBinding.length, 0);

// A binding receipt carries a real digest and names its codec/owner, so the
// boolean `authenticated` summary is independently re-readable.
const qwenBinding = SOURCE_BINDINGS.find((binding) => binding.id === 'pr-qwen-original-review-3001');
const qwenEvidence = bindingEvidence(
  qwenQuery,
  reader,
  qwenBinding,
  { value: { head_sha: SHA_OTHER, status: 'pass' }, status: 'collected' });
assert.equal(qwenEvidence.kind, 'source.observation');
assert.equal(qwenEvidence.authoritative, true);
assert.match(qwenEvidence.relation.proof, /codec=pr-qwen-original-review-3001|codec=/);
assert.match(qwenEvidence.relation.proof, /receipt_sha256=[a-f0-9]{64}/);
assert.match(qwenEvidence.payload.receipt_sha256, /^[a-f0-9]{64}$/);
assert.equal(qwenEvidence.relation.kind, 'authenticated_lineage');
assert.equal(validateEvidence(qwenEvidence, qwenQuery).ok, true);

// Replay/wrong-target facts cannot claim exactness. A binding whose receipt
// SHA differs from the target is authenticated lineage, never an exact target.
assert.notEqual(qwenEvidence.relation.kind, 'exact_target');

// A receipt with no authenticated subject SHA and no declared anchor is
// rejected, never silently attributed to the target SHA.
const noAnchorBinding = SOURCE_BINDINGS.find((binding) => !binding.anchor_sha);
assert.ok(noAnchorBinding, 'a no-anchor binding fixture must exist');
assert.equal(bindingEvidence(
  { repository: REPO, target_sha: SHA, stage: noAnchorBinding.stages[0], issue_number: noAnchorBinding.issues?.[0] },
  reader,
  noAnchorBinding,
  { value: { status: 'pass' }, status: 'collected' }), null);

// Generic source modules remain an explicit allowlist; new historical modules
// must arrive through codecs, not direct provider imports.
assert.ok(GENERIC_SOURCE_MODULES.has('acceptance-ci-evidence.mjs'));
assert.equal(GENERIC_SOURCE_MODULES.has('acceptance-4117-pr-evidence.mjs'), false);

console.log('evidence architecture self-test: issue-routing rejection, ' +
  'wrapped-collector rejection, ledger completeness, #4837, #4569, native ' +
  '30x attempt 2, Qwen chain, deployment, replay/wrong-attempt, ' +
  'partial/skipped fixtures passed');
