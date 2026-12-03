import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {execFileSync} from 'node:child_process';
import test from 'node:test';
import {atomicQualityPlan,qualityJobOutputs} from './quality-plan.mjs';
import {qualityProfiles} from './quality-scope.mjs';
import {producerScope} from './quality-producers.mjs';

const root = fileURLToPath(new URL('../../',import.meta.url));
const env = Object.fromEntries(Object.entries(process.env).filter(([key])=>!key.startsWith('GIT_')));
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
    git(dir,'-c','user.name=Fixture','-c','user.email=fx@example.invalid','commit','-qm','fixture');
    return git(dir,'rev-parse','HEAD');
  };
  const policySha=commit(trusted);
  git(tmp,'clone','-q',trusted,source);
  const plan = () => atomicQualityPlan({policyRoot:trusted,sourceRoot:source,policySha,base:policySha,
    head:git(source,'rev-parse','HEAD'),repo:'fixture/nession',event:'pull_request',runId:'3',attempt:'1'});
  const write = (file,data)=>{
    fs.mkdirSync(path.dirname(path.join(source,file)),{recursive:true});
    fs.writeFileSync(path.join(source,file),data);
  };
  return {source,plan,commit:()=>commit(source),write};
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
