// Generic Exact-Head PR Quality Provider (#4859).
// Collects CI / Quality Gate workflow and job observations from ONE shared
// authenticated GitHub REST snapshot per PR head, independent of SC prose,
// natural-language regex, or Issue number.

import {readQualifiedQualityAttemptJobs} from '../quality-attempt.mjs';
import {IncompleteAttemptJobs} from '../reader.mjs';
import {readOrdinaryChromeExtensionEvidence} from './chrome-native-extension.mjs';
import { EXECUTION_LIFECYCLE_STATUSES, buildEvidence } from '../contract.mjs';
import {
  attestPrRequiredQuality,
  attestPrRustQuality,
  attestPrToolingQuality,
  attestPrWebQuality,
} from '../../acceptance-pr-web-quality-receipt.mjs';

const WORKFLOW_FILE = 'ci-quality.yml';
const WORKFLOW_PATH = '.github/workflows/ci-quality.yml';
const WORKFLOW_NAME = 'CI / Quality Gate';

function isPositiveInt(value) {
  return Number.isSafeInteger(value) && value > 0;
}

function jobCandidatesInvalid(jobsArray, run) {
  return [...jobsArray]
    .filter((job) =>
      job && isPositiveInt(job.id) && typeof job.name === 'string' && job.name.trim() &&
      job.run_id === run.id &&
      (job.run_attempt == null || job.run_attempt === run.run_attempt)
    )
    .filter((job) => !EXECUTION_LIFECYCLE_STATUSES.includes(job.status)).length;
}

function selectExactHeadQualityRuns(runs, repo, sha) {
  const target = sha.toLowerCase();
  return (Array.isArray(runs) ? runs : [])
    .filter((run) =>
      run?.name === WORKFLOW_NAME &&
      [WORKFLOW_PATH, WORKFLOW_PATH + '@refs/heads/main'].includes(run.path) &&
      run.event === 'pull_request' &&
      EXECUTION_LIFECYCLE_STATUSES.includes(run.status) &&
      String(run.head_sha ?? '').toLowerCase() === target &&
      run.repository?.full_name === repo &&
      run.head_repository?.full_name === repo &&
      isPositiveInt(run.id) &&
      isPositiveInt(run.run_attempt)
    )
    .sort((a, b) =>
      String(b.created_at ?? '').localeCompare(String(a.created_at ?? '')) ||
      b.id - a.id
    );
}

function compactSteps(steps) {
  if (!Array.isArray(steps)) return { steps: [], rejected: 0 };
  const named = steps
    .filter((step) => step && typeof step.name === 'string' && step.name.trim());
  const valid = named
    .filter((step) => EXECUTION_LIFECYCLE_STATUSES.includes(step.status))
    .map((step) => ({
      name: step.name,
      status: step.status,
      conclusion: step.status === 'completed' ? (step.conclusion ?? null) : null,
    }));
  return { steps: valid, rejected: named.length - valid.length };
}

