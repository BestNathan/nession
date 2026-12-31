import assert from 'node:assert/strict';
import test from 'node:test';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {execFileSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
import {automaticPolicyClasses,classifyPolicyEdits,classifyProtectedPolicy,expandableGate,isQualityPolicyFile} from './quality-policy-eligibility.mjs';
import {qualityProfiles} from './quality-scope.mjs';

const workflow='.github/workflows/ci-quality.yml';
const repository=fileURLToPath(new URL('../../',import.meta.url));
const before="jobs:\n  atomic-receipts:\n    needs: [scope, gate]\n    if: ${{ !cancelled() && needs.scope.result == 'success' }}\n";
const repaired=before.replace('[scope, gate]','[scope, gate, native-macos-check]');
const declaration=fs.readFileSync(new URL('../../'+expandableGate,import.meta.url),'utf8');
const expanded=declaration.replace("  'crates/**/*.rs'","  'crates/**/*.rs'\n  'fixtures/**/*.rs'");
const edit=(file,before,after)=>({file,before,after,mode:'100644'});

test('the retired native receipt dependency requires owner review',()=>{
  assert.equal(classifyPolicyEdits([edit(workflow,before,repaired)]),'review');
  assert.equal(classifyPolicyEdits([edit(workflow,before,repaired.replace('!cancelled()','false'))]),'review');
  assert.equal(classifyPolicyEdits([edit(workflow,before,repaired),edit('scripts/evidence/reader.mjs','a','b')]),'review');
  // Historical Registry records keep validating under their old class name.
  assert.ok(automaticPolicyClasses.includes('receipt-order'));
});

test('strict input expansion preserves code and every original declaration',()=>{
  const change=(after)=>classifyPolicyEdits([{...edit(expandableGate,declaration,after),mode:'100755'}]);
  assert.equal(change(expanded),'strict-input-expansion');
  assert.equal(change(expanded.replace('-- --check','')),'review');
  assert.equal(change(expanded.replace("  'crates/**/*.rs'\n",'')),'review');
  assert.equal(change(expanded.replace("'fixtures/**/*.rs'",'"$(command)"')),'review');
  assert.equal(change(expanded.replace("strict","loose")),'review');
});

test('automatic preparation rejects foreign repositories, stale revisions and unauthorized enrollments',async ()=>{
  const {verifyEnrollmentIdentity,verifyQueueIdentity}=await import('./quality-registry-automation.mjs');
  const repo={full_name:'BestNathan/nession'};
  const control='a'.repeat(40), candidate='b'.repeat(40), stale='c'.repeat(40);
  const pr={number:10,state:'open',draft:false,head:{repo,sha:candidate},base:{repo,ref:'main',sha:control}};
  const fixture={pr,event:{number:pr.number,pull_request:pr},control,
    main:{name:'main',protected:true,commit:{sha:control}}};
  assert.doesNotThrow(()=>verifyQueueIdentity(fixture));
  assert.throws(()=>verifyQueueIdentity({...fixture,main:{...fixture.main,commit:{sha:stale}}}),/Main moved/);
  assert.throws(()=>verifyQueueIdentity({...fixture,pr:{...pr,head:{repo,sha:stale}}}),/head changed/);
  assert.throws(()=>verifyQueueIdentity({...fixture,pr:{...pr,head:{...pr.head,repo:{full_name:'foreign/repo'}}}}));
  const owner={id:1}, other={id:2};
  const enrollment={owner,actor:owner,triggeringActor:owner,attempt:1};
  assert.doesNotThrow(()=>verifyEnrollmentIdentity(enrollment));
  assert.throws(()=>verifyEnrollmentIdentity({...enrollment,actor:other}),/must own/);
  assert.throws(()=>verifyEnrollmentIdentity({...enrollment,triggeringActor:other}),/must own/);
  assert.throws(()=>verifyEnrollmentIdentity({...enrollment,attempt:2}),/fresh first attempt/);
});

test('ordinary application files do not enter Quality policy qualification',()=>{
  for (const file of ['crates/nession-agent/src/lib.rs','web/src/App.tsx','docs/README.md']) {
    assert.equal(isQualityPolicyFile(file),false);
  }
  for (const file of [workflow,expandableGate,'scripts/ci/quality-plan-review.mjs','gates/run',
    'scripts/evidence/reader.mjs','scripts/ci/pr-qualification.mjs','.github/actions/example/action.yml']) {
    assert.equal(isQualityPolicyFile(file),true);
  }
});

test('an exceptional PR needs the latest non-dismissed owner approval at the exact source',async ()=>{
  const {exactOwnerReview}=await import('./quality-registry-automation.mjs');
  const user={id:5}, source='a'.repeat(40), previous='b'.repeat(40);
  const approved={id:6,user,state:'APPROVED',commit_id:source,submitted_at:'2026-12-08T00:00:00Z'};
  assert.equal(exactOwnerReview([approved],user,source).id,approved.id);
  assert.throws(()=>exactOwnerReview([approved],user,previous),/exact PR head/);
  assert.throws(()=>exactOwnerReview([approved],{id:7},source),/exact PR head/);
  assert.throws(()=>exactOwnerReview([approved,{...approved,state:'DISMISSED'}],user,source),/exact PR head/);
});

test('unrecognized workflow edits and executable mode changes require review',()=>{
  const prohibited=[
    '    permissions: write-all\n',
    '    continue-on-error: true\n',
    '    env:\n      CHECK_MODE: skip\n',
    '    steps:\n      - run: true\n',
  ];
  for (const clause of prohibited) {
    assert.equal(classifyPolicyEdits([edit(workflow,before,repaired+clause)]),'review',clause);
  }
  assert.equal(classifyPolicyEdits([{...edit(workflow,before,repaired),mode:'120000'}]),'review');
  assert.equal(classifyPolicyEdits([edit('.github/workflows/unknown.yml',before,repaired)]),'review');
});

test('qualification discovery and producer-authentication paths are distinct',async ()=>{
  const {inspectQualityWorkflowPr,inspectQualityWorkflowProducerPr}=await import('./quality-workflow-admission.mjs');
  const repo={full_name:'BestNathan/nession'};
  const base='a'.repeat(40), source='b'.repeat(40), dir='c'.repeat(40), contents='d'.repeat(40);
  const pr={number:10,changed_files:1,base:{repo,sha:base,ref:'main'},head:{repo,sha:source}};
  const tree=[{path:'.github',type:'tree',mode:'040000',sha:dir}];
  const blobs=new Map([
    [base,tree],[source,tree],[dir,[{path:'workflows',type:'tree',mode:'040000',sha:contents}]],
    [contents,[{path:'ci-quality.yml',type:'blob',mode:'100644',sha:'e'.repeat(40)}]],
  ]);
  const route=files=>async path=>{
    if (path.includes('/files?')) return files;
    if (path.includes('/compare/')) return {merge_base_commit:{sha:base}};
    return {truncated:false,tree:blobs.get(path.split('/').at(-1))};
  };
  const app=route([{filename:'web/src/App.tsx'}]);
  const policy=route([{filename:expandableGate}]);
  assert.equal(await inspectQualityWorkflowPr(pr,app),null);
  assert.deepEqual(await inspectQualityWorkflowPr(pr,policy),{base,source,exerciseBase:base});
  assert.equal(await inspectQualityWorkflowProducerPr(pr,policy),null);
  await assert.rejects(inspectQualityWorkflowPr(pr,route([])),/incomplete PR policy file inventory/);
  assert.deepEqual(await inspectQualityWorkflowPr(pr,route([
    {filename:'docs/obsolete-file.md',previous_filename:expandableGate},
  ])),{base,source,exerciseBase:base});
});

test('stage receipt rejects a forged producer, stale control, modified seal, or missing Gate job',async ()=>{
  const {protectedStageProof}=await import('./quality-registry-automation.mjs');
  const {digest}=await import('../../gates/lib/impact.mjs');
  const repository='BestNathan/nession', control='a'.repeat(40), source='b'.repeat(40), manifest='c'.repeat(64);
  const actor={id:11};
  const workflow='.github/workflows/release-staging-convergence.yml';
  const preflight=repository+'/.github/workflows/ci-quality-policy-preflight.yml@'+control;
  const pr={number:10,head:{sha:source}};
  const run={id:19,run_attempt:1,event:'pull_request_target',path:workflow,workflow_id:2,
    repository:{full_name:repository},head_repository:{full_name:repository},head_sha:source,actor,
    pull_requests:[{number:pr.number,head:{sha:source},base:{sha:control}}],
    referenced_workflows:[{path:preflight,sha:control,ref:'refs/heads/main'}]};
  const input={pr,event:{sender:actor},control,runId:'19',attempt:'1',manifest};
  const time='2026-12-08T00:00:00Z', end='2026-12-08T00:00:02Z';
  const payload={schemaVersion:1,kind:'quality-planner-qualification',repository,runId:'19',attempt:'1',
    control,active:control,base:control,source,candidate:source,manifest,workloadRequested:true,
    selected:1,selectedIds:['sample'],inline:[],
    matrix:{include:[{kind:'gate',id:'sample',ids:['sample'],runsOn:'ubuntu-24.04'}]}};
  const artifact={id:5,name:'quality-planner-qualification-19-1',digest:'sha256:'+'f'.repeat(64),
    size_in_bytes:127,workflow_run:{id:19,head_sha:source},created_at:'2026-12-08T00:00:01Z'};
  const proof={...payload,qualificationDigest:digest(payload)};
  const job=(id,name,steps)=>({id,name,run_id:19,run_attempt:1,head_sha:source,
    status:'completed',conclusion:'success',started_at:time,completed_at:end,labels:['ubuntu-24.04'],
    steps:steps.map(name=>({name,status:'completed',conclusion:'success'}))});
  const jobs=[
    job(1,'quality_preflight / inspect',['Authenticate observed planner outputs','Preserve authenticated planner exercise']),
    job(2,'quality_preflight / automatic_result',['Require the complete protected preflight']),
    job(3,'quality_preflight / Qualify Gate sample ['+proof.qualificationDigest+']',
      ['Verify source and protected runner','Execute planned Gates']),
  ];
  const read=({observed=run,attemptJobs=jobs}={})=>resource=>{
    if (resource.includes('/jobs?')) return {total_count:attemptJobs.length,jobs:attemptJobs};
    if (resource.includes('/artifacts?')) return {total_count:1,artifacts:[artifact]};
    return resource.startsWith('actions/workflows/') ? {id:2} : observed;
  };
  assert.equal((await protectedStageProof(input,read(),()=>proof)).artifact,5);
  await assert.rejects(protectedStageProof(input,read({observed:{...run,workflow_id:999}}),()=>proof),/workflow_id/);
  await assert.rejects(protectedStageProof(input,read({observed:{...run,
    referenced_workflows:[{path:preflight,sha:source,ref:'refs/heads/main'}]}}),()=>proof),/Expected values/);
  await assert.rejects(protectedStageProof({...input,event:{sender:{id:99}}},read(),()=>proof),/trigger actor/);
  await assert.rejects(protectedStageProof(input,read(),()=>({...proof,selected:0})),/unsealed/);
  await assert.rejects(protectedStageProof(input,read({attemptJobs:jobs.slice(0,2)}),()=>proof),/Gate jobs differ/);
});

const fixtureEnv=Object.fromEntries(Object.entries(process.env).filter(([key])=>!key.startsWith('GIT_')));
const git=(dir,...args)=>execFileSync('git',['-C',dir,...args],{
  env:{...fixtureEnv,GIT_CONFIG_GLOBAL:os.devNull,GIT_CONFIG_NOSYSTEM:'1'},encoding:'utf8',stdio:'pipe'});

function policyFixture(t) {
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),'quality-maintenance-'));
  t.after(()=>fs.rmSync(dir,{recursive:true,force:true}));
  const copy=file=>{
    fs.mkdirSync(path.dirname(path.join(dir,file)),{recursive:true});
    fs.copyFileSync(path.join(repository,file),path.join(dir,file));
  };
  for(const file of ['scripts/ci/quality-plan.mjs','scripts/ci/quality-scope.mjs',
    'scripts/ci/quality-impact.mjs','scripts/ci/quality-execution.mjs',
    'scripts/ci/quality-producers.mjs','scripts/ci/quality-lightweight.sh',
    'scripts/ci/quality-atomic-receipts.mjs','scripts/ci/quality-impact-receipts.mjs',
    'scripts/ci/quality-plan-outputs.mjs','scripts/evidence/quality-attempt.mjs',
    'scripts/evidence/reader.mjs','scripts/evidence/bindings.mjs',
    'gates/run','gates/lib/common.sh','gates/lib/catalog.mjs','gates/lib/impact.mjs',
    'gates/lib/scope.mjs','gates/lib/scope-rust.mjs','gates/lib/scope-web.mjs','gates/lib/scope-e2e.mjs',
    'scripts/e2e-full-applicability.mjs',workflow]) copy(file);
  fs.cpSync(path.join(repository,'gates/checks'),path.join(dir,'gates/checks'),{recursive:true});
  fs.cpSync(path.join(repository,'gates/suites'),path.join(dir,'gates/suites'),{recursive:true});
  git(dir,'init','-q');
  git(dir,'add','.');
  git(dir,'-c','user.name=Fixture','-c','user.email=fx@example.invalid','commit','-qm','baseline');
  const baseline=git(dir,'rev-parse','HEAD').trim();
  const write=(file,content)=>{
    fs.mkdirSync(path.dirname(path.join(dir,file)),{recursive:true});
    fs.writeFileSync(path.join(dir,file),content);
  };
  const candidate=()=>{
    git(dir,'add','.');
    git(dir,'-c','user.name=Fixture','-c','user.email=fx@example.invalid','commit','-qm','candidate');
    return git(dir,'rev-parse','HEAD').trim();
  };
  const reset=()=>{git(dir,'reset','--hard',baseline);git(dir,'clean','-fdq');};
  return {dir,baseline,write,candidate,reset};
}

