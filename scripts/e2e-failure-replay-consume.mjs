#!/usr/bin/env node
// Trusted main publisher consumes only exact authenticated selected replay
// artifacts. Recompute results; never trust producer summary or release Pass.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {planReplay,resultReplay} from './e2e-failure-replay.mjs';
import {makeProfile,validateProfile,caseSetDigest} from './e2e-failure-replay-profile.mjs';
import {fingerprint} from './e2e-failure-admission.mjs';
import {recordE2EFailureObservation,currentSelectedFailureReplay,currentSelectedReplayRelevance} from './lib/agent/orchestration/e2e-failure-ledger.mjs';
import {readFailureAdmission,recordSelectedFailureReplay} from './lib/agent/orchestration/e2e-failure-ledger.mjs';
const REPO='BestNathan/nession',WF='.github/workflows/e2e-failure-replay.yml',SHA=/^[a-f0-9]{40}$/,FP=/^e2e1:[a-f0-9]{64}$/;
const positive=n=>Number.isSafeInteger(n)&&n>0;
const sha=b=>createHash('sha256').update(b).digest('hex');
function fail(m){throw Error('selected replay intake: '+m);}
export function authenticate({run,workflow,jobs,artifact,archiveDigest,plan,report,assertions,profile=null}) {
  if(run?.repository?.full_name!==REPO||run?.head_repository?.full_name!==REPO||run?.path!==WF||
     run.head_branch!=='main'||!['push','schedule','workflow_dispatch'].includes(run.event)||
     (run.event==='workflow_dispatch'&&run.actor?.login!=='BestNathan')||
     run.status!=='completed'||!['success','failure'].includes(run.conclusion)||
     !positive(run.id)||!positive(run.run_attempt)||!SHA.test(run.head_sha??'')||
     !Number.isFinite(Date.parse(run.updated_at??''))||workflow?.id!==run.workflow_id||workflow?.path!==WF)fail('untrusted run or workflow');
  if(jobs?.total_count!==jobs?.jobs?.length||jobs.jobs.length!==1)fail('incomplete replay job inventory');
  const j=jobs.jobs[0];
  if(j.name!=='replay'||j.run_id!==run.id||j.run_attempt!==run.run_attempt||j.head_sha!==run.head_sha||
     j.status!=='completed'||!['success','failure'].includes(j.conclusion))fail('wrong replay job');
  const step=name=>j.steps.filter(x=>x.name===name&&x.status==='completed');
  for(const name of ['Plan bounded canonical replay','Prepare canonical browser runtime'])if(step(name).length!==1||step(name)[0].conclusion!=='success')fail('missing successful '+name);
  for(const name of ['Execute selected test IDs once in the canonical runtime','Collect diagnostic replay evidence even when a test failed'])if(step(name).length!==1||!['success','failure'].includes(step(name)[0].conclusion))fail('missing executed '+name);
  const name='selected-failure-replay-'+run.id+'-'+run.run_attempt;
  if(artifact?.name!==name||artifact.expired!==false||artifact.workflow_run?.id!==run.id||
     artifact.workflow_run?.head_sha!==run.head_sha||!positive(artifact.id)||!/^sha256:[a-f0-9]{64}$/.test(artifact.digest??'')||
     artifact.digest!=='sha256:'+archiveDigest)fail('artifact binding or digest mismatch');
  if(plan?.target_sha!==run.head_sha||plan.mode!=='selected'||!Array.isArray(plan.rows)||plan.rows.length>10000||
     !Array.isArray(plan.selected)||plan.selected.length>16||!plan.selected.length||
     plan.rows.filter(x=>x.selected).length>128||new Set(plan.rows.map(x=>x.fingerprint)).size!==plan.rows.length||
     plan.rows.some(x=>!FP.test(x.fingerprint??'')))fail('invalid selected replay plan');
  const result=resultReplay({plan,report,assertions,runId:run.id,attempt:run.run_attempt,observedMainSha:run.head_sha});
  if(result.report_error||!result.rows.some(x=>x.selected&&x.selected_result))fail('missing complete execution evidence');
  let profileDigest=null;
  if(profile!==null){
    if(step('Capture comparable replay execution profile').length!==1||
       step('Capture comparable replay execution profile')[0].conclusion!=='success')fail('missing trusted profile capture step');
    profileDigest=validateProfile(profile,{run,plan});
  }
  return result.rows.filter(x=>x.selected&&x.selected_result).map(x=>{
    const cases=profileDigest?caseSetDigest(report,x.test_id,x.selected_result):null;
    return {
    fingerprint:x.fingerprint,epoch:x.epoch,test_id:x.test_id,source:x.source,target_sha:run.head_sha,
    plan_digest:plan.plan_digest,run_id:run.id,run_attempt:run.run_attempt,completed_at:run.updated_at,
    artifact_id:artifact.id,artifact_digest:artifact.digest,
    relevance:x.current_relevance==='reproduced-current'?'reproduced-at-target':x.current_relevance,
    ...(cases?{execution_profile:{profile_digest:profileDigest,case_set_digest:cases,outcome:x.selected_result.result}}:{})
    };
  });
}
function gh(args,maxBuffer=16*1024*1024){return execFileSync('gh',args,{maxBuffer,timeout:120000,stdio:['ignore','pipe','pipe']});}
function api(ep){return JSON.parse(gh(['api','repos/'+REPO+'/'+ep]));}
function boundedJson(zip,entry){
  const b=execFileSync('unzip',['-p',zip,entry],{maxBuffer:32*1024*1024,timeout:30000,stdio:['ignore','pipe','pipe']});
  return JSON.parse(b);
}
function consume(store,runId,attempt){
  const run=api('actions/runs/'+runId+'/attempts/'+attempt);
  const workflow=api('actions/workflows/'+run.workflow_id);
  const jobs=api('actions/runs/'+runId+'/attempts/'+attempt+'/jobs?per_page=100');
  const artifacts=api('actions/runs/'+runId+'/artifacts?per_page=100');
  if(artifacts.total_count!==artifacts.artifacts.length)fail('incomplete artifact inventory');
  const candidates=artifacts.artifacts.filter(a=>a.name==='selected-failure-replay-'+runId+'-'+attempt&&!a.expired);
  if(candidates.length!==1)fail('missing/ambiguous exact artifact');
  const artifact=candidates[0];
  if(!positive(artifact.size_in_bytes)||artifact.size_in_bytes>128*1024*1024)fail('artifact exceeds replay intake budget');
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),'replay-intake-'));
  try{
    const zip=path.join(dir,'artifact.zip'),bytes=gh(['api','repos/'+REPO+'/actions/artifacts/'+artifact.id+'/zip'],128*1024*1024);
    fs.writeFileSync(zip,bytes,{flag:'wx'});
    const names=execFileSync('unzip',['-Z1',zip],{encoding:'utf8',maxBuffer:4*1024*1024,timeout:30000}).trim().split('\n');
    const json=(name,optional=false)=>{const matches=names.filter(x=>x.split('/').at(-1)===name);
      if(optional&&!matches.length)return null;
      if(matches.length!==1||matches[0].startsWith('/')||matches[0].split('/').includes('..')||!/^[a-zA-Z0-9_./-]+$/.test(matches[0]))fail('ambiguous or unsafe evidence entry');
      return boundedJson(zip,matches[0]);};
    const receipts=authenticate({run,workflow,jobs,artifact,archiveDigest:sha(bytes),
      plan:json('replay-plan.json'),report:json('replay-report.json'),assertions:json('replay-assertions.json'),profile:json('replay-profile.json',true)});
    let changed=0;
    for(const r of receipts){
      const state=readFailureAdmission(store,r.fingerprint);
      const s=state.state;
      if(!s||s.epoch!==r.epoch||s.latest_observation?.run_id!==r.source.run_id||
         s.latest_observation?.run_attempt!==r.source.run_attempt||s.latest_observation?.target_sha!==r.source.target_sha)continue;
      // A previously consumed exact attempt is immutable. A newer classifier
      // may recognize more evidence, but must never replace its old receipt.
      // Only skip the exact same authenticated target/plan/artifact binding;
      // other same-run conflicts remain ledger errors.
      const prior=s.selected_replay;
      if(prior?.run_id===r.run_id&&prior.run_attempt===r.run_attempt&&
         prior.target_sha===r.target_sha&&prior.plan_digest===r.plan_digest&&
         prior.artifact_id===r.artifact_id&&prior.artifact_digest===r.artifact_digest&&
         prior.relevance===r.relevance&&!prior.execution_profile&&r.execution_profile)continue;
      if(!recordSelectedFailureReplay(store,r,{expectedVersion:state.version}).replayed)changed++;
    }
    return {run_id:runId,attempt,received:receipts.length,changed};
  }finally{fs.rmSync(dir,{recursive:true,force:true});}
}
function selfTest(){
  const sha40='a'.repeat(40),d='b'.repeat(64);
  const run={id:1,run_attempt:1,repository:{full_name:REPO},head_repository:{full_name:REPO},path:WF,head_branch:'main',event:'push',status:'completed',conclusion:'failure',head_sha:sha40,workflow_id:2,updated_at:'2026-12-05T00:00:00Z'};
  const steps=['Plan bounded canonical replay','Prepare canonical browser runtime','Execute selected test IDs once in the canonical runtime','Collect diagnostic replay evidence even when a test failed'].map(name=>({name,status:'completed',conclusion:'success'}));
  const input={run,workflow:{id:2,path:WF},jobs:{total_count:1,jobs:[{name:'replay',run_id:1,run_attempt:1,head_sha:sha40,status:'completed',conclusion:'failure',steps}]},artifact:{id:3,name:'selected-failure-replay-1-1',expired:false,workflow_run:{id:1,head_sha:sha40},digest:'sha256:'+d},archiveDigest:d};
  assert.throws(()=>authenticate({...input,run:{...run,head_branch:'staging'}}),/untrusted/);
  assert.throws(()=>authenticate({...input,archiveDigest:'f'.repeat(64)}),/digest/);
  assert.throws(()=>authenticate({...input,jobs:{total_count:2,jobs:input.jobs.jobs}}),/inventory/);
  assert.throws(()=>authenticate({...input,artifact:{...input.artifact,expired:true}}),/artifact/);
  assert.throws(()=>authenticate(input),/plan/);
  const id='fixture-visual-app',sig={assertion_code:'playwright_unexpected',stable_frame:id+'.spec.ts:10:2',affected_invariant:id,environment_specific:false};
  const fp=fingerprint({test_id:id,kind:'assertion_failed',...sig}).fingerprint;
  const original={authenticated:true,source:{repository:REPO,workflow_path:'.github/workflows/e2e-full-regression.yml',event:'schedule',branch:'main',conclusion:'failure',run_id:9,run_attempt:1,target_sha:'c'.repeat(40),completed_at:'2026-12-04T00:00:00Z',acceptance_record_path:'runs/'+'c'.repeat(40)+'/full-regression/9-1.json'},artifact:{id:9,digest:'sha256:'+d},classification:'candidate_test_failure',results:[{test_id:id,kind:'assertion_failed',actionable:true,...sig}]};
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'replay-receipt-'));
  try{
    recordE2EFailureObservation(root,original,{now:'2026-12-04T00:01:00Z'});
    const admission=readFailureAdmission(root,fp);
    const state={...admission.state,status:'issue_linked'};
    const obs={fingerprint:fp,source:original.source,artifact:original.artifact,failure_signatures:[{test_id:id,kind:'assertion_failed',actionable:true,signature:sig}]};
    const plan=planReplay({states:[state],readObservation:()=>obs,registry:[{id}],targetSha:sha40,storeSha:'e'.repeat(40)});
    const report={stats:{},suites:[{file:id+'.spec.ts',specs:[{title:'example',line:8,tests:[{status:'unexpected',results:[{retry:0,status:'failed',errors:[{location:{file:id+'.spec.ts',line:10,column:2}}]}]}]}]}]};
    const assertions={schema_version:1,kind:'playwright_assertion_steps',tests:[{id,title:'example',line:8,retry:0,status:'failed',assertions:1}]};
    const receipt=authenticate({...input,plan,report,assertions})[0];
    assert.equal(receipt.relevance,'reproduced-at-target');
    assert.throws(()=>recordSelectedFailureReplay(root,{...receipt,epoch:2},{expectedVersion:admission.version}),/epoch/);
    assert.throws(()=>recordSelectedFailureReplay(root,receipt,{expectedVersion:admission.version+1}),/stale/);
    assert.throws(()=>recordSelectedFailureReplay(root,{...receipt,source:{...receipt.source,artifact_digest:'sha256:'+'f'.repeat(64)}},{expectedVersion:admission.version}),/artifact/);
    assert.equal(recordSelectedFailureReplay(root,receipt,{expectedVersion:admission.version}).replayed,false);
    assert.equal(recordSelectedFailureReplay(root,receipt,{expectedVersion:admission.version}).replayed,true);
    assert.equal(currentSelectedFailureReplay(root,fp,sha40).run_id,1);
    assert.equal(currentSelectedFailureReplay(root,fp,'f'.repeat(40)),null);
    assert.throws(()=>authenticate({...input,plan:{...plan,target_sha:'f'.repeat(40)},report,assertions}),/plan/);
    const passed=structuredClone(report);passed.suites[0].specs[0].tests[0]={status:'expected',results:[{retry:0,status:'passed'}]};
    const pass=authenticate({...input,plan,report:passed,assertions:{...assertions,tests:[{...assertions.tests[0],status:'passed'}]}})[0];
    assert.equal(pass.relevance,'not-comparable');
    // Positive and negative fixtures execute the actual authenticated intake
    // and immutable Store transition; v1 receipts cannot manufacture profiles.
    const profiledSteps=[...steps,{name:'Capture comparable replay execution profile',status:'completed',conclusion:'success'}];
    const profiledReport=structuredClone(report);
    Object.assign(profiledReport.suites[0].specs[0].tests[0],{projectName:'chromium',expectedStatus:'passed'});
    const profiledPassed=structuredClone(passed);
    Object.assign(profiledPassed.suites[0].specs[0].tests[0],{projectName:'chromium',expectedStatus:'passed'});
    const passAssertions={...assertions,tests:[{...assertions.tests[0],status:'passed'}]};
    function nextReceipt(id,target,report,assertions,changedRuntime=false){
      const nextPlan=planReplay({states:[state],readObservation:()=>obs,registry:[{id:'fixture-visual-app'}],targetSha:target,storeSha:'e'.repeat(40)});
      const nextRun={...run,id,head_sha:target,updated_at:'2026-12-05T0'+id+':00:00Z'};
      const nextProfile=makeProfile({targetSha:target,runId:id,attempt:1,plan:nextPlan,
        contractDigest:'a'.repeat(64),runtimeDigest:(changedRuntime?'f':'b').repeat(64)});
      const data={...input,run:nextRun,jobs:{total_count:1,jobs:[{...input.jobs.jobs[0],run_id:id,head_sha:target,steps:profiledSteps}]},
        artifact:{...input.artifact,id:id+10,name:'selected-failure-replay-'+id+'-1',workflow_run:{id,head_sha:target}},
        plan:nextPlan,report,assertions,profile:nextProfile};
      const out=authenticate(data)[0];
      assert.throws(()=>authenticate({...data,profile:{...nextProfile,runtime_digest:'f'.repeat(64),profile_digest:'0'.repeat(64)}}),/digest/);
      return out;
    }
    const failed=nextReceipt(2,'d'.repeat(40),profiledReport,assertions);
    assert.equal(failed.relevance,'reproduced-at-target');
    assert.equal(failed.execution_profile.outcome,'Fail');
    let ver=readFailureAdmission(root,fp).version;
    recordSelectedFailureReplay(root,failed,{expectedVersion:ver});
    const good=nextReceipt(3,'e'.repeat(40),profiledPassed,passAssertions);
    assert.equal(good.relevance,'not-comparable');
    ver=readFailureAdmission(root,fp).version;
    assert.equal(recordSelectedFailureReplay(root,good,{expectedVersion:ver}).state.selected_replay.relevance,'not-reproduced-at-target');
    assert.equal(currentSelectedReplayRelevance(root,fp,'e'.repeat(40)),'not-reproduced-current');
    assert.equal(currentSelectedReplayRelevance(root,fp,'f'.repeat(40)),'unverified');
    assert.equal(currentSelectedFailureReplay(root,fp,'e'.repeat(40)),null);
    assert.equal(recordSelectedFailureReplay(root,good,{expectedVersion:ver}).replayed,true);
    // Actual GitHub run 47531202346 uses the unnamed default project and
    // two configured retries. Three stable red attempts are not a flake.
    const defaultRed=structuredClone(profiledReport),defaultPass=structuredClone(profiledPassed);
    for(const raw of [defaultRed,defaultPass]){
      raw.config={projects:[{name:'',id:'',retries:2}]};
      Object.assign(raw.suites[0].specs[0].tests[0],{projectName:'',projectId:''});
    }
    const redTest=defaultRed.suites[0].specs[0].tests[0];
    redTest.results=[0,1,2].map(retry=>({...redTest.results[0],retry}));
    const redReceipt={...assertions,tests:[0,1,2].map(retry=>({...assertions.tests[0],retry}))};
    const defaultRedProfile=nextReceipt(5,'d'.repeat(40),defaultRed,redReceipt);
    const defaultPassProfile=nextReceipt(6,'e'.repeat(40),defaultPass,passAssertions);
    assert.ok(defaultRedProfile.execution_profile);
    assert.equal(defaultRedProfile.execution_profile.case_set_digest,defaultPassProfile.execution_profile.case_set_digest);
    const fixtureResult={result:'Fail',discovered:1,passed:0,failed:1,skipped:0,flaky:0,assertions:3};
    const incomplete=structuredClone(defaultRed);incomplete.suites[0].specs[0].tests[0].results.pop();
    assert.equal(caseSetDigest(incomplete,'fixture-visual-app',fixtureResult),null);
    const mixed=structuredClone(defaultRed);mixed.suites[0].specs[0].tests[0].results[2].status='passed';
    assert.equal(caseSetDigest(mixed,'fixture-visual-app',fixtureResult),null);
    const ambiguous=structuredClone(defaultRed);ambiguous.config.projects.push({name:'',id:'',retries:2});
    assert.equal(caseSetDigest(ambiguous,'fixture-visual-app',fixtureResult),null);
    const missing=structuredClone(defaultRed);delete missing.suites[0].specs[0].tests[0].projectName;delete missing.suites[0].specs[0].tests[0].projectId;
    assert.equal(caseSetDigest(missing,'fixture-visual-app',fixtureResult),null);
    const changed=nextReceipt(4,'f'.repeat(40),profiledPassed,passAssertions,true);
    assert.equal(recordSelectedFailureReplay(root,changed,{expectedVersion:readFailureAdmission(root,fp).version}).state.selected_replay.relevance,'not-comparable');
    const altered=structuredClone(profiledPassed);
    altered.suites[0].specs[0].tests[0].projectName='other';
    assert.notEqual(caseSetDigest(altered,'fixture-visual-app',{result:'Pass',discovered:1,passed:1,failed:0,skipped:0,flaky:0,assertions:1}),good.execution_profile.case_set_digest);
  }finally{fs.rmSync(root,{recursive:true,force:true});}
  console.log('selected replay intake provenance, exact-target reuse, CAS and non-comparable Pass fixtures passed');
}
function main(){
  if(process.argv[2]==='self-test')return selfTest();
  if(process.argv[2]!=='sweep'||!process.argv[3]||process.env.GITHUB_REPOSITORY!==REPO)fail('trusted publisher sweep required');
  const store=process.argv[3];
  const runs=JSON.parse(gh(['run','list','--repo',REPO,'--workflow','e2e-failure-replay.yml','--limit','5','--json','databaseId,attempt,status,conclusion,headBranch']));
  for(const r of runs.reverse()){
    if(r.status!=='completed'||!['success','failure'].includes(r.conclusion)||r.headBranch!=='main')continue;
    // Each candidate has independent provenance; an expired/missing artifact
    // does not prevent ordinary Full intake or publication.
    try{console.log('E2E_SELECTED_REPLAY_INTAKE '+JSON.stringify(consume(store,r.databaseId,r.attempt)));}
    catch(e){console.warn('Selected replay '+r.databaseId+'/'+r.attempt+' not consumed: '+String(e.message).slice(0,240));}
  }
}
if(process.argv[1]&&path.resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  try{main();}catch(e){console.error(String(e.message));process.exitCode=1;}
}
