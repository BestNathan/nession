// Explicit acceptance of the preserved extension source, independent of the
// ordinary Quality PR planner. This is read-only; no dispatch or status writes.
import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createTrustedReadContext } from '../../evidence/reader.mjs';
import { confirmRunInProgress } from './ordinary-admission.mjs';

import { contract } from '../../evidence/chrome-native-contract.mjs';
const { repository, owner, workflow, candidate_pr:pull, candidate_sha:candidate } = contract;
const name = 'Chrome Linux extension ' + candidate;
const fullSha = /^[a-f0-9]{40}$/;
const positive = /^[1-9]\d*$/;

export async function admitExtensionSource(input, reader, options = {}) {
  assert.match(input.policy, fullSha);
  assert.equal(input.candidate, candidate, 'unexpected extension candidate');
  assert.equal(input.actor, owner, 'dispatch actor is not the owner');
  assert.equal(input.triggeringActor, owner, 'triggering actor is not the owner');
  assert.equal(input.repository, repository);
  assert.equal(input.event, 'workflow_dispatch');
  assert.equal(input.ref, 'refs/heads/main');
  assert.match(String(input.run), positive);
  assert.equal(String(input.attempt), '1', 'use a fresh reviewed exact-source dispatch');
  const api = '/repos/' + repository + '/';
  const runEndpoint = api + 'actions/runs/' + input.run;
  const readRun = options.readRun ?? (endpoint => reader.getJson(endpoint));
  const [main, pr, initialRun] = await Promise.all([
    reader.getJson(api + 'branches/main'),
    reader.getJson(api + 'pulls/' + pull),
    reader.getJson(runEndpoint),
  ]);
  const run = await confirmRunInProgress(initialRun, () => readRun(runEndpoint), options);
  assert.equal(main.protected, true, 'main is not protected');
  assert.equal(main.commit?.sha, input.policy, 'protected policy moved');
  assert.equal(pr.number, pull);
  assert.equal(pr.state, 'open');
  assert.equal(pr.base?.ref, 'main');
  assert.equal(pr.base?.repo?.full_name, repository);
  assert.equal(pr.head?.repo?.full_name, repository);
  assert.equal(pr.head?.sha, candidate, 'product PR head moved');
  assert.equal(String(run.id), String(input.run));
  assert.equal(run.run_attempt, 1);
  assert.equal(run.repository?.full_name, repository);
  assert.equal(run.head_repository?.full_name, repository);
  assert.equal(run.actor?.login, owner);
  assert.equal(run.triggering_actor?.login, owner);
  assert.equal(run.event, 'workflow_dispatch');
  assert.equal(run.path, '.github/workflows/' + workflow);
  assert.equal(run.head_branch, 'main');
  assert.equal(run.head_sha, input.policy);
  assert.equal(run.display_title, name);
  assert.equal(run.status, 'in_progress');

  // The workflow must also own a non-cancelling concurrency group. A past
  // successful exact-candidate dispatch requires receipt readback, not replay.
  for (const status of ['in_progress', 'queued', 'requested', 'waiting', 'pending', 'success']) {
    const response = await reader.getJson(api + 'actions/workflows/' + workflow +
      '/runs?event=workflow_dispatch&branch=main&status=' + status + '&per_page=100');
    assert.ok(Array.isArray(response.workflow_runs) && response.total_count <= 100 &&
      response.workflow_runs.length === response.total_count,
      'cannot establish a complete dispatch inventory');
    assert.ok(!response.workflow_runs.some(item =>
      item.display_title === name && String(item.id) !== String(input.run)),
      'another exact-candidate dispatch is active or already successful');
  }
  return { repository, pull, candidate, policy: input.policy, run: Number(input.run), attempt: 1 };
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  const { GITHUB_SHA: policy, CANDIDATE_SHA: candidate, GITHUB_ACTOR: actor,
    GITHUB_TRIGGERING_ACTOR: triggeringActor, GITHUB_REPOSITORY: repository,
    GITHUB_EVENT_NAME: event, GITHUB_REF: ref, GITHUB_RUN_ID: run, GITHUB_RUN_ATTEMPT: attempt } = process.env;
  console.log(JSON.stringify(await admitExtensionSource({
    policy,candidate,actor,triggeringActor,repository,event,ref,run,attempt,
  }, createTrustedReadContext(), {
    readRun: endpoint => createTrustedReadContext().getJson(endpoint),
  })));
}
