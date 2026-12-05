#!/usr/bin/env node
// Main-owned E2E fingerprint migration evidence and explicitly scoped retirement.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { readFailureAdmission, readIncidentArchiveOwners, incidentIdentity } from './lib/agent/orchestration/e2e-failure-ledger.mjs';
import * as publisher from './e2e-failure-analysis-publish.mjs';

const REPO = 'BestNathan/nession';
const SHA = /^[a-f0-9]{40}$/;
const FP = /^e2e1:[a-f0-9]{64}$/;
const LEGACY = /^e2e-fp-[a-f0-9]{16}$/;
const MARKER = '<!-- nession-e2e-failure-fingerprint:';
const MAX_PAGES = 200;
const POS = n => Number.isSafeInteger(n) && n > 0;
function fail(message) { throw new Error('e2e migration audit: ' + message); }

export function collectPages(fetchPage, key, pageLimit = MAX_PAGES) {
  const seen = new Set(), rows = [];
  for (let page = 1; page <= pageLimit; page++) {
    const batch = fetchPage(page);
    if (!Array.isArray(batch) || batch.length > 100) fail('invalid inventory page');
    for (const row of batch) {
      const id = key(row);
      if (id == null || seen.has(id)) fail('invalid or duplicate inventory row');
      seen.add(id);
      rows.push(row);
    }
    if (batch.length < 100) return rows;
  }
  fail('inventory exceeds complete pagination bound');
}

