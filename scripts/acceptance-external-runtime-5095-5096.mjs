// #5095/#5096 external-runtime acceptance receipts.
//
// Authenticate the owner's immutable external-runtime comments and cross-check
// them against the exact GitHub-visible release/deployment identities. This is
// read-only: it never dispatches workflows, reads credentials, comments, or
// mutates an Issue/PR/ref. The ambient runtime observations (browser harness,
// Codex CLI, ChatGPT client) remain owner-attested; the collector authenticates
// the comment identity and independently verifies every GitHub-side fact it can
// re-read (release run/attempt/tag, staging deployment record, GitOps revision,
// plugin Git projection and release asset digest).
//
// A receipt is evidence, not a Success-Criterion verdict. The trusted Issue
// projector alone decides Pass/Pending.
import crypto from 'node:crypto';

import { readProductionRelease } from './evidence/production-release.mjs';
import { enrichReceipt, validateStoredRecord } from './deployment-attestation-ingest.mjs';

const REPO = 'BestNathan/nession';
const SHA = /^[a-f0-9]{40}$/;

const TARGET_SHA = '09aa1984b0aa50d54eb4449aac2b2057c0f6977e';
const STAGING_SOURCE_SHA = '8de934732c5297b5a6275ce9e4166036b6a2ad0a';
const INTEGRATED_MAIN_SHA = 'd2a346474c35aff852f5217d30ed0f9c436e2178';
const STAGING_SYNC_PR = 5224;
const STAGING_SYNC_HEAD = '34334a14869483bdcc5a63f1dfab9fb63eb2c4a2';
const STAGING_SYNC_BASE = '855534d19e68a49b1880085f8bb7e15c7440f8aa';
const STAGING_RELEASE_RUN = 48475831996;
const STAGING_DEPLOYMENT_RECORD = 'runs/2026-12-10/48480856329-1/deployment/staging.json';
const STAGING_MCP_DIGEST =
  'sha256:767a62087ac98091eea925d575d0743a117e6dc5de5278079b199e33f4f40f33';
const STAGING_COMMENT = 7576238792;

const RELEASE_TAG = 'v1.4.6';
const RELEASE_RUN = 48509284574;
const RELEASE_RUN_ATTEMPT = 2;
const RELEASE_PR = 5223;
const RELEASE_PR_MERGE = '940497dca5217169455c67f2b9566d743986266a';
const RELEASE_PR_HEAD = 'ab17223321281ee5687d5e8bd254ae7952898301';
const PRODUCTION_GITOPS_REVISION = '40ef2a068a444fd6ec98961c8d9caaefe76a9b1e';
const PRODUCTION_COMMENT = 7583646164;
const FULL_REGRESSION_RUN = 48509683986;
const PLUGIN_ZIP_SHA256 =
  'sha256:4293a3d96d2b7d7e42909cfb6569939d58cd2eaeb69e6a68579486eedda4cbab';
const PLUGIN_TAG = 'plugins/v1.4.6';
const PLUGIN_TAG_COMMIT = 'e002fb2cfeaa21e92ba1372bd4aa88e0a74499f1';
const PLUGIN_ROOT = 'packages/standard/nession/';
const PLUGIN_FILE_COUNT = 31;
const PLUGIN_COMMENT = 7583647251;
const CHATGPT_COMMENT = 7585226949;

const STAGING_COMMENT_SUBSTRINGS = Object.freeze([
  '## Live Staging `mcp-8de9347` Real Headless Chromium Acceptance Receipt',
  STAGING_SOURCE_SHA,
  INTEGRATED_MAIN_SHA,
  '[48475831996]',
  STAGING_MCP_DIGEST,
  'https://staging-mcp-nession.bestnathan.top',
  'Wrong-token submit -> `401`',
  '`POST /oauth/token` PKCE S256 -> `200`',
  'code replay -> `400`',
  'refresh rotation -> `200`',
  'old refresh replay -> `400`',
  '`initialize` -> `200`',
  '`tools/list` -> `200` (**37 tools**)',
  '`nession_server_list_agents` -> `200` (`isError: false`)',
  '`error=access_denied`',
]);

const PRODUCTION_COMMENT_SUBSTRINGS = Object.freeze([
  '## Live Production `v1.4.6` Full Real-Chromium Acceptance Receipt',
  TARGET_SHA,
  '[48509284574]',
  'GitOps `40ef2a068`',
  '`refs/tags/v1.4.6` -> `09aa1984b0aa50d54eb4449aac2b2057c0f6977e`',
  'sha256:86be4f1d997bb70789a4a32c280b41a8eb87a40328a42c1dc79eb1b83edd0008',
  'sha256:55d6a7de8c67ede5c1c930aad05bf5817b2384c2cb9aca977b0a9fc37160fbaa',
  'sha256:fc25464d00d522c824246d31aeb7231b0aaba0347fb1bb70c61d7fbc14273b9b',
  'sha256:38ca9984b24f4ad6b0ed06e4064bcf81db3899664f9f056502eb990c2cf8b772',
  '`nession_server_list_agents` -> `200` (`isError: false`)',
  'tampered JWT -> `401`',
  'static Bearer `initialize` -> `200`',
  '`Origin: null` -> `403`',
  '`Origin: https://evil.example` -> `403`',
  '9/9 unit + 9/9 integration',
  'E2E / Full Regression',
  '[48509683986]',
]);

const PLUGIN_COMMENT_SUBSTRINGS = Object.freeze([
  '## Live Production `v1.4.6` Plugin Readback & Real Chromium + Codex CLI Acceptance Receipt',
  TARGET_SHA,
  PLUGIN_ZIP_SHA256,
  'refs/tags/plugins/v1.4.6',
  PLUGIN_TAG_COMMIT,
  '31/31 files',
  'zero `extensions`',
  'codex-cli 0.174.0',
  'mcpServer/oauth/login',
  'mcpServer/oauthLogin/completed: success=true',
  '37 tools',
  'hasListAgents: true',
  'SC-04 Truthful Status (Still Pending)',
]);

const CHATGPT_COMMENT_SUBSTRINGS = Object.freeze([
  '## Owner-confirmed real ChatGPT OAuth acceptance',
  'nession_server_list_agents',
  '5 registered agents, 2 online',
  'Nession 1.4.6',
  'token exchange/refresh traces',
  'installation artifact provenance is not independently visible',
  'Do not require redundant user authorization',
]);

const EXPECTED_MCP_JSON = Object.freeze({
  $schema: 'https://agent-plugins.org/schemas/1.0.0/mcp.schema.json',
  mcpServers: Object.freeze({
    nession: Object.freeze({
      type: 'streamable-http',
      url: 'https://mcp-nession.bestnathan.top/mcp',
    }),
  }),
});

