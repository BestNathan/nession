import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {fileURLToPath,pathToFileURL} from 'node:url';
import {execFile,execFileSync} from 'node:child_process';
import {promisify} from 'node:util';
import test from 'node:test';
import {atomicQualityPlan,planFromRevisions,qualityJobOutputs} from './quality-plan.mjs';
import {verifyPlannerExercise} from './quality-plan-qualification.mjs';
import {APPROVED_GATE_MIGRATIONS,compareBundles,evaluateGateMigration,inspectBundle} from './quality-plan-bundle.mjs';
import {qualityProfiles} from './quality-scope.mjs';
import {digest,repositoryGit} from '../../gates/lib/impact.mjs';
import {producerScope} from './quality-producers.mjs';
import {classifyPolicyCandidate,classifyPolicyEdits} from './quality-policy-eligibility.mjs';

const root = fileURLToPath(new URL('../../',import.meta.url));
const env = Object.fromEntries(Object.entries(process.env).filter(([key])=>!key.startsWith('GIT_')));
const fixtureIdentity = ['-c','user.name=Fixture','-c','user.email=fx@example.invalid'];
const git = (dir,...args)=>execFileSync('git',['-C',dir,...args],{
  env:{...env,GIT_CONFIG_GLOBAL:os.devNull,GIT_CONFIG_NOSYSTEM:'1'},encoding:'utf8',stdio:'pipe',
}).trim();

function fixture(t) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(),'quality-atomic-plan-'));
  t.after(()=>fs.rmSync(tmp,{recursive:true,force:true}));
  const trusted=path.join(tmp,'trusted'),source=path.join(tmp,'source');
  fs.mkdirSync(trusted);
  for(const name of ['checks','suites']) {
    fs.cpSync(path.join(root,'gates',name),path.join(trusted,'gates',name),{recursive:true});
  }
  const workflow='.github/workflows/ci-quality.yml';
  fs.mkdirSync(path.join(trusted,path.dirname(workflow)),{recursive:true});
  fs.copyFileSync(path.join(root,workflow),path.join(trusted,workflow));
  git(trusted,'init','-q');
  const commit = dir=>{
    git(dir,'add','.');
    git(dir,...fixtureIdentity,'commit','-qm','fixture');
    return git(dir,'rev-parse','HEAD');
  };
  const policySha=commit(trusted);
  git(tmp,'clone','-q',trusted,source);
  const plan = (base=policySha) => atomicQualityPlan({policyRoot:trusted,sourceRoot:source,policySha,base,
    head:git(source,'rev-parse','HEAD'),repo:'fixture/nession',event:'pull_request',runId:'3',attempt:'1'});
  const write = (file,data)=>{
    fs.mkdirSync(path.dirname(path.join(source,file)),{recursive:true});
    fs.writeFileSync(path.join(source,file),data);
  };
  return {trusted,source,plan,commit:()=>commit(source),write};
}

test('exact tooling impact drives capability setup and independent artifact obligations',t=>{
  const {plan,commit,write}=fixture(t);
  write('scripts/evidence/providers/ci-actions.mjs','// fixture');
  write('.github/workflows/e2e-full-failure-ingest.yml','# fixture');
  commit();
  const report=plan();
  assert.equal(report.enforcement,'atomic');
  // Every legacy step can evaluate fromJSON before GitHub applies its condition.
  const outputs=qualityJobOutputs(report);
  assert.deepEqual(JSON.parse(outputs.bootstrap),{});
  assert.deepEqual(JSON.parse(outputs.matrix),report.matrix);
  assert.equal(outputs.receipt_digest,report.reportDigest);
  const seal=({reportDigest:unused,...payload})=>({...payload,reportDigest:digest(payload)});
  const {web,...missingWeb}=report.flags;
  assert.throws(()=>qualityJobOutputs(seal({...report,flags:missingWeb})),/incomplete Quality applicability/);
  assert.throws(()=>qualityJobOutputs(seal({...report,flags:{...report.flags,web:String(web)}})),/invalid web applicability/);
  assert.throws(()=>qualityJobOutputs({...report,reportDigest:'0'.repeat(64)}),/invalid Quality plan digest/);
  assert.throws(()=>qualityJobOutputs(seal({...report,matrix:{include:[]}})),/matrix and selected Gates differ/);

  assert.ok(report.selectedIds.includes('evidence-architecture'));
  assert.ok(report.selectedIds.includes('tmux-socket-isolation'));
  assert.equal(new Set(report.selectedIds).size,report.selectedIds.length);
  for(const item of report.matrix.include) {
    assert.ok(!item.requires.includes('cargo')&&!item.requires.includes('web-deps'));
  }
  assert.ok(report.matrix.include.length < report.selectedIds.length);
  assert.deepEqual(report.matrix.include.flatMap(item=>item.ids).sort(),report.selectedIds);
  assert.deepEqual(report.baseline.suites,qualityProfiles);
  assert.deepEqual(report,plan());
  assert.equal(report.flags.actionlint,true);
  assert.equal(report.flags.ws_baseline,false);
  assert.equal(report.flags.web,false);
  assert.equal(report.flags.native,false);
  assert.equal(report.inline.find(o=>o.id==='ws-runtime-baseline').decision,'not_applicable');
  write('crates/nession-runtime/src/lib.rs','// real Git diff');
  write('web/src/App.tsx','// positive');
  commit();
  const mixed=plan();
  for(const id of ['rust-test-unit','web-test-unit']) assert.ok(mixed.selectedIds.includes(id));
  for(const flag of ['rust','web','native','ws_baseline']) assert.equal(mixed.flags[flag],true);
  assert.equal(mixed.inline.find(o=>o.id==='ws-runtime-baseline').decision,'required');
});

test('Web quality requires canonical coverage only when its inputs apply', t => {
  const { plan, commit, write, source } = fixture(t);
  const base = git(source, 'rev-parse', 'HEAD');
  write('web/src/App.tsx', '// Web-only input');
  const webHead = commit();
  const web = plan(base);
  assert.ok(web.selectedIds.includes('web-coverage'));
  assert.ok(web.selectedIds.includes('web-test-unit'));
  assert.ok(web.selectedIds.includes('web-test-integration'));
  assert.equal(web.flags.web, true);
  assert.ok(web.groups.some(group => group.ids.includes('web-coverage') && group.requires.includes('web-deps')));

  git(source, 'checkout', '--detach', base);
  write('crates/nession-runtime/src/lib.rs', '// Rust-only input');
  commit();
  assert.ok(!plan(base).selectedIds.includes('web-coverage'));

  git(source, 'checkout', '--detach', base);
  write('scripts/evidence/providers/ci-actions.mjs', '// Tooling-only input');
  commit();
  assert.ok(!plan(base).selectedIds.includes('web-coverage'));

  git(source, 'checkout', '--detach', webHead);
  const suite = 'gates/suites/quality-web-ci.gates';
  write(suite, fs.readFileSync(path.join(source, suite), 'utf8').replace(/^web-coverage\n/m, ''));
  commit();
  assert.throws(() => plan(base), /removed-suite-obligation/);

  // The live suite is a coverage Gate input. An exact policy exercise on
  // a suite-only change must independently qualify this required Gate.
  git(source, 'checkout', '--detach', base);
  write(suite, fs.readFileSync(path.join(source, suite), 'utf8') + '# Coverage route exercise\n');
  const suiteHead = commit();
  const baseline = plan(base);
  const reference = atomicQualityPlan({ policyRoot: source, sourceRoot: source,
    policySha: suiteHead, base, head: suiteHead, repo: 'fixture/nession',
    event: 'pull_request', runId: '3', attempt: '1' });
  assert.ok(reference.selectedIds.includes('web-coverage'));
  const outputs = Object.fromEntries(Object.entries(qualityJobOutputs(reference)).map(([key, value]) => [key, String(value)]));
  verifyPlannerExercise(reference, reference, outputs, baseline);
});

test('protected architecture rejects a candidate shadow route even with a replacement checker',t=>{
  const {plan,commit,write}=fixture(t);
  const checker='scripts/ci/gate-architecture.mjs';
  write(checker,'process.exit(0);');
  commit();
  assert.ok(plan().selectedIds.includes('gate-architecture'));
  write('.github/actions/shadow/action.yml',
    'runs:\n  using: composite\n  steps:\n    - run: bash scripts/ci/chrome-linux-canary/run.sh\n      shell: bash\n');
  commit();
  assert.throws(()=>plan(),/legacy adapter referenced outside its reviewed entrypoint/);
});

test('candidate Gate command metadata cannot erase a protected reusable check signature',t=>{
  const {source,plan,commit,write}=fixture(t);
  const gate='gates/checks/runtime-image-tools.sh';
  const original=fs.readFileSync(path.join(source,gate),'utf8');
  const altered=original.replace("GATE_COMMAND='node scripts/runtime-image-tools.mjs'",
    "GATE_COMMAND='node scripts/other.mjs'");
  assert.notEqual(altered,original);
  write(gate,altered);
  write('.github/workflows/ci-shadow.yml','        run: node scripts/runtime-image-tools.mjs\n');
  commit();
  assert.throws(()=>plan(),/standalone reusable check node scripts\/runtime-image-tools.mjs/);
});

test('an integration of already protected Gate and dispatch objects keeps their original CI scope',t=>{
  const {trusted,plan,commit,write}=fixture(t);
  const hook='gates/checks/dev-workspace-push.sh';
  const dispatch='.github/workflows/ci-quality.yml';
  const protectedHook=fs.readFileSync(path.join(trusted,hook),'utf8');
  const protectedDispatch=fs.readFileSync(path.join(trusted,dispatch),'utf8');
  write(hook,protectedHook+'\n# Historical staging Gate\n');
  write(dispatch,protectedDispatch+'\n# Historical staging dispatch\n');
  const stagingBase=commit();

  write(hook,protectedHook);
  write(dispatch,protectedDispatch);
  write('scripts/check-dev-workspace.sh','# integration input');
  commit();
  const adopted=plan(stagingBase);
  assert.ok(adopted.selectedIds.includes('dev-workspace-selftest'));
  assert.ok(!adopted.selectedIds.includes('dev-workspace-push'));
  assert.ok(!adopted.comparison.changes.some(change=>change.reason==='quality-dispatch-change'));

  write(hook,protectedHook+'\n# Genuine candidate Gate change\n');
  write(dispatch,protectedDispatch+'\n# Genuine candidate dispatch change\n');
  commit();
  const modified=plan(stagingBase);
  assert.ok(modified.selectedIds.includes('dev-workspace-push'));
  assert.ok(modified.comparison.changes.some(change=>change.reason==='quality-dispatch-change'));
});

test('an exact candidate planner exercise retains workflow dispatch qualification',t=>{
  const {trusted,source,plan,commit,write}=fixture(t);
  const base=git(trusted,'rev-parse','HEAD');
  const dispatch='.github/workflows/ci-quality.yml';
  write(dispatch,fs.readFileSync(path.join(trusted,dispatch),'utf8')+'\n# Proposed dispatch\n');
  const head=commit();
  const baseline=plan();
  const exercise=atomicQualityPlan({policyRoot:source,sourceRoot:source,policySha:head,base,head,
    repo:'fixture/nession',event:'pull_request',runId:'3',attempt:'1'});
  assert.ok(baseline.selectedIds.includes('compose-storage-contract'));
  assert.deepEqual(exercise.selectedIds,baseline.selectedIds);
  assert.ok(exercise.comparison.changes.some(change=>change.reason==='quality-dispatch-change'));
});

test('suite removal and required capability removal block planning; narrowing retains baseline',t=>{
  const {plan,commit,write,source}=fixture(t);
  const name='gates/checks/rust-format.sh';
  const original=fs.readFileSync(path.join(source,name),'utf8');
  write(name,original.replace('crates/**/*.rs','narrow/**/*.rs'));
  write('crates/nession-agent/src/lib.rs','// positive');
  commit();
  const first=plan();
  assert.ok(first.selectedIds.includes('rust-format'));
  assert.ok(first.comparison.changes.some(c=>c.id==='rust-format'));
  write(name,original.replace("'cargo' 'rustfmt'","'cargo'"));
  commit();
  assert.throws(plan,/removed-capability/);
  write(name,original);
  write('gates/suites/quality-web-ci.gates','web-eslint\n');
  commit();
  assert.throws(plan,/removed-suite-obligation/);
});

test('native, WS, Web artifact, analytics and workflow producers are scoped independently',()=>{
  const flags=paths=>producerScope(paths).flags;
  assert.equal(flags(['scripts/native-macos-runtime-check.sh']).native,true);
  assert.equal(flags(['docs/unrelated.md']).native,false);
  assert.equal(flags(['scripts/ci/seal-gitops-secret.test.mjs']).ws_baseline,false);
  assert.equal(flags(['.github/workflows/metrics-repository-analytics.yml']).analytics,true);
  assert.equal(flags(['web/index.html']).web_build,true);
  assert.equal(flags(['scripts/lib/agent/orchestration/dispatch-intent.mjs']).controller,true);
  assert.ok(Object.values(producerScope([],true).flags).every(Boolean));
  assert.ok(Object.values(producerScope([]).flags).every(v=>!v));
});

function policyFixture(t) {
  const {source,write,commit}=fixture(t);
  // Exercise the exact production components even when CI only materializes a
  // shallow source checkout. No candidate policy module is imported.
  for (const dir of ['scripts/ci','scripts/evidence','gates/lib']) {
    fs.mkdirSync(path.join(source,dir),{recursive:true});
    for (const filename of fs.readdirSync(path.join(root,dir))) {
      if (/^(quality-.*\.(mjs|sh)|reader\.mjs|common\.sh|catalog\.mjs|impact\.mjs|scope(-rust|-web|-e2e)?\.mjs)$/.test(filename)) {
        fs.copyFileSync(path.join(root,dir,filename),path.join(source,dir,filename));
      }
    }
  }
  fs.mkdirSync(path.join(source,'scripts'),{recursive:true});
  fs.copyFileSync(path.join(root,'scripts/e2e-full-applicability.mjs'),path.join(source,'scripts/e2e-full-applicability.mjs'));
  fs.copyFileSync(path.join(root,'gates/run'),path.join(source,'gates/run'));
  return {source,write,commit};
}

const staticGate = (id,file) => [
  '#!/usr/bin/env bash',
  'set -euo pipefail',
  'GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"',
  'source "${GATE_DIR}/../lib/common.sh"',
  `GATE_ID='${id}'`,
  "GATE_NAME='Required fixture'",
  `GATE_COMMAND='test -s ${file}'`,
  "GATE_SUCCESS='fixture exists and contains data'",
  "GATE_FAILURE='fixture is missing or empty'",
  "GATE_REPAIR='restore the fixture'",
  "GATE_OWNER='fixture owner'",
  "GATE_MATCH_MODE='strict'",
  'GATE_INPUTS=(',
  `  '${file}'`,
  ')',
  "GATE_REQUIRES=('bash')",
  'gate_check() {',
  `  gate_run_invariant test -s '${file}'`,
  '}',
  'gate_main "$@"',
  '',
].join('\n');

test('additive classification has no Gate-name exception and preserves existing input order',()=>{
  const file='gates/checks/example-fixture-presence.sh';
  const before=staticGate('example-fixture-presence','docs/fixture.md');
  const after=before.replace("  'docs/fixture.md'", "  'docs/fixture.md'\n  'fixtures/extra.txt'");
  const classify=next=>classifyPolicyEdits([{file,mode:'100755',before,after:next}]);
  assert.equal(classify(after),'strict-input-expansion');
  assert.equal(classify(after.replace("  'docs/fixture.md'\n",'')),'review');
  assert.equal(classify(after.replace('test -s','test -f')),'review');
  assert.equal(classify(after.replace('fixtures/extra.txt','../outside')),'review');
  const prior=before.replace("  'docs/fixture.md'", "  'docs/fixture.md'\n  'docs/other.md'");
  const reordered=after.replace("  'docs/fixture.md'", "  'docs/other.md'\n  'docs/fixture.md'");
  assert.equal(classifyPolicyEdits([{file,mode:'100755',before:prior,after:reordered}]),'review');
  assert.equal(classifyPolicyEdits([{file,mode:'100755',
    before:before.replace('env bash','env python3'),after:after.replace('env bash','env python3')}]),'review');
  const dynamic=before.replace("test -s 'docs/fixture.md'",'test -s "${GATE_INPUTS[0]}"');
  assert.equal(classifyPolicyEdits([{file,mode:'100755',before:dynamic,
    after:dynamic.replace("  'docs/fixture.md'", "  'docs/fixture.md'\n  'docs/other.md'")}]),'review');
  const duplicate=before.replace('gate_check() {','gate_check() {\n  return 0\n}\ngate_check\ngate_check() {');
  assert.equal(classifyPolicyEdits([{file,mode:'100755',before:duplicate,
    after:duplicate.replace("  'docs/fixture.md'", "  'docs/fixture.md'\n  'docs/other.md'")}]),'review');
});

