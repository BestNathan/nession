#!/usr/bin/env node
// Main-side scheduler contract owner (#5378).
//
// Enforces two invariants without duplicating schedule definitions in main:
// 1. Native GitHub `schedule:` triggers are bounded to the temporary staged
//    migration allowlist (Waves A-D; remove allowlist when empty). No new
//    native cron may be introduced, and retired scheduled workflows cannot
//    be resurrected.
// 2. When a read-only `scheduler` orphan branch snapshot is supplied (or
//    available at `origin/scheduler`), validates that every schedule target
//    (`workflow_dispatch` or `repository_dispatch`) still matches the live
//    main `.github/workflows/*.yml` contract and has safe fanout.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const WORKFLOW_DIR = path.join(ROOT, '.github/workflows');

// Temporary staged-migration allowlist (Issue #5378 Waves A-D).
// Each entry maps a workflow filename to its exact baseline UTC cron list.
// Remove each entry in Wave D once live AWS delivery evidence is verified;
// delete the allowlist once empty.
export const NATIVE_SCHEDULE_MIGRATION_ALLOWLIST = Object.freeze({
  'acceptance-agent-reconcile.yml': Object.freeze(['*/15 * * * *']),
  'acceptance-case-smoke.yml': Object.freeze(['23 5 * * 1']),
  'acceptance-e2e-failure-bug.yml': Object.freeze(['13,43 * * * *']),
  'acceptance-quota-recovery.yml': Object.freeze(['7,22,37,52 * * * *']),
  'ci-knowledge-ledger-audit.yml': Object.freeze(['41 */6 * * *']),
  'ci-run-store-anchor.yml': Object.freeze(['17 5 * * 0']),
  'ci-run-store-integrity-audit.yml': Object.freeze(['23 5 * * *']),
  'deploy-configure-site.yml': Object.freeze(['17 * * * *']),
  'deploy-identity-ingest.yml': Object.freeze(['7,27,47 * * * *']),
  'deploy-issue-environment.yml': Object.freeze(['37 * * * *']),
  'deploy-pages.yml': Object.freeze(['43 */4 * * *']),
  'e2e-failure-replay.yml': Object.freeze(['23 2 * * *']),
  'e2e-full-regression.yml': Object.freeze(['7,37 * * * *']),
  'e2e-staging-lanes.yml': Object.freeze(['23,53 * * * *']),
  'metrics-agent-telemetry.yml': Object.freeze(['*/5 * * * *', '47 * * * *']),
  'metrics-repository-analytics.yml': Object.freeze(['31 */4 * * *']),
  'metrics-repository.yml': Object.freeze(['17 */4 * * *']),
  'store-agent-dispatch-reconcile.yml': Object.freeze(['17,47 * * * *']),
  'store-governance-audit.yml': Object.freeze(['43 3 * * *']),
});

export const RETIRED_SCHEDULED_WORKFLOWS = Object.freeze([
  'release-staging-convergence.yml',
]);

// Permanent orphan branches recognized by repository governance.
export const PERMANENT_ORPHAN_BRANCHES = Object.freeze([
  'acceptance-results',
  'agent-plugins',
  'agent-store',
  'gitops',
  'knowledge',
  'metrics',
  'prototype',
  'scheduler',
  'task-results',
  'toolchains',
]);

function fail(msg) {
  throw new Error('scheduler-contract: ' + msg);
}

function extractOnBlock(yamlText) {
  const lines = String(yamlText).replace(/\r\n?/g, '\n').split('\n');
  const start = lines.findIndex((l) => /^on:\s*$/.test(l));
  if (start < 0) return '';
  const out = [];
  for (let i = start + 1; i < lines.length; i += 1) {
    const line = lines[i];
    if (line.trim() === '' || line.startsWith('#')) { out.push(line); continue; }
    if (/^\S/.test(line)) break;
    out.push(line);
  }
  return out.join('\n');
}

