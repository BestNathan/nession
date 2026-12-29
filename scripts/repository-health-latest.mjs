#!/usr/bin/env node
// Trusted-main latest evidence lookup. Never schedules or executes tests.
// All source artifacts are data, not executable inputs.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { KEYS, REPO, SHA, ancestor, execution, mergeHealth, newer, validSample } from './collect-repo-health.mjs';

const QUALITY='.github/workflows/ci-quality.yml', FULL='.github/workflows/e2e-full-regression.yml', FULL_SWEEP='.github/workflows/ci-full-sweep.yml';
const positive=n=>Number.isSafeInteger(n)&&n>0;
const hash=b=>createHash('sha256').update(b).digest('hex');
const date=s=>typeof s==='string'&&Number.isFinite(Date.parse(s));
const pathOf=s=>String(s??'').replace(/@refs\/heads\/main$/,'');
const apiPath='/repos/'+REPO;
const MAX_RUNS=25, MAX_FULL_RUNS=25, MAX_JOB_PAGES=4, MAX_ARTIFACT_PAGES=4;
function api(endpoint,max=8*1024*1024,allowEscape=false){
  // gh follows GitHub's signed artifact/log redirect. No token in argv.
  // Job logs contain ANSI/terminal escapes; gh refuses to print them unless
  // explicitly allowed. The log is parsed as bounded data below, never run.
  const args=['api','--method','GET'];
  if(allowEscape)args.push('--allow-escape-sequences');
  args.push(apiPath+endpoint);
  return execFileSync('gh',args,
    {maxBuffer:max,timeout:30000,stdio:['ignore','pipe','pipe']});
}
const json=endpoint=>JSON.parse(api(endpoint));
function getPages(endpoint,field,maxPages){
  const values=[];
  for(let page=1;page<=maxPages;page++){
    const data=json(endpoint+(endpoint.includes('?')?'&':'?')+'per_page=100&page='+page);
    assert.ok(Array.isArray(data[field])&&data[field].length<=100);
    values.push(...data[field]);
    if(data[field].length<100||values.length>=data.total_count)return {values,complete:true};
  }
  return {values,complete:false};
}
export function trustedRun(run,path,workflowId,main,event,isAncestor=ancestor){
  return positive(run?.id)&&positive(run?.run_attempt)&&positive(workflowId)&&run.workflow_id===workflowId&&
    pathOf(run.path)===path&&run.repository?.full_name===REPO&&run.head_repository?.full_name===REPO&&
    run.head_branch==='main'&&run.event===event&&run.status==='completed'&&
    SHA.test(run.head_sha??'')&&isAncestor(run.head_sha,main);
}
export function trustedJob(job,run,step){
  return positive(job?.id)&&job.run_id===run.id&&job.run_attempt===run.run_attempt&&
    job.head_sha===run.head_sha&&job.status==='completed'&&date(job.completed_at)&&
    job.steps?.filter(s=>s.name===step&&s.status==='completed').length===1;
}
function step(job,name){return job.steps.find(s=>s.name===name);}
function attemptOf(job,run,stepName){
  const s=step(job,stepName);
  if(!s||!['success','failure','cancelled','timed_out','skipped','neutral','action_required','startup_failure'].includes(s.conclusion))return null;
  if(s.conclusion==='skipped')return null;
  return {source_sha:run.head_sha,workflow_id:run.workflow_id,run_id:run.id,run_attempt:run.run_attempt,
    job_id:job.id,measured_at:job.completed_at,outcome:s.conclusion};
}
export function attestGateSample(sample,artifact,job,run,key,main,isAncestor=ancestor){
  assert.ok(trustedRun(run,QUALITY,run.workflow_id,main,'push',isAncestor),'untrusted Quality run');
  const execute='Execute Gate '+key, upload='Preserve repository health measurement';
  assert.ok(trustedJob(job,run,execute)&&job.name.startsWith('Gate '+key+' ['),'untrusted Gate job');
  assert.ok(step(job,upload)?.conclusion==='success','missing report upload proof');
  assert.equal(artifact.name,'repository-health-'+key+'-'+run.run_attempt);
  assert.ok(positive(artifact.id)&&artifact.expired===false);
  if(artifact.workflow_run){
    assert.equal(artifact.workflow_run.id,run.id);
    assert.equal(artifact.workflow_run.head_sha,run.head_sha);
  }
  assert.equal(sample.repository,REPO);
  assert.equal(sample.gate_id,key);
  assert.equal(sample.source_sha,run.head_sha);
  assert.equal(sample.run_id,run.id);assert.equal(sample.run_attempt,run.run_attempt);
  assert.equal(sample.outcome,step(job,execute).conclusion);
  assert.ok(date(sample.measured_at)&&date(job.started_at)&&
    Date.parse(sample.measured_at)>=Date.parse(job.started_at)-60000&&
    Date.parse(sample.measured_at)<=Date.parse(job.completed_at)+60000,'report timestamp outside job');
  assert.ok(validSample(sample,key),'incomplete or invalid Gate report');
  return {...sample,workflow_id:run.workflow_id,job_id:job.id,artifact_id:artifact.id};
}
function readArtifact(artifact,key){
  assert.ok(positive(artifact.id)&&artifact.expired===false&&positive(artifact.size_in_bytes)&&
    artifact.size_in_bytes<=256*1024&&/^sha256:[a-f0-9]{64}$/.test(artifact.digest??''),'invalid artifact metadata');
  const bytes=api('/actions/artifacts/'+artifact.id+'/zip',512*1024);
  assert.equal('sha256:'+hash(bytes),artifact.digest,'artifact digest mismatch');
  const dir=mkdtempSync(join(tmpdir(),'repo-health-'));
  try{
    const zip=join(dir,'report.zip');writeFileSync(zip,bytes);
    const list=execFileSync('unzip',['-Z1',zip],{encoding:'utf8',maxBuffer:4096,timeout:5000}).trim().split(/\r?\n/);
    assert.deepEqual(list,[key+'.json'],'unexpected archive entries');
    const body=execFileSync('unzip',['-p',zip,key+'.json'],{maxBuffer:128*1024,timeout:5000});
    return JSON.parse(body);
  }finally{rmSync(dir,{recursive:true,force:true});}
}
function best(slot,field,value){
  if(value&&newer(value,slot[field]))slot[field]=value;
}
function workflowId(path){
  const w=json('/actions/workflows/'+path.split('/').at(-1));
  assert.ok(positive(w.id)&&w.path===path,'unexpected source workflow identity');
  return w.id;
}
export function listDiscoveryRuns(id,event,max,request=json){
  assert.ok(positive(id)&&['push','schedule','workflow_dispatch'].includes(event)&&positive(max)&&max<=100);
  const result=request('/actions/workflows/'+id+'/runs?branch=main&event='+event+
    '&status=completed&per_page='+max);
  assert.ok(Array.isArray(result.workflow_runs)&&result.workflow_runs.length<=max);
  // GitHub returns the bounded workflow-run window newest-first; preserve that
  // order and never request a historical page/cursor beyond the window.
  return result.workflow_runs;
}
function listRuns(id,event,max){return listDiscoveryRuns(id,event,max);}
function exactRun(hint){
  const r=json('/actions/runs/'+hint.id+'/attempts/'+hint.run_attempt);
  assert.equal(r.id,hint.id);assert.equal(r.run_attempt,hint.run_attempt);
  return r;
}
function jobs(run){
  return getPages('/actions/runs/'+run.id+'/attempts/'+run.run_attempt+'/jobs','jobs',MAX_JOB_PAGES);
}
function findGateJobs(jobList,run){
  const matches=new Map();
  for(const key of KEYS.slice(0,-1)){
    const list=jobList.filter(j=>typeof j.name==='string'&&j.name.startsWith('Gate '+key+' [')&&trustedJob(j,run,'Execute Gate '+key));
    if(list.length===1)matches.set(key,list[0]);
  }
  return matches;
}
export function attestFullSweepSample(sample,artifact,job,run,key,main,isAncestor=ancestor){
  assert.ok(trustedRun(run,FULL_SWEEP,run.workflow_id,main,'workflow_dispatch',isAncestor),'untrusted Full Sweep run');
  const execute='Execute Gate '+key, upload='Preserve repository health measurement';
  assert.ok(trustedJob(job,run,execute)&&job.name===key,'untrusted Full Sweep job');
  assert.ok(step(job,upload)?.conclusion==='success','missing Full Sweep report upload proof');
  assert.equal(artifact.name,'repository-health-'+key+'-'+run.run_attempt);
  assert.ok(positive(artifact.id)&&artifact.expired===false);
  if(artifact.workflow_run){
    assert.equal(artifact.workflow_run.id,run.id);
    assert.equal(artifact.workflow_run.head_sha,run.head_sha);
  }
  assert.equal(sample.repository,REPO);
  assert.equal(sample.gate_id,key);
  assert.equal(sample.execution_scope,'full');
  assert.equal(sample.source_sha,run.head_sha);
  assert.equal(sample.run_id,run.id);assert.equal(sample.run_attempt,run.run_attempt);
  assert.equal(sample.outcome,step(job,execute).conclusion);
  assert.ok(date(sample.measured_at)&&date(job.started_at)&&
    Date.parse(sample.measured_at)>=Date.parse(job.started_at)-60000&&
    Date.parse(sample.measured_at)<=Date.parse(job.completed_at)+60000,'report timestamp outside job');
  assert.ok(validSample(sample,key),'incomplete or invalid Full Sweep report');
  return {...sample,workflow_id:run.workflow_id,job_id:job.id,artifact_id:artifact.id};
}
function discoverFullSweep(slots,main){
  const id=workflowId(FULL_SWEEP);
  const hints=listRuns(id,'workflow_dispatch',MAX_RUNS);
  for(const hint of hints){
    if(KEYS.slice(0,-1).every(k=>slots[k].sample&&slots[k].latest_attempt))break;
    if(!trustedRun(hint,FULL_SWEEP,id,main,'workflow_dispatch'))continue;
    const run=exactRun(hint);
    if(!trustedRun(run,FULL_SWEEP,id,main,'workflow_dispatch'))continue;
    const js=jobs(run);
    if(!js.complete)throw Error('Full Sweep job discovery incomplete');
    const matched=new Map();
    for(const key of KEYS.slice(0,-1)){
      const list=js.values.filter(j=>j.name===key&&trustedJob(j,run,'Execute Gate '+key));
      if(list.length===1)matched.set(key,list[0]);
    }
    for(const [key,job] of matched)best(slots[key],'latest_attempt',attemptOf(job,run,'Execute Gate '+key));
    const as=getPages('/actions/runs/'+run.id+'/artifacts','artifacts',MAX_ARTIFACT_PAGES);
    if(!as.complete)throw Error('Full Sweep artifact discovery incomplete');
    for(const [key,job] of matched){
      const candidates=as.values.filter(a=>a.name==='repository-health-'+key+'-'+run.run_attempt&&a.expired===false);
      if(candidates.length!==1)continue;
      try{
        const sample=attestFullSweepSample(readArtifact(candidates[0],key),candidates[0],job,run,key,main);
        best(slots[key],'sample',sample);
      }catch(error){
        slots[key].rejected_report=true;
        console.warn('Rejected Full Sweep '+key+' evidence from '+run.id+': '+error.message.slice(0,140));
      }
    }
  }
  for(const key of KEYS.slice(0,-1)){
    if(slots[key].sample)slots[key].discovery='complete';
  }
}
function discoverQuality(slots,main){
  const id=workflowId(QUALITY);
  const hints=listRuns(id,'push',MAX_RUNS);
  for(const hint of hints){
    if(KEYS.slice(0,-1).every(k=>slots[k].sample&&slots[k].latest_attempt))break;
    if(!trustedRun(hint,QUALITY,id,main,'push'))continue;
    const run=exactRun(hint);
    if(!trustedRun(run,QUALITY,id,main,'push'))continue;
    const js=jobs(run);
    if(!js.complete)throw Error('Quality job discovery incomplete');
    const matched=findGateJobs(js.values,run);
    for(const [key,job] of matched)best(slots[key],'latest_attempt',attemptOf(job,run,'Execute Gate '+key));
    if(![...matched.keys()].some(k=>!slots[k].sample))continue;
    const as=getPages('/actions/runs/'+run.id+'/artifacts','artifacts',MAX_ARTIFACT_PAGES);
    if(!as.complete)throw Error('Quality artifact discovery incomplete');
    for(const [key,job] of matched){
      if(slots[key].sample)continue;
      const candidates=as.values.filter(a=>a.name==='repository-health-'+key+'-'+run.run_attempt&&a.expired===false);
      if(candidates.length!==1)continue;
      try{
        const raw=readArtifact(candidates[0],key);
        // Scoped samples are intentionally ignored without marking the slot rejected (#5777 SC-01).
        if(raw?.scope==='scoped'||raw?.execution_scope==='scoped')continue;
        const sample=attestGateSample(raw,candidates[0],job,run,key,main);
        best(slots[key],'sample',sample);
      }catch(error){
        slots[key].rejected_report=true;
        console.warn('Rejected '+key+' evidence from '+run.id+': '+error.message.slice(0,140));
      }
    }
  }
  // No claim that bounded search exhausted all history. Missing measurements
  // remain unavailable, or retain the last verified snapshot.
  for(const key of KEYS.slice(0,-1))slots[key].discovery=slots[key].sample?'complete':'incomplete';
}
export function e2eSample(receipt,job,run,main,isAncestor=ancestor){
  const verify='Verify complete per-ID assertions';
  assert.ok(trustedRun(run,FULL,run.workflow_id,main,'schedule',isAncestor),'untrusted Full run');
  assert.ok(trustedJob(job,run,verify)&&job.name==='full'&&step(job,verify).conclusion==='success'&&
    job.conclusion==='success','unverified Full assertion job');
  assert.equal(receipt.schema_version,1);assert.equal(receipt.kind,'e2e_full_per_id');
  assert.equal(receipt.status,'Pass');assert.equal(receipt.sha,run.head_sha);
  assert.equal(receipt.run_id,run.id);assert.equal(receipt.run_attempt,run.run_attempt);
  assert.ok(positive(receipt.tests)&&positive(receipt.assertions)&&positive(receipt.id_count)&&receipt.id_count<=64&&
    /^[a-f0-9]{64}$/.test(receipt.catalog_digest??'')&&Array.isArray(receipt.results)&&
    receipt.results.length===receipt.id_count);
  const seen=new Set();let tests=0,assertions=0;
  for(const r of receipt.results){
    assert.ok(/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(r.id)&&!seen.has(r.id)&&r.result==='Pass'&&
      positive(r.discovered)&&r.discovered===r.passed&&r.failed===0&&r.skipped===0&&r.flaky===0&&positive(r.assertions));
    seen.add(r.id);tests+=r.discovered;assertions+=r.assertions;
  }
  assert.equal(tests,receipt.tests);assert.equal(assertions,receipt.assertions);
  return {schema_version:1,repository:REPO,gate_id:'e2e-playwright',scope:'full',source_sha:receipt.sha,
    workflow_id:run.workflow_id,run_id:run.id,run_attempt:run.run_attempt,job_id:job.id,measured_at:job.completed_at,
    outcome:'success',completeness:'complete',report_digest:hash(JSON.stringify(receipt)),value:execution(tests,0,0)};
}
export function failedE2eSample(sample,job,run,main,isAncestor=ancestor){
  const execute='Run full canonical Playwright suite at pinned SHA',emit='Observe complete failed Full measurement';
  assert.ok(trustedRun(run,FULL,run.workflow_id,main,'schedule',isAncestor));
  assert.ok(trustedJob(job,run,execute)&&job.name==='full'&&job.conclusion==='failure'&&
    step(job,execute).conclusion==='failure'&&step(job,emit)?.conclusion==='success');
  assert.ok(validSample(sample,'e2e-playwright')&&sample.outcome==='failure');
  assert.equal(sample.source_sha,run.head_sha);assert.equal(sample.run_id,run.id);
  assert.equal(sample.run_attempt,run.run_attempt);
  assert.ok(date(job.started_at)&&Date.parse(sample.measured_at)>=Date.parse(job.started_at)-60000&&
    Date.parse(sample.measured_at)<=Date.parse(job.completed_at)+60000);
  return {...sample,workflow_id:run.workflow_id,job_id:job.id};
}
function discoverFull(slot,main){
  const id=workflowId(FULL);
  for(const hint of listRuns(id,'schedule',MAX_FULL_RUNS)){
    if(!trustedRun(hint,FULL,id,main,'schedule'))continue;
    const run=exactRun(hint);
    if(!trustedRun(run,FULL,id,main,'schedule'))continue;
    const js=jobs(run);
    if(!js.complete)throw Error('Full job discovery incomplete');
    const full=js.values.filter(j=>j.name==='full'&&j.run_id===run.id&&j.run_attempt===run.run_attempt&&j.status==='completed');
    if(full.length!==1)continue;
    const job=full[0], execute='Run full canonical Playwright suite at pinned SHA';
    if(trustedJob(job,run,execute))best(slot,'latest_attempt',attemptOf(job,run,execute));
    const failed=job.conclusion==='failure'&&trustedJob(job,run,execute)&&step(job,execute).conclusion==='failure'&&
      step(job,'Observe complete failed Full measurement')?.conclusion==='success';
    if(!failed&&(job.conclusion!=='success'||!trustedJob(job,run,'Verify complete per-ID assertions')))continue;
    try{
      const log=api('/actions/jobs/'+job.id+'/logs',32*1024*1024,true).toString('utf8');
      const pattern=failed?/^20\d\d-\d\d-\d\dT\S+Z\s+REPO_HEALTH_E2E_V1 (\{.*\})\s*$/:/^20\d\d-\d\d-\d\dT\S+Z\s+E2E_FULL_PER_ID_V1 (\{.*\})\s*$/;
      const rows=log.split(/\r?\n/).map(x=>x.match(pattern)).filter(Boolean);
      assert.equal(rows.length,1,'missing or ambiguous Full receipt');
      const receipt=JSON.parse(rows[0][1]);
      best(slot,'sample',failed?failedE2eSample(receipt,job,run,main):e2eSample(receipt,job,run,main));
      if(slot.sample)break;
    }catch(error){console.warn('Rejected Full evidence from '+run.id+': '+error.message.slice(0,140));}
  }
  slot.discovery=slot.sample?'complete':'incomplete';
}
export function discover(main){
  assert.ok(SHA.test(main));
  const slots=Object.fromEntries(KEYS.map(k=>[k,{sample:null,latest_attempt:null,discovery:'incomplete'}]));
  try{discoverQuality(slots,main);}catch(error){console.warn('Quality lookup incomplete: '+error.message.slice(0,140));}
  try{discoverFullSweep(slots,main);}catch(error){console.warn('Full Sweep lookup incomplete: '+error.message.slice(0,140));}
  try{discoverFull(slots['e2e-playwright'],main);}catch(error){console.warn('Full lookup incomplete: '+error.message.slice(0,140));}
  return slots;
}
function selfTest(){
  const sha='a'.repeat(40), repo={full_name:REPO}, now='2026-12-11T00:00:00Z';
  const run={id:123,run_attempt:1,workflow_id:456,path:QUALITY,repository:repo,head_repository:repo,
    head_branch:'main',event:'push',status:'completed',head_sha:sha};
  const key='rust-test-unit',job={id:789,run_id:123,run_attempt:1,head_sha:sha,status:'completed',name:'Gate '+key+' [digest]',
    started_at:now,completed_at:now,steps:[{name:'Execute Gate '+key,status:'completed',conclusion:'success'},
      {name:'Preserve repository health measurement',status:'completed',conclusion:'success'}]};
  const sample={schema_version:1,repository:REPO,gate_id:key,scope:'full',source_sha:sha,run_id:123,run_attempt:1,
    measured_at:now,outcome:'success',completeness:'complete',report_digest:'c'.repeat(64),value:execution(5,0,1)};
  const art={id:987,expired:false,name:'repository-health-'+key+'-1',workflow_run:{id:123,head_sha:sha}};
  const isAncestor=(a,b)=>a===b;
  assert.equal(attestGateSample(sample,art,job,run,key,sha,isAncestor).artifact_id,987);
  assert.throws(()=>attestGateSample(sample,art,job,{...run,event:'pull_request'},key,sha,isAncestor));
  assert.throws(()=>attestGateSample({...sample,run_attempt:2},art,job,run,key,sha,isAncestor));
  assert.throws(()=>attestGateSample({...sample,source_sha:'b'.repeat(40)},art,job,run,key,sha,isAncestor));
  assert.throws(()=>attestGateSample(sample,art,{...job,steps:[]},run,key,sha,isAncestor));
  assert.throws(()=>attestGateSample({...sample,completeness:'unavailable'},art,job,run,key,sha,isAncestor));
  assert.throws(()=>attestGateSample({...sample,scope:'scoped',execution_scope:'scoped'},art,job,run,key,sha,isAncestor));
  const sweepRun={...run,path:FULL_SWEEP,event:'workflow_dispatch'};
  const sweepJob={...job,name:key};
  const sweepSample={...sample,execution_scope:'full'};
  assert.equal(attestFullSweepSample(sweepSample,art,sweepJob,sweepRun,key,sha,isAncestor).artifact_id,987);
  assert.throws(()=>attestFullSweepSample({...sweepSample,execution_scope:'scoped'},art,sweepJob,sweepRun,key,sha,isAncestor));
  assert.throws(()=>attestFullSweepSample(sweepSample,art,sweepJob,{...sweepRun,event:'push'},key,sha,isAncestor));
  const fullRun={...run,path:FULL,event:'schedule'};
  const fullJob={...job,name:'full',conclusion:'failure',steps:[
    {name:'Run full canonical Playwright suite at pinned SHA',status:'completed',conclusion:'failure'},
    {name:'Observe complete failed Full measurement',status:'completed',conclusion:'success'}]};
  const failed={...sample,gate_id:'e2e-playwright',outcome:'failure',value:execution(4,1,0)};
  assert.equal(failedE2eSample(failed,fullJob,fullRun,sha,isAncestor).value.failed,1);
  assert.throws(()=>failedE2eSample({...failed,run_attempt:2},fullJob,fullRun,sha,isAncestor));
  assert.throws(()=>failedE2eSample(failed,{...fullJob,steps:fullJob.steps.slice(0,1)},fullRun,sha,isAncestor));
  const fullSuccessJob={...job,id:790,name:'full',conclusion:'success',steps:[
    {name:'Run full canonical Playwright suite at pinned SHA',status:'completed',conclusion:'success'},
    {name:'Verify complete per-ID assertions',status:'completed',conclusion:'success'}]};
  const fullReceipt={schema_version:1,kind:'e2e_full_per_id',sha,status:'Pass',run_id:fullRun.id,
    run_attempt:fullRun.run_attempt,catalog_digest:'d'.repeat(64),id_count:2,tests:5,assertions:42,
    results:[
      {id:'alpha',result:'Pass',discovered:2,passed:2,failed:0,skipped:0,flaky:0,assertions:20},
      {id:'beta',result:'Pass',discovered:3,passed:3,failed:0,skipped:0,flaky:0,assertions:22},
    ]};
  const complete=e2eSample(fullReceipt,fullSuccessJob,fullRun,sha,isAncestor);
  assert.equal(complete.completeness,'complete');
  assert.deepEqual(complete.value,execution(5,0,0));
  assert.throws(()=>e2eSample({...fullReceipt,status:'Fail'},fullSuccessJob,fullRun,sha,isAncestor));
  assert.throws(()=>e2eSample({...fullReceipt,id_count:1},fullSuccessJob,fullRun,sha,isAncestor));
  assert.throws(()=>e2eSample(fullReceipt,fullSuccessJob,{...fullRun,event:'push'},sha,isAncestor));
  const requests=[];
  const bounded=listDiscoveryRuns(456,'push',MAX_RUNS,endpoint=>{
    requests.push(endpoint);
    return {workflow_runs:[{id:3},{id:2},{id:1}]};
  });
  assert.equal(requests.length,1);
  assert.match(requests[0],/\/actions\/workflows\/456\/runs\?branch=main&event=push&status=completed&per_page=25$/);
  assert.deepEqual(bounded.map(r=>r.id),[3,2,1]);
  assert.throws(()=>listDiscoveryRuns(456,'push',MAX_RUNS,()=>({
    workflow_runs:Array.from({length:MAX_RUNS+1},()=>({id:1})),
  })),/assert|workflow_runs/);
  assert.throws(()=>listDiscoveryRuns(456,'push',101,()=>({workflow_runs:[]})));
  console.log('Latest repository health source verification fixtures passed');
}
if(process.argv[1]&&resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  if(process.argv[2]==='--self-test')selfTest();
  else{
    const [main,out]=process.argv.slice(2);
    assert.ok(out&&process.env.GITHUB_REPOSITORY===REPO&&process.env.GH_TOKEN);
    writeFileSync(out,JSON.stringify(discover(main),null,2)+'\n');
  }
}
