// site.json is first authenticated against the trusted build output. Its
// exact digest binds every advertised month; the anonymous readback checks
// every month and never takes an expected digest from the shard itself.
import {createHash} from 'node:crypto';
import {readFile} from 'node:fs/promises';
import {pathToFileURL} from 'node:url';
import {validateAnalyticsIndex,validateShardBytes,shardPath} from './analytics-shards.mjs';

export async function verifyPublishedAnalytics({siteBytes,expectedSiteSha,base,revision,fetchImpl=fetch,attempts=18,delayMs=5000,sleep=ms=>new Promise(done=>setTimeout(done,ms))}){
 if(!/^[a-f0-9]{64}$/.test(expectedSiteSha)||createHash('sha256').update(siteBytes).digest('hex')!==expectedSiteSha)throw Error('untrusted site.json digest');
 const site=JSON.parse(siteBytes.toString('utf8'));
 if(site.source?.main_sha!==revision||!/^[a-f0-9]{40}$/.test(revision))throw Error('untrusted Pages revision');
 const index=site.repository?.analytics_index;
 if(index===undefined)return {status:'legacy',months:0,days:0};
 validateAnalyticsIndex(index,site.source.metrics_sha);
 let last;
 for(let i=0;i<attempts;i++){
  try{
   for(const m of index.months){
    const url=base.replace(/\/$/,'')+'/'+shardPath(m.month)+'?revision='+revision;
    const response=await fetchImpl(url,{headers:{'cache-control':'no-cache'},signal:AbortSignal.timeout(20000)});
    if(!response.ok)throw Error('month readback HTTP '+response.status);
    const bytes=Buffer.from(await response.arrayBuffer());
    validateShardBytes(bytes,index,m.month);
   }
   return {status:index.summary.status,metrics_sha:index.summary.metrics_sha,months:index.months.length,days:index.summary.days.length,latest:index.summary.days.at(-1)?.date??null,source_commit:index.summary.days.at(-1)?.commit??null,site_sha256:expectedSiteSha};
  }catch(error){last=error;if(i+1<attempts)await sleep(delayMs);}
 }
 throw Error('Repository analytics anonymous exact-byte readback failed: '+last?.message);
}
if(process.argv[1]&&import.meta.url===pathToFileURL(process.argv[1]).href){
 const [base,revision,file,expectedSiteSha]=process.argv.slice(2);
 if(!expectedSiteSha)throw Error('usage: verify-published-analytics.mjs BASE REVISION SITE_JSON EXPECTED_SITE_SHA256');
 const result=await verifyPublishedAnalytics({base,revision,siteBytes:await readFile(file),expectedSiteSha});
 console.log('Public repository analytics verified: '+JSON.stringify(result));
}
