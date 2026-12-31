#!/usr/bin/env node
// #1690: prevent silently weakening the real post-merge fixture evidence owner.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { execFileSync } from 'node:child_process';
const workflow=fs.readFileSync('.github/workflows/ci-run-store-fixture-evidence.yml','utf8');
const catalog=fs.readFileSync('scripts/workflow-conventions.mjs','utf8');
assert.match(workflow,/^name: CI \/ Run Store Fixture Evidence$/m);
assert.match(workflow,/^on:\n  push:\n    branches: \[main\]/m);
const pushArea=workflow.split('  push:')[1]?.split('  repository_dispatch:')[0]??'';
assert.ok(pushArea,'missing main push event');
assert.doesNotMatch(pushArea,/^    paths(?:-ignore)?:/m,
  'path-filtered fixture evidence strands unrelated new main SHAs as Pending');
const waker=fs.readFileSync('.github/workflows/acceptance-postrun-waker.yml','utf8');
assert.match(waker,/workflows: \["Acceptance \/ Orchestrator", "CI \/ Run Store Fixture Evidence", "Store \/ Run Store Signed Checkpoint", "Store \/ Run Store Integrity Audit", "E2E \/ Tests", "E2E \/ Test Ingest", "E2E \/ Full Regression", "Deploy \/ Public Pages", "Deploy \/ Identity Ingest", "Release \/ Production"\]/,
  'postmerge acceptance must be awakened after exact-main-SHA fixture success');
for(const [name,source] of [
  ['Acceptance / Orchestrator','.github/workflows/acceptance-orchestrator.yml'],
  ['CI / Run Store Fixture Evidence','.github/workflows/ci-run-store-fixture-evidence.yml'],
  ['Store / Run Store Signed Checkpoint','.github/workflows/store-run-store-anchor.yml'],
  ['Store / Run Store Integrity Audit','.github/workflows/store-run-store-integrity-audit.yml'],
  ['E2E / Tests','.github/workflows/e2e-tests.yml'],
  ['E2E / Full Regression','.github/workflows/e2e-full-regression.yml'],
  ['Deploy / Public Pages','.github/workflows/deploy-pages.yml'],
  ['Release / Production','.github/workflows/release-production.yml'],
]){
  // Full Regression has a dynamic Main run-name in GitHub REST. Preserve
  // both the exact-SHA dynamic identity and the canonical workflow path.
  const paired = name === 'E2E / Full Regression'
    ? waker.includes('(.name == "E2E / Full Regression" or') &&
      waker.includes('.name == ("Full Regression main@" + $sha)) and') &&
      waker.includes('.path == "'+source+'"')
    : waker.includes('.name == "'+name+'" and') &&
      waker.includes('.path == "'+source+'"');
  assert.ok(paired,
    'waker must authenticate the workflow name/path pair, not name alone: '+name);
}
assert.match(waker,/\.id == \$id and \.run_attempt == \$attempt and/,
  'Waker must authenticate exact GitHub run ID and attempt');
assert.match(waker,/\.repository\.full_name == \$repo and \.head_repository\.full_name == \$repo and/,
  'Waker must reject cross-repo source or head');
assert.match(waker,/\.event == "push" and \.head_branch == "main" and/,
  'Waker only accepts main-push workflow completions');
assert.match(waker,/github\.event\.workflow_run\.event == 'push'/);
assert.match(waker,/github\.event\.workflow_run\.conclusion == 'success'/);
assert.match(waker,/git merge-base --is-ancestor/);
assert.match(waker,/Read-only original Rekor checkpoint \+ forensic drill/);
assert.match(waker,/Original Rekor audit Job did not execute successfully; no acceptance wake/);

assert.match(workflow,/^  repository_dispatch:\n    types: \[nession-run-store-fixture-evidence\]/m);
assert.doesNotMatch(workflow,/^  workflow_dispatch:/m);
assert.match(workflow,/^permissions:\n  contents: read$/m);
assert.doesNotMatch(workflow,/contents: write|actions: write|secrets\.RUN_STORE_WRITER|create-github-app-token|push origin/);
assert.match(workflow,/github\.ref == 'refs\/heads\/main'/);
assert.match(workflow,/ref: \$\{\{ github\.sha \}\}/);
assert.match(workflow,/persist-credentials: false/);
assert.match(workflow,/\.\/gates\/run agent-checkpoint-store run-store-integrity/);
assert.match(workflow,/RUN_STORE_CAS_EVIDENCE_OUTPUT:/);
assert.match(workflow,/RUN_STORE_AGENT_FIXTURE_EVIDENCE_OUTPUT:/);
assert.ok(workflow.includes('store-fixture-evidence/agent-store.json'));
const producer=fs.readFileSync('scripts/run-store-agent-disposable-selftest.mjs','utf8');
const collector=fs.readFileSync('scripts/acceptance-run-store-agent-fixture-evidence.mjs','utf8');
assert.match(producer,/writeAgentStoreFixtureEvidence/);
assert.match(producer,/pointer_cas_sequence:'v1_to_v2_to_v3_authorized'/);
assert.match(producer,/stale_pointer_cas:'rejected_before_refresh'/);
assert.match(producer,/public_git_secret_bytes:'absent_in_all_tracked_blobs'/);
assert.ok(collector.includes('agent-store.json'));
assert.match(collector,/collectRunStoreFixtureEvidence/);
assert.match(collector,/production_agent_store_provisioned:false/);
assert.match(workflow,/store-fixture-evidence\/cas-matrix\.json/);
assert.match(workflow,/path: \$\{\{ runner\.temp \}\}\/store-fixture-evidence\/\s*$/m);
assert.doesNotMatch(workflow,/scripts\/run-store-fixture-evidence-selftest\.mjs/,
  '#5451 duplicate standalone selftest step must stay retired; run-store-integrity Gate owns it');
assert.match(workflow,/status:"fixture_pass"/);
assert.match(workflow,/real_agent_store:"not_provisioned"/);
assert.match(workflow,/external_anchor:"not_provisioned"/);
assert.match(workflow,/if: always\(\)/);
assert.match(catalog,/ci-run-store-fixture-evidence\.yml', 'CI \/ Run Store Fixture Evidence'/);
execFileSync(process.execPath,['scripts/acceptance-postrun-waker-selftest.mjs'],{stdio:'inherit'});
console.log('Main-only read-only agent-store fixture evidence contract: trusted ref, no App credentials, no production writes or external anchor assertions passed');
