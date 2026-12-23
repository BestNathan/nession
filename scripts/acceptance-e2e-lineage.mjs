// GitHub-owned historical E2E evidence for read-only Issue Acceptance.
// Scope: commits that belong to an associated PR; never follow SHAs/URLs
// suggested in mutable PR descriptions, comments or acceptance reports.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { createProjectionReceipt, trustedIssueE2EReplaySource, verifyArchivedProjectionReceipt } from './issue-e2e-projection-receipt.mjs';
import { parseIssueE2E } from './issue-e2e-contract.mjs';
import { selectIssueClosureE2E } from './issue-e2e-gate.mjs';
import { planDigest } from './issue-e2e-plan.mjs';
import { isNativeConvergencePr, isNativePromotionPr } from './staging-convergence-pr.mjs';

const SHA=/^[a-f0-9]{40}$/;
const DIGEST=/^[a-f0-9]{64}$/;
const REPO='BestNathan/nession';
const MAX_COMMITS=10;
const MAX_RUNS_PER_COMMIT=2;
const goodInt=n=>Number.isSafeInteger(n)&&n>0;

function recordFromApi(payload) {
  if (typeof payload?.content==='string' && payload.encoding==='base64') {
    if (payload.size>65536 || payload.content.length>100000) throw Error('E2E record exceeds evidence limit');
    return JSON.parse(Buffer.from(payload.content.replace(/\s/g,''),'base64').toString('utf8'));
  }
  // Pure fixture support; live GitHub contents API supplies base64.
  if (payload?.kind==='issue_e2e_run') return payload;
  throw Error('missing or invalid GitHub Run Record envelope');
}

// PR-native Staging sync/promotion selected E2E has issues:[] and owners:[]
// by contract. It is CI source proof, not historical Issue E2E evidence.
// Only exclude a GitHub-authored native PR with independently identifiable
// publisher, repository and exact pinned source identity. Ordinary Issue
// Plans (including malformed empty owner sets) still reach verifyHistoricalPlan.
export function isNativeNoIssueE2EPull(pr) {
  if(pr?.user?.login!=='nession-publisher[bot]'||
     pr.head?.repo?.full_name!==REPO||pr.base?.repo?.full_name!==REPO||
     !SHA.test(String(pr.head?.sha??'')))return false;
  if(isNativePromotionPr(pr))return true;
  if(!isNativeConvergencePr(pr)||
     pr.title!=='chore(release): integrate main into staging via checked head'||
     pr.base?.ref!=='staging')return false;
  const lines=String(pr.body).split(/\r?\n/)
    .filter(s=>s.startsWith('<!-- nession-convergence-pr:v1 '));
  if(lines.length!==1)return false;
  const marker=/^<!-- nession-convergence-pr:v1 branch=staging main=([a-f0-9]{40}) lane=([a-f0-9]{40}) head=([a-f0-9]{40}) digest=([a-f0-9]{64}) -->$/
    .exec(lines[0]);
  return marker!==null&&marker[3]===pr.head.sha&&
    pr.head?.ref==='chore/staging-sync-staging-'+
      marker[1].slice(0,12)+'-'+marker[2].slice(0,12);
}

// GitHub may erase workflow_run.pull_requests after a PR is merged.
// The immutable commit SHA's GitHub Commit→PR association is the bounded
// fallback. Both the PR head identity and same-repository merge are required;
// the Run Record and Selection Plan are still verified independently.
export function verifiedCommitPullAssociation(pulls,prNumber,expectedHeadSha,allowTestOnly=false) {
  return SHA.test(String(expectedHeadSha??'')) && Array.isArray(pulls) &&
    pulls.some(pr=>pr.number===prNumber &&
      (pr.state==='closed'||(allowTestOnly&&pr.state==='open')) &&
      (Boolean(pr.merged_at)||(allowTestOnly&&pr.merged_at==null)) &&
      pr.head?.sha===expectedHeadSha &&
      pr.head?.repo?.full_name===REPO && pr.base?.repo?.full_name===REPO);
}

export function verifiedMergedMainPushAssociation(pulls,prNumber,expectedMergeSha) {
  return SHA.test(String(expectedMergeSha??'')) && Array.isArray(pulls) &&
    pulls.some(pr=>pr.number===prNumber && pr.state==='closed' &&
      Boolean(pr.merged_at) && pr.base?.ref==='main' &&
      pr.merge_commit_sha===expectedMergeSha &&
      pr.head?.repo?.full_name===REPO && pr.base?.repo?.full_name===REPO);
}

export function verifyHistoricalE2ERun(run,record,prNumber,commitPulls=[],prHeadSha=null,allowTestOnly=false,verifiedPrCommits=[],verifiedReceipts=[],allowProtectedMainPush=false) {
  // GitHub may clear both associations after a test-only PR closes unmerged.
  // Source membership then requires GitHub's own PR Commit list AND a
  // separately authenticated successful Issue PATCH/read-back receipt.
  const drillLinked=allowTestOnly&&Array.isArray(verifiedPrCommits)&&
    verifiedPrCommits.some(c=>c?.sha===run?.head_sha)&&
    Array.isArray(verifiedReceipts)&&verifiedReceipts.some(r=>
      r.outcome==='applied'&&r.run_id===run.id&&
      r.run_attempt===run.run_attempt&&r.target_sha===run.head_sha);
  const protectedMainPush=allowProtectedMainPush && run?.event==='push' &&
    run.head_branch==='main' &&
    verifiedMergedMainPushAssociation(commitPulls,prNumber,prHeadSha);
  const validEvent=run?.event==='pull_request' || protectedMainPush;
  const validAssociation=protectedMainPush ||
    run?.pull_requests?.some(p=>p.number===prNumber) ||
    verifiedCommitPullAssociation(commitPulls,prNumber,prHeadSha,allowTestOnly) ||
    drillLinked;
  if (!goodInt(prNumber) || !goodInt(run?.id) || !goodInt(run.run_attempt) ||
      !SHA.test(String(run.head_sha)) || run.path!=='.github/workflows/e2e-tests.yml' ||
      !validEvent || run.status!=='completed' ||
      !['success','failure'].includes(run.conclusion) ||
      run.repository?.full_name!==REPO || run.head_repository?.full_name!==REPO ||
      !validAssociation)
    throw Error('unrelated or untrusted E2E run');
  if (record?.schema_version!==1 || record.kind!=='issue_e2e_run' ||
      record.run_id!==run.id || record.run_attempt!==run.run_attempt ||
      record.target_sha!==run.head_sha || !DIGEST.test(record.plan_digest) ||
      !/^sha256:[a-f0-9]{64}$/.test(record.artifact_digest) ||
      !Array.isArray(record.results) || !record.results.length) throw Error('E2E Run Record provenance mismatch');
  const seen=new Set();
  const results=record.results.map(row=>{
    if(typeof row.id!=='string'||!/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(row.id)||
       seen.has(row.id)||!['Pass','Fail','Pending','Error'].includes(row.result)||
       !Number.isSafeInteger(row.discovered)||row.discovered<0||
       !Number.isSafeInteger(row.assertions)||row.assertions<0) throw Error('invalid or duplicated per-ID result');
    seen.add(row.id);
    if(row.result==='Pass'&&(
      !row.discovered||row.passed!==row.discovered||row.failed!==0||
      row.skipped!==0||row.flaky!==0||row.assertions===0))
      throw Error('unproven Pass in E2E record');
    return {id:row.id,result:row.result,discovered:row.discovered,
      passed:row.passed,failed:row.failed,assertions:row.assertions};
  });
  if (run.conclusion==='success' && results.some(r=>r.result!=='Pass'))
    throw Error('successful workflow has non-Pass selected E2E result');
  if (run.conclusion==='failure' && results.every(r=>r.result==='Pass'))
    throw Error('failed workflow has only Pass E2E results; cannot assign failure cause');
  return {run_id:run.id,run_attempt:run.run_attempt,head_sha:run.head_sha,
    conclusion:run.conclusion,run_url:run.html_url,
    plan_digest:record.plan_digest,artifact_digest:record.artifact_digest,
    provenance:'GitHub workflow_run + acceptance-results Run Record',
    results};
}

export function verifyHistoricalArtifact(run,record,metadata) {
  // GitHub indexes artifacts by workflow RUN, not by run ATTEMPT. A completed
  // retry retains the failed attempt's same-named ZIP. The trusted main ingest
  // has already pinned the exact source attempt, SHA and ZIP SHA256 digest in
  // the immutable Run Record. Require ONE live GitHub artifact matching that
  // cryptographic digest instead of rejecting all retries because their Run
  // has multiple same-named artifacts (#1900/#1902).
  //
  // Never choose "latest" by list order or timestamp, and never accept a
  // second artifact with the same digest (identity ambiguity remains fatal).
  const matches=(metadata?.artifacts??[]).filter(x=>
    x.name==='issue-e2e-verification' && x.expired===false &&
    x.digest===record?.artifact_digest);
  if(matches.length!==1 || !goodInt(matches[0].id) ||
     matches[0].workflow_run?.id!==run?.id ||
     matches[0].workflow_run?.head_sha!==run?.head_sha ||
     !goodInt(record?.run_attempt) || record.run_attempt!==run?.run_attempt ||
     record.target_sha!==run?.head_sha) {
    throw Error('source artifact digest does not authenticate orphan Run Record');
  }
  return matches[0].id;
}


// #3320: a rejected historical Plan must identify its bounded source Run and
// which Issue-set invariant failed. Only authenticated Run identity and counts
// are disclosed; plan-controlled values are never echoed into the job log.
function historicalPlanSource(run) {
  const id = goodInt(run?.id) ? run.id : 0;
  const attempt = goodInt(run?.run_attempt) ? run.run_attempt : 0;
  const sha = SHA.test(String(run?.head_sha ?? '')) ? run.head_sha : 'unavailable';
  return 'run ' + id + '/' + attempt + ' SHA ' + sha;
}

// Historical Plan is read from the GitHub-uploaded artifact, not Issue prose.
// The main-owned ingest already attested this artifact and pinned its digest
// in the orphan Run Record; revalidate the immutable Plan shape and ownership.
export function verifyHistoricalPlan(run,record,plan,prNumber) {
  if (plan?.schema_version!==1 || plan.kind!=='issue_e2e_selection' ||
      plan.mode!=='selected' || plan.pr_number!==prNumber ||
      plan.target_sha!==run.head_sha || plan.plan_digest!==record.plan_digest ||
      !Array.isArray(plan.issues) || !Array.isArray(plan.selected) ||
      plan.selected.length!==record.results.length)
    throw Error('historical E2E Plan identity is not bound to its Run Record (' +
      historicalPlanSource(run) + ')');
  if(planDigest(plan)!==plan.plan_digest)throw Error('historical E2E Plan digest mismatch (' +
    historicalPlanSource(run) + ')');
  const declared=new Set(),owners=new Set(plan.issues.map(x=>x?.issue));
  const invalidOwners=[...owners].filter(x=>!goodInt(x));
  if(owners.size!==plan.issues.length || !owners.size || invalidOwners.length)
    throw Error('invalid historical Issue contract set (' + historicalPlanSource(run) +
      '): declared=' + plan.issues.length +
      ' unique=' + owners.size +
      ' duplicates=' + Math.max(0, plan.issues.length - owners.size) +
      ' invalid_ids=' + invalidOwners.length);
  const selected=plan.selected.map(s=>{
    if(typeof s.id!=='string'||!/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(s.id)||
       declared.has(s.id)||!Array.isArray(s.owners)||!s.owners.length)
      throw Error('duplicate/invalid E2E Plan ID');
    declared.add(s.id);
    const ownerIds=s.owners.map(o=>o.issue).sort((a,b)=>a-b);
    if(new Set(ownerIds).size!==ownerIds.length ||
       ownerIds.some(id=>!owners.has(id)))throw Error('invalid E2E Plan Issue attribution');
    return {id:s.id,owners:ownerIds};
  });
  if(record.results.some(r=>!declared.has(r.id)) ||
     new Set(record.results.map(r=>r.id)).size!==selected.length)
    throw Error('historical per-ID results differ from executed Selection Plan');
  const noE2E=plan.issues.filter(info=>info.no_e2e===true);
  for(const info of noE2E){
    if((info.new_ids?.length??0)!==0 || (info.regression_ids?.length??0)!==0 ||
       selected.some(row=>row.owners.includes(info.issue)))
      throw Error('nonempty selected ownership under authenticated no_e2e Issue');
  }
  return {selected,issue_numbers:[...owners].sort((a,b)=>a-b),
    no_e2e_issues:noE2E.map(info=>info.issue).sort((a,b)=>a-b),
    digest:plan.plan_digest,source:'authenticated issue-e2e-verification artifact'};
}

