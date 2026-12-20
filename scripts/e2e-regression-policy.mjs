#!/usr/bin/env node
// Owner: #2323. Main-owned pure scheduling and Staging ancestry admission.
// A branch ref is NOT a deployed-environment attestation; callers must supply
// independently authenticated source/digest identity (#1616) for remote Staging.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';

const SHA = /^[0-9a-f]{40}$/;
const LANE = /^[a-z][a-z0-9-]{0,62}$/;
export const DEFAULT_INTERVALS = Object.freeze({ staging: 2, main: 12 });

// Owner of trusted Main Full Regression source events (#3465).
// New runs are periodic Main diagnostics or explicit manual investigations,
// never implicit convergence/merge Gates. Retain 'push' ONLY to authenticate
// historical source observations created by the former immediate-Main route;
// no push trigger is installed in the current Full workflow. Consumers share
// this event allowlist rather than silently dropping legacy evidence.
export const TRUSTED_MAIN_FULL_EVENTS = Object.freeze(['schedule', 'workflow_dispatch', 'push']);

export function isTrustedMainFullEvent(event) {
  return TRUSTED_MAIN_FULL_EVENTS.includes(event);
}

export function interval(value, fallback) {
  const raw = value == null || value === '' ? String(fallback) : String(value);
  if (!/^[1-9][0-9]*$/.test(raw)) throw new Error('invalid E2E interval: expected positive whole hours');
  const hours = Number(raw);
  if (!Number.isSafeInteger(hours) || hours > 168) {
    throw new Error('invalid E2E interval: must be in 1..168 hours');
  }
  return hours;
}

export function config(env = process.env) {
  const staging = interval(env.E2E_STAGING_INTERVAL_HOURS, DEFAULT_INTERVALS.staging);
  const main = interval(env.E2E_MAIN_INTERVAL_HOURS, DEFAULT_INTERVALS.main);
  const text = env.E2E_STAGING_LANE_INTERVALS_JSON || '{}';
  let obj;
  try { obj = JSON.parse(text); }
  catch { throw new Error('invalid E2E_STAGING_LANE_INTERVALS_JSON'); }
  if (!obj || typeof obj !== 'object' || Array.isArray(obj)) {
    throw new Error('lane interval overrides must be an object');
  }
  const lanes = {};
  for (const [name, hours] of Object.entries(obj)) {
    if (!LANE.test(name) || typeof hours !== 'number') {
      throw new Error('invalid staging lane interval override');
    }
    lanes[name] = interval(hours, staging);
  }
  return { main, staging, lanes };
}

// The hourly cron is a wake-up signal only. Compute cadence from the last real
// scheduled Full job completion so delayed/dropped ticks recover automatically.
// Legacy admission retained until the workflow-only migration switches to
// admit-main-history. Do not remove before that router change is merged.
export function isDue(now,hours){
  const parsed=new Date(now);
  if(!Number.isFinite(parsed.getTime()))throw Error('invalid schedule timestamp');
  if(!Number.isSafeInteger(hours)||hours<1||hours>168)throw Error('invalid interval');
  return Math.floor(parsed.getTime()/3600000)%hours===0;
}

export function mainScheduleDecision({now,intervalHours,lastFullCompletedAt=null,fullInFlight=false}){
  const nowMs=Date.parse(now);
  if(!Number.isFinite(nowMs))throw new Error('invalid schedule timestamp');
  if(!Number.isSafeInteger(intervalHours)||intervalHours<1||intervalHours>168)
    throw new Error('invalid interval');
  if(typeof fullInFlight!=='boolean')throw Error('invalid Full Regression in-flight state');
  const common={interval_hours:intervalHours,last_full_completed_at:null,next_due_at:null,run:false};
  if(fullInFlight)return {...common,decision:'FULL_IN_FLIGHT',reason:'an actual Full job is queued or running'};
  if(lastFullCompletedAt==null||lastFullCompletedAt===''){
    return {...common,decision:'ELIGIBLE',run:true,reason:'NO_SCHEDULED_FULL_HISTORY',
      next_due_at:new Date(nowMs).toISOString()};
  }
  const lastMs=Date.parse(lastFullCompletedAt);
  if(!Number.isFinite(lastMs))throw Error('invalid last Full completion timestamp');
  const nextMs=lastMs+intervalHours*3600000;
  const lastIso=new Date(lastMs).toISOString();
  const nextIso=new Date(nextMs).toISOString();
  if(nowMs>=nextMs)return {...common,decision:'ELIGIBLE',run:true,reason:'INTERVAL_ELAPSED',
    last_full_completed_at:lastIso,next_due_at:nextIso};
  return {...common,decision:'NOT_DUE',reason:'INTERVAL_NOT_ELAPSED',
    last_full_completed_at:lastIso,next_due_at:nextIso};
}

const REPO='BestNathan/nession';
export const FULL_WORKFLOW_PATH='.github/workflows/e2e-full-regression.yml';
export const FULL_WORKFLOW_NAME='E2E / Full Regression';

// GitHub exposes the rendered `run-name` through `display_title`; some API
// shapes also copy it into `name`, while older runs carry the static workflow
// name. The dynamic title is the only REST evidence of the dispatch target:
// `head_branch` stays `main` for every workflow_dispatch because it describes
// the workflow-definition ref, not the ref/PR the Full suite runs against.
// `Manual Admission main@<sha>` is the explicit trusted fallback for the
// unreliable schedule. It reuses this same policy and is bound to the exact
// dispatch SHA; it is a manual Main Full, never a forged schedule receipt.
const FULL_TARGET_TITLE=/^(Convergence Full|Full Regression|Manual Admission) ([^@\s]+)@([0-9a-f]{40}|tip)$/;
const COMMENT_FULL_TITLE=/^Comment E2E #[1-9][0-9]* comment:[1-9][0-9]*$/;
const ACTIVE_FULL_JOB_STATUSES=new Set(['pending','queued','in_progress','waiting','requested']);
const COMPLETED_FULL_JOB_CONCLUSIONS=new Set(
  ['success','failure','cancelled','skipped','timed_out','action_required','neutral','stale']);

