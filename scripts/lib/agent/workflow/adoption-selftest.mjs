import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { ADOPTION_REPOSITORY_ID, adoptOrdinaryPull, observeIndependentReview } from './adoption.mjs';
import { createRemoteStorePort } from './apply.mjs';
import { decideLifecycle, updateExecutionState } from './lifecycle.mjs';
import { prepareQwenReviewAdmission } from '../reviewer/prepare-admission.mjs';

const repo = { id: ADOPTION_REPOSITORY_ID };
const head = 'a'.repeat(40);
const base = 'b'.repeat(40);
const issue = 5411;
const pull = 5476;
const owner = { id: 26139217 };
const pr = {
  number: pull, state: 'open', draft: false, merged: false, body: 'Refs #5411',
  head: { sha: head, repo, ref: 'fix/chrome' }, base: { sha: base, repo, ref: 'main' },
  user: { type: 'User', id: owner.id },
};
const run = {
  id: 90, run_attempt: 1, path: '.github/workflows/acceptance-agent-reconcile.yml',
  event: 'workflow_dispatch', head_branch: 'main', repository: repo, head_repository: repo,
  head_sha: base, actor: owner, triggering_actor: owner,
};
const issueFact = (number) => ({
  number, state: 'open', repository_url: 'https://api.github.com/repos/BestNathan/nession',
});
const facts = {
  'actions/runs/90/attempts/1': run,
  'pulls/5476': pr,
  'issues/5411': issueFact(issue),
  'issues/5451': issueFact(5451),
  'branches/main': { protected: true, commit: { sha: base } },
  ['compare/' + base + '...' + head + '?per_page=1']: {
    status: 'ahead', merge_base_commit: { sha: base },
  },
};
const registry = JSON.parse(readFileSync('automation/agents/registry.json', 'utf8'));
const input = (store, overrides = {}) => ({
  store, registry, issue, pull, head, base, runId: 90, attempt: 1, policySha: base,
  now: 1000,
  fetchGitHub: async (route) => {
    assert.ok(route in facts, route);
    return structuredClone(Object.hasOwn(overrides, route) ? overrides[route] : facts[route]);
  },
});

