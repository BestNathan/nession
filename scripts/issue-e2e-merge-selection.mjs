#!/usr/bin/env node
// Verify the exact merge commit and its owning PR before selecting Issue E2E.
// A main/staging push is NOT implicit authority to run all browser tests.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { execFileSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { prepare, pathsCannotAffectE2E } from './issue-e2e-selection-entry.mjs';
import {isNativeConvergencePr,convergenceE2ESelection,isNativePromotionPr,
  promotionE2ESelection} from './staging-convergence-pr.mjs';
import { parsePreMergeIssueNumbers } from './requirement-acceptance.mjs';
import { planVerification } from './verification-tier-policy.mjs';

const REPO='BestNathan/nession', SHA=/^[0-9a-f]{40}$/;
const git=(cwd,...args)=>execFileSync('git',args,{cwd,encoding:'utf8'}).trim();
const gh=(resource)=>JSON.parse(execFileSync('gh',['api',resource],{encoding:'utf8',
  env:process.env,maxBuffer:4*1024*1024}));
export function mergeIdentity(event,commit,prs) {
  if(event?.repository?.full_name!==REPO || !['refs/heads/main','refs/heads/staging'].includes(event.ref) ||
    !SHA.test(event.after??'') || event.after!==commit.sha ||
    !Array.isArray(commit.parents)||![1,2].includes(commit.parents.length) ||
    !commit.parents.every(p=>SHA.test(p)) || !Array.isArray(prs) || prs.length>20)
    throw Error('untrusted push/commit identity');
  const matching=prs.filter(pr=>typeof pr?.merged_at === 'string' && pr.merged_at.length > 0 &&
    pr?.merge_commit_sha===commit.sha && pr?.base?.repo?.full_name===REPO &&
    pr?.base?.ref===event.ref.slice(11) && pr?.head?.repo?.full_name===REPO &&
    (commit.parents.length===1 ||
      (commit.parents.length===2 && pr?.head?.sha===commit.parents[1])));
  if(matching.length>1)throw Error('ambiguous exact merge PR identity');
  return {targetSha:commit.sha,baseSha:commit.parents[0],pr:matching[0]??null};
}
// A PR-native staging sync or staging -> main promotion owns an immutable
// Git/E2E batch, not a disposable Requirement Issue. Its optional "Refs #..."
// links are informational only. Source authenticity is still proven by
// convergenceE2ESelection / promotionE2ESelection below.
export function referencedIssuesForMergedPr(pr) {
  if(isNativeConvergencePr(pr)||isNativePromotionPr(pr))return [];
  return parsePreMergeIssueNumbers(pr.body,'BestNathan','nession',pr.title);
}
export function mergedSelection(event,commit,prs,issues,repoRoot) {
  const target=mergeIdentity(event,commit,prs);
  if(git(repoRoot,'rev-parse','HEAD')!==target.targetSha)
    throw Error('merged source checkout does not match target SHA');
  // Renames expose both paths: moving runtime code into docs never skips E2E.
  const paths=git(repoRoot,'diff','--no-renames','--name-only',target.baseSha,target.targetSha)
    .split('\n').filter(Boolean);
  if(!paths.length&&!isNativeConvergencePr(target.pr)&&!isNativePromotionPr(target.pr))
    throw Error('empty merge change scope');
  if(!target.pr) {
    if(!pathsCannotAffectE2E(paths))
      throw Error('non-PR runtime push requires trusted risk audit; full E2E is not the fallback');
    return {schema_version:1,kind:'issue_e2e_selection',base_sha:target.baseSha,
      target_sha:target.targetSha,merge_sha:target.targetSha,source_event:'push',
      mode:'not-required',selected:[],issues:[],
      reason:'verified-unassociated-metadata-only-merge'};
  }
  if(isNativeConvergencePr(target.pr)){
    if(issues.length)throw Error('native convergence push cannot consume Issue contracts');
    const plan=convergenceE2ESelection(target.pr,repoRoot,target.baseSha,target.targetSha);
    return {...plan,source_event:'push',merge_sha:target.targetSha,
      source_pr:target.pr.number,reason:'authenticated-source-bound-convergence'};
  }
  // A merged native promotion has no Requirement Issue either. Its source
  // batch is proven by the recorded promotion merge itself (exact Main base
  // first parent, exact Staging head second parent), so the same promotion
  // plan is bound to the merge SHA instead of the PR head.
  if(isNativePromotionPr(target.pr)){
    if(issues.length)throw Error('native promotion push cannot consume Issue contracts');
    const plan=promotionE2ESelection(target.pr,repoRoot,target.baseSha,target.targetSha);
    return {...plan,source_event:'push',merge_sha:target.targetSha,
      source_pr:target.pr.number,reason:'authenticated-source-bound-promotion'};
  }
  const numbers=parsePreMergeIssueNumbers(target.pr.body, 'BestNathan','nession',target.pr.title);
  if(numbers.length!==issues.length || !issues.every(i=>numbers.includes(i.number)))
    throw Error('linked Issue contract set mismatches authenticated merged PR');
  const synthetic={repository:{full_name:REPO},source_event:'push',
    pull_request:{number:target.pr.number,title:target.pr.title,body:target.pr.body,
      merge_commit_sha:target.targetSha,
      base:{sha:target.baseSha,ref:event.ref.slice('refs/heads/'.length)},
      head:{sha:target.targetSha,repo:{full_name:REPO}}}};
  const plan=prepare(synthetic,issues,repoRoot);
  if(plan.mode==='unresolved')
    throw Error('merged PR has no verified scoped E2E contract for affected code; Audit must resolve, not silently run Full E2E');
  // Labels inform the scope of verification but never authorize skipping a
  // selected E2E ID or silently executing Full. Explicit L3 milestone means
  // downstream Acceptance requires a separately authenticated Full receipt.
  const closes=[...String(target.pr.body??'').matchAll(/(?:^|\n)\s*(?:closes?|fixes?|resolves?)\s+#([1-9][0-9]*)\b/gim)]
    .map(m=>Number(m[1]));
  const verification=planVerification({
    issues,closingIssueNumbers:closes,changedPaths:paths,
    fullMilestone:closes.length>0,
  });
  if(verification.needs_audit)
    throw Error('unclassified changed path requires a trusted Audit decision before selected merge E2E can pass');
  return {...plan,source_event:'push',merge_sha:target.targetSha,
    source_pr:target.pr.number,verification,
    reason:plan.reason??'verified-merge-issue-scope'};
}
function selfTest(){
  const sha='a'.repeat(40),base='b'.repeat(40),head='c'.repeat(40);
  const event={repository:{full_name:REPO},ref:'refs/heads/main',after:sha};
  const commit={sha,parents:[base,head]};
  const pr={number:1,merged_at:'2026-10-21T02:00:00Z',merge_commit_sha:sha,
    base:{ref:'main',repo:{full_name:REPO}},head:{sha:head,repo:{full_name:REPO}}};
  assert.equal(mergeIdentity(event,commit,[pr]).pr.number,1);
  // Native staging syncs may link a real Issue for context. That link must
  // not become a fetched Issue obligation: the independent Git/SHA-bound
  // convergence planner verifies the source and selects the actual E2E IDs.
  const nativeBody=[
    'Staging Convergence automated proposal (source: Release / Staging Convergence).',
    'Refs #3399',
    '<!-- nession-convergence-pr:v1 branch=staging main='+base+
      ' lane='+head+' head='+head+' digest='+'d'.repeat(64)+' -->',
  ].join('\n');
  assert.deepEqual(referencedIssuesForMergedPr({title:'chore(release): integrate main into staging',
    body:nativeBody}),[],'native PR links must not fetch Requirement contracts');
  assert.deepEqual(referencedIssuesForMergedPr({title:'fix: normal linked issue',
    body:'Refs #3399'}),[3399],'ordinary linked Issues still require contracts');
  assert.deepEqual(referencedIssuesForMergedPr({title:'fix: forged marker',
    body:'Refs #3399\n<!-- nession-convergence-pr:v1 branch=staging -->'}),
    [3399],'marker without trusted proposal shape cannot skip Issue contracts');
  assert.deepEqual(referencedIssuesForMergedPr({
    title:'chore(release): integrate main into staging',
    body:nativeBody.replace('nession-convergence-pr:v1','invalid-convergence-pr:v1'),
  }),[3399],'a proposal without the canonical convergence marker cannot skip contracts');
  // Native promotions likewise own a source-bound batch, not a disposable Issue.
  const promotionBody='Staging Convergence automated proposal (source: Release / Staging Convergence).\n'+
    '\n- Direction: staging -> main\n- Planned main SHA: '+base+
    '\n- Planned lane SHA: '+head+'\n';
  assert.deepEqual(referencedIssuesForMergedPr({number:2,
    title:'release: promote staging to main',user:{login:'nession-publisher[bot]'},
    base:{ref:'main',sha:base,repo:{full_name:REPO}},
    head:{ref:'staging',sha:head,repo:{full_name:REPO}},body:promotionBody}),
  [],'native promotion links must not fetch Requirement contracts');
  const squash={sha,parents:[base]};
  assert.equal(mergeIdentity(event,squash,[pr]).pr.number,1,
    'GitHub-attested squash merge PR must not be mistaken for an unassociated push');
  assert.equal(mergeIdentity(event,commit,[]).pr,null);
  for(const [e,c,p] of [
    [{...event,after:base},commit,[pr]],
    [event,{...commit,parents:[base]},[pr,pr]],
    [{...event,ref:'refs/heads/dev'},commit,[pr]],
    [event,{...commit,parents:[base,head,base]},[pr,pr]],
    [event,commit,[pr,pr]],
  ]) {
    if(p.length===2&&c.parents.length===1) {
      assert.throws(()=>mergeIdentity(e,c,p),/ambiguous/);continue;
    }
    assert.throws(()=>mergeIdentity(e,c,p),/identity|ambiguous/);
  }
  // Reproduce the real merged-push selection against a real merge commit:
  // the plan must bind the merge's first parent, not the branch tip, which is
  // the pushed SHA itself. Resolving the tip threw 'invalid PR base branch
  // ref' for every main/staging push (e2e-tests merged selection).
  const tmp=fs.mkdtempSync(join(tmpdir(),'nession-merged-selection-'));
  try{
    const git=(...args)=>execFileSync('git',args,
      {cwd:tmp,encoding:'utf8',stdio:['ignore','pipe','ignore']}).trim();
    git('init','-q');
    git('config','user.name','CI Fixture');
    git('config','user.email','ci@example.invalid');
    fs.writeFileSync(join(tmp,'README.md'),'# Fixture\n');
    git('add','.'); git('commit','-qm','base');
    const parent=git('rev-parse','HEAD');
    git('checkout','-q','-b','topic');
    fs.writeFileSync(join(tmp,'README.md'),'# Fixture\n\nDocs-only change.\n');
    git('add','.'); git('commit','-qm','topic');
    const topic=git('rev-parse','HEAD');
    git('checkout','-q','-');
    git('merge','-q','--no-ff','-m','merge topic','topic');
    const merged=git('rev-parse','HEAD');
    const push={repository:{full_name:REPO},ref:'refs/heads/main',after:merged};
    const mergeCommit={sha:merged,parents:[parent,topic]};
    const mergedPr={number:7,title:'Refs #1702',body:'Refs #1702',
      merged_at:'2026-10-25T00:00:00Z',merge_commit_sha:merged,
      base:{ref:'main',repo:{full_name:REPO}},
      head:{sha:topic,repo:{full_name:REPO}}};
    const issue={number:1702,state:'open',body:[
      '## E2E Verification','### New','- none: docs-only fixture',
      '### Regression','- none: docs-only fixture',
      '## E2E Report','| ID | Type | Result | Evidence |','|---|---|---|---|'].join('\n')};
    const plan=mergedSelection(push,mergeCommit,[mergedPr],[issue],tmp);
    assert.equal(plan.source_event,'push');
    assert.equal(plan.target_sha,merged);
    assert.equal(plan.base_sha,parent,
      'merged push must bind the merge first parent, not the pushed tip');
    assert.equal(plan.mode,'not-required');
    // #5252: the native staging -> main promotion merge has no Requirement
    // Issue. Selection must recognize the exact Publisher PR and bind the
    // same source batch to the merge SHA; provenance stays the Staging head.
    const promotionPr={number:8,title:'release: promote staging to main',
      user:{login:'nession-publisher[bot]'},
      body:'Staging Convergence automated proposal (source: Release / Staging Convergence).\n'+
        '\n- Direction: staging -> main\n- Planned main SHA: '+parent+
        '\n- Planned lane SHA: '+topic+'\n',
      merged_at:'2026-12-10T16:26:11Z',merge_commit_sha:merged,
      base:{ref:'main',repo:{full_name:REPO},sha:parent},
      head:{ref:'staging',repo:{full_name:REPO},sha:topic}};
    assert.deepEqual(referencedIssuesForMergedPr(promotionPr),[],
      'a merged native promotion must not fetch Issue contracts');
    const promotionPlan=mergedSelection(push,mergeCommit,[promotionPr],[],tmp);
    assert.equal(promotionPlan.source_event,'push');
    assert.equal(promotionPlan.target_sha,merged);
    assert.equal(promotionPlan.merge_sha,merged);
    assert.equal(promotionPlan.base_sha,parent);
    assert.equal(promotionPlan.source_pr,8);
    assert.equal(promotionPlan.reason,'authenticated-source-bound-promotion');
    assert.equal(promotionPlan.mode,'not-required');
    assert.deepEqual(promotionPlan.selected,[]);
    assert.equal(promotionPlan.convergence.type,'promotion');
    assert.equal(promotionPlan.convergence.source_head_sha,topic);
    assert.equal(promotionPlan.convergence.main_sha,parent);
    assert.equal(promotionPlan.convergence.lane_sha,topic);
    assert.throws(()=>mergedSelection(push,mergeCommit,[promotionPr],[issue],tmp),
      /cannot consume Issue contracts/,
      'a native promotion must not depend on fetched Issue contracts');
    // A forged Publisher identity must not unlock promotion selection: the
    // ordinary merged-PR path still requires a verified scoped contract.
    git('checkout','-q','-b','topic2',parent);
    fs.writeFileSync(join(tmp,'crates-runtime.rs'),'runtime\n');
    git('add','.'); git('commit','-qm','runtime');
    const topic2=git('rev-parse','HEAD');
    git('checkout','-q','-');
    git('merge','-q','--no-ff','-m','merge runtime','topic2');
    const merged2=git('rev-parse','HEAD');
    const push2={repository:{full_name:REPO},ref:'refs/heads/main',after:merged2};
    const mergeCommit2={sha:merged2,parents:[merged,topic2]};
    const forgedPr={...promotionPr,number:9,user:{login:'attacker'},
      merge_commit_sha:merged2,head:{...promotionPr.head,sha:topic2},
      base:{...promotionPr.base,sha:merged}};
    assert.throws(()=>mergedSelection(push2,mergeCommit2,[forgedPr],[],tmp),
      /no verified scoped E2E contract/,
      'a forged Publisher identity must not unlock promotion selection');
  } finally {
    fs.rmSync(tmp,{recursive:true,force:true});
  }
  console.log('merge E2E source: exact push/PR parent, no misleading direct-push full fallback');
}
function main(){
  if(process.argv[2]==='self-test')return selfTest();
  if(process.argv[2]!=='plan'||process.argv.length!==6)
    throw Error('usage: issue-e2e-merge-selection.mjs plan EVENT REPO_ROOT OUTPUT');
  const event=JSON.parse(fs.readFileSync(process.argv[3],'utf8'));
  const root=process.argv[4],out=process.argv[5];
  const sha=git(root,'rev-parse','HEAD');
  if(!SHA.test(sha)||event.after!==sha)throw Error('untrusted push source checkout');
  const parents=git(root,'rev-list','--parents','-n','1',sha).split(/\s+/);
  if(parents[0]!==sha)throw Error('untrusted git commit parent proof');
  const commit={sha,parents:parents.slice(1)};
  const prs=gh('repos/'+REPO+'/commits/'+sha+'/pulls?per_page=20');
  const identity=mergeIdentity(event,commit,prs);
  let issues=[];
  if(identity.pr){
    const refs=referencedIssuesForMergedPr(identity.pr);
    if(refs.length>30)throw Error('too many associated Issues');
    issues=refs.map(number=>gh('repos/'+REPO+'/issues/'+number));
  }
  const plan=mergedSelection(event,commit,prs,issues,root);
  fs.mkdirSync(new URL('.',pathToFileURL(out)),{recursive:true});
  fs.writeFileSync(out,JSON.stringify(plan,null,2)+'\n',{flag:'wx'});
  console.log('Verified merged SHA '+sha+'; scoped E2E mode '+plan.mode+
    ', selected '+plan.selected.map(i=>i.id).join(','));
}
if(process.argv[1]&&import.meta.url===pathToFileURL(process.argv[1]).href){
  try{main()}catch(e){console.error(e.message);process.exitCode=1;}
}
