// The protected merge caller supplies the current GitHub PR and an object-only
// source checkout. This policy never executes code from the PR tree.
import { ISSUE_ALLOCATION_ID, ISSUE_ENVIRONMENT_ID } from './issue-environment-lifecycle.mjs';
import { changedPaths, repositoryGit } from '../gates/lib/impact.mjs';
import { selectQualityFamilies } from './ci/quality-scope.mjs';
import {
  REPOSITORY, sourceRunIdentity, validateStoredRecord,
} from './deployment-attestation-ingest.mjs';
import { isAcceptanceIssue, parsePreMergeIssueNumbers } from './requirement-acceptance.mjs';

const SHA = /^[0-9a-f]{40}$/;
const DOC = /^docs\/(?:[A-Za-z0-9_-][A-Za-z0-9._-]*\/)*[A-Za-z0-9_-][A-Za-z0-9._-]*\.md$/;
const ANALYTICS_TEST = /^scripts\/repository-analytics\/[a-z0-9-]+\.test\.mjs$/;

function isSha(value) {
  return typeof value === 'string' && SHA.test(value);
}

function issueNumberIsValid(number) {
  return Number.isSafeInteger(number) && number > 0;
}

function isIssueAssignment(assignment) {
  return typeof assignment?.environment_id === 'string' && ISSUE_ENVIRONMENT_ID.test(assignment.environment_id) &&
    typeof assignment?.allocation_id === 'string' && ISSUE_ALLOCATION_ID.test(assignment.allocation_id);
}

function regularFileChanges(root, base, head, paths) {
  const changed = new Set(paths);
  const found = new Set();
  for (const sha of [base, head]) {
    const entries = repositoryGit(root, ['--literal-pathspecs', 'ls-tree', '--full-tree', '-rz', sha, '--', ...paths]);
    if (entries.length && entries.at(-1) !== 0) return false;
    for (const entry of entries.toString('utf8').split('\0').slice(0, -1)) {
      const tab = entry.indexOf('\t');
      const name = entry.slice(tab + 1);
      if (!/^100(?:644|755) blob [0-9a-f]{40}$/.test(entry.slice(0, tab)) || !changed.has(name)) return false;
      found.add(name);
    }
  }
  return found.size === changed.size;
}

function positivelyNonDeployable(root, baseTip, head) {
  try {
    const base = repositoryGit(root, ['merge-base', '--all', baseTip, head]).toString('ascii').trimEnd();
    if (!isSha(base)) return false;
    // The same immutable Git diff primitive as protected Quality includes both
    // endpoints of a rename. An unclassified path always requires proof.
    const paths = changedPaths(root, base, head);
    if (!paths.length || !paths.every(name => DOC.test(name) || ANALYTICS_TEST.test(name))) return false;
    const { applicability, rust, web, native, workflow } = selectQualityFamilies(paths);
    return applicability === 'scoped' && !rust && !web && !native && !workflow &&
      regularFileChanges(root, base, head, paths);
  } catch {
    return false;
  }
}

function matchingFields(actual, expected) {
  return actual && Object.entries(expected).every(([key, value]) => actual[key] === value);
}

function matchesDesiredSnapshot(ownership, item) {
  const { desired } = ownership;
  return ownership.state === 'allocated' && matchingFields(desired, {
    source_sha: item.source_sha,
    manifest_artifact_id: item.build.artifact_id,
    manifest_artifact_digest: item.build.artifact_digest,
    build_config_digest: item.build.build_config_digest,
  }) && Object.keys(desired.image_digests ?? {}).length === item.images.length &&
    item.images.every(image => image.pinned_digest === desired.image_digests[image.role]);
}

function matchesWorkloadProbes(probes, workloads) {
  return Array.isArray(probes) && probes.length === workloads.length &&
    workloads.every(workload => probes.some(probe => matchingFields(probe, {
      role: workload.role, uid: workload.uid, generation: workload.generation, digest: workload.digest,
      started: true, ready: true, available: true,
    })));
}

