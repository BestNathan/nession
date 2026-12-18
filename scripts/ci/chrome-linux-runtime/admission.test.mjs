import assert from 'node:assert/strict';
import test from 'node:test';
import { admitExtensionSource } from './admission.mjs';

const repository = 'BestNathan/nession';
const candidate = 'e06a343c2997d0b02a1497b92195042ba5de8a93';
const policy = 'a'.repeat(40);
const input = { policy, candidate, actor:'BestNathan', triggeringActor:'BestNathan', repository,
  event:'workflow_dispatch', ref:'refs/heads/main', run:32, attempt:1 };
const repo = { full_name: repository };
const run = { id:32, run_attempt:1, repository:repo, head_repository:repo, actor:{login:'BestNathan'},
  triggering_actor:{login:'BestNathan'}, event:'workflow_dispatch', path:'.github/workflows/ci-quality.yml',
  head_branch:'main', head_sha:policy, display_title:'Chrome Linux extension ' + candidate, status:'in_progress' };
const pr = { number:5497, state:'open', base:{ref:'main',repo}, head:{repo,sha:candidate} };
const main = { protected:true, commit:{sha:policy} };

function reader({ mainResult=main, prResult=pr, runResult=run, inventory={total_count:1,workflow_runs:[run]} }={}) {
  return {async getJson(path) {
    if (path.endsWith('/branches/main')) return mainResult;
    if (path.endsWith('/pulls/5497')) return prResult;
    if (path.endsWith('/actions/runs/32')) return runResult;
    assert.match(path,/\/actions\/workflows\/ci-quality\.yml\/runs\?/);
    return inventory;
  }};
}

test('admits the owner bound to protected policy, exact open product SHA, fresh run and attempt', async () => {
  assert.deepEqual(await admitExtensionSource(input,reader()),
    {repository,pull:5497,candidate,policy,run:32,attempt:1});
});

test('rejects mismatched dispatcher and protected identity', async () => {
  for (const mismatch of [{candidate:'b'.repeat(40)},{actor:'other'},{triggeringActor:'other'},
    {repository:'else/repo'},{ref:'refs/heads/branch'},{event:'pull_request'},{attempt:2}]) {
    await assert.rejects(admitExtensionSource({...input,...mismatch},reader()));
  }
  for (const bad of [{mainResult:{...main,protected:false}},
    {mainResult:{...main,commit:{sha:'b'.repeat(40)}}},
    {prResult:{...pr,head:{...pr.head,sha:'b'.repeat(40)}}},
    {prResult:{...pr,state:'closed'}},
    {prResult:{...pr,head:{...pr.head,repo:{full_name:'foreign/repo'}}}},
    {runResult:{...run,actor:{login:'other'}}},
    {runResult:{...run,triggering_actor:{login:'other'}}},
    {runResult:{...run,run_attempt:2}},
    {runResult:{...run,head_sha:'b'.repeat(40)}},
    {runResult:{...run,path:'.github/workflows/foreign.yml'}}]) {
    await assert.rejects(admitExtensionSource(input,reader(bad)));
  }
});

test('rejects another active or successful exact-candidate run and incomplete inventory', async () => {
  await assert.rejects(admitExtensionSource(input,reader({inventory:{
    total_count:2,workflow_runs:[run,{...run,id:33}],
  }})));
  await assert.rejects(admitExtensionSource(input,reader({inventory:{total_count:101,workflow_runs:[]}})));
});

test('explicit admission confirms queued -> in_progress via fresh read and rejects persistent queued', async () => {
  const sleeps = [];
  const result = await admitExtensionSource(input, reader({runResult:{...run,status:'queued'}}), {
    readRun: async () => run,
    maxStatusAttempts: 3,
    retryDelayMs: 5,
    sleep: async ms => { sleeps.push(ms); },
  });
  assert.deepEqual(result, {repository,pull:5497,candidate,policy,run:32,attempt:1});
  assert.deepEqual(sleeps, [5]);

  await assert.rejects(admitExtensionSource(input, reader({runResult:{...run,status:'queued'}}), {
    readRun: async () => ({...run,status:'queued'}),
    maxStatusAttempts: 2,
    retryDelayMs: 5,
    sleep: async () => {},
  }));
});
