#!/usr/bin/env node
// Trusted PR-target status and independent Quality workflow preflight.
// Both callers use the same status transport and exact-HEAD readback.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {execFileSync} from 'node:child_process';
import {inspectQualityWorkflowPr} from './quality-workflow-admission.mjs';

export const QUALIFICATION_CONTEXT = 'nession/convergence-qualification';
const SHA = /^[0-9a-f]{40}$/;
const REPO = 'BestNathan/nession';
const PUBLISHER = 'nession-publisher[bot]';

export function qualificationApi(token, args) {
  if (!token) throw Error('missing GitHub token for PR qualification boundary');
  return JSON.parse(execFileSync('gh', ['api', ...args], {
    encoding:'utf8', maxBuffer:4_000_000, stdio:['ignore','pipe','pipe'],
    env:{...process.env,GH_TOKEN:token},
  }));
}

// Required checks apply to ALL PRs targeting a protected branch.
// Ordinary PRs are not native convergence proposals and need a trusted
// success/not-applicable qualification; source Quality checks remain required.
// Publisher-owned convergence-shaped PRs may ONLY be qualified by the
// independent canonical Controller after source/deploy/Issue verification.
export function classifyPrQualification(pr,otherOpenPrs=[],stagingHeadSha=null) {
  const base=pr?.base?.ref;
  const head=pr?.head?.ref;
  const publisher=pr?.user?.login===PUBLISHER;
  const nativeShape=(base==='main'&&head==='staging') ||
    (base!=='main'&&/^chore\/staging-sync-[a-zA-Z0-9-]+$/.test(head??''));
  const marker=pr?.body?.startsWith('Staging Convergence automated proposal');
  if(!['main','staging'].includes(base) ||
     pr?.base?.repo?.full_name!==REPO ||
     !SHA.test(pr?.head?.sha??'') ||
     pr?.head?.repo?.full_name!==REPO)
    return {state:'failure',reason:'Invalid or foreign PR identity'};
  if(publisher&&(nativeShape||marker)){
    if(nativeShape&&marker&&pr.state==='open'&&!pr.draft)
      return {state:'pending',reason:'Awaiting canonical Convergence qualification'};
    return {state:'failure',reason:'Publisher proposal requires trusted Convergence identity'};
  }
  // Commit statuses are keyed by SHA, not PR identity. A second ordinary PR
  // with the same HEAD must never overwrite a protected native proposal's
  // pending/failing status with a not-applicable success.
  if(!Array.isArray(otherOpenPrs)||otherOpenPrs.length>=100 ||
     (SHA.test(stagingHeadSha??'') && stagingHeadSha===pr.head.sha) ||
     otherOpenPrs.some(other=>other?.number!==pr.number &&
       other?.state==='open' && other?.head?.sha===pr.head.sha &&
       other?.user?.login===PUBLISHER &&
       (
         other?.body?.startsWith('Staging Convergence automated proposal') ||
         (other?.base?.ref==='main'&&other?.head?.ref==='staging') ||
         /^chore\/staging-sync-[a-zA-Z0-9-]+$/.test(other?.head?.ref??'')
       )))
    return {state:'failure',reason:'Shared or unbounded native Convergence HEAD'};
  return {state:'success',reason:'Not a native Convergence PR; ordinary Quality checks apply'};
}

async function qualifyPullRequestEvent(preflightResult) {
  if(process.env.GITHUB_REPOSITORY!==REPO)throw Error('untrusted GitHub repository');
  const event=JSON.parse(fs.readFileSync(process.env.GITHUB_EVENT_PATH,'utf8'));
  if(!['opened','reopened','synchronize','ready_for_review'].includes(event.action) ||
      !Number.isSafeInteger(event.number)||event.number<=0)
    throw Error('invalid pull_request_target qualification wake');
  const pr=qualificationApi(process.env.READ_GITHUB_TOKEN,
    ['repos/'+REPO+'/pulls/'+event.number]);
  if(pr.number!==event.number||pr.state!=='open'||
      pr.head?.sha!==event.pull_request?.head?.sha||
      pr.base?.ref!==event.pull_request?.base?.ref)
    throw Error('stale/foreign event HEAD cannot certify qualification');
  // This bounded complete inventory binds the not-applicable verdict to
  // the absence of ANY open publisher-native PR on the exact same commit.
  const open=qualificationApi(process.env.READ_GITHUB_TOKEN,
    ['repos/'+REPO+'/pulls?state=open&per_page=100']);
  if(!Array.isArray(open)||open.length>=100)
    throw Error('unbounded open PR inventory cannot authorize not-applicable status');
  const stage=qualificationApi(process.env.READ_GITHUB_TOKEN,['repos/'+REPO+'/branches/staging']);
  let {state,reason}=classifyPrQualification(pr,open,stage?.commit?.sha);
  if (state==='success') {
    const read=path=>qualificationApi(process.env.READ_GITHUB_TOKEN,[path]);
    const sameHead=open.filter(other=>other.number!==pr.number && other.head?.sha===pr.head.sha);
    try {
      const changes=(await Promise.all([pr,...sameHead].map(candidate=>inspectQualityWorkflowPr(candidate,read)))).filter(Boolean);
      if (changes.length) {
        const {base,source,exerciseBase}=changes[0];
        assert.equal(pr.base.ref,'main','Quality workflow changes qualify on protected Main');
        assert.equal(base,pr.base.sha,'Quality workflow preflight base differs from PR base');
        assert.equal(base,process.env.GITHUB_SHA,'Quality workflow preflight control is stale');
        assert.equal(base,event.pull_request?.base?.sha,'Quality workflow preflight event base differs');
        assert.equal(source,pr.head.sha,'Quality workflow preflight source differs');
        assert.ok(changes.every(change=>JSON.stringify(change)===JSON.stringify(changes[0])),
          'Conflicting workflow transitions on the same source');
        if (preflightResult===undefined) {
          fs.appendFileSync(process.env.GITHUB_OUTPUT,'quality_source='+source+'\nquality_base='+base+
            '\nexercise_base='+exerciseBase+'\n');
          state='pending';
          reason='Awaiting independent Quality workflow preflight';
        } else {
          state=preflightResult==='success'?'success':'failure';
          reason='Independent Quality workflow preflight '+(state==='success'?'passed':'failed');
        }
      } else if (preflightResult!==undefined) {
        throw Error('Quality workflow transition no longer matches this preflight');
      }
    } catch (error) {
      state='failure';
      reason='Independent Quality workflow qualification failed';
      console.error('Quality workflow admission:',error.message);
    }
  }
  publishQualificationStatus(REPO,pr.head.sha,state,reason);
  console.log(JSON.stringify({pr:pr.number,head_sha:pr.head.sha,state,reason}));
}

