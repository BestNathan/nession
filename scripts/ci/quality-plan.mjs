// Executed exclusively from the protected policy checkout. Candidate catalog,
// suites, and changes are read as immutable Git data.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {changedPaths,digest,planFromTree,repositoryGit} from '../../gates/lib/impact.mjs';
import {planExecutionScopes} from '../../gates/lib/scope.mjs';
import {changedPolicyDefinitions,comparePolicies,loadQualityPolicy,inlineObligations,qualifyPlans,workflow} from './quality-impact.mjs';
import {approvedGroupSteps,scheduleGateJobs} from './quality-execution.mjs';
import {qualityProfiles} from './quality-scope.mjs';
import {auditGateArchitecture,hasProtectedChromeRoute} from './gate-architecture.mjs';
import {producerScope,qualityFlags} from './quality-producers.mjs';

import {failedQualityPlan,qualityJobOutputs} from './quality-plan-outputs.mjs';
export {qualityJobOutputs};

const sorted = values => [...new Set(values)].sort();
const git = (root,...args) => repositoryGit(root,args).toString('utf8').trim();

export function atomicQualityPlan(input) {
  const {policyRoot,sourceRoot,policySha,head} = input;
  assert.equal(git(policyRoot,'rev-parse','HEAD'),policySha,'policy checkout moved');
  assert.equal(git(sourceRoot,'rev-parse','HEAD'),head,'source checkout moved');
  return planFromRevisions(input);
}

// Independent qualification uses trusted planner code and reads both policy
// and source revisions as Git objects, without running the baseline planner.
export function planFromRevisions({policyRoot,sourceRoot,policySha,base,head,repo,event,runId,attempt,baselinePolicy}) {
  assert.match(repo,/^[\w.-]+\/[\w.-]+$/);
  assert.ok(['push','pull_request'].includes(event),'unsupported source event');
  for (const id of [runId,attempt]) assert.match(id,/^[1-9]\d*$/);
  for (const sha of [policySha,base,head]) assert.match(sha,/^[a-f0-9]{40}$/);
  if (baselinePolicy!==undefined) assert.match(baselinePolicy,/^[a-f0-9]{40}$/,'invalid baseline policy');
  const paths = changedPaths(sourceRoot,base,head);
  // A registry activation exercise qualifies the candidate against the policy
  // it would replace. A Gate declaration already merged into Main after that
  // protected baseline is still an unqualified change, so the comparison owner
  // is that baseline rather than the candidate itself.
  const original = loadQualityPolicy(policyRoot,baselinePolicy??policySha);
  const target = loadQualityPolicy(sourceRoot,head);
  const comparison = comparePolicies(original,target);
  assert.deepEqual(comparison.blockers,[],'incompatible policy migration: '+JSON.stringify(comparison.blockers));
  // An exact candidate exercise runs the candidate policy against its own
  // commit. Classify changed definitions against the exercise base in that case.
  const definitionPolicy = event === 'pull_request' && policySha === head ? base : policySha;
  const definitions = changedPolicyDefinitions(paths,{policyRoot,policySha:definitionPolicy,sourceRoot,head});
  const planFor = (root,sha,policy) => {
    const ids = policy.gates.filter(g=>definitions.has('gates/checks/'+g.id+'.sh')).map(g=>g.id);
    return planFromTree({policyRoot:root,policySha:sha,sourceRoot,repo,context:event,
      base,head,suites:qualityProfiles,ids});
  };
  const baseline = planFor(policyRoot,policySha,original);
  const candidate = planFor(sourceRoot,head,target);
  // A candidate can replace its own checker or policy, but the protected
  // planner still validates its execution routes using the protected contract.
  if (baseline.decisions.some(decision => decision.id === 'gate-architecture' && decision.decision === 'required')) {
    const problems = auditGateArchitecture(sourceRoot, head, {
      requireChrome: hasProtectedChromeRoute(policyRoot, baselinePolicy ?? policySha),
      protectedGates: original.gates,
    });
    assert.deepEqual(problems, [], 'Gate architecture: ' + problems.join('\n'));
  }
  const allIds = sorted([...baseline.decisions,...candidate.decisions].map(d=>d.id));
  // A change to the dispatch implementation qualifies every candidate. It
  // cannot make a narrower catalog authoritative before protected activation.
  if (definitions.has(workflow)) {
    comparison.changes.push(...allIds.map(id=>({id,reason:'quality-dispatch-change'})));
  }
  const {selectedIds,groups} = qualifyPlans(baseline,candidate,comparison,target);
  const registered = new Set(qualityProfiles.flatMap(name=>original.suites[name]));
  const dispatch = git(policyRoot,'show',policySha+':'+workflow);
  const matrix = scheduleGateJobs(groups,registered,approvedGroupSteps(dispatch));
  assert.ok(matrix.include.length<=256,'plan exceeds GitHub matrix capacity');
  const emptyIntegration = baseline.decisions.some(d=>d.reason==='empty-integration-policy');
  const executionScopes = planExecutionScopes({
    sourceRoot,
    base,
    head,
    paths,
    diffStatus: 'verified',
    emptyIntegration,
    forceFull: definitions.has(workflow),
    forceReason: definitions.has(workflow) ? 'quality-dispatch-change' : null,
  });
  const producers = producerScope(paths,emptyIntegration);
  const selected = groups.flatMap(g=>g.ids.map(id=>({id,requires:g.requires,decision:'required'})));
  const flags = qualityFlags(selected,producers.flags);
  const exists = file => git(sourceRoot,'ls-tree',head,'--',file).startsWith('100');
  const inline = inlineObligations(flags,event,exists);
  const report = {schemaVersion:1,enforcement:'atomic',repo,event,runId,attempt,base,head,policySha,
    ...(baselinePolicy && {baselinePolicy}),
    baseline,candidate,comparison,selectedIds,groups,matrix,producerDecisions:producers.decisions,flags,inline,
    executionScopes,scopeDigest:executionScopes.scopeDigest};
  return {...report,reportDigest:digest(report)};
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [sourceRoot,output] = process.argv.slice(2);
  const {GITHUB_REPOSITORY:repo,GITHUB_EVENT_NAME:event,GITHUB_RUN_ID:runId,GITHUB_RUN_ATTEMPT:attempt,
    QUALITY_BASELINE_POLICY:baselinePolicy}=process.env;
  const identity = {repo,event,runId,attempt};
  let report, outputs;
  try {
    const {policy:policySha,base,head}=JSON.parse(process.env.QUALITY_SCOPE);
    Object.assign(identity,{policySha,base,head});
    report = atomicQualityPlan({...identity,policyRoot:fileURLToPath(new URL('../../',import.meta.url)),sourceRoot,
      ...(baselinePolicy && {baselinePolicy})});
    outputs = qualityJobOutputs(report);
    console.log('Quality atomic plan: '+JSON.stringify({...identity,selected:report.selectedIds.length,digest:report.reportDigest}));
  } catch (error) {
    report = failedQualityPlan(identity,error);
    outputs = qualityJobOutputs(report);
    console.error('Quality planning failed:',error.message);
    process.exitCode=2;
  }
  fs.writeFileSync(output,JSON.stringify(report)+'\n');
  fs.appendFileSync(process.env.GITHUB_OUTPUT,Object.entries(outputs).map(([k,v])=>k+'='+v+'\n').join(''));
}
