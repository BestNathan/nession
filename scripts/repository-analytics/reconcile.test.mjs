import {test} from 'node:test';
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdtempSync,mkdirSync,writeFileSync,readdirSync,rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {closedDays,planMissingDays,prepareMissing} from './reconcile.mjs';
import {stageDailyRecords} from './stage.mjs';
import {auditStagedRunStore} from '../run-store-integrity.mjs';

test('closed days and bounded gap repair use the UTC+8 cutoff',()=>{
 const now=Date.parse('2026-12-02T16:00:00Z');
 assert.deepEqual(closedDays(now,3),['2026-11-30','2026-12-01','2026-12-02']);
 assert.deepEqual(closedDays(now-1,2),['2026-11-30','2026-12-01']);
 assert.deepEqual(planMissingDays({now,present:new Set(['2026-12-01']),lookback:4,limit:2}),['2026-11-29','2026-12-02']);
 assert.deepEqual(planMissingDays({now,present:new Set(closedDays(now,3)),lookback:3}),[]);
});

test('pinned Store gap repair validates records and stages only missing days',()=>{
 const root=mkdtempSync(join(tmpdir(),'repo-analytics-reconcile-'));
 const cwd=join(root,'source'),store=join(root,'store');
 const now=Date.parse('2024-03-02T16:00:00Z');
 const git=(dir,...args)=>execFileSync('git',['-C',dir,...args],{env:{...process.env,GIT_AUTHOR_DATE:'2024-02-27T16:00:00Z',GIT_COMMITTER_DATE:'2024-02-27T16:00:00Z'},stdio:['ignore','pipe','pipe']}).toString().trim();
 try{
  for(const dir of [cwd,store]){mkdirSync(dir);git(dir,'init');git(dir,'config','user.name','fixture');git(dir,'config','user.email','fixture@example.invalid');}
  writeFileSync(join(cwd,'a.rs'),'x\n');git(cwd,'add','.');git(cwd,'commit','-m','root');
  writeFileSync(join(store,'agent-metrics.json'),'{}\n');git(store,'add','.');git(store,'commit','-m','store');
  const head=git(cwd,'rev-parse','HEAD'),initial=git(store,'rev-parse','HEAD');
  const first=prepareMissing({cwd,head,store,storeSha:initial,out:join(root,'first'),now,lookback:4,limit:2});
  assert.deepEqual(first.dates,['2024-02-28','2024-03-02']);
  assert.equal(first.remaining,2);
  stageDailyRecords({input:join(root,'first'),store,series:first.series});
  assert.equal(auditStagedRunStore(store,'metrics').checked_changes,2);git(store,'commit','-m','first');
  const second=prepareMissing({cwd,head,store,storeSha:git(store,'rev-parse','HEAD'),out:join(root,'second'),now,lookback:4,limit:2});
  assert.deepEqual(second.dates,['2024-02-29','2024-03-01']);
  stageDailyRecords({input:join(root,'second'),store,series:second.series});
  git(store,'commit','-m','second');
  const third=prepareMissing({cwd,head,store,storeSha:git(store,'rev-parse','HEAD'),out:join(root,'third'),now,lookback:4,limit:2});
  assert.equal(third.prepared,0);assert.deepEqual(readdirSync(join(root,'third')),[]);
  assert.equal(git(store,'show','HEAD:agent-metrics.json'),'{}');
  assert.equal(git(store,'status','--porcelain'),'');
 }finally{rmSync(root,{recursive:true,force:true});}
});
