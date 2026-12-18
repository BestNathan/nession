#!/usr/bin/env node
// Bounded, read-only current-main replay. Reuse canonical test IDs, reporter
// and failure-signature extraction. These receipts never authorize Issue
// closure, acceptance projection, or publication from an untrusted artifact.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import catalog from '../e2e/runner/test-catalog.cjs';
import { summarize } from '../e2e/runner/selected-report.mjs';
import { makeCandidate, readBoundedReport } from './e2e-full-failure-manifest.mjs';
import { fingerprint } from './e2e-failure-admission.mjs';
import { isTrustedMainFullEvent } from './e2e-regression-policy.mjs';
import { readFailureAdmission, readFailureObservation } from './lib/agent/orchestration/e2e-failure-ledger.mjs';

const REPO='BestNathan/nession', SHA=/^[a-f0-9]{40}$/, FP=/^e2e1:[a-f0-9]{64}$/;
const ID=/^[a-z0-9]+(?:-[a-z0-9]+)*$/, POS=n=>Number.isSafeInteger(n)&&n>0;
const MAX_IDS=16, MAX_FINGERPRINTS=128;
const digest=v=>createHash('sha256').update(JSON.stringify(v)).digest('hex');
function fail(m){throw new Error('E2E failure replay: '+m);}

export function planReplay({ states, readObservation, registry, targetSha, storeSha }) {
  if(!SHA.test(targetSha)||!SHA.test(storeSha)||!Array.isArray(states))fail('invalid pinned replay input');
  const keys=new Set(), available=new Set(registry.map(t=>t.id)), rows=[], ids=new Set();
  for(const state of states.slice().sort((a,b)=>String(a.fingerprint).localeCompare(String(b.fingerprint)))) {
    const fp=state.fingerprint;
    if(!FP.test(fp)||keys.has(fp))fail('invalid or duplicate fingerprint state');
    keys.add(fp);
    if(state.status!=='issue_linked'&&state.publication_triage?.status!=='replay_pending')continue;
    const source=state.latest_observation;
    if(!POS(state.epoch)||!POS(source?.run_id)||!POS(source?.run_attempt)||!SHA.test(source.target_sha))fail('invalid durable observation binding');
    const record=readObservation(fp,source.run_id,source.run_attempt);
    if(record?.fingerprint!==fp||record.source?.run_id!==source.run_id||record.source?.run_attempt!==source.run_attempt||
      record.source?.target_sha!==source.target_sha||record.source?.repository!==REPO||record.source?.branch!=='main'||
      record.source?.workflow_path!=='.github/workflows/e2e-full-regression.yml'||!isTrustedMainFullEvent(record.source?.event)||
      record.source?.conclusion!=='failure'||!POS(record.artifact?.id)||!/^sha256:[a-f0-9]{64}$/.test(record.artifact?.digest??''))fail('untrusted historical observation');
    const item=record.failure_signatures?.find(s=>s.actionable===true);
    const id=item?.test_id;
    const eligible=ID.test(id??'')&&available.has(id)&&item.signature?.environment_specific!==true&&
      fingerprint({test_id:id,kind:item.kind,...item.signature}).fingerprint===fp;
    let reason=null;
    if(state.selected_replay?.epoch===state.epoch && state.selected_replay.target_sha===targetSha && state.selected_replay.source?.run_id===source.run_id && state.selected_replay.source?.run_attempt===source.run_attempt) reason='reuse recorded exact-target replay';
    else if(!eligible) reason='missing comparable canonical test identity';
    else if(rows.filter(r=>r.selected).length>=MAX_FINGERPRINTS||(!ids.has(id)&&ids.size>=MAX_IDS))reason='batch budget exhausted';
    else ids.add(id);
    rows.push({fingerprint:fp,epoch:state.epoch,issue:state.bug_issue??null,test_id:id??null,
      source:{run_id:source.run_id,run_attempt:source.run_attempt,target_sha:source.target_sha,artifact_digest:record.artifact.digest},
      selected:reason===null,reason});
  }
  const selected=[...ids].sort().map(id=>({id}));
  const input={schema_version:1,kind:'issue_e2e_selection',mode:selected.length?'selected':'not-required',
    target_sha:targetSha,store_sha:storeSha,selected,rows};
  return {...input,plan_digest:digest(input)};
}