export function audit({ issues, labels, bindings, sourceSha, storeSha, consumers, dryRun, archiveOwners = new Map() }) {
  if (!SHA.test(sourceSha) || !SHA.test(storeSha)) fail('invalid pinned provenance');
  if (!Array.isArray(issues) || !Array.isArray(labels) || !(bindings instanceof Map) ||
      !Array.isArray(consumers)) fail('invalid audit inventory');
  const errors = [], candidates = [], byNumber = new Map(), owners = new Map(), archives = new Map();
  if(!(archiveOwners instanceof Map))fail('invalid historical owner inventory');
  const archiveMarker='<!-- nession-e2e-historical-fingerprint:';
  const legacyNames = labels.map(l => l.name).filter(n => typeof n === 'string' && n.startsWith('e2e-fp-'));
  const legacyMembership = new Map(legacyNames.map(name => [name, []]));
  for (const label of legacyNames) if (!LEGACY.test(label)) errors.push('malformed legacy label: ' + label);
  for (const issue of issues) {
    if (!POS(issue?.number) || byNumber.has(issue.number)) fail('invalid or duplicate Issue number');
    if (!Array.isArray(issue.labels)) fail('missing Issue labels');
    byNumber.set(issue.number, issue);
    const names = issue.labels.map(l => l.name);
    const body = String(issue.body ?? '');
    const legacy = names.filter(n => typeof n === 'string' && n.startsWith('e2e-fp-'));
    const markers = [...body.matchAll(/^<!-- nession-e2e-failure-fingerprint: (e2e1:[a-f0-9]{64}) -->\r?$/gm)].map(m => m[1]);
    const historical=[...body.matchAll(/^<!-- nession-e2e-historical-fingerprint: (e2e1:[a-f0-9]{64}) -->\r?$/gm)].map(m=>m[1]);
    if (issue.pull_request) {
      if (legacy.length) errors.push('legacy label on PR #' + issue.number);
      if(markers.length||historical.length)errors.push('fingerprint marker on PR #'+issue.number);
      continue;
    }
    if (!legacy.length && !body.includes(MARKER) && !body.includes(archiveMarker) && !names.includes('source:e2e')) continue;
    if(body.split(archiveMarker).length-1!==historical.length||new Set(historical).size!==historical.length)errors.push('malformed/duplicate historical marker on #'+issue.number);
    for(const fp of historical){
      if(!archiveOwners.get(fp)?.includes(issue.number))errors.push('unverified historical owner #'+issue.number+' '+fp);
      const prior=archives.get(fp)??new Set();prior.add(issue.number);archives.set(fp,prior);
    }
    // A previous canonical Issue may retain source:e2e, evidence and history,
    // but must not be treated as a second active canonical owner.
    if(!markers.length&&!body.includes(MARKER)&&historical.length&&!legacy.length)continue;
    candidates.push(issue);
    const markerCount = body.split(MARKER).length - 1;
    if (!markers.length || markerCount !== markers.length || new Set(markers).size !== markers.length) {
      errors.push('missing/malformed/duplicate marker on #' + issue.number);
    }
    if (!names.includes('source:e2e')) errors.push('missing fixed source label on #' + issue.number);
    const incidents=new Set(markers.map(fp=>bindings.get(fp)).filter(Boolean).map(incidentIdentity));
    if(markers.length>1&&incidents.size!==1)errors.push('canonical Issue has unrelated Incident memberships: #'+issue.number);
    for (const fp of markers) {
      if (owners.has(fp)) errors.push('duplicate marker across #' + owners.get(fp) + ' and #' + issue.number);
      owners.set(fp, issue.number);
      const binding = bindings.get(fp);
      if (!binding || binding.bug_issue !== issue.number || binding.fingerprint !== fp || !POS(binding.epoch)) {
        errors.push('Store binding mismatch for #' + issue.number + ' ' + fp);
      }
    }
    for (const label of legacy) {
      if (legacyMembership.has(label)) legacyMembership.get(label).push(issue.number);
      if (!legacyNames.includes(label) || !markers.some(fp => 'e2e-fp-' + fp.slice(5,21) === label)) {
        errors.push('unmatched legacy label on #' + issue.number + ': ' + label);
      }
    }
  }
  for (const [fp, state] of bindings) {
    if (!FP.test(fp) || state.fingerprint !== fp) fail('invalid Store key');
    if (state.bug_issue != null && owners.get(fp) !== state.bug_issue) errors.push('bound Store fingerprint missing Issue marker: ' + fp);
  }
  for(const [fp,prior] of archiveOwners){
    if(!bindings.has(fp)||!Array.isArray(prior)||new Set(prior).size!==prior.length||prior.some(n=>!POS(n)))fail('invalid historical owner entry');
    for(const n of prior)if(!archives.get(fp)?.has(n))errors.push('historical owner marker missing #'+n+' '+fp);
  }
  const incidentOwners=new Map();
  for(const [fp,state] of bindings){
    if(!state.incident)continue;
    const id=incidentIdentity(state),old=incidentOwners.get(id);
    if(old!=null&&old!==state.bug_issue)errors.push('Incident bound to multiple canonical Issues: '+id);
    incidentOwners.set(id,state.bug_issue);
  }
  // Inspect the entire tracked tree, not just the two known readers.
  // Prose references are reported separately; executable/unclassified paths
  // require explicit review before retirement can be authorized.
  const documentaryReferences = consumers.filter(p => /\.(?:md|mdx)$/i.test(p));
  const unknownConsumers = consumers.filter(p => !documentaryReferences.includes(p) && ![
    '.github/workflows/acceptance-e2e-failure-bug.yml',
    'scripts/e2e-failure-analysis-outbox.mjs',
    'scripts/e2e-failure-analysis-publish.mjs',
    'scripts/lib/agent/publisher/e2e-failure-bug.mjs',
    'scripts/e2e-failure-migration-audit.mjs',
  ].includes(p));
  for (const p of unknownConsumers) errors.push('unreviewed fingerprint-label reference: ' + p);
  let projection = null;
  if (typeof dryRun !== 'function') errors.push('new migration planner is not deployed');
  else {
    try {
      projection = dryRun({issues:candidates,readBinding:fp=>bindings.get(fp)??null});
      if (candidates.length && !projection.identity_ready) errors.push('canonical migration dry-run is not identity-ready');
    } catch(e) { errors.push('canonical migration dry-run failed: ' + String(e.message)); }
  }
  const manifest = { schema_version:1,kind:'e2e_fingerprint_migration_readback',
    source_sha:sourceSha,store_sha:storeSha,inventory_issue_count:issues.length,
    store_fingerprint_count:bindings.size,legacy_labels:legacyNames.sort(),
    consumers:[...consumers].sort(),documentary_references:documentaryReferences.sort(),candidate_count:candidates.length,
    rollback_labels:labels.filter(l=>legacyMembership.has(l.name)).map(l=>({name:l.name,
      color:l.color??null,description:l.description??null,issue_numbers:legacyMembership.get(l.name).sort((a,b)=>a-b)})).sort((a,b)=>a.name.localeCompare(b.name)),
    errors, identity_ready:errors.length===0, label_retirement_authorized:false,
    projection,
    historical_owners:[...archives].flatMap(([fingerprint,nums])=>[...nums].map(issue=>({fingerprint,issue}))).sort((a,b)=>a.issue-b.issue||a.fingerprint.localeCompare(b.fingerprint)),
    note:'Read-only inventory and identity proof; not proof of current replay, causal association, or label retirement.' };
  return {...manifest,manifest_sha256:createHash('sha256').update(JSON.stringify(manifest)).digest('hex')};
}

