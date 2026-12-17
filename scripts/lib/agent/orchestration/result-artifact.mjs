import {createHash} from 'node:crypto';
import {inflateRawSync} from 'node:zlib';
import fs from 'node:fs';
import path from 'node:path';
import {attestAgentOutcome} from './github-dispatch.mjs';
import {validateReviewDetails} from '../tasks/review.mjs';
import {validateDevelopmentState} from './outbox.mjs';

const REPO='BestNathan/nession';
const HEX40=/^[a-f0-9]{40}$/,HEX64=/^[a-f0-9]{64}$/;
const MAX_ZIP=256*1024, MAX_JSON=64*1024;
const RESULT_KEYS=['kind','issue','run_id','run_attempt','target_sha','outcome','task_id'];
const RECEIPT_V1_FIELDS=['schema_version','kind','issue','action_id','result','source','artifact','acceptance_result'];
const PR_BINDING_FIELDS=['repository','number','head_sha_at_attestation','relation'];
const SOURCE_FIELDS=['repository','path','name','run_id','attempt','event','ref',
  'issue','task_id','agent_id','input_sha','output_sha','verified'];
const ARTIFACT_FIELDS=['id','digest','json_sha256','source_run_id','source_run_attempt'];
// This relation certifies PR HEAD at the producer's point of attestation. It
// does NOT promise that the PR still has that HEAD at Pages publication time.
const PR_RELATION='trusted_pr_head_at_result_attestation';
const OUTCOMES={developer:['implementation_ready'],reviewer:['approved','changes_requested']};
function fail(msg){throw new Error('Agent result ingest: '+msg);}
function positive(n){return Number.isSafeInteger(n)&&n>0;}
function keys(obj,allowed){
  return obj&&typeof obj==='object'&&!Array.isArray(obj)&&
    Object.keys(obj).length===allowed.length&&Object.keys(obj).every(k=>allowed.includes(k));
}
const sha=bytes=>createHash('sha256').update(bytes).digest('hex');
function crc32(bytes) {
  let crc=0xffffffff;
  for(const byte of bytes) {
    crc^=byte;
    for(let i=0;i<8;i++) crc=(crc>>>1)^((crc&1)?0xedb88320:0);
  }
  return (crc^0xffffffff)>>>0;
}
// The only allowed archive is a single regular JSON file, with bounded size.
// ZIP local+central headers, optional data-descriptor and CRC are all checked.
// No external unzip, arbitrary path extraction, symlinks, ZIP64 or directory IO.
export function decodeResultZip(zip,expectedMember='agent-result.json') {
  // Reuse the exact same bounded, no-traversal, one-member ZIP parser for the
  // read-only Controller request Artifact; never allow caller-supplied paths.
  if(!['agent-result.json','controller-request.json','review-claim.json',
       'review-verdict.json','development-ingest-receipt.json','acceptance-result.json'].includes(expectedMember))
    fail('unapproved single-member artifact type');
  if(!Buffer.isBuffer(zip)||zip.length<52||zip.length>MAX_ZIP)fail('archive size/type');
  const end=zip.length-22;
  if(zip.readUInt32LE(end)!==0x06054b50 ||zip.readUInt16LE(end+4)!==0||
    zip.readUInt16LE(end+6)!==0||zip.readUInt16LE(end+8)!==1||
    zip.readUInt16LE(end+10)!==1||zip.readUInt16LE(end+20)!==0)fail('ZIP end-of-central-directory');
  const centralSize=zip.readUInt32LE(end+12),central=zip.readUInt32LE(end+16);
  if(centralSize<46||central+centralSize!==end||central>MAX_ZIP)fail('ZIP central directory bounds');
  if(zip.readUInt32LE(central)!==0x02014b50)fail('ZIP central header');
  const flags=zip.readUInt16LE(central+8),method=zip.readUInt16LE(central+10);
  const crc=zip.readUInt32LE(central+16),compressed=zip.readUInt32LE(central+20);
  const length=zip.readUInt32LE(central+24),nameLen=zip.readUInt16LE(central+28);
  const extraLen=zip.readUInt16LE(central+30),commentLen=zip.readUInt16LE(central+32);
  const localOffset=zip.readUInt32LE(central+42);
  if((flags&~(0x0800|0x0008))!==0||![0,8].includes(method)||
    length>MAX_JSON||compressed>MAX_ZIP||nameLen>100||
    zip.readUInt16LE(central+34)!==0 ||localOffset!==0 ||
    [compressed,length,localOffset].includes(0xffffffff))fail('unsupported ZIP entry');
  if(central+46+nameLen+extraLen+commentLen!==end)fail('ZIP extra entries/trailer');
  const name=zip.subarray(central+46,central+46+nameLen).toString('utf8');
  if(name!==expectedMember||nameLen!==Buffer.byteLength(name))fail('unexpected ZIP member path');
  const unixType=(zip.readUInt32LE(central+38)>>>16)&0o170000;
  if(unixType!==0&&unixType!==0o100000)fail('symlink or nonregular ZIP member');
  if(zip.readUInt32LE(0)!==0x04034b50)fail('ZIP local header');
  if(zip.readUInt16LE(6)!==flags||zip.readUInt16LE(8)!==method)fail('ZIP local/central mismatch');
  const localNameLen=zip.readUInt16LE(26),localExtraLen=zip.readUInt16LE(28);
  if(localNameLen!==nameLen||!zip.subarray(30,30+nameLen).equals(zip.subarray(central+46,central+46+nameLen)))fail('ZIP local member mismatch');
  const start=30+localNameLen+localExtraLen,stop=start+compressed;
  if(start>central||stop>central)fail('ZIP compressed data overlaps index');
  if(!(flags&8)&&(zip.readUInt32LE(14)!==crc||
    zip.readUInt32LE(18)!==compressed||zip.readUInt32LE(22)!==length))fail('ZIP local digest mismatch');
  const gap=central-stop;
  if(flags&8) {
    if(![12,16].includes(gap))fail('ZIP data descriptor length');
    const hasSignature=gap===16;
    if(hasSignature&&zip.readUInt32LE(stop)!==0x08074b50)fail('ZIP descriptor signature');
    const offset=stop+(hasSignature?4:0);
    if(zip.readUInt32LE(offset)!==crc||
       zip.readUInt32LE(offset+4)!==compressed||
       zip.readUInt32LE(offset+8)!==length)fail('ZIP descriptor mismatch');
  } else if(gap!==0)fail('unexpected ZIP trailing data');
  let json;
  try {
    json=method===0?zip.subarray(start,stop):
      inflateRawSync(zip.subarray(start,stop),{maxOutputLength:MAX_JSON+1});
  }catch{fail('invalid or decompression-bomb ZIP entry');}
  if(json.length!==length||json.length>MAX_JSON||crc32(json)!==crc)fail('ZIP extracted length/CRC mismatch');
  return json;
}
export function parseAgentResult(bytes) {
  if(!Buffer.isBuffer(bytes)||bytes.length<2||bytes.length>MAX_JSON)fail('result JSON size');
  let doc;
  try{doc=JSON.parse(new TextDecoder('utf-8',{fatal:true}).decode(bytes));}
  catch{fail('invalid UTF-8 result JSON');}
  if(!keys(doc,RESULT_KEYS)||!OUTCOMES[doc.kind]?.includes(doc.outcome)||
    !positive(doc.issue)||!positive(doc.run_id)||!positive(doc.run_attempt)||
    !HEX40.test(doc.target_sha??'')||!HEX64.test(doc.task_id??'')) {
    fail('invalid/privilege-bearing Agent result schema');
  }
  return doc;
}
export function createGitHubResultArtifactReader(token,{fetchFn=fetch}={}) {
  if(typeof token!=='string'||token.length<8||typeof fetchFn!=='function')fail('trusted read-only token required');
  const prefix='https://api.github.com/repos/'+REPO;
  const headers={Authorization:'Bearer '+token,Accept:'application/vnd.github+json',
    'X-GitHub-Api-Version':'2022-11-28'};
  const get=async(suffix,zip=false)=>{
    const response=await fetchFn(prefix+suffix,{method:'GET',headers});
    if(!response.ok)fail('GitHub result Artifact API rejected read: '+response.status);
    if(!zip)return response.json();
    const announced=Number(response.headers?.get?.('content-length'));
    if(Number.isFinite(announced)&&announced>MAX_ZIP)fail('Artifact HTTP body exceeds bounded archive limit');
    const reader=response.body?.getReader?.();
    if(reader) {
      let total=0;
      const chunks=[];
      while(true){
        const {done,value}=await reader.read();
        if(done)break;
        total+=value.length;
        if(total>MAX_ZIP) {
          await reader.cancel();
          fail('Artifact download exceeds bounded archive limit');
        }
        chunks.push(Buffer.from(value));
      }
      return Buffer.concat(chunks,total);
    }
    const bytes=Buffer.from(await response.arrayBuffer());
    if(bytes.length>MAX_ZIP)fail('Artifact download exceeds bounded archive limit');
    return bytes;
  };
  return {
    listRunArtifacts:run=>{if(!positive(run))fail('invalid source run');return get('/actions/runs/'+run+'/artifacts?per_page=100');},
    downloadZip:id=>{if(!positive(id))fail('invalid artifact ID');return get('/actions/artifacts/'+id+'/zip',true);},
  };
}
function ownedArtifact(artifacts,run,actionId,name='agent-result-'+run.id+'-'+run.run_attempt+'-'+actionId) {
  if(!Array.isArray(artifacts?.artifacts)||artifacts.total_count!==artifacts.artifacts.length ||
     artifacts.artifacts.length>100)fail('incomplete/paginated artifact listing');
  const found=artifacts.artifacts.filter(x=>x.name===name);
  if(found.length!==1)fail('missing or duplicate matching Agent result artifact');
  const art=found[0];
  const dig=String(art.digest??'');
  const started=Date.parse(run.run_started_at??''),created=Date.parse(art.created_at??'');
  const updated=Date.parse(run.updated_at??'');
  if(!positive(art.id)||art.expired!==false||!/^sha256:[a-f0-9]{64}$/.test(dig)||
    !positive(art.size_in_bytes)||art.size_in_bytes>MAX_ZIP||
    art.workflow_run?.id!==run.id ||art.workflow_run?.head_sha!==run.head_sha||
    !Number.isFinite(started)||!Number.isFinite(created)||!Number.isFinite(updated)||
    created<started-30000||created>updated+300000)fail('untrusted/expired Artifact metadata');
  return art;
}
// The Reviewer prepare job publishes the signed dispatch claim as a separate
// single-member Artifact. A matching Run name/SHA is insufficient for rebinding:
// this claim proves the replacement actually carried the SAME signed Action.
// The caller verifies the HMAC and issuer; these bytes remain untrusted until then.
export async function readAuthenticatedReviewClaim({artifactReader,run,action_id}) {
  if(!HEX64.test(action_id??'')||!positive(run?.id)||!positive(run?.run_attempt)||
     !artifactReader||typeof artifactReader.listRunArtifacts!=='function'||
     typeof artifactReader.downloadZip!=='function')fail('invalid Reviewer claim read request');
  const artifacts=await artifactReader.listRunArtifacts(run.id);
  const art=ownedArtifact(artifacts,run,action_id,
    'review-claim-'+run.id+'-'+run.run_attempt);
  const zip=await artifactReader.downloadZip(art.id);
  if(!Buffer.isBuffer(zip)||zip.length!==art.size_in_bytes||
     sha(zip)!==art.digest.slice(7))fail('Reviewer claim ZIP digest mismatch');
  const raw=decodeResultZip(zip,'review-claim.json');
  let claim;
  try{claim=JSON.parse(new TextDecoder('utf-8',{fatal:true}).decode(raw));}
  catch{fail('invalid Reviewer claim JSON');}
  if(!keys(claim,['schema_version','kind','action_id','dispatch_ticket'])||
     claim.schema_version!==1||claim.kind!=='reviewer_dispatch_claim'||
     claim.action_id!==action_id||typeof claim.dispatch_ticket!=='string'||
     claim.dispatch_ticket.length<16||claim.dispatch_ticket.length>1800)
    fail('Reviewer claim is not bound to the replacement Action');
  return Object.freeze({dispatch_ticket:claim.dispatch_ticket,
    artifact_id:art.id,artifact_digest:art.digest});
}
// #1664 SC-05: a Reviewer model's findings are presentation-only, never a
// second authoritative Agent outcome. Independently authenticate the exact
// original GitHub Run-owned single-member ZIP and compare every identity and
// verdict field against the immutable trusted Store result.
export async function readAuthenticatedReviewerVerdict({artifactReader,run,receipt}){
  validateAuthenticatedAgentReceipt(receipt);
  if(receipt.result.kind!=='reviewer'||
      !positive(run?.id)||run.id!==receipt.result.run_id||
      run.run_attempt!==receipt.result.run_attempt||
      run.head_sha==null||typeof artifactReader?.listRunArtifacts!=='function'||
      typeof artifactReader?.downloadZip!=='function')
    fail('Reviewer verdict request is not bound to authenticated source Run');
  const list=await artifactReader.listRunArtifacts(run.id);
  const art=ownedArtifact(list,run,receipt.action_id,
    'reviewer-slice-'+run.id+'-'+run.run_attempt);
  const zip=await artifactReader.downloadZip(art.id);
  if(!Buffer.isBuffer(zip)||zip.length!==art.size_in_bytes||
      sha(zip)!==art.digest.slice(7))
    fail('Reviewer verdict Artifact ZIP digest mismatch');
  const bytes=decodeResultZip(zip,'review-verdict.json');
  let doc;
  try{doc=JSON.parse(new TextDecoder('utf8',{fatal:true}).decode(bytes));}
  catch{fail('invalid Reviewer verdict UTF-8/JSON');}
  const fields=['schema_version','kind','issue','action_id','target_sha',
    'outcome','summary','findings','prompt_template_sha256','native_agent_id',
    'tool_calls'];
  if(!keys(doc,fields)||doc.schema_version!==1||
      doc.kind!=='reviewer_verdict'||doc.issue!==receipt.issue||
      doc.action_id!==receipt.action_id||
      doc.target_sha!==receipt.result.target_sha||
      doc.outcome!==receipt.result.outcome||
      !HEX64.test(doc.prompt_template_sha256??'')||
      typeof doc.native_agent_id!=='string'||doc.native_agent_id.length>180||
      !doc.native_agent_id||/[\r\n\x00-\x1f]/.test(doc.native_agent_id)||
      !Array.isArray(doc.tool_calls)||doc.tool_calls.length>128||
      doc.tool_calls.some(x=>typeof x!=='string'||!x||
        x.length>180||/[\r\n\x00-\x1f]/.test(x)))
    fail('Reviewer verdict artifact impersonates or diverges from Store result');
  const decision=validateReviewDetails({
    outcome:doc.outcome,summary:doc.summary,findings:doc.findings});
  return Object.freeze({
    ...decision,artifact_id:art.id,artifact_digest:art.digest,
    json_sha256:sha(bytes),
  });
}

