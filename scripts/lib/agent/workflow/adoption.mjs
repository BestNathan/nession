// Explicit, owner-authorized admission of an ordinary GitHub PR into V2.
import { parsePreMergeIssueNumbers } from '../../../requirement-acceptance.mjs';
import { createAdoptedLifecycleState, stableDigest } from './contract.mjs';

export const ADOPTION_REPOSITORY_ID = 1282055512;
const OWNER_ID = 26139217;
const REPOSITORY = 'BestNathan/nession';
const WORKFLOW = '.github/workflows/acceptance-agent-reconcile.yml';
const SHA = /^[a-f0-9]{40}$/;
const positive = (value) => Number.isSafeInteger(value) && value > 0;

export class AdoptionRejected extends Error {}

function deny(reason) {
  throw new AdoptionRejected('PR adoption: ' + reason);
}

export async function readOrdinaryPull({ fetchGitHub, issue, pull }) {
  const pr = await fetchGitHub('pulls/' + pull);
  return assertOrdinaryPull(pr, { issue, pull });
}

export function assertOrdinaryPull(pr, { issue, pull }) {
  if (pr?.number !== pull || pr.state !== 'open' || pr.draft !== false ||
      pr.merged !== false || pr.base?.ref !== 'main' ||
      pr.base?.repo?.id !== ADOPTION_REPOSITORY_ID ||
      pr.head?.repo?.id !== ADOPTION_REPOSITORY_ID ||
      !SHA.test(pr.head?.sha ?? '') || !SHA.test(pr.base?.sha ?? '') ||
      pr.user?.type !== 'User' || !positive(pr.user.id) ||
      typeof pr.head.ref !== 'string' || !pr.head.ref ||
      pr.head.ref === 'main' || pr.head.ref.startsWith('agent/') ||
      pr.performed_via_github_app != null) {
    deny('requires an open, ready, same-repository human PR to main');
  }
  const links = parsePreMergeIssueNumbers(pr.body, 'BestNathan', 'nession', pr.title);
  if (links.length !== 1 || links[0] !== issue) deny('requires exactly one matching linked Issue');
  return pr;
}

export function assertAdoptedPull(pr, state) {
  assertOrdinaryPull(pr, { issue: state.issue, pull: state.pr.number });
  if (pr.user.id !== state.adoption.author_id || pr.head.sha !== state.pr.head_sha ||
      pr.base.sha !== state.pr.base_sha) deny('adopted PR binding changed');
  return pr;
}

