// Authenticated GitHub source, job and step observations for atomic Quality attempts.
import assert from 'node:assert/strict';
import {producerFiles,workflow} from '../ci/quality-impact.mjs';
import {readAttemptJobs} from './reader.mjs';

const sha = /^[a-f0-9]{40}$/;
const positive = value => Number.isSafeInteger(value) && value > 0;
const gateId = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;

export function only(items, label) {
  assert.equal(items.length, 1, 'missing or duplicate ' + label);
  return items[0];
}

export function completedStep(job, name) {
  const step = only(job.steps.filter(s => s.name === name), name);
  assert.equal(step.status, 'completed', 'unfinished step ' + name);
  assert.equal(step.conclusion, 'success', 'unsuccessful step ' + name);
  return step;
}

export function successfulJob(job, run) {
  assert.ok(positive(job.id), 'invalid GitHub job ID');
  assert.equal(job.run_id, run.id, 'foreign run for ' + job.name);
  assert.equal(job.run_attempt, run.run_attempt, 'foreign attempt for ' + job.name);
  assert.equal(job.head_sha, run.head_sha, 'foreign source for ' + job.name);
  assert.equal(job.status, 'completed', 'unfinished job ' + job.name);
  assert.equal(job.conclusion, 'success', 'unsuccessful job ' + job.name);
  assert.ok(Array.isArray(job.steps), 'missing steps for ' + job.name);
}

export function duration(start, end) {
  const seconds = (Date.parse(end) - Date.parse(start)) / 1000;
  assert.ok(Number.isFinite(seconds) && seconds >= 0, 'invalid GitHub execution timestamps');
  return seconds;
}

export function executedSteps(job,run,kind) {
  successfulJob(job,run);
  const group = kind === 'group';
  completedStep(job,group ? 'Prepare isolated Linux Gate environment' : 'Verify required execution capabilities');
  const gates = [];
  for (const step of job.steps) {
    if (!step.name.startsWith('Execute Gate ') || step.conclusion === 'skipped') continue;
    const id = step.name.slice('Execute Gate '.length);
    assert.ok(gateId.test(id), 'invalid Gate step '+step.name);
    assert.equal(step.status,'completed', 'unfinished Gate '+id);
    assert.equal(step.conclusion,'success', 'unsuccessful Gate '+id);
    gates.push({id,jobId:job.id,step:step.number,durationSeconds:duration(step.started_at,step.completed_at)});
  }
  return gates;
}

// The Evidence readers inject either a synchronous gh client or an async API
// reader. Both must validate the same repository objects before interpreting
// an in-run verifier result supplied by the workflow.
const then = (value, use) => typeof value?.then === 'function' ? value.then(use) : use(value);
function all(values, use) {
  return values.some(value => typeof value?.then === 'function') ? Promise.all(values).then(use) : use(values);
}

// Compare the regular blob AND Git mode. The Contents API dereferences some
// symlinks. Walk only the specific directories needed by the producer files.
export function authenticatePolicy(expected, workflowShas, read) {
  const {repo, head, policySha} = expected;
  assert.match(repo, /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/);
  const sources = Array.isArray(workflowShas) ? workflowShas : [workflowShas];
  assert.ok(sources.length);
  for (const revision of [head,policySha,...sources]) assert.match(revision,sha);
  const trees = new Map();
  function lookup(revision, parts) {
    if (!trees.has(revision)) trees.set(revision,read(repo,'git/trees/'+revision));
    return then(trees.get(revision), tree => {
      assert.equal(tree.truncated,false,'incomplete producer tree');
      const [name,...remaining] = parts;
      const entry = only(tree.tree.filter(item => item.path === name),name);
      assert.match(entry.sha,sha);
      if (remaining.length) {
        assert.equal(entry.type,'tree','special producer directory '+name);
        return lookup(entry.sha,remaining);
      }
      assert.equal(entry.type,'blob');
      assert.ok(['100644','100755'].includes(entry.mode),'special producer file '+name);
      return entry.mode + ' ' + entry.sha;
    });
  }
  return then(read(repo,'compare/'+policySha+'...main?per_page=1'), comparison => {
    assert.equal(comparison.merge_base_commit?.sha,policySha,'unprotected policy revision');
    const checks = producerFiles.flatMap(file => {
      const parts = file.split('/');
      return (file === workflow ? sources : [head]).map(source =>
        all([lookup(policySha,parts),lookup(source,parts)], ([approved,actual]) => {
          assert.equal(actual,approved,'unreviewed Quality producer '+file);
        }));
    });
    return all(checks, () => policySha);
  });
}

