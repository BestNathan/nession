import { createHmac, createHash, timingSafeEqual } from 'node:crypto';
import { resolveIdentity } from '../harness/contract.mjs';
import { validateDevelopmentState,recordSliceYield,recordDispatchIntent } from './outbox.mjs';
import { assertAdoptedPull } from '../workflow/adoption.mjs';
import { validateLifecycleState } from '../workflow/contract.mjs';
import { verifyCommittedCheckpoint } from '../store/remote.mjs';

const HEX40 = /^[a-f0-9]{40}$/;
const HEX64 = /^[a-f0-9]{64}$/;
const ID = /^[a-z][a-z0-9-]*$/;
const REPOSITORY = 'BestNathan/nession';
const MAX_TTL_MS = 15 * 60 * 1000;
const PROVIDERS = {
  developer: { workflow: 'agent-develop.yml', path: '.github/workflows/agent-develop.yml',
    name: 'Agent / Development', tasks: ['implement','repair'] },
  reviewer: { workflow: 'agent-review.yml', path: '.github/workflows/agent-review.yml',
    name: 'Agent / Review', tasks: ['review'] },
};
const BODY_FIELDS = ['schema_version','repository','issue','action_id','state_version',
  'role','agent_id','task','input_sha','issuer_run_id','issued_at','expires_at','key_id'];
const CONTINUATION_FIELDS = ['parent_action_id','ordinal','checkpoint_version',
  'checkpoint_commit_sha','ciphertext_sha256'];
const STORE_REF='refs/heads/agent-store';
const RESULT_FIELDS = ['kind','issue','run_id','run_attempt','target_sha','outcome','task_id'];
const SOURCE_FIELDS = ['repository','path','name','run_id','attempt','event','ref',
  'issue','task_id','agent_id','input_sha','output_sha','verified'];

