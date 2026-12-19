import assert from 'node:assert/strict';
import test from 'node:test';
import { authenticateOrdinarySource, verifyOrdinaryNativePlan } from './ordinary-admission.mjs';
import { contract } from '../../evidence/chrome-native-contract.mjs';

const policy = 'a'.repeat(40), head = 'b'.repeat(40), base = 'c'.repeat(40), digest = 'd'.repeat(64);
const expected = {event:'pull_request',runId:'17',attempt:'1',base,head,policySha:policy,digest};
const job = {kind:'gate',id:contract.gate,ids:[contract.gate],requires:['linux','native-chrome-linux'],runsOn:'ubuntu-24.04'};
const report = {schemaVersion:1,enforcement:'atomic',repo:contract.repository,event:'pull_request',
  runId:'17',attempt:'1',base,head,policySha:policy,reportDigest:digest,selectedIds:[contract.gate],matrix:{include:[job]}};

test('the ordinary native matrix must match protected reconstruction', () => {
  assert.deepEqual(verifyOrdinaryNativePlan(report,expected,()=>report),job);
  for (const changed of [
    {...report,head:'e'.repeat(40)}, {...report,policySha:'e'.repeat(40)}, {...report,reportDigest:'e'.repeat(64)},
    {...report,selectedIds:[]}, {...report,matrix:{include:[{...job,runsOn:'ubuntu-latest'}]}},
    {...report,matrix:{include:[{...job,kind:'group'}]}}, {...report,matrix:{include:[job,job]}},
    {...report,matrix:{include:[{...job,requires:['linux']}]}},
  ]) {
    assert.throws(()=>verifyOrdinaryNativePlan(changed,expected,()=>report));
    assert.throws(()=>verifyOrdinaryNativePlan(changed,expected,()=>changed));
  }
});

const repository = {full_name:contract.repository};
const run = {id:17,run_attempt:1,repository,head_repository:repository,event:'pull_request',head_sha:head,
  status:'in_progress',path:'.github/workflows/ci-quality.yml',pull_requests:[{head:{sha:head},base:{ref:'main',sha:base}}]};
const scope = {id:18,name:'scope',run_id:17,run_attempt:1,head_sha:head,status:'completed',conclusion:'success',
  started_at:'2026-12-01T12:00:00Z',completed_at:'2026-12-01T12:01:00Z',steps:[
  'Bind protected Quality policy ['+policy+']','Plan exact-source Quality Gates and producers',
  'Preserve exact-source Quality plan ['+digest+']','Assert single live Quality pipeline',
].map(name=>({name,status:'completed',conclusion:'success'}))};

function reader(overrides={}) {
  const oid=n=>n.toString(16).padStart(40,'0');
  const directory=(path,n)=>({path,sha:oid(n),type:'tree',mode:'040000'});
  const file=(path,n)=>({path,sha:oid(n),type:'blob',mode:'100644'});
  const objects=new Map([
    [policy,[directory('.github',1),directory('gates',2)]],
    [head,[directory('.github',overrides.changedWorkflow?5:1),directory('gates',2)]],
    [base,[directory('.github',1),directory('gates',2)]],
    [oid(1),[directory('workflows',3)]], [oid(2),[directory('lib',4),file('run',11)]],
    [oid(3),[file('ci-quality.yml',12)]], [oid(4),[file('common.sh',13)]],
    [oid(5),[directory('workflows',6)]], [oid(6),[file('ci-quality.yml',14)]],
  ]);
  return {async getJson(endpoint) {
    if (endpoint.endsWith('/branches/main')) return {protected:overrides.protected??true};
    if (endpoint.includes('/git/trees/')) return {truncated:false,tree:objects.get(endpoint.split('/').at(-1))};
    if (endpoint.includes('/compare/')) return {merge_base_commit:{sha:overrides.ancestor??policy}};
    if (endpoint.endsWith('/actions/runs/17')) return overrides.run??run;
    if (endpoint.includes('/attempts/1/jobs?')) return {total_count:1,jobs:[overrides.priorScope??overrides.scope??scope]};
    if (endpoint.includes('/jobs?')) return {total_count:1,jobs:[overrides.scope??scope]};
    throw Error('unexpected endpoint '+endpoint);
  }};
}