function gh(endpoint) {
  return JSON.parse(execFileSync('gh',['api',endpoint],{encoding:'utf8',maxBuffer:32*1024*1024,timeout:60000,stdio:['ignore','pipe','pipe']}));
}
function git(root,...args) { return execFileSync('git',['-C',root,...args],{encoding:'utf8',maxBuffer:8*1024*1024,timeout:60000}).trim(); }
function main(store,out) {
  if (!store || !out || process.env.GITHUB_REPOSITORY!==REPO || process.env.GITHUB_REF!=='refs/heads/main') fail('protected main context required');
  const sourceSha=git('.', 'rev-parse','HEAD'), storeSha=git(store,'rev-parse','HEAD');
  if (sourceSha!==process.env.GITHUB_SHA || gh('repos/'+REPO+'/branches/main').commit.sha!==sourceSha) fail('main target changed');
  const issues=collectPages(page=>gh('repos/'+REPO+'/issues?state=all&sort=created&direction=asc&per_page=100&page='+page),r=>POS(r?.number)?r.number:null);
  const labels=collectPages(page=>gh('repos/'+REPO+'/labels?per_page=100&page='+page),r=>typeof r?.name==='string'?r.name:null);
  const dir=path.join(store,'e2e-failures'), bindings=new Map(),archiveOwners=new Map();
  if(fs.existsSync(dir)) {
    const stat=fs.lstatSync(dir);
    if(!stat.isDirectory()||stat.isSymbolicLink()) fail('unsafe Store directory');
    for(const key of fs.readdirSync(dir).sort()) {
      if(!/^[a-f0-9]{64}$/.test(key)) fail('unexpected Store fingerprint path');
      const fp='e2e1:'+key, state=readFailureAdmission(store,fp).state;
      if(!state) fail('missing Store head');
      bindings.set(fp,state);
      if(state.incident)archiveOwners.set(fp,readIncidentArchiveOwners(store,fp));
    }
  }
  const consumers=git('.','grep','-l','-F','e2e-fp-','HEAD','--','.')
    .split('\n').filter(Boolean).map(s=>s.replace(/^HEAD:/,''));
  const report=audit({issues,labels,bindings,sourceSha,storeSha,consumers,dryRun:publisher.migrationDryRun,archiveOwners});
  if(gh('repos/'+REPO+'/branches/main').commit.sha!==sourceSha) fail('main advanced during audit');
  if(gh('repos/'+REPO+'/branches/agent-store').commit.sha!==storeSha) fail('Store advanced during audit');
  fs.writeFileSync(out,JSON.stringify(report,null,2)+'\n');
  console.log('E2E_FINGERPRINT_MIGRATION_READBACK_V1 '+JSON.stringify({
    source_sha:sourceSha,store_sha:storeSha,manifest_sha256:report.manifest_sha256,
    issue_count:report.inventory_issue_count,candidate_count:report.candidate_count,
    legacy_count:report.legacy_labels.length,identity_ready:report.identity_ready,
    label_retirement_authorized:false,errors:report.errors}));
  if(!report.identity_ready) process.exitCode=1;
}

