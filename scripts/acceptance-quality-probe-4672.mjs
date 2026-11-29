// #4672 SC-04: independently authenticate the disposable configuration-only
// Quality probe. Pins identify a historical experiment, not an SC verdict.
// Never scan Issue prose, run candidate code, or grant additional permissions.
import assert from 'node:assert/strict';

const REPO='BestNathan/nession';
const BASE='0c5aef6a09a23fa228a141409cc0b2aee1363dba';
const HEAD='affcfd4def410e5cbdcb438005215e80f5703ebf';
const RUN=45977930811, ATTEMPT=1, PR=4681;
const SCOPE=140434263135;
const JOBS=Object.freeze({
  scope:'success','tooling-check':'success','web-check':'success',
  'rust-check':'skipped','native-macos-check':'skipped','web-tests':'skipped',
  'workflow-check':'skipped','instruction-check':'skipped','web-dist':'skipped',
});
const STEPS={
  scope:['Checkout trusted Quality selector','Classify the exact PR or main-push change'],
  'tooling-check':['Verify repository tooling Gates'],
  'web-check':['Enforce applicable Quality results at the stable check name'],
};
const EXPECTED={paths:1,rust:false,web:false,tooling:true,workflow:false,
  instruction:false,native:false,applicability:'unknown'};
const REASONS={reasons:{rust:[],web:[],tooling:[{rule:'unclassified-repository-path',
  path:'.mcp.json'}],workflow:[],instruction:[],native:[]},unknownPaths:['.mcp.json']};

