// Plan one next action from trusted Issue, allocation, snapshot and deployment
// readbacks. The existing writers still own snapshot publication and rollout.
import { createHash } from 'node:crypto';
import { validateAcceptancePlan } from './acceptance-plan.mjs';
import { isDeploymentIdentityEnvironment } from './deployment-identity-policy.mjs';
import { canonicalJson, FULL_SHA_PATTERN } from './evidence/contract.mjs';
import { ISSUE_ALLOCATION_ID, ISSUE_ENVIRONMENT_ID } from './issue-environment-contract.mjs';
import { extractSection, isOpenAcceptanceIssue, parseAcceptanceReport, parseSuccessCriteria } from './requirement-acceptance.mjs';

const SHA256 = /^[a-f0-9]{64}$/;
const activeStatuses = new Set(['requested', 'queued', 'pending', 'waiting', 'in_progress', 'awaiting_projection']);

export function issueDeploymentHeld(issue) {
  return (issue.labels ?? []).some(label =>
    ['status:blocked', 'status:on-hold'].includes(typeof label === 'string' ? label : label.name));
}
const action = (kind, reason) => ({kind, reason});

function selectedDeployedCriteria(issue, environment) {
  const criteria = parseSuccessCriteria(extractSection(issue.body, 'Success Criteria'));
  const report = parseAcceptanceReport(extractSection(issue.body, 'Acceptance Report'));
  const {plan, errors} = validateAcceptancePlan(issue.body, criteria.criteria.keys(), report.rows);
  if (criteria.errors.length || report.errors.length || errors.length)
    throw Error('invalid Issue Acceptance contract');
  return [...(plan ?? [])].filter(([id, entry]) =>
    entry.when === 'deployed' && entry.method === 'case' && entry.environment === environment &&
    report.rows.get(id)?.result === 'Pending' && !criteria.criteria.get(id)?.checked)
    .map(([id]) => id);
}

function workKey(kind, fields) {
  return kind + ':' + createHash('sha256').update(canonicalJson(fields)).digest('hex');
}

export function snapshotDemand(buildIdentity, inFlight) {
  const key = workKey('snapshot', buildIdentity);
  const active = inFlight.find(item => item.key === key && activeStatuses.has(item.status));
  return active ? {kind: 'wait', key, active}
    : {kind: 'snapshot', key, inputs: {source_sha: buildIdentity.source_sha}};
}

export function snapshotDemandKey(buildIdentity) {
  return workKey('snapshot', buildIdentity);
}