function fullRunTitle(run){
  const titles=[run?.display_title,run?.name]
    .filter(value=>typeof value==='string'&&value!=='');
  const dynamic=[...new Set(titles.filter(value=>value!==FULL_WORKFLOW_NAME))];
  if(dynamic.length>1)
    throw Error('conflicting Full run title evidence for workflow run '+run?.id);
  return dynamic.length===1?dynamic[0]:null;
}

// Trusted target authentication for a canonical Main Full source (#4042).
// A dispatch may name any branch or PR in its run-name while `head_branch`
// still reads `main`; treating every trusted event on `main` as Main cadence
// let an in-flight staging Convergence Full abort schedule admission. Unknown
// or contradictory title evidence is an error, never a silent skip.
export function parseFullRunTarget(run){
  if(!isTrustedMainFullEvent(run?.event))
    throw Error('untrusted Full run event for workflow run '+run?.id);
  const title=fullRunTitle(run);
  if(title===null){
    // Runs created before the dynamic run-name existed have no target title.
    // Only schedule/push implicitly target Main; a bare dispatch cannot.
    if(run.event==='schedule'||run.event==='push')
      return {event:run.event,target:'main',ref:'main',targetSha:null,legacy:true};
    throw Error('missing Full run target evidence for workflow dispatch run '+run?.id);
  }
  if(COMMENT_FULL_TITLE.test(title))
    return {event:run.event,target:'other',ref:null,targetSha:null,reason:'comment-pr-routed'};
  if(title.startsWith('Comment E2E '))
    throw Error('malformed Comment E2E Full run title for workflow run '+run?.id);
  const match=FULL_TARGET_TITLE.exec(title);
  if(!match)
    throw Error('unrecognized Full run title for workflow run '+run?.id);
  const [,kind,ref,value]=match;
  const targetSha=value==='tip'?null:value;
  if(run.event==='schedule'||run.event==='push'){
    if(kind!=='Full Regression'||ref!=='main'||targetSha===null||targetSha!==run.head_sha)
      throw Error('conflicting '+run.event+' Full run target evidence for workflow run '+run?.id);
    return {event:run.event,target:'main',ref,targetSha,legacy:false};
  }
  // Explicit manual admission is Main-only and bound to the dispatch SHA.
  // Never treat a malformed/staging manual-admission title as a Main source.
  if(kind==='Manual Admission'){
    if(ref!=='main'||targetSha===null||targetSha!==run.head_sha)
      throw Error('conflicting manual admission Full run target evidence for workflow run '+run?.id);
    return {event:run.event,target:'main',ref,targetSha,legacy:false,manualAdmission:true};
  }
  // workflow_dispatch: only an exact `main` target is Main cadence/manual
  // evidence. Convergence to any other branch and comment-routed PR E2E are
  // distinct source identities even though the workflow definition ran on main.
  if(ref!=='main')
    return {event:run.event,target:'other',ref,targetSha,reason:'dispatched-other-ref'};
  if(targetSha===null)
    throw Error('Main Full dispatch title must bind an immutable SHA for workflow run '+run?.id);
  return {event:run.event,target:'main',ref,targetSha,legacy:kind==='Full Regression'};
}

function canonicalMainFullRun(run){
  return String(run?.path??'').replace(/@refs\/[^\s]+$/,'')===FULL_WORKFLOW_PATH&&
    run.repository?.full_name===REPO&&run.head_repository?.full_name===REPO&&
    run.head_branch==='main'&&isTrustedMainFullEvent(run.event)&&
    Number.isSafeInteger(run.id)&&run.id>0&&
    Number.isSafeInteger(run.run_attempt)&&run.run_attempt>0&&
    SHA.test(run.head_sha??'')&&parseFullRunTarget(run).target==='main';
}

// Only attempt-scoped GitHub job state counts. An admission-only successful
// Workflow Run whose "full" job was skipped cannot reset the cadence.
export async function inspectMainFullHistory({
  repo=REPO,currentRunId,get,pageSize=20,maxPages=9
}){
  if(repo!==REPO||!Number.isSafeInteger(currentRunId)||currentRunId<1||typeof get!=='function')
    throw Error('invalid Main Full history read scope');
  if(!Number.isSafeInteger(pageSize)||pageSize<1||pageSize>20||
    !Number.isSafeInteger(maxPages)||maxPages<1||maxPages>9)
    throw Error('invalid Main Full history scan bounds');
  let lastScheduledFullCompletedAt=null;
  let runsInspected=0;
  let pagesInspected=0;
  let historyBoundaryReached=false;
  for(let page=1;page<=maxPages;page++){
    const q=new URLSearchParams({branch:'main',per_page:String(pageSize),page:String(page)});
    const response=await get('/repos/'+repo+'/actions/workflows/e2e-full-regression.yml/runs?'+q);
    if(!Array.isArray(response?.workflow_runs)||response.workflow_runs.length>pageSize)
      throw Error('invalid or unbounded Main Full workflow history');
    const runs=response.workflow_runs;
    pagesInspected++;
    let foundScheduledFullOnPage=false;
    for(const run of runs){
      runsInspected++;
      // Exclude the admission run currently evaluating its own decision.
      if(run?.id===currentRunId||!canonicalMainFullRun(run))continue;
      const jobsResponse=await get('/repos/'+repo+'/actions/runs/'+run.id+
        '/attempts/'+run.run_attempt+'/jobs?per_page=100');
      if(!Array.isArray(jobsResponse?.jobs)||jobsResponse.jobs.length>100)
        throw Error('invalid or unbounded Full job history');
      const matches=jobsResponse.jobs.filter(job=>job.name==='full');
      if(matches.length===0)continue;
      if(matches.length!==1)throw Error('ambiguous Full job for workflow run '+run.id);
      const job=matches[0];
      if(job.run_id!==run.id||job.run_attempt!==run.run_attempt||job.head_sha!==run.head_sha)
        throw Error('Full job/run attempt identity mismatch for workflow run '+run.id);
      // Even a manual/historical Main Full run blocks overlap while active.
      // GitHub reports 'pending' for queued runs waiting for a runner (#4042);
      // every known non-completed status is in-flight, never completed evidence.
      if(ACTIVE_FULL_JOB_STATUSES.has(job.status)){
        return {lastScheduledFullCompletedAt,fullInFlight:true,
          inFlightRunId:run.id,inFlightRunAttempt:run.run_attempt,
          pagesInspected,runsInspected};
      }
      if(job.status!=='completed')throw Error('unexpected Full job status for workflow run '+run.id);
      if(!COMPLETED_FULL_JOB_CONCLUSIONS.has(job.conclusion))
        throw Error('invalid completed Full job conclusion for workflow run '+run.id);
      // Manual Convergence Full / ad-hoc dispatches may target an old SHA: they
      // block overlap but do not reset the periodic Main cadence. Post-#5378
      // EventBridge-scheduled Main Full runs arrive as `Manual Admission`
      // workflow_dispatch and reset cadence once their `full` job executes (#5533).
      const target=parseFullRunTarget(run);
      const isPeriodicMain=run.event==='schedule'||target.manualAdmission===true;
      if(!isPeriodicMain||job.conclusion==='skipped')continue;
      const startedMs=Date.parse(job.started_at??'');
      const completedMs=Date.parse(job.completed_at??'');
      if(!Number.isFinite(startedMs)||!Number.isFinite(completedMs)||completedMs<startedMs)
        throw Error('invalid actual scheduled Full job timestamps for run '+run.id);
      const completedAt=new Date(completedMs).toISOString();
      if(lastScheduledFullCompletedAt===null||
        completedMs>Date.parse(lastScheduledFullCompletedAt))
        lastScheduledFullCompletedAt=completedAt;
      foundScheduledFullOnPage=true;
    }
    // Runs are returned newest-first. Inspect the whole page for overlapping
    // work, then stop when the latest page containing a real Full is complete.
    if(foundScheduledFullOnPage||runs.length<pageSize){
      historyBoundaryReached=true;
      break;
    }
  }
  // Exhausting the bounded scan is not evidence that no scheduled Full exists.
  // Admission-only ticks can fill the entire window and hide older real Fulls.
  // Never turn an incomplete history read into an immediately eligible run.
  if(!historyBoundaryReached)
    throw Error('HISTORY_EXHAUSTED: Main Full history scan cannot establish due time');
  return {lastScheduledFullCompletedAt,fullInFlight:false,
    inFlightRunId:null,inFlightRunAttempt:null,pagesInspected,runsInspected};
}

