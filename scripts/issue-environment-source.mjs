import { pathToFileURL } from 'node:url';
import { ISSUE_ENVIRONMENT_REPO, verifyIssueEnvironmentCommand } from './issue-environment-command.mjs';
import { issueDeploymentHeld } from './issue-environment-demand.mjs';
import { verifyIssueEnvironmentDeveloper } from './issue-environment-developer.mjs';
import { githubFetcher } from './lib/agent/github-read.mjs';
import { createGitHubResultArtifactReader } from './lib/agent/orchestration/result-artifact.mjs';

const PUBLISHER = /^([1-9][0-9]{0,15}):([1-9][0-9]{0,15})$/;

export function sourceInputs(plan) {
  return {
    issue_number: String(plan.issue_number),
    ...(plan.comment_id
      ? { source_comment_id: String(plan.comment_id) }
      : { source_publisher: plan.source_publisher }),
  };
}

export function enforceIssueDeploymentHold(result, action) {
  if (action === 'deploy' && issueDeploymentHeld(result.issue)) {
    throw Error('Issue deployment is held');
  }
  return result;
}

export async function verifyIssueEnvironmentSource(action = process.env.ISSUE_ENV_ACTION, env = process.env) {
  const input = {
    issue_number: env.ISSUE_NUMBER, source_comment_id: env.SOURCE_COMMENT_ID,
    action, source_sha: env.ISSUE_ENV_SOURCE_SHA, allocation_id: env.ISSUE_ENV_RELEASE_ID,
  };
  if (!env.ISSUE_ENV_PUBLISHER) return enforceIssueDeploymentHold(await verifyIssueEnvironmentCommand(input), action);
  const source = PUBLISHER.exec(env.ISSUE_ENV_PUBLISHER);
  if (!source || action !== 'deploy' || input.source_comment_id || input.allocation_id ||
      !/^[1-9][0-9]{0,15}$/.test(input.issue_number ?? '') ||
      env.GITHUB_REPOSITORY !== ISSUE_ENVIRONMENT_REPO || env.GITHUB_REF !== 'refs/heads/main' ||
      env.NESSION_ISSUE_ENVIRONMENT_POOL !== 'enabled') throw new Error('untrusted Issue Developer deployment request');
  const token = env.GH_TOKEN || env.GITHUB_TOKEN;
  const { issue, plan } = await verifyIssueEnvironmentDeveloper({
    publisherRunId: Number(source[1]), publisherAttempt: 1,
    issueNumber: Number(input.issue_number), pullNumber: Number(source[2]), expectedHead: input.source_sha,
    ownerGrant: JSON.parse(env.ISSUE_ENV_DEVELOPER_GRANT || 'null'),
    get: githubFetcher(token, { repository: ISSUE_ENVIRONMENT_REPO }),
    downloadZip: createGitHubResultArtifactReader(token).downloadZip,
  });
  return enforceIssueDeploymentHold({ issue, plan: { ...plan, source_publisher: env.ISSUE_ENV_PUBLISHER } }, action);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { plan } = await verifyIssueEnvironmentSource('deploy');
  console.log(plan.request_id);
}