function requireProof(ok, why) {
  if (!ok) throw Error('external-runtime-5095-5096: ' + why);
}

function digest(text) {
  return crypto.createHash('sha256').update(String(text)).digest('hex');
}

function same(a, b) {
  return JSON.stringify(a) === JSON.stringify(b);
}

function safeGet(get, path, why) {
  return Promise.resolve().then(() => get(path)).catch((error) => {
    throw Error('external-runtime-5095-5096: ' + why + ': ' + (error?.message ?? error));
  });
}

function assertSameRepoPull(pr, {number, base, head, merge}, label) {
  requireProof(pr?.number === number, label + ': PR number mismatch');
  requireProof(Boolean(pr?.merged_at), label + ': PR is not merged');
  requireProof(pr?.state === 'closed', label + ': PR is not closed');
  requireProof(pr?.base?.ref === base, label + ': PR base is not ' + base);
  requireProof(pr?.base?.repo?.full_name === REPO && pr?.head?.repo?.full_name === REPO,
    label + ': PR is not same-repository');
  if (head !== undefined) requireProof(pr?.head?.sha === head, label + ': PR head mismatch');
  if (merge !== undefined) requireProof(pr?.merge_commit_sha === merge, label + ': PR merge mismatch');
}

function assertRun(run, expected, label) {
  requireProof(run?.id === expected.id, label + ': run id mismatch');
  requireProof(run?.run_attempt === expected.attempt, label + ': run attempt mismatch');
  for (const [field, value] of Object.entries(expected.fields ?? {})) {
    requireProof(run?.[field] === value, label + ': run ' + field + ' mismatch');
  }
}

function assertCompare(comparison, base, head, label) {
  requireProof(comparison?.base_commit?.sha === base,
    label + ': compare base mismatch');
  requireProof(comparison?.merge_base_commit?.sha === base,
    label + ': compare merge-base mismatch');
  requireProof(comparison?.behind_by === 0,
    label + ': head does not contain base');
  requireProof(['ahead', 'identical'].includes(comparison?.status),
    label + ': unexpected compare status');
  requireProof(typeof comparison?.ahead_by === 'number' && comparison.ahead_by > 0,
    label + ': base must be strictly behind the head');
}

// A historical revision can be contained in a branch without being strictly
// behind its current head (identical is legitimate when the branch has not
// moved). Use this for branch-containment facts, never for release lineage.
function assertContains(comparison, base, label) {
  requireProof(comparison?.base_commit?.sha === base,
    label + ': compare base mismatch');
  requireProof(comparison?.merge_base_commit?.sha === base,
    label + ': compare merge-base mismatch');
  requireProof(comparison?.behind_by === 0,
    label + ': branch does not contain the revision');
  requireProof(['ahead', 'identical'].includes(comparison?.status) &&
    typeof comparison?.ahead_by === 'number',
  label + ': unexpected compare status');
}

export function authenticateOwnerComment(comment, {issue, id, required, label}) {
  requireProof(comment?.id === id, label + ': comment identity missing');
  requireProof(comment?.user?.login === 'BestNathan' && comment?.user?.type === 'User',
    label + ': comment author is not the repository owner account');
  requireProof(comment?.author_association === 'OWNER',
    label + ': comment author association is not OWNER');
  requireProof(comment?.issue_url ===
    'https://api.github.com/repos/' + REPO + '/issues/' + issue,
  label + ': comment belongs to a different Issue');
  requireProof(typeof comment?.created_at === 'string' &&
    comment.created_at === comment.updated_at,
  label + ': comment was edited after creation');
  requireProof(typeof comment?.body === 'string', label + ': comment body missing');
  for (const text of required) {
    requireProof(comment.body.includes(text),
      label + ': receipt body lacks ' + JSON.stringify(text));
  }
  return Object.freeze({
    comment_id: id,
    issue_number: issue,
    author: comment.user.login,
    author_association: comment.author_association,
    edited_after_creation: false,
    body_sha256: digest(comment.body),
    url: 'https://github.com/' + REPO + '/issues/' + issue + '#issuecomment-' + id,
  });
}

async function readOwnerComment(get, issue, id, required, label) {
  const comment = await safeGet(get,
    '/repos/' + REPO + '/issues/comments/' + id, label + ' comment unavailable');
  return authenticateOwnerComment(comment, {issue, id, required, label});
}

function deploymentRoleFacts(images, workloads) {
  const roles = (Array.isArray(images) ? images : [])
    .map((image) => ({role: image.role, tag: image.tag, digest: image.digest}));
  const mcpImage = roles.find((image) => image.role === 'mcp') ?? null;
  const mcpWorkload = (Array.isArray(workloads) ? workloads : [])
    .find((workload) => workload.role === 'mcp') ?? null;
  return {
    roles,
    mcp: mcpImage ? Object.freeze({
      image: 'ghcr.io/bestnathan/nession:' + mcpImage.tag,
      tag: mcpImage.tag,
      digest: mcpImage.digest,
      ready: mcpWorkload ? mcpWorkload.ready === true : null,
    }) : null,
  };
}

// ---------------------------------------------------------------------------
// #5095: staging + authorized production deployment readback.
// ---------------------------------------------------------------------------

