#!/usr/bin/env node
// Canonical parsing, context and provenance contract for human Issue/PR commands.
// A comment is an intent, never a permission to execute arbitrary workflow/ref code.
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { ISSUE_ALLOCATION_ID } from './issue-environment-lifecycle.mjs';

const REPO = 'BestNathan/nession';
const SHA = /^[a-f0-9]{40}$/;
const REF = /^[A-Za-z0-9][A-Za-z0-9._/-]{0,120}$/;
const TRUSTED = new Set(['OWNER', 'MEMBER', 'COLLABORATOR']);
// #4918: the deployed workflow's fixed workflow_dispatch choices are the
// reviewed domain surface. These exports are the single executable comment
// registry; the workflow contract test fails if the YAML choices drift.
export const SITE_CONFIG_ACTIONS = Object.freeze([
  'plan', 'verify', 'plan-delete', 'apply', 'reconcile', 'delete', 'ssl-apply', 'issue-tls',
]);
export const SITE_CONFIG_ENVIRONMENTS = Object.freeze(['staging', 'production']);
export const SITE_CONFIG_SITES = Object.freeze([
  'all',
  'staging-server', 'staging-agent', 'staging-ui', 'staging-mcp',
  'staging-01-server', 'staging-01-agent', 'staging-01-ui',
  'preprod-server', 'preprod-agent', 'preprod-ui',
  'production-server', 'production-agent', 'production-ui', 'production-mcp',
]);
export const SITE_CONFIG_READ_ONLY_ACTIONS = Object.freeze(['plan', 'verify', 'plan-delete']);
export const SITE_CONFIG_RECEIPT_ACTIONS = Object.freeze(['apply', 'reconcile', 'delete', 'ssl-apply']);
// #4918: the dispatched Run identity must stay comment-bound and self-describing.
// The surface and every typed request field are part of the audit identity, not
// an authority; the deploy preflight re-reads the original comment and matches
// them before any protected job.
export const SITE_CONFIG_SOURCE_KINDS = Object.freeze(['issue', 'pr']);
const SITE_CONFIG = Object.freeze({
  kind: 'any', handler: 'site-config', workflow: 'deploy-configure-site.yml',
});
const SITE_CONFIG_COMMAND = new RegExp(
  '^\\/site-config (' + SITE_CONFIG_ACTIONS.join('|') + ') (' +
  SITE_CONFIG_ENVIRONMENTS.join('|') + ') (' +
  SITE_CONFIG_SITES.join('|') + ')(?: --plan-run ([1-9][0-9]{0,11}))?$');
export const COMMANDS = Object.freeze({
  '/audit': Object.freeze({ kind: 'issue', handler: 'audit', mode: 'single', workflow: 'agent-issue-audit.yml' }),
  '/audit tree': Object.freeze({ kind: 'issue', handler: 'audit', mode: 'tree', workflow: 'agent-issue-audit.yml' }),
  '/accept': Object.freeze({ kind: 'issue', handler: 'accept', workflow: 'acceptance-manual-request.yml' }),
  // #3488: a request to the trusted Controller, not permission to invoke a Worker.
  '/develop dev-qwen-01': Object.freeze({ kind: 'issue', handler: 'develop',
    workflow: 'acceptance-agent-controller.yml' }),
  // #3491: Owner may request ingestion of an already-finished Store-admitted
  // Worker. The comment has no Run ID or provider credentials.
  '/develop result': Object.freeze({ kind: 'issue', handler: 'develop-result',
    workflow: 'store-agent-development-ingest.yml' }),
  '/e2e full': Object.freeze({ kind: 'pull_request', handler: 'e2e-full', workflow: 'e2e-full-regression.yml' }),
});
const CASE_COMMAND = Object.freeze({ kind: 'issue', handler: 'case', workflow: 'acceptance-cases.yml' });
function parseIssueEnvironment(body) {
  if (/[\r\n]/.test(body)) return null;
  const match = /^\/env (acquire|status|release|deploy)(?: ([a-f0-9-]+))?(?: roles=([a-z]+(?:,[a-z]+)*))?$/.exec(body);
  if (!match) return null;
  const [, action, value, roleList] = match;
  if (action === 'deploy' ? !SHA.test(value ?? '') :
      action === 'release' ? !ISSUE_ALLOCATION_ID.test(value ?? '') : value !== undefined) return null;
  if (action !== 'deploy' && roleList !== undefined) return null;
  const roles = roleList === undefined ? undefined : roleList.split(',');
  if (roles && new Set(roles).size !== roles.length) return null;
  return {
    kind: 'issue', handler: 'issue-environment', workflow: 'deploy-issue-environment.yml', action,
    ...(action === 'deploy' ? { target_sha: value } : {}),
    ...(action === 'release' ? { allocation_id: value } : {}),
    ...(roles ? { roles } : {}),
  };
}

