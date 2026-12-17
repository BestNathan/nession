// Trusted live consumer of the deployment-demand planner for a Case that can
// reuse the already attested shared Staging lane. This reader has no writer.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import { pathToFileURL } from 'node:url';
import { buildAcceptanceContext } from './acceptance-executor.mjs';
import { githubGet as defaultRead } from './acceptance-ci-evidence.mjs';
import { discoverStagingApplication } from './ci/site-registry/staging-application-preflight.mjs';
import { loadRegistry } from './ci/site-registry/site-registry.mjs';
import { executionIdentity } from './deployment-attestation-ingest.mjs';
import { validateAttestation } from './deployment-identity-policy.mjs';
import { issueDeploymentHeld, planIssueDeploymentDemand } from './issue-environment-demand.mjs';
import { isMainMergeAncestorOfStaging } from './issue-lifecycle-reconcile.mjs';
import { parsePreMergeIssueNumbers } from './requirement-acceptance.mjs';

const repository = 'BestNathan/nession';
const prefix = '/repos/' + repository + '/';
const sha = /^[a-f0-9]{40}$/;

export async function planAttestedStagingCase({issue, binding, implementingSha,
  attestation, start, get = defaultRead, readGitOps, routeRegistry}) {
  assert.match(implementingSha ?? '', sha, 'an exact implementing main merge is required');
  assert.equal(issue.number, binding.issue, 'Case belongs to a different Issue');
  const proof = validateAttestation(attestation);
  assert.equal(proof.environment_id, 'staging');
  assert.equal(proof.status, 'Attested');
  assert.equal(proof.source_sha, binding.target_sha);
  const {run_id, run_attempt} = start;
  const context = buildAcceptanceContext(issue, 'post-merge', {
    method: 'case', targetRef: proof.source_sha, runId: run_id,
    deploymentBinding: {environment_id: 'staging', attested: true},
  });
  assert.equal(context.contract_sha256, binding.contract_sha256, 'Issue contract changed after source binding');
  const [ref, main, implementation, active] = await Promise.all([
    get(prefix + 'git/ref/heads/gitops'),
    get(prefix + 'branches/main'),
    get(prefix + 'commits/' + implementingSha + '/pulls?per_page=100'),
    get(prefix + 'actions/workflows/deploy-identity.yml/runs?branch=main&event=workflow_dispatch&status=in_progress&per_page=100'),
  ]);
  assert.equal(main.name, 'main');
  assert.equal(main.protected, true);
  assert.match(main.commit?.sha ?? '', sha);
  assert.ok(Array.isArray(implementation) && implementation.length < 100, 'incomplete implementation PR inventory');
  assert.ok(Array.isArray(active.workflow_runs) && active.workflow_runs.length === active.total_count &&
    active.total_count < 100, 'incomplete deployment observation inventory');
  const parent = implementation.find(pr => pr.merged_at && pr.merge_commit_sha === implementingSha &&
    pr.base?.ref === 'main' && pr.base?.repo?.full_name === repository &&
    pr.head?.repo?.full_name === repository &&
    parsePreMergeIssueNumbers(pr.body, 'BestNathan', 'nession', pr.title).includes(issue.number));
  const ancestor = async (base, target) => base === target || isMainMergeAncestorOfStaging(base, target,
    await get(prefix + 'compare/' + base + '...' + target));
  const onMain = await ancestor(proof.source_sha, main.commit.sha);
  const route = discoverStagingApplication({registry: routeRegistry,
    readGitOpsFile: file => readGitOps(proof.gitops_revision, file)});

  const identity = executionIdentity(proof, {run_id, run_attempt, run_environment: 'staging'});
  const currentGitopsRevision = ref.object?.sha;
  const competing = active.workflow_runs.some(run => run.id !== run_id &&
    run.display_title === 'Deploy / Identity (staging)');
  const build = proof.build;
  assert.equal(build?.kind, 'nession_snapshot_build_source', 'Staging Case requires authenticated snapshot provenance');
  const plan = await planIssueDeploymentDemand({
    issue, environment: 'staging', implementingSha, hold: issueDeploymentHeld(issue),
    currentGitopsRevision,
    deployment: {environment_id: proof.environment_id, source_sha: proof.source_sha,
      gitops_revision: proof.gitops_revision, attested: true, attestation_execution_id: identity},
    snapshot: {source_sha: build.source_sha, build_config_digest: build.build_config_digest,
      artifact_id: build.artifact_id, artifact_digest: build.artifact_digest},
    buildIdentity: {source_sha: build.source_sha, build_config_digest: build.build_config_digest},
    inFlight: competing ? undefined : [],
  }, {
    authorizeTarget: async () => Boolean(parent && onMain),
    authorizeApplicationRoute: async () => Boolean(route),
    verifyMainAncestry: ancestor,
    verifyCaseSource: async (criteria, target) => target === binding.target_sha &&
      criteria.length === 1 && criteria[0] === binding.criterion ?
      {contract_sha256: binding.contract_sha256, case_trees: {[binding.criterion]: binding.case_tree_sha}} : null,
  });
  assert.equal(plan.kind, 'case', 'Staging Case demand is unqualified: ' + plan.reason);
  assert.equal(plan.inputs.target_sha, proof.source_sha);
  assert.equal(plan.inputs.criterion, binding.criterion);
  return {kind: plan.kind, key: plan.key, implementing_sha: implementingSha,
    deployment_revision: currentGitopsRevision, ...plan.inputs};
}

async function main([bindingFile, attestationFile, output]) {
  assert.equal(process.env.GITHUB_REPOSITORY, repository);
  assert.equal(process.env.GITHUB_REF, 'refs/heads/main');
  assert.equal(process.env.GITHUB_EVENT_NAME, 'workflow_dispatch');
  assert.equal(process.env.GITHUB_ACTOR_ID, '26139217');
  assert.equal(process.env.GITHUB_TRIGGERING_ACTOR, 'BestNathan');
  const binding = JSON.parse(fs.readFileSync(bindingFile, 'utf8'));
  assert.equal(binding.target_sha, process.env.EXPECTED_STAGING_SOURCE);
  assert.ok(Number.isSafeInteger(binding.issue) && binding.issue > 0);
  const issue = await defaultRead(prefix + 'issues/' + binding.issue);
  assert.equal(issue.number, binding.issue);
  const run_id = Number(process.env.GITHUB_RUN_ID);
  const run_attempt = Number(process.env.GITHUB_RUN_ATTEMPT);
  assert.ok(Number.isSafeInteger(run_id) && run_id > 0 && Number.isSafeInteger(run_attempt) && run_attempt > 0);
  const plan = await planAttestedStagingCase({issue, binding,
    implementingSha: process.env.STAGING_MCP_IMPLEMENTATION, start: {run_id, run_attempt},
    attestation: JSON.parse(fs.readFileSync(attestationFile, 'utf8')),
    routeRegistry: loadRegistry().registry, readGitOps: (revision, file) =>
      execFileSync('git', ['show', revision + ':' + file], {
        encoding: 'utf8', maxBuffer: 65536, timeout: 15000, stdio: ['ignore', 'pipe', 'ignore'],
      }),
  });
  fs.writeFileSync(output, JSON.stringify(plan) + '\n', {flag: 'wx'});
  console.log(JSON.stringify(plan));
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  main(process.argv.slice(2)).catch(error => { console.error(error.message); process.exitCode = 1; });
}
