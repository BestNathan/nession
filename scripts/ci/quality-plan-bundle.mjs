// Read an immutable policy proposal as Git data. This preflight runs from the
// reviewing checkout and does not import any module from the inspected revision.
import assert from 'node:assert/strict';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {digest,repositoryGit} from '../../gates/lib/impact.mjs';
import {comparePolicies,loadQualityPolicy,workflow} from './quality-impact.mjs';

import {auditGateArchitecture,hasProtectedChromeRoute} from './gate-architecture.mjs';
import {planOutputs} from './quality-plan-outputs.mjs';

const components = {
  planner: ['scripts/ci/quality-plan.mjs','scripts/ci/quality-scope.mjs'],
  selector: ['scripts/ci/quality-impact.mjs','gates/lib/catalog.mjs','gates/lib/impact.mjs'],
  dispatch: [workflow,'scripts/ci/quality-execution.mjs'],
  producers: ['scripts/ci/quality-producers.mjs','scripts/ci/quality-lightweight.sh'],
  verifier: ['scripts/ci/quality-atomic-receipts.mjs','scripts/ci/quality-impact-receipts.mjs',
    'scripts/evidence/quality-attempt.mjs','scripts/evidence/reader.mjs'],
  runner: ['gates/run','gates/lib/common.sh'],
  obligations: ['gates/checks','gates/suites'],
};

const git = (root,...args) => repositoryGit(root,args).toString('utf8').trimEnd();

function inspectRouting(dispatch) {
  // A policy can change the workflow, but an unrecognized output mapping has
  // to be reviewed alongside a new version of this reader before qualification.
  const match = /^  scope:\n[\s\S]*?^    outputs:\n((?:      [^\n]+\n)+)    steps:$/m.exec(dispatch);
  assert.ok(match,'missing scope output contract');
  const sources = {base:'changed.outputs.base',head:'changed.outputs.head',policy:'policy.outputs.sha'};
  const optionalSources = {plan_attempt:'policy.outputs.plan_attempt'};
  for (const name of planOutputs) sources[name]='plan.outputs.'+name;
  const allowedSources = {...sources, ...optionalSources};
  const declared = new Set();
  for (const line of match[1].trimEnd().split('\n')) {
    const field = /^      (\w+): \$\{\{ steps\.(\w+\.outputs\.\w+) \}\}$/.exec(line);
    assert.ok(field,'unrecognized scope output declaration');
    assert.ok(!declared.has(field[1]),'duplicate scope output '+field[1]);
    assert.equal(field[2],allowedSources[field[1]],'wrong producer for '+field[1]);
    declared.add(field[1]);
  }
  const requiredDeclared = [...declared].filter(name => !Object.hasOwn(optionalSources, name)).sort();
  assert.deepEqual(requiredDeclared,Object.keys(sources).sort(),'incomplete scope output contract');
  for (const reference of dispatch.matchAll(/needs\.scope\.outputs\.(\w+)/g)) {
    assert.ok(declared.has(reference[1]),'undeclared scope output '+reference[1]);
  }
  return Object.fromEntries([...declared].sort().map(name => [name, allowedSources[name]]));
}

