#!/usr/bin/env node
// #2095: Execute the production Quality selector against real Git diffs.
// Execute the exact Workflow diff and its canonical quality-scope.mjs router. Do not duplicate rules.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {spawnSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
import {prPaths,matchesAny} from './lib/workflow-pr-paths.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const sources = {};
const sourceFiles = {
  quality:'ci-quality.yml',
  e2e:'e2e-tests.yml',
  cases:'acceptance-case-smoke.yml',
  scenario:'e2e-scenario-smoke.yml',
};
for (const [name,filename] of Object.entries(sourceFiles))
  sources[name] = fs.readFileSync(path.join(root,'.github/workflows',filename),'utf8');

function classifier() {
  const lines=sources.quality.split('\n');
  const i=lines.indexOf('      - name: Classify the exact PR or main-push change');
  assert.ok(i>=0,'production Quality selector missing');
  assert.ok(sources.quality.includes('path: trusted') && sources.quality.includes('ref: ${{ steps.policy.outputs.sha }}'),
    'Quality scope must load trusted Main policy for historical PR heads');
  const j=lines.indexOf('        run: |',i);
  assert.ok(j>i,'production Quality run block missing');
  const body=[];
  for(let n=j+1;n<lines.length;n++){
    if(lines[n].startsWith('          '))body.push(lines[n].slice(10));
    else if(!lines[n].trim())body.push('');
    else break;
  }
  const script=body.join('\n');
  assert.ok(script.includes('git merge-base') && script.includes('git diff --no-renames --name-only -z') && script.includes('git rev-parse "$target^1"') && script.includes('node ../trusted/scripts/ci/quality-scope.mjs'),
    'Quality selector must use exact PR diff');
  return script;
}
const globs=Object.fromEntries(Object.entries(sources)
  .map(([key,s])=>[key,prPaths(s,sourceFiles[key])]));