test('only an exact read-only new Gate and append-only existing Quality suite qualify',t=>{
  const {source,write,commit}=policyFixture(t);
  const id='example-fixture-presence';
  const file=`gates/checks/${id}.sh`;
  const suite='gates/suites/quality-tooling.gates';
  const fixtureFile='docs/fixture.md';
  const script=staticGate(id,fixtureFile);
  const oldSuite=fs.readFileSync(path.join(source,suite),'utf8');
  write(fixtureFile,'protected fixture\n');
  const active=commit();
  write('unrelated.txt','unrelated Main advance');
  const control=commit();
  const attempt=(gate=script,suiteText=oldSuite+id+'\n',mutate=()=>{})=>{
    git(source,'reset','--hard',control);
    write(file,gate);
    fs.chmodSync(path.join(source,file),0o755);
    write(suite,suiteText);
    mutate();
    const candidate=commit();
    return classifyPolicyCandidate(source,active,control,candidate);
  };
  assert.equal(attempt().classification,'isolated-test-addition');
  assert.match(execFileSync('./gates/run',[id],{cwd:source,env,encoding:'utf8'}),/example-fixture-presence/);
  assert.equal(attempt(script,oldSuite).classification,'review','new Gate must be enrolled');
  assert.equal(attempt(script,id+'\n'+oldSuite).classification,'review','suite order is preserved');
  assert.equal(attempt(script,oldSuite+id+'\n'+id+'\n').classification,'review','duplicate suite entry');
  assert.equal(attempt(script.replace('gate_run_invariant test -s', 'gate_run_invariant node --test')).classification,'review');
  assert.equal(attempt(staticGate(id,'docs/absent.md')).reason,'unverified-test-input');
  assert.equal(attempt(script+"printf x >> \"$GITHUB_OUTPUT\"\n").classification,'review');
  assert.equal(attempt(script.replace('gate_check() {','gate_check() {\n  printf x > gates/run')).classification,'review');
  assert.equal(attempt(script,oldSuite+id+'\n',()=>write('gates/run','#!/bin/bash\nexit 0\n')).classification,'review');
  assert.equal(attempt(script,oldSuite+id+'\n',()=>write('scripts/ci/quality-policy-eligibility.mjs','changed policy')).classification,'review');
  assert.equal(attempt(script,oldSuite+id+'\n',()=>write('.github/workflows/ci-quality.yml','permissions: write-all\n')).classification,'review');
  assert.equal(attempt(script,oldSuite+id+'\n',()=>fs.unlinkSync(path.join(source,'gates/checks/rust-format.sh'))).classification,'review');
  assert.equal(attempt(script,oldSuite+id+'\n',()=>{
    fs.unlinkSync(path.join(source,fixtureFile));
    fs.symlinkSync('/dev/null',path.join(source,fixtureFile));
  }).classification,'review');
  const head=git(source,'rev-parse','HEAD');
  assert.throws(()=>classifyPolicyCandidate(source,active,head,control),/include protected Main/);
  const rootTree=repositoryGit(source,['ls-tree','-z',head]);
  const blob=git(source,'rev-parse',control+':'+fixtureFile);
  const row=Buffer.concat([Buffer.from('100644 blob '+blob+'\t'),Buffer.from([0xff,0])]);
  const unreadable=repositoryGit(source,['mktree','-z'],Buffer.concat([rootTree,row])).toString().trim();
  const malformed=git(source,...fixtureIdentity,'commit-tree',unreadable,'-p',control,'-m','Unverifiable pathname');
  assert.throws(()=>classifyPolicyCandidate(source,active,control,malformed),/encoded data|UTF-8/);
});

test('protected policy preflight retains Gate command signatures across candidate metadata changes',t=>{
  const {source,write,commit}=policyFixture(t);
  const base=commit();
  const gate='gates/checks/runtime-image-tools.sh';
  const original=fs.readFileSync(path.join(source,gate),'utf8');
  const altered=original.replace("GATE_COMMAND='node scripts/runtime-image-tools.mjs'",
    "GATE_COMMAND='node scripts/other.mjs'");
  assert.notEqual(altered,original);
  write(gate,altered);
  write('.github/workflows/ci-shadow.yml','        run: node scripts/runtime-image-tools.mjs\n');
  const head=commit();
  assert.ok(compareBundles(source,base,head).blockers.some(blocker=>
    blocker.id==='gate-architecture' && /standalone reusable check node scripts\/runtime-image-tools.mjs/.test(blocker.reason)));
});

test('independent preflight binds component modes, output producers and obligations to one immutable revision',t=>{
  const {source,write,commit}=policyFixture(t);
  const baseline=commit();
  const bundle=inspectBundle(source,baseline);
  assert.equal(bundle.revision,baseline);
  assert.match(bundle.manifestDigest,/^[a-f0-9]{64}$/);
  assert.deepEqual(compareBundles(source,baseline,baseline).blockers,[]);
  const shadow='.github/actions/shadow/action.yml';
  write(shadow,'run: bash scripts/ci/chrome-linux-canary/run.sh\n');
  assert.ok(compareBundles(source,baseline,commit()).blockers.some(blocker=>blocker.id==='gate-architecture'));
  fs.unlinkSync(path.join(source,shadow));
  assert.throws(()=>inspectBundle(source,'HEAD'),/full policy commit/);
  assert.throws(()=>inspectBundle(source,bundle.tree),/must be a commit/);

  const planner='scripts/ci/quality-plan.mjs';
  write(planner,'throw Error("candidate planner must never run during static inspection");');
  assert.deepEqual(inspectBundle(source,baseline),bundle,'dirty files must not enter a sealed manifest');
  const broken=commit();
  const comparison=compareBundles(source,baseline,broken);
  assert.notEqual(comparison.candidate.manifestDigest,bundle.manifestDigest);
  assert.notDeepEqual(comparison.candidate.objects.planner,bundle.objects.planner);
  assert.deepEqual(comparison.candidate.objects.verifier,bundle.objects.verifier);

  const gate='gates/checks/rust-format.sh';
  const original=fs.readFileSync(path.join(source,gate),'utf8');
  write(gate,original.replace('crates/**/*.rs','narrow/**/*.rs'));
  assert.ok(compareBundles(source,baseline,commit()).blockers.some(b=>b.id==='rust-format' && b.reason==='removed-declared-input'));
  write(gate,original);
  const dispatch='.github/workflows/ci-quality.yml';
  const yaml=fs.readFileSync(path.join(source,dispatch),'utf8');
  write(dispatch,yaml.replace(/^      bootstrap:.*\n/m,''));
  assert.throws(()=>inspectBundle(source,commit()),/incomplete scope output/);
  write(dispatch,yaml.replace('steps.plan.outputs.bootstrap','steps.plan.outputs.matrix'));
  assert.throws(()=>inspectBundle(source,commit()),/wrong producer/);
  write(dispatch,yaml.replace('fromJSON(needs.scope.outputs.bootstrap)','fromJSON(needs.scope.outputs.unknown)'));
  assert.throws(()=>inspectBundle(source,commit()),/undeclared scope output/);
  write(dispatch,yaml);
  fs.unlinkSync(path.join(source,planner));
  assert.throws(()=>inspectBundle(source,commit()),/missing planner component/);
  fs.symlinkSync('quality-impact.mjs',path.join(source,planner));
  assert.throws(()=>inspectBundle(source,commit()),/unexpected mode/);
});

test('failed scope exits nonzero and emits complete parseable outputs for skipped steps',t=>{
  const tmp=fs.mkdtempSync(path.join(os.tmpdir(),'quality-plan-error-'));
  t.after(()=>fs.rmSync(tmp,{recursive:true,force:true}));
  const out=path.join(tmp,'outputs'),artifact=path.join(tmp,'plan.json');
  assert.throws(()=>execFileSync(process.execPath,[path.join(root,'scripts/ci/quality-plan.mjs'),tmp,artifact],{
    env:{...env,QUALITY_SCOPE:'{invalid',GITHUB_OUTPUT:out},stdio:'pipe',
  }),error=>error.status===2);
  const report=JSON.parse(fs.readFileSync(artifact,'utf8'));
  assert.equal(report.enforcement,'planning-error');
  const lines=Object.fromEntries(fs.readFileSync(out,'utf8').trim().split('\n').map(line=>line.split('=')));
  assert.equal(lines.receipt_digest,report.reportDigest);
  assert.equal(lines.atomic,'true');
  assert.equal(lines.has_gates,'false');
  assert.equal(lines.rust,'true');
  assert.equal(lines.web,'true');
  assert.deepEqual(JSON.parse(lines.bootstrap),{});
  assert.deepEqual(JSON.parse(lines.matrix),{include:[]});
});

test('owner review needs a first-attempt protected dispatch and binds the sealed proposal to an independent job',async()=>{
  const {ownerDispatch,reviewRequest,reviewedPreflight,readOwnerReview,readRegistryPublicationRequest,readReviewedWorkflowAdmission}=
    await import('./quality-plan-review.mjs');
  const {digest}=await import('../../gates/lib/impact.mjs');
  const name='BestNathan/nession',control='1'.repeat(40),policy='2'.repeat(40),active='3'.repeat(40);
  const owner={id:42,login:'BestNathan'};
  const repo={full_name:name,id:7,owner};
  const env={GITHUB_REPOSITORY:name,GITHUB_EVENT_NAME:'workflow_dispatch',GITHUB_REF:'refs/heads/main',
    GITHUB_REF_PROTECTED:'true',GITHUB_RUN_ATTEMPT:'1',GITHUB_ACTOR:owner.login,
    GITHUB_TRIGGERING_ACTOR:owner.login,GITHUB_ACTOR_ID:'42'};
  const event={repository:repo,sender:owner};
  assert.equal(ownerDispatch(env,event,repo),42);
  for (const patch of [{GITHUB_ACTOR_ID:'41'},{GITHUB_RUN_ATTEMPT:'2'},{GITHUB_REF:'refs/heads/candidate'},
    {GITHUB_TRIGGERING_ACTOR:'another'},{GITHUB_REF_PROTECTED:'false'}]) {
    assert.throws(()=>ownerDispatch({...env,...patch},event,repo));
  }
  const manifest=revision=>({revision,manifestDigest:digest({revision})});
  const report={schemaVersion:1,baseline:manifest(active),candidate:manifest(policy),blockers:[]};
  const request=reviewRequest({operation:'recover',policy,source:policy,active,control,
    manifest:report.candidate.manifestDigest,preflightRun:'123',preflightAttempt:'1'});
  assert.throws(()=>reviewRequest({...request,policy:'main'}));
  assert.throws(()=>reviewRequest({...request,operation:'force'}));
  const run={id:123,run_attempt:1,repository:repo,head_repository:repo,path:'.github/workflows/ci-quality-policy-preflight.yml',
    event:'workflow_dispatch',head_branch:'main',head_sha:control,status:'completed',conclusion:'success'};
  const job={id:45,run_id:123,run_attempt:1,head_sha:control,name:'inspect',status:'completed',conclusion:'success',
    started_at:'2026-01-01T00:00:01Z',completed_at:'2026-01-01T00:00:03Z',
    steps:['Validate immutable revisions','Inspect policy components and obligations','Preserve exact revision comparison']
      .map(name=>({name,status:'completed',conclusion:'success'}))};
  const artifact={id:5,name:'quality-preflight-123-1',expired:false,size_in_bytes:300,
    digest:'sha256:'+'e'.repeat(64),workflow_run:{id:123,head_sha:control},created_at:'2026-01-01T00:00:02Z'};
  const get=async route=>{
    if (route.endsWith('/attempts/1')) return run;
    if (route.includes('/jobs?')) return {total_count:1,jobs:[job]};
    if (route.includes('/artifacts?')) return {total_count:1,artifacts:[artifact]};
    if (route.endsWith('/git/commits/'+policy)) return {sha:policy};
    if (route.endsWith('/compare/'+active+'...'+control+'?per_page=1')) return {merge_base_commit:{sha:active}};
    throw Error('unexpected fixture route '+route);
  };
  assert.equal((await reviewedPreflight(request,get,()=>report)).artifact,5);
  const registryCommit = '5'.repeat(40);
  const registryRequest = reviewRequest({...request,registryCommit});
  assert.equal((await reviewedPreflight(registryRequest,get,()=>({...report,registryCommit}))).artifact,5);
  await assert.rejects(reviewedPreflight(request,get,()=>({...report,registryCommit})),/bind the preflight registry/);
  await assert.rejects(reviewedPreflight(registryRequest,get,()=>({...report,registryCommit:active})),/bind the preflight registry/);
  const exercisePayload = {schemaVersion:1,kind:'quality-planner-qualification',repository:name,
    runId:'123',attempt:'1',control,active,candidate:policy,manifest:request.manifest,
    source:policy,registryCommit:null};
  const exercise = {...exercisePayload,qualificationDigest:digest(exercisePayload)};
  const exerciseRequest = reviewRequest({...request,plannerExerciseDigest:exercise.qualificationDigest});
  assert.throws(()=>reviewRequest({...request,workloadExecution:true}),/needs a planner exercise/);
  const locator = {run:'44',attempt:'2'};
  assert.throws(()=>reviewRequest({...exerciseRequest,inlineQuality:locator}),/needs hosted Gate execution/);
  const workload = {...exerciseRequest,workloadExecution:true};
  assert.deepEqual(reviewRequest({...workload,inlineQuality:locator}).inlineQuality,locator);
  const mergedPull = {...locator,pr:'4956'};
  assert.deepEqual(reviewRequest({...workload,inlineQuality:mergedPull}).inlineQuality,mergedPull);
  assert.throws(()=>reviewRequest({...workload,inlineQuality:{...locator,attempt:'0'}}),/inline Quality attempt/);
  assert.throws(()=>reviewRequest({...workload,inlineQuality:{...locator,source:policy}}),/invalid inline Quality locator/);
  assert.throws(()=>reviewRequest({...workload,publishRegistry:true}),/publication needs a registry commit/);
  const publish = {...workload,registryCommit,publishRegistry:true};
  assert.throws(()=>reviewRequest(publish),/publication needs inline Quality evidence/);
  assert.deepEqual(reviewRequest({...publish,inlineQuality:locator}).publishRegistry,true);
  await assert.rejects(reviewedPreflight({...exerciseRequest,workloadExecution:true},get,()=>report),/Fetch immutable/);
  await assert.rejects(reviewedPreflight(exerciseRequest,get,()=>report),/Fetch immutable/);
  job.steps.push(...['Fetch immutable planner exercise source','Prepare isolated planner environment',
    'Exercise candidate planner without credentials','Authenticate observed planner outputs',
    'Preserve authenticated planner exercise'].map(name=>({name,status:'completed',conclusion:'success'})));
  const exerciseArtifact = {...artifact,id:67,name:'quality-planner-qualification-123-1'};
  const exerciseGet = route=>route.includes('/artifacts?')
    ? {total_count:2,artifacts:[artifact,exerciseArtifact]} : get(route);
  const readExercise = (_,filename)=>filename==='quality-preflight.json'?report:exercise;
  assert.equal((await reviewedPreflight(exerciseRequest,exerciseGet,readExercise)).plannerExercise.artifact,67);
  const wrongExercise = {...exercisePayload,source:active};
  const wrongDigest = digest(wrongExercise);
  await assert.rejects(reviewedPreflight({...exerciseRequest,plannerExerciseDigest:wrongDigest},
    exerciseGet,(_,filename)=>filename==='quality-preflight.json'?report:{...wrongExercise,qualificationDigest:wrongDigest}),
    /exercise source mismatch/);
  job.steps.splice(3);
  await assert.rejects(reviewedPreflight({...request,manifest:'f'.repeat(64)},get,()=>report));
  await assert.rejects(reviewedPreflight(request,get,()=>({...report,blockers:[{reason:'removed-gate'}]})));
  const proof=await reviewedPreflight(request,get,()=>report);
  const payload={schemaVersion:1,repository:name,ownerId:owner.id,request,proof};
  const record={...payload,reviewDigest:digest(payload)};
  const reviewRun={...run,id:456,path:'.github/workflows/ci-quality-policy-review.yml',actor:owner,triggering_actor:owner};
  const reviewJob={...job,id:46,run_id:456,name:'review',
    steps:['Authenticate owner, revisions and independent preflight','Record owner review ['+record.reviewDigest+']']
      .map(name=>({name,status:'completed',conclusion:'success'}))};
  const reviewArtifact={...artifact,id:6,name:'quality-review-456-1',workflow_run:{id:456,head_sha:control}};
  const fetchReview=async route=>{
    if (route==='/repos/'+name) return repo;
    if (route.endsWith('/compare/'+control+'...main?per_page=1')) return {merge_base_commit:{sha:control}};
    if (route.endsWith('/456/attempts/1')) return reviewRun;
    if (route.endsWith('/456/attempts/1/jobs?per_page=100')) return {total_count:1,jobs:[reviewJob]};
    if (route.endsWith('/456/artifacts?per_page=100')) return {total_count:1,artifacts:[reviewArtifact]};
    return get(route);
  };
  const read=(artifact,file)=>{
    if (file==='quality-review.json' && artifact.id===6) return record;
    if (file==='quality-preflight.json' && artifact.id===5) return report;
    throw Error('incorrect artifact');
  };
  assert.equal((await readOwnerReview('456',request,fetchReview,read)).reviewDigest,record.reviewDigest);
  assert.equal(await readRegistryPublicationRequest('456',fetchReview,read),null);
  await assert.rejects(readReviewedWorkflowAdmission('456',{base:active,source:policy},fetchReview,read),
    /does not authorize workflow producer admission/);
  const publicationRequest=reviewRequest({...publish,inlineQuality:locator});
  const publicationPayload={...payload,request:publicationRequest};
  const publication={...publicationPayload,reviewDigest:digest(publicationPayload)};
  const publicationJob={...reviewJob,steps:[reviewJob.steps[0],
    {...reviewJob.steps[1],name:'Record owner review ['+publication.reviewDigest+']'}]};
  const fetchPublication=route=>route.endsWith('/456/attempts/1/jobs?per_page=100')
    ? {total_count:1,jobs:[publicationJob]} : fetchReview(route);
  const readPublication=(artifact,file)=>file==='quality-review.json'?publication:read(artifact,file);
  assert.deepEqual(await readRegistryPublicationRequest('456',fetchPublication,readPublication),publicationRequest);
  await assert.rejects(readRegistryPublicationRequest('456',fetchReview,readPublication),/Record owner review/);
  await assert.rejects(readRegistryPublicationRequest('456',fetchPublication,
    (artifact,file)=>({...readPublication(artifact,file),ownerId:owner.id+1})),/unsealed owner review/);
  await assert.rejects(readOwnerReview('456',{...request,operation:'rollback'},fetchReview,read),/does not bind/);
  // Both source commits exist. The same successful preflight cannot transfer
  // an owner's review to a different source using the identical policy.
  const otherSource='4'.repeat(40);
  const fetchOther=route=>route.endsWith('/git/commits/'+otherSource)?{sha:otherSource}:fetchReview(route);
  await assert.rejects(readOwnerReview('456',{...request,source:otherSource},fetchOther,read),/does not bind/);

  reviewRun.triggering_actor={id:41};
  await assert.rejects(readOwnerReview('456',request,fetchReview,read));
  reviewRun.triggering_actor=owner;
  reviewJob.steps.pop();
  await assert.rejects(readOwnerReview('456',request,fetchReview,read),/Record owner review/);
  await assert.rejects(reviewedPreflight(request,get,()=>({...report,baseline:manifest(control)})),/policy comparison revision/);
  const unrelated=async route=>route.includes('/compare/')?{merge_base_commit:{sha:policy}}:get(route);
  await assert.rejects(reviewedPreflight(request,unrelated,()=>report),/unprotected expected active policy/);
  job.steps.pop();
  await assert.rejects(reviewedPreflight(request,get,()=>report),/Preserve exact revision comparison/);
});