export function createPrQualityProvider() {
  return {
    id: 'ci.pr-quality',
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
      const runsPath = '/repos/' + repo + '/actions/workflows/' + WORKFLOW_FILE + '/runs?' + params.toString();

      let runsPayload;
      try {
        runsPayload = await reader.getJson(runsPath);
      } catch (error) {
        return {
          status: 'error',
          reason: 'authenticated GitHub Quality runs readback failed: ' +
            (error instanceof Error ? error.message : String(error)),
          coverage: { complete: false, truncated: true, items_collected: 0 },
          retryable: true,
          evidence: [],
        };
      }

      if (!Array.isArray(runsPayload?.workflow_runs)) {
        return {
          status: 'unavailable',
          reason: 'Quality workflow run listing unavailable',
          coverage: { complete: false, truncated: false, items_collected: 0 },
          retryable: true,
          evidence: [],
        };
      }

      const matching = selectExactHeadQualityRuns(runsPayload.workflow_runs, repo, sha);
      if (matching.length === 0) {
        return {
          status: 'unavailable',
          reason: 'no authenticated exact-HEAD PR Quality run',
          coverage: { complete: true, truncated: false, items_collected: 0 },
          retryable: true,
          evidence: [],
        };
      }

      // Latest run/attempt supersedes earlier ones; never borrow an earlier
      // successful attempt while its rerun is pending or failed.
      const run = matching[0];
      const jobsPath = '/repos/' + repo + '/actions/runs/' + run.id +
        '/attempts/' + run.run_attempt + '/jobs?per_page=100';

      let jobsPayload = null;
      let jobsError = null;
      let paginationHit = false;
      try {
        jobsPayload = await readQualifiedQualityAttemptJobs(url => reader.getJson(url), run, jobsPath);
      } catch (error) {
        paginationHit = error instanceof IncompleteAttemptJobs;
        jobsError = error instanceof Error ? error.message : String(error);
      }

      const jobsArray = Array.isArray(jobsPayload?.jobs) ? jobsPayload.jobs : null;


      // Derive all four canonical PR Quality compatibility attestations from
      // this SINGLE authenticated snapshot — zero duplicate GitHub reads.
      const attestations = {
        pr_required_quality: attestPrRequiredQuality(sha, runsPayload, jobsPayload),
        pr_web_quality: attestPrWebQuality(sha, runsPayload, jobsPayload),
        pr_tooling_quality: attestPrToolingQuality(sha, runsPayload, jobsPayload),
        pr_rust_quality: attestPrRustQuality(sha, runsPayload, jobsPayload),
      };

      const evidence = [];
      const runStatus = run.status;
      const runConclusion = runStatus === 'completed' ? (run.conclusion ?? null) : null;

      evidence.push(buildEvidence({
        kind: 'workflow.execution',
        subject: {
          repository: repo,
          sha,
          kind: 'workflow_run',
          id: String(run.id) + ':' + String(run.run_attempt),
        },
        producer: 'ci-quality',
        source: {
          kind: 'github.workflow_run',
          locator: {
            repository: repo,
            workflow_path: WORKFLOW_PATH,
            event: 'pull_request',
            head_sha: sha,
            run_id: run.id,
            run_attempt: run.run_attempt,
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
          workflow_name: WORKFLOW_NAME,
          workflow_path: WORKFLOW_PATH,
          event: 'pull_request',
          head_sha: sha,
          run_id: run.id,
          run_attempt: run.run_attempt,
          status: runStatus,
          conclusion: runConclusion,
          ...(run.created_at ? { created_at: run.created_at } : {}),
          attestations,
        },
      }));

      let invalidStepCount = 0;
      if (jobsArray) {
        const jobCandidates = [...jobsArray]
          .filter((job) =>
            job &&
            isPositiveInt(job.id) &&
            typeof job.name === 'string' &&
            job.name.trim() &&
            job.run_id === run.id &&
            (job.run_attempt == null || job.run_attempt === run.run_attempt)
          );
        const sortedJobs = jobCandidates
          .filter((job) => EXECUTION_LIFECYCLE_STATUSES.includes(job.status))
          .sort((a, b) => a.name.localeCompare(b.name) || a.id - b.id);

        for (const job of sortedJobs) {
          const jobStatus = job.status;
          const jobConclusion = jobStatus === 'completed' ? (job.conclusion ?? null) : null;
          const steps = compactSteps(job.steps);
          if (steps.rejected > 0) invalidStepCount += steps.rejected;
          evidence.push(buildEvidence({
            kind: 'job.execution',
            subject: {
              repository: repo,
              sha,
              kind: 'workflow_job',
              id: String(job.id),
            },
            producer: 'ci-quality/' + job.name,
            source: {
              kind: 'github.workflow_job',
              locator: {
                repository: repo,
                workflow_path: WORKFLOW_PATH,
                event: 'pull_request',
                head_sha: sha,
                run_id: run.id,
                run_attempt: run.run_attempt,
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
              workflow_path: WORKFLOW_PATH,
              job_name: job.name,
              head_sha: sha,
              run_id: run.id,
              run_attempt: run.run_attempt,
              job_id: job.id,
              status: jobStatus,
              conclusion: jobConclusion,
              steps: steps.steps,
            },
          }));
        }
      }

      if (jobsArray && !jobsError) {
        try {
          const native = await readOrdinaryChromeExtensionEvidence(reader,query,run,jobsArray);
          if (native) evidence.push(native);
        } catch (error) {
          jobsError = error instanceof Error ? error.message : String(error);
        }
      }

      const invalidJobCount = jobsArray
        ? jobCandidatesInvalid(jobsArray, run)
        : 0;
      const invalidIdentityCount = invalidJobCount + invalidStepCount;
      const partial = Boolean(jobsError || !jobsArray || paginationHit ||
        invalidIdentityCount > 0);
      const reason = jobsError
        ? 'Quality run collected, but exact-attempt jobs readback failed: ' + jobsError
        : invalidIdentityCount > 0
          ? invalidIdentityCount + ' exact-attempt job/step identity(ies) with invalid/missing lifecycle status skipped'
          : paginationHit
            ? 'incomplete exact-attempt Quality jobs'
            : !jobsArray
              ? 'exact-attempt Quality jobs unavailable'
              : null;

      return {
        status: partial ? 'partial' : 'collected',
        reason,
        coverage: {
          complete: !partial,
          truncated: paginationHit || Boolean(jobsError),
          items_collected: evidence.length,
          ...(paginationHit ? { pagination_limit_hit: true } : {}),
        },
        retryable: partial,
        evidence,
      };
    },
  };
}
