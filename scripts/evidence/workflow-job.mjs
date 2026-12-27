import { FULL_SHA_PATTERN } from './contract.mjs';
import { hasExactMergeBase } from './quality-attempt.mjs';

// Re-authenticate an exact Actions job and its required completed steps.
async function authenticateWorkflowJob(observation, { get, getPublic, repository: targetRepository }) {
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
  return {run, job};
}

export async function readWorkflowJob(context) {
  const { binding: { observation }, sha } = context;
  const source = await authenticateWorkflowJob(observation, context);
  if (!source) return null;
  const {run, job} = source;
  return {
    target_sha: sha,
    workflow_repository: observation.repository,
    workflow_path: run.path,
    workflow_head_sha: run.head_sha,
    run_id: run.id,
    run_attempt: run.run_attempt,
    run_conclusion: run.conclusion,
    job_id: job.id,
    job_url: 'https://github.com/' + observation.repository + '/actions/runs/' + run.id + '/job/' + job.id,
    job_conclusion: job.conclusion,
    successful_required_steps: observation.requiredSteps,
  };
}

const MAX_JOBS = 8;
const MAX_LOG_BYTES = 512 * 1024;
const MAX_MARKERS = 12;
const LOG_LINE = /^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z) (.*)$/;
const ANSI = /\u001b\[[0-?]*[ -/]*[@-~]/g;
const CONTROL = /[\u0000-\u001f\u007f-\u009f\u202a-\u202e\u2066-\u2069]/;
const NAME = /^[a-z][a-z0-9_]{0,47}$/;
const PINNED_VALUE = /^[a-zA-Z0-9_.-]{1,160}$/;
const positive = value => Number.isSafeInteger(value) && value > 0;

function matchesInStep(log, marker, step) {
  const start = Date.parse(step.started_at);
  const finish = Date.parse(step.completed_at);
  if (!Number.isFinite(start) || !Number.isFinite(finish) || finish < start) return null;
  const matches = [];
  for (const {message, timestamp} of log) {
    // Jobs API step timestamps are reported at whole-second precision.
    if (timestamp < start || timestamp >= finish + 1000) continue;
    if (marker.prefix ? message.startsWith(marker.text) : message === marker.text) {
      matches.push(timestamp);
    }
  }
  return matches;
}

function parseJobMarkers(text, job, spec) {
  if (typeof text !== 'string' || Buffer.byteLength(text) > MAX_LOG_BYTES) return null;
  const log = [];
  for (const raw of text.split(/\r?\n/)) {
    const match = LOG_LINE.exec(raw.replace(/^\ufeff/, '').replace(ANSI, ''));
    if (match && !CONTROL.test(match[2])) {
      const timestamp = Date.parse(match[1]);
      if (Number.isFinite(timestamp)) log.push({timestamp, message: match[2]});
    }
  }
  const observations = {};
  const times = new Map();
  for (const [name, marker] of Object.entries(spec.markers)) {
    const steps = job.steps.filter(step => step.name === marker.step &&
      step.status === 'completed' && step.conclusion === 'success');
    if (steps.length !== 1) return null;
    const matches = matchesInStep(log, marker, steps[0]);
    if (!matches || (!marker.optional && matches.length !== 1)) return null;
    observations[name] = matches.length > 0;
    if (matches.length === 1) times.set(name, matches[0]);
  }
  let interval;
  if (spec.interval) {
    const start = times.get(spec.interval.start);
    const finish = times.get(spec.interval.finish);
    if (!Number.isFinite(start) || !Number.isFinite(finish) || start >= finish) return null;
    interval = { start: new Date(start).toISOString(), finish: new Date(finish).toISOString(),
      elapsed_ms: finish - start };
  }
  return {observations, ...(interval ? {log_interval: interval} : {})};
}

function validSpec(spec) {
  if (!spec || !NAME.test(spec.label ?? '') || !positive(spec.runId) || !positive(spec.attempt) ||
      !positive(spec.jobId) || !FULL_SHA_PATTERN.test(spec.headSha ?? '') ||
      !spec.jobName || !spec.markers) return false;
  const markers = Object.entries(spec.markers);
  return markers.length > 0 && markers.length <= MAX_MARKERS && markers.every(([name, marker]) =>
    NAME.test(name) && typeof marker?.step === 'string' && marker.step.length <= 140 &&
    typeof marker.text === 'string' && marker.text.length > 0 &&
    marker.text.length <= 320 && !CONTROL.test(marker.text) &&
    (marker.value === undefined || (typeof marker.value === 'string' &&
      PINNED_VALUE.test(marker.value) && marker.text.includes(marker.value))));
}

// Exact historical sources can include a protected ancestor as a comparison.
// Logs stay private to collection. The result exposes only named observations,
// API timestamps, a measured interval, and reviewed values bound to a match.
export async function readWorkflowJobLogs(context) {
  const {binding: {observation}, repository, sha, get, getText} = context;
  const {workflowPath, event, jobs} = observation ?? {};
  if (typeof getText !== 'function' || !FULL_SHA_PATTERN.test(sha) ||
      !/^\.github\/workflows\/[a-zA-Z0-9_-]+\.ya?ml$/.test(workflowPath ?? '') ||
      !['push', 'workflow_dispatch', 'workflow_run'].includes(event) ||
      !Array.isArray(jobs) || jobs.length < 1 || jobs.length > MAX_JOBS ||
      !jobs.every(validSpec) || !jobs.some(spec => spec.headSha === sha) ||
      new Set(jobs.map(spec => spec.label)).size !== jobs.length ||
      new Set(jobs.map(spec => spec.jobId)).size !== jobs.length) return null;

  const root = '/repos/' + repository + '/';
  const branch = await get(root + 'branches/main');
  const api = endpoint => get(root + endpoint);
  if (branch?.name !== 'main' || branch.protected !== true ||
      !FULL_SHA_PATTERN.test(branch.commit?.sha ?? '') ||
      (sha !== branch.commit.sha && !await hasExactMergeBase(api, sha, branch.commit.sha))) return null;

  const lineage = new Map([[sha, true]]);
  for (const {headSha} of jobs) {
    if (!lineage.has(headSha)) lineage.set(headSha, await hasExactMergeBase(api, headSha, sha));
  }
  const results = [];
  for (const spec of jobs) {
    let readback;
    let unavailable = 'source_not_in_target_lineage';
    if (lineage.get(spec.headSha)) {
      const requiredSteps = [...new Set(Object.values(spec.markers).map(marker => marker.step))];
      try {
        unavailable = 'run_attempt_or_job_not_verified';
        const source = await authenticateWorkflowJob({
          ...spec, repository, workflowPath, event, requiredSteps,
        }, context);
        if (source?.run.conclusion === 'success') {
          unavailable = 'job_log_unavailable';
          const text = await getText(root + 'actions/jobs/' + spec.jobId + '/logs', MAX_LOG_BYTES);
          unavailable = 'job_log_markers_not_verified';
          readback = parseJobMarkers(text, source.job, spec);
          if (readback) {
            const pinned_values = Object.fromEntries(Object.entries(spec.markers)
              .filter(([name, marker]) => readback.observations[name] && marker.value !== undefined)
              .map(([name, marker]) => [name, marker.value]));
            readback = {...readback, pinned_values,
              job_started_at: source.job.started_at, job_completed_at: source.job.completed_at};
          }
        }
      } catch {
        // A missing attempt/job or expired/oversized log cannot attest a fact.
        // Other jobs remain independently verifiable and API text stays private.
      }
    }
    results.push({
      label: spec.label, source_sha: spec.headSha,
      source_relation: spec.headSha === sha ? 'exact_target' : 'protected_ancestor',
      run_id: spec.runId, run_attempt: spec.attempt, job_id: spec.jobId,
      job_name: spec.jobName,
      status: readback ? 'verified' : 'unavailable', ...readback,
      ...(!readback ? {reason: unavailable} : {}),
    });
  }
  const exact = results.find(job => job.source_sha === sha && job.status === 'verified');
  if (!exact) return null;
  return {
    target_sha: sha, workflow_path: workflowPath, workflow_event: event, jobs: results,
    source_endpoint: root+'actions/runs/'+exact.run_id+'/attempts/'+exact.run_attempt,
  };
}
