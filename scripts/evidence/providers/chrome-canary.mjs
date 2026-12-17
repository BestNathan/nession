import assert from 'node:assert/strict';
import { buildEvidence, FULL_SHA_PATTERN } from '../contract.mjs';
import { readAttemptJobs } from '../reader.mjs';
import { providerResult } from './provider-helpers.mjs';

const repository = 'BestNathan/nession';
const workflow = 'ci-chrome-linux-canary.yml';
const jobName = 'Chrome Linux sandbox canary';
const stepName = 'Execute the disposable sandboxed Chrome lifecycle fixture';
const browserSha = '0b20b130e7edd9dd51873be867761295fe0cfad490c2b9a64f95bd3cfc08fa71';
const digest = /^[a-f0-9]{64}$/;
const positive = v => Number.isSafeInteger(v) && v > 0;

export function validChromeCanaryReceipt(receipt, target) {
  return Boolean(receipt && FULL_SHA_PATTERN.test(target) && receipt.candidate === target &&
    FULL_SHA_PATTERN.test(receipt.policy || '') && positive(receipt.run) && positive(receipt.attempt) &&
    positive(receipt.job_id) && receipt.step === stepName && receipt.os === 'linux' &&
    receipt.arch === 'x86_64' && typeof receipt.kernel === 'string' &&
    /^[a-z0-9._+-]{1,128}$/i.test(receipt.kernel) && receipt.browser_sha256 === browserSha &&
    digest.test(receipt.log_sha256 || '') && receipt.executed === 1 &&
    receipt.lifecycle === true && receipt.teardown === true &&
    Array.isArray(receipt.sandboxed_renderers) && receipt.sandboxed_renderers.length === 2 &&
    receipt.sandboxed_renderers.every(renderer => renderer && positive(renderer.browser_pid_depth) &&
      positive(renderer.renderer_pid_depth) && renderer.renderer_pid_depth > renderer.browser_pid_depth &&
      Number.isSafeInteger(renderer.browser_filters) && renderer.browser_filters >= 0 &&
      positive(renderer.renderer_filters) && renderer.renderer_filters > renderer.browser_filters &&
      renderer.seccomp === 2 && renderer.no_new_privs === 1));
}

export function parseChromeCanaryLog(log, run, job, target) {
  const markers = String(log).split(/\r?\n/).flatMap(line => {
    const match = /^(?:\d{4}-\d{2}-\d{2}T\S+ )?NESSION_CHROME_CANARY_V1 (\{.{1,4096}\})$/.exec(line);
    return match ? [match[1]] : [];
  });
  if (markers.length !== 1) return null;
  let marker;
  try { marker = JSON.parse(markers[0]); } catch { return null; }
  if (marker.run !== run.id || marker.attempt !== run.run_attempt || marker.policy !== run.head_sha)
    return null;
  const receipt = { ...marker, job_id: job.id, step: stepName };
  return validChromeCanaryReceipt(receipt, target) ? receipt : null;
}

