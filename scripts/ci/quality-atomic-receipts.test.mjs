import assert from 'node:assert/strict';
import test from 'node:test';
import { digest } from '../../gates/lib/impact.mjs';
import { mergedQualityPreflight } from '../evidence/providers/ci-actions.mjs';
import { readAttemptJobs } from '../evidence/reader.mjs';
import { authenticatePolicy, observedAtomicGateJobs, observedSealedQualityPlan, readQualityAttemptJobs, readQualifiedQualityAttemptJobs } from '../evidence/quality-attempt.mjs';
import { automaticWorkflowReceipt } from '../evidence/quality-preflight.mjs';
import { readProtectedPreflightReplay } from '../evidence/quality-preflight-replay.mjs';
import { resolveAttemptArtifact, resolvePlanArtifact } from './quality-impact-receipts.mjs';
import { readLiveAttempt, readQualityJobInventory, verifyCompletedAttempt, verifyInlineEvidence, verifyLiveMatrix, verifyMatrix, verifyReusedScope } from './quality-atomic-receipts.mjs';

const id = text => text.repeat(40);
const identity = {
  repo: 'nession/fixture', event: 'pull_request', base: id('1'), head: id('2'),
  policySha: id('3'), runId: '100', attempt: '2',
};

function fixture(ids = ['alpha', 'beta']) {
  const nested = {repo:identity.repo,base:identity.base,head:identity.head,selectedIds:ids};
  const report = {schemaVersion:1,enforcement:'atomic',...identity,selectedIds:ids,
    baseline:{...nested,policySha:identity.policySha}, candidate:{...nested,policySha:identity.head},
    comparison:{blockers:[],changes:[]},matrix:{include:ids.map(id=>({kind:'gate',ids:[id],id,runsOn:'ubuntu-24.04'}))},
    inline:[{id:'web-aggregate',job:'web-check',steps:['Enforce results'],decision:'required'}]};
  const reportDigest = digest(report);
  const run = { id: 100, run_attempt: 2, head_sha: report.head, repository: {full_name: report.repo},
    path: '.github/workflows/ci-quality.yml', event: report.event, status: 'in_progress' };
  function job(name, ordinal, steps) {
    return { id: ordinal, name, run_id: 100, run_attempt: 2, head_sha: report.head, status: 'completed',
      conclusion: 'success', labels:['ubuntu-24.04'], started_at: '2026-12-01T12:00:00Z', completed_at: '2026-12-01T12:02:00Z',
      steps:steps.map((name,i) => ({name, number:i+1, status:'completed', conclusion:'success',
        started_at:'2026-12-01T12:00:01Z',completed_at:'2026-12-01T12:01:01Z'})) };
  }
  const jobs = [job('scope', 10, ['Plan exact-source Quality Gates and producers',`Preserve exact-source Quality plan [${reportDigest}]`])];
  for (const [i, gate] of ids.entries()) {
    jobs.push(job(`Gate ${gate} [${reportDigest}]`, i+11, ['Verify required execution capabilities', 'Execute Gate '+gate]));
  }
  jobs.push(job('atomic-receipts',999,['Authenticate planned Gate jobs']), job('web-check',1000,['Enforce results']));
  return {report:{...report, reportDigest}, expected:{...identity, reportDigest}, run, jobs};
}

test('automatic workflow readback requires the sealed exact-source protected preflight and verdict', async () => {
  const {expected,run,jobs:examples}=fixture();
  const control=expected.base;
  const merge=id('4');
  const repository=run.repository;
  const workflowPath='.github/workflows/release-staging-convergence.yml';
  const reusablePath=expected.repo+'/.github/workflows/ci-quality-policy-preflight.yml';
  const pr={number:30,state:'closed',merged_at:'2026-12-01T12:03:00Z',merge_commit_sha:merge,
    head:{sha:expected.head,ref:'fix/fixture',repo:repository},base:{sha:control,ref:'main',repo:repository}};
  Object.assign(run,{event:'pull_request_target',path:workflowPath,workflow_id:44,
    head_repository:repository,head_branch:pr.head.ref,status:'completed',conclusion:'success',
    pull_requests:[pr],referenced_workflows:[{path:reusablePath+'@'+control,ref:'refs/heads/main',sha:control}]});
  const status={context:'nession/convergence-qualification',state:'success',
    description:'Independent Quality workflow preflight passed',
    target_url:'https://github.com/'+expected.repo+'/actions/runs/100'};
  function job(name,steps,index) {
    return {...examples[index],name,steps:steps.map(step=>({...examples[index].steps[0],name:step}))};
  }
  const proof={schemaVersion:1,kind:'quality-planner-qualification',repository:expected.repo,runId:'100',attempt:'2',
    control,active:control,base:expected.base,candidate:expected.head,source:expected.head,workloadRequested:true,
    selected:1,selectedIds:['alpha'],inline:[],
    matrix:{include:[{kind:'gate',id:'alpha',ids:['alpha'],runsOn:'ubuntu-24.04'}]}};
  const jobs=[
    job('finish_quality_preflight',['Publish the independent Quality preflight verdict'],0),
    job('quality_preflight / automatic_result',['Require the complete protected preflight'],1),
    job('quality_preflight / inspect',['Authenticate observed planner outputs','Preserve authenticated planner exercise'],2),
    job('quality_preflight / Qualify Gate alpha ['+digest(proof)+']',
      ['Verify source and protected runner','Execute planned Gates'],3),
  ];
  const artifact={id:2,name:'quality-planner-qualification-100-2',expired:false,size_in_bytes:10,
    workflow_run:{id:100,head_sha:expected.head},created_at:'2026-12-01T12:01:00Z',digest:'sha256:'+'a'.repeat(64)};
  const reads={
    ['commits/'+expected.head+'/statuses?per_page=100']:[status],
    'actions/runs/100':run,
    'actions/runs/100/attempts/2':run,
    'actions/workflows/release-staging-convergence.yml':{id:44,path:workflowPath},
    'branches/main':{protected:true},
    'actions/runs/100/attempts/2/jobs?per_page=100':{total_count:jobs.length,jobs},
    'actions/runs/100/artifacts?per_page=100':{total_count:1,artifacts:[artifact]},
    ['compare/'+control+'...main?per_page=1']:{merge_base_commit:{sha:control}},
    ['compare/'+merge+'...main?per_page=1']:{merge_base_commit:{sha:merge}},
    ['git/commits/'+merge]:{sha:merge,parents:[{sha:control},{sha:expected.head}]},
  };
  const read=route=>{assert.ok(Object.hasOwn(reads,route),route);return reads[route];};
  const archive=record=>()=>({...record,qualificationDigest:digest(record)});
  const receipt=await automaticWorkflowReceipt(expected,pr,read,archive(proof));
  assert.deepEqual(receipt.executedIds,['alpha']);
  assert.equal(receipt.artifactDigest,artifact.digest);
  await assert.rejects(automaticWorkflowReceipt({...expected,preflightRun:'101'},pr,read,archive(proof)),
    /reviewed historical preflight run/);
  const query={stage:'post-merge',target_sha:merge,repository:expected.repo};
  const reader={getJson:route=>read(route.slice(('/repos/'+expected.repo+'/').length))};
  const merged=await mergedQualityPreflight(query,reader,pr,archive(proof));
  assert.equal(merged.relation.kind,'associated_pr_head');
  assert.equal(merged.subject.sha,expected.head);
  assert.deepEqual(merged.payload.executed_gate_ids,['alpha']);
  const target=id('5');
  const replayCompare='compare/'+target+'...'+control+'?per_page=1';
  reads[replayCompare]={merge_base_commit:{sha:target}};
  reads['pulls/'+pr.number]=pr;
  const replay={repository:expected.repo,sha:target,get:reader.getJson,binding:{observation:{
    prNumber:pr.number,head:expected.head,control,run:100,attempt:2,digest:digest(proof),
  }}};
  assert.deepEqual((await readProtectedPreflightReplay(replay,archive(proof))).executedIds,['alpha']);
  replay.binding.observation.attempt=1;
  await assert.rejects(readProtectedPreflightReplay(replay,archive(proof)));

  // #5370: New contract-only preflight receipts (workloadRequested: false)
  // authenticate without requiring retired duplicate Qualify Gate workload jobs,
  // while still failing closed on forged digests or stale head SHAs.
  const contractProof={...proof,workloadRequested:false};
  const contractJobs=jobs.slice(0,3);
  const contractReads={
    ...reads,
    'actions/runs/100/attempts/2/jobs?per_page=100':{total_count:contractJobs.length,jobs:contractJobs},
  };
  const contractRead=route=>{assert.ok(Object.hasOwn(contractReads,route),route);return contractReads[route];};
  const contractReceipt=await automaticWorkflowReceipt(expected,pr,contractRead,archive(contractProof));
  assert.equal(contractReceipt.contractOnly,true);
  assert.deepEqual(contractReceipt.executedIds,[]);
  await assert.rejects(
    automaticWorkflowReceipt(expected,pr,contractRead,()=>({...contractProof,qualificationDigest:'0'.repeat(64)})),
    /unsealed automatic Quality preflight/,
  );
  await assert.rejects(
    automaticWorkflowReceipt(expected,pr,contractRead,archive({...contractProof,source:id('9')})),
    /ERR_ASSERTION/,
  );
  replay.binding.observation.attempt=2;
  reads[replayCompare].merge_base_commit.sha=id('6');
  assert.equal(await readProtectedPreflightReplay(replay,archive(proof)),null);

  assert.equal(await mergedQualityPreflight({...query,target_sha:expected.head},reader,pr,archive(proof)),null);
  await assert.rejects(automaticWorkflowReceipt(expected,pr,read,archive({...proof,source:id('5')})));
  await assert.rejects(automaticWorkflowReceipt(expected,pr,read,archive({...proof,attempt:'1'})));
  await assert.rejects(automaticWorkflowReceipt(expected,pr,read,archive({...proof,active:id('5')})));
  await assert.rejects(automaticWorkflowReceipt(expected,pr,read,()=>({...proof,qualificationDigest:'b'.repeat(64)})),/unsealed/);
  run.referenced_workflows[0].sha=id('5');
  await assert.rejects(automaticWorkflowReceipt(expected,pr,read,archive(proof)));
  run.referenced_workflows[0].sha=control;
  jobs[3].steps[1].conclusion='failure';
  await assert.rejects(automaticWorkflowReceipt(expected,pr,read,archive(proof)),/unsuccessful step/);
  jobs[3].steps[1].conclusion='success';
  jobs[1].conclusion='skipped';
  await assert.rejects(automaticWorkflowReceipt(expected,pr,read,archive(proof)),/unsuccessful job/);
});

test('a live aggregate binds every completed Gate to its trusted plan and attempt', () => {
  const receipt = verifyMatrix(fixture());
  assert.deepEqual(receipt.executedIds, ['alpha', 'beta']);
  assert.equal(receipt.jobs[0].durationSeconds, 120);
  assert.equal(receipt.jobs[0].steps[1].durationSeconds, 60);
  assert.equal(receipt.jobs[0].id, 11);
  const empty = verifyMatrix(fixture([]));
  assert.deepEqual(empty.executedIds, []);
  assert.equal(empty.decision, 'not_applicable');
});

test('missing, duplicate, foreign, extra, skipped and failed Gate jobs cannot satisfy the aggregate', () => {
  const mutations = [
    f => f.jobs.splice(2,1),
    f => f.jobs.push({...f.jobs[1], id:99}),
    f => f.jobs[1].id = f.jobs[2].id,
    f => f.jobs[1].run_attempt = 1,
    f => f.jobs[1].run_id = 99,
    f => f.jobs[1].head_sha = f.report.base,
    f => f.jobs[1].name = f.jobs[1].name.replace('alpha', 'extra'),
    f => f.jobs[1].name = f.jobs[1].name.replace(f.report.reportDigest, 'a'.repeat(64)),
    f => f.jobs[1].conclusion = 'cancelled',
    f => f.jobs[1].conclusion = 'skipped',
    f => f.jobs[1].steps[1].conclusion = 'failure',
    f => f.jobs[1].steps[1].status = 'in_progress',
    f => f.jobs[1].steps.push({...f.jobs[1].steps[1], number:3}),
    f => f.jobs[1].steps.pop(),
    f => f.jobs[0].conclusion = 'skipped',
  ];
  for (const mutate of mutations) {
    const f = fixture();
    mutate(f);
    assert.throws(() => verifyMatrix(f), undefined, String(mutate));
  }
});

test('source-supplied claims cannot replace trusted scope identity or GitHub run metadata', () => {
  for (const change of [
    f => f.report.selectedIds = [],
    f => f.expected.policySha = id('7'),
    f => f.expected.base = id('7'),
    f => f.expected.reportDigest = '8'.repeat(64),
    f => f.run.event = 'push',
    f => f.run.path = '.github/workflows/other.yml',
    f => f.run.repository.full_name = 'outside/fixture',
    f => f.run.head_sha = f.report.base,
    f => f.run.run_attempt = 1,
  ]) {
    const f = fixture();
    change(f);
    assert.throws(() => verifyMatrix(f), undefined, String(change));
  }
});

test('job pagination preserves attempt identity and rejects incomplete or overlapping pages', () => {
  const first = Array.from({length:100}, (_,i) => ({id:i+1}));
  const paged = (tail, total=101) => url => ({
    total_count: total,
    jobs: url === 'jobs?per_page=100' ? first : tail,
  });
  assert.equal(readAttemptJobs(paged([{id:101}]), 'jobs?per_page=100').jobs.length,101);
  assert.throws(() => readAttemptJobs(paged([]), 'jobs?per_page=100'), /incomplete/);
  assert.throws(() => readAttemptJobs(paged([{id:100}]), 'jobs?per_page=100'), /duplicate/);
  assert.throws(() => readAttemptJobs(url => ({total_count:url === 'jobs?per_page=100' ? 101 : 102,
    jobs:url === 'jobs?per_page=100' ? first : [{id:101}]}), 'jobs?per_page=100'));
});

test('completed evidence includes stable aggregate, attempt-bound artifacts and lane observations', () => {
  const f = fixture();
  Object.assign(f.run,{status:'completed',conclusion:'success'});
  const artifact = {id:45,name:'quality-impact-100-2',expired:false,size_in_bytes:12,
    created_at:'2026-12-01T12:01:00Z',digest:'sha256:'+'b'.repeat(64),
    workflow_run:{id:100,head_sha:f.run.head_sha}};
  const artifacts = {total_count:1,artifacts:[artifact]};
  const result = verifyCompletedAttempt({...f,artifacts});
  assert.equal(result.verifierId,999);
  assert.equal(result.artifacts[0].id,45);
  assert.ok(result.lanes.some(j => j.name === 'web-check'));
  assert.throws(() => verifyCompletedAttempt({...f,artifacts:{total_count:0,artifacts:[]}}));
  f.jobs.at(-1).steps[0].conclusion='skipped';
  assert.throws(() => verifyCompletedAttempt({...f,artifacts}));
});