function reject(text) { throw new Error('agent dispatch attestation: ' + text); }
function own(value, fields) {
  return value && typeof value === 'object' && !Array.isArray(value) &&
    Object.keys(value).every(x => fields.includes(x));
}
function positive(value) { return Number.isSafeInteger(value) && value > 0; }
function keyBytes(key) {
  if (!Buffer.isBuffer(key) || key.length < 32) reject('signing key must be at least 32 bytes');
  return key;
}
function canonical(value) {
  return JSON.stringify(Object.fromEntries(Object.keys(value).sort().map(k => [k,value[k]])));
}
function mac(key, value) {
  return createHmac('sha256',keyBytes(key)).update(value).digest();
}
function validContinuation(value) {
  if (!own(value,CONTINUATION_FIELDS)||
      Object.keys(value).length!==CONTINUATION_FIELDS.length||
      !HEX64.test(value.parent_action_id??'')||
      !positive(value.ordinal)||value.ordinal>64||
      !positive(value.checkpoint_version)||
      !HEX40.test(value.checkpoint_commit_sha??'')||
      !HEX64.test(value.ciphertext_sha256??'')) {
    reject('invalid signed native Session continuation');
  }
  return value;
}
function validRepairCheckpoint(value){
  const fields=['checkpoint_version','checkpoint_commit_sha','ciphertext_sha256',
    'source_sha','source_run_id'];
  if(!own(value,fields)||Object.keys(value).length!==fields.length||
     !positive(value.checkpoint_version)||!HEX40.test(value.checkpoint_commit_sha??'')||
     !HEX64.test(value.ciphertext_sha256??'')||
     !HEX40.test(value.source_sha??'')||!positive(value.source_run_id))
    reject('invalid signed cross-phase Repair checkpoint');
  return value;
}
function validBody(body) {
  const resumed=[2,3].includes(body?.schema_version);
  const allowed=resumed?[...BODY_FIELDS,'resume_from']:BODY_FIELDS;
  if (!own(body,allowed) || Object.keys(body).length !== allowed.length ||
      ![1,2,3].includes(body.schema_version) || body.repository !== REPOSITORY || !positive(body.issue) ||
      !HEX64.test(body.action_id ?? '') || !positive(body.state_version) ||
      !PROVIDERS[body.role]?.tasks.includes(body.task) || !ID.test(body.agent_id ?? '') ||
      !HEX40.test(body.input_sha ?? '') || !positive(body.issuer_run_id) ||
      !ID.test(body.key_id ?? '') || !Number.isSafeInteger(body.issued_at) ||
      !Number.isSafeInteger(body.expires_at) ||
      body.expires_at <= body.issued_at ||
      body.expires_at - body.issued_at > MAX_TTL_MS) reject('invalid dispatch ticket body');
  if(body.schema_version===2)validContinuation(body.resume_from);
  if(body.schema_version===3){
    if(body.role!=='developer'||body.task!=='repair')
      reject('cross-phase checkpoint only supports Developer Repair');
    validRepairCheckpoint(body.resume_from);
    if(body.resume_from.source_sha===body.input_sha)
      reject('Repair must distinguish historic Session source from PR work SHA');
  }
  return body;
}
function decodeTicket(ticket) {
  if (typeof ticket !== 'string' || ticket.length > 1800 ||
      !/^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$/.test(ticket ?? '')) reject('malformed dispatch ticket');
  const [encoded,signature] = ticket.split('.');
  const source = Buffer.from(encoded,'base64url');
  if (source.length > 1024 || source.toString('base64url') !== encoded) reject('noncanonical dispatch encoding');
  let body;
  try { body=JSON.parse(source.toString('utf8')); } catch { reject('invalid dispatch ticket JSON'); }
  validBody(body);
  if (canonical(body) !== source.toString('utf8')) reject('noncanonical dispatch ticket body');
  const sig=Buffer.from(signature,'base64url');
  if (sig.length!==32 || sig.toString('base64url') !== signature) reject('invalid dispatch signature');
  return { body, signature:sig, encoded };
}
function sourceAction(state,actionId) {
  if (state?.schema_version === 2) {
    validateLifecycleState(state);
    const matches=state.outbox.filter(x=>x.id===actionId && x.status==='pending');
    if (matches.length!==1) reject('action is not pending in persisted Outbox');
    const action=matches[0];
    if (!PROVIDERS[action.role]?.tasks.includes(action.action) ||
        state.assignments[action.role]!==action.agent_id ||
        !HEX40.test(action.sha ?? '')) {
      reject('action is not an authorized Agent dispatch');
    }
    let repair_checkpoint=null;
    if (action.action==='repair') {
      const cp=state.thread?.checkpoint;
      const devTx=[...state.transitions].reverse().find(t=>
        t.kind==='developer' && ['implementation_ready','yielded'].includes(t.outcome) && positive(t.run_id));
      if (action.resume!==true || cp==null || devTx==null ||
          !HEX40.test(state.thread.base_sha ?? '')) {
        reject('repair resume requires a Store-bound native checkpoint');
      }
      repair_checkpoint={
        checkpoint_version:cp.version,
        checkpoint_commit_sha:cp.commit_sha,
        ciphertext_sha256:cp.ciphertext_sha256,
        source_sha:state.thread.base_sha,
        source_run_id:devTx.run_id,
      };
    }
    return {
      id:action.id,
      task:{
        type:'dispatch',role:action.role,task:action.action,
        agent_id:action.agent_id,sha:action.sha,resume:action.resume===true,
        continuation:null,repair_checkpoint,
      },
    };
  }
  validateDevelopmentState(state);
  const matches=state.outbox.filter(x=>x.id===actionId && x.status==='pending');
  if (matches.length!==1) reject('action is not pending in persisted Outbox');
  const action=matches[0], t=action.task;
  if (t.type!=='dispatch' || !PROVIDERS[t.role]?.tasks.includes(t.task) ||
      state.assignments[t.role]!==t.agent_id || !HEX40.test(t.sha ?? '')) {
    reject('action is not an authorized Agent dispatch');
  }
  return action;
}
export function issueDispatchTicket(state,actionId,registry,{key,key_id,issuer_run_id,now=Date.now(),ttl_ms=600000}) {
  const action=sourceAction(state,actionId), t=action.task;
  // A Reviewer-induced repair is NOT a new implement Slice. The native
  // session must be bound to a previously attested encrypted checkpoint by
  // the committed Outbox before any write-ahead intent or external POST.
  // A boolean resume flag is not a checkpoint proof. #1997 v22 presently
  // lacks the necessary lineage, so fail here (before CAS) rather than
  // dispatching a Worker that would silently start fresh or fail later.
  if(t.task==='repair'&&(t.resume!==true||
      (t.continuation==null&&t.repair_checkpoint==null)))
    reject('repair resume requires a Store-bound native checkpoint');
  const registered=registry.instances[t.agent_id];
  if (!registered || registered.role!==t.role) reject('unregistered Agent assignment');
  resolveIdentity(registry,t.agent_id,t.task,registered.environment);
  if (!ID.test(key_id ?? '') || !positive(issuer_run_id) || !Number.isSafeInteger(now) ||
      !Number.isSafeInteger(ttl_ms) || ttl_ms<1000 || ttl_ms>MAX_TTL_MS) {
    reject('invalid ticket signer identity or TTL');
  }
  const continuation=t.continuation==null?null:validContinuation(t.continuation);
  const repair=t.repair_checkpoint==null?null:validRepairCheckpoint(t.repair_checkpoint);
  if(repair&&continuation)reject('a Repair cannot use both native origin types');
  const source=repair??continuation;
  const body=validBody({schema_version:repair?3:continuation?2:1,
    repository:REPOSITORY,issue:state.issue,
    action_id:action.id,state_version:state.version,role:t.role,agent_id:t.agent_id,
    task:t.task,input_sha:t.sha,issuer_run_id,issued_at:now,expires_at:now+ttl_ms,key_id,
    ...(source?{resume_from:source}:{})});
  const encoded=Buffer.from(canonical(body)).toString('base64url');
  return {ticket:encoded+'.'+mac(key,encoded).toString('base64url'),body};
}
export function verifyDispatchTicket(ticket, keyring, {now=Date.now(),allowExpired=false}={}) {
  const parsed=decodeTicket(ticket);
  if (!own(keyring,Object.keys(keyring??{}))) reject('invalid keyring');
  const key=keyring?.[parsed.body.key_id];
  if (!key) reject('unknown signing key version');
  const expected=mac(key,parsed.encoded);
  if (!timingSafeEqual(expected,parsed.signature)) reject('invalid dispatch HMAC');
  if (now<parsed.body.issued_at-30000 || (!allowExpired && now>parsed.body.expires_at)) {
    reject('dispatch ticket outside validity window');
  }
  return parsed.body;
}
function dispatchInputs(body, ticket) {
  // Reviewer Issue identity is part of the signed Outbox Ticket, never a
  // model-selected workflow input. Keep historical #1997 dispatch input bytes
  // unchanged; only new Qwen-published PRs request the typed Issue routing.
  if (body.role === 'reviewer') {
    if (body.schema_version !== 1) reject('a Reviewer dispatch cannot resume a native Session');
    const dynamic=body.issue!==1997&&body.agent_id==='review-qwen-01';
    return { action_id: body.action_id, reviewer: body.agent_id,
      dispatch_ticket: ticket,
      ...(dynamic?{issue_number:String(body.issue)}:{}) };
  }
  return { action_id: body.action_id, issue_number: String(body.issue),
    agent_id: body.agent_id, task: body.task, input_sha: body.input_sha,
    dispatch_ticket: ticket,
    ...(body.schema_version !== 1 ? { resume_from: Buffer.from(canonical(body.resume_from))
      .toString('base64url') } : {}) };
}
function planTicket(plan) {
  return plan?.ticket ?? plan?.inputs?.dispatch_ticket;
}
function planMatchesBody(plan, body, ticket) {
  if (plan.workflow_id !== PROVIDERS[body.role].workflow) return false;
  if (body.role === 'reviewer') {
    const dynamic=body.issue!==1997&&body.agent_id==='review-qwen-01';
    const fields=['action_id','reviewer','dispatch_ticket',
      ...(dynamic?['issue_number']:[])];
    return own(plan.inputs,fields)&&
      Object.keys(plan.inputs).length===fields.length&&
      plan.inputs.action_id===body.action_id&&
      plan.inputs.reviewer===body.agent_id&&
      plan.inputs.dispatch_ticket===ticket&&
      (!dynamic||plan.inputs.issue_number===String(body.issue))&&
      body.schema_version===1;
  }
  return plan.inputs.dispatch_ticket === ticket &&
    plan.inputs.action_id === body.action_id &&
    plan.inputs.issue_number === String(body.issue) &&
    plan.inputs.agent_id === body.agent_id &&
    plan.inputs.task === body.task &&
    plan.inputs.input_sha === body.input_sha &&
    (body.schema_version !== 1 ?
      plan.inputs.resume_from === Buffer.from(canonical(body.resume_from)).toString('base64url') :
      !Object.hasOwn(plan.inputs, 'resume_from'));
}