async function readHistoricalPlanZip(repo,artifact) {
  if(repo!==REPO||!goodInt(artifact?.id)||
     !goodInt(artifact.size_in_bytes) || artifact.size_in_bytes>2*1024*1024)
    throw Error('untrusted/oversized historical assertion artifact');
  const token=process.env.GITHUB_TOKEN??process.env.GH_TOKEN;
  if(!token)throw Error('trusted GitHub token required to read artifact');
  const response=await fetch('https://api.github.com/repos/'+repo+
    '/actions/artifacts/'+artifact.id+'/zip',{
      headers:{Authorization:'Bearer '+token,Accept:'application/vnd.github+json'},
    });
  if(!response.ok)throw Error('historical E2E artifact download failed');
  const zipBytes=Buffer.from(await response.arrayBuffer());
  if(zipBytes.length>2*1024*1024)throw Error('historical E2E artifact exceeds size budget');
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),'nession-issue-e2e-'));
  try {
    const zip=path.join(dir,'source.zip');
    fs.writeFileSync(zip,zipBytes,{flag:'wx'});
    const result=spawnSync('unzip',['-p',zip,'plan.json'],{
      encoding:'utf8',timeout:10000,maxBuffer:128*1024});
    if(result.error || result.status!==0 || !result.stdout)
      throw Error('historical E2E artifact has no bounded plan.json');
    return JSON.parse(result.stdout);
  } finally {
    fs.rmSync(dir,{recursive:true,force:true});
  }
}

// The stale replay proof is the *failure of a privileged ingest attempt*,
// not a standalone assertion by an Agent or an Issue comment. Expose only the
// whitelisted assertion and two SHAs, never raw logs or PR-head content.
export function verifyStaleReplayLog(log,oldRun,newHead) {
  if(!goodInt(oldRun?.run_id)||!SHA.test(oldRun.head_sha)||
     !SHA.test(newHead)||oldRun.head_sha===newHead||
     typeof log!=='string'||log.length>2*1024*1024||
     !log.includes('run_id="'+oldRun.run_id+'"'))
    throw Error('stale replay has no authenticated source run binding');
  const assertion=log.match(/AssertionError \[ERR_ASSERTION\]: stale PR head[\s\S]{0,400}\+\s*'([a-f0-9]{40})'[\s\S]{0,300}-\s*'([a-f0-9]{40})'/);
  if(!assertion||assertion[1]!==newHead||assertion[2]!==oldRun.head_sha||
     !log.includes('at verifySource ('))
    throw Error('missing exact SHA stale replay rejection in trusted ingest logs');
  return {source_run_id:oldRun.run_id,stale_sha:oldRun.head_sha,
    current_sha:newHead,error:'stale PR head',verified_by:'trusted ingest-pr job log'};
}

async function readTrustedJobLog(repo,jobId) {
  const token=process.env.GITHUB_TOKEN??process.env.GH_TOKEN;
  const response=await fetch('https://api.github.com/repos/'+repo+
    '/actions/jobs/'+jobId+'/logs',{
      headers:{Authorization:'Bearer '+token,Accept:'application/vnd.github+json'},
    });
  if(!response.ok)throw Error('trusted ingest job log unavailable');
  const text=await response.text();
  if(text.length>2*1024*1024)throw Error('trusted ingest log size exceeded');
  return text;
}

async function findTrustedStaleReplay(repo,history,get,currentHead,readLog=readTrustedJobLog) {
  const corrected=history.filter(r=>r.head_sha===currentHead &&
    r.conclusion==='success' && r.results.length &&
    r.results.every(t=>t.result==='Pass')).at(-1);
  const former=history.filter(r=>r.conclusion==='failure' &&
    r.head_sha!==corrected?.head_sha);
  if(!corrected||!former.length)return [];
  const date=String(corrected.created_at??'').slice(0,10);
  if(!/^\d{4}-\d{2}-\d{2}$/.test(date))return [];
  const found=[];
  // Bounded query: three GitHub-owned pages on the correction date, never
  // search arbitrary Run IDs or links suggested by Issue/PR prose.
  for(let page=1;page<=3 && !found.length;page++){
    const payload=await get('/repos/'+repo+'/actions/runs?event=workflow_run&created='+
      date+'&per_page=100&page='+page);
    const candidates=(payload.workflow_runs??[]).filter(r=>
      r.name==='E2E / Test Ingest' &&
      r.path==='.github/workflows/e2e-test-ingest.yml' &&
      r.repository?.full_name===REPO && r.head_branch==='main' &&
      r.event==='workflow_run' &&
      r.conclusion==='failure' && r.status==='completed' &&
      goodInt(r.id) && goodInt(r.run_attempt) && r.run_attempt>1 &&
      String(r.updated_at??'')>=String(corrected.created_at??''));
    for(const ingest of candidates.slice(0,8)){
      const jobs=await get('/repos/'+repo+'/actions/runs/'+ingest.id+
        '/attempts/'+ingest.run_attempt+'/jobs?per_page=100');
      for(const job of (jobs.jobs??[]).filter(j=>
        j.name==='ingest-pr'&&j.conclusion==='failure'&&goodInt(j.id) &&
        j.steps?.some(s=>s.name==='Independently validate and project per-ID results' &&
          s.conclusion==='failure'))){
        let log;
        try { log=await readLog(repo,job.id); }
        catch { continue; } // Missing log is not positive stale-replay proof.
        for(const old of former) {
          try {
            const proof=verifyStaleReplayLog(log,old,corrected.head_sha);
            found.push({...proof,ingest_run_id:ingest.id,
              ingest_attempt:ingest.run_attempt,
              ingest_url:'https://github.com/'+repo+'/actions/runs/'+ingest.id});
            break;
          }catch {/* unrelated job is not trusted proof */}
        }
      }
      if(found.length)break;
    }
  }
  return found;
}

// Evidence of a mutable GitHub Issue PATCH cannot be inferred from an E2E
// result alone. Only receipts written by the trusted main ingest AFTER
// PATCH+independent Issue GET qualify as historically applied.
export async function collectAuthenticatedProjectionReceipts(repo,run,record,plan,get){
  if(repo!==REPO||!goodInt(run?.id)||!goodInt(run.run_attempt)||
     !/^\d{4}-\d{2}-\d{2}$/.test(String(run.created_at??'').slice(0,10)))
    throw Error('invalid historical projection source');
  const day=run.created_at.slice(0,10),proofs=[];
  for(const owner of plan.issues){
    const receiptPath='/repos/'+repo+'/contents/runs/'+day+'/'+run.id+'-'+run.run_attempt+
      '/test/projections/'+owner.issue+'.json?ref=acceptance-results';
    let payload;
    try{payload=await get(receiptPath);}
    catch(e){if(/GitHub API 404\b/.test(String(e?.message)))continue;throw e;}
    if(payload?.encoding!=='base64'||typeof payload.content!=='string'||
       !Number.isSafeInteger(payload.size)||payload.size>131072)
      throw Error('invalid trusted projection receipt envelope');
    const receipt=JSON.parse(Buffer.from(payload.content.replace(/\s/g,''),'base64').toString('utf8'));
    const verified=verifyArchivedProjectionReceipt(receipt,record,plan,owner.issue);
    const ingest=await get('/repos/'+repo+'/actions/runs/'+verified.ingest_run_id);
    const replay=trustedIssueE2EReplaySource(ingest);
    if(replay&&(replay.id!==run.id||replay.attempt!==run.run_attempt))
      throw Error('projection receipt issued by unrelated or untrusted ingest replay');
    if(ingest?.id!==verified.ingest_run_id||
       ingest.run_attempt!==verified.ingest_attempt||
       ingest.repository?.full_name!==repo||
       ingest.path?.replace(/@refs\/heads\/main$/,'')!=='.github/workflows/e2e-test-ingest.yml'||
       (ingest.name!=='E2E / Test Ingest'&&!replay)||ingest.event!=='workflow_run'||
       ingest.head_branch!=='main'||ingest.status!=='completed'||
       String(ingest.created_at??'')<String(run.created_at??''))
      throw Error('projection receipt issued by unrelated or untrusted ingest');
    // A protected receipt can be durably pushed even when a later step in the
    // same Ingest job fails (e.g. while reconciling another Issue). Do not
    // re-label this incomplete run as a SUCCESSFUL Issue projection. Preserve
    // its immutable record, but exclude it from positive Acceptance evidence.
    // The receipt itself was verified above, so forged receipts still fail.
    if(ingest.conclusion==='failure')continue;
    if(ingest.conclusion!=='success')
      throw Error('projection receipt has non-final trusted ingest status');
    const jobs=await get('/repos/'+repo+'/actions/runs/'+ingest.id+
      '/attempts/'+ingest.run_attempt+'/jobs?per_page=100');
    if(!(jobs.jobs??[]).some(j=>j.name==='ingest-pr' &&
       j.status==='completed'&&j.conclusion==='success'&&
       j.steps?.some(step=>step.name==='Store immutable results and update Issue reports' &&
         step.conclusion==='success')))
      throw Error('no trusted completed Issue projection step for receipt');
    proofs.push({...verified,source_run_url:run.html_url,
      ingest_url:ingest.html_url,
      provenance:'authenticated main ingest + immutable post-PATCH Issue readback receipt'});
  }
  return proofs;
}

// Closure uses the precise receipt advertised by the current Issue, rather
// than searching historical PRs or choosing a more favorable Run.
export async function readIssueClosureE2E(repo, issue, selected, pull, get,
  readPlan = readHistoricalPlanZip) {
  const { source, declaration } = selected;
  const matchesPrHead = pull?.head?.sha === source.sha;
  const matchesMainMerge = pull?.base?.ref === 'main' && pull?.merge_commit_sha === source.sha;
  if (repo !== REPO || !pull?.merged_at || (!matchesPrHead && !matchesMainMerge) ||
      pull.head?.repo?.full_name !== repo || pull.base?.repo?.full_name !== repo ||
      !['main', 'staging'].includes(pull.base?.ref))
    throw Error('E2E receipt is not for an exact merged implementation PR head');
  const isProtectedMainPush = matchesMainMerge && !matchesPrHead;
  const prefix = '/repos/' + repo;
  const run = await get(prefix + '/actions/runs/' + source.run);
  if (run?.id !== source.run || run.run_attempt !== source.attempt ||
      run.head_sha !== source.sha || run.conclusion !== 'success' ||
      !/^\d{4}-\d{2}-\d{2}$/.test(String(run.created_at ?? '').slice(0, 10)))
    throw Error('E2E source Run is failed, stale or unrelated');
  if (isProtectedMainPush) {
    if (run.event !== 'push' || run.head_branch !== 'main')
      throw Error('merged-commit E2E receipt requires protected main push Run');
    const branch = await get(prefix + '/branches/main');
    if (branch?.name !== 'main' || branch.protected !== true)
      throw Error('merged-commit E2E receipt requires protected main branch');
  }
  const day = run.created_at.slice(0, 10);
  const stored = await get(prefix + '/contents/runs/' + day + '/' + run.id +
    '-' + run.run_attempt + '/test/issue-e2e.json?ref=acceptance-results');
  const record = recordFromApi(stored);
  const commitPulls = (isProtectedMainPush || !run.pull_requests?.some(p => p.number === pull.number))
    ? await get(prefix + '/commits/' + source.sha + '/pulls?per_page=100') : [];
  if (!Array.isArray(commitPulls) || commitPulls.length >= 100)
    throw Error('incomplete E2E commit-to-PR association');
  const verified = verifyHistoricalE2ERun(
    run, record, pull.number, commitPulls,
    isProtectedMainPush ? source.sha : pull.head.sha,
    false, [], [], isProtectedMainPush);
  if (verified.plan_digest !== source.plan) throw Error('E2E source Plan mismatch');
  const metadata = await get(prefix + '/actions/runs/' + run.id + '/artifacts?per_page=100');
  const artifactId = verifyHistoricalArtifact(run, record, metadata);
  const plan = await readPlan(repo, metadata.artifacts.find(item => item.id === artifactId));
  verifyHistoricalPlan(run, record, plan, pull.number);
  const projections = await collectAuthenticatedProjectionReceipts(repo, run, record,
    {...plan, issues: plan.issues.filter(owner => owner.issue === issue.number)}, get);
  const projection = projections.find(entry => entry.issue === issue.number);
  if (projection?.declaration_digest !== declaration.digest ||
      projection.rows.length !== declaration.selectedIds.length ||
      !projection.rows.every(row => row.result === 'Pass' &&
        declaration.rows.get(row.id)?.evidence === row.evidence))
    throw Error('selected E2E lacks matching authenticated Issue projection');
}

