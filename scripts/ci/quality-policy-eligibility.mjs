// Runs from protected control. Candidate Git objects are data only.
import assert from 'node:assert/strict';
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
export const automaticPolicyClasses=Object.freeze(['receipt-order','strict-input-expansion','isolated-test-addition']);
const gatePath=/^gates\/checks\/([a-z0-9]+(?:-[a-z0-9]+)*)\.sh$/;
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
