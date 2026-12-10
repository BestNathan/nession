#!/usr/bin/env node
// #2926: deterministic, fail-closed gate for two-hour convergence merge proposals.
// The model is never allowed to issue or certify this verdict.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {execFileSync} from 'node:child_process';
import {parsePreMergeIssueNumbers,parseClosingIssueNumbers,validateRequirementBody,isAcceptanceIssue}
  from './requirement-acceptance.mjs';
import {isNativeConvergencePr,isNativePromotionPr,verifiedConvergenceBatch,convergenceApproval,
  convergenceBatchDigest}
  from './staging-convergence-pr.mjs';
import {integrationTree}
  from './staging-convergence-composition.mjs';
import {collectPromotionIdentity,evaluateCollectedPromotionIdentity,revalidatePromotionIdentity,
  promotionIdentityTestEvidence,PROMOTION_ENVIRONMENT}
  from './deployment-promotion-identity.mjs';

const SHA=/^[0-9a-f]{40}$/;
const REPO='BestNathan/nession';
const OWNER='BestNathan';
// Immutable numeric account id: a login can be renamed, an account id cannot.
const OWNER_ID=26139217;
// #4140 one-time migration (owner decision 2026-12-10): exactly one historical
// manual checked-head sync needs promotion provenance reconstructed. This is a
// pinned record, not a reusable manual-sync exception: only this merge can use
// the historical proof, and every pinned fact is re-verified against immutable
// Git/API facts before anything is granted. The record is the owner approval;
// a future manual sync requires its own explicit decision and record.
export const HISTORICAL_MANUAL_SYNC_MIGRATION=Object.freeze({
  merge_sha:'8de934732c5297b5a6275ce9e4166036b6a2ad0a',
  source_pr:5224,
  integration_head:'34334a14869483bdcc5a63f1dfab9fb63eb2c4a2',
  lane_sha:'855534d19e68a49b1880085f8bb7e15c7440f8aa',
  main_sha:'d2a346474c35aff852f5217d30ed0f9c436e2178',
  composed_tree:'a947754b658fac202ca2649ef2f4f266f27c3b42',
  e2e_run_id:48473033819,
  e2e_run_attempt:4,
  e2e_plan_digest:
    'cb3ebe49105cfd45903be15d59660dc5d67355df717d5acdf8cf2f32c81950ef',
});
export function pinnedHistoricalMigration({pr,mergeSha}){
  const migration=HISTORICAL_MANUAL_SYNC_MIGRATION;
  return migration&&Number.isSafeInteger(pr?.number)&&
    pr.number===migration.source_pr&&pr?.head?.sha===migration.integration_head&&
    mergeSha===migration.merge_sha?migration:null;
}
const REQUIRED=[
  '.github/workflows/ci-quality.yml',
  '.github/workflows/acceptance-case-smoke.yml',
  '.github/workflows/e2e-tests.yml',
];
const DEPLOY='.github/workflows/deploy-staging-ghcr.yml';
const fail=reason=>({ready:false,reason});
const okay=details=>({ready:true,reason:'QUALIFIED',...details});

// GitHub may empty workflow run.pull_requests after a convergence sync PR
// merges. Only a separately Git-verified historic source may use immutable
// source SHA/branch/repository and creation-to-merge-time identity instead.
// `nativeRequired` keeps the native marker requirement for every caller that
// has not independently certified a historical manual checked-head sync
// (#4140); the certifier below is the only non-native caller.
function historicalRunAssociation(run,pr,expectedHead,{nativeRequired=true}={}){
  if(!pr||(nativeRequired&&!isNativeConvergencePr(pr))||!pr.merged_at||
     pr.head?.sha!==expectedHead||pr.head?.repo?.full_name!==REPO||
     pr.base?.ref!=='staging'||pr.base?.repo?.full_name!==REPO||
     !Array.isArray(run.pull_requests)||run.pull_requests.length!==0||
     run.head_branch!==pr.head.ref||run.repository?.full_name!==REPO||
     run.head_repository?.full_name!==REPO)return false;
  const started=Date.parse(run.created_at??'');
  const opened=Date.parse(pr.created_at??'');
  const merged=Date.parse(pr.merged_at??'');
  return Number.isFinite(started)&&Number.isFinite(opened)&&
    Number.isFinite(merged)&&opened<=started&&started<=merged;
}

// One authoritative exact-HEAD checks policy for initial Staging sync and
// later main promotion. A merged PR never inherits a status from its newer
// branch tip, and skipped/missing/failed source jobs cannot authorize release.
export function requiredSourceRuns(prNumber,expectedHead,workflowRuns=[],
  historicalPr=null,{nativeRequired=true,verifyFailedRun=null}={}){
  if(!Number.isSafeInteger(prNumber)||prNumber<=0||!SHA.test(expectedHead)||
      !Array.isArray(workflowRuns)||workflowRuns.length>100)
    return fail('INVALID_RUN_INVENTORY');
  const checks=[];
  for(const path of REQUIRED){
    const matches=workflowRuns.filter(run=>run.path?.split('@')[0]===path &&
      run.head_sha===expectedHead&&run.event==='pull_request'&&
      run.head_repository?.full_name===REPO&&
      (Array.isArray(run.pull_requests)&&
        run.pull_requests.some(p=>p.number===prNumber)||
        historicalPr?.number===prNumber&&
        historicalRunAssociation(run,historicalPr,expectedHead,{nativeRequired})));
    const newest=matches.sort((a,b)=>(b.run_number??0)-(a.run_number??0)||
      (b.run_attempt??0)-(a.run_attempt??0)||(b.id??0)-(a.id??0))[0];
    // #4140 owner decision (2026-12-10, recorded on #5177): the ONLY way a
    // non-success newest run can still satisfy its obligation is an explicit
    // caller-supplied proof for that exact run. The historical manual-sync
    // certifier is the only caller that supplies one, and it accepts only an
    // exact-head selected-E2E run whose artifact shows zero failures/skips.
    const proven=!!newest&&newest.conclusion!=='success'&&
      typeof verifyFailedRun==='function'&&verifyFailedRun({path,run:newest})===true;
    if(!newest||newest.status!=='completed'||
       (newest.conclusion!=='success'&&!proven)||
       !Number.isSafeInteger(newest.id)||newest.id<=0||
       !Number.isSafeInteger(newest.run_attempt)||newest.run_attempt<=0)
      return fail('MISSING_EXACT_HEAD_PR_CHECK:'+path);
    // The matched run identities are the same policy verdict, exposed so a
    // trusted evidence collector can cite the exact Quality/Case/E2E runs
    // instead of re-implementing this association rule.
    checks.push({path,name:String(newest.name??''),run_id:newest.id,
      run_attempt:newest.run_attempt});
  }
  return okay({expectedHead,checks});
}

export function evaluatePull({pr,action,plan,baseSha,workflowRuns=[],nativeAuto=false}) {
  const branch=action==='sync-main-to-lane'?plan.branch:'main';
  const head=action==='sync-main-to-lane'?plan.sync_ref:plan.branch;
  if(!pr || !['sync-main-to-lane','promote-lane-to-main'].includes(action) ||
      !SHA.test(plan.main_sha)||!SHA.test(plan.sha)||
      (action==='sync-main-to-lane' &&
        (!SHA.test(plan.sync_head_sha)||!/^chore\/staging-sync-[a-zA-Z0-9-]+$/.test(plan.sync_ref??''))))
    return fail('INVALID_INPUT');
  if(pr.state!=='open'||pr.draft||!pr.body?.startsWith('Staging Convergence automated proposal')||
      pr.base?.ref!==branch||pr.head?.ref!==head ||
      pr.head?.repo?.full_name!==REPO)return fail('UNTRUSTED_PR_IDENTITY');
  const expectedHead=action==='sync-main-to-lane'?plan.sync_head_sha:plan.sha;
  const expectedBase=action==='sync-main-to-lane'?plan.sha:plan.main_sha;
  if(pr.head.sha!==expectedHead||pr.base.sha!==expectedBase||baseSha!==expectedBase)
    return fail('STALE_PR_SHA');
  if(pr.mergeable_state==='dirty' && pr.mergeable===false)
    return fail('MERGE_CONFLICT');
  // GitHub's mergeable_state=unstable can reflect *optional* checks still
  // running, even when the required exact-HEAD Quality / Case / E2E receipts
  // are all green (#3465, observed #3341 and merged #3472). Do not turn
  // optional unrelated jobs into a fourth universal convergence Gate.
  // Still reject merge conflicts, behind/blocked/unknown and negative GitHub
  // mergeability. GitHub's protected merge API remains authoritative.
  // #3689: With GitHub Native Auto-merge, our own required Qualification
  // status is pending/failed until *this* check completes. GitHub therefore
  // reports "blocked" even when all independent source checks are green.
  // Allow only a trusted, already-armed Publisher MERGE request to resolve
  // this circular dependency; GitHub still enforces every required check.
  const nativeQualificationWaiting=nativeAuto===true&&
    pr.user?.login==='nession-publisher[bot]'&&
    pr.auto_merge?.merge_method==='merge'&&
    pr.auto_merge?.enabled_by?.login==='nession-publisher[bot]'&&
    pr.mergeable_state==='blocked';
  if(pr.mergeable!==true||
     (!['clean','unstable'].includes(pr.mergeable_state)&&
      !nativeQualificationWaiting))
    return fail('PR_NOT_CLEAN_OR_REQUIRED_CHECKS_PENDING');
  const checks=requiredSourceRuns(pr.number,expectedHead,workflowRuns);
  if(!checks.ready)return checks;
  return okay({expectedHead,expectedBase});
}

