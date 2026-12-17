#!/usr/bin/env node
// Disposable real bare Git remote: immutable write-ahead intent must commit
// before a Publisher has any permission to create a GitHub branch or PR.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {createHash} from 'node:crypto';
import {execFileSync} from 'node:child_process';
import {classifyRunStorePath} from '../../../run-store-integrity.mjs';
import {planControlledPublisherIntent,validateControlledPublisherIntent,
  commitControlledPublisherIntent,commitQwenPublisherIntent,
  CONTROLLED_PUBLISHER_INTENT_PATH,CONTROLLED_PUBLISHER_BRANCH} from './store-intent.mjs';
import {writeIssueWorkflowState} from '../orchestration/state-store.mjs';

const root=fs.mkdtempSync(path.join(os.tmpdir(),'nession-publisher-store-test-'));
const bare=path.join(root,'bare.git'),work=path.join(root,'local');
function git(...args){
  return execFileSync('git',args,{encoding:'utf8',cwd:root,timeout:45000,
    stdio:['ignore','pipe','pipe']}).trim();
}
const args={
  target_main_sha:'a'.repeat(40),patch_sha256:'b'.repeat(64),
  issuer_run_id:50001,
};
try{
  const intent=planControlledPublisherIntent(args);
  assert.equal(validateControlledPublisherIntent(intent),intent);
  assert.equal(Object.keys(intent).length,20);
  assert.equal(intent.kind,'trusted_publisher_write_ahead_intent');
  assert.equal(intent.publication,'not_yet_attested');
  assert.equal(intent.branch,CONTROLLED_PUBLISHER_BRANCH);
  assert.equal(classifyRunStorePath('agent-store',
    CONTROLLED_PUBLISHER_INTENT_PATH),'immutable');
  assert.deepEqual(planControlledPublisherIntent(args),intent);
  for(const patch of [
    {kind:'forged'},{issue:1664},{action_id:'f'.repeat(64)},
    {worker_run_id:4},{worker_run_attempt:2},
    {checkpoint_version:4},{checkpoint_commit_sha:'f'.repeat(40)},
    {checkpoint_ciphertext_sha256:'f'.repeat(64)},
    {source_claim_artifact_id:0},{source_result_artifact_id:7},
    {source_ingest_run_id:123},{branch:'agent/untrusted'},
    {publication:'published'},{publisher_issuer_run_id:0},
    {unexpected:'writer'}, {schema_version:2},
  ])assert.throws(()=>validateControlledPublisherIntent({...intent,...patch}),
    /untrusted/);
  for(const patch of [
    {target_main_sha:'main'},{patch_sha256:'bad'},
    {issuer_run_id:0},{issuer_run_id:-1},
  ])assert.throws(()=>planControlledPublisherIntent({...args,...patch}),
    /invalid authenticated publisher request/);
  git('init','--bare','-q',bare);
  git('clone','-q',bare,work);
  git('-C',work,'config','user.name','Trusted Publisher Test');
  git('-C',work,'config','user.email','publisher@example.invalid');
  git('-C',work,'checkout','-qb','agent-store');
  const fixtures=path.join('scripts','lib','agent','publisher','fixtures');
  const prefix=path.join(work,'workflows','issues','1997');
  fs.mkdirSync(path.join(prefix,'states'),{recursive:true});
  fs.copyFileSync(path.join(fixtures,'1997-v16-state.json'),
    path.join(prefix,'states','00000016.json'));
  fs.copyFileSync(path.join(fixtures,'1997-v16-head.json'),
    path.join(prefix,'head.json'));
  git('-C',work,'add','-A');
  git('-C',work,'commit','-qm','original authenticated #1997 v16 metadata');
  git('-C',work,'push','-q','origin','agent-store');
  const before=git('--git-dir',bare,'rev-parse','refs/heads/agent-store');
  const result=commitControlledPublisherIntent({remote:bare,...args});
  assert.equal(result.status,'committed');
  assert.equal(result.may_publish,true);
  assert.equal(result.path,CONTROLLED_PUBLISHER_INTENT_PATH);
  assert.deepEqual(result.record,intent);
  assert.match(result.store_commit_sha,/^[a-f0-9]{40}$/);
  assert.notEqual(result.store_commit_sha,before);
  assert.equal(git('--git-dir',bare,'rev-parse','refs/heads/agent-store'),
    result.store_commit_sha);
  const after=path.join(root,'checked');
  git('clone','-q','--single-branch','--branch','agent-store',bare,after);
  const actual=JSON.parse(fs.readFileSync(
    path.join(after,CONTROLLED_PUBLISHER_INTENT_PATH),'utf8'));
  assert.deepEqual(actual,intent);
  assert.equal(git('-C',after,'show',result.store_commit_sha+':'+
    CONTROLLED_PUBLISHER_INTENT_PATH).length>0,true);
  const replay=commitControlledPublisherIntent({remote:bare,...args});
  assert.equal(replay.status,'reconcile');
  assert.equal(replay.may_publish,false);
  assert.equal(replay.store_commit_sha,result.store_commit_sha);
  assert.deepEqual(replay.record,intent);
  for(const patch of [
    {target_main_sha:'c'.repeat(40)},
    {patch_sha256:'d'.repeat(64)},
    {issuer_run_id:50002},
  ])assert.throws(()=>commitControlledPublisherIntent({
    remote:bare,...args,...patch,
  }),/conflicting immutable publish replay/);
  assert.equal(git('--git-dir',bare,'rev-parse','refs/heads/agent-store'),
    result.store_commit_sha,'conflicting replays must never mutate Store');
  assert.throws(()=>commitControlledPublisherIntent({
    remote:'not-a-valid store repo',...args,
  }),/invalid scoped authenticated Store remote/);
  // #4482: V2 schema_version:2 Store state must satisfy confirmQwenSourceInStore
  // and fail closed when action/run/sha do not match.
  const v2Issue=4482,v2Action='a'.repeat(64),v2Sha='a'.repeat(40),v2Hash='b'.repeat(64);
  const v2State={
    schema_version:2,issue:v2Issue,version:1,phase:'authorized',substate:'idle',
    thread:{id:'c'.repeat(64),attempt:1,base_sha:v2Sha,head_sha:null,merged_sha:null,
      fencing_generation:1,checkpoint:null},
    assignments:{developer:'dev-qwen-01',reviewer:'review-qwen-01',acceptor:'accept-qwen-01'},
    pr:null,ci:null,review:null,feedback:null,
    budgets:{infrastructure_retries:0,model_retries:0,repair_rounds:0},
    transitions:[],
    outbox:[{id:v2Action,role:'developer',action:'implement',sha:v2Sha,
      evidence_generation:null,agent_id:'dev-qwen-01',feedback_sha256:null,
      resume:false,status:'dispatched',attempts:1,
      run:{id:7001,attempt:1,verified:true},receipt:null,predecessor:null,created_version:1}],
    blocker:null,cancellation:null,migration:null,
    start:{authority_run_id:7000,authorized_at:1700000000000},wake:null,updated_at:1700000001000,
  };
  const v2Work=path.join(root,'v2-work');
  git('clone','-q','--single-branch','--branch','agent-store',bare,v2Work);
  git('-C',v2Work,'config','user.name','Trusted Publisher Test');
  git('-C',v2Work,'config','user.email','publisher@example.invalid');
  writeIssueWorkflowState(v2Work,v2State,0);
  const cpRel='roles/developer/dev-qwen-01/issues/'+v2Issue+'/checkpoints/00000001.json';
  const runRel='roles/developer/dev-qwen-01/issues/'+v2Issue+'/runs/7001-1.json';
  fs.mkdirSync(path.dirname(path.join(v2Work,cpRel)),{recursive:true});
  fs.mkdirSync(path.dirname(path.join(v2Work,runRel)),{recursive:true});
  fs.writeFileSync(path.join(v2Work,cpRel),JSON.stringify({
    version:1,ciphertext_sha256:v2Hash,metadata:{provider:'claude-code',source_sha:v2Sha},
  })+'\n');
  fs.writeFileSync(path.join(v2Work,runRel),JSON.stringify({
    source_sha:v2Sha,workflow_sha:v2Sha,version:1,ciphertext_sha256:v2Hash,checkpoint_path:cpRel,
  })+'\n');
  git('-C',v2Work,'add','-A');
  git('-C',v2Work,'commit','-qm','seed V2 issue state and checkpoint');
  const cpCommit=git('-C',v2Work,'rev-parse','HEAD');
  git('-C',v2Work,'push','-q','origin','agent-store');
  const v2Patch='diff --git a/docs/a.md b/docs/a.md\n';
  const v2PatchHash=createHash('sha256').update(v2Patch).digest('hex');
  const v2Preflight={patch:v2Patch,evidence:{
    schema_version:1,kind:'trusted_qwen_publisher_preflight_only',
    status:'preflight_only',agent_id:'dev-qwen-01',
    repository:'BestNathan/nession',issue:v2Issue,action_id:v2Action,
    worker_run_id:7001,worker_run_attempt:1,worker_sha:v2Sha,source_sha:v2Sha,worker_source_sha:v2Sha,
    checkpoint_version:1,checkpoint_commit_sha:cpCommit,ciphertext_sha256:v2Hash,
    patch_sha256:v2PatchHash,file_manifest:[{
      path:'docs/architecture/agent-workflow-durability.md',
      old_sha256:v2Hash,new_sha256:v2Hash,old_bytes:10,new_bytes:12,
    }],
  }};
  const v2Res=commitQwenPublisherIntent({remote:bare,preflight:v2Preflight,
    target_main_sha:v2Sha,publisher_run_id:8001});
  assert.equal(v2Res.status,'committed');
  assert.equal(v2Res.may_publish,true);
  assert.throws(()=>commitQwenPublisherIntent({remote:bare,
    preflight:{...v2Preflight,evidence:{...v2Preflight.evidence,worker_run_id:7002}},
    target_main_sha:v2Sha,publisher_run_id:8002}),
    /Qwen Publisher missing exact authenticated Store Outbox/);
  console.log('Trusted Publisher CAS: real immutable orphan Git write-ahead, one allowed publication, readback, at-most-once reconcile, wrong SHA/Run/issuer replay denial passed; no GitHub PR or model invocation');
}finally{fs.rmSync(root,{recursive:true,force:true});}