function unifiedFixture() {
  const marker = 'Assert single live Quality pipeline';
  const gates = ['workflow-actionlint', 'controller-dispatch-selftest', 'dispatch-intent-selftest',
    'worker-preflight-selftest', 'controller-request-selftest', 'controller-bug-dispatch-selftest',
    'ws-runtime-baseline', 'instruction-contract', 'workflow-conventions'];
  const nested = {repo:identity.repo,base:identity.base,head:identity.head,selectedIds:gates};
  const inlineSteps = steps => steps;
  const report = {schemaVersion:1,enforcement:'atomic',...identity,event:'push',selectedIds:gates,
    baseline:{...nested,policySha:identity.policySha}, candidate:{...nested,policySha:identity.head},
    comparison:{blockers:[],changes:[]},
    matrix:{include:gates.map(id=>({kind:'gate',ids:[id],id,runsOn:'ubuntu-24.04'}))},
    producerDecisions:[
      {id:'actionlint',decision:'required',mode:'strict',reason:'implicit-input-match',matchedPaths:['.github/workflows/ci-quality.yml'],requires:[]},
      {id:'controller',decision:'required',mode:'strict',reason:'implicit-input-match',matchedPaths:['.github/workflows/ci-quality.yml'],requires:[]},
      {id:'ws_baseline',decision:'required',mode:'strict',reason:'implicit-input-match',matchedPaths:['.github/workflows/ci-quality.yml'],requires:[]},
      {id:'native',decision:'required',mode:'strict',reason:'implicit-input-match',matchedPaths:['.github/workflows/ci-quality.yml'],requires:[]},
      {id:'analytics',decision:'required',mode:'strict',reason:'implicit-input-match',matchedPaths:['.github/workflows/ci-quality.yml'],requires:[]},
      {id:'web_build',decision:'not_applicable',mode:'strict',reason:'strict-no-match',matchedPaths:[],requires:[]},
    ],
    inline:[
      {id:'actionlint',job:'workflow-check',steps:inlineSteps(['Validate changed Actions YAML and expressions with pinned actionlint']),decision:'required'},
      {id:'controller-negative-contracts',job:'workflow-check',steps:inlineSteps(['Validate trusted Controller and Store negative contracts']),decision:'required'},
      {id:'ws-runtime-baseline',job:'rust-check',steps:inlineSteps(['Capture the WS runtime baseline for this exact head']),decision:'required'},
      {id:'native-runtime',job:'native-macos-check',steps:inlineSteps(['Native release-mode runtime fixture']),decision:'required'},
      {id:'analytics-grammars',job:'tooling-check',steps:inlineSteps(['Verify locked native repository analytics grammars']),decision:'required'},
      {id:'analytics-verification',job:'tooling-check',steps:inlineSteps(['Compare real repository revision with independent LOC tools']),decision:'required'},
      {id:'web-aggregate',job:'web-check',steps:inlineSteps(['Enforce applicable Quality results at the stable check name']),decision:'required'},
      {id:'main-web-dist',job:'web-dist',steps:inlineSteps(['Build verified main Web dist']),decision:'not_applicable'},
    ]};
  const reportDigest = digest(report);
  const run = {id:100, run_attempt:2, head_sha:report.head, repository:{full_name:report.repo},
    path:'.github/workflows/ci-quality.yml', event:'push', head_branch:'main',
    status:'completed', conclusion:'success'};
  function job(name, ordinal, steps, conclusion='success') {
    return {id:ordinal, name, run_id:100, run_attempt:2, head_sha:report.head, status:'completed',
      conclusion, labels:['ubuntu-24.04'], started_at:'2026-12-01T12:00:00Z', completed_at:'2026-12-01T12:02:00Z',
      steps:steps.map((step,i)=>({name:step,number:i+1,status:'completed',conclusion,
        started_at:'2026-12-01T12:00:01Z',completed_at:'2026-12-01T12:01:01Z'}))};
  }
  const jobs = [job('scope',10,['Bind protected Quality policy ['+report.policySha+']',
    'Plan exact-source Quality Gates and producers',
    'Preserve exact-source Quality plan ['+reportDigest+']',marker])];
  gates.forEach((gate,i)=>jobs.push(job('Gate '+gate+' ['+reportDigest+']',i+11,
    ['Verify required execution capabilities','Execute Gate '+gate])));
  jobs.push(job('atomic-receipts',999,['Authenticate planned Gate jobs']));
  for (const [name,step] of [['instruction-check','Confirm selected instruction Gate outcomes'],
    ['workflow-check','Confirm selected workflow Gate outcomes'],['rust-check','Confirm selected Rust Gate outcomes'],
    ['tooling-check','Confirm selected tooling Gate outcomes'],['web-tests','Confirm selected Web Gate outcomes']]) {
    jobs.push(job(name,1000+jobs.length,[step]));
  }
  jobs.push(job('web-check',1100,['Enforce applicable Quality results at the stable check name']));
  jobs.push(job('web-dist',1101,[],'skipped'));
  const impact = {id:45,name:'quality-impact-100-2',expired:false,size_in_bytes:12,
    created_at:'2026-12-01T12:00:30Z',digest:'sha256:'+'b'.repeat(64),workflow_run:{id:100,head_sha:report.head}};
  const ws = {id:46,name:'ws-runtime-baseline-'+report.head,expired:false,size_in_bytes:16,
    created_at:'2026-12-01T12:01:30Z',digest:'sha256:'+'c'.repeat(64),workflow_run:{id:100,head_sha:report.head}};
  return {report:{...report,reportDigest}, expected:{...identity,event:'push',reportDigest}, run, jobs,
    artifacts:{total_count:2,artifacts:[impact,ws]}};
}

test('unified receipts map every retired inline executor to planned Gate evidence', () => {
  const reseal = fx => {
    const {reportDigest:old, ...payload} = fx.report;
    fx.report.reportDigest = fx.expected.reportDigest = digest(payload);
    const scope = fx.jobs.find(job => job.name === 'scope');
    const preserve = scope.steps.find(step => step.name.startsWith('Preserve exact-source Quality plan ['));
    preserve.name = 'Preserve exact-source Quality plan [' + fx.report.reportDigest + ']';
    for (const job of fx.jobs.filter(item => item.name.startsWith('Gate '))) {
      job.name = job.name.replace(old, fx.report.reportDigest);
    }
    return fx;
  };
  const f = unifiedFixture();
  const result = verifyCompletedAttempt(f);
  assert.equal(result.decision, 'executed');
  assert.equal(result.artifacts.some(item => item.name === 'ws-runtime-baseline-' + f.report.head), true);
  assert.deepEqual(verifyInlineEvidence(f, f.report.inline.filter(item => item.decision === 'required'))
    .obligations.map(item => item.id),
  ['actionlint','controller-negative-contracts','ws-runtime-baseline','native-runtime','analytics-grammars','analytics-verification','web-aggregate']);
  // Producer implementation-only applicability retires the inline re-execution;
  // a real producer input match does not.
  const explicit = structuredClone(f);
  explicit.report.producerDecisions.find(d => d.id === 'analytics').reason = 'input-match';
  assert.throws(() => verifyCompletedAttempt(reseal(explicit)), /no authenticated Gate execution/);
  // Partial mapped execution is never accepted as retirement.
  const partial = structuredClone(f);
  partial.jobs.splice(partial.jobs.findIndex(job => job.name.includes('controller-dispatch-selftest')), 1);
  partial.report.matrix.include = partial.report.matrix.include.filter(entry => entry.id !== 'controller-dispatch-selftest');
  partial.report.baseline.selectedIds = partial.report.baseline.selectedIds.filter(id => id !== 'controller-dispatch-selftest');
  partial.report.candidate.selectedIds = partial.report.candidate.selectedIds.filter(id => id !== 'controller-dispatch-selftest');
  partial.report.selectedIds = partial.report.selectedIds.filter(id => id !== 'controller-dispatch-selftest');
  assert.throws(() => verifyCompletedAttempt(reseal(partial)), /partially executed inline obligation/);
  // A mapped Gate without its source-bound artifact fails closed.
  const noWs = structuredClone(f);
  noWs.artifacts = {total_count:1,artifacts:[noWs.artifacts.artifacts[0]]};
  assert.throws(() => verifyCompletedAttempt(noWs), /missing\/duplicate artifact/);
  // The retired standalone native executor cannot coexist with the marker.
  const native = structuredClone(f);
  native.jobs.push({...native.jobs[1], id:1300, name:'native-macos-check',
    steps:[{...native.jobs[1].steps[0], name:'Native release-mode runtime fixture'}]});
  assert.throws(() => verifyCompletedAttempt(native), /retired native executor present/);
  // An obsolete inline executor in a compatibility job is rejected as well.
  const inline = structuredClone(f);
  inline.jobs.find(job => job.name === 'workflow-check').steps.push({...inline.jobs[1].steps[0],
    name:'Validate changed Actions YAML and expressions with pinned actionlint'});
  assert.throws(() => verifyCompletedAttempt(inline), /retired inline executor executed/);
  // An unmapped required obligation is never silently accepted.
  const unmapped = structuredClone(f);
  unmapped.report.inline.push({id:'unknown-check',job:'workflow-check',steps:['Other'],decision:'required'});
  assert.throws(() => verifyCompletedAttempt(reseal(unmapped)), /unmapped inline obligation/);
});

test('trusted-main analytics observation is admitted only with its planned Gate receipt', () => {
  const analyticsStep = 'Verify locked native repository analytics grammars';
  const addExecutedAnalyticsGate = fx => {
    const gate = 'repository-analytics-grammar';
    const old = fx.report.reportDigest;
    const ids = [...fx.report.selectedIds, gate];
    fx.report.selectedIds = ids;
    fx.report.baseline = {...fx.report.baseline, selectedIds:[...ids]};
    fx.report.candidate = {...fx.report.candidate, selectedIds:[...ids]};
    fx.report.matrix = {...fx.report.matrix,
      include:[...fx.report.matrix.include, {kind:'gate', ids:[gate], id:gate, runsOn:'ubuntu-24.04'}]};
    const payload = {...fx.report};
    delete payload.reportDigest;
    fx.report.reportDigest = fx.expected.reportDigest = digest(payload);
    const scope = fx.jobs.find(job => job.name === 'scope');
    const preserve = scope.steps.find(step => step.name.startsWith('Preserve exact-source Quality plan ['));
    preserve.name = 'Preserve exact-source Quality plan [' + fx.report.reportDigest + ']';
    for (const job of fx.jobs.filter(item => item.name.startsWith('Gate '))) {
      job.name = job.name.replace(old, fx.report.reportDigest);
    }
    const template = fx.jobs.find(job => job.name.startsWith('Gate '));
    fx.jobs.push({...template, id:1200, name:`Gate ${gate} [${fx.report.reportDigest}]`,
      steps: template.steps.map((step, index) => index === 1 ? {...step, name:'Execute Gate '+gate} : {...step})});
    return fx;
  };
  const withoutGate = unifiedFixture();
  withoutGate.jobs.find(job => job.name === 'tooling-check').steps.push(
    {...withoutGate.jobs[0].steps[0], name:analyticsStep});
  assert.throws(() => verifyCompletedAttempt(withoutGate), /retired inline executor executed/);
  const withGate = addExecutedAnalyticsGate(unifiedFixture());
  withGate.jobs.find(job => job.name === 'tooling-check').steps.push(
    {...withGate.jobs[0].steps[0], name:analyticsStep});
  assert.equal(verifyCompletedAttempt(withGate).decision, 'executed');
  const wrongJob = structuredClone(withGate);
  wrongJob.jobs.find(job => job.name === 'workflow-check').steps.push(
    {...wrongJob.jobs[0].steps[0], name:analyticsStep});
  assert.throws(() => verifyCompletedAttempt(wrongJob), /retired inline executor executed/);
  const verification = structuredClone(withGate);
  verification.jobs.find(job => job.name === 'tooling-check').steps.push(
    {...verification.jobs[0].steps[0], name:'Compare real repository revision with independent LOC tools'});
  assert.throws(() => verifyCompletedAttempt(verification), /retired inline executor executed/);
});

test('inline qualification requires exact-source positive steps even if an unrelated ordinary Gate failed', () => {
  const f = fixture();
  Object.assign(f.run,{status:'completed',conclusion:'failure'});
  f.jobs[1].conclusion='failure';
  f.jobs[0].steps.unshift({...f.jobs[0].steps[0],name:'Bind protected Quality policy ['+f.expected.policySha+']'});
  const artifact = {id:45,name:'quality-impact-100-2',expired:false,size_in_bytes:12,
    created_at:'2026-12-01T12:01:00Z',digest:'sha256:'+'b'.repeat(64),
    workflow_run:{id:100,head_sha:f.run.head_sha}};
  const input = {...f,artifacts:{total_count:1,artifacts:[artifact]}};
  const required = f.report.inline;
  assert.throws(()=>verifyCompletedAttempt(input),/did not succeed/);
  assert.deepEqual(verifyInlineEvidence(input,required).obligations,
    [{id:'web-aggregate',job:1000,steps:['Enforce results']}]);
  assert.throws(()=>verifyInlineEvidence(input,[{...required[0],steps:['Other check']}]),/does not match/);
  assert.throws(()=>verifyInlineEvidence({...input,expected:{...f.expected,head:id('c')}},required),/trusted head/);
  assert.throws(()=>verifyInlineEvidence({...input,run:{...f.run,conclusion:'cancelled'}},required),/completed execution/);
  f.jobs.at(-1).steps[0].conclusion='skipped';
  assert.throws(()=>verifyInlineEvidence(input,required),/unsuccessful step/);
  f.jobs.at(-1).steps[0].conclusion='success';
  f.jobs.at(-1).run_attempt=1;
  assert.throws(()=>verifyInlineEvidence(input,required),/foreign attempt/);
});

function sourceReads(f) {
  const tree = entries => ({truncated:false,tree:entries.map(([path,type,sha])=>(
    {path,type,sha,mode:type==='tree' ? '040000' : '100755'}))});
  const roots = new Map();
  for (const [revision,gates] of [[f.expected.policySha,id('d')],[f.expected.head,id('e')]]) {
    roots.set(revision,tree([['.github','tree',id('a')],['gates','tree',gates]]));
  }
  roots.set(id('a'),tree([['workflows','tree',id('b')]]));
  roots.set(id('b'),tree([['ci-quality.yml','blob',id('c')]]));
  for (const dir of ['d','e']) roots.set(id(dir),tree([['run','blob',id('7')],['lib','tree',id('8')]]));
  roots.set(id('8'),tree([['common.sh','blob',id('9')]]));
  return {roots,read:(repo,resource) => resource.startsWith('compare/') ?
    {merge_base_commit:{sha:f.expected.policySha}} : roots.get(resource.split('/').at(-1))};
}

test('a missing Actions mapping is recoverable from the exact protected merge and sealed attempt', async () => {
  const f=fixture();
  const {roots,read:readObjects}=sourceReads(f);
  const {repo,base,head,policySha}=f.expected;
  const merge=id('4'), tip=id('5'), tree=id('6');
  const route='actions/runs/100/attempts/2/jobs?per_page=100';
  const repository={full_name:repo};
  roots.set(base,roots.get(policySha));
  const pr={number:26,state:'closed',created_at:'2026-12-01T11:55:00Z',merged_at:'2026-12-01T12:03:00Z',
    merge_commit_sha:merge,head:{sha:head,ref:'fix/fixture',repo:repository},base:{sha:base,ref:'main',repo:repository}};
  Object.assign(f.run,{status:'completed',conclusion:'success',head_repository:repository,
    head_branch:pr.head.ref,created_at:'2026-12-01T11:59:00Z',pull_requests:[]});
  f.jobs[0].steps.unshift({...f.jobs[0].steps[0],name:'Bind protected Quality policy ['+policySha+']'});
  const artifact={id:45,name:'quality-impact-100-2',expired:false,size_in_bytes:12,
    created_at:'2026-12-01T12:01:00Z',digest:'sha256:'+'b'.repeat(64),
    workflow_run:{id:100,head_sha:head}};
  const committed={sha:merge,tree:{sha:tree},parents:[{sha:base},{sha:head}]};
  const reads={
    [route]:{total_count:f.jobs.length,jobs:f.jobs},
    ['pulls/'+pr.number]:pr,
    ['commits/'+head+'/pulls?per_page=100']:[pr],
    ['git/commits/'+merge]:committed,
    ['git/commits/'+head]:{sha:head,tree:{sha:tree}},
    'branches/main':{name:'main',protected:true,commit:{sha:tip}},
    ['compare/'+base+'...'+head+'?per_page=1&page=2']:{merge_base_commit:{sha:base}},
    ['compare/'+merge+'...'+tip+'?per_page=1&page=2']:{merge_base_commit:{sha:merge}},
    'actions/runs/100/artifacts?per_page=100':{total_count:1,artifacts:[artifact]},
  };
  const prefix='/repos/'+repo+'/';
  const request=async url=>{
    assert.ok(url.startsWith(prefix));
    const resource=url.slice(prefix.length);
    return reads[resource]??readObjects(repo,resource);
  };
  const loadPlan=(a,filename)=>{
    assert.equal(a.id,artifact.id);
    assert.equal(filename,'quality-impact.json');
    return f.report;
  };
  const observe=()=>readQualifiedQualityAttemptJobs(request,f.run,prefix+route,loadPlan);
  const checked=await observe();
  assert.equal(observedAtomicGateJobs(f.run,checked.jobs).verifierId,999);
  await assert.rejects(readQualifiedQualityAttemptJobs(request,f.run,prefix+route,
    ()=>({...f.report,base:tip})),/corrupt plan/);
  artifact.name='quality-impact-100-1';
  await assert.rejects(observe(),/plan does not match trusted attempt/);
  artifact.name='quality-impact-100-2';
  committed.tree.sha=tip;
  await assert.rejects(observe(),/merge tree differs/);
  committed.tree.sha=tree;
  committed.parents[0].sha=policySha;
  await assert.rejects(observe(),/parents differ/);
  committed.parents[0].sha=base;
  // Post-cutover squash: one parent equal to the PR base and the same tree.
  committed.parents=[{sha:base}];
  assert.equal(observedAtomicGateJobs(f.run,(await observe()).jobs).verifierId,999);
  committed.tree.sha=tip;
  await assert.rejects(observe(),/merge tree differs/);
  committed.tree.sha=tree;
  committed.parents=[{sha:policySha}];
  await assert.rejects(observe(),/parents differ/);
  committed.parents=[{sha:base},{sha:head}];
  reads['branches/main'].protected=false;
  await assert.rejects(observe(),/unprotected merged Quality target/);
  reads['branches/main'].protected=true;
  reads['commits/'+head+'/pulls?per_page=100'].push({...pr,number:27});
  await assert.rejects(observe(),/duplicate exact merged PR association/);
  reads['commits/'+head+'/pulls?per_page=100'].pop();
  roots.get(id('b')).tree[0].mode='120000';
  await assert.rejects(observe(),/special producer file/);
});