// GitHub's pull-commit endpoint is paginated. On an integration PR with
// 100+ commits, the first page excludes the actual head; a first-page-only
// collector incorrectly rejects its authenticated exact-head evidence.
// Never use an arbitrary earlier commit as the missing head's substitute.
export async function recentPullCommits(repo,pull,get) {
  if(repo!==REPO||!goodInt(pull?.number)||!SHA.test(String(pull?.head?.sha)))
    throw Error('historical E2E scope requires a trusted associated PR');
  const base='/repos/'+repo+'/pulls/'+pull.number+'/commits?per_page=100';
  let commits=await get(base);
  if(!Array.isArray(commits)||!commits.length||commits.length>100)
    throw Error('invalid PR commit history page');
  let recent=commits.slice(-MAX_COMMITS);
  for(let page=2;commits.at(-1)?.sha!==pull.head.sha&&commits.length===100&&page<=3;page++){
    const next=await get(base+'&page='+page);
    if(!Array.isArray(next)||!next.length||next.length>100)
      throw Error('invalid PR commit continuation');
    recent=[...recent,...next].slice(-MAX_COMMITS);
    commits=next;
  }
  if(commits.at(-1)?.sha!==pull.head.sha)
    throw Error('associated PR head is missing from bounded commit history');
  return recent;
}

export async function collectHistoricalE2EForPull(repo,pull,get,readPlan=readHistoricalPlanZip,findReplay=findTrustedStaleReplay,loadReceipts=collectAuthenticatedProjectionReceipts) {
  // The native PR's Issue-free source Plan is authenticated elsewhere. Do not
  // reinterpret it as a failed Issue-owned historical Plan solely because
  // GitHub's commit→PR association returned the native integration PR.
  if(isNativeNoIssueE2EPull(pull))return [];
  const selected=await recentPullCommits(repo,pull,get);
  const testDrill=pull.state==='closed'&&!pull.merged_at&&
    pull.head?.repo?.full_name===REPO&&pull.base?.repo?.full_name===REPO&&
    /DO NOT MERGE/i.test(String(pull.title??''))&&
    /DO NOT MERGE/i.test(String(pull.body??''));
  const verified=[];
  for (const commit of selected) {
    const sha=commit.sha;
    if (!SHA.test(String(sha))) throw Error('untrusted commit SHA from GitHub API');
    const payload=await get('/repos/'+repo+'/actions/runs?head_sha='+sha+'&per_page=100');
    const candidates=(payload.workflow_runs??[]).filter(r=>
      r.path==='.github/workflows/e2e-tests.yml'&&r.event==='pull_request'&&
      r.status==='completed'&&r.head_sha===sha);
    // The source run's mutable PR association list is not stable after merge.
    // Ask GitHub which PR owns the exact commit, and require a matching merged
    // same-repo PR head before considering runs with an empty association list.
    const needsFallback=candidates.some(r=>
      !r.pull_requests?.some(p=>p.number===pull.number));
    const commitPulls=needsFallback
      ? await get('/repos/'+repo+'/commits/'+sha+'/pulls?per_page=100')
      : [];
    // GitHub also lists a *containing* PR under a commit, so a release PR
    // whose head history includes another PR's commit would otherwise adopt
    // that PR's E2E run (and its plan.pr_number) as its own history. A commit
    // that is the head of a different PR is owned by that PR: never recover it
    // for a containing pull. A commit that was an *earlier* head of another PR
    // (or an intermediate commit of it) is equally that PR's, and the
    // containing association must not adopt its run either — only the run's
    // own PR association can claim it (#2515). The closed-unmerged test-drill
    // recovery is the one exception the fallback exists for; an open PR's runs
    // always carry their own association.
    const headOwner=(Array.isArray(commitPulls)?commitPulls:[])
      .find(pr=>pr?.head?.sha===sha&&goodInt(pr?.number));
    const commitLinked=(!headOwner||headOwner.number===pull.number)&&
      verifiedCommitPullAssociation(
        commitPulls,pull.number,pull.head.sha,testDrill);
    const runs=candidates.filter(r=>
      r.pull_requests?.some(p=>p.number===pull.number)||commitLinked||testDrill)
      .sort((a,b)=>Number(b.id)-Number(a.id))
      .slice(0,MAX_RUNS_PER_COMMIT);
    for (const run of runs) {
      const day=String(run.created_at||'').slice(0,10);
      if(!/^\d{4}-\d{2}-\d{2}$/.test(day) || !goodInt(run.run_attempt))continue;
      const path='/repos/'+repo+'/contents/runs/'+day+'/'+run.id+'-'+run.run_attempt+
        '/test/issue-e2e.json?ref=acceptance-results';
      let payload;
      try {payload=await get(path);} catch(e) {
        if(/GitHub API 404\b/.test(String(e?.message)))continue;
        throw e;
      }
      // A record on the orphan store alone is not a proof: bind it to a
      // completed GitHub run, its PR association, exact SHA and attempt.
      const record=recordFromApi(payload);
      const artifactMetadata=await get('/repos/'+repo+'/actions/runs/'+run.id+'/artifacts?per_page=100');
      const artifactId=verifyHistoricalArtifact(run,record,artifactMetadata);
      const artifact=artifactMetadata.artifacts.find(a=>a.id===artifactId);
      const plan=await readPlan(repo,artifact);
      const selection=verifyHistoricalPlan(run,record,plan,pull.number);
      const projections=await loadReceipts(repo,run,record,plan,get);
      // Older test-only drills may have executed before durable Issue PATCH
      // receipts existed. A source Run/Plan alone proves TEST execution, not
      // an Issue mutation. Do not surface it as a historical projection, and
      // do not let it block independently attested later drills.
      //
      // A present but forged/invalid receipt is never ignored: loadReceipts
      // verifies it and fails closed before reaching this branch.
      if(testDrill && !projections.some(p=>p.outcome==='applied'&&
          p.run_id===run.id&&p.run_attempt===run.run_attempt&&
          p.target_sha===run.head_sha))continue;
      verified.push({...verifyHistoricalE2ERun(run,record,pull.number,
        commitPulls,pull.head.sha,testDrill,selected,projections),
        artifact_id:artifactId,created_at:run.created_at,selection,projections});
    }
  }
  verified.sort((a,b)=>a.run_id-b.run_id||a.run_attempt-b.run_attempt);
  const stale_replays=await findReplay(repo,verified,get,pull.head.sha);
  return verified.map(row=>({...row,stale_replays:
    stale_replays.filter(x=>x.source_run_id===row.run_id)}));
}


