// Read-only independent LOC comparison and real-revision benchmark.
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {mkdtempSync,readFileSync,writeFileSync,rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join,resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {performance} from 'node:perf_hooks';
import {collectInventory,visitTextBlobs} from './inventory.mjs';
import {collectSemantic} from './semantic-collector.mjs';
import {classifyPath,partitionLines,summarizeLines} from './semantic.mjs';
import {loadParsers,PARSER_VERSIONS} from './tree-parser.mjs';
import {canonicalJson,payloadDigest,collectRange} from './snapshot.mjs';
import {semanticFlow} from './semantic-flow.mjs';
import {closedDays} from './reconcile.mjs';

const extensions={Rust:'.rs',TypeScript:'.ts',TSX:'.tsx',JavaScript:'.js',JSX:'.jsx',Shell:'.sh'};
const hash=bytes=>createHash('sha256').update(bytes).digest('hex');
function invoke(cmd,args,cwd){
 return execFileSync(cmd,args,{cwd,encoding:'utf8',timeout:60000,maxBuffer:8*1024*1024,stdio:['ignore','pipe','pipe'],env:{PATH:process.env.PATH??'',HOME:cwd,TMPDIR:cwd,LANG:'C.UTF-8'}});
}
function timed(fn){const start=performance.now(),value=fn();return {value,ms:Math.round(performance.now()-start),peak_rss_kib:process.resourceUsage().maxRSS};}
const measurement=({ms,peak_rss_kib})=>({ms,peak_rss_kib});
export function chooseSample(files,perLanguage=5){
 if(!Number.isSafeInteger(perLanguage)||perLanguage<1||perLanguage>20)throw Error('invalid sample size');
 const byLanguage=new Map();
 for(const file of files){
  if(file.kind!=='text'||file.path===null||file.size===0||file.size>128*1024)continue;
  const language=classifyPath(file.path).language;
  if(!Object.hasOwn(extensions,language))continue;
  if(!byLanguage.has(language))byLanguage.set(language,[]);
  byLanguage.get(language).push(file);
 }
 const out=[];
 for(const language of Object.keys(extensions)){
  const rows=(byLanguage.get(language)??[]).sort((a,b)=>a.oid<b.oid?-1:a.oid>b.oid?1:a.path_base64<b.path_base64?-1:a.path_base64>b.path_base64?1:0);
  const seen=new Set();
  for(const file of rows){if(seen.has(file.oid))continue;seen.add(file.oid);out.push({file,language});if(seen.size>=perLanguage)break;}
 }
 return out;
}
export function compareCounts(canonical,external){
 if(external===null)return {status:'unresolved',reason:'independent_tool_did_not_report_file',difference:null};
 const difference=Object.fromEntries(['code','comment_only','blank'].map(k=>[k,external[k]-canonical[k]]));
 if(canonical.unknown)return {status:'unresolved',reason:'canonical_parser_coverage_incomplete',difference};
 return {status:Object.values(difference).every(v=>v===0)?'match':'unresolved',reason:Object.values(difference).every(v=>v===0)?null:'line_kind_count_difference_requires_review',difference};
}
export function verifyReal({cwd,head,parserDir,scc,cloc}){
 const parse=loadParsers(parserDir),invCache=new Map(),semCache=new Map();
 const cold=timed(()=>collectInventory(cwd,head,{cache:invCache}));
 const semanticCold=timed(()=>collectSemantic(cwd,cold.value,parse,semCache));
 const hot=timed(()=>collectInventory(cwd,head,{cache:invCache}));
 const semanticHot=timed(()=>collectSemantic(cwd,hot.value,parse,semCache));
 const digest=payloadDigest({inventory:cold.value,semantic:semanticCold.value});
 if(digest!==payloadDigest({inventory:hot.value,semantic:semanticHot.value}))throw Error('cold/hot digest mismatch');
 const samples=chooseSample(cold.value.files),scratch=mkdtempSync(join(tmpdir(),'nession-loc-comparison-'));
 const rows=[];
 try{
  const map=new Map(samples.map(s=>[s.file.path_base64,s]));
  visitTextBlobs(cwd,samples.map(s=>s.file),(file,text)=>{
   const {language}=map.get(file.path_base64);
   const name='sample-'+String(rows.length).padStart(3,'0')+extensions[language];
   const path=join(scratch,name);
   writeFileSync(path,text,{encoding:'utf8',flag:'wx'});
   // Only isolated, synthetic names and raw blob bytes enter external tools.
   const canonical=summarizeLines(partitionLines(text,classifyPath(file.path,text),parse(language,text)));
   const c=JSON.parse(invoke(cloc,['--json','--by-file','--skip-uniqueness',path],scratch));
   const cr=Object.entries(c).find(([key])=>key===path||key===name)?.[1];
   const cv=cr?{code:cr.code,comment_only:cr.comment,blank:cr.blank}:null;
   const s=JSON.parse(invoke(scc,['--by-file','--format','json','--no-ignore','--no-gitignore','--no-cocomo',path],scratch));
   const sr=Array.isArray(s)?s.flatMap(v=>v.Files??[])[0]:null;
   const sv=sr?{code:sr.Code,comment_only:sr.Comment,blank:sr.Blank}:null;
   for(const v of [cv,sv])if(v&&Object.values(v).some(n=>!Number.isSafeInteger(n)||n<0))throw Error('invalid independent tool counters');
   rows.push({path:file.path,oid:file.oid,language,canonical,cloc:cv,scc:sv,cloc_comparison:compareCounts(canonical,cv),scc_comparison:compareCounts(canonical,sv)});
  });
  if(rows.length!==samples.length)throw Error('sample was silently omitted');
  const [from,,to]=closedDays(Date.now(),3);
  const dailyOptions={cwd,head,inventoryCollector:collectInventory,semanticCollector:(cwd,inv,cache)=>collectSemantic(cwd,inv,parse,cache),semanticIdentity:PARSER_VERSIONS,semanticFlowCollector:(cwd,day,cache)=>semanticFlow(cwd,day,parse,cache)};
  const single=timed(()=>collectRange({...dailyOptions,from:to,to}));
  const backfill=timed(()=>collectRange({...dailyOptions,from,to}));
  if(single.value[0].sha256!==backfill.value.at(-1).sha256)throw Error('single-day/backfill digest mismatch');
  const ruleCounts=new Map();
  visitTextBlobs(cwd,cold.value.files,(file,text)=>{const c=classifyPath(file.path,text);const k=c.rule;ruleCounts.set(k,(ruleCounts.get(k)??0)+1);});
  return {schema_version:1,source:head,tree:cold.value.tree,tools:{node:process.version,parsers:PARSER_VERSIONS,cloc:{version:invoke(cloc,['--version'],scratch).trim(),sha256:hash(readFileSync(cloc))},scc:{version:invoke(scc,['--version'],scratch).trim(),sha256:hash(readFileSync(scc))}},inventory:cold.value.totals,semantic:semanticCold.value.total,diagnostics:semanticCold.value.diagnostics,rule_hits:Object.fromEntries([...ruleCounts].sort()),cold_hot_digest:digest,
   benchmark:{cold_inventory:measurement(cold),hot_inventory:measurement(hot),cold_semantic:measurement(semanticCold),hot_semantic:measurement(semanticHot),one_day:measurement(single),three_day_backfill:measurement(backfill),unique_blob_facts:invCache.size,semantic_cache_entries:semCache.size},
   daily_digests:backfill.value.map(r=>({date:r.payload.date,sha256:r.sha256})),
   independent_sample:{count:rows.length,unresolved:rows.filter(r=>r.cloc_comparison.status!=='match'||r.scc_comparison.status!=='match').length,rows}};
 }finally{rmSync(scratch,{recursive:true,force:true});}
}
if(process.argv[1]&&resolve(process.argv[1])===fileURLToPath(import.meta.url)){
 try{
  const [cwd,head,parserDir,scc,cloc,out]=process.argv.slice(2);
  if(!out||process.argv.length!==8)throw Error('usage: verify-real.mjs REPO SHA PARSER_DIR SCC CLOC NEW_REPORT');
  const report=verifyReal({cwd:resolve(cwd),head,parserDir:resolve(parserDir),scc:resolve(scc),cloc:resolve(cloc)});
  writeFileSync(resolve(out),canonicalJson(report)+'\n',{flag:'wx',mode:0o600});
  console.log(JSON.stringify({source:report.source,samples:report.independent_sample.count,unresolved:report.independent_sample.unresolved,benchmark:report.benchmark}));
 }catch(error){console.error('Real repository analytics verification failed: '+error.message);process.exitCode=1;}
}