export function createChromeCanaryProvider() {
  return {
    id: 'ci.chrome-canary',
    domain: 'ci',
    supports(query) {
      return query.repository === repository && query.stage === 'pr';
    },
    async collect(query, reader) {
      const api = '/repos/' + repository + '/';
      const result = await reader.getJson(api + 'actions/workflows/' + workflow +
        '/runs?event=workflow_dispatch&branch=main&status=success&per_page=15');
      for (const run of result?.workflow_runs ?? []) {
        if (run.display_title !== 'Chrome Linux canary ' + query.target_sha ||
            run.path !== '.github/workflows/' + workflow || run.head_branch !== 'main' ||
            run.repository?.full_name !== repository || run.head_repository?.full_name !== repository ||
            run.event !== 'workflow_dispatch' || run.status !== 'completed' || run.conclusion !== 'success' ||
            run.actor?.login !== 'BestNathan' || run.triggering_actor?.login !== 'BestNathan' ||
            !positive(run.id) || !positive(run.run_attempt) || !FULL_SHA_PATTERN.test(run.head_sha || '')) continue;
        const ancestry = await reader.getJson(api + 'compare/' + run.head_sha + '...main?per_page=1');
        if (ancestry?.merge_base_commit?.sha !== run.head_sha) continue;
        const attempt = await readAttemptJobs(reader.getJson, api + 'actions/runs/' +
          run.id + '/attempts/' + run.run_attempt + '/jobs?per_page=100');
        const jobs = attempt.jobs.filter(job => job.name === jobName);
        if (jobs.length !== 1) continue;
        const job = jobs[0];
        if (job.run_id !== run.id || job.run_attempt !== run.run_attempt || job.head_sha !== run.head_sha ||
            job.status !== 'completed' || job.conclusion !== 'success' ||
            job.steps?.filter(step => step.name === stepName && step.conclusion === 'success' &&
              step.status === 'completed').length !== 1) continue;
        const receipt = parseChromeCanaryLog(
          await reader.getText(api + 'actions/jobs/' + job.id + '/logs', 262144), run, job, query.target_sha);
        if (!receipt) continue;
        return providerResult({ collected: 1, evidence: [buildEvidence({
          kind: 'source.observation',
          subject: { repository, sha: query.target_sha, kind: 'commit', id: query.target_sha },
          producer: 'ci.chrome-canary',
          source: { kind: 'github.api', locator: { repository,
            endpoint: api + 'actions/jobs/' + job.id + '/logs' } },
          relation: { kind: 'exact_target', target_sha: query.target_sha },
          observed_at: reader.now().toISOString(),
          authoritative: true,
          query,
          payload: { observation_type: 'chrome_linux_canary', status: 'success', receipt },
        })] });
      }
      return providerResult();
    },
  };
}

export async function selfTestChromeCanary() {
  const target = 'a'.repeat(40);
  const policy = 'b'.repeat(40);
  const query = { repository, target_sha: target, stage: 'pr' };
  const run = { id: 31, run_attempt: 2, head_sha: policy, head_branch: 'main',
    display_title: 'Chrome Linux canary ' + target, path: '.github/workflows/' + workflow,
    event: 'workflow_dispatch', status: 'completed', conclusion: 'success',
    actor: { login: 'BestNathan' }, triggering_actor: { login: 'BestNathan' },
    repository: { full_name: repository }, head_repository: { full_name: repository } };
  const job = { id: 32, run_id: 31, run_attempt: 2, head_sha: policy,
    name: jobName, status: 'completed', conclusion: 'success',
    steps: [{ name: stepName, status: 'completed', conclusion: 'success' }] };
  const renderer = { browser_pid_depth: 1, renderer_pid_depth: 2,
    browser_filters: 0, renderer_filters: 1, seccomp: 2, no_new_privs: 1 };
  const marker = { candidate: target, policy, run: 31, attempt: 2, os: 'linux',
    arch: 'x86_64', kernel: '6.14.0', browser_sha256: browserSha,
    log_sha256: 'c'.repeat(64), executed: 1, sandboxed_renderers: [renderer, renderer],
    lifecycle: true, teardown: true };
  async function observe({ source = run, execution = job, output = marker, log } = {}) {
    return createChromeCanaryProvider().collect(query, {
      async getJson(endpoint) {
        if (endpoint.includes('/workflows/')) return { workflow_runs: [source] };
        if (endpoint.includes('/compare/')) return { merge_base_commit: { sha: policy } };
        assert.match(endpoint, /\/runs\/31\/attempts\/2\/jobs/);
        return { total_count: 1, jobs: [execution] };
      },
      async getText() { return log ?? 'NESSION_CHROME_CANARY_V1 ' + JSON.stringify(output); },
      now: () => new Date(0),
    });
  }
  const [fact] = (await observe()).evidence;
  assert.equal(fact.payload.receipt.job_id, 32);
  assert.equal((await observe({ source: { ...run, triggering_actor: { login: 'other' } } })).evidence.length, 0);
  assert.equal((await observe({ execution: { ...job, steps: [] } })).evidence.length, 0);
  for (const output of [
    { ...marker, executed: 0 },
    { ...marker, attempt: 1 },
    { ...marker, candidate: 'd'.repeat(40) },
    { ...marker, sandboxed_renderers: [renderer] },
    { ...marker, teardown: false },
  ]) assert.equal((await observe({ output })).evidence.length, 0);
  assert.equal((await observe({ log: 'Job succeeded; fixture source was present' })).evidence.length, 0);
  return { query, fact };
}
