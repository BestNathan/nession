#!/usr/bin/env node
// Explicit owner-reviewed incident association and split. Never infer cause
// from shared run, title, spec or model hypothesis; never mutate GitHub Issues.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {execFileSync} from 'node:child_process';
import {applyIncidentDecision,incidentIdentity,readFailureAdmission,recordE2EFailureObservation,readIncidentArchiveOwners} from './lib/agent/orchestration/e2e-failure-ledger.mjs';
import {audit} from './e2e-failure-migration-audit.mjs';
import {migrationDryRun} from './e2e-failure-analysis-publish.mjs';
const REPO='BestNathan/nession';
function fail(m){throw Error('incident decision: '+m);}
function api(ep){return JSON.parse(execFileSync('gh',['api','repos/'+REPO+'/'+ep],{encoding:'utf8',maxBuffer:32*1024*1024,timeout:60000,stdio:['ignore','pipe','pipe']}));}
function inventory(){
  const rows=[],seen=new Set();
  for(let p=1;p<=200;p++){
    const page=api('issues?state=all&sort=created&direction=asc&per_page=100&page='+p);
    if(!Array.isArray(page)||page.length>100)fail('incomplete Issue inventory');
    for(const i of page){if(seen.has(i.number))fail('duplicate Issue inventory');seen.add(i.number);rows.push(i);}
    if(page.length<100)return rows;
  }
  fail('Issue inventory bound exceeded');
}
function apply(store,input){
  if(process.env.GITHUB_REPOSITORY!==REPO||process.env.GITHUB_EVENT_NAME!=='workflow_dispatch'||
    process.env.GITHUB_REF!=='refs/heads/main'||process.env.GITHUB_ACTOR!=='BestNathan')fail('explicit owner main dispatch required');
  const target=execFileSync('git',['rev-parse','HEAD'],{encoding:'utf8'}).trim();
  const supplied=JSON.parse(fs.readFileSync(input,'utf8'));
  if(supplied.target_sha!==target||api('branches/main').commit.sha!==target)fail('reviewed target advanced');
  const decision={...supplied,review_run_id:Number(process.env.GITHUB_RUN_ID),review_attempt:Number(process.env.GITHUB_RUN_ATTEMPT)};
  const issues=inventory();
  if(api('branches/main').commit.sha!==target)fail('reviewed target advanced during inventory');
  const result=applyIncidentDecision(store,{decision,issues});
  console.log('E2E_INCIDENT_DECISION_V1 '+JSON.stringify(result));
}
function selfTest(){
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'e2e-incident-'));
  try{
    const now='2026-12-05T00:00:00Z',sha='a'.repeat(40),digest='sha256:'+'b'.repeat(64);
    const make=(id,line)=>({authenticated:true,source:{repository:REPO,workflow_path:'.github/workflows/e2e-full-regression.yml',event:'schedule',branch:'main',conclusion:'failure',run_id:id,run_attempt:1,target_sha:sha,completed_at:now,acceptance_record_path:'runs/'+sha+'/full-regression/'+id+'-1.json'},artifact:{id,digest},classification:'candidate_test_failure',results:[{test_id:'fixture-visual-app',kind:'assertion_failed',actionable:true,assertion_code:'playwright_unexpected',stable_frame:'fixture-visual-app.spec.ts:'+line+':2',affected_invariant:'fixture-visual-app',environment_specific:false}]});
    const a=recordE2EFailureObservation(root,make(1,10),{now}),b=recordE2EFailureObservation(root,make(2,20),{now});
    const member=(x,id)=>({fingerprint:x.fingerprint,epoch:1,expected_version:readFailureAdmission(root,x.fingerprint).version,source:{run_id:id,run_attempt:1,target_sha:sha,artifact_digest:digest}});
    const marker=x=>'<!-- nession-e2e-failure-fingerprint: '+x.fingerprint+' -->';
    const archived=x=>'<!-- nession-e2e-historical-fingerprint: '+x.fingerprint+' -->';
    const issue=(number,body)=>({number,state:'open',body,labels:[{name:'source:e2e'}]});
    const base={target_sha:sha,review_run_id:99,review_attempt:1,reason:'Owner reviewed independent image evidence for same invariant',contradictions:'No contradictory evidence in reviewed bounded source artifacts'};
    const decision={...base,action:'associate',basis:'shared-invariant',groups:[{canonical_issue:101,members:[member(a,1),member(b,2)]}]};
    const issues=[issue(101,marker(a)+'\n'+marker(b))];
    assert.notEqual(incidentIdentity(readFailureAdmission(root,a.fingerprint).state),incidentIdentity(readFailureAdmission(root,b.fingerprint).state));
    assert.throws(()=>applyIncidentDecision(root,{decision:{...decision,basis:'same-run'},issues,now}),/basis/);
    assert.throws(()=>applyIncidentDecision(root,{decision,issues:[...issues,issue(102,marker(a))],now}),/uniquely/);
    const tampered=structuredClone(decision);tampered.groups[0].members[1].source.artifact_digest='sha256:'+'f'.repeat(64);
    assert.throws(()=>applyIncidentDecision(root,{decision:tampered,issues,now}),/evidence mismatch/);
    const associated=applyIncidentDecision(root,{decision,issues,now});
    assert.equal(associated.member_count,2);
    const sa=readFailureAdmission(root,a.fingerprint).state,sb=readFailureAdmission(root,b.fingerprint).state;
    assert.equal(sa.incident.id,sb.incident.id);assert.equal(sa.bug_issue,101);assert.equal(sb.status,'issue_linked');
    assert.equal(sa.epoch,1);assert.equal(sb.epoch,1);
    assert.equal(applyIncidentDecision(root,{decision,issues,now}).replayed,true);
    assert.equal(applyIncidentDecision(root,{decision:{...decision,review_run_id:111,review_attempt:2},issues,now}).replayed,true);
    assert.throws(()=>applyIncidentDecision(root,{decision,issues:[issue(101,marker(a)+'\n'+marker(b)+'\n<!-- nession-e2e-failure-fingerprint: e2e1:'+'f'.repeat(64)+' -->')],now}),/omitted or extra/);
    assert.equal(recordE2EFailureObservation(root,make(1,10),{now}).decision.action,'REUSE_ANALYSIS');
    const split={...base,review_run_id:100,action:'split',basis:'independent-invariant',reason:'New evidence disproves shared invariant',groups:[{canonical_issue:101,members:[member(a,1)]},{canonical_issue:102,members:[member(b,2)]}]};
    assert.throws(()=>applyIncidentDecision(root,{decision:split,issues:[issue(101,marker(a)),issue(102,marker(b))],now}),/historical marker/);
    const splitIssues=[issue(101,marker(a)+'\n'+archived(b)),issue(102,marker(b))];
    const stale=structuredClone(split);stale.groups[1].members[0].expected_version--;
    assert.throws(()=>applyIncidentDecision(root,{decision:stale,issues:splitIssues,now}),/stale/);
    assert.equal(readFailureAdmission(root,a.fingerprint).state.incident.id,sa.incident.id);
    applyIncidentDecision(root,{decision:split,issues:splitIssues,now});
    assert.notEqual(readFailureAdmission(root,a.fingerprint).state.incident.id,readFailureAdmission(root,b.fingerprint).state.incident.id);
    assert.equal(readFailureAdmission(root,b.fingerprint).state.bug_issue,102);
    assert.equal(readFailureAdmission(root,b.fingerprint).state.epoch,1);
    assert.ok(fs.existsSync(path.join(root,'e2e-failures',b.fingerprint.slice(5),'states','00000002.json')));
    const mergeAgain={...base,review_run_id:101,action:'associate',basis:'shared-invariant',
      groups:[{canonical_issue:101,members:[member(a,1),member(b,2)]}]};
    const archivedOnly=[issue(101,marker(a)+'\n'+marker(b)+'\n'+archived(b)),issue(102,archived(b))];
    applyIncidentDecision(root,{decision:mergeAgain,issues:archivedOnly,now});
    const bindings=new Map([a,b].map(x=>[x.fingerprint,readFailureAdmission(root,x.fingerprint).state]));
    const archiveOwners=new Map([a,b].map(x=>[x.fingerprint,readIncidentArchiveOwners(root,x.fingerprint)]));
    assert.deepEqual(archiveOwners.get(b.fingerprint),[101,102]);
    const auditInput={issues:archivedOnly,labels:[],bindings,sourceSha:sha,storeSha:'b'.repeat(40),consumers:[],dryRun:migrationDryRun,archiveOwners};
    const report=audit(auditInput);
    assert.equal(report.identity_ready,true,JSON.stringify(report.errors));
    assert.equal(report.candidate_count,1);
    assert.equal(report.historical_owners.length,2);
    assert.equal(audit({...auditInput,issues:[archivedOnly[0]]}).identity_ready,false);
    assert.equal(audit({...auditInput,issues:[...archivedOnly,issue(103,archived(b))]}).identity_ready,false);
    assert.equal(audit({...auditInput,issues:[...archivedOnly,issue(103,marker(b))]}).identity_ready,false);
    console.log('incident association, manual canonical owner, split, historical-only Issue readback, CAS, idempotence and ambiguity fixtures passed');
  }finally{fs.rmSync(root,{recursive:true,force:true});}
}
if(process.argv[1]&&path.resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  try{if(process.argv[2]==='self-test')selfTest();else if(process.argv[2]==='apply')apply(process.argv[3],process.argv[4]);else fail('use self-test or apply STORE DECISION');}
  catch(e){console.error(String(e.message));process.exitCode=1;}
}
