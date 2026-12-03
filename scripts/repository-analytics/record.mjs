import {payloadDigest,canonicalJson} from './snapshot.mjs';
import {dayWindow} from './history.mjs';
import {PARSER_VERSIONS} from './tree-parser.mjs';
export const SHA = /^[0-9a-f]{40}$/;
export const SERIES = ['semantic-history-preview-v1', 'inventory-history-preview-v1'];
export const LANGUAGES = new Set(['Rust','TypeScript','TSX','JavaScript','JSX','Shell','Python','SQL','CSS','SCSS','HTML','JSON','YAML','TOML','Markdown','MDX','Dockerfile','unknown']);
export const PURPOSES = new Set(['product','test','gate','automation','ci_cd','deployment','pages','knowledge','skills','tooling','configuration','other','unclassified']);
const MODULES = new Set(['root','crates','web','pages','e2e','scripts','gates','automation','deploy','docs','design','skills','.github','.agents','.claude','unknown']);
export const COUNTS = ['physical','code','comment_only','blank','unknown','inline_comment'];
export const count = n => Number.isSafeInteger(n) && n >= 0;
export const require = (ok, what) => { if (!ok) throw Error('repository analytics: ' + what); };
export const validDate = d => typeof d === 'string' && dayWindow(d).date === d;
export const sum = (a,k) => a.reduce((n,x)=>n+x[k],0);
export const lineCounts = row => {
  require(row && COUNTS.every(k=>count(row[k])), 'invalid line counters');
  require(row.physical === row.code+row.comment_only+row.blank+row.unknown && row.inline_comment <= row.code, 'line partition mismatch');
  return Object.fromEntries(COUNTS.map(k=>[k,row[k]]));
};
function dimension(rows, field, normalize) {
  const groups = new Map();
  for (const row of rows) {
    const name=normalize(row[field]);
    if (!groups.has(name)) groups.set(name,{name,...Object.fromEntries(COUNTS.map(k=>[k,0]))});
    const item=groups.get(name);
    for(const k of COUNTS) item[k]+=row[k];
  }
  return [...groups.values()].sort((a,b)=>a.name<b.name?-1:a.name>b.name?1:0);
}
export const moduleName = value => typeof value==='string' && /^crates\/nession-[a-z0-9-]{1,48}$/.test(value) ? value : MODULES.has(value) ? value : 'other';

export function projectDailyRecord(record, expectedDate, expectedSeries) {
  const p=record?.payload;
  require(p?.schema_version===1 && SERIES.includes(p.series) && p.series===expectedSeries && p.date===expectedDate && validDate(p.date), 'record identity mismatch');
  require(p.timezone==='Asia/Shanghai' && p.cutoff===new Date(dayWindow(p.date).end).toISOString(), 'day cutoff mismatch');
  require(record.sha256===payloadDigest(p), 'payload digest mismatch');
  require(['partial','unavailable','not_applicable'].includes(p.quality?.status), 'unsupported record status');
  const result={date:p.date,status:p.quality.status,commit:null,physical:null,files:null,blank:null,additions:null,deletions:null,churn:null,semantic:null};
  if(p.quality.status!=='partial'){
    require(p.source===null && p.stock===null && p.flow===null,'unavailable day carries measurements');
    return result;
  }
  require(p.provenance==='reconstructed' && SHA.test(p.source?.commit??'') && SHA.test(p.source?.tree??''),'invalid source identity');
  const s=p.stock, f=p.flow;
  require(s && ['physical_lines','tracked_entries','blank_lines'].every(k=>count(s[k])) && s.blank_lines<=s.physical_lines, 'invalid inventory');
  require(f && ['additions','deletions','churn'].every(k=>count(f[k])) && f.churn===f.additions+f.deletions && f.semantics==='git-first-parent-physical-numstat-v1','invalid physical flow');
  Object.assign(result,{commit:p.source.commit,physical:s.physical_lines,files:s.tracked_entries,blank:s.blank_lines,additions:f.additions,deletions:f.deletions,churn:f.churn});
  if(expectedSeries===SERIES[0]){
    const semantic=s.semantic;
    require(semantic?.version==='semantic-preview-v1' && Array.isArray(semantic.groups) && semantic.groups.length<=4096,'invalid semantic groups');
    const total=lineCounts(semantic.total);
    require(total.physical===result.physical && total.blank===result.blank,'semantic inventory mismatch');
    const rows=semantic.groups.map(g=>{
      require(LANGUAGES.has(g.language)&&PURPOSES.has(g.purpose),'invalid semantic category');
      return {language:g.language,purpose:g.purpose,module:moduleName(g.module),...lineCounts(g)};
    });
    require(COUNTS.every(k=>sum(rows,k)===total[k]),'semantic group mismatch');
    result.semantic={total,language:dimension(rows,'language',x=>x),purpose:dimension(rows,'purpose',x=>x),module:dimension(rows,'module',x=>x)};
  } else require(s.semantic===undefined,'semantic data in inventory series');
  return result;
}