export async function collectExternalRuntime5095({repo, targetSha, stage, get}) {
  if (stage !== 'post-merge') return [];
  requireProof(repo === REPO && SHA.test(String(targetSha || '')) &&
    typeof get === 'function', 'wrong repository, target or reader');
  requireProof(targetSha.toLowerCase() === TARGET_SHA,
    'the #5095 external-runtime receipts are bound to the v1.4.6 production source only');

  const base = '/repos/' + REPO;
  const [stagingComment, productionComment] = await Promise.all([
    readOwnerComment(get, 5095, STAGING_COMMENT, STAGING_COMMENT_SUBSTRINGS,
      '#5095 staging receipt'),
    readOwnerComment(get, 5095, PRODUCTION_COMMENT, PRODUCTION_COMMENT_SUBSTRINGS,
      '#5095 production receipt'),
  ]);

  // Staging: the live browser receipt must belong to one authenticated staging
  // deployment whose integrated main commit is already in the accepted target.
  const [syncPr, stagingRun, deploymentResponse, integratedInStaging, integratedInTarget] =
    await Promise.all([
      safeGet(get, base + '/pulls/' + STAGING_SYNC_PR, 'staging sync PR unavailable'),
      safeGet(get, base + '/actions/runs/' + STAGING_RELEASE_RUN,
        'staging release run unavailable'),
      safeGet(get, base + '/contents/' + STAGING_DEPLOYMENT_RECORD +
        '?ref=acceptance-results', 'staging deployment record unavailable'),
      safeGet(get, base + '/compare/' + INTEGRATED_MAIN_SHA + '...' + STAGING_SOURCE_SHA,
        'staging integration comparison unavailable'),
      safeGet(get, base + '/compare/' + INTEGRATED_MAIN_SHA + '...' + TARGET_SHA,
        'target integration comparison unavailable'),
    ]);
  assertSameRepoPull(syncPr, {
    number: STAGING_SYNC_PR, base: 'staging', head: STAGING_SYNC_HEAD,
    merge: STAGING_SOURCE_SHA,
  }, '#5095 staging sync PR');
  requireProof(syncPr?.body?.includes(INTEGRATED_MAIN_SHA),
    '#5095 staging sync PR does not name the integrated main SHA');
  assertRun(stagingRun, {
    id: STAGING_RELEASE_RUN, attempt: 1,
    fields: {
      name: 'Release / Staging Artifacts',
      path: '.github/workflows/release-staging.yml',
      event: 'push', head_branch: 'staging', head_sha: STAGING_SOURCE_SHA,
      status: 'completed', conclusion: 'success',
    },
  }, '#5095 staging release run');
  assertCompare(integratedInStaging, INTEGRATED_MAIN_SHA, STAGING_SOURCE_SHA,
    '#5095 staging integrated-main lineage');
  assertCompare(integratedInTarget, INTEGRATED_MAIN_SHA, TARGET_SHA,
    '#5095 target integrated-main lineage');

  requireProof(deploymentResponse?.encoding === 'base64' &&
    typeof deploymentResponse?.content === 'string',
  '#5095 staging deployment record is not a base64 content object');
  let stored;
  try {
    stored = validateStoredRecord(JSON.parse(
      Buffer.from(deploymentResponse.content, 'base64').toString('utf8')));
  } catch (error) {
    throw Error('external-runtime-5095-5096: invalid staging deployment record: ' +
      (error?.message ?? error));
  }
  requireProof(stored.record_path === STAGING_DEPLOYMENT_RECORD,
    '#5095 staging deployment record path mismatch');
  requireProof(stored.item.environment_id === 'staging',
    '#5095 staging deployment environment mismatch');
  requireProof(stored.item.source_sha === STAGING_SOURCE_SHA,
    '#5095 staging deployment source mismatch');
  requireProof(stored.item.status === 'Attested',
    '#5095 staging deployment is not Attested');
  const stagingRoles = deploymentRoleFacts(stored.item.images, stored.item.workloads);
  requireProof(stagingRoles.roles.some((image) => image.role === 'mcp'),
    '#5095 staging deployment does not attest the mcp role');
  requireProof(stagingRoles.mcp?.tag === 'mcp-8de9347' &&
    stagingRoles.mcp.digest === STAGING_MCP_DIGEST && stagingRoles.mcp.ready === true,
  '#5095 staging mcp identity does not match the authenticated receipt');

  const [release, fullRun, gitopsCommit, gitopsBranch] = await Promise.all([
    readProductionRelease({repository: REPO, sha: TARGET_SHA, tag: RELEASE_TAG, get}),
    safeGet(get, base + '/actions/runs/' + FULL_REGRESSION_RUN,
      'exact-SHA full regression run unavailable'),
    safeGet(get, base + '/git/commits/' + PRODUCTION_GITOPS_REVISION,
      'GitOps revision unavailable'),
    safeGet(get, base + '/branches/gitops', 'GitOps branch unavailable'),
  ]);
  requireProof(release, '#5095 production release publication is not verified');
  requireProof(release.source_sha === TARGET_SHA && release.tag === RELEASE_TAG &&
    release.run_id === RELEASE_RUN && release.run_attempt === RELEASE_RUN_ATTEMPT,
  '#5095 production release run/attempt mismatch');
  requireProof(release.plugin_distribution === true,
    '#5095 production release did not distribute the standard agent plugin');
  assertRun(fullRun, {
    id: FULL_REGRESSION_RUN, attempt: 1,
    fields: {
      path: '.github/workflows/e2e-full-regression.yml',
      event: 'workflow_dispatch', head_sha: TARGET_SHA,
      status: 'completed', conclusion: 'success',
    },
  }, '#5095 exact-SHA full regression run');
  requireProof(gitopsCommit?.sha === PRODUCTION_GITOPS_REVISION &&
    String(gitopsCommit?.message ?? '').split(/\r?\n/)[0] ===
      'deploy(production): 1.4.6',
  '#5095 GitOps production revision/message mismatch');
  requireProof(SHA.test(String(gitopsBranch?.commit?.sha ?? '')),
    '#5095 GitOps branch head is missing');
  const gitopsLineage = await safeGet(get, base + '/compare/' +
    PRODUCTION_GITOPS_REVISION + '...' + gitopsBranch.commit.sha,
  'GitOps branch lineage unavailable');
  assertContains(gitopsLineage, PRODUCTION_GITOPS_REVISION,
    '#5095 GitOps branch lineage');

  return [Object.freeze({
    schema_version: 1,
    receipt_kind: 'external_runtime_staging_5095',
    target_sha: TARGET_SHA,
    owner_comment: stagingComment,
    live_staging_https_origin: 'https://staging-mcp-nession.bestnathan.top',
    staging_sync: Object.freeze({
      pr_number: STAGING_SYNC_PR,
      merge_sha: STAGING_SOURCE_SHA,
      head_sha: STAGING_SYNC_HEAD,
      base_sha: STAGING_SYNC_BASE,
      integrated_main_sha: INTEGRATED_MAIN_SHA,
      integrated_main_in_target: true,
    }),
    release_workflow: Object.freeze({
      run_id: stagingRun.id, run_attempt: stagingRun.run_attempt,
      name: stagingRun.name, path: stagingRun.path, event: stagingRun.event,
      head_branch: stagingRun.head_branch, head_sha: stagingRun.head_sha,
      status: stagingRun.status, conclusion: stagingRun.conclusion,
    }),
    deployment_record: Object.freeze({
      record_path: stored.record_path,
      execution_id: stored.execution_id,
      environment_id: stored.item.environment_id,
      source_sha: stored.item.source_sha,
      gitops_revision: stored.item.gitops_revision,
      status: stored.item.status,
      roles: stagingRoles.roles,
      mcp: stagingRoles.mcp,
    }),
    browser_harness: Object.freeze({
      implementation: 'real Playwright Chromium on live staging HTTPS',
      published_origin: 'https://staging-mcp-nession.bestnathan.top',
      zero_credentials_logged_per_receipt: true,
      codex_loopback_client: 'https://chatgpt.com/oauth/codex/client.json',
      chatgpt_external_client: 'https://chatgpt.com/oauth/client.json',
      authorize_csp_pins_exact_form_action: true,
      wrong_token_rejected_status: 401,
      approve_redirect_status: 303,
      cancel_error: 'access_denied',
      token_exchange_pkce: 'S256/200',
      authorization_code_replay: 400,
      refresh_rotation: 200,
      refresh_replay_rejected: 400,
      mcp_initialize: 200,
      mcp_tools_list: 200,
      mcp_tool_count: 37,
      nession_server_list_agents: Object.freeze({
        transport: 'authenticated MCP protocol request from the real browser harness',
        status: 200,
        is_error: false,
      }),
    }),
    ownership_boundary:
      'Live browser/protocol observations are owner-attested in the authenticated ' +
      'unedited owner comment; staging deployment identity, release run and main ' +
      'lineage are independently re-read from GitHub by the trusted collector.',
    establishes_sc_verdict: false,
  }), Object.freeze({
    schema_version: 1,
    receipt_kind: 'external_runtime_production_5095',
    target_sha: TARGET_SHA,
    owner_comment: productionComment,
    release: Object.freeze({
      tag: RELEASE_TAG,
      run_id: RELEASE_RUN,
      run_attempt: RELEASE_RUN_ATTEMPT,
      source_sha: TARGET_SHA,
      release_pr: RELEASE_PR,
      release_pr_merge_sha: RELEASE_PR_MERGE,
      release_pr_head_sha: RELEASE_PR_HEAD,
      gitops_revision: PRODUCTION_GITOPS_REVISION,
      gitops_branch_contains_revision: true,
      exact_sha_full_regression_run: FULL_REGRESSION_RUN,
    }),
    owner_observed_production_pods: Object.freeze([
      Object.freeze({name: 'nession-mcp-production-76fc6cbcb6-fldhc',
        image: 'ghcr.io/bestnathan/nession:mcp-1.4.6',
        digest: 'sha256:86be4f1d997bb70789a4a32c280b41a8eb87a40328a42c1dc79eb1b83edd0008'}),
      Object.freeze({name: 'nession-server-7cb6478d7c-cccf2',
        image: 'ghcr.io/bestnathan/nession:server-1.4.6',
        digest: 'sha256:55d6a7de8c67ede5c1c930aad05bf5817b2384c2cb9aca977b0a9fc37160fbaa'}),
      Object.freeze({name: 'nession-agent-6cc76cbc5f-84v96',
        image: 'ghcr.io/bestnathan/nession:agent-1.4.6',
        digest: 'sha256:fc25464d00d522c824246d31aeb7231b0aaba0347fb1bb70c61d7fbc14273b9b'}),
      Object.freeze({name: 'nession-ui-7db9dddbf-q7lnm',
        image: 'ghcr.io/bestnathan/nession:ui-1.4.6',
        digest: 'sha256:38ca9984b24f4ad6b0ed06e4064bcf81db3899664f9f056502eb990c2cf8b772'}),
    ]),
    production_browser_harness: Object.freeze({
      published_origin: 'https://mcp-nession.bestnathan.top',
      zero_credentials_logged_per_receipt: true,
      oauth_discovery_protected_resource: 200,
      oauth_discovery_authorization_server: 200,
      unauthenticated_mcp: 401,
      wrong_token_rejected_status: 401,
      approve_redirect_status: 303,
      cancel_error: 'access_denied',
      token_exchange_pkce: 'S256/200',
      authorization_code_replay: 400,
      refresh_rotation: 200,
      refresh_replay_rejected: 400,
      mcp_initialize: 200,
      mcp_tool_count: 37,
      nession_server_list_agents: Object.freeze({
        transport: 'authenticated MCP protocol request from the real browser harness',
        status: 200,
        is_error: false,
      }),
      tampered_jwt_rejected_status: 401,
      static_bearer_initialize: 200,
      origin_null_rejected_status: 403,
      foreign_origin_rejected_status: 403,
      isolated_restart_expiry_tests: Object.freeze({
        command: 'cargo test -p nession-mcp --test integration oauth',
        unit: '9/9', integration: '9/9',
      }),
    }),
    pod_digest_source:
      'owner-observed kubectl readback in the authenticated comment; not independently ' +
      're-read by the GitHub-only trusted collector',
    ownership_boundary:
      'Production runtime observations are owner-attested in the authenticated unedited ' +
      'owner comment; release/tag/attempt/jobs, release PR, GitOps revision and main ' +
      'lineage are independently re-read from GitHub by the trusted collector.',
    establishes_sc_verdict: false,
  })];
}

