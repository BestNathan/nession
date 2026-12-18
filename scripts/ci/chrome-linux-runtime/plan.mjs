// This explicit acceptance plan is intentionally distinct from ordinary PR
// Quality. It never emits rust-check/web-check compatibility flags.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { digest } from '../../../gates/lib/impact.mjs';
import { readCatalog } from '../../../gates/lib/catalog.mjs';
import { scheduleGateJobs } from '../quality-execution.mjs';
import { createTrustedReadContext } from '../../evidence/reader.mjs';
import { admitExtensionSource, contract } from './admission.mjs';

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

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  const [mode,file] = process.argv.slice(2);
  assert.ok(['create','verify'].includes(mode) && file, 'expected create|verify and protected plan path');
  const { GITHUB_SHA: policy, CANDIDATE_SHA: candidate, GITHUB_ACTOR: actor,
    GITHUB_TRIGGERING_ACTOR: triggeringActor, GITHUB_REPOSITORY: repository,
    GITHUB_EVENT_NAME: event, GITHUB_REF: ref, GITHUB_RUN_ID: run, GITHUB_RUN_ATTEMPT: attempt } = process.env;
  const admission = await admitExtensionSource({policy,candidate,actor,triggeringActor,repository,event,ref,run,attempt},
    createTrustedReadContext());
  const root = fileURLToPath(new URL('../../../', import.meta.url));
  const gates = readCatalog(root).gates;
  const plan = mode === 'create'
    ? createExtensionPlan(admission, gates)
    : verifyExtensionPlan(JSON.parse(fs.readFileSync(file,'utf8')), admission, gates);
  if (mode === 'create') fs.writeFileSync(file, JSON.stringify(plan));
  else assert.equal(plan.plan_digest, process.env.QUALITY_PLAN_DIGEST,'unexpected explicit plan digest');
  console.log(JSON.stringify({candidate:plan.candidate,policy:plan.policy,plan_digest:plan.plan_digest}));
}