test('protected maintenance admits isolated gate/test/data edits only',t=>{
  const {dir,baseline,write,candidate,reset}=policyFixture(t);
  const classify=()=>classifyProtectedPolicy(dir,baseline,candidate());

  const gate=fs.readFileSync(path.join(repository,expandableGate),'utf8');
  write(expandableGate,gate.replace('gate_main "$@"','# protected maintenance\ngate_main "$@"'));
  assert.deepEqual(classify(),{classification:'protected-maintenance',maintenance:true});
  reset();

  write('scripts/ci/quality-policy-eligibility.test.mjs','// maintenance test edit\n');
  assert.equal(classify().maintenance,true);
  reset();

  const suiteFile=qualityProfiles[0]+'.gates';
  const profile=path.join(dir,'gates/suites',suiteFile);
  const suiteBefore=fs.readFileSync(profile,'utf8');
  const gateIds=fs.readdirSync(path.join(repository,'gates/checks'))
    .filter(name=>name.endsWith('.sh')).map(name=>name.slice(0,-3));
  const enrolled=new Set(suiteBefore.trimEnd().split('\n'));
  const extra=gateIds.find(id=>!enrolled.has(id));
  write('gates/suites/'+suiteFile,suiteBefore.trimEnd()+'\n'+extra+'\n');
  assert.equal(classify().maintenance,true);
  reset();

  write('gates/suites/'+suiteFile,suiteBefore.trimEnd()+'\nnot-a-registered-gate\n');
  assert.equal(classify().maintenance,false);
  reset();

  write('gates/suites/'+suiteFile,suiteBefore.split('\n').slice(1).join('\n'));
  assert.equal(classify().maintenance,false);
  reset();

  write(expandableGate,gate.replace("  'crates/**/*.rs'\n",""));
  assert.equal(classify().maintenance,false);
  reset();

  write('scripts/ci/quality-plan.mjs',fs.readFileSync(path.join(repository,'scripts/ci/quality-plan.mjs'),'utf8')+'\n// driver edit\n');
  assert.equal(classify().maintenance,false);
  reset();

  write(workflow,fs.readFileSync(path.join(repository,workflow),'utf8')+'\n# workflow edit\n');
  assert.equal(classify().maintenance,false);
  reset();
});

