import { setTimeout } from 'node:timers/promises';
import { identityRunEnvironment } from './deployment-attestation-ingest.mjs';
import { requireIssueEnvironmentTopology } from './development-environment-topology.mjs';
import { ISSUE_ALLOCATION_ID } from './issue-environment-contract.mjs';
import {
  ISSUE_ENVIRONMENT_REPO, dispatchIssueWorkflow, readIssueWorkflowRun, wakeIssueDeploymentIngest,
} from './issue-environment-command.mjs';
import { sourceInputs, verifyIssueEnvironmentSource } from './issue-environment-source.mjs';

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
  const run = await readIssueWorkflowRun(workflow, runId);
  if (identityRunEnvironment(run.name) !== environment) throw new Error('Issue Identity run target disagrees with the requested slot');
  if (run.status === 'completed') {
    if (run.conclusion !== 'success') throw new Error('Issue Deployment Identity did not observe a successful rollout');
    await wakeIssueDeploymentIngest(runId);
    console.log('Requested trusted deployment ingestion for Identity Run ' + runId);
    process.exit(0);
  }
  await setTimeout(30000);
}
throw new Error('timed out waiting for exact Issue Deployment Identity');
