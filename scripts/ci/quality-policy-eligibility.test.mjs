import assert from 'node:assert/strict';
import test from 'node:test';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {execFileSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
import {classifyPolicyEdits,classifyProtectedPolicy,expandableGate,isQualityPolicyFile} from './quality-policy-eligibility.mjs';
import {qualityProfiles} from './quality-scope.mjs';

const workflow='.github/workflows/ci-quality.yml';
const repository=fileURLToPath(new URL('../../',import.meta.url));
const before="jobs:\n  atomic-receipts:\n    needs: [scope, gate]\n    if: ${{ !cancelled() && needs.scope.result == 'success' }}\n";
const repaired=before.replace('[scope, gate]','[scope, gate, native-macos-check]');
const declaration=fs.readFileSync(new URL('../../'+expandableGate,import.meta.url),'utf8');
const expanded=declaration.replace("  'crates/**/*.rs'","  'crates/**/*.rs'\n  'fixtures/**/*.rs'");
const edit=(file,before,after)=>({file,before,after,mode:'100644'});

test('only the exact receipt ordering repair qualifies',()=>{
  assert.equal(classifyPolicyEdits([edit(workflow,before,repaired)]),'receipt-order');
  assert.equal(classifyPolicyEdits([edit(workflow,before,repaired.replace('!cancelled()','false'))]),'review');
  assert.equal(classifyPolicyEdits([edit(workflow,before,repaired),edit('scripts/evidence/reader.mjs','a','b')]),'review');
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

test('ordinary Main PRs use only a complete immutable comparison to skip policy qualification',async ()=>{
  const {inspectQualityWorkflowPr}=await import('./quality-workflow-admission.mjs');
  const repo={full_name:'BestNathan/nession'};
  const base='a'.repeat(40), source='b'.repeat(40);
  const pr={number:10,changed_files:1,base:{repo,sha:base,ref:'main'},head:{repo,sha:source}};
  const compare=`/repos/BestNathan/nession/compare/${base}...${source}?per_page=1&page=1`;
  const result={status:'ahead',base_commit:{sha:base},merge_base_commit:{sha:base},
    files:[{filename:'web/src/App.tsx',status:'modified'}]};
  const read=async path=>{
    assert.equal(path,compare,'ordinary PR should only read the exact comparison');
    return result;
  };
  assert.equal(await inspectQualityWorkflowPr(pr,read,base),null);
  assert.equal(await inspectQualityWorkflowPr({...pr,changed_files:0},async path=>{
    assert.equal(path,compare);
    return {...result,files:[]};
  },base),null,'a commit with an empty diff still uses ordinary qualification');

  let reads=[];
  const fallback=next=>async path=>{
    reads.push(path);
    if (path===compare) return next;
    throw Error('existing policy qualification path reached');
  };
  const policyOrAmbiguous=[
    {...result,files:[{filename:expandableGate,status:'modified'}]},
    {...result,files:[{filename:'docs/moved.md',previous_filename:expandableGate,status:'renamed'}]},
    {...result,files:[{filename:'docs/moved.md',status:'renamed'}]},
    {...result,files:[]},
    {...result,files:[{filename:'web/src/App.tsx',status:'unknown'}]},
    {...result,base_commit:{sha:source}},
    {...result,status:'diverged',merge_base_commit:{sha:'c'.repeat(40)}},
  ];
  for (const next of policyOrAmbiguous) {
    reads=[];
    await assert.rejects(inspectQualityWorkflowPr(pr,fallback(next),base),/existing policy qualification path reached/);
    assert.equal(reads[0],compare);
  }
  for (const [candidate,control] of [[pr,source],[{...pr,changed_files:300},base]]) {
    reads=[];
    await assert.rejects(inspectQualityWorkflowPr(candidate,fallback(result),control),/existing policy qualification path reached/);
    assert.ok(!reads.includes(compare),'stale control or capped comparison must use the existing path');
  }
  await assert.rejects(inspectQualityWorkflowPr(pr,async path=>{
    if (path===compare) throw Error('comparison unavailable');
    throw Error('existing policy qualification path reached');
  },base),/existing policy qualification path reached/);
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
    'gates/run','gates/lib/common.sh','gates/lib/catalog.mjs','gates/lib/impact.mjs',workflow]) copy(file);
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
