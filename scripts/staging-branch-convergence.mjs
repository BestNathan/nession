#!/usr/bin/env node
// #2926/#3689: trusted-main deployment-eligible branch discovery and PR convergence.
// Never execute source-branch workflow code or bypass Gates. GitHub owns native
// Auto-merge when GitHub requires the canonical qualification status; the
// old qualified merge path remains active until an explicit audited cutover.
import assert from 'node:assert/strict';
import {qualify,assertPromotionIdentityCurrent} from './staging-convergence-readiness.mjs';
import {armNativeAutoMerge,publishQualificationStatus,isQualificationRequired,
  QUALIFICATION_CONTEXT}
  from './staging-convergence-automerge.mjs';
import {planBatch,findBatchIssue,issueApproval} from './staging-convergence-batch.mjs';
import {isNativeConvergencePr,convergencePrMarker,convergenceBatchDigest,
  revisedNativeConvergenceRisk,convergenceApproval} from './staging-convergence-pr.mjs';
import fs from 'node:fs';
import os from 'node:os';
import vm from 'node:vm';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const WORKFLOWS = path.join(ROOT, '.github/workflows');
const SHA = /^[0-9a-f]{40}$/;
const SAFE_REF = /^[A-Za-z0-9][A-Za-z0-9._/-]{0,100}$/;

function reject(message) {
  throw new Error('staging convergence: ' + message);
}
function branchName(value) {
  if (typeof value !== 'string' || !SAFE_REF.test(value) ||
      value === 'main' || value.endsWith('/') || value.endsWith('.') ||
      value.includes('..') || value.includes('//') || value.includes('@{') ||
      value.endsWith('.lock') || value.split('/').some(x => x.startsWith('.'))) {
    reject('unsupported deploy-trigger branch selector: ' + JSON.stringify(value));
  }
  return value;
}
function shell(program, args, options = {}) {
  return execFileSync(program, args, { encoding: 'utf8', cwd: ROOT, stdio: ['ignore', 'pipe', 'pipe'], ...options }).trim();
}
function unquote(text) {
  const value = text.trim();
  if ((value.startsWith("'") && value.endsWith("'")) ||
      (value.startsWith('"') && value.endsWith('"'))) {
    return value.slice(1, -1);
  }
  return value;
}

