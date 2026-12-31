#!/usr/bin/env node
// #1850: execute the REAL jq policy embedded in the privileged workflow,
// not a separate permissive JS predicate that might drift from production.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { spawnSync, execFileSync } from 'node:child_process';
import os from 'node:os';
import path from 'node:path';

const yaml=fs.readFileSync('.github/workflows/acceptance-postrun-waker.yml','utf8');
const match=yaml.match(/--argjson attempt "\$SOURCE_ATTEMPT" '\r?\n([\s\S]*?)' "\$RUNNER_TEMP\/source\.json"/);
assert.ok(match,'could not extract exact trusted source jq policy');
const policy=match[1];
const repo='BestNathan/nession',sha='a'.repeat(40);
const eventJob=yaml.match(/jobs:\r?\n  select:\r?\n    if: >-\r?\n([\s\S]*?)\r?\n    runs-on: /);
assert.ok(eventJob,'select-job trigger must be explicit');
const selectGuard=eventJob[1];
for(const guard of [
  "github.repository == 'BestNathan/nession'",
  "github.ref == 'refs/heads/main'",
  "github.event.workflow_run.event == 'push'",
  "github.event.workflow_run.head_branch == 'main'",
  "github.event.workflow_run.head_repository.full_name == github.repository",
  "github.event.workflow_run.conclusion == 'success'",
  "github.event.workflow_run.path != '.github/workflows/e2e-test-ingest.yml'",
])assert.ok(selectGuard.includes(guard),'missing early skip guard: '+guard);
assert.match(yaml,/jq -e 'length <= 30' <<< "\$issue_numbers"/);
assert.match(yaml,/jq -r 'unique\[\]' <<< "\$issue_numbers"/);
const stagingJob=yaml.match(/  select-staging:\r?\n    if: >-\r?\n([\s\S]*?)\r?\n    runs-on: /);
assert.ok(stagingJob,'select-staging trigger must be explicit');
for(const guard of [
  "github.repository == 'BestNathan/nession'",
  "github.ref == 'refs/heads/main'",
  "github.event.workflow_run.name == 'Deploy / Identity Ingest'",
  "github.event.workflow_run.path == '.github/workflows/deploy-identity-ingest.yml'",
  "github.event.workflow_run.event == 'workflow_run'",
  "github.event.workflow_run.event == 'schedule'",
  "github.event.workflow_run.event == 'push'",
  "github.event.workflow_run.head_repository.full_name == github.repository",
])assert.ok(stagingJob[1].includes(guard),'missing select-staging guard: '+guard);
const reconcileJob=yaml.match(/  reconcile-selected-e2e:\r?\n    if: >-\r?\n([\s\S]*?)\r?\n    runs-on: /);
assert.ok(reconcileJob&&reconcileJob[1].includes('github.event.workflow_run.head_repository.full_name == github.repository'),
  'reconcile-selected-e2e must guard head_repository');
assert.match(yaml,/git cat-file -e "\$SOURCE_SHA\^\{commit\}"/);
assert.match(yaml,/git merge-base --is-ancestor "\$SOURCE_SHA" HEAD/);
assert.match(yaml,/node scripts\/select-merged-agents\.mjs select/);
assert.match(yaml,/uses: BestNathan\/nession\/\.github\/workflows\/agent-sc-acceptance\.yml@main/);
assert.match(yaml,/issue_number: \$\{\{ matrix\.issue_number \}\}/);
assert.match(yaml,/target_ref: \$\{\{ needs\.select\.outputs\.target_sha \}\}/);
assert.match(yaml,/types: \[completed\]/);
assert.match(yaml,/workflow_run:\s*\n(?:[^\n]*\n)*?\s+branches: \[main\]/,
  'subscribe only to main upstream runs, not PR completion events');
assert.match(yaml,/workflows: \["Acceptance \/ Orchestrator", "CI \/ Run Store Fixture Evidence", "Store \/ Run Store Signed Checkpoint", "Store \/ Run Store Integrity Audit", "E2E \/ Tests", "E2E \/ Test Ingest", "E2E \/ Full Regression", "Deploy \/ Public Pages", "Deploy \/ Identity Ingest", "Release \/ Production"\]/);
assert.ok(selectGuard.includes("github.event.workflow_run.name != 'Deploy / Identity Ingest'"),
  "an ingester event must not be allowed through the existing merged-Main source path");