export function planGitHubDispatch(state,actionId,registry,signer) {
  const {ticket,body}=issueDispatchTicket(state,actionId,registry,signer);
  const spec=PROVIDERS[body.role];
  // This is a plan, not a side effect. A trusted Coordinator must persist its
  // state/Outbox before calling workflow_dispatch. GITHUB_TOKEN dispatches
  // return HTTP 204 with NO downstream run ID.
  return {
    repository:REPOSITORY,workflow_id:spec.workflow,ref:'main',
    return_run_details:true,ticket,inputs:dispatchInputs(body,ticket),
  };
}

// Create a signed dispatch plan while the Outbox item is pending, then save a
// write-ahead intent in the canonical state (via Store CAS) BEFORE POST.
// The ticket's issuer and hash are committed; resuming a prepared state must
// reconcile GitHub evidence and MUST NOT call workflow_dispatch a second time.
export function prepareGitHubDispatch(state,actionId,registry,signer) {
  const plan=planGitHubDispatch(state,actionId,registry,signer);
  const ticket=planTicket(plan);
  const verified=verifyDispatchTicket(ticket,{
    [signer.key_id]:signer.key,
  },{now:signer.now??Date.now()});
  const intent={status:'prepared',dispatch_id:actionId,
    issuer_run_id:verified.issuer_run_id,
    ticket_sha256:createHash('sha256').update(ticket).digest('hex')};
  const prepared=recordDispatchIntent(state,state.version,actionId,intent);
  return {plan,prepared,intent};
}
export function verifyPersistedDispatchIntent({state,plan,keyring,now=Date.now()}) {
  validateDevelopmentState(state);
  const ticket=planTicket(plan);
  if(!plan||plan.repository!==REPOSITORY||plan.ref!=='main'||
      !plan.return_run_details||!plan.inputs||typeof ticket!=='string')
    reject('invalid prepared dispatch plan');
  const body=verifyDispatchTicket(ticket,keyring,{now});
  const action=state.outbox.find(x=>x.id===body.action_id);
  if(!action||action.status!=='dispatching'||action.task.type!=='dispatch'||
      action.receipt?.status!=='prepared'||
      action.receipt.dispatch_id!==body.action_id||
      action.receipt.issuer_run_id!==body.issuer_run_id||
      action.receipt.ticket_sha256!==
        createHash('sha256').update(ticket).digest('hex')||
      action.task.role!==body.role||action.task.agent_id!==body.agent_id||
      action.task.task!==body.task||action.task.sha!==body.input_sha||
      state.assignments[body.role]!==body.agent_id||
      body.state_version>=state.version||
      (action.task.repair_checkpoint?
        body.schema_version!==3||
          canonical(action.task.repair_checkpoint)!==canonical(body.resume_from):
        action.task.continuation?
          body.schema_version!==2||
            canonical(action.task.continuation)!==canonical(body.resume_from):
          body.schema_version!==1)) {
    reject('dispatch intent not persisted at a newer Store state');
  }
  if(!planMatchesBody(plan,body,ticket)) {
    reject('plan diverges from persisted dispatch intent');
  }
  return Object.freeze({action_id:body.action_id,issuer_run_id:body.issuer_run_id,
    ticket_sha256:action.receipt.ticket_sha256,state_version:state.version});
}

