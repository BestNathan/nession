// Native Gate admission for the ordinary Quality matrix. This module is only
// invoked from the protected policy checkout before any candidate code runs.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { planFromRevisions } from '../quality-plan.mjs';
import { verifyReusedScope } from '../quality-atomic-receipts.mjs';
import { repositoryGit } from '../../../gates/lib/impact.mjs';
import { readAttemptJobs, createTrustedReadContext } from '../../evidence/reader.mjs';
import { successfulJob, completedStep, only, authenticatePolicy, workflowSources } from '../../evidence/quality-attempt.mjs';
import { approveAutomaticallyQualifiedWorkflow } from '../../evidence/quality-preflight.mjs';
import { readQualityArtifact } from '../../evidence/quality-artifact.mjs';
import { contract } from '../../evidence/chrome-native-contract.mjs';

export function verifyOrdinaryNativePlan(report, expected, reconstruct) {
  const planAttempt = expected.planAttempt ?? expected.attempt;
  assert.match(String(planAttempt), /^[1-9][0-9]*$/);
  assert.ok(Number(planAttempt) <= Number(expected.attempt), 'native Gate plan attempt exceeds run attempt');
  assert.deepEqual(report, reconstruct(), 'native Gate plan differs from protected reconstruction');
  assert.equal(report.schemaVersion, 1);
  assert.equal(report.enforcement, 'atomic');
  assert.equal(report.repo, contract.repository);
  assert.equal(report.event, expected.event);
  assert.equal(report.runId, expected.runId);
  assert.equal(report.attempt, planAttempt);
  assert.equal(report.base, expected.base);
  assert.equal(report.head, expected.head);
  assert.equal(report.policySha, expected.policySha);
  assert.equal(report.reportDigest, expected.digest);
  assert.equal(report.selectedIds.filter(id => id === contract.gate).length, 1);
  const job = only(report.matrix.include.filter(item => item.ids.includes(contract.gate)), 'native Gate matrix entry');
  assert.equal(job.kind, 'gate');
  assert.equal(job.id, contract.gate);
  assert.deepEqual(job.ids, [contract.gate]);
  assert.equal(job.runsOn, 'ubuntu-24.04');
  assert.ok(job.requires.includes('native-chrome-linux') && job.requires.includes('linux'));
  return job;
}

const defaultSleep = ms => new Promise(resolve => setTimeout(resolve, ms));

export async function confirmRunInProgress(initialRun, readRun, {
  maxStatusAttempts = 60,
  retryDelayMs = 3000,
  sleep = defaultSleep,
} = {}) {
  let run = initialRun;
  for (let check = 1; run?.status === 'queued' && check < maxStatusAttempts; check += 1) {
    await sleep(retryDelayMs);
    run = await readRun();
  }
  assert.equal(run?.status, 'in_progress');
  return run;
}

export async function authenticateOrdinarySource(expected, reader, mergeBase, options = {}) {
  const {event,runId,attempt,policySha,head,base} = expected;
  const planAttempt = expected.planAttempt ?? attempt;
  assert.ok(['pull_request','push'].includes(event));
  for (const sha of [policySha,head,base]) assert.match(sha,/^[a-f0-9]{40}$/);
  for (const id of [runId,attempt,planAttempt]) assert.match(id,/^[1-9][0-9]*$/);
  assert.ok(Number(planAttempt) <= Number(attempt), 'native Gate plan attempt exceeds run attempt');
  assert.match(expected.digest,/^[a-f0-9]{64}$/);
  const api = '/repos/' + contract.repository + '/';
  const runEndpoint = api + 'actions/runs/' + runId;
  const readRun = options.readRun ?? (endpoint => reader.getJson(endpoint));
  const [main,ancestry,initialRun] = await Promise.all([
    reader.getJson(api + 'branches/main'),
    reader.getJson(api + 'compare/' + policySha + '...main?per_page=1'),
    reader.getJson(runEndpoint),
  ]);
  const run = await confirmRunInProgress(initialRun, () => readRun(runEndpoint), options);
  assert.equal(main.protected,true);
  assert.equal(ancestry.merge_base_commit?.sha,policySha);
  assert.equal(String(run.id),runId);
  assert.equal(String(run.run_attempt),attempt);
  assert.equal(run.repository?.full_name,contract.repository);
  assert.equal(run.head_repository?.full_name,contract.repository);
  assert.equal(run.event,event);
  assert.equal(run.head_sha,head);
  assert.equal(run.status,'in_progress');
  assert.ok([`.github/workflows/${contract.workflow}`,`.github/workflows/${contract.workflow}@refs/heads/main`].includes(run.path));
  if (event === 'pull_request') {
    const mapping = only(run.pull_requests.filter(pr => pr.head?.sha === head),'native Gate PR source mapping');
    assert.equal(mapping.base.ref,'main');
    assert.equal(mergeBase(mapping.base.sha,head),base,'foreign native Gate PR base');
  } else {
    assert.equal(run.head_branch,'main');
    assert.equal(mergeBase(head + '^1',head),base,'foreign native Gate push base');
  }
  const read = resource => reader.getJson(api + resource);
  await authenticatePolicy({repo:contract.repository,head,policySha},workflowSources(run),
    (_,resource)=>read(resource),approveAutomaticallyQualifiedWorkflow(run,read,readQualityArtifact));
  const {jobs} = await readAttemptJobs(reader.getJson,api + 'actions/runs/' + runId + '/attempts/' + attempt + '/jobs?per_page=100');
  const scope = only(jobs.filter(job => job.name === 'scope'),'ordinary native Gate scope');
  successfulJob(scope,run);
  completedStep(scope,'Bind protected Quality policy ['+policySha+']');
  completedStep(scope,'Preserve exact-source Quality plan ['+expected.digest+']');
  completedStep(scope,'Assert single live Quality pipeline');
  if (planAttempt !== attempt) {
    const prior = await readAttemptJobs(reader.getJson,
      api + 'actions/runs/' + runId + '/attempts/' + planAttempt + '/jobs?per_page=100');
    const priorScope = only(prior.jobs.filter(job => job.name === 'scope'), 'prior-attempt native Gate scope');
    verifyReusedScope({scope, run, planAttempt, policySha, reportDigest: expected.digest, priorScope});
  }
  return run;
}