assert.match(yaml,/select-staging:\s*\n\s*if: >-[\s\S]*?github\.event\.workflow_run\.name == 'Deploy \/ Identity Ingest'/);
assert.match(yaml,/node scripts\/acceptance-staging-deployment-wake\.mjs verify/);
assert.match(yaml,/ACCEPTANCE_STAGE=staging/);
assert.match(yaml,/target_ref: \$\{\{ needs\.select-staging\.outputs\.target_sha \}\}/);
assert.match(yaml,/stage: staging/);
assert.match(yaml,/evaluate-staging:\s*\n\s*needs: select-staging/);
// A Not Required Full run concludes success with the `full` job skipped; only
// a real exact-SHA Full execution may wake release qualification.
assert.match(yaml,/Original Rekor audit Job did not execute successfully; no acceptance wake/);
assert.match(yaml,/\.name == "Read-only original Rekor checkpoint \+ forensic drill" and \.conclusion == "success"/);
assert.match(yaml,/Full Regression did not execute the Full browser job/);
assert.ok(yaml.includes('if [[ "$(jq -r .path "$RUNNER_TEMP/source.json")" == '+
  "'"+'.github/workflows/e2e-full-regression.yml'+"'"+' ]]; then'),
  'Full-job evidence gate must follow trusted workflow path, not a dynamic run name');
assert.match(yaml,/select\(\.name == "full" and \.conclusion == "success"\)/);
assert.match(yaml,/if: steps\.verify\.outputs\.wake == 'true'/);
assert.match(yaml,/ref: main/);
assert.match(yaml,/persist-credentials: false/);

const sources=[
  ['Acceptance / Orchestrator','.github/workflows/acceptance-orchestrator.yml'],
  ['CI / Run Store Fixture Evidence','.github/workflows/ci-run-store-fixture-evidence.yml'],
  ['Store / Run Store Signed Checkpoint','.github/workflows/store-run-store-anchor.yml'],
  ['Store / Run Store Integrity Audit','.github/workflows/store-run-store-integrity-audit.yml'],
  ['E2E / Tests','.github/workflows/e2e-tests.yml'],
  ['E2E / Full Regression','.github/workflows/e2e-full-regression.yml'],
  ['Deploy / Public Pages','.github/workflows/deploy-pages.yml'],
  ['Release / Production','.github/workflows/release-production.yml'],
];
function source(name,route) {
  return {id:123456,run_attempt:2,name,path:route,
    event:'push',head_branch:'main',head_sha:sha,
    status:'completed',conclusion:'success',
    repository:{full_name:repo},head_repository:{full_name:repo}};
}
function evaluate(run,{id=123456,attempt=2,expectedSha=sha}={}) {
  const r=spawnSync('jq',['-e','--arg','repo',repo,'--arg','sha',expectedSha,
    '--argjson','id',String(id),'--argjson','attempt',String(attempt),policy],
    {input:JSON.stringify(run),encoding:'utf8'});
  assert.equal(r.error,undefined,'jq runner unavailable');
  return r.status===0&&r.stdout.trim()==='true';
}
let passes=0,rejections=0;
for(const [name,route] of sources) {
  const good=source(name,route);
  assert.equal(evaluate(good),true,'canonical source should authorize: '+name);
  passes++;
  const rejects=[
    [{...good,id:234},{}],
    [{...good,run_attempt:3},{}],
    [good,{id:234}],
    [good,{attempt:3}],
    [{...good,repository:{full_name:'attacker/repo'}},{}],
    [{...good,head_repository:{full_name:'attacker/repo'}},{}],
    [{...good,name:'Other Workflow'},{}],
    [{...good,path:'.github/workflows/other.yml'},{}],
    [{...good,event:'pull_request'},{}],
    [{...good,event:'workflow_dispatch'},{}],
    [{...good,head_branch:'staging'},{}],
    [{...good,head_sha:'b'.repeat(40)},{}],
    [good,{expectedSha:'b'.repeat(40)}],
    [{...good,status:'queued'},{}],
    [{...good,status:'in_progress'},{}],
    [{...good,status:'completed',conclusion:'failure'},{}],
    [{...good,status:'completed',conclusion:'cancelled'},{}],
    [{...good,status:'completed',conclusion:'skipped'},{}],
    [{...good,status:'completed',conclusion:null},{}],
    [{...good,repository:null},{}],
  ];
  for(const [bad,settings] of rejects){
    assert.equal(evaluate(bad,settings),false,
      'must reject untrusted source '+name+': '+JSON.stringify(bad));
    rejections++;
  }
}
// Reject retired legacy CI-prefixed Store workflow identities (#5858).
for(const [legacyName,legacyPath] of [
  ['CI / Run Store Signed Checkpoint','.github/workflows/ci-run-store-anchor.yml'],
  ['CI / Run Store Integrity Audit','.github/workflows/ci-run-store-integrity-audit.yml'],
  ['Store / Run Store Signed Checkpoint','.github/workflows/ci-run-store-anchor.yml'],
  ['CI / Run Store Signed Checkpoint','.github/workflows/store-run-store-anchor.yml'],
  ['Store / Run Store Integrity Audit','.github/workflows/ci-run-store-integrity-audit.yml'],
  ['CI / Run Store Integrity Audit','.github/workflows/store-run-store-integrity-audit.yml'],
]) {
  assert.equal(evaluate(source(legacyName,legacyPath)),false,
    'must reject legacy/mismatched Store workflow identity: '+legacyName+' '+legacyPath);
  rejections++;
}
// Live GitHub REST behavior for a completed Main Full run uses dynamic
// `run-name` in both name/display_title, even when workflow YAML name is static.
const fullRoute='.github/workflows/e2e-full-regression.yml';
const dynamicFull=source('Full Regression main@'+sha,fullRoute);
assert.equal(evaluate(dynamicFull),true,
  'real successful Main Full run-name must authenticate using exact source SHA');