test('an unreviewed producer or symlink cannot authenticate planned execution', () => {
  const f = fixture();
  const {roots,read} = sourceReads(f);
  authenticatePolicy(f.expected,f.expected.head,read);
  const candidate = roots.get(id('e')).tree[0];
  candidate.sha = id('f');
  assert.throws(()=>authenticatePolicy(f.expected,f.expected.head,read),/unreviewed Quality producer/);
  candidate.sha = id('7');
  candidate.mode='120000';
  assert.throws(()=>authenticatePolicy(f.expected,f.expected.head,read),/special producer/);
});

test('an ancestor PR base may have an older workflow when its exact merged tree uses the protected producer', () => {
  const f=fixture();
  const {roots,read}=sourceReads(f);
  const base=id('5');
  const olderRoot=id('0'), olderDirectory=id('1');
  const table = item => ({truncated:false,tree:[item]});
  roots.set(base,table({path:'.github',type:'tree',mode:'040000',sha:olderRoot}));
  roots.set(olderRoot,table({path:'workflows',type:'tree',mode:'040000',sha:olderDirectory}));
  roots.set(olderDirectory,table({path:'ci-quality.yml',type:'blob',mode:'100644',sha:id('2')}));
  const compare='compare/'+base+'...'+f.expected.head+'?per_page=1&page=2';
  const withLineage=(ancestor=base)=>(repo,resource)=>resource===compare ?
    {merge_base_commit:{sha:ancestor}} : read(repo,resource);
  const sources=[f.expected.head,base];
  assert.equal(authenticatePolicy(f.expected,sources,withLineage()),f.expected.policySha);
  assert.throws(()=>authenticatePolicy(f.expected,sources,withLineage(f.expected.policySha)),/unreviewed Quality producer/);
  assert.throws(()=>authenticatePolicy(f.expected,base,withLineage()),/unreviewed Quality producer/);
  roots.get(id('e')).tree[0].sha=id('f');
  assert.throws(()=>authenticatePolicy(f.expected,sources,withLineage()),/unreviewed Quality producer gates/);
});

test('exact producer approval is consulted only for workflow and gates/run, never common.sh', async () => {
  const f=fixture();
  const {roots,read}=sourceReads(f);
  const newFile={path:'ci-quality.yml',type:'blob',mode:'100644',sha:id('2')};
  const oldFile=roots.get(id('b')).tree[0];
  oldFile.mode='100644';
  roots.get(f.expected.head).tree[0].sha=id('0');
  roots.set(id('0'),{truncated:false,tree:[{path:'workflows',type:'tree',mode:'040000',sha:id('1')}]});
  roots.set(id('1'),{truncated:false,tree:[newFile]});
  const seen=[];
  const authorize=async ({file,head,policySha,approved,actual})=>{
    seen.push(file);
    assert.equal(head,f.expected.head);
    assert.equal(policySha,f.expected.policySha);
    if (file==='.github/workflows/ci-quality.yml') {
      return approved==='100644 '+oldFile.sha && actual==='100644 '+newFile.sha;
    }
    if (file==='gates/run') {
      return approved==='100755 '+id('7') && actual==='100755 '+id('f');
    }
    return false;
  };
  assert.equal(await authenticatePolicy(f.expected,f.expected.head,read,authorize),f.expected.policySha);
  assert.deepEqual(seen,['.github/workflows/ci-quality.yml']);
  await assert.rejects(authenticatePolicy(f.expected,f.expected.head,read,async()=>false),/unreviewed Quality producer \.github\/workflows\/ci-quality\.yml/);

  // Changed gates/run consults authorize and rejects when unapproved.
  roots.get(id('e')).tree[0].sha=id('f');
  seen.length=0;
  assert.equal(await authenticatePolicy(f.expected,f.expected.head,read,authorize),f.expected.policySha);
  assert.deepEqual(seen,['.github/workflows/ci-quality.yml','gates/run']);
  await assert.rejects(
    authenticatePolicy(f.expected,f.expected.head,read,async({file})=>file==='.github/workflows/ci-quality.yml'),
    /unreviewed Quality producer gates\/run/,
  );

  // Changed gates/lib/common.sh NEVER consults authorize and fails closed synchronously.
  roots.get(id('e')).tree[0].sha=id('7');
  roots.get(id('e')).tree[1].sha=id('4');
  roots.set(id('4'),{truncated:false,tree:[{path:'common.sh',type:'blob',mode:'100755',sha:id('5')}]});
  let commonConsulted=false;
  assert.throws(
    ()=>authenticatePolicy(f.expected,f.expected.head,read,async args=>{
      if (args.file==='gates/lib/common.sh') commonConsulted=true;
      return true;
    }),
    /unreviewed Quality producer gates\/lib\/common\.sh/,
  );
  assert.equal(commonConsulted,false);
});

test('Acceptance observes Gate execution only after independent producer verification', async () => {
  const f = fixture();
  f.jobs[0].steps.unshift({...f.jobs[0].steps[0],name:'Bind protected Quality policy ['+f.expected.policySha+']'});
  f.run.pull_requests=[{head:{sha:f.expected.head},base:{sha:f.expected.policySha}}];
  assert.throws(()=>observedAtomicGateJobs(f.run,f.jobs),/independently authenticated/);
  const {read} = sourceReads(f);
  const route = '/repos/'+f.expected.repo+'/actions/runs/100/attempts/2/jobs?per_page=100';
  const get = url=>url === route ? {total_count:f.jobs.length,jobs:f.jobs} :
    read(f.expected.repo,url.slice(('/repos/'+f.expected.repo+'/').length));
  for (const request of [get,async path=>get(path)]) {
    const payload = await readQualityAttemptJobs(request,f.run,route);
    assert.deepEqual(observedAtomicGateJobs(f.run,payload.jobs).gates.map(g=>g.id),['alpha','beta']);
  }
});

test('historical PR readback authenticates only the reviewed exact attempt and merged source', async () => {
  const f = fixture();
  const finalHead = id('4'), finalBase = id('5'), merge = id('6');
  const repository = {full_name:f.expected.repo};
  Object.assign(f.run,{
    pull_requests:[], head_repository:repository, head_branch:'feature',
    status:'completed', conclusion:'success', created_at:'2026-12-01T12:00:00Z',
  });
  f.jobs[0].steps.unshift({...f.jobs[0].steps[0],name:'Bind protected Quality policy ['+f.expected.policySha+']'});
  const review = {repo:f.expected.repo, target:'staging', prNumber:42, runId:100, attempt:2,
    head:f.expected.head, base:f.expected.base, policySha:f.expected.policySha,
    digest:f.expected.reportDigest};
  const pr = {number:42, merged_at:'2026-12-01T12:03:00Z', created_at:'2026-12-01T11:00:00Z',
    merge_commit_sha:merge, head:{sha:finalHead,ref:'feature',repo:repository},
    base:{sha:finalBase,ref:'staging',repo:repository}};
  const {roots,read}=sourceReads(f);
  roots.set(f.expected.base,roots.get(f.expected.policySha));
  const compare=(ancestor,head)=>'compare/'+ancestor+'...'+head+'?per_page=1&page=2';
  const replies=new Map([
    ['pulls/42',pr],
    ['git/commits/'+merge,{sha:merge,parents:[{sha:finalBase},{sha:finalHead}]}],
    ['git/commits/'+finalHead,{sha:finalHead,tree:{sha:id('c')}}],
    ['commits/'+review.head+'/pulls?per_page=100',[pr]],
    [compare(review.head,finalHead),{merge_base_commit:{sha:review.head}}],
    [compare(review.base,finalBase),{merge_base_commit:{sha:review.base}}],
    [compare(merge,id('b')),{merge_base_commit:{sha:merge}}],
    ['branches/staging',{name:'staging',protected:true,commit:{sha:id('b')}}],
  ]);
  const prefix='/repos/'+review.repo+'/';
  const route=prefix+'actions/runs/100/attempts/2/jobs?per_page=100';
  const get=url=>{
    if (url===route) return {total_count:f.jobs.length,jobs:f.jobs};
    const path=url.slice(prefix.length);
    return replies.has(path) ? replies.get(path) : read(review.repo,path);
  };
  for (const request of [get,async path=>get(path)]) {
    const payload=await readQualityAttemptJobs(request,f.run,route,[review]);
    assert.deepEqual(observedAtomicGateJobs(f.run,payload.jobs).gates.map(g=>g.id),['alpha','beta']);
  }
  const bound = {...review,preflightRun:'101'};
  let verified;
  await readQualityAttemptJobs(get,f.run,route,[bound],{
    recoverHistorical:(_jobs,_identity,verifiedPr,source)=>{
      verified={verifiedPr,source};
      return [source.head,source.base];
    },
  });
  assert.deepEqual(verified,{verifiedPr:pr,source:bound});
  for (const entry of [[],[{...review,attempt:3}],[{...review,digest:'a'.repeat(64)}]]) {
    assert.throws(()=>readQualityAttemptJobs(get,f.run,route,entry),/historical Quality|plan digest/);
  }
  assert.throws(()=>readQualityAttemptJobs(get,{...f.run,pull_requests:[{head:{sha:review.base}}]},
    route,[review]),/PR source mapping/);
  replies.set('commits/'+review.head+'/pulls?per_page=100',[]);
  assert.throws(()=>readQualityAttemptJobs(get,f.run,route,[review]),/historical PR association/);
  replies.set('commits/'+review.head+'/pulls?per_page=100',[pr]);
  replies.set('git/commits/'+merge,{sha:merge,parents:[{sha:finalBase},{sha:review.head}]});
  assert.throws(()=>readQualityAttemptJobs(get,f.run,route,[review]),/historical PR merge parents/);
  replies.set('git/commits/'+merge,{sha:merge,parents:[{sha:finalBase},{sha:finalHead}]});
  replies.set('branches/staging',{name:'staging',protected:false,commit:{sha:id('b')}});
  assert.throws(()=>readQualityAttemptJobs(get,f.run,route,[review]),/unprotected/);
  replies.set('branches/staging',{name:'staging',protected:true,commit:{sha:id('b')}});
  replies.set(compare(review.base,finalBase),{merge_base_commit:{sha:finalBase}});
  assert.throws(()=>readQualityAttemptJobs(get,f.run,route,[review]),/historical event base/);
  replies.set(compare(review.base,finalBase),{merge_base_commit:{sha:review.base}});

  const advancedBase = id('7');
  replies.set('git/commits/'+merge,{sha:merge,parents:[{sha:advancedBase},{sha:finalHead}]});
  replies.set(compare(finalBase,advancedBase),{merge_base_commit:{sha:finalBase}});
  assert.throws(()=>readQualityAttemptJobs(get,f.run,route,[review]),/historical PR merge parents/);
  const advancedReview = {...review,mergeParent:advancedBase};
  const payload=await readQualityAttemptJobs(async path=>get(path),f.run,route,[advancedReview]);
  assert.deepEqual(observedAtomicGateJobs(f.run,payload.jobs).gates.map(g=>g.id),['alpha','beta']);
  replies.set(compare(finalBase,advancedBase),{merge_base_commit:{sha:advancedBase}});
  assert.throws(()=>readQualityAttemptJobs(get,f.run,route,[advancedReview]),/historical PR base lineage/);

  // Post-cutover squash: one parent equal to the PR base and the same tree.
  replies.set('git/commits/'+merge,{sha:merge,tree:{sha:id('c')},parents:[{sha:finalBase}]});
  const squash=await readQualityAttemptJobs(get,f.run,route,[review]);
  assert.deepEqual(observedAtomicGateJobs(f.run,squash.jobs).gates.map(g=>g.id),['alpha','beta']);
  replies.set('git/commits/'+merge,{sha:merge,tree:{sha:id('7')},parents:[{sha:finalBase}]});
  assert.throws(()=>readQualityAttemptJobs(get,f.run,route,[review]),/historical PR merge tree/);
  replies.set('git/commits/'+merge,{sha:merge,tree:{sha:id('c')},parents:[{sha:id('8')}]});
  assert.throws(()=>readQualityAttemptJobs(get,f.run,route,[review]),/historical PR merge parents/);
  replies.set('git/commits/'+merge,{sha:merge,parents:[{sha:finalBase},{sha:finalHead}]});
});

