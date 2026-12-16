import test from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { makeProjection, validateProjection } from '../scripts/project.mjs';

const main='a'.repeat(40), met='b'.repeat(40), now='2026-10-14T12:00:00Z';
const base={
  repository:{schema_version:2,commit_sha:main,generated_at:now,repository:{source:{loc:250},coverage:{}},efficiency:{issues:{open:4}}},
  agent:{schema_version:1,kind:'agent_metrics_aggregate',generated_at:now,windows:{'7d':{runs:{total:3,by_agent_id:{'dev-qwen-01':2}},tokens:{total:{total:12000,observed_runs:2}},duration_ms:{total:9000,avg:4500,observed_runs:2},tools:{total:3,observed_runs:1},cost_usd:{charged:{total:null,observed_runs:0}}}}},
  registry:{instances:{'dev-qwen-01':{role:'developer',provider:'claude-code',environment:'super-sensitive'},'review-01':{role:'reviewer',provider:'cursor'}}},
  issues:[{number:6,title:'Issue <img src=x onerror=alert(1)>',state:'open',updated_at:now,html_url:'https://evil.com/steal',secret:'oops'}, {number:7,pull_request:{url:'x'},title:'A PR not an Issue'}],
  pulls:[{number:5,title:'PR',state:'open',updated_at:now,html_url:'https://example.com'}],
  refs:{metrics:{state:'present',sha:met},'agent-store':{state:'missing'}},
  storeMeta:{metrics:{updated_at:now,records:42,truncated:false}},
  meta:{generated_at:now,main_sha:main,metrics_sha:met},
};
test('strict sanitized/public schema only, source backed URLs',()=>{
  const p=validateProjection(makeProjection(base));
  const asText=JSON.stringify(p);
  assert.equal(p.schema_version,1);
  assert.equal(p.work.issues[0].url,'https://github.com/BestNathan/nession/issues/6');
  assert.equal(p.work.pulls[0].url,'https://github.com/BestNathan/nession/pull/5');
  assert.equal(p.work.issues.length,1);
  assert.ok(!asText.includes('onerror='));
  assert.ok(!asText.includes('super-sensitive'));
  assert.ok(!asText.includes('https://evil.com'));
  assert.ok(!asText.includes('secret'));
});
test('per Agent observations do not inherit global token/cost totals',()=>{
  const p=makeProjection(base);
  assert.equal(p.agents.summary.tokens_7d,12000);
  assert.equal(p.agents.summary.tokens_observed_runs,2);
  // Duration is a rolling measurement with its own coverage. Two observed
  // duration runs does not become three just because three runs exist.
  assert.equal(p.agents.summary.duration_7d,9000);
  assert.equal(p.agents.summary.duration_avg_7d,4500);
  assert.equal(p.agents.summary.duration_observed_runs,2);
  assert.equal(p.agents.summary.cost_7d,null);
  assert.equal(p.agents.summary.cost_observed_runs,0);
  assert.equal(p.agents.roster.find(x=>x.id==='dev-qwen-01').observed_7d,2);
  assert.equal(p.agents.roster.find(x=>x.id==='review-01').observed_7d,null);
  assert.ok(!Object.hasOwn(p.agents.roster[0],'tokens'));
  assert.ok(!Object.hasOwn(p.agents.roster[0],'duration_ms'));
});
test('unknown source is unavailable, never zero or trusted integrity',()=>{
  const p=makeProjection({issues:null,pulls:null,registry:null,meta:{generated_at:now}});
  assert.equal(p.repository.current.loc,null);
  assert.equal(p.agents.summary.runs_7d,null);
  assert.equal(p.agents.summary.duration_7d,null);
  assert.equal(p.agents.summary.duration_observed_runs,null);
  assert.equal(p.agents.summary.cost_observed_runs,null);
  assert.equal(p.work.issues_status,'unavailable');
  assert.equal(p.work.issues.length,0);
  assert.equal(p.evidence.stores.length,0,'no ref means no inventory row');
});
test('unverified and invalid branch identities never yield present status',()=>{
  const p=makeProjection({...base,refs:{metrics:{state:'present',sha:'tampered'},'agent-store':{state:'present',sha:met}}});
  assert.equal(p.evidence.stores.some(s=>s.name==='metrics'),false);
  const store=p.evidence.stores.find(s=>s.name==='agent-store');
  assert.equal(store.state,'present');
  assert.equal(store.records,null,'unobserved count is not zero');
  assert.equal(store.freshness.state,'unavailable');
});
test('orphan inventory lists only existing refs with bounded counts and freshness',()=>{
  const p=validateProjection(makeProjection({...base,refs:{
    metrics:{state:'present',sha:met},
    'acceptance-results':{state:'present',sha:'c'.repeat(40)},
    'task-results':{state:'missing'},
    'agent-store':{state:'unavailable'},
  },storeMeta:{
    metrics:{updated_at:now,records:42,truncated:false},
    'acceptance-results':{updated_at:'2026-10-01T00:00:00Z',records:5000,truncated:true},
  }}));
  assert.deepEqual(p.evidence.stores.map(x=>x.name),['metrics','acceptance-results']);
  assert.equal(p.evidence.stores[0].records,42);
  assert.equal(p.evidence.stores[0].truncated,false);
  assert.equal(p.evidence.stores[0].freshness.state,'fresh');
  assert.equal(p.evidence.stores[0].updated_at,'2026-10-14T12:00:00.000Z');
  assert.equal(p.evidence.stores[1].records,5000);
  assert.equal(p.evidence.stores[1].truncated,true);
  assert.equal(p.evidence.stores[1].freshness.state,'stale');
});
test('independent UI must not import product Web styles/components/tokens',async()=>{
  for(const path of ['../src/app/App.tsx','../src/features/knowledge/KnowledgePage.tsx',
    '../public/styles.css','../index.html','../vite.config.ts']){
    const contents=await readFile(new URL(path,import.meta.url),'utf8');
    assert.doesNotMatch(contents,/(?:from|import|href|src)\s*(?:\(|=)?\s*['"](?:\.\.\/)+web\//i);
    assert.doesNotMatch(contents,/web\/src\/|web\/public\/|design\/tokens\//);
  }
});

test('public 7d/30d workflow and provider aggregates derive only from source maps',()=>{
  const p=makeProjection({
    ...base,
    agent:{schema_version:1,kind:'agent_metrics_aggregate',generated_at:now,windows:{
      '7d':{runs:{total:8,by_issue:{'6':3,'99':2,'7':-2},by_provider:{cursor:6,'claude-code':2,evil_tag:NaN},by_workflow:{'issue-audit':4,'agent-provider-smoke':4}}},
      '30d':{runs:{total:12,by_provider:{cursor:9,'claude-code':3},by_workflow:{'issue-audit':7}}},
    }},
  });
  assert.equal(p.agents.summary.runs_7d,8);
  assert.equal(p.agents.summary.runs_30d,12);
  assert.deepEqual(p.agents.distribution['7d'].providers.items,[{name:'cursor',count:6},{name:'claude-code',count:2}]);
  assert.equal(p.agents.distribution['30d'].workflows.items[0].count,7);
  assert.equal(p.work.issues[0].observed_agent_runs_7d,3);
  assert.ok(!JSON.stringify(p).includes('evil_tag'));
});
test('absent source is not a fabricated zero or exact-SHA association',()=>{
  const p=makeProjection({...base,agent:{schema_version:1,kind:'agent_metrics_aggregate',windows:{'7d':{runs:{total:0,by_issue:{'6':0}}}}}});
  assert.equal(p.agents.summary.runs_7d,0);
  assert.equal(p.agents.summary.runs_30d,null);
  assert.equal(p.work.issues[0].observed_agent_runs_7d,0);
  assert.equal(p.agents.distribution['30d'].providers.available,false);
  const n=makeProjection({...base,agent:null});
  assert.equal(n.work.issues[0].observed_agent_runs_7d,null);
  assert.equal(n.agents.distribution['7d'].providers.available,false);
});
test('public source rollups reject private keys, fractions and invalid numbers',()=>{
  const by_provider=Object.fromEntries(Array.from({length:80},(_,i)=>['provider-'+i,i]));
  by_provider['secret:token']=9;by_provider['../web']=10;by_provider['badfraction']=2.3;
  const p=validateProjection(makeProjection({...base,agent:{schema_version:1,kind:'agent_metrics_aggregate',windows:{'7d':{runs:{by_provider}}}}}));
  assert.equal(p.agents.distribution['7d'].providers.items.length,12);
  assert.ok(p.agents.distribution['7d'].providers.items.every(x=>/^[a-z][a-z0-9_-]{0,47}$/.test(x.name)));
  assert.ok(!JSON.stringify(p).includes('secret:token'));
  assert.ok(!JSON.stringify(p).includes('../web'));
  assert.ok(!JSON.stringify(p).includes('badfraction'));
});

test('only exact PR HEAD and canonical GitHub CI/E2E workflow runs are projected',()=>{
 const sha='a'.repeat(40),meta={generated_at:now};
 const pr={number:5,title:'Proof',state:'open',updated_at:now,head:{sha,repo:{full_name:'BestNathan/nession'}}};
 const mk=(id,name,path,status='completed',conclusion='success')=>({
  id,run_attempt:2,name,path,event:'pull_request',head_sha:sha,
  status,conclusion,updated_at:now,
  repository:{full_name:'BestNathan/nession'},head_repository:{full_name:'BestNathan/nession'}
 });
 const ci=mk(43,'CI / Quality Gate','.github/workflows/ci-quality.yml');
 const e2e=mk(45,'E2E / Tests','.github/workflows/e2e-tests.yml','completed','failure');
 const forged=mk(999,'CI / Quality Gate','.github/workflows/ci-quality.yml');
 forged.head_sha='b'.repeat(40);
 const p=validateProjection(makeProjection({pulls:[pr],workflowRuns:[ci,e2e,forged],meta}));
 const evidence=p.work.pulls[0].workflow;
 assert.equal(evidence.head_sha,sha);
 assert.equal(evidence.ci.run_id,43);
 assert.equal(evidence.ci.attempt,2);
 assert.equal(evidence.e2e.status,'failure');
 assert.equal(evidence.e2e.url,'https://github.com/BestNathan/nession/actions/runs/45');
 assert.ok(!JSON.stringify(evidence).includes('999'));
});
test('wrong repo, workflow path, event, invalid attempts and unobserved CI never show Pass',()=>{
 const sha='a'.repeat(40),pr={number:5,title:'P',head:{sha,repo:{full_name:'BestNathan/nession'}}};
 const base={id:18,run_attempt:1,name:'CI / Quality Gate',
  path:'.github/workflows/ci-quality.yml',event:'pull_request',
  head_sha:sha,status:'completed',conclusion:'success',
  repository:{full_name:'BestNathan/nession'},head_repository:{full_name:'BestNathan/nession'}};
 const invalid=[
  {...base,id:0},{...base,run_attempt:0},{...base,event:'push'},
  {...base,path:'.github/workflows/deploy-pages.yml'},
  {...base,repository:{full_name:'foreign/repo'}},
  {...base,head_repository:{full_name:'foreign/repo'}},
 ];
 const p=makeProjection({pulls:[pr],workflowRuns:invalid});
 assert.equal(p.work.pulls[0].workflow.ci,null);
 assert.equal(p.work.pulls[0].workflow.e2e,null);
 assert.equal(makeProjection({pulls:[pr],workflowRuns:null}).work.workflow_runs_status,'unavailable');
 assert.equal(makeProjection({pulls:[{...pr,head:{...pr.head,repo:{full_name:'foreign/repo'}}}],workflowRuns:[base]}).work.pulls[0].workflow.head_sha,null);
});

test('Issue→PR uses only genuine same-repo GitHub Timeline cross-reference identities',()=>{
 const refs=n=>({event:'cross-referenced',source:{type:'issue',issue:{
  number:n,url:'https://api.github.com/repos/BestNathan/nession/issues/'+n,
  html_url:'https://github.com/BestNathan/nession/pull/'+n,
  repository:{full_name:'BestNathan/nession'},pull_request:{
   url:'https://api.github.com/repos/BestNathan/nession/pulls/'+n,
   html_url:'https://github.com/BestNathan/nession/pull/'+n},
 }}});
 const proof=refs(99),unrelated=refs(100);
 unrelated.source.issue.repository.full_name='other/repo';
 const forged=refs(101);
 forged.source.issue.html_url='https://evil.com/steal';
 const notPR=refs(102);delete notPR.source.issue.pull_request;
 const p=validateProjection(makeProjection({...base,issueTimelines:{'6':{
  status:'available',events:[proof,refs(99),unrelated,forged,notPR,{event:'referenced',source:proof.source}]
 }}}));
 assert.deepEqual(p.work.issues[0].pr_references,{status:'available',prs:[{
  number:99,url:'https://github.com/BestNathan/nession/pull/99',relation:'github_cross_reference'
 }]});
 assert.ok(!JSON.stringify(p).includes('evil.com'));
 assert.ok(!JSON.stringify(p).includes('other/repo'));
});
test('Timeline unavailable, truncated, excessive and malformed references never imply no history',()=>{
 const as=n=>({event:'cross-referenced',source:{type:'issue',issue:{
  number:n,url:'https://api.github.com/repos/BestNathan/nession/issues/'+n,
  html_url:'https://github.com/BestNathan/nession/pull/'+n,
  repository:{full_name:'BestNathan/nession'},
  pull_request:{url:'https://api.github.com/repos/BestNathan/nession/pulls/'+n,
   html_url:'https://github.com/BestNathan/nession/pull/'+n},
 } }});
 const items=Array.from({length:100},(_,i)=>as(100+i));
 const capped=makeProjection({...base,issueTimelines:{'6':{status:'truncated',events:items}}}).work.issues[0].pr_references;
 assert.equal(capped.status,'truncated');
 assert.equal(capped.prs.length,6);
 assert.equal(capped.prs[0].number,100);
 assert.equal(capped.prs[5].number,105);
 assert.deepEqual(makeProjection({...base,issueTimelines:null}).work.issues[0].pr_references,
  {status:'unavailable',prs:[]});
 const malformed=makeProjection({...base,issueTimelines:{'6':{status:'available',events:[as(-4)]}}}).work.issues[0].pr_references;
 assert.deepEqual(malformed,{status:'available',prs:[]});
});

test('source age follows metric measurement instead of site build time',()=>{
 const fresh=makeProjection({...base,meta:{...base.meta,generated_at:'2026-10-14T17:00:00Z'}});
 assert.equal(fresh.repository.freshness.state,'fresh');
 assert.equal(fresh.agents.freshness.state,'fresh');
 const old=makeProjection({...base,meta:{...base.meta,generated_at:'2026-10-15T03:00:00Z'}});
 assert.equal(old.repository.freshness.state,'stale');
 assert.equal(old.agents.freshness.state,'stale');
 const absent=makeProjection({...base,agent:null,repository:null});
 assert.equal(absent.agents.freshness.state,'unavailable');
 assert.equal(absent.repository.freshness.age_hours,null);
 const clockDrift=makeProjection({...base,meta:{...base.meta,generated_at:'2026-10-13T00:00:00Z'}});
 assert.equal(clockDrift.agents.freshness.state,'unavailable');
});
test('untrusted local address and private file paths are removed before publication',()=>{
 for(const text of ['192.168.12.100','/home/developer/private.conf','localhost','api_key=nonproduction_placeholder','gh'+'p_'+'Z'.repeat(24)]){
  const p=validateProjection(makeProjection({...base,issues:[{
   number:6,title:'Do not publish '+text,updated_at:now,
  }],registry:{instances:{'review-01':{role:'reviewer',provider:text}}}}));
  assert.equal(p.work.issues[0].title,'[redacted public text]');
  assert.equal(p.agents.roster[0].provider,'[redacted public text]');
  assert.doesNotMatch(JSON.stringify(p),new RegExp(text.replace(/[.*+?^${}()|[\]\\]/g,'\\$&')));
 }
});
test('public release gate rejects arbitrary fields, unsafe links and invalid values',()=>{
 const initial=()=>validateProjection(makeProjection(base));
 const extra=initial();extra.work.issues[0].untrusted_field='unapproved';
 assert.throws(()=>validateProjection(extra),/disallowed public field/);
 const privateField=initial();privateField.agents.roster[0].transcript='unsafe';
 assert.throws(()=>validateProjection(privateField),/disallowed public field|private field/);
 for(const link of ['https://elsewhere.example/pull/1','javascript:alert(1)']){
   const p=initial();p.work.issues[0].url=link;
   assert.throws(()=>validateProjection(p),/untrusted public URL/);
 }
 const token=initial();token.work.issues[0].title='api_key=placeholder';
 assert.throws(()=>validateProjection(token),/private field value/);
 const invalid=initial();invalid.agents.summary.runs_7d=Infinity;
 assert.throws(()=>validateProjection(invalid),/invalid public metric/);
 const huge=initial();huge.work.issues[0].title='x'.repeat(140000);
 assert.throws(()=>validateProjection(huge),/release limit/);
 const unsafe=initial();unsafe.work.issues[0].title='/home/person/secret.txt';
 assert.throws(()=>validateProjection(unsafe),/private field value/);
});


test('public PR review event is exactly HEAD-bound, source verified and deterministic',()=>{
 const head='a'.repeat(40),old='b'.repeat(40);
 const pr={number:5,title:'PR',state:'open',head:{sha:head,repo:{full_name:'BestNathan/nession'}}};
 const review=(id,commit_id,state='APPROVED',submitted_at='2026-10-14T12:00:00Z')=>({
   id,commit_id,state,submitted_at,
   pull_request_url:'https://api.github.com/repos/BestNathan/nession/pulls/5',
   html_url:'https://github.com/BestNathan/nession/pull/5#pullrequestreview-'+id,
   body:'Private Agent prompt never for public export',
   user:{login:'sensitive-user'},
 });
 const p=validateProjection(makeProjection({...base,pulls:[pr],
   prReviews:{'5':{status:'available',items:[
     review(302,old,'APPROVED','2026-10-16T12:00:00Z'),
     review(111,head,'COMMENTED','2026-10-14T12:00:00Z'),
     review(222,head,'CHANGES_REQUESTED','2026-10-15T12:00:00Z'),
     review(222,head,'CHANGES_REQUESTED','2026-10-15T12:00:00Z'),
   ]}}
 }));
 assert.deepEqual(p.work.pulls[0].review,{status:'available',latest:{
   review_id:222,commit_sha:head,state:'changes_requested',
   submitted_at:'2026-10-15T12:00:00.000Z',
   url:'https://github.com/BestNathan/nession/pull/5#pullrequestreview-222'
 }});
 const serialized=JSON.stringify(p);
 assert.ok(!serialized.includes('sensitive-user'));
 assert.ok(!serialized.includes('Private Agent prompt'));
 assert.ok(!serialized.includes('302'));
});
test('PR reviews cannot promote old approvals, forged links, invalid IDs or dismissals to Pass',()=>{
 const head='a'.repeat(40),old='b'.repeat(40);
 const pr={number:5,title:'PR',head:{sha:head,repo:{full_name:'BestNathan/nession'}}};
 const baseReview={
   id:42,commit_id:head,state:'APPROVED',submitted_at:'2026-10-14T12:00:00Z',
   pull_request_url:'https://api.github.com/repos/BestNathan/nession/pulls/5',
   html_url:'https://github.com/BestNathan/nession/pull/5#pullrequestreview-42',
 };
 const invalid=[
   {...baseReview,commit_id:old},
   {...baseReview,html_url:'https://evil.example/pull/5'},
   {...baseReview,html_url:'https://github.com/BestNathan/nession/pull/6#pullrequestreview-42'},
   {...baseReview,id:0},{...baseReview,id:1.2},
   {...baseReview,state:'PENDING'},
   {...baseReview,pull_request_url:'https://api.github.com/repos/other/repo/pulls/5'},
   {...baseReview,submitted_at:'not-a-date'}
 ];
 const input={...base,pulls:[pr],prReviews:{'5':{status:'available',items:invalid}}};
 assert.equal(validateProjection(makeProjection(input)).work.pulls[0].review.latest,null);
 const older={...baseReview,commit_id:old};
 assert.equal(makeProjection({...base,pulls:[pr],prReviews:{'5':{status:'available',items:[older]}}}).work.pulls[0].review.latest,null);
 const dismissed=makeProjection({...base,pulls:[pr],prReviews:{'5':{status:'available',items:[{...baseReview,state:'DISMISSED'}]}}});
 assert.equal(dismissed.work.pulls[0].review.latest.state,'dismissed');
 assert.equal(makeProjection({...base,pulls:[pr],prReviews:null}).work.pulls[0].review.status,'unavailable');
 assert.equal(makeProjection({...base,pulls:[{...pr,head:{sha:head,repo:{full_name:'other/repo'}}}],prReviews:{'5':{status:'available',items:[baseReview]}}}).work.pulls[0].review.latest,null);
});
test('bounded and partial PR review windows never imply exhaustive approval',()=>{
 const head='a'.repeat(40),pr={number:5,head:{sha:head,repo:{full_name:'BestNathan/nession'}}};
 const mk=id=>({id,commit_id:head,state:'COMMENTED',submitted_at:now,
   pull_request_url:'https://api.github.com/repos/BestNathan/nession/pulls/5',
   html_url:'https://github.com/BestNathan/nession/pull/5#pullrequestreview-'+id});
 const p=validateProjection(makeProjection({...base,pulls:[pr],prReviews:{'5':{
   status:'available',items:Array.from({length:130},(_,i)=>mk(100+i))
 }}}));
 assert.equal(p.work.pulls[0].review.status,'truncated');
 assert.equal(p.work.pulls[0].review.latest.review_id,199);
 const unavailable=makeProjection({...base,pulls:[pr],prReviews:{'5':{status:'unavailable',items:[mk(1)]}}});
 assert.equal(unavailable.work.pulls[0].review.latest,null);
 assert.equal(unavailable.work.pulls[0].review.status,'unavailable');
 const injected=validateProjection(makeProjection({...base,pulls:[pr],prReviews:{'5':{status:'available',items:[mk(9)]}}}));
 injected.work.pulls[0].review.latest.secret='leak';
 assert.throws(()=>validateProjection(injected),/disallowed public field/);
 delete injected.work.pulls[0].review.latest.secret;
 injected.work.pulls[0].review.latest.commit_sha='b'.repeat(40);
 assert.throws(()=>validateProjection(injected),/invalid exact-HEAD review proof/);
 const unavailableProof=makeProjection({...base,pulls:[pr],prReviews:{'5':{status:'available',items:[mk(7)]}}});
 unavailableProof.work.pulls[0].review.status='unavailable';
 assert.throws(()=>validateProjection(unavailableProof),/unavailable review source cannot certify an event/);
});

test('source-backed per-Agent outcomes and bounded Run/Attempt details',()=>{
  const run={run_id:41750275349,attempt:1,workflow:'issue-audit',issue:2710,
    outcome:'success',provider:'claude-code',observed_at:now,duration_ms:1200};
  const outcomes={schema_version:1,coverage:'observed',unattributed:2,truncated:false,
    items:[{id:'dev-qwen-01',role:'developer',total:3,
      success:1,failure:1,cancelled:1,timed_out:0,unknown:0,
      recent:[run,{...run,attempt:2,outcome:'failure'}]}]};
  const p=validateProjection(makeProjection({...base,agent:{
    schema_version:1,kind:'agent_metrics_aggregate',generated_at:now,
    windows:{'7d':{runs:{total:5},per_agent:outcomes},
      '30d':{runs:{total:7},per_agent:outcomes}},
  }}));
  assert.equal(p.agents.outcomes['7d'].status,'available');
  assert.equal(p.agents.outcomes['7d'].unattributed,2);
  const item=p.agents.outcomes['7d'].items[0];
  assert.equal(item.total,3);
  assert.equal(item.failure,1);
  assert.equal(item.recent[0].url,'https://github.com/BestNathan/nession/actions/runs/41750275349');
  assert.equal(item.recent[1].attempt,2,'rerun attempt is retained');
  assert.equal(p.agents.outcomes['30d'].items[0].success,1);
  assert.ok(!JSON.stringify(p).includes('raw/workflows'));
  assert.ok(!Object.hasOwn(item,'model_requests'));
  assert.ok(!Object.hasOwn(item.recent[0],'prompt'));

  const invalid=(group)=>({...base,agent:{schema_version:1,kind:'agent_metrics_aggregate',
    generated_at:now,windows:{'7d':{per_agent:{...outcomes,items:[group]}}}}});
  assert.equal(makeProjection(invalid({...outcomes.items[0],total:1})).agents.outcomes['7d'].status,'unavailable');
  assert.equal(makeProjection(invalid({...outcomes.items[0],id:'../secrets'})).agents.outcomes['7d'].status,'unavailable');
  assert.equal(makeProjection(invalid({...outcomes.items[0],recent:[{...run,provider:'secret/path'}]}))
    .agents.outcomes['7d'].status,'unavailable');
  assert.equal(makeProjection(invalid({...outcomes.items[0],recent:[{...run,duration_ms:-1}]}))
    .agents.outcomes['7d'].status,'unavailable');
  assert.equal(makeProjection({...base,agent:{schema_version:1,kind:'agent_metrics_aggregate',
    generated_at:now,windows:{'7d':{per_agent:{...outcomes,truncated:true}}}}})
    .agents.outcomes['7d'].status,'truncated');
  const malicious=makeProjection({...base,agent:{schema_version:1,
    kind:'agent_metrics_aggregate',generated_at:now,
    windows:{'7d':{per_agent:{...outcomes,items:[{...outcomes.items[0],recent:[
      {...run,prompt:'private payload',url:'https://evil.com'}]}]}}}}});
  assert.ok(!JSON.stringify(malicious).includes('private payload'));
  assert.ok(!JSON.stringify(malicious).includes('evil.com'));
  malicious.agents.outcomes['7d'].items[0].recent[0].url='https://evil.com/steal';
  assert.throws(()=>validateProjection(malicious),/invalid public Agent Run|untrusted public URL/);
});

// #5312: public latest measurements must never inherit the global projection age.
test('repository v3 exposes independent SHA-bound health, not fabricated zeroes',()=>{
  const old='b'.repeat(40);
  const sample={source_sha:old,measured_at:now,run_id:23,outcome:'success',completeness:'complete',value:{lines:{rate:0.85}}};
  const repository={...base.repository,schema_version:3,health:{'rust-coverage':{sample},'web-coverage':{sample:{...sample,source_sha:main,run_id:24}},'e2e-playwright':{latest_attempt:{outcome:'cancelled',run_id:25}}}};
  const p=validateProjection(makeProjection({...base,repository}));
  assert.equal(p.repository.health['rust-coverage'].status,'stale');
  assert.equal(p.repository.health['rust-coverage'].value,0.85);
  assert.equal(p.repository.health['web-coverage'].status,'fresh');
  assert.equal(p.repository.health['e2e-playwright'].value,null);
  assert.equal(p.repository.health['e2e-playwright'].latest_outcome,'cancelled');
  assert.equal(p.repository.health['rust-test-unit'].status,'unavailable');
  assert.throws(()=>validateProjection({...p,repository:{...p.repository,health:{...p.repository.health,'rust-coverage':{...p.repository.health['rust-coverage'],status:'fresh'}}}}),/invalid public repository health/);
});

// #5357: schema 4 projects labeled mixed-revision observed aggregates, partial
// subtotals, applicability separate from age, and availability reasons.
test('repository v4 projects mixed-revision observed aggregates and independent applicability/age',()=>{
  const shaA='d'.repeat(40), shaB='b'.repeat(40), shaC='c'.repeat(40);
  const mkSlot=(sha,run_id,total,passed,failed,skipped,appState,appReason,hours,overdue)=>({
    status:sha===main?'fresh':'stale',
    availability:{state:'available',reason:'verified_sample'},
    revision:{relation:sha===main?'exact':'ancestor'},
    applicability:{state:appState,reason:appReason},
    age:{hours,expected_cadence_hours:24,overdue},
    sample:{source_sha:sha,measured_at:now,run_id,outcome:failed>0?'failure':'success',completeness:'complete',
      value:{total,passed,failed,skipped,pass_rate:passed+failed?passed/(passed+failed):null}},
    latest_attempt:{source_sha:sha,run_id,outcome:failed>0?'failure':'success'},
    discovery:'complete',
  });
  const repository={
    ...base.repository,
    schema_version:4,
    repository:{
      ...base.repository.repository,
      tests:{
        total:null,
        observed:{
          unit:{label:'latest_observed',status:'complete',measured_domains:2,expected_domains:2,mixed_revision:true,total:6355,known_subtotal:6355,passed:6355,failed:0,skipped:0,pass_rate:1,oldest_measured_at:now,newest_measured_at:now},
          integration:{label:'latest_observed',status:'partial',measured_domains:1,expected_domains:2,mixed_revision:false,total:null,known_subtotal:2132,passed:null,failed:null,skipped:null,pass_rate:null,oldest_measured_at:now,newest_measured_at:now},
          e2e:{label:'latest_observed',status:'complete',measured_domains:1,expected_domains:1,mixed_revision:false,total:560,known_subtotal:560,passed:560,failed:0,skipped:0,pass_rate:1,oldest_measured_at:now,newest_measured_at:now},
          all:{label:'latest_observed',status:'partial',measured_domains:4,expected_domains:5,mixed_revision:true,total:null,known_subtotal:9047,passed:null,failed:null,skipped:null,pass_rate:null,oldest_measured_at:now,newest_measured_at:now},
        },
      },
      execution:{unit:{pass_rate:1}},
    },
    health:{
      'rust-test-unit':mkSlot(shaA,10,4228,4228,0,0,'unchanged','inputs_unchanged',30,true),
      'web-test-unit':mkSlot(shaB,11,2127,2127,0,0,'changed','inputs_changed',4,false),
      'rust-test-integration':{status:'unavailable',availability:{state:'unavailable',reason:'rejected_or_incomplete_report'},applicability:{state:'unavailable',reason:'no_sample'},age:{hours:null,expected_cadence_hours:24,overdue:null},sample:null,latest_attempt:{outcome:'success',run_id:12},discovery:'incomplete'},
      'web-test-integration':mkSlot(shaB,13,2132,2132,0,0,'changed','inputs_changed',4,false),
      'e2e-playwright':mkSlot(shaC,14,560,560,0,0,'unknown','unknown_dependency_closure',12,false),
    },
  };
  const p=validateProjection(makeProjection({...base,repository}));
  assert.equal(p.repository.observed.unit.total,6355);
  assert.equal(p.repository.observed.unit.mixed_revision,true);
  assert.equal(p.repository.observed.unit.pass_rate,1);
  assert.equal(p.repository.observed.all.status,'partial');
  assert.equal(p.repository.observed.all.total,null);
  assert.equal(p.repository.observed.all.known_subtotal,9047);
  assert.equal(p.repository.observed.all.pass_rate,null);
  assert.equal(p.repository.health['rust-test-unit'].applicability,'unchanged');
  assert.equal(p.repository.health['rust-test-unit'].overdue,true);
  assert.equal(p.repository.health['rust-test-integration'].availability_reason,'rejected_or_incomplete_report');
  // Partial observed group cannot claim a definitive total or pass rate.
  assert.throws(()=>validateProjection({...p,repository:{...p.repository,observed:{...p.repository.observed,all:{...p.repository.observed.all,total:9047}}}}),/invalid public repository observed/);
});