export function resultReplay({plan,report,assertions,runId,attempt,observedMainSha,cancelled=false}) {
  const {plan_digest:planDigest,...body}=plan;
  if(planDigest!==digest(body)||!POS(runId)||!POS(attempt)||!SHA.test(observedMainSha))fail('invalid replay identity');
  let normalized=null, candidate=null, error=null;
  if(!cancelled&&plan.mode==='selected') {
    try{
      normalized=summarize(plan,report,assertions);
      candidate=makeCandidate(report,{sha:plan.target_sha,run_id:runId,run_attempt:attempt});
      if(candidate.unknown_files!==0||candidate.results.some(x=>!plan.selected.some(s=>s.id===x.id)))fail('unexpected replay test identity');
    }catch(e){normalized=null;candidate=null;error=String(e.message).slice(0,240);}
  }
  const rows=plan.rows.map(row=>{
    let relevance='unverified',reason=row.reason??'missing execution evidence';
    const perId=normalized?.results.find(r=>r.id===row.test_id);
    if(cancelled)reason='cancelled';
    else if(observedMainSha!==plan.target_sha)reason='main advanced during replay';
    else if(row.selected&&perId){
      const failures=candidate?.results.find(r=>r.id===row.test_id)?.failures??[];
      if(perId.result==='Fail'&&failures.some(f=>fingerprint({test_id:row.test_id,...f}).fingerprint===row.fingerprint)){
        relevance='reproduced-current';reason='same complete fingerprint at exact current SHA';
      }else if(perId.result==='Pass'){
        // V1 observations do not carry the historical runner/font/DPR/fixture
        // contract required to prove an apples-to-apples Pass. Keep current
        // file-level Pass as useful evidence, never infer historical resolution.
        relevance='not-comparable';reason='current selected test passed; historical environment/fixture comparability not proven';
      }else if(perId.result==='Fail'){
        relevance='not-comparable';reason='selected test failed with another or insufficient signature';
      }else reason='selected test did not yield a complete Pass or matching Fail';
    }
    return {...row,current_relevance:relevance,reason,selected_result:perId??null,
      closure_authorized:false};
  });
  return {schema_version:1,kind:'e2e_failure_selected_replay',target_sha:plan.target_sha,
    observed_main_sha:observedMainSha,store_sha:plan.store_sha,plan_digest:planDigest,
    run_id:runId,run_attempt:attempt,cancelled,report_error:error,
    selected_ids:plan.selected.map(r=>r.id),rows,
    publication_authorized:false,closure_authorized:false};
}
function replayReportFailed(result) {
  const staleMain=result.observed_main_sha!==result.target_sha;
  return Boolean(result.report_error || result.rows.some(r=>r.selected&&r.current_relevance==='unverified'&&
    !(staleMain&&!result.cancelled&&r.selected_result?.result==='Pass')));
}
function readJson(f){try{return JSON.parse(fs.readFileSync(f,'utf8'));}catch{return null;}}
function git(root){return execFileSync('git',['-C',root,'rev-parse','HEAD'],{encoding:'utf8'}).trim();}
function selfTest(){
  const sha='a'.repeat(40),old='b'.repeat(40),store='c'.repeat(40),id='fixture-visual-app';
  const sig={assertion_code:'playwright_unexpected',stable_frame:id+'.spec.ts:10:2',affected_invariant:id,environment_specific:false};
  const fp=fingerprint({test_id:id,kind:'assertion_failed',...sig}).fingerprint;
  const state={fingerprint:fp,epoch:1,status:'issue_linked',bug_issue:99,latest_observation:{run_id:1,run_attempt:1,target_sha:old}};
  const obs={fingerprint:fp,source:{...state.latest_observation,repository:REPO,branch:'main',workflow_path:'.github/workflows/e2e-full-regression.yml',event:'schedule',conclusion:'failure'},artifact:{id:1,digest:'sha256:'+'d'.repeat(64)},failure_signatures:[{test_id:id,kind:'assertion_failed',actionable:true,signature:sig}]};
  const args={states:[state],readObservation:()=>obs,registry:[{id}],targetSha:sha,storeSha:store};
  const plan=planReplay(args);
  assert.equal(plan.selected.length,1);
  assert.equal(planReplay({...args,states:[{...state,selected_replay:{epoch:1,target_sha:sha,source:state.latest_observation}}]}).selected.length,0);
  assert.throws(()=>planReplay({...args,states:[state,state]}),/duplicate/);
  assert.throws(()=>planReplay({...args,readObservation:()=>({...obs,source:{...obs.source,branch:'staging'}})}),/untrusted/);
  assert.equal(planReplay({...args,registry:[]}).rows[0].selected,false);
  const report={stats:{},suites:[{file:id+'.spec.ts',specs:[{title:'example',line:8,tests:[{status:'unexpected',results:[{retry:0,status:'failed',errors:[{location:{file:id+'.spec.ts',line:10,column:2}}]}]}]}]}]};
  const assertions={schema_version:1,kind:'playwright_assertion_steps',tests:[{id,title:'example',line:8,retry:0,status:'failed',assertions:1}]};
  const context={plan,report,assertions,runId:123,attempt:1,observedMainSha:sha};
  assert.equal(resultReplay(context).rows[0].current_relevance,'reproduced-current');
  assert.equal(resultReplay({...context,observedMainSha:old}).rows[0].current_relevance,'unverified');
  assert.equal(resultReplay({...context,cancelled:true}).rows[0].reason,'cancelled');
  assert.equal(resultReplay({...context,assertions:null}).rows[0].current_relevance,'unverified');
  const passed=structuredClone(report);passed.suites[0].specs[0].tests[0]={status:'expected',results:[{retry:0,status:'passed'}]};
  const result=resultReplay({...context,report:passed,assertions:{...assertions,tests:[{...assertions.tests[0],status:'passed'}]}});
  assert.equal(result.rows[0].current_relevance,'not-comparable');
  assert.equal(result.rows[0].closure_authorized,false);
  assert.equal(result.publication_authorized,false);
  const stalePass=resultReplay({...context,report:passed,assertions:{...assertions,tests:[{...assertions.tests[0],status:'passed'}]},observedMainSha:old});
  assert.equal(stalePass.rows[0].current_relevance,'unverified');
  assert.equal(stalePass.rows[0].reason,'main advanced during replay');
  assert.equal(stalePass.closure_authorized,false);
  assert.equal(stalePass.publication_authorized,false);
  assert.equal(replayReportFailed(stalePass),false);
  assert.equal(replayReportFailed(resultReplay({...context,observedMainSha:old})),true);
  assert.equal(replayReportFailed(resultReplay({...context,observedMainSha:old,assertions:null})),true);
  assert.equal(replayReportFailed(resultReplay({...context,cancelled:true})),true);
  assert.equal(replayReportFailed(resultReplay({...context,report:passed,assertions:{...assertions,tests:[{...assertions.tests[0],status:'passed',assertions:0}]},observedMainSha:old})),true);
  console.log('E2E selected replay: current exact fingerprint, missing evidence, non-comparable historical Pass, target advancement and cancellation fixtures passed');
}
function main(){
  const [op,...args]=process.argv.slice(2);
  if(op==='self-test')return selfTest();
  if(process.env.GITHUB_REPOSITORY!==REPO||process.env.GITHUB_REF!=='refs/heads/main'||git('.')!==process.env.GITHUB_SHA)fail('exact protected main is required');
  if(op==='plan'){
    const [store,out]=args, states=[],dir=path.join(store,'e2e-failures');
    if(fs.existsSync(dir))for(const key of fs.readdirSync(dir).sort()){
      if(!/^[a-f0-9]{64}$/.test(key))fail('unexpected Store key');
      const state=readFailureAdmission(store,'e2e1:'+key).state;
      if(!state)fail('missing Store head');
      states.push(state);
    }
    const plan=planReplay({states,readObservation:(...a)=>readFailureObservation(store,...a),registry:catalog.discover('e2e/tests'),targetSha:git('.'),storeSha:git(store)});
    fs.writeFileSync(out,JSON.stringify(plan,null,2)+'\n',{flag:'wx'});
  }else if(op==='report'){
    const [planFile,reportFile,assertionsFile,current,out]=args;
    const result=resultReplay({plan:readJson(planFile),report:readBoundedReport(reportFile),assertions:readJson(assertionsFile),
      runId:Number(process.env.GITHUB_RUN_ID),attempt:Number(process.env.GITHUB_RUN_ATTEMPT),observedMainSha:current});
    fs.writeFileSync(out,JSON.stringify(result,null,2)+'\n',{flag:'wx'});
    console.log('E2E_FAILURE_SELECTED_REPLAY_V1 '+JSON.stringify(result));
    if(replayReportFailed(result))process.exitCode=1;
  }else fail('usage: self-test | plan STORE OUT | report PLAN REPORT ASSERTIONS CURRENT_SHA OUT');
}
if(process.argv[1]&&path.resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  try{main();}catch(e){console.error(String(e.message));process.exitCode=2;}
}