test('bindings admit complete additive entries but not altered baselines',t=>{
  const {dir,baseline,write,candidate,reset}=policyFixture(t);
  const classify=()=>classifyProtectedPolicy(dir,baseline,candidate());
  const file='scripts/evidence/bindings.mjs';
  const original=fs.readFileSync(path.join(repository,file),'utf8');
  const entry="  // accepted historical source\n  Object.freeze({\n    repo:'BestNathan/nession', target:'main', prNumber:99999, runId:1, attempt:1,\n"+
    "    head:'"+'a'.repeat(40)+"', base:'"+'b'.repeat(40)+"',\n"+
    "    policySha:'"+'c'.repeat(40)+"', preflightRun:'1',\n"+
    "    digest:'"+'d'.repeat(64)+"',\n  }),\n";
  const marker='export const HISTORICAL_QUALITY_PR_SOURCES = Object.freeze([\n';
  write(file,original.replace(marker,marker+entry));
  assert.equal(classify().maintenance,true);
  reset();

  write(file,original.replace(marker,marker+entry.replace("runId:1","runId:2")));
  assert.equal(classify().maintenance,true);
  reset();

  const firstDigest=original.match(/digest:'([a-f0-9]{64})'/)[1];
  const altered=firstDigest[0]==='0'?'1':'0';
  write(file,original.replace(firstDigest,altered+firstDigest.slice(1)));
  assert.equal(classify().maintenance,false);
  reset();

  write(file,original+'\n// trailing code change\n');
  assert.equal(classify().maintenance,false);
});