passes++;
for(const [bad,why] of [
  [{...dynamicFull,name:'Full Regression main@'+'b'.repeat(40)},'stale title SHA'],
  [{...dynamicFull,name:'Full Regression staging@'+sha},'non-main title'],
  [{...dynamicFull,name:'Convergence Full main@'+sha},'dispatched Full title'],
  [{...dynamicFull,name:'Untrusted Full'},'forged run name'],
  [{...dynamicFull,path:'.github/workflows/other.yml'},'untrusted path'],
  [{...dynamicFull,head_sha:'b'.repeat(40)},'untrusted source SHA'],
  [{...dynamicFull,event:'workflow_dispatch'},'untrusted event'],
]) {
  assert.equal(evaluate(bad),false,why+' must be rejected by real source jq');
  rejections++;
}
// Verify the Git ancestry gate is actually effective rather than only present
// as a string. This uses a disposable repository with no external connectivity.
const dir=fs.mkdtempSync(path.join(os.tmpdir(),'nession-postrun-wake-'));
try {
  const git=(...args)=>execFileSync('git',['-C',dir,...args],{encoding:'utf8'}).trim();
  git('init','-q');
  git('config','user.name','Acceptance Selftest');
  git('config','user.email','acceptance@example.invalid');
  fs.writeFileSync(path.join(dir,'a.txt'),'a');
  git('add','a.txt');git('commit','-qm','anchor');
  const first=git('rev-parse','HEAD');
  fs.writeFileSync(path.join(dir,'a.txt'),'b');
  git('add','a.txt');git('commit','-qm','descendant');
  const second=git('rev-parse','HEAD');
  assert.equal(spawnSync('git',['-C',dir,'merge-base','--is-ancestor',first,second]).status,0);
  assert.notEqual(spawnSync('git',['-C',dir,'merge-base','--is-ancestor',second,first]).status,0);
  assert.notEqual(spawnSync('git',['-C',dir,'merge-base','--is-ancestor','f'.repeat(40),second]).status,0);
} finally { fs.rmSync(dir,{recursive:true,force:true}); }
console.log('post-run E2E/Pages wake policy: '+passes+' authorized workflow fixtures, '+rejections+
  ' rejected identities, exact SHA ancestry tests and trusted evaluator path passed');

const { projectedIssueNumbers } = await import('./issue-e2e-closure-wake.mjs');
const e2eSource = {id: 9, run_attempt: 2, created_at: '2026-12-17T01:02:00Z',
  path: '.github/workflows/e2e-tests.yml', status: 'completed', conclusion: 'success',
  event: 'pull_request', repository: {full_name: repo}, head_repository: {full_name: repo}};
const scopedReceipts = {records: [
  {path: 'runs/2026-12-17/9-2/test/issue-e2e.json'},
  {path: 'runs/2026-12-17/9-2/test/projections/17.json'},
  {path: 'runs/2026-12-17/9-1/test/projections/18.json'},
  {path: 'runs/2026-12-17/9-2/test/projections/../../issues/19.json'},
]};
assert.deepEqual(projectedIssueNumbers(scopedReceipts, e2eSource), [17]);
assert.deepEqual(projectedIssueNumbers(scopedReceipts, {...e2eSource, conclusion: 'failure'}), []);
assert.deepEqual(projectedIssueNumbers(scopedReceipts, {...e2eSource, run_attempt: 3}), []);
assert.deepEqual(projectedIssueNumbers(scopedReceipts, {...e2eSource,
  head_repository: {full_name: 'foreign/repo'}}), []);
assert.match(yaml, /"E2E \/ Test Ingest"/);
assert.match(yaml, /reconcile-selected-e2e:[\s\S]*?issue-e2e-closure-wake\.mjs[\s\S]*?issue-lifecycle-reconcile\.mjs issue/);