// ---------------------------------------------------------------------------
// #5096: plugin publication readback + Codex CLI + ChatGPT owner attestation.
// ---------------------------------------------------------------------------

async function pluginTreeFacts(get) {
  const base = '/repos/' + REPO;
  const ref = await safeGet(get, base + '/git/ref/tags/' + PLUGIN_TAG,
    'plugin tag unavailable');
  requireProof(ref?.ref === 'refs/tags/' + PLUGIN_TAG && ref?.object?.type === 'commit' &&
    ref?.object?.sha === PLUGIN_TAG_COMMIT,
  '#5096 plugin tag identity mismatch');
  const commit = await safeGet(get, base + '/git/commits/' + PLUGIN_TAG_COMMIT,
    'plugin tag commit unavailable');
  requireProof(commit?.sha === PLUGIN_TAG_COMMIT && SHA.test(String(commit?.tree?.sha || '')),
    '#5096 plugin tag commit/tree mismatch');
  const tree = await safeGet(get, base + '/git/trees/' + commit.tree.sha + '?recursive=1',
    'plugin tree unavailable');
  requireProof(tree?.truncated === false, '#5096 plugin tree is truncated');
  const files = (tree?.tree ?? []).filter((entry) =>
    entry?.type === 'blob' && String(entry.path).startsWith(PLUGIN_ROOT));
  requireProof(files.length === PLUGIN_FILE_COUNT,
    '#5096 plugin Git projection file count mismatch');
  requireProof(files.every((entry) => ['100644', '100755'].includes(entry.mode)),
    '#5096 plugin Git projection contains a non-regular file mode');
  const mcpEntry = files.find((entry) => entry.path === PLUGIN_ROOT + 'mcp.json');
  const pluginEntry = files.find((entry) => entry.path === PLUGIN_ROOT + 'plugin.json');
  requireProof(mcpEntry && pluginEntry, '#5096 plugin manifest files missing');
  const [mcpBlob, pluginBlob] = await Promise.all([
    safeGet(get, base + '/git/blobs/' + mcpEntry.sha, 'plugin mcp.json unavailable'),
    safeGet(get, base + '/git/blobs/' + pluginEntry.sha, 'plugin plugin.json unavailable'),
  ]);
  const mcpText = Buffer.from(String(mcpBlob?.content ?? ''), 'base64').toString('utf8');
  const pluginText = Buffer.from(String(pluginBlob?.content ?? ''), 'base64').toString('utf8');
  let mcp;
  let manifest;
  try {
    mcp = JSON.parse(mcpText);
    manifest = JSON.parse(pluginText);
  } catch (error) {
    throw Error('external-runtime-5095-5096: invalid plugin manifest JSON: ' +
      (error?.message ?? error));
  }
  requireProof(same(mcp, EXPECTED_MCP_JSON),
    '#5096 mcp.json is not the closed standard MCP projection');
  requireProof(!JSON.stringify(mcp).includes('extensions'),
    '#5096 mcp.json carries an illegal extensions block');
  requireProof(!/"(?:token|secret|api[_-]?key|authorization)"/i.test(mcpText),
    '#5096 mcp.json embeds credentials');
  requireProof(manifest?.name === 'nession' && manifest?.version === '1.4.6',
    '#5096 plugin.json name/version mismatch');
  return Object.freeze({
    tag: PLUGIN_TAG,
    tag_commit: PLUGIN_TAG_COMMIT,
    tree_sha: commit.tree.sha,
    file_count: files.length,
    files: files.map((entry) => entry.path),
    mcp_json: mcp,
    plugin_json: Object.freeze({name: manifest.name, version: manifest.version}),
    extensions_present: false,
    embedded_secrets_present: false,
  });
}