export function inspectBundle(root, revision) {
  assert.match(revision,/^[a-f0-9]{40}$/,'expected full policy commit SHA');
  assert.equal(git(root,'cat-file','-t',revision),'commit','policy revision must be a commit');
  const objects = {};
  for (const [role,paths] of Object.entries(components)) {
    const entries=git(root,'ls-tree',revision,'--',...paths).split('\n');
    objects[role]=paths.map(file=>{
      const row=entries.find(entry=>entry.split('\t')[1]===file);
      assert.ok(row,'missing '+role+' component '+file);
      const [mode,type,oid]=row.split('\t')[0].split(' ');
      const isTree=role==='obligations';
      assert.equal(type,isTree?'tree':'blob','special '+role+' component '+file);
      const executable=['gates/run','gates/lib/common.sh','scripts/ci/quality-lightweight.sh'].includes(file);
      assert.equal(mode,isTree?'040000':executable?'100755':'100644','unexpected mode for '+file);
      return {file,mode,oid};
    });
  }
  const schemaFile='scripts/ci/quality-plan-outputs.mjs';
  const schemaEntry=git(root,'ls-tree',revision,'--',schemaFile);
  if (schemaEntry) {
    const schema=/^100644 blob ([a-f0-9]{40})\t/.exec(schemaEntry);
    assert.ok(schema,'invalid output contract component');
    objects.outputSchema=[{file:schemaFile,mode:'100644',oid:schema[1]}];
  } else {
    assert.ok(!git(root,'show',revision+':scripts/ci/quality-plan.mjs').includes('./quality-plan-outputs.mjs'),
      'missing output contract module');
    objects.outputSchema=objects.planner.filter(entry=>entry.file==='scripts/ci/quality-plan.mjs');
  }
  const scopeFiles=['gates/lib/scope.mjs','gates/lib/scope-rust.mjs','gates/lib/scope-web.mjs'];
  const e2eScopeFile='gates/lib/scope-e2e.mjs';
  const scopeEntries=git(root,'ls-tree',revision,'--',...scopeFiles,e2eScopeFile).split('\n').filter(Boolean);
  if (scopeEntries.length) {
    const activeScopeFiles=[...scopeFiles];
    if (scopeEntries.some(entry=>entry.split('\t')[1]===e2eScopeFile)) {
      activeScopeFiles.push(e2eScopeFile);
    } else {
      assert.ok(!git(root,'show',revision+':gates/lib/scope.mjs').includes('./scope-e2e.mjs'),
        'missing scopeSelector component '+e2eScopeFile);
    }
    objects.scopeSelector=activeScopeFiles.map(file=>{
      const row=scopeEntries.find(entry=>entry.split('\t')[1]===file);
      assert.ok(row,'missing scopeSelector component '+file);
      const [mode,type,oid]=row.split('\t')[0].split(' ');
      assert.equal(type,'blob','special scopeSelector component '+file);
      assert.equal(mode,'100644','unexpected mode for '+file);
      return {file,mode,oid};
    });
  } else {
    assert.ok(!git(root,'show',revision+':scripts/ci/quality-plan.mjs').includes('gates/lib/scope.mjs'),
      'missing execution scope planner module');
  }
  const outputs=inspectRouting(git(root,'show',revision+':'+workflow));
  const manifest={schemaVersion:1,revision,tree:git(root,'rev-parse',revision+'^{tree}'),objects,outputs};
  return {...manifest,manifestDigest:digest(manifest)};
}

// Reviewed compatibility migrations for #5837 (SC-01 input narrowing and
// SC-02 loose -> strict transitions). This allowlist is read exclusively from
// the trusted reviewing checkout; candidate code is never executed.
const LOOSE_TO_STRICT = Object.freeze({
  modeTransition: Object.freeze({from: 'loose', to: 'strict'}),
});

const LOOSE_TO_STRICT_GATE_IDS = Object.freeze([
  'acceptance-admission-selftest',
  'acceptance-agent-selftest',
  'acceptance-case-ingest-selftest',
  'acceptance-cases-contract',
  'acceptance-ci-evidence-selftest',
  'acceptance-event-consumer-selftest',
  'acceptance-event-deployment-selftest',
  'acceptance-event-publisher-selftest',
  'acceptance-event-relay-selftest',
  'acceptance-executor-selftest',
  'acceptance-layout-contract',
  'acceptance-lifecycle-selftest',
  'acceptance-postrun-waker-selftest',
  'acceptance-quota-recovery-selftest',
  'acceptance-runtime-contract',
  'acceptance-webhook-recovery-selftest',
  'acr-mirror-deadline-selftest',
  'agent-checkpoint-store',
  'agent-provider-contract',
  'agent-workflow-telemetry',
  'build-cache-verifier',
  'ci-pr-routing-selftest',
  'cloudflare-site-dns-selftest',
  'controller-bug-dispatch-selftest',
  'controller-dispatch-selftest',
  'controller-request-selftest',
  'deployment-identity-selftest',
  'detector-selftest-coverage',
  'dispatch-intent-selftest',
  'e2e-browser-report-selftest',
  'e2e-cli-discovery',
  'e2e-cli-selftest',
  'e2e-failure-analysis-selftest',
  'e2e-full-stack-runtime-selftest',
  'e2e-observation-collector-selftest',
  'e2e-run-ingest-negative-selftest',
  'e2e-run-ingest-selftest',
  'e2e-selected-report-selftest',
  'e2e-test-run-ingest-selftest',
  'e2e-tests-catalog',
  'evidence-architecture',
  'gate-consumer-parity',
  'ghcr-gitops-separation',
  'gitops-host-contract-selftest',
  'gitops-seal-required-selftest',
  'gitops-storage-contract-selftest',
  'gitops-tls-contract-selftest',
  'issue-audit-agent-selftest',
  'issue-audit-cursor-selftest',
  'issue-contract-selftest',
  'issue-e2e-assertion-evidence-selftest',
  'issue-e2e-contract-selftest',
  'issue-e2e-import-selftest',
  'issue-e2e-obligations-selftest',
  'issue-e2e-plan-selftest',
  'issue-e2e-projector-selftest',
  'issue-e2e-verification-selftest',
  'issue-environment-policy-selftest',
  'knowledge-ledger-contract',
  'mcp-secret-preflight-readback-selftest',
  'merge-conflict-resolution-probe',
  'parallel-gateway-contract',
  'repo-health-selftest',
  'repo-metrics-selftest',
  'requirement-acceptance-selftest',
  'run-record-artifact-evidence-selftest',
  'run-record-index-contract-selftest',
  'run-store-integrity',
  'run-store-inventory',
  'staging-promotion-source-selftest',
  'task-result-ingest-selftest',
  'task-runner-selftest',
  'terminal-attach-resume-selftest',
  'trusted-case-discovery-selftest',
  'web-build-artifact-selftest',
  'worker-preflight-selftest',
  'workflow-conventions',
  'worktree-target-seed',
]);

