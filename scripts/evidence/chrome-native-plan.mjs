// Shared deterministic explicit native plan construction and validation.
import assert from 'node:assert/strict';
import { digest } from '../../gates/lib/impact.mjs';
import { scheduleGateJobs } from '../ci/quality-execution.mjs';
import { contract } from './chrome-native-contract.mjs';

export function createExtensionPlan(admission, gates) {
  assert.equal(admission.repository, contract.repository);
  assert.equal(admission.pull, contract.candidate_pr);
  assert.equal(admission.candidate, contract.candidate_sha);
  assert.match(admission.policy, /^[a-f0-9]{40}$/);
  assert.ok(Number.isSafeInteger(admission.run) && admission.run > 0);
  assert.equal(admission.attempt, 1);
  const gate = gates.find(item => item.id === contract.gate);
  assert.ok(gate, 'the native extension Gate has not been registered on protected main');
  assert.ok(gate.requires.includes('linux') && gate.requires.includes('native-chrome-linux'),
    'extension Gate is missing the native Linux execution capability');
  const matrix = scheduleGateJobs([{os:'linux',requires:gate.requires,ids:[gate.id]}], new Set([gate.id]), new Set());
  assert.deepEqual(matrix.include.map(item=>({id:item.id,kind:item.kind,runsOn:item.runsOn})),
    [{id:contract.gate,kind:'gate',runsOn:'ubuntu-24.04'}]);
  const plan = {schema_version:1,kind:'explicit-chrome-extension-acceptance',...admission,matrix};
  return {...plan, plan_digest:digest(plan)};
}

export function verifyExtensionPlan(plan, admission, gates) {
  assert.deepEqual(plan, createExtensionPlan(admission,gates),'foreign or modified extension plan');
  return plan;
}
