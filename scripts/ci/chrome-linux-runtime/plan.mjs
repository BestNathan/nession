// This explicit acceptance plan is intentionally distinct from ordinary PR
// Quality. It never emits rust-check/web-check compatibility flags.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { readCatalog } from '../../../gates/lib/catalog.mjs';
import { createTrustedReadContext } from '../../evidence/reader.mjs';
import { admitExtensionSource } from './admission.mjs';
import { createExtensionPlan, verifyExtensionPlan } from '../../evidence/chrome-native-plan.mjs';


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
  if (mode === 'create') {
    fs.writeFileSync(file, JSON.stringify(plan));
    if (process.env.GITHUB_OUTPUT) {
      const outputs = {atomic:true,has_gates:true,matrix:JSON.stringify(plan.matrix),
        receipt_digest:plan.plan_digest,bootstrap:'{}',actionlint:false,analytics:false,controller:false,
        instruction:false,native:false,rust:false,tooling:false,web:false,workflow:false,ws_baseline:false};
      fs.appendFileSync(process.env.GITHUB_OUTPUT,Object.entries(outputs).map(([key,value])=>key+'='+value+'\n').join(''));
    }
  } else assert.equal(plan.plan_digest, process.env.QUALITY_PLAN_DIGEST,'unexpected explicit plan digest');
  console.log(JSON.stringify({candidate:plan.candidate,policy:plan.policy,plan_digest:plan.plan_digest}));
}
