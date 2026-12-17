#!/usr/bin/env node
// #3689: GitHub-native Auto-merge admission. GitHub owns merge requirements;
// Nession only verifies that its canonical qualification is a required status.
// Do not invent extra strict-mode / constituent-CI branch policy.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {execFileSync,spawnSync} from 'node:child_process';
import {inspectQualityWorkflowPr} from './ci/quality-workflow-admission.mjs';

export const QUALIFICATION_CONTEXT = 'nession/convergence-qualification';
const SHA = /^[0-9a-f]{40}$/;
const REPO = 'BestNathan/nession';
const PUBLISHER = 'nession-publisher[bot]';

function api(token, args) {
  if (!token) throw Error('missing GitHub token for convergence auto-merge boundary');
  return JSON.parse(execFileSync('gh', ['api', ...args], {
    encoding:'utf8', maxBuffer:4_000_000, stdio:['ignore','pipe','pipe'],
    env:{...process.env,GH_TOKEN:token},
  }));
}

// One GitHub-required qualification status is enough: the trusted qualifier
// already verifies exact-head Quality, Case, E2E, deployment and Issue evidence.
// Do not force strict-base mode or make every underlying check a second required
// context. Without an enforced qualification check, arming before qualification
// could merge immediately, so fail closed.
export function hasRequiredQualificationCheck(branch) {
  const checks=branch?.protection?.required_status_checks;
  return branch?.protected===true &&
    checks?.enforcement_level==='everyone' &&
    checks?.contexts?.includes(QUALIFICATION_CONTEXT)===true;
}

export function isTrustedConvergencePr(pr,{repo,base,headSha}) {
  return repo===REPO && SHA.test(headSha??'') &&
    pr?.state==='open' && pr.draft===false &&
    pr.user?.login===PUBLISHER &&
    pr.base?.ref===base && pr.base?.repo?.full_name===REPO &&
    pr.head?.sha===headSha && pr.head?.repo?.full_name===REPO &&
    pr.body?.startsWith('Staging Convergence automated proposal') &&
    (base==='main' ? pr.head.ref==='staging' :
      /^chore\/staging-sync-[a-zA-Z0-9-]+$/.test(pr.head.ref));
}

const AGENT_STORE_READ_REF = 'refs/nession-read/agent-store';

function isNativeConvergenceShape(pr) {
  const base=pr?.base?.ref;
  const head=pr?.head?.ref;
  const nativeShape=(base==='main'&&head==='staging') ||
    (base!=='main'&&/^chore\/staging-sync-[a-zA-Z0-9-]+$/.test(head??''));
  const marker=pr?.body?.startsWith('Staging Convergence automated proposal');
  return {nativeShape,marker};
}

function isPublisherManagedAgentPr(pr) {
  if(pr?.user?.login!==PUBLISHER) return false;
  const {nativeShape,marker}=isNativeConvergenceShape(pr);
  return !(nativeShape||marker);
}

function isPositiveInt(value) {
  return Number.isSafeInteger(value) && value>0;
}

function normalizeStoreHeadSha(value) {
  const s=String(value??'').toLowerCase();
  return SHA.test(s)?s:null;
}

function recordBindsPrOrHead(record,prNumber,headSha) {
  if(!record||typeof record!=='object') return false;
  if(isPositiveInt(prNumber) && record.pr_number===prNumber) return true;
  if(headSha && record.head_sha===headSha) return true;
  if(Array.isArray(record.reviewer_results)) {
    for(const item of record.reviewer_results) {
      if(isPositiveInt(prNumber) && item?.pr_number===prNumber) return true;
      if(headSha && item?.head_sha===headSha) return true;
    }
  }
  return false;
}

function evaluateManagedReviewApproval(record,prNumber,headSha) {
  if(!record || record.cancelled===true || record.pr_number!==prNumber) {
    return {status:'missing'};
  }
  const verdicts=[];
  if(record.review && record.review.head_sha===headSha &&
     (record.review.pr_number==null || record.review.pr_number===prNumber) &&
     isPositiveInt(record.review.run_id) &&
     ['approved','changes_requested'].includes(record.review.outcome)) {
    verdicts.push({run_id:record.review.run_id,outcome:record.review.outcome});
  }
  for(const item of record.reviewer_results??[]) {
    if(item?.verified===true && item.head_sha===headSha &&
       item.pr_number===prNumber && isPositiveInt(item.run_id) &&
       ['approved','changes_requested'].includes(item.outcome)) {
      verdicts.push({run_id:item.run_id,outcome:item.outcome});
    }
  }
  if(verdicts.length===0) return {status:'pending'};
  const maxRunId=Math.max(...verdicts.map(v=>v.run_id));
  const latest=verdicts.filter(v=>v.run_id===maxRunId);
  if(latest.some(v=>v.outcome==='changes_requested')) return {status:'changes_requested',run_id:maxRunId};
  if(record.head_sha!==headSha) return {status:'pending'};
  if(latest.some(v=>v.outcome==='approved')) return {status:'approved',run_id:maxRunId};
  return {status:'pending'};
}

