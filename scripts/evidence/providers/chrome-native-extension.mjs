// Native Chrome extension evidence is authenticated from the protected Quality
// dispatch, its exact plan artifact and the single successful native Gate job.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { parseGate } from '../../../gates/lib/catalog.mjs';
import { contract } from '../chrome-native-contract.mjs';
import { createExtensionPlan, verifyExtensionPlan } from '../chrome-native-plan.mjs';
import { parseExtensionReceipt, parseOrdinaryExtensionReceipt } from '../chrome-native-receipt.mjs';
import { readQualityArtifact } from '../quality-artifact.mjs';
import { successfulJob, completedStep, only, verifyJobArtifact, observedSealedQualityPlan, observedAtomicGateJobs } from '../quality-attempt.mjs';
import { buildEvidence, FULL_SHA_PATTERN } from '../contract.mjs';
import { readAttemptJobs } from '../reader.mjs';
import { providerResult } from './provider-helpers.mjs';

const path = '.github/workflows/' + contract.workflow;
const positive = value => Number.isSafeInteger(value) && value > 0;
const gatePath = 'gates/checks/' + contract.gate + '.sh';

function gateFromBlob(blob) {
  assert.equal(blob.type,'file');
  assert.equal(blob.path,gatePath);
  assert.equal(blob.encoding,'base64');
  assert.ok(positive(blob.size) && blob.size <= 65536);
  assert.match(blob.sha,FULL_SHA_PATTERN);
  const buffer = Buffer.from(blob.content,'base64');
  assert.equal(buffer.length,blob.size);
  const gitHash = createHash('sha1').update('blob ' + buffer.length + '\0').update(buffer).digest('hex');
  assert.equal(blob.sha,gitHash);
  return parseGate(buffer.toString('utf8'),contract.gate);
}

export async function readChromeNativeReceipt(reader, run, query, {readArtifact=readQualityArtifact,live=false}={}) {
  const api = '/repos/' + contract.repository + '/';
  const main = await reader.getJson(api + 'branches/main');
  assert.equal(main.protected,true);
  const ancestry = await reader.getJson(api + 'compare/' + run.head_sha + '...main?per_page=1');
  assert.equal(ancestry.merge_base_commit?.sha,run.head_sha);
  const attempt = await readAttemptJobs(reader.getJson, api + 'actions/runs/' +
    run.id + '/attempts/' + run.run_attempt + '/jobs?per_page=100');
  const scope = only(attempt.jobs.filter(job=>job.name==='scope'),'explicit Chrome acceptance scope');
  successfulJob(scope,run);
  completedStep(scope,'Authenticate exact Chrome extension admission');
  const step = only(scope.steps.filter(step=>/^Preserve explicit Chrome acceptance plan \[[a-f0-9]{64}\]$/.test(step.name)),
    'explicit Chrome plan publication');
  completedStep(scope,step.name);
  const planDigest = step.name.match(/\[([a-f0-9]{64})\]$/)[1];
  const artifacts = await reader.getJson(api+'actions/runs/'+run.id+'/artifacts?per_page=100');
  const artifact = verifyJobArtifact(artifacts,'chrome-extension-plan-'+run.id+'-'+run.run_attempt,scope,run,{head:run.head_sha});
  const plan = await readArtifact(artifact,'chrome-extension-plan.json');
  const source = await reader.getJson(api+'contents/'+gatePath+'?ref='+run.head_sha);
  const admitted = { repository:query.repository, pull:contract.candidate_pr, candidate:query.target_sha,
    policy:run.head_sha, run:run.id, attempt:run.run_attempt };
  verifyExtensionPlan(plan,admitted,[gateFromBlob(source)]);
  assert.equal(plan.plan_digest,planDigest);
  const job = only(attempt.jobs.filter(job=>job.name==='Gate '+contract.gate+' ['+planDigest+']'),'native Chrome Gate job');
  if (!live) {
    const aggregate = only(attempt.jobs.filter(job=>job.name==='atomic-receipts'),'explicit Chrome receipt verifier');
    successfulJob(aggregate,run);
    completedStep(aggregate,'Authenticate explicit Chrome acceptance Gate');
  }
  const receipt = parseExtensionReceipt(await reader.getText(api+'actions/jobs/'+job.id+'/logs',262144),
    run,job,query.target_sha,planDigest,{live});
  assert.ok(receipt,'missing authenticated native Chrome extension receipt');
  return receipt;
}

