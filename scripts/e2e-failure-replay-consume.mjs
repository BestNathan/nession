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
import {resultReplay} from './e2e-failure-replay.mjs';
import {readFailureAdmission,recordSelectedFailureReplay} from './lib/agent/orchestration/e2e-failure-ledger.mjs';
const REPO='BestNathan/nession',WF='.github/workflows/e2e-failure-replay.yml',SHA=/^[a-f0-9]{40}$/,FP=/^e2e1:[a-f0-9]{64}$/;
const positive=n=>Number.isSafeInteger(n)&&n>0;
const sha=b=>createHash('sha256').update(b).digest('hex');
function fail(m){throw Error('selected replay intake: '+m);}
export function authenticate({run,workflow,jobs,artifact,archiveDigest,plan,report,assertions}) {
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
  return result.rows.filter(x=>x.selected&&x.selected_result).map(x=>({
    fingerprint:x.fingerprint,epoch:x.epoch,test_id:x.test_id,source:x.source,target_sha:run.head_sha,
    plan_digest:plan.plan_digest,run_id:run.id,run_attempt:run.run_attempt,completed_at:run.updated_at,
    artifact_id:artifact.id,artifact_digest:artifact.digest,
    relevance:x.current_relevance==='reproduced-current'?'reproduced-at-target':x.current_relevance,
  }));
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
    const json=name=>{const matches=names.filter(x=>x.split('/').at(-1)===name);
      if(matches.length!==1||matches[0].startsWith('/')||matches[0].split('/').includes('..')||!/^[a-zA-Z0-9_./-]+$/.test(matches[0]))fail('ambiguous or unsafe evidence entry');
      return boundedJson(zip,matches[0]);};
    const receipts=authenticate({run,workflow,jobs,artifact,archiveDigest:sha(bytes),
      plan:json('replay-plan.json'),report:json('replay-report.json'),assertions:json('replay-assertions.json')});
    let changed=0;
    for(const r of receipts){
      const state=readFailureAdmission(store,r.fingerprint);
      const s=state.state;
      if(!s||s.epoch!==r.epoch||s.latest_observation?.run_id!==r.source.run_id||
         s.latest_observation?.run_attempt!==r.source.run_attempt||s.latest_observation?.target_sha!==r.source.target_sha)continue;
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
  console.log('selected replay intake provenance negative fixtures passed');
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
