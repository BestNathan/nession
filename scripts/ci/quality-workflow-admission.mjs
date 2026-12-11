// Identify the exact Quality workflow transition using immutable Git objects.
import assert from 'node:assert/strict';
import {hasExactMergeBase,qualityProducerObjectLookup} from '../evidence/quality-attempt.mjs';
import {isQualityPolicyFile} from './quality-policy-eligibility.mjs';
import {workflow} from './quality-impact.mjs';
import {readReviewedWorkflowAdmission} from './quality-plan-review.mjs';

const repo='BestNathan/nession';
const sha=/^[a-f0-9]{40}$/;
const maxComparisonFiles=300;

function revisions(pr) {
  assert.equal(pr.base?.repo?.full_name,repo);
  assert.equal(pr.head?.repo?.full_name,repo);
  const base=pr.base.sha, source=pr.head.sha;
  assert.match(base,sha,'invalid PR base SHA');
  assert.match(source,sha,'invalid PR source SHA');
  return {base,source};
}

export async function inspectQualityWorkflowProducerPr(pr,get) {
  const {base,source}=revisions(pr);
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

function isOrdinaryComparison(comparison,base,count) {
  const files=comparison?.files;
  return ['ahead','identical'].includes(comparison?.status) &&
    comparison.base_commit?.sha===base && comparison.merge_base_commit?.sha===base &&
    Array.isArray(files) && files.length===count &&
    files.every(file=>{
      if (typeof file?.filename!=='string' || !file.filename || isQualityPolicyFile(file.filename)) return false;
      if (!['added','modified','removed','renamed'].includes(file.status)) return false;
      const previous=file.previous_filename;
      if (file.status!=='renamed' && previous===undefined) return true;
      return typeof previous==='string' && previous.length>0 && !isQualityPolicyFile(previous);
    }) && new Set(files.map(file=>file.filename)).size===count;
}

// Both the original and extracted Convergence classifiers call this route.
// Receipt readers use the producer-only API to avoid admitting policy metadata
// as evidence for an executable workflow change.
export async function inspectQualityWorkflowPr(pr,get,protectedMain) {
  const {base,source}=revisions(pr);
  const {changed_files:count,number}=pr;
  const path='/repos/'+repo+'/';
  // The first Compare page lists the entire diff below GitHub's 300-file cap.
  // Only the protected event's exact base and an unambiguous non-policy diff
  // can skip discovery. Receipt readers still authenticate the producer.
  if (pr.base.ref==='main' && base===protectedMain && Number.isSafeInteger(number) && number>0 &&
      Number.isSafeInteger(count) && count>=0 && count<maxComparisonFiles) {
    let comparison;
    try {
      comparison=await get(path+'compare/'+base+'...'+source+'?per_page=1&page=1');
    } catch {
      // The existing discovery route can establish the decision independently.
    }
    if (isOrdinaryComparison(comparison,base,count)) return null;
  }
  const producer=await inspectQualityWorkflowProducerPr(pr,get);
  if (producer || pr.base.ref!=='main') return producer;
  assert.ok(Number.isSafeInteger(count) && count>=0 && count<=3000,'invalid PR policy file inventory');
  assert.ok(Number.isSafeInteger(number) && number>0,'invalid PR number');
  const files=[];
  for (let page=1;files.length<count;page++) {
    const batch=await get(path+'pulls/'+number+'/files?per_page=100&page='+page);
    assert.ok(batch.length>0 && batch.length<=100,'incomplete PR policy file inventory');
    files.push(...batch);
  }
  assert.equal(files.length,count,'PR file inventory changed');
  assert.equal(new Set(files.map(file=>file.filename)).size,count,'duplicate PR policy file entries');
  if (!files.some(file=>isQualityPolicyFile(file.filename) || isQualityPolicyFile(file.previous_filename??''))) return null;
  const comparison=await get(path+'compare/'+base+'...'+source+'?per_page=1&page=2');
  const exerciseBase=comparison.merge_base_commit?.sha;
  assert.match(exerciseBase,sha,'Quality policy preflight has no common base');
  return {base,source,exerciseBase};
}

// Historic manual admission is used only when reading old evidence.
export async function reviewQualityWorkflowPr(pr,get,readAdmission=readReviewedWorkflowAdmission) {
  const change=await inspectQualityWorkflowProducerPr(pr,get);
  if (!change) return null;
  const {exerciseBase,...expected}=change;
  assert.equal(exerciseBase,expected.base,'historical owner review requires the exact base');
  const matches=[...String(pr.body ?? '').matchAll(/^Quality producer review: ([1-9]\d*)$/gm)];
  assert.equal(matches.length,1,'expected exactly one exact owner review locator');
  return readAdmission(matches[0][1],expected,get);
}