// The result artifact and its canonical Metrics record are independent
// witnesses of the same Run. Neither may substitute for the other.
export function assertMetricsAgreement({metrics,run,pending,result,pr_number,
  registry,action_id,state}) {
  const role=pending?.task?.role;
  const workflow=role==='reviewer'?'agent-review':'agent-develop';
  const name=role==='reviewer'?'Agent / Review':'Agent / Development';
  const type=role==='reviewer'?'review':'development';
  const instance=registry?.instances?.[pending?.task?.agent_id];
  // Signed results use the orchestration enum changes_requested, while
  // canonical Metrics records use review-changes-requested. Map exactly
  // these two allowed Reviewer outcomes, never accept fuzzy status matches.
  const status={
    approved:'review-approved',
    changes_requested:'review-changes-requested',
  }[result?.outcome]??null;
  if(!metrics||typeof metrics!=='object'||Array.isArray(metrics)||
      metrics.schema_version!==1||metrics.kind!=='agent_workflow_run'||
      metrics.identity?.workflow_id!==workflow||
      metrics.identity?.github_workflow!==name||
      metrics.identity?.github_run_id!==run?.id||
      metrics.identity?.github_run_attempt!==run?.run_attempt||
      metrics.identity?.repository!==REPO||
      metrics.task?.type!==type||metrics.task?.issue!==state?.issue||
      metrics.task?.action_id!==action_id||
      metrics.task?.target_ref!==result?.target_sha||
      metrics.agent?.role!==role||metrics.agent?.id!==pending?.task?.agent_id||
      metrics.agent?.provider!==instance?.provider||
      typeof metrics.agent?.model?.id!=='string'||!metrics.agent.model.id||
      metrics.agent?.status!=='finished'||
      typeof metrics.result?.status!=='string'||!metrics.result.status)
    fail('Metrics record does not match the authenticated result');
  if(role==='reviewer'&&(metrics.task?.pr!==pr_number||
      metrics.result.status!==status))
    fail('Review Metrics record does not match the reviewed PR/outcome');
  return metrics;
}
export async function ingestAgentResult({state,action_id,reader,artifactReader,registry,
  keyring,dispatch_ticket,pr_number,verified_main_sha,metrics,now=Date.now(),adoptedState=null}) {
  validateDevelopmentState(state);
  const pending=state.outbox.find(x=>x.id===action_id && x.status==='dispatched');
  if(!pending||pending.receipt?.status!=='verified'||!positive(pending.receipt.source_run_id)) {
    fail('missing verified Outbox source Run receipt');
  }
  const run=await reader.getRun(pending.receipt.source_run_id);
  const list=await artifactReader.listRunArtifacts(run.id);
  const artifact=ownedArtifact(list,run,action_id);
  const zip=await artifactReader.downloadZip(artifact.id);
  if(zip.length!==artifact.size_in_bytes||sha(zip)!==artifact.digest.slice(7))fail('authenticated ZIP digest mismatch');
  const raw=decodeResultZip(zip);
  const result=parseAgentResult(raw);
  if(result.run_id!==run.id||result.run_attempt!==run.run_attempt||
    result.task_id!==action_id||result.issue!==state.issue||
    result.kind!==pending.task.role)fail('Artifact not bound to expected Run/Issue/Agent task');
  const source=await attestAgentOutcome({
    state,result,dispatch_ticket,pr_number,registry,reader,keyring,now,verified_main_sha,adoptedState});
  assertMetricsAgreement({metrics,run,pending,result,pr_number,registry,
    action_id,state});
  // The PR number comes from the trusted ingester's argument, and has already
  // been checked against GitHub REST by attestAgentOutcome. The untrusted
  // worker's JSON cannot supply implementing_pr (parseAgentResult rejects it).
  const implementing_pr={
    repository:REPO,number:pr_number,head_sha_at_attestation:result.target_sha,
    relation:PR_RELATION,
  };
  return validateAuthenticatedAgentReceipt({
    schema_version:2,kind:'authenticated_agent_task_result',
    issue:result.issue,action_id,result,source,
    artifact:{id:artifact.id,digest:artifact.digest,json_sha256:sha(raw),
      source_run_id:run.id,source_run_attempt:run.run_attempt},
    // A result is observation evidence. The Orchestrator still owns transitions,
    // Acceptance owns SC and an authorized human/Publisher owns merge.
    acceptance_result:null,
    implementing_pr,
  });
}
// Public-safe metadata can only be taken from this producer-owned validated
// receipt, never from an Issue body, worker JSON or a PR cross-reference.
// Legacy schema v1 is accepted with no implementing PR inference.
export function validateAuthenticatedAgentReceipt(evidence){
  if(!evidence||typeof evidence!=='object'||Array.isArray(evidence)||
     ![1,2].includes(evidence.schema_version))fail('invalid authenticated receipt version');
  const schema=evidence.schema_version;
  const top=schema===2?[...RECEIPT_V1_FIELDS,'implementing_pr']:RECEIPT_V1_FIELDS;
  if(!keys(evidence,top)||
     evidence.kind!=='authenticated_agent_task_result'||!positive(evidence.issue)||
     !HEX64.test(evidence.action_id??'')||
     !keys(evidence.result,RESULT_KEYS)||
     !OUTCOMES[evidence.result.kind]?.includes(evidence.result.outcome)||
     !positive(evidence.result.issue)||evidence.issue!==evidence.result.issue||
     !positive(evidence.result.run_id)||!positive(evidence.result.run_attempt)||
     !HEX40.test(evidence.result.target_sha??'')||
     evidence.result.task_id!==evidence.action_id ||
     !keys(evidence.source,SOURCE_FIELDS) ||
     evidence.source.verified!==true || evidence.source.repository!==REPO||
     !['developer','reviewer'].includes(evidence.result.kind) ||
     evidence.source.path!=='.github/workflows/agent-'+
       (evidence.result.kind==='developer'?'develop':'review')+'.yml' ||
     evidence.source.name!==(evidence.result.kind==='developer'
       ?'Agent / Development':'Agent / Review')||
     evidence.source.ref!=='refs/heads/main' ||
     evidence.source.event!=='workflow_dispatch' ||
     evidence.source.issue!==evidence.issue||
     evidence.source.task_id!==evidence.action_id||
     evidence.source.run_id!==evidence.result.run_id||
     evidence.source.attempt!==evidence.result.run_attempt||
     evidence.source.output_sha!==evidence.result.target_sha||
     !HEX40.test(evidence.source.input_sha??'') ||
     !/^[a-z][a-z0-9-]{1,80}$/.test(evidence.source.agent_id??'') ||
     !keys(evidence.artifact,ARTIFACT_FIELDS)||
     !positive(evidence.artifact.id) ||
     evidence.artifact.source_run_id!==evidence.result.run_id||
     evidence.artifact.source_run_attempt!==evidence.result.run_attempt||
     !/^sha256:[a-f0-9]{64}$/.test(evidence.artifact.digest??'') ||
     !HEX64.test(evidence.artifact.json_sha256??'') ||
     evidence.acceptance_result!==null)fail('untrusted authenticated receipt provenance');
  if(schema===2){
    const p=evidence.implementing_pr;
    if(!keys(p,PR_BINDING_FIELDS)||p.repository!==REPO||!positive(p.number)||
       !HEX40.test(p.head_sha_at_attestation??'') ||
       p.head_sha_at_attestation!==evidence.source.output_sha ||
       p.relation!==PR_RELATION)fail('untrusted authenticated implementing PR binding');
  }
  return evidence;
}
// Qwen's Worker emits an authenticated patch, not a PR SHA. Only the
// separately credentialed main-owned Publisher, after original ZIP/claim,
// Store checkpoint, PR readback and exact HEAD have been checked, may bind
// that original Worker to the resulting immutable PR head. This is a producer
// RESULT; consumers still independently verify the Run, Artifact and writer.
export function composeQwenDeveloperResult({
  receipt,worker,claim,originalResult,resultJsonBytes,readback,publisherRunId,
  signedSourceSha,
}){
  const validSha=x=>typeof x==='string'&&HEX40.test(x);
  const validDigest=x=>typeof x==='string'&&/^sha256:[a-f0-9]{64}$/.test(x);
  const isRepair=claim?.inputs?.task==='repair';
  const readbackOk=isRepair?(
    readback?.kind==='authenticated_qwen_repair_pr_receipt'&&
    readback.status==='same_pr_nonforce_update_readback_verified'&&
    readback.issue===receipt.issue&&
    readback.action_id===receipt.action_id&&
    readback.worker_run_id===worker.id&&
    positive(readback.publisher_run_id)&&
    positive(publisherRunId)&&
    positive(readback.pull_request)&&validSha(readback.head_sha)&&
    validSha(readback.original_main_sha)&&
    validSha(readback.intent_store_sha)&&
    validSha(readback.checkpoint_commit_sha)&&
    readback.checkpoint_commit_sha===receipt.checkpoint_commit_sha&&
    typeof readback.branch==='string'&&
    /^refs\/heads\/agent\/[1-9]\d*\/qwen-[a-f0-9]{16}$/.test(readback.branch)&&
    readback.branch.startsWith('refs/heads/agent/'+receipt.issue+'/qwen-')
  ):(
    readback?.kind==='authenticated_qwen_publisher_pr_receipt'&&
    readback.status==='published_verified_by_github'&&
    readback.issue===receipt.issue&&
    readback.action_id===receipt.action_id&&
    readback.source_run_id===worker.id&&
    readback.source_run_attempt===1&&
    readback.publisher_run_id===publisherRunId&&
    positive(publisherRunId)&&
    positive(readback.pull_request)&&validSha(readback.head_sha)&&
    validSha(readback.target_main_sha)&&
    validSha(readback.publication_intent_store_sha)&&
    validSha(readback.checkpoint_commit_sha)&&
    readback.checkpoint_commit_sha===receipt.checkpoint_commit_sha&&
    typeof readback.branch==='string'&&
    readback.branch==='agent/'+receipt.issue+'/qwen-'+receipt.action_id.slice(0,16)
  );
  if(receipt?.schema_version!==1||
     receipt.kind!=='authenticated_qwen_development_checkpoint_receipt'||
     !['committed','replayed'].includes(receipt.status)||
     !['implement','repair'].includes(claim?.inputs?.task)||
     claim.inputs.agent_id!=='dev-qwen-01'||
     claim.inputs.action_id!==receipt.action_id||
     Number(claim.inputs.issue_number)!==receipt.issue||
     // A Store-signed Implement may target a trusted ancestor of the
     // Worker workflow main SHA. Do not conflate the two identities.
     // The Publisher's immutable preflight Intent binds the exact source.
     !validSha(claim.inputs.input_sha)||
     !validSha(signedSourceSha)||
     claim.inputs.input_sha!==signedSourceSha||
     !validSha(receipt.worker_sha)||
     !positive(receipt.issue)||!HEX64.test(receipt.action_id??'')||
     !positive(worker?.id)||worker.id!==receipt.run_id||
     worker.run_attempt!==1||receipt.attempt!==1||
     worker.head_sha!==receipt.worker_sha||
     worker.head_branch!=='main'||
     worker.path!=='.github/workflows/agent-develop.yml'||
     worker.name!=='Agent / Development'||
     worker.event!=='workflow_dispatch'||
     worker.status!=='completed'||worker.conclusion!=='success'||
     worker.repository?.full_name!==REPO||
     worker.head_repository?.full_name!==REPO||
     !positive(originalResult?.id)||
     originalResult.workflow_run?.id!==worker.id||
     originalResult.workflow_run?.head_sha!==worker.head_sha||
     !validDigest(originalResult.digest)||
     originalResult.expired!==false||
     !Buffer.isBuffer(resultJsonBytes)||resultJsonBytes.length<2||
     resultJsonBytes.length>MAX_JSON||
     !readbackOk)
    fail('Qwen Developer source or independently authenticated PR head mismatch');
  return validateAuthenticatedAgentReceipt({
    schema_version:2,kind:'authenticated_agent_task_result',
    issue:receipt.issue,action_id:receipt.action_id,
    result:{kind:'developer',issue:receipt.issue,run_id:worker.id,
      run_attempt:1,target_sha:readback.head_sha,
      outcome:'implementation_ready',task_id:receipt.action_id},
    source:{repository:REPO,path:worker.path,name:worker.name,
      run_id:worker.id,attempt:1,event:worker.event,
      ref:'refs/heads/main',issue:receipt.issue,task_id:receipt.action_id,
      agent_id:'dev-qwen-01',input_sha:claim.inputs.input_sha,
      output_sha:readback.head_sha,verified:true},
    artifact:{id:originalResult.id,digest:originalResult.digest,
      json_sha256:sha(resultJsonBytes),source_run_id:worker.id,
      source_run_attempt:1},
    acceptance_result:null,
    implementing_pr:{repository:REPO,number:readback.pull_request,
      head_sha_at_attestation:readback.head_sha,
      relation:PR_RELATION},
  });
}

