// Live verifier for the explicit matrix. The historical provider separately
// requires this verifier's successful job and a completed successful run.
import assert from 'node:assert/strict';
import { createTrustedReadContext } from '../../evidence/reader.mjs';
import { githubJobLog } from '../../acceptance-ci-evidence.mjs';
import { readChromeNativeReceipt } from '../../evidence/providers/chrome-native-extension.mjs';
import { admitExtensionSource } from './admission.mjs';

const { GITHUB_SHA:policy,CANDIDATE_SHA:candidate,GITHUB_ACTOR:actor,
  GITHUB_TRIGGERING_ACTOR:triggeringActor,GITHUB_REPOSITORY:repository,GITHUB_EVENT_NAME:event,
  GITHUB_REF:ref,GITHUB_RUN_ID:run,GITHUB_RUN_ATTEMPT:attempt,QUALITY_PLAN_DIGEST:expectedDigest } = process.env;
const reader=createTrustedReadContext({requestText:githubJobLog});
const admitted=await admitExtensionSource({policy,candidate,actor,triggeringActor,repository,event,ref,run,attempt},reader);
const observed=await reader.getJson('/repos/'+admitted.repository+'/actions/runs/'+admitted.run);
const receipt=await readChromeNativeReceipt(reader,observed,{repository,target_sha:candidate,stage:'pr'},{live:true});
assert.equal(receipt.plan_digest,expectedDigest,'foreign explicit acceptance plan');
console.log('Authenticated exact-source Chrome extension and UID Gate execution');
