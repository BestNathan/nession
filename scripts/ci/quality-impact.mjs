// Trusted Quality shadow planner. All target declarations and workflow consumers
// are read as Git blobs. No target module, shell or package is loaded here.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {capabilities, readCatalog, readSuite} from '../../gates/lib/catalog.mjs';
import {changedPaths, digest, planFromTree, repositoryGit, withPolicyTree} from '../../gates/lib/impact.mjs';

import {qualityProfiles} from './quality-scope.mjs';

export const workflow = '.github/workflows/ci-quality.yml';
export const producerFiles = [workflow,'gates/run','gates/lib/common.sh'];
const families = {
  'rust-check': 'rust', 'web-tests': 'web', 'tooling-check': 'tooling',
  'workflow-check': 'workflow', 'instruction-check': 'instruction',
};
const sorted = values => [...new Set(values)].sort();
const difference = (left, right) => left.filter(value => !right.includes(value));
const git = (root,...args) => repositoryGit(root,args).toString('utf8');

// A staging integration can change a path relative to its own base by adopting
// a byte-identical protected object. Independent qualification applies only to
// definitions the candidate actually changes relative to the trusted policy.
export function changedPolicyDefinitions(paths, {policyRoot,policySha,sourceRoot,head}) {
  const touched = paths.filter(file => file === workflow || /^gates\/checks\/[a-z0-9-]+\.sh$/.test(file));
  if (!touched.length) return new Set();
  const entries = (root,sha) => new Map(git(root,'ls-tree','-z',sha,'--',...touched)
    .split('\0').filter(Boolean).map(row=>{
      const split = row.indexOf('\t');
      return [row.slice(split+1),row.slice(0,split)];
    }));
  const protectedEntries = entries(policyRoot,policySha);
  const candidateEntries = entries(sourceRoot,head);
  return new Set(touched.filter(file=>protectedEntries.get(file)!==candidateEntries.get(file)));
}

// Audit the literal production consumers instead of assuming the historical
// aggregate quality or quality-web profiles enumerate every enforced invariant.
export function gateConsumers(yaml) {
  const consumers = [];
  let job;
  for (const line of yaml.split('\n')) {
    const jobHeader = /^  ([a-z][a-z0-9-]*):$/.exec(line);
    if (jobHeader) job = jobHeader[1];
    if (!line.includes('./gates/run') || line.trimStart().startsWith('#')) continue;
    const call = /^\s*(?:run: )?\.\/gates\/run ((?:--suite )?[a-z0-9-]+(?: [a-z0-9-]+)*)\s*$/.exec(line);
    assert.ok(call && Object.hasOwn(families,job), 'unrecognized Quality Gate consumer in ' + job);
    const args = call[1].split(' ');
    const suite = args[0] === '--suite';
    assert.ok(!suite || args.length === 2, 'expected one literal suite');
    consumers.push({job, suites: suite ? [args[1]] : [], ids: suite ? [] : args});
  }
  for (const job of Object.keys(families)) {
    assert.ok(consumers.some(call => call.job === job), 'missing Quality consumer ' + job);
  }
  return consumers;
}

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
    const coreProfiles = qualityProfiles.filter(name => name !== 'quality-native');
    for (const name of coreProfiles) assert.ok(suites[name], 'missing protected Quality profile '+name);
    const activeProfiles = qualityProfiles.filter(name => Boolean(suites[name]));
    return {gates,suites,consumers:[{suites:activeProfiles,ids:[]}]};
  });
}

function readPolicy(root, sha) {
  const consumers = gateConsumers(git(root, 'show', sha + ':' + workflow));
  return withPolicyTree(root, sha, tree => {
    const {gates} = readCatalog(tree);
    const suites = {};
    for (const name of fs.readdirSync(path.join(tree,'gates/suites')).sort()) {
      if (!name.endsWith('.gates')) continue;
      const suite = name.slice(0, -6);
      suites[suite] = readSuite(tree, suite);
      for (const id of suites[suite]) assert.ok(gates.some(g => g.id === id), 'unknown suite Gate ' + id);
    }
    return {gates, suites, consumers};
  });
}

function expand(policy, calls) {
  return sorted(calls.flatMap(({ids, suites}) => [
    ...ids, ...suites.flatMap(name => {
      assert.ok(Object.hasOwn(policy.suites,name), 'unknown Quality suite ' + name);
      return policy.suites[name];
    }),
  ]));
}