// One-time explicitly reviewed cutover scope (#4995). Unknown legacy labels
// are never silently removed by this migration. Preserve the full markers.
const APPROVED_RETIREMENT = Object.freeze({"e2e-fp-20e19a3bf62b86a2":4979,"e2e-fp-dd9ef345a0b6e094":4978,"e2e-fp-cc199f5e6e01a728":4977,"e2e-fp-2443a4110a7a66a6":4947,"e2e-fp-f56dca07cc9358f8":4946,"e2e-fp-31cce46f37996fd9":4945,"e2e-fp-3c7cd5fafe528280":4944,"e2e-fp-f4b4db42add71b89":4943,"e2e-fp-78b25f75ae21d64a":4942,"e2e-fp-9411a60de6951274":4941,"e2e-fp-26d734b4b65173bf":4940,"e2e-fp-c3ec08ca2ec5b219":4939,"e2e-fp-52609a0a3c95e3c4":4938,"e2e-fp-2df5298f918d09d4":4937,"e2e-fp-2ab5fff0d36ed8c9":4913});
function verifiedManifest(manifest) {
  const {manifest_sha256:hash,...body}=manifest??{};
  if(hash!==createHash('sha256').update(JSON.stringify(body)).digest('hex') ||
     body.kind!=='e2e_fingerprint_migration_readback'||body.identity_ready!==true||
     body.errors?.length!==0||!SHA.test(body.source_sha??'')||!SHA.test(body.store_sha??'')||
     !Array.isArray(body.rollback_labels)||!Array.isArray(body.legacy_labels))fail('unverified migration manifest');
  return body;
}
export function retirementPlan(before,fresh,approved=APPROVED_RETIREMENT) {
  const a=verifiedManifest(before),b=verifiedManifest(fresh);
  if(a.source_sha!==b.source_sha||a.store_sha!==b.store_sha||
     JSON.stringify(a.rollback_labels)!==JSON.stringify(b.rollback_labels))fail('inventory changed between readbacks');
  const rows=b.rollback_labels;
  if(new Set(rows.map(r=>r.name)).size!==rows.length||
     JSON.stringify(rows.map(r=>r.name).sort())!==JSON.stringify([...b.legacy_labels].sort()))fail('incomplete rollback inventory');
  for(const row of rows) {
    if(!LEGACY.test(row.name)||!Object.hasOwn(approved,row.name)||
       !/^[a-fA-F0-9]{6}$/.test(row.color??'')||typeof row.description!=='string'||
       !Array.isArray(row.issue_numbers)||row.issue_numbers.length!==1||
       row.issue_numbers[0]!==approved[row.name])fail('unapproved legacy label or membership: '+row.name);
  }
  return rows;
}
export function retireLabels({before,fresh,adapter,approved=APPROVED_RETIREMENT}) {
  const rows=retirementPlan(before,fresh,approved),attempted=[];
  try {
    for(const row of rows) {
      adapter.checkTarget();
      adapter.verify(row);
      // Record before the external DELETE: an ambiguous response is recovered
      // by exact readback/restoration, not treated as an acknowledged delete.
      attempted.push(row);
      adapter.remove(row);
    }
    adapter.checkTarget();
    adapter.verifyAbsent(rows);
    return {removed:rows.map(r=>r.name),restored:[],status:'retired'};
  } catch(error) {
    const rollbackErrors=[];
    for(const row of attempted.slice().reverse()) {
      try { adapter.restore(row); } catch(e) { rollbackErrors.push(row.name+': '+String(e.message)); }
    }
    fail('retirement failed: '+String(error.message)+'; rollback '+(rollbackErrors.length?rollbackErrors.join('; '):'verified for all attempted labels'));
  }
}
function apiWrite(method,endpoint,...fields) {
  execFileSync('gh',['api','--method',method,endpoint,...fields],
    {encoding:'utf8',maxBuffer:8*1024*1024,timeout:60000,stdio:['ignore','pipe','pipe']});
}
function realRetirement(beforeFile,freshFile,out) {
  if(process.env.GITHUB_REPOSITORY!==REPO||process.env.GITHUB_REF!=='refs/heads/main'||
     process.env.GITHUB_EVENT_NAME!=='push')fail('explicit protected-main cutover push required');
  const before=JSON.parse(fs.readFileSync(beforeFile,'utf8')),fresh=JSON.parse(fs.readFileSync(freshFile,'utf8'));
  const base='repos/'+REPO;
  const labels=()=>collectPages(p=>gh(base+'/labels?per_page=100&page='+p),r=>r.name);
  const members=name=>collectPages(p=>gh(base+'/issues?state=all&labels='+encodeURIComponent(name)+'&per_page=100&page='+p),r=>r.number).map(r=>r.number).sort((a,b)=>a-b);
  const same=(a,b)=>JSON.stringify(a)===JSON.stringify(b);
  function verify(row) {
    const label=labels().find(l=>l.name===row.name);
    if(!label||label.color!==row.color||label.description!==row.description||!same(members(row.name),row.issue_numbers))fail('label metadata or membership changed: '+row.name);
    for(const n of row.issue_numbers){
      const issue=gh(base+'/issues/'+n),names=issue.labels.map(l=>l.name);
      if(issue.pull_request||!names.includes('source:e2e')||
         !String(issue.body??'').includes(MARKER+' e2e1:'+row.name.slice(7)) )fail('canonical Issue changed: '+n);
      const markers=[...String(issue.body??'').matchAll(/^<!-- nession-e2e-failure-fingerprint: (e2e1:[a-f0-9]{64}) -->\r?$/gm)];
      const matches=markers.filter(m=>'e2e-fp-'+m[1].slice(5,21)===row.name);
      const projected=fresh.projection?.rows?.filter(r=>r.issue===n&&r.fingerprint===matches[0]?.[1]&&r.store_binding===n)??[];
      if(matches.length!==1||projected.length!==1)fail('full canonical marker changed: '+n);
    }
  }
  const adapter={
    checkTarget(){
      if(git('.','rev-parse','HEAD')!==fresh.source_sha||process.env.GITHUB_SHA!==fresh.source_sha||
         gh(base+'/branches/main').commit.sha!==fresh.source_sha||
         gh(base+'/branches/agent-store').commit.sha!==fresh.store_sha)fail('protected target advanced');
    },
    verify,
    remove(row){apiWrite('DELETE',base+'/labels/'+encodeURIComponent(row.name));},
    verifyAbsent(rows){
      const now=labels();
      if(now.some(l=>l.name.startsWith('e2e-fp-')))fail('legacy labels remain after cutover');
      for(const row of rows)for(const n of row.issue_numbers){
        const issue=gh(base+'/issues/'+n);
        if(issue.labels.some(l=>l.name===row.name)||!issue.labels.some(l=>l.name==='source:e2e'))fail('Issue readback mismatch: '+n);
      }
    },
    restore(row){
      const existing=labels().find(l=>l.name===row.name);
      if(!existing)apiWrite('POST',base+'/labels','-f','name='+row.name,'-f','color='+row.color,'-f','description='+row.description);
      else if(existing.color!==row.color||existing.description!==row.description)fail('conflicting label during rollback: '+row.name);
      for(const n of row.issue_numbers){
        const issue=gh(base+'/issues/'+n);
        if(!issue.labels.some(l=>l.name==='source:e2e')||!String(issue.body??'').includes(MARKER+' e2e1:'+row.name.slice(7)))fail('refusing rollback on changed Issue: '+n);
        if(!issue.labels.some(l=>l.name===row.name))apiWrite('POST',base+'/issues/'+n+'/labels','-f','labels[]='+row.name);
      }
      verify(row);
    }
  };
  const result=retireLabels({before,fresh,adapter});
  const receipt={schema_version:1,kind:'e2e_fingerprint_label_retirement',source_sha:fresh.source_sha,store_sha:fresh.store_sha,
    rollback_manifest_sha256:fresh.manifest_sha256,...result};
  fs.writeFileSync(out,JSON.stringify(receipt,null,2)+'\n',{flag:'wx'});
  console.log('E2E_FINGERPRINT_LABEL_RETIREMENT_V1 '+JSON.stringify(receipt));
}

