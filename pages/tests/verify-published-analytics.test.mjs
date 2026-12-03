import {test} from 'node:test';
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {splitAnalytics,shardPath} from '../scripts/analytics-shards.mjs';
import {verifyPublishedAnalytics} from '../scripts/verify-published-analytics.mjs';
test('anonymous analytics readback binds exact site digest and each month',async()=>{
 const sha='a'.repeat(40);
 const day={date:'2026-11-01',status:'partial',commit:sha,physical:2,files:1,blank:1,additions:2,deletions:0,churn:2,semantic:null};
 const {index,files}=splitAnalytics({schema_version:1,status:'partial',metrics_sha:sha,series:'inventory-history-preview-v1',days:[day]},sha);
 const siteBytes=Buffer.from(JSON.stringify({source:{main_sha:sha,metrics_sha:sha},repository:{analytics_index:index}}));
 const expectedSiteSha=createHash('sha256').update(siteBytes).digest('hex');
 const base='https://example.invalid';
 const options={siteBytes,expectedSiteSha,base,revision:sha,attempts:1,fetchImpl:async url=>{
  assert.equal(url,base+'/'+shardPath('2026-11')+'?revision='+sha);
  return new Response(files.get(shardPath('2026-11')));
 }};
 assert.equal((await verifyPublishedAnalytics(options)).days,1);
 await assert.rejects(verifyPublishedAnalytics({...options,expectedSiteSha:'b'.repeat(64)}),/untrusted site/);
 await assert.rejects(verifyPublishedAnalytics({...options,fetchImpl:async()=>new Response('{}')}),/digest mismatch/);
});
