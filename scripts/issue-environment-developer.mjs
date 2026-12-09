// Read-only authorization of a Developer deploy from protected Publisher and Store evidence.
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';

import { extractPublisherWriterSha } from '../pages/scripts/qwen-lineage-reader.mjs';
import { parseContents } from './acceptance-staging-history-proof.mjs';
import { selectOriginalArtifact } from './ci/qwen-lineage-artifact-prestage.mjs';
import { ISSUE_ENVIRONMENT_REPO, readNativeIssue } from './issue-environment-command.mjs';
import { validRequest } from './issue-environment-lifecycle.mjs';
import { loadRegistry, resolveIdentity } from './lib/agent/harness/contract.mjs';
import { validateAuthenticatedAgentReceipt } from './lib/agent/orchestration/result-artifact.mjs';
import { qwenPublisherIntentPath, validateQwenPublisherIntent } from './lib/agent/publisher/store-intent.mjs';
import { isOpenAcceptanceIssue, parsePreMergeIssueNumbers } from './requirement-acceptance.mjs';

const REPO = ISSUE_ENVIRONMENT_REPO;
const SHA = /^[a-f0-9]{40}$/;
const PRODUCER_FILE = /^([1-9][0-9]{0,15})-1-([a-f0-9]{64})\.json$/;
const PUBLISHER = '.github/workflows/store-qwen-publisher.yml';
const WORKER = '.github/workflows/agent-develop.yml';
const PUBLISH_STEPS = [
  'Authenticate original Qwen and publish/reconcile one real PR',
  'Publish bounded Developer v2 producer and Store writer receipt',
];
const ACTIONS_BOT = 41898282;
const OWNER = 26139217;
const MAX_ARCHIVE = 512 * 1024;
const REGISTRY = fileURLToPath(new URL('../automation/agents/registry.json', import.meta.url));
const positive = value => Number.isSafeInteger(value) && value > 0;
const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');

function check(condition, message) {
  if (!condition) throw new Error('Issue Developer deployment: ' + message);
}

function authorizeGrant(grant, issueNumber) {
  check(grant && !Array.isArray(grant) && Object.keys(grant).sort().join(',') === 'agent_id,issue_number' &&
    grant.issue_number === issueNumber && grant.agent_id === 'dev-qwen-01',
  'need an explicit owner grant for this exact Issue and supported Developer');
  const registry = loadRegistry(REGISTRY);
  const identity = resolveIdentity(registry, grant.agent_id, 'implement', registry.instances[grant.agent_id]?.environment);
  check(identity.role === 'developer', 'owner grant identity is no longer a registered Developer');
  return identity.agent_id;
}

function assertOpenIssue(issue) {
  check(Array.isArray(issue.labels) && isOpenAcceptanceIssue(issue), 'open native Issue required');
}

function assertCurrentPull(pull, { issueNumber, pullNumber, expectedHead }) {
  const [owner, repository] = REPO.split('/');
  const associations = parsePreMergeIssueNumbers(pull?.body, owner, repository, pull?.title);
  check(pull?.number === pullNumber && positive(pull.id) && pull.state === 'open' &&
    pull.head?.repo?.full_name === REPO && pull.head.sha === expectedHead &&
    pull.base?.repo?.full_name === REPO && pull.base.ref === 'main' &&
    SHA.test(pull.base.sha ?? '') && associations.length === 1 && associations[0] === issueNumber,
  'open same-repository exact PR and unambiguous Issue association required');
}

function liveIdentity(issue, pull) {
  return JSON.stringify([
    issue.id, issue.number, issue.state, issue.updated_at,
    pull?.id, pull?.number, pull?.state, pull?.draft, pull?.head?.sha, pull?.head?.ref,
    pull?.base?.sha, pull?.base?.ref, pull?.updated_at, pull?.title, pull?.body,
  ]);
}

function assertRun(run, runId, { name, path }) {
  return run?.id === runId && run.run_attempt === 1 && positive(run.workflow_id) &&
    run.name === name && run.path === path && run.head_branch === 'main' &&
    SHA.test(run.head_sha ?? '') && run.status === 'completed' && run.conclusion === 'success' &&
    run.repository?.full_name === REPO && run.head_repository?.full_name === REPO;
}

