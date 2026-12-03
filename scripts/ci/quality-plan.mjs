// Executed exclusively from the protected policy checkout. Candidate catalog,
// suites, and changes are read as immutable Git data.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {readCatalog,readSuite} from '../../gates/lib/catalog.mjs';
import {changedPaths,digest,planFromTree,repositoryGit,withPolicyTree} from '../../gates/lib/impact.mjs';
import {comparePolicies,inlineObligations,qualifyPlans,workflow} from './quality-impact.mjs';
import {approvedGroupSteps,scheduleGateJobs} from './quality-execution.mjs';
import {qualityProfiles} from './quality-scope.mjs';
import {producerScope,qualityFlags} from './quality-producers.mjs';

const sorted = values => [...new Set(values)].sort();
const git = (root,...args) => repositoryGit(root,args).toString('utf8').trim();

export function loadQualityPolicy(root,sha) {
  return withPolicyTree(root,sha,tree => {
    const {gates} = readCatalog(tree);
    const ids = new Set(gates.map(g=>g.id));
    const suites = Object.create(null);
    for (const file of fs.readdirSync(path.join(tree,'gates/suites')).sort()) {
      const name = file.slice(0,-6);
      const suite = readSuite(tree,name);
      assert.ok(suite.every(id=>ids.has(id)),'unregistered Gate in suite '+name);
      suites[name] = suite;
    }
    for (const name of qualityProfiles) assert.ok(suites[name], 'missing protected Quality profile '+name);
    return {gates,suites,consumers:[{suites:qualityProfiles,ids:[]}]};
  });
}

export function atomicQualityPlan({policyRoot,sourceRoot,policySha,base,head,repo,event,runId,attempt}) {
  assert.match(repo,/^[\w.-]+\/[\w.-]+$/);
  assert.ok(['push','pull_request'].includes(event),'unsupported source event');
  for (const id of [runId,attempt]) assert.match(id,/^[1-9]\d*$/);
  for (const sha of [policySha,base,head]) assert.match(sha,/^[a-f0-9]{40}$/);
  assert.equal(git(policyRoot,'rev-parse','HEAD'),policySha,'policy checkout moved');
  assert.equal(git(sourceRoot,'rev-parse','HEAD'),head,'source checkout moved');
  const paths = changedPaths(sourceRoot,base,head);
  const original = loadQualityPolicy(policyRoot,policySha);
  const target = loadQualityPolicy(sourceRoot,head);
  const comparison = comparePolicies(original,target);
  assert.deepEqual(comparison.blockers,[],'incompatible policy migration: '+JSON.stringify(comparison.blockers));
  const planFor = (root,sha,policy) => {
    const ids = policy.gates.filter(g=>paths.includes('gates/checks/'+g.id+'.sh')).map(g=>g.id);
    return planFromTree({policyRoot:root,policySha:sha,sourceRoot,repo,context:event,
      base,head,suites:qualityProfiles,ids});
  };
  const baseline = planFor(policyRoot,policySha,original);
  const candidate = planFor(sourceRoot,head,target);
  const allIds = sorted([...baseline.decisions,...candidate.decisions].map(d=>d.id));
  // A change to the dispatch implementation qualifies every candidate. It
  // cannot make a narrower catalog authoritative before protected activation.
  if (paths.includes(workflow)) {
    comparison.changes.push(...allIds.map(id=>({id,reason:'quality-dispatch-change'})));
  }
  const {selectedIds,groups} = qualifyPlans(baseline,candidate,comparison,target);
  const registered = new Set(qualityProfiles.flatMap(name=>original.suites[name]));
  const dispatch = git(policyRoot,'show',policySha+':'+workflow);
  const matrix = scheduleGateJobs(groups,registered,approvedGroupSteps(dispatch));
  assert.ok(matrix.include.length<=256,'plan exceeds GitHub matrix capacity');
  const emptyIntegration = baseline.decisions.some(d=>d.reason==='empty-integration-policy');
  const producers = producerScope(paths,emptyIntegration);
  const selected = groups.flatMap(g=>g.ids.map(id=>({id,requires:g.requires,decision:'required'})));
  const flags = qualityFlags(selected,producers.flags);
  const exists = file => git(sourceRoot,'ls-tree',head,'--',file).startsWith('100');
  const inline = inlineObligations(flags,event,exists);
  const report = {schemaVersion:1,enforcement:'atomic',repo,event,runId,attempt,base,head,policySha,
    baseline,candidate,comparison,selectedIds,groups,matrix,producerDecisions:producers.decisions,flags,inline};
  return {...report,reportDigest:digest(report)};
}

// Actions evaluates step env expressions even for skipped legacy steps.
export function qualityJobOutputs(report) {
  return {...report.flags,atomic:true,has_gates:report.selectedIds.length>0,
    matrix:JSON.stringify(report.matrix),receipt_digest:report.reportDigest,bootstrap:'{}'};
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [sourceRoot,output] = process.argv.slice(2);
  const {policy:policySha,base,head}=JSON.parse(process.env.QUALITY_SCOPE);
  const {GITHUB_REPOSITORY:repo,GITHUB_EVENT_NAME:event,GITHUB_RUN_ID:runId,GITHUB_RUN_ATTEMPT:attempt}=process.env;
  const identity = {policySha,base,head,repo,event,runId,attempt};
  try {
    const report = atomicQualityPlan({...identity,policyRoot:fileURLToPath(new URL('../../',import.meta.url)),sourceRoot});
    fs.writeFileSync(output,JSON.stringify(report)+'\n');
    const outputs = qualityJobOutputs(report);
    fs.appendFileSync(process.env.GITHUB_OUTPUT,Object.entries(outputs).map(([k,v])=>k+'='+v+'\n').join(''));
    console.log('Quality atomic plan: '+JSON.stringify({...identity,selected:report.selectedIds.length,digest:report.reportDigest}));
  } catch (error) {
    fs.writeFileSync(output,JSON.stringify({...identity,enforcement:'planning-error',error:String(error.message).slice(0,2048)}));
    console.error('Quality planning failed:',error.message);
    process.exitCode=2;
  }
}