function verifiedDeployment(candidate, { repository, issueNumber, headSha, targetAssignment }) {
  try {
    const { record, record_path, run, ownership, observation } = candidate;
    const { item, source, execution_id } = validateStoredRecord(record);
    const identity = sourceRunIdentity({ workflow_run: run }, repository);
    if (item.schema_version !== 2 || item.build?.kind !== 'nession_snapshot_build_source' ||
        item.build.repository !== repository || item.source_sha !== headSha || source.repository !== repository ||
        source.run_environment !== item.environment_id || !matchingFields(source, identity) ||
        record_path !== record.provenance.record_path || !isIssueAssignment(ownership) ||
        item.namespace !== 'nession-' + item.environment_id || !matchesDesiredSnapshot(ownership, item) ||
        (targetAssignment && !matchingFields(ownership, targetAssignment))) return null;

    const deployment = {
      repository, issue_number: issueNumber, source_sha: headSha, environment_id: item.environment_id,
      allocation_id: ownership.allocation_id, gitops_revision: item.gitops_revision,
    };
    if (!matchingFields(ownership, deployment) || !matchingFields(observation, {
      ...deployment, execution_id, run_id: source.run_id, run_attempt: source.run_attempt,
      result: 'success', startup: 'success', health: 'success',
    }) || !matchesWorkloadProbes(observation.workloads, item.workloads)) return null;
    return {
      ...deployment, execution_id, record_path, observed_at: item.observed_at,
      run_id: source.run_id, run_attempt: source.run_attempt,
    };
  } catch {
    return null;
  }
}

/**
 * Evaluate historical deployment evidence for merge admission. The caller reads
 * `pullRequest` and `readIssue` through the protected GitHub API and rechecks
 * the current PR identity and association before publishing a decision.
 *
 * `readTrustedDeployments` is a main-owned, read-only adapter. It must read the
 * canonical record from a pinned protected acceptance-results revision, `run`
 * from GitHub for the record's exact workflow run and attempt, `ownership` from
 * the immutable GitOps revision that owned this deploy intent, and `observation`
 * from the authenticated producer for this exact execution. The adapter must
 * validate the required startup and health probes for the registered topology.
 * The values returned here are projections of those reads. The record checksum
 * binds integrity within the protected store. Trusted reads establish origin.
 *
 * Historical merges can use a retained receipt after release or reassignment.
 * A caller targeting a specific assignment supplies its protected identity.
 * A new deployed Case independently requires current lane and ownership checks.
 */
export async function evaluateIssueEnvironmentAdmission({
  repository, sourceRoot, pullRequest, readIssue, readTrustedDeployments, targetAssignment,
}) {
  const headSha = pullRequest?.head?.sha;
  const baseTip = pullRequest?.base?.sha;
  if (repository !== REPOSITORY || pullRequest?.base?.repo?.full_name !== repository ||
      pullRequest.state !== 'open' || !issueNumberIsValid(pullRequest.number) ||
      !isSha(baseTip) || !isSha(headSha) ||
      (targetAssignment !== undefined && !isIssueAssignment(targetAssignment))) {
    return { status: 'fail', reason: 'invalid_pull_request_or_assignment' };
  }
  const result = { repository, pull_request: pullRequest.number, head_sha: headSha };
  if (positivelyNonDeployable(sourceRoot, baseTip, headSha)) {
    return { ...result, status: 'not_required', reason: 'verified_non_deployable_diff' };
  }

  const [owner, name] = repository.split('/');
  let associatedIssues;
  try {
    const numbers = parsePreMergeIssueNumbers(pullRequest.body, owner, name, pullRequest.title);
    if (!numbers.every(issueNumberIsValid)) throw new Error('invalid Issue association');
    const issues = await Promise.all(numbers.map(issueNumber => readIssue({ repository, issueNumber })));
    associatedIssues = issues.filter((issue, index) => issue?.number === numbers[index] &&
      issue.repository_url === 'https://api.github.com/repos/' + repository && !issue.pull_request &&
      Array.isArray(issue.labels) && isAcceptanceIssue(issue));
  } catch {
    return { ...result, status: 'fail', reason: 'issue_association_unavailable' };
  }
  if (associatedIssues.length !== 1) {
    return { ...result, status: 'fail', reason: 'issue_association_unverified' };
  }

  const issueNumber = associatedIssues[0].number;
  result.issue_number = issueNumber;
  let candidates;
  try {
    candidates = await readTrustedDeployments({ repository, issueNumber, headSha });
    if (!Array.isArray(candidates)) throw new Error('invalid deployment record listing');
  } catch {
    return { ...result, status: 'fail', reason: 'deployment_proof_unavailable' };
  }
  if (!candidates.length) return { ...result, status: 'pending', reason: 'deployment_proof_missing' };
  const matched = candidates.map(candidate => verifiedDeployment(candidate, {
    repository, issueNumber, headSha, targetAssignment: targetAssignment && {
      environment_id: targetAssignment.environment_id, allocation_id: targetAssignment.allocation_id,
    },
  })).filter(Boolean);
  matched.sort((a, b) => Date.parse(b.observed_at) - Date.parse(a.observed_at) ||
    b.run_id - a.run_id || b.run_attempt - a.run_attempt || a.execution_id.localeCompare(b.execution_id));
  if (!matched.length) return { ...result, status: 'fail', reason: 'deployment_proof_mismatch' };
  return { ...result, status: 'pass', reason: 'verified_exact_head_deployment', evidence: matched[0] };
}
