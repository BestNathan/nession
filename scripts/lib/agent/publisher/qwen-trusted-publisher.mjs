#!/usr/bin/env node
// #2274: main-owned, credential-separated Qwen Publisher. This never calls a
// model and never executes Worker/source/PR checkout code. It authenticates
// the completed Store Ingest, original Worker and BOTH original ZIPs against
// GitHub + the signed Outbox, then Store CAS-fences one GitHub PR publication.
import fs from 'node:fs';
import path from 'node:path';
import {createHash} from 'node:crypto';
import {fileURLToPath} from 'node:url';
import {createGitHubRunReader}
  from '../orchestration/github-dispatch.mjs';
import {authenticateWorkerClaimRun,inspectWorkerClaimZip}
  from '../orchestration/worker-reconcile.mjs';
import {readWorkerZipMember}
  from '../orchestration/worker-zip.mjs';
import {composeQwenDeveloperResult}
  from '../orchestration/result-artifact.mjs';
import {deriveDispatchKey}
  from '../orchestration/controller-dispatch.mjs';
import {preflightTrustedQwenPublisher,preflightTrustedQwenRepairPublisher}
  from './qwen-source-preflight.mjs';
import {commitQwenRepairPublisherIntent,
  commitQwenRepairSecondPrewriteRecovery} from './qwen-repair-intent.mjs';
import {SOURCE as QWEN_PREWRITE_FAILURE,
  verifyQwenRepairPrewriteFailureLive,
  verifySecondQwenRepairPrewriteFailureLive}
  from './qwen-repair-prewrite-failure.mjs';
import {publishQwenRepairToSamePR,readBackQwenRepairPR,
  attestUnmodifiedQwenRepairPR} from './qwen-repair-github.mjs';
import {commitQwenPublisherIntent}
  from './store-intent.mjs';
import {publishTrustedQwenGitHubPR,readBackQwenPublishedPR}
  from './qwen-github-publish.mjs';
import {applyQwenPublicationToRemote,applyQwenRepairPublicationToRemote}
  from './publication-ingest.mjs';

const REPO='BestNathan/nession',SHA=/^[a-f0-9]{40}$/;
const DIGEST=/^sha256:[a-f0-9]{64}$/;
function fail(m){throw Error('trusted Qwen Publisher Runner: '+m);}
const sha256=b=>createHash('sha256').update(b).digest('hex');
const positive=x=>Number.isSafeInteger(x)&&x>0;
function jsonFile(file,max=32*1024*1024){
  const stat=fs.lstatSync(file);
  if(!stat.isFile()||stat.isSymbolicLink()||stat.size>max||stat.size<1)
    fail('unsafe trusted source file');
  try{return JSON.parse(new TextDecoder('utf8',{fatal:true}).decode(
    fs.readFileSync(file)));}
  catch{fail('invalid trusted source JSON');}
}
function zipJson(zip,name){
  try{return JSON.parse(new TextDecoder('utf8',{fatal:true})
    .decode(readWorkerZipMember(zip,name)));}
  catch{fail('unsafe original Worker ZIP member '+name);}
}
function zipVerified(file,artifact,max){
  const st=fs.lstatSync(file);
  if(!st.isFile()||st.isSymbolicLink()||!positive(st.size)||
      st.size>max||st.size!==artifact.size_in_bytes||
      !DIGEST.test(artifact.digest??''))
    fail('original Worker ZIP exceeds authenticated byte budget');
  const bytes=fs.readFileSync(file);
  if('sha256:'+sha256(bytes)!==artifact.digest)
    fail('original GitHub Artifact digest mismatch');
  return bytes;
}
function artifactFor(artifacts,run,name,max){
  if(artifacts?.total_count!==artifacts?.artifacts?.length||
      artifacts.total_count>100)
    fail('incomplete paginated GitHub Worker Artifact list');
  const matched=artifacts.artifacts.filter(x=>x.name===name);
  if(matched.length!==1||matched[0].expired!==false||
      matched[0].workflow_run?.id!==run.id||
      matched[0].workflow_run?.head_sha!==run.head_sha||
      !positive(matched[0].id)||!positive(matched[0].size_in_bytes)||
      matched[0].size_in_bytes>max||
      !DIGEST.test(matched[0].digest??''))
    fail('missing, duplicate, expired or impersonated Worker Artifact');
  return matched[0];
}
export const QWEN_PREWRITE_RECOVERY_COMMAND=
  '/nession recover-qwen-publisher issue=3784 failed_run=44476308903';