export function evaluatePromotion({firstParentCommits=[],associations=[],issues=[],
  authenticatedNative=[],authenticatedHistoricalMigrations=[],deployRuns=[],laneSha,
  branch='staging',
  deployment_workflows=['deploy-staging-ghcr.yml'],identityCollected=null}) {
  if(!SHA.test(laneSha)||!Array.isArray(firstParentCommits)||
      firstParentCommits.length===0)
    return fail('EMPTY_PROMOTION');
  const run=deployRuns.filter(r=>deployment_workflows.some(file=>r.path?.split('@')[0]==='.github/workflows/'+file) &&
    r.head_sha===laneSha && r.head_branch===branch &&
    ['push','workflow_dispatch'].includes(r.event) &&
    r.repository?.full_name===REPO && r.head_repository?.full_name===REPO);
  // GitHub run inventories are not a stable ordering guarantee; an older
  // success must not mask a later failed/in-progress deployment attempt.
  const latest=[...run].sort((a,b)=>(b.run_number??0)-(a.run_number??0)||
    (b.run_attempt??0)-(a.run_attempt??0)||(b.id??0)-(a.id??0))[0];
  if(!latest||latest.status!=='completed'||latest.conclusion!=='success')
    return fail('STAGING_RELEASE_NOT_PROVEN');
  if(!Array.isArray(associations)||associations.length!==firstParentCommits.length)
    return fail('INCOMPLETE_PR_PROVENANCE');
  // History size is not an authorization rule: each unique merged commit must
  // still be independently bound to its source PR and proof below.
  const commitSet=new Set(firstParentCommits);
  if(commitSet.size!==firstParentCommits.length)
    return fail('INVALID_PR_PROVENANCE');
  if(!Array.isArray(authenticatedNative)||
     authenticatedNative.some(x=>!SHA.test(x)||!commitSet.has(x))||
     new Set(authenticatedNative).size!==authenticatedNative.length)
    return fail('INVALID_NATIVE_PROMOTION_PROOF');
  // #4140: the pinned one-time manual-sync migration is authenticated by the
  // separately Git/composition/run/artifact-verified certifier, never by PR text.
  if(!Array.isArray(authenticatedHistoricalMigrations)||
     authenticatedHistoricalMigrations.some(x=>!SHA.test(x)||!commitSet.has(x))||
     new Set(authenticatedHistoricalMigrations).size!==
       authenticatedHistoricalMigrations.length)
    return fail('INVALID_HISTORICAL_MIGRATION_PROOF');
  const native=new Set(authenticatedNative),
    historical=new Set(authenticatedHistoricalMigrations),referenced=new Set();
  for(let n=0;n<firstParentCommits.length;n++){
    const item=firstParentCommits[n],pairs=associations[n];
    if(!SHA.test(item)||!Array.isArray(pairs))return fail('INVALID_PR_PROVENANCE');
    const matches=pairs.filter(pr=>pr.merge_commit_sha===item&&pr.merged_at&&
      pr.base?.ref===branch&&pr.base?.repo?.full_name===REPO);
    if(matches.length!==1)return fail('MISSING_STAGING_MERGE_PR:'+item);
    const pr=matches[0];
    // Native PRs have no disposable Issue. Their digest, immutable two-parent
    // Git source, Owner approval and exact PR checks have been independently
    // re-attested in the trusted Main promoter; never trust this marker alone.
    if(isNativeConvergencePr(pr)){
      if(!native.has(item))return fail('UNATTESTED_NATIVE_STAGING_SYNC:'+item);
      // Native batch authorization comes exclusively from the independently
      // attested Git/Full/merge identity above, not text links in its PR.
      // Informational Refs #... are not duplicate Requirement obligations:
      // their ordinary source PRs still undergo per-Issue Acceptance below.
      // Explicit closing references remain prohibited for native syncs.
      if(parseClosingIssueNumbers(pr.body,'BestNathan','nession').length||
         parseClosingIssueNumbers(pr.title,'BestNathan','nession').length)
        return fail('NATIVE_STAGING_SYNC_HAS_CLOSING_ISSUE_ASSOCIATION:'+item);
      continue;
    }
    // The pinned historical migration may be admitted only when the certifier
    // proved the exact composition and source/artifact bindings from immutable
    // facts. It cannot close an Issue (same rule as a native sync); without
    // that proof the ordinary Issue-reference obligation below applies unchanged.
    if(historical.has(item)){
      if(parseClosingIssueNumbers(pr.body,'BestNathan','nession').length||
         parseClosingIssueNumbers(pr.title,'BestNathan','nession').length)
        return fail('HISTORICAL_MIGRATION_HAS_CLOSING_ISSUE_ASSOCIATION:'+item);
      continue;
    }
    // Ordinary feature/legacy sync Issues still require their exact source
    // acceptance. No source PR may inherit a newer unrelated Issue result.
    const numbers=parsePreMergeIssueNumbers(pr.body, 'BestNathan','nession',pr.title);
    if(numbers.length===0)return fail('UNASSOCIATED_STAGING_CHANGE:'+item);
    for(const number of numbers)referenced.add(number);
  }
  if(referenced.size===0&&native.size===0&&historical.size===0)
    return fail('NO_ACCEPTANCE_ISSUES');
  for(const n of referenced){
    const issue=issues.find(x=>x.number===n);
    if(!issue||!isAcceptanceIssue(issue)||issue.state_reason==='not_planned')
      return fail('MISSING_VALID_ISSUE:'+n);
    const report=validateRequirementBody(issue.body,{mode:'merge',targetBranch:'main'});
    if(!report.ok)return fail('PENDING_ISSUE_ACCEPTANCE:'+n);
  }
  // GHCR publication and the GitOps desired-state push are artifact/provenance
  // facts only. Promotion additionally requires the newest authenticated
  // four-role Staging identity for the exact candidate SHA and current
  // effective GitOps target. A missing/legacy/stale receipt never falls back
  // to the GHCR run or the workflow head SHA.
  if(branch!==PROMOTION_ENVIRONMENT)
    return fail('DEPLOYMENT_IDENTITY_MISMATCH:UNREGISTERED_PROMOTION_ENVIRONMENT');
  if(!identityCollected)
    return fail('DEPLOYMENT_ATTESTATION_PENDING:NO_IDENTITY_EVIDENCE');
  const identity=evaluateCollectedPromotionIdentity(identityCollected);
  if(!identity.ok)
    return fail(identity.reason+(identity.message?':'+identity.message:''));
  if(identity.evidence.source_sha!==laneSha ||
     identity.evidence.environment_id!==PROMOTION_ENVIRONMENT)
    return fail('DEPLOYMENT_IDENTITY_MISMATCH:IDENTITY_TARGET_DRIFT');
  return okay({issueNumbers:[...referenced].sort((a,b)=>a-b),
    nativeMergeShas:[...native].sort(),
    historicalMigrationShas:[...historical].sort(),identity:identity.evidence});
}

function read(route){
  const token=process.env.READ_GITHUB_TOKEN;
  if(!token)throw new Error('READ_GITHUB_TOKEN is required');
  return JSON.parse(execFileSync('gh',['api','repos/'+REPO+'/'+route],
    {encoding:'utf8',env:{...process.env,GH_TOKEN:token},maxBuffer:4_000_000}));
}
// Never nest a workflow-runs endpoint inside the repository-wide runs query.
// The latter silently lost exact-SHA staging deployment proof during promotion.
export function workflowRunsRoute(route){
  if(typeof route!=='string'||!(
    /^head_sha=[a-f0-9]{40}&event=pull_request$/.test(route)||
    /^actions\/workflows\/[A-Za-z0-9._-]+\.ya?ml\/runs\?head_sha=[a-f0-9]{40}$/.test(route)
  ))throw Error('invalid bounded workflow run route');
  return (route.startsWith('actions/workflows/')?route:'actions/runs?'+route)+
    '&per_page=100';
}
function getRuns(route){
  const result=read(workflowRunsRoute(route));
  if(!Array.isArray(result.workflow_runs)||result.total_count>100)
    throw new Error('unbounded workflow run inventory');
  return result.workflow_runs;
}
function git(args){
  return execFileSync('git',args,{encoding:'utf8',maxBuffer:4_000_000}).trim();
}

// Only Main's trusted controller can supply this proof; an arbitrary PR
// marker, Issue label or model verdict is never enough to promote a native
// Staging integration. Reconstruct Git bytes, verified Full proof and
// independent exact-source PR Runs for EVERY merged sync commit.
// A missing historic native-source check is NOT necessarily a missing
// check on today's promotion PR. Bind the failure to its real source PR,
// integration HEAD and merged SHA; keep the original fail-closed predicate.
function nativeSourceCheckDenial(pr,mergeSha,headSha,source,sourceRuns){
  const candidates=sourceRuns.filter(r=>REQUIRED.includes(r.path?.split('@')[0]))
    .slice(0,20).map(r=>({
      id:r.id,path:r.path,head_sha:r.head_sha,event:r.event,
      status:r.status,conclusion:r.conclusion,run_attempt:r.run_attempt,
      head_repo:r.head_repository?.full_name??null,
      associated_prs:Array.isArray(r.pull_requests)
        ?r.pull_requests.map(p=>p.number):null,
    }));
  return {
    reason:'NATIVE_SOURCE_'+source.reason+':PR_'+pr.number+
      ':HEAD_'+headSha+':MERGE_'+mergeSha,
    diagnostic:{source_pr:pr.number,source_head:headSha,merge_sha:mergeSha,
      reason:source.reason,run_count:sourceRuns.length,candidates},
  };
}

export function certifyNativeMerge({pr,mergeSha,repoRoot=process.cwd(),
  branch='staging',sourceRuns=[]}){
  if(!isNativeConvergencePr(pr)||!SHA.test(mergeSha)||!pr?.merged_at||
     pr.merge_commit_sha!==mergeSha||pr.base?.ref!==branch||
     pr.base?.repo?.full_name!==REPO)
    return fail('INVALID_NATIVE_MERGE_PR');
  let parents;
  try {
    parents=execFileSync('git',['rev-list','--parents','-n','1',mergeSha],{
      cwd:repoRoot,encoding:'utf8',maxBuffer:4_000_000,
      stdio:['ignore','pipe','pipe'],
    }).trim().split(/\s+/);
  } catch {
    // A forged or unavailable merge commit cannot crash the evaluator or be
    // treated as a successful GitHub merge. Deny deterministically.
    return fail('NATIVE_MERGE_COMMIT_UNAVAILABLE');
  }
  if(parents.length!==3||parents[0]!==mergeSha||
     parents[2]!==pr.head?.sha)
    return fail('NATIVE_MERGE_PARENTS_MISMATCH');
  let batch;
  try{
    batch=verifiedConvergenceBatch(pr,repoRoot,parents[1],mergeSha,
      {requireCheckout:false});
  }catch(error){
    return fail('NATIVE_GIT_SOURCE_NOT_ATTESTED:'+error.message);
  }
  // Every historical native merge is certified by its immutable parents,
  // source marker and original scoped PR checks. Full is only an independent
  // periodic Main regression; it cannot supersede or veto this proof (#3465).
  const approval=convergenceApproval(batch);
  if(!approval.approved)
    return fail('NATIVE_'+approval.reason+':'+batch.integration_head);
  const source=requiredSourceRuns(pr.number,batch.integration_head,sourceRuns,pr);
  if(!source.ready){
    const denial=nativeSourceCheckDenial(pr,mergeSha,batch.integration_head,
      source,sourceRuns);
    console.error('staging convergence native source diagnostic: '+
      JSON.stringify(denial.diagnostic));
    return fail(denial.reason);
  }
  return okay({integrationHead:batch.integration_head,
    sourceBatchDigest:convergenceBatchDigest(batch)});
}