export function comparePolicies(baseline, candidate) {
  const blockers = [];
  const changes = [];
  const oldGates = new Map(baseline.gates.map(gate => [gate.id, gate]));
  const newGates = new Map(candidate.gates.map(gate => [gate.id, gate]));
  for (const [id, original] of oldGates) {
    const proposed = newGates.get(id);
    if (!proposed) {
      blockers.push({id, reason: 'removed-gate'});
      continue;
    }
    const removed = difference(original.requires, proposed.requires);
    if (removed.length) blockers.push({id, reason:'removed-capability', removed});
    if (original.mode !== proposed.mode ||
        digest(sorted(original.inputs)) !== digest(sorted(proposed.inputs)) ||
        digest(sorted(original.requires)) !== digest(sorted(proposed.requires))) {
      changes.push({id, reason: 'declaration-change'});
    }
  }
  const registered = new Set(Object.values(candidate.suites).flat());
  for (const {id} of candidate.gates) {
    if (oldGates.has(id)) continue;
    changes.push({id,reason:'new-gate'});
    if (!registered.has(id)) blockers.push({id, reason:'unregistered-new-gate'});
  }
  for (const [suite,ids] of Object.entries(candidate.suites)) {
    for (const id of difference(ids,baseline.suites[suite] ?? [])) {
      changes.push({id,suite,reason:'added-suite-obligation'});
    }
  }
  for (const [suite, ids] of Object.entries(baseline.suites)) {
    for (const id of difference(ids,candidate.suites[suite] ?? [])) {
      blockers.push({id, suite, reason:'removed-suite-obligation'});
    }
  }
  for (const id of difference(expand(baseline,baseline.consumers),expand(candidate,candidate.consumers))) {
    blockers.push({id,reason:'removed-quality-consumer'});
  }
  return {blockers, changes};
}

export function qualifyPlans(baseline, candidate, comparison, catalog) {
  const ids = sorted([...baseline.selectedIds, ...candidate.selectedIds,
    ...comparison.changes.map(change => change.id)]);
  const declared = new Map(catalog.gates.map(g => [g.id, g.requires]));
  const groups = new Map();
  for (const id of ids) {
    // A candidate can add required setup. Its changes cannot remove setup
    // specified by a trusted selected Gate or change the OS of its old proof.
    const baselineDecision = baseline.decisions.find(d => d.id === id);
    const requires = sorted([...(baselineDecision?.requires ?? []), ...(declared.get(id) ?? [])]);
    assert.ok(requires.length && requires.every(cap => capabilities.includes(cap)), 'unknown Gate setup for ' + id);
    assert.ok(!(requires.includes('linux') && requires.includes('native-macos')), 'incompatible OS capabilities for '+id);
    const os = requires.includes('native-macos') ? 'macos-arm64' : 'linux';
    const key = [os, ...requires].join(',');
    if (!groups.has(key)) groups.set(key,{os, requires, ids:[]});
    groups.get(key).ids.push(id);
  }
  return {selectedIds:ids, groups:[...groups.values()]};
}

// The checked workflow retains ownership of these independent producer steps.
// These records describe obligations alongside Gate IDs for shadow comparison.
const producers = [
  ['actionlint','workflow-check','workflow',['Validate changed Actions YAML and expressions with pinned actionlint']],
  ['controller-negative-contracts','workflow-check','workflow',['Validate trusted Controller and Store negative contracts']],
  ['ws-runtime-baseline','rust-check','rust',['Capture the WS runtime baseline for this exact head','Publish the WS runtime baseline artifact','Record the WS runtime baseline in the run summary']],
  ['native-runtime','native-macos-check','native',['Record target OS and architecture','Ensure tmux','Native macOS process-discovery regression (release)','Native macOS process-discovery first-attempt repeat (30x)','Build release native binaries','Native release-mode runtime fixture']],
  ['analytics-grammars','tooling-check','analytics',['Verify locked native repository analytics grammars'],'scripts/repository-analytics/parser-deps/package-lock.json'],
  ['analytics-verification','tooling-check','analytics',['Compare real repository revision with independent LOC tools','Preserve independent repository analytics verification'],'scripts/repository-analytics/verify-real.mjs'],
  ['web-aggregate','web-check',null,['Enforce applicable Quality results at the stable check name']],
  ['main-web-dist','web-dist','web',['Build verified main Web dist','Pack exact-SHA Web dist','Publish exact-SHA Web dist transport']],
];
export function inlineObligations(scope,event,exists) {
  return producers.map(([id,job,family,steps,source]) => {
    const key = {actionlint:'actionlint','controller-negative-contracts':'controller','ws-runtime-baseline':'ws_baseline'}[id];
    const required = (!family || (key && key in scope ? scope[key] : scope[family])) &&
      (family !== 'analytics' || (scope.tooling && exists(source))) &&
      (job !== 'web-dist' || event === 'push');
    return {id,job,steps,decision:required ? 'required' : 'not_applicable'};
  });
}

