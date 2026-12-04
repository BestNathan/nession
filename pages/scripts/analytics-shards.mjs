import {createHash} from 'node:crypto';
import {validateAnalyticsProjection} from './repository-analytics.mjs';
import {SERIES,SHA,count,require} from '../../scripts/repository-analytics/record.mjs';
const MONTH=/^\d{4}-(?:0[1-9]|1[0-2])$/;
const DIGEST=/^[0-9a-f]{64}$/;
export const MAX_SHARD_BYTES=2*1024*1024;
const digest=bytes=>createHash('sha256').update(bytes).digest('hex');
export function shardPath(month){require(MONTH.test(month),'invalid shard month');return 'data/repository-analytics-'+month+'.json';}
const exact=(o,keys)=>require(o&&Object.keys(o).length===keys.length&&keys.every(k=>Object.hasOwn(o,k)),'invalid analytics index fields');

export function splitAnalytics(analytics,expectedSha){
  validateAnalyticsProjection(analytics,expectedSha);
  const groups=new Map();
  for(const day of analytics.days){
    const month=day.date.slice(0,7);
    if(!groups.has(month))groups.set(month,[]);
    groups.get(month).push(day);
  }
  const files=new Map(),months=[];
  for(const [month,days] of groups){
    const bytes=Buffer.from(JSON.stringify({...analytics,days})+'\n');
    require(bytes.length<=MAX_SHARD_BYTES,'analytics month exceeds byte budget');
    files.set(shardPath(month),bytes);
    months.push({month,sha256:digest(bytes),bytes:bytes.length,count:days.length});
  }
  const summary={...analytics,days:analytics.days.map(({semantic,detail,...day})=>({...day,semantic:null}))};
  const index={schema_version:1,summary,months};
  validateAnalyticsIndex(index,expectedSha);
  return {index,files};
}
export function validateAnalyticsIndex(index,expectedSha){
  exact(index,['schema_version','summary','months']);
  require(index.schema_version===1&&Array.isArray(index.months)&&index.months.length<=4,'invalid analytics index');
  const s=index.summary;
  require(s&&Array.isArray(s.days)&&s.days.every(d=>d.semantic===null&&d.detail===undefined),'index contains detail');
  require(s.status==='unavailable'?s.series===null:SERIES.includes(s.series),'invalid index series');
  validateAnalyticsProjection({...s,series:s.status==='unavailable'?null:SERIES[1]},expectedSha);
  const counts=new Map();
  for(const d of s.days){const month=d.date.slice(0,7);counts.set(month,(counts.get(month)??0)+1);}
  require(counts.size===index.months.length,'month index coverage mismatch');
  let previous='';
  for(const m of index.months){
    exact(m,['month','sha256','bytes','count']);
    require(MONTH.test(m.month)&&m.month>previous&&DIGEST.test(m.sha256)&&count(m.bytes)&&m.bytes>0&&m.bytes<=MAX_SHARD_BYTES&&m.count===counts.get(m.month),'invalid analytics shard identity');
    previous=m.month;
  }
  return index;
}
export function validateShardBytes(bytes,index,month){
  validateAnalyticsIndex(index,index.summary.metrics_sha);
  const m=index.months.find(x=>x.month===month);
  require(m&&bytes.length===m.bytes&&digest(bytes)===m.sha256,'analytics shard digest mismatch');
  const shard=validateAnalyticsProjection(JSON.parse(bytes.toString('utf8')),index.summary.metrics_sha);
  require(shard.series===index.summary.series&&shard.status===index.summary.status&&shard.days.length===m.count,'analytics shard source mismatch');
  const summary=shard.days.map(({semantic,detail,...d})=>({...d,semantic:null}));
  const expected=index.summary.days.filter(d=>d.date.startsWith(month+'-'));
  require(JSON.stringify(summary)===JSON.stringify(expected),'analytics shard day mismatch');
  return shard;
}