test('a derived merged-PR association recovers an intermediate accepted head and rejects ambiguous lineage', async () => {
  const f=fixture();
  const {roots,read:readObjects}=sourceReads(f);
  const {repo,base,head,policySha}=f.expected;
  const finalHead=id('4'), finalBase=id('5'), merge=id('6'), tip=id('b');
  const route='actions/runs/100/attempts/2/jobs?per_page=100';
  const repository={full_name:repo};
  roots.set(base,roots.get(policySha));
  const pr={number:42,state:'closed',created_at:'2026-12-01T11:00:00Z',merged_at:'2026-12-01T12:03:00Z',
    merge_commit_sha:merge,head:{sha:finalHead,ref:'fix/fixture',repo:repository},
    base:{sha:finalBase,ref:'main',repo:repository}};
  Object.assign(f.run,{status:'completed',conclusion:'success',head_repository:repository,
    head_branch:pr.head.ref,created_at:'2026-12-01T12:00:00Z',pull_requests:[]});
  f.jobs[0].steps.unshift({...f.jobs[0].steps[0],name:'Bind protected Quality policy ['+policySha+']'});
  const artifact={id:46,name:'quality-impact-100-2',expired:false,size_in_bytes:12,
    created_at:'2026-12-01T12:01:00Z',digest:'sha256:'+'b'.repeat(64),
    workflow_run:{id:100,head_sha:head}};
  const committed={sha:merge,tree:{sha:id('c')},parents:[{sha:finalBase},{sha:finalHead}]};
  const headCommit={sha:finalHead,tree:{sha:id('c')}};
  const compare=(left,right)=>'compare/'+left+'...'+right+'?per_page=1&page=2';
  const associations=()=>[pr];
  const reads={
    [route]:{total_count:f.jobs.length,jobs:f.jobs},
    ['pulls/'+pr.number]:pr,
    ['commits/'+head+'/pulls?per_page=100']:associations(),
    ['git/commits/'+merge]:committed,
    ['git/commits/'+finalHead]:headCommit,
    'branches/main':{name:'main',protected:true,commit:{sha:tip}},
    [compare(head,finalHead)]:{merge_base_commit:{sha:head}},
    [compare(base,finalBase)]:{merge_base_commit:{sha:base}},
    [compare(merge,tip)]:{merge_base_commit:{sha:merge}},
    'actions/runs/100/artifacts?per_page=100':{total_count:1,artifacts:[artifact]},
  };
  const prefix='/repos/'+repo+'/';
  const request=async url=>{
    assert.ok(url.startsWith(prefix));
    const resource=url.slice(prefix.length);
    return reads[resource]??readObjects(repo,resource);
  };
  const loadPlan=(item,filename)=>{
    assert.equal(item.id,artifact.id);
    assert.equal(filename,'quality-impact.json');
    return f.report;
  };
  const observe=(bindings=[])=>readQualifiedQualityAttemptJobs(request,f.run,prefix+route,loadPlan,bindings);

  // No reviewed row is required. A reviewed row still takes precedence.
  const checked=await observe();
  assert.deepEqual(observedAtomicGateJobs(f.run,checked.jobs).gates.map(g=>g.id),['alpha','beta']);
  const wrongReview={repo,target:'main',prNumber:pr.number,runId:100,attempt:2,head,
    base,policySha:finalHead,digest:f.expected.reportDigest};
  await assert.rejects(observe([wrongReview]),/historical Quality policy pin differs/);
  await assert.rejects(observe([{...wrongReview,policySha,digest:'a'.repeat(64)}]),
    /historical Quality plan digest differs/);

  // Missing, ambiguous, unmerged, wrong-branch and wrong-target associations fail closed.
  const setAssociation=value=>{reads['commits/'+head+'/pulls?per_page=100']=value;};
  setAssociation([]);
  await assert.rejects(observe(),/exact merged PR association/);
  setAssociation([pr,{...pr,number:43}]);
  await assert.rejects(observe(),/exact merged PR association/);
  setAssociation([{...pr,state:'open',merged_at:null}]);
  await assert.rejects(observe(),/exact merged PR association/);
  setAssociation([{...pr,head:{...pr.head,ref:'other'}}]);
  await assert.rejects(observe(),/exact merged PR association/);
  setAssociation([{...pr,base:{...pr.base,ref:'feature'}}]);
  await assert.rejects(observe(),/exact merged PR association/);
  setAssociation([pr]);

  // The run must be inside the merged PR lifetime.
  const createdAt=f.run.created_at;
  f.run.created_at='2026-12-01T13:00:00Z';
  await assert.rejects(observe(),/outside the PR lifetime/);
  f.run.created_at=createdAt;

  // Merge parents, event-base ancestry, source-head ancestry and protection.
  committed.parents[1]={sha:finalBase};
  await assert.rejects(observe(),/historical PR merge parents differ/);
  committed.parents[1]={sha:finalHead};
  reads[compare(base,finalBase)]={merge_base_commit:{sha:finalBase}};
  await assert.rejects(observe(),/historical event base is outside the merged target/);
  reads[compare(base,finalBase)]={merge_base_commit:{sha:base}};
  reads[compare(head,finalHead)]={merge_base_commit:{sha:finalHead}};
  await assert.rejects(observe(),/historical Quality head is outside the merged PR/);
  reads[compare(head,finalHead)]={merge_base_commit:{sha:head}};
  reads['branches/main'].protected=false;
  await assert.rejects(observe(),/historical PR target is unprotected/);
  reads['branches/main'].protected=true;
  reads[compare(merge,tip)]={merge_base_commit:{sha:tip}};
  await assert.rejects(observe(),/historical PR merge is outside the protected target/);
  reads[compare(merge,tip)]={merge_base_commit:{sha:merge}};

  // Post-cutover squash: one parent equal to the merged base and the same tree.
  committed.parents=[{sha:finalBase}];
  const squashed=await observe();
  assert.deepEqual(observedAtomicGateJobs(f.run,squashed.jobs).gates.map(g=>g.id),['alpha','beta']);
  committed.tree.sha=id('7');
  await assert.rejects(observe(),/historical PR merge tree differs/);
  committed.tree.sha=id('c');
  committed.parents=[{sha:id('8')}];
  await assert.rejects(observe(),/historical PR merge parents differ/);
  // #5599: Legitimate Loose-mode squash onto an advanced protected main parent
  // whose base lineage descends from pr.base.sha (with a legitimately updated
  // tree containing the intervening main commit) must succeed while rejecting
  // unrelated parents, tampered associations, and out-of-PR heads.
  const advancedMain=id('9');
  reads[compare(finalBase,advancedMain)]={merge_base_commit:{sha:finalBase}};
  committed.parents=[{sha:advancedMain}];
  committed.tree.sha=id('7');
  const looseSquashed=await observe();
  assert.deepEqual(observedAtomicGateJobs(f.run,looseSquashed.jobs).gates.map(g=>g.id),['alpha','beta']);
  reads[compare(finalBase,advancedMain)]={merge_base_commit:{sha:id('8')}};
  await assert.rejects(observe(),/historical PR merge parents differ/);
  reads[compare(finalBase,advancedMain)]={merge_base_commit:{sha:finalBase}};
  setAssociation([{...pr,merge_commit_sha:id('8')}]);
  await assert.rejects(observe(),/missing verified historical PR association/);
  setAssociation([pr]);
  reads[compare(head,finalHead)]={merge_base_commit:{sha:finalHead}};
  await assert.rejects(observe(),/historical Quality head is outside the merged PR/);
  reads[compare(head,finalHead)]={merge_base_commit:{sha:head}};
  committed.tree.sha=id('c');
  committed.parents=[{sha:finalBase},{sha:finalHead}];

  // The sealed plan artifact authenticates the event base, policy and digest.
  artifact.expired=true;
  await assert.rejects(observe(),/artifact/);
  artifact.expired=false;
  const tampered=async()=>({...f.report,base:tip});
  await assert.rejects(readQualifiedQualityAttemptJobs(request,f.run,prefix+route,tampered,[]),
    /corrupt historical Quality plan/);
  const wrongDigest=async()=>({...f.report,reportDigest:'a'.repeat(64)});
  await assert.rejects(readQualifiedQualityAttemptJobs(request,f.run,prefix+route,wrongDigest,[]),
    /historical Quality plan digest differs/);

  // Every restored input recovers again.
  const restored=await observe();
  assert.deepEqual(observedAtomicGateJobs(f.run,restored.jobs).gates.map(g=>g.id),['alpha','beta']);
});

test('a moved live PR mapping recovers only the same open PR descendant with a sealed event base', async () => {
  const f=fixture();
  const {roots,read:readObjects}=sourceReads(f);
  const {repo,base,head,policySha}=f.expected;
  const currentHead=id('4'), currentBase=id('5');
  const route='actions/runs/100/attempts/2/jobs?per_page=100';
  const repository={full_name:repo};
  const mappingRepository={id:1,name:repo.split('/')[1],url:'https://api.github.com/repos/'+repo};
  roots.set(base,roots.get(policySha));
  const pr={number:42,state:'open',created_at:'2026-12-01T11:00:00Z',merged_at:null,
    head:{sha:currentHead,ref:'fix/fixture',repo:repository},
    base:{sha:currentBase,ref:'main',repo:repository}};
  const mapping={number:42,head:{sha:currentHead,ref:'fix/fixture',repo:mappingRepository},
    base:{sha:currentBase,ref:'main',repo:mappingRepository}};
  Object.assign(f.run,{status:'completed',conclusion:'success',head_repository:repository,
    head_branch:pr.head.ref,created_at:'2026-12-01T12:00:00Z',pull_requests:[mapping]});
  f.jobs[0].steps.unshift({...f.jobs[0].steps[0],name:'Bind protected Quality policy ['+policySha+']'});
  const artifact={id:47,name:'quality-impact-100-2',expired:false,size_in_bytes:12,
    created_at:'2026-12-01T12:01:00Z',digest:'sha256:'+'b'.repeat(64),
    workflow_run:{id:100,head_sha:head}};
  const compare=(left,right)=>'compare/'+left+'...'+right+'?per_page=1&page=2';
  const reads={
    [route]:{total_count:f.jobs.length,jobs:f.jobs},
    ['pulls/'+pr.number]:pr,
    ['commits/'+head+'/pulls?per_page=100']:[pr],
    [compare(head,currentHead)]:{merge_base_commit:{sha:head}},
    [compare(base,currentBase)]:{merge_base_commit:{sha:base}},
    'actions/runs/100/artifacts?per_page=100':{total_count:1,artifacts:[artifact]},
  };
  const prefix='/repos/'+repo+'/';
  const request=url=>{
    assert.ok(url.startsWith(prefix));
    const resource=url.slice(prefix.length);
    return reads[resource]??readObjects(repo,resource);
  };
  const loadPlan=(item,filename)=>{
    assert.equal(item.id,artifact.id);
    assert.equal(filename,'quality-impact.json');
    return f.report;
  };
  const observe=()=>readQualityAttemptJobs(request,f.run,prefix+route,[],{readArtifact:loadPlan});
  const observeAsync=async()=>readQualifiedQualityAttemptJobs(request,f.run,prefix+route,loadPlan,[]);

  for (const checked of [observe(),await observeAsync()]) {
    assert.deepEqual(observedAtomicGateJobs(f.run,checked.jobs).gates.map(g=>g.id),['alpha','beta']);
  }

  // Ambiguous, foreign, closed-unmerged, wrong-branch/target and wrong-lifetime mappings fail closed.
  f.run.pull_requests=[mapping,{...mapping,number:43}];
  assert.throws(observe,/moved PR source mapping/);
  await assert.rejects(observeAsync(),/moved PR source mapping/);
  f.run.pull_requests=[mapping];
  const original={pr:{...pr,head:{...pr.head},base:{...pr.base}},mapping:{...mapping,head:{...mapping.head},base:{...mapping.base}}};
  reads['pulls/'+pr.number]={...original.pr,state:'closed',merged_at:null};
  assert.throws(observe,/closed-unmerged PR/);
  await assert.rejects(observeAsync(),/closed-unmerged PR/);
  reads['pulls/'+pr.number]={...original.pr,head:{...original.pr.head,repo:{full_name:'other/repo'}}};
  assert.throws(observe,/moved PR head repository|moved PR source mapping/);
  await assert.rejects(observeAsync(),/moved PR head repository|moved PR source mapping/);
  reads['pulls/'+pr.number]={...original.pr,base:{...original.pr.base,ref:'feature'}};
  assert.throws(observe,/moved PR target/);
  await assert.rejects(observeAsync(),/moved PR target/);
  reads['pulls/'+pr.number]={...original.pr,head:{...original.pr.head,ref:'other'}};
  assert.throws(observe,/moved Quality PR head branch|moved PR head branch/);
  await assert.rejects(observeAsync(),/moved Quality PR head branch|moved PR head branch/);
  reads['pulls/'+pr.number]={...original.pr};
  f.run.pull_requests=[{...original.mapping,head:{...original.mapping.head,sha:currentBase}}];
  assert.throws(observe,/moved PR source mapping head differs/);
  await assert.rejects(observeAsync(),/moved PR source mapping head differs/);
  f.run.pull_requests=[{...mapping,head:{...mapping.head,repo:{name:'nession'}}}];
  assert.throws(observe,/moved PR source mapping head repository/);
  await assert.rejects(observeAsync(),/moved PR source mapping head repository/);
  f.run.pull_requests=[mapping];
  f.run.created_at='2026-12-01T10:00:00Z';
  assert.throws(observe,/before the PR/);
  await assert.rejects(observeAsync(),/before the PR/);
  f.run.created_at='2026-12-01T12:00:00Z';

  // Association, ancestry and sealed-plan base must all bind the same PR lineage.
  reads['commits/'+head+'/pulls?per_page=100']=[];
  assert.throws(observe,/missing verified moved PR association/);
  await assert.rejects(observeAsync(),/missing verified moved PR association/);
  reads['commits/'+head+'/pulls?per_page=100']=[pr];
  reads[compare(head,currentHead)]={merge_base_commit:{sha:currentHead}};
  assert.throws(observe,/outside the PR/);
  await assert.rejects(observeAsync(),/outside the PR/);
  reads[compare(head,currentHead)]={merge_base_commit:{sha:head}};
  reads[compare(base,currentBase)]={merge_base_commit:{sha:currentBase}};
  assert.throws(observe,/event base is outside the PR base/);
  await assert.rejects(observeAsync(),/event base is outside the PR base/);
  reads[compare(base,currentBase)]={merge_base_commit:{sha:base}};

  // The sealed artifact remains mandatory and unforgeable.
  artifact.expired=true;
  assert.throws(observe,/artifact/);
  await assert.rejects(observeAsync(),/artifact/);
  artifact.expired=false;
  const tampered=()=>({...f.report,base:currentBase});
  assert.throws(()=>readQualityAttemptJobs(request,f.run,prefix+route,[],{readArtifact:tampered}),
    /corrupt|plan does not match|digest/);
  await assert.rejects(async()=>readQualifiedQualityAttemptJobs(request,f.run,prefix+route,tampered,[]),
    /corrupt|plan does not match|digest/);
  const wrongDigest=()=>({...f.report,reportDigest:'a'.repeat(64)});
  assert.throws(()=>readQualityAttemptJobs(request,f.run,prefix+route,[],{readArtifact:wrongDigest}),
    /corrupt|plan does not match|digest/);
  await assert.rejects(async()=>readQualifiedQualityAttemptJobs(request,f.run,prefix+route,wrongDigest,[]),
    /corrupt|plan does not match|digest/);

  const restored=observe();
  assert.deepEqual(observedAtomicGateJobs(f.run,restored.jobs).gates.map(g=>g.id),['alpha','beta']);
});

test('a grouped receipt proves its exact positive steps; unplanned conditional steps stay skipped', () => {
  const f = fixture();
  const ids = ['alpha','beta'];
  f.report.matrix = {include:[{kind:'group',id:'light-1',ids,runsOn:'ubuntu-24.04'}]};
  const {reportDigest:old,...payload} = f.report;
  const hash = digest(payload);
  f.report.reportDigest = f.expected.reportDigest = hash;
  f.jobs[0].steps[1].name = 'Preserve exact-source Quality plan ['+hash+']';
  const group = f.jobs[1];
  f.jobs.splice(2,1);
  group.name = 'Gate group light-1 ['+hash+']';
  const sample = group.steps[1];
  group.steps = [{...sample,name:'Prepare isolated Linux Gate environment'},
    {...sample,name:'Execute Gate alpha'}, {...sample,name:'Execute Gate beta'},
    {...sample,name:'Execute Gate unrelated',conclusion:'skipped'}];
  assert.deepEqual(verifyMatrix(f).executedIds,ids);
  group.steps.at(-1).conclusion='success';
  assert.throws(()=>verifyMatrix(f),/wrong Gate set/);
  group.steps.at(-1).conclusion='skipped';
  group.steps[2].conclusion='skipped';
  assert.throws(()=>verifyMatrix(f),/wrong Gate set/);
});

test('typed Web Acceptance requires every Gate in its executed group on the authenticated attempt', async() => {
  const {attestPrWebQuality,validWebQualityReceipt}=await import('../acceptance-pr-web-quality-receipt.mjs');
  const required=['design-system-full','web-eslint','web-typecheck','web-test-unit','web-test-integration'];
  for (const ids of [required,required.slice(0,-1)]) {
    const f=fixture(ids);
    const repo='BestNathan/nession';
    Object.assign(f.expected,{repo});
    Object.assign(f.run,{name:'CI / Quality Gate',status:'completed',conclusion:'success',
      repository:{full_name:repo},head_repository:{full_name:repo},
      pull_requests:[{head:{sha:f.report.head},base:{sha:f.report.policySha}}]});
    const step=name=>({...f.jobs[0].steps[0],name});
    f.jobs[0].steps.unshift(step('Bind protected Quality policy ['+f.report.policySha+']'));
    f.jobs.find(job=>job.name==='web-check').steps=[step('Enforce applicable Quality results at the stable check name')];
    f.jobs.push({...f.jobs[0],id:1100,name:'web-tests',steps:[step('Confirm selected Web Gate outcomes')]});
    const {read}=sourceReads(f);
    const route='/repos/'+repo+'/actions/runs/100/attempts/2/jobs?per_page=100';
    const request=url=>url===route ? {total_count:f.jobs.length,jobs:f.jobs} :
      read(repo,url.slice(('/repos/'+repo+'/').length));
    const jobs=await readQualityAttemptJobs(request,f.run,route);
    const result=attestPrWebQuality(f.report.head,{workflow_runs:[f.run]},jobs);
    if (ids.length===required.length) {
      assert.equal(result.status,'pass',result.reason);
      assert.ok(validWebQualityReceipt(result.receipt,f.report.head));
      assert.equal(result.receipt.kind,'pr_web_quality_execution_v2');
      assert.ok(!validWebQualityReceipt({...result.receipt,gate_jobs:result.receipt.gate_jobs.slice(1)},f.report.head));
    } else {
      assert.equal(result.status,'pending');
    }
  }
});

test('removing all atomic markers cannot select v1 after the protected event base activated', () => {
  const f = fixture();
  const jobs = [f.jobs[0]];
  jobs[0].steps = [{name:'Legacy Quality',status:'completed',conclusion:'success'}];
  f.run.pull_requests = [{head:{sha:f.run.head_sha},base:{ref:'main',sha:f.report.policySha}}];
  const historical = {truncated:false,tree:[]};
  const active = {truncated:false,tree:[['scripts','tree'],['ci','tree'],['quality-plan.mjs','blob']]
    .map(([path,type])=>({path,type,sha:id('e')}))};
  const read = tree => url => url === '/jobs' ? {total_count:1,jobs} : tree;
  assert.throws(()=>readQualityAttemptJobs(read(active),f.run,'/jobs'),/no authenticated atomic receipts/);
  assert.equal(readQualityAttemptJobs(read(historical),f.run,'/jobs').jobs.length,1);
});

