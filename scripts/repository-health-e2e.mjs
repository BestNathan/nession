#!/usr/bin/env node
// Read existing Full regression evidence only. No test execution or admission authority.
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readFileSync} from 'node:fs';
import {execFileSync} from 'node:child_process';
import {resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {summarize} from '../e2e/runner/selected-report.mjs';
import catalog from '../e2e/runner/test-catalog.cjs';
import list from '../e2e/runner/verify-playwright-list.cjs';
import {execution,REPO,SHA,validSample} from './collect-repo-health.mjs';
const hash=s=>createHash('sha256').update(s).digest('hex');
export function failedMeasurement(report,assertions,listing,selected,sha){
  assert.ok(SHA.test(sha)&&selected.length>0);
  const files=list.parseSpecFiles(listing);
  catalog.verifyDiscoveredFiles(selected,files);
  const total=listing.match(/^Total: (\d+) tests? in \d+ files?\s*$/m);
  assert.ok(total&&Number(total[1])===files.length,'incomplete test discovery');
  assert.ok(Array.isArray(report.suites)&&Array.isArray(report.errors)&&report.errors.length===0,'incomplete Full report');
  function verify(suites){
    for(const s of suites){
      for(const spec of s.specs??[])for(const t of spec.tests??[]){
        assert.ok(['expected','unexpected','flaky'].includes(t.status)&&Array.isArray(t.results)&&t.results.length>0,
          'test did not finish');
        assert.ok(t.results.every(r=>['passed','failed','timedOut'].includes(r.status)),'nonterminal test attempt');
      }
      verify(s.suites??[]);
    }
  }
  verify(report.suites);
  const rows=summarize({schema_version:1,kind:'issue_e2e_selection',mode:'selected',
    target_sha:sha,plan_digest:hash(JSON.stringify(selected)),selected},report,assertions).results;
  let passed=0,failed=0,flaky=0;
  for(const row of rows){
    assert.equal(row.discovered,files.filter(f=>f==='tests/browser/'+row.id+'.spec.ts').length);
    assert.equal(row.skipped,0);
    assert.equal(row.discovered,row.passed+row.failed+row.flaky);
    passed+=row.passed;failed+=row.failed;flaky+=row.flaky;
  }
  assert.equal(passed+failed+flaky,files.length);
  assert.equal(report.stats.expected,passed);assert.equal(report.stats.unexpected,failed);
  assert.equal(report.stats.flaky,flaky);assert.equal(report.stats.skipped,0);
  assert.ok(failed+flaky>0,'no observed failed tests');
  return execution(passed,failed+flaky,0);
}
function selfTest(){
  const sha='a'.repeat(40),selected=[{id:'one',file:'tests/browser/one.spec.ts'}];
  const listing='[chromium] › one.spec.ts:8:1 › test\nTotal: 1 test in 1 file\n';
  const report={errors:[],stats:{expected:0,unexpected:1,flaky:0,skipped:0},suites:[{file:'one.spec.ts',specs:[
    {title:'test',line:8,tests:[{status:'unexpected',results:[{retry:0,status:'failed'}]}]}
  ]}]};
  const proof={schema_version:1,kind:'playwright_assertion_steps',tests:[{id:'one',title:'test',line:8,retry:0,status:'failed',assertions:1}]};
  assert.deepEqual(failedMeasurement(report,proof,listing,selected,sha),execution(0,1,0));
  assert.throws(()=>failedMeasurement(report,proof,listing.replace('1 test','2 tests'),selected,sha));
  assert.throws(()=>failedMeasurement(report,{...proof,tests:[]},listing,selected,sha));
  assert.throws(()=>failedMeasurement({...report,errors:[{}]},proof,listing,selected,sha));
  assert.throws(()=>failedMeasurement({...report,suites:[]},proof,listing,selected,sha));
  console.log('Full failed measurement fixtures passed');
}
if(process.argv[1]&&resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  if(process.argv[2]==='--self-test')selfTest();
  else try{
    const [reportPath,assertionsPath,listPath]=process.argv.slice(2);
    const report=readFileSync(reportPath),assertions=readFileSync(assertionsPath),listing=readFileSync(listPath);
    const sha=execFileSync('git',['rev-parse','HEAD'],{encoding:'utf8'}).trim();
    assert.equal(process.env.GITHUB_REPOSITORY,REPO);assert.equal(process.env.GITHUB_SHA,sha);
    const sample={schema_version:1,repository:REPO,gate_id:'e2e-playwright',scope:'full',source_sha:sha,
      run_id:Number(process.env.GITHUB_RUN_ID),run_attempt:Number(process.env.GITHUB_RUN_ATTEMPT),
      measured_at:new Date().toISOString(),outcome:'failure',completeness:'complete',
      report_digest:hash(JSON.stringify([hash(report),hash(assertions),hash(listing)])),
      value:failedMeasurement(JSON.parse(report),JSON.parse(assertions),listing.toString('utf8'),
        catalog.discover(resolve('e2e/tests/browser')),sha)};
    assert.ok(validSample(sample,'e2e-playwright'));
    console.log('REPO_HEALTH_E2E_V1 '+JSON.stringify(sample));
  }catch{console.log('Complete failed Full measurement unavailable');}
}