// Narrow fail-closed parser for GitHub Actions on.push.branches. This intentionally
// rejects expressions, negations, globs, quoted "on" keys and exotic YAML rather
// than silently turning a broad selector into permission to open release PRs.
export function pushBranches(yaml) {
  const lines = yaml.split(/\r?\n/);
  const on = lines.findIndex(line => /^on:\s*(?:#.*)?$/.test(line));
  if (on < 0) return null;
  const endOn = lines.findIndex((line, i) => i > on && /^[A-Za-z][A-Za-z_-]*:/.test(line));
  const scope = lines.slice(on + 1, endOn < 0 ? undefined : endOn);
  const push = scope.findIndex(line => /^  push:\s*(?:#.*)?$/.test(line));
  if (push < 0) return null;
  const endPush = scope.findIndex((line, i) => i > push && /^  [A-Za-z_-]+:/.test(line));
  const pushScope = scope.slice(push + 1, endPush < 0 ? undefined : endPush);
  const branches = pushScope.findIndex(line => /^    branches:/.test(line));
  if (branches < 0) return null;
  const match = /^    branches:\s*(.*)$/.exec(pushScope[branches]);
  const tail = match[1].trim();
  let selected;
  if (tail.startsWith('[')) {
    const array = /^\[([^\]]*)\](?:\s*#.*)?$/.exec(tail);
    if (!array) reject('unsupported inline push.branches declaration');
    selected = array[1].split(',').map(unquote);
  } else if (!tail || tail.startsWith('#')) {
    selected = [];
    for (const line of pushScope.slice(branches + 1)) {
      if (/^    \S/.test(line)) break;
      if (/^\s*(#.*)?$/.test(line)) continue;
      const item = /^      -\s+([^#]+?)(?:\s+#.*)?$/.exec(line);
      if (!item) reject('unsupported multi-line push.branches declaration');
      selected.push(unquote(item[1]));
    }
  } else {
    reject('unsupported push.branches declaration');
  }
  if (selected.length === 0) reject('empty push.branches on a staging deployment workflow');
  return selected.map(branchName);
}

function autoDeploysStaging(content) {
  // Deployment is proven by the known GitOps writer invocation in a workflow
  // triggered by push. Manual deployments and lane E2E consumers are excluded.
  // Comments do not establish deploy eligibility.
  const uncommented = content.replace(/^\s*#.*$/gm, '');
  return /(?:^|\n)\s*(?:-\s+run:\s*)?(?:\.\/)?scripts\/gitops-commit\.sh\s+staging(?:-[0-9]+)?(?:\s|$)/.test(uncommented);
}

export function discoverDeployBranches(entries) {
  const discovered = new Map();
  for (const { file, content } of entries) {
    if (!autoDeploysStaging(content)) continue;
    const branches = pushBranches(content);
    if (!branches) continue;
    for (const branch of branches) {
      const owners = discovered.get(branch) || [];
      owners.push(file);
      discovered.set(branch, owners);
    }
  }
  if (discovered.size === 0) reject('no trusted push-triggered staging deployment branch found');
  return [...discovered].sort(([a], [b]) => a.localeCompare(b))
    .map(([branch, owners]) => ({ branch, deployment_workflows: owners.sort() }));
}

function discoverFromTree() {
  const entries = fs.readdirSync(WORKFLOWS)
    .filter(name => /^[-\w]+\.ya?ml$/.test(name))
    .map(file => ({ file, content: fs.readFileSync(path.join(WORKFLOWS, file), 'utf8') }));
  return discoverDeployBranches(entries);
}

function gitRemoteHead(branch) {
  const result = shell('git', ['ls-remote', '--exit-code', 'origin', 'refs/heads/' + branch]);
  const sha = result.split(/\s+/)[0];
  if (!SHA.test(sha)) reject('invalid remote SHA for ' + branch);
  return sha;
}

function fetchForComparison(ref) {
  shell('git', ['fetch', '--no-tags', 'origin',
    '+refs/heads/' + ref + ':refs/remotes/origin/' + ref]);
}

// #4059: workflow-bearing integration requires a separately approved writer.
export function workflowFileWriteRequired(paths) {
  if (!Array.isArray(paths) || paths.some(p =>
    typeof p !== 'string' || !p.length || p.includes('\0')))
    reject('invalid workflow source path inventory');
  return paths.some(p => p.startsWith('.github/workflows/'));
}

export function workflowPushAuthorization(paths, hasSeparateWriter) {
  const needsWorkflowWriter = workflowFileWriteRequired(paths);
  return {needsWorkflowWriter,
    allowed: !needsWorkflowWriter || hasSeparateWriter === true};
}

function workflowSourceDiff(laneSha, mainSha) {
  if (!SHA.test(laneSha) || !SHA.test(mainSha))
    reject('invalid workflow-diff source SHA');
  const output = shell('git', ['diff', '--name-only', laneSha, mainSha,
    '--', '.github/workflows/']);
  return output ? output.split('\n').filter(Boolean) : [];
}

export function deriveActions(ahead, behind) {
  if (!Number.isSafeInteger(ahead) || ahead < 0 || !Number.isSafeInteger(behind) || behind < 0) {
    reject('invalid ahead/behind counters');
  }
  // A lane must first incorporate current main. Publishing both directions
  // at once races two merge bases and risks certifying a stale promotion PR.
  if (behind > 0) return ['sync-main-to-lane'];
  if (ahead > 0) return ['promote-lane-to-main'];
  return [];
}

function calculatePlan() {
  const branches = discoverFromTree();
  fetchForComparison('main');
  const mainSha = shell('git', ['rev-parse', 'refs/remotes/origin/main']);
  if (!SHA.test(mainSha)) reject('invalid main SHA');
  if (mainSha !== shell('git', ['rev-parse', 'HEAD'])) {
    reject('checkout main SHA is stale relative to origin/main; reschedule on current trusted source');
  }
  const states = branches.map(({ branch, deployment_workflows }) => {
    fetchForComparison(branch);
    const sha = shell('git', ['rev-parse', 'refs/remotes/origin/' + branch]);
    if (!SHA.test(sha)) reject('invalid lane SHA');
    const ahead = Number(shell('git', ['rev-list', '--count', 'origin/main..origin/' + branch]));
    const behind = Number(shell('git', ['rev-list', '--count', 'origin/' + branch + '..origin/main']));
    const actions = deriveActions(ahead, behind);
    const workflow_write_required = actions.includes('sync-main-to-lane') &&
      workflowFileWriteRequired(workflowSourceDiff(sha, mainSha));
    return { branch, sha, ahead, behind, actions, workflow_write_required, deployment_workflows };
  });
  return { schema_version: 1, main_sha: mainSha, branches: states };
}

// #4186: synchronous `gh api` run-inventory fetches must not overflow the
// default 1 MiB child stdout buffer. Historical convergence-review/audit run
// lists embed full repository/head_commit/actor objects (~13 KiB per run);
// 80+ runs exceed the default and crash the controller with ENOBUFS before
// any pagination guard runs. The bound is the server-side `--jq` projection
// to ONLY the fields the dedupe consumers read; RUN_INVENTORY_MAX_BUFFER is a
// documented defensive cap, not the policy — raising it alone must never mask
// unbounded payload growth. Truncated/oversized/incomplete inventories fail
// closed with a named denial; no dispatch or branch mutation may follow.
export const RUN_INVENTORY_MAX_BUFFER = 8 * 1024 * 1024;
export const RUN_INVENTORY_JQ =
  '{total_count: .total_count, workflow_runs: [.workflow_runs[] | ' +
  '{id: .id, display_title: .display_title, event: .event, ' +
  'head_branch: .head_branch, created_at: .created_at, ' +
  'repository: {full_name: .repository.full_name}, ' +
  'head_repository: {full_name: .head_repository.full_name}}]}';

export function parseRunInventory(raw) {
  let inventory;
  try { inventory = JSON.parse(raw); }
  catch { reject('truncated or malformed run inventory JSON'); }
  if (!inventory || typeof inventory !== 'object' ||
      !Array.isArray(inventory.workflow_runs))
    reject('untrusted run inventory: workflow_runs must be an array');
  if (!Number.isSafeInteger(inventory.total_count) ||
      inventory.total_count < inventory.workflow_runs.length)
    reject('untrusted run inventory: inconsistent total_count');
  return inventory;
}

export function fetchRunInventory(repo, workflow, execute, sourceSha = null) {
  if (sourceSha !== null && !/^[0-9a-f]{40}$/i.test(sourceSha))
    reject('invalid run-inventory source SHA');
  // Conflict/repair dispatches run on `ref=main`, so a run's server-recorded
  // `head_sha` is the planned main source SHA. Scoping the inventory to that
  // SHA makes dedupe complete without reading unrelated history; the bound
  // still applies to the scoped set. Audit consumers omit the filter.
  const source = sourceSha === null ? '' : '&head_sha=' + sourceSha;
  let raw;
  try {
    raw = execute(['api', '--jq', RUN_INVENTORY_JQ,
      'repos/' + repo + '/actions/workflows/' + workflow +
      '/runs?event=workflow_dispatch&per_page=100' + source],
    { maxBuffer: RUN_INVENTORY_MAX_BUFFER });
  } catch (error) {
    // ENOBUFS (even past the defensive cap) or a failed gh call is an
    // explicit bounded-policy denial, never an uncontrolled crash or a
    // license to dispatch/mutate.
    reject('bounded run-inventory fetch denied (' +
      (error?.code ?? 'error') + '); no dispatch performed');
  }
  return parseRunInventory(raw);
}

// One canonical run-identity rule for both dedupe consumers: an exact display
// title, workflow_dispatch event, main head branch and same-repo head/base.
// The audit consumer additionally rejects runs older than its Issue.
export function matchRunIdentity(inventory, { title, repo, createdAfter }) {
  return inventory.workflow_runs.find(run =>
    run.display_title === title && run.event === 'workflow_dispatch' &&
    run.head_branch === 'main' && run.repository?.full_name === repo &&
    run.head_repository?.full_name === repo &&
    (createdAfter === undefined ||
      Date.parse(run.created_at) >= Date.parse(createdAfter)));
}

function gh(args) {
  return JSON.parse(shell('gh', ['api', ...args],
    { maxBuffer: RUN_INVENTORY_MAX_BUFFER }));
}

// The existing Publisher App identity only has Contents/PR write, not Issue
// write. Legacy Issue cleanup uses the separate GitHub Actions issues:write
// token, narrowly scoped to the trusted cleanup calls below.
function ghIssueWrite(args) {
  const token=process.env.ISSUE_GITHUB_TOKEN;
  if(!token)reject('trusted Issue cleanup token unavailable');
  return JSON.parse(shell('gh',['api',...args],{
    env:{...process.env,GH_TOKEN:token},
    maxBuffer:RUN_INVENTORY_MAX_BUFFER
  }));
}
export function legacyIssueArchiveRequests(repo,number,prNumber,headSha) {
  if(!/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(repo)||
      !Number.isSafeInteger(number)||number<=0||
      !Number.isSafeInteger(prNumber)||prNumber<=0||!SHA.test(headSha))
    reject('invalid legacy Issue archive provenance');
  const resource='repos/'+repo+'/issues/'+number;
  return [
    ['--method','POST',resource+'/comments','-f',
      'body=Superseded by PR-native Staging integration #'+prNumber+
      ' (checked head '+headSha+'). This historical per-SHA batch '+
      'is not an open product Requirement; no evidence or old approval was reused.'],
    ['--method','PATCH',resource,'-f','state=closed','-f','state_reason=not_planned'],
  ];
}

function validatePlan(plan) {
  if (plan.schema_version !== 1 || !SHA.test(plan.main_sha) || !Array.isArray(plan.branches)) {
    reject('invalid or unsupported plan');
  }
  const trusted = discoverFromTree().map(x => x.branch);
  const supplied = plan.branches.map(x => branchName(x.branch)).sort();
  if (JSON.stringify(trusted) !== JSON.stringify(supplied)) reject('plan deploy eligibility changed');
  for (const lane of plan.branches) {
    if (!SHA.test(lane.sha) ||
      JSON.stringify(lane.actions) !== JSON.stringify(deriveActions(lane.ahead, lane.behind))) {
      reject('plan branch state/actions invalid: ' + lane.branch);
    }
    const expectedWriter = lane.actions.includes('sync-main-to-lane') &&
      workflowFileWriteRequired(workflowSourceDiff(lane.sha, plan.main_sha));
    if (lane.workflow_write_required !== expectedWriter)
      reject('plan workflow writer requirement changed: ' + lane.branch);
  }
}

// Staging protection requires rust-check/web-check on an up-to-date integration
// head. A direct PR whose source is main can be mergeable yet be rejected by
// GitHub (405, required statuses expected) if staging carries independent work.
// Make a deterministic, immutable, conflict-free branch with two real parents.
export function integrationBranchName(lane, mainSha, laneSha) {
  branchName(lane);
  if(!SHA.test(mainSha)||!SHA.test(laneSha)) reject('invalid integration parent SHA');
  const normalized=lane.replace(/[\/._]/g,'-');
  const name='chore/staging-sync-'+normalized+'-'+mainSha.slice(0,12)+'-'+laneSha.slice(0,12);
  if(name.length>100)reject('integration branch name too long');
  return name;
}

function optionalRemoteHead(branch) {
  branchName(branch);
  const out=shell('git',['ls-remote','origin','refs/heads/'+branch]);
  if(!out)return null;
  const sha=out.split(/\s+/)[0];
  if(!SHA.test(sha))reject('invalid remote integration head SHA');
  return sha;
}

// #4140: a two-parent integration head composes two independently regenerated
// copies of the machine-owned test-runtime catalog, so the union tree can never
// be a textual merge of them: Git reports exactly one content conflict on that
// generated path while every authored path merges cleanly. The controller may
// resolve only that conflict, deterministically, by regenerating the catalog
// from the exact composed tree with the trusted Main-pinned generator. Every
// other situation stays a real conflict for the Agent repair path.
const COMPOSED_INVENTORY = 'docs/engineering/test-runtime-inventory.json';
const INVENTORY_GENERATOR = 'scripts/test-runtime-inventory.mjs';

function gitAt(gitDir, args, options = {}) {
  return shell('git', ['-C', gitDir, ...args], options);
}

// Parse `git merge-tree --write-tree [--name-only]` output. A clean merge
// prints the result tree. A conflicted merge prints the result tree (with
// conflict markers), one conflicted path per line, a blank line, then the
// conflict messages; any other shape is rejected rather than guessed at.
export function parseMergeTreeOutput(output, status) {
  const lines = String(output ?? '').split('\n');
  const tree = (lines[0] ?? '').trim().split(/\s+/)[0];
  if (!SHA.test(tree)) reject('invalid Git merge-tree result');
  if (status === 0) return { tree, conflict: false, paths: [] };
  if (status !== 1) reject('Git merge-tree failed without a conflict status');
  const paths = [];
  for (let i = 1; i < lines.length; i += 1) {
    const line = lines[i];
    if (line === '') break;
    if (!line || /^(Auto-merging |CONFLICT \(|error:)/.test(line))
      reject('unrecognized Git merge-tree conflict listing');
    paths.push(line);
    if (paths.length > 32) reject('unbounded Git merge-tree conflict inventory');
  }
  if (!paths.length) reject('Git merge-tree reported a conflict without conflict paths');
  return { tree, conflict: true, paths: [...new Set(paths)] };
}

function mergeTreeResult(gitDir, laneSha, mainSha) {
  if (typeof gitDir !== 'string' || !fs.existsSync(gitDir))
    reject('invalid local Git checkout for composed merge-tree');
  if (!SHA.test(laneSha) || !SHA.test(mainSha)) reject('invalid Git merge-tree parent');
  let output, status = 0;
  try {
    output = gitAt(gitDir, ['merge-tree', '--write-tree', '--name-only', laneSha, mainSha]);
  } catch (error) {
    if (error.status !== 1) throw error;
    status = 1;
    output = String(error.stdout ?? '').trim();
  }
  return parseMergeTreeOutput(output, status);
}

function treeEntry(gitDir, treeish, file) {
  const entry = gitAt(gitDir, ['ls-tree', treeish, '--', file]);
  if (!entry) return null;
  const match = /^(100644|100755|120000) (blob|commit) ([0-9a-f]{40})\t(.+)$/.exec(entry);
  if (!match || match[4] !== file) reject('unrecognized Git tree entry for ' + file);
  return { mode: match[1], type: match[2], blob: match[3] };
}

// The generator reads its inputs from the materialized tree. A symlink whose
// real target leaves that tree would let lane-controlled content read runner
// files (including checkout credentials) into the catalog we publish, so the
// resolution is refused before the generator runs. Relative in-tree links are
// normal in this repository.
function assertContainedSymlinks(dir) {
  const root = fs.realpathSync(dir);
  const pending = [dir];
  let seen = 0;
  while (pending.length) {
    const current = pending.pop();
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      if (entry.name === 'node_modules' || entry.name === '.git') continue;
      const full = path.join(current, entry.name);
      if (entry.isSymbolicLink()) {
        let resolved;
        try {
          resolved = fs.realpathSync(full);
        } catch {
          reject('composed tree contains a dangling symlink: ' +
            path.relative(dir, full));
        }
        const rel = path.relative(root, resolved);
        if (rel === '..' || rel.startsWith('..' + path.sep) || path.isAbsolute(rel))
          reject('composed tree contains a symlink escaping the tree: ' +
            path.relative(dir, full));
        seen += 1;
        if (seen > 4096) reject('unbounded symlink inventory in composed tree');
      } else if (entry.isDirectory()) {
        pending.push(full);
      }
    }
  }
}

function resolveGeneratedInventory(gitDir, merge, laneSha, mainSha) {
  if (merge.paths.length !== 1 || merge.paths[0] !== COMPOSED_INVENTORY) return null;
  const laneEntry = treeEntry(gitDir, laneSha, COMPOSED_INVENTORY);
  const mainEntry = treeEntry(gitDir, mainSha, COMPOSED_INVENTORY);
  const mergedEntry = treeEntry(gitDir, merge.tree, COMPOSED_INVENTORY);
  if (laneEntry?.mode !== '100644' || laneEntry.type !== 'blob' ||
      mainEntry?.mode !== '100644' || mainEntry.type !== 'blob' ||
      mergedEntry?.mode !== '100644' || mergedEntry.type !== 'blob')
    return null; // delete/modify, add/add type or mode conflicts are not regenerable
  // The composed tree must carry exactly the trusted Main generator. Executing
  // a lane-authored script here would run branch code in the credentialed
  // controller, and a divergent generator has no single current catalog.
  const composedGenerator = treeEntry(gitDir, merge.tree, INVENTORY_GENERATOR);
  const trustedGenerator = treeEntry(gitDir, mainSha, INVENTORY_GENERATOR);
  if (composedGenerator?.mode !== '100644' || composedGenerator.type !== 'blob' ||
      trustedGenerator?.mode !== '100644' || trustedGenerator.type !== 'blob' ||
      composedGenerator.blob !== trustedGenerator.blob)
    return null;
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-composed-inventory-'));
  const indexDir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-composed-index-'));
  const indexFile = path.join(indexDir, 'index');
  try {
    // Materialize the exact merge-tree result (conflict markers included) so
    // the generator observes the real composed tree, not either parent.
    execFileSync('bash', ['-c',
      'git -C "$1" archive --format=tar "$2" | tar -x -C "$3"',
      'bash', gitDir, merge.tree, dir], { stdio: ['ignore', 'ignore', 'pipe'] });
    assertContainedSymlinks(dir);
    // Execute only the byte-identical trusted Main generator, with a minimal
    // environment that carries no repository, workflow or dispatch credential.
    const generator = execFileSync('git', ['-C', gitDir, 'show',
      mainSha + ':' + INVENTORY_GENERATOR], { encoding: 'utf8', maxBuffer: 8 * 1024 * 1024 });
    fs.mkdirSync(path.dirname(path.join(dir, INVENTORY_GENERATOR)), { recursive: true });
    fs.writeFileSync(path.join(dir, INVENTORY_GENERATOR), generator);
    execFileSync(process.execPath, [path.join(dir, INVENTORY_GENERATOR)], {
      cwd: dir,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
      timeout: 120000,
      env: { PATH: process.env.PATH || '/usr/local/bin:/usr/bin:/bin', HOME: dir, TMPDIR: dir },
    });
    const generated = fs.readFileSync(path.join(dir, COMPOSED_INVENTORY), 'utf8');
    let parsed;
    try {
      parsed = JSON.parse(generated);
    } catch {
      reject('composed test-runtime inventory is not valid JSON');
    }
    if (!parsed || typeof parsed !== 'object' ||
        parsed.generated_by !== INVENTORY_GENERATOR ||
        !parsed.summary || !Number.isSafeInteger(parsed.summary.unresolved) ||
        parsed.summary.unresolved !== 0)
      reject('composed test-runtime inventory is not a settled generated catalog');
    if (JSON.stringify(parsed, null, 2) + '\n' !== generated)
      reject('composed test-runtime inventory is not canonical');
    const blob = execFileSync('git', ['-C', gitDir, 'hash-object', '-w', '--stdin'],
      { input: generated, encoding: 'utf8' }).trim();
    if (!SHA.test(blob)) reject('invalid generated inventory blob');
    const indexEnv = { ...process.env, GIT_INDEX_FILE: indexFile };
    gitAt(gitDir, ['read-tree', merge.tree], { env: indexEnv });
    gitAt(gitDir, ['update-index', '--add', '--cacheinfo',
      '100644,' + blob + ',' + COMPOSED_INVENTORY], { env: indexEnv });
    const resolved = gitAt(gitDir, ['write-tree'], { env: indexEnv });
    if (!SHA.test(resolved)) reject('invalid resolved composed tree');
    // The resolution may replace only the one generated blob: every authored
    // path must remain byte-identical to the trusted merge-tree composition.
    const changed = gitAt(gitDir, ['diff-tree', '--no-commit-id', '--name-status',
      '-r', merge.tree, resolved]).split('\n').filter(Boolean);
    if (changed.length !== 1 || changed[0] !== 'M\t' + COMPOSED_INVENTORY)
      reject('composed inventory resolution changed unrelated paths');
    return resolved;
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
    fs.rmSync(indexDir, { recursive: true, force: true });
  }
}

function integrationTree(gitDir, laneSha, mainSha) {
  const merge = mergeTreeResult(gitDir, laneSha, mainSha);
  if (!merge.conflict) return { tree: merge.tree };
  const resolved = resolveGeneratedInventory(gitDir, merge, laneSha, mainSha);
  if (resolved === null) return { conflict: true, paths: merge.paths };
  return { tree: resolved, resolved_generated_inventory: true };
}

// The trusted controller composes against its own Main checkout. The `repo`
// value in reconcile is the GitHub owner/name slug used for API calls, never
// a filesystem path.
function trustedIntegrationTree(laneSha, mainSha) {
  return integrationTree(ROOT, laneSha, mainSha);
}

function ensureIntegrationBranch(repo, plan, lane) {
  const branch=integrationBranchName(lane.branch,plan.main_sha,lane.sha);
  const currentMain=gitRemoteHead('main');
  const currentLane=gitRemoteHead(lane.branch);
  if(currentMain!==plan.main_sha||currentLane!==lane.sha)
    reject('source refs moved during integration branch preparation');
  // Git operations run in the trusted local checkout; `repo` above is only
  // the GitHub owner/name slug used for API calls.
  const integration=trustedIntegrationTree(lane.sha,plan.main_sha);
  if(integration.conflict)return {conflict:true,branch,paths:integration.paths};
  const tree=integration.tree;
  const resolved=integration.resolved_generated_inventory?{resolved_generated_inventory:true}:{};
  const existing=optionalRemoteHead(branch);
  if(existing) {
    shell('git',['fetch','--no-tags','origin',
      '+refs/heads/'+branch+':refs/remotes/origin/'+branch]);
    const parents=shell('git',['show','-s','--format=%P',existing]).split(/\s+/);
    const actualTree=shell('git',['rev-parse',existing+'^{tree}']);
    if(JSON.stringify(parents)!==JSON.stringify([lane.sha,plan.main_sha])||
       actualTree!==tree)reject('integration branch already exists with wrong parents/tree');
    return {branch,sha:existing,created:false,...resolved};
  }
  // Re-read actual pinned source diff; do not trust webhook or plan claims.
  const workflowChanges = workflowSourceDiff(lane.sha, plan.main_sha);
  const workflowToken = process.env.CONVERGENCE_WORKFLOW_PUSH_TOKEN;
  const authorization = workflowPushAuthorization(workflowChanges, Boolean(workflowToken));
  const workflowWriterNeeded = authorization.needsWorkflowWriter;
  if (!authorization.allowed) {
    return {blocked_workflow_writer:true,branch,
      workflow_files:workflowChanges};
  }
  // The App token is used only by this main-owned deterministic controller,
  // never in an Agent's context. GitHub CLI's credential helper avoids placing
  // a token in command arguments or persisting checkout credentials.
  const ident={...process.env,GIT_AUTHOR_NAME:'Nession Convergence',
    GIT_AUTHOR_EMAIL:'nession-convergence@users.noreply.github.com',
    GIT_COMMITTER_NAME:'Nession Convergence',
    GIT_COMMITTER_EMAIL:'nession-convergence@users.noreply.github.com',
    GIT_TERMINAL_PROMPT:'0'};
  const commit=shell('git',['commit-tree',tree,'-p',lane.sha,'-p',plan.main_sha,
    '-m','chore(release): integrate '+plan.main_sha+' into '+lane.sha],
    {env:ident});
  if(!SHA.test(commit))reject('invalid integration commit SHA');
  // The separate workflow App token is valid only for this pinned git push.
  // All PR/qualification calls retain the ordinary Publisher identity.
  const pushEnv=workflowWriterNeeded
    ? {...ident,GH_TOKEN:workflowToken}
    : ident;
  try {
    shell('git',['-c','credential.helper=!gh auth git-credential',
      'push','origin',commit+':refs/heads/'+branch],{env:pushEnv});
  } catch(error) {
    // Concurrent controllers must not force-push or overwrite a winner. If an
    // identical immutable branch won the race, validate it below.
    if(optionalRemoteHead(branch)!==commit)throw error;
  }
  if(optionalRemoteHead(branch)!==commit)reject('integration branch push readback mismatch');
  return {branch,sha:commit,created:true,...resolved};
}

function existingPr(repo, owner, head, base) {
  const results = gh(['--method', 'GET', 'repos/' + repo + '/pulls',
    '-f', 'head=' + owner + ':' + head, '-f', 'base=' + base,
    '-f', 'state=open', '-f', 'per_page=100']);
  if (!Array.isArray(results)) reject('unexpected GitHub PR lookup response');
  const matches = results.filter(pr => pr.head?.ref === head && pr.base?.ref === base &&
    pr.head?.repo?.full_name === repo);
  if (matches.length > 1) reject('multiple active PRs for ' + head + ' -> ' + base);
  return matches[0] || null;
}

export function staleGeneratedSyncPr(pr,repo,lane,currentHead) {
  return pr?.state==='open'&&pr.base?.ref===lane&&
    pr.user?.login==='nession-publisher[bot]'&&
    pr.head?.ref!==currentHead&&pr.head?.repo?.full_name===repo&&
    pr.body?.startsWith('Staging Convergence automated proposal')&&
    pr.head.ref.startsWith('chore/staging-sync-'+lane.replace(/[\/._]/g,'-')+'-');
}

// Keep a checked two-parent integration PR alive while Main advances. Only a
// changed Staging first parent, broken ancestry, or invalid head invalidates it.
export function pinnedSyncIdentity(pr,repo,lane,laneSha,headSha,parents,mainIsAncestor) {
  const prefix='chore/staging-sync-'+lane.replace(/[\\/._]/g,'-')+'-';
  if(pr?.state!=='open'||pr.draft||pr.base?.ref!==lane||
      pr.head?.repo?.full_name!==repo||!pr.head?.ref?.startsWith(prefix)||
      !pr.body?.startsWith('Staging Convergence automated proposal')||
      !SHA.test(pr.head?.sha||'')||pr.head.sha!==headSha||
      !Array.isArray(parents)||parents.length!==2||
      parents[0]!==laneSha||!SHA.test(parents[1]||'')||
      !mainIsAncestor)return false;
  return pr.head.ref===integrationBranchName(lane,parents[1],laneSha);
}
function pendingSyncIntegration(repo,lane,liveMainSha) {
  const opened=gh(['--method','GET','repos/'+repo+'/pulls',
    '-f','base='+lane.branch,'-f','state=open','-f','per_page=100']);
  if(!Array.isArray(opened)||opened.length>=100)
    reject('unbounded active Staging PR inventory');
  const prefix='chore/staging-sync-'+lane.branch.replace(/[\\/._]/g,'-')+'-';
  const generated=opened.filter(pr=>pr.state==='open'&&
    pr.base?.ref===lane.branch&&pr.head?.repo?.full_name===repo&&
    pr.head?.ref?.startsWith(prefix)&&
    pr.body?.startsWith('Staging Convergence automated proposal'));
  if(generated.length>1)reject('multiple generated sync PRs; resolve before continuing');
  const pr=generated[0];
  if(!pr)return null;
  // Changed staging requires a new approval and exact-head check. The
  // obsolete PR is closed by the existing supersession path, not reused.
  if(pr.base?.sha!==lane.sha)return null;
  const remote=optionalRemoteHead(branchName(pr.head.ref));
  if(remote!==pr.head?.sha)reject('active sync PR ref does not match GitHub head');
  fetchForComparison(pr.head.ref);
  const parents=shell('git',['show','-s','--format=%P',remote]).split(/\s+/);
  const pinnedMain=parents[1];
  let mainIsAncestor=false;
  if(SHA.test(pinnedMain||'')){
    try{shell('git',['merge-base','--is-ancestor',pinnedMain,liveMainSha]);
      mainIsAncestor=true;
    }catch(error){if(error.status!==1)throw error;}
  }
  if(!pinnedSyncIdentity(pr,repo,lane.branch,lane.sha,remote,parents,mainIsAncestor))
    reject('active sync PR has invalid pinned ancestry or identity');
  // Git operations run in the trusted local checkout; `repo` above is only
  // the GitHub owner/name slug used for API calls.
  const integration=trustedIntegrationTree(lane.sha,pinnedMain);
  if(integration.conflict)
    reject('active sync integration pair no longer composes cleanly: '+
      integration.paths.join(', '));
  const tree=integration.tree;
  if(!SHA.test(tree)||shell('git',['rev-parse',remote+'^{tree}'])!==tree)
    reject('active sync integration tree differs from trusted source');
  return {branch:pr.head.ref,sha:remote,main_sha:pinnedMain,created:false,reused:true,
    pr,native:isNativeConvergencePr(pr),
    ...(integration.resolved_generated_inventory?{resolved_generated_inventory:true}:{})};
}

function closeSupersededSyncPrs(repo,lane,currentHead,policyRetirement=null) {
  const list=gh(['--method','GET','repos/'+repo+'/pulls',
    '-f','base='+lane,'-f','state=open','-f','per_page=100']);
  if(!Array.isArray(list)||list.length>=100)
    reject('unbounded active staging sync PR inventory');
  const closed=[];
  for(const pr of list) {
    if(!staleGeneratedSyncPr(pr,repo,lane,currentHead))continue;
    if(policyRetirement?.pr.number===pr.number){
      // A stale listing is not permission to close an altered or human-owned
      // PR. Re-read the exact previously authenticated source before retiring.
      const live=gh(['--method','GET','repos/'+repo+'/pulls/'+pr.number]);
      if(live.state!=='open'||live.draft||
          live.user?.login!=='nession-publisher[bot]'||
          live.head?.repo?.full_name!==repo||
          live.head?.ref!==policyRetirement.branch||
          live.head?.sha!==policyRetirement.sha||
          live.base?.ref!==lane||
          live.base?.sha!==policyRetirement.pr.base.sha||
          live.body!==policyRetirement.pr.body)
        reject('policy-retired native PR changed after source verification');
    }
    gh(['--method','PATCH','repos/'+repo+'/pulls/'+pr.number,'-f','state=closed']);
    closed.push(pr.number);
  }
  if(policyRetirement&&!closed.includes(policyRetirement.pr.number))
    reject('verified policy-revised native PR was not safely superseded');
  return closed;
}

function ensurePr(repo, owner, head, base, plan, batchIssueNumber=null, batch=null) {
  const found = existingPr(repo, owner, head, base);
  if (found) {
    if(batch&&!batchIssueNumber&&!found.body?.includes(convergencePrMarker(batch)))
      reject('existing PR is not a source-bound native convergence batch');
    // Only automation-owned PRs may have their missing source association
    // repaired. A body edit never counts as a successful E2E re-run.
    if(batchIssueNumber && !found.body?.includes('Refs #'+batchIssueNumber)) {
      if(!found.body?.startsWith('Staging Convergence automated proposal') ||
         !found.head?.ref.startsWith('chore/staging-sync-'))
        reject('untrusted preexisting integration PR cannot be relinked');
      gh(['--method','PATCH','repos/'+repo+'/pulls/'+found.number,
        '-f','body='+found.body+'\n\nRefs #'+batchIssueNumber]);
      return {action:'relinked',number:found.number,url:found.html_url};
    }
    return { action: 'reused', number: found.number, url: found.html_url };
  }
  const sync = base !== 'main';
  const title = sync
    ? 'chore(release): integrate main into ' + base + ' via checked head'
    : 'release: promote ' + head + ' to main';
  const body = [
    'Staging Convergence automated proposal (source: Release / Staging Convergence).',
    '',
    'Prepared by the trusted two-hour Staging Convergence planner.',
    '',
    '- Direction: ' + head + ' -> ' + base,
    '- Planned main SHA: ' + plan.main_sha,
    '- Planned lane SHA: ' + plan.branches.find(x => x.branch === (sync ? base : head)).sha,
    '',
    '**This PR is a proposal, not release or acceptance evidence.**',
    'Preserve merge commits; verify exact-head CI, applicable Acceptance/E2E, conflicts and deployment before merging.',
    'The controller may request a merge commit only after the independent exact-head Gates approve. It never bypasses checks, force-pushes, bumps versions or deploys Production.',
    ...(batchIssueNumber ? ['', 'Refs #'+batchIssueNumber] :
      batch ? ['', '- Historical changed paths: '+batch.changedPaths.length,
        '- Source risk: '+batch.impact.category,
        '- Selected E2E IDs: '+([...batch.newIds,...batch.regressionIds].join(', ')||'none'),
        '',convergencePrMarker(batch)] : []),
  ].join('\n');
  try {
    const created = gh(['--method', 'POST', 'repos/' + repo + '/pulls',
      '-f', 'title=' + title, '-f', 'head=' + head, '-f', 'base=' + base, '-f', 'body=' + body]);
    if (!Number.isInteger(created.number) || !created.html_url) reject('unexpected PR creation response');
    return { action: 'created', number: created.number, url: created.html_url };
  } catch (error) {
    // In case another actor created the same PR between lookup and create,
    // reconcile once without treating the duplicate as a new action.
    const after = existingPr(repo, owner, head, base);
    if (after) return { action: 'reused-race', number: after.number, url: after.html_url };
    throw error;
  }
}

// Exact-head scoped CI and immutable source qualification are the merge
// admission boundary. Full regression is a periodic Main diagnostic, not an
// implicit merge-dispatch or approval dependency (#3465).
function dispatchBatchAudit(repo,issue,inventoryExecute){
  const token=process.env.DISPATCH_GITHUB_TOKEN;
  if(!token)reject('trusted Issue Audit dispatcher token missing');
  const env={...process.env,GH_TOKEN:token};
  // A dispatch can succeed remotely while the Controller loses its reply.
  // Reconcile the immutable Issue identity against actual GitHub runs before
  // spending another model invocation; do not rely on the created flag.
  // #4186: bounded, projected inventory fetch (never the unbounded default).
  const inventory=fetchRunInventory(repo,'agent-issue-audit.yml',
    inventoryExecute ?? ((args,options)=>shell('gh',args,{env,...options})));
  const expected='Issue Audit #'+issue.number;
  const found=matchRunIdentity(inventory,
    {title:expected,repo,createdAfter:issue.created_at});
  if(found)return {status:'EXISTING_AUDIT',run_id:found.id};
  if(inventory.workflow_runs.length===100 &&
    Date.parse(inventory.workflow_runs[99].created_at)>Date.parse(issue.created_at))
    return {status:'BLOCKED_AUDIT_RUN_INVENTORY_TRUNCATED'};
  shell('gh',['api','--method','POST','repos/'+repo+
    '/actions/workflows/agent-issue-audit.yml/dispatches',
    '-f','ref=main','-f','inputs[issue_number]='+issue.number],{env});
  return {status:'AUDIT_DISPATCHED'};
}

// #4140: an Agent-authored source repair is an implementation PR, not the
// Controller's synthetic release sync. It must own a real Bug before model edits.
export function conflictRepairIssueMarker(branch,mainSha,laneSha){
  branchName(branch);
  if(!SHA.test(mainSha)||!SHA.test(laneSha))reject('invalid conflict Issue SHA pair');
  return '<!-- nession-agent-conflict-repair:v1 lane='+branch+
    ' main='+mainSha+' target='+laneSha+' -->';
}
export function conflictRepairIssueBody(branch,mainSha,laneSha){
  const marker=conflictRepairIssueMarker(branch,mainSha,laneSha);
  return [
    '## Description',
    'Real main → '+branch+' source conflict detected by the trusted Controller (#2926/#4140).',
    'Only a Draft repair PR is authorized. No protected merge or Acceptance grant.',
    '',
    '## Reproduction',
    '- Pinned main SHA: '+mainSha,
    '- Pinned target lane SHA: '+laneSha,
    '- Git merge-tree reports a conflict for exactly this source pair.',
    '',
    '## Root Cause',
    'Concurrent branches changed incompatible content; semantic root cause must be',
    'examined in the resulting Draft PR, not inferred from GitHub workflow success.',
    '',
    '## Requirements: source-pinned conflict repair',
    'The Agent may edit only ordinary conflict files, preserving both histories.',
    'A trusted Publisher independently checks the tree, parents and clean replay.',
    'No workflow, instruction, Gate or credentials files may be changed.',
    '',
    '### Success Criteria',
    '- [ ] SC-01: Real Agent edit on exact pinned Git conflict passes independent',
    '  conflict-only and one-parent clean-replay Git tree verification.',
    '- [ ] SC-02: Independently authorized Publisher publishes source-pinned Draft PR',
    '  and verifies exact HEAD/tree/parent with no protected source mutation.',
    '- [ ] SC-03: After reviewed protected repair merge and exact-head CI/Acceptance,',
    '  original Convergence Controller rechecks the updated source refs.',
    '',
    '## Acceptance Plan',
    '```yaml',
    'acceptance:',
    '  SC-01:',
    '    when: pr',
    '    method: agent',
    '  SC-02:',
    '    when: pr',
    '    method: agent',
    '  SC-03:',
    '    when: merged',
    '    branch: staging',
    '    method: agent',
    '```',
    '',
    '## Acceptance Report',
    '| Criterion | Result | Evidence |',
    '|---|---|---|',
    '| SC-01 | Pending | exact Agent Run/Attempt and independent Git tree |',
    '| SC-02 | Pending | Publisher App/PR and Git readback |',
    '| SC-03 | Pending | reviewed merge, Quality/Case/E2E and Controller follow-up |',
    '',
    '## Product alignment',
    '- [x] Follows VISION.md continuous AI workspace goal.',
    '- [x] Preserves PRINCIPLE.md progressive review and one Controller owner.',
    '',
    '## E2E Verification',
    '### New',
    '- none: Git/CI-only; native Git and GitHub receipts are primary evidence',
    '### Regression',
    '- none: source-aligned PR Quality/Case/selected E2E own regression proof',
    '',
    '## E2E Report',
    '| ID | Type | Result | Evidence |',
    '|---|---|---|---|',
    '',
    '### Knowledge Impact',
    '- Decision: Read',
    '- Related knowledge: #2926 Staging Convergence; #4140 Agent conflict integration.',
    '- Reason: transient source conflict, no new architecture.',
    '- Owner and timing: CI/Convergence owner after protected repair merge.',
    '- Evidence: exact Run/Artifact/PR/Acceptance provenance.',
    '',
    '## Prototype',
    '- Not needed: Draft PR is the review surface, no new UI.',
    '',
    '**Status:** Approved for Draft-only Agent assistance, not protected merge.',
    marker,'',
  ].join('\n');
}
function ensureConflictRepairIssue(repo,plan,lane){
  const marker=conflictRepairIssueMarker(lane.branch,plan.main_sha,lane.sha);
  const title='Bug: Agent Convergence repair '+lane.branch+' '+
    plan.main_sha.slice(0,12)+' '+lane.sha.slice(0,12);
  // One outstanding Agent repair per lane. Main may advance repeatedly
  // while the prior scoped Draft awaits review; do not create new Issues or
  // invoke a model for every Main push. All matching refs remain immutable.
  const prefix='Bug: Agent Convergence repair '+lane.branch+' ';
  const query='repo:'+repo+' is:issue is:open in:title "'+prefix.trim()+'"';
  const found=ghIssueWrite(['--method','GET','search/issues?q='+
    encodeURIComponent(query)+'&per_page=50']);
  if(!Array.isArray(found.items)||found.total_count>=50)
    reject('incomplete conflict Bug discovery; no duplicate Issue is safe');
  const active=found.items.filter(x=>x.state==='open'&&
    x.title?.startsWith(prefix)&&!x.pull_request);
  if(active.some(x=>!x.body?.includes(
      '<!-- nession-agent-conflict-repair:v1 lane='+lane.branch+' ')||
      !x.labels?.some(y=>y.name==='bug')))
    reject('foreign or malformed open conflict Bug; cannot skip review');
  const matched=active.filter(x=>x.title===title);
  if(matched.length>1)reject('duplicate source-pinned conflict Bug');
  // Existing older pair blocks a newer Agent attempt until the previous
  // repair is accepted/closed or explicitly superseded by its owner.
  const older=active.filter(x=>x.title!==title);
  if(older.length)return {blocked_by:older.map(x=>x.number),action:'awaiting_previous_repair'};
  if(matched.length){
    const item=matched[0];
    if(item.state!=='open'||!item.body?.includes(marker)||
      !item.labels?.some(x=>x.name==='bug')||
      !item.labels?.some(x=>x.name==='status:in-progress'))
      reject('previous conflict Bug is closed or lacks provenance/ownership');
    return {number:item.number,action:'reused'};
  }
  const body=conflictRepairIssueBody(lane.branch,plan.main_sha,lane.sha);
  const created=ghIssueWrite(['--method','POST','repos/'+repo+'/issues',
    '-f','title='+title,'-f','body='+body,
    '-f','labels[]=bug','-f','labels[]=ci',
    '-f','labels[]=verification:integration','-f','labels[]=status:in-progress']);
  if(!Number.isSafeInteger(created.number)||created.number<1||
    created.title!==title||created.body!==body||created.state!=='open')
    reject('new source-bound conflict Issue write could not be authenticated');
  return {number:created.number,action:'created'};
}

function dispatchConflictReview(repo, receipt, action, plan, lane,
  inventoryExecute, dispatchExecute) {
  const token = process.env.DISPATCH_GITHUB_TOKEN;
  if (!token) reject('the trusted Controller Actions dispatcher token is missing');
  const env = { ...process.env, GH_TOKEN: token };
  const send = dispatchExecute ?? ((args) =>
    shell('gh', ['api', ...args], { env, maxBuffer: RUN_INVENTORY_MAX_BUFFER }));
  function api(args) {
    return send(args);
  }
  const workflow = 'agent-staging-convergence-review.yml';
  // Exact SHA pair is embedded in the trusted Agent Run display title. This
  // keeps a repeatedly discovered conflict from spending tokens every tick.
  // #4186: bounded, projected inventory fetch (never the unbounded default).
  // #4802: scope the inventory to the planned main source SHA so unrelated
  // historical dispatches cannot block a new pair; the bound applies to the
  // scoped set and an unsupported/ignored filter still fails closed.
  const previous = fetchRunInventory(repo, workflow,
    inventoryExecute ?? ((args, options) => shell('gh', args, { env, ...options })),
    plan.main_sha);
  if (previous.total_count > 100) {
    return { status: 'BLOCKED_UNBOUNDED_REVIEW_INVENTORY',
      inventory_scope: plan.main_sha, inventory_total: previous.total_count };
  }
  const productionRequested=action==='sync-main-to-lane'&&
    process.env.NESSION_CONVERGENCE_AGENT_REPAIR_ENABLED==='true';
  let repairPaths=null,repairSkip=null;
  if(productionRequested){
    // Inspect actual stage-1/2/3 conflicts, not the *entire* branch diff.
    // A clean workflow file addition needs the separately authorized
    // Convergence integration writer later, not a workflow-writing repair.
    try{
      const content=shell('node',[path.join(ROOT,'scripts',
        'merge-conflict-resolution-probe.mjs'),'inspect',
        ROOT,lane.sha,plan.main_sha],{env:{
          ...process.env,
          GIT_AUTHOR_NAME:'Nession Conflict Inspection',
          GIT_AUTHOR_EMAIL:'nession-conflict-inspect@users.noreply.github.com',
          GIT_COMMITTER_NAME:'Nession Conflict Inspection',
          GIT_COMMITTER_EMAIL:'nession-conflict-inspect@users.noreply.github.com',
        }});
      const proof=JSON.parse(content);
      if(proof.eligible!==true||proof.target_sha!==lane.sha||
         proof.source_sha!==plan.main_sha||
         !Array.isArray(proof.conflict_paths)||!proof.conflict_paths.length)
        reject('untrusted conflict path inspection result');
      repairPaths=proof.conflict_paths;
    }catch(error){
      // Unsupported, dangerous, mixed or unverifiable conflict file(s)
      // still get read-only diagnosis, never a writable Coding Agent task.
      repairSkip='UNSUPPORTED_OR_UNVERIFIED_CONFLICT_PATHS';
    }
  }
  let repairIssue=repairPaths?ensureConflictRepairIssue(repo,plan,lane):null;
  if(repairIssue?.blocked_by){
    repairSkip='EXISTING_LANE_REPAIR_AWAITING_REVIEW';
    repairPaths=null;
  }
  const production=Boolean(repairPaths&&repairIssue?.number);
  const identity=(production?'Convergence repair ':'Convergence conflict ')+
    lane.branch+' '+plan.main_sha+' '+lane.sha;
  const recorded=matchRunIdentity(previous,{title:identity,repo});
  if(recorded)return {status:production?'EXISTING_REPAIR':'EXISTING_ANALYSIS',
    run_id:recorded.id,
    ...(repairSkip?{repair_skipped:repairSkip}:{})};
  api(['--method', 'POST', 'repos/' + repo + '/actions/workflows/' + workflow + '/dispatches',
    '-f', 'ref=main',
    '-f', 'inputs[repair_issue_number]=' + (repairIssue?.number??''),
    '-f', 'inputs[pr_number]=' + receipt.number,
    '-f', 'inputs[branch]=' + lane.branch,
    '-f', 'inputs[main_sha]=' + plan.main_sha,
    '-f', 'inputs[lane_sha]=' + lane.sha,
    '-f', 'inputs[direction]=' + action]);
  return {status:production?'REPAIR_DISPATCHED':'ANALYSIS_DISPATCHED',
    ...(repairIssue?{repair_issue_number:repairIssue.number,
      repair_issue_action:repairIssue.action,conflict_paths:repairPaths}:{}),
    ...(repairSkip?{repair_skipped:repairSkip}:{}),
    ...(repairIssue?.blocked_by?{previous_repair_issues:repairIssue.blocked_by}:{}),
  };
}

// One-time transition: preserve already-approved legacy batches but retire
// unapproved Issue-backed PRs so the lane cannot remain stuck forever behind
// the old Issue approval model. No approved source SHA is silently abandoned.
export function shouldMigrateLegacy(pinned,approval){
  return Boolean(pinned&&!pinned.native&&!approval?.approved);
}

function reconcile(plan) {
  validatePlan(plan);
  const repo = process.env.GITHUB_REPOSITORY || '';
  if (!/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(repo)) reject('invalid GitHub repository identity');
  const owner = repo.split('/')[0];
  // Revalidate every remote head before any writes. A stale plan is a no-op,
  // not a green release signal and not a reason to force-rewrite a branch.
  if (gitRemoteHead('main') !== plan.main_sha ||
      plan.branches.some(x => gitRemoteHead(x.branch) !== x.sha)) {
    reject('branch head changed since plan; rerun on fresh refs (no PR writes)');
  }
  const results = [];
  for (const lane of plan.branches) {
    for (const action of lane.actions) {
      const sync=action==='sync-main-to-lane';
      let pinned=sync?pendingSyncIntegration(repo,lane,plan.main_sha):null;
      let legacyRetirement=null,policyRetirement=null;
      if(sync&&pinned?.native&&revisedNativeConvergenceRisk(
        pinned.pr,ROOT,lane.sha,plan.main_sha)){
        policyRetirement=pinned;
        pinned=null; // retire old digest; integrate current trusted Main anew
      }
      if(sync&&pinned&&!pinned.native){
        const oldBatch=planBatch({branch:lane.branch,main_sha:pinned.main_sha,
          lane_sha:lane.sha,integration_head:pinned.sha});
        const oldIssue=findBatchIssue(oldBatch);
        const oldApproval=oldIssue?issueApproval(oldBatch,oldIssue.number):null;
        if(shouldMigrateLegacy(pinned,oldApproval)){
          legacyRetirement={pinned,batch:oldBatch,issue:oldIssue};
          pinned=null; // use the latest Main, mint one native PR instead
        }
      }
      const syncMainSha=pinned?.main_sha||plan.main_sha;
      const integration=sync?(pinned||ensureIntegrationBranch(repo,
        {...plan,main_sha:syncMainSha},lane)):null;
      if(sync&&integration.blocked_workflow_writer) {
        results.push({branch:lane.branch,direction:action,
          outcome:'BLOCKED',reason:'WORKFLOW_FILE_WRITER_NOT_CONFIGURED',
          main_sha:syncMainSha,lane_sha:lane.sha,
          workflow_files:integration.workflow_files});
        continue;
      }
      // On an actual merge-tree conflict, the direct-source PR exists only as
      // an authenticated, SHA-bound read-only Agent analysis surface; it is not
      // qualified for merge under the protected staging rules.
      if(sync&&integration.conflict) {
        const probe=ensurePr(repo,owner,'main',lane.branch,plan);
        const result={branch:lane.branch,direction:action,...probe,
          outcome:'BLOCKED',reason:'MERGE_CONFLICT'};
        if(probe.action!=='created')
          result.agent_analysis=dispatchConflictReview(repo,probe,action,plan,lane);
        results.push(result);
        continue;
      }
      let batch=null,batchIssueNumber=null;
      const legacy=sync&&pinned&&!pinned.native;
      if(sync){
        // Always verify the same exact historical test obligations. New
        // integrations keep this digest on their PR and never mint an Issue.
        fetchForComparison(integration.branch);
        batch=planBatch({branch:lane.branch,main_sha:syncMainSha,
          lane_sha:lane.sha,integration_head:integration.sha});
        if(legacy){
          // Transitional, already-open Issue-backed PRs remain valid until
          // merged or superseded. NEVER create a new legacy batch Issue.
          const existing=findBatchIssue(batch);
          if(!existing)reject('legacy integration PR has no existing source Issue');
          batchIssueNumber=existing.number;
          const approval=issueApproval(batch,batchIssueNumber);
          if(!approval.approved){
            const audit=dispatchBatchAudit(repo,existing);
            if(audit.status==='BLOCKED_AUDIT_RUN_INVENTORY_TRUNCATED')
              reject('legacy Issue Audit inventory truncated');
          }
        }
      }
      const head=sync?integration.branch:lane.branch;
      const base=sync?lane.branch:'main';
      // Re-read the exact owner comment before retiring any still-open
      // historical batch. An approval arriving during planning wins; abort
      // and allow the next run to consume its immutable legacy PR.
      if(legacyRetirement?.issue){
        const approved=issueApproval(legacyRetirement.batch,
          legacyRetirement.issue.number);
        if(approved.approved)reject('legacy approval raced migration; rerun');
      }
      const superseded=sync?closeSupersededSyncPrs(
        repo,base,head,policyRetirement):[];
      if(legacyRetirement&&legacyRetirement.pinned.branch===head){
        const old=gh(['--method','GET','repos/'+repo+'/pulls/'+
          legacyRetirement.pinned.pr.number]);
        if(old.state==='open'){
          if(old.head?.sha!==legacyRetirement.pinned.sha)
            reject('legacy head changed during native migration');
          gh(['--method','PATCH','repos/'+repo+'/pulls/'+old.number,
            '-f','state=closed']);
          superseded.push(old.number);
        }
      }
      const receipt=ensurePr(repo,owner,head,base,plan,batchIssueNumber,batch);
      if(legacyRetirement?.issue&&superseded.includes(
        legacyRetirement.pinned.pr.number)){
        for(const request of legacyIssueArchiveRequests(repo,
          legacyRetirement.issue.number,receipt.number,integration.sha))
          ghIssueWrite(request);
      }
      const record={branch:lane.branch,direction:action,...receipt,
        ...(sync?{integration_head:integration.sha,
          batch_digest:convergenceBatchDigest(batch),
          approval_source:legacy?'legacy_issue':'native_pr',
          ...(integration.resolved_generated_inventory?{resolved_generated_inventory:true}:{}),
          ...(legacy?{issue_number:batchIssueNumber}:{}),
          superseded_prs:superseded,
          ...(legacyRetirement?.issue?{retired_legacy_issue:legacyRetirement.issue.number}:{})}: {})};
      // A new PR needs GitHub to calculate mergeability and deliver checks.
      // Qualification and merge are considered only on a subsequent run.
      if (receipt.action === 'created'||receipt.action === 'relinked') {
        record.outcome = 'AWAITING_EXACT_HEAD_CHECKS';
        results.push(record);
        continue;
      }
      // Use GitHub native Auto-merge when its canonical qualification status is
      // required by the target branch. Do not impose unrelated constituent
      // checks or strict-base policy. Legacy qualified merges remain the
      // off-by-default path until this native admission is activated.
      const expectedHead=sync?integration.sha:lane.sha;
      const nativeAuto=process.env.NESSION_CONVERGENCE_NATIVE_AUTO_MERGE==='true';
      if(nativeAuto){
        const auto=armNativeAutoMerge({repo,prNumber:receipt.number,
          base,headSha:expectedHead});
        if(!auto.armed){
          record.outcome='BLOCKED';
          record.reason=auto.reason;
          results.push(record);
          continue;
        }
        record.auto_merge='armed';
      }
      if(sync){
        let approval;
        if(legacy)approval=issueApproval(batch,batchIssueNumber);
        else{
          const sourcePr=gh(['--method','GET','repos/'+repo+'/pulls/'+receipt.number]);
          if(sourcePr.head?.sha!==integration.sha||
             !sourcePr.body?.includes(convergencePrMarker(batch)))
            reject('native sync PR source/digest mismatch before approval');
          approval=convergenceApproval(batch);
        }
        if(!approval.approved){
          record.outcome='BLOCKED';
          record.reason=approval.reason;
          if(nativeAuto)publishQualificationStatus(repo,expectedHead,'failure',
            'Native sync approval denied: '+approval.reason);
          if(legacy)record.issue_approval_command=approval.approval_command;
          else{
            if(approval.full_run_id)record.full_run_id=approval.full_run_id;
            if(approval.full_run_url)record.full_run_url=approval.full_run_url;
            if(approval.full_run_title)record.full_run_title=approval.full_run_title;
          }
          results.push(record);
          continue;
        }
      }
      // Native admission has already authenticated the Publisher, exact HEAD
      // and GitHub-required Qualification before permitting its own pending
      // status to be the sole mergeability "blocked" dependency (#3689).
      // Legacy direct-merge must retain its original strict clean/unstable rule.
      const decision = qualify({action,prNumber:receipt.number,
        mainSha:syncMainSha,laneSha:lane.sha,branch:lane.branch,
        syncRef:integration?.branch,syncHeadSha:integration?.sha,
        deployment_workflows:lane.deployment_workflows,nativeAuto});
      if (!decision.ready) {
        record.outcome = 'BLOCKED';
        record.reason = decision.reason;
        if(nativeAuto)publishQualificationStatus(repo,expectedHead,'failure',
          'Convergence qualification denied: '+decision.reason);
        if (decision.reason === 'MERGE_CONFLICT') {
          record.agent_analysis = dispatchConflictReview(repo, receipt, action, plan, lane);
        }
        results.push(record);
        continue;
      }
      // Revalidate both remote heads before publishing qualification or
      // performing a legacy merge. GitHub native Auto-merge becomes the sole
      // merge owner once NESSION_CONVERGENCE_NATIVE_AUTO_MERGE=true.
      const liveMain=gitRemoteHead('main');
      let pinnedAncestor=false;
      if(sync){
        try{shell('git',['merge-base','--is-ancestor',syncMainSha,liveMain]);
          pinnedAncestor=true;
        }catch(error){if(error.status!==1)throw error;}
      }
      if (gitRemoteHead(lane.branch)!==lane.sha ||
          (sync&&!pinnedAncestor)||(!sync&&liveMain!==plan.main_sha)) {
        reject('stale or divergent sources before qualification: '+lane.branch);
      }
      // A promotion may not rely on identity evidence read before the PR
      // checks/merge window. Re-read the newest receipt and current GitOps
      // target immediately before publishing required qualification or
      // merging; a superseded receipt or changed target is never a stale Pass.
      if(!sync){
        const identityRecheck=assertPromotionIdentityCurrent({laneSha:lane.sha,
          environmentId:lane.branch,expected:decision.identity});
        if(!identityRecheck.ok){
          record.outcome='BLOCKED';
          record.reason=identityRecheck.reason;
          if(nativeAuto)publishQualificationStatus(repo,expectedHead,'failure',
            'Convergence qualification denied: '+identityRecheck.reason);
          results.push(record);
          continue;
        }
        record.identity=identityRecheck.evidence;
      }
      if(nativeAuto){
        if(!isQualificationRequired(repo,base))
          reject('GitHub required qualification removed before status success');
        publishQualificationStatus(repo,expectedHead,'success',
          'Exact-head CI, source/Issue acceptance and '+
          (record.identity?record.identity.execution_id+' ':'')+
          'four-role deployment identity qualified');
        record.outcome='AUTO_MERGE_QUALIFIED';
        record.required_context=QUALIFICATION_CONTEXT;
      }else{
        const merge=gh(['--method','PUT','repos/'+repo+'/pulls/'+receipt.number+'/merge',
          '-f','merge_method=merge','-f','sha='+expectedHead]);
        if(merge.merged!==true||!SHA.test(merge.sha))
          reject('GitHub declined an independently qualified legacy merge: '+receipt.number);
        record.outcome='MERGED';
        record.merge_sha=merge.sha;
      }
      results.push(record);
      // Main's branch head changes after successful merge. A fresh pass
      // replans the other lane using the new authenticated Main.
      if(action==='promote-lane-to-main')return results;
    }
  }
  return results;
}

// Real-git fixtures for the composed-inventory resolution. The fixture
// generator is intentionally tiny: the controller contract is behavioral (run
// the Main-pinned generator blob against the exact composed tree), not tied to
// the production catalog's scan patterns.
function convergenceFixtureEnv() {
  const env = { ...process.env };
  for (const key of Object.keys(env)) if (key.startsWith('GIT_')) delete env[key];
  return env;
}
function fixtureGit(repo, args) {
  return execFileSync('git', ['-C', repo, ...args], { encoding: 'utf8',
    env: convergenceFixtureEnv(), stdio: ['ignore', 'pipe', 'pipe'] }).trim();
}
function fixtureGenerator({ unresolved = 0, prepend = '' } = {}) {
  return [
    "import fs from 'node:fs';",
    "import path from 'node:path';",
    "import {fileURLToPath} from 'node:url';",
    "const root=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'..');",
    prepend,
    "const entries=fs.readdirSync(path.join(root,'inputs')).sort().map(n=>'inputs/'+n);",
    "const body={schema_version:1,generated_by:'scripts/test-runtime-inventory.mjs',issue:4597,",
    "summary:{crates:0,entries:entries.length,references:0,unresolved:" + unresolved + "},",
    "crates:[],entries,references:[]};",
    "fs.mkdirSync(path.join(root,'docs/engineering'),{recursive:true});",
    "fs.writeFileSync(path.join(root,'docs/engineering/test-runtime-inventory.json'),",
    "  JSON.stringify(body,null,2)+'\\n');",
    '',
  ].join('\n');
}
function fixtureGenerate(repo) {
  execFileSync(process.execPath, [path.join(repo, 'scripts/test-runtime-inventory.mjs')],
    { cwd: repo, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...convergenceFixtureEnv(), HOME: repo, TMPDIR: repo } });
}
function fixtureCommit(repo, message) {
  fixtureGit(repo, ['add', '-A']);
  fixtureGit(repo, ['-c', 'user.name=fixture',
    '-c', 'user.email=fixture@example.invalid', 'commit', '-q', '-m', message]);
  return fixtureGit(repo, ['rev-parse', 'HEAD']);
}
function composedInventoryFixture() {
  const repo = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-convergence-compose-'));
  fixtureGit(repo, ['init', '-q', '-b', 'main']);
  fixtureGit(repo, ['config', 'user.name', 'fixture']);
  fixtureGit(repo, ['config', 'user.email', 'fixture@example.invalid']);
  fs.mkdirSync(path.join(repo, 'scripts'));
  fs.mkdirSync(path.join(repo, 'inputs'));
  fs.writeFileSync(path.join(repo, 'scripts/test-runtime-inventory.mjs'), fixtureGenerator());
  fs.writeFileSync(path.join(repo, 'inputs/base.txt'), 'base\n');
  fs.writeFileSync(path.join(repo, 'AGENTS.md'), 'fixture instructions\n');
  fs.symlinkSync('AGENTS.md', path.join(repo, 'CLAUDE.md'));
  fixtureGenerate(repo);
  const base = fixtureCommit(repo, 'base catalog');
  fixtureGit(repo, ['checkout', '-q', '-b', 'lane']);
  fs.writeFileSync(path.join(repo, 'inputs/lane.txt'), 'lane\n');
  fixtureGenerate(repo);
  const lane = fixtureCommit(repo, 'lane catalog');
  fixtureGit(repo, ['checkout', '-q', 'main']);
  fs.writeFileSync(path.join(repo, 'inputs/main.txt'), 'main\n');
  fixtureGenerate(repo);
  const main = fixtureCommit(repo, 'main catalog');
  return { repo, base, lane, main };
}

function selfTest() {
  const sourceMarker=conflictRepairIssueMarker('staging','a'.repeat(40),'b'.repeat(40));
  assert.match(sourceMarker,/nession-agent-conflict-repair:v1/);
  const repairBody=conflictRepairIssueBody('staging','a'.repeat(40),'b'.repeat(40));
  assert.ok(repairBody.includes(sourceMarker)&&repairBody.includes('## Acceptance Plan'));
  assert.throws(()=>conflictRepairIssueMarker('../evil','a'.repeat(40),'b'.repeat(40)));
  // A YAML comment indented *inside* an `if: >-` block scalar is not a
  // comment: GitHub parses it as part of the job expression and rejects the
  // entire workflow before any job is created (#2953, run 42569835883).
  const workflow = fs.readFileSync(
    path.join(WORKFLOWS, 'release-staging-convergence.yml'), 'utf8');
  const convergeJob = /^  converge:\n([\s\S]*?)(?=^  [a-z][a-z0-9_]*:\s*$|(?![\s\S]))/m.exec(workflow)?.[1];
  assert.ok(convergeJob, 'missing named Convergence controller job');
  const jobIf = /^    if: >-\n((?:^ {6,}[^\n]*\n)+)/m.exec(convergeJob);
  assert.ok(jobIf, 'staging convergence must retain the guarded job expression');
  assert.doesNotMatch(jobIf[1], /^\s*#/m,
    'YAML comment is embedded in GitHub job-if folded expression');
  // #3465: Full Regression is deliberately independent from convergence.
  // A Full success or failure must not wake, veto or authorize this controller.
  assert.doesNotMatch(workflow,
    /workflows: \[[^\n]*E2E \/ Full Regression/);
  assert.doesNotMatch(jobIf[1],
    /e2e-full-regression\.yml|Convergence Full/);
  assert.match(jobIf[1],
    /github\.event\.workflow_run\.conclusion == 'success'/);
  assert.match(jobIf[1],
    /github\.event\.workflow_run\.head_repository\.full_name == github\.repository/);
  // #3211: an authenticated completion for the native Staging -> Main PR
  // must wake the same trusted controller (not require owner/schedule).
  assert.match(jobIf[1],/github\.event\.workflow_run\.head_branch == 'staging'/);
  assert.match(jobIf[1],/github\.event\.workflow_run\.pull_requests\[0\]\.head\.ref == 'staging'/);
  assert.match(jobIf[1],/github\.event\.workflow_run\.pull_requests\[0\]\.base\.ref == 'main'/);
  assert.match(jobIf[1],/github\.event\.workflow_run\.event == 'pull_request'/);
  // A real Main run must expose immutable source-run identity/attempt/SHA;
  // nearby timestamps or a green workflow cannot substitute for this receipt.
  const receiptStep=workflow.match(/- name: Record authenticated workflow wake receipt[\s\S]*?(?=\n      - name: Verify trusted main)/)?.[0];
  assert.ok(receiptStep, 'source wake receipt must remain in the trusted job');
  assert.match(receiptStep, /if: github\.event_name == 'workflow_run'/);
  for (const field of ['source_run_id', 'source_attempt', 'source_event',
    'source_path', 'source_repository', 'source_head_repository',
    'source_sha', 'source_branch', 'source_conclusion']) {
    assert.ok(receiptStep.includes(field+': .workflow_run.'),
      'missing authenticated wake field: '+field);
  }
  assert.match(receiptStep, /\$GITHUB_EVENT_PATH/);
  assert.match(receiptStep, /CONVERGENCE_WAKE_V1/);
  assert.match(receiptStep, /source_name: \.workflow_run\.name/);
  assert.match(receiptStep, /controller_run: \(\$controller_run \| tonumber\)/);
  // #3689: protected qualification must not strand ordinary main/staging PRs.
  // The native status is required branch-wide; the trusted classifier
  // publishes NOT_APPLICABLE success for nonnative PR identities.
  if(workflow.includes('  classify_pr:')){
    assert.match(workflow,/pull_request_target:[\s\S]*?branches: \[main, staging\]/);
    assert.match(workflow,/classify_pr:[\s\S]*?statuses: write/);
    assert.match(workflow,/node scripts\/staging-convergence-automerge\.mjs classify/);
    assert.match(jobIf[1],/needs\.classify_pr\.result == 'success'/);
    assert.match(jobIf[1],/always\(\)/);
  }
  // #3247: prove the actual workflow job-if accepts the authenticated
  // post-deployment completion, not merely a copied JS approximation.
  assert.match(workflow,
    /workflows: \[[^\n]*'Deploy \/ Staging GHCR'[^\n]*\]/);
  const releaseWake = {
    event: 'push',
    name: 'Deploy / Staging GHCR',
    path: '.github/workflows/deploy-staging-ghcr.yml',
    head_branch: 'staging',
    conclusion: 'success',
    repository: {full_name: 'BestNathan/nession'},
    head_repository: {full_name: 'BestNathan/nession'},
    pull_requests: [],
  };
  const acceptsWake = (source, root={}) => vm.runInNewContext(
    jobIf[1], {
      github: {
        repository: 'BestNathan/nession', repository_owner: 'BestNathan',
        ref: 'refs/heads/main', event_name: 'workflow_run',
        event: {workflow_run: source}, ...root,
      },
      startsWith: (value, prefix) =>
        typeof value === 'string' && value.startsWith(prefix),
      always: () => true,
      needs: {'classify_pr': {result: 'success'}},
    }, {timeout: 1000});
  assert.equal(acceptsWake(releaseWake), true,
    'successful verified GHCR GitOps push must re-wake convergence');
  assert.equal(acceptsWake({...releaseWake, event: 'workflow_dispatch'}), true,
    'independently retried verified GHCR GitOps deployment must also wake convergence');
  // #4798: Identity/Ingest completion is a hint that wakes the same controller.
  // Success, failure and cancellation are all accepted so a late receipt can
  // qualify and a newer adverse observation can revoke stale qualification;
  // the controller independently re-reads the store and current GitOps target.
  const identityWake = {
    event: 'workflow_run',
    name: 'Deploy / Identity',
    path: '.github/workflows/deploy-identity.yml',
    head_branch: 'main',
    conclusion: 'success',
    repository: {full_name: 'BestNathan/nession'},
    head_repository: {full_name: 'BestNathan/nession'},
    pull_requests: [],
  };
  assert.equal(acceptsWake(identityWake), true,
    'trusted Identity completion must wake convergence');
  assert.equal(acceptsWake({...identityWake, conclusion: 'failure'}), true,
    'a failed Identity observation must wake revocation');
  assert.equal(acceptsWake({...identityWake, name: 'Deploy / Identity Ingest',
    path: '.github/workflows/deploy-identity-ingest.yml'}), true,
    'verified deployment identity ingest must wake convergence');
  assert.equal(acceptsWake({...identityWake, name: 'Deploy / Identity (staging)'}), true,
    'run-name identity completion must wake convergence');
  assert.equal(acceptsWake({...identityWake, name: 'Deploy / Identity (staging-01)'}), true);
  assert.equal(acceptsWake({...identityWake, head_branch: 'staging'}), false,
    'unanchored Identity wake must be refused');
  assert.equal(acceptsWake({...identityWake, path: '.github/workflows/other.yml'}), false);
  assert.equal(acceptsWake({...identityWake, name: 'Deploy / Identity (forged)'}), false);
  assert.equal(acceptsWake({...identityWake, name: 'Deploy / Identity (production)'}), false);
  assert.match(workflow,
    /workflows: \[[^\n]*'Deploy \/ Identity'[^\n]*'Deploy \/ Identity Ingest'/);
  assert.match(workflow, /node scripts\/deployment-promotion-identity\.mjs self-test/);
  assert.match(workflow, /\.identity\.execution_id/,
    'convergence summary must record the authenticated receipt identity');
  assert.match(workflow, /Read-only deployment identity readback for deploy-eligible lanes/);
  assert.match(workflow, /identity-readback/);
  assert.match(workflow, /DEPLOYMENT_IDENTITY_READBACK_V1/);
  const readinessSource = fs.readFileSync(
    new URL('./staging-convergence-readiness.mjs', import.meta.url), 'utf8');
  assert.match(readinessSource, /promotionIdentityReadback/);
  const convergenceSource = fs.readFileSync(new URL(import.meta.url), 'utf8');
  assert.match(convergenceSource, /assertPromotionIdentityCurrent/,
    'promotion must re-read current identity before publishing qualification');
  assert.match(convergenceSource, /record\.identity=identityRecheck\.evidence/);
  const refusedWake = [
    {event: 'schedule'},
    {name: 'Deploy / Staging GHCR (forged)'},
    {path: '.github/workflows/foreign.yml'},
    {head_branch: 'main'},
    {head_branch: 'integration/staging'},
    {conclusion: 'skipped'},
    {head_repository: {full_name: 'attacker/fork'}},
    {repository: {full_name: 'attacker/fork'}},
  ];
  for (const mutation of refusedWake) {
    assert.equal(acceptsWake({...releaseWake, ...mutation}), false,
      'untrusted Staging release wake must not start convergence: '+
        JSON.stringify(mutation));
  }
  // #3689: failure/cancellation wakes revoke a previously green exact-HEAD
  // qualification after source evidence changes. The source filter remains.
  const revocationWakeEnabled=jobIf[1].includes("conclusion == 'failure'");
  assert.equal(acceptsWake({...releaseWake,conclusion:'failure'}),
    revocationWakeEnabled, 'failure wake migration must be deliberate');
  assert.equal(acceptsWake({...releaseWake,conclusion:'cancelled'}),
    revocationWakeEnabled, 'cancellation must invalidate stale readiness');
  assert.equal(acceptsWake(releaseWake, {ref:'refs/heads/staging'}), false,
    'only protected main may run the release controller');
  assert.equal(acceptsWake(releaseWake, {repository:'attacker/fork'}), false,
    'the wake must not execute in an unrelated repository');
  const deploy = [
    'name: Deploy / Staging GHCR', 'on:', '  push:',
    "    branches: ['staging']", '  workflow_dispatch:',
    'jobs:', '  deploy-staging-gitops:', '    steps:',
    '      - run: ./scripts/gitops-commit.sh staging abc1234',
  ].join('\n');
  assert.deepEqual(pushBranches(deploy), ['staging']);
  assert.deepEqual(pushBranches(deploy.replace("['staging']", "\n      - staging\n      - integration/staging")),
    ['staging', 'integration/staging']);
  assert.deepEqual(discoverDeployBranches([
    { file: 'deploy-staging-ghcr.yml', content: deploy },
    { file: 'deploy-manual.yml', content: 'on:\n  workflow_dispatch:\njobs:\n  deploy-staging-gitops:\n    steps:\n      - run: ./scripts/gitops-commit.sh staging deadbeef' },
    { file: 'test.yml', content: deploy.replace('gitops-commit.sh staging', 'gitops-commit.sh production') },
  ]), [{ branch: 'staging', deployment_workflows: ['deploy-staging-ghcr.yml'] }]);
  assert.deepEqual(discoverDeployBranches([
    { file: 'deploy-staging-ghcr.yml', content: deploy },
    { file: 'deploy-staging-01.yml', content: deploy
      .replace("['staging']", "['staging-01']")
      .replace('deploy-staging-gitops:', 'deploy-staging-01:')
      .replace('gitops-commit.sh staging ', 'gitops-commit.sh staging-01 ') },
  ]).map(x => x.branch), ['staging', 'staging-01']);
  assert.throws(() => pushBranches(deploy.replace("['staging']", "['staging*']")), /unsupported/);
  assert.throws(() => pushBranches(deploy.replace("['staging']", "['!main']")), /unsupported/);
  assert.throws(() => pushBranches(deploy.replace("['staging']", "['main']")), /unsupported/);
  assert.throws(() => pushBranches(deploy.replace("['staging']", "${{ vars.STAGING_BRANCHES }}")), /unsupported/);
  // #4059: independent positive/negative workflow-authority fixtures.
  assert.equal(workflowFileWriteRequired([]), false);
  assert.equal(workflowFileWriteRequired(['scripts/ci/quality-scope.mjs']), false);
  assert.equal(workflowFileWriteRequired(['.github/workflows-extra.yml']), false);
  assert.equal(workflowFileWriteRequired(['.github/workflows/release-staging.yml']), true);
  assert.deepEqual(workflowPushAuthorization(['src/app.ts'], false),
    {needsWorkflowWriter:false,allowed:true});
  assert.deepEqual(workflowPushAuthorization(['.github/workflows/deploy.yml'], false),
    {needsWorkflowWriter:true,allowed:false});
  assert.deepEqual(workflowPushAuthorization(['.github/workflows/deploy.yml'], true),
    {needsWorkflowWriter:true,allowed:true});
  assert.equal(workflowFileWriteRequired(['docs/README.md',
    '.github/workflows/acceptance-cases.yaml']), true);
  assert.throws(()=>workflowFileWriteRequired(['valid', '\0']),
    /invalid workflow source path inventory/);
  assert.throws(()=>workflowFileWriteRequired('not-an-array'),
    /invalid workflow source path inventory/);
  assert.deepEqual(deriveActions(0, 0), []);
  assert.deepEqual(deriveActions(4, 0), ['promote-lane-to-main']);
  assert.deepEqual(deriveActions(0, 5), ['sync-main-to-lane']);
  assert.deepEqual(deriveActions(3, 7), ['sync-main-to-lane']);
  const aa='a'.repeat(40),bb='b'.repeat(40);
  assert.equal(integrationBranchName('staging',aa,bb),
    'chore/staging-sync-staging-aaaaaaaaaaaa-bbbbbbbbbbbb');
  assert.equal(integrationBranchName('staging-01',aa,bb),
    'chore/staging-sync-staging-01-aaaaaaaaaaaa-bbbbbbbbbbbb');
  assert.throws(()=>integrationBranchName('bad..ref',aa,bb),/unsupported/);
  const sample={state:'open',user:{login:'nession-publisher[bot]'},
    base:{ref:'staging'},head:{
    ref:'chore/staging-sync-staging-aaaaaaaaaaaa-bbbbbbbbbbbb',
    repo:{full_name:'BestNathan/nession'}},
    body:'Staging Convergence automated proposal (source: Release / Staging Convergence).'};
  assert.equal(staleGeneratedSyncPr(sample,'BestNathan/nession','staging',
    'chore/staging-sync-staging-cccccccccccc-dddddddddddd'),true);
  assert.equal(staleGeneratedSyncPr(sample,'BestNathan/nession','staging',sample.head.ref),false);
  assert.equal(staleGeneratedSyncPr({...sample,body:'manual integration'},
    'BestNathan/nession','staging','another'),false);
  assert.equal(staleGeneratedSyncPr({...sample,user:{login:'human'}},
    'BestNathan/nession','staging','another'),false,
    'never retire a manual PR by prefix or body resemblance');
  assert.equal(staleGeneratedSyncPr({...sample,head:{...sample.head,
    repo:{full_name:'external/fork'}}},'BestNathan/nession','staging','another'),false);
  const pinned={...sample,base:{ref:'staging',sha:bb},
    head:{...sample.head,sha:'c'.repeat(40)}};
  assert.equal(pinnedSyncIdentity(pinned,'BestNathan/nession','staging',
    bb,'c'.repeat(40),[bb,aa],true),true);
  assert.equal(pinnedSyncIdentity(pinned,'BestNathan/nession','staging',
    bb,'c'.repeat(40),[bb,aa],false),false,'divergent Main must block');
  assert.equal(pinnedSyncIdentity(pinned,'BestNathan/nession','staging',
    aa,'c'.repeat(40),[bb,aa],true),false,'changed Staging must block');
  assert.equal(pinnedSyncIdentity(pinned,'BestNathan/nession','staging',
    bb,'d'.repeat(40),[bb,aa],true),false,'head mismatch must block');
  assert.equal(pinnedSyncIdentity(pinned,'BestNathan/nession','staging',
    bb,'c'.repeat(40),[aa,bb],true),false,'parent inversion must block');
  assert.equal(pinnedSyncIdentity({...pinned,head:{...pinned.head,
    repo:{full_name:'attacker/fork'}}},'BestNathan/nession','staging',
    bb,'c'.repeat(40),[bb,aa],true),false,'fork must block');
  assert.equal(pinnedSyncIdentity({...pinned,body:'manual integration'},'BestNathan/nession',
    'staging',bb,'c'.repeat(40),[bb,aa],true),false,'manual PR cannot be adopted');
  assert.equal(shouldMigrateLegacy({native:false},{approved:false}),true);
  assert.equal(shouldMigrateLegacy({native:false},{approved:true}),false,
    'existing owner-approved PR must not be discarded');
  assert.equal(shouldMigrateLegacy({native:true},{approved:false}),false,
    'native PR cannot be treated as legacy');
  const archive=legacyIssueArchiveRequests('BestNathan/nession',3159,3168,
    'a'.repeat(40));
  assert.equal(archive.length,2);
  assert.deepEqual(archive[0].slice(0,3),
    ['--method','POST','repos/BestNathan/nession/issues/3159/comments']);
  assert.deepEqual(archive[1].slice(0,3),
    ['--method','PATCH','repos/BestNathan/nession/issues/3159']);
  assert.throws(()=>legacyIssueArchiveRequests('attacker/repo',0,3168,
    'a'.repeat(40)),/invalid legacy Issue archive provenance/);
    assert.throws(() => deriveActions(-1, 0), /invalid/);
  // #4186: bounded run-inventory fetch. The historical controller crashed
  // with `spawnSync gh ENOBUFS` because unprojected run lists (~13 KiB/run)
  // exceed the default 1 MiB child buffer before any pagination guard runs.
  const bulkyRun = (i, over = {}) => ({
    id: 1000 + i,
    display_title: 'Convergence conflict staging ' + 'a'.repeat(40) + ' ' + 'b'.repeat(40),
    event: 'workflow_dispatch', head_branch: 'main',
    created_at: '2026-11-20T00:00:00Z',
    repository: { full_name: 'BestNathan/nession' },
    head_repository: { full_name: 'BestNathan/nession' },
    head_commit: { message: 'x'.repeat(6144) },
    actor: { login: 'bot', padding: 'y'.repeat(6144) },
    padding: 'z'.repeat(6144), ...over,
  });
  const fullRuns = Array.from({ length: 80 }, (_, i) => bulkyRun(i));
  const fullPayload = JSON.stringify({ total_count: 80, workflow_runs: fullRuns });
  assert.ok(fullPayload.length > 1024 * 1024,
    'oversized fixture must exceed the default 1 MiB buffer');
  // SC-01: reproduce the OLD overflow with a real child whose stdout exceeds
  // the default 1 MiB buffer (the run-inventory mechanism), not a mocked error.
  const emitOversized = ['-e', "process.stdout.write('x'.repeat(2*1024*1024))"];
  assert.throws(() => execFileSync(process.execPath, emitOversized,
    { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }),
    (error) => error.code === 'ENOBUFS',
    'default 1 MiB buffer must overflow on oversized run-inventory output');
  // The documented finite defensive cap absorbs the same oversized output.
  assert.equal(execFileSync(process.execPath, emitOversized,
    { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'],
      maxBuffer: RUN_INVENTORY_MAX_BUFFER }).length, 2 * 1024 * 1024,
    'finite defensive cap processes oversized output without ENOBUFS');
  // The repair bounds the payload by projecting ONLY consumed fields.
  const projectRuns = (payload) => JSON.stringify({
    total_count: payload.total_count,
    workflow_runs: payload.workflow_runs.map((run) => ({
      id: run.id, display_title: run.display_title, event: run.event,
      head_branch: run.head_branch, created_at: run.created_at,
      repository: { full_name: run.repository.full_name },
      head_repository: { full_name: run.head_repository.full_name },
    })),
  });
  const projected = projectRuns(JSON.parse(fullPayload));
  assert.ok(projected.length < 64 * 1024, 'projection must bound the payload');
  const fetchCalls = [];
  const boundedExecute = (args, options) => {
    fetchCalls.push({ args, options });
    assert.equal(options.maxBuffer, RUN_INVENTORY_MAX_BUFFER,
      'a finite defensive maxBuffer is required');
    assert.ok(args.includes('--jq') && args.includes(RUN_INVENTORY_JQ),
      'the fetch must request the consumed-field projection');
    return projected;
  };
  const inventory = fetchRunInventory('BestNathan/nession',
    'agent-staging-convergence-review.yml', boundedExecute);
  assert.equal(inventory.total_count, 80);
  assert.equal(inventory.workflow_runs.length, 80);
  assert.equal(inventory.workflow_runs[0].display_title, fullRuns[0].display_title);
  assert.equal(fetchCalls.length, 1, 'exactly one bounded inventory fetch');
  assert.ok(!fetchCalls[0].args.some((arg) => String(arg).includes('head_sha=')),
    'audit inventory must stay unfiltered');
  // #4802: conflict-review inventory is scoped to the planned main source SHA.
  const scopedCalls = [];
  const scopedInventory = fetchRunInventory('BestNathan/nession',
    'agent-staging-convergence-review.yml', (args, options) => {
      scopedCalls.push({ args, options });
      assert.equal(options.maxBuffer, RUN_INVENTORY_MAX_BUFFER);
      return projectRuns({ total_count: 0, workflow_runs: [] });
    }, 'a'.repeat(40));
  assert.equal(scopedInventory.total_count, 0);
  assert.equal(scopedCalls.length, 1);
  assert.ok(scopedCalls[0].args.some((arg) =>
    String(arg).includes('head_sha=' + 'a'.repeat(40))),
    'conflict-review inventory must be scoped to the source main SHA');
  assert.throws(() => fetchRunInventory('BestNathan/nession',
    'agent-staging-convergence-review.yml', () => projected, 'not-a-sha'),
    /invalid run-inventory source SHA/);
  // SC-02: truncated / malformed / missing / inconsistent inventories fail
  // closed at the parse boundary (no execute, no dispatch, no mutation).
  assert.throws(() => parseRunInventory(projected.slice(0, projected.length - 5)),
    /truncated or malformed run inventory/);
  assert.throws(() => parseRunInventory(''), /truncated or malformed run inventory/);
  assert.throws(() => parseRunInventory(JSON.stringify({ total_count: 1 })),
    /workflow_runs must be an array/);
  assert.throws(() => parseRunInventory(JSON.stringify({ workflow_runs: [] })),
    /inconsistent total_count/);
  assert.throws(() => parseRunInventory(JSON.stringify(
    { total_count: 0, workflow_runs: [bulkyRun(0)] })), /inconsistent total_count/);
  // SC-02: a child overflow even past the defensive cap is an explicit
  // bounded-policy denial, never an uncontrolled crash or a dispatch.
  const denialCalls = [];
  assert.throws(() => fetchRunInventory('BestNathan/nession',
    'agent-staging-convergence-review.yml', (args, options) => {
      denialCalls.push({ args, options });
      throw Object.assign(new Error('spawnSync gh ENOBUFS'), { code: 'ENOBUFS' });
    }), /bounded run-inventory fetch denied/);
  assert.equal(denialCalls.length, 1, 'denial performs no follow-up call');
  // SC-01/02: the projected fields retain exactly the authenticated identity
  // the dedupe needs; wrong repo/base/branch/event/title or stale time never
  // match (one canonical matcher shared by both consumers).
  const identity = 'Convergence conflict staging ' + 'a'.repeat(40) + ' ' + 'b'.repeat(40);
  const matchInventory = parseRunInventory(projected);
  assert.equal(matchRunIdentity(matchInventory,
    { title: identity, repo: 'BestNathan/nession' })?.id, 1000);
  assert.equal(matchRunIdentity(matchInventory,
    { title: identity, repo: 'attacker/repo' }), undefined, 'wrong repo never matches');
  assert.equal(matchRunIdentity(matchInventory,
    { title: 'Convergence conflict staging ' + 'c'.repeat(40) + ' ' + 'b'.repeat(40),
      repo: 'BestNathan/nession' }), undefined, 'stale SHA pair never matches');
  const wrongIdentity = parseRunInventory(projectRuns({ total_count: 4, workflow_runs: [
    bulkyRun(0, { head_repository: { full_name: 'attacker/repo' } }),
    bulkyRun(1, { head_branch: 'staging' }),
    bulkyRun(2, { event: 'push' }),
    bulkyRun(3, { repository: { full_name: 'attacker/repo' } }),
  ] }));
  assert.equal(matchRunIdentity(wrongIdentity,
    { title: identity, repo: 'BestNathan/nession' }), undefined,
    'wrong head repo/base/branch/event never matches');
  const auditMatch = parseRunInventory(projectRuns({ total_count: 2, workflow_runs: [
    bulkyRun(0, { display_title: 'Issue Audit #5', created_at: '2026-11-19T00:00:00Z' }),
    bulkyRun(1, { display_title: 'Issue Audit #5', created_at: '2026-11-20T01:00:00Z' }),
  ] }));
  assert.equal(matchRunIdentity(auditMatch, { title: 'Issue Audit #5',
    repo: 'BestNathan/nession', createdAfter: '2026-11-20T00:00:00Z' })?.id, 1001,
    'audit matcher rejects runs older than the Issue');
  // SC-02: consumer-level fail-closed. An unbounded review inventory blocks
  // without dispatching; a matching run is reused without a new dispatch.
  const prevToken = process.env.DISPATCH_GITHUB_TOKEN;
  process.env.DISPATCH_GITHUB_TOKEN = 'self-test-token';
  try {
    const reviewArgs = ['BestNathan/nession', { number: 4077 }, 'analyze',
      { main_sha: 'a'.repeat(40) }, { branch: 'staging', sha: 'b'.repeat(40) }];
    const scopedReviewCalls = [];
    const unbounded = dispatchConflictReview(...reviewArgs, (args) => {
      scopedReviewCalls.push(args);
      return projectRuns({ total_count: 101, workflow_runs: fullRuns });
    });
    assert.equal(unbounded.status, 'BLOCKED_UNBOUNDED_REVIEW_INVENTORY');
    assert.equal(unbounded.inventory_scope, 'a'.repeat(40));
    assert.equal(unbounded.inventory_total, 101);
    assert.ok(scopedReviewCalls[0].some((arg) =>
      String(arg).includes('head_sha=' + 'a'.repeat(40))),
      'the conflict-review guard must query only the source main SHA');
    const reused = dispatchConflictReview(...reviewArgs, () => projectRuns(
      { total_count: 1, workflow_runs: [bulkyRun(0)] }));
    assert.equal(reused.status, 'EXISTING_ANALYSIS');
    assert.equal(reused.run_id, 1000);
    // A source SHA with no prior run dispatches even though the whole workflow
    // history is far above the old 100-run threshold; the scoped guard is the
    // only bound. Injection keeps the self-test off the real dispatcher.
    const dispatchCalls = [];
    const noPrior = dispatchConflictReview(...reviewArgs,
      () => projectRuns({ total_count: 0, workflow_runs: [] }),
      (args) => { dispatchCalls.push(args); return '{}'; });
    assert.equal(noPrior.status, 'ANALYSIS_DISPATCHED');
    assert.equal(dispatchCalls.length, 1, 'absence in the scoped inventory dispatches once');
    assert.deepEqual(dispatchCalls[0].slice(0, 3),
      ['--method', 'POST',
        'repos/BestNathan/nession/actions/workflows/agent-staging-convergence-review.yml/dispatches']);
    assert.ok(dispatchCalls[0].includes('inputs[main_sha]=' + 'a'.repeat(40)));
    assert.ok(dispatchCalls[0].includes('inputs[lane_sha]=' + 'b'.repeat(40)));
    const auditArgs = ['BestNathan/nession',
      { number: 5, created_at: '2026-11-20T00:00:00Z' }];
    const existingAudit = dispatchBatchAudit(...auditArgs, () => projectRuns(
      { total_count: 1, workflow_runs: [
        bulkyRun(0, { display_title: 'Issue Audit #5', created_at: '2026-11-20T01:00:00Z' })] }));
    assert.equal(existingAudit.status, 'EXISTING_AUDIT');
    const truncatedAudit = dispatchBatchAudit(...auditArgs, () => projectRuns(
      { total_count: 100, workflow_runs: Array.from({ length: 100 }, (_, i) =>
        bulkyRun(i, { display_title: 'Issue Audit #999', created_at: '2026-11-21T00:00:00Z' })) }));
    assert.equal(truncatedAudit.status, 'BLOCKED_AUDIT_RUN_INVENTORY_TRUNCATED');
  } finally {
    if (prevToken === undefined) delete process.env.DISPATCH_GITHUB_TOKEN;
    else process.env.DISPATCH_GITHUB_TOKEN = prevToken;
  }
  // #4140: deterministic composed-inventory resolution. A two-parent sync head
  // cannot textually merge two independently regenerated catalogs, so only the
  // exact generated-path content conflict is regenerated from the composed tree
  // with the trusted Main generator; everything else stays conflict-blocked.
  {
    const sha = 'a'.repeat(40);
    assert.deepEqual(parseMergeTreeOutput(sha + '\n', 0),
      { tree: sha, conflict: false, paths: [] });
    assert.deepEqual(parseMergeTreeOutput(sha + '\nb.txt\nc.txt\n\n' +
      'CONFLICT (content): Merge conflict in b.txt\n', 1),
    { tree: sha, conflict: true, paths: ['b.txt', 'c.txt'] });
    assert.throws(() => parseMergeTreeOutput('garbage\n', 0),
      /invalid Git merge-tree result/);
    assert.throws(() => parseMergeTreeOutput(sha + '\n\n', 1),
      /without conflict paths/);
    assert.throws(() => parseMergeTreeOutput(sha +
      '\nCONFLICT (content): Merge conflict in b.txt\n', 1), /unrecognized/);

    const f = composedInventoryFixture();
    try {
      const merge = mergeTreeResult(f.repo, f.lane, f.main);
      assert.deepEqual(merge.paths, [COMPOSED_INVENTORY]);
      const integration = integrationTree(f.repo, f.lane, f.main);
      assert.equal(integration.conflict, undefined,
        'the single generated-path conflict must resolve');
      assert.equal(integration.resolved_generated_inventory, true);
      const status = fixtureGit(f.repo, ['diff-tree', '--no-commit-id',
        '--name-status', '-r', merge.tree, integration.tree]).split('\n');
      assert.deepEqual(status, ['M\t' + COMPOSED_INVENTORY],
        'resolution may change only the generated catalog');
      const catalog = JSON.parse(fixtureGit(f.repo, ['show',
        integration.tree + ':' + COMPOSED_INVENTORY]));
      assert.deepEqual(catalog.entries,
        ['inputs/base.txt', 'inputs/lane.txt', 'inputs/main.txt']);
      assert.equal(catalog.summary.unresolved, 0);
      assert.match(fixtureGit(f.repo, ['show', merge.tree + ':' + COMPOSED_INVENTORY]),
        /<<<<<<< /, 'the raw merge tree must really carry conflict markers');
      const commit = fixtureGit(f.repo, ['commit-tree', integration.tree,
        '-p', f.lane, '-p', f.main, '-m', 'integration']);
      assert.equal(fixtureGit(f.repo, ['show', '-s', '--format=%P', commit]),
        f.lane + ' ' + f.main);
      assert.equal(fixtureGit(f.repo, ['rev-parse', commit + '^{tree}']),
        integration.tree);
    } finally { fs.rmSync(f.repo, { recursive: true, force: true }); }
  }

  // Any other authored conflict path is never part of the resolution.
  {
    const f = composedInventoryFixture();
    try {
      fixtureGit(f.repo, ['checkout', '-q', 'lane']);
      fs.writeFileSync(path.join(f.repo, 'other.txt'), 'lane\n');
      const lane = fixtureCommit(f.repo, 'lane other');
      fixtureGit(f.repo, ['checkout', '-q', 'main']);
      fs.writeFileSync(path.join(f.repo, 'other.txt'), 'main\n');
      const main = fixtureCommit(f.repo, 'main other');
      const integration = integrationTree(f.repo, lane, main);
      assert.equal(integration.conflict, true);
      assert.deepEqual([...integration.paths].sort(),
        [COMPOSED_INVENTORY, 'other.txt'].sort());
    } finally { fs.rmSync(f.repo, { recursive: true, force: true }); }
  }

  // A delete/modify conflict on the generated path is not regenerable.
  {
    const f = composedInventoryFixture();
    try {
      fixtureGit(f.repo, ['checkout', '-q', 'lane']);
      fs.rmSync(path.join(f.repo, COMPOSED_INVENTORY));
      const lane = fixtureCommit(f.repo, 'lane deletes catalog');
      const integration = integrationTree(f.repo, lane, f.main);
      assert.equal(integration.conflict, true);
      assert.deepEqual(integration.paths, [COMPOSED_INVENTORY]);
    } finally { fs.rmSync(f.repo, { recursive: true, force: true }); }
  }

  // A generator that leaves any unresolved reference fails closed.
  {
    const f = composedInventoryFixture();
    try {
      fixtureGit(f.repo, ['checkout', '-q', 'main']);
      fs.writeFileSync(path.join(f.repo, 'scripts/test-runtime-inventory.mjs'),
        fixtureGenerator({ unresolved: 1 }));
      fixtureGenerate(f.repo);
      const main = fixtureCommit(f.repo, 'main unresolved');
      assert.throws(() => integrationTree(f.repo, f.lane, main),
        /settled generated catalog/);
    } finally { fs.rmSync(f.repo, { recursive: true, force: true }); }
  }

  // A lane-authored generator is never executed: divergence between the
  // composed generator and the trusted Main generator declines resolution.
  {
    const f = composedInventoryFixture();
    const marker = path.join(f.repo, 'lane-generator-executed');
    try {
      fixtureGit(f.repo, ['checkout', '-q', 'lane']);
      fs.writeFileSync(path.join(f.repo, 'scripts/test-runtime-inventory.mjs'),
        fixtureGenerator({ prepend: "fs.writeFileSync(" +
          JSON.stringify(marker) + ",'executed');" }));
      const lane = fixtureCommit(f.repo, 'lane generator');
      const integration = integrationTree(f.repo, lane, f.main);
      assert.equal(integration.conflict, true,
        'a divergent lane generator must not be resolved');
      assert.equal(fs.existsSync(marker), false,
        'lane-authored code must never execute in the controller');
    } finally { fs.rmSync(f.repo, { recursive: true, force: true }); }
  }

  // A symlink leaving the composed tree is refused before the generator runs.
  {
    const f = composedInventoryFixture();
    try {
      fixtureGit(f.repo, ['checkout', '-q', 'lane']);
      fs.mkdirSync(path.join(f.repo, 'crates', 'fixture', 'tests'), { recursive: true });
      fs.symlinkSync('/etc/hosts',
        path.join(f.repo, 'crates', 'fixture', 'tests', 'leak.rs'));
      const lane = fixtureCommit(f.repo, 'lane escaping symlink');
      assert.throws(() => integrationTree(f.repo, lane, f.main),
        /symlink escaping the tree/);
    } finally { fs.rmSync(f.repo, { recursive: true, force: true }); }
  }

  // The controller runs with GITHUB_REPOSITORY set to the owner/name slug and
  // cwd inside the trusted checkout. Composition must use the real checkout,
  // never the slug (the #5226 production regression); these assertions cover
  // the reconcile wiring without network or GitHub API calls.
  {
    const source = fs.readFileSync(fileURLToPath(import.meta.url), 'utf8');
    assert.doesNotMatch(source, /integrationTree\(\s*repo\s*,/,
      'the GitHub owner/name slug must never be used as a Git checkout path');
    assert.match(source, /trustedIntegrationTree\(lane\.sha,plan\.main_sha\)/);
    assert.match(source, /trustedIntegrationTree\(lane\.sha,pinnedMain\)/);
    const prevRepo = process.env.GITHUB_REPOSITORY;
    process.env.GITHUB_REPOSITORY = 'BestNathan/nession';
    try {
      const head = shell('git', ['rev-parse', 'HEAD']);
      const selfMerge = trustedIntegrationTree(head, head);
      assert.equal(selfMerge.conflict, undefined);
      assert.equal(selfMerge.tree, shell('git', ['rev-parse', 'HEAD^{tree}']));
    } finally {
      if (prevRepo === undefined) delete process.env.GITHUB_REPOSITORY;
      else process.env.GITHUB_REPOSITORY = prevRepo;
    }
  }
  process.stdout.write('staging convergence self-test: PASS\n');
}

const [, , mode, output] = process.argv;
if (mode === 'self-test') selfTest();
else if (mode === 'discover') process.stdout.write(JSON.stringify(discoverFromTree(), null, 2) + '\n');
else if (mode === 'plan') {
  if (!output) reject('plan requires output JSON path');
  const plan = calculatePlan();
  fs.writeFileSync(output, JSON.stringify(plan, null, 2) + '\n');
  process.stdout.write(JSON.stringify(plan, null, 2) + '\n');
} else if (mode === 'reconcile') {
  if (!output) reject('reconcile requires a plan JSON path');
  const plan = JSON.parse(fs.readFileSync(output, 'utf8'));
  process.stdout.write(JSON.stringify(reconcile(plan), null, 2) + '\n');
} else reject('usage: self-test | discover | plan <out.json> | reconcile <plan.json>');
