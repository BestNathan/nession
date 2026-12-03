import {execFileSync} from 'node:child_process';
import {TextDecoder} from 'node:util';
import {classifyBlob} from './inventory.mjs';
import {classifyPath,partitionLines} from './semantic.mjs';

const SHA=/^[0-9a-f]{40}$/;
const decoder=new TextDecoder('utf-8',{fatal:true,ignoreBOM:true});
const KEYS=['physical','code','comment_only','blank','unknown','inline_comment'];
const DIMENSIONS=['language','content_kind','origin','module','purpose'];
const counts=()=>Object.fromEntries(KEYS.map(k=>[k,0]));
const compare=(a,b)=>a<b?-1:a>b?1:0;
function git(cwd,args){
 return execFileSync('git',args,{cwd,maxBuffer:64*1024*1024,timeout:120000,env:{...process.env,GIT_NO_REPLACE_OBJECTS:'1',GIT_OPTIONAL_LOCKS:'0'},stdio:['ignore','pipe','pipe']});
}
function fields(bytes){
 const rows=[];let start=0;
 for(let i=0;i<bytes.length;i++)if(bytes[i]===0){rows.push(bytes.subarray(start,i));start=i+1;}
 if(start!==bytes.length)throw Error('truncated raw Git diff');
 return rows;
}
function decodePath(bytes){try{return decoder.decode(bytes);}catch{return null;}}
export function parseRawChanges(bytes){
 const rows=fields(bytes),out=[];
 for(let i=0;i<rows.length;){
  const header=/^:(000000|100644|100755|120000|160000) (000000|100644|100755|120000|160000) ([0-9a-f]{40}) ([0-9a-f]{40}) ([ADMT]|R[0-9]{1,3})$/.exec(rows[i++].toString('ascii'));
  if(!header||i>=rows.length)throw Error('invalid raw Git change');
  const [,beforeMode,afterMode,beforeOid,afterOid,status]=header;
  if(status.startsWith('R')&&Number(status.slice(1))>100)throw Error('invalid rename similarity');
  const beforePath=rows[i++],afterPath=status.startsWith('R')?rows[i++]:beforePath;
  if(!beforePath.length||!afterPath?.length)throw Error('missing raw Git path');
  function side(mode,oid,path){
   if(mode==='000000'){if(!/^0+$/.test(oid))throw Error('invalid absent Git side');return null;}
   if(/^0+$/.test(oid))throw Error('invalid blob identity');
   return {mode,oid,path:decodePath(path),path_base64:path.toString('base64')};
  }
  out.push({before:side(beforeMode,beforeOid,beforePath),after:side(afterMode,afterOid,afterPath)});
 }
 return out;
}
export function parseHunks(patch){
 const out=[];
 for(const line of patch.toString('utf8').split('\n')){
  if(!line.startsWith('@@ '))continue;
  const m=/^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(?: .*)?$/.exec(line);
  if(!m)throw Error('invalid Git hunk header');
  const [oldLine,oldCount,newLine,newCount]=[Number(m[1]),Number(m[2]??1),Number(m[3]),Number(m[4]??1)];
  if(![oldLine,oldCount,newLine,newCount].every(Number.isSafeInteger))throw Error('unsafe Git hunk counter');
  out.push({oldStart:oldCount?oldLine-1:oldLine,oldCount,newStart:newCount?newLine-1:newLine,newCount});
 }
 return out;
}
function bump(bucket,line){
 bucket.physical++;bucket[line.kind]++;
 if(line.inline_comment)bucket.inline_comment++;
}
function dim(fact,line){return {...Object.fromEntries(DIMENSIONS.slice(0,4).map(k=>[k,fact.classification[k]])),purpose:line.purpose};}
function key(value){return JSON.stringify(DIMENSIONS.map(k=>value[k]));}
function unchanged(oldFact,newFact,a,b,length,migrate){
 for(let i=0;i<length;i++){
  const oldLine=oldFact.lines[a+i],newLine=newFact.lines[b+i];
  if(!oldLine||!newLine)throw Error('unaligned unchanged line');
  if(key(dim(oldFact,oldLine))!==key(dim(newFact,newLine))||oldLine.kind!==newLine.kind||oldLine.inline_comment!==newLine.inline_comment)migrate(oldFact,oldLine,newFact,newLine);
 }
}
export function accountChange(before,after,hunks,change,migrate){
 if(!before||!after){
  if(before)for(const l of before.lines)change('deletions',before,l);
  if(after)for(const l of after.lines)change('additions',after,l);
  return;
 }
 let old=0,next=0;
 for(const h of hunks){
  if(h.oldStart<old||h.newStart<next||h.oldStart-old!==h.newStart-next||h.oldStart+h.oldCount>before.lines.length||h.newStart+h.newCount>after.lines.length)throw Error('hunk does not align with physical line maps');
  unchanged(before,after,old,next,h.oldStart-old,migrate);
  for(const l of before.lines.slice(h.oldStart,h.oldStart+h.oldCount))change('deletions',before,l);
  for(const l of after.lines.slice(h.newStart,h.newStart+h.newCount))change('additions',after,l);
  old=h.oldStart+h.oldCount;next=h.newStart+h.newCount;
 }
 const tail=before.lines.length-old;
 if(tail!==after.lines.length-next)throw Error('unreconciled Git hunk tail');
 unchanged(before,after,old,next,tail,migrate);
}
export function semanticFlow(cwd,resolution,parse,cache=new Map()){
 if(resolution.status!=='complete')return null;
 const total={additions:counts(),deletions:counts()},groups=new Map();
 let nontext_changes=0,reclassified_lines=0;
 function change(direction,fact,line){
  const d=dim(fact,line),k=key(d);
  if(!groups.has(k))groups.set(k,{...d,additions:counts(),deletions:counts()});
  bump(total[direction],line);bump(groups.get(k)[direction],line);
 }
 function fact(side){
  if(!side||!['100644','100755'].includes(side.mode))return null;
  const k=JSON.stringify([side.oid,side.path_base64]);
  if(cache.has(k))return cache.get(k);
  if(!SHA.test(side.oid))throw Error('invalid semantic flow blob');
  const bytes=git(cwd,['cat-file','blob',side.oid]),inventory=classifyBlob(bytes);
  let f=null;
  if(inventory.kind==='text'){
   const text=decoder.decode(bytes),classification=classifyPath(side.path,text);
   const parsed=parse(classification.language,text),lines=partitionLines(text,classification,parsed);
   if(lines.length!==inventory.lines.physical)throw Error('semantic flow inventory mismatch');
   f={classification,lines};
  }
  // Bound retained line maps; large blobs are never cached.
  if(f===null||f.lines.length<=2000){
   if(cache.size>=256)cache.delete(cache.keys().next().value);
   cache.set(k,f);
  }
  return f;
 }
 for(const edge of resolution.edges){
  if(!SHA.test(edge.sha)||(edge.parent!==null&&!SHA.test(edge.parent)))throw Error('invalid semantic edge');
  const actual=git(cwd,['show','-s','--format=%P',edge.sha]).toString().trim().split(' ')[0]||null;
  if(actual!==edge.parent)throw Error('semantic edge not first parent');
  const args=['diff-tree','-r','--raw','-z','--no-commit-id','--no-abbrev','--no-ext-diff','--no-textconv','--diff-algorithm=myers','--no-indent-heuristic','-M50%','-l0'];
  const raw=git(cwd,edge.parent?[...args,edge.parent,edge.sha]:[...args,'--root',edge.sha]);
  for(const row of parseRawChanges(raw)){
   const before=fact(row.before),after=fact(row.after);
   if((row.before&&!before)||(row.after&&!after))nontext_changes++;
   if(!before&&!after)continue;
   let hunks=[];
   if(before&&after&&row.before.oid!==row.after.oid){
    hunks=parseHunks(git(cwd,['diff','--no-color','--no-ext-diff','--no-textconv','--text','--diff-algorithm=myers','--no-indent-heuristic','--unified=0','--inter-hunk-context=0',row.before.oid,row.after.oid]));
    if(!hunks.length)throw Error('different text blobs produced no semantic hunks');
   }
   accountChange(before,after,hunks,change,()=>{reclassified_lines++;});
  }
 }
 const ordered=[...groups.entries()].sort(([a],[b])=>compare(a,b)).map(([,v])=>v);
 for(const direction of ['additions','deletions']){
  const n=total[direction];
  if(n.physical!==n.code+n.comment_only+n.blank+n.unknown||KEYS.some(k=>ordered.reduce((sum,g)=>sum+g[direction][k],0)!==n[k]))throw Error('semantic flow totals mismatch');
 }
 return {semantics:'git-first-parent-semantic-line-map-v1',...total,groups:ordered,nontext_changes,reclassified_lines};
}
