#!/usr/bin/env node
// #1690 SC-09: main-owned, read-only authorization of Metrics replay requests.
// A user-selected workflow_dispatch ref never receives any Store writer token.
// The *separate* scheduled Metrics writer receives a workflow_run wake, then
// verifies this source against GitHub's independent REST run + workflow + main
// ref identities BEFORE any health computation or privileged publish job.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {fileURLToPath} from 'node:url';
import path from 'node:path';
import {makeDenialReceipt,DENIAL_LOG_PREFIX} from './metrics-replay-denial-receipt.mjs';
import {verifyRepositoryMetricsTrustedSource,assertWriterGroupIsJobScoped}
  from './lib/metrics-repository-contract.mjs';

export const REPO='BestNathan/nession';
export const REQUEST_PATH='.github/workflows/metrics-replay-request.yml';
export const REQUEST_NAME='Metrics / Replay Request';
export const SCHEDULED_METRICS_EVENTS=Object.freeze({
  'nession-scheduled-metrics-repository':'metrics-repository',
  'nession-scheduled-metrics-repository-analytics':'metrics-repository-analytics',
});
const HEX40=/^[a-f0-9]{40}$/;
const HEX64=/^[a-f0-9]{64}$/;
const ISO_UTC=/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/;
const ALLOWED_SCHEDULE_PAYLOAD_KEYS=new Set([
  'version','schedule_id','scheduled_time','slot_id','config_digest','execution_id','attempt_number',
]);
const positive=v=>Number.isSafeInteger(v)&&v>0;
const no=m=>{throw Error('Metrics Replay refused: '+m);};
const pathOf=s=>String(s??'').replace(/@refs\/heads\/main$/,'');
// A source Run's latest attempt changes after a rerun. Authenticate the exact
// attempt named by the workflow_run wake, never the mutable latest Run view.
export function replaySourceAttemptPath(id,attempt){
  if(!positive(id)||!positive(attempt))no('invalid source run/attempt identity');
  return '/actions/runs/'+id+'/attempts/'+attempt;
}
export function attestReplay({ctx,event,source,workflow,main}){
  if(ctx?.repository!==REPO||ctx?.event!=='workflow_run'||
     ctx?.ref!=='refs/heads/main'||!HEX40.test(ctx.sha??''))
    no('privileged recipient must be default-main workflow_run');
  if(event?.action!=='completed'||event?.repository?.full_name!==REPO||
     !event?.workflow_run||event?.workflow_run?.event!=='workflow_dispatch')
    no('unexpected wake-up event or upstream trigger');
  const wake=event.workflow_run;
  if(source?.id!==wake.id||source?.run_attempt!==wake.run_attempt||
     source?.head_sha!==wake.head_sha||source?.workflow_id!==wake.workflow_id)
    no('GitHub upstream REST identity does not match the triggering event');
  if(!positive(source?.id)||!positive(source?.run_attempt)||
     !positive(source?.workflow_id)||!HEX40.test(source?.head_sha??'')||
     !source?.created_at||!Number.isFinite(Date.parse(source.created_at)))
    no('invalid source run identity');
  if(source.status!=='completed'||source.conclusion!=='success'||
     source.event!=='workflow_dispatch'||source.head_branch!=='main'||
     source.repository?.full_name!==REPO||
     source.head_repository?.full_name!==REPO||
     source.name!==REQUEST_NAME||pathOf(source.path)!==REQUEST_PATH||
     workflow?.id!==source.workflow_id||workflow?.path!==REQUEST_PATH||
     workflow?.name!==REQUEST_NAME)
    no('untrusted dispatch source, branch or workflow');
  // GitHub Actions re-runs can be initiated by a different triggering actor.
  // Both the original requestor and the latest re-run initiator must be owner.
  if(source.actor?.login?.toLowerCase()!=='bestnathan'||
     source.triggering_actor?.login?.toLowerCase()!=='bestnathan')
    no('only repository owner may request or re-run Metrics replay');
  // In particular, a branch-selected dispatcher with the same *name* cannot
  // publish; the exact source SHA must still equal the current trusted main.
  if(!HEX40.test(main?.object?.sha??'')||
     main.object.sha!==ctx.sha||source.head_sha!==ctx.sha)
    no('main SHA drift or non-main dispatched code');
  if(wake.head_branch!=='main'||wake.head_sha!==ctx.sha||
     wake.head_repository?.full_name!==REPO||
     wake.repository?.full_name!==REPO)
    no('untrusted wake-up provenance');
  return Object.freeze({status:'authorized',mode:'owner_main_manual_replay',
    repository:REPO,source_run_id:source.id,source_attempt:source.run_attempt,
    source_sha:ctx.sha,workflow_id:source.workflow_id});
}
function ctxFrom(env){return {repository:env.GITHUB_REPOSITORY,event:env.GITHUB_EVENT_NAME,
  ref:env.GITHUB_REF,sha:env.GITHUB_SHA};}