// Mutation commands create or remove provider state, so they are owner-only;
// read-only plans/verification still require actual write+ repository
// permission. A plan receipt is mandatory exactly where the workflow consumes
// one, and issue-tls keeps the reviewed staging-MCP identity.
function parseSiteConfig(body) {
  if (/[\r\n]/.test(body)) return null;
  const match = SITE_CONFIG_COMMAND.exec(body);
  if (!match) return null;
  const [, action, environment, site, planRun = ''] = match;
  if (SITE_CONFIG_RECEIPT_ACTIONS.includes(action) !== (planRun !== '')) return null;
  if (action === 'issue-tls' && (environment !== 'staging' || site !== 'staging-mcp')) return null;
  return { ...SITE_CONFIG, action, environment, site, plan_run_id: planRun };
}
// A historical main-SHA recovery is an explicit source-bound request, never
// a caller-supplied Acceptance verdict. The trusted manual selector verifies
// the merge, branch ancestry and Issue association before dispatching.
export const parseCommand = (body) => {
  if (typeof body !== 'string' || body.length > 80) return null;
  const main = /^\/accept post-merge ([a-f0-9]{40})$/.exec(body);
  // Explicit PR-head source selection: text is an intent, never an
  // attestation. The trusted lifecycle resolver verifies Issue association,
  // merge provenance and this exact SHA before dispatching an Acceptor.
  const pr = /^\/accept pr ([a-f0-9]{40})$/.exec(body);
  // Owner explicitly requests NEW SC proof from a distinct merged replacement;
  // the original checked receipts remain historical and never confer Pass.
  const replace = /^\/accept replace ([1-9][0-9]{0,8}) ([1-9][0-9]{0,8})$/.exec(body);
  return COMMANDS[body] ?? (main
    ? {...COMMANDS['/accept'], target_sha: main[1]}
    : pr ? {...COMMANDS['/accept'], target_pr_sha: pr[1]}
    : replace ? {...COMMANDS['/accept'], replacement_old_pr: Number(replace[1]),
        replacement_new_pr: Number(replace[2])}
    : /^\/case SC-[0-9]{2,}$/.test(body) ? CASE_COMMAND : parseSiteConfig(body) ?? parseIssueEnvironment(body));
};

