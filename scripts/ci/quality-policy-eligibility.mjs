// Runs from protected control. Candidate Git objects are data only.
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {repositoryGit} from '../../gates/lib/impact.mjs';
import {compareBundles} from './quality-plan-bundle.mjs';

const sha=/^[0-9a-f]{40}$/;
const workflow='.github/workflows/ci-quality.yml';
const routingTest='scripts/ci/quality-impact.test.mjs';
const receiptIf="    if: ${{ !cancelled() && needs.scope.result == 'success' }}\n";
const atomicOrder='  atomic-receipts:\n    needs: [scope, gate]\n'+receiptIf;
const nativeOrder='  atomic-receipts:\n    needs: [scope, gate, native-macos-check]\n'+receiptIf;
export const expandableGate='gates/checks/rust-format.sh';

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
// Audited checker and metadata outside its declarative input list. A change
// to its command or behavior requires a new owner-authorized classifier.
const expandableGateBody='5f541b162455bc2df21fa52a414c463cc981a555fea2c6faad0785a53a86166a';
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
  if (body.match(/^GATE_MATCH_MODE=/gm)?.length!==1 || !/^GATE_MATCH_MODE='strict'$/m.test(body) ||
    body.match(/^GATE_INPUTS=/gm)?.length!==1) return null;
  const block=/^GATE_INPUTS=\(\n((?:  '[a-zA-Z0-9_.*?/-]+'\n)+)\)$/m.exec(body);
  if (!block) return null;
  const inputs=block[1].trimEnd().split('\n').map(line=>line.slice(3,-1));
  if (new Set(inputs).size!==inputs.length) return null;
  return {inputs,other:body.replace(block[1], '')};
}

function expandsInputs({file,mode,before,after}) {
  if (file!==expandableGate || mode!=='100755') return false;
  const old=strictInputs(before);
  const next=strictInputs(after);
  return old && next && old.other===next.other &&
    createHash('sha256').update(old.other).digest('hex')===expandableGateBody &&
    next.inputs.length>old.inputs.length && old.inputs.every(input=>next.inputs.includes(input));
}

export function classifyPolicyEdits(changes) {
  if (changes.length===0) return 'unchanged';
  if (orderingRepair(changes)) return 'receipt-order';
  if (changes.every(expandsInputs)) return 'strict-input-expansion';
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
  const rows=utf8(git(root,'diff','--raw','--no-renames','--no-abbrev','-z',control,source)).split('\0');
  assert.equal(rows.pop(),'');
  const changes=[];
  while (rows.length) {
    const [header,file]=rows.splice(0,2);
    const [,oldMode,newMode,oldOid,newOid,status]=header.split(/[: ]/);
    if (status!=='M' || oldMode!==newMode || !['100644','100755'].includes(newMode) ||
        !/^(?:\.github\/workflows\/ci-quality\.yml|scripts\/ci\/quality-impact\.test\.mjs|gates\/checks\/[a-z0-9-]+\.sh)$/.test(file)) {
      return {classification:'review',reason:'outside-proven-edit-class'};
    }
    changes.push({file,mode:newMode,before:utf8(git(root,'cat-file','blob',oldOid)),
      after:utf8(git(root,'cat-file','blob',newOid))});
  }
  const {candidate,blockers}=compareBundles(root,active,source);
  return {classification:blockers.length?'review':classifyPolicyEdits(changes),manifest:candidate.manifestDigest};
}