async function assertAncestor(get, ancestor, descendant, message) {
  if (ancestor === descendant) return;
  const result = await get('compare/' + ancestor + '...' + descendant + '?per_page=1');
  check(result?.status === 'ahead' && result.merge_base_commit?.sha === ancestor, message);
}

function refSha(response, name) {
  check(response?.ref === 'refs/heads/' + name && response.object?.type === 'commit' &&
    SHA.test(response.object.sha ?? ''), 'cannot pin protected ' + name);
  return response.object.sha;
}

async function verifyPublisherRun(get, publisherRunId) {
  const route = 'actions/runs/' + publisherRunId + '/attempts/1';
  const [run, status, main, workflow] = await Promise.all([
    get(route), get(route + '/jobs?per_page=100'), get('git/ref/heads/main'),
    get('actions/workflows/store-qwen-publisher.yml'),
  ]);
  const actor = run?.actor?.id;
  check(assertRun(run, publisherRunId, { name: 'Store / Qwen Publisher', path: PUBLISHER }) &&
    workflow?.id === run.workflow_id && workflow.path === PUBLISHER &&
    validRequest({ id: 'github:run:' + run.id, created_at: run.created_at }) &&
    ((run.event === 'workflow_dispatch' && actor === ACTIONS_BOT && run.triggering_actor?.id === ACTIONS_BOT) ||
      (run.event === 'workflow_run' && [ACTIONS_BOT, OWNER].includes(actor))),
  'Publisher run is outside the exact trusted main workflow and attempt');
  await assertAncestor(get, run.head_sha, refSha(main, 'main'), 'Publisher run is outside protected main ancestry');
  check(Array.isArray(status?.jobs) && status.jobs.length === status.total_count && status.jobs.length <= 100,
    'Publisher job inventory is incomplete');
  const jobs = status.jobs.filter(job => job?.name === 'publish');
  const job = jobs[0];
  check(jobs.length === 1 && job.run_id === run.id && job.run_attempt === 1 && job.head_sha === run.head_sha &&
    job.status === 'completed' && job.conclusion === 'success' && Array.isArray(job.steps) &&
    PUBLISH_STEPS.every(name => job.steps.filter(step =>
      step.name === name && step.status === 'completed' && step.conclusion === 'success').length === 1),
  'Publisher job did not authenticate and publish the Developer result');
  return run;
}

async function readPublication(get, downloadZip, run, issueNumber) {
  const list = await get('actions/runs/' + run.id + '/artifacts?per_page=100');
  const artifact = selectOriginalArtifact(list, run, 'qwen-developer-v2-' + run.id + '-1');
  const bytes = await downloadZip(artifact.id);
  check(Buffer.isBuffer(bytes) && bytes.length <= MAX_ARCHIVE &&
    'sha256:' + sha256(bytes) === artifact.digest, 'Publisher Artifact digest mismatch');
  const writerSha = extractPublisherWriterSha(bytes);
  check(SHA.test(writerSha ?? ''), 'Publisher Artifact does not identify the immutable Store writer');
  const storeSha = refSha(await get('git/ref/heads/agent-store'), 'agent-store');
  await assertAncestor(get, writerSha, storeSha, 'Publisher writer is outside protected Store ancestry');

  // The authenticated Publisher provides the writer SHA. Its exact Git commit
  // must add the canonical producer record for this Issue, with no discovery
  // from a PR body, artifact text locator or caller-supplied filesystem path.
  const commit = await get('commits/' + writerSha + '?per_page=100');
  const prefix = 'workflows/issues/' + issueNumber;
  const producerPrefix = prefix + '/producer-results-v2/';
  check(commit?.sha === writerSha && Array.isArray(commit.files) && commit.files.length < 100,
    'Publisher Store commit is incomplete');
  const records = commit.files.filter(file => typeof file?.filename === 'string' &&
    file.filename.startsWith(producerPrefix) && file.status === 'added');
  const producerPath = records[0]?.filename;
  const match = records.length === 1 && PRODUCER_FILE.exec(producerPath.slice(producerPrefix.length));
  check(match && positive(Number(match[1])), 'Publisher Store commit lacks its exact Issue producer record');
  const intentPath = prefix + '/results/' + match[1] + '-1-' + match[2] + '.json';
  const [original, retained, rawIntent] = await Promise.all([
    get('contents/' + producerPath + '?ref=' + writerSha),
    get('contents/' + producerPath + '?ref=' + storeSha),
    get('contents/' + intentPath + '?ref=' + writerSha),
  ]);
  const record = validateAuthenticatedAgentReceipt(parseContents(original, producerPath));
  parseContents(retained, producerPath);
  check(Buffer.from(original.content, 'base64').equals(Buffer.from(retained.content, 'base64')),
    'protected Store receipt changed after publication');
  const intent = validateQwenPublisherIntent(parseContents(rawIntent, intentPath));
  check(qwenPublisherIntentPath(intent) === intentPath && intent.publisher_run_id === run.id &&
    intent.target_main_sha === run.head_sha && intent.issue === issueNumber &&
    intent.action_id === record.action_id && intent.worker_run_id === record.source.run_id &&
    intent.worker_run_attempt === record.source.attempt && intent.worker_source_sha === record.source.input_sha,
  'Publisher Intent does not bind this exact completed publication and Worker');
  return { record, intent };
}