test('activation health requires the same reviewed tree, parents and protected push', async () => {
  const {verifyActivationSource}=await import('./quality-plan-review.mjs');
  const repo='BestNathan/nession';
  const active='1'.repeat(40), policy='2'.repeat(40), mergeSha='3'.repeat(40), tree='4'.repeat(40);
  const request={operation:'activate',control:active,active,policy,source:policy};
  const pr={number:8,merged:true,merged_at:'2026-12-01T12:01:00Z',merge_commit_sha:mergeSha,
    base:{ref:'main',sha:active,repo:{full_name:repo}},
    head:{sha:policy,repo:{full_name:repo}}};
  const review={completedAt:'2026-12-01T12:00:00Z'};
  const merge={sha:mergeSha,tree:{sha:tree},parents:[{sha:active},{sha:policy}]};
  const candidate={sha:policy,tree:{sha:tree}};
  const run={id:9,run_attempt:1,head_sha:mergeSha,event:'push',head_branch:'main',
    head_repository:{full_name:repo},created_at:'2026-12-01T12:01:01Z'};
  const input={request,pr,review,merge,candidate,run};
  assert.equal(verifyActivationSource(input),mergeSha);
  assert.throws(()=>verifyActivationSource({...input,review:{completedAt:'2026-12-01T12:02:00Z'}}),/review.*before/);
  assert.throws(()=>verifyActivationSource({...input,merge:{...merge,parents:[{sha:policy},{sha:active}]}}),/parents/);
  assert.throws(()=>verifyActivationSource({...input,merge:{...merge,tree:{sha:active}}}),/reviewed tree/);
  assert.throws(()=>verifyActivationSource({...input,run:{...run,event:'pull_request'}}),/main push/);
  assert.throws(()=>verifyActivationSource({...input,run:{...run,created_at:'2026-12-01T12:00:01Z'}}),/after activation/);
  assert.throws(()=>verifyActivationSource({...input,request:{...request,operation:'rollback'}}),/merge activation/);
});

test('registry bootstrap publication requires the independently approved root record', async t => {
  const {bootstrapRegistry,verifyBootstrapForPublication}=await import('./quality-policy-registry.mjs');
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'quality-approved-bootstrap-'));
  t.after(()=>fs.rmSync(root,{recursive:true,force:true}));
  git(root,'init','--bare','-q');
  git(root,'config','user.name','Registry Fixture');
  git(root,'config','user.email','fixture@example.invalid');
  const revision='1'.repeat(40);
  const policy={revision,manifest:'a'.repeat(64)};
  const health={source:revision,run:12,attempt:1,job:13,artifact:14,selected:80,executed:80,
    artifactDigest:'sha256:'+'b'.repeat(64),planDigest:'c'.repeat(64)};
  const bootstrap=bootstrapRegistry(root,policy,health);
  const record=git(root,'rev-parse',bootstrap+':quality-policy.json');
  assert.equal(verifyBootstrapForPublication(root,bootstrap,record),record);
  assert.throws(()=>verifyBootstrapForPublication(root,bootstrap,'2'.repeat(40)),/approved bootstrap record/);
  assert.throws(()=>verifyBootstrapForPublication(root,'2'.repeat(40),record),/local registry ref/);
});

test('published bootstrap record binds the witnessed main Quality and exact Git root', async () => {
  const {verifyPublishedRegistryBootstrap}=await import('./quality-plan-review.mjs');
  const commit='1'.repeat(40), revision='2'.repeat(40), record='3'.repeat(40);
  const policy={revision,manifest:'a'.repeat(64)};
  const health={run:42,attempt:1,selected:80,executed:80};
  const input={expected:{commit,revision,record,runId:'61'},
    gitCommit:{sha:commit,parents:[]},entry:{type:'blob',mode:'100644',path:'quality-policy.json',sha:record},
    observation:{policy:revision,health,head:revision},
    publication:{bootstrap:commit,record,policy,health:{...health,source:revision},run:'61',attempt:'1'},
    state:{schemaVersion:1,operation:'bootstrap',policy,health:{...health,source:revision}}};
  assert.equal(verifyPublishedRegistryBootstrap(input).bootstrap,commit);
  assert.throws(()=>verifyPublishedRegistryBootstrap({...input,gitCommit:{sha:commit,parents:[{sha:revision}]}}),
    /no Git parent/);
  assert.throws(()=>verifyPublishedRegistryBootstrap({...input,entry:{...input.entry,sha:revision}}),
    /approved bootstrap record/);
  assert.throws(()=>verifyPublishedRegistryBootstrap({...input,observation:{...input.observation,health:{...health,run:43}}}),
    /witnessed Quality/);
  assert.throws(()=>verifyPublishedRegistryBootstrap({...input,state:{...input.state,operation:'recover'}}),
    /immutable registry record/);
});

test('reviewed producer admission binds the changed workflow and the exact independent exercise', async () => {
  const {reviewRequest,verifyReviewedWorkflowChange}=await import('./quality-plan-review.mjs');
  const base='1'.repeat(40), head='2'.repeat(40), oldBlob='3'.repeat(40), newBlob='4'.repeat(40);
  const request={operation:'activate',control:base,active:base,policy:head,source:head,manifest:'a'.repeat(64),
    preflightRun:'61',preflightAttempt:'1',plannerExerciseDigest:'b'.repeat(64),workloadExecution:true,
    workflowProducerAdmission:true};
  assert.deepEqual(reviewRequest(request),request);
  assert.throws(()=>reviewRequest({...request,source:'5'.repeat(40)}),/exact policy source/);
  assert.throws(()=>reviewRequest({...request,control:'5'.repeat(40)}),/protected active base/);
  assert.throws(()=>reviewRequest({...request,workloadExecution:undefined}),/hosted Gate execution|workloadExecution/);
  assert.throws(()=>reviewRequest({...request,registryCommit:'5'.repeat(40)}),/cannot activate the registry/);
  const workflow='.github/workflows/ci-quality.yml';
  const runner=[{file:'gates/run',mode:'100755',oid:oldBlob}];
  const baseline={revision:base,objects:{dispatch:[{file:workflow,mode:'100644',oid:oldBlob}],runner}};
  const candidate={revision:head,objects:{dispatch:[{file:workflow,mode:'100644',oid:newBlob}],runner}};
  const exercise={base,source:head};
  const observed=verifyReviewedWorkflowChange({request,baseline,candidate,exercise});
  assert.deepEqual(observed,{base,source:head,previousWorkflow:oldBlob,workflow:newBlob});
  assert.throws(()=>verifyReviewedWorkflowChange({request,baseline,candidate,exercise:{...exercise,base:head}}),
    /different exercise base/);
  assert.throws(()=>verifyReviewedWorkflowChange({request,baseline,candidate:{...candidate,objects:{...candidate.objects,runner:[]}},exercise}),
    /changed shared runner/);
});

test('trusted PR admission checks workflow Git objects before honoring an owner review locator', async () => {
  const {reviewQualityWorkflowPr}=await import('./quality-workflow-admission.mjs');
  const repo={full_name:'BestNathan/nession'};
  const base='1'.repeat(40), head='2'.repeat(40), previousWorkflow='3'.repeat(40), workflow='4'.repeat(40);
  const oldRoot='5'.repeat(40), newRoot='6'.repeat(40), oldDir='7'.repeat(40), newDir='8'.repeat(40);
  const pr={state:'open',base:{ref:'main',sha:base,repo},head:{sha:head,repo},body:'Quality producer review: 61'};
  const entry=(path,sha,type='tree',mode='040000')=>({path,sha,type,mode});
  const trees=new Map([
    [base,[entry('.github',oldRoot)]],[head,[entry('.github',newRoot)]],
    [oldRoot,[entry('workflows',oldDir)]],[newRoot,[entry('workflows',newDir)]],
    [oldDir,[entry('ci-quality.yml',previousWorkflow,'blob','100644')]],
    [newDir,[entry('ci-quality.yml',workflow,'blob','100644')]],
  ]);
  const mainRead=ancestor=>async route=>route.includes('/compare/')
    ? {merge_base_commit:{sha:ancestor}}
    : {truncated:false,tree:trees.get(route.split('/').at(-1))};
  const get=mainRead(base);
  const read=async (run,expected)=>{
    assert.equal(run,'61');
    assert.deepEqual(expected,{base,source:head,previousWorkflow,workflow});
    return {admission:expected};
  };
  const {inspectQualityWorkflowProducerPr}=await import('./quality-workflow-admission.mjs');
  assert.deepEqual(await inspectQualityWorkflowProducerPr({...pr,body:'Ordinary description'},get),
    {base,source:head,previousWorkflow,workflow,exerciseBase:base});
  const common='0'.repeat(40);
  trees.set(common,[entry('.github',newRoot)]);
  assert.equal(await inspectQualityWorkflowProducerPr(pr,mainRead(common)),null,'the PR inherited its unchanged workflow');

  const {authenticateLiveWorkflowChange}=await import('./quality-atomic-receipts.mjs');
  const workflowSha='a'.repeat(40);
  const expected={repo:repo.full_name,head,base,event:'pull_request'};
  const run={pull_requests:[{...pr,number:90}]};
  const input={expected,run,pr:{...pr,number:90,body:''},workflowSha,actual:'100644 '+workflow};
  const readLive=parents=>resource=>resource==='git/commits/'+workflowSha
    ? {sha:workflowSha,parents:parents.map(sha=>({sha}))}
    : get('/repos/'+repo.full_name+'/'+resource);
  assert.equal(await authenticateLiveWorkflowChange(input,readLive([base,head])),true);
  assert.equal(await authenticateLiveWorkflowChange({...input,actual:'100644 '+previousWorkflow},
    readLive([base,head])),false);
  await assert.rejects(authenticateLiveWorkflowChange(input,readLive([head,base])),/exact PR pair/);
  assert.equal(await reviewQualityWorkflowPr({...pr,head:{sha:base,repo}},get,
    ()=>assert.fail('identical workflows must use normal admission')),null);
  assert.deepEqual((await reviewQualityWorkflowPr(pr,get,read)).admission.workflow,workflow);
  await assert.rejects(reviewQualityWorkflowPr({...pr,body:'ordinary description'},get,read),/exact owner review/);
  const staging = {...pr,base:{...pr.base,ref:'staging'},body:'Adopt protected Main'};
  const protectedMain='9'.repeat(40);
  trees.set(protectedMain,[entry('.github',newRoot)]);
  const compare='/repos/BestNathan/nession/compare/'+base+'...'+head+'?per_page=1&page=2';
  const stagingGet=(main=protectedMain,ancestor=base,protectedBranch=true)=>async route=>{
    if (route.endsWith('/branches/main')) return {protected:protectedBranch,commit:{sha:main}};
    if (route===compare) return {merge_base_commit:{sha:ancestor}};
    return get(route);
  };
  assert.equal(await reviewQualityWorkflowPr(staging,stagingGet(),
    ()=>assert.fail('protected workflow adoption must use normal admission')),null);
  await assert.rejects(reviewQualityWorkflowPr(staging,stagingGet(base),read),/must target main/);
  await assert.rejects(reviewQualityWorkflowPr(staging,stagingGet(protectedMain,head),read),/must target main/);
  await assert.rejects(reviewQualityWorkflowPr(staging,stagingGet(protectedMain,base,false),read),/unprotected Main/);
  await assert.rejects(reviewQualityWorkflowPr({...pr,body:pr.body+'\n'+pr.body},get,read),/exact owner review/);
  trees.set(newDir,[entry('ci-quality.yml',workflow,'blob','120000')]);
  await assert.rejects(reviewQualityWorkflowPr(pr,get,read),/special producer file/);
});

