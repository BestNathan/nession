import type {AnalyticsDay,RepositoryAnalyticsIndex,RepositoryAnalytics} from '../../data/types.ts';

const monthPattern=/^\d{4}-(?:0[1-9]|1[0-2])$/;
const shaPattern=/^[a-f0-9]{64}$/;
const same=(a:unknown,b:unknown)=>JSON.stringify(a)===JSON.stringify(b);
export async function loadAnalyticsMonth(index:RepositoryAnalyticsIndex,month:string,base:string,signal:AbortSignal):Promise<AnalyticsDay[]>{
 if(index?.schema_version!==1||!monthPattern.test(month)||!Array.isArray(index.months)||index.months.length>4)throw Error('invalid analytics index');
 const descriptor=index.months.find(m=>m.month===month);
 if(!descriptor||!shaPattern.test(descriptor.sha256)||!Number.isSafeInteger(descriptor.bytes)||descriptor.bytes<1||descriptor.bytes>2*1024*1024||!Number.isSafeInteger(descriptor.count)||descriptor.count<1||descriptor.count>31)throw Error('invalid analytics month identity');
 const response=await fetch(new URL('data/repository-analytics-'+month+'.json',base),{signal,cache:'no-cache'});
 if(!response.ok)throw Error('month unavailable');
 const bytes=await response.arrayBuffer();
 if(bytes.byteLength!==descriptor.bytes)throw Error('month size mismatch');
 const digest=Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',bytes)),v=>v.toString(16).padStart(2,'0')).join('');
 if(digest!==descriptor.sha256)throw Error('month digest mismatch');
 const shard=JSON.parse(new TextDecoder('utf-8',{fatal:true}).decode(bytes)) as RepositoryAnalytics;
 if(shard.schema_version!==1||shard.metrics_sha!==index.summary.metrics_sha||shard.series!==index.summary.series||shard.status!==index.summary.status||!Array.isArray(shard.days)||shard.days.length!==descriptor.count)throw Error('month source mismatch');
 const summary=shard.days.map(({semantic,detail,...day})=>({...day,semantic:null}));
 if(!same(summary,index.summary.days.filter(day=>day.date.startsWith(month+'-'))))throw Error('month summary mismatch');
 return shard.days;
}