// A create-status response does not prove the commit it was written for:
// the endpoint is source-SHA scoped, while the returned status object itself
// need not carry a SHA. Re-read the exact SHA and bind its newest matching
// context to the unique created status id. Foreign/replayed status is denied.
export function matchesQualificationReadback(created,inventory,state) {
  if(!created || !Number.isSafeInteger(created.id) || created.id<=0 ||
      created.context!==QUALIFICATION_CONTEXT || created.state!==state ||
      !Array.isArray(inventory) || inventory.length===0) return false;
  const latest=inventory.find(item=>item.context===QUALIFICATION_CONTEXT);
  return latest?.id===created.id && latest.state===state &&
    latest.context===QUALIFICATION_CONTEXT;
}

// A successful GitHub Status POST may not be immediately visible through the
// independent commits/:sha/statuses GET. Retry ONLY that read (never POST),
// while still proving that our created ID is the newest qualifying context.
// A newer conflicting Status is terminal: retries must not launder another
// writer's decision into our own.
export function verifyQualificationReadback(created,state,read,pause=()=>{}) {
  if (!created || !Number.isSafeInteger(created.id) || created.id<=0) {
    throw Error('invalid created GitHub status identity');
  }
  for (let attempt=1; attempt<=4; attempt++) {
    const inventory=read();
    if(matchesQualificationReadback(created,inventory,state)) return attempt;
    const latest=Array.isArray(inventory)
      ? inventory.find(item=>item.context===QUALIFICATION_CONTEXT) : null;
    if(latest?.id===created.id || (Number.isSafeInteger(latest?.id) &&
        latest.id>created.id)) {
      throw Error('GitHub qualification status was superseded or altered');
    }
    if(attempt<4) pause(attempt);
  }
  throw Error('GitHub status readback does not match exact HEAD and latest context');
}

// #4230: reconcile stdout is a single JSON document consumed by jq. A
// successful GitHub status GET retry is diagnostic-only and must never pollute
// the Controller's machine-readable stdout channel.
export function reportQualificationStatusReadback(attempts) {
  if(attempts>1) console.error('Qualification Status GET became visible after '+attempts+' attempts');
}

export function publishQualificationStatus(repo,headSha,state,reason) {
  if(repo!==REPO || !SHA.test(headSha) || !['pending','success','failure'].includes(state))
    throw Error('invalid source-bound convergence status publication');
  const description=String(reason??'').replace(/\s+/g,' ').slice(0,135);
  const run=process.env.GITHUB_RUN_ID;
  const args=['--method','POST','repos/'+repo+'/statuses/'+headSha,
    '-f','context='+QUALIFICATION_CONTEXT,'-f','state='+state,
    '-f','description='+description];
  if(/^[1-9][0-9]*$/.test(run??''))
    args.push('-f','target_url=https://github.com/'+repo+'/actions/runs/'+run);
  const token=process.env.STATUS_GITHUB_TOKEN;
  const status=qualificationApi(token,args);
  const attempts=verifyQualificationReadback(status,state,()=>qualificationApi(
    process.env.READ_GITHUB_TOKEN,
    ['repos/'+repo+'/commits/'+headSha+'/statuses?per_page=100']),
    ()=>execFileSync('sleep',['0.5'],{stdio:'ignore'}));
  reportQualificationStatusReadback(attempts);
  return status;
}

export async function runPrQualification(command) {
  if(command==='classify') await qualifyPullRequestEvent();
  else if(command==='finish-quality-preflight') {
    assert.ok(['success','failure','cancelled','skipped'].includes(process.env.PREFLIGHT_RESULT));
    await qualifyPullRequestEvent(process.env.PREFLIGHT_RESULT);
  }
  else throw Error('usage: classify | finish-quality-preflight');
}

if(process.argv[1]?.endsWith('/pr-qualification.mjs')) {
  await runPrQualification(process.argv[2]);
}