test('running verifier waits for the same queued attempt and never promotes a queued observation',async()=>{
  const {run}=fixture();
  let waits=0;
  const pause=async ms=>{assert.equal(ms,5000); waits++;};
  const queued={...run,status:'queued'};
  const live={...run,status:'in_progress'};
  assert.deepEqual(await readLiveAttempt(identity,()=>waits<2?queued:live,pause),live);
  assert.equal(waits,2);
  waits=0;
  assert.deepEqual(await readLiveAttempt(identity,()=>queued,pause),queued);
  assert.equal(waits,24);
  await assert.rejects(readLiveAttempt(identity,()=>({...queued,run_attempt:3}),pause),/foreign live attempt/);
  assert.equal(waits,24);
});

test('read the identical attempt page after a gateway error and retain inventory validation', async () => {
  const first = 'actions/runs/17/attempts/2/jobs?per_page=100';
  const second = first + '&page=2';
  const page = Array.from({length: 100}, (_, index) => ({id: index + 1}));
  const gateway = Object.assign(new Error('gh api failed'), {stderr: 'gh: Server Error (HTTP 502)\n'});
  const requests = [];
  const waits = [];
  const result = await readQualityJobInventory(resource => {
    requests.push(resource);
    if (resource === first) return {total_count: 101, jobs: page};
    if (requests.length === 2) throw gateway;
    return {total_count: 101, jobs: [{id: 101}]};
  }, first, async ms => { waits.push(ms); });
  assert.deepEqual(requests, [first, second, second]);
  assert.deepEqual(waits, [1000]);
  assert.equal(result.jobs.length, 101);

  let reads = 0;
  const noWait = async () => {};
  await assert.rejects(readQualityJobInventory(() => { reads++; throw gateway; }, first, noWait), gateway);
  assert.equal(reads, 3);
  for (const error of [new SyntaxError('invalid JSON'),
    Object.assign(new Error('permission denied'), {stderr: 'gh: Forbidden (HTTP 403)'})]) {
    await assert.rejects(readQualityJobInventory(() => { throw error; }, first, assert.fail), error);
  }
  await assert.rejects(readQualityJobInventory(() => ({total_count: 2, jobs: [{id: 1}]}), first, assert.fail),
    /incomplete GitHub job inventory/);
});

test('live verification waits for provisional GitHub steps and requires complete proof', async () => {
  const ready = fixture();
  const stale = structuredClone(ready.jobs);
  stale[0].steps[1] = {name: '${{ steps.plan.outputs.receipt_digest }}', status: 'pending', conclusion: null};
  stale[1].steps[1] = {...stale[1].steps[1], status: 'pending', conclusion: null};
  let reads = 0;
  const waits = [];
  const receipt = await verifyLiveMatrix(ready, () => ++reads < 3 ? stale : ready.jobs,
    async ms => { waits.push(ms); });
  assert.deepEqual(receipt.executedIds, ['alpha', 'beta']);
  assert.deepEqual(waits, [5000, 5000]);

  reads = 0;
  await assert.rejects(verifyLiveMatrix(ready, () => { reads++; return stale; }, async () => {}),
    /missing or duplicate Preserve exact-source/);
  assert.equal(reads, 13);

  const invalid = structuredClone(ready.jobs);
  invalid[1].steps[1].conclusion = 'failure';
  await assert.rejects(verifyLiveMatrix(ready, () => invalid, assert.fail), /unsuccessful Gate/);
  invalid[1].run_attempt = 1;
  await assert.rejects(verifyLiveMatrix(ready, () => invalid, assert.fail), /foreign attempt job/);
});

test('sealed affected Rust and inventory quality receipt enforces selected rows and never weakens full-profile criteria', async () => {
  const { attestPrRustQuality, enforcePrRustQuality, validRustQualityReceipt } =
    await import('../acceptance-pr-web-quality-receipt.mjs');
  const repo = 'BestNathan/nession';
  const base = id('1'), head = id('2'), policySha = id('1'), merge = id('4'), tip = id('5'), tree = id('6');
  const selectedIds = ['rust-format', 'rust-clippy', 'rust-test-unit', 'test-isolation-selftest', 'run-store-inventory'];
  const nested = { repo, base, head, selectedIds };
  const payload = {
    schemaVersion: 1,
    enforcement: 'atomic',
    repo,
    event: 'pull_request',
    runId: '555',
    attempt: '1',
    base,
    head,
    policySha,
    selectedIds,
    baseline: { ...nested, policySha },
    candidate: { ...nested, policySha: head },
    comparison: { blockers: [], changes: [] },
    flags: { rust: true, tooling: true, web: false },
    matrix: {
      include: [
        { id: 'light-1', kind: 'group', ids: ['test-isolation-selftest', 'run-store-inventory'], runsOn: 'ubuntu-24.04' },
        { id: 'rust-format', kind: 'gate', ids: ['rust-format'], runsOn: 'ubuntu-24.04' },
        { id: 'rust-clippy', kind: 'gate', ids: ['rust-clippy'], runsOn: 'ubuntu-24.04' },
        { id: 'rust-test-unit', kind: 'gate', ids: ['rust-test-unit'], runsOn: 'ubuntu-24.04' },
      ],
    },
    inline: [],
  };
  const reportDigest = digest(payload);
  const report = { ...payload, reportDigest };
  const expected = { repo, event: 'pull_request', head, base, policySha, runId: '555', attempt: '1', reportDigest };
  const makeStep = (name, number = 1, conclusion = 'success') => ({
    name, number, status: 'completed', conclusion,
    started_at: '2026-12-16T01:00:00Z', completed_at: '2026-12-16T01:00:05Z',
  });
  const baseJobs = () => [
    {
      id: 10, run_id: 555, run_attempt: 1, head_sha: head, name: 'scope', labels: ['ubuntu-24.04'],
      status: 'completed', conclusion: 'success',
      started_at: '2026-12-16T01:00:00Z', completed_at: '2026-12-16T01:00:10Z',
      steps: [
        makeStep('Bind protected Quality policy [' + policySha + ']', 1),
        makeStep('Plan exact-source Quality Gates and producers', 2),
        makeStep('Preserve exact-source Quality plan [' + reportDigest + ']', 3),
      ],
    },
    {
      id: 11, run_id: 555, run_attempt: 1, head_sha: head, labels: ['ubuntu-24.04'],
      name: 'Gate group light-1 [' + reportDigest + ']',
      status: 'completed', conclusion: 'success',
      started_at: '2026-12-16T01:00:10Z', completed_at: '2026-12-16T01:00:20Z',
      steps: [
        makeStep('Prepare isolated Linux Gate environment', 1),
        makeStep('Execute Gate test-isolation-selftest', 2),
        makeStep('Execute Gate run-store-inventory', 3),
      ],
    },
    {
      id: 12, run_id: 555, run_attempt: 1, head_sha: head, labels: ['ubuntu-24.04'],
      name: 'Gate rust-format [' + reportDigest + ']',
      status: 'completed', conclusion: 'success',
      started_at: '2026-12-16T01:00:10Z', completed_at: '2026-12-16T01:00:20Z',
      steps: [makeStep('Verify required execution capabilities', 1), makeStep('Execute Gate rust-format', 2)],
    },
    {
      id: 13, run_id: 555, run_attempt: 1, head_sha: head, labels: ['ubuntu-24.04'],
      name: 'Gate rust-clippy [' + reportDigest + ']',
      status: 'completed', conclusion: 'success',
      started_at: '2026-12-16T01:00:10Z', completed_at: '2026-12-16T01:00:20Z',
      steps: [makeStep('Verify required execution capabilities', 1), makeStep('Execute Gate rust-clippy', 2)],
    },
    {
      id: 14, run_id: 555, run_attempt: 1, head_sha: head, labels: ['ubuntu-24.04'],
      name: 'Gate rust-test-unit [' + reportDigest + ']',
      status: 'completed', conclusion: 'success',
      started_at: '2026-12-16T01:00:10Z', completed_at: '2026-12-16T01:00:20Z',
      steps: [makeStep('Verify required execution capabilities', 1), makeStep('Execute Gate rust-test-unit', 2)],
    },
    {
      id: 15, run_id: 555, run_attempt: 1, head_sha: head, name: 'atomic-receipts', labels: ['ubuntu-24.04'],
      status: 'completed', conclusion: 'success',
      started_at: '2026-12-16T01:00:20Z', completed_at: '2026-12-16T01:00:25Z',
      steps: [makeStep('Authenticate planned Gate jobs', 1)],
    },
    {
      id: 16, run_id: 555, run_attempt: 1, head_sha: head, name: 'rust-check', labels: ['ubuntu-24.04'],
      status: 'completed', conclusion: 'success',
      started_at: '2026-12-16T01:00:25Z', completed_at: '2026-12-16T01:00:28Z',
      steps: [makeStep('Confirm selected Rust Gate outcomes', 1)],
    },
  ];
  const repository = { full_name: repo };
  const pr = {
    number: 5369, state: 'closed', created_at: '2026-12-16T00:55:00Z', merged_at: '2026-12-16T01:05:00Z',
    merge_commit_sha: merge,
    head: { sha: head, ref: 'fix/cli-procfs-esrch', repo: repository },
    base: { sha: base, ref: 'main', repo: repository },
  };
  const run = {
    id: 555, run_attempt: 1, name: 'CI / Quality Gate', path: '.github/workflows/ci-quality.yml',
    event: 'pull_request', head_sha: head, head_branch: pr.head.ref,
    created_at: '2026-12-16T01:00:00Z', status: 'completed', conclusion: 'success',
    repository, head_repository: repository, pull_requests: [],
  };
  const artifact = {
    id: 77, name: 'quality-impact-555-1', expired: false, size_in_bytes: 128,
    created_at: '2026-12-16T01:00:08Z', digest: 'sha256:' + 'd'.repeat(64),
    workflow_run: { id: 555, head_sha: head },
  };
  const { roots, read: readObjects } = sourceReads({ expected });
  roots.set(base, roots.get(policySha));
  const route = 'actions/runs/555/attempts/1/jobs?per_page=100';
  const makeRequest = (jobsList, artifactList = [artifact]) => {
    const reads = {
      [route]: { total_count: jobsList.length, jobs: jobsList },
      ['pulls/' + pr.number]: pr,
      ['commits/' + head + '/pulls?per_page=100']: [pr],
      ['git/commits/' + merge]: { sha: merge, tree: { sha: tree }, parents: [{ sha: base }, { sha: head }] },
      ['git/commits/' + head]: { sha: head, tree: { sha: tree } },
      'branches/main': { name: 'main', protected: true, commit: { sha: tip } },
      ['compare/' + base + '...' + head + '?per_page=1&page=2']: { merge_base_commit: { sha: base } },
      ['compare/' + merge + '...' + tip + '?per_page=1&page=2']: { merge_base_commit: { sha: merge } },
      'actions/runs/555/artifacts?per_page=100': { total_count: artifactList.length, artifacts: artifactList },
    };
    const prefix = '/repos/' + repo + '/';
    return async url => {
      assert.ok(url.startsWith(prefix));
      const resource = url.slice(prefix.length);
      return reads[resource] ?? readObjects(repo, resource);
    };
  };
  const prefix = '/repos/' + repo + '/';
  const checked = await readQualifiedQualityAttemptJobs(
    makeRequest(baseJobs()), run, prefix + route, () => report);
  const attested = attestPrRustQuality(head, { workflow_runs: [run] }, checked);
  assert.equal(attested.status, 'pass');
  assert.equal(attested.receipt.kind, 'pr_rust_affected_quality_execution_v1');
  assert.deepEqual(attested.receipt.selected_ids, selectedIds);
  assert.deepEqual(attested.receipt.rust_selected_ids, ['rust-format', 'rust-clippy', 'rust-test-unit']);
  assert.deepEqual(attested.receipt.inventory_selected_ids, ['test-isolation-selftest', 'run-store-inventory']);

  const sc02 = {
    criterion: 'SC-02',
    text: 'Non-vanished procfs errors (`EACCES`, `EPERM`, `EIO`, `ErrorKind::PermissionDenied`) remain fail-closed (`Err`) preserving the underlying `std::io::Error`, and all affected Rust and inventory Quality Gates pass at PR HEAD.',
  };
  const fullSc = { criterion: 'SC-03', text: 'Exact-head Rust coverage/Quality completes successfully.' };
  assert.equal(validRustQualityReceipt(attested.receipt, head, sc02), true);
  assert.equal(validRustQualityReceipt(attested.receipt, head, fullSc), false);
  const enforced = enforcePrRustQuality({
    stage: 'pr', target_ref: head, requirement_body: '',
    criteria: [sc02, fullSc], pr_rust_quality: attested,
  }, {
    criteria: [
      { criterion: 'SC-02', result: 'Pass', evidence: [{ type: 'source', value: 'native.rs' }] },
      { criterion: 'SC-03', result: 'Pass', evidence: [{ type: 'source', value: 'coverage' }] },
    ],
  });
  assert.equal(enforced.criteria[0].result, 'Pass');
  assert.equal(enforced.criteria[1].result, 'Pending');

  // Negative 1: unverified/forged jobs bypassing readQualifiedQualityAttemptJobs fail closed.
  assert.equal(attestPrRustQuality(head, { workflow_runs: [run] }, { total_count: baseJobs().length, jobs: baseJobs() }).status, 'pending');

  // Negative 2: missing selected row fails closed.
  const missingRowJobs = baseJobs().filter(j => j.id !== 14);
  await assert.rejects(
    readQualifiedQualityAttemptJobs(makeRequest(missingRowJobs), run, prefix + route, () => report),
    /matrix job set differs/);

  // Negative 3: failed selected row fails closed.
  const failedRowJobs = baseJobs();
  failedRowJobs[1].steps[2].conclusion = 'failure';
  await assert.rejects(
    readQualifiedQualityAttemptJobs(makeRequest(failedRowJobs), run, prefix + route, () => report),
    /unsuccessful Gate/);

  // Negative 4: wrong head or wrong base in sealed plan fails closed.
  await assert.rejects(
    readQualifiedQualityAttemptJobs(makeRequest(baseJobs()), run, prefix + route, () => ({ ...report, head: tip })),
    /corrupt plan/);
  await assert.rejects(
    readQualifiedQualityAttemptJobs(makeRequest(baseJobs()), run, prefix + route, () => ({ ...report, base: tip })),
    /corrupt plan/);

  // Negative 5: forged/stale reportDigest fails closed.
  await assert.rejects(
    readQualifiedQualityAttemptJobs(makeRequest(baseJobs()), run, prefix + route, () => ({ ...report, reportDigest: 'f'.repeat(64) })),
    /corrupt plan/);
});

