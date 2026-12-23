// #5554 external-runtime acceptance receipt (real ChatGPT native App on live staging).
//
// Authenticates the owner's immutable external-runtime comments on #5554 and
// cross-checks them against the exact GitHub-visible bracketed staging
// Deploy / Identity runs and stored attestation records on acceptance-results.
// This collector is strictly read-only: it never dispatches workflows, reads
// credentials, comments, or mutates an Issue/PR/ref.
//
// A receipt is evidence, not a Success-Criterion verdict. The trusted Issue
// projector alone decides Pass/Pending.
import { authenticateOwnerComment } from './acceptance-external-runtime-5095-5096.mjs';
import { enrichReceipt, validateStoredRecord } from './deployment-attestation-ingest.mjs';

const REPO = 'BestNathan/nession';
const SHA = /^[a-f0-9]{40}$/;

const TARGET_SHA = 'be7b6400d0b20a8212453a0d97d1962889e1d3b6';
const STAGING_MCP_DIGEST =
  'sha256:aa99c64d83d94c5d4cab0214e11a38da64d515665c98959883d2f50daf313a20';
const STAGING_MCP_TAG =
  'mcp-snapshot-be7b6400d0b20a8212453a0d97d1962889e1d3b6-8832c3dd1fd880b9208f948a42b922d8ac68262a29e2554fd789f54496e2f879';

const PRE_DEPLOY_RUN = 51236134036;
const PRE_DEPLOY_RECORD = 'runs/2026-12-23/51236134036-1/deployment/staging.json';
const POST_DEPLOY_RUN = 51279887854;
const POST_DEPLOY_RECORD = 'runs/2026-12-23/51279887854-1/deployment/staging.json';

const WIRE_PRECHECK_COMMENT = 7982873409;
const CHATGPT_OBSERVATION_COMMENT = 7984408853;

const REQUIRED_DEPLOY_JOBS = Object.freeze(['attest', 'authenticated-staging-read']);

const WIRE_PRECHECK_SUBSTRINGS = Object.freeze([
  'Live Staging MCP Automated Pre-Check Passed (`be7b6400d0`',
  'mac-staging-5546-5554-kiBmvu',
  'https://staging-mcp-nession.bestnathan.top/mcp',
  '51236134036',
  '`isError: false`',
  '`outcome: "ok"`',
  '`hasNativeImageBlock: true`',
  '`mimeType: "image/png"`',
  '`validPngMagic: true`',
  '`pngBytes: 11191`',
  '`756x469`',
  '`hasImageB64InStructured: false`',
]);

const CHATGPT_OBSERVATION_SUBSTRINGS = Object.freeze([
  'Real ChatGPT Native App Staging Acceptance Observation (`SC-03`, 2026-12-23, `be7b6400d0`)',
  'https://staging-mcp-nession.bestnathan.top/mcp',
  '51236134036',
  TARGET_SHA,
  'mac-staging-5546-5554-kiBmvu',
  'ui://nession/chrome-list.html',
  'ui://nession/chrome-view.html',
  '5b589e1c-9b56-4556-91b9-7e58a32e3c31',
  '11,191 bytes',
  'b1fafd58-d0e9-4100-8276-0865071b8d0e',
  '51,660 bytes',
  '**Refresh**',
  'chrome_tab_read_only_access',
  'permission_denied',
  '**Revoke all**',
  'chrome_tab_not_found',
  'shared_tabs: []',
  'explicit host limitation recorded',
  'non-blocking',
]);

function requireProof(ok, why) {
  if (!ok) throw Error('external-runtime-5554: ' + why);
}

function safeGet(get, path, why) {
  return Promise.resolve().then(() => get(path)).catch((error) => {
    throw Error('external-runtime-5554: ' + why + ': ' + (error?.message ?? error));
  });
}

async function readOwnerComment(get, id, required, label) {
  const comment = await safeGet(
    get,
    '/repos/' + REPO + '/issues/comments/' + id,
    label + ' comment unavailable',
  );
  return authenticateOwnerComment(comment, { issue: 5554, id, required, label });
}