async function verifyWorkerArtifact(get, record, intent) {
  const runId = intent.worker_run_id;
  const [run, list, workflow] = await Promise.all([
    get('actions/runs/' + runId + '/attempts/1'),
    get('actions/runs/' + runId + '/artifacts?per_page=100'), get('actions/workflows/agent-develop.yml'),
  ]);
  check(assertRun(run, runId, { name: 'Agent / Development', path: WORKER }) &&
    workflow?.id === run.workflow_id && workflow.path === WORKER && run.event === 'workflow_dispatch' &&
    run.head_sha === intent.worker_sha && run.actor?.id === ACTIONS_BOT,
  'Worker run identity differs from the authenticated Publisher Intent');
  const artifact = selectOriginalArtifact(list, run, 'development-worker-' + runId + '-1');
  check(artifact.id === record.artifact.id && artifact.digest === record.artifact.digest,
    'Worker Artifact differs from the immutable Developer receipt');
}

/** ownerGrant is protected repo configuration, never a dispatch input. Both
 * read adapters must belong to the trusted main workflow. Only deploy is
 * admitted and downstream writer calls must recheck this proof when applying. */
export async function verifyIssueEnvironmentDeveloper({
  publisherRunId, publisherAttempt, issueNumber, pullNumber, expectedHead, ownerGrant, get, downloadZip,
}) {
  check([publisherRunId, issueNumber, pullNumber].every(positive) && publisherAttempt === 1 &&
    SHA.test(expectedHead ?? '') && typeof get === 'function' && typeof downloadZip === 'function',
  'exact Publisher attempt, Issue, PR and head are required');
  const agentId = authorizeGrant(ownerGrant, issueNumber);
  const readIssue = () => readNativeIssue(issueNumber, route => get(route.slice(('/repos/' + REPO + '/').length)));
  const readPull = () => get('pulls/' + pullNumber);
  const target = { issueNumber, pullNumber, expectedHead };
  const [issue, pull] = await Promise.all([readIssue(), readPull()]);
  assertOpenIssue(issue);
  assertCurrentPull(pull, target);
  const run = await verifyPublisherRun(get, publisherRunId);
  const { record, intent } = await readPublication(get, downloadZip, run, issueNumber);
  check(record.schema_version === 2 && record.result.kind === 'developer' && record.issue === issueNumber &&
    record.source.agent_id === agentId && record.implementing_pr.number === pullNumber &&
    record.implementing_pr.head_sha_at_attestation === expectedHead && pull.head.ref === intent.branch,
  'Developer receipt does not bind the authorized Issue, registered agent and exact published PR head');
  await verifyWorkerArtifact(get, record, intent);

  const [currentIssue, currentPull] = await Promise.all([readIssue(), readPull()]);
  check(liveIdentity(currentIssue, currentPull) === liveIdentity(issue, pull),
    'Issue or exact PR identity changed while verifying publication');
  assertOpenIssue(currentIssue);
  assertCurrentPull(currentPull, target);
  return { issue: currentIssue, plan: {
    handler: 'issue-environment', issue_number: issueNumber, action: 'deploy', agent_id: agentId,
    target_sha: expectedHead, request_id: 'github:run:' + publisherRunId, created_at: run.created_at,
  } };
}