export async function adoptOrdinaryPull({
  fetchGitHub, store, registry, issue, pull, head, base, runId, attempt, policySha, now,
}) {
  if (![issue, pull, runId, attempt].every(positive) ||
      ![head, base, policySha].every((sha) => SHA.test(sha ?? ''))) {
    deny('requires Issue, PR, exact head/base and a trusted Run');
  }
  const run = await fetchGitHub('actions/runs/' + runId + '/attempts/' + attempt);
  if (run?.id !== runId || run.run_attempt !== attempt || run.path !== WORKFLOW ||
      run.event !== 'workflow_dispatch' || run.head_branch !== 'main' ||
      run.repository?.id !== ADOPTION_REPOSITORY_ID ||
      run.head_repository?.id !== ADOPTION_REPOSITORY_ID || run.head_sha !== policySha ||
      run.actor?.id !== OWNER_ID || run.triggering_actor?.id !== OWNER_ID) {
    deny('requires an authenticated owner dispatch on main');
  }
  const operation_id = stableDigest([ADOPTION_REPOSITORY_ID, issue, pull, head, base, policySha]);
  const loaded = await store.load(issue);
  const prior = loaded.state;
  const replayed = (state) => state?.adoption?.operation_id === operation_id &&
    (state.blocker?.reason !== 'adopted_pr_binding_changed' ||
      state.start.authority_run_id === runId);
  if (replayed(prior)) {
    return { issue, pull, operation_id, version: loaded.version, replayed: true };
  }
  if (prior != null &&
      (prior.adoption?.repository_id !== ADOPTION_REPOSITORY_ID || prior.pr?.number !== pull ||
       prior.blocker?.reason !== 'adopted_pr_binding_changed' ||
       prior.transitions.some((event) => event.kind === 'adoption' && event.run_id === runId))) {
    deny('Issue already owns a lifecycle');
  }

  const record = await fetchGitHub('issues/' + issue);
  if (record?.number !== issue || record.state !== 'open' || record.pull_request != null ||
      record.repository_url !== 'https://api.github.com/repos/' + REPOSITORY) {
    deny('linked Issue must be open in the same repository');
  }
  const pr = await readOrdinaryPull({ fetchGitHub, issue, pull });
  const main = await fetchGitHub('branches/main');
  if (pr.head.sha !== head || pr.base.sha !== base ||
      base !== policySha || main?.protected !== true || main.commit?.sha !== policySha) {
    deny('PR head or protected main changed; refresh the requested binding');
  }
  const comparison = await fetchGitHub('compare/' + base + '...' + head + '?per_page=1');
  if (comparison?.status !== 'ahead' || comparison.merge_base_commit?.sha !== base) {
    deny('PR head must include the exact protected main base');
  }
  const state = createAdoptedLifecycleState({
    registry, issue, now,
    authority: {
      repository: REPOSITORY, event: 'workflow_dispatch', permission: 'write',
      ref: 'refs/heads/main', run_id: runId,
    },
    adoption: {
      repository_id: ADOPTION_REPOSITORY_ID, pull_number: pull, author_id: pr.user.id,
      requester_id: OWNER_ID, policy_sha: policySha, operation_id, run_attempt: attempt,
    },
    head_sha: head, base_sha: base,
  }, prior);
  const written = await store.cas(state, loaded.version);
  if (written.conflict) {
    const current = await store.load(issue);
    if (replayed(current.state)) {
      return { issue, pull, operation_id, version: current.version, replayed: true };
    }
    deny('Store changed; retry the same operation after checking ownership');
  }
  return { issue, pull, operation_id, version: written.version, store_commit: written.commit_sha };
}

// A prequalified human's native review is observed separately from the hosted
// Reviewer verdict. Merely naming an account never grants a write capability.
export async function observeIndependentReview({ fetchGitHub, state, approvedId }) {
  if (!positive(approvedId) || approvedId === state.adoption.author_id) return null;
  const reviews = [];
  for (let page = 1; page <= 3; page++) {
    const entries = await fetchGitHub('pulls/' + state.pr.number + '/reviews?per_page=100&page=' + page);
    if (!Array.isArray(entries) || entries.length > 100) deny('unavailable review history');
    reviews.push(...entries);
    if (entries.length < 100) break;
    if (page === 3) deny('review history exceeds the observation bound');
  }
  // GitHub lists reviews chronologically. A later dismiss/change request
  // invalidates the effective approval; a plain comment does not replace it.
  const review = reviews.findLast((entry) => entry.user?.id === approvedId &&
    ['APPROVED', 'CHANGES_REQUESTED', 'DISMISSED'].includes(entry.state));
  const submittedAt = Date.parse(review?.submitted_at ?? '');
  if (review?.state !== 'APPROVED' || review.user.type !== 'User' ||
      review.commit_id !== state.pr.head_sha || !positive(review.id) ||
      !positive(submittedAt) || submittedAt < state.start.authorized_at ||
      !/^[a-zA-Z0-9-]{1,39}$/.test(review.user.login ?? '')) return null;
  const access = await fetchGitHub('collaborators/' + review.user.login + '/permission');
  if (access?.user?.id !== approvedId || !['admin', 'maintain', 'write'].includes(access.permission)) {
    return null;
  }
  assertAdoptedPull(await fetchGitHub('pulls/' + state.pr.number), state);
  return { id: review.id, reviewer_id: approvedId, head_sha: review.commit_id,
    base_sha: state.pr.base_sha, policy_sha: state.adoption.policy_sha,
    submitted_at: submittedAt };
}