export const APPROVED_GATE_MIGRATIONS = Object.freeze({
  'gate-runtime-contract': Object.freeze({
    removeInputs: Object.freeze(['crates/**', 'web/src/**']),
    requireInputs: Object.freeze([
      'gates/**',
      '.githooks/**',
      'scripts/gate-router-selftest.mjs',
      'Cargo.toml',
      'crates/*/Cargo.toml',
      'web/eslint*',
      'web/eslint-plugin-nession/**',
      'web/package*.json',
      'web/pnpm-lock.yaml',
      'web/vite.config.ts',
      'web/tsconfig*.json',
      'design/**',
      'skills/**',
      'scripts/check-codegen-drift.sh',
      'scripts/filtered-test.sh',
      'scripts/filtered-web-test.sh',
      'scripts/check-coverage.sh',
      'scripts/protocol-gate-selftest.sh',
      'scripts/check-design-tokens-selftest.sh',
      'scripts/ci/quality-impact*.mjs',
    ]),
  }),
  'test-isolation-selftest': Object.freeze({
    removeInputs: Object.freeze(['crates/**', 'scripts/**', 'e2e/**', '.github/**', 'web/src/**']),
    requireInputs: Object.freeze([
      'scripts/check-test-isolation-selftest.sh',
      'scripts/check-test-isolation.sh',
      'scripts/check-test-isolation.mjs',
      'scripts/test-runtime.sh',
      'scripts/sweep-test-sessions.sh',
      'scripts/test-runtime-inventory.mjs',
      'scripts/tmux-run-socket.sh',
      'e2e/acceptance/shared/control-mode-cases.cjs',
      'docs/engineering/test-runtime-inventory.json',
    ]),
  }),
  'tmux-socket-isolation-selftest': Object.freeze({
    removeInputs: Object.freeze([
      'crates/**/*.rs',
      'justfile',
      'scripts/**/*.ts',
      'scripts/**/*.js',
      'scripts/**/*.sh',
      'scripts/**/*.yml',
      'scripts/**/*.yaml',
      'e2e/**/*.ts',
      'e2e/**/*.js',
      'e2e/**/*.sh',
      'e2e/**/*.yml',
      'e2e/**/*.yaml',
      'deploy/**/*.ts',
      'deploy/**/*.js',
      'deploy/**/*.sh',
      'deploy/**/*.yml',
      'deploy/**/*.yaml',
    ]),
    requireInputs: Object.freeze([
      'scripts/check-tmux-socket-selftest.sh',
      'scripts/check-tmux-socket.sh',
      'scripts/check-tmux-socket.mjs',
    ]),
  }),
  'design-token-boundary-selftest': Object.freeze({
    removeInputs: Object.freeze([
      'web/**/*.js',
      'web/**/*.mjs',
      'web/**/*.cjs',
      'web/**/*.jsx',
      'web/**/*.ts',
      'web/**/*.tsx',
    ]),
    requireInputs: Object.freeze([
      'scripts/check-design-tokens*.sh',
      'web/src/product/terminal/capsule/**',
      'web/eslint*',
      'web/eslint-plugin-nession/**',
      'web/tsconfig*.json',
      'design/generated/**',
      'design/scripts/visual-token-drift.mjs',
      'design/scripts/local-css-variables.mjs',
      'design/scripts/recipe-style-owners.mjs',
      'design/contracts/visual-token-debt.json',
    ]),
  }),
  'protocol-json-contract': Object.freeze({
    removeInputs: Object.freeze(['crates/**/*.rs', 'crates/**/*.ts', 'crates/**/*.tsx', 'web/src/**']),
    requireInputs: Object.freeze([
      'scripts/protocol-gate.mjs',
      'web/src/generated/protocol/**',
      'crates/nession-protocol/**',
      'crates/nession-protocol-codegen/**',
      'crates/nession-server/src/server/handler/routes.rs',
      'crates/nession-server/src/server/handler/mod.rs',
      'crates/nession-server/src/server/web_client_registry.rs',
      'crates/nession-agent/src/connection/server_client.rs',
      'crates/nession-agent/src/server/websocket.rs',
      'crates/nession-agent/src/extension.rs',
      'crates/nession-agy/src/agent.rs',
      'crates/nession-chrome/src/agent.rs',
      'crates/nession-claude-code/src/agent.rs',
      'crates/nession-git/src/agent.rs',
      'crates/nession-github/src/agent.rs',
    ]),
  }),
  ...Object.fromEntries(LOOSE_TO_STRICT_GATE_IDS.map(id => [id, LOOSE_TO_STRICT])),
});

