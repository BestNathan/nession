// Deployment / Pages source provider (#4892).
// Owns authenticated lane admission, deployment attestation, staging batch
// and public-Pages receipts. Binding selection stays data-only.

import { bindingsFor } from '../bindings.mjs';
import { executeBindings } from '../codecs.mjs';
import { sourceContext } from '../source-context.mjs';
import { FULL_SHA_PATTERN, buildEvidence } from '../contract.mjs';
import { validPagesMigrationReceipt }
  from '../../acceptance-pr-pages-migration-evidence.mjs';
import {
  collectRepositoryAnalyticsPagesPublication,
  repositoryAnalyticsPagesEvidence,
} from '../../repository-analytics-acceptance-evidence.mjs';
import { appendBindingEvidence, providerResult } from './provider-helpers.mjs';

export function deploymentEvidence(query, reader, receipts, isAncestor = () => false) {
  const repo = query.repository;
  const targetSha = query.target_sha.toLowerCase();
  const observedAt = (reader.now?.() ?? new Date()).toISOString();
  const evidence = [];
  for (const dep of receipts.slice(0, 10)) {
    // The attested source revision is the deployment subject; the workflow
    // run's own head SHA is only a fallback. Never substitute the query target.
    const sha = String(dep?.source_sha ?? dep?.head_sha ?? '').toLowerCase();
    if (!FULL_SHA_PATTERN.test(sha)) continue;
    // A different deployed revision is lineage only when Git proves it is an
    // ancestor of the queried target; otherwise it is not related evidence.
    const lineage = sha === targetSha || isAncestor(sha) === true;
    if (!lineage) continue;
    // Environment, revision and outcome must come from the authenticated
    // deployment record; never infer them from the query or a default label.
    const environment = String(dep.environment_id ?? dep.environment ?? dep.lane ?? '').trim();
    const attestationStatus = String(dep.status ?? dep.rollout_status ?? '').trim();
    const revision = String(dep.gitops_revision ?? dep.revision ?? '').trim();
    if (!environment || !attestationStatus || !revision) continue;
    evidence.push(buildEvidence({
      kind: 'deployment.attestation',
      subject: {
        repository: repo,
        sha,
        kind: 'deployment',
        id: environment + ':' + sha.slice(0, 12),
        environment,
      },
      producer: 'deploy-identity',
      source: {
        kind: 'github.deployment_attestation',
        locator: {
          repository: repo,
          environment,
          head_sha: sha,
          ...(Number.isSafeInteger(dep.run_id) ? { run_id: dep.run_id } : {}),
          ...(Number.isSafeInteger(dep.run_attempt) ? { run_attempt: dep.run_attempt } : {}),
        },
      },
      relation: sha === targetSha
        ? { kind: 'exact_target', target_sha: targetSha }
        : {
            kind: 'authenticated_lineage',
            target_sha: targetSha,
            authenticated: true,
            proof: 'authenticated deployment attestation at ' + sha +
              '; git merge-base --is-ancestor verified',
          },
      observed_at: observedAt,
      authoritative: true,
      query,
      payload: {
        environment,
        revision,
        rollout_status: attestationStatus,
        status: attestationStatus,
        ...(dep.image_digest ? { image_digest: String(dep.image_digest) } : {}),
      },
    }));
  }
  return evidence;
}

export function laneAdmissionEvidence(query, reader, receipts, isAncestor = () => false) {
  const repo = query.repository;
  const targetSha = query.target_sha.toLowerCase();
  const observedAt = (reader.now?.() ?? new Date()).toISOString();
  const evidence = [];
  for (const entry of receipts.slice(0, 6)) {
    const sha = String(entry?.head_sha ?? '').toLowerCase();
    if (!FULL_SHA_PATTERN.test(sha) || !Number.isSafeInteger(entry.run_id)) continue;
    // A lane admission on another revision is lineage only when Git proves
    // that revision is an ancestor of the queried target.
    if (sha !== targetSha && isAncestor(sha) !== true) continue;
    const attempt = entry.run_attempt;
    const event = String(entry.event ?? '');
    const workflowPath = String(entry.workflow_path ?? '')
      .replace(/@refs\/[^\s]+$/, '');
    // The admission decision is bound to the completed workflow attempt that
    // printed it; its outcome is the run's own authenticated conclusion.
    const status = String(entry.run_conclusion ?? '').trim();
    if (!Number.isSafeInteger(attempt) || attempt < 1 || !event ||
        !workflowPath || !status) continue;
    evidence.push(buildEvidence({
      kind: 'e2e.result',
      subject: {
        repository: repo,
        sha,
        kind: 'e2e_run',
        id: String(entry.run_id) + ':' + String(attempt),
      },
      producer: 'staging-lane-scheduler',
      source: {
        kind: 'github.workflow_run',
        locator: {
          repository: repo,
          workflow_path: workflowPath,
          event,
          head_sha: sha,
          run_id: entry.run_id,
          run_attempt: attempt,
        },
      },
      relation: sha === targetSha
        ? { kind: 'exact_target', target_sha: sha }
        : { kind: 'authenticated_lineage', target_sha: targetSha,
            authenticated: true, proof: 'authenticated staging lane admission at ' + sha +
              '; git merge-base --is-ancestor verified' },
      observed_at: observedAt,
      authoritative: true,
      query,
      payload: {
        mode: 'staging_lane_admission',
        status,
        head_sha: sha,
        ...(entry.workflow_name ? { workflow_name: String(entry.workflow_name) } : {}),
        ...(entry.run_status ? { run_status: String(entry.run_status) } : {}),
        admitted: Array.isArray(entry.admitted) ? entry.admitted.map(String) : [],
        lanes: Array.isArray(entry.lanes)
          ? entry.lanes.map((lane) => ({
              environment_id: String(lane?.environment_id ?? ''),
              decision: String(lane?.decision ?? ''),
            }))
          : [],
        ...(entry.lane ? { lane: String(entry.lane) } : {}),
      },
    }));
  }
  return evidence;
}

