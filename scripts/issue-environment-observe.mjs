import { setTimeout } from 'node:timers/promises';
import { ISSUE_ALLOCATION_ID } from './issue-environment-contract.mjs';
import { ISSUE_ENVIRONMENT_REPO, dispatchIssueWorkflow, readIssueWorkflowRun, verifyIssueEnvironmentCommand } from './issue-environment-command.mjs';

const { TARGET_ENV: environment, GITOPS_REVISION: revision, ALLOCATION_ID: allocation } = process.env;
if (process.env.GITHUB_REPOSITORY !== ISSUE_ENVIRONMENT_REPO || process.env.GITHUB_REF !== 'refs/heads/main' ||
    process.env.NESSION_ISSUE_ENVIRONMENT_POOL !== 'enabled' ||
    environment !== 'staging-01' || !/^[a-f0-9]{40}$/.test(revision ?? '') ||
    !ISSUE_ALLOCATION_ID.test(allocation ?? '')) throw new Error('protected Issue Identity target is required');
const request = { issue_number: process.env.ISSUE_NUMBER, source_comment_id: process.env.SOURCE_COMMENT_ID,
  action: 'deploy', source_sha: process.env.ISSUE_ENV_SOURCE_SHA };
const { plan } = await verifyIssueEnvironmentCommand(request);
const workflow = 'deploy-identity.yml';
const runId = await dispatchIssueWorkflow(workflow, {
  environment, gitops_revision: revision, allocation_id: allocation,
  issue_number: String(plan.issue_number), source_comment_id: String(plan.comment_id),
});
for (let attempt = 0; attempt < 55; attempt++) {
  const run = await readIssueWorkflowRun(workflow, runId);
  if (run.status === 'completed') {
    if (run.conclusion !== 'success') throw new Error('Issue Deployment Identity did not observe a successful rollout');
    const ingest = await dispatchIssueWorkflow('deploy-identity-ingest.yml', { issue_source_run_id: String(runId) });
    console.log('Requested trusted deployment ingestion in Run ' + ingest);
    process.exit(0);
  }
  await setTimeout(30000);
}
throw new Error('timed out waiting for exact Issue Deployment Identity');
