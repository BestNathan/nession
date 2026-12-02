import { execFileSync } from 'node:child_process';
import { payloadDigest } from '../../scripts/repository-analytics/snapshot.mjs';
import { dayWindow } from '../../scripts/repository-analytics/history.mjs';

const SHA = /^[0-9a-f]{40}$/;
const SERIES = ['semantic-history-preview-v1', 'inventory-history-preview-v1'];
const LANGUAGES = new Set(['Rust','TypeScript','TSX','JavaScript','JSX','Shell','Python','SQL','CSS','SCSS','HTML','JSON','YAML','TOML','Markdown','MDX','Dockerfile','unknown']);
const PURPOSES = new Set(['product','test','gate','automation','ci_cd','deployment','pages','knowledge','skills','tooling','configuration','other','unclassified']);
const MODULES = new Set(['root','crates','web','pages','e2e','scripts','gates','automation','deploy','docs','design','skills','.github','.agents','.claude','unknown']);
const COUNTS = ['physical','code','comment_only','blank','unknown','inline_comment'];
const count = n => Number.isSafeInteger(n) && n >= 0;
const require = (ok, what) => { if (!ok) throw Error('repository analytics: ' + what); };
const validDate = d => typeof d === 'string' && dayWindow(d).date === d;
const sum = (a,k) => a.reduce((n,x)=>n+x[k],0);
const lineCounts = row => {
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
const moduleName = value => typeof value==='string' && /^crates\/nession-[a-z0-9-]{1,48}$/.test(value) ? value : MODULES.has(value) ? value : 'other';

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

export function validateAnalyticsProjection(value, expectedSha) {
  require(value?.schema_version===1 && ['partial','unavailable'].includes(value.status),'invalid public status');
  require(value.metrics_sha===null || (SHA.test(value.metrics_sha) && value.metrics_sha===expectedSha),'public source mismatch');
  require(Array.isArray(value.days)&&value.days.length<=90,'unbounded public history');
  const keys=(x,allowed)=>require(x && Object.keys(x).every(k=>allowed.includes(k)) && allowed.every(k=>Object.hasOwn(x,k)),'unexpected public field');
  keys(value,['schema_version','status','metrics_sha','series','days']);
  if(value.status==='unavailable'){
    require(value.series===null&&value.days.length===0,'unavailable history carries data');
    return value;
  }
  require(value.metrics_sha!==null&&SERIES.includes(value.series)&&value.days.length>0,'invalid history source');
  let last='';
  for(const d of value.days){
    keys(d,['date','status','commit','physical','files','blank','additions','deletions','churn','semantic']);
    require(validDate(d.date)&&d.date>last&&['partial','unavailable','not_applicable'].includes(d.status),'invalid public day');
    last=d.date;
    const numeric=['physical','files','blank','additions','deletions','churn'];
    if(d.status!=='partial'){require(d.commit===null&&d.semantic===null&&numeric.every(k=>d[k]===null),'invalid missing day');continue;}
    require(SHA.test(d.commit??'')&&numeric.every(k=>count(d[k]))&&d.blank<=d.physical&&d.churn===d.additions+d.deletions,'invalid public measurement');
    require((d.semantic!==null)===(value.series===SERIES[0]),'mixed series');
    if(d.semantic){
      keys(d.semantic,['total','language','purpose','module']);
      keys(d.semantic.total,COUNTS);const total=lineCounts(d.semantic.total);
      require(total.physical===d.physical&&total.blank===d.blank,'public semantic mismatch');
      for(const [dim,allowed] of [['language',LANGUAGES],['purpose',PURPOSES],['module',null]]){
        const rows=d.semantic[dim];
        require(Array.isArray(rows)&&rows.length<=128,'unbounded public groups');
        const seen=new Set();
        for(const row of rows){
          keys(row,['name',...COUNTS]);lineCounts(row);
          require(typeof row.name==='string'&&(allowed?allowed.has(row.name):row.name==='other'||moduleName(row.name)===row.name)&&!seen.has(row.name),'invalid public group');
          seen.add(row.name);
        }
        require(COUNTS.every(k=>sum(rows,k)===total[k]),'public group mismatch');
      }
    }
  }
  return value;
}

export function loadRepositoryAnalytics(root, sha) {
  const unavailable={schema_version:1,status:'unavailable',metrics_sha:SHA.test(sha??'')?sha:null,series:null,days:[]};
  if(!SHA.test(sha??''))return unavailable;
  const git=args=>execFileSync('git',['-C',root,...args],{maxBuffer:4*1024*1024,timeout:20000,env:{...process.env,GIT_NO_REPLACE_OBJECTS:'1',GIT_OPTIONAL_LOCKS:'0'},stdio:['ignore','pipe','pipe']});
  // No working-tree reads: exact regular blobs at the pinned Store commit.
  let raw;
  try{raw=git(['ls-tree','-r','-z','-l',sha,'--','repository/daily/']);}
  catch(error){if(error.status===128)return unavailable;throw error;}
  const files=[];
  for(const item of raw.toString('utf8').split('\0').filter(Boolean)){
    const match=/^100644 blob ([a-f0-9]{40}) +(\d+)\trepository\/daily\/(\d{4})\/(\d{2})\/(\d{2})\/(semantic-history-preview-v1|inventory-history-preview-v1)\.json$/.exec(item);
    require(match,'invalid daily Store path or mode');
    const [,oid,size,y,m,d,series]=match,date=[y,m,d].join('-');
    require(validDate(date)&&Number(size)<=1024*1024,'invalid daily file size/date');
    files.push({oid,date,series});
  }
  const series=SERIES.find(s=>files.some(f=>f.series===s));
  if(!series)return unavailable;
  const selected=files.filter(f=>f.series===series).sort((a,b)=>a.date<b.date?-1:a.date>b.date?1:0).slice(-90);
  // Publish bounded daily history; full dimension details are needed only
  // for the latest measured day in this preview schema.
  const days=selected.map(f=>projectDailyRecord(JSON.parse(git(['cat-file','blob',f.oid]).toString('utf8')),f.date,series));
  return validateAnalyticsProjection({schema_version:1,status:'partial',metrics_sha:sha,series,days},sha);
}