export async function collectExternalRuntime5096({repo, targetSha, stage, get}) {
  if (stage !== 'post-merge') return [];
  requireProof(repo === REPO && SHA.test(String(targetSha || '')) &&
    typeof get === 'function', 'wrong repository, target or reader');
  requireProof(targetSha.toLowerCase() === TARGET_SHA,
    'the #5096 external-runtime receipts are bound to the v1.4.6 production source only');

  const base = '/repos/' + REPO;
  const [pluginComment, chatgptComment] = await Promise.all([
    readOwnerComment(get, 5096, PLUGIN_COMMENT, PLUGIN_COMMENT_SUBSTRINGS,
      '#5096 plugin/Codex receipt'),
    readOwnerComment(get, 5096, CHATGPT_COMMENT, CHATGPT_COMMENT_SUBSTRINGS,
      '#5096 ChatGPT owner attestation'),
  ]);
  const [release, tree, releasePr, releaseMerge, releaseLineage] = await Promise.all([
    readProductionRelease({repository: REPO, sha: TARGET_SHA, tag: RELEASE_TAG, get}),
    pluginTreeFacts(get),
    safeGet(get, base + '/pulls/' + RELEASE_PR, 'release PR unavailable'),
    safeGet(get, base + '/git/commits/' + RELEASE_PR_MERGE, 'release PR merge unavailable'),
    safeGet(get, base + '/compare/' + RELEASE_PR_MERGE + '...' + TARGET_SHA,
      'release lineage comparison unavailable'),
  ]);
  requireProof(release, '#5096 production release publication is not verified');
  requireProof(release.source_sha === TARGET_SHA && release.tag === RELEASE_TAG &&
    release.run_id === RELEASE_RUN && release.run_attempt === RELEASE_RUN_ATTEMPT,
  '#5096 production release run/attempt mismatch');
  requireProof(release.plugin_distribution === true,
    '#5096 production release did not distribute the standard agent plugin');
  const zip = (release.assets ?? []).find((asset) =>
    asset.name === 'nession-plugin-1.4.6.zip');
  requireProof(zip?.digest === PLUGIN_ZIP_SHA256,
    '#5096 release asset digest does not match the authenticated receipt');
  assertSameRepoPull(releasePr, {
    number: RELEASE_PR, base: 'main', head: RELEASE_PR_HEAD, merge: RELEASE_PR_MERGE,
  }, '#5096 release PR');
  requireProof(releasePr?.body?.includes('Refs #5095') &&
    releasePr?.body?.includes('Refs #5096'),
  '#5096 release PR does not declare the Issue provenance');
  requireProof(releaseMerge?.sha === RELEASE_PR_MERGE &&
    releaseMerge?.parents?.length === 2 &&
    releaseMerge.parents[1]?.sha === RELEASE_PR_HEAD,
  '#5096 release PR merge identity mismatch');
  assertCompare(releaseLineage, RELEASE_PR_MERGE, TARGET_SHA,
    '#5096 release lineage');

  const chatgptAttestation = Object.freeze({
    schema_version: 1,
    receipt_kind: 'external_runtime_chatgpt_owner_attestation_5096',
    target_sha: TARGET_SHA,
    owner_comment: chatgptComment,
    owner_attested: Object.freeze({
      authorization_already_completed: true,
      active_connection_is_oauth_authorized: true,
    }),
    directly_observed_by_owner: Object.freeze({
      nession_server_list_agents: Object.freeze({
        success: true,
        registered_agents: 5,
        online_agents: 2,
        online_agent_reported_version: '1.4.6',
      }),
      oauth_development_session_listed: true,
    }),
    not_proven: Object.freeze([
      'exact standard plugin installation artifact provenance in the ChatGPT client',
      'token exchange/refresh traces',
      'post-restart refresh/reauthorization evidence',
    ]),
    ownership_boundary:
      'Owner-attested interactive consent and owner-observed client tool invocation; ' +
      'the connector exposes no installation-artifact, token-exchange or refresh trace ' +
      'to the trusted collector.',
    establishes_sc_verdict: false,
  });

  return [Object.freeze({
    schema_version: 1,
    receipt_kind: 'external_runtime_plugin_publication_5096',
    target_sha: TARGET_SHA,
    owner_comment: pluginComment,
    release: Object.freeze({
      tag: release.tag,
      run_id: release.run_id,
      run_attempt: release.run_attempt,
      plugin_distribution: release.plugin_distribution,
      assets: release.assets,
    }),
    release_pr: Object.freeze({number: RELEASE_PR, merge_sha: RELEASE_PR_MERGE,
      head_sha: RELEASE_PR_HEAD, issue_provenance: ['#5095', '#5096']}),
    plugin_git_projection: tree,
    byte_for_byte_zip_tree_match: Object.freeze({
      owner_verified: true,
      files_compared: PLUGIN_FILE_COUNT,
      byte_diffs: [],
      note: 'owner-verified in the authenticated comment; the release asset digest is ' +
        'independently re-read from the GitHub Release by the trusted collector',
    }),
    production_auth_endpoint_ready: Object.freeze({
      observed_in: '#5095 production browser receipt and #5096 plugin receipt',
      release_run: RELEASE_RUN,
      version: '1.4.6',
    }),
    establishes_sc_verdict: false,
  }), Object.freeze({
    schema_version: 1,
    receipt_kind: 'external_runtime_codex_cli_5096',
    target_sha: TARGET_SHA,
    owner_comment: pluginComment,
    client: 'codex-cli 0.174.0',
    disposable_codex_home: true,
    native_plugin_install_observed: true,
    native_plugin_load_observed: true,
    oauth_login_observed: true,
    oauth_login_completed: true,
    oauth_authorize_redirect_landed_loopback: true,
    oauth_authorize_csp_errors: 0,
    auth_status_after_login: 'oAuth',
    tool_count: 37,
    tool_listing_includes_list_agents: true,
    upgrade_1_4_5_to_1_4_6_retained_oauth: true,
    reconnect_after_upgrade_observed: true,
    // The receipt attributes the authenticated safe tool call to the #5095
    // protocol harness; Codex's own tool-call surface was not observed invoking
    // it. Never promote a protocol call into a native Codex invocation.
    codex_native_tool_invocation_observed: false,
    protocol_mcp_tool_call_observed: true,
    safe_tool_call_boundary:
      'The authenticated HTTP 200/isError=false nession_server_list_agents call is a ' +
      'protocol-level MCP request recorded under #5095, not evidence that Codex ' +
      'invoked that tool in its own client session.',
    establishes_sc_verdict: false,
  }), chatgptAttestation];
}