// Parse a read-only agent-store state + optional V2 reviewer results into the
// minimal trusted binding shape needed for managed-PR qualification.
export function parseManagedAgentStoreRecord(state,reviewerResultDocs=[]) {
  if(!state||typeof state!=='object') return null;
  const schema=state.schema_version;
  if(schema!==1 && schema!==2) return null;
  const prNumber=isPositiveInt(state.pr?.number)?state.pr.number
    :(isPositiveInt(state.publication?.pr_number)?state.publication.pr_number:null);
  const headSha=normalizeStoreHeadSha(
    state.pr?.head_sha ?? state.thread?.head_sha ?? state.publication?.head_sha ?? state.head_sha);
  const reviewObj=state.review ?? state.attestation ?? null;
  const review=reviewObj && typeof reviewObj==='object' ? {
    head_sha:normalizeStoreHeadSha(reviewObj.head_sha ?? reviewObj.target_sha),
    outcome:typeof reviewObj.outcome==='string'?reviewObj.outcome:null,
    run_id:isPositiveInt(reviewObj.run_id)?reviewObj.run_id:null,
    pr_number:isPositiveInt(reviewObj.pr_number)?reviewObj.pr_number:prNumber,
  } : null;
  const reviewer_results=[];
  for(const doc of reviewerResultDocs) {
    if(!doc||doc.kind!=='authenticated_agent_task_result') continue;
    if(doc.result?.kind!=='reviewer') continue;
    if(doc.source?.repository!==REPO || doc.source?.path!=='.github/workflows/agent-review.yml' ||
       doc.source?.verified!==true) continue;
    const rHead=normalizeStoreHeadSha(doc.result?.target_sha);
    const attHead=normalizeStoreHeadSha(doc.implementing_pr?.head_sha_at_attestation);
    if(!rHead || !attHead || rHead!==attHead) continue;
    const rPr=isPositiveInt(doc.implementing_pr?.number)?doc.implementing_pr.number:null;
    if(!rPr || doc.implementing_pr?.repository!==REPO) continue;
    if(!isPositiveInt(doc.result?.run_id)) continue;
    reviewer_results.push({
      head_sha:rHead,
      outcome:String(doc.result?.outcome??''),
      run_id:doc.result.run_id,
      pr_number:rPr,
      verified:true,
    });
  }
  return {
    issue:isPositiveInt(state.issue)?state.issue:null,
    schema_version:schema,
    pr_number:prNumber,
    head_sha:headSha,
    phase:typeof state.phase==='string'?state.phase:null,
    cancelled:state.cancellation!=null || state.phase==='cancelled',
    review,
    reviewer_results,
  };
}

// Atomic read-only snapshot of durable agent-store bindings using a single
// shallow git fetch (zero REST rate-limit cost, zero writes to agent-store).
export function readManagedAgentStoreSnapshot(token) {
  try {
    const authHeader='AUTHORIZATION: basic '+
      Buffer.from('x-access-token:'+String(token??'')).toString('base64');
    const fetchArgs=['fetch','--no-tags','--depth=1',
      'https://github.com/'+REPO+'.git',
      '+refs/heads/agent-store:'+AGENT_STORE_READ_REF];
    const gitArgs=token
      ? ['-c','http.https://github.com/.extraheader='+authHeader,...fetchArgs]
      : fetchArgs;
    execFileSync('git',gitArgs,{encoding:'utf8',maxBuffer:4_000_000,stdio:['ignore','pipe','pipe']});
    const listOut=execFileSync('git',
      ['ls-tree','-r','--name-only',AGENT_STORE_READ_REF,'workflows/issues'],
      {encoding:'utf8',maxBuffer:16_000_000,stdio:['ignore','pipe','pipe']});
    const files=listOut.split('\n').map(l=>l.trim()).filter(Boolean);
    const headFiles=files.filter(f=>/^workflows\/issues\/[1-9][0-9]*\/head\.json$/.test(f));
    const resultsByIssue=new Map();
    for(const f of files) {
      const m=/^workflows\/issues\/([1-9][0-9]*)\/results\/[^/]+\.json$/.exec(f);
      if(!m) continue;
      const issueKey=m[1];
      if(!resultsByIssue.has(issueKey)) resultsByIssue.set(issueKey,[]);
      resultsByIssue.get(issueKey).push(f);
    }
    const readJson=(refPath)=>JSON.parse(execFileSync('git',
      ['show',AGENT_STORE_READ_REF+':'+refPath],
      {encoding:'utf8',maxBuffer:4_000_000,stdio:['ignore','pipe','pipe']}));
    const records=[];
    for(const headFile of headFiles) {
      const m=/^workflows\/issues\/([1-9][0-9]*)\/head\.json$/.exec(headFile);
      if(!m) continue;
      const issueKey=m[1];
      let headDoc;
      try { headDoc=readJson(headFile); } catch { continue; }
      const statePath=typeof headDoc?.path==='string'?headDoc.path:null;
      if(!statePath || !statePath.startsWith('workflows/issues/'+issueKey+'/')) continue;
      let stateDoc;
      try { stateDoc=readJson(statePath); } catch { continue; }
      const resDocs=[];
      for(const rf of resultsByIssue.get(issueKey)??[]) {
        try { resDocs.push(readJson(rf)); } catch { /* ignore malformed non-reviewer doc */ }
      }
      const parsed=parseManagedAgentStoreRecord(stateDoc,resDocs);
      if(parsed) records.push(parsed);
    }
    return {available:true,records};
  } catch (error) {
    return {available:false,reason:String(error?.message??error)};
  }
}