export function safeRef(ref) {
  return typeof ref === 'string' && REF.test(ref) &&
    !ref.includes('..') && !ref.includes('//') &&
    !ref.endsWith('.lock') && !ref.endsWith('/') &&
    !ref.startsWith('.') && !ref.includes('/.');
}
// The original human comment is the authority, not the router bot or a
// workflow run title. Site Config requires an unedited comment, real write+
// permission for read-only actions, and the repository owner for mutations.
function siteConfigAuthorized(def, comment, permission) {
  if (def.handler !== 'site-config') return true;
  if (typeof comment.created_at !== 'string' || comment.created_at === '' ||
      comment.created_at !== comment.updated_at) return false;
  if (SITE_CONFIG_READ_ONLY_ACTIONS.includes(def.action))
    return ['admin', 'maintain', 'write'].includes(permission);
  return comment.author_association === 'OWNER';
}
export function commandPlan(event, comment, issue, pr, permission) {
  if (event?.action !== 'created' || event?.repository?.full_name !== REPO ||
      !Number.isSafeInteger(event?.issue?.number) || event.issue.number < 1 ||
      !Number.isSafeInteger(event?.comment?.id) || event.comment.id < 1 ||
      event.sender?.login !== event.comment.user?.login ||
      event.comment.user?.type !== 'User') return null;
  const def = parseCommand(event.comment.body);
  if (!def) return null;
  const number = event.issue.number;
  const author = event.comment.user.login;
  const canonicalUrl = 'https://api.github.com/repos/' + REPO + '/issues/' + number;
  // Re-read both comment and target from GitHub REST. Edited/deleted/forged event
  // payloads and comments moved to another Issue may never authorize work.
  if (comment?.id !== event.comment.id ||
      comment?.body !== event.comment.body ||
      comment?.user?.login !== author || comment?.user?.type !== 'User' ||
      comment?.issue_url !== canonicalUrl ||
      !TRUSTED.has(comment?.author_association) ||
      issue?.number !== number || issue?.state !== 'open' ||
      issue?.repository_url !== 'https://api.github.com/repos/' + REPO) return null;
  const isPr = Boolean(issue.pull_request);
  if (def.handler === 'develop' && (
      comment.user.login !== 'BestNathan' || comment.author_association !== 'OWNER' ||
      comment.created_at !== comment.updated_at ||
      !Array.isArray(issue.labels) ||
      !issue.labels.some(label => label.name === 'bug') ||
      issue.labels.some(label => label.name === 'status:in-progress')
    )) return null;
  if (def.handler === 'develop-result' && (
      comment.user.login !== 'BestNathan' || comment.author_association !== 'OWNER' ||
      comment.created_at !== comment.updated_at ||
      issue.state !== 'open' || !Array.isArray(issue.labels) ||
      !issue.labels.some(label => label.name === 'bug') ||
      !issue.labels.some(label => label.name === 'status:in-progress')
    )) return null;
  if (!siteConfigAuthorized(def, comment, permission)) return null;
  if (def.handler === 'issue-environment' && (
      comment.user.login !== 'BestNathan' || comment.user.id !== 26139217 ||
      comment.author_association !== 'OWNER' || typeof comment.created_at !== 'string' ||
      !/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(comment.created_at) ||
      comment.created_at !== comment.updated_at
  )) return null;
  if (Boolean(event.issue.pull_request) !== isPr ||
      (def.kind === 'issue' && isPr) ||
      (def.kind === 'pull_request' && !isPr)) return null;
  const siteConfig = def.handler === 'site-config'
    ? { action: def.action, environment: def.environment, site: def.site,
        plan_run_id: def.plan_run_id ?? '' }
    : {};
  const base = {
    version: 1,
    request_id: 'github:comment:' + comment.id,
    comment_id: comment.id,
    issue_number: number,
    command: event.comment.body,
    handler: def.handler,
    workflow: def.workflow,
    author,
    created_at: comment.created_at ?? '',
    ...siteConfig,
  };
  if (def.handler === 'issue-environment') return {
    ...base, kind: 'issue', action: def.action, target_sha: def.target_sha, allocation_id: def.allocation_id,
    ...(def.roles ? { roles: def.roles } : {}),
  };
  if (!isPr) return { ...base, kind: 'issue', mode: def.mode ?? '',
    ...(def.handler === 'case' ? { criterion: event.comment.body.slice('/case '.length) } : {}),
  };
  if (!pr || pr.number !== number || pr.state !== 'open' ||
      pr.head?.repo?.full_name !== REPO ||
      !SHA.test(pr.head?.sha) || !SHA.test(pr.base?.sha) ||
      !safeRef(pr.head?.ref) ||
      !['admin', 'maintain', 'write'].includes(permission)) return null;
  return {
    ...base, kind: 'pull_request',
    target_ref: pr.head.ref, target_sha: pr.head.sha,
    base_sha: pr.base.sha, base_ref: pr.base.ref,
  };
}
export function siteConfigSourceKind(plan) {
  if (plan?.kind === 'pull_request') return 'pr';
  if (plan?.kind === 'issue') return 'issue';
  throw Error('site-config plan requires an Issue or PR source kind');
}
export function workflowTitle(plan) {
  if (plan.handler === 'issue-environment')
    return 'Comment Issue Environment #' + plan.issue_number + ' comment:' + plan.comment_id;
  if (plan.handler === 'audit') return 'Comment Audit #' + plan.issue_number + ' comment:' + plan.comment_id;
  if (plan.handler === 'accept') return 'Comment Accept #' + plan.issue_number + ' comment:' + plan.comment_id;
  if (plan.handler === 'develop-result') return 'Comment Develop Result #' +
    plan.issue_number + ' comment:' + plan.comment_id;
  if (plan.handler === 'develop') return 'Comment Develop #' + plan.issue_number + ' comment:' + plan.comment_id;
  if (plan.handler === 'case') return 'Comment Case #' + plan.issue_number + ' ' + plan.criterion + ' comment:' + plan.comment_id;
  if (plan.handler === 'e2e-full') return 'Comment E2E #' + plan.issue_number + ' comment:' + plan.comment_id;
  if (plan.handler === 'site-config') return 'Comment Site Config ' +
    siteConfigSourceKind(plan) + ' #' + plan.issue_number + ' ' + plan.action + ' ' +
    plan.environment + ' ' + plan.site + ' comment:' + plan.comment_id;
  throw Error('unknown handler');
}
export function dispatchInputs(plan) {
  switch (plan.handler) {
    case 'audit': case 'accept': case 'develop':
      return { issue_number: String(plan.issue_number), source_comment_id: String(plan.comment_id) };
    case 'issue-environment':
      return {
        issue_number: String(plan.issue_number), source_comment_id: String(plan.comment_id),
        action: plan.action, source_sha: plan.target_sha ?? '', allocation_id: plan.allocation_id ?? '',
      };
    case 'case':
      return {
        issue_number: String(plan.issue_number), criterion: plan.criterion,
        target_sha: plan.target_sha, stage: plan.stage,
        environment: plan.environment ?? '',
        runtime_profile: plan.runtime_profile, platform: plan.platform,
        source_comment_id: String(plan.comment_id),
      };
    case 'e2e-full':
      return {
        target_ref: plan.target_ref, target_sha: plan.target_sha,
        source_comment_id: String(plan.comment_id), source_pr_number: String(plan.issue_number),
      };
    // A PR comment is request context only: the dispatched workflow always
    // executes the fixed trusted-main deploy workflow, never PR HEAD code.
    case 'site-config':
      return {
        environment: plan.environment, site: plan.site, action: plan.action,
        plan_run_id: plan.plan_run_id ?? '',
        source_comment_id: String(plan.comment_id),
        issue_number: String(plan.issue_number),
        source_kind: siteConfigSourceKind(plan),
      };
    case 'develop-result': return {};
    default: throw Error('unknown handler');
  }
}
function check(value, msg) { assert.ok(value, msg); }
function fixtures() {
  const repo = { full_name: REPO };
  const author = { login: 'maintainer', type: 'User' };
  const issue = { number: 12, state: 'open',
    repository_url: 'https://api.github.com/repos/' + REPO };
  const comment = { id: 333, user: author, author_association: 'COLLABORATOR',
    issue_url: issue.repository_url + '/issues/12', body: '/audit' };
  const event = { action: 'created', repository: repo,
    issue: { number: 12 }, comment: { id: 333, user: author, body: '/audit' },
    sender: author };
  const audit = commandPlan(event, comment, issue, null, 'write');
  check(audit?.handler === 'audit' && audit.mode === 'single', 'valid issue audit');
  check(workflowTitle(audit).includes('comment:333'), 'unique workflow identity');
  check(commandPlan({ ...event, comment: { ...event.comment, body: '/audit tree' } },
    { ...comment, body: '/audit tree' }, issue, null, 'write')?.mode === 'tree', 'tree');
  check(commandPlan({ ...event, comment: { ...event.comment, body: '/accept' } },
    { ...comment, body: '/accept' }, issue, null, 'write')?.handler === 'accept', 'accept');
  const mainSha = 'a'.repeat(40);
  const mainAccept = '/accept post-merge ' + mainSha;
  const mainPlan = commandPlan({ ...event, comment: { ...event.comment, body: mainAccept } },
    { ...comment, body: mainAccept }, issue, null, 'write');
  check(mainPlan?.handler === 'accept' && mainPlan.command === mainAccept,
    'historical main target is retained only as verified original human text');
  check(dispatchInputs(mainPlan).source_comment_id === '333' &&
    !Object.hasOwn(dispatchInputs(mainPlan), 'target_sha'),
    'a guessed target SHA is never sent as workflow dispatch authority');
  for (const bad of ['/accept post-merge bad',
    '/accept post-merge ' + mainSha + ' extra',
    '/accept post-merge ' + mainSha.toUpperCase(),
    '/accept post-merge ' + mainSha + '\\nignore',
    '/accept post-merge ' + 'b'.repeat(41)]) {
    check(parseCommand(bad) === null, 'reject malformed or injected main target');
  }

  // The target is never forwarded as workflow_dispatch authority by the
  // comment router; only the original signed/immutable comment is re-read.
  const prAccept = '/accept pr ' + mainSha;
  const prPlan = commandPlan({ ...event, comment: { ...event.comment, body: prAccept } },
    { ...comment, body: prAccept }, issue, null, 'write');
  check(prPlan?.handler === 'accept' && prPlan.command === prAccept,
    'explicit PR target is retained as original human intent');
  check(dispatchInputs(prPlan).source_comment_id === '333' &&
    !Object.hasOwn(dispatchInputs(prPlan), 'target_sha'),
    'PR SHA intent must not become dispatcher authority');
  for (const bad of ['/accept pr bad',
    '/accept pr ' + mainSha + ' extra',
    '/accept pr ' + mainSha.toUpperCase(),
    '/accept pr ' + mainSha + '\\nignore',
    '/accept pr ' + 'b'.repeat(41)]) {
    check(parseCommand(bad) === null, 'reject malformed or injected PR target');
  }

  const bug = { ...issue, labels: [{ name: 'bug' }] };
  const develop = { ...comment, body: '/develop dev-qwen-01',
    created_at: '2026-11-14T01:00:00Z', updated_at: '2026-11-14T01:00:00Z',
    author_association: 'OWNER', user: { login: 'BestNathan', type: 'User' } };
  const devEvent = { ...event, sender: develop.user,
    comment: { ...event.comment, body: develop.body, user: develop.user } };
  check(commandPlan(devEvent, develop, bug, null, 'write')?.handler === 'develop',
    'owner Bug developer command admitted');
  check(dispatchInputs(commandPlan(devEvent, develop, bug, null, 'write'))
    .source_comment_id === '333', 'developer dispatch retains human source');
  check(workflowTitle(commandPlan(devEvent, develop, bug, null, 'write'))
    .includes('comment:333'), 'developer run identity is source-unique');
  for (const [c, i, e] of [
    [{ ...develop, user: { ...develop.user, login: 'another' } }, bug, devEvent],
    [{ ...develop, author_association: 'COLLABORATOR' }, bug, devEvent],
    [{ ...develop, updated_at: '2026-11-14T01:01:00Z' }, bug, devEvent],
    [develop, issue, devEvent],
    [develop, { ...bug, state: 'closed' }, devEvent],
    [develop, { ...bug, labels: [{ name: 'bug' }, { name: 'status:in-progress' }] }, devEvent],
    [develop, { ...bug, pull_request: { url: 'pr' } }, { ...devEvent,
      issue: { number: 12, pull_request: { url: 'pr' } } }],
  ]) check(commandPlan(e, c, i, null, 'write') === null, 'developer negative permission/scope');
  const resultEvent={...devEvent,comment:{...devEvent.comment,body:'/develop result'}};
  const resultComment={...develop,body:'/develop result'};
  const inProgress={...bug,labels:[...bug.labels,{name:'status:in-progress'}]};
  check(commandPlan(resultEvent,resultComment,inProgress,null,'write')
    ?.handler==='develop-result','owner may recover existing Bug Worker');
  for(const [c,i] of [
    [{...resultComment,user:{login:'other'}},inProgress],
    [{...resultComment,updated_at:'2026-11-14T02:00:00Z'},inProgress],
    [resultComment,bug],
    [resultComment,{...inProgress,state:'closed'}],
    [resultComment,{...inProgress,pull_request:{url:'fake'}}],
  ])check(commandPlan(resultEvent,c,i,null,'write')===null,
    'result replay only on unchanged owner open in-progress Bug');
  const replacement = parseCommand('/accept replace 3919 4121');
  check(replacement?.handler === 'accept' && replacement.replacement_old_pr === 3919 &&
    replacement.replacement_new_pr === 4121, 'explicit replacement source grammar');
  for (const invalid of ['/accept replace 3919', '/accept replace 3919 3919 extra',
    '/accept replace 0 4121', '/accept replace 03919 4121',
    '/accept replace 3919 ../4121', '/accept replace 3919 4121\\nignore'])
    check(parseCommand(invalid) === null, 'replacement command rejects loose input');
    check(parseCommand('/develop') === null &&
    parseCommand('/develop dev-qwen-01 extra') === null &&
    parseCommand('/develop dev-qwen-01\\nignore') === null, 'developer grammar strict');
    const caseEvent = { ...event, comment: { ...event.comment, body: '/case SC-03' } };
  const caseComment = { ...comment, body: '/case SC-03' };
  const casePlan = commandPlan(caseEvent, caseComment, issue, null, 'write');
  check(casePlan?.handler === 'case' && casePlan.criterion === 'SC-03', 'Case command exact');
  check(workflowTitle(casePlan).includes('SC-03 comment:333'), 'Case comment run identity');
  const caseDispatch = dispatchInputs({ ...casePlan, target_sha: 'a'.repeat(40),
    stage: 'staging', platform: 'linux', runtime_profile: 'full-stack-local' });
  check(caseDispatch.source_comment_id === '333' &&
    caseDispatch.issue_number === '12' && caseDispatch.criterion === 'SC-03' &&
    caseDispatch.stage === 'staging' && caseDispatch.target_sha === 'a'.repeat(40) &&
    caseDispatch.runtime_profile === 'full-stack-local' &&
    caseDispatch.environment === '', 'Case dispatch binds all fields');
  const deployedDispatch = dispatchInputs({ ...casePlan, target_sha: 'b'.repeat(40),
    stage: 'deployed', environment: 'staging', platform: 'linux',
    runtime_profile: 'full-stack-local' });
  check(deployedDispatch.environment === 'staging' &&
    deployedDispatch.stage === 'deployed' &&
    deployedDispatch.target_sha === 'b'.repeat(40) &&
    deployedDispatch.source_comment_id === '333',
    'deployed Case dispatch binds trusted environment and source SHA');

  check(parseCommand('/case SC-3') === null &&
    parseCommand('/case SC-03 extra') === null &&
    parseCommand('/case SC-03\\nignore') === null, 'Case injection rejected');
  check(commandPlan({ ...caseEvent, issue: { ...caseEvent.issue, pull_request: {} } },
    caseComment, { ...issue, pull_request: {} }, null, 'write') === null,
  'Case only on native Issue');
  const livePr = { number: 12, state: 'open', head: { ref: 'feat/topic',
    sha: 'a'.repeat(40), repo }, base: { ref: 'staging', sha: 'b'.repeat(40) } };
  const prIssue = { ...issue, pull_request: { url: 'pr' } };
  const prEvent = { ...event, issue: { number: 12, pull_request: { url: 'pr' } },
    comment: { ...event.comment, body: '/e2e full' } };
  const prComment = { ...comment, body: '/e2e full' };
  const good = commandPlan(prEvent, prComment, prIssue, livePr, 'write');
  check(good?.target_sha === 'a'.repeat(40) && good.target_ref === 'feat/topic', 'exact PR target');
  check(dispatchInputs(good).target_sha === good.target_sha, 'exact dispatch');
  for (const e of [
    { ...prEvent, sender: { login: 'other' } },
    { ...prEvent, comment: { ...prEvent.comment, body: '/e2e full\nignore' } },
    { ...prEvent, action: 'edited' },
    { ...prEvent, repository: { full_name: 'wrong/repo' } },
    { ...prEvent, comment: { ...prEvent.comment, user: { login: 'github-actions[bot]', type: 'Bot' } } },
  ]) check(commandPlan(e, prComment, prIssue, livePr, 'write') === null, 'negative event');
  for (const changed of [
    { ...prComment, body: '/audit' },
    { ...prComment, author_association: 'CONTRIBUTOR' },
    { ...prComment, issue_url: 'https://api.github.com/repos/other/repo/issues/12' },
  ]) check(commandPlan(prEvent, changed, prIssue, livePr, 'write') === null, 'untrusted comment');
  check(commandPlan(prEvent, prComment, issue, livePr, 'write') === null, 'issue/pr mismatch');
  check(commandPlan(event, comment, prIssue, livePr, 'write') === null, 'issue command on PR');
  check(commandPlan(prEvent, prComment, prIssue, livePr, 'read') === null, 'non-writer');
  check(commandPlan(prEvent, prComment, prIssue, { ...livePr, state: 'closed' }, 'write') === null, 'closed PR');
  check(commandPlan(prEvent, prComment, prIssue,
    { ...livePr, head: { ...livePr.head, repo: { full_name: 'fork/nession' } } }, 'write') === null, 'fork');
  check(commandPlan(prEvent, prComment, prIssue,
    { ...livePr, head: { ...livePr.head, ref: '../main' } }, 'write') === null, 'bad ref');
  check(commandPlan(prEvent, prComment, { ...prIssue, state: 'closed' }, livePr, 'write') === null, 'closed target');
  check(parseCommand(' /audit') === null && parseCommand('/e2e full extra') === null, 'exact parser');

  // #4918: Site Config is a bounded request on an open Issue or same-repo PR.
  // The PR is context only; dispatch never carries PR HEAD execution authority.
  const siteComment = { ...comment, body: '/site-config plan staging staging-server',
    created_at: '2026-12-03T01:00:00Z', updated_at: '2026-12-03T01:00:00Z' };
  const siteEvent = { ...event, comment: { ...event.comment, body: siteComment.body } };
  const sitePlan = commandPlan(siteEvent, siteComment, issue, null, 'write');
  check(sitePlan?.handler === 'site-config' && sitePlan.action === 'plan' &&
    sitePlan.environment === 'staging' && sitePlan.site === 'staging-server' &&
    sitePlan.plan_run_id === '' && sitePlan.kind === 'issue', 'Site Config Issue plan');
  check(workflowTitle(sitePlan) ===
    'Comment Site Config issue #12 plan staging staging-server comment:333',
    'Site Config run identity is comment-bound and self-describing');
  const applyText = '/site-config apply staging staging-server --plan-run 47013044147';
  const applyComment = { ...siteComment, body: applyText, author_association: 'OWNER' };
  const applySite = commandPlan({ ...siteEvent, comment: { ...siteEvent.comment, body: applyText } },
    applyComment, issue, null, 'admin');
  check(applySite?.plan_run_id === '47013044147' && applySite.handler === 'site-config',
    'Site Config apply binds the reviewed receipt');
  const applyDispatch = dispatchInputs(applySite);
  check(applyDispatch.environment === 'staging' && applyDispatch.site === 'staging-server' &&
    applyDispatch.action === 'apply' && applyDispatch.plan_run_id === '47013044147' &&
    applyDispatch.source_comment_id === '333' && applyDispatch.issue_number === '12' &&
    applyDispatch.source_kind === 'issue',
    'Site Config dispatch binds every typed field and the original comment');
  check(!Object.hasOwn(applyDispatch, 'target_sha') && !Object.hasOwn(applyDispatch, 'target_ref'),
    'Site Config never forwards PR/head execution authority');
  check(commandPlan(siteEvent, { ...siteComment, author_association: 'COLLABORATOR' },
    issue, null, 'write')?.handler === 'site-config',
    'write+ collaborator may request a read-only Site Config plan');
  const collaboratorApply = { ...siteComment, body: applyText, author_association: 'COLLABORATOR' };
  check(commandPlan({ ...siteEvent, comment: { ...siteEvent.comment, body: applyText } },
    collaboratorApply, issue, null, 'write') === null,
    'Site Config mutation is repository-owner only');
  check(commandPlan(siteEvent, siteComment, issue, null, 'read') === null,
    'read-only Site Config requires actual write permission');
  check(commandPlan(siteEvent, { ...siteComment, updated_at: '2026-12-03T01:00:01Z' },
    issue, null, 'write') === null, 'Site Config edited comment rejected');
  check(commandPlan(siteEvent, siteComment, { ...issue, state: 'closed' }, null, 'write') === null,
    'Site Config closed Issue rejected');
  const siteBot = { login: 'github-actions[bot]', type: 'Bot' };
  check(commandPlan({ ...siteEvent, sender: siteBot,
    comment: { ...siteEvent.comment, user: siteBot } },
  { ...siteComment, user: siteBot }, issue, null, 'write') === null,
  'Site Config bot comment rejected');
  const sitePrEvent = { ...prEvent, comment: { ...prEvent.comment, body: siteComment.body } };
  const sitePrPlan = commandPlan(sitePrEvent, { ...siteComment, issue_url: prComment.issue_url },
    prIssue, livePr, 'write');
  check(sitePrPlan?.handler === 'site-config' && sitePrPlan.kind === 'pull_request' &&
    sitePrPlan.target_sha === livePr.head.sha, 'Site Config PR request context');
  check(workflowTitle(sitePrPlan) ===
    'Comment Site Config pr #12 plan staging staging-server comment:333',
    'Site Config PR Run identity names the PR surface');
  check(dispatchInputs(sitePrPlan).source_kind === 'pr',
    'Site Config PR dispatch carries the verified surface kind');
  check(!Object.hasOwn(dispatchInputs(sitePrPlan), 'target_sha') &&
    !Object.hasOwn(dispatchInputs(sitePrPlan), 'target_ref'),
    'Site Config PR comment cannot select PR HEAD execution');
  check(commandPlan(sitePrEvent, { ...siteComment, issue_url: prComment.issue_url },
    prIssue, livePr, 'read') === null, 'Site Config PR requires write+');
  const prCollaboratorApply = { ...siteComment, issue_url: prComment.issue_url,
    body: applyText, author_association: 'COLLABORATOR' };
  check(commandPlan({ ...sitePrEvent, comment: { ...sitePrEvent.comment, body: applyText } },
    prCollaboratorApply, prIssue, livePr, 'write') === null,
    'Site Config PR mutation is repository-owner only');
  const prOwnerApply = { ...prCollaboratorApply, author_association: 'OWNER',
    user: { login: 'BestNathan', type: 'User' } };
  check(commandPlan({ ...sitePrEvent, sender: prOwnerApply.user,
    comment: { ...sitePrEvent.comment, body: applyText, user: prOwnerApply.user } },
  prOwnerApply, prIssue, livePr, 'admin')?.plan_run_id === '47013044147',
  'owner PR-context mutation admitted');
  for (const action of SITE_CONFIG_RECEIPT_ACTIONS) {
    check(parseCommand('/site-config ' + action + ' staging staging-server') === null,
      action + ' requires a reviewed plan receipt');
    check(parseCommand('/site-config ' + action + ' staging staging-server --plan-run 47013044147') !== null,
      action + ' admits a reviewed plan receipt');
  }
  check(parseCommand('/site-config issue-tls staging staging-mcp')?.action === 'issue-tls',
    'issue-tls keeps the reviewed staging-MCP identity');
  for (const bad of [
    '/site-config', '/site-config plan', '/site-config plan staging',
    '/site-config destroy staging staging-server',
    '/site-config plan Preview staging-server',
    '/site-config plan staging unknown-site',
    '/site-config plan staging staging-server extra',
    '/site-config plan staging staging-server --plan-run 1',
    '/site-config verify staging staging-server --plan-run 47013044147',
    '/site-config plan-delete staging staging-server --plan-run 47013044147',
    '/site-config issue-tls staging staging-mcp --plan-run 47013044147',
    '/site-config issue-tls production staging-mcp',
    '/site-config issue-tls staging staging-server',
    '/site-config apply staging staging-server --plan-run 0',
    '/site-config apply staging staging-server --plan-run 047',
    '/site-config apply staging staging-server --plan-run ' + '9'.repeat(13),
    '/site-config plan staging staging-server\nignore',
    '/site-config plan staging staging-server\r\nignore',
    '/site-config plan staging staging-server\n',
  ]) check(parseCommand(bad) === null, 'Site Config strict parser: ' + JSON.stringify(bad));

  console.log('github-comment-command: Issue/PR exact parser, origin, permission, fork/ref and negative fixtures passed');
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (process.argv[2] !== 'self-test') throw Error('Usage: node scripts/github-comment-command.mjs self-test');
  fixtures();
}