export async function planIssueDeploymentDemand({
  issue, environment, implementingSha, allocation, hold, explicitRequest = null,
  currentGitopsRevision, deployment, snapshot, buildIdentity, inFlight,
}, { authorizeTarget, authorizeApplicationRoute, verifyMainAncestry, verifyCaseSource }) {
  if (!isOpenAcceptanceIssue(issue)) return action('none', 'no open Acceptance Issue');
  if (!isDeploymentIdentityEnvironment(environment)) return action('pending', 'unregistered environment');
  const criteria = explicitRequest ? [] : selectedDeployedCriteria(issue, environment);
  if (!criteria.length && !explicitRequest) return action('none', 'no pending deployed criterion or explicit request');
  if (hold !== false || issueDeploymentHeld(issue))
    return action('pending', 'deployment is held or hold state is unknown');
  if (ISSUE_ENVIRONMENT_ID.test(environment) &&
      (allocation?.state !== 'allocated' || allocation.environment_id !== environment ||
        allocation.owner_issue !== issue.number || !ISSUE_ALLOCATION_ID.test(allocation.allocation_id ?? '')))
    return action('pending', 'matching current Issue allocation is required');
  if (!FULL_SHA_PATTERN.test(implementingSha ?? '') || !FULL_SHA_PATTERN.test(currentGitopsRevision ?? '') ||
      await authorizeTarget({issue, environment, implementingSha, allocation, explicitRequest}) !== true)
    return action('pending', 'no authenticated source and environment authorization');
  if (criteria.length && await authorizeApplicationRoute({issue, environment, allocation}) !== true)
    return action('pending', 'no authorized executable application proof route');
  if (!Array.isArray(inFlight)) return action('pending', 'in-flight inventory is unknown');

  const next = (kind, identity, inputs) => {
    const key = workKey(kind, identity);
    return inFlight.some(item => item.key === key && activeStatuses.has(item.status))
      ? {kind: 'wait', key}
      : {kind, key, inputs};
  };

  // A missing or mismatched readback does not authorize reuse. The caller
  // supplies the latest authenticated deployment, or null for known absence.
  if (deployment === undefined || snapshot === undefined)
    return action('pending', 'deployment or snapshot inventory is unknown');
  const fenced = !allocation ||
    (deployment?.owner_issue === issue.number && deployment.allocation_id === allocation.allocation_id);
  if (deployment && (deployment.environment_id !== environment || !fenced || deployment.attested !== true ||
      deployment.gitops_revision !== currentGitopsRevision ||
      !SHA256.test(deployment.attestation_execution_id ?? '') || !FULL_SHA_PATTERN.test(deployment.source_sha ?? '')))
    return action('pending', 'current deployment is stale, foreign or unauthenticated');

  const verifiedCases = async target => {
    const proof = await verifyCaseSource(criteria, target);
    return proof && SHA256.test(proof.contract_sha256 ?? '') &&
      criteria.every(id => FULL_SHA_PATTERN.test(proof.case_trees?.[id] ?? '')) ? proof : null;
  };
  if (deployment && (deployment.source_sha === implementingSha ||
      await verifyMainAncestry(implementingSha, deployment.source_sha))) {
    if (!criteria.length) return action('reuse', 'authorized environment already has eligible deployment');

    const verified = await verifiedCases(deployment.source_sha);
    if (!verified)
      return action('pending', 'current contract and exact deployed Case trees are required');
    for (const criterion of criteria) {
      const proof = {issue: issue.number, criterion, target_sha: deployment.source_sha, environment,
        attestation: deployment.attestation_execution_id, contract_sha256: verified.contract_sha256,
        case_tree_sha: verified.case_trees[criterion]};
      const candidate = next('case', proof, proof);
      if (candidate.kind !== 'wait') return candidate;
    }
    return action('wait', 'all eligible Case executions are in flight');
  }
  // Verify the Case can run at the requested source before asking for a build
  // or changing deployment state. Identity-only observation is insufficient.
  if (deployment && !await verifyMainAncestry(deployment.source_sha, implementingSha))
    return action('pending', 'deployment source cannot be safely advanced to the implementing merge');
  if (criteria.length && !await verifiedCases(implementingSha))
    return action('pending', 'current contract and exact source Case trees are required');
  if (buildIdentity?.source_sha !== implementingSha ||
      !/^sha256:[a-f0-9]{64}$/.test(buildIdentity.build_config_digest ?? ''))
    return action('pending', 'snapshot build identity is unavailable');
  if (snapshot === null) return snapshotDemand(buildIdentity, inFlight);
  if (snapshot.source_sha !== implementingSha || snapshot.build_config_digest !== buildIdentity.build_config_digest ||
      !Number.isSafeInteger(snapshot.artifact_id) || snapshot.artifact_id < 1 ||
      !/^sha256:[a-f0-9]{64}$/.test(snapshot.artifact_digest ?? ''))
    return action('pending', 'snapshot does not bind authenticated artifact to source');
  const identity = {environment, source_sha: implementingSha, artifact: snapshot.artifact_digest,
    gitops_revision: currentGitopsRevision, allocation: allocation?.allocation_id ?? null};
  return next('deploy', identity, {environment, manifest_artifact_id: snapshot.artifact_id,
    expected_gitops_revision: currentGitopsRevision});
}