// #4140: a historical manual checked-head sync
// predates the native convergence marker (e.g. the emergency #5224 sync merged
// while the controller conflict path was being repaired). The controller
// explicitly refuses to adopt manual sync PRs, so promotion may authenticate
// one ONLY from immutable Git and GitHub facts, never from its own text:
//   - the owner (not a bot) merged the PR and it closes no Issue (a sync is
//     never an acceptance shortcut);
//   - the merge commit's second parent is the checked integration head and
//     its tree is exactly that head's tree (the checked head is what merged);
//   - the integration head's parents are [staging base, main commit] and that
//     main commit is an ancestor of the current trusted Main;
//   - the shared composition owner regenerates exactly that head tree from
//     the same lane/main pair (no marker, branch name or PR text is trusted);
//   - every required exact-head Quality/Case/E2E source run succeeded, except
//     that the exact-head selected-E2E run may satisfy its obligation through
//     the owner-approved zero-failure flaky proof below (a head predating a
//     harness fix can never produce a clean replay).
// A failure here grants nothing: the ordinary Issue-reference obligation in
// evaluatePromotion still applies unchanged.
function isTrustedMainAncestor(repoRoot,sha){
  try{
    execFileSync('git',['merge-base','--is-ancestor',sha,'refs/remotes/origin/main'],
      {cwd:repoRoot,stdio:'ignore'});
    return true;
  }catch{return false;}
}
function gitParents(repoRoot,sha){
  return execFileSync('git',['rev-list','--parents','-n','1',sha],{
    cwd:repoRoot,encoding:'utf8',maxBuffer:4_000_000,stdio:['ignore','pipe','pipe'],
  }).trim().split(/\s+/);
}
function gitTree(repoRoot,rev){
  return execFileSync('git',['rev-parse',rev+'^{tree}'],{
    cwd:repoRoot,encoding:'utf8',maxBuffer:1_000_000,stdio:['ignore','pipe','pipe'],
  }).trim();
}
// The actual owner actor, not any `User` account: both the source PR author
// and the merger must be the repository owner account itself (login and
// immutable numeric id), never a same-login lookalike or any other User.
function isOwnerActor(actor){
  return actor?.login===OWNER&&actor?.type==='User'&&actor?.id===OWNER_ID;
}
export function historicalManualSyncGitProof({pr,mergeSha,repoRoot=process.cwd(),
  branch='staging',migration}){
  if(!migration||!SHA.test(migration.merge_sha??'')||
     !SHA.test(migration.integration_head??'')||
     !SHA.test(migration.lane_sha??'')||!SHA.test(migration.main_sha??'')||
     !SHA.test(migration.composed_tree??''))
    return fail('INVALID_HISTORICAL_MIGRATION');
  if(!pr||pr.number!==migration.source_pr||mergeSha!==migration.merge_sha||
     pr.head?.sha!==migration.integration_head)
    return fail('HISTORICAL_MANUAL_SYNC_MIGRATION_MISMATCH');
  if(isNativeConvergencePr(pr)||!pr.merged_at||pr.merge_commit_sha!==mergeSha||
     pr.base?.ref!==branch||pr.base?.repo?.full_name!==REPO||
     pr.head?.repo?.full_name!==REPO||!isOwnerActor(pr.user)||
     !isOwnerActor(pr.merged_by)||
     parseClosingIssueNumbers(pr.body,'BestNathan','nession').length||
     parseClosingIssueNumbers(pr.title,'BestNathan','nession').length)
    return fail('INVALID_HISTORICAL_MANUAL_SYNC');
  let parents,headParents;
  try{
    parents=gitParents(repoRoot,mergeSha);
    headParents=gitParents(repoRoot,pr.head.sha);
  }catch{
    return fail('HISTORICAL_MANUAL_SYNC_GIT_UNAVAILABLE');
  }
  if(parents.length!==3||parents[0]!==mergeSha||parents[2]!==pr.head.sha)
    return fail('HISTORICAL_MANUAL_SYNC_MERGE_PARENTS_MISMATCH');
  const lane=parents[1];
  if(headParents.length!==3||headParents[0]!==pr.head.sha||
     headParents[1]!==lane||!SHA.test(headParents[2]))
    return fail('HISTORICAL_MANUAL_SYNC_INTEGRATION_PARENTS_MISMATCH');
  const main=headParents[2];
  if(lane!==migration.lane_sha||main!==migration.main_sha)
    return fail('HISTORICAL_MANUAL_SYNC_MIGRATION_MISMATCH');
  if(!isTrustedMainAncestor(repoRoot,main))
    return fail('HISTORICAL_MANUAL_SYNC_MAIN_NOT_TRUSTED');
  let mergeTree,headTree;
  try{
    mergeTree=gitTree(repoRoot,mergeSha);
    headTree=gitTree(repoRoot,pr.head.sha);
  }catch{
    return fail('HISTORICAL_MANUAL_SYNC_GIT_UNAVAILABLE');
  }
  if(!SHA.test(mergeTree)||!SHA.test(headTree)||mergeTree!==headTree)
    return fail('HISTORICAL_MANUAL_SYNC_CONTENT_MISMATCH');
  if(headTree!==migration.composed_tree)
    return fail('HISTORICAL_MANUAL_SYNC_MIGRATION_MISMATCH');
  let composed;
  try{
    composed=integrationTree(repoRoot,lane,main);
  }catch(error){
    return fail('HISTORICAL_MANUAL_SYNC_COMPOSITION_UNAVAILABLE:'+
      String(error?.message??error).slice(0,160));
  }
  if(!composed?.tree||composed.tree!==migration.composed_tree)
    return fail('HISTORICAL_MANUAL_SYNC_COMPOSITION_MISMATCH');
  return okay({integrationHead:pr.head.sha,composedTree:headTree,
    laneSha:lane,mainSha:main});
}
export const HISTORICAL_E2E_PROOF_STEP=
  'Enforce authenticated selected-E2E execution result';
// Owner decision 2026-12-10 (recorded on #5177): the one historical checked
// head in the pinned migration predates a test-harness fix, so its
// selected-E2E replay is deterministically pass-on-retry flaky on every attempt
// (it cold-compiles oauth_browser_harness inside a 30s beforeAll, fixed later
// by 2936f1190). For the pinned migration ONLY, such a run satisfies the E2E
// obligation when its immutable artifact proves the plan ran to completion with
// zero failed and zero skipped tests for every selected ID AND the run failed
// only that flaky-projection enforcer. A real failure or skip, a different
// plan/head/PR, a replaced attempt, or any other failed step never qualifies.
export function zeroFailureSelectedE2E({run,plan,results,head,prNumber}){
  if(!run||run.path?.split('@')[0]!=='.github/workflows/e2e-tests.yml'||
     run.event!=='pull_request'||run.head_sha!==head||
     run.status!=='completed'||run.conclusion!=='failure')return false;
  if(!plan||plan.schema_version!==1||plan.kind!=='issue_e2e_selection'||
     plan.mode!=='selected'||plan.target_sha!==head||plan.pr_number!==prNumber||
     typeof plan.plan_digest!=='string'||
     !/^[0-9a-f]{64}$/.test(plan.plan_digest)||
     !Array.isArray(plan.selected)||plan.selected.length===0)return false;
  const ids=plan.selected.map(item=>item?.id);
  if(ids.some(id=>typeof id!=='string'||id.length===0)||
     new Set(ids).size!==ids.length)return false;
  // The artifact metadata must itself name the exact run/attempt/head/plan it
  // was produced for; a stale or replaced artifact never qualifies.
  if(!results||results.status!=='Unproven'||
     results.run_id!==run.id||results.run_attempt!==run.run_attempt||
     results.target_sha!==head||results.plan_digest!==plan.plan_digest||
     !Array.isArray(results.results)||results.results.length!==ids.length)
    return false;
  const selected=new Set(ids),seen=new Set();
  let flaky=0;
  for(const item of results.results){
    // Exactly one result per selected ID: a duplicate would otherwise hide a
    // selected ID that never ran.
    if(!item||!selected.has(item.id)||seen.has(item.id)||
       item.result!=='Pending'||
       !Number.isSafeInteger(item.discovered)||item.discovered<=0||
       !Number.isSafeInteger(item.passed)||item.passed<0||
       !Number.isSafeInteger(item.flaky)||item.flaky<0||
       item.failed!==0||item.skipped!==0||
       item.passed+item.flaky!==item.discovered)return false;
    seen.add(item.id);
    flaky+=item.flaky;
  }
  return seen.size===selected.size&&flaky>0;
}
export function historicalE2EFlakyRun({runPath,run},pr,{migration=null}={}){
  if(runPath!=='.github/workflows/e2e-tests.yml'||!run||
     !Number.isSafeInteger(run.id)||run.id<=0||
     !Number.isSafeInteger(run.run_attempt)||run.run_attempt<=0||
     run.event!=='pull_request'||run.head_sha!==pr?.head?.sha||
     (migration&&(run.id!==migration.e2e_run_id||
       run.run_attempt!==migration.e2e_run_attempt)))return false;
  const token=process.env.READ_GITHUB_TOKEN;
  if(!token)return false;
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),'nession-historical-e2e-'));
  let plan,results,failedSteps,failedJobs;
  try{
    // The artifact must exist for this run. GitHub serves run-level artifacts
    // from the current attempt; the artifact's own run/attempt metadata and the
    // post-download re-read below bind it to the exact pinned attempt.
    const artifacts=read('actions/runs/'+run.id+'/artifacts?per_page=100').artifacts;
    if(!Array.isArray(artifacts)||!artifacts.some(artifact=>
      artifact.name==='issue-e2e-verification'&&artifact.expired===false))
      return false;
    execFileSync('gh',['run','download',String(run.id),'--repo',REPO,
      '--name','issue-e2e-verification','--dir',dir],{
      env:{...process.env,GH_TOKEN:token},
      encoding:'utf8',stdio:['ignore','pipe','pipe'],maxBuffer:8_000_000});
    plan=JSON.parse(fs.readFileSync(path.join(dir,'plan.json'),'utf8'));
    results=JSON.parse(fs.readFileSync(path.join(dir,'results.json'),'utf8'));
    // gh downloads the latest attempt; re-read the run to prove the attempt
    // (and head) did not change between the listing and the download.
    const current=read('actions/runs/'+run.id);
    if(current?.id!==run.id||current?.run_attempt!==run.run_attempt||
       current?.head_sha!==run.head_sha||current?.status!=='completed'||
       current?.conclusion!=='failure')return false;
    if(migration&&plan?.plan_digest!==migration.e2e_plan_digest)return false;
    // Every job of the exact attempt, with complete accounting: a truncated
    // page must not hide a second failure.
    const jobPage=read('actions/runs/'+run.id+'/attempts/'+run.run_attempt+
      '/jobs?per_page=100');
    const jobs=jobPage?.jobs;
    if(!Number.isSafeInteger(jobPage?.total_count)||!Array.isArray(jobs)||
       jobPage.total_count!==jobs.length)return false;
    const allowed=new Set(['success','failure','skipped']);
    if(jobs.some(job=>!allowed.has(job?.conclusion)))return false;
    failedJobs=jobs.filter(job=>job?.conclusion==='failure');
    failedSteps=jobs.flatMap(job=>(Array.isArray(job.steps)?job.steps:[])
      .filter(step=>step.conclusion==='failure').map(step=>step.name));
  }catch{return false;}
  finally{fs.rmSync(dir,{recursive:true,force:true});}
  return zeroFailureSelectedE2E({run,plan,results,head:pr.head.sha,
    prNumber:pr.number}) && failedJobs.length===1 &&
    failedSteps.length===1 && failedSteps[0]===HISTORICAL_E2E_PROOF_STEP;
}
export function certifyHistoricalManualSyncMigration({pr,mergeSha,migration,
  repoRoot=process.cwd(),branch='staging',sourceRuns=[],verifyFailedRun=null}){
  const gitProof=historicalManualSyncGitProof({pr,mergeSha,repoRoot,branch,
    migration});
  if(!gitProof.ready)return gitProof;
  const source=requiredSourceRuns(pr.number,pr.head.sha,sourceRuns,pr,
    {nativeRequired:false,verifyFailedRun});
  if(!source.ready)return fail('HISTORICAL_MANUAL_SYNC_'+source.reason);
  return okay({integrationHead:gitProof.integrationHead,
    composedTree:gitProof.composedTree,laneSha:gitProof.laneSha,
    mainSha:gitProof.mainSha});
}
// Production entry point: only the single pinned migration may use the
// historical proof, and its E2E obligation is bound to the pinned run/attempt
// artifact. There is no general reusable manual-sync path.
export function certifyHistoricalManualSync({pr,mergeSha,repoRoot=process.cwd(),
  branch='staging',sourceRuns=[]}){
  const migration=pinnedHistoricalMigration({pr,mergeSha});
  if(!migration)return fail('NOT_PINNED_HISTORICAL_SYNC_MIGRATION');
  return certifyHistoricalManualSyncMigration({pr,mergeSha,migration,repoRoot,
    branch,sourceRuns,verifyFailedRun:({path,run})=>
      historicalE2EFlakyRun({runPath:path,run},pr,{migration})});
}