test('cross-attempt failed-jobs rerun authenticates reused scope and plan artifact while failing closed on tampering (#5529)', () => {
  // Build an attempt-1 sealed plan reused in attempt 2 (failed-jobs / single-job rerun).
  const ids = ['alpha', 'beta'];
  const baseIdentity = { ...identity, attempt: '1' };
  const nested = { repo: baseIdentity.repo, base: baseIdentity.base, head: baseIdentity.head, selectedIds: ids };
  const rawReport = {
    schemaVersion: 1, enforcement: 'atomic', ...baseIdentity, selectedIds: ids,
    baseline: { ...nested, policySha: baseIdentity.policySha },
    candidate: { ...nested, policySha: baseIdentity.head },
    comparison: { blockers: [], changes: [] },
    matrix: { include: ids.map(gateId => ({ kind: 'gate', ids: [gateId], id: gateId, runsOn: 'ubuntu-24.04' })) },
    inline: [
      { id: 'web-aggregate', job: 'web-check', steps: ['Enforce results'], decision: 'required' },
      { id: 'main-web-dist', job: 'web-dist', steps: ['Build Web dist'], decision: 'required' },
    ],
  };
  const reportDigest = digest(rawReport);
  const report = { ...rawReport, reportDigest };
  const expected = { ...identity, attempt: '2', planAttempt: '1', reportDigest };
  const run = {
    id: 100, run_attempt: 2, head_sha: report.head, repository: { full_name: report.repo },
    path: '.github/workflows/ci-quality.yml', event: report.event, status: 'completed', conclusion: 'success',
  };
  const makeJob = (name, ordinal, steps, attemptNum, startedAt, completedAt) => ({
    id: ordinal, name, run_id: 100, run_attempt: attemptNum, head_sha: report.head,
    status: 'completed', conclusion: 'success', labels: ['ubuntu-24.04'],
    started_at: startedAt, completed_at: completedAt,
    steps: steps.map((stepName, i) => ({
      name: stepName, number: i + 1, status: 'completed', conclusion: 'success',
      started_at: startedAt, completed_at: completedAt,
    })),
  });
  const scopeSteps = [
    `Bind protected Quality policy [${identity.policySha}]`,
    'Plan exact-source Quality Gates and producers',
    `Preserve exact-source Quality plan [${reportDigest}]`,
  ];
  const priorScope = makeJob('scope', 10, scopeSteps, 1, '2026-12-01T12:00:00Z', '2026-12-01T12:02:00Z');
  const clonedScope = makeJob('scope', 210, scopeSteps, 2, '2026-12-01T12:00:00Z', '2026-12-01T12:02:00Z');
  const jobs = [
    clonedScope,
    makeJob(`Gate alpha [${reportDigest}]`, 211, ['Verify required execution capabilities', 'Execute Gate alpha'], 2, '2026-12-01T12:02:10Z', '2026-12-01T12:04:00Z'),
    makeJob(`Gate beta [${reportDigest}]`, 212, ['Verify required execution capabilities', 'Execute Gate beta'], 2, '2026-12-01T12:10:00Z', '2026-12-01T12:12:00Z'),
    makeJob('atomic-receipts', 999, ['Authenticate planned Gate jobs'], 2, '2026-12-01T12:12:10Z', '2026-12-01T12:12:30Z'),
    makeJob('web-check', 1000, ['Enforce results'], 2, '2026-12-01T12:12:35Z', '2026-12-01T12:12:40Z'),
    makeJob('web-dist', 1001, ['Build Web dist'], 2, '2026-12-01T12:12:45Z', '2026-12-01T12:14:00Z'),
  ];
  const artifacts = {
    total_count: 2,
    artifacts: [
      {
        id: 501, name: 'quality-impact-100-1', expired: false, size_in_bytes: 1024,
        workflow_run: { id: 100, head_sha: report.head },
        created_at: '2026-12-01T12:01:30Z', digest: 'sha256:' + 'a'.repeat(64),
      },
      {
        id: 502, name: 'nession-web-dist-2', expired: false, size_in_bytes: 2048,
        workflow_run: { id: 100, head_sha: report.head },
        created_at: '2026-12-01T12:13:30Z', digest: 'sha256:' + 'b'.repeat(64),
      },
    ],
  };

  // Positive 1: resolvePlanArtifact & verifyCompletedAttempt succeed for reused scope (attempt 1 -> 2).
  const resolved = resolvePlanArtifact(artifacts, clonedScope, run, report.head);
  assert.equal(resolved.planAttempt, '1');
  assert.equal(resolved.artifact.id, 501);
  const completed = verifyCompletedAttempt({ report, expected, run, jobs, artifacts, priorScope });
  assert.equal(completed.executedCount, 2);
  assert.deepEqual(completed.artifacts.map(a => a.name).sort(), ['nession-web-dist-2', 'quality-impact-100-1']);

  // Negative 1: missing priorScope fails closed when planAttempt < run.run_attempt.
  assert.throws(
    () => verifyMatrix({ report, expected, run, jobs }),
    /missing authenticated prior-attempt scope job/);

  // Negative 2: future planAttempt (> run.run_attempt) fails closed.
  assert.throws(
    () => verifyReusedScope({ scope: clonedScope, run, planAttempt: '3', policySha: identity.policySha, reportDigest, priorScope }),
    /reused Quality plan attempt must precede/);

  // Negative 3: priorScope timestamp mismatch (scope actually re-ran, not cloned) fails closed.
  assert.throws(
    () => verifyMatrix({ report, expected, run, jobs, priorScope: { ...priorScope, started_at: '2026-12-01T11:59:00Z' } }),
    /cloned scope started_at does not match/);
  assert.throws(
    () => verifyMatrix({ report, expected, run, jobs, priorScope: { ...priorScope, completed_at: '2026-12-01T12:02:01Z' } }),
    /cloned scope completed_at does not match/);

  // Negative 4: priorScope policy or digest mismatch fails closed.
  assert.throws(
    () => verifyMatrix({
      report, expected, run, jobs,
      priorScope: { ...priorScope, steps: priorScope.steps.slice(1) },
    }),
    /Bind protected Quality policy/);

  // Negative 5: stale attempt-1 artifact rejected when scope re-ran in attempt 2 (newer window).
  const freshAttempt2Scope = makeJob('scope', 210, scopeSteps, 2, '2026-12-01T12:15:00Z', '2026-12-01T12:16:00Z');
  assert.throws(
    () => resolvePlanArtifact(artifacts, freshAttempt2Scope, run, report.head),
    /missing\/duplicate artifact quality-impact-100-<attempt>/);

  // Negative 6: expired artifact fails closed.
  const expiredArtifacts = {
    total_count: 1,
    artifacts: [{ ...artifacts.artifacts[0], expired: true }],
  };
  assert.throws(
    () => resolvePlanArtifact(expiredArtifacts, clonedScope, run, report.head),
    /ERR_ASSERTION/);

  // Negative 7: future-attempt artifact suffix ignored/rejected by resolveAttemptArtifact.
  const futureArtifact = {
    total_count: 1,
    artifacts: [{ ...artifacts.artifacts[0], name: 'quality-impact-100-3' }],
  };
  assert.throws(
    () => resolveAttemptArtifact(futureArtifact, 'quality-impact-100-', clonedScope, run, report.head),
    /missing\/duplicate artifact quality-impact-100-<attempt>/);
});

test('Loose-mode squash merge with advanced pr.base.sha recovers sealed eventBase and fails closed on invalid lineage or tree tampering', async () => {
  const f=fixture();
  const {roots,read:readObjects}=sourceReads(f);
  const {repo,base:eventBase,head,policySha}=f.expected;
  const advancedBase=id('5'), merge=id('6'), tip=id('b');
  const route='actions/runs/100/attempts/2/jobs?per_page=100';
  const repository={full_name:repo};
  roots.set(eventBase,roots.get(policySha));
  const pr={number:5632,state:'closed',created_at:'2026-12-01T11:00:00Z',merged_at:'2026-12-01T12:03:00Z',
    merge_commit_sha:merge,head:{sha:head,ref:'feat/preload',repo:repository},
    base:{sha:advancedBase,ref:'main',repo:repository}};
  Object.assign(f.run,{status:'completed',conclusion:'success',head_repository:repository,
    head_branch:pr.head.ref,created_at:'2026-12-01T12:00:00Z',pull_requests:[]});
  f.jobs[0].steps.unshift({...f.jobs[0].steps[0],name:'Bind protected Quality policy ['+policySha+']'});
  const artifact={id:48,name:'quality-impact-100-2',expired:false,size_in_bytes:12,
    created_at:'2026-12-01T12:01:00Z',digest:'sha256:'+'b'.repeat(64),
    workflow_run:{id:100,head_sha:head}};
  // GitHub squash-merged behind head onto advancedBase, updating pr.base.sha = advancedBase
  // and producing a legitimately different merge tree (combining advancedBase + PR diff).
  const committed={sha:merge,tree:{sha:id('7')},parents:[{sha:advancedBase}]};
  const headCommit={sha:head,tree:{sha:id('c')}};
  const compare=(left,right)=>'compare/'+left+'...'+right+'?per_page=1&page=2';
  const reads={
    [route]:{total_count:f.jobs.length,jobs:f.jobs},
    ['pulls/'+pr.number]:pr,
    ['commits/'+head+'/pulls?per_page=100']:[pr],
    ['git/commits/'+merge]:committed,
    ['git/commits/'+head]:headCommit,
    'branches/main':{name:'main',protected:true,commit:{sha:tip}},
    // head is behind advancedBase (merge-base is eventBase, NOT advancedBase).
    [compare(advancedBase,head)]:{merge_base_commit:{sha:eventBase}},
    // Authenticated sealed eventBase is an ancestor of both head and advancedBase.
    [compare(eventBase,head)]:{merge_base_commit:{sha:eventBase}},
    [compare(eventBase,advancedBase)]:{merge_base_commit:{sha:eventBase}},
    [compare(merge,tip)]:{merge_base_commit:{sha:merge}},
    'actions/runs/100/artifacts?per_page=100':{total_count:1,artifacts:[artifact]},
  };
  const prefix='/repos/'+repo+'/';
  const request=async url=>{
    assert.ok(url.startsWith(prefix));
    const resource=url.slice(prefix.length);
    return reads[resource]??readObjects(repo,resource);
  };
  const loadPlan=(item,filename)=>{
    assert.equal(item.id,artifact.id);
    assert.equal(filename,'quality-impact.json');
    return f.report;
  };
  const observe=(loader=loadPlan)=>readQualifiedQualityAttemptJobs(request,f.run,prefix+route,loader,[]);

  // Positive: Loose squash onto GitHub-advanced pr.base.sha succeeds with full ancestry proof.
  const recovered=await observe();
  assert.deepEqual(observedAtomicGateJobs(f.run,recovered.jobs).gates.map(g=>g.id),['alpha','beta']);

  // Negative 1: Up-to-date exact squash (headIncludesBase === true) still rejects tampered tree.
  reads[compare(advancedBase,head)]={merge_base_commit:{sha:advancedBase}};
  await assert.rejects(observe(),/protected merge tree differs from the reviewed head/);
  reads[compare(advancedBase,head)]={merge_base_commit:{sha:eventBase}};

  // Negative 2: Unadvanced parent (parents[0] === sealed eventBase) cannot skip tree check.
  committed.parents=[{sha:eventBase}];
  await assert.rejects(observe(),/merged Quality parents differ/);
  committed.parents=[{sha:advancedBase}];

  // Negative 3: Sealed eventBase not an ancestor of head fails closed.
  reads[compare(eventBase,head)]={merge_base_commit:{sha:id('8')}};
  await assert.rejects(observe(),/merged Quality parents differ/);
  reads[compare(eventBase,head)]={merge_base_commit:{sha:eventBase}};

  // Negative 4: Sealed eventBase not an ancestor of pr.base.sha fails closed.
  reads[compare(eventBase,advancedBase)]={merge_base_commit:{sha:id('8')}};
  await assert.rejects(observe(),/merged Quality parents differ/);
  reads[compare(eventBase,advancedBase)]={merge_base_commit:{sha:eventBase}};

  // Negative 5: Unrelated merge parent (not descending from pr.base.sha) fails closed.
  const unrelatedParent=id('9');
  committed.parents=[{sha:unrelatedParent}];
  reads[compare(advancedBase,unrelatedParent)]={merge_base_commit:{sha:id('8')}};
  await assert.rejects(observe(),/merged Quality parents differ/);
  committed.parents=[{sha:advancedBase}];

  // Negative 6: Corrupt or expired sealed plan artifact fails closed.
  await assert.rejects(observe(async()=>({...f.report,base:tip})),/corrupt historical Quality plan/);
  artifact.expired=true;
  await assert.rejects(observe(),/artifact/);
  artifact.expired=false;

  // Negative 7: 2-parent merge where head does not include pr.base.sha fails closed.
  committed.parents=[{sha:advancedBase},{sha:head}];
  await assert.rejects(observe(),/merged Quality parents differ/);
  committed.parents=[{sha:advancedBase}];

  // Restored state succeeds cleanly again.
  const restored=await observe();
  assert.deepEqual(observedAtomicGateJobs(f.run,restored.jobs).gates.map(g=>g.id),['alpha','beta']);
});

test('force-pushed predecessor PR Quality recovery verifies complete GraphQL chain and fails closed on every negative case', async () => {
  const f=fixture();
  const {roots,read:readObjects}=sourceReads(f);
  const {repo,base:eventBase,head,policySha}=f.expected;
  const advancedBase=id('5'), finalHead=id('6'), middle=id('7'), tip=id('b');
  const route='actions/runs/100/attempts/2/jobs?per_page=100';
  const repository={full_name:repo};
  roots.set(eventBase,roots.get(policySha));
  const pr={number:5800,state:'closed',created_at:'2026-12-01T11:00:00Z',merged_at:'2026-12-01T12:03:00Z',
    merge_commit_sha:id('9'),head:{sha:finalHead,ref:'feat/5790-pull-policy',repo:repository},
    base:{sha:advancedBase,ref:'main',repo:repository}};
  Object.assign(f.run,{status:'completed',conclusion:'success',head_repository:repository,
    head_branch:pr.head.ref,created_at:'2026-12-01T12:00:00Z',pull_requests:[]});
  f.jobs[0].steps.unshift({...f.jobs[0].steps[0],name:'Bind protected Quality policy ['+policySha+']'});
  const artifact={id:49,name:'quality-impact-100-2',expired:false,size_in_bytes:12,
    created_at:'2026-12-01T12:01:00Z',digest:'sha256:'+'c'.repeat(64),
    workflow_run:{id:100,head_sha:head}};
  const compare=(left,right)=>'compare/'+left+'...'+right+'?per_page=1&page=2';
  const reads={
    [route]:{total_count:f.jobs.length,jobs:f.jobs},
    ['pulls/'+pr.number]:pr,
    ['commits/'+head+'/pulls?per_page=100']:[],
    'branches/main':{name:'main',protected:true,commit:{sha:tip}},
    [compare(eventBase,head)]:{merge_base_commit:{sha:eventBase}},
    [compare(eventBase,advancedBase)]:{merge_base_commit:{sha:eventBase}},
    'actions/runs/100/artifacts?per_page=100':{total_count:1,artifacts:[artifact]},
  };
  const prefix='/repos/'+repo+'/';
  const request=async url=>{
    assert.ok(url.startsWith(prefix));
    const resource=url.slice(prefix.length);
    return reads[resource]??readObjects(repo,resource);
  };
  const loadPlan=(item,filename)=>{
    assert.equal(item.id,artifact.id);
    assert.equal(filename,'quality-impact.json');
    return f.report;
  };
  const chain=[
    {__typename:'HeadRefForcePushedEvent',beforeCommit:{oid:head},afterCommit:{oid:middle}},
    {__typename:'HeadRefForcePushedEvent',beforeCommit:{oid:middle},afterCommit:{oid:finalHead}},
  ];
  const validTimeline={number:5800,merged:true,state:'MERGED',head_ref_oid:finalHead,has_next_page:false,nodes:chain};
  const runWith=(ctx,loader=loadPlan)=>readQualifiedQualityAttemptJobs(
    request,f.run,prefix+route,loader,[],ctx ? {forcePushContext:ctx} : {});

  // Positive: empty run.pull_requests and commits/<head>/pulls succeeds with valid forcePushContext.
  const ok=await runWith({prNumber:5800,headSha:finalHead,readTimeline:async()=>validTimeline});
  assert.deepEqual(observedAtomicGateJobs(f.run,ok.jobs).gates.map(g=>g.id),['alpha','beta']);

  // Positive (open moved PR mapping): mappingMoved with empty commits/<head>/pulls also verifies.
  const movedRun={...f.run,pull_requests:[{number:5800,head:{ref:pr.head.ref,sha:finalHead,repo:repository},base:{ref:'main',sha:advancedBase,repo:repository}}]};
  const okMoved=await readQualifiedQualityAttemptJobs(
    request,movedRun,prefix+route,loadPlan,[],
    {forcePushContext:{prNumber:5800,headSha:finalHead,readTimeline:async()=>validTimeline}});
  assert.deepEqual(observedAtomicGateJobs(movedRun,okMoved.jobs).gates.map(g=>g.id),['alpha','beta']);

  // Negative 1: missing forcePushContext still fails closed.
  await assert.rejects(runWith(null),/missing or duplicate exact merged PR association/);

  // Negative 2: broken chain fails closed.
  await assert.rejects(runWith({prNumber:5800,headSha:finalHead,readTimeline:async()=>({...validTimeline,nodes:[chain[0]]})}),
    /does not bind run head to PR head/);

  // Negative 3: truncated GraphQL pagination fails closed.
  await assert.rejects(runWith({prNumber:5800,headSha:finalHead,readTimeline:async()=>({...validTimeline,has_next_page:true})}),
    /incomplete/);

  // Negative 4: GraphQL errors fail closed.
  await assert.rejects(runWith({prNumber:5800,headSha:finalHead,readTimeline:async()=>({...validTimeline,errors:[{message:'boom'}]})}),
    /errors/);

  // Negative 5: wrong PR number fails closed.
  await assert.rejects(runWith({prNumber:5800,headSha:finalHead,readTimeline:async()=>({...validTimeline,number:5801})}),
    /PR differs/);

  // Negative 6: wrong head_branch fails closed.
  const savedBranch=pr.head.ref;
  pr.head.ref='feat/other';
  await assert.rejects(runWith({prNumber:5800,headSha:finalHead,readTimeline:async()=>validTimeline}),
    /head branch differs/);
  pr.head.ref=savedBranch;

  // Negative 7: closed-unmerged PR fails closed.
  const savedMerged=pr.merged_at;
  pr.merged_at=null;
  await assert.rejects(runWith({prNumber:5800,headSha:finalHead,readTimeline:async()=>({...validTimeline,merged:false,state:'CLOSED'})}),
    /closed-unmerged/);
  pr.merged_at=savedMerged;

  // Negative 8: unprotected target branch fails closed.
  reads['branches/main'].protected=false;
  await assert.rejects(runWith({prNumber:5800,headSha:finalHead,readTimeline:async()=>validTimeline}),
    /unprotected/);
  reads['branches/main'].protected=true;

  // Negative 9: tampered sealed artifact digest fails closed.
  await assert.rejects(runWith({prNumber:5800,headSha:finalHead,readTimeline:async()=>validTimeline},
    async()=>({...f.report,base:tip})),/corrupt force-pushed Quality plan/);

  // Positive (#5906): force-push chain ending at `middle` followed by normal descendant `finalHead`.
  const { forcePushChainTerminalAfter } = await import('../evidence/quality-attempt.mjs');
  const trailingNodes=[chain[0]];
  assert.equal(forcePushChainTerminalAfter(trailingNodes,head),middle);
  assert.equal(forcePushChainTerminalAfter([...trailingNodes,
    {__typename:'HeadRefForcePushedEvent',beforeCommit:{oid:id('8')},afterCommit:{oid:id('9')}}],head),null);
  reads[compare(middle,finalHead)]={status:'ahead',base_commit:{sha:middle},
    merge_base_commit:{sha:middle},behind_by:0,ahead_by:1};
  const okTrailing=await runWith({prNumber:5800,headSha:finalHead,readTimeline:async()=>({
    ...validTimeline,nodes:trailingNodes})});
  assert.deepEqual(observedAtomicGateJobs(f.run,okTrailing.jobs).gates.map(g=>g.id),['alpha','beta']);

  // Negative (#5906): diverged/non-ancestor trailing comparison or later unrelated force-push fails closed.
  reads[compare(middle,finalHead)]={status:'diverged',base_commit:{sha:middle},
    merge_base_commit:{sha:eventBase},behind_by:1,ahead_by:1};
  await assert.rejects(runWith({prNumber:5800,headSha:finalHead,readTimeline:async()=>({
    ...validTimeline,nodes:trailingNodes})}),/does not bind run head to PR head/);
  reads[compare(middle,finalHead)]={status:'ahead',base_commit:{sha:middle},
    merge_base_commit:{sha:middle},behind_by:0,ahead_by:1};
  await assert.rejects(runWith({prNumber:5800,headSha:finalHead,readTimeline:async()=>({
    ...validTimeline,nodes:[...trailingNodes,
      {__typename:'HeadRefForcePushedEvent',beforeCommit:{oid:id('8')},afterCommit:{oid:id('9')}}]})}),
    /does not bind run head to PR head/);
  delete reads[compare(middle,finalHead)];
});

