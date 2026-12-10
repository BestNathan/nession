// Runs from protected control. Candidate Git objects are data only.
import assert from 'node:assert/strict';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {validatePattern} from '../../gates/lib/catalog.mjs';
import {repositoryGit} from '../../gates/lib/impact.mjs';
import {compareBundles} from './quality-plan-bundle.mjs';
import {qualityProfiles} from './quality-scope.mjs';

const sha=/^[0-9a-f]{40}$/;
const workflow='.github/workflows/ci-quality.yml';
const routingTest='scripts/ci/quality-impact.test.mjs';
const receiptIf="    if: ${{ !cancelled() && needs.scope.result == 'success' }}\n";
const atomicOrder='  atomic-receipts:\n    needs: [scope, gate]\n'+receiptIf;
const nativeOrder='  atomic-receipts:\n    needs: [scope, gate, native-macos-check]\n'+receiptIf;
export const expandableGate='gates/checks/rust-format.sh'; // Used by the original qualification fixture.
export const automaticPolicyClasses=Object.freeze(['receipt-order','strict-input-expansion','isolated-test-addition','protected-maintenance']);
export const protectedMaintenanceClass='protected-maintenance';
const gatePath=/^gates\/checks\/([a-z0-9]+(?:-[a-z0-9]+)*)\.sh$/;
const gateId=/^[a-z0-9]+(?:-[a-z0-9]+)*$/;
const testPath=/^scripts\/(?:ci|evidence)\/[^/]+\.test\.mjs$/;
const bindingsFile='scripts/evidence/bindings.mjs';
const suitePaths=new Set(qualityProfiles.map(name=>'gates/suites/'+name+'.gates'));

const policyRoots = ['gates/checks/','gates/lib/','gates/suites/','scripts/ci/quality-',
  'scripts/evidence/quality-','.github/actions/','.github/workflows/ci-quality-'];
const trustFiles = new Set(['gates/run','scripts/ci/pr-qualification.mjs',
  'scripts/ci/prepare-quality-registry-automation.sh','scripts/ci/publish-quality-registry-update.sh',
  'scripts/evidence/reader.mjs','scripts/evidence/bindings.mjs',
  'scripts/staging-convergence-automerge.mjs','.github/workflows/ci-quality.yml',
  '.github/workflows/release-staging-convergence.yml']);

export function isQualityPolicyFile(file) {
  return trustFiles.has(file) || policyRoots.some(root=>file.startsWith(root));
}
const schedulingComment='    # GitHub can keep the attempt queued while the selected macOS runner is waiting.\n';
const nativeAssertion=String.raw`test('receipt authentication waits for native scheduling without replacing native qualification',() => {
  const receipts = yaml.split('  atomic-receipts:\n')[1].split('    runs-on:')[0];
  assert.match(receipts, /^    needs: \[scope, gate, native-macos-check\]$/m);
  assert.ok(receipts.includes("!cancelled() && needs.scope.result == 'success'"));
  const aggregate = yaml.split('  web-check:\n')[1].split('  web-dist:\n')[0];
  assert.match(aggregate, /^    needs: \[.*native-macos-check\]$/m);
  assert.ok(aggregate.includes('native:"native-macos-check"'));
});

`;

function uniqueReplacement(before,after,match,replacement) {
  return before.split(match).length===2 && before.replace(match,replacement)===after;
}

function orderingRepair(changes) {
  const change=changes.find(entry=>entry.file===workflow);
  if (!change || change.mode!=='100644') return false;
  const repair=uniqueReplacement(change.before,change.after,atomicOrder,nativeOrder) ||
    uniqueReplacement(change.before,change.after,atomicOrder,
      nativeOrder.replace('    needs:',schedulingComment+'    needs:'));
  return repair && changes.every(entry=>entry===change || (
    entry.file===routingTest && entry.mode==='100644' &&
    uniqueReplacement(entry.after,entry.before,nativeAssertion,'')));
}

function strictInputs(body) {
  if (typeof body!=='string' || body.match(/^GATE_MATCH_MODE=/gm)?.length!==1 || !/^GATE_MATCH_MODE='strict'$/m.test(body) ||
    body.match(/^GATE_INPUTS=/gm)?.length!==1) return null;
  const block=/^GATE_INPUTS=\(\n((?:  '[a-zA-Z0-9_.*?/-]+'\n)+)\)$/m.exec(body);
  if (!block) return null;
  const inputs=block[1].trimEnd().split('\n').map(line=>line.slice(3,-1));
  if (new Set(inputs).size!==inputs.length) return null;
  try { inputs.forEach(validatePattern); } catch { return null; }
  const begin=block.index+'GATE_INPUTS=(\n'.length;
  return {inputs,other:body.slice(0,begin)+body.slice(begin+block[1].length)};
}