function deploymentRoleFacts(images, workloads) {
  const roles = (Array.isArray(images) ? images : [])
    .map((image) => ({ role: image.role, tag: image.tag, digest: image.digest }));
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

async function verifyStagingDeployBracket(get, { runId, recordPath, label }) {
  const base = '/repos/' + REPO;
  const [run, jobsResp, contentResp] = await Promise.all([
    safeGet(get, base + '/actions/runs/' + runId, label + ' run unavailable'),
    safeGet(get, base + '/actions/runs/' + runId + '/attempts/1/jobs?per_page=100',
      label + ' jobs unavailable'),
    safeGet(get, base + '/contents/' + recordPath + '?ref=acceptance-results',
      label + ' deployment record unavailable'),
  ]);

  requireProof(run?.id === runId && run?.run_attempt === 1,
    label + ': run id/attempt mismatch');
  requireProof(run?.path === '.github/workflows/deploy-identity.yml',
    label + ': workflow path mismatch');
  requireProof(run?.status === 'completed' && run?.conclusion === 'success',
    label + ': run did not complete with success');

  const jobs = Array.isArray(jobsResp?.jobs) ? jobsResp.jobs : [];
  for (const requiredName of REQUIRED_DEPLOY_JOBS) {
    const job = jobs.find((item) => item?.name === requiredName);
    requireProof(job && job.status === 'completed' && job.conclusion === 'success',
      label + ': required job ' + requiredName + ' did not succeed');
  }

  requireProof(contentResp?.encoding === 'base64' && typeof contentResp?.content === 'string',
    label + ': deployment record is not a base64 content object');
  let stored;
  try {
    stored = validateStoredRecord(JSON.parse(
      Buffer.from(contentResp.content, 'base64').toString('utf8')));
  } catch (error) {
    throw Error('external-runtime-5554: invalid ' + label + ' deployment record: ' +
      (error?.message ?? error));
  }
  requireProof(stored.record_path === recordPath,
    label + ': deployment record path mismatch');
  requireProof(stored.item.environment_id === 'staging',
    label + ': deployment environment is not staging');
  requireProof(stored.item.source_sha === TARGET_SHA,
    label + ': deployment source_sha mismatch');
  requireProof(stored.item.status === 'Attested',
    label + ': deployment status is not Attested');
  const roles = deploymentRoleFacts(stored.item.images, stored.item.workloads);
  requireProof(
    roles.mcp?.tag === STAGING_MCP_TAG &&
      roles.mcp?.digest === STAGING_MCP_DIGEST &&
      roles.mcp?.ready === true,
    label + ': staging mcp image/digest/readiness mismatch',
  );

  return Object.freeze({
    run_id: run.id,
    run_attempt: run.run_attempt,
    workflow_path: run.path,
    status: run.status,
    conclusion: run.conclusion,
    verified_jobs: REQUIRED_DEPLOY_JOBS,
    record_path: stored.record_path,
    execution_id: stored.execution_id,
    environment_id: stored.item.environment_id,
    source_sha: stored.item.source_sha,
    gitops_revision: stored.item.gitops_revision,
    attestation_status: stored.item.status,
    mcp: roles.mcp,
  });
}

export async function collectExternalRuntime5554({ repo, targetSha, stage, get }) {
  if (stage !== 'post-merge') return [];
  requireProof(
    repo === REPO && SHA.test(String(targetSha || '')) && typeof get === 'function',
    'wrong repository, target or reader',
  );
  requireProof(
    targetSha.toLowerCase() === TARGET_SHA,
    'the #5554 external-runtime receipt is bound to staging source ' + TARGET_SHA + ' only',
  );

  const [wireComment, chatgptComment, preDeploy, postDeploy] = await Promise.all([
    readOwnerComment(get, WIRE_PRECHECK_COMMENT, WIRE_PRECHECK_SUBSTRINGS,
      '#5554 staging MCP wire pre-check'),
    readOwnerComment(get, CHATGPT_OBSERVATION_COMMENT, CHATGPT_OBSERVATION_SUBSTRINGS,
      '#5554 real ChatGPT native App observation'),
    verifyStagingDeployBracket(get, {
      runId: PRE_DEPLOY_RUN,
      recordPath: PRE_DEPLOY_RECORD,
      label: '#5554 pre-execution Deploy / Identity (staging)',
    }),
    verifyStagingDeployBracket(get, {
      runId: POST_DEPLOY_RUN,
      recordPath: POST_DEPLOY_RECORD,
      label: '#5554 post-execution Deploy / Identity (staging)',
    }),
  ]);

  requireProof(
    preDeploy.source_sha === postDeploy.source_sha &&
      preDeploy.mcp.digest === postDeploy.mcp.digest,
    '#5554 pre/post staging deployment bracket drifted across acceptance execution',
  );

  return [Object.freeze({
    schema_version: 1,
    receipt_kind: 'external_runtime_chatgpt_staging_5554',
    target_sha: TARGET_SHA,
    live_staging_mcp_url: 'https://staging-mcp-nession.bestnathan.top/mcp',
    isolated_staging_agent: 'mac-staging-5546-5554-kiBmvu',
    owner_comments: Object.freeze({
      wire_precheck: wireComment,
      chatgpt_observation: chatgptComment,
    }),
    staging_deployment_bracket: Object.freeze({
      pre_execution: preDeploy,
      post_execution: postDeploy,
      source_sha_invariant: true,
      mcp_digest_invariant: true,
    }),
    verified_mcp_wire_boundary: Object.freeze({
      chrome_id: '95b87bd6-5c31-43a1-8185-d6b2d79f082e',
      is_error: false,
      outcome: 'ok',
      has_native_image_block: true,
      mime_type: 'image/png',
      valid_png_magic: true,
      dimensions: '756x469',
      png_bytes: 11191,
      has_image_b64_in_structured_content: false,
    }),
    owner_observed_chatgpt_native_app: Object.freeze({
      chrome_list_app_uri: 'ui://nession/chrome-list.html',
      chrome_view_app_uri: 'ui://nession/chrome-view.html',
      managed_chrome: Object.freeze({
        chrome_id: '5b589e1c-9b56-4556-91b9-7e58a32e3c31',
        ownership: 'managed',
        transport: 'cdp',
        access: 'interactive',
        dimensions: '756x469',
        png_bytes: 11191,
        visibly_rendered_in_native_app: true,
        structured_content_free_of_image_b64: true,
        cleaned_up: true,
      }),
      paired_chrome: Object.freeze({
        chrome_id: 'b1fafd58-d0e9-4100-8276-0865071b8d0e',
        ownership: 'external',
        transport: 'extension',
        access: 'read_only',
        dimensions: '2400x1404',
        png_bytes: 51660,
        visibly_rendered_in_native_app: true,
        structured_content_free_of_image_b64: true,
        read_only_click_error: 'chrome_tab_read_only_access',
        read_only_click_outcome: 'permission_denied',
        revoke_all_screenshot_error: 'chrome_tab_not_found',
        revoke_all_shared_tabs_empty: true,
      }),
      native_app_refresh_confirmed_by_owner: true,
      model_direct_image_readback: Object.freeze({
        forwarded_by_chatgpt_host: false,
        explicit_host_limitation_recorded: true,
        owner_accepted_non_blocking_per_sc03: true,
      }),
    }),
    not_proven: Object.freeze([
      'ChatGPT host forwarding of MCP ImageContent directly into the LLM model context (explicit host limitation recorded and accepted as non-blocking per SC-03)',
      'independent visual re-inspection of stale-frame clearing inside ChatGPT UI after Revoke all (tool returned chrome_tab_not_found and shared_tabs: []; UI stale-frame clearing is covered by automated browser E2E mcp-apps-browser.ts in SC-02)',
    ]),
    ownership_boundary:
      'Live ChatGPT native App UI rendering, Refresh interaction, read_only denial and Revoke all observations are owner-attested in authenticated unedited owner comments; the pre/post staging Deploy / Identity runs, jobs and stored attestation records on acceptance-results are independently re-read and validated from GitHub by the trusted collector.',
    establishes_sc_verdict: false,
  })];
}

// ---------------------------------------------------------------------------
// Self-test: deterministic positive/negative fixtures with no network access.
// ---------------------------------------------------------------------------

function fixtureComment(id, body) {
  return {
    id,
    user: { login: 'BestNathan', type: 'User' },
    author_association: 'OWNER',
    issue_url: 'https://api.github.com/repos/' + REPO + '/issues/5554',
    created_at: '2026-12-23T07:49:22Z',
    updated_at: '2026-12-23T07:49:22Z',
    body,
  };
}

function storedRecordFixture(runId, recordPath, gitopsRevision) {
  const images = [
    {
      role: 'agent', repository: 'ghcr.io/bestnathan/nession',
      declared_repository: 'ghcr.io/bestnathan/nession',
      tag: 'agent-snapshot-be7b6400d0', digest: 'sha256:' + '1'.repeat(64),
    },
    {
      role: 'server', repository: 'ghcr.io/bestnathan/nession',
      declared_repository: 'ghcr.io/bestnathan/nession',
      tag: 'server-snapshot-be7b6400d0', digest: 'sha256:' + '2'.repeat(64),
    },
    {
      role: 'ui', repository: 'ghcr.io/bestnathan/nession',
      declared_repository: 'ghcr.io/bestnathan/nession',
      tag: 'ui-snapshot-be7b6400d0', digest: 'sha256:' + '3'.repeat(64),
    },
    {
      role: 'mcp', repository: 'ghcr.io/bestnathan/nession',
      declared_repository: 'ghcr.io/bestnathan/nession',
      tag: STAGING_MCP_TAG, digest: STAGING_MCP_DIGEST,
    },
  ];
  const receipt = {
    schema_version: 2,
    kind: 'nession_deployment_attestation',
    status: 'Attested',
    environment_id: 'staging',
    namespace: 'nession',
    cluster_context: 'ci',
    gitops_revision: gitopsRevision,
    observed_at: '2026-12-23T06:40:00.000Z',
    source_sha: TARGET_SHA,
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
      run_id: 51100000001,
      run_attempt: 1,
      workflow_id: 382167538,
      event: 'push',
      head_branch: 'staging',
      head_sha: TARGET_SHA,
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
      run_id: runId,
      run_attempt: 1,
      workflow_id: 395306893,
      event: 'workflow_dispatch',
      head_sha: '958d7374a4dc4fa12945f08e37449353fb3fdf44',
      head_branch: 'main',
      run_environment: 'staging',
    },
    workflowUrl: 'https://github.com/BestNathan/nession/actions/runs/' + runId,
    recordPath,
  });
}