function allowedHistoryRequest(path){
  if(typeof path!=='string')return false;
  const runsPrefix='/repos/'+REPO+'/actions/workflows/'+FULL_WORKFLOW_PATH.split('/').pop()+'/runs?';
  if(path.startsWith(runsPrefix))return true;
  const [pathname,query,...rest]=path.split('?');
  if(rest.length||query!=='per_page=100')return false;
  const parts=pathname.split('/');
  const runsAt=parts.indexOf('runs');
  return parts.length===10&&parts[1]==='repos'&&parts[2]==='BestNathan'&&
    parts[3]==='nession'&&parts[4]==='actions'&&runsAt===5&&
    /^[1-9][0-9]*$/.test(parts[6]??'')&&parts[7]==='attempts'&&
    /^[1-9][0-9]*$/.test(parts[8]??'')&&parts[9]==='jobs';
}

async function githubActionsGet(path){
  const token=String(process.env.GH_TOKEN??process.env.GITHUB_TOKEN??'').trim();
  if(!token)throw Error('read-only GitHub Actions token is required for schedule admission');
  if(!allowedHistoryRequest(path))throw Error('refused GitHub API read outside Main Full history scope');
  const response=await fetch('https://api.github.com'+path,{
    method:'GET',
    headers:{Accept:'application/vnd.github+json',Authorization:'Bearer '+token,
      'X-GitHub-Api-Version':'2022-11-28'},
  });
  const body=await response.text();
  if(!response.ok)throw Error('GitHub Actions history API failed with HTTP '+response.status);
  if(body.length>4*1024*1024)throw Error('GitHub Actions history response exceeded size bound');
  try{return JSON.parse(body);}catch{throw Error('GitHub Actions history returned invalid JSON');}
}

export function stagingEligibility({ ready, attested, mainSha, deployedSha, ahead, behind }) {
  if (ready !== true) return { decision: 'NOT_READY' };
  if (attested !== true || !SHA.test(mainSha || '') || !SHA.test(deployedSha || '')) {
    return { decision: 'INDETERMINATE', reason: 'deployed identity not authenticated' };
  }
  if (!Number.isSafeInteger(ahead) || ahead < 0 || !Number.isSafeInteger(behind) || behind < 0) {
    return { decision: 'INDETERMINATE', reason: 'ancestry cannot be proven' };
  }
  if (ahead !== 0) {
    return { decision: 'INDETERMINATE', ahead, behind, reason: 'deployed source is outside pinned Main history' };
  }
  return { decision: 'ELIGIBLE', ahead, behind };
}

export function countAncestry(mainSha, deployedSha, exec = execFileSync) {
  if (!SHA.test(mainSha) || !SHA.test(deployedSha)) throw new Error('untrusted source SHA');
  // Requires complete (non-shallow) Git history; failures cannot turn into skip/pass.
  const count = (range) => {
    const output = exec('git', ['rev-list', '--count', range], { encoding: 'utf8' }).trim();
    if (!/^[0-9]+$/.test(output)) throw new Error('invalid Git ancestry count');
    return Number(output);
  };
  return { ahead: count(mainSha + '..' + deployedSha), behind: count(deployedSha + '..' + mainSha) };
}

