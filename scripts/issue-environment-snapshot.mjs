// Both entrypoints run only in protected workflows. Wait outside gitops-writer
// and treat a Run as a wake signal. The manifest reader authenticates the bytes.
import { appendFileSync } from 'node:fs';
import { setTimeout } from 'node:timers/promises';
import { buildIdentity, readReuse, stageAuthenticatedSnapshot } from './ci/snapshot-provenance.mjs';
import { ISSUE_ENVIRONMENT_REPO, dispatchIssueWorkflow, readIssueWorkflowRun, verifyIssueEnvironmentCommand } from './issue-environment-command.mjs';

const snapshot = 'release-snapshot.yml';
const source = () => ({
  issue_number: process.env.ISSUE_NUMBER, source_comment_id: process.env.SOURCE_COMMENT_ID,
  action: 'deploy', source_sha: process.env.ISSUE_ENV_SOURCE_SHA,
});

async function main() {
  if (process.env.GITHUB_REPOSITORY !== ISSUE_ENVIRONMENT_REPO ||
      process.env.GITHUB_REF !== 'refs/heads/main' || process.env.GITHUB_EVENT_NAME !== 'workflow_dispatch' ||
      process.env.NESSION_ISSUE_ENVIRONMENT_POOL !== 'enabled' ||
      process.env.GITHUB_ACTOR !== 'github-actions[bot]' ||
      process.env.GITHUB_TRIGGERING_ACTOR !== 'github-actions[bot]' || process.env.GITHUB_RUN_ATTEMPT !== '1')
    throw new Error('protected Issue snapshot workflow context required');
  const [action, directory, manifestId] = process.argv.slice(2);
  const { plan } = await verifyIssueEnvironmentCommand(source());
  if (action === 'authorize') return;
  if (action === 'stage' && directory && /^[1-9][0-9]{0,15}$/.test(manifestId ?? '')) {
    stageAuthenticatedSnapshot(Number(manifestId), directory, plan.target_sha);
    return;
  }
  if (action !== 'ensure' || !directory) throw new Error('invalid snapshot ensure operation');

  const sha = plan.target_sha;
  const identity = buildIdentity(sha, process.env.TERMINAL_COLS, process.env.TERMINAL_FONT);
  let build = readReuse(identity);
  if (!build) {
    const id = await dispatchIssueWorkflow(snapshot, {
      issue_number: String(plan.issue_number), source_comment_id: String(plan.comment_id), source_sha: sha,
    });
    const title = 'Snapshot ' + sha + ' issue-comment:' + plan.comment_id;
    for (let attempt = 0; attempt < 210; attempt++) {
      const run = await readIssueWorkflowRun(snapshot, id);
      if (run.display_title !== title) throw new Error('snapshot Run does not bind the exact Issue comment');
      if (run.status === 'completed') {
        if (run.conclusion !== 'success') throw new Error('Issue snapshot build failed');
        build = readReuse(identity);
        break;
      }
      await setTimeout(30000);
    }
  }
  if (!build) throw new Error('no authenticated snapshot artifact for the requested build');
  await verifyIssueEnvironmentCommand(source());
  stageAuthenticatedSnapshot(build.artifact_id, directory, sha);
  appendFileSync(process.env.GITHUB_OUTPUT, 'manifest_id=' + build.artifact_id + '\n');
}

await main();