// Evaluate whether a Gate's mode transition or declared-input removal is
// covered by a reviewed compatibility migration. Fails closed on every
// unlisted transition, strict -> loose downgrade, empty inputs, or missing
// replacement input.
export function evaluateGateMigration(gate, next, migrations = APPROVED_GATE_MIGRATIONS) {
  const blockers = [];
  const migration = Object.hasOwn(migrations, gate.id) ? migrations[gate.id] : null;
  const nextInputs = Array.isArray(next.inputs)
    ? next.inputs.filter(input => typeof input === 'string' && input.trim().length > 0)
    : [];
  const required = migration?.requireInputs ?? [];
  const missingRequired = required.filter(input => !nextInputs.includes(input));

  if (gate.mode !== next.mode) {
    const allowedModeTransition =
      migration?.modeTransition?.from === 'loose' &&
      migration?.modeTransition?.to === 'strict' &&
      gate.mode === 'loose' &&
      next.mode === 'strict' &&
      nextInputs.length > 0 &&
      missingRequired.length === 0;
    if (!allowedModeTransition) {
      blockers.push({id: gate.id, reason: 'changed-match-mode'});
    }
  }

  const removed = gate.inputs.filter(input => !nextInputs.includes(input));
  if (removed.length) {
    const allowedRemove = new Set(migration?.removeInputs ?? []);
    const unapproved = removed.filter(input => !allowedRemove.has(input));
    const allowedInputRemoval =
      allowedRemove.size > 0 &&
      unapproved.length === 0 &&
      required.length > 0 &&
      missingRequired.length === 0 &&
      nextInputs.length > 0;
    if (!allowedInputRemoval) {
      blockers.push({
        id: gate.id,
        reason: 'removed-declared-input',
        removed: unapproved.length ? unapproved : removed,
        ...(missingRequired.length ? {missingRequired} : {}),
      });
    }
  }

  return blockers;
}

export function compareBundles(root,baselineSha,candidateSha) {
  const baseline=inspectBundle(root,baselineSha);
  const candidate=inspectBundle(root,candidateSha);
  const before=loadQualityPolicy(root,baselineSha);
  const after=loadQualityPolicy(root,candidateSha);
  const {blockers}=comparePolicies(before,after);
  // Ordinary PR planning can retain the old obligations via a union. Once a
  // new baseline is active that union disappears, so loss of a declared input
  // or change of mode requires a separate reviewed compatibility migration.
  const proposed=new Map(after.gates.map(gate=>[gate.id,gate]));
  for (const gate of before.gates) {
    const next=proposed.get(gate.id);
    if (!next) continue;
    blockers.push(...evaluateGateMigration(gate,next));
  }
  for (const problem of auditGateArchitecture(root, candidateSha, {
    requireChrome: hasProtectedChromeRoute(root, baselineSha),
    protectedGates: before.gates,
  })) {
    blockers.push({id:'gate-architecture',reason:problem});
  }
  return {schemaVersion:1,baseline,candidate,blockers};
}

if (process.argv[1] && path.resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  const [root,baseline,candidate]=process.argv.slice(2);
  const result=compareBundles(root,baseline,candidate);
  console.log(JSON.stringify(result,null,2));
  if (result.blockers.length) process.exitCode=1;
}