// Call only from a trusted GitHub API reader, not from Agent-provided JSON.
// Supports dependency injection for deterministic GitHub API fixtures.
export function createGitHubRunReader(token,{api='https://api.github.com',fetchFn=fetch}={}) {
  if (typeof token!=='string' || token.length<8 || typeof fetchFn!=='function') reject('missing trusted read-only GitHub token');
  if (api!=='https://api.github.com') reject('unsupported API origin');
  const request=async path=>{
    const response=await fetchFn(api+'/repos/'+REPOSITORY+path,{
      method:'GET',headers:{Authorization:'Bearer '+token,Accept:'application/vnd.github+json',
        'X-GitHub-Api-Version':'2026-03-10'}});
    if (!response.ok) reject('GitHub API read failed: '+response.status);
    return response.json();
  };
  return {
    getRun:runId=>{if(!positive(runId))reject('invalid run id');return request('/actions/runs/'+runId);},
    getPullRequest:number=>{if(!positive(number))reject('invalid PR number');return request('/pulls/'+number);},
  };
}
// Only the trusted Coordinator may call this with a token holding Actions:write.
// The signing key is never passed into this client; the Agent receives only
// the already-signed ticket. Requesting run details is now supported by the
// GitHub REST workflow dispatch API; legacy 204 remains a valid *unverified*
// acceptance response and must not be promoted into a made-up Run ID.
export function createGitHubDispatchClient(token,{api='https://api.github.com',fetchFn=fetch,keyring,now=Date.now()}={}) {
  if (typeof token!=='string' || token.length<8 || typeof fetchFn!=='function') {
    reject('missing trusted dispatch credential');
  }
  if (api!=='https://api.github.com') reject('unsupported dispatch API origin');
  return async function dispatch(plan) {
    const ticket=planTicket(plan);
    if (!plan || plan.repository!==REPOSITORY || plan.ref!=='main' ||
        !plan.return_run_details || !Object.values(PROVIDERS).some(x=>x.workflow===plan.workflow_id) ||
        typeof ticket!=='string') {
      reject('invalid or unapproved GitHub dispatch plan');
    }
    const body=verifyDispatchTicket(ticket,keyring,{now});
    if (!planMatchesBody(plan,body,ticket)) {
      reject('dispatch plan does not match the signed Outbox ticket');
    }
    const response=await fetchFn(api+'/repos/'+REPOSITORY+'/actions/workflows/'+
      plan.workflow_id+'/dispatches',{
      method:'POST',headers:{Authorization:'Bearer '+token,Accept:'application/vnd.github+json',
        'X-GitHub-Api-Version':'2026-03-10','Content-Type':'application/json'},
      body:JSON.stringify({ref:'main',inputs:plan.inputs,return_run_details:true}),
    });
    if (response.status===204) {
      return {status:'accepted',dispatch_id:plan.inputs.action_id};
    }
    if (response.status!==200) reject('GitHub workflow_dispatch failed: '+response.status);
    const data=await response.json();
    const id=data?.workflow_run_id;
    if (!positive(id) || data.run_url!==
        api+'/repos/'+REPOSITORY+'/actions/runs/'+id) {
      reject('GitHub dispatch response lacks verifiable downstream Run identity');
    }
    return {status:'verified',dispatch_id:plan.inputs.action_id,source_run_id:id};
  };
}

