// Reports trusted desired state, never a readiness or acceptance verdict.
import { readFileSync } from 'node:fs';
import { githubFetcher } from './lib/agent/github-read.mjs';
import { readTrustedIssueDeployments } from './issue-environment-proof.mjs';
import { ISSUE_ENVIRONMENT_ID, ISSUE_ALLOCATION_ID } from './issue-environment-lifecycle.mjs';
import { ISSUE_ENVIRONMENT_REPO, issueEnvironmentGitHub, verifyIssueEnvironmentCommand } from './issue-environment-command.mjs';

const { plan } = await verifyIssueEnvironmentCommand({
  issue_number: process.env.ISSUE_NUMBER, source_comment_id: process.env.SOURCE_COMMENT_ID,
  action: process.env.ISSUE_ENV_ACTION, source_sha: process.env.ISSUE_ENV_SOURCE_SHA,
  allocation_id: process.env.ISSUE_ENV_RELEASE_ID,
});
const { result, slot, gitops_revision: revision } = JSON.parse(readFileSync(process.argv[2], 'utf8'));
if (!/^[A-Z_]+$/i.test(result) || !/^[a-f0-9]{40}$/.test(revision) ||
    (slot && (slot.owner_issue !== plan.issue_number || !ISSUE_ENVIRONMENT_ID.test(slot.environment_id) ||
      !ISSUE_ALLOCATION_ID.test(slot.allocation_id) || !['allocated', 'releasing'].includes(slot.state))))
  throw new Error('inconsistent Issue environment transaction feedback');

const lines = [
  'Issue environment request ' + result + '.',
  slot && 'Environment `' + slot.environment_id + '` is ' + slot.state + ' for Issue #' + plan.issue_number + '.',
  slot && 'Allocation `' + slot.allocation_id + '`.',
  plan.target_sha && 'Requested source `' + plan.target_sha + '`.',
  slot?.desired && 'Desired source `' + slot.desired.source_sha + '`.',
  '[GitOps revision](https://github.com/' + ISSUE_ENVIRONMENT_REPO + '/commit/' + revision + ').',
  slot?.state === 'releasing' ? 'Verified cleanup is pending.' :
    'This receipt records GitOps intent. Deployment Identity reports live readiness separately.',
].filter(Boolean);
if (plan.action === 'status' && slot?.desired?.source_sha) {
  const get = githubFetcher(process.env.GH_TOKEN, { repository: ISSUE_ENVIRONMENT_REPO });
  const deployments = await readTrustedIssueDeployments({
    repository: ISSUE_ENVIRONMENT_REPO, headSha: slot.desired.source_sha, issueNumber: plan.issue_number, get,
  });
  const latest = deployments
    .filter(entry => entry.ownership.allocation_id === slot.allocation_id)
    .sort((a, b) => Date.parse(b.record.observed_at) - Date.parse(a.record.observed_at))[0];
  lines.push(latest ? 'Last verified deployment for this allocation: [' + latest.record.source_sha +
    '](' + latest.record.provenance.workflow_url + ').' : 'A verified observation for the current desired SHA is pending.');
}
await issueEnvironmentGitHub('/repos/' + ISSUE_ENVIRONMENT_REPO + '/issues/' + plan.issue_number + '/comments', {
  method: 'POST', body: { body: lines.join('\n\n') },
});