test('runner producer preflight admission verifies exact step, mode, repo, and fails closed on common.sh', async () => {
  const { approveAutomaticallyQualifiedWorkflow } = await import('../evidence/quality-preflight.mjs');
  const { authenticateLiveWorkflowChange } = await import('./quality-atomic-receipts.mjs');
  const { runnerProducer } = await import('./quality-workflow-admission.mjs');
  const repoName='BestNathan/nession';
  const repository={full_name:repoName};
  const base=id('1'), head=id('2'), oldRunner=id('7'), newRunner=id('8');
  const workflowPath='.github/workflows/release-staging-convergence.yml';
  const reusablePath=repoName+'/.github/workflows/ci-quality-policy-preflight.yml';
  const pr={number:5836,state:'open',merged_at:null,
    head:{sha:head,ref:'feat/5836-parallel-runner',repo:repository},
    base:{sha:base,ref:'main',repo:repository}};
  const qualityRun={id:200,run_attempt:1,head_sha:head,repository,event:'pull_request',
    pull_requests:[{number:5836,head:{sha:head},base:{sha:base}}]};
  const preflightRun={id:101,run_attempt:1,event:'pull_request_target',path:workflowPath,workflow_id:44,
    repository,head_repository:repository,head_branch:pr.head.ref,head_sha:head,
    status:'completed',conclusion:'success',pull_requests:[pr],
    referenced_workflows:[{path:reusablePath+'@'+base,ref:'refs/heads/main',sha:base}]};
  const status={context:'nession/convergence-qualification',state:'success',
    description:'Independent Quality workflow preflight passed',
    target_url:'https://github.com/'+repoName+'/actions/runs/101'};
  const makeStep=(name,number)=>({name,number,status:'completed',conclusion:'success',
    started_at:'2026-12-01T12:00:00Z',completed_at:'2026-12-01T12:00:10Z'});
  const makeJob=(jid,name,steps)=>({id:jid,name,run_id:101,run_attempt:1,head_sha:head,
    status:'completed',conclusion:'success',labels:['ubuntu-24.04'],
    started_at:'2026-12-01T12:00:00Z',completed_at:'2026-12-01T12:01:00Z',
    steps:steps.map((s,i)=>makeStep(s,i+1))});
  const baseInspectSteps=['Authenticate observed planner outputs','Preserve authenticated planner exercise'];
  const jobsWithRunner=[
    makeJob(1,'quality_preflight / inspect',[...baseInspectSteps,'Verify candidate Gate runner contract']),
    makeJob(2,'quality_preflight / automatic_result',['Require the complete protected preflight']),
    makeJob(3,'finish_quality_preflight',['Publish the independent Quality preflight verdict']),
  ];
  const jobsWithoutRunner=[
    makeJob(1,'quality_preflight / inspect',baseInspectSteps),
    ...jobsWithRunner.slice(1),
  ];
  const proofPayload={schemaVersion:1,kind:'quality-planner-qualification',repository:repoName,
    runId:'101',attempt:'1',control:base,active:base,base,candidate:head,source:head,
    workloadRequested:false,selected:1,selectedIds:['alpha'],inline:[],
    matrix:{include:[{kind:'gate',id:'alpha',ids:['alpha'],runsOn:'ubuntu-24.04'}]}};
  const proof={...proofPayload,qualificationDigest:digest(proofPayload)};
  const artifact={id:88,name:'quality-planner-qualification-101-1',expired:false,size_in_bytes:128,
    created_at:'2026-12-01T12:00:30Z',digest:'sha256:'+'c'.repeat(64),
    workflow_run:{id:101,head_sha:head}};
  const tree=entries=>({truncated:false,tree:entries});
  const trees=new Map([
    [base,tree([{path:'gates',type:'tree',mode:'040000',sha:id('d')}])],
    [head,tree([{path:'gates',type:'tree',mode:'040000',sha:id('e')}])],
    [id('d'),tree([{path:'run',type:'blob',mode:'100755',sha:oldRunner}])],
    [id('e'),tree([{path:'run',type:'blob',mode:'100755',sha:newRunner}])],
  ]);
  const makeRead=(jobsList=jobsWithRunner,statusList=[status])=>{
    const table={
      ['pulls/5836']:pr,
      ['commits/'+head+'/statuses?per_page=100']:statusList,
      ['actions/runs/101']:preflightRun,
      ['actions/runs/101/attempts/1']:preflightRun,
      ['actions/workflows/release-staging-convergence.yml']:{id:44,path:workflowPath},
      ['branches/main']:{protected:true,commit:{sha:base}},
      ['compare/'+base+'...main?per_page=1']:{merge_base_commit:{sha:base}},
      ['compare/'+base+'...'+head+'?per_page=1&page=2']:{merge_base_commit:{sha:base}},
      ['actions/runs/101/attempts/1/jobs?per_page=100']:{total_count:jobsList.length,jobs:jobsList},
      ['actions/runs/101/artifacts?per_page=100']:{total_count:1,artifacts:[artifact]},
    };
    return async resource=>{
      if (Object.hasOwn(table,resource)) return table[resource];
      const key=resource.slice(resource.lastIndexOf('/')+1);
      assert.ok(trees.has(key),'unexpected route '+resource);
      return trees.get(key);
    };
  };
  const loadArtifact=(a,filename)=>{
    assert.equal(a.id,artifact.id);
    assert.equal(filename,'quality-planner-qualification.json');
    return proof;
  };
  const approve=approveAutomaticallyQualifiedWorkflow(qualityRun,makeRead(),loadArtifact);
  const req={file:runnerProducer,head,approved:'100755 '+oldRunner,actual:'100755 '+newRunner,source:head};
  assert.equal(await approve(req),true);
  assert.equal(await approve({...req,approved:'100755 '+id('9')}),false);
  assert.equal(await approve({...req,actual:'100755 '+id('9')}),false);
  assert.equal(await approve({...req,source:base,actual:'100755 '+oldRunner}),false);
  assert.equal(await approve({...req,file:'gates/lib/common.sh'}),false);

  // Missing runner contract step in preflight fails closed when requireRunnerContract is true.
  const approveMissingStep=approveAutomaticallyQualifiedWorkflow(
    qualityRun,makeRead(jobsWithoutRunner),loadArtifact);
  await assert.rejects(approveMissingStep(req),/Verify candidate Gate runner contract/);

  // automaticWorkflowReceipt succeeds without the runner step for workflow-only callers.
  const workflowOnly=await automaticWorkflowReceipt(
    {repo:repoName,head,base},pr,makeRead(jobsWithoutRunner),loadArtifact);
  assert.equal(workflowOnly.contractOnly,true);
  await assert.rejects(
    automaticWorkflowReceipt({repo:repoName,head,base,requireRunnerContract:true},
      pr,makeRead(jobsWithoutRunner),loadArtifact),
    /Verify candidate Gate runner contract/,
  );

  // authenticateLiveWorkflowChange supports gates/run with exact mode, approved/actual, and merge base.
  const liveExpected={repo:repoName,event:'pull_request',head,base};
  const liveInput={expected:liveExpected,run:qualityRun,pr,workflowSha:id('f'),
    file:runnerProducer,approved:'100755 '+oldRunner,actual:'100755 '+newRunner};
  assert.equal(await authenticateLiveWorkflowChange(liveInput,makeRead()),true);
  assert.equal(await authenticateLiveWorkflowChange({...liveInput,approved:'100755 '+id('9')},makeRead()),false);
  assert.equal(await authenticateLiveWorkflowChange({...liveInput,actual:'100755 '+id('9')},makeRead()),false);
  assert.equal(await authenticateLiveWorkflowChange({...liveInput,file:'gates/lib/common.sh'},makeRead()),false);
  await assert.rejects(
    authenticateLiveWorkflowChange({...liveInput,expected:{...liveExpected,base:id('9')}},makeRead()),
    /wrong Quality plan merge base/,
  );
  assert.equal(
    await authenticateLiveWorkflowChange({...liveInput,pr:{...pr,base:{...pr.base,ref:'staging'}}},makeRead()),
    false,
  );
});