// Preserve existing immutable results/ keys (which Qwen write-ahead intents
// already occupy). The canonical writer may append producer-owned v2 evidence
// only to the separate, versioned namespace; never replace an old intent.
export function appendAuthenticatedResult(root,evidence,{namespace='results'}={}) {
  validateAuthenticatedAgentReceipt(evidence);
  if(!['results','producer-results-v2'].includes(namespace)||
     (namespace==='producer-results-v2'&&
      (evidence.schema_version!==2||evidence.result.kind!=='developer'||
       evidence.source.agent_id!=='dev-qwen-01')))
    fail('unapproved immutable producer-result namespace');
  const parts=['workflows','issues',String(evidence.issue),namespace];
  let current=path.resolve(root);
  if(!fs.existsSync(current)||!fs.lstatSync(current).isDirectory()||
      fs.lstatSync(current).isSymbolicLink())fail('unsafe results store root');
  for(const part of parts){
    current=path.join(current,part);
    if(fs.existsSync(current)){
      const st=fs.lstatSync(current);
      if(!st.isDirectory()||st.isSymbolicLink())fail('unsafe results parent');
    }else fs.mkdirSync(current);
  }
  const filename=evidence.result.run_id+'-'+evidence.result.run_attempt+'-'+evidence.action_id+'.json';
  const dest=path.join(current,filename);
  const data=Buffer.from(JSON.stringify(evidence,null,2)+'\n');
  if(data.length>MAX_JSON)fail('oversized evidence receipt');
  if(fs.existsSync(dest)){
    const st=fs.lstatSync(dest);
    if(!st.isFile()||st.isSymbolicLink()||!fs.readFileSync(dest).equals(data))fail('immutable evidence collision');
    return {changed:false,path:parts.join('/')+'/'+filename};
  }
  fs.writeFileSync(dest,data,{flag:'wx',mode:0o600});
  return {changed:true,path:parts.join('/')+'/'+filename};
}