// ---------------------------------------------------------------------------
// Self-test: positive/negative fixtures with no network access.
// ---------------------------------------------------------------------------

function fixtureComment(id, issue, body) {
  return {
    id,
    user: {login: 'BestNathan', type: 'User'},
    author_association: 'OWNER',
    issue_url: 'https://api.github.com/repos/' + REPO + '/issues/' + issue,
    created_at: '2026-12-10T05:34:32Z',
    updated_at: '2026-12-10T05:34:32Z',
    body,
  };
}

function releaseRunFixture(overrides = {}) {
  return {
    id: RELEASE_RUN, run_attempt: RELEASE_RUN_ATTEMPT,
    repository: {full_name: REPO}, head_repository: {full_name: REPO},
    path: '.github/workflows/release-production.yml', event: 'push',
    head_branch: 'main', head_sha: TARGET_SHA,
    status: 'completed', conclusion: 'success',
    ...overrides,
  };
}

function releaseJobsFixture(overrides = {}) {
  const names = ['reserve-release-source', 'promote-production', 'create-release',
    'distribute-agent-plugins'];
  const jobs = names.map((name) => ({
    name, run_id: RELEASE_RUN, run_attempt: RELEASE_RUN_ATTEMPT,
    head_sha: TARGET_SHA, status: 'completed', conclusion: 'success',
  }));
  return {total_count: jobs.length, jobs: overrides.jobs ?? jobs};
}

function commentBodies() {
  return {
    7576238792: STAGING_COMMENT_SUBSTRINGS.join('\n'),
    7583646164: PRODUCTION_COMMENT_SUBSTRINGS.join('\n'),
    7583647251: PLUGIN_COMMENT_SUBSTRINGS.join('\n'),
    7585226949: CHATGPT_COMMENT_SUBSTRINGS.join('\n'),
  };
}

function storeRecordFixture() {
  // Build the stored record through the canonical owner so the fixture proves
  // the collector uses the same byte-level attestation validator as ingestion.
  const images = [
    {role: 'agent', repository: 'ghcr.io/bestnathan/nession',
      declared_repository: 'ghcr.io/bestnathan/nession',
      tag: 'agent-8de9347', digest: 'sha256:' + '1'.repeat(64)},
    {role: 'server', repository: 'ghcr.io/bestnathan/nession',
      declared_repository: 'ghcr.io/bestnathan/nession',
      tag: 'server-8de9347', digest: 'sha256:' + '2'.repeat(64)},
    {role: 'ui', repository: 'ghcr.io/bestnathan/nession',
      declared_repository: 'ghcr.io/bestnathan/nession',
      tag: 'ui-8de9347', digest: 'sha256:' + '3'.repeat(64)},
    {role: 'mcp', repository: 'ghcr.io/bestnathan/nession',
      declared_repository: 'ghcr.io/bestnathan/nession',
      tag: 'mcp-8de9347', digest: STAGING_MCP_DIGEST},
  ];
  const receipt = {
    schema_version: 2,
    kind: 'nession_deployment_attestation',
    status: 'Attested',
    environment_id: 'staging',
    namespace: 'nession',
    cluster_context: 'ci',
    gitops_revision: '4c4c30db8fbedc395fadd1aa988ca9027453e2de',
    observed_at: '2026-12-10T05:30:00.000Z',
    source_sha: STAGING_SOURCE_SHA,
    role_contract: {
      schema_version: 1,
      roles: ['agent', 'server', 'ui', 'mcp'],
      overlays: [
        'environments/staging/nession/kustomization.yaml',
        'environments/staging/mcp/kustomization.yaml',
        'environments/staging/mcp/deployment.yaml',
      ],
    },
    build: {
      schema_version: 1,
      kind: 'nession_staging_build_source',
      repository: REPO,
      run_id: STAGING_RELEASE_RUN,
      run_attempt: 1,
      workflow_id: 382167538,
      event: 'push',
      head_branch: 'staging',
      head_sha: STAGING_SOURCE_SHA,
      path: '.github/workflows/release-staging.yml',
      artifact_id: 16369414708,
      artifact_name: 'nession-build-provenance',
      artifact_digest: 'sha256:de92c652ee906cf6fcc35e7ef2e2dad7a671116ff2b3d98b40f30d5994abf631',
      provenance_sha256: 'f5b6441eca241aaf8993dfe75f17ffe1c9067c6a063d53ccd2e04ac06bfc3444',
    },
    images,
    workloads: images.map((image) => ({
      role: image.role, name: 'nession-' + image.role, namespace: 'nession',
      uid: 'uid-' + image.role, generation: 3, observed_generation: 3, ready: true,
      image: image.declared_repository + ':' + image.tag,
      image_id: image.repository + '@' + image.digest,
      digest: image.digest,
    })),
  };
  return enrichReceipt(receipt, {
    source: {
      repository: REPO,
      run_id: 48480856329,
      run_attempt: 1,
      workflow_id: 395306893,
      event: 'workflow_dispatch',
      head_sha: '00c78e2ba8d61d2c95e537a137f4b76d6611364c',
      head_branch: 'main',
      run_environment: 'staging',
    },
    workflowUrl: 'https://github.com/BestNathan/nession/actions/runs/48480856329',
    recordPath: STAGING_DEPLOYMENT_RECORD,
  });
}

