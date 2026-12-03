import {test} from 'node:test';
import assert from 'node:assert/strict';
import {payloadDigest} from '../../scripts/repository-analytics/snapshot.mjs';
import {projectDailyRecord,validateAnalyticsProjection} from '../scripts/repository-analytics.mjs';

const sha='a'.repeat(40),date='2026-12-01',series='semantic-history-preview-v2';
const counts={physical:5,code:2,comment_only:1,blank:1,unknown:1,inline_comment:1};
function fixture(){
  const payload={schema_version:1,series,date,timezone:'Asia/Shanghai',cutoff:'2026-12-01T16:00:00.000Z',provenance:'reconstructed',source:{commit:sha,tree:sha},quality:{status:'partial'},stock:{physical_lines:5,tracked_entries:2,blank_lines:1,semantic:{version:'semantic-preview-v2',total:counts,groups:[{...counts,language:'Rust',purpose:'test',module:'/home/private',raw:'not public'}]}},flow:{additions:3,deletions:1,churn:4,semantics:'git-first-parent-physical-numstat-v1'}};
  return {payload,sha256:payloadDigest(payload)};
}
test('projects exact measured counters and fixed category names only',()=>{
  const r=projectDailyRecord(fixture(),date,series);
  assert.equal(r.semantic.language[0].name,'Rust');
  assert.equal(r.semantic.module[0].name,'other');
  assert.equal(r.semantic.purpose[0].code,2);
  assert.equal(r.churn,4);
  assert.ok(!JSON.stringify(r).includes('private'));
  const projection={schema_version:1,status:'partial',metrics_sha:sha,series,days:[r]};
  assert.deepEqual(validateAnalyticsProjection(projection,sha),projection);
  assert.throws(()=>validateAnalyticsProjection({...projection,days:[r,r]},sha),/invalid public day/);
  assert.throws(()=>validateAnalyticsProjection({...projection,days:[{...r,secret:'x'}]},sha),/unexpected public field/);
  assert.throws(()=>validateAnalyticsProjection(projection,'b'.repeat(40)),/source mismatch/);
});
test('rejects wrong digest, mismatched line partition and unsafe category',()=>{
  const r=fixture();r.payload.stock.physical_lines=8;
  assert.throws(()=>projectDailyRecord(r,date,series),/digest mismatch/);
  r.sha256=payloadDigest(r.payload);
  assert.throws(()=>projectDailyRecord(r,date,series),/semantic inventory mismatch/);
  const bad=fixture();bad.payload.stock.semantic.groups[0].purpose='private';
  bad.sha256=payloadDigest(bad.payload);
  assert.throws(()=>projectDailyRecord(bad,date,series),/invalid semantic category/);
});
