// Read-only independent LOC comparison at a fixed source SHA and fixed closed
// date range. Timing and process-tree RSS belong to the isolated benchmark;
// this report owns per-file cloc/scc reconciliation, rule hits and daily
// canonical digests.
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {mkdtempSync,readFileSync,writeFileSync,rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join,resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {visitTextBlobs} from './inventory.mjs';
import {classifyPath,partitionLines,summarizeLines} from './semantic.mjs';
import {loadParsers,PARSER_VERSIONS} from './tree-parser.mjs';
import {canonicalJson,payloadDigest,collectRange} from './snapshot.mjs';
import {createAnalyticsPipeline} from './pipeline.mjs';

const extensions={Rust:'.rs',TypeScript:'.ts',TSX:'.tsx',JavaScript:'.js',JSX:'.jsx',Shell:'.sh'};
const hash=bytes=>createHash('sha256').update(bytes).digest('hex');
function invoke(cmd,args,cwd){
 return execFileSync(cmd,args,{cwd,encoding:'utf8',timeout:60000,maxBuffer:8*1024*1024,stdio:['ignore','pipe','pipe'],env:{PATH:process.env.PATH??'',HOME:cwd,TMPDIR:cwd,LANG:'C.UTF-8'}});
}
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
  const rows=(byLanguage.get(language)??[]).sort((a,b)=>a.oid<b.oid?-1:a.oid>b.oid?1:a.path<b.path?-1:a.path>b.path?1:0);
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
// Count `#`-prefixed lines strictly inside tree-sitter-bash `heredoc_body`
// spans. Line-based external counters (`scc`, `cloc`) do not parse Shell
// heredocs as string literals and miscount these lines as comments.
export function countHeredocHashLines(text, heredocs = []) {
 if (!Array.isArray(heredocs) || !heredocs.length || typeof text !== 'string' || !text.length) return 0;
 let count = 0, start = 0;
 while (start < text.length) {
  const nl = text.indexOf('\n', start);
  const end = nl === -1 ? text.length : nl;
  let pos = start;
  while (pos < end && (text[pos] === ' ' || text[pos] === '\t' || text[pos] === '\r')) pos++;
  if (pos < end && text[pos] === '#') {
   if (heredocs.some(h => h && pos >= h.start && pos < h.end)) count++;
  }
  if (nl === -1) break;
  start = nl + 1;
 }
 return count;
}
// A difference is only explained by a documented tool convention, never by
// tolerating an arbitrary one-line drift.
// 1. cloc 2.02+ counts the Shell shebang as code while canonical (tree-sitter)
//    and scc treat it as a comment (+1 code, -1 comment_only).
// 2. Both scc and cloc are line-based scanners that classify `#`-prefixed lines
//    inside Shell `heredoc_body` AST nodes as comments (-H code, +H comment_only),
//    while canonical tree-sitter-bash accurately classifies them as code.
export function explainComparison(comparison,{language,shebang,heredocHashLines=0},tool){
 if(comparison.status==='match')return {status:'match',reason:null};
 if(language==='Shell'){
  const d=comparison.difference;
  const h=Number.isSafeInteger(heredocHashLines)&&heredocHashLines>0?heredocHashLines:0;
  const s=shebang?1:0;
  if(tool==='scc'&&h>0&&d&&d.code===-h&&d.comment_only===h&&d.blank===0){
   return {status:'explained',reason:'scc_counts_shell_heredoc_hash_as_comment',difference:d};
  }
  if(tool==='cloc'&&(s>0||h>0)&&d&&d.code===s-h&&d.comment_only===h-s&&d.blank===0){
   const reason=h===0?'cloc_counts_shell_shebang_as_code':s===0?'cloc_counts_shell_heredoc_hash_as_comment':'cloc_shell_shebang_and_heredoc_hash_convention';
   return {status:'explained',reason,difference:d};
  }
 }
 return {status:'unresolved',reason:comparison.reason,difference:comparison.difference};
}
export function verifyReal({cwd,head,parserDir,from,to,scc,cloc}){
 const parse=loadParsers(parserDir);
 const pipeline=createAnalyticsPipeline({cwd,parserDir});
 try{
  const inventory=pipeline.inventoryCollector(cwd,head);
  const rows=pipeline.resolver.resolveRows(inventory);
  const semantic=pipeline.semanticCollector(cwd,inventory);
  const samples=chooseSample(inventory.files),scratch=mkdtempSync(join(tmpdir(),'nession-loc-comparison-'));
  const sampleRows=[],differences=[];
  try{
   const map=new Map(samples.map(s=>[s.file.path_base64,s]));
   visitTextBlobs(cwd,samples.map(s=>s.file),(file,text)=>{
    const {language}=map.get(file.path_base64);
    const name='sample-'+String(sampleRows.length).padStart(3,'0')+extensions[language];
    const path=join(scratch,name);
    writeFileSync(path,text,{encoding:'utf8',flag:'wx'});
    // Only isolated, synthetic names and raw blob bytes enter external tools.
    const parsed=parse(language,text);
    const canonical=summarizeLines(partitionLines(text,classifyPath(file.path,text),parsed));
    const c=JSON.parse(invoke(cloc,['--json','--by-file','--skip-uniqueness',path],scratch));
    const cr=Object.entries(c).find(([key])=>key===path||key===name)?.[1];
    const cv=cr?{code:cr.code,comment_only:cr.comment,blank:cr.blank}:null;
    const s=JSON.parse(invoke(scc,['--by-file','--format','json','--no-ignore','--no-gitignore','--no-cocomo',path],scratch));
    const sr=Array.isArray(s)?s.flatMap(v=>v.Files??[])[0]:null;
    const sv=sr?{code:sr.Code,comment_only:sr.Comment,blank:sr.Blank}:null;
    for(const v of [cv,sv])if(v&&Object.values(v).some(n=>!Number.isSafeInteger(n)||n<0))throw Error('invalid independent tool counters');
    const context={language,shebang:text.startsWith('#!'),heredocHashLines:language==='Shell'?countHeredocHashLines(text,parsed?.heredocs):0};
    const clocComparison=explainComparison(compareCounts(canonical,cv),context,'cloc');
    const sccComparison=explainComparison(compareCounts(canonical,sv),context,'scc');
    const row={path:file.path,oid:file.oid,language,canonical,cloc:cv,scc:sv,cloc_comparison:clocComparison,scc_comparison:sccComparison};
    sampleRows.push(row);
    for(const [tool,comparison,external] of [['cloc',clocComparison,cv],['scc',sccComparison,sv]]){
     if(comparison.status==='match')continue;
     differences.push({path:file.path,oid:file.oid,language,tool,canonical,external,difference:comparison.difference??null,status:comparison.status,reason:comparison.reason});
    }
   });
   if(sampleRows.length!==samples.length)throw Error('sample was silently omitted');
   const records=collectRange({cwd,head,from,to,
    inventoryCollector:pipeline.inventoryCollector,semanticCollector:pipeline.semanticCollector,
    semanticIdentity:pipeline.semanticIdentity,semanticFlowCollector:pipeline.semanticFlowCollector,
    stockEngine:pipeline.stockEngine});
   const ruleHits=new Map();
   for(const row of rows){if(row.file.kind!=='text')continue;const rule=row.classification.rule;ruleHits.set(rule,(ruleHits.get(rule)??0)+1);}
   return {schema_version:2,source:head,tree:inventory.tree,tools:{node:process.version,parsers:PARSER_VERSIONS,semantic:pipeline.semanticIdentity?.semantic??null,cloc:{version:invoke(cloc,['--version'],scratch).trim(),sha256:hash(readFileSync(cloc))},scc:{version:invoke(scc,['--version'],scratch).trim(),sha256:hash(readFileSync(scc))}},inventory:inventory.totals,semantic:semantic.total,diagnostics:semantic.diagnostics,rule_hits:Object.fromEntries([...ruleHits].sort()),digest:payloadDigest({inventory,semantic}),
    daily_digests:records.map(r=>({date:r.payload.date,sha256:r.sha256})),
    independent_sample:{count:sampleRows.length,matched:sampleRows.filter(r=>r.cloc_comparison.status==='match'&&r.scc_comparison.status==='match').length,explained:sampleRows.filter(r=>r.cloc_comparison.status==='explained'||r.scc_comparison.status==='explained').length,unresolved:sampleRows.filter(r=>r.cloc_comparison.status==='unresolved'||r.scc_comparison.status==='unresolved').length,differences,rows:sampleRows}};
  }finally{rmSync(scratch,{recursive:true,force:true});}
 }finally{pipeline.close();}
}
if(process.argv[1]&&resolve(process.argv[1])===fileURLToPath(import.meta.url)){
 try{
  const [cwd,head,parserDir,scc,cloc,from,to,out]=process.argv.slice(2);
  if(!out||process.argv.length!==10)throw Error('usage: verify-real.mjs REPO SHA PARSER_DIR SCC CLOC FROM TO NEW_REPORT');
  const report=verifyReal({cwd:resolve(cwd),head,parserDir:resolve(parserDir),scc:resolve(scc),cloc:resolve(cloc),from,to});
  writeFileSync(resolve(out),canonicalJson(report)+'\n',{flag:'wx',mode:0o600});
  console.log(JSON.stringify({source:report.source,samples:report.independent_sample.count,matched:report.independent_sample.matched,explained:report.independent_sample.explained,unresolved:report.independent_sample.unresolved,differences:report.independent_sample.differences.length}));
 }catch(error){console.error('Real repository analytics verification failed: '+error.stack);process.exitCode=1;}
}