// Shared issuer trust policy. The bot-only Bug Controller signs the Developer
// Ticket inside Store / Agent Controller Ingest, not in its original request Run.
// Re-attest the exact successful Controller request; HMAC, signed Issue, SHA and
// persisted Outbox/Run still bind the resulting Worker independently.
export async function authenticatedTicketIssuer(run,mainSha,reader,{role,issue}={}) {
  if(!run||!HEX40.test(mainSha??'')||!positive(run.id)||
     !positive(run.run_attempt)||run.head_branch!=='main'||
     run.repository?.full_name!==REPOSITORY||
     run.head_repository?.full_name!==REPOSITORY||
     run.head_sha!==mainSha)return false;
  const old=new Map([
    ['.github/workflows/acceptance-agent-controller.yml','Acceptance / Agent Controller'],
    ['.github/workflows/agent-controller-dispatch.yml','Agent / Controller Dispatch'],
    ['.github/workflows/acceptance-agent-reconcile.yml','Acceptance / Agent Reconcile'],
  ]);
  if(run.name===old.get(run.path)&&
     ['workflow_dispatch','issue_comment'].includes(run.event)&&
     run.actor?.login==='BestNathan')return true;
  // #3550: a bot-owned Publisher wake goes through the same exact trusted
  // main Controller, with its own independently authenticated Publisher Run,
  // successful publish Job, and immutable Store Reviewer Outbox preflight.
  // Its HMAC ticket remains bound to one issue/action/SHA and issuer Run.
  // Do not allow bot Controller as Developer, or any other workflow/actor.
  if(role==='reviewer'&&positive(issue)&&
     run.path==='.github/workflows/agent-controller-dispatch.yml'&&
     run.name==='Agent / Controller Dispatch'&&
     run.event==='workflow_dispatch'&&
     run.actor?.login==='github-actions[bot]'&&run.run_attempt===1)
    return true;
  if(role!=='developer'||!positive(issue)||
     run.path!=='.github/workflows/store-agent-controller-ingest.yml'||
     run.event!=='workflow_dispatch'||run.actor?.login!=='github-actions[bot]'||
     run.run_attempt!==1||run.status!=='completed'||run.conclusion!=='success'||
     typeof reader?.getRun!=='function')return false;
  const sourceId=/^Bug Developer Ingest controller:([1-9][0-9]{0,14})$/.exec(run.name??'');
  if(!sourceId)return false;
  const original=await reader.getRun(Number(sourceId[1]));
  const namePattern=new RegExp('^Comment Develop #'+issue+' comment:[1-9][0-9]*$');
  return original?.id===Number(sourceId[1])&&original.run_attempt===1&&
    original.path==='.github/workflows/acceptance-agent-controller.yml'&&
    namePattern.test(original.name??'')&&original.event==='workflow_dispatch'&&
    original.actor?.login==='github-actions[bot]'&&
    original.head_branch==='main'&&
    original.status==='completed'&&original.conclusion==='success'&&
    original.repository?.full_name===REPOSITORY&&
    original.head_repository?.full_name===REPOSITORY&&
    original.head_sha===mainSha;
}

function compareSource(run,body,result) {
  const spec=PROVIDERS[body.role];
  if (!run || run.id!==result.run_id || run.run_attempt!==result.run_attempt ||
      run.path!==spec.path || run.name!==spec.name || run.event!=='workflow_dispatch' ||
      run.head_branch!=='main' || !HEX40.test(run.head_sha??'') ||
      run.repository?.full_name!==REPOSITORY || run.status!=='completed' ||
      run.conclusion!=='success' || result.task_id!==body.action_id ||
      result.issue!==body.issue || result.kind!==body.role ||
      !spec.tasks.includes(body.task) || !HEX40.test(result.target_sha??'')) {
    reject('GitHub Run provenance or Agent outcome mismatch');
  }
  const runCreated=Date.parse(run.created_at ?? '');
  if (!Number.isFinite(runCreated) ||
      runCreated<body.issued_at-30000 ||
      runCreated>body.expires_at+30000) {
    reject('run created outside ticket dispatch window');
  }
}
// The historical skipped Run may have been pinned to an OLDER main SHA.
// Require its independently verified receipt, trusted original bot actor and
// main-branch provenance, NOT the replacement's later main SHA. The new
// signed replacement must still match its issuer's exact main SHA.
// // A dispatch receipt that points at a Run the owner-only guard skipped may be
// re-bound exactly once. Both the skipped Run and the successful replacement
// must be the same trusted main-owned workflow, and the existing receipt must
// still point at the skipped Run. The result artifact and Metrics witness are
// authenticated separately by the ingester.
const REBINDING_FIELDS=['schema_version','kind','action_id','issue','role',
  'skipped_run_id','replacement_run_id','verified_main_sha'];