// Only the three named exact-head producers may have no PR paths filter;
// removing the filter on any other workflow or broadening branches fails.
for(const key of ['quality','e2e','cases']){
  assert.deepEqual(globs[key],['**'],'zero-net-diff PR must trigger '+key);
  assert.throws(()=>prPaths(sources[key],'untrusted-workflow.yml'),/paths missing/);
  assert.throws(()=>prPaths(sources[key].replace('  pull_request:\n    branches: [staging, main]',
    '  pull_request:\n    branches: [main]'),sourceFiles[key]),/branch\/scope guard/);
}
const script=classifier();
const cases=[
  {name:'controller-only', files:['.github/workflows/agent-controller-dispatch.yml'], quality:[false,false,false,true,false], e2e:false,cases:false,scenario:false},
  {name:'rust-only', files:['crates/nession-server/src/lib.rs'], quality:[true,false,false,false,false], e2e:true,cases:true,scenario:true},
  {name:'web-only', files:['web/src/App.tsx'], quality:[false,true,true,false,false], e2e:true,cases:true,scenario:false},
  {name:'web-terminal', files:['web/src/product/terminal/index.ts'], quality:[false,true,true,false,false], e2e:true,cases:true,scenario:true},
  {name:'acceptance-case', files:['e2e/acceptance/cases/1258/SC-03/verify.js'], quality:[false,false,true,false,false], e2e:true,cases:true,scenario:false},
  {name:'scenario', files:['e2e/scenarios/terminal-attach-resume.mjs'], quality:[false,false,true,false,false], e2e:true,cases:true,scenario:true},
  {name:'fixture-only', files:['e2e/fixtures/agent-development/qwen-repair-source.md'], quality:[false,false,false,false,false], e2e:true,cases:true,scenario:false},
  {name:'shared-gate', files:['gates/checks/quality.sh'], quality:[true,true,true,false,false], e2e:true,cases:true,scenario:false},
  {name:'shared-script', files:['scripts/acceptance-case-smoke-select.mjs'], quality:[false,false,true,false,false], e2e:true,cases:true,scenario:false},
  {name:'cargo-lock', files:['Cargo.lock'], quality:[true,false,false,false,false], e2e:true,cases:true,scenario:true},
  {name:'rust-clippy-config', files:['clippy.toml'], quality:[true,false,false,false,false], e2e:false,cases:false,scenario:false},
  {name:'quality-yaml', files:['.github/workflows/ci-quality.yml'], quality:[true,true,true,true,false], e2e:false,cases:false,scenario:false},
  {name:'e2e-yaml', files:['.github/workflows/e2e-tests.yml'], quality:[false,false,false,true,false], e2e:true,cases:false,scenario:false},
  {name:'case-yaml', files:['.github/workflows/acceptance-case-smoke.yml'], quality:[false,false,true,true,false], e2e:false,cases:true,scenario:false},
  {name:'docs-only', files:['docs/engineering/notes.md'], quality:null, e2e:false,cases:false,scenario:false},
];
function git(dir,args) {
  const r=spawnSync('git',args,{cwd:dir,encoding:'utf8'});
  assert.equal(r.status,0,'git '+args.join(' ')+' failed: '+r.stderr);
  return r.stdout.trim();
}
function select(files,eventName='pull_request') {
  const workspace=fs.mkdtempSync(path.join(os.tmpdir(),'nession-ci-scope-'));
  const dir=path.join(workspace,'source');
  fs.mkdirSync(dir);
  try {
    git(dir,['init','-q']);
    git(dir,['config','user.name','CI Fixture']);
    git(dir,['config','user.email','ci@example.invalid']);
    fs.writeFileSync(path.join(dir,'base.txt'),'base\n');
    // A historical PR head deliberately has no selector; trusted Main owns it.
    fs.mkdirSync(path.join(workspace,'trusted','scripts','ci'),{recursive:true});
    fs.copyFileSync(path.join(root,'scripts/ci/quality-scope.mjs'),path.join(workspace,'trusted/scripts/ci/quality-scope.mjs'));

    const trusted=path.join(workspace,'trusted');
    git(trusted,['init','-q']);git(trusted,['add','.']);
    git(trusted,['-c','user.name=Fixture','-c','user.email=ci@example.invalid','commit','-qm','policy']);
    git(dir,['add','.']);git(dir,['commit','-qm','base']);
    const base=git(dir,['rev-parse','HEAD']);
    for(const file of files) {
      const dest=path.join(dir,file);
      fs.mkdirSync(path.dirname(dest),{recursive:true});
      fs.writeFileSync(dest,'changed\n');
    }
    git(dir,['add','.']);git(dir,['commit','-qm','changes']);
    const head=git(dir,['rev-parse','HEAD']), output=path.join(dir,'out');
    const result=spawnSync('bash',['-c',script],{cwd:dir,encoding:'utf8',env:{
      ...process.env,EXPECTED_POLICY:git(trusted,['rev-parse','HEAD']),EVENT_NAME:eventName,PR_BASE_SHA:base,PR_HEAD_SHA:head,GITHUB_SHA:head,
      GITHUB_OUTPUT:output,RUNNER_TEMP:dir,
    }});
    assert.equal(result.status,0,'Quality scope failed: '+result.stderr+' '+result.stdout);
    const values=Object.fromEntries(fs.readFileSync(output,'utf8').trim().split('\n').map(s=>s.split('=')));
    return ['rust','web','tooling','workflow','instruction'].map(key=>values[key]==='true');
  } finally {fs.rmSync(workspace,{recursive:true,force:true});}
}
for(const fixture of cases) {
  for(const key of ['quality','e2e','cases','scenario']) {
    const matched=fixture.files.some(file=>matchesAny(globs[key],file));
    // A PR event cannot use a path filter if empty-tree integration heads
    // must be checked. The canonical Quality job selector still scopes work.
    const expected=key==='scenario'?fixture.scenario:true;
    assert.equal(matched,expected,key+' trigger mismatch for '+fixture.name);
  }
  if(fixture.quality!==null)
    assert.deepEqual(select(fixture.files),fixture.quality,
      'Quality PR jobs incorrectly selected for '+fixture.name);
  // A main-push owns its independent exact-commit source scope. Inapplicable
  // module jobs must remain skipped, not pass because the workflow is green.
  assert.deepEqual(select(fixture.files,'push'),
    fixture.quality??[false,false,false,false,false],
    'Quality merged-SHA jobs incorrectly selected for '+fixture.name);
}
console.log('CI trigger scopes: '+cases.length+' exact-diff regression fixtures passed');