export const DAILY_PATH=/^repository\/daily\/(\d{4})\/(\d{2})\/(\d{2})\/(semantic-history-preview-v1|inventory-history-preview-v1)\.json$/;
function exactKeys(value,keys,label){
  require(value && typeof value==='object' && !Array.isArray(value) && Object.keys(value).length===keys.length && keys.every(k=>Object.hasOwn(value,k)),'invalid '+label+' fields');
}
const STOCK=['tracked_entries','regular_files','blob_bytes','directories','physical_lines','blank_lines','by_kind','by_extension'];
const KINDS=['text','binary','unknown','symlink','gitlink','lfs_pointer'];
const EXT_COUNTS=['entries','text_files','blob_bytes','physical_lines','blank_lines'];
const FLOW=['commits','additions','deletions','binary_or_nontext_changes','rename_records','changed_file_records','churn','net','semantics'];
const GROUP=['language','content_kind','origin','module','purpose'];
const CONTENT=new Set(['source','documentation','configuration','unknown']);
const ORIGIN=new Set(['authored','generated','vendor','unknown']);

export function validateStoredRecord(bytes,path){
  const match=DAILY_PATH.exec(path);
  require(match,'unrecognized daily path');
  const date=[match[1],match[2],match[3]].join('-'),series=match[4];
  require(Buffer.isBuffer(bytes)&&bytes.length>0&&bytes.length<=1024*1024,'invalid record size');
  const record=JSON.parse(bytes.toString('utf8'));
  exactKeys(record,['payload','sha256'],'record');
  require(bytes.equals(Buffer.from(canonicalJson(record)+'\n')),'noncanonical record bytes');
  const p=record.payload;
  const semantic=series===SERIES[0];
  exactKeys(p,['schema_version','series','date','timezone','cutoff','provenance','reconstruction_algorithm','source','stock','delta','flow','quality',...(semantic?['semantic_identity']:[])],'payload');
  exactKeys(p.quality,['status','inventory','language','purpose','reason'],'quality');
  require(p.reconstruction_algorithm==='first-parent-committer-prefix-v1','unknown reconstruction algorithm');
  const projected=projectDailyRecord(record,date,series);
  if(semantic){
    const id=p.semantic_identity;
    exactKeys(id,Object.keys(PARSER_VERSIONS),'semantic identity');
    require(Object.entries(PARSER_VERSIONS).every(([k,v])=>id[k]===v),'invalid parser version');
  }
  if(p.quality.status!=='partial'){
    require(p.delta===null&&p.quality.inventory==='unavailable'&&p.quality.language==='unavailable'&&p.quality.purpose==='unavailable','invalid unavailable day');
    require(['before_repository_root','day_not_closed','non_monotonic_boundary'].includes(p.quality.reason),'invalid unavailable reason');
    return projected;
  }
  exactKeys(p.source,['commit','tree','baseline'],'source');
  require(p.source.baseline===null||SHA.test(p.source.baseline),'invalid baseline');
  require(p.quality.inventory==='measured'&&p.quality.language===(semantic?'partial':'unavailable')&&p.quality.purpose===(semantic?'partial':'unavailable')&&p.quality.reason===(semantic?'semantic_coverage_and_flow_incomplete':'semantic_analysis_not_implemented'),'invalid partial quality');
  const s=p.stock;
  exactKeys(s,[...STOCK,...(semantic?['semantic']:[])],'stock');
  require(STOCK.slice(0,6).every(k=>count(s[k]))&&s.regular_files<=s.tracked_entries,'invalid stock counts');
  exactKeys(s.by_kind,KINDS,'file kinds');
  require(KINDS.every(k=>count(s.by_kind[k]))&&KINDS.reduce((n,k)=>n+s.by_kind[k],0)===s.tracked_entries,'file kind counts mismatch');
  require(s.regular_files+s.by_kind.symlink+s.by_kind.gitlink===s.tracked_entries,'regular file count mismatch');
  require(Array.isArray(s.by_extension)&&s.by_extension.length<=4096,'invalid extension groups');
  const seen=new Set();
  for(const g of s.by_extension){
    exactKeys(g,['category','extension',...EXT_COUNTS],'extension');
    require(['extension','no_extension','unknown_path'].includes(g.category)&&(g.category==='extension'?typeof g.extension==='string'&&g.extension.startsWith('.')&&g.extension.length<=256&&!/[\x00-\x1f\x7f/\\]/.test(g.extension):g.extension===null),'invalid extension name');
    require(EXT_COUNTS.every(k=>count(g[k]))&&g.blank_lines<=g.physical_lines&&g.text_files<=g.entries,'invalid extension counters');
    const key=JSON.stringify([g.category,g.extension]);require(!seen.has(key),'duplicate extension group');seen.add(key);
  }
  for(const [field,total] of [['entries',s.tracked_entries],['text_files',s.by_kind.text],['blob_bytes',s.blob_bytes],['physical_lines',s.physical_lines],['blank_lines',s.blank_lines]])require(sum(s.by_extension,field)===total,'extension totals mismatch');
  if(p.delta!==null){
    exactKeys(p.delta,STOCK.slice(0,6),'delta');
    require(Object.values(p.delta).every(Number.isSafeInteger)&&p.source.baseline!==null,'invalid delta');
  }else require(p.source.baseline===null,'missing baseline delta');
  exactKeys(p.flow,[...FLOW,...(semantic?['semantic']:[])],'flow');
  require(FLOW.slice(0,7).every(k=>count(p.flow[k]))&&p.flow.net===p.flow.additions-p.flow.deletions,'invalid flow counters');
  if(semantic){
    const f=p.flow.semantic;
    exactKeys(f,['semantics','additions','deletions','groups','nontext_changes','reclassified_lines'],'semantic flow');
    require(f.semantics==='git-first-parent-semantic-line-map-v1'&&count(f.nontext_changes)&&count(f.reclassified_lines)&&Array.isArray(f.groups)&&f.groups.length<=4096,'invalid semantic flow');
    const seenFlow=new Set();
    for(const g of f.groups){
      exactKeys(g,[...GROUP,'additions','deletions'],'semantic flow group');
      require(LANGUAGES.has(g.language)&&PURPOSES.has(g.purpose)&&CONTENT.has(g.content_kind)&&ORIGIN.has(g.origin)&&typeof g.module==='string'&&g.module.length<=128&&!/[\x00-\x1f\x7f\\]/.test(g.module)&&!g.module.startsWith('/'),'invalid semantic flow category');
      const key=JSON.stringify(GROUP.map(k=>g[k]));require(!seenFlow.has(key),'duplicate semantic flow group');seenFlow.add(key);
      for(const direction of ['additions','deletions']){exactKeys(g[direction],COUNTS,'semantic flow line counts');lineCounts(g[direction]);}
    }
    for(const direction of ['additions','deletions']){
      exactKeys(f[direction],COUNTS,'semantic flow totals');
      const total=lineCounts(f[direction]);
      require(COUNTS.every(k=>f.groups.reduce((n,g)=>n+g[direction][k],0)===total[k]),'semantic flow group mismatch');
    }
  }
  if(semantic){
    const m=s.semantic;exactKeys(m,['version','total','groups','file_groups','diagnostics'],'semantic');
    exactKeys(m.total,COUNTS,'semantic total');
    exactKeys(m.diagnostics,['parser_unavailable','parse_error','unclassified_lines'],'diagnostics');
    require(Object.values(m.diagnostics).every(count),'invalid diagnostics');
    require(Array.isArray(m.file_groups)&&m.file_groups.length<=4096,'invalid semantic file groups');
    for(const [groups,keys,fields] of [[m.groups,[...GROUP,...COUNTS],COUNTS],[m.file_groups,[...GROUP,'text_files'],['text_files']]]){
      const unique=new Set();
      for(const g of groups){
        exactKeys(g,keys,'semantic group');
        require(LANGUAGES.has(g.language)&&PURPOSES.has(g.purpose)&&CONTENT.has(g.content_kind)&&ORIGIN.has(g.origin)&&typeof g.module==='string'&&g.module.length<=128&&!/[\x00-\x1f\x7f\\]/.test(g.module)&&!g.module.startsWith('/')&&fields.every(k=>count(g[k])),'invalid semantic group');
        const key=JSON.stringify(GROUP.map(k=>g[k]));require(!unique.has(key),'duplicate semantic group');unique.add(key);
      }
    }
    require(sum(m.file_groups,'text_files')===s.by_kind.text,'semantic file count mismatch');
    require(sum(m.groups.filter(g=>g.purpose==='unclassified'),'physical')===m.diagnostics.unclassified_lines,'unclassified line count mismatch');
  }
  projected.detail=publicDetails(p);
  validatePublicDetails(projected);
  return projected;
}

