import assert from 'node:assert/strict';
import test from 'node:test';
import { contract } from '../../evidence/chrome-native-contract.mjs';
import { createExtensionPlan, verifyExtensionPlan } from '../../evidence/chrome-native-plan.mjs';
const admission = {repository:contract.repository,pull:contract.candidate_pr,candidate:contract.candidate_sha,
  policy:'a'.repeat(40),run:42,attempt:1};
const gates = [{id:contract.gate,requires:['linux','native-chrome-linux','bash','node','python3']}];

test('a protected explicit acceptance selects one isolated canonical Gate and no ordinary quality flags',()=>{
  const plan = createExtensionPlan(admission,gates);
  assert.equal(plan.matrix.include.length,1);
  assert.equal(plan.matrix.include[0].id,contract.gate);
  assert.equal(plan.matrix.include[0].kind,'gate');
  assert.equal(plan.matrix.include[0].runsOn,'ubuntu-24.04');
  assert.equal(plan.flags,undefined);
  assert.deepEqual(verifyExtensionPlan(plan,admission,gates),plan);
});

test('cannot route before protected registration, without the capability, with foreign source or mutated plan',()=>{
  assert.throws(()=>createExtensionPlan(admission,[]),/not been registered/);
  assert.throws(()=>createExtensionPlan(admission,[{id:contract.gate,requires:['linux']}]),/missing/);
  assert.throws(()=>createExtensionPlan({...admission,candidate:'b'.repeat(40)},gates));
  const plan = createExtensionPlan(admission,gates);
  assert.throws(()=>verifyExtensionPlan({...plan,policy:'b'.repeat(40)},admission,gates));
  assert.throws(()=>verifyExtensionPlan({...plan,plan_digest:'b'.repeat(64)},admission,gates));
});