async function historySelfTest(){
  const sha='a'.repeat(40);
  const otherSha='4'.repeat(40);
  const scheduleTitle='Full Regression main@'+sha;
  const mkRun=(id,event='schedule',status='completed')=>({
    id,run_attempt:1,status,conclusion:status==='completed'?'success':null,
    path:FULL_WORKFLOW_PATH,event,head_branch:'main',head_sha:sha,
    name:scheduleTitle,display_title:scheduleTitle,
    repository:{full_name:REPO},head_repository:{full_name:REPO},
  });
  const mkDispatch=(id,title,status='completed')=>(
    {...mkRun(id,'workflow_dispatch',status),name:title,display_title:title});
  const mkJob=(id,status='completed',conclusion='skipped',startedAt=null,completedAt=null)=>({
    id:id+1000,name:'full',run_id:id,run_attempt:1,head_sha:sha,status,conclusion,
    started_at:startedAt,completed_at:completedAt,
  });
  const readRuns=runs=>async(requestPath)=>{
    const url=new URL(requestPath,'https://api.github.com');
    if(url.pathname.endsWith('/workflows/e2e-full-regression.yml/runs'))
      return {workflow_runs:runs};
    throw Error('non-Main Full history must not reach job inspection');
  };
  const inspectRuns=(runs,currentRunId=1000)=>inspectMainFullHistory(
    {repo:REPO,currentRunId,get:readRuns(runs)});

  const firstPage=Array.from({length:20},(_,i)=>mkRun(500-i));
  const fullRun=mkRun(470,'schedule','completed');
  const pages=[],jobReads=[];
  const history=await inspectMainFullHistory({repo:REPO,currentRunId:500,pageSize:20,
    get:async(requestPath)=>{
      const url=new URL(requestPath,'https://api.github.com');
      if(url.pathname.endsWith('/workflows/e2e-full-regression.yml/runs')){
        const page=Number(url.searchParams.get('page'));
        pages.push(page);
        return {workflow_runs:page===1?firstPage:page===2?[fullRun]:[]};
      }
      const parts=url.pathname.split('/');
      const runsAt=parts.indexOf('runs');
      const runId=Number(parts[runsAt+1]);
      jobReads.push(runId);
      if(runsAt<0||parts[runsAt+2]!=='attempts'||parts[runsAt+4]!=='jobs')
        throw Error('unexpected history API path: '+requestPath);
      if(runId===470)return {jobs:[mkJob(470,'completed','failure',
        '2026-10-24T00:20:00Z','2026-10-24T01:00:00Z')]};
      return {jobs:[{...mkJob(runId),name:'admit',id:runId+2000},
        mkJob(runId,'completed','skipped')]};
    }
  });
  assert.deepEqual(pages,[1,2]);
  assert.equal(history.lastScheduledFullCompletedAt,'2026-10-24T01:00:00.000Z',
    'a completed failed Full attempt resets cadence but never becomes Pass');
  assert.equal(history.fullInFlight,false);
  assert.equal(history.runsInspected,21);
  assert.equal(jobReads.length,20);
  assert.equal(jobReads.includes(500),false,'the current admission run is not overlapping Full work');

  const activeRun=mkDispatch(900,'Convergence Full main@'+sha,'in_progress');
  const active=await inspectMainFullHistory({repo:REPO,currentRunId:901,
    get:async(requestPath)=>{
      const url=new URL(requestPath,'https://api.github.com');
      if(url.pathname.endsWith('/workflows/e2e-full-regression.yml/runs'))
        return {workflow_runs:[activeRun]};
      return {jobs:[mkJob(900,'in_progress',null,'2026-10-24T02:00:00Z',null)]};
    }
  });
  assert.equal(active.fullInFlight,true,'manual Main Full jobs also prevent overlap');
  assert.equal(active.inFlightRunId,900);

  const mainPush=await inspectMainFullHistory({repo:REPO,currentRunId:903,
    get:async(requestPath)=>{
      const url=new URL(requestPath,'https://api.github.com');
      if(url.pathname.endsWith('/workflows/e2e-full-regression.yml/runs'))
        return {workflow_runs:[mkRun(902,'push','in_progress')]};
      return {jobs:[mkJob(902,'in_progress',null,'2026-10-24T02:00:00Z',null)]};
    }
  });
  assert.equal(mainPush.fullInFlight,true,'exact-Main-SHA push Full prevents periodic overlap');
  assert.equal(mainPush.inFlightRunId,902);

  // Reported regression (#4042): a staging-targeted Convergence Full is
  // pending/in-flight while its run's head_branch is still `main`.
  const stagingTitle='Convergence Full staging@'+otherSha;
  for(const [label,shape] of [
    ['live REST name/display_title', {name:stagingTitle,display_title:stagingTitle}],
    ['static name and dynamic display_title', {name:FULL_WORKFLOW_NAME,display_title:stagingTitle}],
  ]){
    const stagingPendingRun={...mkDispatch(44481564942,stagingTitle,'pending'),...shape};
    const stagingPending=await inspectRuns([stagingPendingRun],44482825473);
    assert.equal(stagingPending.fullInFlight,false,
      'staging-targeted pending Full cannot block Main admission ('+label+')');
    assert.equal(stagingPending.lastScheduledFullCompletedAt,null,
      'staging Full cannot reset Main cadence ('+label+')');
    assert.equal(stagingPending.runsInspected,1,
      'staging-targeted run is counted but filtered ('+label+')');
  }

  // PR-comment routing and any other Convergence ref are equally non-Main.
  const comment=await inspectRuns(
    [mkDispatch(906,'Comment E2E #4258 comment:7070893312','pending')],907);
  assert.equal(comment.fullInFlight,false,'comment-routed PR Full cannot block Main admission');
  assert.equal(comment.runsInspected,1);
  const otherRef=await inspectRuns(
    [mkDispatch(908,'Convergence Full chore/staging-sync-staging-dda91af646af@'+otherSha,
      'in_progress')],909);
  assert.equal(otherRef.fullInFlight,false,'non-main branch Convergence Full cannot block Main admission');
  assert.equal(otherRef.runsInspected,1);

  // Main-targeted workflow_dispatch with pending status blocks overlap (#4042).
  const mainPending=await inspectMainFullHistory({repo:REPO,currentRunId:905,
    get:async(requestPath)=>{
      const url=new URL(requestPath,'https://api.github.com');
      if(url.pathname.endsWith('/workflows/e2e-full-regression.yml/runs'))
        return {workflow_runs:[mkDispatch(904,'Convergence Full main@'+sha,'pending')]};
      return {jobs:[mkJob(904,'pending',null,null,null)]};
    }
  });
  assert.equal(mainPending.fullInFlight,true,'pending Main-targeted Full blocks overlap');
  assert.equal(mainPending.inFlightRunId,904);

  // A completed manual Main Full blocks overlap while running but never
  // resets the periodic schedule cadence.
  const manualComplete={...mkDispatch(910,'Convergence Full main@'+sha,'completed'),
    conclusion:'failure'};
  const manual=await inspectMainFullHistory({repo:REPO,currentRunId:911,
    get:async(requestPath)=>{
      const url=new URL(requestPath,'https://api.github.com');
      if(url.pathname.endsWith('/workflows/e2e-full-regression.yml/runs'))
        return {workflow_runs:[manualComplete]};
      return {jobs:[mkJob(910,'completed','failure',
        '2026-10-24T02:00:00Z','2026-10-24T03:00:00Z')]};
    }
  });
  assert.equal(manual.fullInFlight,false);
  assert.equal(manual.lastScheduledFullCompletedAt,null,
    'manual Main Full never resets periodic cadence');

  // Unknown/conflicting target evidence is an explicit failure, not a skip.
  const ambiguous={...mkDispatch(920,'Convergence Full main@'+sha),
    name:FULL_WORKFLOW_NAME,display_title:FULL_WORKFLOW_NAME};
  await assert.rejects(()=>inspectRuns([ambiguous],921),
    /missing Full run target evidence/);
  const conflict={...mkDispatch(922,'Convergence Full staging@'+otherSha),
    name:'Convergence Full main@'+sha};
  await assert.rejects(()=>inspectRuns([conflict],923),
    /conflicting Full run title evidence/);
  await assert.rejects(()=>inspectRuns([mkDispatch(924,'Convergence Full staging')],925),
    /unrecognized Full run title/);
  const badSchedule={...mkRun(926),name:'Convergence Full staging@'+otherSha,
    display_title:'Convergence Full staging@'+otherSha};
  await assert.rejects(()=>inspectRuns([badSchedule],927),
    /conflicting schedule Full run target evidence/);
  const shaMismatch={...mkRun(928),name:'Full Regression main@'+'b'.repeat(40),
    display_title:'Full Regression main@'+'b'.repeat(40)};
  await assert.rejects(()=>inspectRuns([shaMismatch],929),
    /conflicting schedule Full run target evidence/);
  const badConclusion=mkRun(930);
  await assert.rejects(()=>inspectMainFullHistory({repo:REPO,currentRunId:931,
    get:async(requestPath)=>{
      const url=new URL(requestPath,'https://api.github.com');
      if(url.pathname.endsWith('/workflows/e2e-full-regression.yml/runs'))
        return {workflow_runs:[badConclusion]};
      return {jobs:[mkJob(930,'completed',null)]};
    }
  }),/invalid completed Full job conclusion/);
  const unknownStatus=mkRun(932);
  await assert.rejects(()=>inspectMainFullHistory({repo:REPO,currentRunId:933,
    get:async(requestPath)=>{
      const url=new URL(requestPath,'https://api.github.com');
      if(url.pathname.endsWith('/workflows/e2e-full-regression.yml/runs'))
        return {workflow_runs:[unknownStatus]};
      return {jobs:[mkJob(932,'mystery',null)]};
    }
  }),/unexpected Full job status/);
  const duplicateJobs=mkRun(934);
  await assert.rejects(()=>inspectMainFullHistory({repo:REPO,currentRunId:935,
    get:async(requestPath)=>{
      const url=new URL(requestPath,'https://api.github.com');
      if(url.pathname.endsWith('/workflows/e2e-full-regression.yml/runs'))
        return {workflow_runs:[duplicateJobs]};
      return {jobs:[mkJob(934,'completed','skipped'),
        {...mkJob(934,'completed','skipped'),id:9999}]};
    }
  }),/ambiguous Full job/);

  // Direct title-policy fixtures for both observed REST shapes.
  assert.deepEqual(parseFullRunTarget(mkRun(940,'schedule')),
    {event:'schedule',target:'main',ref:'main',targetSha:sha,legacy:false});
  assert.deepEqual(parseFullRunTarget({...mkRun(946),
    name:FULL_WORKFLOW_NAME,display_title:FULL_WORKFLOW_NAME}),
    {event:'schedule',target:'main',ref:'main',targetSha:null,legacy:true});
  assert.equal(parseFullRunTarget(mkDispatch(941,stagingTitle)).target,'other');
  assert.equal(parseFullRunTarget(
    mkDispatch(942,'Comment E2E #4258 comment:7070893312')).target,'other');
  assert.equal(parseFullRunTarget(
    mkDispatch(943,'Full Regression main@'+sha)).target,'main');
  assert.throws(()=>parseFullRunTarget(mkDispatch(945,'Convergence Full main@tip')),
    /must bind an immutable SHA/);

  // Explicit manual admission (#4042 fallback, #5378 EventBridge scheduler):
  // Main-only, dispatch-SHA bound; blocks overlap and resets periodic cadence
  // when its `full` job actually executes (skipped ticks never reset cadence).
  assert.deepEqual(parseFullRunTarget(mkDispatch(947,'Manual Admission main@'+sha)),
    {event:'workflow_dispatch',target:'main',ref:'main',targetSha:sha,
      legacy:false,manualAdmission:true});
  assert.throws(()=>parseFullRunTarget(mkDispatch(948,'Manual Admission staging@'+otherSha)),
    /conflicting manual admission Full run target evidence/);
  assert.throws(()=>parseFullRunTarget(mkDispatch(949,'Manual Admission main@tip')),
    /conflicting manual admission Full run target evidence/);
  assert.throws(()=>parseFullRunTarget(
    mkDispatch(950,'Manual Admission main@'+'b'.repeat(40))),
    /conflicting manual admission Full run target evidence/);
  await assert.rejects(()=>inspectRuns([{...mkRun(953),
    name:'Manual Admission main@'+sha,
    display_title:'Manual Admission main@'+sha}],954),
    /conflicting schedule Full run target evidence/);

  const manualAdmissionActive=mkDispatch(955,'Manual Admission main@'+sha,'in_progress');
  const manualAdmission=await inspectMainFullHistory({repo:REPO,currentRunId:956,
    get:async(requestPath)=>{
      const url=new URL(requestPath,'https://api.github.com');
      if(url.pathname.endsWith('/workflows/e2e-full-regression.yml/runs'))
        return {workflow_runs:[manualAdmissionActive]};
      return {jobs:[mkJob(955,'in_progress',null,'2026-10-24T02:00:00Z',null)]};
    }
  });
  assert.equal(manualAdmission.fullInFlight,true,'manual admission Full blocks overlap');
  assert.equal(manualAdmission.inFlightRunId,955);
  const manualAdmissionComplete={...mkDispatch(957,'Manual Admission main@'+sha,'completed'),
    conclusion:'failure'};
  const manualAdmissionDone=await inspectMainFullHistory({repo:REPO,currentRunId:958,
    get:async(requestPath)=>{
      const url=new URL(requestPath,'https://api.github.com');
      if(url.pathname.endsWith('/workflows/e2e-full-regression.yml/runs'))
        return {workflow_runs:[manualAdmissionComplete]};
      return {jobs:[mkJob(957,'completed','failure',
        '2026-10-24T02:00:00Z','2026-10-24T03:00:00Z')]};
    }
  });
  assert.equal(manualAdmissionDone.fullInFlight,false);
  assert.equal(manualAdmissionDone.lastScheduledFullCompletedAt,'2026-10-24T03:00:00.000Z',
    'executed manual admission resets periodic cadence post-#5378');
  const manualAdmissionSkipped=mkDispatch(959,'Manual Admission main@'+sha,'completed');
  const manualAdmissionSkipResult=await inspectMainFullHistory({repo:REPO,currentRunId:960,
    get:async(requestPath)=>{
      const url=new URL(requestPath,'https://api.github.com');
      if(url.pathname.endsWith('/workflows/e2e-full-regression.yml/runs'))
        return {workflow_runs:[manualAdmissionSkipped]};
      return {jobs:[mkJob(959,'completed','skipped')]};
    }
  });
  assert.equal(manualAdmissionSkipResult.fullInFlight,false);
  assert.equal(manualAdmissionSkipResult.lastScheduledFullCompletedAt,null,
    'skipped manual admission never resets periodic cadence');

  // Nine full pages of admission-only successful workflow runs must not be
  // mistaken for the initial no-history state and trigger extra Full work.
  let exhaustedPages=0;
  await assert.rejects(()=>inspectMainFullHistory({repo:REPO,currentRunId:9999,
    get:async(requestPath)=>{
      const url=new URL(requestPath,'https://api.github.com');
      if(url.pathname.endsWith('/workflows/e2e-full-regression.yml/runs')){
        const page=Number(url.searchParams.get('page'));
        exhaustedPages++;
        return {workflow_runs:Array.from({length:20},(_,i)=>mkRun(2000-page*20-i))};
      }
      const parts=url.pathname.split('/');
      const runId=Number(parts[parts.indexOf('runs')+1]);
      return {jobs:[mkJob(runId,'completed','skipped')]};
    }
  }),/HISTORY_EXHAUSTED/);
  assert.equal(exhaustedPages,9,'scan remains bounded while failing closed');
  const empty=await inspectMainFullHistory({repo:REPO,currentRunId:9999,
    get:async()=>({workflow_runs:[]})});
  assert.equal(empty.lastScheduledFullCompletedAt,null,
    'a real exhausted API list (rather than scan limit) permits first-run admission');
  await assert.rejects(()=>inspectMainFullHistory({repo:REPO,currentRunId:1,
    get:async()=>({workflow_runs:[]}),pageSize:21}));
  console.log('Main Full schedule recovery: bounded pagination, skipped admission, failed-attempt cadence, in-flight exclusion, and trusted target/title filtering passed');
}