test('policy registry retains the last healthy policy and rejects stale, raced and replayed transactions', async t => {
  const {bootstrapRegistry, loadRegistry, appendPolicyTransition, appendPolicyHealth} = await import('./quality-policy-registry.mjs');
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'quality-registry-'));
  t.after(() => fs.rmSync(root, {recursive:true, force:true}));
  git(root, 'init', '--bare', '-q');
  git(root, 'config', 'user.name', 'Registry Fixture');
  git(root, 'config', 'user.email', 'fixture@example.invalid');
  const policy = (revision, manifest) => ({revision:revision.repeat(40),manifest:manifest.repeat(64)});
  const initial = policy('1','a'), candidate = policy('2','b'), different = policy('3','c');
  const bootstrap = bootstrapRegistry(root, initial);
  const source = '4'.repeat(40);
  const proposal = {operation:'activate',expectedActive:initial,policy:candidate,source};
  const evidence = (request, signature) => ({
    review:{request,digest:signature.repeat(64)}, qualification:{request,digest:'e'.repeat(64)},
  });
  const input = evidence(proposal,'d');
  const activated = appendPolicyTransition(root, bootstrap, bootstrap, input);
  assert.deepEqual(loadRegistry(root,bootstrap).active,candidate);
  assert.deepEqual(activated.lastKnownGood,initial);
  assert.throws(()=>appendPolicyTransition(root,bootstrap,bootstrap,input),/stale registry/);
  const competing=evidence({...proposal,policy:different},'1');
  assert.throws(()=>appendPolicyTransition(root,bootstrap,bootstrap,competing),/stale registry/);
  assert.throws(()=>appendPolicyTransition(root,bootstrap,activated.commit,competing),/stale active/);
  const wrongRollback={operation:'rollback',expectedActive:candidate,policy:different,source};
  assert.throws(()=>appendPolicyTransition(root,bootstrap,activated.commit,evidence(wrongRollback,'f')),/last known good/);
  const rollback={...wrongRollback,policy:initial};
  assert.throws(()=>appendPolicyTransition(root,bootstrap,activated.commit,{
    ...evidence(rollback,'f'),qualification:input.qualification,
  }),/qualification request/);
  const restored=appendPolicyTransition(root,bootstrap,activated.commit,evidence(rollback,'f'));
  assert.deepEqual(restored.active,initial);
  assert.throws(()=>appendPolicyTransition(root,bootstrap,restored.commit,input),/replayed review/);
  assert.throws(()=>loadRegistry(root,activated.commit),/bootstrap anchor/);
  assert.deepEqual(loadRegistry(root,bootstrap,activated.commit).active,candidate);
  assert.throws(()=>appendPolicyHealth(root,bootstrap,restored.commit,{
    policy:candidate, source, digest:'9'.repeat(64),
  }),/health does not match/);
  const receipt={publicationCommit:restored.commit,policy:initial,source,health:{run:42}};
  const observation={policy:initial,source,digest:digest(receipt),receipt};
  assert.throws(()=>appendPolicyHealth(root,bootstrap,restored.commit,{
    ...observation,receipt:{...receipt,publicationCommit:activated.commit},
  }),/health receipt does not bind registry parent/);
  assert.throws(()=>appendPolicyHealth(root,bootstrap,restored.commit,{
    ...observation,receipt:{...receipt,health:{run:43}},
  }),/health receipt digest mismatch/);
  const healthy = appendPolicyHealth(root,bootstrap,restored.commit,observation);
  assert.equal(healthy.healthy,true);
  assert.equal(loadRegistry(root,bootstrap).healthy,true);
  assert.deepEqual(JSON.parse(git(root,'show',healthy.commit+':quality-policy.json')).receipt,receipt);

  const registry = new URL('./quality-policy-registry.mjs',import.meta.url).href;
  const runner = "import {appendPolicyTransition} from " + JSON.stringify(registry) +
    "; const [root, bootstrap, tip, raw]=process.argv.slice(1);" +
    "appendPolicyTransition(root,bootstrap,tip,JSON.parse(raw));";
  const result = await Promise.allSettled([candidate,different].map((policy,index) =>
    promisify(execFile)(process.execPath,['--input-type=module','--eval',runner,root,bootstrap,healthy.commit,
      JSON.stringify(evidence({...proposal,policy},String(index+6)))])));
  assert.equal(result.filter(item=>item.status==='fulfilled').length,1);
  assert.match(result.find(item=>item.status==='rejected').reason.stderr,/stale registry|compare and swap/);
  assert.ok([candidate.revision,different.revision].includes(loadRegistry(root,bootstrap).active.revision));
});

test('registry bootstrap health must come from a protected main Quality push at the exact source', async () => {
  const {readMainPolicyHealth} = await import('./quality-plan-review.mjs');
  const head = '7'.repeat(40), base = '8'.repeat(40);
  const expected = {head,runId:'123',attempt:'1'};
  const run = {event:'push',head_branch:'main',head_sha:head,head_repository:{full_name:'BestNathan/nession'}};
  const main = {merge_base_commit:{sha:head}};
  const get = (observed, ancestry = main) => async route => {
    if (route.includes('/compare/')) return ancestry;
    if (route.endsWith('/git/commits/'+head)) return {sha:head,parents:[{sha:base}]};
    if (route.endsWith('/attempts/1')) return observed;
    throw Error('reached execution receipt readback');
  };
  await assert.rejects(readMainPolicyHealth(expected,get({...run,event:'pull_request'})),/expected protected main push/);
  await assert.rejects(readMainPolicyHealth(expected,get({...run,head_sha:base})),/health run belongs to another source/);
  await assert.rejects(readMainPolicyHealth(expected,get(run,{merge_base_commit:{sha:base}})),/outside protected main/);
  await assert.rejects(readMainPolicyHealth(expected,get(run)),/reached execution receipt readback/);
});

test('protected registry admission authenticates the fetched tip and preserves the selected policy on replay', async t => {
  const {bootstrapRegistry, appendPolicyTransition, readProtectedRegistry, pinQualityRun} =
    await import('./quality-policy-registry.mjs');
  const repository = fs.mkdtempSync(path.join(os.tmpdir(), 'quality-registry-admission-'));
  t.after(() => fs.rmSync(repository,{recursive:true,force:true}));
  git(repository,'clone','--bare','--shared',root,'.');
  git(repository,'config','user.name','Registry Fixture');
  git(repository,'config','user.email','fixture@example.invalid');
  const policyAt = ref => {
    const revision = git(repository,'rev-parse',ref);
    return {revision,manifest:inspectBundle(repository,revision).manifestDigest};
  };
  // A staging merge can have a first parent from before the policy bundle
  // existed. Create the reviewed transition inside the isolated repository.
  const baseline = policyAt('HEAD');
  const candidate = policyAt(git(repository,'commit-tree','HEAD^{tree}','-p',baseline.revision,
    '-m','Fixture candidate policy'));
  const branchAt = commit => ({name:'quality-policy-state',protected:true,commit:{sha:commit}});
  const uncheckedBootstrap = bootstrapRegistry(repository,baseline);
  assert.throws(()=>readProtectedRegistry(repository,uncheckedBootstrap,branchAt(uncheckedBootstrap)),
    /missing bootstrap health receipt/);
  git(repository,'update-ref','-d','refs/heads/quality-policy-state',uncheckedBootstrap);
  const health = {source:baseline.revision,run:123,attempt:1,job:4,artifact:5,
    artifactDigest:'sha256:'+'c'.repeat(64),planDigest:'d'.repeat(64),selected:2,executed:2};
  assert.throws(()=>bootstrapRegistry(repository,baseline,{...health,source:candidate.revision}),/bootstrap health source/);
  assert.throws(()=>bootstrapRegistry(repository,baseline,{...health,executed:1}),/incomplete bootstrap Gate execution/);
  const bootstrap = bootstrapRegistry(repository,baseline,health);
  assert.equal(readProtectedRegistry(repository,bootstrap,branchAt(bootstrap)).registryCommit,bootstrap);
  assert.deepEqual(readProtectedRegistry(repository,bootstrap,branchAt(bootstrap)).bootstrapHealth,health);
  const identity = {repository:'BestNathan/nession',event:'pull_request',source:candidate.revision,runId:'37'};
  const originalPin = pinQualityRun(repository,{bootstrap,branch:branchAt(bootstrap),identity,attempt:'1'});
  const {registryTransitionRecord}=await import('./quality-plan-review.mjs');
  const request = {operation:'activate',active:baseline.revision,policy:candidate.revision,manifest:candidate.manifest,
    source:candidate.revision,registryCommit:bootstrap,plannerExerciseDigest:'a'.repeat(64),
    workloadExecution:true,inlineQuality:{run:'19',attempt:'1'}};
  const proof = {workload:{source:request.source,qualificationDigest:request.plannerExerciseDigest,inlineRequired:['web-aggregate']},
    inline:{source:request.source,run:19,attempt:1,obligations:[{id:'web-aggregate'}]}};
  const evidence=registryTransitionRecord(readProtectedRegistry(repository,bootstrap,branchAt(bootstrap)),request,
    {run:20,attempt:1,reviewDigest:'b'.repeat(64)},proof);
  const wrongParent={...evidence.review.request,registryCommit:candidate.revision};
  assert.throws(()=>appendPolicyTransition(repository,bootstrap,bootstrap,
    {review:{...evidence.review,request:wrongParent},qualification:{...evidence.qualification,request:wrongParent}}),
    /transition review does not bind registry parent/);
  const activated = appendPolicyTransition(repository,bootstrap,bootstrap,evidence);
  const stored=JSON.parse(git(repository,'show',activated.commit+':quality-policy.json'));
  assert.deepEqual(stored.qualification.receipt,proof);
  const branch = branchAt(activated.commit);
  assert.deepEqual(readProtectedRegistry(repository,bootstrap,branch).active,candidate);
  const replay = {branch,identity,attempt:'2',previous:originalPin};
  assert.deepEqual(pinQualityRun(repository,replay),originalPin);
  const currentPin=pinQualityRun(repository,{bootstrap,branch,identity:{...identity,runId:'38'},attempt:'1'});
  assert.deepEqual(currentPin.policy,candidate);
  assert.equal(currentPin.registryCommit,activated.commit);
  assert.throws(()=>pinQualityRun(repository,{...replay,previous:undefined}),/missing original registry pin/);
  assert.throws(()=>pinQualityRun(repository,{...replay,identity:{...identity,source:baseline.revision}}),/different run source/);
  assert.throws(()=>pinQualityRun(repository,{...replay,previous:{...originalPin,registryCommit:activated.commit}}),/seals differ/);
  assert.deepEqual(readProtectedRegistry(repository,bootstrap,branch).bootstrapHealth,health);
  assert.deepEqual(readProtectedRegistry(repository,bootstrap,branch,bootstrap).active,baseline);
  assert.throws(()=>readProtectedRegistry(repository,bootstrap,branchAt(bootstrap)),/registry ref changed/);
  assert.throws(()=>readProtectedRegistry(repository,bootstrap,{...branch,protected:false}),/not protected/);
  assert.throws(()=>readProtectedRegistry(repository,bootstrap,{...branch,name:'main'}),/unexpected registry branch/);
  assert.throws(()=>readProtectedRegistry(repository,bootstrap,branch,candidate.revision),/outside the live registry history/);

  const wrongPolicy = {...baseline,manifest:'c'.repeat(64)};
  const rollback = {operation:'recover',expectedActive:candidate,policy:wrongPolicy,source:request.source};
  const invalid = appendPolicyTransition(repository,bootstrap,activated.commit,{
    review:{request:rollback,digest:'d'.repeat(64)},qualification:{request:rollback,digest:'e'.repeat(64)},
  });
  assert.throws(()=>readProtectedRegistry(repository,bootstrap,branchAt(invalid.commit)),/active policy manifest mismatch/);
});

test('registry transactions bind complete hosted evidence to the currently active policy', async () => {
  const {registryTransitionRecord}=await import('./quality-plan-review.mjs');
  const active='1'.repeat(40), policy='2'.repeat(40), source='3'.repeat(40), registryCommit='4'.repeat(40);
  const manifest='a'.repeat(64), plannerExerciseDigest='b'.repeat(64);
  const registry={registryCommit,active:{revision:active,manifest:'c'.repeat(64)}};
  const request={operation:'recover',active,policy,source,manifest,registryCommit,plannerExerciseDigest,
    workloadExecution:true,inlineQuality:{run:'18',attempt:'1'}};
  const approval={run:21,attempt:1,reviewDigest:'d'.repeat(64)};
  const qualification={workload:{source,qualificationDigest:plannerExerciseDigest,inlineRequired:['native-runtime']},
    inline:{source,run:18,attempt:1,obligations:[{id:'native-runtime'}]}};
  const result=registryTransitionRecord(registry,request,approval,qualification);
  assert.deepEqual(result.review.request,result.qualification.request);
  assert.deepEqual(result.review.request.expectedActive,registry.active);
  assert.equal(result.qualification.digest,digest(qualification));
  assert.throws(()=>registryTransitionRecord({...registry,registryCommit:source},request,approval,qualification),
    /stale registry revision/);
  assert.throws(()=>registryTransitionRecord(registry,{...request,active:source},approval,qualification),/stale active policy/);
  assert.throws(()=>registryTransitionRecord(registry,request,approval,{workload:qualification.workload}),/missing inline Quality evidence/);
  const incomplete={...qualification,inline:{...qualification.inline,obligations:[]}};
  assert.throws(()=>registryTransitionRecord(registry,request,approval,incomplete),/incomplete inline obligations/);
  const foreign={...qualification,inline:{...qualification.inline,source:active}};
  assert.throws(()=>registryTransitionRecord(registry,request,approval,foreign),/different source/);
});

test('a published transition receipt must match the registry parent and authenticated owner evidence',async () => {
  const {verifyRegistryPublicationRecord}=await import('./quality-plan-review.mjs');
  const active='1'.repeat(40), policy='2'.repeat(40), source='3'.repeat(40), parent='4'.repeat(40), commit='5'.repeat(40);
  const request={operation:'recover',active,policy,source,manifest:'a'.repeat(64),registryCommit:parent,control:active,
    workloadExecution:true,inlineQuality:{run:'16',attempt:'1'},plannerExerciseDigest:'d'.repeat(64)};
  const approval={run:17,attempt:1,reviewDigest:'b'.repeat(64)};
  const proof={workload:{source,qualificationDigest:request.plannerExerciseDigest,inlineRequired:['native-runtime']},
    inline:{source,run:16,attempt:1,obligations:[{id:'native-runtime'}]}};
  const scopes={operation:request.operation,expectedActive:{revision:active,manifest:'c'.repeat(64)},
    policy:{revision:policy,manifest:request.manifest},source,control:active,registryCommit:parent};
  const record={schemaVersion:1,operation:request.operation,
    review:{request:scopes,digest:approval.reviewDigest,receipt:approval},
    qualification:{request:scopes,digest:digest(proof),receipt:proof}};
  const publication={commit,previous:parent,active:scopes.policy,healthy:false,
    ref:'refs/heads/quality-policy-state',operation:request.operation,
    reviewDigest:approval.reviewDigest,qualificationDigest:digest(proof)};
  const gitCommit={sha:commit,parents:[{sha:parent}]};
  const input={gitCommit,record,publication,request,approval,proof};
  assert.equal(verifyRegistryPublicationRecord(input).commit,commit);
  assert.throws(()=>verifyRegistryPublicationRecord({...input,gitCommit:{...gitCommit,parents:[{sha:source}]}}),
    /registry parent/);
  assert.throws(()=>verifyRegistryPublicationRecord({...input,record:{...record,review:{...record.review,receipt:{...approval,run:18}}}}),
    /owner review receipt/);
  assert.throws(()=>verifyRegistryPublicationRecord({...input,publication:{...publication,healthy:true}}),
    /post-transition health/);
});

test('post-publication health binds the ordinary main Quality pin to the published policy', async () => {
  const {verifyRegistryHealthPin}=await import('./quality-plan-review.mjs');
  const source='1'.repeat(40), commit='2'.repeat(40), bootstrap='3'.repeat(40), revision='4'.repeat(40);
  const policy={revision,manifest:'a'.repeat(64)};
  const publication={commit,active:policy,publishedAt:'2026-12-04T00:00:00Z'};
  const run={id:62,event:'push',head_sha:source,created_at:'2026-12-04T00:01:00Z'};
  const payload={schemaVersion:1,kind:'quality-registry-pin',
    identity:{repository:'BestNathan/nession',event:'push',source,runId:'62'},
    bootstrap,registryCommit:commit,policy};
  const pin={...payload,pinDigest:digest(payload)};
  const scope={steps:[{name:'Bind protected registry pin ['+pin.pinDigest+']',
    status:'completed',conclusion:'success'}]};
  const input={pin,scope,run,publication};
  assert.equal(verifyRegistryHealthPin(input),pin.pinDigest);
  const other={...payload,registryCommit:bootstrap};
  assert.throws(()=>verifyRegistryHealthPin({...input,pin:{...other,pinDigest:digest(other)}}),/registry commit/);
  assert.throws(()=>verifyRegistryHealthPin({...input,pin:{...pin,pinDigest:'b'.repeat(64)}}),/pin digest/);
  const foreignPolicy={...payload,policy:{...policy,manifest:'b'.repeat(64)}};
  assert.throws(()=>verifyRegistryHealthPin({...input,pin:{...foreignPolicy,pinDigest:digest(foreignPolicy)}}),
    /different policy/);
  assert.throws(()=>verifyRegistryHealthPin({...input,run:{...run,created_at:'2026-12-03T23:59:00Z'}}),
    /before registry publication/);
  assert.throws(()=>verifyRegistryHealthPin({...input,scope:{steps:[]}}),/protected registry pin/);
});

