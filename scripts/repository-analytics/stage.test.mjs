import {test} from 'node:test';
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdtempSync,mkdirSync,writeFileSync,rmSync} from 'node:fs';
import {join} from 'node:path';
import {tmpdir} from 'node:os';
import {stageDailyRecords} from './stage.mjs';
import {collectRange,canonicalJson} from './snapshot.mjs';
import {collectInventory} from './fact-resolver.mjs';
import {auditStagedRunStore} from '../run-store-integrity.mjs';

test('collect to Store staging: idempotence, full preflight and immutable conflict',()=>{
 const root=mkdtempSync(join(tmpdir(),'analytics-stage-'));
 const source=join(root,'source'),store=join(root,'store'),input=join(root,'input');
 const series='inventory-history-preview-v1';
 const git=(cwd,...args)=>execFileSync('git',['-C',cwd,...args],{env:{...process.env,GIT_AUTHOR_DATE:'2024-02-27T16:00:00Z',GIT_COMMITTER_DATE:'2024-02-27T16:00:00Z'},stdio:['ignore','pipe','pipe']}).toString().trim();
 try{
  for(const dir of [source,store,input])mkdirSync(dir);
  for(const dir of [source,store]){git(dir,'init');git(dir,'config','user.name','test');git(dir,'config','user.email','test@example.invalid');}
  writeFileSync(join(source,'a.rs'),'x\n');git(source,'add','.');git(source,'commit','-m','source');
  writeFileSync(join(store,'README.md'),'store');git(store,'add','.');git(store,'commit','-m','store');
  const [record]=collectRange({cwd:source,head:git(source,'rev-parse','HEAD'),from:'2024-02-28',to:'2024-02-28',inventoryCollector:collectInventory});
  const bytes=canonicalJson(record)+'\n';
  writeFileSync(join(input,'2024-02-28.json'),bytes);
  writeFileSync(join(input,'2024-02-29.json'),'{}');
  assert.throws(()=>stageDailyRecords({input,store,series}),/record fields/);
  assert.equal(git(store,'status','--porcelain'),'');
  rmSync(join(input,'2024-02-29.json'));
  assert.deepEqual(stageDailyRecords({input,store,series}),{series,added:1,replayed:0});
  assert.equal(auditStagedRunStore(store,'metrics').checked_changes,1);
  git(store,'commit','-m','daily');
  assert.deepEqual(stageDailyRecords({input,store,series}),{series,added:0,replayed:1});
  assert.equal(git(store,'status','--porcelain'),'');
  writeFileSync(join(input,'2024-02-28.json'),'{}');
  assert.throws(()=>stageDailyRecords({input,store,series}),/record fields/);
 }finally{rmSync(root,{recursive:true,force:true});}
});
