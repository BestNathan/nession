// Read an immutable policy proposal as Git data. This preflight runs from the
// reviewing checkout and does not import any module from the inspected revision.
import assert from 'node:assert/strict';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {digest,repositoryGit} from '../../gates/lib/impact.mjs';
import {comparePolicies,loadQualityPolicy,workflow} from './quality-impact.mjs';

import {auditGateArchitecture,hasProtectedChromeRoute} from './gate-architecture.mjs';
import {planOutputs} from './quality-plan-outputs.mjs';

const components = {
  planner: ['scripts/ci/quality-plan.mjs','scripts/ci/quality-scope.mjs'],
  selector: ['scripts/ci/quality-impact.mjs','gates/lib/catalog.mjs','gates/lib/impact.mjs'],
  dispatch: [workflow,'scripts/ci/quality-execution.mjs'],
  producers: ['scripts/ci/quality-producers.mjs','scripts/ci/quality-lightweight.sh'],
  verifier: ['scripts/ci/quality-atomic-receipts.mjs','scripts/ci/quality-impact-receipts.mjs',
    'scripts/evidence/quality-attempt.mjs','scripts/evidence/reader.mjs'],
  runner: ['gates/run','gates/lib/common.sh'],
  obligations: ['gates/checks','gates/suites'],
};

const git = (root,...args) => repositoryGit(root,args).toString('utf8').trimEnd();

function inspectRouting(dispatch) {
  // A policy can change the workflow, but an unrecognized output mapping has
  // to be reviewed alongside a new version of this reader before qualification.
  const match = /^  scope:\n[\s\S]*?^    outputs:\n((?:      [^\n]+\n)+)    steps:$/m.exec(dispatch);
  assert.ok(match,'missing scope output contract');
  const sources = {base:'changed.outputs.base',head:'changed.outputs.head',policy:'policy.outputs.sha'};
  const optionalSources = {plan_attempt:'policy.outputs.plan_attempt'};
  for (const name of planOutputs) sources[name]='plan.outputs.'+name;
  const allowedSources = {...sources, ...optionalSources};
  const declared = new Set();
  for (const line of match[1].trimEnd().split('\n')) {
    const field = /^      (\w+): \$\{\{ steps\.(\w+\.outputs\.\w+) \}\}$/.exec(line);
    assert.ok(field,'unrecognized scope output declaration');
    assert.ok(!declared.has(field[1]),'duplicate scope output '+field[1]);
    assert.equal(field[2],allowedSources[field[1]],'wrong producer for '+field[1]);
    declared.add(field[1]);
  }
  const requiredDeclared = [...declared].filter(name => !Object.hasOwn(optionalSources, name)).sort();
  assert.deepEqual(requiredDeclared,Object.keys(sources).sort(),'incomplete scope output contract');
  for (const reference of dispatch.matchAll(/needs\.scope\.outputs\.(\w+)/g)) {
    assert.ok(declared.has(reference[1]),'undeclared scope output '+reference[1]);
  }
  return Object.fromEntries([...declared].sort().map(name => [name, allowedSources[name]]));
}