// Reuse the ordinary Quality provider's already authenticated sealed plan and
// exact attempt jobs. A managed Chrome receipt never implies extension proof.
export async function readOrdinaryChromeExtensionEvidence(reader,query,run,jobs) {
  if (query.repository !== contract.repository || run.status !== 'completed' || run.conclusion !== 'success') return null;
  const plan = observedSealedQualityPlan(run,jobs);
  if (!plan?.selectedIds.includes(contract.gate)) return null;
  const verified = observedAtomicGateJobs(run,jobs);
  const gate = only(verified.gates.filter(item=>item.id===contract.gate),'ordinary native Chrome execution');
  const job = only(jobs.filter(item=>item.id===gate.jobId),'ordinary native Chrome Gate job');
  const endpoint = '/repos/'+query.repository+'/actions/jobs/'+job.id+'/logs';
  const receipt = parseOrdinaryExtensionReceipt(await reader.getText(endpoint,262144),
    run,job,query.target_sha,plan.policySha,plan.digest);
  if (!receipt) return null;
  return buildEvidence({kind:'source.observation',
    subject:{repository:query.repository,sha:query.target_sha,kind:'commit',id:query.target_sha},
    producer:'ci.chrome-native-extension',
    source:{kind:'github.api',locator:{repository:query.repository,endpoint}},
    relation:{kind:'exact_target',target_sha:query.target_sha},
    observed_at:reader.now().toISOString(),authoritative:true,query,
    payload:{observation_type:'chrome_linux_extension',status:'success',receipt},
  });
}

export function createChromeNativeExtensionProvider({readArtifact=readQualityArtifact}={}) {
  return {
    id:'ci.chrome-native-extension',
    domain:'ci',
    supports(query) {
      return query.repository === contract.repository && query.stage === 'pr' &&
        query.target_sha === contract.candidate_sha;
    },
    async collect(query,reader) {
      const api = '/repos/' + contract.repository + '/';
      const response = await reader.getJson(api+'actions/workflows/'+contract.workflow+
        '/runs?event=workflow_dispatch&branch=main&status=success&per_page=100');
      assert.ok(Array.isArray(response.workflow_runs) && response.workflow_runs.length === response.total_count &&
        response.total_count <= 100,'incomplete native Chrome dispatch inventory');
      const runs = response.workflow_runs.filter(run=>run.display_title==='Chrome Linux extension '+query.target_sha);
      if (!runs.length) return providerResult();
      const run = only(runs,'successful explicit Chrome dispatch');
      assert.ok(positive(run.id) && run.run_attempt===1 && FULL_SHA_PATTERN.test(run.head_sha));
      assert.equal(run.path,path);
      assert.equal(run.repository?.full_name,contract.repository);
      assert.equal(run.head_repository?.full_name,contract.repository);
      assert.equal(run.event,'workflow_dispatch');
      assert.equal(run.head_branch,'main');
      assert.equal(run.actor?.login,contract.owner);
      assert.equal(run.triggering_actor?.login,contract.owner);
      assert.equal(run.status,'completed');
      assert.equal(run.conclusion,'success');
      const receipt = await readChromeNativeReceipt(reader,run,query,{readArtifact});
      return providerResult({collected:1,evidence:[buildEvidence({
        kind:'source.observation',
        subject:{repository:query.repository,sha:query.target_sha,kind:'commit',id:query.target_sha},
        producer:'ci.chrome-native-extension',
        source:{kind:'github.api',locator:{repository:query.repository,endpoint:api+'actions/jobs/'+receipt.job_id+'/logs'}},
        relation:{kind:'exact_target',target_sha:query.target_sha},
        observed_at:reader.now().toISOString(),
        authoritative:true,
        query,
        payload:{observation_type:'chrome_linux_extension',status:'success',receipt},
      })]});
    },
  };
}