// An unchanged shell or imported test can still read the edited declarations
// from disk. Recognize only adapters whose runtime is closed over literal inputs.
function gateBody(source) {
  const start=source.indexOf('\ngate_check() {\n');
  return start===-1 ? null : {header:source.slice(0,start), code:source.slice(start+1)};
}

function isolatedAdapter(body) {
  const parts=gateBody(body);
  const parsed=/^gate_check\(\) \{\n  gate_run_invariant (test -(?:f|s) '([a-zA-Z0-9_][a-zA-Z0-9_.-]*(?:\/[a-zA-Z0-9_][a-zA-Z0-9_.-]*)*)')\n\}\n\n?gate_main "\$@"\n$/.exec(parts?.code??'');
  if (!parsed || parsed[2].startsWith('gates/')) return null;
  return {header:parts.header,command:parsed[1],operand:parsed[2]};
}

function inputIndependentBody(body) {
  if (!body.startsWith('#!/usr/bin/env bash\n')) return false;
  return isolatedAdapter(body) ||
    /^gate_check\(\) \{\n  gate_require_command cargo "[^"$\x60\\\n]+" \|\| return \$\?\n  gate_run_invariant cargo fmt --all -- --check\n\}\n\ngate_main "\$@"\n$/.test(gateBody(body)?.code??'');
}

function expandsInputs({file,mode,before,after}) {
  if (!gatePath.test(file) || mode!=='100755') return false;
  const old=strictInputs(before);
  const next=strictInputs(after);
  if (!old || !next || old.other!==next.other || next.inputs.length<=old.inputs.length || !inputIndependentBody(before)) return false;
  return JSON.stringify(next.inputs.filter(input=>old.inputs.includes(input)))===JSON.stringify(old.inputs);
}

function isolatedTest({file,mode,before,after}) {
  const id=gatePath.exec(file)?.[1];
  if (!id || mode!=='100755' || before!==null || after.length>4096) return null;
  const adapter=isolatedAdapter(after);
  if (!adapter) return null;
  const header=adapter.header.split('\n').filter(Boolean);
  const [shebang,options,location,library,identity,name,command,success,failure,repair,owner,match,inputs,input,end,requires]=header;
  if (header.length!==16 || shebang!=='#!/usr/bin/env bash' || options!=='set -euo pipefail' ||
      location!=='GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"' ||
      library!=='source "${GATE_DIR}/../lib/common.sh"' || identity!=="GATE_ID='"+id+"'" ||
      command!=="GATE_COMMAND='"+adapter.command.replaceAll("'",'')+"'" ||
      match!=="GATE_MATCH_MODE='strict'" || inputs!=='GATE_INPUTS=(' || input!=="  '"+adapter.operand+"'" ||
      end!==')' || requires!=="GATE_REQUIRES=('bash')") return null;
  for (const [field,line] of Object.entries({NAME:name,SUCCESS:success,FAILURE:failure,REPAIR:repair,OWNER:owner})) {
    if (!new RegExp("^GATE_"+field+"='[a-zA-Z0-9][a-zA-Z0-9 .,_()/+-]*'$").test(line)) return null;
  }
  return {id,operand:adapter.operand};
}

function addedTests(changes) {
  const gates=new Map();
  const suites=[];
  for (const change of changes) {
    const test=isolatedTest(change);
    if (test) gates.set(test.id,test);
    else if (suitePaths.has(change.file) && change.mode==='100644' && change.before?.endsWith('\n') &&
        change.after.startsWith(change.before)) suites.push(change.after.slice(change.before.length));
    else if (!expandsInputs(change)) return null;
  }
  if (!gates.size || !suites.length) return null;
  const enrolled=new Set();
  for (const suffix of suites) {
    const ids=suffix.split('\n');
    if (ids.pop()!=='' || !ids.length || new Set(ids).size!==ids.length || ids.some(id=>!gates.has(id))) return null;
    ids.forEach(id=>enrolled.add(id));
  }
  return enrolled.size===gates.size ? [...gates.values()] : null;
}

export function classifyPolicyEdits(changes) {
  if (changes.length===0) return 'unchanged';
  if (orderingRepair(changes)) return 'receipt-order';
  if (changes.every(expandsInputs)) return 'strict-input-expansion';
  if (addedTests(changes)) return 'isolated-test-addition';
  return 'review';
}

// A protected-maintenance edit is limited to files the protected preflight
// executes as isolated candidate code or reads as declaration data. Host
// verifier/producer/workflow changes stay review.
function suiteAdditive(before,after) {
  if (typeof before!=='string'||typeof after!=='string'||!after.startsWith(before)||after===before) return false;
  if (before&&!before.endsWith('\n')) return false;
  const lines=after.slice(before.length).split('\n');
  if (lines.pop()!=='') return false;
  return lines.length>0 && lines.every(id=>gateId.test(id)) && new Set(lines).size===lines.length;
}