const root = mkdtempSync(path.join(os.tmpdir(), 'nession-adoption-'));
const git = (...args) => execFileSync('git', args, { cwd: root, stdio: 'pipe' });
try {
  git('init', '-q');
  git('-c', 'user.name=fixture', '-c', 'user.email=fixture@example.org',
    'commit', '--allow-empty', '-qm', 'bootstrap');
  git('branch', 'agent-store');
  const remote = 'file://' + root;
  const first = createRemoteStorePort({ remote });
  const second = createRemoteStorePort({ remote });
  try {
    for (const [bad, error] of [
      [{ 'actions/runs/90/attempts/1': { ...run, triggering_actor: { id: 3 } } }, /owner dispatch/],
      [{ 'pulls/5476': { ...pr, draft: true } }, /open, ready/],
      [{ 'pulls/5476': { ...pr, state: 'closed' } }, /open, ready/],
      [{ 'pulls/5476': { ...pr, head: { ...pr.head, repo: { id: 7 } } } }, /same-repository/],
      [{ 'pulls/5476': { ...pr, base: { ...pr.base, ref: 'staging' } } }, /same-repository/],
      [{ 'pulls/5476': { ...pr, user: { type: 'Bot', id: 30 } } }, /human PR/],
      [{ 'pulls/5476': { ...pr, body: 'Refs #5411\nRefs #5451' } }, /exactly one/],
      [{ 'branches/main': { protected: true, commit: { sha: head } } }, /protected main changed/],
    ]) {
      await assert.rejects(adoptOrdinaryPull(input(first, bad)), error);
    }
    const results = await Promise.all([
      adoptOrdinaryPull(input(first)), adoptOrdinaryPull(input(second)),
    ]);
    assert.equal(results.filter(result => result.replayed === true).length, 1);
    assert.equal(results[0].operation_id, results[1].operation_id);
    const changedLink = input(second, { 'pulls/5476': { ...pr, body: 'Refs #5451' } });
    await assert.rejects(adoptOrdinaryPull({ ...changedLink, issue: 5451 }), /already belongs/);
  } finally {
    await first.close();
    await second.close();
  }

  const restarted = createRemoteStorePort({ remote });
  try {
    assert.equal((await adoptOrdinaryPull(input(restarted))).replayed, true);
    const { state } = await restarted.load(issue);
    assert.equal(state.phase, 'ci_checking');
    assert.equal(state.outbox.length, 0);
    assert.equal(state.transitions.filter(t => t.kind === 'publisher' || t.kind === 'developer').length, 0);

    const ci = {
      verified: true, head_sha: head, obligation_sha256: '1'.repeat(64),
      status: 'pass', digest: '2'.repeat(64), checks: [], observed_at: 1001,
    };
    const observe = (current, patch) => decideLifecycle(current, {
      issue, state_version: current.version, observed_at: 1002,
      wake: { source: 'manual', reason: 'fixture', correlation_id: null },
      pr: state.pr, ci, ...patch,
    });
    assert.equal(observe(state, { ci: null }).nextState, null);
    const review = observe(state, {}).nextState;
    assert.equal(review.outbox.length, 1);
    assert.equal(review.outbox[0].role, 'reviewer');
    assert.equal(review.outbox[0].sha, head);
    assert.equal(observe(state, {}).nextState.outbox[0].id, review.outbox[0].id);
    assert.equal((await restarted.cas(review, 1)).version, 2);
    assert.equal(observe(review, { pr: { ...state.pr, base_sha: head } }).nextState.phase, 'blocked');
    assert.equal(observe(review, { pr: { ...state.pr, head_sha: base } }).nextState.outbox[0].status, 'cancelled');
    assert.equal(observe(review, { pr: { ...state.pr, state: 'closed' } }).nextState.phase, 'blocked');
    const reviewerId = 42;
    const native = { id: 500, user: { id: reviewerId, login: 'fixture-reviewer', type: 'User' },
      commit_id: head, state: 'APPROVED', submitted_at: '2026-12-17T00:00:00Z' };
    const reviewRoutes = {
      'pulls/5476/reviews?per_page=100&page=1': [native],
      'collaborators/fixture-reviewer/permission': { permission: 'write', user: native.user },
      'pulls/5476': pr,
    };
    assert.equal(await observeIndependentReview({
      state, approvedId: state.adoption.author_id, fetchGitHub: () => assert.fail('self approval queried'),
    }), null);
    const nativeReceipt = await observeIndependentReview({
      state, approvedId: reviewerId, fetchGitHub: async (route) => reviewRoutes[route],
    });
    assert.equal(nativeReceipt.id, 500);
    reviewRoutes['pulls/5476/reviews?per_page=100&page=1'] = [{ ...native, state: 'DISMISSED' }];
    assert.equal(await observeIndependentReview({
      state, approvedId: reviewerId, fetchGitHub: async (route) => reviewRoutes[route],
    }), null);
    const changedPolicy = observe(review, { ci: { ...ci, digest: '3'.repeat(64) } }).nextState;
    assert.equal(changedPolicy.outbox[0].status, 'cancelled');
    assert.equal(changedPolicy.phase, 'ci_checking');
    const reviewAction = review.outbox[0];
    const ticket = 'fixture-ticket';
    const ticketHash = createHash('sha256').update(ticket).digest('hex');
    const dispatching = updateExecutionState(review, reviewAction.id, {
      status: 'dispatching', adopted_dispatch_sha256: ticketHash, attempts: 1,
      receipt: { status: 'prepared', dispatch_id: reviewAction.id,
        issuer_run_id: 100, ticket_sha256: ticketHash },
    }, 1003);
    await restarted.cas(dispatching, 2);
    const tree = '4'.repeat(40);
    const blob = '5'.repeat(40);
    const file = 'scripts/ci/chrome-linux-canary/run.sh';
    const reviewerFacts = {
      'pulls/5476': { ...pr, changed_files: 1 },
      ['commits/' + head]: { sha: head, commit: { tree: { sha: tree } } },
      ['git/trees/' + tree + '?recursive=1']: {
        sha: tree, truncated: false, tree: [{ path: file, type: 'blob', mode: '100644', sha: blob }],
      },
      'pulls/5476/files?per_page=100': [{ filename: file, status: 'modified', sha: blob }],
      'issues/5411': { ...issueFact(issue),
        body: '## Success Criteria\n- [ ] SC-01 Verify archive extraction.' },
      ['contents/' + file + '?ref=' + base]: {
        encoding: 'base64', content: Buffer.from('fixture').toString('base64'), size: 7,
      },
    };
    const reviewInput = {
      storeRoot: restarted.checkoutPath, issue, actionId: reviewAction.id,
      fetcher: async (route) => reviewerFacts[route],
      dispatch: { actor: 'github-actions[bot]', attempt: 1, runId: 101, policySha: base, ticket },
    };
    const admitted = await prepareQwenReviewAdmission(reviewInput);
    assert.equal(admitted.pr_number, pull);
    assert.equal(admitted.target_sha, head);
    assert.equal(admitted.review_action_id, reviewAction.id);
    assert.equal(admitted.publisher_run_id, undefined);
    await assert.rejects(prepareQwenReviewAdmission({
      ...reviewInput, dispatch: { ...reviewInput.dispatch, ticket: 'different-ticket' },
    }), /matching CI-bound Reviewer dispatch/);

    const closed = observe(dispatching, { pr: { ...state.pr, state: 'closed' } }).nextState;
    await restarted.cas(closed, 3);
    assert.equal((await adoptOrdinaryPull(input(restarted))).replayed, true);
    facts['actions/runs/91/attempts/1'] = { ...run, id: 91 };
    const reopened = await adoptOrdinaryPull({ ...input(restarted), runId: 91 });
    assert.equal(reopened.version, 5);
    const rebound = (await restarted.load(issue)).state;
    assert.equal(rebound.thread.id, state.thread.id);
    assert.equal(rebound.thread.fencing_generation, 2);
    assert.equal(rebound.outbox[0].status, 'cancelled');
    assert.equal(rebound.transitions.filter(t => t.kind === 'adoption').length, 2);
    assert.notEqual(observe(rebound, {}).nextState.outbox.at(-1).id, review.outbox[0].id);
  } finally {
    await restarted.close();
  }
} finally {
  rmSync(root, { recursive: true, force: true });
}
console.log('agent workflow adoption selftest: OK');
