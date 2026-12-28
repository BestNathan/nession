#!/usr/bin/env node
// Conservative comparison of two authenticated selected-replay executions.
// Missing or changed runner, test/fixture contract or executed case inventory
// never becomes a comparable Pass. No historical v1 environment is invented.
import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
const SHA=/^[a-f0-9]{40}$/, HEX=/^[a-f0-9]{64}$/;
const hash=v=>createHash('sha256').update(JSON.stringify(v)).digest('hex');
const run=(cmd,args)=>execFileSync(cmd,args,{encoding:'utf8',maxBuffer:16*1024*1024,timeout:60000}).trim();
const fail=m=>{throw Error('replay profile: '+m)};
const positive=n=>Number.isSafeInteger(n)&&n>0;
export function makeProfile({targetSha,runId,attempt,plan,contractDigest,runtimeDigest}) {
  if(!SHA.test(targetSha??'')||!positive(runId)||!positive(attempt)||plan?.target_sha!==targetSha||
     !HEX.test(plan.plan_digest??'')||!HEX.test(contractDigest??'')||!HEX.test(runtimeDigest??'')||
     !Array.isArray(plan.selected)||!plan.selected.length||plan.selected.length>16)fail('invalid profile identity');
  const ids=plan.selected.map(x=>x.id).sort();
  if(new Set(ids).size!==ids.length||ids.some(id=>! /^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(id)))fail('invalid selected profile IDs');
  const selected_ids_digest=hash(ids);
  return {schema_version:1,kind:'e2e_selected_execution_profile',target_sha:targetSha,
    run_id:runId,run_attempt:attempt,plan_digest:plan.plan_digest,
    contract_digest:contractDigest,runtime_digest:runtimeDigest,selected_ids_digest,
    profile_digest:hash([contractDigest,runtimeDigest,selected_ids_digest])};
}
export function validateProfile(profile,{run,plan}) {
  const expected=makeProfile({targetSha:run.head_sha,runId:run.id,attempt:run.run_attempt,plan,
    contractDigest:profile?.contract_digest,runtimeDigest:profile?.runtime_digest});
  if(!profile||Object.keys(profile).length!==Object.keys(expected).length||
     Object.keys(expected).some(k=>profile[k]!==expected[k]))fail('profile identity or digest mismatch');
  return expected.profile_digest;
}
// Use actual discovered, independently summarized cases. No missing project
// identity, expected-failure test, skipped/flake or mixed retry can prove comparability.
// Stable failures may have all configured retries fail; a Pass must be first-attempt.
export function caseSetDigest(report,id,result) {
  if(!result||!['Pass','Fail'].includes(result.result)||result.skipped||result.flaky||
     !positive(result.discovered)||!positive(result.assertions)||
     result.passed+result.failed!==result.discovered)return null;
  const cases=[];
  function walk(suites,parents=[],file=''){
    for(const suite of suites??[]){
      const current=suite.file||file,group=[...parents,String(suite.title??'')];
      for(const spec of suite.specs??[]){
        const source=String(spec.file||current).replace(/\\/g,'/');
        if(path.posix.basename(source)!==id+'.spec.ts')continue;
        for(const test of spec.tests??[]){
          const project=test.projectName??test.projectId;
          if(typeof project!=='string'||typeof spec.title!=='string'||!spec.title||
             !positive(spec.line)||test.expectedStatus!=='passed'||
             !['expected','unexpected'].includes(test.status)||!Array.isArray(test.results)||!test.results.length||
             test.results.length>11)return false;
          // Playwright's single default project is explicitly named "" in the
          // real JSON report. Missing identity remains invalid.
          const projects=report?.config?.projects;
          if(project===''){
            if(test.projectName!==''||test.projectId!==''||!Array.isArray(projects)||projects.length!==1||
               projects[0].name!==''||projects[0].id!=='')return false;
          }
          if(test.status==='expected'){
            if(test.results.length!==1||test.results[0].retry!==0||test.results[0].status!=='passed')return false;
          }else{
            // All attempts must be actual failures, consecutive and complete.
            // summarize independently validates every assertion receipt.
            const matching=Array.isArray(projects)?projects.filter(p=>p.name===project||p.id===project):[];
            const retries=matching.length===1?matching[0].retries:null;
            if(test.results.some((attempt,i)=>attempt.retry!==i||attempt.status!=='failed')||
               (test.results.length>1&&(!Number.isInteger(retries)||retries<0||test.results.length!==retries+1))||
               (Number.isInteger(retries)&&test.results.length!==retries+1))return false;
          }
          cases.push(JSON.stringify([id,group,spec.title,spec.line,project]));
        }
      }
      if(walk(suite.suites,group,current)===false)return false;
    }
    return true;
  }
  if(walk(report?.suites)===false||cases.length!==result.discovered||new Set(cases).size!==cases.length)return null;
  return hash(cases.sort());
}
function fileDigest(file) {
  const st=fs.statSync(file);
  if(!st.isFile()||st.size>512*1024*1024)fail('unexpected profile file');
  return createHash('sha256').update(fs.readFileSync(file)).digest('hex');
}
function browserDigest(root) {
  let total=0,count=0;
  const rows=[];
  function walk(dir){
    for(const name of fs.readdirSync(dir).sort()){
      const p=path.join(dir,name),st=fs.lstatSync(p);
      if(++count>20000)fail('browser profile file budget');
      if(st.isSymbolicLink()){
        const target=fs.realpathSync(p);
        if(!target.startsWith(root+path.sep)||!fs.statSync(target).isFile())fail('unexpected browser symlink');
        rows.push([path.relative(root,p),fileDigest(target)]);
      }else if(st.isDirectory())walk(p);
      else if(st.isFile()){
        total+=st.size;if(total>2*1024*1024*1024)fail('browser profile byte budget');
        rows.push([path.relative(root,p),fileDigest(p)]);
      }else fail('unexpected browser entry');
    }
  }
  const dirs=fs.readdirSync(root).filter(x=>/^(chromium[-_]|ffmpeg-)/.test(x)).sort();
  if(!dirs.some(x=>x.startsWith('chromium-'))||!dirs.some(x=>x.startsWith('chromium_headless_shell-')))fail('incomplete browser runtime');
  for(const dir of dirs)walk(path.join(root,dir));
  return hash(rows);
}
function capture(planFile,out) {
  const plan=JSON.parse(fs.readFileSync(planFile,'utf8'));
  const target=run('git',['rev-parse','HEAD']);
  if(process.env.GITHUB_REPOSITORY!=='BestNathan/nession'||process.env.GITHUB_REF!=='refs/heads/main'||
     process.env.GITHUB_SHA!==target||process.env.CI!=='true'||process.env.E2E_WORKERS!=='1')fail('not canonical replay context');
  const contract=run('git',['ls-tree','HEAD','--','e2e','web/src/app/fixture','web/pnpm-lock.yaml','web/package.json','package.json','pnpm-lock.yaml','pnpm-workspace.yaml','.pnpmfile.cjs',
    'Cargo.lock','rust-toolchain.toml','.github/workflows/e2e-failure-replay.yml','scripts/e2e-failure-replay-profile.mjs']);
  if(!contract.includes('\te2e')||!contract.includes('\tweb/src/app/fixture')||!contract.includes('\tweb/pnpm-lock.yaml'))fail('missing test/fixture contract');
  const env=Object.fromEntries(['ImageOS','ImageVersion','RUNNER_OS','RUNNER_ARCH','CI','E2E_WORKERS','LANG','LC_ALL','TZ','DISPLAY'].map(k=>[k,process.env[k]??null]));
  if(!env.ImageOS||!env.ImageVersion||!env.RUNNER_OS||!env.RUNNER_ARCH)fail('missing runner identity');
  const fonts=[...new Set(run('fc-list',['--format','%{file}\n']).split('\n').filter(Boolean))].sort();
  if(!fonts.length||fonts.length>4096)fail('missing/bounded font inventory');
  const runtime={env,node:process.version,rust:run('rustc',['--version']),tmux:run('tmux',['-V']),
    locale:Intl.DateTimeFormat().resolvedOptions(),os:fileDigest('/etc/os-release'),
    packages:hash(run('dpkg-query',['-W','-f=${Package}\t${Version}\n']).split('\n').sort()),
    font_files:hash(fonts.map(f=>[f,fileDigest(f)])),
    font_config:hash(run('fc-conflist',[]).split('\n').sort()),
    playwright:JSON.parse(fs.readFileSync('e2e/node_modules/@playwright/test/package.json','utf8')).version,
    browser:browserDigest(path.resolve(process.env.PLAYWRIGHT_BROWSERS_PATH??''))};
  const profile=makeProfile({targetSha:target,runId:Number(process.env.GITHUB_RUN_ID),attempt:Number(process.env.GITHUB_RUN_ATTEMPT),
    plan,contractDigest:hash(contract),runtimeDigest:hash(runtime)});
  fs.writeFileSync(out,JSON.stringify(profile,null,2)+'\n',{flag:'wx'});
}
if(process.argv[1]&&path.resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  try{if(process.argv[2]!=='capture')fail('use capture PLAN OUT');capture(process.argv[3],process.argv[4]);}
  catch(e){console.error(String(e.message));process.exitCode=1;}
}