export function withCandidateSourceWorktree(policyRoot, head, callback) {
  const currentHead = repositoryGit(policyRoot, ['rev-parse', 'HEAD']).toString('utf8').trim();
  if (currentHead === head) return callback(policyRoot);
  const tempParent = fs.mkdtempSync(join(os.tmpdir(), 'nession-ordinary-source-'));
  const sourceRoot = join(tempParent, 'source');
  try {
    repositoryGit(policyRoot, [
      '-c', 'core.hooksPath=/dev/null',
      '-c', 'filter.lfs.smudge=',
      '-c', 'filter.lfs.process=',
      '-c', 'submodule.recurse=false',
      'worktree', 'add', '--detach', sourceRoot, head,
    ]);
    assert.equal(
      repositoryGit(sourceRoot, ['rev-parse', 'HEAD']).toString('utf8').trim(),
      head,
      'candidate source worktree moved',
    );
    return callback(sourceRoot);
  } finally {
    try {
      repositoryGit(policyRoot, ['worktree', 'remove', '--force', sourceRoot]);
    } catch {
      try {
        repositoryGit(policyRoot, ['worktree', 'prune']);
      } catch {
        // best-effort cleanup
      }
    }
    fs.rmSync(tempParent, { recursive: true, force: true });
  }
}

export function reconstructOrdinaryNativePlan({ policyRoot, expected, planAttempt }) {
  return withCandidateSourceWorktree(policyRoot, expected.head, sourceRoot =>
    planFromRevisions({ ...expected, attempt: planAttempt, policyRoot, sourceRoot }));
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  const [file] = process.argv.slice(2);
  const {GITHUB_REPOSITORY:repo,GITHUB_EVENT_NAME:event,GITHUB_RUN_ID:runId,GITHUB_RUN_ATTEMPT:attempt,
    QUALITY_PLAN_ATTEMPT:rawPlanAttempt,
    QUALITY_BASE_SHA:base,EXACT_HEAD:head,EXACT_POLICY:policySha,QUALITY_PLAN_DIGEST:digest} = process.env;
  assert.equal(repo,contract.repository);
  const planAttempt = rawPlanAttempt || attempt;
  const root = fileURLToPath(new URL('../../../',import.meta.url));
  const git = (...args) => repositoryGit(root,args).toString('utf8').trim();
  assert.equal(git('rev-parse','HEAD'),policySha,'protected checkout moved');
  const expected = {repo,event,runId,attempt,planAttempt,base,head,policySha,digest};
  await authenticateOrdinarySource(expected,createTrustedReadContext(),(a,b)=>git('merge-base',a,b),{
    readRun:endpoint=>createTrustedReadContext().getJson(endpoint),
  });
  verifyOrdinaryNativePlan(
    JSON.parse(fs.readFileSync(file,'utf8')),
    expected,
    ()=>reconstructOrdinaryNativePlan({policyRoot:root,expected,planAttempt}),
  );
  console.log('Authenticated ordinary protected native Gate source and matrix');
}