const PUBLIC_EXTENSIONS=new Set(['.rs','.ts','.tsx','.js','.jsx','.mjs','.cjs','.sh','.py','.sql','.css','.scss','.html','.json','.yaml','.yml','.toml','.md','.mdx','.lock','.svg','.png','.jpg','.jpeg','.webp','.txt','.go','.java','.proto','.wasm','.woff2']);
const EXT_LABELS=new Set([...PUBLIC_EXTENSIONS,'other','no_extension','unknown_path']);
function publicGroups(rows, fields) {
  const grouped=new Map();
  for(const row of rows){
    const d={language:row.language,content_kind:row.content_kind,origin:row.origin,module:moduleName(row.module),purpose:row.purpose};
    const key=JSON.stringify(GROUP.map(k=>d[k]));
    if(!grouped.has(key))grouped.set(key,{...d,...Object.fromEntries(fields.map(k=>[k,0]))});
    const item=grouped.get(key);
    for(const k of fields)item[k]+=row[k];
  }
  return [...grouped.entries()].sort(([a],[b])=>a<b?-1:a>b?1:0).map(([,v])=>v);
}
function publicDetails(p){
  const s=p.stock,m=s.semantic,flow=p.flow.semantic;
  const ext=new Map();
  for(const row of s.by_extension){
    const name=row.category==='extension'?(PUBLIC_EXTENSIONS.has(row.extension)?row.extension:'other'):row.category;
    if(!ext.has(name))ext.set(name,{name,entries:0,text_files:0,physical:0,blank:0});
    const x=ext.get(name);x.entries+=row.entries;x.text_files+=row.text_files;x.physical+=row.physical_lines;x.blank+=row.blank_lines;
  }
  return {
    inventory:{regular_files:s.regular_files,blob_bytes:s.blob_bytes,directories:s.directories,...s.by_kind},
    extensions:[...ext.values()].sort((a,b)=>a.name<b.name?-1:a.name>b.name?1:0),
    stock_delta:p.delta?.physical_lines??null,
    semantic:m?{
      authored_sloc:sum(m.groups.filter(g=>g.content_kind==='source'&&g.origin==='authored'),'code'),
      parsed_sloc:sum(m.groups.filter(g=>g.content_kind==='source'),'code'),
      generated_physical:sum(m.groups.filter(g=>g.origin==='generated'),'physical'),
      vendor_physical:sum(m.groups.filter(g=>g.origin==='vendor'),'physical'),
      code_additions:flow.groups.filter(g=>g.content_kind==='source').reduce((n,g)=>n+g.additions.code,0),
      code_deletions:flow.groups.filter(g=>g.content_kind==='source').reduce((n,g)=>n+g.deletions.code,0),
      reclassified_lines:flow.reclassified_lines,
      diagnostics:{...m.diagnostics},
      cross:publicGroups(m.groups,COUNTS),
      file_groups:publicGroups(m.file_groups,['text_files']),
    }:null,
  };
}
export function validatePublicDetails(d){
  if(d.detail===undefined)return; // legacy fixture / older public projection
  require(d.status==='partial','unavailable day with details');
  const x=d.detail;
  exactKeys(x,['inventory','extensions','stock_delta','semantic'],'public details');
  exactKeys(x.inventory,['regular_files','blob_bytes','directories',...KINDS],'public inventory');
  require(Object.values(x.inventory).every(count)&&KINDS.reduce((n,k)=>n+x.inventory[k],0)===d.files,'public inventory mismatch');
  require(x.stock_delta===null||Number.isSafeInteger(x.stock_delta),'invalid stock delta');
  require(Array.isArray(x.extensions)&&x.extensions.length<=EXT_LABELS.size,'invalid extension projection');
  const seen=new Set();
  for(const g of x.extensions){
    exactKeys(g,['name','entries','text_files','physical','blank'],'public extension');
    require(EXT_LABELS.has(g.name)&&!seen.has(g.name)&&['entries','text_files','physical','blank'].every(k=>count(g[k]))&&g.text_files<=g.entries&&g.blank<=g.physical,'invalid extension row');seen.add(g.name);
  }
  require(sum(x.extensions,'entries')===d.files&&sum(x.extensions,'text_files')===x.inventory.text&&sum(x.extensions,'physical')===d.physical&&sum(x.extensions,'blank')===d.blank,'public extension totals mismatch');
  require((x.semantic===null)===(d.semantic===null),'detail series mismatch');
  if(!x.semantic)return;
  const s=x.semantic;
  const metrics=['authored_sloc','parsed_sloc','generated_physical','vendor_physical','code_additions','code_deletions','reclassified_lines'];
  exactKeys(s,[...metrics,'diagnostics','cross','file_groups'],'public semantic details');
  require(metrics.every(k=>count(s[k]))&&s.authored_sloc<=s.parsed_sloc&&s.parsed_sloc<=d.semantic.total.code,'invalid source SLOC');
  exactKeys(s.diagnostics,['parser_unavailable','parse_error','unclassified_lines'],'public diagnostics');
  require(Object.values(s.diagnostics).every(count),'invalid public diagnostics');
  for(const [rows,fields] of [[s.cross,COUNTS],[s.file_groups,['text_files']]]){
    require(Array.isArray(rows)&&rows.length<=4096,'public detail group budget');
    const keys=new Set();
    for(const row of rows){
      exactKeys(row,[...GROUP,...fields],'public cross group');
      require(LANGUAGES.has(row.language)&&PURPOSES.has(row.purpose)&&CONTENT.has(row.content_kind)&&ORIGIN.has(row.origin)&&(row.module==='other'||moduleName(row.module)===row.module)&&fields.every(k=>count(row[k])),'invalid cross group');
      const key=JSON.stringify(GROUP.map(k=>row[k]));require(!keys.has(key),'duplicate public group');keys.add(key);
      if(fields===COUNTS)lineCounts(row);
    }
  }
  require(COUNTS.every(k=>sum(s.cross,k)===d.semantic.total[k])&&sum(s.file_groups,'text_files')===x.inventory.text,'public cross totals mismatch');
  require(s.authored_sloc===sum(s.cross.filter(g=>g.content_kind==='source'&&g.origin==='authored'),'code')&&s.parsed_sloc===sum(s.cross.filter(g=>g.content_kind==='source'),'code')&&s.generated_physical===sum(s.cross.filter(g=>g.origin==='generated'),'physical')&&s.vendor_physical===sum(s.cross.filter(g=>g.origin==='vendor'),'physical'),'public source totals mismatch');
}
