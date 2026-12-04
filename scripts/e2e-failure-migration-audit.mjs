#!/usr/bin/env node
// Read-only main-owned E2E fingerprint migration evidence. No Issue or Store writes.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { readFailureAdmission } from './lib/agent/orchestration/e2e-failure-ledger.mjs';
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

export function audit({ issues, labels, bindings, sourceSha, storeSha, consumers, dryRun }) {
  if (!SHA.test(sourceSha) || !SHA.test(storeSha)) fail('invalid pinned provenance');
  if (!Array.isArray(issues) || !Array.isArray(labels) || !(bindings instanceof Map) ||
      !Array.isArray(consumers)) fail('invalid audit inventory');
  const errors = [], candidates = [], byNumber = new Map(), owners = new Map();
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
    if (issue.pull_request) {
      if (legacy.length) errors.push('legacy label on PR #' + issue.number);
      continue;
    }
    if (!legacy.length && !body.includes(MARKER) && !names.includes('source:e2e')) continue;
    candidates.push(issue);
    const markerCount = body.split(MARKER).length - 1;
    if (!markers.length || markerCount !== markers.length || new Set(markers).size !== markers.length) {
      errors.push('missing/malformed/duplicate marker on #' + issue.number);
    }
    if (!names.includes('source:e2e')) errors.push('missing fixed source label on #' + issue.number);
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
  const dir=path.join(store,'e2e-failures'), bindings=new Map();
  if(fs.existsSync(dir)) {
    const stat=fs.lstatSync(dir);
    if(!stat.isDirectory()||stat.isSymbolicLink()) fail('unsafe Store directory');
    for(const key of fs.readdirSync(dir).sort()) {
      if(!/^[a-f0-9]{64}$/.test(key)) fail('unexpected Store fingerprint path');
      const fp='e2e1:'+key, state=readFailureAdmission(store,fp).state;
      if(!state) fail('missing Store head');
      bindings.set(fp,state);
    }
  }
  const consumers=git('.','grep','-l','-F','e2e-fp-','HEAD','--','.')
    .split('\n').filter(Boolean).map(s=>s.replace(/^HEAD:/,''));
  const report=audit({issues,labels,bindings,sourceSha,storeSha,consumers,dryRun:publisher.migrationDryRun});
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
  console.log('e2e fingerprint migration readback self-test: passed');
}
if(process.argv[1] && path.resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  try { if(process.argv[2]==='self-test') selfTest(); else main(process.argv[2],process.argv[3]); }
  catch(e) { console.error(String(e.message));process.exitCode=2; }
}
