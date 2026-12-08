#!/usr/bin/env node
// Formats trusted completion comments and reauthenticates them for deployed Cases.
import { readFileSync, writeFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

import { parseContents } from './acceptance-staging-history-proof.mjs';
import { githubFetcher } from './lib/agent/github-read.mjs';
import { REPOSITORY, validateStoredRecord } from './deployment-attestation-ingest.mjs';

const SHA = /^[a-f0-9]{40}$/;
const RECORD_PATH = /^runs\/\d{4}-\d{2}-\d{2}\/\d+-\d+\/deployment\/[a-z][a-z0-9-]{0,62}\.json$/;
const ACTIONS_BOT = 41898282;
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
    writeFileSync(file, JSON.stringify(binding, null, 2) + '\n');
  }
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
