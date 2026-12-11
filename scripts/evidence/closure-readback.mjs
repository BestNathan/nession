// Re-authenticate one historical closure from the trusted job's own log
// (#5269/#5273).
//
// A workflow_run-triggered ingest run records the triggering event's head SHA,
// while its trusted job checks out the then-current default-branch tip. A
// run-head binding cannot express that state: the event SHA is immutable, the
// checkout is not. This codec verifies the Run/Attempt/Job identity through the
// authenticated API, reads the job's own immutable log, and accepts the
// checkout only when the log's `git log -1 --format=%H` output equals the query
// target SHA. A closure is accepted only when the same log contains the
// binding's closure marker after that checkout:
//
//   - with `projection`, the exact `Projecting <path>` line must appear after
//     the checkout and before the closure line (Acceptance / Case Ingest);
//   - the closure line is a JSON object equal to the binding's closure object,
//     or a JSON array containing it (Acceptance / Orchestrator's
//     reconcile-merged-pr job prints the raw per-Issue closure array).
//
// Bindings are data: this codec selects no Issue scope and projects no SC
// verdict. Returned null means the source does not prove the binding for the
// exact target; that is a skip, never a success.

const FULL_SHA = /^[0-9a-f]{40}$/;
const TIMESTAMP = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z /;
const ANSI = /\u001b\[[0-9;]*[A-Za-z]/g;
const CHECKOUT_COMMAND = '[command]/usr/bin/git log -1 --format=%H';

function logMessages(text) {
  return String(text ?? '').split(/\r?\n/).map((raw) =>
    raw.replace(ANSI, '').replace(TIMESTAMP, '').trimEnd());
}

// Order-insensitive structural encoding, so a pinned closure object compares
// equal regardless of the log producer's key order.
function canonical(value) {
  if (Array.isArray(value)) return '[' + value.map(canonical).join(',') + ']';
  if (value && typeof value === 'object') {
    return '{' + Object.keys(value).sort().map((key) =>
      JSON.stringify(key) + ':' + canonical(value[key])).join(',') + '}';
  }
  return JSON.stringify(value ?? null);
}

function parseJsonLine(line) {
  const object = line.startsWith('{') && line.endsWith('}');
  const array = line.startsWith('[') && line.endsWith(']');
  if (!object && !array) return null;
  try {
    return JSON.parse(line);
  } catch {
    return null;
  }
}

function matchesClosure(value, closure) {
  const wanted = canonical(closure);
  if (Array.isArray(value)) {
    return value.some((item) =>
      item && typeof item === 'object' && !Array.isArray(item) && canonical(item) === wanted);
  }
  return canonical(value) === wanted;
}

export async function readClosureReadback({
  binding: { observation }, get, getText,
  repository: targetRepository, sha,
}) {
  const { repository, runId, attempt, jobId, workflowPath, event, headSha,
    headBranch, jobName, requiredSteps, projection, closure, maxBytes } =
    observation ?? {};
  if (!repository || repository !== targetRepository) return null;
  if (!Number.isSafeInteger(runId) || runId < 1 ||
      !Number.isSafeInteger(attempt) || attempt < 1 ||
      !Number.isSafeInteger(jobId) || jobId < 1) return null;
  if (!FULL_SHA.test(String(headSha ?? '').toLowerCase())) return null;
  if (!workflowPath || !event || !headBranch || !jobName) return null;
  if (!Array.isArray(requiredSteps) || requiredSteps.length === 0 ||
      !requiredSteps.every((name) => typeof name === 'string')) return null;
  if (projection !== undefined &&
      (typeof projection !== 'string' || projection.length === 0)) return null;
  if (!closure || typeof closure !== 'object' || Array.isArray(closure)) return null;
  if (typeof getText !== 'function') return null;

  const actions = '/repos/' + repository + '/actions';
  const run = await get(actions + '/runs/' + runId + '/attempts/' + attempt);
  if (run?.id !== runId || run.run_attempt !== attempt || run.path !== workflowPath ||
      run.status !== 'completed' || run.event !== event ||
      String(run.head_sha ?? '').toLowerCase() !== headSha.toLowerCase() ||
      run.head_branch !== headBranch || run.repository?.full_name !== repository ||
      run.head_repository?.full_name !== repository) return null;

  const job = await get(actions + '/jobs/' + jobId);
  if (job?.id !== jobId || job.run_id !== runId || job.run_attempt !== attempt ||
      String(job.head_sha ?? '').toLowerCase() !== headSha.toLowerCase() ||
      job.name !== jobName || job.status !== 'completed' ||
      job.conclusion !== 'success' || !Array.isArray(job.steps)) return null;
  const successfulSteps = new Set(job.steps
    .filter((step) => step.status === 'completed' && step.conclusion === 'success')
    .map((step) => step.name));
  if (!requiredSteps.every((name) => successfulSteps.has(name))) return null;

  const logPath = actions + '/jobs/' + jobId + '/logs';
  const text = Number.isSafeInteger(maxBytes) && maxBytes > 0
    ? await getText(logPath, maxBytes)
    : await getText(logPath);
  const messages = logMessages(text);

  // The checkout is proven by the actions/checkout post step's own
  // `git log -1 --format=%H` output, not by the caller-supplied target.
  const checkouts = [];
  let checkoutIndex = -1;
  for (let index = 0; index + 1 < messages.length; index += 1) {
    if (messages[index] !== CHECKOUT_COMMAND) continue;
    const candidate = messages[index + 1].toLowerCase();
    if (!FULL_SHA.test(candidate)) continue;
    checkouts.push(candidate);
    if (checkoutIndex < 0 && candidate === sha) checkoutIndex = index;
  }
  const checkoutSha = checkouts.find((candidate) => candidate === sha);
  if (!checkoutSha) return null;

  // The closure is proven by the trusted reconciliation's real output, after
  // the verified checkout and, when pinned, after the exact projected record.
  let after = checkoutIndex;
  if (projection !== undefined) {
    const projectionIndex = messages.indexOf('Projecting ' + projection);
    if (projectionIndex < 0) return null;
    after = Math.max(after, projectionIndex);
  }
  let closureLine = null;
  for (let index = after + 1; index < messages.length; index += 1) {
    const parsed = parseJsonLine(messages[index]);
    if (parsed !== null && matchesClosure(parsed, closure)) {
      closureLine = messages[index];
      break;
    }
  }
  if (!closureLine) return null;

  return {
    target_sha: checkoutSha,
    workflow_repository: repository,
    workflow_path: workflowPath,
    workflow_event: event,
    workflow_head_sha: headSha.toLowerCase(),
    workflow_head_branch: headBranch,
    run_id: runId,
    run_attempt: attempt,
    run_conclusion: run.conclusion ?? null,
    job_id: jobId,
    job_name: jobName,
    job_url: 'https://github.com/' + repository + '/actions/runs/' + runId + '/job/' + jobId,
    job_conclusion: job.conclusion,
    successful_required_steps: requiredSteps,
    checked_out_sha: checkoutSha,
    projected: projection ?? null,
    closure,
    closure_log_line: closureLine,
  };
}
