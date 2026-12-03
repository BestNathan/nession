import { execFileSync } from 'node:child_process';
import { lstatSync, mkdirSync, readFileSync, readdirSync, realpathSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { validateStoredRecord, SERIES } from './record.mjs';

function regularFile(path){
  const info=lstatSync(path);
  if(!info.isFile()||info.isSymbolicLink()||info.size>1024*1024)throw Error('invalid preview file');
  return readFileSync(path);
}
function safeDirectory(path){
  const info=lstatSync(path);
  if(!info.isDirectory()||info.isSymbolicLink())throw Error('unsafe Store directory');
}
function exists(path){
  try{lstatSync(path);return true;}catch(error){if(error.code==='ENOENT')return false;throw error;}
}
export function stageDailyRecords({input,store,series}){
  if(!SERIES.includes(series))throw Error('unknown preview series');
  input=realpathSync(resolve(input));store=realpathSync(resolve(store));
  safeDirectory(input);safeDirectory(store);
  const git=args=>execFileSync('git',['-C',store,...args],{maxBuffer:4*1024*1024,timeout:20000,env:{...process.env,GIT_NO_REPLACE_OBJECTS:'1'},stdio:['ignore','pipe','pipe']});
  if(git(['rev-parse','--show-toplevel']).toString().trim()!==store)throw Error('Store must be repository root');
  if(git(['status','--porcelain','--untracked-files=all']).length)throw Error('Store checkout is not clean');
  const names=readdirSync(input).sort();
  if(!names.length||names.length>90)throw Error('invalid preview batch count');
  // Validate the entire input and all existing keys before modifying the Store.
  const plans=names.map(name=>{
    if(!/^\d{4}-\d{2}-\d{2}\.json$/.test(name))throw Error('unexpected preview input');
    const date=name.slice(0,10),parts=['repository','daily',...date.split('-')];
    const path=parts.join('/')+'/'+series+'.json';
    const bytes=regularFile(join(input,name));
    validateStoredRecord(bytes,path);
    let dir=store;
    for(const segment of parts){
      dir=join(dir,segment);
      if(exists(dir))safeDirectory(dir);
    }
    const dest=join(store,path),present=exists(dest);
    if(present&&!regularFile(dest).equals(bytes))throw Error('immutable daily record conflict: '+path);
    return {parts,path,bytes,present};
  });
  const added=[];
  for(const plan of plans){
    if(plan.present)continue;
    let dir=store;
    for(const segment of plan.parts){
      dir=join(dir,segment);
      if(!exists(dir))mkdirSync(dir);
      safeDirectory(dir);
    }
    writeFileSync(join(store,plan.path),plan.bytes,{flag:'wx',mode:0o644});
    added.push(plan.path);
  }
  if(added.length)git(['add','--',...added]);
  return {series,added:added.length,replayed:plans.length-added.length};
}

if(process.argv[1]&&resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  try{
    const [input,store,series]=process.argv.slice(2);
    if(!input||!store||!series||process.argv.length!==5)throw Error('usage: stage.mjs INPUT_DIR STORE_CHECKOUT SERIES');
    console.log(JSON.stringify(stageDailyRecords({input,store,series})));
  }catch(error){console.error('Repository analytics staging failed: '+error.message);process.exitCode=1;}
}