// Per-lane scheduled admission. Every lane must carry the authenticated
// deployed identity from the trusted store; ancestry is supplied by the
// caller and an ambiguous identity is an explicit error, never a skip.
export function stagingLaneAdmission({
  now, mainSha, lanes, cfg, lastAdmitted = {}, inFlight = {}, ancestry = {},
}) {
  const nowMs = Date.parse(now);
  if (!Number.isFinite(nowMs)) throw new Error('invalid schedule timestamp');
  if (!SHA.test(mainSha)) throw new Error('main SHA must be a 40-character hex SHA');
  if (!Array.isArray(lanes) || lanes.length === 0) {
    throw new Error('at least one registered staging lane is required');
  }
  if (!cfg || typeof cfg !== 'object' || !Number.isSafeInteger(cfg.staging)) {
    throw new Error('invalid lane interval configuration');
  }
  const seen = new Set();
  const decisions = [];
  for (const lane of lanes) {
    const environmentId = String(lane?.environment_id ?? '');
    if (!LANE.test(environmentId)) throw new Error('invalid staging lane ' + environmentId);
    if (seen.has(environmentId)) throw new Error('duplicate staging lane ' + environmentId);
    seen.add(environmentId);
    if (lane.attested !== true) {
      decisions.push({ environment_id: environmentId, decision: 'INDETERMINATE',
        reason: 'deployed identity not authenticated' });
      continue;
    }
    const deployedSha = String(lane.deployed_source_sha ?? '');
    if (!SHA.test(deployedSha)) {
      decisions.push({ environment_id: environmentId, decision: 'INDETERMINATE',
        reason: 'deployed source SHA is invalid' });
      continue;
    }
    // A receipt can lag a redeploy. The caller supplies the GitOps desired
    // revision; a mismatch is stale evidence, never a skip or a pass.
    if (lane.desired_sha != null) {
      if (!SHA.test(String(lane.desired_sha))) {
        decisions.push({ environment_id: environmentId, decision: 'INDETERMINATE',
          reason: 'GitOps desired SHA is invalid' });
        continue;
      }
      if (lane.desired_sha !== deployedSha || lane.matches_desired === false) {
        decisions.push({ environment_id: environmentId, decision: 'STALE_ATTESTATION',
          attested_source_sha: deployedSha, desired_source_sha: lane.desired_sha });
        continue;
      }
    }
    const hours = Number.isSafeInteger(cfg.lanes?.[environmentId])
      ? cfg.lanes[environmentId] : cfg.staging;
    if (inFlight[environmentId] === true) {
      decisions.push({ environment_id: environmentId, decision: 'FULL_IN_FLIGHT' });
      continue;
    }
    const last = lastAdmitted[environmentId] ?? null;
    const lastMs = last == null ? null : Date.parse(last);
    if (last != null && !Number.isFinite(lastMs)) {
      throw new Error('invalid last admitted timestamp for ' + environmentId);
    }
    const nextDueMs = lastMs == null ? nowMs : lastMs + hours * 3600000;
    if (nowMs < nextDueMs) {
      decisions.push({ environment_id: environmentId, decision: 'NOT_DUE',
        next_due_at: new Date(nextDueMs).toISOString() });
      continue;
    }
    const counts = ancestry[environmentId] ?? {};
    const eligibility = stagingEligibility({
      ready: lane.ready !== false,
      attested: true,
      mainSha,
      deployedSha,
      ahead: counts.ahead,
      behind: counts.behind,
    });
    decisions.push({
      environment_id: environmentId,
      ...eligibility,
      decision: eligibility.decision === 'ELIGIBLE' ? 'ADMIT' : eligibility.decision,
      next_due_at: new Date(nowMs + hours * 3600000).toISOString(),
    });
  }
  const admitted = decisions.filter((entry) => entry.decision === 'ADMIT');
  return {
    now: new Date(nowMs).toISOString(),
    main_sha: mainSha,
    lanes: decisions,
    admitted: admitted.map((entry) => entry.environment_id),
  };
}

