import {execFileSync} from 'node:child_process';
import {SHA,SERIES,DAILY_PATH,LANGUAGES,PURPOSES,COUNTS,count,require,validDate,sum,lineCounts,moduleName,validateStoredRecord,projectDailyRecord,validatePublicDetails} from '../../scripts/repository-analytics/record.mjs';
import {loadAnalyticsSummaryFromStore,validateAnalyticsSummary} from '../../scripts/repository-analytics/summary.mjs';
export {projectDailyRecord,validateAnalyticsSummary};

export function loadRepositoryAnalyticsSummary(root, sha, options = {}) {
  return loadAnalyticsSummaryFromStore(root, sha, options);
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
    keys(d,['date','status','commit','physical','files','blank','additions','deletions','churn','semantic',...(d.detail===undefined?[]:['detail'])]);
    validatePublicDetails(d);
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
  try{
    require(git(['rev-parse','--verify',sha+'^{commit}']).toString().trim()===sha,'source is not the pinned commit');
    raw=git(['ls-tree','-r','-z','-l',sha,'--','repository/daily/']);
  }
  catch(error){if(error.status===128)return unavailable;throw error;}
  const files=[];
  for(const item of raw.toString('utf8').split('\0').filter(Boolean)){
    // Validate the ls-tree fields and the daily path separately: splicing the
    // anchored DAILY_PATH source into a prefix regex can never match (the
    // embedded ^ re-anchors mid-item), which would reject every real record.
    const fields=/^100644 blob ([a-f0-9]{40}) +(\d+)\t(.+)$/.exec(item);
    require(fields,'invalid daily Store entry');
    const [,oid,size,path]=fields;
    const match=DAILY_PATH.exec(path);
    require(match,'invalid daily Store path');
    const [,y,m,d,series]=match,date=[y,m,d].join('-');
    require(validDate(date)&&Number(size)<=1024*1024,'invalid daily file size/date');
    files.push({oid,date,series});
  }
  const series=SERIES.find(s=>files.some(f=>f.series===s));
  if(!series)return unavailable;
  const ordered=files.filter(f=>f.series===series).sort((a,b)=>a.date<b.date?-1:a.date>b.date?1:0);
  const latest=ordered.at(-1).date;
  const earliest=new Date(Date.parse(latest+'T00:00:00Z')-89*86400000).toISOString().slice(0,10);
  const selected=ordered.filter(f=>f.date>=earliest);
  // Publish bounded daily history, keeping dimensions attached to their day.
  const days=selected.map(f=>validateStoredRecord(git(['cat-file','blob',f.oid]),'repository/daily/'+f.date.replaceAll('-','/')+'/'+series+'.json'));
  return validateAnalyticsProjection({schema_version:1,status:'partial',metrics_sha:sha,series,days},sha);
}
