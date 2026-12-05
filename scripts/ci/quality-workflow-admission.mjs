// Identify the exact Quality workflow transition using immutable Git objects.
import assert from 'node:assert/strict';
import {hasExactMergeBase,qualityProducerObjectLookup} from '../evidence/quality-attempt.mjs';
import {workflow} from './quality-impact.mjs';
import {readReviewedWorkflowAdmission} from './quality-plan-review.mjs';

const repo='BestNathan/nession';
const sha=/^[a-f0-9]{40}$/;

export async function inspectQualityWorkflowPr(pr,get) {
  assert.equal(pr.base?.repo?.full_name,repo);
  assert.equal(pr.head?.repo?.full_name,repo);
  const base=pr.base.sha, source=pr.head.sha;
  assert.match(base,sha,'invalid PR base SHA');
  assert.match(source,sha,'invalid PR source SHA');
  const read=path=>get('/repos/'+repo+'/'+path);
  const lookup=qualityProducerObjectLookup(read);
  const parts=workflow.split('/');
  const [before,after]=await Promise.all([lookup(base,parts),lookup(source,parts)]);
  if (before===after) return null;
  assert.ok(before.startsWith('100644 ') && after.startsWith('100644 '),'expected a regular workflow file');
  if (pr.base.ref==='staging') {
    const main=await read('branches/main');
    assert.equal(main.protected,true,'unprotected Main policy branch');
    assert.match(main.commit?.sha,sha,'invalid protected Main SHA');
    const approved=await lookup(main.commit.sha,parts);
    if (after===approved && await hasExactMergeBase(read,base,source)) return null;
  }
  assert.equal(pr.base.ref,'main','Quality workflow producer changes must target main');
  const comparison=await read('compare/'+base+'...'+source+'?per_page=1&page=2');
  const exerciseBase=comparison.merge_base_commit?.sha;
  assert.match(exerciseBase,sha,'Quality workflow preflight has no common base');
  if (exerciseBase!==base && await lookup(exerciseBase,parts)===after) return null;
  return {base,source,previousWorkflow:before.slice(7),workflow:after.slice(7),exerciseBase};
}

// Historic manual admission is used only when reading old evidence.
export async function reviewQualityWorkflowPr(pr,get,readAdmission=readReviewedWorkflowAdmission) {
  const change=await inspectQualityWorkflowPr(pr,get);
  if (!change) return null;
  const {exerciseBase,...expected}=change;
  assert.equal(exerciseBase,expected.base,'historical owner review requires the exact base');
  const matches=[...String(pr.body ?? '').matchAll(/^Quality producer review: ([1-9]\d*)$/gm)];
  assert.equal(matches.length,1,'expected exactly one exact owner review locator');
  return readAdmission(matches[0][1],expected,get);
}