// Optional owner-triggered Full evidence remains independently authenticated
// for diagnostics and historical consumers. It never authorizes or blocks a
// source-sync or promotion merge (#3465).
export function attestPromotionCandidateFull({pr,laneSha,run,jobs=[],comment,botReceipt}){
  const title='Comment E2E #'+pr?.number+' comment:'+comment?.id;
  if(!isNativePromotionPr(pr)||pr.state!=='open'||
     pr.head.sha!==laneSha||!SHA.test(laneSha??'')||
     !Number.isSafeInteger(comment?.id)||comment.id<=0||
     comment.body?.trim()!=='/e2e full'||
     comment.user?.login!=='BestNathan'||comment.user?.type!=='User'||
     comment.author_association!=='OWNER'||
     comment.issue_url!=='https://api.github.com/repos/'+REPO+'/issues/'+pr.number||
     !comment.created_at||comment.updated_at!==comment.created_at||
     // GitHub's run.head_sha is the dispatcher's main SHA, NOT the
     // workflow's requested target_sha. The trusted router's immutable
     // source-bound receipt carries the actual requested target.
     botReceipt?.user?.login!=='github-actions[bot]'||
     botReceipt?.user?.id!==41898282||
     botReceipt?.user?.type!=='Bot'||
     botReceipt.issue_url!=='https://api.github.com/repos/'+REPO+'/issues/'+pr.number||
     !botReceipt.created_at||
     botReceipt.updated_at!==botReceipt.created_at||
     botReceipt.body!==(
       'Comment command `/e2e full` accepted for PR #'+pr.number+
       ' at '+laneSha+'. [Actions run](https://github.com/'+REPO+
       '/actions/runs/'+run?.id+'). This request is not an Acceptance Pass.\n\n'+
       '<!-- nession-command-comment:'+comment.id+' -->')||
     Date.parse(botReceipt.created_at)<Date.parse(run?.created_at??'')||
     run?.path?.split('@')[0]!=='.github/workflows/e2e-full-regression.yml'||
     run.display_title!==title||
     ![title,'E2E / Full Regression'].includes(run.name)||
     run.event!=='workflow_dispatch'||run.head_branch!=='main'||
     run.actor?.login!=='github-actions[bot]'||
     run.repository?.full_name!==REPO||
     run.head_repository?.full_name!==REPO||
     !SHA.test(run.head_sha??'')||
     run.status!=='completed'||run.conclusion!=='success'||
     !Number.isSafeInteger(run.id)||run.id<=0||
     !Number.isSafeInteger(run.run_attempt)||run.run_attempt<=0||
     !Number.isFinite(Date.parse(run.created_at??''))||
     Date.parse(run.created_at)<Date.parse(comment.created_at)||
     !Array.isArray(jobs)||jobs.length>100)return null;
  const full=jobs.filter(job=>job.name==='full'&&job.run_id===run.id&&
    (job.run_attempt==null||job.run_attempt===run.run_attempt));
  if(full.length!==1||full[0].status!=='completed'||
     full[0].conclusion!=='success')return null;
  const passed=new Set((full[0].steps??[])
    .filter(step=>step.status==='completed'&&step.conclusion==='success')
    .map(step=>step.name));
  for(const step of ['Verify original PR comment and exact HEAD for routed Full',
      'Resolve immutable branch/SHA target',
      'Run full canonical Playwright suite at pinned SHA',
      'Verify complete per-ID assertions']){
    if(!passed.has(step))return null;
  }
  return {verified:true,source_head_sha:laneSha,executed_at:run.created_at,
    run_id:run.id,run_attempt:run.run_attempt};
}

// The newest matching Full run wins. A newer failed/in-progress attempt
// cannot be masked by an older successful browser execution.
export function latestPromotionCandidateFull(pr,runs=[]){
  if(!Array.isArray(runs)||runs.length>=100)
    throw Error('unbounded promotion candidate Full inventory');
  const prefix='Comment E2E #'+pr?.number+' comment:';
  return runs.filter(r=>r.display_title?.startsWith(prefix)&&
    /^Comment E2E #[1-9][0-9]* comment:[1-9][0-9]*$/.test(r.display_title)&&
    r.path?.split('@')[0]==='.github/workflows/e2e-full-regression.yml'&&
    r.event==='workflow_dispatch'&&r.head_branch==='main'&&
    r.repository?.full_name===REPO&&r.head_repository?.full_name===REPO)
    .sort((a,b)=>(b.run_number??0)-(a.run_number??0)||
      (b.run_attempt??0)-(a.run_attempt??0)||(b.id??0)-(a.id??0))[0]??null;
}

function promotionIdentityFailure(error){
  const message=String(error instanceof Error?error.message:String(error??''))
    .replace(/\s+/g,' ').slice(0,160)||'deployment identity unavailable';
  if(/ambiguous|unbounded|invalid|unsafe|mismatch|disagree|missing|truncated|unsupported|not a |no four-role|legacy three-role/i.test(message))
    return fail('DEPLOYMENT_IDENTITY_MISMATCH:'+message);
  return fail('INFRA_UNAVAILABLE:'+message);
}

export function collectPromotionIdentityForQualification({
  laneSha,environmentId=PROMOTION_ENVIRONMENT,readFn=read,gitFn=git,
}){
  try{
    return collectPromotionIdentity({laneSha,environmentId,read:readFn,git:gitFn});
  }catch(error){
    return promotionIdentityFailure(error);
  }
}

// Read-only evidence for the Convergence summary. It uses the canonical
// collector/evaluator, never publishes a status or authorizes a merge. A
// non-qualified reason is a fact about the current identity, not an error.
export function promotionIdentityReadback({
  laneSha,environmentId=PROMOTION_ENVIRONMENT,readFn=read,gitFn=git,
}){
  const collected=collectPromotionIdentityForQualification(
    {laneSha,environmentId,readFn,gitFn});
  if(collected.ready===false)
    return {laneSha,environmentId,reason:collected.reason,
      source_sha:laneSha,receipt:null};
  const result=evaluateCollectedPromotionIdentity(collected);
  return {
    laneSha,environmentId,
    reason:result.reason,
    ...(result.message?{message:result.message}:{}),
    ...(result.ok?{verified:true,source_sha:result.evidence.source_sha,
      current_gitops_revision:result.evidence.current_gitops_revision,
      receipt_gitops_revision:result.evidence.receipt_gitops_revision,
      source_run_id:result.evidence.source_run_id,
      source_run_attempt:result.evidence.source_run_attempt,
      execution_id:result.evidence.execution_id,
      observed_at:result.evidence.observed_at,
      roles:result.evidence.roles,
      image_digests:result.evidence.image_digests}:{
      verified:false,source_sha:laneSha,receipt:null}),
  };
}

// Final read before publishing a required qualification status or merging.
// The same receipt and current GitOps revision must still be the newest
// authenticated evidence; otherwise a stale success is never published.
export function assertPromotionIdentityCurrent({laneSha,environmentId=PROMOTION_ENVIRONMENT,
  expected,readFn=read,gitFn=git}){
  let collected;
  try{
    collected=collectPromotionIdentity({laneSha,environmentId,read:readFn,git:gitFn});
  }catch(error){
    return promotionIdentityFailure(error);
  }
  const result=revalidatePromotionIdentity(collected,expected);
  if(!result.ok)
    return fail(result.reason+(result.message?':'+result.message:''));
  return result;
}

export function qualify({action,prNumber,mainSha,laneSha,branch,
    syncRef=null,syncHeadSha=null,deployment_workflows=[],nativeAuto=false}) {
  if(!Number.isSafeInteger(prNumber)||prNumber<=0||!SHA.test(mainSha)||
     !SHA.test(laneSha)||!/^[A-Za-z0-9][A-Za-z0-9._/-]{0,100}$/.test(branch)||branch==='main'||
     (action==='promote-lane-to-main'&&!deployment_workflows.length))throw new Error('invalid exact convergence target');
  const pr=read('pulls/'+prNumber);
  const baseRef=action==='sync-main-to-lane'?branch:'main';
  const baseSha=git(['ls-remote','origin','refs/heads/'+baseRef]).split(/\s+/)[0];
  const expectedHead=action==='sync-main-to-lane'?syncHeadSha:laneSha;
  const runs=getRuns('head_sha='+expectedHead+'&event=pull_request');
  const preliminary=evaluatePull({pr,action,plan:{branch,main_sha:mainSha,sha:laneSha,
    sync_ref:syncRef,sync_head_sha:syncHeadSha},baseSha,workflowRuns:runs,nativeAuto});
  if(!preliminary.ready) {
    // #3248: the controller has observed a missing exact-head check even
    // when public GitHub REST reports that run as successful. Emit the
    // bounded authenticated inventory *fields*, not a replacement verdict.
    // The fail-closed source/run/PR matching above remains authoritative.
    if(preliminary.reason.startsWith('MISSING_EXACT_HEAD_PR_CHECK:')) {
      const candidates=runs.filter(r =>
        REQUIRED.includes(r.path?.split('@')[0]) ||
        r.head_sha===expectedHead).slice(0,20);
      console.error('staging convergence exact-head PR check diagnostic: '+
        JSON.stringify({
          reason:preliminary.reason,
          pr_number:pr.number,expected_head:expectedHead,
          run_count:runs.length,
          candidates:candidates.map(r=>({
            id:r.id,path:r.path,head_sha:r.head_sha,event:r.event,
            status:r.status,conclusion:r.conclusion,
            head_repo:r.head_repository?.full_name??null,
            associated_prs:Array.isArray(r.pull_requests)
              ?r.pull_requests.map(p=>p.number):null,
            run_number:r.run_number,run_attempt:r.run_attempt,
          })),
        }));
    }
    return preliminary;
  }
  if(action==='sync-main-to-lane')return preliminary;

  // A code-promotion merge must not silently become a Production release.
  // Production's current version-tag retry path can publish even without a bump
  // if its tag is absent. Keep the explicit release/version owner separate.
  const versionOf=(ref,path)=> {
    const text=git(['show','origin/'+ref+':'+path]);
    const match=path==='Cargo.toml'
      ? /^version\s*=\s*"([^"]+)"/m.exec(text)
      : /"version"\s*:\s*"([^"]+)"/.exec(text);
    if(!match)throw Error('missing release version in '+ref+':'+path);
    return match[1];
  };
  const mainRust=versionOf('main','Cargo.toml');
  const mainWeb=versionOf('main','web/package.json');
  if(mainRust!==mainWeb ||
     versionOf(branch,'Cargo.toml')!==mainRust ||
     versionOf(branch,'web/package.json')!==mainWeb) {
    return fail('VERSION_CHANGE_REQUIRES_SEPARATE_RELEASE_PR');
  }
  const tag=git(['ls-remote','--tags','--refs','origin','refs/tags/v'+mainRust]);
  if(!tag||!SHA.test(tag.split(/\s+/)[0]))return fail('CURRENT_RELEASE_TAG_NOT_FOUND');

  // Verify the *entire* exact main..staging first-parent history, regardless
  // of commit count. A cherry-pick/direct push still lacks the required merged
  // source PR and cannot pass the provenance/Issue acceptance checks below.
  const commits=git(['rev-list','--first-parent','--reverse','origin/main..origin/'+branch])
    .split('\n').filter(Boolean);
  if(commits.length===0)return fail('EMPTY_PROMOTION');
  const associations=commits.map(sha=>read('commits/'+sha+'/pulls?per_page=100'));
  const numberSet=new Set();
  for(const group of associations){
    for(const p of group){
      for(const n of parsePreMergeIssueNumbers(p.body,'BestNathan','nession',p.title))numberSet.add(n);
    }
  }
  const issues=[...numberSet].map(n=>read('issues/'+n));
  const authenticatedNative=[],authenticatedHistoricalMigrations=[];
  for(let i=0;i<commits.length;i++){
    const matches=associations[i].filter(pr=>pr.merge_commit_sha===commits[i]&&
      pr.merged_at&&pr.base?.ref===branch&&pr.base?.repo?.full_name===REPO);
    if(matches.length!==1)continue;
    const sourcePr=matches[0];
    if(!isNativeConvergencePr(sourcePr)){
      // #4140: only the single pinned migration may use the historical proof.
      // The commit-pulls association omits merged_by, so re-read the full PR
      // (the authoritative actor/merge payload) before certifying anything.
      // When the proof fails, the ordinary Issue-reference obligation applies
      // unchanged; absence of this proof never grants anything.
      const migration=pinnedHistoricalMigration({pr:sourcePr,
        mergeSha:commits[i]});
      if(migration){
        let fullPr=null;
        try{fullPr=read('pulls/'+sourcePr.number);}catch{}
        const runs=fullPr?
          getRuns('head_sha='+fullPr.head.sha+'&event=pull_request'):[];
        const proof=fullPr?certifyHistoricalManualSync({pr:fullPr,
          mergeSha:commits[i],branch,sourceRuns:runs}):fail('FULL_PR_UNAVAILABLE');
        if(proof.ready)
          authenticatedHistoricalMigrations.push(commits[i]);
        else
          console.error('staging convergence historical migration diagnostic: '+
            JSON.stringify({source_pr:sourcePr.number,
              source_head:sourcePr.head?.sha??null,merge_sha:commits[i],
              reason:proof.reason}));
      }
      continue;
    }
    const runs=getRuns('head_sha='+sourcePr.head.sha+'&event=pull_request');
    // The original immutable Git source, exact-head Quality/Case/E2E and
    // merge-commit parents are independently checked here, regardless of Full.
    const proof=certifyNativeMerge({pr:sourcePr,mergeSha:commits[i],
      branch,sourceRuns:runs});
    if(!proof.ready)return proof;
    authenticatedNative.push(commits[i]);
  }
  const deployRuns=deployment_workflows.flatMap(file=>getRuns('actions/workflows/'+encodeURIComponent(file)+'/runs?head_sha='+laneSha));
  const identityCollected=collectPromotionIdentityForQualification({
    laneSha,environmentId:branch,readFn:read,gitFn:git});
  if(identityCollected.ready===false)return identityCollected;
  return evaluatePromotion({firstParentCommits:commits,associations,issues,
    authenticatedNative,authenticatedHistoricalMigrations,deployRuns,laneSha,
    branch,deployment_workflows,identityCollected});
}