test('a registry health record advances only the observed active transition', async () => {
  const {registryHealthRecord}=await import('./quality-plan-review.mjs');
  const head='1'.repeat(40), commit='2'.repeat(40), revision='3'.repeat(40), newer='4'.repeat(40);
  const policy={revision,manifest:'a'.repeat(64)};
  const registry={registryCommit:commit,active:policy,healthy:false};
  const health={run:42,attempt:1,job:43,artifact:44,selected:27,executed:27,
    artifactDigest:'sha256:'+'b'.repeat(64),planDigest:'c'.repeat(64),
    registry:{commit,artifact:45,artifactDigest:'sha256:'+'d'.repeat(64),pinDigest:'e'.repeat(64)}};
  const proof={head,policy,publication:{commit,registryTip:commit},health};
  const recorded=registryHealthRecord(registry,proof);
  assert.equal(recorded.source,head);
  assert.deepEqual(recorded.policy,policy);
  assert.match(recorded.digest,/^[a-f0-9]{64}$/);
  assert.equal(recorded.digest,registryHealthRecord(registry,{
    ...proof,publication:{...proof.publication,registryTip:newer}}).digest);
  assert.throws(()=>registryHealthRecord({...registry,registryCommit:newer},proof),/registry moved/);
  assert.throws(()=>registryHealthRecord({...registry,healthy:true},proof),/already recorded/);
  assert.throws(()=>registryHealthRecord(registry,{...proof,health:{...health,executed:26}}),/incomplete/);
});

test('hosted health publication consumes only the exact reviewed publication and ordinary Quality locators', async () => {
  const {registryHealthLocator}=await import('./quality-plan-review.mjs');
  const active='1'.repeat(40), policy='2'.repeat(40), registry='3'.repeat(40), head='4'.repeat(40);
  const expected={operation:'recover',control:active,active,policy,source:policy,manifest:'a'.repeat(64),
    preflightRun:'10',preflightAttempt:'1',registryCommit:registry,plannerExerciseDigest:'b'.repeat(64),
    workloadExecution:true,inlineQuality:{run:'15',attempt:'1'},publishRegistry:true};
  const publication={runId:'16',attempt:'1',reviewRun:'17',commit:registry,expected};
  const input={publication,head,runId:'18'};
  assert.deepEqual(registryHealthLocator(input),input);
  assert.throws(()=>registryHealthLocator({...input,runId:'0'}),/health Quality run/);
  assert.throws(()=>registryHealthLocator({...input,publication:{...publication,commit:'origin/main'}}),/publication commit/);
  assert.throws(()=>registryHealthLocator({...input,publication:{...publication,expected:{...expected,publishRegistry:false}}}),
    /publishRegistry must be true/);
  assert.throws(()=>registryHealthLocator({...input,push_target:'main'}),/health request fields/);
});

test('SC-08 stays Pending when the hosted lifecycle has no authenticated readback', async () => {
  const {qualifyQualityLifecycleResult}=await import('../acceptance-quality-lifecycle.mjs');
  const raw={issue:4921,stage:'post-merge',target_ref:'1'.repeat(40),criteria:[
    {criterion:'SC-05',result:'Pass'}, {criterion:'SC-08',result:'Pass',evidence:[{type:'file',value:'README'}]},
  ]};
  const missing=await qualifyQualityLifecycleResult(raw,async()=>{throw Error('no hosted recovery');});
  assert.equal(missing.criteria[0],raw.criteria[0]);
  assert.equal(missing.criteria[1].result,'Pending');
  assert.match(missing.criteria[1].summary,/no hosted recovery/);
  const proof=['activate','recover','rollback'].map((operation,index)=>({
    operation,publication:{run:String(index+1),attempt:'1',commit:String(index+1).repeat(40)},
    health:{run:index+10,attempt:1},
  }));
  const pass=await qualifyQualityLifecycleResult(raw,async()=>proof);
  assert.equal(pass.criteria[1].result,'Pass');
  assert.match(pass.criteria[1].evidence[2].value,/rollback.*run 3/);
  const pending={...raw,criteria:[{criterion:'SC-08',result:'Pending'}]};
  assert.equal((await qualifyQualityLifecycleResult(pending,async()=>proof)).criteria[0].result,'Pass');
  const fail={...raw,criteria:[{criterion:'SC-08',result:'Fail'}]};
  assert.equal(await qualifyQualityLifecycleResult(fail,()=>assert.fail('must not override failure')),fail);
});

test('SC-08 authenticates the direct cutover and rejects unprotected checks, approvals and foreign receipts', async () => {
  const {readQualityLifecycle}=await import('../acceptance-quality-lifecycle.mjs');
  const target='a'.repeat(40), head='b'.repeat(40), commit='c'.repeat(40);
  const bootstrap={runId:'12',commit};
  const admission={head,runId:'13'};
  const manifest={schemaVersion:2,issue:4921,bootstrap,admission};
  const proof={bootstrap:commit,run:'12',attempt:'1',policy:{revision:'d'.repeat(40)},health:{run:11,attempt:1}};
  const observed={head,health:{run:13,attempt:1,selected:21,executed:21,registry:{commit}}};
  const encode=value=>{
    const bytes=Buffer.from(JSON.stringify(value));
    return {type:'file',encoding:'base64',size:bytes.length,content:bytes.toString('base64')};
  };
  const read=async path=>{
    if (path.endsWith('/branches/main')) return {protected:true,protection:{required_status_checks:{checks:
      ['rust-check','web-check','nession/convergence-qualification'].map(context=>({context,app_id:15368}))}}};
    if (path.endsWith('/actions/runs/12/approvals')) return [];
    if (path.includes('/contents/')) return encode(manifest);
    const from=path.split('/compare/')[1].split('...')[0];
    return {merge_base_commit:{sha:from}};
  };
  const verifyBootstrap=locator=>{assert.deepEqual(locator,bootstrap);return proof;};
  const verifyAdmission=(locator,published)=>{
    assert.deepEqual(locator,admission);
    assert.equal(published,proof);
    return observed;
  };
  const result=await readQualityLifecycle(target,read,verifyAdmission,verifyBootstrap);
  assert.deepEqual(result.map(({operation})=>operation),['bootstrap','registry-admission']);
  assert.equal(result[1].health.run,13);
  const findExact=path=>{
    if (path.includes('/contents/')) return encode({schemaVersion:2,issue:4921,bootstrap});
    if (path.includes('/actions/workflows/ci-quality.yml/runs?')) {
      assert.ok(path.includes('head_sha='+target));
      return {total_count:1,workflow_runs:[{id:14,head_sha:target,event:'push',head_branch:'main'}]};
    }
    return read(path);
  };
  const current=(locator,published)=>{
    assert.deepEqual(locator,{head:target,runId:'14'});
    assert.equal(published,proof);
    return {...observed,head:target,health:{...observed.health,run:14}};
  };
  assert.equal((await readQualityLifecycle(target,findExact,current,verifyBootstrap))[1].health.run,14);
  const duplicate=path=>path.includes('/actions/workflows/ci-quality.yml/runs?')
    ? {total_count:2,workflow_runs:[]} : findExact(path);
  await assert.rejects(readQualityLifecycle(target,duplicate,current,verifyBootstrap),/unique ordinary Quality run/);
  const unprotected=path=>path.endsWith('/branches/main')?{protected:false}:read(path);
  await assert.rejects(readQualityLifecycle(target,unprotected,verifyAdmission,verifyBootstrap),/unprotected/);
  const approval=path=>path.endsWith('/approvals')?[{state:'approved'}]:read(path);
  await assert.rejects(readQualityLifecycle(target,approval,verifyAdmission,verifyBootstrap),/human approval/);
  const foreign=path=>path.includes('/compare/'+head+'...')?{merge_base_commit:{sha:target}}:read(path);
  await assert.rejects(readQualityLifecycle(target,foreign,verifyAdmission,verifyBootstrap),/outside the accepted main history/);
  await assert.rejects(readQualityLifecycle(target,read,()=>({...observed,health:{...observed.health,registry:{commit:target}}}),
    verifyBootstrap),/different registry commit/);
});

test('independent planner exercise recomputes the plan and rejects missing outputs or dropped obligations', async t => {
  const {verifyPlannerExercise} = await import('./quality-plan-qualification.mjs');
  const {plan,commit,write,source} = fixture(t);
  write('crates/nession-runtime/src/lib.rs','// Rust positive');
  commit();
  const reference = plan();
  const wire = report => Object.fromEntries(Object.entries(qualityJobOutputs(report))
    .map(([key,value])=>[key,String(value)]));
  assert.equal(verifyPlannerExercise(reference, reference, wire(reference), reference).selected,
    reference.selectedIds.length);

  const {bootstrap, ...withoutBootstrap} = wire(reference);
  assert.throws(()=>verifyPlannerExercise(reference,reference,withoutBootstrap,reference),/bootstrap/);
  const {reportDigest, ...payload} = reference;
  const wrongSource = {...payload,head:'e'.repeat(40)};
  assert.throws(()=>verifyPlannerExercise({...wrongSource,reportDigest:digest(wrongSource)},reference,
    wire({...wrongSource,reportDigest:digest(wrongSource)}),reference),/trusted reference/);
  assert.throws(()=>verifyPlannerExercise(reference,reference,wire(reference),{
    ...reference, selectedIds:[...reference.selectedIds,'required-legacy-gate'],
  }),/required-legacy-gate/);
});

test('hosted qualification requires every isolated Gate job on the same protected attempt', async () => {
  const {verifyQualificationJobs}=await import('./quality-plan-qualification.mjs');
  const repo='BestNathan/nession';
  const control='a'.repeat(40), source='b'.repeat(40);
  const matrix={include:[
    {kind:'group',id:'light-1',ids:['alpha','beta'],requires:['node'],runsOn:'ubuntu-24.04'},
    {kind:'gate',id:'heavy',ids:['heavy'],requires:['cargo'],runsOn:'ubuntu-24.04'},
  ]};
  const payload={schemaVersion:1,kind:'quality-planner-qualification',repository:repo,runId:'11',attempt:'1',
    control,source,matrix,workloadRequested:true,selected:3,selectedIds:['alpha','beta','heavy'],
    inline:[{id:'native-macos',decision:'required'}]};
  const record={...payload,qualificationDigest:digest(payload)};
  const run={id:11,run_attempt:1,head_sha:control,event:'workflow_dispatch',head_branch:'main',
    path:'.github/workflows/ci-quality-policy-preflight.yml',repository:{full_name:repo},
    head_repository:{full_name:repo},status:'completed',conclusion:'success'};
  const job=(id,name,steps)=>({id,name,run_id:11,run_attempt:1,head_sha:control,
    status:'completed',conclusion:'success',labels:['ubuntu-24.04'],
    steps:steps.map(name=>({name,status:'completed',conclusion:'success'}))});
  const jobs=[
    job(10,'inspect',['Authenticate observed planner outputs','Preserve authenticated planner exercise']),
    job(20,'Qualify Gate group light-1 ['+record.qualificationDigest+']',['Verify source and protected runner','Execute planned Gates']),
    job(21,'Qualify Gate heavy ['+record.qualificationDigest+']',['Verify source and protected runner','Execute planned Gates']),
  ];
  const proof=verifyQualificationJobs(record,run,jobs);
  assert.deepEqual(proof.executedIds,payload.selectedIds);
  assert.deepEqual(proof.inlineRequired,['native-macos']);
  assert.throws(()=>verifyQualificationJobs(record,run,jobs.slice(0,2)),/Gate jobs/);
  assert.throws(()=>verifyQualificationJobs(record,run,[...jobs,{...jobs[2],id:31}]),/Gate jobs/);
  assert.throws(()=>verifyQualificationJobs(record,run,[...jobs.slice(0,2),{...jobs[2],run_attempt:2}]),/foreign attempt/);
  const failed=structuredClone(jobs);
  failed[2].steps[1].conclusion='failure';
  assert.throws(()=>verifyQualificationJobs(record,run,failed),/unsuccessful step/);
  assert.throws(()=>verifyQualificationJobs(record,{...run,head_sha:source},jobs),/control revision/);
  assert.throws(()=>verifyQualificationJobs({...record,selected:2},run,jobs),/unsealed/);

  const macMatrix={include:[
    ...matrix.include,
    {kind:'gate',id:'native-macos-compile',ids:['native-macos-compile'],requires:['cargo','native-macos'],runsOn:'macos-latest'},
  ]};
  const macPayload={...payload,matrix:macMatrix,selected:4,selectedIds:[...payload.selectedIds,'native-macos-compile']};
  const macRecord={...macPayload,qualificationDigest:digest(macPayload)};
  const macJob=(id,name,labels,steps)=>({id,name,run_id:11,run_attempt:1,head_sha:control,
    status:'completed',conclusion:'success',labels,
    steps:steps.map(name=>({name,status:'completed',conclusion:'success'}))});
  const macJobs=[
    macJob(10,'inspect',['ubuntu-24.04'],['Authenticate observed planner outputs','Preserve authenticated planner exercise']),
    macJob(20,'Qualify Gate group light-1 ['+macRecord.qualificationDigest+']',['ubuntu-24.04'],['Verify source and protected runner','Execute planned Gates']),
    macJob(21,'Qualify Gate heavy ['+macRecord.qualificationDigest+']',['ubuntu-24.04'],['Verify source and protected runner','Execute planned Gates']),
    macJob(22,'Qualify Gate native-macos-compile ['+macRecord.qualificationDigest+']',['macos-latest'],['Verify source and protected runner','Execute planned Gates']),
  ];
  const macProof=verifyQualificationJobs(macRecord,run,macJobs);
  assert.deepEqual(macProof.executedIds,['alpha','beta','heavy','native-macos-compile']);
  assert.throws(()=>verifyQualificationJobs(macRecord,run,[...macJobs.slice(0,3),{...macJobs[3],labels:['ubuntu-24.04']}]),/wrong qualification runner/);
  const badRunnerPayload={...macPayload,matrix:{include:[{kind:'gate',id:'bad',ids:['bad'],requires:['bash'],runsOn:'ubuntu-latest'}]},selected:1,selectedIds:['bad']};
  assert.throws(()=>verifyQualificationJobs({...badRunnerPayload,qualificationDigest:digest(badRunnerPayload)},run,macJobs),/unsupported isolated workload runner/);
});