export async function selfTestChromeNativeExtension() {
  const query = {repository:contract.repository,target_sha:contract.candidate_sha,stage:'pr'};
  const policy = 'a'.repeat(40);
  const repository = {full_name:contract.repository};
  const run = {id:71,run_attempt:1,head_sha:policy,head_branch:'main',event:'workflow_dispatch',
    repository,head_repository:repository,path,display_title:'Chrome Linux extension '+query.target_sha,
    actor:{login:contract.owner},triggering_actor:{login:contract.owner},status:'completed',conclusion:'success'};
  const source = [
    '#!/usr/bin/env bash','set -euo pipefail','GATE_DIR="$(cd "$(dirname "$0")" && pwd -P)"',
    'source "$GATE_DIR/../lib/common.sh"', "GATE_ID='"+contract.gate+"'",
    "GATE_NAME='native fixture'","GATE_COMMAND='bash fixture.sh'","GATE_SUCCESS='fixture observed'",
    "GATE_FAILURE='fixture failed'","GATE_REPAIR='repair fixture'","GATE_OWNER='fixture.sh'",
    "GATE_MATCH_MODE='strict'","GATE_INPUTS=('fixture.sh')",
    "GATE_REQUIRES=('linux' 'native-chrome-linux' 'bash')",
    'gate_check() {','  return 0','}','gate_main "$@"',
  ].join('\n')+'\n';
  const bytes = Buffer.from(source);
  const gitBlobId = createHash('sha1').update('blob '+bytes.length+'\0').update(bytes).digest('hex');
  const blob = {type:'file',path:gatePath,encoding:'base64',size:bytes.length,sha:gitBlobId,content:bytes.toString('base64')};
  const plan = createExtensionPlan({repository:query.repository,pull:contract.candidate_pr,candidate:query.target_sha,
    policy,run:71,attempt:1},[gateFromBlob(blob)]);
  const start = '2026-12-18T01:00:00Z', end = '2026-12-18T01:01:00Z', observed = '2026-12-18T01:00:30Z';
  const step = name=>({name,status:'completed',conclusion:'success',started_at:start,completed_at:end});
  const job = (id,name,steps)=>({id,name,run_id:71,run_attempt:1,head_sha:policy,status:'completed',
    conclusion:'success',started_at:start,completed_at:end,steps:steps.map(step)});
  const jobs = [
    job(72,'scope',['Authenticate exact Chrome extension admission','Preserve explicit Chrome acceptance plan ['+plan.plan_digest+']']),
    job(73,'Gate '+contract.gate+' ['+plan.plan_digest+']',['Execute Gate '+contract.gate]),
    job(74,'atomic-receipts',['Authenticate explicit Chrome acceptance Gate']),
  ];
  const artifact = {id:75,name:'chrome-extension-plan-71-1',expired:false,size_in_bytes:200,
    workflow_run:{id:71,head_sha:policy},digest:'sha256:'+'a'.repeat(64),created_at:observed};
  const profile = (browser,renderer,host)=>({browser_pid:browser,browser_start:1,renderer_pid:renderer,
    renderer_start:2,native_host_pid:host,native_host_start:3,browser_pid_depth:1,renderer_pid_depth:3,
    browser_filters:0,renderer_filters:1,seccomp:2,no_new_privs:1,browser_cap_eff:0,renderer_cap_eff:0,
    native_host_cap_eff:0,browser_no_new_privs:1,native_host_no_new_privs:1});
  const receipt = {candidate:query.target_sha,policy,plan_digest:plan.plan_digest,run:71,attempt:1,
    os:'linux',arch:'x86_64',kernel:'7.0.0-test',browser_sha256:contract.browser_sha256,
    log_sha256:'b'.repeat(64),uid_log_sha256:'c'.repeat(64),extension_fixture_executed:1,
    uid_fixture_executed:1,teardown:true,observation:{agent_pid:10,agent_start:1,agent_cap_eff:0,
      agent_no_new_privs:1,fixture_uid:1000,profiles:[profile(20,21,22),profile(30,31,32)]}};
  const log = observed+' NESSION_CHROME_EXTENSION_V1 '+JSON.stringify(receipt);
  function fake(overrides={}) {
    const reader = {
      async getJson(endpoint) {
        if (endpoint.includes('/workflows/')) return {total_count:1,workflow_runs:[overrides.run??run]};
        if (endpoint.endsWith('/branches/main')) return {protected:overrides.protected??true};
        if (endpoint.includes('/compare/')) return {merge_base_commit:{sha:overrides.ancestor??policy}};
        if (endpoint.includes('/attempts/')) return {total_count:3,jobs:overrides.jobs??jobs};
        if (endpoint.includes('/artifacts?')) return {total_count:1,artifacts:[artifact]};
        if (endpoint.includes('/contents/')) return overrides.blob??blob;
        throw Error('unexpected endpoint');
      },
      async getText(endpoint) { assert.match(endpoint,/\/actions\/jobs\/73\/logs$/); return overrides.log??log; },
      now:()=>new Date(observed),
    };
    const provider = createChromeNativeExtensionProvider({readArtifact:async (input,filename)=>{
      assert.equal(input.id,75);
      assert.equal(filename,'chrome-extension-plan.json');
      return overrides.plan??plan;
    }});
    return provider.collect(query,reader);
  }
  const result = await fake();
  assert.equal(result.evidence.length,1);
  assert.equal(result.evidence[0].payload.receipt.job_id,73);
  for (const overrides of [
    {run:{...run,triggering_actor:{login:'other'}}}, {protected:false},{ancestor:'d'.repeat(40)},
    {plan:{...plan,plan_digest:'d'.repeat(64)}}, {blob:{...blob,sha:'d'.repeat(40)}},
    {jobs:jobs.map(job=>job.id===74?{...job,steps:[]}:job)},
    {log:log.replace('01:00:30','00:59:30')},
    {log:'Quality succeeded'},
  ]) await assert.rejects(fake(overrides));
  return {query,fact:result.evidence[0]};
}