export function isQwenPrewriteOwnerRecovery(env,event){
  return env?.GITHUB_EVENT_NAME==='issue_comment'&&
    env.GITHUB_ACTOR==='BestNathan'&&
    event?.repository?.full_name===REPO&&
    event?.sender?.login==='BestNathan'&&
    event?.action==='created'&&
    event?.issue?.number===QWEN_PREWRITE_FAILURE.issue&&
    event?.issue?.state==='open'&&!event?.issue?.pull_request&&
    event?.comment?.user?.login==='BestNathan'&&
    Number.isSafeInteger(event?.comment?.id)&&event.comment.id>0&&
    event.comment.body===QWEN_PREWRITE_RECOVERY_COMMAND;
}
export function assertQwenPublisherRunAuthority(env,event,ingester,receipt){
  const ownerRecovery=isQwenPrewriteOwnerRecovery(env,event)&&
    ingester?.id===QWEN_PREWRITE_FAILURE.source_ingest_run_id&&
    receipt?.issue===QWEN_PREWRITE_FAILURE.issue&&
    receipt.run_id===QWEN_PREWRITE_FAILURE.worker_run_id&&
    receipt.action_id===QWEN_PREWRITE_FAILURE.action_id&&
    ingester?.event==='workflow_dispatch'&&
    ingester.actor?.login==='github-actions[bot]';
  const natural=env?.GITHUB_EVENT_NAME==='workflow_run'&&
    event?.action==='completed'&&
    event.workflow_run?.id===ingester?.id&&
    event.workflow_run?.head_sha===ingester?.head_sha&&
    event.workflow_run?.conclusion==='success'&&
    ['workflow_run','issue_comment'].includes(ingester?.event);
  const botWake=env?.GITHUB_EVENT_NAME==='workflow_dispatch'&&
    env.GITHUB_ACTOR==='github-actions[bot]'&&
    event?.repository?.full_name===REPO&&
    event?.sender?.login==='github-actions[bot]'&&
    /^[1-9][0-9]{0,14}$/.test(String(event?.inputs?.source_ingest_run_id??''))&&
    Number(event.inputs.source_ingest_run_id)===ingester?.id&&
    ingester?.event==='workflow_dispatch'&&
    ingester?.actor?.login==='github-actions[bot]';
  if(env?.GITHUB_ACTIONS!=='true'||env.GITHUB_REPOSITORY!==REPO||
      env.GITHUB_REF!=='refs/heads/main'||
      (!natural&&!botWake&&!ownerRecovery)||
      env.GITHUB_WORKFLOW!=='Store / Qwen Publisher'||
      env.GITHUB_RUN_ATTEMPT!=='1'||
      !positive(Number(env.GITHUB_RUN_ID))||
      !SHA.test(env.GITHUB_SHA??'')||
      ingester.status!=='completed'||ingester.conclusion!=='success'||
      ingester.run_attempt!==1||
      ingester.path!=='.github/workflows/store-agent-development-ingest.yml'||
      (botWake||ownerRecovery
        ? ingester.name!=='Qwen Developer Ingest worker:'+receipt.run_id
        : ingester.name!=='Store / Agent Development Ingest')||
      ingester.head_branch!=='main'||
      ingester.repository?.full_name!==REPO||
      ingester.head_repository?.full_name!==REPO||
      !SHA.test(ingester.head_sha??'')||
      receipt?.schema_version!==1||
      receipt.kind!=='authenticated_qwen_development_checkpoint_receipt'||
      !['committed','replayed'].includes(receipt.status)||
      receipt.ingester_run_id!==ingester.id||
      receipt.ingester_sha!==ingester.head_sha||
      !positive(receipt.run_id)||receipt.attempt!==1||
      !SHA.test(receipt.worker_sha??'')||
      !positive(receipt.issue)||
      !/^[a-f0-9]{64}$/.test(receipt.action_id??'')||
      !positive(receipt.checkpoint_version)||
      !SHA.test(receipt.checkpoint_commit_sha??'')||
      !/^[a-f0-9]{64}$/.test(receipt.ciphertext_sha256??''))
    fail('Publisher source was not a main-owned completed Qwen Store Ingest');
  return {source_run_id:receipt.run_id,issue:receipt.issue,
    action_id:receipt.action_id};
}
function apiClient(token){
  if(typeof token!=='string'||token.length<12||/\s/.test(token))
    fail('separately scoped Publisher GitHub App token missing');
  return async(method,endpoint,payload)=>{
    if(!['GET','POST','PATCH'].includes(method)||typeof endpoint!=='string'||
        !/^[a-z0-9][A-Za-z0-9/?:=&_.%+-]*$/.test(endpoint)||
        endpoint.includes('..')||
        (method==='POST'&&!/^(?:git\/(?:blobs|trees|commits|refs)|pulls)$/.test(endpoint))||
        (method==='PATCH'&&(
          !/^git\/refs\/heads\/agent\/[1-9][0-9]*\/qwen-[a-f0-9]{16}$/.test(endpoint)||
          !payload||Object.keys(payload).sort().join(',')!=='force,sha'||
          payload.force!==false||!SHA.test(payload.sha??''))))
      fail('unapproved Publisher GitHub API endpoint');
    const response=await fetch('https://api.github.com/repos/'+REPO+'/'+endpoint,{
      method,headers:{
        Authorization:'Bearer '+token,Accept:'application/vnd.github+json',
        'X-GitHub-Api-Version':'2022-11-28',
        'User-Agent':'nession-qwen-trusted-publisher',
        ...(method==='POST'||method==='PATCH'?{'Content-Type':'application/json'}:{})},
      ...(method==='POST'||method==='PATCH'?{body:JSON.stringify(payload)}:{}),
      signal:AbortSignal.timeout(20000)});
    if(!response.ok)throw Object.assign(
      Error('Publisher GitHub API rejected request'),{status:response.status});
    return response.json();
  };
}
export async function runTrustedQwenPublication({
  env,event,ingester,receipt,worker,artifacts,claimZip,resultZip,
  sourceCheckout,reader,registry,api,remote,
}){
  assertQwenPublisherRunAuthority(env,event,ingester,receipt);
  const signedArtifacts=authenticateWorkerClaimRun(worker,artifacts);
  const originalClaim=artifactFor(artifacts,worker,
    'development-worker-claim-'+worker.id+'-1',256*1024);
  if(signedArtifacts.artifact_id!==originalClaim.id||
      signedArtifacts.digest!==originalClaim.digest)
    fail('untrusted original Worker claim artifact');
  const originalResult=artifactFor(artifacts,worker,
    'development-worker-'+worker.id+'-1',32*1024*1024);
  const claim=inspectWorkerClaimZip(claimZip,originalClaim.digest,worker);
  if(sha256(resultZip)!==originalResult.digest.slice(7)||
      resultZip.length!==originalResult.size_in_bytes)
    fail('untrusted original Qwen Result ZIP');
  const result=zipJson(resultZip,'result.json');
  const proof=zipJson(resultZip,'proof.json');
  const ciphertext=zipJson(resultZip,'ciphertext.json');
  if(worker.id!==receipt.run_id||
      worker.run_attempt!==receipt.attempt||
      worker.head_sha!==receipt.worker_sha||
      claim.inputs.action_id!==receipt.action_id||
      Number(claim.inputs.issue_number)!==receipt.issue||
      claim.inputs.agent_id!=='dev-qwen-01')
    fail('ingester receipt does not match original signed Qwen Worker');
  const key=deriveDispatchKey(env.STORE_WRITER_PRIVATE_KEY);
  try{
    if(claim.inputs.task==='repair'){
      const preflight=await preflightTrustedQwenRepairPublisher({
        remote,registry,run:worker,claim,reader,rootKey:key,
        result,proof,ciphertext,sourceCheckout});
      if(preflight.evidence.checkpoint_version!==receipt.checkpoint_version||
          preflight.evidence.checkpoint_commit_sha!==receipt.checkpoint_commit_sha||
          preflight.evidence.ciphertext_sha256!==receipt.ciphertext_sha256||
          preflight.evidence.worker_sha!==receipt.worker_sha)
        fail('Repair Publisher cannot diverge from main-owned native Ingest');
      // Commit the immutable one-shot GitHub mutation fence FIRST. A replayed
      // or ambiguous prior Intent grants GET-only readback, never another POST.
      // Never mutate the Store on a historical failure claim until the
      // external original Run/Job/log has been independently authenticated.
      const ownerRecovery=isQwenPrewriteOwnerRecovery(env,event);
      const recoveryProof=ownerRecovery
        ?await verifyQwenRepairPrewriteFailureLive(env.ACTIONS_READ_TOKEN)
        :null;
      const secondProof=ownerRecovery
        ?await verifySecondQwenRepairPrewriteFailureLive(env.ACTIONS_READ_TOKEN)
        :null;
      const intent=commitQwenRepairPublisherIntent({
        remote,preflight,publisher_run_id:Number(env.GITHUB_RUN_ID)});
      let writer=intent;
      if(ownerRecovery){
        // Run 44495243036 already consumed the FIRST immutable marker,
        // then failed in read-only patch materialization before any POST.
        // Deny a new grant unless GitHub still proves original PR #3919 at B.
        if(intent.status!=='reconcile'||intent.may_publish!==false)
          fail('Owner second pre-write recovery requires original immutable WAL');
        const pr=await attestUnmodifiedQwenRepairPR({
          preflight,intent,api});
        if(pr.pr_number!==3919||pr.source_sha!==
           QWEN_PREWRITE_FAILURE.source_sha)
          fail('second recovery cannot update a foreign or already moved PR');
        writer=commitQwenRepairSecondPrewriteRecovery({
          remote,intent,source:recoveryProof,
          second_source:secondProof,
          recovery_run_id:Number(env.GITHUB_RUN_ID)});
      }
      const published=writer.may_publish
        ?await publishQwenRepairToSamePR({
          preflight,intent:writer,sourceCheckout,api})
        :null;
      const readback=await readBackQwenRepairPR({
        preflight,intent,sourceCheckout,api});
      if(published&&(published.head_sha!==readback.head_sha||
          published.pull_request!==readback.pull_request||
          published.expected_tree_sha!==readback.expected_tree_sha))
        fail('authenticated Repair Publisher response diverged from independent PR-B readback');
      const developerResult=composeQwenDeveloperResult({
        receipt,worker,claim,originalResult,
        resultJsonBytes:readWorkerZipMember(resultZip,'result.json'),
        readback,publisherRunId:Number(env.GITHUB_RUN_ID),
        signedSourceSha:intent.record.source_sha,
      });
      const handoff=applyQwenRepairPublicationToRemote({
        remote,readback,intent,registry,developerResult,
        authenticated_run_id:Number(env.GITHUB_RUN_ID)});
      return {schema_version:1,kind:'trusted_qwen_publisher_handoff',
        issue:receipt.issue,action_id:receipt.action_id,
        developer_run_id:worker.id,publisher_run_id:Number(env.GITHUB_RUN_ID),
        pull_request:readback.pull_request,pr_head_sha:readback.head_sha,
        reviewer_action_id:handoff.reviewer_action_id??null,
        status:handoff.changed?'reviewer_pending':'replayed',
        store_commit_sha:handoff.commit_sha??null,
        ...(handoff.producer_result_path?{
          producer_result_path:handoff.producer_result_path,
          producer_result_sha256:handoff.producer_result_sha256,
        }:{})};
    }
    if(claim.inputs.task!=='implement')
      fail('only independently signed implement or repair is publishable');
    const preflight=await preflightTrustedQwenPublisher({
      remote,registry,run:worker,claim,reader,rootKey:key,
      result,proof,ciphertext,sourceCheckout,
      targetMainSha:env.GITHUB_SHA});
    if(preflight.evidence.checkpoint_version!==receipt.checkpoint_version||
        preflight.evidence.checkpoint_commit_sha!==receipt.checkpoint_commit_sha||
        preflight.evidence.ciphertext_sha256!==receipt.ciphertext_sha256)
      fail('main-owned Ingest and Publisher native checkpoint disagree');
    const intent=commitQwenPublisherIntent({
      remote,preflight,target_main_sha:env.GITHUB_SHA,
      publisher_run_id:Number(env.GITHUB_RUN_ID)});
    const published=intent.may_publish
      ?await publishTrustedQwenGitHubPR({preflight,intent,sourceCheckout,api})
      :null;
    const readback=await readBackQwenPublishedPR({
      preflight,intent,sourceCheckout,api});
    if(published&&(published.head_sha!==readback.head_sha||
      published.pull_request!==readback.pull_request))
      fail('fresh Publisher response differs from independent PR readback');
    const developerResult=composeQwenDeveloperResult({
      receipt,worker,claim,originalResult,
      resultJsonBytes:readWorkerZipMember(resultZip,'result.json'),
      readback,publisherRunId:Number(env.GITHUB_RUN_ID),
      // The Intent was committed before any PR POST and independently
      // checked against the original signed Store Outbox and Worker ZIP.
      signedSourceSha:intent.record.worker_source_sha,
    });
    const handoff=applyQwenPublicationToRemote({
      remote,readback,intent,registry,developerResult});
    if(!handoff.producer_result_path||
       !/^[a-f0-9]{64}$/.test(handoff.producer_result_sha256??''))
      fail('trusted Qwen Publisher missing committed Developer v2 proof');
    return {schema_version:1,kind:'trusted_qwen_publisher_handoff',
      issue:receipt.issue,action_id:receipt.action_id,
      developer_run_id:worker.id,publisher_run_id:Number(env.GITHUB_RUN_ID),
      pull_request:readback.pull_request,pr_head_sha:readback.head_sha,
      reviewer_action_id:handoff.reviewer_action_id??null,
      status:handoff.changed?'reviewer_pending':'replayed',
      store_commit_sha:handoff.commit_sha??null,
      producer_result_path:handoff.producer_result_path,
      producer_result_sha256:handoff.producer_result_sha256};
  }finally{key.fill(0);}
}
async function main(){
  // Public-data-only origin for a data checkout. This runs BEFORE any Store
  // or Publisher App secret is minted. Recheck everything in publish mode.
  if(process.argv[2]==='source'&&process.argv.length===6){
    const worker=jsonFile(process.argv[3],32*1024);
    const artifacts=jsonFile(process.argv[4],128*1024);
    const identity=authenticateWorkerClaimRun(worker,artifacts);
    const art=artifactFor(artifacts,worker,
      'development-worker-claim-'+worker.id+'-1',256*1024);
    if(identity.artifact_id!==art.id||identity.digest!==art.digest)
      fail('unsafe Worker claim origin');
    const claim=inspectWorkerClaimZip(
      zipVerified(process.argv[5],art,256*1024),art.digest,worker);
    if(claim.inputs.agent_id!=='dev-qwen-01'||
        !SHA.test(claim.inputs.input_sha??'')||
        !positive(Number(claim.inputs.issue_number)))
      fail('selected Worker is not exact-sha Qwen Developer');
    console.log(JSON.stringify({source_sha:claim.inputs.input_sha,
      task:claim.inputs.task,
      issue:Number(claim.inputs.issue_number),worker_run_id:worker.id}));
    return;
  }
  if(process.argv.length!==10||process.argv[2]!=='publish')
    fail('usage: publish INGEST_RUN_JSON RECEIPT_JSON WORKER_JSON ARTIFACTS_JSON CLAIM_ZIP RESULT_ZIP SOURCE_DIR');
  const env=process.env;
  if(!env.AGENT_STORE_CONTROLLER_REMOTE?.startsWith('https://x-access-token:')||
      !env.STORE_WRITER_PRIVATE_KEY||
      !env.PUBLISHER_GITHUB_TOKEN||
      env.PUBLISHER_GITHUB_TOKEN===env.STORE_APP_TOKEN||
      !env.ACTIONS_READ_TOKEN)
    fail('Publisher must have separately scoped Store/PR/Read authority');
  const source=process.argv[3],receiptFile=process.argv[4];
  const ingester=jsonFile(source,32*1024),
    receipt=jsonFile(receiptFile,8192);
  const event=jsonFile(env.GITHUB_EVENT_PATH,64*1024);
  assertQwenPublisherRunAuthority(env,event,ingester,receipt);
  const reader=createGitHubRunReader(env.ACTIONS_READ_TOKEN);
  const worker=await reader.getRun(receipt.run_id);
  const artifacts=jsonFile(process.argv[6],128*1024);
  const originalClaim=artifactFor(artifacts,worker,
    'development-worker-claim-'+worker.id+'-1',256*1024);
  const originalResult=artifactFor(artifacts,worker,
    'development-worker-'+worker.id+'-1',32*1024*1024);
  const claimZip=zipVerified(process.argv[7],originalClaim,256*1024);
  const resultZip=zipVerified(process.argv[8],originalResult,32*1024*1024);
  const result=await runTrustedQwenPublication({
    env,event,ingester,receipt,worker,artifacts,claimZip,resultZip,
    sourceCheckout:process.argv[9],reader,
    registry:jsonFile('automation/agents/registry.json',32*1024),
    api:apiClient(env.PUBLISHER_GITHUB_TOKEN),
    remote:env.AGENT_STORE_CONTROLLER_REMOTE,
  });
  console.log(JSON.stringify(result));
}
if(process.argv[1]&&fileURLToPath(import.meta.url)===path.resolve(process.argv[1]))
  main().catch(e=>{console.error('::error::'+e.message);process.exitCode=1;});