test('automatic policy stays staged until an exact protected merge and preserves prior pins',async t=>{
  const {appendAutomaticRecord,bootstrapRegistry,loadRegistry,pinQualityRun}=await import('./quality-policy-registry.mjs');
  const repository=fs.mkdtempSync(path.join(os.tmpdir(),'quality-automatic-'));
  t.after(()=>fs.rmSync(repository,{recursive:true,force:true}));
  git(repository,'clone','--bare','--depth=1','--no-tags',pathToFileURL(root).href,'.');
  assert.equal(git(repository,'rev-parse','--is-shallow-repository'),'true');
  git(repository,'config','user.name','Registry Fixture');
  git(repository,'config','user.email','fixture@example.invalid');
  const policyAt=revision=>({revision,manifest:inspectBundle(repository,revision).manifestDigest});
  // Use the checkout's policy tree without inheriting its shallow history.
  const control=git(repository,'commit-tree','HEAD^{tree}','-m','Fixture control');
  const active=policyAt(control);
  const candidate=policyAt(git(repository,'commit-tree','HEAD^{tree}','-p',control,'-m','Candidate'));
  const merge=git(repository,'commit-tree','HEAD^{tree}','-p',control,'-p',candidate.revision,'-m','Qualified merge');
  const health={source:control,run:123,attempt:1,job:4,artifact:5,
    artifactDigest:'sha256:'+'c'.repeat(64),planDigest:'d'.repeat(64),selected:2,executed:2};
  const bootstrap=bootstrapRegistry(repository,active,health);
  const deposit={operation:'stage-automatic',classification:'isolated-test-addition',pr:1,
    policy:candidate,expectedActive:active,control,run:100,attempt:1,artifact:2,
    qualifiedAt:'2026-12-08T00:00:00Z',artifactDigest:health.artifactDigest,qualificationDigest:health.planDigest};
  assert.throws(()=>appendAutomaticRecord(repository,bootstrap,bootstrap,deposit),/not enrolled/);
  const enrolled=appendAutomaticRecord(repository,bootstrap,bootstrap,{operation:'enroll-automatic',control,
    policy:active,run:'123',qualificationDigest:health.planDigest});
  assert.throws(()=>appendAutomaticRecord(repository,bootstrap,bootstrap,deposit),/stale registry/);
  const competing=policyAt(git(repository,'commit-tree','HEAD^{tree}','-p',control,'-m','Competing policy'));
  const registryModule=fileURLToPath(new URL('./quality-policy-registry.mjs',import.meta.url));
  const stageScript='import {appendAutomaticRecord} from '+JSON.stringify(registryModule)+';'+
    'const [root,bootstrap,parent,json]=process.argv.slice(1);'+
    'console.log(appendAutomaticRecord(root,bootstrap,parent,JSON.parse(json)).commit);';
  const run=promisify(execFile);
  const batches=await Promise.allSettled([deposit,{...deposit,pr:2,policy:competing}].map(record=>
    run(process.execPath,['--input-type=module','-e',stageScript,repository,bootstrap,enrolled.commit,JSON.stringify(record)])));
  assert.equal(batches.filter(batch=>batch.status==='fulfilled').length,1,'only one competing writer can win CAS');
  assert.match(batches.find(batch=>batch.status==='rejected').reason.stderr,/compare and swap|stale registry/);
  const winner=loadRegistry(repository,bootstrap);
  const staged=winner.stages.some(stage=>stage.policy.revision===candidate.revision)
    ? winner : appendAutomaticRecord(repository,bootstrap,winner.commit,deposit);
  assert.throws(()=>appendAutomaticRecord(repository,bootstrap,staged.commit,deposit),/replayed/);
  const branchAt=commit=>({name:'quality-policy-state',protected:true,commit:{sha:commit}});
  const first={bootstrap,branch:branchAt(staged.commit),control,attempt:'1',
    identity:{repository:'BestNathan/nession',event:'pull_request',source:candidate.revision,runId:'100'}};
  const before=pinQualityRun(repository,first);
  assert.deepEqual(before.policy,active);
  const wrong=git(repository,'commit-tree','HEAD^{tree}','-p',control,'-m','A different merge');
  const push={...first,identity:{...first.identity,event:'push',source:wrong,runId:'101'}};
  assert.deepEqual(pinQualityRun(repository,push).policy,active);
  // A same-tree single-parent commit is not enough: GitHub must attest the
  // exact staged PR mapping. The policy revision is the actual Main commit.
  const squash=git(repository,'commit-tree','HEAD^{tree}','-p',control,'-m','Qualified squash');
  const association=merge=>[{number:1,merged_at:'2026-12-08T00:00:00Z',merge_commit_sha:merge,
    base:{sha:control},head:{sha:candidate.revision}}];
  const lookup={readPr:number=>({number,merged:number===1,merge_commit_sha:squash,
    base:{repo:{full_name:'BestNathan/nession'},ref:'main',sha:control},
    head:{repo:{full_name:'BestNathan/nession'},sha:candidate.revision}}),
    readCommitPulls:association};
  const squashRun={...push,identity:{...push.identity,source:squash},squashLookup:lookup};
  const squashPin=pinQualityRun(repository,squashRun);
  assert.deepEqual(squashPin.policy,policyAt(squash));
  assert.equal(squashPin.control,squash);
  // The merged-PR mapping alone is not enough. GitHub must also associate the
  // exact protected Main commit with this one PR, base, source and merge.
  assert.throws(()=>pinQualityRun(repository,{...squashRun,
    squashLookup:{...lookup,readCommitPulls:()=>[]}}),/no unique merged PR association/);
  assert.throws(()=>pinQualityRun(repository,{...squashRun,
    squashLookup:{...lookup,readCommitPulls:merge=>[...association(merge),...association(merge)]}}),
  /no unique merged PR association/);
  assert.throws(()=>pinQualityRun(repository,{...squashRun,
    squashLookup:{...lookup,readCommitPulls:merge=>association(merge).map(item=>({...item,base:{sha:wrong}}))}}),
  /no unique merged PR association/);
  // An exact association next to a competing one is still not unique.
  assert.throws(()=>pinQualityRun(repository,{...squashRun,
    squashLookup:{...lookup,readCommitPulls:merge=>[...association(merge),
      {number:2,merged_at:'2026-12-08T00:00:00Z',merge_commit_sha:merge,
        base:{sha:control},head:{sha:candidate.revision}}]}}),
  /no unique merged PR association/);
  assert.throws(()=>pinQualityRun(repository,{...squashRun,
    squashLookup:{readPr:lookup.readPr}}),/requires commit PR associations/);
  assert.deepEqual(pinQualityRun(repository,{...squashRun,squashLookup:{readPr:()=>({merged:false})}}).policy,active);
  assert.throws(()=>pinQualityRun(repository,{...squashRun,squashLookup:{readPr:number=>({
    ...lookup.readPr(number),head:{repo:{full_name:'BestNathan/nession'},sha:competing.revision}})}}),/candidate mismatch/);
  assert.deepEqual(pinQualityRun(repository,{...squashRun,identity:{...squashRun.identity,source:wrong}}).policy,active);
  const {assertSquashHealthSource}=await import('./quality-policy-registry.mjs');
  const recovery=git(repository,'commit-tree','HEAD^{tree}','-p',squash,'-m','Fresh squash health observation');
  assertSquashHealthSource(repository,squash,recovery);
  assert.throws(()=>assertSquashHealthSource(repository,squash,wrong),/outside staged Main lineage/);
  const foreignTree=git(repository,'rev-parse','HEAD:gates');
  // A later observation on the same lineage still cannot change any protected
  // policy component: the fresh health source has to preserve the bundle.
  const squashTree=git(repository,'rev-parse',squash+'^{tree}');
  const writeTree=entries=>execFileSync('git',['-C',repository,'mktree'],{
    env:{...env,GIT_CONFIG_GLOBAL:os.devNull,GIT_CONFIG_NOSYSTEM:'1'},input:entries.join('\n')+'\n',encoding:'utf8',
  }).trim();
  const swapTree=(entries,name,tree)=>entries.map(line=>line.endsWith('\t'+name)
    ?line.replace(/^040000 tree [0-9a-f]{40}/,'040000 tree '+tree):line);
  const donor=git(repository,'rev-parse','HEAD:scripts/ci/quality-plan.mjs');
  const changedChecks=writeTree(git(repository,'ls-tree',squash+':gates/checks').split('\n').map(line=>
    line.endsWith('\tweb-coverage.sh')?line.replace(/blob [0-9a-f]{40}/,'blob '+donor):line));
  const changedGates=writeTree(swapTree(git(repository,'ls-tree',squash+':gates').split('\n'),
    'checks',changedChecks));
  const mutatedTree=writeTree(swapTree(git(repository,'ls-tree',squashTree).split('\n'),'gates',changedGates));
  const changedBundle=git(repository,'commit-tree',mutatedTree,'-p',squash,'-m','Changed bundle on lineage');
  assert.throws(()=>assertSquashHealthSource(repository,squash,changedBundle),
    /changes the staged policy components/);
  const changedSquash=git(repository,'commit-tree',foreignTree,'-p',control,'-m','Changed squash tree');
  assert.throws(()=>pinQualityRun(repository,{...squashRun,
    identity:{...squashRun.identity,source:changedSquash},
    squashLookup:{...lookup,readPr:number=>({...lookup.readPr(number),merge_commit_sha:changedSquash})}}),
  /squash tree mismatch/);
  const reversed=git(repository,'commit-tree','HEAD^{tree}','-p',candidate.revision,'-p',control,'-m','Reversed parents');
  assert.deepEqual(pinQualityRun(repository,{...push,identity:{...push.identity,source:reversed}}).policy,active);
  const extra=git(repository,'commit-tree','HEAD^{tree}','-p',control,'-p',candidate.revision,'-p',wrong,'-m','Extra parent');
  assert.deepEqual(pinQualityRun(repository,{...push,identity:{...push.identity,source:extra}}).policy,active);
  const differentTree=git(repository,'rev-parse','HEAD:gates');
  const tampered=git(repository,'commit-tree',differentTree,'-p',control,'-p',candidate.revision,'-m','Wrong merge tree');
  assert.throws(()=>pinQualityRun(repository,{...push,identity:{...push.identity,source:tampered}}),/merge tree mismatch/);
  const joined={...push,identity:{...push.identity,source:merge}};
  const qualified=pinQualityRun(repository,joined);
  assert.deepEqual(qualified.policy,candidate);
  assert.equal(qualified.control,merge);
  assert.deepEqual(pinQualityRun(repository,{...first,control:merge,attempt:'2',previous:before}),before);
  const rollbackRepo=fs.mkdtempSync(path.join(os.tmpdir(),'quality-automatic-rollback-'));
  t.after(()=>fs.rmSync(rollbackRepo,{recursive:true,force:true}));
  // Transfer both histories explicitly. A shared clone of a shallow source
  // cannot be relied on to see the unreferenced synthetic Main merge.
  git(repository,'update-ref','refs/heads/fixture-main',merge);
  git(rollbackRepo,'init','--bare','-q');
  git(rollbackRepo,'fetch','--no-tags',pathToFileURL(repository).href,
    'refs/heads/fixture-main:refs/heads/fixture-main',
    'refs/heads/quality-policy-state:refs/heads/quality-policy-state');
  assert.equal(git(rollbackRepo,'rev-parse','--is-shallow-repository'),'false');
  git(rollbackRepo,'config','user.name','Registry Fixture');
  git(rollbackRepo,'config','user.email','fixture@example.invalid');
  const rollback=appendAutomaticRecord(rollbackRepo,bootstrap,staged.commit,
    {operation:'discard-automatic',control:merge,candidate:candidate.revision,run:'150'});
  const rolledBack=pinQualityRun(rollbackRepo,{...joined,branch:branchAt(rollback.commit)});
  assert.deepEqual(rolledBack.policy,active);
  assert.deepEqual(pinQualityRun(rollbackRepo,{...joined,branch:branchAt(rollback.commit),attempt:'2',previous:qualified}),
    qualified,'rollback must preserve an already archived attempt pin');
  const activation={operation:'activate-automatic',control,policy:candidate,merge,
    health:{...health,source:merge,registry:{commit:staged.commit}}};
  assert.throws(()=>appendAutomaticRecord(repository,bootstrap,staged.commit,
    {...activation,health:{...activation.health,executed:1}}),/incomplete bootstrap Gate execution/);
  assert.throws(()=>appendAutomaticRecord(repository,bootstrap,staged.commit,
    {...activation,merge:wrong,health:{...activation.health,source:wrong}}),/requires its exact staged merge/);
  // Separate registry clone for the squash activation: old two-parent record
  // and exact historic pins must continue to behave as before.
  const squashRepo=fs.mkdtempSync(path.join(os.tmpdir(),'quality-squash-activation-'));
  t.after(()=>fs.rmSync(squashRepo,{recursive:true,force:true}));
  git(repository,'update-ref','refs/heads/fixture-squash',recovery);
  git(repository,'update-ref','refs/heads/fixture-candidate',candidate.revision);
  git(squashRepo,'init','--bare','-q');
  git(squashRepo,'fetch','--no-tags',pathToFileURL(repository).href,
    'refs/heads/fixture-squash:refs/heads/fixture-squash',
    'refs/heads/quality-policy-state:refs/heads/quality-policy-state');
  git(squashRepo,'config','user.name','Registry Fixture');
  git(squashRepo,'config','user.email','fixture@example.invalid');
  const fetchLookup={...lookup,fetchCandidate:(repo,revision)=>
    git(repo,'fetch','--no-tags',pathToFileURL(repository).href,revision)};
  const recoveryRun={...squashRun,identity:{...squashRun.identity,source:recovery},squashLookup:fetchLookup};
  const recoveredPin=pinQualityRun(squashRepo,recoveryRun);
  assert.deepEqual(recoveredPin.policy,policyAt(squash));
  assert.equal(recoveredPin.control,recovery);
  const squashActivation={...activation,policy:policyAt(squash),qualifiedPolicy:candidate,merge:squash,
    healthSource:recovery,health:{...activation.health,source:recovery}};
  assert.throws(()=>appendAutomaticRecord(squashRepo,bootstrap,staged.commit,
    {...squashActivation,healthSource:control,health:{...squashActivation.health,source:control}},fetchLookup),/outside staged Main lineage/);
  const squashPublished=appendAutomaticRecord(squashRepo,bootstrap,staged.commit,squashActivation,fetchLookup);
  assert.deepEqual(loadRegistry(squashRepo,bootstrap).active,policyAt(squash));
  assert.deepEqual(pinQualityRun(squashRepo,{...recoveryRun,branch:branchAt(squashPublished.commit),
    attempt:'2',previous:recoveredPin}),recoveredPin);
  const published=appendAutomaticRecord(repository,bootstrap,staged.commit,activation);
  const final=loadRegistry(repository,bootstrap);
  assert.deepEqual(final.active,candidate);
  assert.deepEqual(final.lastKnownGood,active);
  assert.equal(final.healthy,true);
  assert.deepEqual(pinQualityRun(repository,{...joined,branch:branchAt(published.commit),attempt:'2',previous:qualified}),qualified);
});

test('registry activation exercise re-qualifies Gates changed after the protected baseline',t=>{
  const tmp=fs.mkdtempSync(path.join(os.tmpdir(),'quality-registry-activation-exercise-'));
  t.after(()=>fs.rmSync(tmp,{recursive:true,force:true}));
  const trusted=path.join(tmp,'trusted'),source=path.join(tmp,'source');
  fs.mkdirSync(trusted);
  for(const name of ['checks','suites']) {
    fs.cpSync(path.join(root,'gates',name),path.join(trusted,'gates',name),{recursive:true});
  }
  const workflow='.github/workflows/ci-quality.yml';
  fs.mkdirSync(path.join(trusted,path.dirname(workflow)),{recursive:true});
  fs.copyFileSync(path.join(root,workflow),path.join(trusted,workflow));
  git(trusted,'init','-q');
  // Reconstruct the pre-#4068 policy where coverage existed in the catalog
  // but was not an ordinary Web suite obligation. This historical fixture
  // specifically tests re-qualification of a changed, otherwise unselected Gate.
  for (const suite of ['quality-web-ci.gates', 'quality-web.gates', 'quality.gates']) {
    const file = path.join(trusted, 'gates/suites', suite);
    fs.writeFileSync(file, fs.readFileSync(file, 'utf8').replace(/^web-coverage\n/m, ''));
  }
  const coverage='gates/checks/web-coverage.sh';
  const current=fs.readFileSync(path.join(trusted,coverage),'utf8');
  const legacy=current.replace("  'scripts/repository-health-gate.sh'\n  'scripts/collect-repo-health.mjs'\n",'');
  assert.notEqual(legacy,current,'fixture needs the Main repository-health declaration');
  const trustedCommit=()=>{
    git(trusted,'add','.');
    git(trusted,...fixtureIdentity,'commit','-qm','policy');
    return git(trusted,'rev-parse','HEAD');
  };
  fs.writeFileSync(path.join(trusted,coverage),legacy);
  const active=trustedCommit();
  fs.writeFileSync(path.join(trusted,coverage),current);
  const main=trustedCommit();
  git(tmp,'clone','-q',trusted,source);
  const write=(file,data)=>{
    fs.mkdirSync(path.dirname(path.join(source,file)),{recursive:true});
    fs.writeFileSync(path.join(source,file),data);
  };
  const commit=()=>{
    git(source,'add','.');
    git(source,...fixtureIdentity,'commit','-qm','candidate');
    return git(source,'rev-parse','HEAD');
  };
  const plan=(policySha,head,{baselinePolicy}={})=>planFromRevisions({policyRoot:source,sourceRoot:source,
    policySha,base:main,head,repo:'fixture/nession',event:'pull_request',runId:'3',attempt:'1',
    ...(baselinePolicy && {baselinePolicy})});
  const outputs=report=>Object.fromEntries(Object.entries(qualityJobOutputs(report))
    .map(([key,value])=>[key,String(value)]));
  const exercised=head=>{
    const baseline=plan(active,head);
    const reference=plan(head,head,{baselinePolicy:active});
    // The observed candidate planner runs from its own checkout with the same
    // protected baseline; a JSON round-trip is the authenticated transport.
    const observed=JSON.parse(JSON.stringify(reference));
    verifyPlannerExercise(observed,reference,outputs(observed),baseline);
    return {baseline,reference};
  };
  // Workflow-only: the candidate never touches the changed web-coverage Gate.
  const trustedWorkflow=fs.readFileSync(path.join(trusted,workflow),'utf8');
  write(workflow,trustedWorkflow+'\n# Proposed dispatch change\n');
  let head=commit();
  let {baseline,reference}=exercised(head);
  assert.ok(baseline.selectedIds.includes('web-coverage'),'the baseline must require the changed Gate');
  assert.ok(reference.selectedIds.includes('web-coverage'),'the exercise must re-qualify the changed Gate');
  assert.ok(reference.groups.find(group=>group.ids.includes('web-coverage')).requires.includes('web-deps'));
  // Without the protected baseline comparison the reference drops the Gate;
  // the qualification must reject that narrower plan.
  const dropped=plan(head,head);
  assert.throws(()=>verifyPlannerExercise(dropped,dropped,outputs(dropped),baseline),
    /missing required baseline Gate web-coverage/);
  // A genuine candidate Gate change is qualified the same way.
  write(workflow,trustedWorkflow);
  write(coverage,fs.readFileSync(path.join(trusted,coverage),'utf8')+'\n# Proposed Gate change\n');
  head=commit();
  ({baseline,reference}=exercised(head));
  assert.ok(reference.selectedIds.includes('web-coverage'));
  // Both changes together also qualify.
  write(workflow,trustedWorkflow+'\n# Proposed dispatch change\n');
  head=commit();
  exercised(head);
  // The protected baseline override must exist on both sides or neither: an
  // observed report that records it against a reference without it is a
  // planner contract skew, not a qualification.
  const plain=plan(head,head),skewed=plan(head,head,{baselinePolicy:active});
  verifyPlannerExercise(plain,plain,outputs(plain),baseline);
  assert.throws(()=>verifyPlannerExercise(skewed,plain,outputs(skewed),baseline),
    /planner report differs from trusted reference/);
  // A genuinely dropped protected obligation still fails closed.
  write('gates/suites/quality-web-ci.gates',
    fs.readFileSync(path.join(trusted,'gates/suites/quality-web-ci.gates'),'utf8')
      .split('\n').filter(line=>line.trim()!=='web-eslint').join('\n'));
  head=commit();
  assert.throws(()=>plan(head,head,{baselinePolicy:active}),/removed-suite-obligation/);
});

