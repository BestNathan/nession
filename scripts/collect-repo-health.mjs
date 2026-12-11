#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';

function fail(message, fix) {
  throw new Error(`${message}\n  Fix: ${fix}`);
}

function gitSha() {
  return execFileSync('git', ['rev-parse', 'HEAD'], { encoding: 'utf8' }).trim();
}

export function execution(passed, failed, skipped) {
  assert.ok([passed, failed, skipped].every(n => Number.isSafeInteger(n) && n >= 0));
  const denominator = passed + failed;
  return {
    total: passed + failed + skipped,
    passed,
    failed,
    skipped,
    pass_rate: denominator === 0 ? null : passed / denominator,
  };
}

function stripAnsi(text) {
  return text.replace(/\u001b\[[0-9;]*m/g, '');
}

function rustThresholds() {
  const text = readFileSync('scripts/check-coverage.sh', 'utf8');
  const thresholds = {};
  for (const match of text.matchAll(/\["([^"]+)"\]=(\d+)/g)) {
    thresholds[match[1]] = Number(match[2]);
  }
  if (Object.keys(thresholds).length === 0) {
    fail(
      'could not read Rust coverage crate thresholds',
      'keep THRESHOLDS in scripts/check-coverage.sh machine-readable.',
    );
  }
  return thresholds;
}

function parseRustCoverage(payload, thresholds) {
  const files = payload?.data?.[0]?.files;
  if (!Array.isArray(files)) {
    fail(
      'cargo llvm-cov JSON has no data[0].files',
      'verify cargo-llvm-cov still emits LLVM coverage JSON.',
    );
  }

  const crates = {};
  let coveredTotal = 0;
  let lineTotal = 0;

  for (const [crate, threshold] of Object.entries(thresholds)) {
    let covered = 0;
    let total = 0;
    for (const file of files) {
      const filename = String(file.filename ?? '').replaceAll('\\', '/');
      if (
        !filename.includes(`/crates/${crate}/`) ||
        filename.endsWith('/main.rs')
      ) {
        continue;
      }
      const l = file?.summary?.lines;
      assert.ok(Number.isSafeInteger(l?.covered) && Number.isSafeInteger(l?.count) &&
        l.covered >= 0 && l.count >= l.covered, 'invalid LLVM coverage counts');
      covered += l.covered;
      total += l.count;
    }

    assert.ok(total > 0, 'missing crate coverage');
    crates[crate] = {
      lines: {
        covered,
        total,
        rate: total === 0 ? null : covered / total,
      },
      threshold: threshold / 100,
    };
    coveredTotal += covered;
    lineTotal += total;
  }

  return {
    lines: {
      covered: coveredTotal,
      total: lineTotal,
      rate: lineTotal === 0 ? null : coveredTotal / lineTotal,
    },
    crates,
  };
}

export const KEYS = Object.freeze(['rust-test-unit','rust-test-integration','rust-coverage',
  'web-test-unit','web-test-integration','web-coverage','e2e-playwright']);
export const REPO = 'BestNathan/nession';
export const SHA = /^[a-f0-9]{40}$/;
const hash = data => createHash('sha256').update(data).digest('hex');
const positive = n => Number.isSafeInteger(n) && n > 0;
const timestamp = s => typeof s === 'string' && Number.isFinite(Date.parse(s));

// A failed observation is not a failed Gate. Preserve only bounded numeric
// diagnostics in the short-lived producer artifact, never raw test stdout.
export function cargoReportDiagnostics(text, inventory) {
  const matches = [...stripAnsi(text).matchAll(
    /^test result:\s+\w+\.\s+(\d+) passed;\s+(\d+) failed;\s+(\d+) ignored;\s+\d+ measured;\s+(\d+) filtered out/gm)];
  return {matches, diagnostic:{
    expected_targets:positive(inventory?.target_count)?inventory.target_count:null,
    observed_summaries:matches.length,
    filtered_targets:matches.filter(m=>Number(m[4])!==0).length,
  }};
}
export function parseCargoReport(text, inventory, rc) {
  assert.equal(inventory?.schema, 'nession.rust-test-route.v1');
  assert.ok(positive(inventory.target_count));
  const {matches}=cargoReportDiagnostics(text,inventory);
  assert.equal(matches.length, inventory.target_count, 'incomplete Rust target execution');
  assert.ok(matches.every(m => Number(m[4]) === 0), 'filtered Rust execution');
  const sums = [1,2,3].map(i => matches.reduce((n,m) => n+Number(m[i]),0));
  assert.ok(rc === 0 ? sums[1] === 0 : rc === 101 && sums[1] > 0, 'unproven Rust outcome');
  const value = execution(...sums);
  assert.ok(positive(value.total));
  return value;
}
export function parseVitestReport(report, rc) {
  const {numTotalTests:total,numPassedTests:passed,numFailedTests:failed} = report;
  assert.ok([total,passed,failed].every(n=>Number.isSafeInteger(n)&&n>=0) && positive(total) && passed+failed<=total);
  assert.ok(Array.isArray(report.testResults) && report.testResults.length>0);
  assert.equal(report.testResults.reduce((n,file)=>{
    assert.ok(Array.isArray(file.assertionResults) && file.assertionResults.length>0);
    return n+file.assertionResults.length;
  },0),total,'incomplete Vitest report');
  assert.ok(rc===0 ? failed===0 && report.success===true : rc===1 && failed>0 && report.success===false,
    'unproven Vitest outcome');
  return execution(passed,failed,total-passed-failed);
}
function lineCounts(covered,total) {
  assert.ok(Number.isSafeInteger(covered)&&covered>=0&&positive(total)&&covered<=total);
  return {covered,total,rate:covered/total};
}
function bounded(path, max=128*1024*1024) {
  const b=readFileSync(path);
  assert.ok(b.length>0&&b.length<=max,'missing/oversized report');
  return b;
}
function emit(key,report,inventory,rc,out) {
  assert.ok(KEYS.includes(key)&&key!=='e2e-playwright');
  const source_sha=gitSha(),run_id=Number(process.env.GITHUB_RUN_ID),run_attempt=Number(process.env.GITHUB_RUN_ATTEMPT);
  assert.ok(SHA.test(source_sha)&&positive(run_id)&&positive(run_attempt));
  const result={schema_version:1,repository:REPO,gate_id:key,scope:'full',source_sha,run_id,run_attempt,
    measured_at:new Date().toISOString(),outcome:rc===0?'success':'failure',
    completeness:'unavailable',report_digest:null,value:null};
  let rustDiagnostic;
  try {
    const bytes=bounded(report);
    if(key.startsWith('rust-test-')){
      const inv=JSON.parse(bounded(inventory,1024*1024));
      assert.equal(inv.mode,key==='rust-test-unit'?'unit':'integration');
      const output=bytes.toString('utf8');
      rustDiagnostic=cargoReportDiagnostics(output,inv).diagnostic;
      result.value=parseCargoReport(output,inv,rc);
    }else if(key.startsWith('web-test-')){
      result.value=parseVitestReport(JSON.parse(bytes),rc);
    }else if(key==='rust-coverage'){
      assert.ok(rc===0||rc===1);
      result.value={...parseRustCoverage(JSON.parse(bytes),rustThresholds()),
        definition:hash(readFileSync('scripts/check-coverage.sh'))};
    }else{
      assert.equal(rc,0,'unproven Web coverage execution');
      const l=JSON.parse(bytes)?.total?.lines;
      result.value={lines:lineCounts(l?.covered,l?.total),definition:hash(readFileSync('web/vite.config.ts'))};
    }
    result.report_digest=hash(bytes);
    result.completeness='complete';
    assert.ok(validSample(result,key),'invalid normalized measurement');
  }catch(error){
    result.value=null;result.report_digest=null;result.completeness='unavailable';
    if(rustDiagnostic)result.diagnostic={kind:'rust_route_summary',...rustDiagnostic};
    console.warn('Repository health report unavailable for '+key+': '+error.message.slice(0,180));
  }
  mkdirSync(dirname(resolve(out)),{recursive:true});
  writeFileSync(out,JSON.stringify(result)+'\n');
}
export function validSample(s,key){
  if(!s||s.schema_version!==1||s.repository!==REPO||s.gate_id!==key||s.scope!=='full'||
     !SHA.test(s.source_sha??'')||!positive(s.run_id)||!positive(s.run_attempt)||!timestamp(s.measured_at)||
     !['success','failure'].includes(s.outcome)||s.completeness!=='complete'||
     !/^[a-f0-9]{64}$/.test(s.report_digest??''))return false;
  try{
    const v=s.value;
    if(key.endsWith('coverage')){
      assert.deepEqual(v.lines,lineCounts(v.lines.covered,v.lines.total));
      assert.match(v.definition,/^[a-f0-9]{64}$/);
      if(key==='rust-coverage'){
        assert.ok(v.crates&&Object.keys(v.crates).length>0&&Object.keys(v.crates).length<=100);
        let covered=0,total=0;
        for(const [crate,c] of Object.entries(v.crates)){
          assert.match(crate,/^[a-zA-Z0-9_-]+$/);
          assert.deepEqual(c.lines,lineCounts(c.lines.covered,c.lines.total));
          assert.ok(Number.isFinite(c.threshold)&&c.threshold>=0&&c.threshold<=1);
          covered+=c.lines.covered;total+=c.lines.total;
        }
        assert.equal(covered,v.lines.covered);assert.equal(total,v.lines.total);
      }
    }else{
      assert.deepEqual(v,execution(v.passed,v.failed,v.skipped));assert.ok(positive(v.total));
      assert.equal(s.outcome==='success',v.failed===0);
    }
    return true;
  }catch{return false;}
}
// Strip all undeclared fields from persisted measurements. Artifacts are
// data-only and must never become a channel for arbitrary public text.
export function canonicalSample(s,key){
  const v=s.value;
  const value=key.endsWith('coverage')?{
    lines:lineCounts(v.lines.covered,v.lines.total),definition:v.definition,
    ...(key==='rust-coverage'?{crates:Object.fromEntries(Object.entries(v.crates).map(([id,c])=>[id,{
      lines:lineCounts(c.lines.covered,c.lines.total),threshold:c.threshold
    }]))}:{})
  }:execution(v.passed,v.failed,v.skipped);
  return {schema_version:1,repository:REPO,gate_id:key,scope:'full',source_sha:s.source_sha,
    workflow_id:s.workflow_id,run_id:s.run_id,run_attempt:s.run_attempt,job_id:s.job_id,
    ...(positive(s.artifact_id)?{artifact_id:s.artifact_id}:{}),measured_at:s.measured_at,
    outcome:s.outcome,completeness:'complete',report_digest:s.report_digest,value};
}
export function ancestor(a,b){
  if(!SHA.test(a??'')||!SHA.test(b??''))return false;
  try{execFileSync('git',['merge-base','--is-ancestor',a,b],{stdio:'ignore'});return true;}
  catch{return false;}
}
export function newer(a,b,isAncestor=ancestor){
  if(!b)return true;
  if(a.source_sha!==b.source_sha){
    if(isAncestor(b.source_sha,a.source_sha))return true;
    if(isAncestor(a.source_sha,b.source_sha))return false;
  }
  return Date.parse(a.measured_at)>Date.parse(b.measured_at)||
    (a.measured_at===b.measured_at&&(a.run_id>b.run_id||(a.run_id===b.run_id&&a.run_attempt>b.run_attempt)));
}
export function mergeHealth(previous,candidates,main,isAncestor=ancestor){
  const result={};
  for(const key of KEYS){
    const old=previous?.[key]?.sample,next=candidates?.[key]?.sample;
    const valid=x=>validSample(x,key)&&positive(x.workflow_id)&&positive(x.job_id)&&isAncestor(x.source_sha,main);
    let sample=valid(old)?canonicalSample(old,key):null;
    if(valid(next)&&newer(next,sample,isAncestor))sample=canonicalSample(next,key);
    const oldAttempt=previous?.[key]?.latest_attempt,nextAttempt=candidates?.[key]?.latest_attempt;
    const validAttempt=x=>x&&SHA.test(x.source_sha??'')&&isAncestor(x.source_sha,main)&&
      positive(x.run_id)&&positive(x.run_attempt)&&timestamp(x.measured_at)&&
      ['success','failure','cancelled','timed_out','skipped','neutral','action_required','startup_failure'].includes(x.outcome);
    let latest_attempt=validAttempt(oldAttempt)?oldAttempt:null;
    if(validAttempt(nextAttempt)&&newer(nextAttempt,latest_attempt,isAncestor))latest_attempt=nextAttempt;
    if(latest_attempt)latest_attempt={source_sha:latest_attempt.source_sha,run_id:latest_attempt.run_id,run_attempt:latest_attempt.run_attempt,
      workflow_id:positive(latest_attempt.workflow_id)?latest_attempt.workflow_id:null,job_id:positive(latest_attempt.job_id)?latest_attempt.job_id:null,
      measured_at:latest_attempt.measured_at,outcome:latest_attempt.outcome};
    result[key]={status:sample?(sample.source_sha===main?'fresh':'stale'):'unavailable',sample,latest_attempt,
      discovery:candidates?.[key]?.discovery==='complete'?'complete':'incomplete'};
  }
  return result;
}
function selfTest(){
  const inv={schema:'nession.rust-test-route.v1',target_count:2};
  const row='test result: ok. 10 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out';
  assert.deepEqual(parseCargoReport(row+'\n'+row,inv,0),execution(20,0,4));
  assert.throws(()=>parseCargoReport(row,inv,0),/incomplete/);
  assert.deepEqual(cargoReportDiagnostics(row,inv).diagnostic,{expected_targets:2,observed_summaries:1,filtered_targets:0});
  assert.deepEqual(cargoReportDiagnostics(row.replace('0 filtered','1 filtered')+'\n'+row,inv).diagnostic,
    {expected_targets:2,observed_summaries:2,filtered_targets:1});
  assert.throws(()=>parseCargoReport(row.replace('0 filtered','1 filtered')+'\n'+row,inv,0),/filtered/);
  assert.deepEqual(parseCargoReport(row+'\n'+row.replace('ok. 10 passed; 0 failed','FAILED. 9 passed; 1 failed'),inv,101),execution(19,1,4));
  const web={numTotalTests:2,numPassedTests:1,numFailedTests:1,success:false,testResults:[{assertionResults:[{},{}]}]};
  assert.deepEqual(parseVitestReport(web,1),execution(1,1,0));
  assert.throws(()=>parseVitestReport({...web,testResults:[]},1));
  const a='a'.repeat(40),b='b'.repeat(40);
  const sample={schema_version:1,repository:REPO,gate_id:'rust-test-unit',scope:'full',source_sha:a,run_id:1,
    run_attempt:1,workflow_id:2,job_id:3,measured_at:'2026-12-07T00:00:00Z',outcome:'success',
    completeness:'complete',report_digest:'c'.repeat(64),value:execution(9,0,1)};
  const isAncestor=(x,y)=>x===y||(x===a&&y===b);
  const old={'rust-test-unit':{sample}};
  assert.equal(mergeHealth(old,{},b,isAncestor)['rust-test-unit'].status,'stale');
  assert.equal(mergeHealth(old,{},a,isAncestor)['rust-test-unit'].status,'fresh');
  assert.equal(mergeHealth({}, {},b,isAncestor)['e2e-playwright'].status,'unavailable');
  assert.equal(mergeHealth(old,{'rust-test-unit':{sample:{...sample,source_sha:b,run_id:2}}},b,isAncestor)['rust-test-unit'].status,'fresh');
  assert.equal(mergeHealth(old,{'rust-test-unit':{sample:{...sample,repository:'foreign/repo'}}},b,isAncestor)['rust-test-unit'].sample.run_id,1);
  assert.equal(mergeHealth(old,{'rust-test-unit':{sample:{...sample,source_sha:'f'.repeat(40)}}},b,isAncestor)['rust-test-unit'].sample.source_sha,a);
  assert.equal(mergeHealth({}, {'rust-test-unit':{sample:{...sample,secret:'do not publish'}}},a,isAncestor)['rust-test-unit'].sample.secret,undefined);
  console.log('Repository health report and latest snapshot self-tests passed');
}
if(process.argv[1]&&resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  if(process.argv[2]==='--self-test')selfTest();
  else if(process.argv[2]==='emit'){
    const [key,report,inventory,rc,out]=process.argv.slice(3);
    emit(key,report,inventory,Number(rc),out);
  }else throw Error('usage: collect-repo-health.mjs --self-test | emit GATE REPORT INVENTORY EXIT OUTPUT');
}
