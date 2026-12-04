// Wire contract of the protected scope step. GitHub passes booleans as text
// and evaluates step environments even if a legacy step is skipped.
import assert from 'node:assert/strict';
import {digest} from '../../gates/lib/impact.mjs';

export const applicabilityFlags=['actionlint','analytics','controller','instruction','native',
  'rust','tooling','web','workflow','ws_baseline'];
export const planOutputs=['atomic','bootstrap','has_gates','matrix','receipt_digest',...applicabilityFlags].sort();

export function qualityJobOutputs(report) {
  assert.equal(report.schemaVersion,1,'unsupported Quality plan version');
  const {reportDigest,...payload}=report;
  assert.equal(reportDigest,digest(payload),'invalid Quality plan digest');
  if (report.enforcement==='planning-error') {
    assert.ok(typeof report.error==='string' && report.error.length,'missing planning diagnostic');
    // The planner exits nonzero. The stable checks reject a failed scope job
    // and the verifier rejects the planning-error artifact as an execution plan.
    const required=Object.fromEntries(applicabilityFlags.map(key=>[key,true]));
    return {...required,atomic:true,has_gates:false,matrix:'{"include":[]}',bootstrap:'{}',receipt_digest:reportDigest};
  }
  assert.equal(report.enforcement,'atomic','unsupported Quality plan type');
  assert.deepEqual(Object.keys(report.flags).sort(),applicabilityFlags,'incomplete Quality applicability flags');
  for (const flag of applicabilityFlags) assert.equal(typeof report.flags[flag],'boolean','invalid '+flag+' applicability');
  assert.ok(Array.isArray(report.selectedIds) && Array.isArray(report.matrix?.include),'invalid Quality matrix');
  assert.deepEqual(report.matrix.include.flatMap(entry=>entry.ids).sort(),[...report.selectedIds].sort(),
    'Quality matrix and selected Gates differ');
  return {...report.flags,atomic:true,has_gates:report.selectedIds.length>0,
    matrix:JSON.stringify(report.matrix),receipt_digest:reportDigest,bootstrap:'{}'};
}

export function failedQualityPlan(identity,error) {
  const report={schemaVersion:1,...identity,enforcement:'planning-error',error:String(error.message||error).slice(0,2048)};
  return {...report,reportDigest:digest(report)};
}