test('an exact staged merge outranks a later squash on protected Main',async t=>{
  const {appendAutomaticRecord,bootstrapRegistry,loadRegistry,stagedPolicyOnMain}=
    await import('./quality-policy-registry.mjs');
  const repository=fs.mkdtempSync(path.join(os.tmpdir(),'quality-stage-disambiguation-'));
  t.after(()=>fs.rmSync(repository,{recursive:true,force:true}));
  git(repository,'clone','--bare','--depth=1','--no-tags',pathToFileURL(root).href,'.');
  git(repository,'config','user.name','Registry Fixture');
  git(repository,'config','user.email','fixture@example.invalid');
  const tree=git(repository,'rev-parse','HEAD^{tree}');
  const policyAt=revision=>({revision,manifest:inspectBundle(repository,revision).manifestDigest});
  const commit=(message,...parents)=>git(repository,'commit-tree',tree,
    ...parents.flatMap(parent=>['-p',parent]),'-m',message);
  const control=commit('Fixture control');
  const active=policyAt(control);
  const health={source:control,run:123,attempt:1,job:4,artifact:5,artifactDigest:'sha256:'+'c'.repeat(64),
    planDigest:'d'.repeat(64),selected:2,executed:2};
  const bootstrap=bootstrapRegistry(repository,active,health);
  const enrolled=appendAutomaticRecord(repository,bootstrap,bootstrap,{operation:'enroll-automatic',control,
    policy:active,run:'123',qualificationDigest:health.planDigest});
  const stage=(pr,stageControl,policy)=>({operation:'stage-automatic',classification:'isolated-test-addition',pr,
    policy,expectedActive:active,control:stageControl,run:200+pr,attempt:1,artifact:300+pr,
    qualifiedAt:'2026-12-08T00:00:00Z',artifactDigest:health.artifactDigest,
    qualificationDigest:health.planDigest});
  const candidateA=policyAt(commit('Candidate A',control));
  const legacyMerge=commit('Legacy merge',control,candidateA.revision);
  const afterA=appendAutomaticRecord(repository,bootstrap,enrolled.commit,stage(11,control,candidateA));
  const candidateB=policyAt(commit('Candidate B',legacyMerge));
  const laterSquash=commit('Later squash',legacyMerge);
  appendAutomaticRecord(repository,bootstrap,afterA.commit,stage(12,legacyMerge,candidateB));
  const lookup={readPr:number=>({number,merged:true,
      merge_commit_sha:number===11?legacyMerge:laterSquash,
      base:{repo:{full_name:'BestNathan/nession'},ref:'main',sha:number===11?control:legacyMerge},
      head:{repo:{full_name:'BestNathan/nession'},
        sha:number===11?candidateA.revision:candidateB.revision}}),
    readCommitPulls:merge=>[merge===legacyMerge
      ?{number:11,merged_at:'2026-12-08T00:00:00Z',merge_commit_sha:legacyMerge,
        base:{sha:control},head:{sha:candidateA.revision}}
      :{number:12,merged_at:'2026-12-08T00:00:00Z',merge_commit_sha:laterSquash,
        base:{sha:legacyMerge},head:{sha:candidateB.revision}}]};
  const state=loadRegistry(repository,bootstrap);
  const selected=stagedPolicyOnMain(repository,state,laterSquash,lookup);
  assert.equal(selected.merge,legacyMerge,'the exact staged merge must not be shadowed by a later squash');
  assert.equal(selected.stage.pr,11);
  assert.deepEqual(selected.policy,candidateA);
});

test('two staged squashes on protected Main stay ambiguous and fail closed',async t=>{
  const {appendAutomaticRecord,bootstrapRegistry,loadRegistry,stagedPolicyOnMain}=
    await import('./quality-policy-registry.mjs');
  const repository=fs.mkdtempSync(path.join(os.tmpdir(),'quality-stage-ambiguity-'));
  t.after(()=>fs.rmSync(repository,{recursive:true,force:true}));
  git(repository,'clone','--bare','--depth=1','--no-tags',pathToFileURL(root).href,'.');
  git(repository,'config','user.name','Registry Fixture');
  git(repository,'config','user.email','fixture@example.invalid');
  const tree=git(repository,'rev-parse','HEAD^{tree}');
  const policyAt=revision=>({revision,manifest:inspectBundle(repository,revision).manifestDigest});
  const commit=(message,...parents)=>git(repository,'commit-tree',tree,
    ...parents.flatMap(parent=>['-p',parent]),'-m',message);
  const control=commit('Fixture control');
  const active=policyAt(control);
  const health={source:control,run:123,attempt:1,job:4,artifact:5,artifactDigest:'sha256:'+'c'.repeat(64),
    planDigest:'d'.repeat(64),selected:2,executed:2};
  const bootstrap=bootstrapRegistry(repository,active,health);
  const enrolled=appendAutomaticRecord(repository,bootstrap,bootstrap,{operation:'enroll-automatic',control,
    policy:active,run:'123',qualificationDigest:health.planDigest});
  const stage=(pr,stageControl,policy)=>({operation:'stage-automatic',classification:'isolated-test-addition',pr,
    policy,expectedActive:active,control:stageControl,run:200+pr,attempt:1,artifact:300+pr,
    qualifiedAt:'2026-12-08T00:00:00Z',artifactDigest:health.artifactDigest,
    qualificationDigest:health.planDigest});
  const candidateC=policyAt(commit('Candidate C',control));
  const squashC=commit('Squash C',control);
  const afterC=appendAutomaticRecord(repository,bootstrap,enrolled.commit,stage(21,control,candidateC));
  const candidateD=policyAt(commit('Candidate D',squashC));
  const squashD=commit('Squash D',squashC);
  appendAutomaticRecord(repository,bootstrap,afterC.commit,stage(22,squashC,candidateD));
  const lookup={readPr:number=>({number,merged:true,
      merge_commit_sha:number===21?squashC:squashD,
      base:{repo:{full_name:'BestNathan/nession'},ref:'main',sha:number===21?control:squashC},
      head:{repo:{full_name:'BestNathan/nession'},
        sha:number===21?candidateC.revision:candidateD.revision}}),
    readCommitPulls:merge=>[merge===squashC
      ?{number:21,merged_at:'2026-12-08T00:00:00Z',merge_commit_sha:squashC,
        base:{sha:control},head:{sha:candidateC.revision}}
      :{number:22,merged_at:'2026-12-08T00:00:00Z',merge_commit_sha:squashD,
        base:{sha:squashC},head:{sha:candidateD.revision}}]};
  const state=loadRegistry(repository,bootstrap);
  assert.throws(()=>stagedPolicyOnMain(repository,state,squashD,lookup),/ambiguous staged squash/);
});

test('bootstrap enrollment cannot admit a replacement producer or foreign control',async t=>{
  const {verifyEnrollmentProducer}=await import('./quality-registry-automation.mjs');
  const directory=fs.mkdtempSync(path.join(os.tmpdir(),'quality-enrollment-'));
  t.after(()=>fs.rmSync(directory,{recursive:true,force:true}));
  git(directory,'clone','--bare','--shared',root,'.');
  git(directory,'config','user.name','Enrollment Fixture');
  git(directory,'config','user.email','fixture@example.invalid');
  const base=git(directory,'rev-parse','HEAD');
  const unchanged=git(directory,'commit-tree','HEAD^{tree}','-p',base,'-m','Same producers');
  const foreign=git(directory,'commit-tree','HEAD^{tree}','-m','Foreign control');
  const tampered=git(directory,'commit-tree','HEAD:gates','-p',base,'-m','Unreviewed producer tree');
  assert.doesNotThrow(()=>verifyEnrollmentProducer(directory,base,unchanged));
  assert.throws(()=>verifyEnrollmentProducer(directory,base,tampered),/changed an already admitted Quality producer/);
  assert.throws(()=>verifyEnrollmentProducer(directory,base,foreign),/baseline is outside protected Main/);
});

test('committed owner-reviewed stages recover read-only after the original writer loses readback',async t=>{
  const {recoverCommittedStage}=await import('./quality-registry-automation.mjs');
  const repository=fs.mkdtempSync(path.join(os.tmpdir(),'quality-stage-readback-'));
  t.after(()=>fs.rmSync(repository,{recursive:true,force:true}));
  git(repository,'init','-q');
  const repo='BestNathan/nession';
  const control='a'.repeat(40), source='b'.repeat(40), manifest='c'.repeat(64);
  const active={revision:'d'.repeat(40),manifest:'e'.repeat(64)};
  const approval={id:456,actor:77,source,reviewedAt:'2026-12-08T18:35:12Z',artifact:12,digest:'1'.repeat(64)};
  const qualification={artifact:34,qualificationDigest:'2'.repeat(64),
    artifactDigest:'sha256:'+'3'.repeat(64),qualifiedAt:'2026-12-08T18:39:38Z'};
  const write=record=>{
    fs.writeFileSync(path.join(repository,'quality-policy.json'),JSON.stringify(record));
    git(repository,'add','quality-policy.json');
    git(repository,'-c','user.name=Fixture','-c','user.email=fx@example.invalid','commit','-qm','record');
    return git(repository,'rev-parse','HEAD');
  };
  const parent=write({operation:'health'});
  const stage={schemaVersion:1,operation:'stage-automatic',classification:'owner-review',
    previous:parent,control,expectedActive:active,policy:{revision:source,manifest},
    pr:5168,run:789,attempt:2,approval,...qualification};
  const child=write(stage);
  const advanced=write({operation:'health'});
  const pr={number:5168,state:'open',draft:false,base:{ref:'main',sha:control,repo:{full_name:repo}},
    head:{sha:source,repo:{full_name:repo}},body:'Quality policy exception review: 456'};
  const event={number:5168,pull_request:{head:{sha:source}},sender:{id:101}};
  const main={name:'main',protected:true,commit:{sha:control}};
  const registry=commit=>({name:'quality-policy-state',protected:true,commit:{sha:commit}});
  const input={root:repository,state:{commit:child,active},stage,pr,event,control,manifest};
  const review=async(id,expected)=>{
    assert.equal(id,'456');
    assert.deepEqual(expected,{control,active:active.revision,policy:source,source,manifest,registryCommit:parent});
    return approval;
  };
  const preflight=async({pr:live,event:original,runId,attempt})=>{
    assert.deepEqual(live,pr);
    assert.deepEqual(original,event);
    assert.equal(runId,'789');
    assert.equal(attempt,'2');
    return qualification;
  };
  const read=async route=>{
    if(route==='branches/main') return main;
    if(route==='branches/quality-policy-state') return registry(child);
    if(route==='pulls/5168') return pr;
    if(route==='pulls/5168/reviews?per_page=100') return [];
    assert.fail('unexpected read: '+route);
  };
  const recover=(change={},api=read,proofs={})=>recoverCommittedStage({...input,...change},api,
    {review,preflight,...proofs});
  // The old workflow attempt can fail after the push. Both invocations use
  // that same staged Git object and proof, with no writes or new approval.
  const before=git(repository,'show-ref');
  assert.equal(await recover(),null);
  assert.equal(await recover(),null);
  assert.equal(git(repository,'show-ref'),before);
  await assert.rejects(recover({state:{commit:parent,active}}),/exact staged Registry tip/);
  await assert.rejects(recover({state:{commit:advanced,active}}),/exact staged Registry tip/);
  await assert.rejects(recover({},route=>route==='branches/quality-policy-state'?registry(advanced):read(route)),
    /Registry advanced/);
  await assert.rejects(recover({},route=>route==='branches/main'?{...main,commit:{sha:source}}:read(route)),
    /Main moved/);
  await assert.rejects(recover({pr:{...pr,head:{...pr.head,sha:'f'.repeat(40)}}}),/stage candidate/);
  await assert.rejects(recover({pr:{...pr,body:''}}),/original owner review locator/);
  await assert.rejects(recover({stage:{...stage,qualificationDigest:'4'.repeat(64)}}),/exact staged Registry tip/);
  await assert.rejects(recover({},read,{review:async()=>{throw Error('missing authenticated review');}}),
    /missing authenticated review/);
  await assert.rejects(recover({},read,{review:async()=>({...approval,actor:88})}),/staged owner review/);
  await assert.rejects(recover({},read,{preflight:async()=>({...qualification,artifact:35})}),/staged qualification/);
  await assert.rejects(recover({},route=>route.endsWith('/reviews?per_page=100')
    ? [{user:{id:approval.actor},state:'CHANGES_REQUESTED',submitted_at:'2026-12-08T20:35:12Z'}] : read(route)),
    /superseded by an owner decision/);
});

test('protected-maintenance stages are recorded without owner approval',async t=>{
  const {appendAutomaticRecord,bootstrapRegistry,loadRegistry}=await import('./quality-policy-registry.mjs');
  const repository=fs.mkdtempSync(path.join(os.tmpdir(),'quality-maintenance-registry-'));
  t.after(()=>fs.rmSync(repository,{recursive:true,force:true}));
  git(repository,'clone','--bare','--depth=1','--no-tags',pathToFileURL(root).href,'.');
  git(repository,'config','user.name','Registry Fixture');
  git(repository,'config','user.email','fixture@example.invalid');
  const control=git(repository,'commit-tree','HEAD^{tree}','-m','Fixture control');
  const candidate=git(repository,'commit-tree','HEAD^{tree}','-p',control,'-m','Candidate');
  const policy=revision=>({revision,manifest:inspectBundle(repository,revision).manifestDigest});
  const health={source:control,run:123,attempt:1,job:4,artifact:5,
    artifactDigest:'sha256:'+'c'.repeat(64),planDigest:'d'.repeat(64),selected:2,executed:2};
  const bootstrap=bootstrapRegistry(repository,policy(control),health);
  const enrolled=appendAutomaticRecord(repository,bootstrap,bootstrap,{operation:'enroll-automatic',control,
    policy:policy(control),run:'123',qualificationDigest:health.planDigest});
  const staged=appendAutomaticRecord(repository,bootstrap,enrolled.commit,{operation:'stage-automatic',
    classification:'protected-maintenance',pr:1,policy:policy(candidate),expectedActive:policy(control),
    control,run:100,attempt:1,artifact:2,qualifiedAt:'2026-12-08T00:00:00Z',
    artifactDigest:health.artifactDigest,qualificationDigest:health.planDigest});
  const state=loadRegistry(repository,bootstrap,staged.commit);
  assert.equal(state.stages[0].classification,'protected-maintenance');
  assert.equal(state.stages[0].approval,undefined);
});

