// Re-authenticate an exact Actions job and its required completed steps.
export async function readWorkflowJob({
  binding: { observation }, get, getPublic,
  repository: targetRepository, sha,
}) {
  const { repository, runId, attempt, jobId, workflowPath, headSha, event,
    jobName, requiredSteps } = observation;
  // Cross-repository bindings cover public Actions metadata only. The
  // acceptance workflow's repository-scoped token stays in its own repository.
  const read = repository === targetRepository ? get : getPublic;
  const actions = '/repos/' + repository + '/actions';
  const run = await read(actions + '/runs/' + runId + '/attempts/' + attempt);
  if (run?.id !== runId || run.run_attempt !== attempt || run.path !== workflowPath ||
      run.status !== 'completed' || run.event !== event || run.head_sha !== headSha ||
      run.head_branch !== 'main' || run.repository?.full_name !== repository ||
      run.head_repository?.full_name !== repository) return null;

  const job = await read(actions + '/jobs/' + jobId);
  if (job?.id !== jobId || job.run_id !== runId || job.run_attempt !== attempt ||
      job.head_sha !== headSha || job.name !== jobName || job.status !== 'completed' ||
      job.conclusion !== 'success' || !Array.isArray(job.steps)) return null;
  const successfulSteps = new Set(job.steps
    .filter(step => step.status === 'completed' && step.conclusion === 'success')
    .map(step => step.name));
  if (!requiredSteps.every(name => successfulSteps.has(name))) return null;

  return {
    target_sha: sha,
    workflow_repository: repository,
    workflow_path: workflowPath,
    workflow_head_sha: headSha,
    run_id: runId,
    run_attempt: attempt,
    run_conclusion: run.conclusion,
    job_id: jobId,
    job_url: 'https://github.com/' + repository + '/actions/runs/' + runId + '/job/' + jobId,
    job_conclusion: job.conclusion,
    successful_required_steps: requiredSteps,
  };
}
