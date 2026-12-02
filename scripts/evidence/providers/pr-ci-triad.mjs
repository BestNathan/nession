// Generic Exact-Head PR CI Triad Provider (#4859).
// Reuses the shared request-local snapshot for ci-quality.yml (zero extra API
// calls) and reads exact-head e2e-tests.yml and acceptance-case-smoke.yml runs
// and jobs to expose normalized workflow/job facts and both standard and visual
// pr_ci_triad compatibility attestations without SC prose gating.

import { buildEvidence } from '../contract.mjs';
import { attestPrCiTriad } from '../../acceptance-pr-ci-triad.mjs';

const WORKFLOW_SPECS = Object.freeze([
  {
    key: 'quality',
    workflow: 'ci-quality.yml',
    path: '.github/workflows/ci-quality.yml',
    name: 'CI / Quality Gate',
    producer: 'ci-quality',
  },
  {
    key: 'e2e',
    workflow: 'e2e-tests.yml',
    path: '.github/workflows/e2e-tests.yml',
    name: 'E2E / Tests',
    producer: 'e2e-tests',
  },
  {
    key: 'case_smoke',
    workflow: 'acceptance-case-smoke.yml',
    path: '.github/workflows/acceptance-case-smoke.yml',
    name: 'Acceptance / Case Smoke',
    producer: 'acceptance-case-smoke',
  },
]);

function isPositiveInt(value) {
  return Number.isSafeInteger(value) && value > 0;
}

function matchingRun(spec, repo, sha, payload) {
  if (!Array.isArray(payload?.workflow_runs)) return null;
  const target = sha.toLowerCase();
  return payload.workflow_runs
    .filter((run) =>
      run?.name === spec.name &&
      run.path === spec.path &&
      run.event === 'pull_request' &&
      String(run.head_sha ?? '').toLowerCase() === target &&
      run.repository?.full_name === repo &&
      run.head_repository?.full_name === repo &&
      isPositiveInt(run.id) &&
      isPositiveInt(run.run_attempt)
    )
    .sort((a, b) =>
      String(b.created_at ?? '').localeCompare(String(a.created_at ?? '')) ||
      b.id - a.id
    )[0] ?? null;
}

function compactSteps(steps) {
  if (!Array.isArray(steps)) return [];
  return steps
    .filter((step) => step && typeof step.name === 'string' && step.name.trim())
    .map((step) => ({
      name: step.name,
      status: ['queued', 'in_progress', 'completed'].includes(step.status) ? step.status : 'queued',
      conclusion: step.status === 'completed' ? (step.conclusion ?? null) : null,
    }));
}

