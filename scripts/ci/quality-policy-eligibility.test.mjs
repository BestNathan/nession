import assert from 'node:assert/strict';
import test from 'node:test';
import fs from 'node:fs';
import {classifyPolicyEdits,expandableGate,isQualityPolicyFile} from './quality-policy-eligibility.mjs';

const workflow='.github/workflows/ci-quality.yml';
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
