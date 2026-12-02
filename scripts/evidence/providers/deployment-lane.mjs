// Deployment / Pages source provider (#4892).
// Owns authenticated lane admission, deployment attestation, staging batch
// and public-Pages receipts. Binding selection stays data-only.

import { bindingsFor } from '../bindings.mjs';
import { executeBindings } from '../codecs.mjs';
import { sourceContext } from '../source-context.mjs';
import { FULL_SHA_PATTERN, buildEvidence } from '../contract.mjs';
import { validPagesMigrationReceipt }
  from '../../acceptance-pr-pages-migration-evidence.mjs';
import { appendBindingEvidence, providerResult } from './provider-helpers.mjs';

function deploymentEvidence(query, reader, receipts) {
  const repo = query.repository;
  const targetSha = query.target_sha.toLowerCase();
  const observedAt = (reader.now?.() ?? new Date()).toISOString();
  const evidence = [];
  for (const dep of receipts.slice(0, 10)) {
    const sha = String(dep?.head_sha ?? dep?.source_sha ?? '').toLowerCase();
    if (!FULL_SHA_PATTERN.test(sha)) continue;
    // Environment and outcome must come from the authenticated deployment
    // record; never infer them from the query or a default label.
    const environment = String(dep.environment ?? dep.lane ?? '').trim();
    const attestationStatus = String(dep.status ?? dep.rollout_status ?? '').trim();
    if (!environment || !attestationStatus) continue;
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
            proof: 'authenticated deployment attestation at ' + sha,
          },
      observed_at: observedAt,
      authoritative: true,
      query,
      payload: {
        environment,
        ...(dep.gitops_revision ?? dep.revision
          ? { revision: String(dep.gitops_revision ?? dep.revision) } : {}),
        rollout_status: attestationStatus,
        status: attestationStatus,
        ...(dep.image_digest ? { image_digest: String(dep.image_digest) } : {}),
      },
    }));
  }
  return evidence;
}

function laneAdmissionEvidence(query, reader, receipts) {
  const repo = query.repository;
  const observedAt = (reader.now?.() ?? new Date()).toISOString();
  const evidence = [];
  for (const entry of receipts.slice(0, 6)) {
    const sha = String(entry?.head_sha ?? '').toLowerCase();
    if (!FULL_SHA_PATTERN.test(sha) || !Number.isSafeInteger(entry.run_id)) continue;
    const attempt = entry.run_attempt;
    const event = String(entry.event ?? '');
    if (!Number.isSafeInteger(attempt) || attempt < 1 || !event) continue;
    evidence.push(buildEvidence({
      kind: 'source.observation',
      subject: {
        repository: repo,
        sha,
        kind: 'workflow_run',
        id: String(entry.run_id) + ':' + String(attempt),
      },
      producer: 'staging-lane-scheduler',
      source: {
        kind: 'github.workflow_run',
        locator: {
          repository: repo,
          workflow_path: '.github/workflows/e2e-staging-lanes.yml',
          event,
          head_sha: sha,
          run_id: entry.run_id,
          run_attempt: attempt,
        },
      },
      relation: sha === query.target_sha.toLowerCase()
        ? { kind: 'exact_target', target_sha: sha }
        : { kind: 'authenticated_lineage', target_sha: query.target_sha.toLowerCase(),
            authenticated: true, proof: 'authenticated staging lane admission at ' + sha },
      observed_at: observedAt,
      authoritative: true,
      query,
      payload: {
        observation_type: 'staging_lane_admission',
        ...(entry.status != null || entry.result != null
          ? { status: String(entry.status ?? entry.result) } : {}),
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
      const evidence = deploymentEvidence(query, reader, deployments);
      evidence.push(...laneAdmissionEvidence(query, reader, admissions));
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
            ...bound.fields,
          },
        },
      };
    },
  };
}
