import {test} from 'node:test';
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdtempSync,mkdirSync,writeFileSync,renameSync,rmSync} from 'node:fs';
import {join} from 'node:path';
import {tmpdir} from 'node:os';
import {parseRawChanges,parseHunks,semanticFlow} from './semantic-flow.mjs';
import {mainline,resolveDay} from './history.mjs';

test('byte-safe raw rename and zero-count hunk coordinates',()=>{
 const oid='a'.repeat(40);
 const row=Buffer.concat([Buffer.from(':100644 100644 '+oid+' '+oid+' R100\0old\tname\0'),Buffer.from([255,0])]);
 const [r]=parseRawChanges(row);
 assert.equal(r.before.path,'old\tname');assert.equal(r.after.path,null);
 assert.equal(r.after.path_base64,'/w==');
 assert.deepEqual(parseHunks(Buffer.from('@@ -0,0 +1,2 @@\n+a\n+b\n@@ -4 +5,0 @@\n-x\n')),[
  {oldStart:0,oldCount:0,newStart:0,newCount:2},{oldStart:3,oldCount:1,newStart:5,newCount:0}]);
 assert.throws(()=>parseRawChanges(Buffer.from('bad')),/truncated/);
 assert.equal(parseRawChanges(Buffer.from(':100644 100644 '+oid+' '+oid+' R050\0a\0b\0'))[0].after.path,'b');
});

test('real Git semantic churn distinguishes line kind and pure rename migration',()=>{
 const cwd=mkdtempSync(join(tmpdir(),'repo-semantic-flow-'));
 let stamp='2024-02-27T16:00:00Z';
 const git=(...args)=>execFileSync('git',args,{cwd,env:{...process.env,GIT_AUTHOR_DATE:stamp,GIT_COMMITTER_DATE:stamp},stdio:['ignore','pipe','pipe']}).toString().trim();
 const commit=()=>{git('add','-A');git('commit','-m','fixture');};
 // Injected deterministic parser for fixture syntax only. Native grammars
 // have independent golden tests in native-parser-check.mjs.
 const parse=(language,text)=>{
  if(language!=='TypeScript')return null;
  const comments=[];let offset=0;
  for(const l of text.split('\n')){const i=l.indexOf('//');if(i>=0)comments.push({start:offset+i,end:offset+l.length});offset+=l.length+1;}
  return {comments,tests:[],purposeSupported:true};
 };
 try{
  git('init','-b','main');git('config','user.name','fixture');git('config','user.email','fixture@example.invalid');
  mkdirSync(join(cwd,'web/src'),{recursive:true});
  writeFileSync(join(cwd,'web/src/a.ts'),'const x = 1;\n// old\n');commit();
  stamp='2024-02-28T16:00:00Z';
  writeFileSync(join(cwd,'web/src/a.ts'),'const x = 1;\n// new\nconst y = 2;\n');commit();
  renameSync(join(cwd,'web/src/a.ts'),join(cwd,'web/src/a.test.ts'));commit();
  const day=resolveDay(mainline(cwd,git('rev-parse','HEAD')),'2024-02-29',Date.parse('2024-03-02T00:00:00Z'));
  const flow=semanticFlow(cwd,day,parse);
  assert.equal(flow.additions.code,1);assert.equal(flow.additions.comment_only,1);
  assert.equal(flow.deletions.code,0);assert.equal(flow.deletions.comment_only,1);
  assert.equal(flow.reclassified_lines,3);
  assert.equal(flow.nontext_changes,0);
  assert.equal(flow.groups.find(g=>g.purpose==='product').additions.physical,2);
 }finally{rmSync(cwd,{recursive:true,force:true});}
});
