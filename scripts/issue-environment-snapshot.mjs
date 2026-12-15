// Both entrypoints run only in protected workflows. Wait outside gitops-writer
// and treat a Run as a wake signal. The manifest reader authenticates the bytes.
import { appendFileSync } from 'node:fs';
import { setTimeout } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { buildIdentity, readReuse, stageAuthenticatedComponents, stageAuthenticatedSnapshot } from './ci/snapshot-provenance.mjs';
import { ISSUE_ENVIRONMENT_REPO, dispatchIssueWorkflow, waitIssueWorkflowRun } from './issue-environment-command.mjs';
import { sourceInputs, verifyIssueEnvironmentSource } from './issue-environment-source.mjs';

const snapshot = 'release-snapshot.yml';

// GitHub may expose the bare workflow name until the dispatched Run starts and
// its dynamic run-name materializes. Tolerate only that pre-start shape; a
// completed Run or any other mismatched title must bind the exact Issue request.
export function verifyIssueSnapshotTarget(run, title, workflowName = 'Release / Snapshot Artifacts') {
  if (run?.display_title === title) return;
  if (run?.status !== 'completed' && run?.display_title === workflowName) return;
  throw new Error('snapshot Run does not bind the exact Issue request');
}

async function main() {
  const [action, directory, manifestId] = process.argv.slice(2);
  const actor = process.env.GITHUB_ACTOR;
  const bot = actor === 'github-actions[bot]' && process.env.GITHUB_TRIGGERING_ACTOR === actor;
  const ownerPublisher = action !== 'authorize' && process.env.ISSUE_ENV_PUBLISHER &&
    actor === 'BestNathan' && process.env.GITHUB_TRIGGERING_ACTOR === actor;
  if (process.env.GITHUB_REPOSITORY !== ISSUE_ENVIRONMENT_REPO ||
      process.env.GITHUB_REF !== 'refs/heads/main' || process.env.GITHUB_EVENT_NAME !== 'workflow_dispatch' ||
      process.env.NESSION_ISSUE_ENVIRONMENT_POOL !== 'enabled' ||
      !(bot || ownerPublisher) || process.env.GITHUB_RUN_ATTEMPT !== '1')
    throw new Error('protected Issue snapshot workflow context required');
  const { plan } = await verifyIssueEnvironmentSource('deploy');
  if (action === 'authorize') return;
  if (action === 'stage' && directory && /^[1-9][0-9]{0,15}$/.test(manifestId ?? '')) {
    stageAuthenticatedSnapshot(Number(manifestId), directory, plan.target_sha);
    return;
  }
  if (action === 'stage-components' && directory &&
      /^[a-z]+=[1-9][0-9]{0,15}(,[a-z]+=[1-9][0-9]{0,15})*$/.test(manifestId ?? '')) {
    const assignments = Object.fromEntries(manifestId.split(',').map((entry) => {
      const [role, id] = entry.split('=');
      return [role, Number(id)];
    }));
    stageAuthenticatedComponents(assignments, directory, plan.target_sha);
    return;
  }
  if (action !== 'ensure' || !directory) throw new Error('invalid snapshot ensure operation');

  const sha = plan.target_sha;
  const identity = buildIdentity(sha, process.env.TERMINAL_COLS, process.env.TERMINAL_FONT);
  let build = readReuse(identity);
  if (!build) {
    const id = await dispatchIssueWorkflow(snapshot, {
      ...sourceInputs(plan), source_sha: sha,
    });
    const title = 'Snapshot ' + sha + ' issue-' +
      (plan.comment_id ? 'comment:' + plan.comment_id : 'publisher:' + plan.source_publisher);
    for (let attempt = 0; attempt < 210; attempt++) {
      const run = await waitIssueWorkflowRun(snapshot, id);
      verifyIssueSnapshotTarget(run, title);
      if (run.status === 'completed') {
        if (run.conclusion !== 'success') throw new Error('Issue snapshot build failed');
        build = readReuse(identity);
        break;
      }
      await setTimeout(30000);
    }
  }
  if (!build) throw new Error('no authenticated snapshot artifact for the requested build');
  await verifyIssueEnvironmentSource('deploy');
  stageAuthenticatedSnapshot(build.artifact_id, directory, sha);
  appendFileSync(process.env.GITHUB_OUTPUT, 'manifest_id=' + build.artifact_id + '\n');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main();
