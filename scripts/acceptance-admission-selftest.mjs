#!/usr/bin/env node
// #2031: PR acceptance dispatches on the PR event and never waits for
// Quality/E2E completion or blocks a merge. Their required checks live in CI.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const read = (file) => fs.readFileSync(path.join(root,file),'utf8');
const source = read('.github/workflows/acceptance-orchestrator.yml');
const background = read('.github/workflows/acceptance-orchestrator-background.yml');
const acceptor = read('.github/workflows/agent-sc-acceptance.yml');
const executor = read('scripts/acceptance-executor.mjs');
const extract = (text,name) => {
  const start = text.indexOf('\n  '+name+':\n');
  assert.ok(start>=0,'missing job '+name);
  const rest=text.slice(start+1);
  const next=rest.slice(1).search(/\n  [a-z][a-z0-9-]*:\n/);
  return next<0?rest:rest.slice(0,next+1);
};
function verify(workflow) {
  assert.match(workflow,/pull_request_target:\s*\n\s+branches: \[staging, main\]/);
  const prepare=extract(workflow,'prepare-pr');
  const evaluate=extract(workflow,'pr-acceptance');
  assert.match(prepare,/discover-pr/);
  assert.match(prepare,/ref: \$\{\{ github.event.repository.default_branch \}\}/);
  assert.match(prepare,/head_sha: \$\{\{ steps.context.outputs.head_sha \}\}/);
  assert.match(evaluate,/needs: prepare-pr/);
  assert.match(evaluate,/has_requirements == 'true'/);
  assert.match(evaluate,/stage: pr/);
  assert.match(evaluate,/target_ref: \$\{\{ needs.prepare-pr.outputs.head_sha \}\}/);
  for(const obsolete of [
    'id: barrier','admission ==', 'acceptance-dependency-state.mjs',
    'acceptance-source-applicability.mjs','defer-pre-merge:',
    'reconcile-issue-e2e:','reconcile-completed-quality-e2e:',
    'pre-merge-gate:','acceptance-pr-gate:', 'workflow_run:',
    'nession-issue-e2e-projected','requirement-acceptance-pre-merge',
    'requirement-acceptance-pr','issue-e2e-gate.mjs',
  ])assert.ok(!workflow.includes(obsolete),'obsolete PR dependency/gate: '+obsolete);
  const bg=extract(workflow,'background');
  assert.match(bg,/acceptance-orchestrator-background.yml@main/);
  assert.match(bg,/github.event_name == 'issues'/);
  assert.match(bg,/github.event_name == 'push'/);
  assert.match(bg,/nession-agent-telemetry-ingested/);
}
verify(source);
for(const fragment of [
  '  defer-pre-merge:','  pre-merge-gate:',
  '  reconcile-completed-quality-e2e:','  workflow_run:',
  '      needs.prepare-pr.outputs.admission ==',
])assert.throws(()=>verify(source+'\n'+fragment),/obsolete PR dependency\/gate/);
assert.match(background,/\n  acceptance-close-guard:/);
const closeGuardJob = background.split('\n  acceptance-close-guard:')[1]
  .split(/\n  [a-z][a-z0-9-]*:/)[0];
for (const permission of ['pull-requests: read', 'issues: write', 'contents: read']) {
  assert.match(closeGuardJob, new RegExp('^      ' + permission + '$', 'm'),
    'the close guard must declare ' + permission + ' to discover and read implementation PRs');
}
assert.match(background,/\n  merged-agent-acceptance:/);
assert.match(background,/\n  post-merge-provider-evidence-acceptance:/);
// #4892: PR acceptance no longer selects per-Issue collectors in the
// workflow. Every stage reads facts through the trusted-main source provider
// registry; an Issue number is only a query scope for historical data
// bindings, never a collection implementation route.
for (const obsolete of [
  /collect-pr-/,
  /Unsupported PR-stage collector Issue/,
  /ci_evidence_file/,
  /inputs\.issue_number == '/,
  /ISSUE_NUMBER}" == [0-9]+/,
]) {
  assert.ok(!obsolete.test(acceptor), 'obsolete per-Issue evidence routing: ' + obsolete);
}
assert.match(acceptor, /"\$\{DEPLOYMENT\}" "-"/,
  'prepare must pass the compatibility positional argument only; providers collect evidence');
assert.match(acceptor, /if: inputs\.stage == 'post-merge'/,
  'the Metrics checkout must be stage-bound, not Issue-allowlisted');
assert.match(executor, /if \(ciEvidenceFile && ciEvidenceFile !== '-'\) \{/,
  'the executor must explicitly accept-and-ignore a legacy evidence path');
assert.match(executor, /await populateCanonicalEvidence\(context\);\n  if \(replacement/,
  'prepare must collect canonical provider evidence before writing context');
assert.match(executor, /collectCanonicalEvidence\(query/,
  'the executor must call the single canonical evidence entrypoint');
assert.doesNotMatch(executor, /implicitCiEvidenceFile|originalStagingPrEvidence/,
  'the retired implicit/special evidence file routes must not return');
assert.match(acceptor,/name: Apply Acceptance Report and checkbox projection/);
console.log('Acceptance PR route: immediate SC selection, no Quality/E2E barrier, no PR blocking Gate, merged/close routes and evidence separation verified');