test('Loose-mode open PR with advanced protected base verifies exact sealed merge-base and fails closed on invalid lineage or tampering (#5856)', async () => {
  const f = fixture();
  const { roots, read: readObjects } = sourceReads(f);
  const { repo, base: sealedBase, head, policySha } = f.expected;
  const observedBase = policySha;
  const newerBase = id('5');
  const tip = id('b');
  const actualMergeBase = id('8');
  const route = 'actions/runs/100/attempts/2/jobs?per_page=100';
  const repository = { full_name: repo };
  const mappingRepository = { id: 1, name: repo.split('/')[1], url: 'https://api.github.com/repos/' + repo };
  const mapping = {
    number: 5856,
    head: { sha: head, ref: 'fix/open-pr-loose', repo: mappingRepository },
    base: { sha: observedBase, ref: 'main', repo: mappingRepository },
  };
  const pr = {
    number: 5856,
    state: 'open',
    created_at: '2026-12-01T11:00:00Z',
    merged_at: null,
    head: { sha: head, ref: 'fix/open-pr-loose', repo: repository },
    base: { sha: observedBase, ref: 'main', repo: repository },
  };
  Object.assign(f.run, {
    status: 'completed',
    conclusion: 'success',
    head_repository: repository,
    head_branch: pr.head.ref,
    created_at: '2026-12-01T12:00:00Z',
    pull_requests: [mapping],
  });
  f.jobs[0].steps.unshift({ ...f.jobs[0].steps[0], name: 'Bind protected Quality policy [' + policySha + ']' });
  const artifact = {
    id: 50,
    name: 'quality-impact-100-2',
    expired: false,
    size_in_bytes: 128,
    created_at: '2026-12-01T12:01:00Z',
    digest: 'sha256:' + 'e'.repeat(64),
    workflow_run: { id: 100, head_sha: head },
  };
  const compare = (left, right) => 'compare/' + left + '...' + right + '?per_page=1&page=2';
  const makeReads = (overrides = {}) => ({
    [route]: { total_count: f.jobs.length, jobs: f.jobs },
    ['pulls/' + pr.number]: pr,
    ['commits/' + head + '/pulls?per_page=100']: [pr],
    'branches/main': { name: 'main', protected: true, commit: { sha: tip } },
    [compare(observedBase, head)]: {
      status: 'diverged', ahead_by: 1, behind_by: 1, merge_base_commit: { sha: sealedBase },
    },
    [compare(observedBase, tip)]: { merge_base_commit: { sha: observedBase } },
    [compare(observedBase, newerBase)]: { merge_base_commit: { sha: observedBase } },
    [compare(newerBase, tip)]: { merge_base_commit: { sha: newerBase } },
    [compare(newerBase, head)]: {
      status: 'diverged', ahead_by: 1, behind_by: 2, merge_base_commit: { sha: sealedBase },
    },
    'actions/runs/100/artifacts?per_page=100': { total_count: 1, artifacts: [artifact] },
    ...overrides,
  });
  const prefix = '/repos/' + repo + '/';
  const makeRequest = (reads, seen = []) => async url => {
    assert.ok(url.startsWith(prefix));
    const resource = url.slice(prefix.length);
    seen.push(resource);
    if (Object.hasOwn(reads, resource)) {
      const value = reads[resource];
      if (value instanceof Error) throw value;
      return value;
    }
    return readObjects(repo, resource);
  };
  const loadPlan = (item, filename) => {
    assert.equal(item.id, artifact.id);
    assert.equal(filename, 'quality-impact.json');
    return f.report;
  };
  const observe = (reads = makeReads(), loader = loadPlan, run = f.run) =>
    readQualifiedQualityAttemptJobs(makeRequest(reads), run, prefix + route, loader, []);

  // Positive 1 (SC-01): exact-base open PR stays unchanged with zero extra lineage API calls.
  const exactReportPayload = {
    schemaVersion: 1, enforcement: 'atomic', ...f.expected,
    base: observedBase,
    selectedIds: ['alpha', 'beta'],
    baseline: { repo, base: observedBase, head, selectedIds: ['alpha', 'beta'], policySha },
    candidate: { repo, base: observedBase, head, selectedIds: ['alpha', 'beta'], policySha: head },
    comparison: { blockers: [], changes: [] },
    matrix: { include: ['alpha', 'beta'].map(gate => ({ kind: 'gate', ids: [gate], id: gate, runsOn: 'ubuntu-24.04' })) },
    inline: [{ id: 'web-aggregate', job: 'web-check', steps: ['Enforce results'], decision: 'required' }],
  };
  delete exactReportPayload.reportDigest;
  const exactDigest = digest(exactReportPayload);
  const exactReport = { ...exactReportPayload, reportDigest: exactDigest };
  const exactJobs = f.jobs.map(job => ({
    ...job,
    name: job.name.replace(f.expected.reportDigest, exactDigest),
    steps: job.steps.map(step => ({ ...step, name: step.name.replace(f.expected.reportDigest, exactDigest) })),
  }));
  const exactSeen = [];
  const exactReads = makeReads({ [route]: { total_count: exactJobs.length, jobs: exactJobs } });
  const exactOk = await readQualifiedQualityAttemptJobs(
    makeRequest(exactReads, exactSeen), f.run, prefix + route, () => exactReport, []);
  assert.equal(observedSealedQualityPlan(f.run, exactOk.jobs).base, observedBase);
  assert.equal(exactSeen.some(r => r.startsWith('pulls/') || r.startsWith('branches/') ||
    r === compare(observedBase, head)), false, 'exact-base open PR must not make extra lineage calls');

  // Positive 2 (SC-01): Loose-mode open PR (pr.base.sha === observedBase) verifies sealed merge-base.
  const ok = await observe();
  assert.deepEqual(observedAtomicGateJobs(f.run, ok.jobs).gates.map(g => g.id), ['alpha', 'beta']);
  assert.equal(observedSealedQualityPlan(f.run, ok.jobs).base, sealedBase);

  // Positive 3 (SC-01): live pr.base.sha advanced further (observedBase <= newerBase <= tip) still verifies.
  const advancedPr = { ...pr, base: { ...pr.base, sha: newerBase } };
  const advancedOk = await observe(makeReads({
    ['pulls/' + pr.number]: advancedPr,
    ['commits/' + head + '/pulls?per_page=100']: [advancedPr],
  }));
  assert.equal(observedSealedQualityPlan(f.run, advancedOk.jobs).base, sealedBase);

  // Negative 1 (SC-02): non-exact older common ancestor rejected (actual merge-base differs).
  await assert.rejects(observe(makeReads({
    [compare(observedBase, head)]: {
      status: 'diverged', ahead_by: 2, behind_by: 2, merge_base_commit: { sha: actualMergeBase },
    },
  })), /not the exact merge-base/);

  // Negative 2 (SC-02): non-behind PR (merge-base === observedBase) rejected.
  await assert.rejects(observe(makeReads({
    [compare(observedBase, head)]: {
      status: 'ahead', ahead_by: 1, behind_by: 0, merge_base_commit: { sha: observedBase },
    },
  })), /not the exact merge-base/);

  // Negative 3 (SC-02): unrelated base (compare throws or lacks merge_base_commit) rejected.
  await assert.rejects(observe(makeReads({
    [compare(observedBase, head)]: new Error('HTTP 404 Not Found'),
  })), /404/);
  await assert.rejects(observe(makeReads({
    [compare(observedBase, head)]: { status: 'diverged', ahead_by: 1, behind_by: 1 },
  })), /not the exact merge-base/);

  // Negative 4 (SC-02): reversed base (status behind, ahead_by=0, behind_by=0, sealedBase === head) rejected.
  await assert.rejects(observe(makeReads({
    [compare(observedBase, head)]: {
      status: 'behind', ahead_by: 0, behind_by: 1, merge_base_commit: { sha: sealedBase },
    },
  })), /not diverged/);
  await assert.rejects(observe(makeReads({
    [compare(observedBase, head)]: {
      status: 'diverged', ahead_by: 0, behind_by: 1, merge_base_commit: { sha: sealedBase },
    },
  })), /not ahead of sealed merge-base/);
  await assert.rejects(observe(makeReads({
    [compare(observedBase, head)]: {
      status: 'diverged', ahead_by: 1, behind_by: 0, merge_base_commit: { sha: sealedBase },
    },
  })), /observed base is not ahead/);
  const reversedPayload = { ...exactReportPayload, base: head };
  const reversedDigest = digest(reversedPayload);
  const reversedReport = { ...reversedPayload, reportDigest: reversedDigest };
  const reversedJobs = f.jobs.map(job => ({
    ...job,
    name: job.name.replace(f.expected.reportDigest, reversedDigest),
    steps: job.steps.map(step => ({ ...step, name: step.name.replace(f.expected.reportDigest, reversedDigest) })),
  }));
  await assert.rejects(
    readQualifiedQualityAttemptJobs(
      makeRequest(makeReads({ [route]: { total_count: reversedJobs.length, jobs: reversedJobs } })),
      f.run, prefix + route, () => reversedReport, []),
    /sealed base equals head/);

  // Negative 5 (SC-02): reversed live pr.base.sha (not descended from observedBase) rejected.
  await assert.rejects(observe(makeReads({
    ['pulls/' + pr.number]: advancedPr,
    ['commits/' + head + '/pulls?per_page=100']: [advancedPr],
    [compare(observedBase, newerBase)]: { merge_base_commit: { sha: sealedBase } },
  })), /does not descend from observed base/);

  // Negative 6 (SC-02): observedBase outside protected target branch rejected.
  await assert.rejects(observe(makeReads({
    [compare(observedBase, tip)]: { merge_base_commit: { sha: sealedBase } },
  })), /observed base is outside protected target/);

  // Negative 7 (SC-02): unprotected target branch rejected.
  await assert.rejects(observe(makeReads({
    'branches/main': { name: 'main', protected: false, commit: { sha: tip } },
  })), /unprotected/);

  // Negative 8 (SC-02): wrong PR head, branch, repo, closed-unmerged, merged, lifetime, and missing association rejected.
  await assert.rejects(observe(makeReads({
    ['pulls/' + pr.number]: { ...pr, head: { ...pr.head, sha: id('9') } },
  })), /open PR head differs/);
  await assert.rejects(observe(makeReads({
    ['pulls/' + pr.number]: { ...pr, head: { ...pr.head, ref: 'feat/other' } },
  })), /open PR head branch differs/);
  await assert.rejects(observe(makeReads({
    ['pulls/' + pr.number]: { ...pr, head: { ...pr.head, repo: { full_name: 'other/repo' } } },
  })), /foreign open PR head repository/);
  await assert.rejects(observe(makeReads(), loadPlan, { ...f.run, head_repository: { full_name: 'other/repo' } }),
    /foreign open-PR Quality run/);
  await assert.rejects(observe(makeReads({
    ['pulls/' + pr.number]: { ...pr, state: 'closed', merged_at: null },
  })), /requires an open PR/);
  await assert.rejects(observe(makeReads({
    ['pulls/' + pr.number]: { ...pr, state: 'closed', merged_at: '2026-12-01T12:05:00Z' },
  })), /requires an open PR/);
  await assert.rejects(observe(makeReads(), loadPlan, { ...f.run, created_at: '2026-12-01T10:00:00Z' }),
    /before the PR/);
  await assert.rejects(observe(makeReads({
    ['commits/' + head + '/pulls?per_page=100']: [],
  })), /missing verified open PR association/);

  // Negative 9 (SC-02): missing or expired artifact rejected.
  await assert.rejects(observe(makeReads({
    'actions/runs/100/artifacts?per_page=100': { total_count: 0, artifacts: [] },
  })), /artifact/);
  await assert.rejects(observe(makeReads({
    'actions/runs/100/artifacts?per_page=100': { total_count: 1, artifacts: [{ ...artifact, expired: true }] },
  })), /artifact/);

  // Negative 10 (SC-02): tampered report payload or forged reportDigest rejected.
  await assert.rejects(observe(makeReads(), () => ({ ...f.report, base: tip })), /corrupt plan/);
  await assert.rejects(observe(makeReads(), () => ({ ...f.report, reportDigest: 'f'.repeat(64) })),
    /plan does not match trusted reportDigest/);

  // Negative 11 (SC-02): policy/producer mismatch rejected BEFORE verifyOpenPlan runs.
  const wrongPolicyPayload = { ...exactReportPayload, base: sealedBase, policySha: id('9'),
    baseline: { ...exactReportPayload.baseline, base: sealedBase, policySha: id('9') },
    candidate: { ...exactReportPayload.candidate, base: sealedBase } };
  const wrongPolicyReport = { ...wrongPolicyPayload, reportDigest: digest(wrongPolicyPayload) };
  await assert.rejects(observe(makeReads(), () => wrongPolicyReport),
    /plan does not match trusted reportDigest/);
  const wrongPolicyJobs = f.jobs.map(job => ({
    ...job,
    name: job.name.replace(f.expected.reportDigest, wrongPolicyReport.reportDigest),
    steps: job.steps.map(step => ({ ...step, name: step.name.replace(f.expected.reportDigest, wrongPolicyReport.reportDigest) })),
  }));
  await assert.rejects(
    readQualifiedQualityAttemptJobs(
      makeRequest(makeReads({ [route]: { total_count: wrongPolicyJobs.length, jobs: wrongPolicyJobs } })),
      f.run, prefix + route, () => wrongPolicyReport, []),
    /plan does not match trusted policySha/);
  const workflowTree = roots.get(id('e')).tree[0];
  const savedWorkflowSha = workflowTree.sha;
  workflowTree.sha = id('f');
  await assert.rejects(
    readQualityAttemptJobs(makeRequest(makeReads()), f.run, prefix + route, [], {
      readArtifact: () => {
        throw new Error('verifyOpenPlan must not run before authenticatePolicy succeeds');
      },
      verifyOpenPlan: () => {
        throw new Error('verifyOpenPlan must not run before authenticatePolicy succeeds');
      },
    }),
    /unreviewed Quality producer/);
  workflowTree.sha = savedWorkflowSha;

  // Negative 12 (SC-02): attempt mismatch rejected.
  await assert.rejects(observe(makeReads(), () => ({ ...f.report, attempt: '1' })),
    /plan does not match trusted attempt/);
  await assert.rejects(observe(makeReads({
    'actions/runs/100/artifacts?per_page=100': {
      total_count: 1, artifacts: [{ ...artifact, name: 'quality-impact-100-1' }],
    },
  })), /plan does not match trusted attempt/);
});

test('deterministic replay of PR #5852 / Issue #5850 Loose-mode open-PR Quality attempt qualifies exact-HEAD acceptance without rebase (#5856)', async () => {
  const { attestPrRequiredQuality, attestPrWebQuality, validWebQualityReceipt } =
    await import('../acceptance-pr-web-quality-receipt.mjs');
  const repo = 'BestNathan/nession';
  const repository = { full_name: repo };
  const mappingRepository = { id: 1, name: 'nession', url: 'https://api.github.com/repos/' + repo };
  const head = '632b7bc71745a1fe83fda1bd2e230835bb617d9f';
  const sealedBase = '950732e46a6d33e839d53ef3bb991b4da6028d38';
  const observedBase = '9b893e7f69b43e74ec0766110eab799ca2d715ea';
  const policySha = observedBase;
  const runId = 52973217499;
  const selectedIds = ['design-system-full', 'web-eslint', 'web-typecheck', 'web-test-unit', 'web-test-integration'];
  const webCheckStep = 'Enforce applicable Quality results at the stable check name';
  const reportPayload = {
    schemaVersion: 1, enforcement: 'atomic', repo, event: 'pull_request',
    base: sealedBase, head, policySha, runId: String(runId), attempt: '1',
    selectedIds,
    baseline: { repo, base: sealedBase, head, selectedIds, policySha },
    candidate: { repo, base: sealedBase, head, selectedIds, policySha: head },
    comparison: { blockers: [], changes: [] },
    matrix: { include: selectedIds.map(gate => ({ kind: 'gate', ids: [gate], id: gate, runsOn: 'ubuntu-24.04' })) },
    inline: [{ id: 'web-aggregate', job: 'web-check', steps: [webCheckStep], decision: 'required' }],
  };
  const reportDigest = digest(reportPayload);
  const report = { ...reportPayload, reportDigest };
  const expected = { repo, event: 'pull_request', base: sealedBase, head, policySha, runId: String(runId), attempt: '1', reportDigest };
  const makeStep = (name, number) => ({
    name, number, status: 'completed', conclusion: 'success',
    started_at: '2026-12-31T13:29:00Z', completed_at: '2026-12-31T13:30:00Z',
  });
  const makeJob = (jid, name, steps) => ({
    id: jid, name, run_id: runId, run_attempt: 1, head_sha: head,
    status: 'completed', conclusion: 'success', labels: ['ubuntu-24.04'],
    started_at: '2026-12-31T13:29:00Z', completed_at: '2026-12-31T13:31:00Z',
    steps: steps.map((s, i) => makeStep(s, i + 1)),
  });
  const makeSkippedJob = (jid, name) => ({
    id: jid, name, run_id: runId, run_attempt: 1, head_sha: head,
    status: 'completed', conclusion: 'skipped', labels: ['ubuntu-24.04'],
    started_at: '2026-12-31T13:31:00Z', completed_at: '2026-12-31T13:31:00Z',
    steps: [],
  });
  const jobs = [
    makeJob(164014042188, 'scope', [
      'Bind protected Quality policy [' + policySha + ']',
      'Classify the exact PR or main-push change',
      'Plan exact-source Quality Gates and producers',
      'Preserve exact-source Quality plan [' + reportDigest + ']',
    ]),
    ...selectedIds.map((gate, i) =>
      makeJob(164015000000 + i, 'Gate ' + gate + ' [' + reportDigest + ']',
        ['Verify required execution capabilities', 'Execute Gate ' + gate])),
    makeJob(164016807415, 'atomic-receipts', ['Authenticate planned Gate jobs']),
    makeSkippedJob(164016850001, 'instruction-check'),
    makeSkippedJob(164016850002, 'workflow-check'),
    makeSkippedJob(164016850003, 'rust-check'),
    makeSkippedJob(164016850004, 'tooling-check'),
    makeJob(164016900000, 'web-tests', ['Confirm selected Web Gate outcomes']),
    makeJob(164017000000, 'web-check', [webCheckStep]),
  ];
  const pr = {
    number: 5852, state: 'open', created_at: '2026-12-31T13:28:53Z', merged_at: null,
    head: { sha: head, ref: 'feat/5850-project-select', repo: repository },
    base: { sha: observedBase, ref: 'main', repo: repository },
  };
  const mapping = {
    number: 5852,
    head: { sha: head, ref: 'feat/5850-project-select', repo: mappingRepository },
    base: { sha: observedBase, ref: 'main', repo: mappingRepository },
  };
  const run = {
    id: runId, run_attempt: 1, name: 'CI / Quality Gate', path: '.github/workflows/ci-quality.yml',
    event: 'pull_request', head_sha: head, head_branch: pr.head.ref,
    created_at: '2026-12-31T13:28:57Z', status: 'completed', conclusion: 'success',
    repository, head_repository: repository, pull_requests: [mapping],
  };
  const artifact = {
    id: 18333158282, name: 'quality-impact-' + runId + '-1', expired: false, size_in_bytes: 2048,
    created_at: '2026-12-31T13:29:30Z',
    digest: 'sha256:c541737759af6f27ce49ce45a13cea1842f44fe40e4e05e667cd54d9b6d4824d',
    workflow_run: { id: runId, head_sha: head },
  };
  const { read: readObjects } = sourceReads({ expected });
  const route = 'actions/runs/' + runId + '/attempts/1/jobs?per_page=100';
  const compare = (left, right) => 'compare/' + left + '...' + right + '?per_page=1&page=2';
  const reads = {
    [route]: { total_count: jobs.length, jobs },
    ['pulls/' + pr.number]: pr,
    ['commits/' + head + '/pulls?per_page=100']: [pr],
    'branches/main': { name: 'main', protected: true, commit: { sha: observedBase } },
    [compare(observedBase, head)]: {
      status: 'diverged', ahead_by: 1, behind_by: 1, merge_base_commit: { sha: sealedBase },
    },
    ['actions/runs/' + runId + '/artifacts?per_page=100']: { total_count: 1, artifacts: [artifact] },
  };
  const prefix = '/repos/' + repo + '/';
  const request = async url => {
    assert.ok(url.startsWith(prefix));
    const resource = url.slice(prefix.length);
    return Object.hasOwn(reads, resource) ? reads[resource] : readObjects(repo, resource);
  };
  const checked = await readQualifiedQualityAttemptJobs(request, run, prefix + route, () => report, []);
  const sealed = observedSealedQualityPlan(run, checked.jobs);
  assert.equal(sealed.base, sealedBase);
  assert.equal(observedAtomicGateJobs(run, checked.jobs).verifierId, 164016807415);

  const reqQuality = attestPrRequiredQuality(head, { workflow_runs: [run] }, checked);
  assert.equal(reqQuality.status, 'pass');
  const webQuality = attestPrWebQuality(head, { workflow_runs: [run] }, checked);
  assert.equal(webQuality.status, 'pass');
  assert.equal(validWebQualityReceipt(webQuality.receipt, head), true);

  // Negative replay control: if compare returns a different merge-base, #5852 fails closed.
  reads[compare(observedBase, head)] = {
    status: 'diverged', ahead_by: 1, behind_by: 1, merge_base_commit: { sha: id('8') },
  };
  await assert.rejects(
    readQualifiedQualityAttemptJobs(request, run, prefix + route, () => report, []),
    /not the exact merge-base/);
});
