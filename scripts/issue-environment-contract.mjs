// Shared Issue-slot identity and the optional Deploy / Identity receipt extension.
export const ISSUE_ENVIRONMENT_ID = /^staging-(?:0[1-9]|10)$/;
export const ISSUE_ALLOCATION_ID = /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/;
export const ISSUE_POOL_PATH = 'environments/issue-pool.json';

const SHA = /^[a-f0-9]{40}$/;
const REQUEST = /^github:(?:comment|run):[1-9][0-9]{0,15}$/;
const EVIDENCE_KIND = 'nession_issue_deployment_evidence';
const positive = value => Number.isSafeInteger(value) && value > 0;
const matches = (actual, expected) => actual && Object.entries(expected)
  .every(([key, value]) => actual[key] === value);

function check(condition, message) {
  if (!condition) throw new Error(message);
}

export function isIssueDeploymentTopology(item) {
  const environment = item?.environment_id;
  return typeof environment === 'string' && ISSUE_ENVIRONMENT_ID.test(environment) &&
    item.schema_version === 2 && item.namespace === 'nession-' + environment &&
    item.role_contract?.overlays?.[0] === 'environments/' + environment + '/isolated/kustomization.yaml' &&
    item.build?.kind === 'nession_snapshot_build_source';
}

function deploymentFields(item) {
  return {
    repository: item.build.repository, environment_id: item.environment_id,
    source_sha: item.source_sha, gitops_revision: item.gitops_revision,
  };
}

// The trusted caller reads the pool from the same GitOps commit as the overlay.
export function issueDeploymentOwnership(pool, item) {
  if (!isIssueDeploymentTopology(item)) return null;
  check(pool?.schema_version === 1 && Array.isArray(pool.slots) && pool.slots.length <= 10,
    'invalid Issue deployment pool');
  const environments = new Set();
  const owners = new Set();
  const allocations = new Set();
  for (const slot of pool.slots) {
    check(typeof slot?.environment_id === 'string' && ISSUE_ENVIRONMENT_ID.test(slot.environment_id) &&
      !environments.has(slot.environment_id), 'invalid Issue deployment pool inventory');
    environments.add(slot.environment_id);
    if (slot.state === 'free') {
      check(Object.keys(slot).length === 2, 'free slot contains Issue deployment ownership');
      continue;
    }
    check(['allocated', 'releasing'].includes(slot.state) && positive(slot.owner_issue) &&
      typeof slot.allocation_id === 'string' && ISSUE_ALLOCATION_ID.test(slot.allocation_id) &&
      !owners.has(slot.owner_issue) && !allocations.has(slot.allocation_id),
    'invalid or duplicate Issue deployment ownership');
    owners.add(slot.owner_issue);
    allocations.add(slot.allocation_id);
  }
  const slot = pool.slots.find(candidate => candidate.environment_id === item.environment_id);
  if (slot?.state !== 'allocated' || !slot.desired) return null;
  const { desired } = slot;
  check(matches(desired, {
    source_sha: item.source_sha, manifest_artifact_id: item.build.artifact_id,
    manifest_artifact_digest: item.build.artifact_digest, build_config_digest: item.build.build_config_digest,
  }) && REQUEST.test(slot.desired_request_id ?? '') &&
    Object.keys(desired.image_digests ?? {}).length === item.images.length &&
    item.images.every(image => desired.image_digests[image.role] === image.pinned_digest),
  'Issue pool desired snapshot does not match deployment identity');
  return {
    ...deploymentFields(item), issue_number: slot.owner_issue, allocation_id: slot.allocation_id,
    request_id: slot.desired_request_id, state: slot.state, desired,
  };
}

export function validateIssueDeploymentEvidence(raw, item) {
  check(isIssueDeploymentTopology(item) && item.remote_observation?.samples?.length === 2,
    'Issue deployment evidence requires the isolated topology and two authenticated probe samples');
  const binding = {
    schema_version: 1, kind: EVIDENCE_KIND, ...deploymentFields(item),
    result: 'success', startup: 'success', health: 'success',
  };
  check(matches(raw, binding) && positive(raw.issue_number) &&
    typeof raw.allocation_id === 'string' && ISSUE_ALLOCATION_ID.test(raw.allocation_id) &&
    typeof raw.request_id === 'string' && REQUEST.test(raw.request_id) &&
    Object.keys(raw).length === Object.keys(binding).length + 4 && SHA.test(binding.source_sha) &&
    SHA.test(binding.gitops_revision), 'Issue deployment evidence identity is invalid');
  check(Array.isArray(raw.workloads) && raw.workloads.length === item.workloads.length,
    'Issue deployment evidence requires every workload probe');
  const workloads = item.workloads.map(({ role, uid, generation, digest }) => {
    const expected = { role, uid, generation, digest, started: true, ready: true, available: true };
    const found = raw.workloads.find(probe => probe?.role === role);
    check(matches(found, expected) && Object.keys(found).length === Object.keys(expected).length,
      'Issue deployment startup, health or workload probe does not match: ' + role);
    return expected;
  });
  return { ...binding, issue_number: raw.issue_number, allocation_id: raw.allocation_id,
    request_id: raw.request_id, workloads };
}

export function issueDeploymentEvidence(item, ownership, workloads) {
  check(ownership?.state === 'allocated' && matches(ownership, deploymentFields(item)),
    'Issue deployment observation requires fenced ownership');
  return validateIssueDeploymentEvidence({
    schema_version: 1, kind: EVIDENCE_KIND, ...deploymentFields(item),
    issue_number: ownership.issue_number, allocation_id: ownership.allocation_id,
    request_id: ownership.request_id, result: 'success', startup: 'success', health: 'success', workloads,
  }, item);
}