function pagesMigrationEvidence(query, reader, receipt) {
  const repo = query.repository;
  const targetSha = query.target_sha.toLowerCase();
  if (!validPagesMigrationReceipt(receipt, targetSha)) return null;
  const run = receipt.pages_run;
  if (!run || !Number.isSafeInteger(run.id) || !Number.isSafeInteger(run.run_attempt)) {
    return null;
  }
  if (!run.name || !run.path || !run.event || run.status !== 'completed' ||
      run.conclusion !== 'success') return null;
  const observedAt = (reader.now?.() ?? new Date()).toISOString();
  return buildEvidence({
    kind: 'workflow.execution',
    subject: {
      repository: repo,
      sha: targetSha,
      kind: 'workflow_run',
      id: String(run.id) + ':' + String(run.run_attempt),
    },
    producer: 'ci-pages-migration',
    source: {
      kind: 'github.workflow_run',
      locator: {
        repository: repo,
        workflow_path: '.github/workflows/ci-pages.yml',
        event: String(run.event),
        head_sha: targetSha,
        run_id: run.id,
        run_attempt: run.run_attempt,
      },
    },
    relation: { kind: 'exact_target', target_sha: targetSha },
    observed_at: observedAt,
    authoritative: true,
    query,
    payload: {
      workflow_name: run.name,
      workflow_path: run.path,
      event: run.event,
      head_sha: targetSha,
      run_id: run.id,
      run_attempt: run.run_attempt,
      status: run.status,
      conclusion: run.conclusion,
      pages_migration_receipt: receipt,
    },
  });
}

export function createDeploymentLaneProvider() {
  return {
    id: 'deployment.lane',
    domain: 'deployment',
    supports(query) {
      return ['pr', 'staging', 'post-merge'].includes(query.stage);
    },
    async collect(query, reader) {
      const context = await sourceContext(query, reader);
      const bindings = bindingsFor('deployment.lane', query);
      const bound = await executeBindings('deployment.lane', query, context, bindings);
      const deployments = context.laneEvidence.deployment_attestation_receipts;
      const admissions = context.laneEvidence.staging_lane_admission_receipts;
      // Non-target deployment/lane facts claim lineage only with Git proof.
      const isAncestor = (sha) =>
        context.checkAncestor(context.sha, sha)?.is_ancestor === true;
      const evidence = deploymentEvidence(query, reader, deployments, isAncestor);
      evidence.push(...laneAdmissionEvidence(query, reader, admissions, isAncestor));
      const errors = [...bound.errors];
      for (const result of bound.results) {
        if (result.status !== 'collected') continue;
        const binding = bindings.find((item) => item.id === result.binding_id);
        appendBindingEvidence(evidence, errors, query, reader, binding, result);
        if (result.pages_migration_receipt) {
          const typed = pagesMigrationEvidence(query, reader,
            result.pages_migration_receipt);
          if (typed) evidence.push(typed);
          else errors.push(binding.id + ': invalid Pages migration receipt');
        }
      }

      // Generic Repository Analytics Pages projection evidence: the exact
      // trusted-main Deploy Run/Attempt, its publisher markers, and an
      // independent anonymous HTTPS site/shard/artifact-closure readback.
      let verifiedPublicPagesRepositoryAnalytics = [];
      if (typeof context.getText === 'function') {
        try {
          const pages = await collectRepositoryAnalyticsPagesPublication({
            repository: query.repository,
            targetSha: context.sha,
            runs: context.directRuns,
            get: context.get,
            getText: context.getText,
            now: reader.now,
          });
          errors.push(...pages.errors);
          if (pages.receipt) {
            verifiedPublicPagesRepositoryAnalytics = [pages.receipt];
            evidence.push(repositoryAnalyticsPagesEvidence(
              query, reader, pages.receipt));
          }
        } catch (error) {
          errors.push('repository analytics Pages publication: ' +
            String(error?.message ?? error));
        }
      }

      return {
        ...providerResult({
          evidence,
          errors,
          collected: evidence.length,
          truncated: deployments.length > 10 || admissions.length > 6,
          reason: evidence.length ? null : 'no deployment or Pages observations for this target',
        }),
        compatibility: {
          ci_evidence_args: {
            deploymentAttestationReceipts:
              context.laneEvidence.deployment_attestation_receipts,
            stagingLaneAdmissionReceipts:
              context.laneEvidence.staging_lane_admission_receipts,
            verifiedPublicPagesRepositoryAnalytics,
            ...bound.fields,
          },
        },
      };
    },
  };
}