export function createPrCiTriadProvider() {
  return {
    id: 'ci.pr-ci-triad',
    domain: 'ci',
    supports(query) {
      return query.stage === 'pr';
    },
    async collect(query, reader) {
      const repo = query.repository;
      const sha = query.target_sha.toLowerCase();
      const observedAt = (reader.now?.() ?? new Date()).toISOString();
      const params = new URLSearchParams({
        head_sha: sha,
        event: 'pull_request',
        per_page: '25',
      });

      const observations = {};
      const evidence = [];
      const errors = [];
      let paginationHit = false;
      let observedWorkflows = 0;

      for (const spec of WORKFLOW_SPECS) {
        const runsPath = '/repos/' + repo + '/actions/workflows/' + spec.workflow + '/runs?' + params.toString();
        let runsPayload = null;
        try {
          runsPayload = await reader.getJson(runsPath);
        } catch (error) {
          errors.push(spec.key + ' runs readback failed: ' + (error instanceof Error ? error.message : String(error)));
          observations[spec.key] = { runs: null, jobs: null };
          continue;
        }
        const selected = matchingRun(spec, repo, sha, runsPayload);
        let jobsPayload = null;
        if (selected) {
          observedWorkflows += 1;
          const jobsPath = '/repos/' + repo + '/actions/runs/' + selected.id +
            '/attempts/' + selected.run_attempt + '/jobs?per_page=100';
          try {
            jobsPayload = await reader.getJson(jobsPath);
          } catch (error) {
            errors.push(spec.key + ' jobs readback failed: ' + (error instanceof Error ? error.message : String(error)));
          }
          if (jobsPayload && (Number(jobsPayload.total_count ?? 0) > 100 ||
              (Array.isArray(jobsPayload.jobs) && jobsPayload.jobs.length > 100))) {
            paginationHit = true;
          }
          // ci-quality.yml runs/jobs are already emitted by ci.pr-quality;
          // emit normalized workflow/job facts for e2e-tests and case-smoke here.
          if (spec.key !== 'quality') {
            const runStatus = ['queued', 'in_progress', 'completed'].includes(selected.status)
              ? selected.status
              : 'queued';
            const runConclusion = runStatus === 'completed' ? (selected.conclusion ?? null) : null;
            evidence.push(buildEvidence({
              kind: 'workflow.execution',
              subject: {
                repository: repo,
                sha,
                kind: 'workflow_run',
                id: String(selected.id) + ':' + String(selected.run_attempt),
              },
              producer: spec.producer,
              source: {
                kind: 'github.workflow_run',
                locator: {
                  repository: repo,
                  workflow_path: spec.path,
                  event: 'pull_request',
                  head_sha: sha,
                  run_id: selected.id,
                  run_attempt: selected.run_attempt,
                },
              },
              relation: {
                kind: 'exact_target',
                target_sha: sha,
              },
              observed_at: observedAt,
              authoritative: true,
              query,
              payload: {
                workflow_name: spec.name,
                workflow_path: spec.path,
                event: 'pull_request',
                head_sha: sha,
                run_id: selected.id,
                run_attempt: selected.run_attempt,
                status: runStatus,
                conclusion: runConclusion,
                ...(selected.created_at ? { created_at: selected.created_at } : {}),
              },
            }));

            if (Array.isArray(jobsPayload?.jobs)) {
              const jobs = [...jobsPayload.jobs]
                .filter((job) =>
                  job &&
                  isPositiveInt(job.id) &&
                  typeof job.name === 'string' &&
                  job.name.trim() &&
                  job.run_id === selected.id &&
                  (job.run_attempt == null || job.run_attempt === selected.run_attempt)
                )
                .sort((a, b) => a.name.localeCompare(b.name) || a.id - b.id);
              for (const job of jobs) {
                const jobStatus = ['queued', 'in_progress', 'completed'].includes(job.status)
                  ? job.status
                  : 'queued';
                const jobConclusion = jobStatus === 'completed' ? (job.conclusion ?? null) : null;
                evidence.push(buildEvidence({
                  kind: 'job.execution',
                  subject: {
                    repository: repo,
                    sha,
                    kind: 'workflow_job',
                    id: String(job.id),
                  },
                  producer: spec.producer + '/' + job.name,
                  source: {
                    kind: 'github.workflow_job',
                    locator: {
                      repository: repo,
                      workflow_path: spec.path,
                      event: 'pull_request',
                      head_sha: sha,
                      run_id: selected.id,
                      run_attempt: selected.run_attempt,
                      job_id: job.id,
                      job_name: job.name,
                    },
                  },
                  relation: {
                    kind: 'exact_target',
                    target_sha: sha,
                  },
                  observed_at: observedAt,
                  authoritative: true,
                  query,
                  payload: {
                    workflow_path: spec.path,
                    job_name: job.name,
                    head_sha: sha,
                    run_id: selected.id,
                    run_attempt: selected.run_attempt,
                    job_id: job.id,
                    status: jobStatus,
                    conclusion: jobConclusion,
                    steps: compactSteps(job.steps),
                  },
                }));
              }
            }
          }
        }
        observations[spec.key] = { runs: runsPayload, jobs: jobsPayload };
      }

      // Map visual checks onto the same already-fetched quality and e2e snapshots.
      observations.web_design = observations.quality;
      observations.browser_design = observations.e2e;

      const standardTriad = attestPrCiTriad(sha, observations, { visual: false });
      const visualTriad = attestPrCiTriad(sha, observations, { visual: true });

      evidence.push(buildEvidence({
        kind: 'source.observation',
        subject: {
          repository: repo,
          sha,
          kind: 'commit',
          id: sha,
        },
        producer: 'ci-pr-triad-summary',
        source: {
          kind: 'github.api',
          locator: {
            repository: repo,
            endpoint: '/repos/' + repo + '/actions/workflows/{ci-quality,e2e-tests,acceptance-case-smoke}/runs?head_sha=' + sha,
          },
        },
        relation: {
          kind: 'exact_target',
          target_sha: sha,
        },
        observed_at: observedAt,
        authoritative: true,
        query,
        payload: {
          observation_type: 'pr_ci_triad_attestation',
          status: standardTriad.status,
          standard: standardTriad,
          visual: visualTriad,
        },
      }));

      const hasErrors = errors.length > 0;
      const status = observedWorkflows === 0 && hasErrors
        ? 'error'
        : hasErrors || paginationHit
          ? 'partial'
          : observedWorkflows === 0
            ? 'unavailable'
            : 'collected';

      return {
        status,
        reason: hasErrors
          ? errors.join('; ')
          : paginationHit
            ? 'exact-attempt triad jobs hit pagination limit'
            : observedWorkflows === 0
              ? 'no exact-head PR Quality/E2E/Case Smoke runs observed'
              : null,
        coverage: {
          complete: !hasErrors && !paginationHit && observedWorkflows > 0,
          truncated: hasErrors || paginationHit,
          items_collected: evidence.length,
          ...(paginationHit ? { pagination_limit_hit: true } : {}),
        },
        retryable: hasErrors || observedWorkflows === 0,
        evidence,
      };
    },
  };
}