export function qualityShadow({policyRoot, sourceRoot, scope, repo, event, runId, attempt}) {
  assert.ok(['push','pull_request'].includes(event), 'unsupported Quality event');
  assert.match(repo,/^[\w.-]+\/[\w.-]+$/);
  assert.match(runId,/^[1-9]\d*$/);
  assert.match(attempt,/^[1-9]\d*$/);
  const {policy:policySha, base, head} = scope;
  for (const sha of [base,head,policySha]) assert.match(sha,/^[a-f0-9]{40}$/);
  assert.equal(git(policyRoot,'rev-parse','HEAD').trim(),policySha,'policy checkout moved');
  assert.equal(git(sourceRoot,'rev-parse','HEAD').trim(),head,'source checkout moved');
  const selected = {};
  for (const name of [...Object.values(families),'native','analytics']) {
    assert.ok(['true','false'].includes(scope[name]), 'missing legacy decision ' + name);
    selected[name] = scope[name] === 'true';
  }
  const identity = {repo,event,base,head,policySha,runId,attempt};
  const options = {sourceRoot, base, head, repo, context:event};
  // A changed Gate also qualifies independently if its normal consumers live
  // outside Quality (e.g. a release-only Gate).
  const files = changedPolicyDefinitions(changedPaths(sourceRoot,base,head),
    {policyRoot,policySha,sourceRoot,head});
  const changedGateIds = policy => policy.gates.filter(({id}) => files.has('gates/checks/'+id+'.sh')).map(g => g.id);
  const planFor = (root,sha,policy) => planFromTree({...options,policyRoot:root,policySha:sha,
    suites: sorted(policy.consumers.flatMap(c => c.suites)), ids: sorted([...policy.consumers.flatMap(c => c.ids),...changedGateIds(policy)])});
  const original = readPolicy(policyRoot,policySha);
  const baseline = planFor(policyRoot,policySha,original);
  const exists = file => git(sourceRoot,'ls-tree',head,'--',file).startsWith('100');
  const inline = inlineObligations(selected,event,exists);
  const producerChanges = producerFiles.filter(file =>
    git(policyRoot,'ls-tree',policySha,'--',file) !== git(sourceRoot,'ls-tree',head,'--',file));
  const report = {schemaVersion:1, producerChanges, enforcement:'legacy', ...identity, baseline, inline};
  try {
    const target = readPolicy(sourceRoot,head);
    const candidate = planFor(sourceRoot,head,target);
    const comparison = comparePolicies(original,target);
    // The candidate workflow cannot remove or redefine an inline producer,
    // change a conditional, or make a new runner its own trusted authority.
    for (const file of producerChanges) comparison.blockers.push({file,reason:'changed-quality-producer'});
    const legacyJobs = Object.entries(families).map(([job,family]) => ({
      job,required:selected[family],ids:selected[family] ? expand(target,target.consumers.filter(c => c.job === job)) : [],
    }));
    const legacyIds = sorted(legacyJobs.flatMap(j => j.ids));
    const qualified = qualifyPlans(baseline,candidate,comparison,target);
    const shadowOnly = difference(qualified.selectedIds,legacyIds);
    const legacyOnly = difference(legacyIds,qualified.selectedIds);
    Object.assign(report,{shadowStatus:comparison.blockers.length ? 'migration-blocked' : 'compared',
      candidate, comparison, qualified, legacyIds, legacyJobs, shadowOnly, legacyOnly});
  } catch (error) {
    // A historical source may predate declarations. Its unavailable candidate
    // plan vetoes cutover. No Gate is marked N/A and legacy jobs still run.
    Object.assign(report,{shadowStatus:'candidate-unavailable',error:String(error.message).slice(0,2048)});
  }
  return {...report,reportDigest:digest(report)};
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [command, sourceRoot, output] = process.argv.slice(2);
  assert.ok(command === 'shadow' && sourceRoot && output, 'usage: quality-impact.mjs shadow SOURCE_ROOT OUTPUT');
  const scope = JSON.parse(process.env.QUALITY_SCOPE);
  const {GITHUB_REPOSITORY:repo,GITHUB_RUN_ID:runId,GITHUB_RUN_ATTEMPT:attempt,GITHUB_EVENT_NAME:event} = process.env;
  try {
    const report = qualityShadow({policyRoot:path.resolve(path.dirname(fileURLToPath(import.meta.url)),'../..'),
      sourceRoot,scope,repo,runId,attempt,event});
    fs.writeFileSync(output,JSON.stringify(report)+'\n');
    fs.appendFileSync(process.env.GITHUB_OUTPUT,'receipt_digest='+report.reportDigest+'\n');
    console.log('Quality impact shadow: '+JSON.stringify({policy:report.policySha,head:report.head,
      status:report.shadowStatus,baseline:report.baseline.selectedIds.length,legacy:report.legacyIds?.length,
      shadow:report.qualified?.selectedIds.length,digest:report.reportDigest}));
  } catch (error) {
    const failure = {schemaVersion:1,enforcement:'legacy',shadowStatus:'baseline-planning-error',
      repo,event,runId,attempt,policySha:scope.policy,base:scope.base,head:scope.head,
      error:String(error.message).slice(0,2048)};
    fs.writeFileSync(output,JSON.stringify(failure)+'\n');
    console.error('Quality baseline planning failed');
    process.exitCode = 2;
  }
}
