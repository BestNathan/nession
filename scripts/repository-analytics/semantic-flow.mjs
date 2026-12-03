import {execFileSync} from 'node:child_process';
import {TextDecoder} from 'node:util';
import {createFactResolver} from './fact-resolver.mjs';
import {mapSyntaxStore} from './fact-store.mjs';
import {lineHasInlineComment,lineKindName,linePurpose} from './line-map.mjs';
import {recordGitCall} from './git-stats.mjs';

const SHA=/^[0-9a-f]{40}$/;
const decoder=new TextDecoder('utf-8',{fatal:true,ignoreBOM:true});
const KEYS=['physical','code','comment_only','blank','unknown','inline_comment'];
const DIMENSIONS=['language','content_kind','origin','module','purpose'];
const counts=()=>Object.fromEntries(KEYS.map(k=>[k,0]));
const compare=(a,b)=>a<b?-1:a>b?1:0;
function git(cwd,args){
 return recordGitCall(execFileSync('git',args,{cwd,maxBuffer:64*1024*1024,timeout:120000,env:{...process.env,GIT_NO_REPLACE_OBJECTS:'1',GIT_OPTIONAL_LOCKS:'0'},stdio:['ignore','pipe','pipe']}));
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
function baseOf(fact){return DIMENSIONS.slice(0,4).map(k=>fact.classification[k]).join('\u0001')+'\u0001';}
function dimKey(fact,byte){return baseOf(fact)+linePurpose(fact.classification,byte);}
function bump(bucket,fact,byte,n){
 bucket.physical+=n;bucket[lineKindName(byte)]+=n;
 if(lineHasInlineComment(byte))bucket.inline_comment+=n;
}
function changeRange(direction,fact,start,end,change){
 if(start<0||end<start||end>fact.lineMap.length)throw Error('invalid flow range');
 let i=start;
 while(i<end){
  const byte=fact.lineMap[i];
  let j=i+1;
  while(j<end&&fact.lineMap[j]===byte)j++;
  change(direction,fact,byte,j-i);
  i=j;
 }
}
function unchanged(oldFact,newFact,a,b,length,migrate){
 if(a<0||b<0||a+length>oldFact.lineMap.length||b+length>newFact.lineMap.length)throw Error('unaligned unchanged line');
 for(let i=0;i<length;i++){
  const oldByte=oldFact.lineMap[a+i],newByte=newFact.lineMap[b+i];
  if(dimKey(oldFact,oldByte)!==dimKey(newFact,newByte)||lineKindName(oldByte)!==lineKindName(newByte)||lineHasInlineComment(oldByte)!==lineHasInlineComment(newByte))migrate();
 }
}
export function accountChange(before,after,hunks,change,migrate){
 if(!before||!after){
  if(before)changeRange('deletions',before,0,before.lineMap.length,change);
  if(after)changeRange('additions',after,0,after.lineMap.length,change);
  return;
 }
 let old=0,next=0;
 for(const h of hunks){
  if(h.oldStart<old||h.newStart<next||h.oldStart-old!==h.newStart-next||h.oldStart+h.oldCount>before.lineMap.length||h.newStart+h.newCount>after.lineMap.length)throw Error('hunk does not align with physical line maps');
  unchanged(before,after,old,next,h.oldStart-old,migrate);
  changeRange('deletions',before,h.oldStart,h.oldStart+h.oldCount,change);
  changeRange('additions',after,h.newStart,h.newStart+h.newCount,change);
  old=h.oldStart+h.oldCount;next=h.newStart+h.newCount;
 }
 const tail=before.lineMap.length-old;
 if(tail!==after.lineMap.length-next)throw Error('unreconciled Git hunk tail');
 unchanged(before,after,old,next,tail,migrate);
}
export function semanticFlow(cwd,resolution,analyzer,cache=new Map(),{store=null,resolver=null}={}){
 if(resolution.status!=='complete')return null;
 if(!resolver)resolver=createFactResolver({cwd,store:store??mapSyntaxStore(cache),analyzer});
 const facts=resolver.flowFacts.bind(resolver);
 const total={additions:counts(),deletions:counts()},groups=new Map();
 let nontext_changes=0,reclassified_lines=0;
 function change(direction,fact,byte,n){
  const d={...Object.fromEntries(DIMENSIONS.slice(0,4).map(k=>[k,fact.classification[k]])),purpose:linePurpose(fact.classification,byte)};
  const k=DIMENSIONS.map(k=>d[k]).join('\u0001');
  if(!groups.has(k))groups.set(k,{...d,additions:counts(),deletions:counts()});
  bump(total[direction],fact,byte,n);bump(groups.get(k)[direction],fact,byte,n);
 }
 for(const edge of resolution.edges){
  if(!SHA.test(edge.sha)||(edge.parent!==null&&!SHA.test(edge.parent)))throw Error('invalid semantic edge');
  const actual=git(cwd,['show','-s','--format=%P',edge.sha]).toString().trim().split(' ')[0]||null;
  if(actual!==edge.parent)throw Error('semantic edge not first parent');
  const args=['diff-tree','-r','--raw','-z','--no-commit-id','--no-abbrev','--no-ext-diff','--no-textconv','--diff-algorithm=myers','--no-indent-heuristic','-M50%','-l0'];
  const raw=git(cwd,edge.parent?[...args,edge.parent,edge.sha]:[...args,'--root',edge.sha]);
  const rows=parseRawChanges(raw);
  const sides=[];
  for(const row of rows)for(const side of [row.before,row.after])if(side&&['100644','100755'].includes(side.mode))sides.push(side);
  const resolved=facts(sides);
  for(const row of rows){
   let before=row.before?resolved.get(row.before.oid+'|'+row.before.path_base64)??null:null;
   let after=row.after?resolved.get(row.after.oid+'|'+row.after.path_base64)??null:null;
   if((row.before&&(!before||!before.lineMap))||(row.after&&(!after||!after.lineMap)))nontext_changes++;
   if(!before?.lineMap&&!after?.lineMap)continue;
   if(!before||!before.lineMap)before=null;
   if(!after||!after.lineMap)after=null;
   let hunks=[];
   if(before&&after&&row.before.oid!==row.after.oid){
    hunks=parseHunks(git(cwd,['diff','--no-color','--no-ext-diff','--no-textconv','--text','--diff-algorithm=myers','--no-indent-heuristic','--unified=0','--inter-hunk-context=0',row.before.oid,row.after.oid]));
    if(!hunks.length)throw Error('different text blobs produced no semantic hunks');
   }
   accountChange(before,after,hunks,change,()=>{reclassified_lines++;});
  }
 }
 const ordered=[...groups.values()].sort((a,b)=>compare(a.language,b.language)||compare(a.content_kind,b.content_kind)||compare(a.origin,b.origin)||compare(a.module,b.module)||compare(a.purpose,b.purpose));
 for(const direction of ['additions','deletions']){
  const n=total[direction];
  if(n.physical!==n.code+n.comment_only+n.blank+n.unknown||KEYS.some(k=>ordered.reduce((sum,g)=>sum+g[direction][k],0)!==n[k]))throw Error('semantic flow totals mismatch');
 }
 return {semantics:'git-first-parent-semantic-line-map-v1',...total,groups:ordered,nontext_changes,reclassified_lines};
}
