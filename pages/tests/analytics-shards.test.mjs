import {test} from 'node:test';
import assert from 'node:assert/strict';
import {splitAnalytics,validateAnalyticsIndex,validateShardBytes,shardPath} from '../scripts/analytics-shards.mjs';
const sha='a'.repeat(40);
const day=date=>({date,status:'partial',commit:sha,physical:5,files:1,blank:1,additions:1,deletions:1,churn:2,semantic:null});
test('calendar months are separately hashed and index has only bounded summaries',()=>{
 const projection={schema_version:1,status:'partial',metrics_sha:sha,series:'inventory-history-preview-v1',days:[day('2026-10-30'),day('2026-11-01')]};
 const {index,files}=splitAnalytics(projection,sha);
 assert.equal(index.months.length,2);
 assert.equal(index.summary.days.length,2);
 assert.deepEqual(validateShardBytes(files.get(shardPath('2026-10')),index,'2026-10').days,[day('2026-10-30')]);
 assert.throws(()=>validateShardBytes(Buffer.from('{}'),index,'2026-10'),/digest mismatch/);
 assert.throws(()=>validateAnalyticsIndex(index,'b'.repeat(40)),/source mismatch/);
 assert.throws(()=>shardPath('../private'),/invalid shard month/);
});