function selfTest() {
  const fp='e2e1:'+'a'.repeat(64), label='e2e-fp-'+'a'.repeat(16);
  const issue={number:1,state:'open',body:MARKER+' '+fp+' -->',labels:[{name:'source:e2e'},{name:label}]};
  const binding={fingerprint:fp,epoch:1,bug_issue:1};
  const input={issues:[issue],labels:[{name:label}],bindings:new Map([[fp,binding]]),
    sourceSha:'b'.repeat(40),storeSha:'c'.repeat(40),consumers:[],dryRun:()=>({identity_ready:true})};
  assert.equal(audit(input).identity_ready,true);
  assert.equal(audit(input).label_retirement_authorized,false);
  assert.deepEqual(audit(input).rollback_labels,[{name:label,color:null,description:null,issue_numbers:[1]}]);
  assert.equal(audit({...input,consumers:['docs/architecture/e2e.md']}).identity_ready,true);
  assert.equal(audit({...input,dryRun:null}).identity_ready,false);
  assert.equal(audit({...input,issues:[]}).identity_ready,false);
  assert.equal(audit({...input,issues:[issue,{...issue,number:2}]}).identity_ready,false);
  assert.equal(audit({...input,issues:[{...issue,labels:[]}]}).identity_ready,false);
  assert.equal(audit({...input,issues:[{...issue,body:issue.body+'\n'+issue.body}]}).identity_ready,false);
  assert.equal(audit({...input,consumers:['scripts/unknown.mjs']}).identity_ready,false);
  assert.equal(audit({...input,bindings:new Map([[fp,{...binding,bug_issue:2}]])}).identity_ready,false);
  const batch=Array.from({length:100},(_,i)=>({id:i+1}));
  assert.equal(collectPages(p=>p===1?batch:[{id:101}],r=>r.id).length,101);
  assert.throws(()=>collectPages(()=>batch,r=>r.id,2),/duplicate/);
  assert.throws(()=>collectPages(()=>batch,r=>r.id,1),/pagination/);
  const pre=audit({...input,labels:[{name:label,color:'5319e7',description:'legacy'}]});
  const approved={[label]:1};
  const live=new Set([label]), restored=[];
  const adapter={checkTarget(){},verify(){},remove(r){live.delete(r.name);},
    verifyAbsent(){assert.equal(live.size,0);},restore(r){live.add(r.name);restored.push(r.name);}};
  assert.deepEqual(retirementPlan(pre,pre,approved).map(r=>r.name),[label]);
  assert.throws(()=>retirementPlan(pre,pre,{}),/unapproved/);
  assert.throws(()=>retirementPlan(pre,{...pre,store_sha:'f'.repeat(40)},approved),/unverified/);
  assert.equal(retireLabels({before:pre,fresh:pre,approved,adapter}).status,'retired');
  live.add(label);
  assert.throws(()=>retireLabels({before:pre,fresh:pre,approved,adapter:{...adapter,remove(r){live.delete(r.name);throw Error('uncertain DELETE');}}}),/rollback verified/);
  assert.equal(live.has(label),true);
  assert.deepEqual(restored,[label]);
  console.log('e2e fingerprint migration readback and retirement self-test: passed');
}
if(process.argv[1] && path.resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  try { if(process.argv[2]==='self-test') selfTest(); else if(process.argv[2]==='retire') realRetirement(...process.argv.slice(3)); else main(process.argv[2],process.argv[3]); }
  catch(e) { console.error(String(e.message));process.exitCode=2; }
}
