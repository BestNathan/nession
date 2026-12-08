#!/usr/bin/env node
// Formats trusted completion comments and reauthenticates them for deployed Cases.
import { readFileSync, writeFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

import { parseContents } from './acceptance-staging-history-proof.mjs';
import { githubFetcher } from './lib/agent/github-read.mjs';
import { REPOSITORY, validateStoredRecord } from './deployment-attestation-ingest.mjs';
import { ISSUE_ALLOCATION_ID } from './issue-environment-contract.mjs';
import { requireIssueEnvironmentTopology } from './development-environment-topology.mjs';
import { ISSUE_ENVIRONMENT_PLATFORM_OPERATOR_ID } from './issue-environment-platform-receipt.mjs';

const SHA = /^[a-f0-9]{40}$/;
const RECORD_PATH = /^runs\/\d{4}-\d{2}-\d{2}\/\d+-\d+\/deployment\/[a-z][a-z0-9-]{0,62}\.json$/;
const ACTIONS_BOT = 41898282;
const RELEASE_WORKFLOW = '.github/workflows/deploy-issue-environment.yml';
const EXECUTION = /^[a-f0-9]{64}$/;
const UID = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/;
const positive = value => Number.isSafeInteger(value) && value > 0;
const contentsAt = (path, sha) => 'contents/' + path + '?ref=' + sha;

export function issueEnvironmentFeedback(record, storeRevision) {
  const { item, source, record_path, execution_id } = validateStoredRecord(record);
  const issue = item.issue_deployment;
  if (!issue) return null;
  if (typeof storeRevision !== 'string' || !SHA.test(storeRevision)) {
    throw new Error('Issue deployment feedback requires the protected immutable Store revision');
  }
  const base = 'https://github.com/' + REPOSITORY;
  const marker = '<!-- nession:issue-deployment:' + execution_id + ' -->';
  return {
    issue_number: issue.issue_number,
    observed_at: item.observed_at,
    marker,
    body: [
      'Deployment in `' + item.environment_id + '` passed startup and health for `' + item.source_sha + '`.',
      '',
      '- Allocation `' + issue.allocation_id + '`',
      '- GitOps revision `' + item.gitops_revision + '`',
      '- [Deploy / Identity attempt](' + base + '/actions/runs/' + source.run_id +
        '/attempts/' + source.run_attempt + ')',
      '- [Immutable deployment evidence](' + base + '/blob/' + storeRevision + '/' + record_path + ')',
      '',
      marker,
    ].join('\n'),
  };
}

async function trustedFeedbackRevision(comment, record, storeRevision, get) {
  const { record_path, execution_id } = validateStoredRecord(record);
  const base = 'https://github.com/' + REPOSITORY + '/blob/';
  const link = comment.body.split('](' + base)[1]?.split('/')[0];
  if (typeof link !== 'string' || !SHA.test(link) ||
      comment.body !== issueEnvironmentFeedback(record, link).body) return null;
  if (link !== storeRevision) {
    const comparison = await get('compare/' + link + '...' + storeRevision + '?per_page=1');
    if (comparison?.status !== 'ahead' || comparison.merge_base_commit?.sha !== link) {
      throw new Error('Issue feedback did not link to an ancestor of the protected Store');
    }
  }
  const linked = parseContents(await get(contentsAt(record_path, link)), record_path);
  if (validateStoredRecord(linked).execution_id !== execution_id) {
    throw new Error('Issue feedback linked to a different immutable Store execution');
  }
  return link;
}

export async function readIssueEnvironmentFeedback(record, { get, storeRevision }) {
  const { item, execution_id } = validateStoredRecord(record);
  if (!item.issue_deployment) return null;
  const { issue_number } = item.issue_deployment;
  const { marker } = issueEnvironmentFeedback(record, storeRevision);
  const issueUrl = 'https://api.github.com/repos/' + REPOSITORY + '/issues/' + issue_number;
  const comments = await get('issues/' + issue_number + '/comments?since=' +
    encodeURIComponent(item.observed_at) + '&per_page=100');
  if (!Array.isArray(comments) || comments.length >= 100) {
    throw new Error('Issue completion feedback exceeds the bounded comment read');
  }
  const matches = [];
  for (const comment of comments) {
    if (comment?.user?.id !== ACTIONS_BOT || comment.user.login !== 'github-actions[bot]' ||
        comment.user.type !== 'Bot' || comment.issue_url !== issueUrl || !positive(comment.id) ||
        !(Date.parse(comment.created_at) >= Date.parse(item.observed_at)) ||
        typeof comment.body !== 'string' || !comment.body.endsWith(marker)) continue;
    const feedbackRevision = await trustedFeedbackRevision(comment, record, storeRevision, get);
    if (feedbackRevision) matches.push({
      comment_id: comment.id, issue_number, execution_id,
      gitops_revision: item.gitops_revision, store_revision: feedbackRevision,
    });
    if (matches.length > 1) throw new Error('ambiguous authenticated Issue deployment completion feedback');
  }
  return matches[0] ?? null;
}

// The later deployment pins the trusted GitOps tree that already contains
// the release receipt. Prior and current execution identities come from the
// immutable Store. A missing witness remains Pending for the deployed Case.
export async function readIssueEnvironmentReallocation(prior, current, get) {
  if (!prior || !current || prior.environment_id !== current.environment_id || prior.issue_number === current.issue_number ||
      !positive(prior.issue_number) || !positive(current.issue_number) ||
      !ISSUE_ALLOCATION_ID.test(prior.allocation_id ?? '') || !ISSUE_ALLOCATION_ID.test(current.allocation_id ?? '') ||
      prior.allocation_id === current.allocation_id || !EXECUTION.test(prior.execution_id ?? '') ||
      !SHA.test(prior.source_sha ?? '') || !SHA.test(prior.gitops_revision ?? '') ||
      !SHA.test(current.gitops_revision ?? '') || prior.result !== 'success' || current.result !== 'success' ||
      !(Date.parse(prior.observed_at) < Date.parse(current.observed_at))) return null;

  const path = 'environments/issue-environment-releases/' + prior.allocation_id + '.json';
  let archived;
  try { archived = parseContents(await get(contentsAt(path, current.gitops_revision)), path); }
  catch (error) {
    if (error.message?.endsWith(' (404)')) return null;
    throw error;
  }
  const topology = requireIssueEnvironmentTopology(current.environment_id);
  const source = archived?.platform_proof;
  const identities = [archived?.cleanup_job_uid, archived?.cleanup_pod_uid,
    archived?.credential_job_uid, archived?.credential_pod_uid];
  if (archived?.schema_version !== 1 || archived.kind !== 'nession_issue_environment_release' ||
      archived.environment_id !== current.environment_id || archived.owner_issue !== prior.issue_number ||
      archived.allocation_id !== prior.allocation_id || archived.claim_uid !== topology.claim_uid ||
      archived.volume_uid !== topology.volume_uid || archived.volume_name !== topology.volume_name ||
      !SHA.test(archived.release_revision ?? '') || !SHA.test(archived.observed_gitops_revision ?? '') ||
      !/^sha256:[a-f0-9]{64}$/.test(archived.credential_transition_id ?? '') ||
      !identities.every(id => UID.test(id ?? '')) || new Set(identities).size !== identities.length ||
      !['workloads_removed', 'data_reset', 'access_revoked', 'evidence_retained'].every(field => archived[field] === true) ||
      !Array.isArray(archived.retained_deployments) || !archived.retained_deployments.some(item =>
        item.execution_id === prior.execution_id && item.source_sha === prior.source_sha && item.gitops_revision === prior.gitops_revision) ||
      source?.repository !== REPOSITORY || !positive(source.run_id) || !positive(source.workflow_id) ||
      source.run_attempt !== 1 || !SHA.test(source.head_sha ?? '') || !EXECUTION.test(source.receipt_sha256 ?? '') ||
      !(Date.parse(prior.observed_at) <= Date.parse(source.observed_at)) ||
      !(Date.parse(source.observed_at) <= Date.parse(current.observed_at))) return null;

  const [closed, run] = await Promise.all([
    get('issues/' + prior.issue_number), get('actions/runs/' + source.run_id + '/attempts/1'),
  ]);
  if (closed?.number !== prior.issue_number || closed.state !== 'closed' || closed.pull_request ||
      !(Date.parse(prior.observed_at) <= Date.parse(closed.closed_at)) ||
      !(Date.parse(closed.closed_at) <= Date.parse(source.observed_at)) ||
      run?.id !== source.run_id || run.run_attempt !== 1 || run.workflow_id !== source.workflow_id ||
      run.path !== RELEASE_WORKFLOW || run.event !== 'workflow_dispatch' ||
      source.actor_id !== ISSUE_ENVIRONMENT_PLATFORM_OPERATOR_ID || run.actor?.id !== source.actor_id ||
      run.triggering_actor?.id !== source.actor_id || run.head_repository?.full_name !== REPOSITORY ||
      run.head_sha !== source.head_sha || run.head_branch !== 'main' || run.repository?.full_name !== REPOSITORY ||
      run.status !== 'completed' || run.conclusion !== 'success') return null;

  return {
    closed_issue: prior.issue_number, closed_at: closed.closed_at, released_allocation: prior.allocation_id,
    retained_execution_id: prior.execution_id, reallocated_issue: current.issue_number,
    replacement_allocation: current.allocation_id, release_revision: archived.release_revision,
    observed_gitops_revision: archived.observed_gitops_revision,
    archive_revision: current.gitops_revision, archive_path: path, release_run_id: source.run_id,
    cleanup_job_uid: archived.cleanup_job_uid, cleanup_pod_uid: archived.cleanup_pod_uid,
    credential_job_uid: archived.credential_job_uid, credential_pod_uid: archived.credential_pod_uid,
    workloads_removed: true, data_reset: true, access_revoked: true, evidence_retained: true,
  };
}

async function prepareBinding(file, storeRevision, env) {
  const binding = JSON.parse(readFileSync(file, 'utf8'));
  if (!binding.snapshot?.issue_deployment) return;
  const { attestation_path: path } = binding;
  if (env.GITHUB_REPOSITORY !== REPOSITORY || env.GITHUB_REF !== 'refs/heads/main' ||
      typeof path !== 'string' || !RECORD_PATH.test(path) ||
      typeof storeRevision !== 'string' || !SHA.test(storeRevision)) {
    throw new Error('Issue feedback preparation requires trusted main and a pinned Store binding');
  }
  const get = githubFetcher(env.GH_TOKEN || env.GITHUB_TOKEN);
  const record = parseContents(await get(contentsAt(path, storeRevision)), path);
  const { item, execution_id } = validateStoredRecord(record);
  if (item.source_sha !== binding.source_sha || item.environment_id !== binding.environment_id ||
      item.gitops_revision !== binding.gitops_revision || execution_id !== binding.attestation_execution_id ||
      execution_id !== binding.snapshot.issue_deployment.execution_id) {
    throw new Error('Issue feedback Store record does not match the selected binding');
  }
  const { build, source_sha: sourceSha } = item;
  const mainSha = build.head_sha;
  let sourceOutsideBuildMain = false;
  if (sourceSha !== mainSha) {
    const comparison = await get('compare/' + sourceSha + '...' + mainSha + '?per_page=1');
    if (!['ahead', 'behind', 'diverged'].includes(comparison?.status) ||
        !SHA.test(comparison.merge_base_commit?.sha ?? '')) {
      throw new Error('Issue feedback cannot establish the deployment source relation to build main');
    }
    sourceOutsideBuildMain = comparison.merge_base_commit.sha !== sourceSha;
  }
  const feedback = await readIssueEnvironmentFeedback(record, { get, storeRevision });
  if (feedback) {
    binding.snapshot.issue_feedback = feedback;
    binding.snapshot.issue_source_outside_build_main = sourceOutsideBuildMain;
  }
  const reallocation = await readIssueEnvironmentReallocation(
    binding.prior_issue_allocation, binding.snapshot.issue_deployment, get,
  );
  delete binding.prior_issue_allocation;
  if (reallocation) binding.snapshot.issue_reallocation = reallocation;
  writeFileSync(file, JSON.stringify(binding, null, 2) + '\n');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const args = process.argv.slice(2);
    if (args[0] === 'prepare' && args.length === 3) {
      await prepareBinding(args[1], args[2], process.env);
    } else if (args[0] && args.length === 2) {
      const [file, storeRevision] = args;
      console.log(JSON.stringify(issueEnvironmentFeedback(JSON.parse(readFileSync(file, 'utf8')), storeRevision)));
    } else {
      throw new Error('usage: issue-environment-feedback.mjs [prepare] RECORD_OR_BINDING_FILE STORE_REVISION');
    }
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
