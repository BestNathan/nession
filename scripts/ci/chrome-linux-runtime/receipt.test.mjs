import assert from 'node:assert/strict';
import test from 'node:test';
import { contract } from '../../evidence/chrome-native-contract.mjs';
import { parseExtensionReceipt, parseOrdinaryExtensionReceipt } from '../../evidence/chrome-native-receipt.mjs';

const candidate = contract.candidate_sha;
const policy = 'a'.repeat(40);
const planDigest = 'c'.repeat(64);
const repo = {full_name:contract.repository};
const run = {id:45,run_attempt:1,head_sha:policy,head_branch:'main',event:'workflow_dispatch',
  repository:repo,head_repository:repo,path:'.github/workflows/' + contract.workflow,
  display_title:'Chrome Linux extension ' + candidate,actor:{login:contract.owner},
  triggering_actor:{login:contract.owner},status:'completed',conclusion:'success'};
const step = 'Execute Gate ' + contract.gate;
const job = {id:46,run_id:45,run_attempt:1,head_sha:policy,name:'Gate ' + contract.gate + ' ['+planDigest+']',
  status:'completed',conclusion:'success',steps:[{name:step,status:'completed',conclusion:'success',
    started_at:'2026-12-18T02:00:00Z',completed_at:'2026-12-18T02:01:00Z'}]};
const profile = (browser,renderer,host) => ({browser_pid:browser,browser_start:1,renderer_pid:renderer,
  renderer_start:2,native_host_pid:host,native_host_start:3,browser_pid_depth:1,renderer_pid_depth:3,
  browser_filters:0,renderer_filters:1,seccomp:2,no_new_privs:1,
  browser_cap_eff:0,renderer_cap_eff:0,native_host_cap_eff:0,browser_no_new_privs:1,native_host_no_new_privs:1});
const marker = {candidate,policy,plan_digest:planDigest,run:45,attempt:1,os:'linux',arch:'x86_64',kernel:'7.0.0-test',
  browser_sha256:contract.browser_sha256,log_sha256:'a'.repeat(64),uid_log_sha256:'b'.repeat(64),
  extension_fixture_executed:1,uid_fixture_executed:1,teardown:true,
  observation:{agent_pid:10,agent_start:1,agent_cap_eff:0,agent_no_new_privs:1,fixture_uid:1000,profiles:[profile(20,21,22),profile(30,31,32)]}};
const log = value => '2026-12-18T02:00:30Z NESSION_CHROME_EXTENSION_V1 ' + JSON.stringify(value);

test('binds the actual observation and both fixtures to exact trusted run and completed Gate', () => {
  assert.equal(parseExtensionReceipt(log(marker),run,job,candidate,planDigest)?.job_id,46);
  const live={...run,status:'in_progress',conclusion:null};
  assert.equal(parseExtensionReceipt(log(marker),live,job,candidate,planDigest),null);
  assert.equal(parseExtensionReceipt(log(marker),live,job,candidate,planDigest,{live:true})?.job_id,46);
});

test('rejects foreign source, actor, attempt, duplicate or generic green receipts', () => {
  for (const badRun of [{...run,triggering_actor:{login:'other'}},{...run,head_sha:'b'.repeat(40)},
    {...run,run_attempt:2},{...run,event:'pull_request'}]) {
    assert.equal(parseExtensionReceipt(log(marker),badRun,job,candidate,planDigest),null);
  }
  assert.equal(parseExtensionReceipt(log(marker),run,{...job,steps:[]},candidate,planDigest),null);
  assert.equal(parseExtensionReceipt(log(marker),run,job,'d'.repeat(40),planDigest),null);
  assert.equal(parseExtensionReceipt(log(marker)+'\n'+log(marker),run,job,candidate,planDigest),null);
  assert.equal(parseExtensionReceipt('Quality passed',run,job,candidate,planDigest),null);
  assert.equal(parseExtensionReceipt(log(marker).replace('02:00:30','01:59:30'),run,job,candidate,planDigest),null);
  assert.equal(parseExtensionReceipt(log(marker).replace('02:00:30','02:01:30'),run,job,candidate,planDigest),null);
});

test('rejects incomplete sandbox, reused process identity and missing extension/UID/teardown execution', () => {
  for (const bad of [{extension_fixture_executed:0},{uid_fixture_executed:0},{teardown:false},{plan_digest:'d'.repeat(64)},
    {browser_sha256:'c'.repeat(64)},{observation:{...marker.observation,fixture_uid:0}},
    {observation:{...marker.observation,agent_cap_eff:1}},{observation:{...marker.observation,profiles:[marker.observation.profiles[0]]}},
    {observation:{...marker.observation,profiles:[profile(20,21,22),profile(30,21,32)]}},
    {observation:{...marker.observation,profiles:[{...profile(20,21,22),renderer_pid_depth:1},profile(30,31,32)]}}]) {
    assert.equal(parseExtensionReceipt(log({...marker,...bad}),run,job,candidate,planDigest),null);
  }
});


test('ordinary exact-head extension receipts bind the sealed policy and reject managed-only proof', () => {
  const successor='e'.repeat(40);
  const ordinaryRun={...run,event:'pull_request',head_sha:successor,run_attempt:2};
  const ordinaryJob={...job,head_sha:successor,run_attempt:2};
  const ordinaryMarker={...marker,candidate:successor,attempt:2};
  const read=(value,actualPolicy=policy)=>parseOrdinaryExtensionReceipt(value,ordinaryRun,ordinaryJob,successor,actualPolicy,planDigest);
  assert.equal(read(log(ordinaryMarker))?.candidate,successor);
  assert.equal(read(log(marker)),null);
  assert.equal(read(log(ordinaryMarker),'f'.repeat(40)),null);
  assert.equal(read(log(ordinaryMarker).replace('NESSION_CHROME_EXTENSION_V1','NESSION_CHROME_MANAGED_V1')),null);
  assert.equal(read(log({...ordinaryMarker,uid_fixture_executed:0})),null);
});