function requireSchedule(ctx){
  if(ctx.repository!==REPO||ctx.event!=='schedule'||
     ctx.ref!=='refs/heads/main'||!HEX40.test(ctx.sha??''))
    no('schedule must be exact trusted main');
  return {status:'authorized',mode:'scheduled',repository:REPO,source_sha:ctx.sha};
}
export function attestScheduledDispatch({ctx,event}){
  if(ctx?.repository!==REPO||ctx?.event!=='repository_dispatch'||
     ctx?.ref!=='refs/heads/main'||!HEX40.test(ctx.sha??''))
    no('scheduled repository_dispatch must be exact trusted main');
  const action=event?.action;
  const expectedScheduleId=Object.prototype.hasOwnProperty.call(SCHEDULED_METRICS_EVENTS,action)
    ?SCHEDULED_METRICS_EVENTS[action]:null;
  if(!expectedScheduleId)no('disallowed scheduled repository_dispatch event_type');
  if(event?.repository?.full_name!==REPO)no('unexpected repository in scheduled dispatch');
  if(event?.sender?.login?.toLowerCase()!=='bestnathan')
    no('untrusted actor for scheduled Metrics dispatch');
  const payload=event?.client_payload;
  if(!payload||typeof payload!=='object'||Array.isArray(payload))
    no('missing scheduled dispatch client_payload');
  for(const key of Object.keys(payload)){
    if(!ALLOWED_SCHEDULE_PAYLOAD_KEYS.has(key))
      no('unexpected scheduled dispatch payload field: '+key);
  }
  if(payload.version!==1||payload.schedule_id!==expectedScheduleId||
     typeof payload.scheduled_time!=='string'||!ISO_UTC.test(payload.scheduled_time)||
     payload.slot_id!==`${expectedScheduleId}:${payload.scheduled_time}`||
     typeof payload.config_digest!=='string'||!HEX64.test(payload.config_digest)||
     typeof payload.execution_id!=='string'||!payload.execution_id.trim()||
     typeof payload.attempt_number!=='string'||!payload.attempt_number.trim())
    no('invalid scheduled dispatch client_payload contract');
  return Object.freeze({status:'authorized',mode:'aws_scheduled_dispatch',
    repository:REPO,source_sha:ctx.sha,schedule_id:expectedScheduleId,
    slot_id:payload.slot_id});
}
async function getJson(endpoint,token){
  const res=await fetch('https://api.github.com/repos/'+REPO+endpoint,{
    headers:{Authorization:'Bearer '+token,Accept:'application/vnd.github+json',
      'X-GitHub-Api-Version':'2022-11-28'},
    signal:AbortSignal.timeout(30000)});
  if(!res.ok)no('authenticated GitHub GET failed: '+res.status);
  return await res.json();
}
async function authorize(){
  const ctx=ctxFrom(process.env);
  let statement;
  if(ctx.event==='schedule')statement=requireSchedule(ctx);
  else if(ctx.event==='repository_dispatch'){
    const file=process.env.GITHUB_EVENT_PATH;
    if(!file||fs.lstatSync(file).size>512*1024)no('missing/oversized GitHub event');
    const event=JSON.parse(fs.readFileSync(file,'utf8'));
    statement=attestScheduledDispatch({ctx,event});
  }else if(ctx.event==='workflow_run'){
    const token=process.env.GH_TOKEN||process.env.GITHUB_TOKEN;
    if(typeof token!=='string'||token.length<10)no('missing read-only Actions token');
    const file=process.env.GITHUB_EVENT_PATH;
    if(!file||fs.lstatSync(file).size>512*1024)no('missing/oversized GitHub event');
    const event=JSON.parse(fs.readFileSync(file,'utf8'));
    const id=event?.workflow_run?.id;
    const attempt=event?.workflow_run?.run_attempt;
    if(!positive(id)||!positive(attempt))
      no('missing GitHub upstream run/attempt identity');
    const [source,main]=await Promise.all([
      getJson(replaySourceAttemptPath(id,attempt),token),
      getJson('/git/ref/heads/main',token)]);
    if(!positive(source.workflow_id))no('upstream workflow ID invalid');
    const workflow=await getJson('/actions/workflows/'+source.workflow_id,token);
    statement=attestReplay({ctx,event,source,workflow,main});
  }else no('only schedule or attested workflow_run allowed');
  const output=process.env.GITHUB_OUTPUT;
  if(!output||!fs.existsSync(output))no('trusted output channel missing');
  fs.appendFileSync(output,
    'authorized=true\nmode='+statement.mode+'\nsource_sha='+statement.source_sha+'\n');
  if(process.env.GITHUB_STEP_SUMMARY)fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY,
    'Metrics replay authorizer: '+statement.mode+
    ', source SHA '+statement.source_sha+
    '. No downstream request artifacts, inputs or source code executed.\n');
  console.log(JSON.stringify(statement));
}
function selfTest(){
  const sha='a'.repeat(40),id=234567,workflowId=1234;
  const ctx={repository:REPO,event:'workflow_run',ref:'refs/heads/main',sha};
  const actor={login:'BestNathan'}, repo={full_name:REPO};
  const source={id,run_attempt:1,workflow_id:workflowId,head_sha:sha,
    head_branch:'main',head_repository:repo,repository:repo,
    name:REQUEST_NAME,path:REQUEST_PATH,event:'workflow_dispatch',
    status:'completed',conclusion:'success',actor,triggering_actor:actor,
    created_at:'2026-10-15T12:00:00Z'};
  const workflow={id:workflowId,name:REQUEST_NAME,path:REQUEST_PATH};
  const event={action:'completed',repository:repo,
    workflow_run:{id,run_attempt:1,workflow_id:workflowId,head_sha:sha,
      head_branch:'main',head_repository:repo,repository:repo,event:'workflow_dispatch'}};
  const main={object:{sha}};
  const valid={ctx,event,source,workflow,main};
  assert.equal(replaySourceAttemptPath(38946994222,1),
    '/actions/runs/38946994222/attempts/1');
  assert.equal(replaySourceAttemptPath(38946994222,2),
    '/actions/runs/38946994222/attempts/2');
  for(const [runId,runAttempt] of [[0,1],[id,0],[id,-1],[id,1.5],[id,'2']])
    assert.throws(()=>replaySourceAttemptPath(runId,runAttempt),
      /invalid source run\/attempt identity/);
  assert.equal(attestReplay(valid).status,'authorized');
  assert.equal(requireSchedule({...ctx,event:'schedule'}).status,'authorized');
  const schedCtx={...ctx,event:'repository_dispatch'};
  const schedEvent={action:'nession-scheduled-metrics-repository',repository:repo,sender:actor,
    client_payload:{version:1,schedule_id:'metrics-repository',scheduled_time:'2026-12-16T08:17:00Z',
      slot_id:'metrics-repository:2026-12-16T08:17:00Z',config_digest:'c'.repeat(64),
      execution_id:'exec-1',attempt_number:'1'}};
  assert.equal(attestScheduledDispatch({ctx:schedCtx,event:schedEvent}).mode,'aws_scheduled_dispatch');
  assert.throws(()=>attestScheduledDispatch({ctx:{...schedCtx,ref:'refs/heads/feature'},event:schedEvent}),/Metrics Replay refused/);
  assert.throws(()=>attestScheduledDispatch({ctx:schedCtx,event:{...schedEvent,action:'nession-evil'}}),/Metrics Replay refused/);
  assert.throws(()=>attestScheduledDispatch({ctx:schedCtx,event:{...schedEvent,sender:{login:'attacker'}}}),/Metrics Replay refused/);
  assert.throws(()=>attestScheduledDispatch({ctx:schedCtx,event:{...schedEvent,client_payload:{...schedEvent.client_payload,extra:'bad'}}}),/Metrics Replay refused/);
  assert.throws(()=>attestScheduledDispatch({ctx:schedCtx,event:{...schedEvent,client_payload:{...schedEvent.client_payload,schedule_id:'wrong'}}}),/Metrics Replay refused/);
  const bad=patch=>assert.throws(()=>attestReplay({...valid,...patch}),/Metrics Replay refused/);
  bad({ctx:{...ctx,ref:'refs/heads/untrusted'}});
  bad({ctx:{...ctx,event:'workflow_dispatch'}});
  bad({ctx:{...ctx,sha:'b'.repeat(40)}});
  bad({event:{...event,action:'requested'}});
  bad({event:{...event,workflow_run:{...event.workflow_run,run_attempt:2}}});
  bad({event:{...event,workflow_run:{...event.workflow_run,head_branch:'feature'}}});
  bad({event:{...event,workflow_run:{...event.workflow_run,event:'push'}}});
  bad({source:{...source,event:'repository_dispatch'}});
  bad({source:{...source,head_branch:'feature'}});
  bad({source:{...source,head_sha:'b'.repeat(40)}});
  bad({source:{...source,path:'.github/workflows/evil.yml'}});
  bad({source:{...source,workflow_id:workflowId+1}});
  assert.throws(()=>attestReplay({...valid,workflow:{...workflow,id:workflowId+1}}),
    /untrusted dispatch source, branch or workflow/,
    'a same-name workflow with a different GitHub workflow ID must be refused');
  bad({source:{...source,actor:{login:'attacker'}}});
  bad({source:{...source,triggering_actor:{login:'attacker'}}});
  bad({source:{...source,conclusion:'failure'}});
  bad({source:{...source,repository:{full_name:'attacker/fork'}}});
  bad({workflow:{...workflow,path:'.github/workflows/evil.yml'}});
  bad({main:{object:{sha:'b'.repeat(40)}}});
  assert.throws(()=>requireSchedule({...ctx,event:'workflow_dispatch'}),/Metrics Replay refused/);
  const request=fs.readFileSync('.github/workflows/metrics-replay-request.yml','utf8');
  assert.match(request,/^  workflow_dispatch:\s*$/m);
  assert.match(request,/^permissions:\s*\n  contents: read\s*$/m);
  assert.doesNotMatch(request,/contents: write|RUN_STORE_WRITER_APP_PRIVATE_KEY|actions\/create-github-app-token|repository_dispatch:/);
  const writer=fs.readFileSync('.github/workflows/metrics-repository.yml','utf8');
  // Structural contract, shared with run-store-integrity's fixtures. The old
  // check here matched text and banned `workflow_dispatch` by name, so an added
  // `push:`/`pull_request_target:` trigger or an extra write job would have
  // passed BOTH checks. This consumes the single owner instead of a second copy.
  verifyRepositoryMetricsTrustedSource(writer);
  // Negative fixtures: prove the shared contract is reached from THIS detector,
  // not only from the other Gate's fixtures.
  assert.throws(()=>verifyRepositoryMetricsTrustedSource(
    writer.replace(/^  repository_dispatch:/m,'  push:\n  repository_dispatch:')),/attested-only/,
  'an added push trigger must be rejected here too');
  assert.throws(()=>verifyRepositoryMetricsTrustedSource(
    writer.replace(/^  publish:\s*$/m,
      '  extra-writer:\n    runs-on: ubuntu-latest\n  publish:')),/unsafe Metrics source/,
  'an added job must be rejected here too');
  // The writer-group invariant is likewise owned by that module.
  assertWriterGroupIsJobScoped('metrics-repository.yml',writer);
  assertWriterGroupIsJobScoped('metrics-agent-telemetry.yml',
    fs.readFileSync('.github/workflows/metrics-agent-telemetry.yml','utf8'));
  // Negative fixture: the detector must reject run-level membership, and a
  // skipped-event producer must not reach the group before its own job filter.
  assert.throws(()=>assertWriterGroupIsJobScoped('fixture.yml',
    'jobs:\n  x:\n    runs-on: ubuntu-latest\nconcurrency:\n  group: metrics-writer\n'),
  /fixture\.yml: run-level metrics-writer membership/);
  const publisher=writer.split(/\n  publish:\s*\n/)[1];
  assert.ok(publisher, 'privileged Metrics Publisher job is required');
  assert.match(publisher,/^    concurrency:\n      group: metrics-writer\n      cancel-in-progress: false$/m,
    'only the CAS-pushing Publisher may serialize on the shared writer group');
  assert.match(publisher,/^    if:.*success\(\)/m);
  assert.doesNotMatch(publisher,/^    if:.*always\(\)/m);
  for(const dependency of ['authorize-replay','collect']) {
    assert.ok(publisher.includes(`needs.${dependency}.result == 'success'`),
      `privileged Publisher must require successful ${dependency}`);
  }
  assert.match(writer,/scripts\/metrics-replay-source\.mjs authorize/);
  console.log('Metrics Replay trusted-main source provenance: owner, exact SHA, actor, attempt, trigger and fallback negatives passed');
}
if(process.argv[1]===fileURLToPath(import.meta.url)){
  try{
    if(process.argv[2]==='self-test')selfTest();
    else if(process.argv[2]==='authorize')await authorize();
    else no('usage: self-test | authorize');
  }catch(e){
    // A *refused* source can be independently analyzed later, but this job
    // never claims its event payload is authenticated nor that its Publisher
    // was skipped. GitHub recipient/attempt/jobs must be checked separately.
    if(process.argv[2]==='authorize'&&process.env.GITHUB_EVENT_NAME==='workflow_run'){
      try{
        const file=process.env.GITHUB_EVENT_PATH;
        const raw=file&&fs.existsSync(file)&&fs.statSync(file).size<=512*1024
          ?JSON.parse(fs.readFileSync(file,'utf8')):null;
        const receipt=makeDenialReceipt(process.env,raw,e);
        if(receipt&&process.env.RUNNER_TEMP){
          const output=path.join(process.env.RUNNER_TEMP,'metrics-replay-denial.json');
          fs.writeFileSync(output,JSON.stringify(receipt)+'\n',{flag:'wx',mode:0o600});
          console.log(DENIAL_LOG_PREFIX+JSON.stringify(receipt));
        }
      }catch(error){
        // A malformed/absent denial receipt is never allowed to turn a
        // refusal into authorization, nor a failed job into success.
        console.error('::warning::Metrics Replay denial evidence unavailable');
      }
    }
    console.error('::error::'+String(e.message));
    process.exitCode=1;
  }
}