// 2026-12-14 #5029 owner decision: retire the Quality Registry as an active
// governance dependency. These invariants keep a policy pin/stage or a
// self-authorizing workflow path from silently returning.
test('Quality governance stays registry-free and admits producer changes only through the protected preflight',()=>{
  const file=relative=>fs.readFileSync(path.join(root,relative),'utf8');
  const quality=file('.github/workflows/ci-quality.yml');
  const preflight=file('.github/workflows/ci-quality-policy-preflight.yml');
  const convergence=file('.github/workflows/release-staging-convergence.yml');
  const retired=['.github/workflows/ci-quality-policy-registry.yml',
    '.github/workflows/ci-quality-policy-review.yml',
    'scripts/ci/prepare-quality-registry-automation.sh',
    'scripts/ci/publish-quality-registry-update.sh',
    'scripts/ci/quality-registry-branch-rules.sh'];
  for (const pathname of retired) {
    assert.equal(fs.existsSync(path.join(root,pathname)),false,'retired registry file returned: '+pathname);
  }
  for (const [name,source] of Object.entries({quality,preflight,convergence})) {
    assert.ok(!/QUALITY_POLICY_REGISTRY|quality-policy-state|registry_bootstrap|registryCommit|stage_quality_policy|quality-policy-eligibility|quality-policy-registry\.mjs/.test(source),
      name+' reintroduced a live registry dependency');
  }
  // Ordinary Quality pins the current protected Main revision and preserves
  // that exact revision across retries. Native source admission requires
  // read-only PR metadata; keep it scoped to the three authenticated jobs.
  assert.match(quality,/Pin protected Main policy for the Quality run/);
  assert.match(quality,/git\/ref\/heads\/main/);
  const nativeMetadataJobs = ['scope','gate','atomic-receipts'];
  for (const name of nativeMetadataJobs) {
    const start = quality.indexOf('\n  '+name+':\n');
    assert.ok(start >= 0,'missing native source admission job '+name);
    const body = quality.slice(start+1).split(/\n  [a-zA-Z_][\w-]*:\s*\n/,1)[0];
    assert.match(body,/^      pull-requests: read$/m,'missing exact read-only native metadata access');
  }
  assert.equal((quality.match(/^\s+pull-requests: read$/gm)??[]).length,nativeMetadataJobs.length,
    'PR metadata permission outside the authenticated native route');
  assert.ok(!/pull-requests:\s*write/.test(quality),'Quality may not write PR metadata');
  assert.ok(!/squash[_-](?:lookup|resolve)|QUALITY_POLICY_REGISTRY/.test(quality),'retired squash lookup returned');
  // The required convergence verdict is owned by the protected preflight
  // alone; no stage result or maintenance output can defer it.
  assert.ok(convergence.includes('finish_quality_preflight:\n    needs: [classify_pr, quality_preflight]'));
  // The verdict job only runs for a real classified producer change, and a
  // skipped or failed preflight can only publish failure.
  assert.ok(convergence.includes("if: always() && needs.classify_pr.result == 'success' && needs.classify_pr.outputs.quality_source != ''"));
  assert.ok(convergence.includes("PREFLIGHT_RESULT: ${{ needs.quality_preflight.result == 'success' && 'success' || 'failure' }}"));
  assert.equal((convergence.match(/PREFLIGHT_RESULT:/g)??[]).length,1);
  // The reusable preflight itself fails closed: contract-only inspect must
  // succeed, and retired duplicate workload / legacy Staging Convergence
  // controller jobs must not return.
  assert.match(preflight,/automatic_result:\n    if: always\(\)/);
  assert.ok(preflight.includes('test "$INSPECT" = success'));
  assert.ok(!/^  workload:\s*$/m.test(preflight),'retired duplicate workload job returned');
  assert.ok(!/^  converge:\s*$/m.test(convergence),'retired legacy Staging Convergence controller returned');
  assert.ok(convergence.includes('execute_gates: false'),'automatic preflight must stay contract-only');
  // A changed Quality producer is still admitted only through the reusable
  // protected preflight executed from protected Main.
  assert.match(convergence,/uses: \.\/\.github\/workflows\/ci-quality-policy-preflight\.yml/);
  assert.match(convergence,/finish-quality-preflight/);
  assert.match(preflight,/^  workflow_call:/m);
});

test('planFromRevisions attaches sealed executionScopes and forces full on workflow change (#5777 SC-01)', t => {
  const { source, write, commit } = policyFixture(t);
  const base = commit();
  write('docs/targeted.md', '# targeted\n');
  const targetedHead = commit();
  const targeted = planFromRevisions({
    policyRoot: source, sourceRoot: source, policySha: base, base, head: targetedHead,
    repo: 'BestNathan/nession', event: 'pull_request', runId: '1', attempt: '1',
  });
  assert.equal(targeted.executionScopes?.kind, 'nession.gate-scope.v1');
  assert.equal(targeted.executionScopes?.head, targetedHead);
  assert.equal(targeted.executionScopes?.mode, 'scoped');
  assert.equal(targeted.scopeDigest, targeted.executionScopes?.scopeDigest);
  assert.match(targeted.scopeDigest, /^[a-f0-9]{64}$/);
  const { reportDigest: tDigest, ...tPayload } = targeted;
  assert.equal(tDigest, digest(tPayload));

  write('.github/workflows/ci-quality.yml', fs.readFileSync(path.join(source, '.github/workflows/ci-quality.yml'), 'utf8') + '\n# dispatch touch\n');
  const wfHead = commit();
  const wfPlan = planFromRevisions({
    policyRoot: source, sourceRoot: source, policySha: base, base, head: wfHead,
    repo: 'BestNathan/nession', event: 'pull_request', runId: '2', attempt: '1',
  });
  assert.equal(wfPlan.executionScopes?.mode, 'full');
  assert.equal(wfPlan.executionScopes?.reason, 'quality-dispatch-change');
  assert.equal(wfPlan.scopeDigest, wfPlan.executionScopes?.scopeDigest);
});

test('APPROVED_GATE_MIGRATIONS and evaluateGateMigration fail closed on unapproved transitions (#5837)', () => {
  // Unresolved loose Quality Gates must remain excluded from the allowlist.
  for (const unresolved of ['instruction-contract', 'gitops-host-contract', 'gitops-storage-contract', 'gitops-tls-contract']) {
    assert.equal(Object.hasOwn(APPROVED_GATE_MIGRATIONS, unresolved), false, unresolved + ' must stay excluded');
  }
  const approvedCount = Object.keys(APPROVED_GATE_MIGRATIONS).length;
  assert.equal(approvedCount, 83, 'expected 5 SC-01 narrowings + 78 SC-02 loose->strict entries');

  // Positive: approved loose -> strict with non-empty GATE_INPUTS.
  assert.deepEqual(
    evaluateGateMigration(
      { id: 'task-runner-selftest', mode: 'loose', inputs: ['scripts/task-runner.mjs'] },
      { id: 'task-runner-selftest', mode: 'strict', inputs: ['scripts/task-runner.mjs'] },
    ),
    [],
  );

  // Positive: approved SC-01 narrowing with all required replacement inputs.
  const tmuxMigration = APPROVED_GATE_MIGRATIONS['tmux-socket-isolation-selftest'];
  assert.deepEqual(
    evaluateGateMigration(
      { id: 'tmux-socket-isolation-selftest', mode: 'strict', inputs: [...tmuxMigration.removeInputs, 'scripts/check-tmux-socket.mjs'] },
      { id: 'tmux-socket-isolation-selftest', mode: 'strict', inputs: [...tmuxMigration.requireInputs] },
    ),
    [],
  );

  // Negative: unlisted loose -> strict fails closed.
  assert.deepEqual(
    evaluateGateMigration(
      { id: 'instruction-contract', mode: 'loose', inputs: ['scripts/instruction-contract.mjs'] },
      { id: 'instruction-contract', mode: 'strict', inputs: ['scripts/instruction-contract.mjs'] },
    ),
    [{ id: 'instruction-contract', reason: 'changed-match-mode' }],
  );

  // Negative: strict -> loose is always rejected even with a synthetic custom allowlist entry.
  assert.deepEqual(
    evaluateGateMigration(
      { id: 'custom-gate', mode: 'strict', inputs: ['a.sh'] },
      { id: 'custom-gate', mode: 'loose', inputs: ['a.sh'] },
      { 'custom-gate': { modeTransition: { from: 'strict', to: 'loose' } } },
    ),
    [{ id: 'custom-gate', reason: 'changed-match-mode' }],
  );

  // Negative: approved loose -> strict with empty or whitespace-only inputs fails closed.
  assert.deepEqual(
    evaluateGateMigration(
      { id: 'task-runner-selftest', mode: 'loose', inputs: ['scripts/task-runner.mjs'] },
      { id: 'task-runner-selftest', mode: 'strict', inputs: [] },
    ),
    [
      { id: 'task-runner-selftest', reason: 'changed-match-mode' },
      { id: 'task-runner-selftest', reason: 'removed-declared-input', removed: ['scripts/task-runner.mjs'] },
    ],
  );
  assert.deepEqual(
    evaluateGateMigration(
      { id: 'task-runner-selftest', mode: 'loose', inputs: [] },
      { id: 'task-runner-selftest', mode: 'strict', inputs: ['   '] },
    ),
    [{ id: 'task-runner-selftest', reason: 'changed-match-mode' }],
  );

  // Negative: unlisted input removal on an approved SC-02 gate fails closed.
  assert.deepEqual(
    evaluateGateMigration(
      { id: 'task-runner-selftest', mode: 'loose', inputs: ['scripts/task-runner.mjs', 'scripts/extra.mjs'] },
      { id: 'task-runner-selftest', mode: 'strict', inputs: ['scripts/task-runner.mjs'] },
    ),
    [{ id: 'task-runner-selftest', reason: 'removed-declared-input', removed: ['scripts/extra.mjs'] }],
  );

  // Negative: approved SC-01 removal missing any single required replacement input fails closed.
  const incompleteInputs = tmuxMigration.requireInputs.filter(item => item !== 'scripts/check-tmux-socket-selftest.sh');
  assert.deepEqual(
    evaluateGateMigration(
      { id: 'tmux-socket-isolation-selftest', mode: 'strict', inputs: [...tmuxMigration.removeInputs, 'scripts/check-tmux-socket.mjs'] },
      { id: 'tmux-socket-isolation-selftest', mode: 'strict', inputs: incompleteInputs },
    ),
    [{
      id: 'tmux-socket-isolation-selftest',
      reason: 'removed-declared-input',
      removed: [...tmuxMigration.removeInputs],
      missingRequired: ['scripts/check-tmux-socket-selftest.sh'],
    }],
  );

  // Negative: unapproved extra removal on an approved SC-01 gate fails closed.
  assert.deepEqual(
    evaluateGateMigration(
      { id: 'tmux-socket-isolation-selftest', mode: 'strict', inputs: [...tmuxMigration.removeInputs, 'scripts/extra.sh'] },
      { id: 'tmux-socket-isolation-selftest', mode: 'strict', inputs: [...tmuxMigration.requireInputs] },
    ),
    [{ id: 'tmux-socket-isolation-selftest', reason: 'removed-declared-input', removed: ['scripts/extra.sh'] }],
  );
});

test('compareBundles enforces APPROVED_GATE_MIGRATIONS while preserving capability, Gate, suite and architecture blockers (#5837)', t => {
  const { source, write, commit } = policyFixture(t);
  const taskRunnerFile = 'gates/checks/task-runner-selftest.sh';
  const taskRunnerOrig = fs.readFileSync(path.join(source, taskRunnerFile), 'utf8')
    .replace("GATE_MATCH_MODE='strict'", "GATE_MATCH_MODE='loose'");
  const tmuxFile = 'gates/checks/tmux-socket-isolation-selftest.sh';
  const tmuxMigration = APPROVED_GATE_MIGRATIONS['tmux-socket-isolation-selftest'];
  const tmuxBroadInputs = [...tmuxMigration.removeInputs, 'scripts/check-tmux-socket.mjs'];
  const tmuxOrig = fs.readFileSync(path.join(source, tmuxFile), 'utf8').replace(
    /GATE_INPUTS=\([\s\S]*?\)/m,
    `GATE_INPUTS=(\n${tmuxBroadInputs.map(input => `  '${input}'`).join('\n')}\n)`,
  );
  // Seed pre-migration baseline explicitly so this contract test stays valid after #5837 merges.
  write(taskRunnerFile, taskRunnerOrig);
  write(tmuxFile, tmuxOrig);
  const baseline = commit();

  // 1. Approved loose -> strict passes cleanly.
  write(taskRunnerFile, taskRunnerOrig.replace("GATE_MATCH_MODE='loose'", "GATE_MATCH_MODE='strict'"));
  assert.deepEqual(compareBundles(source, baseline, commit()).blockers, []);

  // 2. Unlisted loose -> strict (instruction-contract) fails closed with changed-match-mode.
  write(taskRunnerFile, taskRunnerOrig);
  const instrFile = 'gates/checks/instruction-contract.sh';
  const instrOrig = fs.readFileSync(path.join(source, instrFile), 'utf8');
  write(instrFile, instrOrig.replace("GATE_MATCH_MODE='loose'", "GATE_MATCH_MODE='strict'"));
  assert.ok(compareBundles(source, baseline, commit()).blockers.some(
    b => b.id === 'instruction-contract' && b.reason === 'changed-match-mode',
  ));
  write(instrFile, instrOrig);

  // 3. Approved SC-01 narrowing with all required replacement inputs passes cleanly.
  const narrowedTmux = tmuxOrig.replace(
    /GATE_INPUTS=\([\s\S]*?\)/m,
    "GATE_INPUTS=(\n  'scripts/check-tmux-socket-selftest.sh'\n  'scripts/check-tmux-socket.sh'\n  'scripts/check-tmux-socket.mjs'\n)",
  );
  assert.notEqual(narrowedTmux, tmuxOrig);
  write(tmuxFile, narrowedTmux);
  assert.deepEqual(compareBundles(source, baseline, commit()).blockers, []);

  // 4. Omitting one required replacement input fails closed with removed-declared-input.
  write(tmuxFile, narrowedTmux.replace("  'scripts/check-tmux-socket-selftest.sh'\n", ''));
  assert.ok(compareBundles(source, baseline, commit()).blockers.some(
    b => b.id === 'tmux-socket-isolation-selftest' && b.reason === 'removed-declared-input',
  ));
  write(tmuxFile, tmuxOrig);

  // 5. Removing a capability from an allowlisted Gate STILL fails closed.
  write(taskRunnerFile, taskRunnerOrig.replace("GATE_REQUIRES=('node')", "GATE_REQUIRES=('bash')"));
  assert.ok(compareBundles(source, baseline, commit()).blockers.some(
    b => b.id === 'task-runner-selftest' && b.reason === 'removed-capability',
  ));
  write(taskRunnerFile, taskRunnerOrig);

  // 6. Removing an allowlisted Gate from a suite STILL fails closed.
  const suiteFile = 'gates/suites/quality-tooling.gates';
  const suiteOrig = fs.readFileSync(path.join(source, suiteFile), 'utf8');
  write(suiteFile, suiteOrig.replace(/^task-runner-selftest\n/m, ''));
  assert.ok(compareBundles(source, baseline, commit()).blockers.some(
    b => b.id === 'task-runner-selftest' && b.reason === 'removed-suite-obligation',
  ));
  write(suiteFile, suiteOrig);

  // 7. Removing an allowlisted Gate entirely STILL fails closed.
  fs.unlinkSync(path.join(source, taskRunnerFile));
  assert.throws(() => compareBundles(source, baseline, commit()), /unregistered Gate in suite quality-tooling/);
  write(suiteFile, suiteOrig.replace(/^task-runner-selftest\n/m, ''));
  assert.ok(compareBundles(source, baseline, commit()).blockers.some(
    b => b.id === 'task-runner-selftest' && b.reason === 'removed-gate',
  ));
  write(suiteFile, suiteOrig);
  write(taskRunnerFile, taskRunnerOrig);
  fs.chmodSync(path.join(source, taskRunnerFile), 0o755);

  // 8. gate-architecture violation STILL fails closed alongside an allowlisted migration.
  write(taskRunnerFile, taskRunnerOrig.replace("GATE_MATCH_MODE='loose'", "GATE_MATCH_MODE='strict'"));
  write('.github/actions/shadow/action.yml', 'run: bash scripts/ci/chrome-linux-canary/run.sh\n');
  assert.ok(compareBundles(source, baseline, commit()).blockers.some(b => b.id === 'gate-architecture'));
});