export async function attestSkippedDispatchRebinding({
  state,action_id,skipped_run_id,replacement_run_id,reader,artifactReader,
  keyring,verified_main_sha,now=Date.now(),
}) {
  validateDevelopmentState(state);
  if(!HEX40.test(verified_main_sha??'')||!positive(skipped_run_id)||
      !positive(replacement_run_id)||skipped_run_id===replacement_run_id)
    reject('invalid skipped dispatch rebinding request');
  const pending=state.outbox.find(x=>x.id===action_id&&x.status==='dispatched');
  const role=pending?.task?.role;
  if(!pending||!PROVIDERS[role]||
      pending.receipt?.status!=='verified'||
      pending.receipt.dispatch_id!==action_id||
      pending.receipt.source_run_id!==skipped_run_id)
    reject('no verified receipt for the skipped Run');
  const spec=PROVIDERS[role];
  const inspect=async(id,expected)=>{
    const run=await reader.getRun(id);
    if(run?.id!==id||run.path!==spec.path||run.name!==spec.name||
        run.event!=='workflow_dispatch'||run.head_branch!=='main'||
        (expected==='success'?run.head_sha!==verified_main_sha:
          !HEX40.test(run.head_sha??''))||run.run_attempt!==1||
        run.repository?.full_name!==REPOSITORY||
        run.head_repository?.full_name!==REPOSITORY||
        (expected==='skipped'&&run.actor?.login!=='github-actions[bot]')||
        run.status!=='completed'||run.conclusion!==expected)
      reject(expected==='skipped'
        ? 'skipped Run is not an authenticated skipped dispatch'
        : 'replacement Run is not an authenticated successful dispatch');
    return run;
  };
  await inspect(skipped_run_id,'skipped');
  const replacement=await inspect(replacement_run_id,'success');
  // Only Reviewer is currently eligible. A successful unrelated same-SHA
  // workflow_run must not be able to poison the immutable Store receipt.
  if(role!=='reviewer')reject('skipped Run rebinding requires a Reviewer action');
  if(!['BestNathan','github-actions[bot]'].includes(replacement.actor?.login))
    reject('replacement was not dispatched by an authorized Reviewer actor');
  // Artifact parsing has one canonical owner in result-artifact. Load it here
  // only when reconciling to avoid a top-level ESM cycle with Run attestation.
  const {readAuthenticatedReviewClaim}=await import('./result-artifact.mjs');
  const claim=await readAuthenticatedReviewClaim({
    artifactReader,run:replacement,action_id});
  const body=verifyDispatchTicket(claim.dispatch_ticket,keyring,
    {now,allowExpired:true});
  if(body.schema_version!==1||body.action_id!==action_id||
      body.issue!==state.issue||body.role!==role||
      body.agent_id!==pending.task.agent_id||
      body.agent_id!==state.assignments.reviewer||
      body.task!==pending.task.task||body.input_sha!==pending.task.sha||
      body.state_version>state.version)
    reject('replacement signed claim does not bind the original Reviewer action');
  const recovery=pending.receipt.reviewer_recovery;
  if(recovery && (recovery.kind!=='controlled_review_recovery_intent'||
      recovery.skipped_run_id!==skipped_run_id||
      recovery.issuer_run_id!==body.issuer_run_id||
      recovery.ticket_sha256!==createHash('sha256')
        .update(claim.dispatch_ticket).digest('hex')))
    reject('replacement claim diverges from immutable recovery intent');
  const issuer=await reader.getRun(body.issuer_run_id);
  if(issuer?.id!==body.issuer_run_id||
      !await authenticatedTicketIssuer(issuer,verified_main_sha,reader,{
        role:body.role,issue:body.issue,
      }))
    reject('replacement claim issuer is not the trusted Controller');
  compareSource(replacement,body,{
    kind:role,issue:state.issue,task_id:action_id,
    run_id:replacement.id,run_attempt:replacement.run_attempt,
    target_sha:pending.task.sha,
  });
  return Object.freeze({schema_version:1,kind:'skipped_dispatch_rebinding',
    action_id,issue:state.issue,role,skipped_run_id,replacement_run_id,
    verified_main_sha});
}
// PR binding is normally the issue-scoped Agent branch. The first genuine
// Publisher/Reviewer fixture predated that naming convention; admit only its
// independently committed Publisher transition and exact published PR head.
export function reviewerPublishedPrBinding(state,pr) {
  // New Qwen PR branches belong to the exact same Issue and signed
  // Publisher→Reviewer transition. The trusted Reviewer Ingest separately
  // checks the full immutable Publisher Intent branch, not just this prefix.
  if(state?.assignments?.developer==='dev-qwen-01'&&
     state.assignments.reviewer==='review-qwen-01'&&
     typeof pr?.head?.ref==='string'&&
     /^agent\/[1-9]\d*\/qwen-[a-f0-9]{16}$/.test(pr.head.ref)&&
     pr.head.ref.startsWith('agent/'+state.issue+'/qwen-')&&
     pr.head.sha===state.target_sha&&
     state.transitions?.some(t=>t.kind==='publisher'&&
       t.outcome==='published'&&t.target_sha===state.target_sha))
    return true;
  if(pr?.head?.ref?.startsWith('agent/issue-'+state?.issue+'-'))return true;
  const sha='3d8e3807cc01f6082734b8d0ba458217c28f60a4';
  return state?.issue===1997 && pr?.number===2176 &&
    pr?.head?.ref==='agent/1997/developer-checkpoint-v3'&&
    pr?.head?.sha===sha && state.target_sha===sha &&
    state.transitions?.some(t=>t.kind==='publisher'&&
      t.run_id===39609600546&&t.target_sha===sha&&t.outcome==='published');
}
// One historical owner-commanded recovery uses the canonical ticket signer,
// but the actual persisted action stays DISPATCHED until a new authenticated
// result arrives. A transient shadow only permits reusing planGitHubDispatch;
// no pending action is created in the authoritative Store.
export function planControlledReviewerRecovery(state,actionId,registry,signer){
  validateDevelopmentState(state);
  if(state.issue!==1997||state.version!==19||
     actionId!=='555b3351ddb8c7ddbc23ba789f8a8a9560a01cc3112834f15492382e13af4434'||
     state.phase!=='review'||
     state.target_sha!=='3d8e3807cc01f6082734b8d0ba458217c28f60a4')
    reject('controlled Reviewer recovery may sign only the original Store action');
  const item=state.outbox.find(x=>x.id===actionId);
  if(item?.status!=='dispatched'||item.task.role!=='reviewer'||
     item.task.task!=='review'||item.task.agent_id!=='review-qwen-01'||
     item.task.sha!==state.target_sha||item.attempts!==1||
     item.receipt?.status!=='verified'||
     item.receipt.source_run_id!==39943178597||
     item.receipt.dispatch_id!==actionId||
     item.receipt.reviewer_recovery!==undefined)
    reject('original Reviewer action is no longer recoverable');
  const shadow={...state,outbox:state.outbox.map(x=>x.id===actionId?{
    ...x,status:'pending',receipt:null}:x)};
  return planGitHubDispatch(shadow,actionId,registry,signer);
}
// GitHub Get Workflow Run does not reliably expose workflow_dispatch inputs.
// Provenance instead binds the authenticated dispatch response's run ID to
// this Outbox action BEFORE the worker's result can be consumed.
export async function attestAgentOutcome({
  state,result,dispatch_ticket,pr_number,registry,reader,keyring,now=Date.now(),
  verified_main_sha, adoptedState = null,
}) {
  validateDevelopmentState(state);
  if (!own(result,RESULT_FIELDS) || Object.keys(result).length!==RESULT_FIELDS.length ||
      !positive(result.run_id) || !positive(result.run_attempt) ||
      !HEX40.test(verified_main_sha??'')) reject('invalid completion attestation request');
  const body=verifyDispatchTicket(dispatch_ticket,keyring,{now,allowExpired:true});
  if (body.issue!==state.issue || body.state_version>state.version ||
      state.assignments[body.role]!==body.agent_id ||
      registry.instances?.[body.agent_id]?.role!==body.role) {
    reject('ticket is not bound to this Issue/Agent Registry');
  }
  const pending=state.outbox.find(x=>x.id===body.action_id && x.status==='dispatched');
  if (!pending || pending.task.role!==body.role || pending.task.task!==body.task ||
      pending.task.agent_id!==body.agent_id || pending.task.sha!==body.input_sha ||
      pending.receipt?.dispatch_id!==body.action_id ||
      pending.receipt.status!=='verified' ||
      pending.receipt.source_run_id!==result.run_id ||
      (pending.task.continuation ?
        body.schema_version!==2 ||
          canonical(body.resume_from)!==canonical(pending.task.continuation) :
        body.schema_version!==1)) {
    reject('ticket has no trusted run-bound dispatch receipt');
  }
  const issuer=await reader.getRun(body.issuer_run_id);
  if (issuer.id!==body.issuer_run_id ||
      !await authenticatedTicketIssuer(issuer,verified_main_sha,reader,{
        role:body.role,issue:body.issue,
      })) {
    reject('dispatch ticket issuer is not the trusted Controller');
  }
  const run=await reader.getRun(result.run_id);
  compareSource(run,body,result);
  if (run.head_sha!==verified_main_sha) reject('worker did not execute trusted main SHA');
  if (!positive(pr_number)) reject('missing trusted publisher PR identity');
  const pr=await reader.getPullRequest(pr_number);
  if (adoptedState != null) {
    validateLifecycleState(adoptedState);
    const action = adoptedState.outbox.find(entry => entry.id === body.action_id);
    if (adoptedState.adoption?.policy_sha !== verified_main_sha ||
        adoptedState.phase !== 'reviewing' || adoptedState.issue !== body.issue ||
        pr_number !== adoptedState.pr.number || body.role !== 'reviewer' ||
        run.actor?.login !== 'github-actions[bot]' || action?.run?.id !== run.id ||
        action.run.attempt !== run.run_attempt ||
        action.adopted_dispatch_sha256 !== createHash('sha256').update(dispatch_ticket).digest('hex')) {
      reject('Reviewer result lacks a current adoption dispatch binding');
    }
    assertAdoptedPull(pr, adoptedState);
  } else if (pr.base?.repo?.full_name!==REPOSITORY || pr.head?.repo?.full_name!==REPOSITORY ||
      pr.state!=='open' || pr.head?.sha!==result.target_sha ||
      pr.number!==pr_number || !reviewerPublishedPrBinding(state,pr)) {
    reject('PR head/branch does not confirm signed Agent output SHA');
  }
  if (body.role==='reviewer' && result.target_sha!==body.input_sha) {
    reject('Reviewer result must refer to the exact reviewed SHA');
  }
  return {
    repository:REPOSITORY,path:run.path,name:run.name,run_id:run.id,
    attempt:run.run_attempt,event:run.event,ref:'refs/heads/main',
    issue:body.issue,task_id:body.action_id,agent_id:body.agent_id,
    input_sha:body.input_sha,output_sha:result.target_sha,verified:true,
  };
}