export function shouldCollectQualityProbe4672(issue,stage,sha){
  return String(issue)==='4672' && stage==='post-merge' && sha===BASE;
}
function requireFact(ok,reason){if(!ok)throw Error('#4672 probe: '+reason);}
function lines(log){
  requireFact(typeof log==='string' && log.length>0 && log.length<=1048576,'invalid scope log');
  return log.split(/\r?\n/).map(l=>l.replace(/^\d{4}-\d\d-\d\dT\S+ /,'')
    .replace(/\x1b\[[0-9;]*m/g,''));
}
function parseUnique(ls,prefix){
  const matches=ls.filter(l=>l.startsWith(prefix));
  requireFact(matches.length===1,'missing or ambiguous '+prefix);
  return JSON.parse(matches[0].slice(prefix.length));
}
export function verifyQualityProbe4672({pull,commit,run,payload,log}){
  requireFact(pull?.number===PR && pull.state==='closed' && pull.merged===false &&
    pull.head?.sha===HEAD && pull.head?.repo?.full_name===REPO &&
    pull.base?.ref==='main' && pull.base?.repo?.full_name===REPO,'foreign or merged probe PR');
  requireFact(commit?.sha===HEAD && commit.parents?.length===1 &&
    commit.parents[0].sha===BASE && commit.files?.length===1 &&
    commit.files[0].filename==='.mcp.json' && commit.files[0].status==='modified',
    'probe must be a single config modification on the activated selector');
  requireFact(run?.id===RUN && run.run_attempt===ATTEMPT &&
    run.repository?.full_name===REPO && run.head_repository?.full_name===REPO &&
    run.head_sha===HEAD && run.head_branch==='probe/4672-config-only' &&
    run.event==='pull_request' && run.name==='CI / Quality Gate' &&
    run.path==='.github/workflows/ci-quality.yml' &&
    run.status==='completed' && run.conclusion==='success','foreign/incomplete Quality attempt');
  requireFact(payload?.total_count===Object.keys(JOBS).length &&
    payload.jobs?.length===payload.total_count,'missing or additional jobs');
  const receipts={};
  for(const [name,conclusion] of Object.entries(JOBS)){
    const matches=payload.jobs.filter(j=>j.name===name);
    requireFact(matches.length===1,'missing/duplicate '+name);
    const job=matches[0];
    requireFact(job.run_id===RUN && job.run_attempt===ATTEMPT &&
      job.head_sha===HEAD && job.status==='completed' && job.conclusion===conclusion &&
      Number.isSafeInteger(job.id) && job.id>0,'wrong identity or outcome for '+name);
    for(const step of STEPS[name]??[]){
      const steps=job.steps?.filter(s=>s.name===step)??[];
      requireFact(steps.length===1 && steps[0].conclusion==='success','unproven '+step);
    }
    receipts[name]={job_id:job.id,conclusion};
  }
  requireFact(receipts.scope.job_id===SCOPE,'wrong scope job');
  const ls=lines(log);
  const checkout=ls.indexOf('[command]/usr/bin/git checkout --progress --force -B main refs/remotes/origin/main');
  const loggedSha=ls.findIndex((line,i)=>i>checkout &&
    line===BASE && ls[i-1]==='[command]/usr/bin/git log -1 --format=%H');
  requireFact(checkout>=0 && loggedSha>checkout &&
    ls.includes('  PR_BASE_SHA: '+BASE) &&
    ls.includes('  PR_HEAD_SHA: '+HEAD),'trusted selector/source SHA absent');
  requireFact(ls.some((l,i)=>i>loggedSha && l.startsWith('Quality applicability: ')),
    'scope decision precedes trusted checkout');
  assert.deepEqual(parseUnique(ls,'Quality applicability: '),EXPECTED);
  assert.deepEqual(parseUnique(ls,'Quality decision reasons: '),REASONS);
  return {probe_pr:PR,run_id:RUN,run_attempt:ATTEMPT,head_sha:HEAD,
    trusted_selector_sha:BASE,changed_paths:['.mcp.json'],scope:EXPECTED,
    decision_reasons:REASONS,jobs:receipts,
    provenance:'GitHub closed unmerged PR, exact parent and file list, pinned Quality attempt/job/step API and trusted scope log; evidence only'};
}
export async function collectQualityProbe4672({repo,issue,stage,targetSha,get,getLog}){
  if(!shouldCollectQualityProbe4672(issue,stage,targetSha))return null;
  requireFact(repo===REPO,'wrong repository');
  const root='/repos/'+repo;
  try{
    const [pull,commit,run,payload,log]=await Promise.all([
      get(root+'/pulls/'+PR),get(root+'/commits/'+HEAD),
      get(root+'/actions/runs/'+RUN+'/attempts/'+ATTEMPT),
      get(root+'/actions/runs/'+RUN+'/attempts/'+ATTEMPT+'/jobs?per_page=100'),
      getLog(root+'/actions/jobs/'+SCOPE+'/logs',1048576),
    ]);
    return verifyQualityProbe4672({pull,commit,run,payload,log});
  }catch(error){
    // No positive receipt on missing or contradictory evidence. Other
    // acceptance criteria can still be evaluated; never synthesize Pass.
    console.warn('#4672 Quality probe evidence unavailable: '+error.message);
    return null;
  }
}
export function selfTestQualityProbe4672(){
  const repo={full_name:REPO};
  const pull={number:PR,state:'closed',merged:false,head:{sha:HEAD,repo},
    base:{ref:'main',repo}};
  const commit={sha:HEAD,parents:[{sha:BASE}],files:[{filename:'.mcp.json',status:'modified'}]};
  const run={id:RUN,run_attempt:ATTEMPT,repository:repo,head_repository:repo,
    head_sha:HEAD,head_branch:'probe/4672-config-only',event:'pull_request',
    name:'CI / Quality Gate',path:'.github/workflows/ci-quality.yml',
    status:'completed',conclusion:'success'};
  const jobs=Object.entries(JOBS).map(([name,conclusion],i)=>({name,conclusion,
    id:name==='scope'?SCOPE:i+1,run_id:RUN,run_attempt:ATTEMPT,head_sha:HEAD,
    status:'completed',steps:(STEPS[name]??[]).map(name=>({name,conclusion:'success'}))}));
  const log=['[command]/usr/bin/git checkout --progress --force -B main refs/remotes/origin/main',
    '[command]/usr/bin/git log -1 --format=%H',BASE,'  PR_BASE_SHA: '+BASE,
    '  PR_HEAD_SHA: '+HEAD,'Quality applicability: '+JSON.stringify(EXPECTED),
    'Quality decision reasons: '+JSON.stringify(REASONS)].join('\n');
  const fixture={pull,commit,run,payload:{total_count:jobs.length,jobs},log};
  assert.equal(verifyQualityProbe4672(fixture).jobs['rust-check'].conclusion,'skipped');
  for(const patch of [
    {pull:{...pull,merged:true}},{commit:{...commit,parents:[{sha:HEAD}]}},
    {commit:{...commit,files:[{filename:'web/src/main.tsx',status:'modified'}]}},
    {run:{...run,run_attempt:2}},{run:{...run,head_sha:BASE}},
    {payload:{total_count:jobs.length-1,jobs:jobs.slice(1)}},
    {payload:{total_count:jobs.length,jobs:jobs.map(j=>j.name==='rust-check'?
      {...j,conclusion:'success'}:j)}},
    {payload:{total_count:jobs.length,jobs:jobs.map(j=>j.name==='scope'?
      {...j,steps:[]}:j)}},
    {log:log.replace('\n'+BASE+'\n','\n'+HEAD+'\n')},
    {log:log.replace('"rust":false','"rust":true')},
    {log:log+'\nQuality applicability: '+JSON.stringify(EXPECTED)},
  ])assert.throws(()=>verifyQualityProbe4672({...fixture,...patch}));
  assert.equal(shouldCollectQualityProbe4672(4672,'post-merge',BASE),true);
  assert.equal(shouldCollectQualityProbe4672(4672,'pr',BASE),false);
  assert.equal(shouldCollectQualityProbe4672(4672,'post-merge',HEAD),false);
  assert.equal(shouldCollectQualityProbe4672(4673,'post-merge',BASE),false);
  console.log('#4672 Quality probe exact-source, attempt, jobs and selector negative fixtures passed');
}