function selftestEnvironment() {
  const bodies = commentBodies();
  const record = storeRecordFixture();
  const jobs = releaseJobsFixture();
  const release = {
    tag_name: RELEASE_TAG, draft: false, prerelease: false,
    assets: [{name: 'nession-plugin-1.4.6.zip', digest: PLUGIN_ZIP_SHA256}],
  };
  const pluginFiles = [
    {path: PLUGIN_ROOT + 'mcp.json', mode: '100644', type: 'blob',
      sha: 'a'.repeat(40)},
    {path: PLUGIN_ROOT + 'plugin.json', mode: '100644', type: 'blob',
      sha: 'b'.repeat(40)},
  ];
  for (let index = 2; index < PLUGIN_FILE_COUNT; index += 1) {
    pluginFiles.push({path: PLUGIN_ROOT + 'skills/f' + index + '.md', mode: '100644',
      type: 'blob', sha: String(index).repeat(40).slice(0, 40)});
  }
  const blobs = new Map([
    ['a'.repeat(40), {content: Buffer.from(JSON.stringify(EXPECTED_MCP_JSON)).toString('base64')}],
    ['b'.repeat(40), {content: Buffer.from(JSON.stringify(
      {name: 'nession', version: '1.4.6'})).toString('base64')}],
  ]);
  const fixtures = {
    comments: new Map(Object.entries(bodies).map(([id, body]) => {
      const numeric = Number(id);
      const issue = [7576238792, 7583646164].includes(numeric) ? 5095 : 5096;
      return [id, fixtureComment(numeric, issue, body)];
    })),
    record,
    release,
    jobs,
    pluginFiles,
    blobs,
  };
  const get = async (path) => {
    if (path.startsWith('/repos/' + REPO + '/issues/comments/')) {
      const id = path.split('/').pop();
      const fixture = fixtures.comments.get(id);
      if (!fixture) throw Error('HTTP 404 ' + path);
      return fixture;
    }
    if (path === '/repos/' + REPO + '/pulls/5224') {
      return {number: 5224, state: 'closed', merged_at: '2026-12-10T04:57:15Z',
        base: {ref: 'staging', repo: {full_name: REPO}},
        head: {sha: STAGING_SYNC_HEAD, repo: {full_name: REPO}},
        merge_commit_sha: STAGING_SOURCE_SHA,
        body: 'Integrated main SHA: `' + INTEGRATED_MAIN_SHA + '`'};
    }
    if (path === '/repos/' + REPO + '/pulls/5223') {
      return {number: 5223, state: 'closed', merged_at: '2026-12-10T07:43:41Z',
        base: {ref: 'main', repo: {full_name: REPO}},
        head: {sha: RELEASE_PR_HEAD, repo: {full_name: REPO}},
        merge_commit_sha: RELEASE_PR_MERGE,
        body: 'Refs #5095\nRefs #5096'};
    }
    if (path === '/repos/' + REPO + '/git/commits/' + RELEASE_PR_MERGE) {
      return {sha: RELEASE_PR_MERGE, parents: [{sha: 'c'.repeat(40)},
        {sha: RELEASE_PR_HEAD}]};
    }
    if (path.startsWith('/repos/' + REPO + '/git/commits/40ef')) {
      return {sha: PRODUCTION_GITOPS_REVISION,
        message: 'deploy(production): 1.4.6'};
    }
    if (path === '/repos/' + REPO + '/branches/gitops') {
      return {name: 'gitops', commit: {sha: 'd'.repeat(40)}};
    }
    if (path.startsWith('/repos/' + REPO + '/compare/')) {
      const [, range] = path.split('/compare/');
      const [head, tip] = range.split('...');
      return {base_commit: {sha: head}, merge_base_commit: {sha: head},
        status: 'ahead', behind_by: 0, ahead_by: 2};
    }
    if (path === '/repos/' + REPO + '/actions/runs/' + STAGING_RELEASE_RUN) {
      return {id: STAGING_RELEASE_RUN, run_attempt: 1,
        name: 'Release / Staging Artifacts',
        path: '.github/workflows/release-staging.yml', event: 'push',
        head_branch: 'staging', head_sha: STAGING_SOURCE_SHA,
        status: 'completed', conclusion: 'success'};
    }
    if (path === '/repos/' + REPO + '/contents/' + STAGING_DEPLOYMENT_RECORD +
        '?ref=acceptance-results') {
      return {encoding: 'base64', content: Buffer.from(JSON.stringify(fixtures.record))
        .toString('base64')};
    }
    if (path === '/repos/' + REPO + '/git/ref/tags/' + RELEASE_TAG) {
      return {ref: 'refs/tags/' + RELEASE_TAG,
        object: {type: 'commit', sha: TARGET_SHA}};
    }
    if (path === '/repos/' + REPO + '/releases/tags/' + RELEASE_TAG) return fixtures.release;
    if (path.startsWith('/repos/' + REPO + '/actions/workflows/release-production.yml/runs')) {
      return {workflow_runs: [releaseRunFixture()]};
    }
    if (path === '/repos/' + REPO + '/actions/runs/' + RELEASE_RUN + '/attempts/2') {
      return releaseRunFixture();
    }
    if (path === '/repos/' + REPO + '/actions/runs/' + RELEASE_RUN +
        '/attempts/2/jobs?per_page=100') return fixtures.jobs;
    if (path === '/repos/' + REPO + '/git/ref/tags/' + PLUGIN_TAG) {
      return {ref: 'refs/tags/' + PLUGIN_TAG,
        object: {type: 'commit', sha: PLUGIN_TAG_COMMIT}};
    }
    if (path === '/repos/' + REPO + '/git/commits/' + PLUGIN_TAG_COMMIT) {
      return {sha: PLUGIN_TAG_COMMIT, tree: {sha: 'e'.repeat(40)}};
    }
    if (path === '/repos/' + REPO + '/git/trees/' + 'e'.repeat(40) + '?recursive=1') {
      return {truncated: false, tree: fixtures.pluginFiles};
    }
    if (path.startsWith('/repos/' + REPO + '/git/blobs/')) {
      const sha = path.split('/').pop();
      const blob = fixtures.blobs.get(sha);
      if (!blob) throw Error('HTTP 404 ' + path);
      return blob;
    }
    if (path === '/repos/' + REPO + '/actions/runs/' + FULL_REGRESSION_RUN) {
      return {id: FULL_REGRESSION_RUN, run_attempt: 1,
        path: '.github/workflows/e2e-full-regression.yml', event: 'workflow_dispatch',
        head_sha: TARGET_SHA, status: 'completed', conclusion: 'success'};
    }
    throw Error('unexpected fixture path ' + path);
  };
  return {get, fixtures};
}