// Trusted pre-model continuation preflight. The Store checkout and Git ancestry
// are independently verified here; model-provided JSON cannot substitute a
// remote checkpoint commitment. This returns PUBLIC metadata only. Decryption
// and Provider-native Session restoration occur in a separate trusted step.
export function authorizeNativeContinuation({
  state,dispatch_ticket,keyring,remote,now=Date.now(),
}) {
  validateDevelopmentState(state);
  const body=verifyDispatchTicket(dispatch_ticket,keyring,{now});
  if(body.schema_version!==2)reject('native resume requires a signed v2 ticket');
  if(body.issue!==state.issue||state.assignments[body.role]!==body.agent_id)
    reject('resumed ticket belongs to another Issue/Agent');
  const action=state.outbox.find(x=>x.id===body.action_id &&
    ['pending','dispatching','dispatched'].includes(x.status));
  if(!action||action.task.type!=='dispatch'||action.task.resume!==true||
      action.task.role!==body.role||action.task.agent_id!==body.agent_id||
      action.task.task!==body.task||action.task.sha!==body.input_sha||
      canonical(action.task.continuation)!==canonical(body.resume_from))
    reject('signed continuation differs from persisted Outbox');
  const c=body.resume_from;
  const confirmed=verifyCommittedCheckpoint({remote,
    identity:{role:body.role,agent_id:body.agent_id,issue:body.issue},
    commit_sha:c.checkpoint_commit_sha,version:c.checkpoint_version,
    ciphertext_sha256:c.ciphertext_sha256});
  return Object.freeze({issue:body.issue,agent_id:body.agent_id,role:body.role,
    action_id:body.action_id,input_sha:body.input_sha,
    parent_action_id:c.parent_action_id,ordinal:c.ordinal,
    checkpoint_version:confirmed.version,
    checkpoint_commit_sha:confirmed.commit_sha,
    ciphertext_sha256:confirmed.ciphertext_sha256,
    store_ref:confirmed.store_ref,
    current_store_sha:confirmed.current_store_sha});
}

