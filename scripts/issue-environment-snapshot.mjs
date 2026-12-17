// Both entrypoints run only in protected workflows. Wait outside gitops-writer
// and treat a Run as a wake signal. The manifest reader authenticates the bytes.
import { appendFileSync } from 'node:fs';
import { setTimeout } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { buildIdentity, readReuse, stageAuthenticatedComponents, stageAuthenticatedSnapshot } from './ci/snapshot-provenance.mjs';
import { ISSUE_ENVIRONMENT_REPO, dispatchIssueWorkflow, issueEnvironmentGitHub, waitIssueWorkflowRun } from './issue-environment-command.mjs';
import { snapshotDemand, snapshotDemandKey } from './issue-environment-demand.mjs';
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

export async function findActiveSnapshot(sourceSha, read = issueEnvironmentGitHub) {
  if (!/^[a-f0-9]{40}$/.test(sourceSha)) throw Error('exact snapshot source SHA required');
  const prefix = '/repos/' + ISSUE_ENVIRONMENT_REPO + '/actions/workflows/' + snapshot + '/runs?branch=main&event=workflow_dispatch&per_page=100';
  const statuses = ['in_progress', 'queued', 'pending', 'waiting', 'requested'];
  const lists = await Promise.all(statuses.map(status => read(prefix + '&status=' + status)));
  const title = new RegExp('^Snapshot ' + sourceSha + '(?: issue-(?:comment:[1-9]\\d*|publisher:[1-9]\\d*:[1-9]\\d*))?$');
  for (const result of lists) {
    if (!Array.isArray(result.workflow_runs) || result.total_count !== result.workflow_runs.length ||
        result.total_count >= 100) throw Error('incomplete in-flight snapshot inventory');
    const matching = result.workflow_runs.filter(run => title.test(run.display_title) &&
      statuses.includes(run.status) && run.run_attempt === 1 && run.event === 'workflow_dispatch' &&
      run.path === '.github/workflows/' + snapshot && run.head_branch === 'main' &&
      run.repository?.full_name === ISSUE_ENVIRONMENT_REPO &&
      run.head_repository?.full_name === ISSUE_ENVIRONMENT_REPO &&
      run.actor?.id === 41898282 && run.triggering_actor?.id === 41898282 &&
      Number.isSafeInteger(run.id) && run.id > 0);
    if (matching.length) return matching.sort((a, b) => a.id - b.id)[0];
  }
  return null;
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
    const existing = await findActiveSnapshot(sha);
    const decision = snapshotDemand(identity, existing
      ? [{...existing, key: snapshotDemandKey(identity)}] : []);
    const id = decision.active?.id ?? await dispatchIssueWorkflow(snapshot, {
      ...sourceInputs(plan), ...decision.inputs,
    });
    const title = decision.active?.display_title ?? ('Snapshot ' + sha + ' issue-' +
      (plan.comment_id ? 'comment:' + plan.comment_id : 'publisher:' + plan.source_publisher));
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