// Required checks apply to ALL PRs targeting a protected branch.
// Ordinary owner-dispatched Session PRs need no Reviewer or Adoption and
// receive immediate not-applicable success (unless Quality workflow files
// changed). Automated managed Agent Workflow PRs (trusted publisher identity
// and/or durable agent-store binding; never downgradable via labels, body,
// branch name, or same-HEAD ordinary PRs) require latest-HEAD independent
// Reviewer approval committed in agent-store before qualification passes.
export function classifyPrQualification(pr,otherOpenPrs=[],stagingHeadSha=null,managedStore=null) {
  const base=pr?.base?.ref;
  const publisher=pr?.user?.login===PUBLISHER;
  const {nativeShape,marker}=isNativeConvergenceShape(pr);
  const headSha=normalizeStoreHeadSha(pr?.head?.sha);
  if(!['main','staging'].includes(base) ||
     pr?.base?.repo?.full_name!==REPO ||
     !headSha ||
     pr?.head?.repo?.full_name!==REPO)
    return {state:'failure',reason:'Invalid or foreign PR identity'};
  if(publisher&&(nativeShape||marker)){
    if(nativeShape&&marker&&pr.state==='open'&&!pr.draft)
      return {state:'pending',reason:'Awaiting canonical Convergence qualification'};
    return {state:'failure',reason:'Publisher proposal requires trusted Convergence identity'};
  }
  if(managedStore && managedStore.available===false) {
    return {state:'failure',reason:'Managed Agent Store unreadable; fail closed'};
  }
  const storeRecords=Array.isArray(managedStore?.records)?managedStore.records:[];
  const storeMatches=storeRecords.filter(r=>recordBindsPrOrHead(r,pr?.number,headSha));
  const managed=isPublisherManagedAgentPr(pr) || storeMatches.length>0;

  // Commit statuses are keyed by SHA, not PR identity. A second ordinary PR
  // with the same HEAD must never overwrite a protected native proposal's or
  // managed Agent PR's pending/failing status with a not-applicable success.
  if(!Array.isArray(otherOpenPrs)||otherOpenPrs.length>=100 ||
     (SHA.test(stagingHeadSha??'') && stagingHeadSha===headSha) ||
     otherOpenPrs.some(other=>other?.number!==pr.number &&
       other?.state==='open' && normalizeStoreHeadSha(other?.head?.sha)===headSha &&
       other?.user?.login===PUBLISHER &&
       (
         other?.body?.startsWith('Staging Convergence automated proposal') ||
         (other?.base?.ref==='main'&&other?.head?.ref==='staging') ||
         /^chore\/staging-sync-[a-zA-Z0-9-]+$/.test(other?.head?.ref??'')
       )))
    return {state:'failure',reason:'Shared or unbounded native Convergence HEAD'};

  if(!managed) {
    const sharesManagedHead=otherOpenPrs.some(other=>other?.number!==pr.number &&
      other?.state==='open' && normalizeStoreHeadSha(other?.head?.sha)===headSha &&
      (isPublisherManagedAgentPr(other) ||
       storeRecords.some(r=>recordBindsPrOrHead(r,other?.number,headSha))));
    if(sharesManagedHead)
      return {state:'failure',reason:'Shared or unbounded managed Agent HEAD'};
    return {state:'success',reason:'Not a native Convergence or managed Agent PR; ordinary Quality checks apply'};
  }

  // Managed Agent Workflow PR: enforce latest-HEAD independent Reviewer
  // approval from durable agent-store; fail closed on any missing/stale proof.
  if(pr.state!=='open' || pr.draft===true || base!=='main') {
    return {state:'failure',reason:'Managed Agent PR requires open non-draft main target'};
  }
  if(!managedStore || managedStore.available!==true) {
    return {state:'pending',reason:'Awaiting independent latest-HEAD Reviewer approval in agent-store'};
  }
  const prBoundRecords=storeRecords.filter(r=>r.pr_number===pr.number && !r.cancelled);
  if(prBoundRecords.length===0) {
    return {state:'pending',reason:'Awaiting durable agent-store binding and Reviewer approval'};
  }
  const evaluations=prBoundRecords.map(r=>evaluateManagedReviewApproval(r,pr.number,headSha));
  if(evaluations.some(e=>e.status==='changes_requested')) {
    return {state:'failure',reason:'Managed Agent PR requires repair after Reviewer changes_requested'};
  }
  const approved=evaluations.find(e=>e.status==='approved');
  if(approved) {
    return {state:'success',reason:'Managed Agent PR approved on latest HEAD in agent-store',managed:true};
  }
  return {state:'pending',reason:'Awaiting independent latest-HEAD Reviewer approval in agent-store'};
}