// Trusted Controller/Ingester admission for a completed bounded Worker Slice.
// The only trusted sources are: persisted run-bound Dispatch receipt, independently
// fetched GitHub issuer + Worker Runs, a verified HMAC, and the real remote Git
// checkpoint object. Neither Agent JSON nor comments can set "verified".
export async function acceptAttestedSliceYield({
  state,dispatch_ticket,keyring,reader,remote,checkpoint,
  verified_main_sha,now=Date.now(),
}) {
  validateDevelopmentState(state);
  const body=verifyDispatchTicket(dispatch_ticket,keyring,{now,allowExpired:true});
  if(!HEX40.test(verified_main_sha??'')||
      !own(checkpoint,['version','commit_sha','ciphertext_sha256','run_id','attempt'])||
      Object.keys(checkpoint).length!==5||
      !positive(checkpoint.run_id)||!positive(checkpoint.attempt)) {
    reject('invalid trusted Slice attestation request');
  }
  const old=state.outbox.find(x=>x.id===body.action_id &&
    ['dispatched','yielded'].includes(x.status));
  if(!old||old.task.type!=='dispatch'||old.task.role!==body.role||
      old.task.task!==body.task||old.task.agent_id!==body.agent_id||
      old.task.sha!==body.input_sha||body.issue!==state.issue||
      body.state_version>state.version||
      state.assignments[body.role]!==body.agent_id||
      old.receipt?.dispatch_id!==body.action_id||
      (old.status==='dispatched'&&
        (old.receipt.status!=='verified'||
         old.receipt.source_run_id!==checkpoint.run_id))||
      (old.status==='yielded'&&
        (old.receipt.source_run_id!==checkpoint.run_id||
         old.receipt.source_attempt!==checkpoint.attempt))||
      (old.task.continuation ?
        body.schema_version!==2 ||
          canonical(old.task.continuation)!==canonical(body.resume_from) :
        body.schema_version!==1)) {
    reject('Slice lacks an authenticated run-bound dispatch or signed lineage');
  }
  const issuer=await reader.getRun(body.issuer_run_id);
  if(issuer.id!==body.issuer_run_id||
      !await authenticatedTicketIssuer(issuer,verified_main_sha,reader,{
        role:body.role,issue:body.issue,
      })) {
    reject('Slice issuer is not the trusted Controller Run');
  }
  const run=await reader.getRun(checkpoint.run_id);
  compareSource(run,body,{kind:body.role,issue:body.issue,
    run_id:checkpoint.run_id,run_attempt:checkpoint.attempt,
    target_sha:body.input_sha,task_id:body.action_id});
  if(run.head_repository?.full_name!==REPOSITORY||
      run.head_sha!==verified_main_sha) {
    reject('Slice Worker did not execute authenticated main code');
  }
  verifyCommittedCheckpoint({remote,
    identity:{role:body.role,agent_id:body.agent_id,issue:body.issue},
    commit_sha:checkpoint.commit_sha,version:checkpoint.version,
    ciphertext_sha256:checkpoint.ciphertext_sha256});
  return recordSliceYield(state,state.version,body.action_id,{
    version:checkpoint.version,commit_sha:checkpoint.commit_sha,
    ciphertext_sha256:checkpoint.ciphertext_sha256,
  },{
    verified:true,repository:REPOSITORY,
    workflow_path:run.path,workflow_name:run.name,role:body.role,
    agent_id:body.agent_id,issue:body.issue,run_id:run.id,
    attempt:run.run_attempt,action_id:body.action_id,input_sha:body.input_sha,
  });
}