export function workflowSources(run) {
  assert.match(run.head_sha,sha);
  if (run.event === 'push') {
    assert.equal(run.head_branch,'main','unexpected push source');
    return [run.head_sha];
  }
  assert.equal(run.event,'pull_request');
  // The PR workflow can come from the synthetic merge. Compare both sides
  // named by GitHub with the same protected workflow blob.
  const pr = only((run.pull_requests ?? []).filter(pr => pr.head?.sha === run.head_sha),'PR source mapping');
  assert.match(pr.base.sha,sha);
  return [run.head_sha,pr.base.sha];
}

const verifiedJobLists = new WeakMap();
function scopeIdentity(jobs) {
  const scope = jobs.find(job => job.name === 'scope');
  const sealed = scope?.steps?.filter(s => s.name.startsWith('Preserve exact-source Quality plan [')) ?? [];
  if (!sealed.length && !jobs.some(j => j.name.startsWith('Gate ') || j.steps?.some(s =>
      s.name === 'Authenticate planned Gate jobs' && s.conclusion !== 'skipped'))) return null;
  const seal = only(sealed,'authenticated plan step');
  const sealedDigest = /^Preserve exact-source Quality plan \[([a-f0-9]{64})\]$/.exec(seal.name);
  const pin = only(scope.steps.filter(s=>s.name.startsWith('Bind protected Quality policy [')),'protected pin step');
  const policy = /^Bind protected Quality policy \[([a-f0-9]{40})\]$/.exec(pin.name);
  assert.ok(sealedDigest && policy,'invalid scope identity');
  completedStep(scope,pin.name);
  completedStep(scope,seal.name);
  return {scope,digest:sealedDigest[1],policySha:policy[1]};
}

export function readQualityAttemptJobs(request,run,firstUrl) {
  return then(readAttemptJobs(request,firstUrl), payload => {
    const identity = scopeIdentity(payload.jobs);
    if (!identity) return payload;
    const repo = run.repository?.full_name;
    assert.equal(run.path,workflow);
    successfulJob(identity.scope,run);
    const expected = {repo,head:run.head_sha,policySha:identity.policySha};
    return then(authenticatePolicy(expected, workflowSources(run), (repository,resource) =>
      request('/repos/'+repository+'/'+resource)), () => {
      verifiedJobLists.set(payload.jobs,{repo,runId:run.id,attempt:run.run_attempt,head:run.head_sha,
        policySha:identity.policySha,digest:identity.digest});
      return payload;
    });
  });
}

export function observedAtomicGateJobs(run,jobs) {
  const identity = scopeIdentity(jobs);
  if (!identity) return null;
  assert.deepEqual(verifiedJobLists.get(jobs), {repo:run.repository?.full_name,runId:run.id,
    attempt:run.run_attempt,head:run.head_sha,policySha:identity.policySha,digest:identity.digest},
    'Quality attempt producers have not been independently authenticated');
  const scope = identity.scope;
  successfulJob(scope,run);
  completedStep(scope,'Plan exact-source Quality Gates and producers');
  const verifier = only(jobs.filter(j=>j.name === 'atomic-receipts'),'Gate verifier');
  successfulJob(verifier,run);
  completedStep(verifier,'Authenticate planned Gate jobs');
  const gates = [];
  for (const job of jobs.filter(j=>j.name.startsWith('Gate '))) {
    const match = /^Gate (group )?([a-z0-9-]+) \[([a-f0-9]{64})\]$/.exec(job.name);
    assert.ok(match && match[3] === identity.digest,'wrong Gate plan');
    const records = executedSteps(job,run,match[1] ? 'group' : 'gate');
    assert.ok(records.length,'empty planned Gate job');
    if (!match[1]) assert.deepEqual(records.map(g=>g.id),[match[2]],'unexpected Gate in single job');
    gates.push(...records);
  }
  assert.equal(new Set(gates.map(g=>g.id)).size,gates.length,'duplicate Gate execution');
  return {digest:identity.digest,verifierId:verifier.id,gates,scopeId:scope.id};
}