function frozenArrays(source) {
  const pattern=/export const ([A-Za-z0-9_]+) = Object\.freeze\(\[\n/g;
  const arrays=[];
  let match;
  while((match=pattern.exec(source))) {
    const start=match.index;
    const bodyStart=start+match[0].length;
    const end=source.indexOf('\n]);',bodyStart);
    if(end===-1) return null;
    arrays.push({name:match[1],start,bodyStart,bodyEnd:end,end:end+4});
    pattern.lastIndex=end+4;
  }
  return arrays.length?arrays:null;
}

function frozenSkeleton(source,arrays) {
  let out='',last=0;
  for(const array of arrays) {
    out+=source.slice(last,array.start)+'\u0000';
    last=array.end;
  }
  return out+source.slice(last);
}

function frozenEntries(body) {
  const entries=[];
  let depth=0,start=0,quote=null,escape=false;
  for(let index=0;index<body.length;index++) {
    const character=body[index];
    if(quote) {
      if(escape) escape=false;
      else if(character==='\\') escape=true;
      else if(character===quote) quote=null;
      continue;
    }
    if(character==="'"||character==='"'||character==='`') { quote=character; continue; }
    if(character==='('||character==='['||character==='{') depth++;
    else if(character===')'||character===']'||character==='}') depth--;
    else if(character===','&&depth===0) {
      entries.push(body.slice(start,index));
      start=index+1;
    }
  }
  const tail=body.slice(start);
  if(tail.trim()) entries.push(tail);
  return entries.map(entry=>entry.trim()).filter(Boolean);
}

// Data-only bindings keep the module's non-array text and every baseline entry
// byte-identical; only complete frozen entry additions are allowed.
function additiveBindings(before,after) {
  if(typeof before!=='string'||typeof after!=='string'||before===after) return false;
  const prior=frozenArrays(before),next=frozenArrays(after);
  if(!prior||!next||prior.map(item=>item.name).join('\0')!==next.map(item=>item.name).join('\0')) return false;
  if(frozenSkeleton(before,prior)!==frozenSkeleton(after,next)) return false;
  for(let index=0;index<prior.length;index++) {
    const oldEntries=frozenEntries(before.slice(prior[index].bodyStart,prior[index].bodyEnd));
    const newEntries=frozenEntries(after.slice(next[index].bodyStart,next[index].bodyEnd));
    let cursor=0;
    for(const entry of oldEntries) {
      const found=newEntries.indexOf(entry,cursor);
      if(found===-1) return false;
      cursor=found+1;
    }
    for(const entry of newEntries) {
      if(oldEntries.includes(entry)) continue;
      const body=entry.replace(/^(?:\s*\/\/[^\n]*\n)+/,'').trim();
      if(!/^(?:issueBinding|binding|Object\.freeze)\(\{[\s\S]*\}\)$/.test(body)) return false;
    }
  }
  return true;
}

const git=(root,...args)=>repositoryGit(root,args);
const utf8=bytes=>new TextDecoder('utf-8',{fatal:true,ignoreBOM:true}).decode(bytes);

export function classifyPolicyCandidate(root,active,control,source) {
  for (const revision of [active,control,source]) assert.match(revision,sha);
  // A ready candidate has integrated this exact protected Main revision.
  assert.equal(git(root,'merge-base',control,source).toString().trim(),control,'candidate must include protected Main');
  const inherited=compareBundles(root,active,control);
  if (inherited.blockers.length || JSON.stringify(inherited.baseline.objects)!==JSON.stringify(inherited.candidate.objects)) {
    return {classification:'review',reason:'unreviewed-policy-drift'};
  }
  const rows=utf8(git(root,'diff','--raw','--no-ext-diff','--no-textconv','--no-relative','--ignore-submodules=none',
    '--no-renames','--no-abbrev','-z',control,source,'--')).split('\0');
  assert.ok(rows.pop()==='' && rows.length%2===0,'incomplete policy diff');
  const changes=[];
  while (rows.length) {
    const [header,file]=rows.splice(0,2);
    const match=/^:([0-7]{6}) ([0-7]{6}) ([a-f0-9]{40}) ([a-f0-9]{40}) ([AM])$/.exec(header);
    const [,oldMode,mode,oldOid,newOid,status]=match??[];
    const allowed=file===workflow || file===routingTest || gatePath.test(file) || suitePaths.has(file);
    if (!allowed || !['100644','100755'].includes(mode) ||
        (status==='A' ? oldMode!=='000000' || oldOid!=='0'.repeat(40) || !gatePath.test(file) : oldMode!==mode)) {
      return {classification:'review',reason:'outside-proven-edit-class'};
    }
    changes.push({file,mode,before:status==='A'?null:utf8(git(root,'cat-file','blob',oldOid)),
      after:utf8(git(root,'cat-file','blob',newOid))});
  }
  const classification=classifyPolicyEdits(changes);
  if (classification==='review') return {classification};
  if (classification==='isolated-test-addition') {
    for (const {operand} of addedTests(changes)) {
      const entry=utf8(git(root,'ls-tree','-z',source,'--',operand));
      if (!/^100644 blob [a-f0-9]{40}\t/.test(entry) || entry.slice(entry.indexOf('\t')+1)!==operand+'\0') {
        return {classification:'review',reason:'unverified-test-input'};
      }
    }
  }
  const {candidate,blockers}=compareBundles(root,active,source);
  return {classification:blockers.length?'review':classification,manifest:candidate.manifestDigest};
}

function gateBlob(root,revision,id) {
  const entry=utf8(git(root,'ls-tree','-z',revision,'--','gates/checks/'+id+'.sh'));
  return /^100755 blob [a-f0-9]{40}\t/.test(entry) && entry.slice(entry.indexOf('\t')+1)==='gates/checks/'+id+'.sh\0';
}

function maintenanceChange(root,revision,{file,mode,before,after,status}) {
  if (gatePath.test(file)) return status!=='D' && ['100644','100755'].includes(mode);
  if (suitePaths.has(file)) {
    if (status!=='M'||mode!=='100644'||!suiteAdditive(before,after)) return false;
    const added=after.slice(before.length).trimEnd().split('\n');
    return added.every(id=>gateBlob(root,revision,id));
  }
  if (testPath.test(file)) return status!=='D' && mode==='100644';
  if (file===bindingsFile) return status==='M' && mode==='100644' && additiveBindings(before,after);
  return false;
}

// Protected Main computes this class from the exact candidate diff. The
// Registry is not consulted: the preflight's baseline is protected Main.
export function classifyProtectedPolicy(root,baseline,candidate) {
  for (const revision of [baseline,candidate]) assert.match(revision,sha);
  if (git(root,'merge-base',baseline,candidate).toString().trim()!==baseline) {
    return {classification:'review',maintenance:false,reason:'candidate does not include baseline'};
  }
  let blockers;
  try {
    ({blockers}=compareBundles(root,baseline,candidate));
  } catch (cause) {
    return {classification:'review',maintenance:false,reason:'policy bundle '+cause.message};
  }
  if (blockers.length) return {classification:'review',maintenance:false,reason:'policy blockers'};
  const rows=utf8(git(root,'diff','--raw','--no-ext-diff','--no-textconv','--no-relative','--ignore-submodules=none',
    '--no-renames','--no-abbrev','-z',baseline,candidate,'--')).split('\0');
  assert.ok(rows.pop()==='' && rows.length%2===0,'incomplete policy diff');
  if (!rows.length) return {classification:'review',maintenance:false,reason:'empty policy diff'};
  while (rows.length) {
    const [header,file]=rows.splice(0,2);
    const match=/^:([0-7]{6}) ([0-7]{6}) ([a-f0-9]{40}) ([a-f0-9]{40}) ([AMDT])$/.exec(header);
    const [,oldMode,mode,oldOid,newOid,status]=match??[];
    if (!match) return {classification:'review',maintenance:false,reason:'unrecognized policy diff'};
    if (trustFiles.has(file) && file!==bindingsFile) {
      return {classification:'review',maintenance:false,reason:'trust root '+file};
    }
    const before=status==='A'?null:utf8(git(root,'cat-file','blob',oldOid));
    const after=status==='D'?null:utf8(git(root,'cat-file','blob',newOid));
    if (!maintenanceChange(root,candidate,{file,mode,before,after,status})) {
      return {classification:'review',maintenance:false,reason:'outside maintenance surface '+file};
    }
  }
  return {classification:protectedMaintenanceClass,maintenance:true};
}

if (process.argv[1] && path.resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  const [command,root,baseline,candidate]=process.argv.slice(2);
  if (command!=='classify'||!root||!baseline||!candidate) {
    console.error('usage: quality-policy-eligibility.mjs classify <git-root> <baseline> <candidate>');
    process.exit(2);
  }
  let result;
  try {
    result=classifyProtectedPolicy(root,baseline,candidate);
  } catch (error) {
    result={classification:'review',maintenance:false,
      reason:String(error.message).replace(/[\x00-\x1f\x7f]/g,' ').slice(0,300)};
  }
  console.log(JSON.stringify(result));
}