function selfTest(){
  const a='a'.repeat(40),b='b'.repeat(40);
  const identity=promotionIdentityTestEvidence({laneSha:b});
  const syncHead='c'.repeat(40),syncRef='chore/staging-sync-aaaaaaaaaaaa-bbbbbbbbbbbb';
  const plan={branch:'staging',main_sha:a,sha:b,sync_ref:syncRef,sync_head_sha:syncHead};
  const pr={number:88,state:'open',draft:false,body:'Staging Convergence automated proposal (test)',mergeable:true,mergeable_state:'clean',
    base:{ref:'staging',sha:b},head:{ref:syncRef,sha:syncHead,repo:{full_name:REPO}}};
  const runs=REQUIRED.map((path,n)=>({id:n+1,path,head_sha:syncHead,event:'pull_request',
    status:'completed',conclusion:'success',run_number:n+1,run_attempt:1,
    head_repository:{full_name:REPO},pull_requests:[{number:88}]}));
  // #3248: GitHub returns no PR association on a merged #3176-shaped
  // native source despite its valid exact-HEAD Quality/Case/E2E receipts.
  const nativePrFixture={number:3176,created_at:'2026-11-10T10:32:08Z',
    merged_at:'2026-11-10T11:09:28Z',
    head:{ref:'chore/staging-sync-staging-15086f7b3784-d466197f3fec',
      sha:syncHead,repo:{full_name:REPO}},
    base:{ref:'staging',repo:{full_name:REPO}},
    body:'Staging Convergence automated proposal (source: Release / Staging Convergence)'+
      ' <!-- nession-convergence-pr:v1 source=test -->'};
  const orphanRuns=runs.map(r=>({...r,pull_requests:[],
    head_branch:nativePrFixture.head.ref,
    repository:{full_name:REPO},
    created_at:'2026-11-10T10:32:12Z'}));
  assert.equal(requiredSourceRuns(3176,syncHead,orphanRuns).ready,false,
    'ordinary PR check cannot use an orphaned native source');
  assert.equal(requiredSourceRuns(3176,syncHead,orphanRuns,nativePrFixture).ready,true,
    'verified historical native source requires exact-HEAD three-run success');
  const blockedOrphan=(index,patch,label)=>{
    const changed=orphanRuns.map((r,i)=>i===index?{...r,...patch}:r);
    assert.equal(requiredSourceRuns(3176,syncHead,changed,nativePrFixture).ready,
      false,label);
  };
  blockedOrphan(0,{head_branch:'other-branch'},'wrong native branch');
  blockedOrphan(1,{head_sha:b},'wrong native SHA');
  blockedOrphan(1,{event:'push'},'not a PR event');
  blockedOrphan(1,{repository:{full_name:'other/repo'}},'foreign repository');
  blockedOrphan(1,{pull_requests:[{number:999}]},'different explicit PR');
  blockedOrphan(1,{pull_requests:null},'no association inventory');
  blockedOrphan(1,{created_at:'2026-11-10T10:00:00Z'},'run predates PR');
  blockedOrphan(1,{created_at:'2026-11-10T12:00:00Z'},'run postdates merge');
  blockedOrphan(1,{status:'in_progress',conclusion:null},'pending native run');
  blockedOrphan(1,{conclusion:'failure'},'failed native run');
  assert.equal(requiredSourceRuns(3176,syncHead,orphanRuns,
    {...nativePrFixture,created_at:null}).ready,false,'unknown PR creation time');
  assert.equal(requiredSourceRuns(3176,syncHead,orphanRuns,
    {...nativePrFixture,body:'not a native PR'}).ready,false,'untrusted PR');
  assert.equal(requiredSourceRuns(3176,syncHead,orphanRuns,
    {...nativePrFixture,merged_at:null}).ready,false,'unmerged PR');
  assert.equal(requiredSourceRuns(3176,syncHead,
    [...orphanRuns,{...orphanRuns[1],id:999,run_number:999,
      conclusion:'failure'}],nativePrFixture).ready,false,
    'newer failed native run must override previous success');
  assert.equal(evaluatePull({pr,action:'sync-main-to-lane',plan,baseSha:b,workflowRuns:runs}).ready,true);
  assert.equal(evaluatePull({pr:{...pr,mergeable_state:'behind'},action:'sync-main-to-lane',
    plan,baseSha:b,workflowRuns:runs}).ready,false,
    'behind source PR must not bypass protected staging merge-commit checks');
  assert.equal(evaluatePull({pr:{...pr,mergeable:false,mergeable_state:'behind'},
    action:'sync-main-to-lane',plan,baseSha:b,workflowRuns:runs}).ready,false,
    'behind does not override a GitHub-negative mergeability verdict');
  for (const state of ['unknown','blocked','dirty']) {
    assert.equal(evaluatePull({pr:{...pr,mergeable_state:state},
      action:'sync-main-to-lane',plan,baseSha:b,workflowRuns:runs}).ready,false,
      'GitHub blocked/unknown state must fail closed: '+state);
  }
  // #3689: The qualifier is itself a GitHub-required status, so GitHub
  // reports blocked until it turns green. Only the already-armed, exact
  // Publisher MERGE proposal may resolve that self-dependency, and ONLY when
  // all three source CI / Case / E2E runs succeed at the exact PR HEAD.
  const nativeBlocked={...pr,mergeable_state:'blocked',
    user:{login:'nession-publisher[bot]'},
    auto_merge:{merge_method:'merge',
      enabled_by:{login:'nession-publisher[bot]'}}};
  const nativeCheck=(candidate,receipts=runs,nativeAuto=true)=>
    evaluatePull({pr:candidate,action:'sync-main-to-lane',plan,baseSha:b,
      workflowRuns:receipts,nativeAuto});
  assert.equal(nativeCheck(nativeBlocked).ready,true,
    'native blocked state can resolve its own required qualification');
  assert.equal(nativeCheck(nativeBlocked,runs,false).ready,false,
    'legacy Controller must keep blocking a GitHub-blocked PR');
  assert.equal(nativeCheck({...nativeBlocked,user:{login:'BestNathan'}}).ready,false,
    'native admission requires the trusted Publisher PR');
  assert.equal(nativeCheck({...nativeBlocked,auto_merge:{merge_method:'squash',
    enabled_by:{login:'nession-publisher[bot]'}}}).ready,false,
    'never qualify a native Squash proposal');
  assert.equal(nativeCheck({...nativeBlocked,auto_merge:{merge_method:'merge',
    enabled_by:{login:'BestNathan'}}}).ready,false,
    'native auto-merge must have the expected Publisher actor');
  assert.equal(nativeCheck({...nativeBlocked,auto_merge:null}).ready,false,
    'native admission must be already armed');
  assert.equal(nativeCheck({...nativeBlocked,mergeable:false}).ready,false,
    'GitHub-negative mergeability is still a hard stop');
  for(const state of ['unknown','behind','dirty']){
    assert.equal(nativeCheck({...nativeBlocked,mergeable_state:state}).ready,false,
      'native admission cannot bypass GitHub unsafe state: '+state);
  }
  for (const index of [0,1,2]) {
    for (const badRun of [
      {...runs[index],status:'in_progress',conclusion:null},
      {...runs[index],status:'completed',conclusion:'failure'},
      {...runs[index],head_sha:b},
    ]) {
      const unsafe=runs.map((run,i)=>i===index?badRun:run);
      assert.equal(nativeCheck(nativeBlocked,unsafe).ready,false,
        'native blocked state cannot bypass pending/failed/stale source CI');
    }
  }
  assert.equal(nativeCheck({...nativeBlocked,head:{...nativeBlocked.head,sha:b}}).ready,false,
    'native admission cannot bypass stale exact HEAD');
  // GitHub "unstable" is a coarse summary of ALL check runs. Independent
  // source-bound required checks above still refuse a newer red/pending run;
  // unrelated Docker build or optional PR Acceptance must not delay sync.
  const unstable={...pr,mergeable_state:'unstable'};
  assert.equal(evaluatePull({pr:unstable,action:'sync-main-to-lane',plan,
    baseSha:b,workflowRuns:runs}).ready,true,
    'non-required pending check must not block source-authorized sync');
  assert.equal(evaluatePull({pr:unstable,action:'sync-main-to-lane',plan,
    baseSha:b,workflowRuns:runs.slice(1)}).ready,false,
    'unstable cannot excuse missing exact-HEAD required checks');
  assert.equal(evaluatePull({pr:unstable,action:'sync-main-to-lane',plan,
    baseSha:b,workflowRuns:runs.map(x=>({...x,conclusion:'failure'}))}).ready,false,
    'unstable cannot excuse failed required checks');
  assert.equal(evaluatePull({pr:{...unstable,mergeable:false},
    action:'sync-main-to-lane',plan,baseSha:b,workflowRuns:runs}).ready,false,
    'unstable cannot override GitHub-negative mergeability');
  const promo={...pr,base:{ref:'main',sha:a},head:{ref:'staging',sha:b,repo:{full_name:REPO}}};
  const promotionRuns=runs.map(x=>({...x,head_sha:b}));
  assert.equal(evaluatePull({pr:{...promo,mergeable_state:'unstable'},
    action:'promote-lane-to-main',plan,baseSha:a,
    workflowRuns:promotionRuns}).ready,true,
    'optional pending checks must not block scope-qualified promotion either');
  assert.equal(evaluatePull({pr:{...promo,mergeable_state:'unstable'},
    action:'promote-lane-to-main',plan,baseSha:a,
    workflowRuns:promotionRuns.slice(1)}).ready,false,
    'promotion must retain mandatory exact-HEAD checks under unstable');
  assert.equal(evaluatePull({pr:{...promo,mergeable_state:'behind'},action:'promote-lane-to-main',
    plan,baseSha:a,workflowRuns:runs}).ready,false,
    'promotion is not eligible merely because its branch is behind');

  assert.match(evaluatePull({pr:{...pr,draft:true},action:'sync-main-to-lane',
    plan,baseSha:b,workflowRuns:runs}).reason,/UNTRUSTED/);
  assert.match(evaluatePull({pr,action:'sync-main-to-lane',
    plan,baseSha:a,workflowRuns:runs}).reason,/STALE/);
  assert.equal(evaluatePull({pr:{...pr,mergeable:false,mergeable_state:'dirty'},
    action:'sync-main-to-lane',plan,baseSha:b,workflowRuns:runs}).reason,'MERGE_CONFLICT');
  assert.match(evaluatePull({pr,action:'sync-main-to-lane',
    plan,baseSha:b,workflowRuns:runs.slice(1)}).reason,/MISSING/);
  assert.match(evaluatePull({pr,action:'sync-main-to-lane',plan,baseSha:b,
    workflowRuns:runs.map(r=>({...r,conclusion:'failure'}))}).reason,/MISSING/);
  const obsolete={...runs[0],id:98,run_number:0,conclusion:'failure'};
  const latest={...runs[0],id:99,run_number:100,conclusion:'success'};
  assert.equal(evaluatePull({pr,action:'sync-main-to-lane',plan,baseSha:b,
    workflowRuns:[obsolete,latest,...runs.slice(1)]}).ready,true,
    'old red check must not poison newer exact-HEAD green');
  assert.match(evaluatePull({pr,action:'sync-main-to-lane',plan,baseSha:b,
    workflowRuns:[latest,{...latest,id:100,run_number:101,status:'in_progress',conclusion:null},...runs.slice(1)]}).reason,/MISSING/,
    'newer pending workflow must block stale green');
  assert.match(evaluatePull({pr,action:'sync-main-to-lane',plan,baseSha:b,
    workflowRuns:[latest,{...latest,id:101,run_number:101,conclusion:'failure'},...runs.slice(1)]}).reason,/MISSING/,
    'newer failed check must override historical green');
  assert.equal(evaluatePromotion({firstParentCommits:[],associations:[],
    issues:[],deployRuns:[],laneSha:b}).reason,'EMPTY_PROMOTION',
    'an empty promotion still has no source-bound changes to validate');
  assert.equal(evaluatePromotion({firstParentCommits:[a],associations:[],
    issues:[],deployRuns:[],laneSha:b}).ready,false);
  // A staging sync branch and model-copyable PR body do not attest Issue
  // acceptance. With a valid deployment Run, missing source Issues must
  // still block *before* main promotion, even if the PR is bot-shaped.
  const deployed={path:DEPLOY,head_sha:b,head_branch:'staging',event:'push',
    status:'completed',conclusion:'success',run_number:10,run_attempt:1,
    repository:{full_name:REPO},head_repository:{full_name:REPO}};
  const forged={merge_commit_sha:a,merged_at:'2026-11-10T00:00:00Z',
    base:{ref:'staging',repo:{full_name:REPO}},
    head:{ref:'chore/staging-sync-staging-aaaaaaaaaaaa-bbbbbbbbbbbb',
      repo:{full_name:REPO}},
    body:'Staging Convergence automated proposal (source: copied)',title:'auto sync'};
  assert.equal(evaluatePromotion({firstParentCommits:[a],associations:[[forged]],
    issues:[],deployRuns:[deployed],laneSha:b}).reason,'UNASSOCIATED_STAGING_CHANGE:'+a);
  assert.equal(evaluatePromotion({firstParentCommits:[a],
    associations:[[{...forged,body:forged.body+'\n\nRefs #123'}]],
    issues:[{number:123,labels:[{name:'requirement'}],body:'Pending'}],
    deployRuns:[deployed],laneSha:b}).reason,'PENDING_ISSUE_ACCEPTANCE:123');
  // Native generated PRs have no disposable Issue, but a marker cannot
  // provide its own authorization. Only a complete separately certified
  // immutable Git/Owner/CI proof may satisfy main promotion.
  const native={...forged,body:forged.body+
    '\n\n<!-- nession-convergence-pr:v1 source=fake -->'};
  assert.equal(evaluatePromotion({firstParentCommits:[a],
    associations:[[native]],issues:[],deployRuns:[deployed],laneSha:b}).reason,
    'UNATTESTED_NATIVE_STAGING_SYNC:'+a);
  const provenInput={firstParentCommits:[a],
    associations:[[native]],issues:[],authenticatedNative:[a],
    deployRuns:[deployed],laneSha:b};
  const proven=evaluatePromotion({...provenInput,identityCollected:identity});
  assert.equal(proven.ready,true,'authenticated native source needs no fake Issue');
  assert.deepEqual(proven.issueNumbers,[]);
  assert.deepEqual(proven.nativeMergeShas,[a]);
  // #4140: the pinned historical migration can satisfy provenance only when
  // it is separately certified; its PR text is never trusted.
  const manual={...forged,merged_by:{login:OWNER,type:'User'},
    body:'Staging Convergence sync proposal resolving a generated conflict'};
  assert.equal(evaluatePromotion({firstParentCommits:[a],
    associations:[[manual]],issues:[],deployRuns:[deployed],laneSha:b}).reason,
    'UNASSOCIATED_STAGING_CHANGE:'+a,
    'manual sync text alone is not provenance');
  const manualProven=evaluatePromotion({firstParentCommits:[a],
    associations:[[manual]],issues:[],authenticatedHistoricalMigrations:[a],
    deployRuns:[deployed],laneSha:b,identityCollected:identity});
  assert.equal(manualProven.ready,true,
    'certified historical migration needs no fake Issue');
  assert.deepEqual(manualProven.historicalMigrationShas,[a]);
  assert.deepEqual(manualProven.issueNumbers,[]);
  assert.equal(evaluatePromotion({firstParentCommits:[a],
    associations:[[manual]],issues:[],authenticatedHistoricalMigrations:[b],
    deployRuns:[deployed],laneSha:b}).reason,'INVALID_HISTORICAL_MIGRATION_PROOF');
  assert.equal(evaluatePromotion({firstParentCommits:[a],
    associations:[[{...manual,body:manual.body+'\nCloses #123'}]],issues:[],
    authenticatedHistoricalMigrations:[a],deployRuns:[deployed],laneSha:b}).reason,
    'HISTORICAL_MIGRATION_HAS_CLOSING_ISSUE_ASSOCIATION:'+a);
  assert.equal(proven.identity.source_sha,b);
  assert.deepEqual(proven.identity.roles,['agent','server','ui','mcp']);
  // GHCR success is not deployment proof. A fully accepted native source with
  // no four-role identity receipt must remain pending, never qualified.
  assert.equal(evaluatePromotion({...provenInput}).reason,
    'DEPLOYMENT_ATTESTATION_PENDING:NO_IDENTITY_EVIDENCE',
    'GHCR-only promotion cannot qualify');
  assert.match(evaluatePromotion({...provenInput,
    identityCollected:{present:false,reason:'DEPLOYMENT_NOT_READY'}}).reason,
    /^DEPLOYMENT_NOT_READY/);
  assert.match(evaluatePromotion({...provenInput,
    identityCollected:{present:false,legacy:true,reason:'DEPLOYMENT_ATTESTATION_PENDING'}}).reason,
    /^DEPLOYMENT_ATTESTATION_PENDING/);
  assert.equal(evaluatePromotion({...provenInput,
    identityCollected:promotionIdentityTestEvidence({laneSha:a})}).reason,
    'DEPLOYMENT_IDENTITY_MISMATCH:IDENTITY_TARGET_DRIFT',
    'a receipt for another source SHA cannot authorize this promotion');
  assert.match(assertPromotionIdentityCurrent({laneSha:b,expected:{},
    readFn:()=>{throw Error('HTTP 503');},gitFn:()=>''}).reason,
    /^INFRA_UNAVAILABLE/,
    'unavailable identity observation is non-success, never a stale Pass');
  assert.match(collectPromotionIdentityForQualification({laneSha:b,
    readFn:()=>{throw Error('HTTP 503');},gitFn:()=>''}).reason,
    /^INFRA_UNAVAILABLE/);
  assert.match(promotionIdentityReadback({laneSha:b,
    readFn:()=>{throw Error('HTTP 503');},gitFn:()=>''}).reason,
    /^INFRA_UNAVAILABLE/,
    'read-only identity readback reports infra failure without authorizing merge');
  // Development velocity is not an authorization boundary. A history with
  // >90 source-bound merges must pass, while one missing proof or provenance
  // record must still prevent promotion.
  const longHistory=Array.from({length:128},(_,i)=>
    (i+1).toString(16).padStart(40,'0'));
  const longAssociations=longHistory.map(merge_commit_sha=>
    [{...native,merge_commit_sha}]);
  const largePromotion={firstParentCommits:longHistory,
    associations:longAssociations,issues:[],
    authenticatedNative:longHistory,deployRuns:[deployed],laneSha:b,
    identityCollected:identity};
  assert.equal(evaluatePromotion(largePromotion).ready,true,
    'large fully attested staging history is eligible without a count threshold');
  assert.equal(evaluatePromotion({...largePromotion,
    authenticatedNative:longHistory.slice(0,-1)}).reason,
    'UNATTESTED_NATIVE_STAGING_SYNC:'+longHistory.at(-1),
    'missing native source proof must remain a blocker in large histories');
  assert.equal(evaluatePromotion({...largePromotion,
    associations:longAssociations.slice(0,-1)}).reason,'INCOMPLETE_PR_PROVENANCE',
    'partial PR inventory must remain a blocker in large histories');
  assert.equal(evaluatePromotion({...largePromotion,
    firstParentCommits:[...longHistory,longHistory.at(-1)],
    associations:[...longAssociations,longAssociations.at(-1)]}).reason,
    'INVALID_PR_PROVENANCE',
    'duplicate commit identities cannot be used to inflate authenticated history');
  assert.equal(evaluatePromotion({firstParentCommits:[a],
    associations:[[native]],issues:[],authenticatedNative:[b],
    deployRuns:[deployed],laneSha:b}).reason,'INVALID_NATIVE_PROMOTION_PROOF');
  // #3422 is a real, historical source witness: the bot-owned native
  // convergence PR accumulated the informational backlink Refs #3399.
  const nativeLinked=evaluatePromotion({firstParentCommits:[a],
    associations:[[{...native,body:native.body+'\nRefs #3399'}]],issues:[],
    authenticatedNative:[a],deployRuns:[deployed],laneSha:b,
    identityCollected:identity});
  assert.equal(nativeLinked.ready,true,
    'informational native source references do not create Issue obligations');
  assert.deepEqual(nativeLinked.issueNumbers,[]);
  for(const closing of ['Closes #123','Fixes #123','Resolves #123']) {
    assert.equal(evaluatePromotion({firstParentCommits:[a],
      associations:[[{...native,body:native.body+'\n'+closing}]],issues:[],
      authenticatedNative:[a],deployRuns:[deployed],laneSha:b}).reason,
      'NATIVE_STAGING_SYNC_HAS_CLOSING_ISSUE_ASSOCIATION:'+a,
      'native PR cannot close an Issue as a substitute for source Acceptance');
  }
  assert.equal(evaluatePromotion({firstParentCommits:[a],
    associations:[[{...native,title:'Fixes #123'}]],issues:[],
    authenticatedNative:[a],deployRuns:[deployed],laneSha:b}).reason,
    'NATIVE_STAGING_SYNC_HAS_CLOSING_ISSUE_ASSOCIATION:'+a);
  // #3248: a missing historic native source must identify the offending
  // original PR/SHA, not look like today's #3208 promotion Quality failure.
  const nativeMissing=nativeSourceCheckDenial({number:77},a,b,
    fail('MISSING_EXACT_HEAD_PR_CHECK:'+REQUIRED[0]),runs);
  assert.equal(nativeMissing.reason,
    'NATIVE_SOURCE_MISSING_EXACT_HEAD_PR_CHECK:'+REQUIRED[0]+
    ':PR_77:HEAD_'+b+':MERGE_'+a);
  assert.deepEqual(nativeMissing.diagnostic.candidates.map(r=>r.id),
    [1,2,3],'native diagnostics preserve bounded source run identities');
  const unassociated=runs.map(r=>({...r,pull_requests:[]}));
  assert.deepEqual(nativeSourceCheckDenial({number:77},a,b,
    fail('MISSING_EXACT_HEAD_PR_CHECK:'+REQUIRED[0]),unassociated)
    .diagnostic.candidates[0].associated_prs,[],
    'diagnostics expose the missing PR association without treating it as Pass');
  assert.equal(certifyNativeMerge({pr:native,mergeSha:a}).reason,
    'NATIVE_MERGE_COMMIT_UNAVAILABLE',
    'an unavailable forged PR merge SHA must fail closed, not crash or pass');
  assert.equal(workflowRunsRoute('head_sha='+a+'&event=pull_request'),
    'actions/runs?head_sha='+a+'&event=pull_request&per_page=100');
  assert.equal(workflowRunsRoute('actions/workflows/deploy-staging-ghcr.yml/runs?head_sha='+b),
    'actions/workflows/deploy-staging-ghcr.yml/runs?head_sha='+b+'&per_page=100');
  assert.throws(()=>workflowRunsRoute('actions/runs?actions/workflows/x.yml/runs?head_sha='+b),
    /invalid bounded workflow run route/);
  assert.throws(()=>workflowRunsRoute('actions/workflows/../runs?head_sha='+b),
    /invalid bounded workflow run route/);

  // #3431 historical optional Full proof tests remain as diagnostics only;
// neither successful nor failed Full is consulted for merge authorization.
  const candidatePr={number:3341,state:'open',
    title:'release: promote staging to main',
    user:{login:'nession-publisher[bot]'},
    base:{ref:'main',sha:a,repo:{full_name:REPO}},
    head:{ref:'staging',sha:b,repo:{full_name:REPO}},
    body:'Staging Convergence automated proposal (source: Release / Staging Convergence).\n'+
      '- Direction: staging -> main\n'+
      '- Planned main SHA: '+a+'\n- Planned lane SHA: '+b};
  const sourceComment={id:123,body:'/e2e full',
    created_at:'2026-11-13T15:04:52Z',updated_at:'2026-11-13T15:04:52Z',
    user:{login:'BestNathan',type:'User'},author_association:'OWNER',
    issue_url:'https://api.github.com/repos/'+REPO+'/issues/3341'};
  const fullName='Comment E2E #3341 comment:123';
  const candidateRun={id:456,run_attempt:1,run_number:10,
    path:'.github/workflows/e2e-full-regression.yml@refs/heads/main',
    display_title:fullName,name:fullName,event:'workflow_dispatch',
    head_branch:'main',head_sha:a,actor:{login:'github-actions[bot]'},
    repository:{full_name:REPO},head_repository:{full_name:REPO},
    status:'completed',conclusion:'success',
    created_at:'2026-11-13T15:05:23Z'};
  const candidateJob={name:'full',run_id:456,run_attempt:1,
    status:'completed',conclusion:'success',steps:[
      'Verify original PR comment and exact HEAD for routed Full',
      'Resolve immutable branch/SHA target',
      'Run full canonical Playwright suite at pinned SHA',
      'Verify complete per-ID assertions'].map(name=>({
        name,status:'completed',conclusion:'success'}))};
  const botReceipt={id:124,
    user:{login:'github-actions[bot]',id:41898282,type:'Bot'},
    issue_url:'https://api.github.com/repos/'+REPO+'/issues/3341',
    created_at:'2026-11-13T15:05:32Z',
    updated_at:'2026-11-13T15:05:32Z',
    body:'Comment command `/e2e full` accepted for PR #3341 at '+b+
      '. [Actions run](https://github.com/'+REPO+
      '/actions/runs/456). This request is not an Acceptance Pass.\n\n'+
      '<!-- nession-command-comment:123 -->'};
  const candidate={pr:candidatePr,laneSha:b,run:candidateRun,
    jobs:[candidateJob],comment:sourceComment,botReceipt};
  assert.equal(attestPromotionCandidateFull(candidate).source_head_sha,b);
  assert.equal(attestPromotionCandidateFull({...candidate,laneSha:a}),null,
    'old successful Full with different target SHA cannot be reused');
  assert.equal(attestPromotionCandidateFull({...candidate,botReceipt:{
    ...botReceipt,body:botReceipt.body.replace(b,a)}}),null,
    'bot receipt must pin exactly the current candidate SHA');
  assert.equal(attestPromotionCandidateFull({...candidate,botReceipt:{
    ...botReceipt,user:{login:'BestNathan',type:'User',id:26139217}}}),null,
    'an owner comment cannot masquerade as trusted router receipt');
  assert.equal(attestPromotionCandidateFull({...candidate,botReceipt:{
    ...botReceipt,body:botReceipt.body.replace('456','999')}}),null,
    'router run id must match the exact Full run');
  assert.equal(attestPromotionCandidateFull({...candidate,pr:{
    ...candidatePr,user:{login:'untrusted'}}}),null);
  assert.equal(attestPromotionCandidateFull({...candidate,comment:{
    ...sourceComment,body:'other'}}),null);
  assert.equal(attestPromotionCandidateFull({...candidate,comment:{
    ...sourceComment,updated_at:'2026-11-13T15:05:00Z'}}),null);
  assert.equal(attestPromotionCandidateFull({...candidate,run:{
    ...candidateRun,event:'push'}}),null);
  assert.equal(attestPromotionCandidateFull({...candidate,run:{
    ...candidateRun,conclusion:'failure'}}),null);
  assert.equal(attestPromotionCandidateFull({...candidate,jobs:[{
    ...candidateJob,steps:candidateJob.steps.slice(1)}]}),null);
  assert.equal(attestPromotionCandidateFull({...candidate,jobs:[{
    ...candidateJob,run_attempt:2}]}),null);
  assert.equal(latestPromotionCandidateFull(candidatePr,[candidateRun,
    {...candidateRun,id:457,run_number:11,conclusion:'failure'}]).id,457,
    'newer failed Full must not inherit previous success');
  assert.equal(requiredSourceRuns(3176,syncHead,
    orphanRuns.map(r=>({...r,conclusion:'failure'})),nativePrFixture).ready,false,
    'optional Full evidence never waives historical native source PR checks');

  // #4140 real-Git fixture: only an owner-merged manual sync whose checked
  // head is byte-identical to the trusted composition is certified, and an
  // orphaned historical run association requires that certification.
  {
    const repo=fs.mkdtempSync(path.join(os.tmpdir(),'nession-manual-sync-'));
    const run=(...args)=>execFileSync('git',['-C',repo,...args],{
      encoding:'utf8',maxBuffer:4_000_000,stdio:['ignore','pipe','pipe'],
    }).trim();
    const commit=message=>{
      run('add','-A');
      run('-c','user.name=fixture','-c','user.email=fixture@example.invalid',
        'commit','-q','-m',message);
      return run('rev-parse','HEAD');
    };
    const generate=()=>execFileSync(process.execPath,[path.join(
      repo,'scripts/test-runtime-inventory.mjs')],{
      cwd:repo,encoding:'utf8',stdio:['ignore','pipe','pipe'],
      env:{PATH:process.env.PATH||'/usr/local/bin:/usr/bin:/bin',HOME:repo,TMPDIR:repo}});
    try{
      run('init','-q','-b','main');
      run('config','user.name','fixture');
      run('config','user.email','fixture@example.invalid');
      fs.mkdirSync(path.join(repo,'scripts'));
      fs.mkdirSync(path.join(repo,'inputs'));
      fs.writeFileSync(path.join(repo,'scripts/test-runtime-inventory.mjs'),[
        "import fs from 'node:fs';",
        "import path from 'node:path';",
        "import {fileURLToPath} from 'node:url';",
        "const root=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'..');",
        "const entries=fs.readdirSync(path.join(root,'inputs')).sort().map(n=>'inputs/'+n);",
        "const body={schema_version:1,generated_by:'scripts/test-runtime-inventory.mjs',issue:4597,",
        "summary:{crates:0,entries:entries.length,references:0,unresolved:0},",
        "crates:[],entries,references:[]};",
        "fs.mkdirSync(path.join(root,'docs/engineering'),{recursive:true});",
        "fs.writeFileSync(path.join(root,'docs/engineering/test-runtime-inventory.json'),",
        "  JSON.stringify(body,null,2)+'\\n');",
        '',
      ].join('\n'));
      fs.writeFileSync(path.join(repo,'inputs/base.txt'),'base\n');
      generate();
      commit('base');
      run('checkout','-qb','lane');
      fs.writeFileSync(path.join(repo,'inputs/lane.txt'),'lane\n');
      generate();
      const lane=commit('lane');
      run('checkout','-q','main');
      fs.writeFileSync(path.join(repo,'inputs/main.txt'),'main\n');
      generate();
      const main=commit('main');
      run('update-ref','refs/remotes/origin/main',main);
      // Both parents regenerate a different catalog, so this exercises the
      // generated-inventory conflict resolution, not a clean merge.
      const composed=integrationTree(repo,lane,main);
      assert.equal(composed.resolved_generated_inventory,true,
        'fixture exercises the generated-catalog conflict resolution');
      const head=run('-c','user.name=fixture','-c','user.email=fixture@example.invalid',
        'commit-tree',composed.tree,'-p',lane,'-p',main,'-m','manual integration head');
      const merge=run('-c','user.name=fixture','-c','user.email=fixture@example.invalid',
        'commit-tree',run('rev-parse',head+'^{tree}'),'-p',lane,'-p',head,
        '-m','merge manual head');
      const manualPr={number:5224,state:'closed',
        created_at:'2026-12-10T04:20:00Z',merged_at:'2026-12-10T04:57:15Z',
        merge_commit_sha:merge,user:{login:OWNER,id:OWNER_ID,type:'User'},
        merged_by:{login:OWNER,id:OWNER_ID,type:'User'},
        base:{ref:'staging',repo:{full_name:REPO}},
        head:{ref:'chore/staging-sync-main-aaaaaaaaaaaa',sha:head,
          repo:{full_name:REPO}},
        body:'Staging sync proposal resolving the generated catalog conflict.',
        title:'chore(release): integrate main into staging'};
      const fixtureDigest='f'.repeat(64);
      const fixtureMigration={merge_sha:merge,source_pr:5224,
        integration_head:head,lane_sha:lane,main_sha:main,
        composed_tree:composed.tree,e2e_run_id:902,e2e_run_attempt:1,
        e2e_plan_digest:fixtureDigest};
      const sourceRuns=REQUIRED.map((p,n)=>({id:900+n,path:p,head_sha:head,
        event:'pull_request',status:'completed',conclusion:'success',
        run_number:n+1,run_attempt:1,pull_requests:[],
        head_branch:manualPr.head.ref,created_at:'2026-12-10T04:25:00Z',
        repository:{full_name:REPO},head_repository:{full_name:REPO}}));
      assert.equal(certifyHistoricalManualSyncMigration({pr:manualPr,
        mergeSha:merge,migration:fixtureMigration,repoRoot:repo,sourceRuns})
        .ready,true,'exact composed owner-merged migration is certified');
      assert.equal(certifyHistoricalManualSync({pr:manualPr,mergeSha:merge,
        repoRoot:repo,sourceRuns}).reason,'NOT_PINNED_HISTORICAL_SYNC_MIGRATION',
        'the production entry point only accepts the pinned #5224 migration');
      assert.equal(requiredSourceRuns(5224,head,sourceRuns,manualPr).ready,false,
        'orphaned run association without certification cannot authorize');
      assert.equal(requiredSourceRuns(5224,head,sourceRuns,manualPr,
        {nativeRequired:false}).ready,true,
        'the certifier alone may relax the historical marker requirement');
      assert.equal(requiredSourceRuns(5224,head,sourceRuns.map((r,i)=>i===2?
        {...r,head_branch:'another-branch'}:r),manualPr,
        {nativeRequired:false}).reason,
        'MISSING_EXACT_HEAD_PR_CHECK:'+REQUIRED[2],
        'a run from another branch cannot associate with the source PR');
      assert.equal(requiredSourceRuns(5224,head,sourceRuns.map((r,i)=>i===2?
        {...r,created_at:'2026-12-10T05:10:00Z'}:r),manualPr,
        {nativeRequired:false}).reason,
        'MISSING_EXACT_HEAD_PR_CHECK:'+REQUIRED[2],
        'a run created after the merge cannot associate with the source PR');
      assert.equal(certifyHistoricalManualSyncMigration({pr:{...manualPr,
        user:{login:'someone-else',type:'User'}},mergeSha:merge,
        migration:fixtureMigration,repoRoot:repo,sourceRuns}).reason,
        'INVALID_HISTORICAL_MANUAL_SYNC',
        'a non-owner author cannot use the pinned migration');
      assert.equal(certifyHistoricalManualSyncMigration({pr:{...manualPr,
        merged_by:{login:'someone-else',type:'User'}},mergeSha:merge,
        migration:fixtureMigration,repoRoot:repo,sourceRuns}).reason,
        'INVALID_HISTORICAL_MANUAL_SYNC',
        'a non-owner merger cannot use the pinned migration');
      assert.equal(certifyHistoricalManualSyncMigration({pr:{...manualPr,
        merged_by:{login:'nession-publisher[bot]',type:'Bot'}},mergeSha:merge,
        migration:fixtureMigration,repoRoot:repo,sourceRuns}).reason,
        'INVALID_HISTORICAL_MANUAL_SYNC',
        'a bot merge cannot mint a historical manual sync');
      assert.equal(certifyHistoricalManualSyncMigration({pr:{...manualPr,
        merged_by:{login:OWNER,type:'User',id:1}},mergeSha:merge,
        migration:fixtureMigration,repoRoot:repo,sourceRuns}).reason,
        'INVALID_HISTORICAL_MANUAL_SYNC',
        'a same-login lookalike with the wrong immutable id cannot merge');
      assert.equal(certifyHistoricalManualSyncMigration({pr:{...manualPr,
        merged_by:undefined},mergeSha:merge,
        migration:fixtureMigration,repoRoot:repo,sourceRuns}).reason,
        'INVALID_HISTORICAL_MANUAL_SYNC',
        'the commit-pulls association without merged_by can never certify');
      assert.equal(certifyHistoricalManualSyncMigration({pr:{...manualPr,
        body:manualPr.body+'\nCloses #123'},mergeSha:merge,
        migration:fixtureMigration,repoRoot:repo,sourceRuns}).reason,
        'INVALID_HISTORICAL_MANUAL_SYNC','a sync cannot close an Issue');
      assert.equal(certifyHistoricalManualSyncMigration({pr:manualPr,mergeSha:merge,
        migration:fixtureMigration,repoRoot:repo,
        sourceRuns:sourceRuns.map((r,i)=>i===2?{...r,conclusion:'failure'}:r)})
        .reason,'HISTORICAL_MANUAL_SYNC_MISSING_EXACT_HEAD_PR_CHECK:'+REQUIRED[2],
        'exact-head E2E must be green');
      // #4140 owner decision (2026-12-10, recorded on #5177): only the pinned
      // exact-head zero-failure flaky E2E artifact satisfies the historical
      // E2E obligation, and only through the explicit proof callback.
      const e2eRun={...sourceRuns[2],conclusion:'failure'};
      const e2ePlan={schema_version:1,kind:'issue_e2e_selection',mode:'selected',
        target_sha:head,pr_number:5224,plan_digest:fixtureDigest,
        selected:[{id:'mcp-oauth-authorize-csp'}]};
      const e2eResults={status:'Unproven',run_id:e2eRun.id,run_attempt:1,
        target_sha:head,plan_digest:fixtureDigest,
        results:[{id:'mcp-oauth-authorize-csp',result:'Pending',discovered:3,
          passed:2,failed:0,skipped:0,flaky:1,assertions:44}]};
      assert.equal(zeroFailureSelectedE2E({run:e2eRun,plan:e2ePlan,
        results:e2eResults,head,prNumber:5224}),true,
        'zero-failure pass-on-retry flake satisfies the historical E2E proof');
      assert.equal(zeroFailureSelectedE2E({run:e2eRun,plan:e2ePlan,
        results:{...e2eResults,status:'Fail'},head,prNumber:5224}),false,
        'a Fail projection never qualifies');
      assert.equal(zeroFailureSelectedE2E({run:e2eRun,plan:e2ePlan,
        results:{...e2eResults,results:[{...e2eResults.results[0],
          result:'Fail'}]},head,prNumber:5224}),false,
        'a per-ID Fail result never qualifies');
      assert.equal(zeroFailureSelectedE2E({run:e2eRun,plan:e2ePlan,
        results:{...e2eResults,results:[{...e2eResults.results[0],
          failed:1,flaky:0,passed:2}]},head,prNumber:5224}),false,
        'a real E2E failure never qualifies');
      assert.equal(zeroFailureSelectedE2E({run:e2eRun,plan:e2ePlan,
        results:{...e2eResults,results:[{...e2eResults.results[0],
          skipped:1,discovered:3,passed:2,flaky:0}]},head,prNumber:5224}),false,
        'an E2E skip never qualifies');
      assert.equal(zeroFailureSelectedE2E({run:e2eRun,plan:e2ePlan,
        results:{...e2eResults,results:[{...e2eResults.results[0],
          flaky:0,passed:3}]},head,prNumber:5224}),false,
        'a clean pass belongs to the ordinary success path, not this proof');
      assert.equal(zeroFailureSelectedE2E({run:e2eRun,
        plan:{...e2ePlan,target_sha:lane},results:e2eResults,head,prNumber:5224}),
        false,'the plan must target the checked head');
      assert.equal(zeroFailureSelectedE2E({run:e2eRun,plan:e2ePlan,
        results:e2eResults,head,prNumber:5232}),false,
        'the plan must belong to the source PR');
      assert.equal(zeroFailureSelectedE2E({run:e2eRun,plan:e2ePlan,
        results:{...e2eResults,run_attempt:2},head,prNumber:5224}),false,
        'the artifact must name the exact attempt it was produced for');
      assert.equal(zeroFailureSelectedE2E({run:e2eRun,plan:e2ePlan,
        results:{...e2eResults,plan_digest:'e'.repeat(64)},head,prNumber:5224}),
        false,'the artifact must name the exact plan digest it was produced for');
      assert.equal(zeroFailureSelectedE2E({run:e2eRun,plan:e2ePlan,
        results:{...e2eResults,target_sha:lane},head,prNumber:5224}),false,
        'the artifact must name the checked head');
      assert.equal(zeroFailureSelectedE2E({run:e2eRun,
        plan:{...e2ePlan,selected:[{id:'mcp-oauth-authorize-csp'},
          {id:'mcp-oauth-authorize-csp-2'}]},
        results:{...e2eResults,results:[e2eResults.results[0],
          e2eResults.results[0]]},head,prNumber:5224}),false,
        'a duplicate result cannot hide a selected ID that never ran');
      assert.equal(historicalE2EFlakyRun({runPath:'.github/workflows/e2e-tests.yml',
        run:{...e2eRun,id:999}},manualPr,{migration:fixtureMigration}),false,
        'a run outside the pinned migration cannot supply the E2E proof');
      assert.equal(historicalE2EFlakyRun({runPath:'.github/workflows/e2e-tests.yml',
        run:{...e2eRun,run_attempt:2}},manualPr,{migration:fixtureMigration}),false,
        'a later attempt cannot inherit the pinned attempt evidence');
      const flakyRuns=sourceRuns.map((r,i)=>i===2?e2eRun:r);
      assert.equal(certifyHistoricalManualSyncMigration({pr:manualPr,
        mergeSha:merge,migration:fixtureMigration,repoRoot:repo,
        sourceRuns:flakyRuns,
        verifyFailedRun:({path,run:failed})=>path===REQUIRED[2]&&
          failed.id===e2eRun.id}).ready,true,
        'the explicit zero-failure proof admits the flaky exact-head E2E run');
      assert.equal(certifyHistoricalManualSyncMigration({pr:manualPr,
        mergeSha:merge,migration:fixtureMigration,repoRoot:repo,
        sourceRuns:flakyRuns}).reason,
        'HISTORICAL_MANUAL_SYNC_MISSING_EXACT_HEAD_PR_CHECK:'+REQUIRED[2],
        'without the explicit proof a failed E2E never certifies');
      assert.equal(certifyHistoricalManualSyncMigration({pr:manualPr,
        mergeSha:merge,migration:fixtureMigration,repoRoot:repo,
        sourceRuns:flakyRuns,
        verifyFailedRun:({path})=>path!==REQUIRED[2]}).reason,
        'HISTORICAL_MANUAL_SYNC_MISSING_EXACT_HEAD_PR_CHECK:'+REQUIRED[2],
        'a proof for another path cannot admit the E2E failure');
      const otherTree=run('rev-parse',lane+'^{tree}');
      const otherHead=run('-c','user.name=fixture','-c','user.email=fixture@example.invalid',
        'commit-tree',otherTree,'-p',lane,'-p',main,'-m','wrong head');
      const otherMerge=run('-c','user.name=fixture','-c','user.email=fixture@example.invalid',
        'commit-tree',otherTree,'-p',lane,'-p',otherHead,'-m','merge wrong head');
      assert.equal(historicalManualSyncGitProof({pr:{...manualPr,
        merge_commit_sha:otherMerge},mergeSha:otherMerge,repoRoot:repo,
        migration:fixtureMigration}).reason,
        'HISTORICAL_MANUAL_SYNC_MIGRATION_MISMATCH',
        'a merge outside the pinned record cannot authorize');
      const otherMigration={...fixtureMigration,merge_sha:otherMerge,
        integration_head:head,composed_tree:otherTree};
      assert.equal(historicalManualSyncGitProof({pr:{...manualPr,
        merge_commit_sha:otherMerge},mergeSha:otherMerge,repoRoot:repo,
        migration:otherMigration}).reason,
        'HISTORICAL_MANUAL_SYNC_MERGE_PARENTS_MISMATCH',
        'a merge of another head cannot authorize');
      const divergentMigration={...fixtureMigration,merge_sha:otherMerge,
        integration_head:otherHead,composed_tree:otherTree};
      assert.equal(historicalManualSyncGitProof({pr:{...manualPr,
        head:{...manualPr.head,sha:otherHead},merge_commit_sha:otherMerge},
        mergeSha:otherMerge,repoRoot:repo,migration:divergentMigration}).reason,
        'HISTORICAL_MANUAL_SYNC_COMPOSITION_MISMATCH',
        'a divergent checked head can never authorize promotion');
      assert.equal(historicalManualSyncGitProof({pr:manualPr,mergeSha:merge,
        repoRoot:repo,migration:{...fixtureMigration,
          lane_sha:'d'.repeat(40)}}).reason,
        'HISTORICAL_MANUAL_SYNC_MIGRATION_MISMATCH',
        'the integration parents must equal the pinned lane/main');
      run('update-ref','refs/remotes/origin/main',lane);
      assert.equal(historicalManualSyncGitProof({pr:manualPr,mergeSha:merge,
        repoRoot:repo,migration:fixtureMigration}).reason,
        'HISTORICAL_MANUAL_SYNC_MAIN_NOT_TRUSTED',
        'the integration main parent must remain trusted-Main ancestry');
      run('update-ref','refs/remotes/origin/main',main);
    } finally {
      fs.rmSync(repo,{recursive:true,force:true});
    }
  }
  console.log('staging convergence readiness self-test: PASS');
}
if(process.argv[1]?.endsWith('/staging-convergence-readiness.mjs')){
  if(process.argv[2]==='self-test')selfTest();
  else if(process.argv[2]==='qualify'){
    const [action,num,mainSha,laneSha,branch,deployList='',syncRef='',syncHeadSha='']=process.argv.slice(3);
    console.log(JSON.stringify(qualify({action,prNumber:Number(num),mainSha,laneSha,branch,
      syncRef:syncRef||null,syncHeadSha:syncHeadSha||null,
      deployment_workflows:deployList.split(',').filter(Boolean)})));
  }else if(process.argv[2]==='identity-readback'){
    const [laneSha,branch]=process.argv.slice(3);
    console.log(JSON.stringify(promotionIdentityReadback({
      laneSha,environmentId:branch||PROMOTION_ENVIRONMENT})));
  }else throw Error('usage: self-test | qualify <action> <pr> <main-sha> <lane-sha> <branch> [deploy-workflows] [sync-ref] [sync-head-sha] | identity-readback <lane-sha> <branch>');
}