async function selfTest(){
  assert.deepEqual(config({}),{staging:2,main:12,lanes:{}});
  assert.deepEqual(config({E2E_STAGING_INTERVAL_HOURS:'3',E2E_MAIN_INTERVAL_HOURS:'24',
    E2E_STAGING_LANE_INTERVALS_JSON:'{"staging-01":6}'}),
    {staging:3,main:24,lanes:{'staging-01':6}});
  for(const raw of ['-1','0','2.5','abc','169','01'])assert.throws(()=>interval(raw,2));
  assert.throws(()=>config({E2E_STAGING_LANE_INTERVALS_JSON:'[]'}));
  assert.throws(()=>config({E2E_STAGING_LANE_INTERVALS_JSON:'{"../../secret":2}'}));
  // Preserve the existing CLI's contract while the workflow-only router migrates.
  assert.equal(isDue('2026-10-24T00:07:00Z',12),true);
  assert.equal(isDue('2026-10-24T12:07:00Z',12),true);
  assert.equal(isDue('2026-10-24T10:07:00Z',12),false);
  assert.equal(isDue('2026-10-24T10:07:00Z',2),true);
  assert.equal(isDue('2026-10-24T11:07:00Z',2),false);

  const recent=mainScheduleDecision({now:'2026-10-24T20:00:00Z',
    intervalHours:12,lastFullCompletedAt:'2026-10-24T09:00:00Z'});
  assert.equal(recent.decision,'NOT_DUE');
  assert.equal(recent.next_due_at,'2026-10-24T21:00:00.000Z');
  const delayed=mainScheduleDecision({now:'2026-10-24T22:37:00Z',
    intervalHours:12,lastFullCompletedAt:'2026-10-24T09:00:00Z'});
  assert.equal(delayed.decision,'ELIGIBLE');
  assert.equal(delayed.run,true);
  assert.equal(mainScheduleDecision({now:'2026-10-24T10:00:00Z',intervalHours:12}).reason,
    'NO_SCHEDULED_FULL_HISTORY');
  assert.equal(mainScheduleDecision({now:'2026-10-24T22:37:00Z',intervalHours:12,
    lastFullCompletedAt:'2026-10-24T09:00:00Z',fullInFlight:true}).decision,'FULL_IN_FLIGHT');
  assert.throws(()=>mainScheduleDecision({now:'not-a-time',intervalHours:12}));
  assert.throws(()=>mainScheduleDecision({now:'2026-10-24T00:00:00Z',intervalHours:169}));
  assert.throws(()=>mainScheduleDecision({now:'2026-10-24T00:00:00Z',
    intervalHours:12,lastFullCompletedAt:'invalid'}));

  // One owner for the trusted Main Full source policy: both routes of SC-12
  // (scheduled cadence and immediate post-promotion push) plus a manual re-run,
  // and nothing else (a PR-head Full run must never certify Main).
  assert.deepEqual([...TRUSTED_MAIN_FULL_EVENTS],['schedule','workflow_dispatch','push']);
  for(const event of TRUSTED_MAIN_FULL_EVENTS)assert.equal(isTrustedMainFullEvent(event),true);
  for(const event of ['pull_request','pull_request_target','workflow_call','repository_dispatch',undefined])
    assert.equal(isTrustedMainFullEvent(event),false);

  const a='a'.repeat(40),b='b'.repeat(40);
  const eligible=data=>stagingEligibility({ready:true,attested:true,mainSha:a,deployedSha:b,...data});
  assert.equal(eligible({ahead:0,behind:0}).decision,'ELIGIBLE');
  assert.equal(eligible({ahead:0,behind:2}).decision,'ELIGIBLE');
  assert.equal(eligible({ahead:3,behind:1}).decision,'INDETERMINATE');
  assert.equal(eligible({ahead:2,behind:0,attested:false}).decision,'INDETERMINATE');
  assert.equal(eligible({ahead:null,behind:0}).decision,'INDETERMINATE');
  assert.deepEqual(countAncestry(a,b,(_,args)=>args[2]===a+'..'+b?'4\n':'2\n'),{ahead:4,behind:2});
  assert.throws(()=>countAncestry('main',b));
  const laneMain = 'c'.repeat(40);
  const laneCfg = { staging: 2, main: 12, lanes: { 'staging-01': 6 } };
  const laneBase = {
    now: '2026-10-25T04:00:00Z', mainSha: laneMain, cfg: laneCfg,
    lanes: [
      { environment_id: 'staging', deployed_source_sha: 'a'.repeat(40), attested: true },
      { environment_id: 'staging-01', deployed_source_sha: 'b'.repeat(40), attested: true },
    ],
    ancestry: { staging: { ahead: 0, behind: 3 }, 'staging-01': { ahead: 0, behind: 0 } },
  };
  const admission = stagingLaneAdmission(laneBase);
  assert.deepEqual(admission.admitted, ['staging', 'staging-01']);
  assert.equal(admission.lanes[0].decision, 'ADMIT');
  assert.equal(admission.lanes[1].decision, 'ADMIT');
  assert.equal(stagingLaneAdmission({ ...laneBase,
    lanes: [{ environment_id: 'staging', deployed_source_sha: 'a'.repeat(40), attested: false }],
  }).lanes[0].decision, 'INDETERMINATE');
  const stale = stagingLaneAdmission({ ...laneBase,
    lanes: [{ environment_id: 'staging', deployed_source_sha: 'a'.repeat(40), attested: true,
      desired_sha: 'b'.repeat(40) }],
    ancestry: { staging: { ahead: 0, behind: 3 } },
  }).lanes[0];
  assert.equal(stale.decision, 'STALE_ATTESTATION');
  assert.equal(stale.attested_source_sha, 'a'.repeat(40));
  assert.equal(stale.desired_source_sha, 'b'.repeat(40));
  assert.equal(stagingLaneAdmission({ ...laneBase,
    lanes: [{ environment_id: 'staging', deployed_source_sha: 'a'.repeat(40), attested: true,
      desired_sha: 'a'.repeat(40) }],
    ancestry: { staging: { ahead: 0, behind: 3 } },
  }).lanes[0].decision, 'ADMIT');
  assert.equal(stagingLaneAdmission({ ...laneBase,
    lanes: [{ environment_id: 'staging', deployed_source_sha: 'a'.repeat(40), attested: true, ready: false }],
    ancestry: { staging: { ahead: 1, behind: 0 } },
  }).lanes[0].decision, 'NOT_READY');
  const notDue = stagingLaneAdmission({ ...laneBase, lastAdmitted: {
    staging: '2026-10-25T03:30:00Z', 'staging-01': '2026-10-25T03:30:00Z',
  } });
  assert.equal(notDue.lanes[0].decision, 'NOT_DUE');
  assert.equal(notDue.lanes[1].decision, 'NOT_DUE');
  const staggered = stagingLaneAdmission({ ...laneBase, lastAdmitted: {
    staging: '2026-10-25T03:30:00Z', 'staging-01': '2026-10-24T23:00:00Z',
  } });
  assert.equal(staggered.lanes[1].decision, 'NOT_DUE');
  assert.equal(staggered.lanes[1].next_due_at, '2026-10-25T05:00:00.000Z');
  assert.equal(stagingLaneAdmission({ ...laneBase,
    inFlight: { staging: true },
  }).lanes[0].decision, 'FULL_IN_FLIGHT');
  const diverged = stagingLaneAdmission({ ...laneBase,
    lanes: [{ environment_id: 'staging', deployed_source_sha: 'a'.repeat(40), attested: true }],
    ancestry: { staging: { ahead: 2, behind: 2 } },
  }).lanes[0];
  assert.equal(diverged.decision, 'INDETERMINATE');
  assert.throws(() => stagingLaneAdmission({ ...laneBase, mainSha: 'main' }), /40-character/);
  assert.throws(() => stagingLaneAdmission({ ...laneBase, lanes: [] }), /at least one/);
  assert.throws(() => stagingLaneAdmission({ ...laneBase,
    lanes: [{ environment_id: 'Bad Lane', attested: true, deployed_source_sha: 'a'.repeat(40) }],
  }), /invalid staging lane/);
  assert.throws(() => stagingLaneAdmission({ ...laneBase,
    lanes: [laneBase.lanes[0], laneBase.lanes[0]],
  }), /duplicate staging lane/);
  assert.throws(() => stagingLaneAdmission({ ...laneBase,
    lastAdmitted: { staging: 'not-a-time' },
  }), /invalid last admitted timestamp/);

  await historySelfTest();
  console.log('e2e-regression-policy self-test: PASS');
}