function selftestEnvironment() {
  const fixtures = {
    comments: new Map([
      [String(WIRE_PRECHECK_COMMENT),
        fixtureComment(WIRE_PRECHECK_COMMENT, WIRE_PRECHECK_SUBSTRINGS.join('\n'))],
      [String(CHATGPT_OBSERVATION_COMMENT),
        fixtureComment(CHATGPT_OBSERVATION_COMMENT, CHATGPT_OBSERVATION_SUBSTRINGS.join('\n'))],
    ]),
    runs: new Map([
      [PRE_DEPLOY_RUN, {
        id: PRE_DEPLOY_RUN, run_attempt: 1,
        path: '.github/workflows/deploy-identity.yml',
        status: 'completed', conclusion: 'success',
      }],
      [POST_DEPLOY_RUN, {
        id: POST_DEPLOY_RUN, run_attempt: 1,
        path: '.github/workflows/deploy-identity.yml',
        status: 'completed', conclusion: 'success',
      }],
    ]),
    jobs: new Map([
      [PRE_DEPLOY_RUN, {
        jobs: REQUIRED_DEPLOY_JOBS.map((name) => ({
          name, status: 'completed', conclusion: 'success',
        })),
      }],
      [POST_DEPLOY_RUN, {
        jobs: REQUIRED_DEPLOY_JOBS.map((name) => ({
          name, status: 'completed', conclusion: 'success',
        })),
      }],
    ]),
    records: new Map([
      [PRE_DEPLOY_RECORD, storedRecordFixture(
        PRE_DEPLOY_RUN, PRE_DEPLOY_RECORD, 'c36ef264b7d4edb7140f1f491d9371f748d3e7d7')],
      [POST_DEPLOY_RECORD, storedRecordFixture(
        POST_DEPLOY_RUN, POST_DEPLOY_RECORD, '02b11bfce91ff4518e59e55b89acf0f220344850')],
    ]),
  };

  const get = async (path) => {
    if (path.startsWith('/repos/' + REPO + '/issues/comments/')) {
      const id = path.split('/').pop();
      const comment = fixtures.comments.get(id);
      if (!comment) throw Error('HTTP 404 ' + path);
      return comment;
    }
    for (const runId of [PRE_DEPLOY_RUN, POST_DEPLOY_RUN]) {
      if (path === '/repos/' + REPO + '/actions/runs/' + runId) {
        return fixtures.runs.get(runId);
      }
      if (path === '/repos/' + REPO + '/actions/runs/' + runId + '/attempts/1/jobs?per_page=100') {
        return fixtures.jobs.get(runId);
      }
    }
    for (const recordPath of [PRE_DEPLOY_RECORD, POST_DEPLOY_RECORD]) {
      if (path === '/repos/' + REPO + '/contents/' + recordPath + '?ref=acceptance-results') {
        return {
          encoding: 'base64',
          content: Buffer.from(JSON.stringify(fixtures.records.get(recordPath))).toString('base64'),
        };
      }
    }
    throw Error('unexpected fixture path ' + path);
  };
  return { get, fixtures };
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

export async function selfTestExternalRuntime5554() {
  const { get } = selftestEnvironment();
  const receipts = await collectExternalRuntime5554({
    repo: REPO, targetSha: TARGET_SHA, stage: 'post-merge', get,
  });
  requireProof(receipts.length === 1, '#5554 self-test must return one receipt');
  requireProof(receipts[0].establishes_sc_verdict === false,
    '#5554 receipt must never establish a verdict');
  requireProof(receipts[0].receipt_kind === 'external_runtime_chatgpt_staging_5554',
    '#5554 receipt kind mismatch');
  requireProof(
    receipts[0].staging_deployment_bracket.pre_execution.run_id === PRE_DEPLOY_RUN &&
      receipts[0].staging_deployment_bracket.post_execution.run_id === POST_DEPLOY_RUN &&
      receipts[0].staging_deployment_bracket.mcp_digest_invariant === true,
    '#5554 staging deployment bracket mismatch',
  );
  requireProof(
    receipts[0].verified_mcp_wire_boundary.has_native_image_block === true &&
      receipts[0].verified_mcp_wire_boundary.has_image_b64_in_structured_content === false &&
      receipts[0].owner_observed_chatgpt_native_app.model_direct_image_readback
        .explicit_host_limitation_recorded === true,
    '#5554 verified observation fields mismatch',
  );

  requireProof((await collectExternalRuntime5554({
    repo: REPO, targetSha: TARGET_SHA, stage: 'staging', get,
  })).length === 0, '#5554 collector must skip non-post-merge stages');

  const tamperedAuthor = selftestEnvironment();
  tamperedAuthor.fixtures.comments.get(String(CHATGPT_OBSERVATION_COMMENT)).user.login = 'mallory';
  await assertRejects(collectExternalRuntime5554({
    repo: REPO, targetSha: TARGET_SHA, stage: 'post-merge', get: tamperedAuthor.get,
  }), 'owner comment author');

  const editedComment = selftestEnvironment();
  editedComment.fixtures.comments.get(String(WIRE_PRECHECK_COMMENT)).updated_at =
    '2026-12-23T08:00:00Z';
  await assertRejects(collectExternalRuntime5554({
    repo: REPO, targetSha: TARGET_SHA, stage: 'post-merge', get: editedComment.get,
  }), 'edited owner comment');

  const tamperedBody = selftestEnvironment();
  tamperedBody.fixtures.comments.get(String(CHATGPT_OBSERVATION_COMMENT)).body =
    String(tamperedBody.fixtures.comments.get(String(CHATGPT_OBSERVATION_COMMENT)).body)
      .replace('chrome_tab_read_only_access', 'allowed');
  await assertRejects(collectExternalRuntime5554({
    repo: REPO, targetSha: TARGET_SHA, stage: 'post-merge', get: tamperedBody.get,
  }), 'missing required observation substring');

  const failedRun = selftestEnvironment();
  failedRun.fixtures.runs.get(POST_DEPLOY_RUN).conclusion = 'failure';
  await assertRejects(collectExternalRuntime5554({
    repo: REPO, targetSha: TARGET_SHA, stage: 'post-merge', get: failedRun.get,
  }), 'post-execution Deploy / Identity conclusion');

  const failedJob = selftestEnvironment();
  failedJob.fixtures.jobs.get(PRE_DEPLOY_RUN).jobs[1].conclusion = 'failure';
  await assertRejects(collectExternalRuntime5554({
    repo: REPO, targetSha: TARGET_SHA, stage: 'post-merge', get: failedJob.get,
  }), 'authenticated-staging-read job conclusion');

  const tamperedDigest = selftestEnvironment();
  tamperedDigest.fixtures.records.get(POST_DEPLOY_RECORD).images[3].digest =
    'sha256:' + '9'.repeat(64);
  await assertRejects(collectExternalRuntime5554({
    repo: REPO, targetSha: TARGET_SHA, stage: 'post-merge', get: tamperedDigest.get,
  }), 'tampered staging mcp digest');

  await assertRejects(collectExternalRuntime5554({
    repo: REPO, targetSha: TARGET_SHA.replace(/^b/, 'a'), stage: 'post-merge', get,
  }), 'unbound target SHA');
}

if (import.meta.url === 'file://' + process.argv[1]) {
  if (process.argv[2] !== 'self-test') {
    throw Error('usage: acceptance-external-runtime-5554.mjs self-test');
  }
  selfTestExternalRuntime5554().then(
    () => console.log('acceptance-external-runtime-5554: self-test passed'),
    (error) => {
      console.error(error.stack || error);
      process.exitCode = 1;
    },
  );
}