test('inspectQualityRunnerProducerPr authenticates exact executable gates/run transitions only',async ()=>{
  const {inspectQualityRunnerProducerPr}=await import('./quality-workflow-admission.mjs');
  const repo={full_name:'BestNathan/nession'};
  const base='1'.repeat(40), source='2'.repeat(40), common='3'.repeat(40);
  const oldBlob='a'.repeat(40), newBlob='b'.repeat(40), mainSha='9'.repeat(40);
  const tree=entries=>({truncated:false,tree:entries});
  const entry=(p,sha,type='blob',mode='100755')=>({path:p,sha,type,mode});
  const trees=new Map([
    [base,tree([entry('gates','d'.repeat(40),'tree','040000')])],
    [source,tree([entry('gates','e'.repeat(40),'tree','040000')])],
    [common,tree([entry('gates','d'.repeat(40),'tree','040000')])],
    [mainSha,tree([entry('gates','e'.repeat(40),'tree','040000')])],
    ['d'.repeat(40),tree([entry('run',oldBlob,'blob','100755')])],
    ['e'.repeat(40),tree([entry('run',newBlob,'blob','100755')])],
  ]);
  const makeGet=(ancestor=base,protectedMain=true)=>async route=>{
    if (route.includes('/compare/')) return {merge_base_commit:{sha:ancestor}};
    if (route.endsWith('/branches/main')) return {protected:protectedMain,commit:{sha:mainSha}};
    const key=route.slice(route.lastIndexOf('/')+1);
    return trees.get(key);
  };
  const pr={number:5836,base:{repo,sha:base,ref:'main'},head:{repo,sha:source}};
  assert.deepEqual(await inspectQualityRunnerProducerPr(pr,makeGet()),
    {base,source,previousRunner:oldBlob,runner:newBlob,exerciseBase:base});
  assert.equal(await inspectQualityRunnerProducerPr({...pr,head:{repo,sha:base}},makeGet()),null);
  // Inherited unchanged runner from older merge base returns null.
  trees.set(common,tree([entry('gates','e'.repeat(40),'tree','040000')]));
  assert.equal(await inspectQualityRunnerProducerPr(pr,makeGet(common)),null);
  // Staging adoption of protected Main runner returns null; unapproved staging fails closed.
  const stagingPr={...pr,base:{...pr.base,ref:'staging'}};
  assert.equal(await inspectQualityRunnerProducerPr(stagingPr,makeGet(base,true)),null);
  await assert.rejects(inspectQualityRunnerProducerPr(stagingPr,makeGet(base,false)),/unprotected Main/);
  // Foreign repo rejected.
  await assert.rejects(inspectQualityRunnerProducerPr({...pr,head:{...pr.head,repo:{full_name:'evil/fork'}}},makeGet()),
    /Expected values/);
  // Non-executable mode rejected.
  trees.set('e'.repeat(40),tree([entry('run',newBlob,'blob','100644')]));
  await assert.rejects(inspectQualityRunnerProducerPr(pr,makeGet()),/executable Gate runner/);
});

