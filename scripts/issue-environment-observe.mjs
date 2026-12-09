import { pathToFileURL } from 'node:url';
import { setTimeout } from 'node:timers/promises';
import { identityRunEnvironment } from './deployment-attestation-ingest.mjs';
import { requireIssueEnvironmentTopology } from './development-environment-topology.mjs';
import { ISSUE_ALLOCATION_ID } from './issue-environment-contract.mjs';
import {
  ISSUE_ENVIRONMENT_REPO, dispatchIssueWorkflow, waitIssueWorkflowRun, wakeIssueDeploymentIngest,
} from './issue-environment-command.mjs';
import { sourceInputs, verifyIssueEnvironmentSource } from './issue-environment-source.mjs';

// GitHub may expose the bare workflow name until the dispatched Run starts.
// Tolerate only that pre-start state; a completed Run must name its target.
export function verifyIssueIdentityTarget(run, environment) {
  const observed = identityRunEnvironment(run?.name);
  if (observed === null && run?.status !== 'completed') return;
  if (observed !== environment) throw new Error('Issue Identity run target disagrees with the requested slot');
}

async function main() {
  const { TARGET_ENV: environment, GITOPS_REVISION: revision, ALLOCATION_ID: allocation } = process.env;
  if (process.env.GITHUB_REPOSITORY !== ISSUE_ENVIRONMENT_REPO || process.env.GITHUB_REF !== 'refs/heads/main' ||
      process.env.NESSION_ISSUE_ENVIRONMENT_POOL !== 'enabled' ||
      !/^[a-f0-9]{40}$/.test(revision ?? '') ||
      !ISSUE_ALLOCATION_ID.test(allocation ?? '')) throw new Error('protected Issue Identity target is required');
  requireIssueEnvironmentTopology(environment);
  const { plan } = await verifyIssueEnvironmentSource('deploy');
  const workflow = 'deploy-identity.yml';
  const runId = await dispatchIssueWorkflow(workflow, {
    environment, gitops_revision: revision, allocation_id: allocation,
    ...sourceInputs(plan),
  });
  for (let attempt = 0; attempt < 55; attempt++) {
    const run = await waitIssueWorkflowRun(workflow, runId);
    verifyIssueIdentityTarget(run, environment);
    if (run.status === 'completed') {
      if (run.conclusion !== 'success') throw new Error('Issue Deployment Identity did not observe a successful rollout');
      await wakeIssueDeploymentIngest(runId);
      console.log('Requested trusted deployment ingestion for Identity Run ' + runId);
      process.exit(0);
    }
    await setTimeout(30000);
  }
  throw new Error('timed out waiting for exact Issue Deployment Identity');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main();
