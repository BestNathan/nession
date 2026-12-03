// Read-only missing-day reconciliation. The publisher must consume these
// records via stage.mjs, the Run Store integrity gate and CAS receipts.
import {execFileSync} from 'node:child_process';
import {mkdirSync,writeFileSync} from 'node:fs';
import {resolve,join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {datesBetween,collectRange,canonicalJson} from './snapshot.mjs';
import {createAnalyticsPipeline} from './pipeline.mjs';
import {SEMANTIC_SERIES,INVENTORY_SERIES} from './series.mjs';
import {DAILY_PATH,SERIES,validateStoredRecord} from './record.mjs';

const DAY=86400000,OFFSET=8*3600000,SHA=/^[0-9a-f]{40}$/;
function git(cwd,args){
  return execFileSync('git',['-C',cwd,...args],{maxBuffer:4*1024*1024,timeout:20000,env:{...process.env,GIT_NO_REPLACE_OBJECTS:'1',GIT_OPTIONAL_LOCKS:'0'},stdio:['ignore','pipe','pipe']});
}
export function closedDays(now,lookback=90){
  if(!Number.isSafeInteger(now)||!Number.isSafeInteger(lookback)||lookback<1||lookback>90)throw Error('invalid reconciliation window');
  const day=Math.floor((now+OFFSET)/DAY)*DAY;
  return Array.from({length:lookback},(_,i)=>new Date(day-(lookback-i)*DAY).toISOString().slice(0,10));
}
export function planMissingDays({now,present,lookback=90,limit=7}){
  if(!Number.isSafeInteger(limit)||limit<1||limit>90)throw Error('invalid batch limit');
  const missing=closedDays(now,lookback).filter(date=>!present.has(date));
  // Always prioritize the newest missing day, then the oldest gaps so backfill
  // progresses across the rolling window without repeatedly collecting today.
  const newest=missing.pop();
  return newest===undefined?[]:[...missing.slice(0,limit-1),newest];
}
export function readPresentDays({store,sha,series,window}){
  if(!SHA.test(sha)||!SERIES.includes(series))throw Error('invalid Store anchor or series');
  if(git(store,['rev-parse','--verify',sha+'^{commit}']).toString().trim()!==sha)throw Error('not an immutable Store commit');
  const allowed=new Set(window),present=new Set();
  const data=git(store,['ls-tree','-r','-z','-l',sha,'--','repository/daily/']);
  for(const row of data.toString('utf8').split('\0').filter(Boolean)){
    const fields=/^100644 blob ([a-f0-9]{40}) +(\d+)\t(.+)$/.exec(row);
    if(!fields)throw Error('invalid Store entry mode');
    const [,oid,size,path]=fields;
    const m=DAILY_PATH.exec(path);
    if(!m)throw Error('unknown daily Store entry');
    const date=[m[1],m[2],m[3]].join('-');
    if(m[4]!==series||!allowed.has(date))continue;
    if(Number(size)>1024*1024||present.has(date))throw Error('invalid existing daily record');
    const bytes=git(store,['cat-file','blob',oid]);
    validateStoredRecord(bytes,path);
    present.add(date);
  }
  return present;
}
export function prepareMissing({cwd,head,store,storeSha,out,parserDir=null,factStore=null,now=Date.now(),lookback=90,limit=7}){
  const series=parserDir?SEMANTIC_SERIES:INVENTORY_SERIES;
  const window=closedDays(now,lookback);
  const present=readPresentDays({store,sha:storeSha,series,window});
  const missing=planMissingDays({now,present,lookback,limit});
  let pipeline=null;
  let records=[];
  try{
    if(missing.length){
      pipeline=createAnalyticsPipeline({cwd,parserDir,factStore});
      records=collectRange({cwd,head,from:missing[0],to:missing.at(-1),onlyDates:missing,now,
        inventoryCollector:pipeline.inventoryCollector,semanticCollector:pipeline.semanticCollector,
        semanticIdentity:pipeline.semanticIdentity,semanticFlowCollector:pipeline.semanticFlowCollector,
        stockEngine:pipeline.stockEngine});
    }
  }finally{pipeline?.close();}
  // Validate complete batch before any bytes become publication candidates.
  const validated=records.map(record=>{
    const date=record.payload.date;
    const path='repository/daily/'+date.replaceAll('-','/')+'/'+series+'.json';
    const bytes=Buffer.from(canonicalJson(record)+'\n');
    validateStoredRecord(bytes,path);
    return {date,bytes};
  });
  mkdirSync(out,{mode:0o700});
  for(const {date,bytes} of validated)writeFileSync(join(out,date+'.json'),bytes,{flag:'wx',mode:0o600});
  return {series,source_head:head,store_sha:storeSha,window:window.length,existing:present.size,prepared:validated.length,remaining:window.length-present.size-validated.length,dates:validated.map(x=>x.date)};
}

if(process.argv[1]&&resolve(process.argv[1])===fileURLToPath(import.meta.url)){
  try{
    const [cwd,head,store,storeSha,out,parserDir,factStore]=process.argv.slice(2);
    if(!cwd||!head||!store||!storeSha||!out||process.argv.length>9)throw Error('usage: reconcile.mjs SOURCE_DIR SOURCE_SHA STORE_DIR STORE_SHA NEW_OUT_DIR [PARSER_DIR [FACT_STORE]]');
    console.log(JSON.stringify(prepareMissing({cwd:resolve(cwd),head,store:resolve(store),storeSha,out:resolve(out),parserDir:parserDir?resolve(parserDir):null,factStore:factStore?resolve(factStore):null})));
  }catch(error){console.error('Repository analytics reconciliation failed: '+error.message);process.exitCode=1;}
}