test('verifyCandidateRunnerPreflight validates runner changes and rejects common.sh or broken runners',async t=>{
  const {verifyCandidateRunnerPreflight}=await import('./quality-plan-runner-preflight.mjs');
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),'runner-preflight-test-'));
  t.after(()=>fs.rmSync(dir,{recursive:true,force:true}));
  const makeRepo=(name)=>{
    const repoDir=path.join(dir,name);
    fs.mkdirSync(path.join(repoDir,'gates/lib'),{recursive:true});
    fs.mkdirSync(path.join(repoDir,'gates/checks'),{recursive:true});
    fs.mkdirSync(path.join(repoDir,'gates/suites'),{recursive:true});
    for (const file of ['gates/run','gates/catalog','gates/lib/common.sh','gates/lib/catalog.mjs','gates/lib/common-selftest.sh']) {
      fs.copyFileSync(path.join(repository,file),path.join(repoDir,file));
    }
    fs.writeFileSync(path.join(repoDir,'gates/run-selftest.sh'),'#!/usr/bin/env bash\nset -euo pipefail\ntest -x "$(dirname "$0")/run"\n',{mode:0o755});
    fs.writeFileSync(path.join(repoDir,'gates/checks/demo.sh'),[
      '#!/usr/bin/env bash',
      'set -euo pipefail',
      'GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"',
      'source "${GATE_DIR}/../lib/common.sh"',
      "GATE_ID='demo'",
      "GATE_NAME='Demo'",
      "GATE_COMMAND='true'",
      "GATE_SUCCESS='ok'",
      "GATE_FAILURE='fail'",
      "GATE_REPAIR='fix'",
      "GATE_OWNER='test'",
      "GATE_MATCH_MODE='strict'",
      "GATE_INPUTS=('demo')",
      "GATE_REQUIRES=('bash')",
      'gate_check() {',
      '  true',
      '}',
      'gate_main "$@"',
      '',
    ].join('\n'),{mode:0o755});
    fs.writeFileSync(path.join(repoDir,'gates/suites/s.gates'),'demo\n');
    git(repoDir,'init','-q');
    git(repoDir,'add','.');
    git(repoDir,'-c','user.name=Fixture','-c','user.email=fx@example.invalid','commit','-qm','init');
    return repoDir;
  };
  const control=makeRepo('control');
  const objects=makeRepo('objects');
  const runnerEntry=(repoDir,file)=>({
    file,
    mode:'100755',
    oid:git(repoDir,'hash-object',file).trim(),
  });
  const makeReport=(cDir,oDir)=>({
    baseline:{
      revision:git(cDir,'rev-parse','HEAD').trim(),
      objects:{runner:[runnerEntry(cDir,'gates/run'),runnerEntry(cDir,'gates/lib/common.sh')]},
    },
    candidate:{
      revision:git(oDir,'rev-parse','HEAD').trim(),
      objects:{runner:[runnerEntry(oDir,'gates/run'),runnerEntry(oDir,'gates/lib/common.sh')]},
    },
  });
  // Unchanged runner passes immediately.
  assert.equal(verifyCandidateRunnerPreflight(control,objects,makeReport(control,objects)).changed,false);

  // Valid modified gates/run passes both protected and candidate selftests and --validate.
  const runPath=path.join(objects,'gates/run');
  const origRun=fs.readFileSync(runPath,'utf8');
  fs.writeFileSync(runPath,origRun+'\n# harmless runner comment\n',{mode:0o755});
  git(objects,'add','gates/run');
  git(objects,'-c','user.name=Fixture','-c','user.email=fx@example.invalid','commit','-qm','valid-runner');
  assert.equal(verifyCandidateRunnerPreflight(control,objects,makeReport(control,objects)).changed,true);

  // Blob SHA mismatch fails closed.
  const badReport=makeReport(control,objects);
  badReport.candidate.objects.runner[0].oid='0'.repeat(40);
  assert.throws(()=>verifyCandidateRunnerPreflight(control,objects,badReport),/blob SHA mismatch/);

  // Modified gates/lib/common.sh fails closed.
  const commonPath=path.join(objects,'gates/lib/common.sh');
  const origCommon=fs.readFileSync(commonPath,'utf8');
  fs.writeFileSync(commonPath,origCommon+'\n# disallowed\n',{mode:0o755});
  git(objects,'add','gates/lib/common.sh');
  git(objects,'-c','user.name=Fixture','-c','user.email=fx@example.invalid','commit','-qm','bad-common');
  assert.throws(()=>verifyCandidateRunnerPreflight(control,objects,makeReport(control,objects)),
    /non-runner shared runtime component changed/);

  // Restore common.sh and test broken gates/run syntax fails closed.
  fs.writeFileSync(commonPath,origCommon,{mode:0o755});
  fs.writeFileSync(runPath,origRun+'\nif then\n',{mode:0o755});
  git(objects,'add','gates/lib/common.sh','gates/run');
  git(objects,'-c','user.name=Fixture','-c','user.email=fx@example.invalid','commit','-qm','syntax-err');
  assert.throws(()=>verifyCandidateRunnerPreflight(control,objects,makeReport(control,objects)),
    /syntax check failed/);

  // Valid syntax that fails protected selftest fails closed even if candidate selftest is weakened.
  fs.writeFileSync(runPath,'#!/usr/bin/env bash\nexit 0\n',{mode:0o755});
  fs.writeFileSync(path.join(control,'gates/run-selftest.sh'),'#!/usr/bin/env bash\ngrep -Fq "GATES_DIR" "$(dirname "$0")/run"\n',{mode:0o755});
  fs.writeFileSync(path.join(objects,'gates/run-selftest.sh'),'#!/usr/bin/env bash\nexit 0\n',{mode:0o755});
  git(control,'add','gates/run-selftest.sh');
  git(control,'-c','user.name=Fixture','-c','user.email=fx@example.invalid','commit','-qm','strict-selftest');
  git(objects,'add','gates/run','gates/run-selftest.sh');
  git(objects,'-c','user.name=Fixture','-c','user.email=fx@example.invalid','commit','-qm','weakened-runner');
  assert.throws(()=>verifyCandidateRunnerPreflight(control,objects,makeReport(control,objects)),
    /protected gates\/run-selftest\.sh failed/);
});
