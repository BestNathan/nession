#!/usr/bin/env node
// Reconstruct the *original* trusted GitHub Issue comment for domain work.
// workflow_dispatch's bot actor is never treated as the author of /audit or /accept.
import assert from 'node:assert/strict';
import { writeFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { parseCommand, commandPlan, siteConfigSourceKind } from './github-comment-command.mjs';
import { resolveAcceptComment } from './issue-lifecycle-reconcile.mjs';

const REPO = 'BestNathan/nession';
const TRUSTED = new Set(['OWNER', 'MEMBER', 'COLLABORATOR']);
export function verifiedSource(kind, repository, issueNumber, commentId, issue, comment) {
  const expected = kind === 'audit' ? 'audit' : kind === 'accept' ? 'accept' : null;
  if (!expected) throw Error('unknown trusted command kind');
  if (repository !== REPO || !Number.isSafeInteger(issueNumber) || issueNumber < 1 ||
      !Number.isSafeInteger(commentId) || commentId < 1) throw Error('invalid source identity');
  if (issue?.number !== issueNumber || issue.state !== 'open' || issue.pull_request ||
      issue.repository_url !== 'https://api.github.com/repos/' + REPO) throw Error('source is not an open native Issue');
  const command = parseCommand(comment?.body);
  if (command?.handler !== expected ||
      comment.id !== commentId ||
      comment.issue_url !== issue.repository_url + '/issues/' + issueNumber ||
      comment.user?.type !== 'User' || typeof comment.user?.login !== 'string' ||
      !/^[A-Za-z0-9][A-Za-z0-9-]{0,38}$/.test(comment.user.login) ||
      !TRUSTED.has(comment.author_association)) throw Error('unauthorized source comment');
  return {
    action: 'created',
    repository: { full_name: REPO },
    issue: { number: issueNumber, state: 'open' },
    sender: { login: comment.user.login },
    comment: {
      id: commentId, body: comment.body,
      author_association: comment.author_association,
      user: { type: 'User', login: comment.user.login },
    },
  };
}
async function api(path) {
  const token = process.env.GITHUB_TOKEN || process.env.GH_TOKEN;
  if (!token) throw Error('missing read-only Github token');
  const response = await fetch('https://api.github.com' + path, {
    headers: {
      'Accept': 'application/vnd.github+json',
      'Authorization': 'Bearer ' + token,
      'X-GitHub-Api-Version': '2022-11-28',
    },
  });
  if (!response.ok) throw Error('GitHub source lookup failed: ' + path + ' [' + response.status + ']');
  return response.json();
}

// E2E Full has a separate original-comment admission: an optional comment
// run-name must never be accepted as proof of a legitimate PR source.
export function verifiedPrSource(issueNumber, commentId, ref, sha, issue, comment, pr, permission) {
  if (!Number.isSafeInteger(issueNumber) || issueNumber < 1 ||
      !Number.isSafeInteger(commentId) || commentId < 1 ||
      !/^[0-9a-f]{40}$/.test(sha) || typeof ref !== 'string')
    throw Error('invalid PR comment source request');
  const event = {
    action: 'created',
    repository: { full_name: REPO },
    issue: { number: issueNumber, pull_request: { url: 'PR' } },
    sender: { login: comment?.user?.login },
    comment: { id: commentId, body: '/e2e full', user: comment?.user },
  };
  const plan = commandPlan(event, comment, issue, pr, permission);
  if (!plan || plan.handler !== 'e2e-full' ||
      plan.target_ref !== ref || plan.target_sha !== sha ||
      comment?.updated_at !== comment?.created_at)
    throw Error('unverified or stale PR comment source');
  return plan;
}
// #4918: a workflow_dispatch bot actor is never the requester. The deploy
// workflow re-reads the original human comment on trusted main and matches
// every typed dispatch input before any protected environment/credential job.
export function siteConfigSourceRequest({
  repository, ref, eventName, actor, sourceCommentId, sourceIssueNumber,
  sourceKind, action, environment, site, planRunId,
}) {
  if (repository !== REPO || ref !== 'refs/heads/main')
    throw Error('site-config source check must run on trusted main');
  if (!['push', 'schedule', 'workflow_dispatch'].includes(eventName))
    throw Error('unsupported site-config trigger');
  const commentValue = String(sourceCommentId ?? '');
  const issueValue = String(sourceIssueNumber ?? '');
  const kindValue = String(sourceKind ?? '');
  if (commentValue === '' && issueValue === '') {
    // A surface kind without an original comment would only shape the Run
    // identity, never a verified request; reject the inconsistent dispatch.
    if (kindValue !== '') throw Error('source kind requires an original comment');
    if (eventName === 'workflow_dispatch' && actor === 'github-actions[bot]')
      throw Error('unauthorized bot dispatch without an original comment');
    return { kind: 'manual' };
  }
  if (commentValue === '' || issueValue === '')
    throw Error('partial comment source identity');
  if (eventName !== 'workflow_dispatch' || actor !== 'github-actions[bot]')
    throw Error('comment dispatch must be a trusted-main Actions bot request');
  if (!/^[1-9][0-9]{0,15}$/.test(commentValue) || !/^[1-9][0-9]{0,15}$/.test(issueValue))
    throw Error('invalid comment source identity');
  if (kindValue !== 'issue' && kindValue !== 'pr')
    throw Error('invalid comment source kind');
  return {
    kind: 'comment', commentId: Number(commentValue), issueNumber: Number(issueValue),
    expected: {
      action: String(action ?? ''), environment: String(environment ?? ''),
      site: String(site ?? ''), plan_run_id: String(planRunId ?? ''),
      source_kind: kindValue,
    },
  };
}
export function verifiedSiteConfigPlan(issueNumber, commentId, expected, issue, comment, pr, permission) {
  const event = {
    action: 'created',
    repository: { full_name: REPO },
    issue: { number: issueNumber,
      ...(issue?.pull_request ? { pull_request: { url: 'PR' } } : {}) },
    sender: { login: comment?.user?.login },
    comment: { id: commentId, body: comment?.body, user: comment?.user },
  };
  const plan = commandPlan(event, comment, issue, pr, permission);
  if (!plan || plan.handler !== 'site-config' || plan.command !== comment?.body ||
      plan.issue_number !== issueNumber || plan.comment_id !== commentId ||
      plan.action !== expected?.action ||
      plan.environment !== expected?.environment ||
      plan.site !== expected?.site ||
      (plan.plan_run_id ?? '') !== (expected?.plan_run_id ?? '') ||
      siteConfigSourceKind(plan) !== (expected?.source_kind ?? ''))
    throw Error('unverified or stale site-config comment source');
  return plan;
}
async function verifySiteConfig() {
  const request = siteConfigSourceRequest({
    repository: process.env.GITHUB_REPOSITORY,
    ref: process.env.GITHUB_REF,
    eventName: process.env.GITHUB_EVENT_NAME,
    actor: process.env.GITHUB_ACTOR,
    sourceCommentId: process.env.SOURCE_COMMENT_ID,
    sourceIssueNumber: process.env.SOURCE_ISSUE_NUMBER,
    sourceKind: process.env.SOURCE_KIND,
    action: process.env.TARGET_ACTION,
    environment: process.env.TARGET_ENVIRONMENT,
    site: process.env.TARGET_SITE,
    planRunId: process.env.TARGET_PLAN_RUN_ID,
  });
  if (request.kind === 'manual') {
    console.log('No comment source bound; manual/push/schedule dispatch preserved');
    return;
  }
  const [issue, comment] = await Promise.all([
    api('/repos/' + REPO + '/issues/' + request.issueNumber),
    api('/repos/' + REPO + '/issues/comments/' + request.commentId),
  ]);
  let pr = null, permission;
  if (issue?.pull_request) {
    pr = await api('/repos/' + REPO + '/pulls/' + request.issueNumber);
    permission = comment.user?.login === 'BestNathan' &&
      comment.author_association === 'OWNER' ? 'admin' :
      (await api('/repos/' + REPO + '/collaborators/' +
        encodeURIComponent(comment.user?.login ?? '') + '/permission')).permission;
  } else {
    permission = (await api('/repos/' + REPO + '/collaborators/' +
      encodeURIComponent(comment.user?.login ?? '') + '/permission')).permission;
  }
  const plan = verifiedSiteConfigPlan(request.issueNumber, request.commentId,
    request.expected, issue, comment, pr, permission);
  console.log('Verified original /site-config ' + plan.action + ' ' + plan.environment +
    ' ' + plan.site + (plan.plan_run_id ? ' plan-run:' + plan.plan_run_id : '') +
    ' ' + siteConfigSourceKind(plan) + ' #' + request.issueNumber +
    ' comment:' + request.commentId);
}

async function verifyPr() {
  const [issueValue, commentValue, ref, sha] = process.argv.slice(3);
  const issueNumber = Number(issueValue), commentId = Number(commentValue);
  if (process.env.GITHUB_REPOSITORY !== REPO ||
      process.env.GITHUB_REF !== 'refs/heads/main' ||
      process.env.GITHUB_EVENT_NAME !== 'workflow_dispatch' ||
      process.env.GITHUB_ACTOR !== 'github-actions[bot]' ||
      !Number.isSafeInteger(issueNumber) || !Number.isSafeInteger(commentId))
    throw Error('untrusted PR comment dispatcher');
  const [issue, comment, pr] = await Promise.all([
    api('/repos/' + REPO + '/issues/' + issueNumber),
    api('/repos/' + REPO + '/issues/comments/' + commentId),
    api('/repos/' + REPO + '/pulls/' + issueNumber),
  ]);
  const permission = comment.user?.login === 'BestNathan' &&
    comment.author_association === 'OWNER' ? 'admin' :
    (await api('/repos/' + REPO + '/collaborators/' +
      encodeURIComponent(comment.user?.login ?? '') + '/permission')).permission;
  verifiedPrSource(issueNumber, commentId, ref, sha, issue, comment, pr, permission);
  console.log('Verified original PR /e2e full command #' + issueNumber +
    ' comment:' + commentId + ' @ ' + sha);
}

async function materialize() {
  const [kind, issueValue, commentValue, output] = process.argv.slice(3);
  const issueNumber = Number(issueValue), commentId = Number(commentValue);
  if (!Number.isSafeInteger(issueNumber) || !Number.isSafeInteger(commentId) || !output ||
      process.env.GITHUB_REPOSITORY !== REPO ||
      process.env.GITHUB_ACTOR !== 'github-actions[bot]' ||
      process.env.GITHUB_REF !== 'refs/heads/main') throw Error('untrusted command dispatcher');
  const [issue, comment] = await Promise.all([
    api('/repos/' + REPO + '/issues/' + issueNumber),
    api('/repos/' + REPO + '/issues/comments/' + commentId),
  ]);
  const event = verifiedSource(kind, REPO, issueNumber, commentId, issue, comment);
  writeFileSync(output, JSON.stringify(event), { mode: 0o600 });
  console.log('Reconstructed authorized ' + kind + ' request for Issue #' + issueNumber + ', comment ' + commentId);
}
function selfTest() {
  const issue = { number: 9, state: 'open', repository_url: 'https://api.github.com/repos/' + REPO };
  const comment = { id: 99, issue_url: issue.repository_url + '/issues/9',
    body: '/audit tree', user: { type: 'User', login: 'maintainer' }, author_association: 'COLLABORATOR' };
  assert.equal(verifiedSource('audit', REPO, 9, 99, issue, comment).comment.body, '/audit tree');
  assert.equal(verifiedSource('accept', REPO, 9, 99, issue, { ...comment, body: '/accept' }).sender.login, 'maintainer');
  const authorizedAccept = verifiedSource('accept', REPO, 9, 99, issue, { ...comment, body: '/accept' });
  assert.equal(resolveAcceptComment(authorizedAccept, REPO, authorizedAccept.sender.login).commentId, 99);
  assert.equal(resolveAcceptComment(authorizedAccept, REPO, 'github-actions[bot]'), null,
    'a bot-dispatched request cannot substitute its bot actor for the verified human');
  for (const change of [
    { comment: { ...comment, body: '/audit\nextra' } },
    { comment: { ...comment, body: '/accept' } },
    { comment: { ...comment, author_association: 'CONTRIBUTOR' } },
    { comment: { ...comment, user: { login: 'github-actions[bot]', type: 'Bot' } } },
    { comment: { ...comment, issue_url: issue.repository_url + '/issues/8' } },
    { issue: { ...issue, pull_request: { url: 'pr' } } },
    { issue: { ...issue, state: 'closed' } },
  ]) assert.throws(() => verifiedSource('audit', REPO, 9, 99,
    change.issue || issue, change.comment || comment), /unauthorized|not an open/);
  const prSha = 'a'.repeat(40);
  const pr = { number: 9, state: 'open', head: { sha: prSha, ref: 'feat/source',
    repo: { full_name: REPO } }, base: { sha: 'b'.repeat(40), ref: 'staging' } };
  const prIssue = { ...issue, pull_request: { url: 'PR' } };
  const prComment = { ...comment, body: '/e2e full',
    created_at: '2026-11-11T01:00:00Z',
    updated_at: '2026-11-11T01:00:00Z' };
  assert.equal(verifiedPrSource(9,99,'feat/source',prSha,prIssue,prComment,pr,'write').target_sha,prSha);
  assert.throws(() => verifiedPrSource(9,99,'feat/source','c'.repeat(40),prIssue,prComment,pr,'write'),
    /stale PR comment source/);
  assert.throws(() => verifiedPrSource(9,99,'feat/source',prSha,prIssue,
    { ...prComment, updated_at: '2026-11-11T01:01:00Z' },pr,'write'), /stale PR comment source/);
  assert.throws(() => verifiedPrSource(9,99,'feat/source',prSha,prIssue,prComment,pr,'read'),
    /stale PR comment source/);

  // #4918: dispatch identity, source identity and typed parameters all fail
  // closed before any protected Site Config job or credential is available.
  const sourceEnv = { repository: REPO, ref: 'refs/heads/main',
    eventName: 'workflow_dispatch', actor: 'github-actions[bot]', sourceKind: 'issue',
    action: 'plan', environment: 'staging', site: 'staging-server', planRunId: '' };
  assert.throws(() => siteConfigSourceRequest({ ...sourceEnv, sourceKind: '',
    sourceCommentId: '', sourceIssueNumber: '' }), /unauthorized bot dispatch/);
  assert.equal(siteConfigSourceRequest({ ...sourceEnv, eventName: 'push', sourceKind: '',
    actor: 'BestNathan', sourceCommentId: '', sourceIssueNumber: '' }).kind, 'manual');
  assert.equal(siteConfigSourceRequest({ ...sourceEnv, eventName: 'push', sourceKind: '',
    actor: 'github-actions[bot]', sourceCommentId: '', sourceIssueNumber: '' }).kind,
  'manual', 'bot pushes keep the existing main path trigger');
  assert.equal(siteConfigSourceRequest({ ...sourceEnv, eventName: 'schedule', sourceKind: '',
    actor: 'github-actions[bot]', sourceCommentId: '', sourceIssueNumber: '' }).kind, 'manual');
  assert.equal(siteConfigSourceRequest({ ...sourceEnv, eventName: 'workflow_dispatch',
    sourceKind: '', actor: 'BestNathan', sourceCommentId: '',
    sourceIssueNumber: '' }).kind, 'manual');
  for (const [change, pattern] of [
    [{ sourceCommentId: '', sourceIssueNumber: '', sourceKind: '' },
      /unauthorized bot dispatch/],
    [{ sourceCommentId: '99', sourceIssueNumber: '' }, /partial comment source/],
    [{ sourceCommentId: '', sourceIssueNumber: '9' }, /partial comment source/],
    [{ sourceIssueNumber: '9', sourceCommentId: '99', actor: 'BestNathan' }, /trusted-main Actions bot/],
    [{ sourceIssueNumber: '9', sourceCommentId: '99', eventName: 'push' }, /trusted-main Actions bot/],
    [{ sourceIssueNumber: '9', sourceCommentId: '99', ref: 'refs/heads/feat/x' }, /trusted main/],
    [{ sourceIssueNumber: '9', sourceCommentId: '99', repository: 'other/repo' }, /trusted main/],
    [{ eventName: 'pull_request_target', actor: 'BestNathan', sourceKind: '',
      sourceCommentId: '', sourceIssueNumber: '' }, /unsupported site-config trigger/],
    [{ sourceIssueNumber: '0', sourceCommentId: '99' }, /invalid comment source/],
    [{ sourceIssueNumber: '-1', sourceCommentId: '99' }, /invalid comment source/],
    [{ sourceIssueNumber: '9', sourceCommentId: '01' }, /invalid comment source/],
    [{ sourceIssueNumber: '9', sourceCommentId: 'abc' }, /invalid comment source/],
    [{ sourceIssueNumber: '9', sourceCommentId: '99', sourceKind: '' },
      /invalid comment source kind/],
    [{ sourceIssueNumber: '9', sourceCommentId: '99', sourceKind: 'pull_request' },
      /invalid comment source kind/],
    [{ sourceCommentId: '', sourceIssueNumber: '', sourceKind: 'issue' },
      /source kind requires an original comment/],
    [{ sourceCommentId: '', sourceIssueNumber: '', sourceKind: 'pr' },
      /source kind requires an original comment/],
  ]) assert.throws(() => siteConfigSourceRequest({ ...sourceEnv, ...change }), pattern);
  assert.deepEqual(siteConfigSourceRequest({ ...sourceEnv,
    sourceCommentId: '99', sourceIssueNumber: '9' }), {
    kind: 'comment', commentId: 99, issueNumber: 9,
    expected: { action: 'plan', environment: 'staging',
      site: 'staging-server', plan_run_id: '', source_kind: 'issue' },
  });
  const siteComment = { ...comment, body: '/site-config plan staging staging-server',
    created_at: '2026-12-03T01:00:00Z', updated_at: '2026-12-03T01:00:00Z' };
  const expected = { action: 'plan', environment: 'staging',
    site: 'staging-server', plan_run_id: '', source_kind: 'issue' };
  assert.equal(verifiedSiteConfigPlan(9, 99, expected, issue, siteComment, null, 'write')
    .handler, 'site-config');
  assert.throws(() => verifiedSiteConfigPlan(9, 99,
    { ...expected, site: 'staging-agent' }, issue, siteComment, null, 'write'),
  /unverified or stale/);
  assert.throws(() => verifiedSiteConfigPlan(9, 99, expected, issue,
    { ...siteComment, updated_at: '2026-12-03T01:00:01Z' }, null, 'write'),
  /unverified or stale/);
  assert.throws(() => verifiedSiteConfigPlan(9, 99, expected, issue,
    { ...siteComment, author_association: 'CONTRIBUTOR' }, null, 'write'),
  /unverified or stale/);
  assert.throws(() => verifiedSiteConfigPlan(9, 99, expected,
    { ...issue, state: 'closed' }, siteComment, null, 'write'), /unverified or stale/);
  const applyExpected = { action: 'apply', environment: 'staging',
    site: 'staging-server', plan_run_id: '47013044147', source_kind: 'issue' };
  const applyComment = { ...siteComment,
    body: '/site-config apply staging staging-server --plan-run 47013044147' };
  assert.throws(() => verifiedSiteConfigPlan(9, 99, applyExpected, issue,
    applyComment, null, 'write'), /unverified or stale/);
  assert.equal(verifiedSiteConfigPlan(9, 99, applyExpected, issue,
    { ...applyComment, author_association: 'OWNER' }, null, 'admin').action, 'apply');
  assert.throws(() => verifiedSiteConfigPlan(9, 99, expected, prIssue, siteComment, pr, 'write'),
    /unverified or stale/, 'a PR comment cannot satisfy an Issue-bound surface kind');
  assert.equal(verifiedSiteConfigPlan(9, 99, { ...expected, source_kind: 'pr' },
    prIssue, siteComment, pr, 'write').kind, 'pull_request');

  console.log('github-comment-source: source-bound Audit/Acceptance/PR positive and hostile fixtures passed');
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const mode = process.argv[2];
  if (mode === 'self-test') selfTest();
  else if (mode === 'materialize') await materialize();
  else if (mode === 'verify-pr') await verifyPr();
  else if (mode === 'verify-site-config') await verifySiteConfig();
  else throw Error('Usage: github-comment-source.mjs <self-test|materialize kind issue_number comment_id output|verify-pr issue_number comment_id ref sha|verify-site-config>');
}