export function extractNativeCrons(yamlText) {
  const onBlock = extractOnBlock(yamlText);
  const lines = onBlock.split('\n');
  const crons = [];
  let inSchedule = false;
  for (const line of lines) {
    if (/^  schedule:\s*$/.test(line)) { inSchedule = true; continue; }
    if (inSchedule && /^  [a-z_]+:/.test(line)) { inSchedule = false; continue; }
    if (inSchedule) {
      const m = line.match(/^\s+-\s+cron:\s*['"]([^'"]+)['"]\s*(?:#.*)?$/);
      if (m) crons.push(m[1]);
    }
  }
  return crons;
}

export function checkNativeSchedules(workflowsDir = WORKFLOW_DIR, allowlist = NATIVE_SCHEDULE_MIGRATION_ALLOWLIST) {
  if (!fs.existsSync(workflowsDir)) fail('missing workflows directory: ' + workflowsDir);
  const files = fs.readdirSync(workflowsDir).filter((f) => f.endsWith('.yml')).sort();
  const observed = {};
  for (const file of files) {
    const text = fs.readFileSync(path.join(workflowsDir, file), 'utf8');
    const crons = extractNativeCrons(text);
    if (!crons.length) continue;
    if (RETIRED_SCHEDULED_WORKFLOWS.includes(file)) {
      fail(`retired workflow ${file} must not declare native schedule:`);
    }
    if (!Object.prototype.hasOwnProperty.call(allowlist, file)) {
      fail(`unapproved native schedule: in ${file} (use scheduler orphan branch; #5378)`);
    }
    const allowed = new Set(allowlist[file]);
    for (const cron of crons) {
      if (!allowed.has(cron)) {
        fail(`unapproved native cron ${JSON.stringify(cron)} in ${file}`);
      }
    }
    observed[file] = crons;
  }
  return observed;
}

function parseSimpleScheduleYaml(text, filename) {
  const lines = String(text).replace(/\r\n?/g, '\n').split('\n');
  const result = { name: null, target: { inputs: {} } };
  let section = null;
  let inInputs = false;
  for (const raw of lines) {
    const line = raw.replace(/\s+#.*$/, '');
    if (!line.trim()) continue;
    let m;
    if ((m = /^name:\s*(\S+)\s*$/.exec(line))) { result.name = m[1]; section = null; inInputs = false; }
    else if (/^target:\s*$/.test(line)) { section = 'target'; inInputs = false; }
    else if (/^[a-z_]+:/.test(line)) { section = null; inInputs = false; }
    else if (section === 'target') {
      if (/^  inputs:\s*$/.test(line)) { inInputs = true; continue; }
      if (inInputs && (m = /^    ([a-z0-9_-]+):\s*(.+?)\s*$/.exec(line))) {
        result.target.inputs[m[1]] = m[2].replace(/^['"]|['"]$/g, '');
        continue;
      }
      inInputs = false;
      if ((m = /^  (type|workflow|ref|event_type):\s*(.+?)\s*$/.exec(line))) {
        result.target[m[1]] = m[2].replace(/^['"]|['"]$/g, '');
      }
    }
  }
  if (!result.name || !result.target.type || !result.target.workflow) {
    fail(`${filename}: incomplete schedule target definition`);
  }
  return result;
}

function extractRepositoryDispatchTypes(yamlText) {
  const onBlock = extractOnBlock(yamlText);
  const lines = onBlock.split('\n');
  const types = [];
  let inRd = false;
  let inTypesList = false;
  for (const line of lines) {
    if (/^  repository_dispatch:\s*$/.test(line)) { inRd = true; inTypesList = false; continue; }
    if (inRd && /^  [a-z_]+:/.test(line)) { inRd = false; inTypesList = false; continue; }
    if (!inRd) continue;
    const inline = line.match(/^    types:\s*\[([^\]]+)\]\s*$/);
    if (inline) {
      for (const item of inline[1].split(',')) {
        const clean = item.trim().replace(/^['"]|['"]$/g, '');
        if (clean) types.push(clean);
      }
      inTypesList = false;
      continue;
    }
    if (/^    types:\s*$/.test(line)) { inTypesList = true; continue; }
    if (inTypesList) {
      const m = line.match(/^      -\s*([^\s#]+)/);
      if (m) types.push(m[1].replace(/^['"]|['"]$/g, ''));
      else if (/^    \S/.test(line)) inTypesList = false;
    }
  }
  return types;
}

function hasWorkflowDispatch(yamlText) {
  const onBlock = extractOnBlock(yamlText);
  return /^  workflow_dispatch:\s*$/m.test(onBlock);
}

export function checkCrossBranchTargets(schedulesEntries, workflowsDir = WORKFLOW_DIR) {
  const wfFiles = fs.readdirSync(workflowsDir).filter((f) => f.endsWith('.yml')).sort();
  const wfTexts = new Map();
  const rdListeners = new Map();
  for (const file of wfFiles) {
    const text = fs.readFileSync(path.join(workflowsDir, file), 'utf8');
    wfTexts.set(file, text);
    for (const et of extractRepositoryDispatchTypes(text)) {
      if (!rdListeners.has(et)) rdListeners.set(et, []);
      rdListeners.get(et).push(file);
    }
  }
  const checked = [];
  for (const { filename, text } of schedulesEntries) {
    const parsed = parseSimpleScheduleYaml(text, filename);
    const { type, workflow, ref, event_type: eventType } = parsed.target;
    if (!wfTexts.has(workflow)) {
      fail(`${filename}: target workflow ${workflow} not found on main`);
    }
    const wfText = wfTexts.get(workflow);
    if (type === 'workflow_dispatch') {
      if (ref !== 'main') fail(`${filename}: workflow_dispatch ref must be main`);
      if (!hasWorkflowDispatch(wfText)) {
        fail(`${filename}: target workflow ${workflow} does not declare workflow_dispatch`);
      }
    } else if (type === 'repository_dispatch') {
      if (!eventType) fail(`${filename}: repository_dispatch missing event_type`);
      const listeners = (rdListeners.get(eventType) ?? []).slice().sort();
      if (listeners.length !== 1 || listeners[0] !== workflow) {
        fail(`${filename}: repository_dispatch ${eventType} listeners [${listeners.join(', ')}] != [${workflow}]`);
      }
    } else {
      fail(`${filename}: unsupported target type ${type}`);
    }
    checked.push({ schedule: parsed.name, type, workflow });
  }
  return checked;
}

function readSchedulerEntriesFromDir(schedulerDir) {
  const schedDir = path.join(schedulerDir, 'schedules');
  if (!fs.existsSync(schedDir)) fail('missing schedules/ in ' + schedulerDir);
  return fs.readdirSync(schedDir)
    .filter((f) => f.endsWith('.yaml'))
    .sort()
    .map((filename) => ({
      filename,
      text: fs.readFileSync(path.join(schedDir, filename), 'utf8'),
    }));
}

function readSchedulerEntriesFromGitRef(ref = 'refs/remotes/origin/scheduler') {
  try {
    execFileSync('git', ['-C', ROOT, 'rev-parse', '--verify', ref + '^{commit}'], {
      stdio: ['ignore', 'pipe', 'pipe'],
    });
  } catch {
    return null; // Pre-bootstrap: origin/scheduler does not exist yet.
  }
  const list = execFileSync('git', ['-C', ROOT, 'ls-tree', '--name-only', ref, 'schedules/'], {
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
  }).trim().split('\n').filter((p) => p.endsWith('.yaml')).sort();
  return list.map((p) => ({
    filename: path.basename(p),
    text: execFileSync('git', ['-C', ROOT, 'show', `${ref}:${p}`], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    }),
  }));
}

function selfTest() {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-sched-contract-'));
  try {
    const wfDir = path.join(tmp, 'workflows');
    fs.mkdirSync(wfDir, { recursive: true });
    fs.writeFileSync(path.join(wfDir, 'metrics-repository.yml'),
      "name: Metrics\non:\n  schedule:\n    - cron: '17 */4 * * *'\n  repository_dispatch:\n    types: [nession-scheduled-metrics-repository]\n");
    fs.writeFileSync(path.join(wfDir, 'ok-wd.yml'),
      "name: OK WD\non:\n  workflow_dispatch:\n");

    const obs = checkNativeSchedules(wfDir);
    assert.deepEqual(obs, { 'metrics-repository.yml': ['17 */4 * * *'] });

    // Reject unapproved new native cron
    fs.writeFileSync(path.join(wfDir, 'new-cron.yml'),
      "name: New\non:\n  schedule:\n    - cron: '0 * * * *'\n");
    assert.throws(() => checkNativeSchedules(wfDir), /unapproved native schedule/);
    fs.unlinkSync(path.join(wfDir, 'new-cron.yml'));

    // Reject retired workflow resurrection
    fs.writeFileSync(path.join(wfDir, 'release-staging-convergence.yml'),
      "name: Retired\non:\n  schedule:\n    - cron: '*/30 * * * *'\n");
    assert.throws(() => checkNativeSchedules(wfDir), /retired workflow/);
    fs.unlinkSync(path.join(wfDir, 'release-staging-convergence.yml'));

    // Reject cron drift on allowlisted workflow
    fs.writeFileSync(path.join(wfDir, 'metrics-repository.yml'),
      "name: Metrics\non:\n  schedule:\n    - cron: '99 */4 * * *'\n  repository_dispatch:\n    types: [nession-scheduled-metrics-repository]\n");
    assert.throws(() => checkNativeSchedules(wfDir), /unapproved native cron/);
    fs.writeFileSync(path.join(wfDir, 'metrics-repository.yml'),
      "name: Metrics\non:\n  schedule:\n    - cron: '17 */4 * * *'\n  repository_dispatch:\n    types: [nession-scheduled-metrics-repository]\n");

    // Cross-branch target validation: valid RD + WD
    const validChecked = checkCrossBranchTargets([
      {
        filename: 'metrics-repository.yaml',
        text: 'version: 1\nname: metrics-repository\ntarget:\n  type: repository_dispatch\n  workflow: metrics-repository.yml\n  event_type: nession-scheduled-metrics-repository\n',
      },
      {
        filename: 'ok-wd.yaml',
        text: 'version: 1\nname: ok-wd\ntarget:\n  type: workflow_dispatch\n  workflow: ok-wd.yml\n  ref: main\n',
      },
    ], wfDir);
    assert.equal(validChecked.length, 2);

    // Reject missing workflow, missing workflow_dispatch, fanout collision
    assert.throws(() => checkCrossBranchTargets([{
      filename: 'missing.yaml',
      text: 'version: 1\nname: missing\ntarget:\n  type: workflow_dispatch\n  workflow: nope.yml\n  ref: main\n',
    }], wfDir), /not found on main/);
    assert.throws(() => checkCrossBranchTargets([{
      filename: 'bad-wd.yaml',
      text: 'version: 1\nname: bad-wd\ntarget:\n  type: workflow_dispatch\n  workflow: metrics-repository.yml\n  ref: main\n',
    }], wfDir), /does not declare workflow_dispatch/);

    fs.writeFileSync(path.join(wfDir, 'collide.yml'),
      "name: Collide\non:\n  repository_dispatch:\n    types: [nession-scheduled-metrics-repository]\n");
    assert.throws(() => checkCrossBranchTargets([{
      filename: 'metrics-repository.yaml',
      text: 'version: 1\nname: metrics-repository\ntarget:\n  type: repository_dispatch\n  workflow: metrics-repository.yml\n  event_type: nession-scheduled-metrics-repository\n',
    }], wfDir), /listeners/);

    assert.ok(PERMANENT_ORPHAN_BRANCHES.includes('scheduler'));
    console.log('scheduler-contract: native-cron allowlist, retirement, and cross-branch target fixtures passed');
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

function runCheck(args) {
  const dirFlagIdx = args.indexOf('--scheduler-dir');
  const schedulerDir = dirFlagIdx >= 0 ? args[dirFlagIdx + 1] : null;
  const observed = checkNativeSchedules(WORKFLOW_DIR);
  const count = Object.keys(observed).length;

  let crossBranchStatus = 'pre-bootstrap (origin/scheduler absent)';
  let entries = null;
  if (schedulerDir) {
    entries = readSchedulerEntriesFromDir(schedulerDir);
    crossBranchStatus = `validated ${entries.length} targets from ${schedulerDir}`;
  } else {
    entries = readSchedulerEntriesFromGitRef();
    if (entries !== null) {
      crossBranchStatus = `validated ${entries.length} targets from origin/scheduler`;
    }
  }
  if (entries !== null) {
    checkCrossBranchTargets(entries, WORKFLOW_DIR);
  }
  console.log(`scheduler-contract: ${count} allowlisted native-schedule workflows; cross-branch: ${crossBranchStatus}`);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const cmd = process.argv[2];
  if (cmd === 'self-test') selfTest();
  else if (cmd === 'check') runCheck(process.argv.slice(3));
  else fail('usage: self-test | check [--scheduler-dir <path>]');
}