test('the ordinary source must come from an authenticated protected run and successful scope', async () => {
  assert.deepEqual(await authenticateOrdinarySource(expected,reader(),()=>base),run);
  for (const overrides of [{protected:false},{ancestor:head},{changedWorkflow:true},{run:{...run,head_repository:{full_name:'foreign/repo'}}},
    {run:{...run,head_sha:policy}},{run:{...run,event:'workflow_dispatch'}},{run:{...run,pull_requests:[]}},
    {scope:{...scope,steps:scope.steps.slice(0,2)}},{scope:{...scope,conclusion:'failure'}}]) {
    await assert.rejects(authenticateOrdinarySource(expected,reader(overrides),()=>base));
  }
  await assert.rejects(authenticateOrdinarySource(expected,reader(),()=>head));
});

test('ordinary admission waits boundedly for queued -> in_progress propagation using fresh reads and still rejects persistent queued or completed runs', async () => {
  const sleeps = [];
  const sleep = async ms => { sleeps.push(ms); };
  const freshResponses = [{...run,status:'queued'}, run];
  let freshCalls = 0;
  const admitted = await authenticateOrdinarySource(
    expected,
    reader({run:{...run,status:'queued'}}),
    ()=>base,
    {
      readRun: async () => freshResponses[freshCalls++],
      maxStatusAttempts: 4,
      retryDelayMs: 5,
      sleep,
    },
  );
  assert.deepEqual(admitted, run);
  assert.equal(freshCalls, 2);
  assert.deepEqual(sleeps, [5, 5]);

  const persistentSleeps = [];
  await assert.rejects(authenticateOrdinarySource(
    expected,
    reader({run:{...run,status:'queued'}}),
    ()=>base,
    {
      readRun: async () => ({...run,status:'queued'}),
      maxStatusAttempts: 3,
      retryDelayMs: 5,
      sleep: async ms => { persistentSleeps.push(ms); },
    },
  ), /'queued'.*'in_progress'|ERR_ASSERTION/);
  assert.deepEqual(persistentSleeps, [5, 5]);

  const completedSleeps = [];
  await assert.rejects(authenticateOrdinarySource(
    expected,
    reader({run:{...run,status:'completed'}}),
    ()=>base,
    {
      readRun: async () => { throw Error('must not retry completed run'); },
      maxStatusAttempts: 3,
      retryDelayMs: 5,
      sleep: async ms => { completedSleeps.push(ms); },
    },
  ));
  assert.deepEqual(completedSleeps, []);
});

test('ordinary native admission authenticates failed-jobs rerun with cloned prior scope and rejects tampered planAttempt (#5529)', async () => {
  const rerunExpected = {...expected, attempt:'2', planAttempt:'1'};
  const rerunRun = {...run, run_attempt:2};
  const clonedScope = {...scope, id:28, run_attempt:2};
  assert.deepEqual(verifyOrdinaryNativePlan(report, rerunExpected, () => report), job);
  assert.deepEqual(
    await authenticateOrdinarySource(rerunExpected, reader({run:rerunRun, scope:clonedScope, priorScope:scope}), () => base),
    rerunRun,
  );
  // Negative: future planAttempt > attempt fails closed.
  assert.throws(() => verifyOrdinaryNativePlan(report, {...expected, attempt:'1', planAttempt:'2'}, () => report));
  await assert.rejects(
    authenticateOrdinarySource({...expected, attempt:'1', planAttempt:'2'}, reader(), () => base),
    /plan attempt exceeds run attempt/);
  // Negative: priorScope timestamp mismatch fails closed.
  await assert.rejects(
    authenticateOrdinarySource(
      rerunExpected,
      reader({run:rerunRun, scope:clonedScope, priorScope:{...scope, started_at:'2026-12-01T11:00:00Z'}}),
      () => base,
    ),
    /cloned scope started_at does not match/);
});