export async function selfTestExternalRuntime5095() {
  const targetSha = TARGET_SHA;
  const {get, fixtures} = selftestEnvironment();
  const receipts = await collectExternalRuntime5095({
    repo: REPO, targetSha, stage: 'post-merge', get,
  });
  requireProof(receipts.length === 2, '#5095 self-test must return two receipts');
  requireProof(receipts.every((receipt) => receipt.establishes_sc_verdict === false),
    '#5095 receipts must never establish a verdict');
  requireProof(receipts[0].receipt_kind === 'external_runtime_staging_5095' &&
    receipts[1].receipt_kind === 'external_runtime_production_5095',
  '#5095 receipt kinds mismatch');
  requireProof(receipts[0].deployment_record.mcp.digest === STAGING_MCP_DIGEST &&
    receipts[0].deployment_record.roles.length === 4,
  '#5095 staging deployment facts mismatch');
  requireProof(receipts[1].release.run_id === RELEASE_RUN &&
    receipts[1].release.run_attempt === RELEASE_RUN_ATTEMPT &&
    receipts[1].browser_harness === undefined &&
    receipts[1].production_browser_harness.mcp_tool_count === 37,
  '#5095 production facts mismatch');

  const tamperedAuthor = selftestEnvironment();
  tamperedAuthor.fixtures.comments.get('7576238792').user.login = 'mallory';
  await assertRejects(collectExternalRuntime5095({
    repo: REPO, targetSha, stage: 'post-merge', get: tamperedAuthor.get,
  }), 'owner comment author');
  requireProof((await collectExternalRuntime5095({
    repo: REPO, targetSha, stage: 'staging', get,
  })).length === 0, '#5095 collector must skip non-post-merge stages');

  const tamperedRun = selftestEnvironment();
  const originalRun = tamperedRun.get;
  await assertRejects(collectExternalRuntime5095({
    repo: REPO, targetSha, stage: 'post-merge',
    get: async (path) => path === '/repos/' + REPO + '/actions/runs/' +
      STAGING_RELEASE_RUN ? {...await originalRun(path), conclusion: 'failure'}
      : originalRun(path),
  }), 'staging release conclusion');

  const tamperedRecord = selftestEnvironment();
  tamperedRecord.fixtures.record.images[3].digest = 'sha256:' + '9'.repeat(64);
  await assertRejects(collectExternalRuntime5095({
    repo: REPO, targetSha, stage: 'post-merge', get: tamperedRecord.get,
  }), 'staging deployment digest');

  const editedComment = selftestEnvironment();
  editedComment.fixtures.comments.get('7583646164').updated_at =
    '2026-12-10T10:56:54Z';
  await assertRejects(collectExternalRuntime5095({
    repo: REPO, targetSha, stage: 'post-merge', get: editedComment.get,
  }), 'edited owner comment');
}

export async function selfTestExternalRuntime5096() {
  const targetSha = TARGET_SHA;
  const {get, fixtures} = selftestEnvironment();
  const receipts = await collectExternalRuntime5096({
    repo: REPO, targetSha, stage: 'post-merge', get,
  });
  requireProof(receipts.length === 3, '#5096 self-test must return three receipts');
  requireProof(receipts.every((receipt) => receipt.establishes_sc_verdict === false),
    '#5096 receipts must never establish a verdict');
  requireProof(receipts[0].receipt_kind === 'external_runtime_plugin_publication_5096' &&
    receipts[1].receipt_kind === 'external_runtime_codex_cli_5096' &&
    receipts[2].receipt_kind === 'external_runtime_chatgpt_owner_attestation_5096',
  '#5096 receipt kinds mismatch');
  requireProof(receipts[0].plugin_git_projection.file_count === PLUGIN_FILE_COUNT &&
    receipts[0].plugin_git_projection.mcp_json.mcpServers.nession.url ===
      'https://mcp-nession.bestnathan.top/mcp',
  '#5096 plugin projection facts mismatch');
  requireProof(receipts[1].codex_native_tool_invocation_observed === false &&
    receipts[1].protocol_mcp_tool_call_observed === true &&
    receipts[1].tool_count === 37,
  '#5096 Codex receipt must separate native invocation from the protocol call');
  requireProof(receipts[2].not_proven.includes('token exchange/refresh traces'),
    '#5096 ChatGPT receipt must keep the unproven refresh boundary');
  requireProof(receipts[2].directly_observed_by_owner
    .nession_server_list_agents.registered_agents === 5,
  '#5096 ChatGPT receipt facts mismatch');

  const tamperedZip = selftestEnvironment();
  tamperedZip.fixtures.release.assets[0].digest = 'sha256:' + '9'.repeat(64);
  await assertRejects(collectExternalRuntime5096({
    repo: REPO, targetSha, stage: 'post-merge', get: tamperedZip.get,
  }), 'release asset digest');

  const tamperedTree = selftestEnvironment();
  tamperedTree.fixtures.pluginFiles.pop();
  await assertRejects(collectExternalRuntime5096({
    repo: REPO, targetSha, stage: 'post-merge', get: tamperedTree.get,
  }), 'plugin file count');

  const extensions = selftestEnvironment();
  const mcpBlob = extensions.fixtures.blobs.get('a'.repeat(40));
  mcpBlob.content = Buffer.from(JSON.stringify({
    ...EXPECTED_MCP_JSON,
    extensions: {'com.openai.auth': {type: 'oauth'}},
  })).toString('base64');
  await assertRejects(collectExternalRuntime5096({
    repo: REPO, targetSha, stage: 'post-merge', get: extensions.get,
  }), 'illegal mcp extensions');

  const nativeClaim = selftestEnvironment();
  nativeClaim.fixtures.comments.get('7583647251').body =
    String(nativeClaim.fixtures.comments.get('7583647251').body)
      .replace('SC-04 Truthful Status (Still Pending)', 'Codex invoked the tool');
  await assertRejects(collectExternalRuntime5096({
    repo: REPO, targetSha, stage: 'post-merge', get: nativeClaim.get,
  }), 'edited receipt boundary');

  const foreignTarget = TARGET_SHA.replace(/^0/, '1');
  await assertRejects(collectExternalRuntime5096({
    repo: REPO, targetSha: foreignTarget, stage: 'post-merge', get,
  }), 'unbound target SHA');
}

async function assertRejects(promise, label) {
  let rejected = false;
  try {
    await promise;
  } catch {
    rejected = true;
  }
  requireProof(rejected, 'negative fixture did not reject: ' + label);
}

export async function selfTestExternalRuntime() {
  await selfTestExternalRuntime5095();
  await selfTestExternalRuntime5096();
}

if (import.meta.url === 'file://' + process.argv[1]) {
  if (process.argv[2] !== 'self-test') {
    throw Error('usage: acceptance-external-runtime-5095-5096.mjs self-test');
  }
  selfTestExternalRuntime().then(
    () => console.log('acceptance-external-runtime-5095-5096: self-test passed'),
    (error) => {
      console.error(error.stack || error);
      process.exitCode = 1;
    },
  );
}