// For a post-merge requirement, its live E2E experiment may have been on an
// earlier staging PR. Find candidates from *GitHub's Issue cross-reference
// timeline*, never from editable evidence comments or arbitrary SHA/URL text.
// The PR's own explicit multi-Issue Refs are only a discovery constraint:
// each returned verdict is independently re-attested from the orphan Run
// Record, GitHub source run, and immutable Selection Plan artifact.
const MAX_TIMELINE_PAGES = 10;
const MAX_LINKED_PRS = 4;
// The selector below keeps only the newest MAX_LINKED_PRS qualifying PRs, so
// discovery fetches one recency window and never treats a long-lived Issue's
// link count as a failure. The timeline page cap stays fail-closed: an
// incomplete event list could silently hide the newest links.
const MAX_DISCOVERY_PRS = 40;
export function selectCrossReferencedE2EPulls(repo, issueNumber, events, pulls) {
  if (repo!==REPO || !goodInt(issueNumber) || !Array.isArray(events) ||
      !Array.isArray(pulls))throw Error('untrusted Issue/PR discovery input');
  const known=new Set();
  for(const event of events){
    const source=event?.source?.issue;
    const n=source?.number;
    if(event?.event==='cross-referenced' && goodInt(n) &&
       source?.pull_request?.url===
         'https://api.github.com/repos/'+repo+'/pulls/'+n)known.add(n);
  }
  return pulls.filter(pr=>{
    if(!known.has(pr?.number)||pr?.base?.repo?.full_name!==repo||
       pr?.head?.repo?.full_name!==repo||!SHA.test(pr?.head?.sha??''))
      return false;
    const merged=pr.state==='closed'&&Boolean(pr.merged_at)&&
      ['staging','main'].includes(pr.base.ref)&&SHA.test(pr.merge_commit_sha??'');
    // DO-NOT-MERGE labels are for candidate discovery only, not Pass proof.
    // Require real source Run/Plan/Artifact and trusted post-PATCH receipts.
    const drill=pr.merged_at==null&&['open','closed'].includes(pr.state)&&
      ['main','staging'].includes(pr.base.ref)&&
      /DO NOT MERGE/i.test(String(pr.title??''))&&
      /DO NOT MERGE/i.test(String(pr.body??''));
    if(!merged&&!drill)return false;
    const refs=new Set();
    for(const line of String(pr.body??'').split(/\r?\n/)){
      const match=line.match(/^\s*Refs?\s*:?\s*(.*)$/i);
      if(match)for(const hit of match[1].matchAll(/#([1-9]\d*)\b/g))
        refs.add(Number(hit[1]));
    }
    return refs.has(issueNumber)&&(merged?refs.size>=2:refs.size>=1);
  }).sort((a,b)=>a.number-b.number).slice(-MAX_LINKED_PRS);
}

// Missing gates on an OPTIONAL historical PR are not a broken API or a Pass.
// The strict verifier still rejects that PR; the collector omits its unproven
// row so it cannot prevent independent current-Issue Acceptance from running.
class UnprovenHistoricalMainGate extends Error {
  constructor(message){super(message);this.name='UnprovenHistoricalMainGate';}
}

// This is a historical PR-head selected run, not an invented main-SHA test
// result. The independently verified *ordinary main merge* and ancestry
// bridge are separate from source Run/Plan/Issue-PATCH provenance.
export function verifyMainSelectedMerge(pr,mergeCommit,comparison,runs,jobs){
  const sha=pr?.merge_commit_sha,head=pr?.head?.sha;
  if(pr?.state!=='closed'||!pr.merged_at||pr?.base?.ref!=='main'||
     pr.base.repo?.full_name!==REPO||pr.head.repo?.full_name!==REPO||
     !SHA.test(sha??'')||!SHA.test(head??'')||
     mergeCommit?.sha!==sha||!Array.isArray(mergeCommit.parents)||
     mergeCommit.parents.length!==2||mergeCommit.parents[1]?.sha!==head||
     !SHA.test(mergeCommit.parents[0]?.sha??'')||
     !['ahead','identical'].includes(comparison?.status)||
     comparison?.merge_base_commit?.sha!==sha)
    throw Error('unverified ordinary main merge or current-main ancestry');
  const checks=['CI / Quality Gate','E2E / Tests',
    'Acceptance / Case Smoke','Acceptance / Orchestrator'];
  const selected=checks.map(name=>{
    const matches=(Array.isArray(runs)?runs:[]).filter(run=>
      run.name===name&&run.head_sha===head&&run.status==='completed'&&
      run.conclusion==='success'&&run.repository?.full_name===REPO&&
      run.path===({
        'CI / Quality Gate':'.github/workflows/ci-quality.yml',
        'E2E / Tests':'.github/workflows/e2e-tests.yml',
        'Acceptance / Case Smoke':'.github/workflows/acceptance-case-smoke.yml',
        'Acceptance / Orchestrator':'.github/workflows/acceptance-orchestrator.yml',
      })[name]&&run.event===(name==='Acceptance / Orchestrator'?'pull_request_target':'pull_request')&&
      goodInt(run.id)&&goodInt(run.run_attempt));
    const winner=matches.sort((a,b)=>b.id-a.id)[0];
    if(!winner)throw new UnprovenHistoricalMainGate('missing verified exact-head pre-merge gate '+name);
    return {name,run_id:winner.id,run_attempt:winner.run_attempt,
      source_sha:head,conclusion:'success'};
  });
  if(!Array.isArray(jobs))throw Error('missing completed deterministic PR jobs');
  if(!jobs.some(j=>/^pre-merge-acceptance \([1-9]\d*\) \/ Execute acceptance$/.test(j.name)&&
       j.status==='completed'&&j.conclusion==='success'))
    throw new UnprovenHistoricalMainGate('missing read-only pre-merge Agent acceptance');
  for(const name of ['pre-merge-gate','acceptance-pr-gate']){
    if(!jobs.some(j=>j.name===name&&j.status==='completed'&&j.conclusion==='success'))
      throw new UnprovenHistoricalMainGate('missing successful deterministic PR gate '+name);
  }
  return {merge_sha:sha,pr_head_sha:head,first_parent_sha:mergeCommit.parents[0].sha,
    target_ancestor_verified:true,ordinary_two_parent_merge:true,
    head_gates: selected,deterministic_gates:['pre-merge-gate','acceptance-pr-gate'],
    source_boundary:'verified PR-head selected E2E; merge SHA is ancestry only'};
}

export function verifyHistoricalStagingFullRun(repo,mergeSha,runs,artifacts) {
  if(repo!==REPO||!SHA.test(mergeSha))throw Error('invalid staging source SHA');
  const full=(Array.isArray(runs)?runs:[]).filter(run=>
    run.path==='.github/workflows/e2e-tests.yml'&&
    run.name==='E2E / Tests'&&run.event==='push'&&
    run.head_branch==='staging'&&run.head_sha===mergeSha&&
    run.repository?.full_name===repo&&
    run.status==='completed'&&run.conclusion==='success'&&
    goodInt(run.id)&&goodInt(run.run_attempt));
  if(!full.length)return null;
  const run=full.sort((a,b)=>b.id-a.id)[0];
  const matches=(artifacts?.artifacts??[]).filter(a=>
    a.name==='playwright-report' && a.expired===false &&
    goodInt(a.id)&&/^sha256:[a-f0-9]{64}$/.test(a.digest));
  if(matches.length!==1)return null;
  return {scope:'full',branch:'staging',target_sha:mergeSha,
    run_id:run.id,run_attempt:run.run_attempt,
    conclusion:'success',url:run.html_url,
    artifact_id:matches[0].id,artifact_digest:matches[0].digest,
    provenance:'GitHub push workflow + Playwright full-suite artifact'};
}

export async function collectLinkedIssueE2EEvidence(repo,issueNumber,get,
  collectPr=collectHistoricalE2EForPull,targetSha=null) {
  if(repo!==REPO||!goodInt(issueNumber))return [];
  const events=[];
  let timelineComplete=false;
  for(let page=1;page<=MAX_TIMELINE_PAGES;page++){
    const items=await get('/repos/'+repo+'/issues/'+issueNumber+
      '/timeline?per_page=100&page='+page);
    if(!Array.isArray(items))throw Error('GitHub timeline is not an array');
    events.push(...items);
    if(items.length<100){timelineComplete=true;break;}
  }
  if(!timelineComplete)throw Error('excessive Issue timeline scope');
  const numbers=[...new Set(events.filter(x=>
    x.event==='cross-referenced'&&goodInt(x.source?.issue?.number)&&
    x.source.issue.pull_request?.url===
      'https://api.github.com/repos/'+repo+'/pulls/'+x.source.issue.number)
    .map(x=>x.source.issue.number))];
  const discovered=numbers.sort((a,b)=>a-b).slice(-MAX_DISCOVERY_PRS);
  const pulls=await Promise.all(discovered.map(number=>
    get('/repos/'+repo+'/pulls/'+number)));
  const selected=selectCrossReferencedE2EPulls(repo,issueNumber,events,pulls);
  const proofs=[];
  for(const pr of selected){
    const history=await collectPr(repo,pr,get);
    // PR prose is never authoritative. Require the authenticated Plan's
    // own Issue contracts and per-ID owners to include this requirement
    // alongside a second Issue, and every surfaced source run to match.
    const mergedMain=Boolean(pr.merged_at)&&pr.base.ref==='main';
    const proven=history.filter(row=>{
      if(!row.selection?.issue_numbers?.includes(issueNumber))return false;
      if(mergedMain){
        const empty=row.selection.no_e2e_issues??[];
        const receipts=row.projections??[];
        const selected=row.selection.selected??[];
        const applied=owner=>receipts.some(p=>p.issue===owner&&
          p.outcome==='applied'&&p.rows?.length>0&&
          selected.some(item=>item.owners?.includes(owner)&&
            p.rows.some(r=>r.id===item.id&&r.result==='Pass')));
        return row.selection.issue_numbers.length>=2&&empty.length>0&&
          row.conclusion==='success'&&row.results?.length>0&&
          row.results.every(item=>item.result==='Pass')&&
          empty.every(n=>!receipts.some(p=>p.issue===n))&&
          (empty.includes(issueNumber)
            ? row.selection.issue_numbers.some(n=>!empty.includes(n)&&applied(n))
            : selected.some(item=>item.owners?.includes(issueNumber))&&
              applied(issueNumber));
      }
      if(pr.merged_at)return row.selection.issue_numbers.length>=2 &&
        row.selection.selected?.some(item=>item.owners?.includes(issueNumber)&&
          item.owners.length>=2);
      // A test-only none Issue may inspect authenticated sibling receipts
      // but is never treated as an owner of its sibling's test ID.
      return row.projections?.some(p=>p.outcome==='applied'&&
        p.rows?.length>0&&row.selection.selected?.some(item=>
          item.owners?.includes(p.issue)&&
          p.rows.some(r=>r.id===item.id)));
    });
    if(!proven.length)continue;
    let mainMerge=null;
    if(mergedMain){
      if(!SHA.test(targetSha??''))
        throw Error('main merge evidence requires exact checked-out Acceptance target SHA');
      const [commit,comparison,source]=await Promise.all([
        get('/repos/'+repo+'/commits/'+pr.merge_commit_sha),
        get('/repos/'+repo+'/compare/'+pr.merge_commit_sha+'...'+targetSha),
        get('/repos/'+repo+'/actions/runs?head_sha='+pr.head.sha+'&per_page=100'),
      ]);
      const runs=source.workflow_runs??[];
      const orchestrator=runs.filter(r=>r.name==='Acceptance / Orchestrator'&&
        r.head_sha===pr.head.sha&&r.status==='completed'&&r.conclusion==='success')
        .sort((a,b)=>b.id-a.id)[0];
      if(!orchestrator)continue; // no historical proof; never a Pass
      const detail=await get('/repos/'+repo+'/actions/runs/'+orchestrator.id+
        '/attempts/'+orchestrator.run_attempt+'/jobs?per_page=100');
      let verified;
      try{verified=verifyMainSelectedMerge(pr,commit,comparison,runs,detail.jobs);}
      catch(error){
        // A successful historical E2E selection alone cannot prove a main
        // merge's full PR-head gates. Drop only this optional candidate.
        // Malformed ancestry, origin or API data remains a hard failure.
        if(error instanceof UnprovenHistoricalMainGate)continue;
        throw error;
      }
      mainMerge={...verified,evaluation_target_sha:targetSha};
    }
    const payload=pr.merged_at&&!mergedMain?await get('/repos/'+repo+'/actions/runs?head_sha='+
      pr.merge_commit_sha+'&per_page=100'):{workflow_runs:[]};
    const completed=(payload?.workflow_runs??[]).filter(run=>
      run.name==='E2E / Tests'&&run.path==='.github/workflows/e2e-tests.yml'&&
      run.event==='push'&&run.head_branch==='staging'&&
      run.head_sha===pr.merge_commit_sha&&run.repository?.full_name===repo&&
      run.status==='completed'&&run.conclusion==='success')
      .sort((a,b)=>b.id-a.id);
    const artifact=completed.length?await get('/repos/'+repo+
      '/actions/runs/'+completed[0].id+'/artifacts?per_page=100'):{artifacts:[]};
    proofs.push({pr_number:pr.number,pr_head_sha:pr.head.sha,
      staging_merge_sha:mergedMain?null:pr.merge_commit_sha,
      main_merge_sha:mergedMain?pr.merge_commit_sha:null,
      source:'GitHub Issue cross-reference + exact PR identity',
      verified_selected_runs:proven,
      scope:mergedMain?(proven.every(row=>row.selection.no_e2e_issues?.includes(issueNumber))?
        'merged-main-no-e2e':'merged-main-selected-owner'):
        pr.merged_at?'merged-staging':'unmerged-test-only',
      verified_main_merge:mainMerge,
      verified_staging_full:pr.merged_at&&!mergedMain?verifyHistoricalStagingFullRun(repo,
        pr.merge_commit_sha,payload?.workflow_runs,artifact):null});
  }
  return proofs;
}

async function selfTest() {
  // Real protected Staging sync PR #2943 spans 199 commits. The head lives on
  // page two; first-page-only evidence collectors must fail closed or paginate.
  const manyHead='c'.repeat(40),calls=[];
  const batch1=Array.from({length:100},(_,i)=>({sha:i.toString(16).padStart(40,'0')}));
  const batch2=[...Array.from({length:98},(_,i)=>({
    sha:(i+100).toString(16).padStart(40,'0')})),{sha:manyHead}];
  const getMany=async path=>{
    calls.push(path);
    if(path.endsWith('/pulls/2943/commits?per_page=100'))return batch1;
    if(path.endsWith('/pulls/2943/commits?per_page=100&page=2'))return batch2;
    throw Error('unexpected paginated test path: '+path);
  };
  const tail=await recentPullCommits(REPO,{number:2943,head:{sha:manyHead}},getMany);
  assert.equal(tail.length,MAX_COMMITS);
  assert.equal(tail.at(-1).sha,manyHead);
  assert.equal(calls.length,2);
  const oneHead='e'.repeat(40);
  const lastOne=await recentPullCommits(REPO,{number:2943,head:{sha:oneHead}},
    async path=>path.endsWith('&page=2')?[{sha:oneHead}]:batch1);
  assert.equal(lastOne.length,MAX_COMMITS,
    'last partial GitHub commit page must retain previous-page recent evidence');
  assert.deepEqual(lastOne.slice(0,MAX_COMMITS-1),batch1.slice(-(MAX_COMMITS-1)));
  assert.equal(lastOne.at(-1).sha,oneHead);
  await assert.rejects(()=>recentPullCommits(REPO,
    {number:2943,head:{sha:'d'.repeat(40)}},getMany),/missing from bounded/);

  const pr={number:1718,head:{sha:'b'.repeat(40)}},a='a'.repeat(40),b='b'.repeat(40);
  // #3357: a real publisher-owned native convergence/promotion PR has a
  // selected CI plan with no Issue owners. Do not make it a fake historical
  // Issue regression, but reject lookalike ordinary/untrusted PRs.
  const nativeMain='c'.repeat(40),nativeLane='d'.repeat(40);
  const nativeRef='chore/staging-sync-staging-'+
    nativeMain.slice(0,12)+'-'+nativeLane.slice(0,12);
  const nativePr={title:'chore(release): integrate main into staging via checked head',
    user:{login:'nession-publisher[bot]'},
    head:{sha:b,ref:nativeRef,repo:{full_name:REPO}},
    base:{ref:'staging',sha:nativeLane,repo:{full_name:REPO}},
    body:'Staging Convergence automated proposal (source: Release / Staging Convergence).\n'+
      '<!-- nession-convergence-pr:v1 branch=staging main='+nativeMain+
      ' lane='+nativeLane+' head='+b+' digest='+'e'.repeat(64)+' -->'};
  assert.equal(isNativeNoIssueE2EPull(nativePr),true);
  assert.deepEqual(await collectHistoricalE2EForPull(REPO,nativePr,async()=>{
    throw Error('native PR must not be queried as Issue-owned E2E history');
  }),[]);
  for(const forged of [
    {...nativePr,user:{login:'somebody'}},
    {...nativePr,head:{...nativePr.head,sha:a}},
    {...nativePr,head:{...nativePr.head,ref:'fix/ordinary'}},
    {...nativePr,base:{...nativePr.base,ref:'main'}},
    {...nativePr,head:{...nativePr.head,repo:{full_name:'other/repo'}}},
    {...nativePr,body:nativePr.body.replace('digest=','digest=bad')},
    {...nativePr,body:nativePr.body+'\n'+nativePr.body.split('\n')[1]},
  ]) assert.equal(isNativeNoIssueE2EPull(forged),false);
  const promotionPr={title:'release: promote staging to main',
    user:{login:'nession-publisher[bot]'},
    head:{sha:b,ref:'staging',repo:{full_name:REPO}},
    base:{ref:'main',sha:a,repo:{full_name:REPO}},
    body:'Staging Convergence automated proposal (source: Release / Staging Convergence).\n'+
      '- Direction: staging -> main\n- Planned main SHA: '+a+
      '\n- Planned lane SHA: '+b};
  assert.equal(isNativeNoIssueE2EPull(promotionPr),true);
  assert.equal(isNativeNoIssueE2EPull({...promotionPr,user:{login:'forged'}}),false);
  const run=(id,sha,conclusion)=>({
    id,run_attempt:1,head_sha:sha,created_at:'2026-10-14T01:00:00Z',
    path:'.github/workflows/e2e-tests.yml',event:'pull_request',status:'completed',
    conclusion,repository:{full_name:REPO},head_repository:{full_name:REPO},
    pull_requests:[{number:1718}],html_url:'https://github.com/BestNathan/nession/actions/runs/'+id,
  });
  const fixturePlan=(run)=>{
    const canonical={schema_version:1,kind:'issue_e2e_selection',
      base_sha:'0'.repeat(40),target_sha:run.head_sha,
      issues:[{issue:1702}],selected:[{id:'login',owners:[{issue:1702}]}],
      mode:'selected'};
    return {...canonical,pr_number:1718,plan_digest:planDigest(canonical)};
  };
  const rec=(run,result)=>({schema_version:1,kind:'issue_e2e_run',
    run_id:run.id,run_attempt:1,target_sha:run.head_sha,
    plan_digest:fixturePlan(run).plan_digest,artifact_digest:'sha256:'+'d'.repeat(64),
    results:[{id:'login',result,discovered:1,
      passed:result==='Pass'?1:0,failed:result==='Fail'?1:0,skipped:0,flaky:0,assertions:2}]});
  const old=run(10,a,'failure'),current=run(20,b,'success');
  const map=new Map([
    ['/repos/'+REPO+'/pulls/1718/commits?per_page=100',[{sha:a},{sha:b}]],
    ['/repos/'+REPO+'/actions/runs?head_sha='+a+'&per_page=100',{workflow_runs:[old]}],
    ['/repos/'+REPO+'/actions/runs?head_sha='+b+'&per_page=100',{workflow_runs:[current]}],
    ['/repos/'+REPO+'/contents/runs/2026-10-14/10-1/test/issue-e2e.json?ref=acceptance-results',
      {encoding:'base64',content:Buffer.from(JSON.stringify(rec(old,'Fail'))).toString('base64')}],
    ['/repos/'+REPO+'/contents/runs/2026-10-14/20-1/test/issue-e2e.json?ref=acceptance-results',
      {encoding:'base64',content:Buffer.from(JSON.stringify(rec(current,'Pass'))).toString('base64')}],
    ['/repos/'+REPO+'/actions/runs/10/artifacts?per_page=100',{artifacts:[{
      name:'issue-e2e-verification',expired:false,id:101,
      digest:rec(old,'Fail').artifact_digest,workflow_run:{id:old.id,head_sha:old.head_sha}}]}],
    ['/repos/'+REPO+'/actions/runs/20/artifacts?per_page=100',{artifacts:[{
      name:'issue-e2e-verification',expired:false,id:202,
      digest:rec(current,'Pass').artifact_digest,workflow_run:{id:current.id,head_sha:current.head_sha}}]}],
  ]);
  const get=async path=>{if(!map.has(path))throw Error('unexpected request '+path);return map.get(path)};
  const readPlan=async(_repo,artifact)=>fixturePlan(artifact.id===101?old:current);
  const found=await collectHistoricalE2EForPull(REPO,pr,get,readPlan,async()=>[],async()=>[]);
  assert.deepEqual(found.map(r=>[r.run_id,r.results[0].result]),[[10,'Fail'],[20,'Pass']]);
  assert.deepEqual(found.map(x=>x.artifact_id),[101,202]);
  assert.deepEqual(found.map(x=>x.selection.selected),
    [[{id:'login',owners:[1702]}],[{id:'login',owners:[1702]}]]);
  // GitHub can return pull_requests:[] for runs after their PR was merged.
  // Verify membership from its commit-to-PR endpoint, never from PR prose.
  const mergedPr={number:1718,state:'closed',merged_at:'2026-10-14T05:09:42Z',
    head:{sha:b,repo:{full_name:REPO}},base:{repo:{full_name:REPO}}};
  const mergedOld={...old,pull_requests:[]},mergedCurrent={...current,pull_requests:[]};
  const mergedMap=new Map(map);
  mergedMap.set('/repos/'+REPO+'/actions/runs?head_sha='+a+'&per_page=100',
    {workflow_runs:[mergedOld]});
  mergedMap.set('/repos/'+REPO+'/actions/runs?head_sha='+b+'&per_page=100',
    {workflow_runs:[mergedCurrent]});
  mergedMap.set('/repos/'+REPO+'/commits/'+a+'/pulls?per_page=100',[mergedPr]);
  mergedMap.set('/repos/'+REPO+'/commits/'+b+'/pulls?per_page=100',[mergedPr]);
  const mergedGet=async p=>{if(!mergedMap.has(p))throw Error('unexpected request '+p);
    return mergedMap.get(p)};
  const mergedHistory=await collectHistoricalE2EForPull(REPO,pr,mergedGet,readPlan,async()=>[],async()=>[]);
  assert.deepEqual(mergedHistory.map(row=>[row.run_id,row.results[0].result]),
    [[10,'Fail'],[20,'Pass']]);
  // A release/containing pull must not adopt another PR's E2E run merely
  // because GitHub also lists it under that commit. Commit `a` is the head of
  // PR 1719; the containing pull 1720 (head `c`) must recover neither run.
  const containingPr={number:1720,state:'open',merged_at:null,
    head:{sha:'c'.repeat(40),repo:{full_name:REPO}},base:{repo:{full_name:REPO}}};
  const ownerPr={...mergedPr,number:1719,head:{sha:a,repo:{full_name:REPO}}};
  const containingMap=new Map(mergedMap);
  containingMap.set('/repos/'+REPO+'/pulls/1720/commits?per_page=100',[{sha:a},{sha:b},{sha:'c'.repeat(40)}]);
  containingMap.set('/repos/'+REPO+'/actions/runs?head_sha='+'c'.repeat(40)+'&per_page=100',{workflow_runs:[]});
  containingMap.set('/repos/'+REPO+'/commits/'+a+'/pulls?per_page=100',
    [ownerPr,mergedPr]);
  containingMap.set('/repos/'+REPO+'/commits/'+b+'/pulls?per_page=100',
    [mergedPr,containingPr]);
  const containingGet=async p=>{if(!containingMap.has(p))
    throw Error('unexpected request '+p);return containingMap.get(p)};
  assert.deepEqual(await collectHistoricalE2EForPull(REPO,containingPr,containingGet,
    readPlan,async()=>[],async()=>[]),[],
  'a containing pull must not adopt another PR-owned commit run');
  // #2515: a commit that was an *earlier* head of another PR (that PR's head
  // has since moved) is still that PR's. The open release pull 1720 merely
  // contains it; its own association names neither the commit nor the run, so
  // the run must not even be read (an unexpected record request would fail
  // this fixture) instead of being adopted and then rejected by plan lineage.
  const formerHeadPr={...ownerPr,head:{sha:'f'.repeat(40),repo:{full_name:REPO}}};
  const e='e'.repeat(40);
  const formerMap=new Map(mergedMap);
  formerMap.set('/repos/'+REPO+'/pulls/1720/commits?per_page=100',
    // Keep containingPr's exact head last: the former-head fixture must not
    // violate pagination's independent exact-head ordering invariant.
    [{sha:a},{sha:b},{sha:e},{sha:'c'.repeat(40)}]);
  formerMap.set('/repos/'+REPO+'/actions/runs?head_sha='+e+'&per_page=100',
    {workflow_runs:[run(30,e,'success')]});
  formerMap.set('/repos/'+REPO+'/actions/runs?head_sha='+'c'.repeat(40)+'&per_page=100',
    {workflow_runs:[]});
  formerMap.set('/repos/'+REPO+'/commits/'+e+'/pulls?per_page=100',
    [formerHeadPr,containingPr]);
  const formerGet=async p=>{if(!formerMap.has(p))
    throw Error('unexpected request '+p);return formerMap.get(p)};
  assert.deepEqual(await collectHistoricalE2EForPull(REPO,containingPr,formerGet,
    readPlan,async()=>[],async()=>[]),[],
  'an open containing pull must not adopt a run on another PR former-head commit');
  assert.throws(()=>verifyHistoricalE2ERun(mergedOld,rec(old,'Fail'),1718,[],b),
    /unrelated or untrusted/);
  assert.deepEqual(verifyHistoricalE2ERun(mergedOld,rec(old,'Fail'),1718,
    [mergedPr],b).results.map(row=>row.result),['Fail']);
  assert.equal(verifiedCommitPullAssociation([{...mergedPr,number:1719}],1718,b),false);
  assert.equal(verifiedCommitPullAssociation([{...mergedPr,merged_at:null}],1718,b),false);
  assert.equal(verifiedCommitPullAssociation([{...mergedPr,head:{sha:a,repo:{full_name:REPO}}}],1718,b),false);
  assert.equal(verifiedCommitPullAssociation([{...mergedPr,base:{repo:{full_name:'foreign/repo'}}}],1718,b),false);
  assert.equal(verifiedCommitPullAssociation([{...mergedPr,head:{sha:b,repo:{full_name:'foreign/repo'}}}],1718,b),false);
  const forgedMap=new Map(mergedMap);
  forgedMap.set('/repos/'+REPO+'/commits/'+a+'/pulls?per_page=100',
    [{...mergedPr,number:1719}]);
  forgedMap.set('/repos/'+REPO+'/commits/'+b+'/pulls?per_page=100',
    [{...mergedPr,number:1719}]);
  const forgedGet=async p=>{if(!forgedMap.has(p))throw Error('unexpected request '+p);
    return forgedMap.get(p)};
  assert.deepEqual(await collectHistoricalE2EForPull(REPO,pr,forgedGet,readPlan,async()=>[],async()=>[]),[]);
  assert.throws(()=>verifyHistoricalPlan(old,rec(old,'Fail'),{
    ...fixturePlan(old),target_sha:current.head_sha},1718),/identity/);
  assert.throws(()=>verifyHistoricalPlan(old,rec(old,'Fail'),{
    ...fixturePlan(old),selected:[{id:'login',owners:[{issue:9999}]}]},1718),/digest/);
  // #3320: a rejected historical Plan identifies the bounded source Run and
  // the exact failed Issue-set invariant, never plan-controlled values.
  const planWithIssues = (issues) => {
    const canonical={schema_version:1,kind:'issue_e2e_selection',
      base_sha:'0'.repeat(40),target_sha:current.head_sha,issues,
      selected:[{id:'login',owners:[{issue:1702}]}],mode:'selected'};
    return {...canonical,pr_number:1718,plan_digest:planDigest(canonical)};
  };
  const recForPlan = (plan) => ({...rec(current,'Pass'),plan_digest:plan.plan_digest});
  const emptyPlan = planWithIssues([]);
  assert.throws(() => verifyHistoricalPlan(current, recForPlan(emptyPlan), emptyPlan, 1718),
    new RegExp('invalid historical Issue contract set \\(run 20/1 SHA ' + b +
      '\\): declared=0 unique=0 duplicates=0 invalid_ids=0'));
  const duplicatePlan = planWithIssues([{issue:1702},{issue:1702}]);
  assert.throws(() => verifyHistoricalPlan(current, recForPlan(duplicatePlan), duplicatePlan, 1718),
    /invalid historical Issue contract set \(run 20\/1 SHA [a-f0-9]{40}\): declared=2 unique=1 duplicates=1 invalid_ids=0/);
  const invalidPlan = planWithIssues([{issue:1702},{issue:'secret-value'}]);
  assert.throws(() => verifyHistoricalPlan(current, recForPlan(invalidPlan), invalidPlan, 1718),
    /invalid historical Issue contract set \(run 20\/1 SHA [a-f0-9]{40}\): declared=2 unique=2 duplicates=0 invalid_ids=1/);
  try {
    verifyHistoricalPlan(current, recForPlan(invalidPlan), invalidPlan, 1718);
    assert.fail('invalid historical plan must be rejected');
  } catch (error) {
    assert.match(error.message, /run 20\/1/);
    assert.equal(error.message.includes('secret-value'), false);
  }
  // Valid counterexample: a well-formed Plan still verifies.
  assert.deepEqual(verifyHistoricalPlan(current, rec(current,'Pass'),
    fixturePlan(current), 1718).issue_numbers, [1702]);
  const log='run_id="10"\nAssertionError [ERR_ASSERTION]: stale PR head\n'+
    "+ 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb'\n"+
    "- 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'\n"+
    'at verifySource (verified source)';
  assert.equal(verifyStaleReplayLog(log,{
    run_id:10,head_sha:a},b).error,'stale PR head');
  assert.throws(()=>verifyStaleReplayLog(log,{run_id:11,head_sha:a},b),/binding/);
  assert.throws(()=>verifyStaleReplayLog(log,{run_id:10,head_sha:b},a),/rejection/);

  const replayGet=async request=>{
    if(request.includes('/attempts/2/jobs?per_page=100'))return {jobs:[{
      id:777,name:'ingest-pr',conclusion:'failure',
      steps:[{name:'Independently validate and project per-ID results',conclusion:'failure'}],
    }]};
    return {workflow_runs:request.endsWith('&page=1')?[{
      id:90,name:'E2E / Test Ingest',path:'.github/workflows/e2e-test-ingest.yml',
      repository:{full_name:REPO},head_branch:'main',event:'workflow_run',
      status:'completed',conclusion:'failure',run_attempt:2,
      updated_at:'2026-10-14T02:00:00Z',
    }]:[]};
  };
  const replay=await findTrustedStaleReplay(REPO,[
    {...verifyHistoricalE2ERun(old,rec(old,'Fail'),1718),created_at:old.created_at},
    {...verifyHistoricalE2ERun(current,rec(current,'Pass'),1718),created_at:current.created_at},
  ],replayGet,b,async()=>log);
  assert.equal(replay[0].source_run_id,10);
  assert.equal(replay[0].ingest_run_id,90);
  assert.deepEqual(await findTrustedStaleReplay(REPO,[
    {...verifyHistoricalE2ERun(old,rec(old,'Fail'),1718),created_at:old.created_at},
    {...verifyHistoricalE2ERun(current,rec(current,'Pass'),1718),created_at:current.created_at},
  ],replayGet,'e'.repeat(40),async()=>log),[]);

  assert.throws(()=>verifyHistoricalArtifact(current,rec(current,'Pass'),{
    artifacts:[{name:'issue-e2e-verification',expired:false,id:202,digest:'sha256:'+'0'.repeat(64)}],
  }),/source artifact digest/);

  // Retried E2E run: the former attempt's artifact remains in the same Run
  // listing. Select solely by the immutable Run Record digest; ordering of
  // unrelated same-name artifacts cannot influence source authentication.
  const currentArtifact={name:'issue-e2e-verification',expired:false,id:202,
    digest:rec(current,'Pass').artifact_digest,
    workflow_run:{id:current.id,head_sha:current.head_sha}};
  const oldAttemptArtifact={...currentArtifact,id:201,digest:'sha256:'+'e'.repeat(64)};
  const twoArtifacts={artifacts:[oldAttemptArtifact,currentArtifact]};
  assert.equal(verifyHistoricalArtifact(current,rec(current,'Pass'),twoArtifacts),202);
  assert.equal(verifyHistoricalArtifact(current,rec(current,'Pass'),{
    artifacts:[...twoArtifacts.artifacts].reverse(),
  }),202);
  for(const artifacts of [
    [oldAttemptArtifact],
    [currentArtifact,{...currentArtifact,id:203}],
    [{...currentArtifact,workflow_run:{id:20,head_sha:a}}],
    [{...currentArtifact,workflow_run:{id:99,head_sha:b}}],
    [{...currentArtifact,expired:true}],
    [{...currentArtifact,digest:'sha256:'+'0'.repeat(64)}],
  ]) assert.throws(()=>verifyHistoricalArtifact(current,rec(current,'Pass'),
    {artifacts}),/source artifact digest/);
  assert.throws(()=>verifyHistoricalArtifact(current,{
    ...rec(current,'Pass'),run_attempt:2},{artifacts:[currentArtifact]}),
    /source artifact digest/);

  assert.throws(()=>verifyHistoricalE2ERun({...old,head_sha:b},rec(old,'Fail'),1718),/provenance/);
  assert.throws(()=>verifyHistoricalE2ERun({...old,pull_requests:[{number:1719}]},rec(old,'Fail'),1718),/untrusted/);
  assert.throws(()=>verifyHistoricalE2ERun(current,rec(current,'Fail'),1718),/non-Pass/);
  assert.throws(()=>verifyHistoricalE2ERun(old,rec(old,'Pass'),1718),/only Pass/);
  assert.throws(()=>verifyHistoricalE2ERun(old,{...rec(old,'Fail'),run_id:99},1718),/provenance/);
  assert.throws(()=>verifyHistoricalE2ERun(current,{...rec(current,'Pass'),results:[{
    ...rec(current,'Pass').results[0],assertions:0}]},1718),/unproven Pass/);

  const mergeSha='c'.repeat(40);
  const sourceUrl='https://api.github.com/repos/'+REPO+'/pulls/1718';
  const timeline=[{event:'cross-referenced',source:{issue:{number:1718,
    pull_request:{url:sourceUrl}}}}];
  const drillPr={number:1761,state:'closed',merged_at:null,
    title:'test(e2e): DO NOT MERGE historical Issue receipt proof',
    body:'Refs #1702\nDO NOT MERGE',
    base:{ref:'main',repo:{full_name:REPO}},
    head:{sha:b,repo:{full_name:REPO}}};
  const drillEvent={event:'cross-referenced',source:{issue:{number:1761,
    pull_request:{url:'https://api.github.com/repos/'+REPO+'/pulls/1761'}}}};
  assert.deepEqual(selectCrossReferencedE2EPulls(REPO,1702,[drillEvent],[drillPr])
    .map(p=>p.number),[1761]);
  assert.deepEqual(selectCrossReferencedE2EPulls(REPO,1702,[drillEvent],[{
    ...drillPr,title:'regular feature PR'}]),[]);
  assert.equal(verifiedCommitPullAssociation([drillPr],1761,b,true),true);
  assert.equal(verifiedCommitPullAssociation([drillPr],1761,b,false),false);
  const noAssociations={...current,pull_requests:[]};
  const applied=[{outcome:'applied',run_id:20,run_attempt:1,target_sha:b}];
  assert.equal(verifyHistoricalE2ERun(noAssociations,rec(current,'Pass'),1718,
    [],b,true,[{sha:b}],applied).conclusion,'success');
  assert.throws(()=>verifyHistoricalE2ERun(noAssociations,rec(current,'Pass'),1718,
    [],b,true,[{sha:a}],applied),/unrelated or untrusted/);
  assert.throws(()=>verifyHistoricalE2ERun(noAssociations,rec(current,'Pass'),1718,
    [],b,true,[{sha:b}],[]),/unrelated or untrusted/);
  assert.throws(()=>verifyHistoricalE2ERun(noAssociations,rec(current,'Pass'),1718,
    [],b,false,[{sha:b}],applied),/unrelated or untrusted/);
  const historicalDrill={...drillPr,number:1718,head:{...drillPr.head,sha:b}};
  const drillMap=new Map(mergedMap);
  drillMap.set('/repos/'+REPO+'/commits/'+a+'/pulls?per_page=100',[]);
  drillMap.set('/repos/'+REPO+'/commits/'+b+'/pulls?per_page=100',[]);
  const strictDrillGet=async p=>{
    if(!drillMap.has(p))throw Error('unexpected drill source '+p);
    return drillMap.get(p);
  };
  // Deliberate historical failures run before receipts were introduced:
  // they are excluded, not promoted from a Playwright artifact into a PATCH.
  assert.deepEqual(await collectHistoricalE2EForPull(REPO,historicalDrill,
    strictDrillGet,readPlan,async()=>[],async()=>[]),[]);
  const appliedDrill=await collectHistoricalE2EForPull(REPO,historicalDrill,
    strictDrillGet,readPlan,async()=>[],async(_repo,run)=>[{
      outcome:'applied',run_id:run.id,run_attempt:run.run_attempt,
      target_sha:run.head_sha,issue:1702,rows:[{id:'login'}],
    }]);
  assert.deepEqual(appliedDrill.map(x=>[x.run_id,x.results[0].result]),
    [[10,'Fail'],[20,'Pass']]);
  assert.deepEqual(await collectHistoricalE2EForPull(REPO,historicalDrill,
    strictDrillGet,readPlan,async()=>[],async(_repo,run)=>[{
      outcome:'recovered',run_id:run.id,run_attempt:run.run_attempt,
      target_sha:run.head_sha,
    }]),[]);
  await assert.rejects(()=>collectHistoricalE2EForPull(REPO,historicalDrill,
    strictDrillGet,readPlan,async()=>[],async()=>{throw Error('forged receipt');}),
    /forged receipt/);

  // A non-E2E child Issue can observe authenticated sibling projections
  // within the same never-merged test PR, without being assigned a test ID.
  const childPr={...drillPr,body:'Refs #1702\nRefs #1759\nDO NOT MERGE'};
  const childEvent={event:'cross-referenced',source:{issue:{number:1761,
    pull_request:{url:'https://api.github.com/repos/'+REPO+'/pulls/1761'}}}};
  const childGet=async url=>{
    if(url.includes('/issues/1759/timeline?'))return [childEvent];
    if(url.endsWith('/pulls/1761'))return childPr;
    throw Error('unexpected child test-only API '+url);
  };
  const appliedSibling=[{run_id:10,selection:{issue_numbers:[1702,1759],
    selected:[{id:'login',owners:[1702]}]},
    results:[{id:'login',result:'Fail'}],
    projections:[{issue:1702,outcome:'applied',rows:[{id:'login',result:'Fail'}]}]}];
  const siblingProof=await collectLinkedIssueE2EEvidence(REPO,1759,childGet,
    async()=>appliedSibling);
  assert.deepEqual(siblingProof.map(x=>[x.pr_number,x.scope]),
    [[1761,'unmerged-test-only']]);
  assert.equal(siblingProof[0].verified_staging_full,null);
  assert.deepEqual(await collectLinkedIssueE2EEvidence(REPO,1759,childGet,
    async()=>appliedSibling.map(row=>({...row,
      projections:[{...row.projections[0],outcome:'recovered'}]}))),[]);

  const linked={number:1718,state:'closed',merged_at:'2026-10-14T05:00:00Z',
    base:{ref:'staging',repo:{full_name:REPO}},
    head:{sha:b,repo:{full_name:REPO}},merge_commit_sha:mergeSha,
    body:'Refs #1702\nRefs #1717'};
  assert.deepEqual(selectCrossReferencedE2EPulls(REPO,1702,timeline,[linked])
    .map(pr=>pr.number),[1718]);
  assert.deepEqual(selectCrossReferencedE2EPulls(REPO,1702,timeline,[{
    ...linked,body:'Refs #1702'}]),[]);
  assert.deepEqual(selectCrossReferencedE2EPulls(REPO,1702,[{
    event:'cross-referenced',source:{issue:{number:1718,
      pull_request:{url:'https://api.github.com/repos/other/repo/pulls/1718'}}}
  }],[linked]),[]);
  assert.deepEqual(selectCrossReferencedE2EPulls(REPO,1702,timeline,[{
    ...linked,head:{sha:b,repo:{full_name:'foreign/repo'}}}]),[]);
  const full={id:991,run_attempt:1,name:'E2E / Tests',
    path:'.github/workflows/e2e-tests.yml',event:'push',head_branch:'staging',
    head_sha:mergeSha,repository:{full_name:REPO},status:'completed',
    conclusion:'success',html_url:'https://github.com/'+REPO+'/actions/runs/991'};
  const fullArtifacts={artifacts:[{id:123,name:'playwright-report',
    expired:false,digest:'sha256:'+'e'.repeat(64)}]};
  assert.equal(verifyHistoricalStagingFullRun(REPO,mergeSha,[full],fullArtifacts).scope,'full');
  assert.equal(verifyHistoricalStagingFullRun(REPO,mergeSha,[{
    ...full,head_sha:a}],fullArtifacts),null);
  assert.equal(verifyHistoricalStagingFullRun(REPO,mergeSha,[full],{artifacts:[{
    ...fullArtifacts.artifacts[0],digest:'invalid'}]}),null);
  const linkedGet=async url=>{
    if(url.includes('/issues/1702/timeline?'))return timeline;
    if(url.endsWith('/pulls/1718'))return linked;
    if(url.includes('/actions/runs?head_sha='+mergeSha))return {workflow_runs:[full]};
    if(url.endsWith('/actions/runs/991/artifacts?per_page=100'))return fullArtifacts;
    throw Error('unexpected cross-Issue discovery API '+url);
  };
  const linkedProof=await collectLinkedIssueE2EEvidence(REPO,1702,
    linkedGet,async()=>[{run_id:10,selection:{
      issue_numbers:[1702,1717],selected:[{
        id:'login',owners:[1702,1717]}]},
      results:[{id:'login',result:'Fail'}]}]);
  assert.deepEqual(linkedProof.map(x=>x.pr_number),[1718]);
  assert.equal(linkedProof[0].verified_staging_full.run_id,991);
  assert.deepEqual(await collectLinkedIssueE2EEvidence(REPO,1702,
    linkedGet,async()=>[{run_id:10,selection:{
      issue_numbers:[999,1717],selected:[{id:'login',owners:[999,1717]}]},
      results:[{id:'login',result:'Pass'}]}]),[]);
  assert.deepEqual(await collectLinkedIssueE2EEvidence(REPO,1702,async url=>{
    if(url.includes('/timeline?'))return [];
    throw Error('should not fetch unlinked Pull Request');
  }),[]);

  // A long-lived requirement keeps more linked PRs than the discovery
  // window. Discovery fetches the newest window instead of failing an
  // execution that has no verdict; the selector's own newest-4 choice is
  // unchanged because those candidates are always inside the window.
  const manyEvents=Array.from({length:45},(_,index)=>({
    event:'cross-referenced',source:{issue:{number:2000+index,
      pull_request:{url:'https://api.github.com/repos/'+REPO+
        '/pulls/'+(2000+index)}}}}));
  const fetchedNumbers=[];
  const manyGet=async url=>{
    if(url.includes('/issues/1702/timeline?'))return manyEvents;
    const match=url.match(/\/pulls\/(\d+)$/);
    if(!match)throw Error('unexpected long-lived Issue discovery API '+url);
    fetchedNumbers.push(Number(match[1]));
    return {...linked,number:Number(match[1])};
  };
  assert.deepEqual(await collectLinkedIssueE2EEvidence(REPO,1702,
    manyGet,async()=>[]),[]);
  assert.deepEqual(fetchedNumbers.sort((a,b)=>a-b),
    Array.from({length:40},(_,index)=>2005+index));

  // An incomplete timeline cannot silently hide the newest links: overflow
  // of the page cap stays an execution error.
  let timelinePages=0;
  await assert.rejects(()=>collectLinkedIssueE2EEvidence(REPO,1702,
    async url=>{
      if(!url.includes('/timeline?'))
        throw Error('should not fetch Pull Requests from an incomplete timeline');
      timelinePages+=1;
      return manyEvents.slice(0,100).concat(
        Array.from({length:100-manyEvents.length},()=>({event:'labeled'})));
    },async()=>[]),/excessive Issue timeline scope/);
  assert.equal(timelinePages,10);


  // Independently join source evidence, immutable orphan projection receipt,
  // trusted main Ingest workflow and completed privileged Issue PATCH step.
  const issueNum=1702,proofSha='d'.repeat(40),proofPlan='e'.repeat(64);
  const fixtureBody=['## E2E Verification','### New','- none: no new E2E',
    '### Regression','- login','## E2E Report',
    '| ID | Type | Result | Evidence |','|---|---|---|---|',
    '| login | Regression | Fail | run 75/1, SHA '+proofSha+
      ', contract CONTRACT, plan '+proofPlan+
      ', tests 0/1 (https://github.com/BestNathan/nession/actions/runs/75) |',
    '## Acceptance Report','unchanged'].join('\n');
  const claim=parseIssueE2E(fixtureBody);
  const projected={body:fixtureBody.replace('CONTRACT',claim.digest)};
  const inputRecord={schema_version:1,kind:'issue_e2e_run',
    run_id:75,run_attempt:1,target_sha:proofSha,plan_digest:proofPlan,
    artifact_digest:'sha256:'+'a'.repeat(64),
    results:[{id:'login',result:'Fail',discovered:1,passed:0,failed:1,
      skipped:0,flaky:0,assertions:1}]};
  const inputPlan={mode:'selected',pr_number:1718,target_sha:proofSha,
    plan_digest:proofPlan,issues:[{issue:issueNum,
      declaration_digest:claim.digest,new_ids:[],regression_ids:['login']}],
    selected:[{id:'login',owners:[{issue:issueNum}]}]};
  const after={number:issueNum,body:projected.body,updated_at:'2026-10-14T05:09:00Z'};
  const patch={...after,updated_at:'2026-10-14T05:08:59Z'};
  const receipt=createProjectionReceipt({record:inputRecord,plan:inputPlan,
    issue:issueNum,projected,before:{body:'old version'},readback:after,patch,
    outcome:'applied',ingestRunId:800,ingestAttempt:1});
  const fixtureSource={id:75,run_attempt:1,created_at:'2026-10-14T05:00:00Z',
    html_url:'https://github.com/'+REPO+'/actions/runs/75'};
  const envelope={encoding:'base64',size:JSON.stringify(receipt).length,
    content:Buffer.from(JSON.stringify(receipt)).toString('base64')};
  const fixtureIngest={id:800,run_attempt:1,
    path:'.github/workflows/e2e-test-ingest.yml',name:'E2E / Test Ingest',
    event:'workflow_run',head_branch:'main',status:'completed',
    conclusion:'success',created_at:'2026-10-14T05:02:00Z',
    repository:{full_name:REPO},
    html_url:'https://github.com/'+REPO+'/actions/runs/800'};
  const fixtureJobs={jobs:[{name:'ingest-pr',status:'completed',conclusion:'success',
    steps:[{name:'Store immutable results and update Issue reports',conclusion:'success'}]}]};
  const projectionGet=async url=>{
    if(url.includes('/test/projections/1702.json?ref=acceptance-results'))return envelope;
    if(url.endsWith('/actions/runs/800'))return fixtureIngest;
    if(url.endsWith('/actions/runs/800/attempts/1/jobs?per_page=100'))return fixtureJobs;
    throw Error('unexpected projection source '+url);
  };
  const historyReceipts=await collectAuthenticatedProjectionReceipts(REPO,
    fixtureSource,inputRecord,inputPlan,projectionGet);
  assert.equal(historyReceipts[0].outcome,'applied');
  assert.equal(historyReceipts[0].rows[0].result,'Fail');
  const ownerReplay={...fixtureIngest,
    name:'E2E / Test Ingest via E2E / Test Replay Request 75/1',workflow_id:381923366,
    display_title:'E2E / Test Ingest via E2E / Test Replay Request 75/1',head_sha:proofSha,
    head_repository:{full_name:REPO}};
  const readWithIngest=ingest=>async url=>url.endsWith('/actions/runs/800')?ingest:projectionGet(url);
  assert.deepEqual(await collectAuthenticatedProjectionReceipts(REPO,
    fixtureSource,inputRecord,inputPlan,readWithIngest(ownerReplay)),historyReceipts);
  for(const mutation of [{name:'E2E / Test Ingest via E2E / Test Replay Request 75/2',
    display_title:'E2E / Test Ingest via E2E / Test Replay Request 75/2'},
    {head_branch:'staging'},{event:'workflow_dispatch'},
    {workflow_id:381923367},{name:'unrelated run'},{head_repository:{full_name:'foreign/repo'}}]) {
    await assert.rejects(()=>collectAuthenticatedProjectionReceipts(REPO,
      fixtureSource,inputRecord,inputPlan,readWithIngest({...ownerReplay,...mutation})),
      /unrelated or untrusted ingest|Expected values|unexpected E2E replay/);
  }
  assert.deepEqual(await collectAuthenticatedProjectionReceipts(REPO,
    fixtureSource,inputRecord,inputPlan,async url=>url.endsWith('/actions/runs/800')
      ? {...fixtureIngest,conclusion:'failure'}:projectionGet(url)),[]);
  await assert.rejects(()=>collectAuthenticatedProjectionReceipts(REPO,
    fixtureSource,inputRecord,inputPlan,async url=>url.endsWith('/actions/runs/800')
      ? {...fixtureIngest,repository:{full_name:'foreign/repo'}}:projectionGet(url)),
      /unrelated or untrusted ingest/);
  await assert.rejects(()=>collectAuthenticatedProjectionReceipts(REPO,
    fixtureSource,inputRecord,inputPlan,async url=>url.includes('projections/1702.json')
      ? {...envelope,content:Buffer.from(JSON.stringify({...receipt,body_sha256:'0'.repeat(64)})).toString('base64')}
      : projectionGet(url)),/stored historical read-back body hash mismatch/);

  const closurePlan = {...inputPlan, schema_version: 1, kind: 'issue_e2e_selection',
    base_sha: '0'.repeat(40)};
  closurePlan.plan_digest = planDigest(closurePlan);
  const closureRecord = {...inputRecord, plan_digest: closurePlan.plan_digest,
    results: [{...inputRecord.results[0], result: 'Pass', passed: 1, failed: 0}]};
  const closureIssue = {...after, body: after.body.replace('Fail |', 'Pass |')
    .replace('tests 0/1', 'tests 1/1').replace(proofPlan, closurePlan.plan_digest)};
  const closureReceipt = createProjectionReceipt({
    record: closureRecord, plan: closurePlan, issue: issueNum, projected: closureIssue,
    before: {body: 'old version'}, readback: closureIssue,
    patch: {...patch, body: closureIssue.body}, outcome: 'applied', ingestRunId: 800, ingestAttempt: 1,
  });
  const closureRun = {...run(75, proofSha, 'success'), ...fixtureSource};
  const closurePull = {...mergedPr, base: {...mergedPr.base, ref: 'main'},
    head: {...mergedPr.head, sha: proofSha}};
  const closureSelection = selectIssueClosureE2E(closureIssue.body);
  const closureReader = (runChanges = {}, receiptChanges = {}) => async url => {
    if (url.endsWith('/actions/runs/75')) return {...closureRun, ...runChanges};
    if (url.includes('/test/issue-e2e.json')) return closureRecord;
    if (url.endsWith('/actions/runs/75/artifacts?per_page=100'))
      return {artifacts: [{id: 5, name: 'issue-e2e-verification', expired: false,
        digest: closureRecord.artifact_digest, workflow_run: {id: 75, head_sha: proofSha}}]};
    if (url.includes('/test/projections/1702.json'))
      return {...envelope, content: Buffer.from(JSON.stringify({...closureReceipt, ...receiptChanges})).toString('base64')};
    return projectionGet(url);
  };
  const readClosure = (pull, get) => readIssueClosureE2E(REPO, closureIssue,
    closureSelection, pull, get, async () => closurePlan);
  await readClosure(closurePull, closureReader());
  await assert.rejects(() => readClosure({...closurePull, merged_at: null}, closureReader()),
    /not for an exact merged implementation PR head/);
  await assert.rejects(() => readClosure({...closurePull, head: {...closurePull.head, sha: b}}, closureReader()),
    /not for an exact merged implementation PR head/);
  await assert.rejects(() => readClosure(closurePull, closureReader({run_attempt: 2})), /failed, stale or unrelated/);
  await assert.rejects(() => readClosure(closurePull, closureReader({conclusion: 'failure'})), /failed, stale or unrelated/);
  await assert.rejects(() => readClosure(closurePull, closureReader({}, {issue: 1})), /Expected values/);

  // Protected-main push closure receipt (#5656): exact merge_commit_sha on protected main.
  const pushMergePull = {...closurePull, head: {...closurePull.head, sha: b}, merge_commit_sha: proofSha};
  const pushClosureRun = {...closureRun, event: 'push', head_branch: 'main', pull_requests: []};
  const pushClosureReader = (runChanges = {}, branchChanges = {}, commitPullsOverride = null) => async url => {
    if (url.endsWith('/actions/runs/75')) return {...pushClosureRun, ...runChanges};
    if (url.endsWith('/branches/main')) return {name: 'main', protected: true, commit: {sha: proofSha}, ...branchChanges};
    if (url.endsWith('/commits/' + proofSha + '/pulls?per_page=100'))
      return commitPullsOverride ?? [pushMergePull];
    return closureReader()(url);
  };
  await readClosure(pushMergePull, pushClosureReader());
  await assert.rejects(() => readClosure(pushMergePull, pushClosureReader({head_branch: 'staging'})),
    /protected main push Run/);
  await assert.rejects(() => readClosure(pushMergePull, pushClosureReader({event: 'pull_request'})),
    /protected main push Run/);
  await assert.rejects(() => readClosure(pushMergePull, pushClosureReader({}, {protected: false})),
    /protected main branch/);
  await assert.rejects(() => readClosure(pushMergePull, pushClosureReader({}, {}, [])),
    /unrelated or untrusted E2E run/);
  await assert.rejects(() => readClosure({...pushMergePull, base: {...pushMergePull.base, ref: 'staging'}}, pushClosureReader()),
    /not for an exact merged implementation PR head/);

  // Ordinary main merge must not re-label a selected PR-head E2E
  // result as a merge-SHA run. Every parent, gate and ancestor is checked.
  const mergedHead='1'.repeat(40),mergedSha='2'.repeat(40);
  const mainFixturePr={number:1777,state:'closed',merged_at:'2026-10-14T12:00:00Z',
    merge_commit_sha:mergedSha,
    head:{sha:mergedHead,repo:{full_name:REPO}},
    base:{ref:'main',repo:{full_name:REPO}}};
  const mergedCommit={sha:mergedSha,parents:[{sha:'3'.repeat(40)},{sha:mergedHead}]};
  const ancestry={status:'ahead',merge_base_commit:{sha:mergedSha}};
  const names=[
    ['CI / Quality Gate','.github/workflows/ci-quality.yml','pull_request'],
    ['E2E / Tests','.github/workflows/e2e-tests.yml','pull_request'],
    ['Acceptance / Case Smoke','.github/workflows/acceptance-case-smoke.yml','pull_request'],
    ['Acceptance / Orchestrator','.github/workflows/acceptance-orchestrator.yml','pull_request_target'],
  ];
  const gates=names.map(([name,workflow,event],i)=>({
    id:40+i,run_attempt:1,name,path:workflow,event,
    head_sha:mergedHead,status:'completed',conclusion:'success',
    repository:{full_name:REPO}
  }));
  const jobs=[
    {name:'pre-merge-acceptance (1772) / Execute acceptance',
      status:'completed',conclusion:'success'},
    ...['pre-merge-gate','acceptance-pr-gate'].map(name=>({
      name,status:'completed',conclusion:'success'})),
  ];
  const trusted=verifyMainSelectedMerge(mainFixturePr,mergedCommit,ancestry,gates,jobs);
  assert.equal(trusted.merge_sha,mergedSha);
  assert.equal(trusted.pr_head_sha,mergedHead);
  assert.equal(trusted.source_boundary.includes('PR-head'),true);
  assert.throws(()=>verifyMainSelectedMerge(mainFixturePr,
    {...mergedCommit,parents:[...mergedCommit.parents].reverse()},ancestry,gates,jobs),/ordinary main merge/);
  assert.throws(()=>verifyMainSelectedMerge(mainFixturePr,mergedCommit,
    {...ancestry,merge_base_commit:{sha:'4'.repeat(40)}},gates,jobs),/ancestry/);
  assert.throws(()=>verifyMainSelectedMerge(mainFixturePr,mergedCommit,ancestry,
    gates.map(g=>g.name==='E2E / Tests'?{...g,head_sha:mergedSha}:g),jobs),/E2E \/ Tests/);
  assert.throws(()=>verifyMainSelectedMerge(mainFixturePr,mergedCommit,ancestry,
    gates,jobs.filter(j=>j.name!=='acceptance-pr-gate')),/deterministic PR gate/);
  assert.throws(()=>verifyMainSelectedMerge(mainFixturePr,mergedCommit,ancestry,
    gates,jobs.filter(j=>!j.name.includes('Execute acceptance'))),/read-only pre-merge Agent/);
  // Main-target proof crosses four independent boundaries: Issue timeline,
  // archived selected Plan, trusted main Ingest receipts, and the actual
  // two-parent merge in the *evaluated SHA's* ancestry.
  const mainHistory=[{
    run_id:75,conclusion:'success',
    selection:{issue_numbers:[1702,1772],no_e2e_issues:[1772],
      selected:[{id:'login',owners:[1702]}]},
    results:[{id:'login',result:'Pass'}],
    projections:[{issue:1702,outcome:'applied',
      rows:[{id:'login',result:'Pass'}]}],
  }];
  const target='9'.repeat(40),prWithRefs={...mainFixturePr,
    body:'Refs #1702\\nRefs #1772'};
  const mainCrossRefs=[{event:'cross-referenced',source:{issue:{
    number:1777,pull_request:{url:'https://api.github.com/repos/'+REPO+'/pulls/1777'},
  }}}];
  const mainGet=async url=>{
    if(url.includes('/issues/1772/timeline?'))return mainCrossRefs;
    if(url.endsWith('/pulls/1777'))return prWithRefs;
    if(url.endsWith('/commits/'+mergedSha))return mergedCommit;
    if(url.endsWith('/compare/'+mergedSha+'...'+target))return ancestry;
    if(url.endsWith('/actions/runs?head_sha='+mergedHead+'&per_page=100'))
      return {workflow_runs:gates};
    if(url.endsWith('/actions/runs/43/attempts/1/jobs?per_page=100'))
      return {jobs};
    throw Error('unexpected independent main-merge verification API '+url);
  };
  const mainProof=await collectLinkedIssueE2EEvidence(REPO,1772,
    mainGet,async()=>mainHistory,target);
  assert.deepEqual(mainProof.map(x=>x.scope),['merged-main-no-e2e']);
  assert.equal(mainProof[0].verified_main_merge.evaluation_target_sha,target);
  assert.equal(mainProof[0].verified_main_merge.merge_sha,mergedSha);
  assert.equal(mainProof[0].verified_selected_runs[0].projections[0].issue,1702);
  // A cross-referenced historical PR may have authenticated selected E2E
  // but lack its unrelated Case Smoke or Agent Gate. That historical record
  // is NOT a verified full main-merge proof and must not block this Issue's
  // independent post-merge evaluation. Crucially, no partial Pass is returned.
  const withoutCaseSmoke=async url=>url.endsWith(
    '/actions/runs?head_sha='+mergedHead+'&per_page=100')?
    {workflow_runs:gates.filter(g=>g.name!=='Acceptance / Case Smoke')}:
    mainGet(url);
  assert.deepEqual(await collectLinkedIssueE2EEvidence(REPO,1772,
    withoutCaseSmoke,async()=>mainHistory,target),[]);
  const withoutDeterministic=async url=>url.endsWith(
    '/actions/runs/43/attempts/1/jobs?per_page=100')?
    {jobs:jobs.filter(j=>j.name!=='acceptance-pr-gate')}:mainGet(url);
  assert.deepEqual(await collectLinkedIssueE2EEvidence(REPO,1772,
    withoutDeterministic,async()=>mainHistory,target),[]);
  const alteredAncestry=async url=>url.endsWith(
    '/compare/'+mergedSha+'...'+target)?
    {...ancestry,merge_base_commit:{sha:'8'.repeat(40)}}:mainGet(url);
  await assert.rejects(()=>collectLinkedIssueE2EEvidence(REPO,1772,
    alteredAncestry,async()=>mainHistory,target),
    /unverified ordinary main merge or current-main ancestry/);
  const ownerProof=await collectLinkedIssueE2EEvidence(REPO,1702,
    async url=>url.includes('/issues/1702/timeline?')?mainCrossRefs:mainGet(url),
    async()=>mainHistory,target);
  assert.deepEqual(ownerProof.map(x=>x.scope),['merged-main-selected-owner']);
  assert.deepEqual(await collectLinkedIssueE2EEvidence(REPO,1702,
    async url=>url.includes('/issues/1702/timeline?')?mainCrossRefs:mainGet(url),
    async()=>[{...mainHistory[0],projections:[]}],target),[]);
  assert.deepEqual(await collectLinkedIssueE2EEvidence(REPO,1772,mainGet,
    async()=>[{...mainHistory[0],projections:[
      {issue:1772,outcome:'applied',rows:[{id:'login',result:'Pass'}]}]}],target),[]);
  // A completed selected browser source without an applied sibling receipt,
  // or with an actual Fail, cannot become positive merged-main evidence.
  assert.deepEqual(await collectLinkedIssueE2EEvidence(REPO,1772,mainGet,
    async()=>[{...mainHistory[0],projections:[]}],target),[]);
  assert.deepEqual(await collectLinkedIssueE2EEvidence(REPO,1772,mainGet,
    async()=>[{...mainHistory[0],results:[{id:'login',result:'Fail'}]}],target),[]);
  await assert.rejects(()=>collectLinkedIssueE2EEvidence(REPO,1772,
    mainGet,async()=>mainHistory),/exact checked-out Acceptance target/);
  console.log('Acceptance historical Issue E2E evidence: bounded PR commit/run lineage and negative provenance fixtures passed');
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (process.argv[2] === 'self-test') await selfTest();
  else throw Error('usage: acceptance-e2e-lineage.mjs self-test');
}