async function main(){
  const action=process.argv[2];
  if(action==='self-test')return await selfTest();
  const cfg=config();
  if(action==='admit-main'){
    const due=isDue(new Date(),cfg.main);
    const result={decision:due?'ELIGIBLE':'NOT_DUE',interval_hours:cfg.main};
    if(process.env.GITHUB_OUTPUT){
      fs.appendFileSync(process.env.GITHUB_OUTPUT,
        'run='+String(due)+'\ninterval_hours='+cfg.main+'\n');
    }
    console.log(JSON.stringify(result));
    return;
  }
  if(action==='admit-main-history'){
    const currentRunId=Number(process.env.GITHUB_RUN_ID);
    const history=await inspectMainFullHistory({repo:REPO,currentRunId,get:githubActionsGet});
    const decision=mainScheduleDecision({now:new Date().toISOString(),intervalHours:cfg.main,
      lastFullCompletedAt:history.lastScheduledFullCompletedAt,fullInFlight:history.fullInFlight});
    const result={...decision,history};
    if(process.env.GITHUB_OUTPUT){
      fs.appendFileSync(process.env.GITHUB_OUTPUT,
        'run='+String(decision.run)+'\n'+
        'decision='+decision.decision+'\n'+
        'interval_hours='+cfg.main+'\n'+
        'last_full_completed_at='+(decision.last_full_completed_at??'')+'\n'+
        'next_due_at='+(decision.next_due_at??'')+'\n');
    }
    console.log(JSON.stringify(result));
    return;
  }
  if(action==='staging-admission'){
    const input=JSON.parse(fs.readFileSync(process.argv[3],'utf8'));
    const result=stagingLaneAdmission({now:input.now,mainSha:input.main_sha,
      lanes:input.lanes,cfg:config(process.env),
      lastAdmitted:input.last_admitted??{},inFlight:input.in_flight??{},
      ancestry:input.ancestry??{}});
    console.log(JSON.stringify(result));
    return;
  }
  if(action==='staging-ancestry'){
    const [mainSha,deployedSha]=process.argv.slice(3);
    const counts=countAncestry(mainSha,deployedSha);
    console.log(JSON.stringify(stagingEligibility({
      ready:true,attested:false,mainSha,deployedSha,...counts
    })));
    return;
  }
  throw new Error('usage: self-test | admit-main | admit-main-history | staging-ancestry | staging-admission INPUT_JSON');
}

if(process.argv[1]?.endsWith('e2e-regression-policy.mjs')){
  main().catch(error=>{
    console.error('e2e-regression-policy: '+error.message);
    process.exitCode=2;
  });
}