export function inspectBundle(root, revision) {
  assert.match(revision,/^[a-f0-9]{40}$/,'expected full policy commit SHA');
  assert.equal(git(root,'cat-file','-t',revision),'commit','policy revision must be a commit');
  const objects = {};
  for (const [role,paths] of Object.entries(components)) {
    const entries=git(root,'ls-tree',revision,'--',...paths).split('\n');
    objects[role]=paths.map(file=>{
      const row=entries.find(entry=>entry.split('\t')[1]===file);
      assert.ok(row,'missing '+role+' component '+file);
      const [mode,type,oid]=row.split('\t')[0].split(' ');
      const isTree=role==='obligations';
      assert.equal(type,isTree?'tree':'blob','special '+role+' component '+file);
      const executable=['gates/run','gates/lib/common.sh','scripts/ci/quality-lightweight.sh'].includes(file);
      assert.equal(mode,isTree?'040000':executable?'100755':'100644','unexpected mode for '+file);
      return {file,mode,oid};
    });
  }
  const schemaFile='scripts/ci/quality-plan-outputs.mjs';
  const schemaEntry=git(root,'ls-tree',revision,'--',schemaFile);
  if (schemaEntry) {
    const schema=/^100644 blob ([a-f0-9]{40})\t/.exec(schemaEntry);
    assert.ok(schema,'invalid output contract component');
    objects.outputSchema=[{file:schemaFile,mode:'100644',oid:schema[1]}];
  } else {
    assert.ok(!git(root,'show',revision+':scripts/ci/quality-plan.mjs').includes('./quality-plan-outputs.mjs'),
      'missing output contract module');
    objects.outputSchema=objects.planner.filter(entry=>entry.file==='scripts/ci/quality-plan.mjs');
  }
  const scopeFiles=['gates/lib/scope.mjs','gates/lib/scope-rust.mjs','gates/lib/scope-web.mjs'];
  const e2eScopeFile='gates/lib/scope-e2e.mjs';
  const scopeEntries=git(root,'ls-tree',revision,'--',...scopeFiles,e2eScopeFile).split('\n').filter(Boolean);
  if (scopeEntries.length) {
    const activeScopeFiles=[...scopeFiles];
    if (scopeEntries.some(entry=>entry.split('\t')[1]===e2eScopeFile)) {
      activeScopeFiles.push(e2eScopeFile);
    } else {
      assert.ok(!git(root,'show',revision+':gates/lib/scope.mjs').includes('./scope-e2e.mjs'),
        'missing scopeSelector component '+e2eScopeFile);
    }
    objects.scopeSelector=activeScopeFiles.map(file=>{
      const row=scopeEntries.find(entry=>entry.split('\t')[1]===file);
      assert.ok(row,'missing scopeSelector component '+file);
      const [mode,type,oid]=row.split('\t')[0].split(' ');
      assert.equal(type,'blob','special scopeSelector component '+file);
      assert.equal(mode,'100644','unexpected mode for '+file);
      return {file,mode,oid};
    });
  } else {
    assert.ok(!git(root,'show',revision+':scripts/ci/quality-plan.mjs').includes('gates/lib/scope.mjs'),
      'missing execution scope planner module');
  }
  const outputs=inspectRouting(git(root,'show',revision+':'+workflow));
  const manifest={schemaVersion:1,revision,tree:git(root,'rev-parse',revision+'^{tree}'),objects,outputs};
  return {...manifest,manifestDigest:digest(manifest)};
}

export function compareBundles(root,baselineSha,candidateSha) {
  const baseline=inspectBundle(root,baselineSha);
  const candidate=inspectBundle(root,candidateSha);
  const before=loadQualityPolicy(root,baselineSha);
  const after=loadQualityPolicy(root,candidateSha);
  const {blockers}=comparePolicies(before,after);
  // Ordinary PR planning can retain the old obligations via a union. Once a
  // new baseline is active that union disappears, so loss of a declared input
  // or change of mode requires a separate reviewed compatibility migration.
  const proposed=new Map(after.gates.map(gate=>[gate.id,gate]));
  for (const gate of before.gates) {
    const next=proposed.get(gate.id);
    if (!next) continue;
    if (gate.mode!==next.mode) blockers.push({id:gate.id,reason:'changed-match-mode'});
    const removed=gate.inputs.filter(input=>!next.inputs.includes(input));
    if (removed.length) blockers.push({id:gate.id,reason:'removed-declared-input',removed});
  }
  for (const problem of auditGateArchitecture(root, candidateSha, {
    requireChrome: hasProtectedChromeRoute(root, baselineSha),
    protectedGates: before.gates,
  })) {
    blockers.push({id:'gate-architecture',reason:problem});
  }
  return {schemaVersion:1,baseline,candidate,blockers};
}

if (process.argv[1] && path.resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  const [root,baseline,candidate]=process.argv.slice(2);
  const result=compareBundles(root,baseline,candidate);
  console.log(JSON.stringify(result,null,2));
  if (result.blockers.length) process.exitCode=1;
}