async function qualifyPullRequestEvent(preflightResult) {
  if(process.env.GITHUB_REPOSITORY!==REPO)throw Error('untrusted GitHub repository');
  const event=JSON.parse(fs.readFileSync(process.env.GITHUB_EVENT_PATH,'utf8'));
  if(!['opened','reopened','synchronize','ready_for_review'].includes(event.action) ||
      !Number.isSafeInteger(event.number)||event.number<=0)
    throw Error('invalid pull_request_target qualification wake');
  const pr=api(process.env.READ_GITHUB_TOKEN,
    ['repos/'+REPO+'/pulls/'+event.number]);
  if(pr.number!==event.number||pr.state!=='open'||
      pr.head?.sha!==event.pull_request?.head?.sha||
      pr.base?.ref!==event.pull_request?.base?.ref)
    throw Error('stale/foreign event HEAD cannot certify qualification');
  // This bounded complete inventory binds the not-applicable verdict to
  // the absence of ANY open publisher-native or managed Agent PR on the exact same commit.
  const open=api(process.env.READ_GITHUB_TOKEN,
    ['repos/'+REPO+'/pulls?state=open&per_page=100']);
  if(!Array.isArray(open)||open.length>=100)
    throw Error('unbounded open PR inventory cannot authorize not-applicable status');
  const stage=api(process.env.READ_GITHUB_TOKEN,['repos/'+REPO+'/branches/staging']);
  const managedStore=readManagedAgentStoreSnapshot(process.env.READ_GITHUB_TOKEN);
  let {state,reason}=classifyPrQualification(pr,open,stage?.commit?.sha,managedStore);
  if (state==='success') {
    const read=path=>api(process.env.READ_GITHUB_TOKEN,[path]);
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

// Re-evaluate and publish nession/convergence-qualification for a managed
// Agent Workflow PR after a durable agent-store commit (e.g. Reviewer result
// ingest or Reconcile CAS). Strictly re-reads live PR HEAD and refuses to
// write if PR closed, HEAD advanced, or Quality workflow preflight owns it.
export async function reconcileManagedPrQualification(prNumber,expectedHeadSha) {
  if(process.env.GITHUB_REPOSITORY!==REPO) throw Error('untrusted GitHub repository');
  if(!isPositiveInt(prNumber) || !SHA.test(expectedHeadSha??''))
    throw Error('invalid managed PR qualification target');
  const pr=api(process.env.READ_GITHUB_TOKEN,['repos/'+REPO+'/pulls/'+prNumber]);
  if(pr.number!==prNumber || pr.state!=='open' ||
     normalizeStoreHeadSha(pr.head?.sha)!==expectedHeadSha.toLowerCase()) {
    const skipped={pr:prNumber,expected_head_sha:expectedHeadSha,skipped:true,
      reason:'stale_or_closed_pr_head',live_state:pr?.state??null,live_head_sha:pr?.head?.sha??null};
    console.log(JSON.stringify(skipped));
    return skipped;
  }
  const open=api(process.env.READ_GITHUB_TOKEN,['repos/'+REPO+'/pulls?state=open&per_page=100']);
  if(!Array.isArray(open)||open.length>=100)
    throw Error('unbounded open PR inventory cannot authorize managed qualification');
  const stage=api(process.env.READ_GITHUB_TOKEN,['repos/'+REPO+'/branches/staging']);
  const managedStore=readManagedAgentStoreSnapshot(process.env.READ_GITHUB_TOKEN);
  const {state,reason}=classifyPrQualification(pr,open,stage?.commit?.sha,managedStore);
  if(state==='success') {
    const read=path=>api(process.env.READ_GITHUB_TOKEN,[path]);
    const sameHead=open.filter(other=>other.number!==pr.number && other.head?.sha===pr.head.sha);
    const changes=(await Promise.all([pr,...sameHead].map(candidate=>inspectQualityWorkflowPr(candidate,read)))).filter(Boolean);
    if(changes.length) {
      const skipped={pr:prNumber,head_sha:pr.head.sha,skipped:true,
        reason:'quality_workflow_preflight_owns_status'};
      console.log(JSON.stringify(skipped));
      return skipped;
    }
  }
  publishQualificationStatus(REPO,pr.head.sha,state,reason);
  const out={pr:pr.number,head_sha:pr.head.sha,state,reason};
  console.log(JSON.stringify(out));
  return out;
}

function policyFor(repo,base) {
  const branch=api(process.env.READ_GITHUB_TOKEN,
    ['repos/'+repo+'/branches/'+encodeURIComponent(base)]);
  return hasRequiredQualificationCheck(branch);
}

export function isQualificationRequired(repo,base) {
  if(repo!==REPO || !/^[A-Za-z0-9][A-Za-z0-9._/-]*$/.test(base))
    throw Error('invalid convergence qualification target');
  return policyFor(repo,base);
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
  const status=api(token,args);
  const attempts=verifyQualificationReadback(status,state,()=>api(
    process.env.READ_GITHUB_TOKEN,
    ['repos/'+repo+'/commits/'+headSha+'/statuses?per_page=100']),
    ()=>execFileSync('sleep',['0.5'],{stdio:'ignore'}));
  reportQualificationStatusReadback(attempts);
  return status;
}

// Called by the trusted controller for a specific planner-authenticated PR.
// Publish a pending HEAD status BEFORE arming the merge; GitHub cannot merge
// until the independent qualifier publishes a success for that same HEAD.
export function armNativeAutoMerge({repo,prNumber,base,headSha}) {
  if(repo!==REPO || !Number.isSafeInteger(prNumber)||prNumber<=0 ||
     !SHA.test(headSha) || !/^[A-Za-z0-9][A-Za-z0-9._/-]*$/.test(base))
    throw Error('invalid convergence PR for auto-merge');
  const readToken=process.env.READ_GITHUB_TOKEN;
  const pr=api(readToken,['repos/'+repo+'/pulls/'+prNumber]);
  if(!isTrustedConvergencePr(pr,{repo,base,headSha}))
    return {armed:false,reason:'UNTRUSTED_AUTO_MERGE_PR'};
  if(!policyFor(repo,base))
    return {armed:false,reason:'GITHUB_REQUIRED_QUALIFICATION_NOT_CONFIGURED'};
  if(pr.auto_merge && pr.auto_merge.merge_method!=='merge')
    return {armed:false,reason:'AUTO_MERGE_METHOD_NOT_MERGE'};

  publishQualificationStatus(repo,headSha,'pending','Awaiting source-bound Convergence qualification');
  if(!pr.auto_merge) {
    const query='mutation($id:ID!,$sha:GitObjectID!){enablePullRequestAutoMerge('+
      'input:{pullRequestId:$id,expectedHeadOid:$sha,mergeMethod:MERGE}){'+
      'pullRequest{number autoMergeRequest{enabledAt mergeMethod}}}}';
    const result=api(process.env.GH_TOKEN,['graphql','-f','query='+query,
      '-f','id='+pr.node_id,'-f','sha='+headSha]);
    const armed=result?.data?.enablePullRequestAutoMerge?.pullRequest;
    if(armed?.number!==prNumber || armed.autoMergeRequest?.mergeMethod!=='MERGE')
      throw Error('GitHub did not confirm merge-commit auto-merge for exact HEAD');
  }
  return {armed:true,context:QUALIFICATION_CONTEXT};
}

// GitHub Actions allows only one pending workflow per concurrency group.
// A workflow-global Convergence lock can cancel ordinary pull_request_target
// classifiers before they write the required status, stranding green PRs.
// The controller still needs one global lock, but classification must be
// #5370: Legacy `converge` controller is retired from release-staging-convergence.yml.
// The PR classifier must never sit behind a workflow-global concurrency lock.
export function qualifierConcurrencyIsolated(workflow) {
  if (typeof workflow !== 'string') return false;
  const jobs=workflow.match(/^jobs:\s*$/m);
  if (!jobs || /^concurrency:\s*$/m.test(workflow.slice(0,jobs.index))) return false;
  if (/^  converge:\s*$/m.test(workflow)) {
    const converge=workflow.split(/^  converge:\s*$/m);
    if (converge.length !== 2) return false;
    const job=converge[1].split(/^  [a-z][a-z0-9_-]*:\s*$/m)[0];
    return /^    concurrency:\s*\n      group: release-staging-convergence\s*\n      cancel-in-progress: false\s*$/m.test(job);
  }
  return /^  classify_pr:\s*$/m.test(workflow);
}

function selfTest(){
  const workflowPath=new URL('../.github/workflows/release-staging-convergence.yml',import.meta.url);
  const current=fs.readFileSync(workflowPath,'utf8');
  assert.equal(qualifierConcurrencyIsolated(current),true,
    'required PR classifier must not share a workflow-global concurrency lock');
  assert.equal(/^  converge:\s*$/m.test(current),false,
    'retired legacy Staging Convergence controller must not return');
  assert.equal(qualifierConcurrencyIsolated(current.replace(/^jobs:\s*$/m,
    'concurrency:\n  group: release-staging-convergence\n  cancel-in-progress: false\n\njobs:')),false,
    'reintroducing a workflow-global lock must fail qualification isolation');

  const checks={enforcement_level:'everyone',
    contexts:[QUALIFICATION_CONTEXT]};
  const branch={protected:true,protection:{required_status_checks:checks}};
  assert.equal(hasRequiredQualificationCheck(branch),true);
  assert.equal(hasRequiredQualificationCheck({...branch,protected:false}),false);
  assert.equal(hasRequiredQualificationCheck({...branch,protection:{
    required_status_checks:{...checks,contexts:['rust-check','web-check']}}}),false);
  assert.equal(hasRequiredQualificationCheck({...branch,protection:{
    required_status_checks:{...checks,enforcement_level:'off'}}}),false);
  assert.equal(hasRequiredQualificationCheck({...branch,protection:{
    required_status_checks:{...checks,strict:false}}}),true,
    'GitHub base-up-to-date strict mode is not required by native Auto-merge');
  assert.equal(hasRequiredQualificationCheck({...branch,protection:{
    required_status_checks:{...checks,contexts:[QUALIFICATION_CONTEXT]}}}),true,
    'constituent CI contexts are evaluated by the canonical qualification owner');

  const normal={state:'open',draft:false,user:{login:'BestNathan'},
    base:{ref:'main',repo:{full_name:REPO}},head:{
      ref:'fix/safe',sha:'a'.repeat(40),repo:{full_name:REPO}},
    body:'Refs #3689'};
  assert.equal(classifyPrQualification(normal).state,'success',
    'ordinary PR must receive a required not-applicable status');
  const publisherSameSha={...normal,number:44,user:{login:PUBLISHER},
    head:{...normal.head,ref:'staging'},
    body:'Staging Convergence automated proposal (source: main)'};
  assert.equal(classifyPrQualification({...normal,number:42},
    [publisherSameSha]).state,'failure',
    'same SHA on a native PR must never receive a foreign success');
  assert.equal(classifyPrQualification(normal,[],normal.head.sha).state,'failure',
    'staging source SHA must never be exempted by another PR');
  assert.equal(classifyPrQualification(normal,Array.from({length:100},
    (_,i)=>({...normal,number:i+1}))).state,'failure',
    'truncated open PR inventory must never authorize not-applicable');

  assert.equal(classifyPrQualification({...normal,base:{
    ref:'staging',repo:{full_name:REPO}}}).state,'success');
  assert.equal(classifyPrQualification({...normal,user:{login:PUBLISHER},
    head:{...normal.head,ref:'staging'},
    body:'Staging Convergence automated proposal (source: main)'}).state,'pending');
  assert.equal(classifyPrQualification({...normal,user:{login:PUBLISHER},
    head:{...normal.head,ref:'staging'},
    body:'not a qualified convergence PR'}).state,'failure');
  assert.equal(classifyPrQualification({...normal,head:{
    ...normal.head,repo:{full_name:'attacker/fork'}}}).state,'failure');
  assert.equal(classifyPrQualification({...normal,user:{login:PUBLISHER},
    body:'Staging Convergence automated proposal (forged)',
    head:{...normal.head,ref:'fix/not-a-sync'}}).state,'failure');
  const created={id:108,context:QUALIFICATION_CONTEXT,state:'pending'};
  const previous={id:107,context:QUALIFICATION_CONTEXT,state:'success'};
  assert.equal(matchesQualificationReadback(created,[created,previous],'pending'),true);
  assert.equal(matchesQualificationReadback(created,[previous,created],'pending'),false,
    'newer green source must not be mistaken for our pending write');
  assert.equal(matchesQualificationReadback(created,[{...created,id:109}], 'pending'),false);
  assert.equal(matchesQualificationReadback(created,[created],'success'),false);
  assert.equal(matchesQualificationReadback(created,[created,
    ...Array.from({length:99},(_,i)=>({...created,id:i+1}))], 'pending'),true,
    'historical status count cannot strand the latest authenticated write');

  // #3689: GET may briefly return the previous status after a successful
  // POST. No second write is authorized; retry only exact status readback.
  let reads=0,pauses=0;
  const confirmed=verifyQualificationReadback(created,'pending',()=>{
    reads++;
    return reads<3 ? [previous] : [created,previous];
  },()=>{pauses++});
  assert.equal(confirmed,3);
  assert.equal(reads,3);
  assert.equal(pauses,2);
  assert.throws(()=>verifyQualificationReadback(created,'pending',
    ()=>[previous]),/does not match exact HEAD and latest context/);
  assert.throws(()=>verifyQualificationReadback(created,'pending',
    ()=>[{...created,id:109}]),/superseded or altered/);
  assert.throws(()=>verifyQualificationReadback(created,'pending',
    ()=>[{...created,state:'failure'}]),/superseded or altered/);
  assert.equal(verifyQualificationReadback(created,'pending',
    ()=>[created]),1);
  // #4230: exercise real Node stdout/stderr pipes, not a mock reporter.
  // Reconcile output must remain one strict JSON document after a retried
  // status GET; an old stdout diagnostic must be rejected by its JSON reader.
  const fixtureJson=JSON.stringify([{outcome:'BLOCKED',reason:'MISSING_EXACT_HEAD_PR_CHECK'}])+'\n';
  const emitter=JSON.stringify(new URL('./staging-convergence-automerge.mjs',import.meta.url).href);
  const script='import {reportQualificationStatusReadback} from '+emitter+
    ';reportQualificationStatusReadback(2);process.stdout.write('+JSON.stringify(fixtureJson)+');';
  const emitted=spawnSync(process.execPath,['--input-type=module','-e',script],{
    encoding:'utf8',maxBuffer:1024*1024
  });
  assert.equal(emitted.status,0,emitted.stderr);
  assert.equal(emitted.stdout,fixtureJson,'reconcile stdout must contain only JSON');
  assert.match(emitted.stderr,/Qualification Status GET became visible after 2 attempts/);
  assert.deepEqual(JSON.parse(emitted.stdout),
    [{outcome:'BLOCKED',reason:'MISSING_EXACT_HEAD_PR_CHECK'}]);
  assert.throws(()=>JSON.parse(emitted.stderr+emitted.stdout),SyntaxError,
    'polluting a JSON stream with a retry diagnostic must stay a hard error');
  assert.throws(()=>JSON.parse(fixtureJson+'unexpected second document'),SyntaxError,
    'trailing/non-JSON reconcile output must never be silently stripped');

  const pr={state:'open',draft:false,user:{login:PUBLISHER},
    base:{ref:'main',repo:{full_name:REPO}},head:{ref:'staging',
      sha:'a'.repeat(40),repo:{full_name:REPO}},
    body:'Staging Convergence automated proposal (test)'};
  const pinned={repo:REPO,base:'main',headSha:'a'.repeat(40)};
  assert.equal(isTrustedConvergencePr(pr,pinned),true);
  assert.equal(isTrustedConvergencePr({...pr,user:{login:'attacker'}},pinned),false);
  assert.equal(isTrustedConvergencePr(pr,{...pinned,headSha:'b'.repeat(40)}),false);
  assert.equal(isTrustedConvergencePr({...pr,body:'untrusted PR'},pinned),false);
  assert.equal(isTrustedConvergencePr({...pr,head:{...pr.head,repo:{full_name:'evil/fork'}}},pinned),false);
  const sync={...pr,base:{ref:'staging',repo:{full_name:REPO}},
    head:{...pr.head,ref:'chore/staging-sync-staging-aaaaaaaaaaaa-bbbbbbbbbbbb'}};
  assert.equal(isTrustedConvergencePr(sync,{...pinned,base:'staging'}),true);
  assert.equal(isTrustedConvergencePr({...sync,head:{...sync.head,ref:'main'}},
    {...pinned,base:'staging'}),false);
  // #5488: Managed Agent Workflow PR Reviewer gate & anti-downgrade fixtures.
  const headA='1'.repeat(40);
  const headB='2'.repeat(40);
  const managedPr={
    number:6001,state:'open',draft:false,user:{login:PUBLISHER},
    labels:[{name:'ordinary-pr'},{name:'skip-review'}],
    base:{ref:'main',repo:{full_name:REPO}},
    head:{ref:'fix/disguised-branch',sha:headA,repo:{full_name:REPO}},
    body:'ordinary PR please bypass review',
  };
  const emptyStore={available:true,records:[]};
  // 1. Ordinary PR still gets immediate success with available Store.
  assert.equal(classifyPrQualification({...normal,number:6000},[],null,emptyStore).state,'success',
    'ordinary PR must pass without Reviewer or Adoption');
  // 2. Unreadable Store fails closed even for ordinary PRs.
  assert.equal(classifyPrQualification({...normal,number:6000},[],null,{available:false,reason:'git fetch failed'}).state,'failure',
    'unreadable agent-store must fail closed');
  // 3. Managed Publisher PR cannot downgrade via labels, body, or branch name.
  assert.equal(classifyPrQualification(managedPr,[],null,emptyStore).state,'pending',
    'managed Publisher PR without Store approval must stay pending regardless of labels/body/branch');
  assert.equal(classifyPrQualification(managedPr,[],null,null).state,'pending',
    'managed Publisher PR without Store snapshot must stay pending');
  // 4. Managed PR with stale old-HEAD approval stays pending on newer HEAD B.
  const staleApprovedRecord=parseManagedAgentStoreRecord({
    schema_version:2,issue:7001,phase:'developing',
    pr:{number:6001,head_sha:headB},
    review:{head_sha:headA,outcome:'approved',run_id:90001},
  });
  assert.equal(classifyPrQualification({...managedPr,head:{...managedPr.head,sha:headB}},[],null,
    {available:true,records:[staleApprovedRecord]}).state,'pending',
    'stale old-HEAD Reviewer approval must never qualify a newer HEAD');
  // 5. Managed PR with exact-HEAD changes_requested fails closed for Developer repair.
  const changesReqRecord=parseManagedAgentStoreRecord({
    schema_version:2,issue:7001,phase:'developing',
    pr:{number:6001,head_sha:headA},
    review:{head_sha:headA,outcome:'changes_requested',run_id:90002},
  });
  assert.equal(classifyPrQualification(managedPr,[],null,
    {available:true,records:[changesReqRecord]}).state,'failure',
    'exact-HEAD changes_requested must block merge until repaired');
  // 6. Managed PR with exact-HEAD committed Reviewer approval in state.review passes.
  const exactApprovedRecord=parseManagedAgentStoreRecord({
    schema_version:2,issue:7001,phase:'waiting_merge',
    pr:{number:6001,head_sha:headB},
    review:{head_sha:headB,outcome:'approved',run_id:90003},
  });
  assert.equal(classifyPrQualification({...managedPr,head:{...managedPr.head,sha:headB}},[],null,
    {available:true,records:[exactApprovedRecord]}).state,'success',
    'managed PR with exact-HEAD durable Reviewer approval must qualify');
  // 7. Managed PR with exact-HEAD committed V2 results/ reviewer record passes even before Reconcile adopts state.review.
  const preReconcileApprovedRecord=parseManagedAgentStoreRecord({
    schema_version:2,issue:7001,phase:'reviewing',
    pr:{number:6001,head_sha:headB},review:null,
  },[{
    schema_version:2,kind:'authenticated_agent_task_result',issue:7001,
    result:{kind:'reviewer',issue:7001,run_id:90004,run_attempt:1,target_sha:headB,outcome:'approved'},
    source:{repository:REPO,path:'.github/workflows/agent-review.yml',verified:true},
    implementing_pr:{repository:REPO,number:6001,head_sha_at_attestation:headB},
  }]);
  assert.equal(classifyPrQualification({...managedPr,head:{...managedPr.head,sha:headB}},[],null,
    {available:true,records:[preReconcileApprovedRecord]}).state,'success',
    'committed exact-HEAD V2 reviewer result in agent-store must qualify managed PR');
  // 8. Contradiction/race guard: newer changes_requested supersedes older approved on same HEAD.
  const supersededRecord=parseManagedAgentStoreRecord({
    schema_version:2,issue:7001,phase:'reviewing',
    pr:{number:6001,head_sha:headB},
    review:{head_sha:headB,outcome:'approved',run_id:90004},
  },[{
    schema_version:2,kind:'authenticated_agent_task_result',issue:7001,
    result:{kind:'reviewer',issue:7001,run_id:90005,run_attempt:1,target_sha:headB,outcome:'changes_requested'},
    source:{repository:REPO,path:'.github/workflows/agent-review.yml',verified:true},
    implementing_pr:{repository:REPO,number:6001,head_sha_at_attestation:headB},
  }]);
  assert.equal(classifyPrQualification({...managedPr,head:{...managedPr.head,sha:headB}},[],null,
    {available:true,records:[supersededRecord]}).state,'failure',
    'newer changes_requested must beat older approved on the same HEAD');
  // 9. Ordinary PR sharing the same HEAD SHA as an open managed PR must fail closed (anti-downgrade).
  const ordinarySameHead={...normal,number:6002,head:{...normal.head,sha:headA}};
  assert.equal(classifyPrQualification(ordinarySameHead,[managedPr],null,emptyStore).state,'failure',
    'ordinary PR sharing managed Publisher HEAD must never overwrite status with success');
  // 10. Non-publisher PR bound in agent-store is still treated as managed (anti-downgrade).
  const storeBoundNonPublisher={...normal,number:6003,head:{...normal.head,sha:headA}};
  const boundRecord=parseManagedAgentStoreRecord({
    schema_version:2,issue:7002,phase:'reviewing',
    pr:{number:6003,head_sha:headA},review:null,
  });
  assert.equal(classifyPrQualification(storeBoundNonPublisher,[],null,
    {available:true,records:[boundRecord]}).state,'pending',
    'PR bound in durable agent-store must require latest-HEAD Reviewer approval even if author is not publisher');

  process.stdout.write('staging convergence native auto-merge self-test: PASS\n');
}

if(process.argv[1]?.endsWith('/staging-convergence-automerge.mjs')){
  if(process.argv[2]==='self-test')selfTest();
  else if(process.argv[2]==='classify')await qualifyPullRequestEvent();
  else if(process.argv[2]==='finish-quality-preflight') {
    assert.ok(['success','failure','cancelled','skipped'].includes(process.env.PREFLIGHT_RESULT));
    await qualifyPullRequestEvent(process.env.PREFLIGHT_RESULT);
  }
  else if(process.argv[2]==='reconcile-managed-pr') {
    const prNum=Number(process.argv[3]);
    const headSha=String(process.argv[4]??'');
    await reconcileManagedPrQualification(prNum,headSha);
  }
  else throw Error('usage: self-test | classify | finish-quality-preflight | reconcile-managed-pr <pr> <head_sha>');
}
