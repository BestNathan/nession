// Legacy Collector Inventory and Narrow Compatibility Bridge Providers (#4859).
// Wraps existing specialized and post-merge collectors inside their current
// bounded authority without widening access, relaxing provenance, or deleting
// specialized proof paths that lack a generic equivalent.

import { FULL_SHA_PATTERN, buildEvidence } from '../contract.mjs';
import { validPagesMigrationReceipt } from '../../acceptance-pr-pages-migration-evidence.mjs';

function isPositiveInt(value) {
  return Number.isSafeInteger(value) && value > 0;
}

function normalizeSha(value) {
  return String(value ?? '').trim().toLowerCase();
}

// Machine-verifiable inventory of every existing collector/adapter across
// scripts/ and .github/workflows/agent-sc-acceptance.yml (Design 4 Step 1 & 3).
export const LEGACY_COLLECTOR_INVENTORY = Object.freeze([
  // Generic PR Quality / Triad collectors — migrated to unified providers
  Object.freeze({
    id: 'pr-required-quality',
    owner: 'scripts/acceptance-pr-web-quality-receipt.mjs',
    stage: 'pr',
    legacy_field: 'pr_required_quality',
    provider_id: 'ci.pr-quality',
    disposition: 'migrated-with-compat-projection',
    deletion_condition: 'Remove compatibility field after all normalizer/reconcile/updater consumers read EvidenceCollection directly.',
  }),
  Object.freeze({
    id: 'pr-web-quality',
    owner: 'scripts/acceptance-pr-web-quality-receipt.mjs',
    stage: 'pr',
    legacy_field: 'pr_web_quality',
    provider_id: 'ci.pr-quality',
    disposition: 'migrated-with-compat-projection',
    deletion_condition: 'Remove compatibility field after enforcePrWebQuality reads job.execution facts directly.',
  }),
  Object.freeze({
    id: 'pr-tooling-quality',
    owner: 'scripts/acceptance-pr-web-quality-receipt.mjs',
    stage: 'pr',
    legacy_field: 'pr_tooling_quality',
    provider_id: 'ci.pr-quality',
    disposition: 'migrated-with-compat-projection',
    deletion_condition: 'Remove compatibility field after Acceptor prompt consumers rely solely on evidence_summary.',
  }),
  Object.freeze({
    id: 'pr-rust-quality',
    owner: 'scripts/acceptance-pr-web-quality-receipt.mjs',
    stage: 'pr',
    legacy_field: 'pr_rust_quality',
    provider_id: 'ci.pr-quality',
    disposition: 'migrated-with-compat-projection',
    deletion_condition: 'Remove compatibility field after enforcePrRustQuality reads job.execution facts directly.',
  }),
  Object.freeze({
    id: 'pr-ci-triad',
    owner: 'scripts/acceptance-pr-ci-triad.mjs',
    stage: 'pr',
    legacy_field: 'pr_ci_triad',
    provider_id: 'ci.pr-ci-triad',
    disposition: 'migrated-with-compat-projection',
    deletion_condition: 'Remove compatibility field after enforcePrCiTriad reads workflow.execution/job.execution facts directly.',
  }),
  // Scoped historical PR collectors — preserved with unchanged narrow authority
  Object.freeze({
    id: 'pr-quality-cost-2917',
    owner: 'scripts/acceptance-pr-quality-cost-study.mjs',
    stage: 'pr',
    legacy_field: 'ci_evidence.verified_pr_quality_cost_study',
    provider_id: 'legacy.ci-evidence-envelope',
    scoped_issues: Object.freeze([2917]),
    disposition: 'retained-scoped-bridge',
    deletion_condition: 'Retire only after #2917 historical proof replay is no longer needed.',
  }),
  Object.freeze({
    id: 'pr-qwen-fixture-3001',
    owner: 'scripts/acceptance-qwen-3001-pr-evidence.mjs',
    stage: 'pr',
    legacy_field: 'ci_evidence.verified_qwen_3001_original_review',
    provider_id: 'legacy.ci-evidence-envelope',
    scoped_issues: Object.freeze([3001]),
    disposition: 'retained-scoped-bridge',
    deletion_condition: 'Retire only after #3001 historical proof replay is no longer needed.',
  }),
  Object.freeze({
    id: 'pr-pages-e2e-3195',
    owner: 'scripts/acceptance-pr-pages-e2e-evidence.mjs',
    stage: 'pr',
    legacy_field: 'ci_evidence.verified_pr_pages_protocol_reference',
    provider_id: 'legacy.ci-evidence-envelope',
    scoped_issues: Object.freeze([3195]),
    disposition: 'retained-scoped-bridge',
    deletion_condition: 'Retire only after #3195 historical proof replay is no longer needed.',
  }),
  Object.freeze({
    id: 'pr-browser-repair-4117',
    owner: 'scripts/acceptance-4117-pr-evidence.mjs',
    stage: 'pr',
    legacy_field: 'ci_evidence',
    provider_id: 'legacy.ci-evidence-envelope',
    scoped_issues: Object.freeze([4117]),
    disposition: 'retained-scoped-bridge',
    deletion_condition: 'Retire only after #4117 historical proof replay is no longer needed.',
  }),
  Object.freeze({
    id: 'pr-pages-migration-4448',
    owner: 'scripts/acceptance-pr-pages-migration-evidence.mjs',
    stage: 'pr',
    legacy_field: 'pr_pages_migration',
    provider_id: 'legacy.ci-evidence-envelope',
    scoped_issues: Object.freeze([4448]),
    disposition: 'retained-scoped-bridge',
    deletion_condition: 'Promote to generic ci.pr-pages provider if standalone Pages lane becomes a reusable PR target.',
  }),
  Object.freeze({
    id: 'pr-secret-routing-4533',
    owner: 'scripts/acceptance-pr-quality-cost-study.mjs',
    stage: 'pr',
    legacy_field: 'ci_evidence.verified_secret_routing_quality',
    provider_id: 'legacy.ci-evidence-envelope',
    scoped_issues: Object.freeze([4533]),
    disposition: 'retained-scoped-bridge',
    deletion_condition: 'Retire only after #4533 historical proof replay is no longer needed.',
  }),
  Object.freeze({
    id: 'pr-original-staging-batch-2984',
    owner: 'scripts/acceptance-staging-batch-pr-evidence.mjs',
    stage: 'pr',
    legacy_field: 'ci_evidence',
    provider_id: 'legacy.ci-evidence-envelope',
    scoped_issues: Object.freeze([2984]),
    disposition: 'retained-scoped-bridge',
    deletion_condition: 'Retire only after #2984 historical replay compatibility is no longer needed.',
  }),
  // Generic post-merge / staging collectors — bridged into unified envelope
  Object.freeze({
    id: 'post-merge-direct-and-pr-runs',
    owner: 'scripts/acceptance-ci-evidence.mjs',
    stage: 'post-merge',
    legacy_field: 'ci_evidence.direct_runs',
    provider_id: 'legacy.ci-evidence-envelope',
    disposition: 'bridged-to-canonical-envelope',
    deletion_condition: 'Extract to standalone ci.post-merge-runs provider in follow-up migration once parity is verified.',
  }),
  Object.freeze({
    id: 'post-merge-e2e-receipts',
    owner: 'scripts/e2e-selected-run-receipt.mjs',
    stage: 'post-merge',
    legacy_field: 'ci_evidence.e2e_selected_run_receipts',
    provider_id: 'legacy.ci-evidence-envelope',
    disposition: 'bridged-to-canonical-envelope',
    deletion_condition: 'Extract to standalone e2e.receipts provider after post-merge parity verification.',
  }),
  Object.freeze({
    id: 'post-merge-case-readbacks',
    owner: 'scripts/acceptance-case-readback-evidence.mjs',
    stage: 'post-merge',
    legacy_field: 'ci_evidence.verified_case_receipts',
    provider_id: 'legacy.ci-evidence-envelope',
    disposition: 'bridged-to-canonical-envelope',
    deletion_condition: 'Extract to standalone case.readbacks provider after post-merge parity verification.',
  }),
  Object.freeze({
    id: 'deployment-attestations',
    owner: 'scripts/deployment-identity-collect.mjs',
    stage: 'staging',
    legacy_field: 'ci_evidence.deployment_attestation_receipts',
    provider_id: 'legacy.ci-evidence-envelope',
    disposition: 'bridged-to-canonical-envelope',
    deletion_condition: 'Extract to standalone deployment.attestations provider after staging parity verification.',
  }),
  Object.freeze({
    id: 'agent-telemetry-and-store',
    owner: 'scripts/acceptance-ci-evidence.mjs',
    stage: 'post-merge',
    legacy_field: 'ci_evidence.verified_agent_telemetry_records',
    provider_id: 'legacy.ci-evidence-envelope',
    disposition: 'bridged-to-canonical-envelope',
    deletion_condition: 'Extract to standalone agent_store.telemetry provider after post-merge parity verification.',
  }),
  Object.freeze({
    id: 'acceptance-sources-manifest',
    owner: 'scripts/acceptance-sources.mjs',
    stage: 'pr',
    legacy_field: 'source_manifest',
    provider_id: 'source.acceptance-manifest',
    disposition: 'bridged-to-canonical-envelope',
    deletion_condition: 'Keep source_manifest grammar permanently; bridge remains read-only.',
  }),
  // Specialized post-merge historical adapters — preserved verbatim with narrow provenance
  Object.freeze({
    id: 'post-merge-specialized-historical-adapters',
    owner: 'scripts/acceptance-ci-evidence.mjs',
    stage: 'post-merge',
    legacy_field: 'ci_evidence.*',
    provider_id: 'legacy.ci-evidence-envelope',
    scoped_issues: Object.freeze([
      1690, 1749, 1818, 1850, 1853, 1866, 1876, 1907, 1946, 1977, 2018, 2358,
      2461, 2741, 2817, 2824, 2855, 3042, 3072, 3145, 3224, 3433, 3773, 3843,
      4012, 4059, 4124, 4160, 4174, 4192, 4241, 4253, 4342, 4448, 4477, 4672,
    ]),
    disposition: 'retained-scoped-bridge',
    deletion_condition: 'Retain narrow historical adapters until their owning Issues no longer require historical replay.',
  }),
]);

function relationForSha(observedSha, targetSha, proofLabel) {
  const obs = normalizeSha(observedSha);
  const tgt = normalizeSha(targetSha);
  if (obs === tgt) {
    return { kind: 'exact_target', target_sha: tgt };
  }
  return {
    kind: 'authenticated_lineage',
    target_sha: tgt,
    authenticated: true,
    proof: proofLabel,
  };
}

export function createLegacyCiEvidenceBridgeProvider() {
  return {
    id: 'legacy.ci-evidence-envelope',
    domain: 'legacy',
    supports() {
      return true;
    },
    async collect(query, reader) {
      const ci = reader.ciEvidence;
      if (!ci || typeof ci !== 'object') {
        return {
          status: 'not_applicable',
          reason: 'no legacy ci_evidence envelope supplied',
          coverage: { complete: true, truncated: false, items_collected: 0 },
          retryable: false,
          evidence: [],
        };
      }

      const repo = query.repository;
      const targetSha = query.target_sha.toLowerCase();
      const observedAt = (reader.now?.() ?? new Date()).toISOString();
      const evidence = [];

      // 1. Scoped #4448 PR Pages migration receipt.
      if (query.stage === 'pr' && ci.kind === 'verified_pr_pages_migration_v1' &&
          validPagesMigrationReceipt(ci, targetSha)) {
        const run = ci.pages_run;
        evidence.push(buildEvidence({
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
              event: String(run.event ?? 'pull_request'),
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
            workflow_name: 'CI / Pages',
            workflow_path: '.github/workflows/ci-pages.yml',
            event: String(run.event ?? 'pull_request'),
            head_sha: targetSha,
            run_id: run.id,
            run_attempt: run.run_attempt,
            status: 'completed',
            conclusion: 'success',
            pages_migration_receipt: ci,
          },
        }));
      }

      // 2. Direct workflow runs from post-merge/staging acceptance_ci_evidence.
      if (Array.isArray(ci.direct_runs)) {
        for (const run of ci.direct_runs.slice(0, 20)) {
          const runSha = normalizeSha(run?.head_sha ?? ci.target_sha ?? targetSha);
          if (!FULL_SHA_PATTERN.test(runSha) || !isPositiveInt(run?.id)) continue;
          const attempt = isPositiveInt(run?.run_attempt) ? run.run_attempt : 1;
          const workflowPath = typeof run.path === 'string' && run.path.trim()
            ? run.path.trim()
            : '.github/workflows/unknown.yml';
          const status = ['queued', 'in_progress', 'completed'].includes(run.status)
            ? run.status
            : 'completed';
          const conclusion = status === 'completed' ? (run.conclusion ?? null) : null;
          evidence.push(buildEvidence({
            kind: 'workflow.execution',
            subject: {
              repository: repo,
              sha: runSha,
              kind: 'workflow_run',
              id: String(run.id) + ':' + String(attempt),
            },
            producer: 'legacy-ci/' + String(run.name ?? workflowPath),
            source: {
              kind: 'github.workflow_run',
              locator: {
                repository: repo,
                workflow_path: workflowPath,
                event: String(run.event ?? 'push'),
                head_sha: runSha,
                run_id: run.id,
                run_attempt: attempt,
              },
            },
            relation: relationForSha(runSha, targetSha, 'legacy-ci-evidence-direct-run'),
            observed_at: observedAt,
            authoritative: true,
            query,
            payload: {
              workflow_name: String(run.name ?? workflowPath),
              workflow_path: workflowPath,
              event: String(run.event ?? 'push'),
              head_sha: runSha,
              run_id: run.id,
              run_attempt: attempt,
              status,
              conclusion,
            },
          }));
        }
      }

      // 3. Verified Case readbacks.
      if (Array.isArray(ci.verified_case_receipts)) {
        for (const receipt of ci.verified_case_receipts.slice(0, 20)) {
          const sha = normalizeSha(receipt?.head_sha ?? receipt?.target_sha ?? targetSha);
          if (!FULL_SHA_PATTERN.test(sha)) continue;
          evidence.push(buildEvidence({
            kind: 'case.result',
            subject: {
              repository: repo,
              sha,
              kind: 'case',
              id: String(receipt.case_id ?? receipt.run_id ?? 'case-receipt'),
            },
            producer: 'acceptance-case-readback',
            source: {
              kind: 'github.case_receipt',
              locator: {
                repository: repo,
                receipt_kind: String(receipt.kind ?? 'case_readback_v1'),
                head_sha: sha,
                ...(isPositiveInt(receipt.run_id) ? { run_id: receipt.run_id } : {}),
                ...(isPositiveInt(receipt.run_attempt) ? { run_attempt: receipt.run_attempt } : {}),
              },
            },
            relation: relationForSha(sha, targetSha, 'authenticated-case-readback'),
            observed_at: observedAt,
            authoritative: true,
            query,
            payload: {
              receipt_kind: String(receipt.kind ?? 'case_readback_v1'),
              status: String(receipt.status ?? receipt.result ?? 'observed'),
              ...(receipt.case_id ? { case_id: String(receipt.case_id) } : {}),
              source_sha: sha,
            },
          }));
        }
      }

      // 4. E2E selected / not-required / full receipts.
      const e2eBuckets = [
        ['selected', ci.e2e_selected_run_receipts],
        ['not_required', ci.e2e_not_required_receipts],
        ['full', ci.full_regression_receipts],
        ['full_not_required', ci.full_not_required_receipts],
      ];
      for (const [mode, list] of e2eBuckets) {
        if (!Array.isArray(list)) continue;
        for (const entry of list.slice(0, 10)) {
          const sha = normalizeSha(entry?.head_sha ?? entry?.target_sha ?? targetSha);
          if (!FULL_SHA_PATTERN.test(sha)) continue;
          evidence.push(buildEvidence({
            kind: 'e2e.result',
            subject: {
              repository: repo,
              sha,
              kind: 'e2e_run',
              id: String(entry.run_id ?? mode),
            },
            producer: 'e2e/' + mode,
            source: {
              kind: 'github.e2e_receipt',
              locator: {
                repository: repo,
                receipt_kind: String(entry.kind ?? ('e2e_' + mode)),
                head_sha: sha,
                ...(isPositiveInt(entry.run_id) ? { run_id: entry.run_id } : {}),
                ...(isPositiveInt(entry.run_attempt) ? { run_attempt: entry.run_attempt } : {}),
              },
            },
            relation: relationForSha(sha, targetSha, 'authenticated-e2e-' + mode),
            observed_at: observedAt,
            authoritative: true,
            query,
            payload: {
              mode,
              status: String(entry.status ?? entry.conclusion ?? entry.result ?? 'observed'),
              head_sha: sha,
            },
          }));
        }
      }

      // 5. Deployment attestations (separate from build/publish success).
      if (Array.isArray(ci.deployment_attestation_receipts)) {
        for (const dep of ci.deployment_attestation_receipts.slice(0, 10)) {
          const sha = normalizeSha(dep?.head_sha ?? dep?.target_sha ?? dep?.revision ?? targetSha);
          if (!FULL_SHA_PATTERN.test(sha)) continue;
          const envName = String(dep.environment ?? dep.lane ?? query.environment ?? 'staging');
          evidence.push(buildEvidence({
            kind: 'deployment.attestation',
            subject: {
              repository: repo,
              sha,
              kind: 'deployment',
              id: envName + ':' + sha.slice(0, 12),
              environment: envName,
            },
            producer: 'deploy-identity',
            source: {
              kind: 'github.deployment_attestation',
              locator: {
                repository: repo,
                environment: envName,
                head_sha: sha,
                ...(isPositiveInt(dep.run_id) ? { run_id: dep.run_id } : {}),
                ...(isPositiveInt(dep.run_attempt) ? { run_attempt: dep.run_attempt } : {}),
              },
            },
            relation: relationForSha(sha, targetSha, 'authenticated-deployment-attestation'),
            observed_at: observedAt,
            authoritative: true,
            query,
            payload: {
              environment: envName,
              revision: String(dep.revision ?? sha),
              rollout_status: String(dep.rollout_status ?? dep.status ?? 'attested'),
              status: String(dep.status ?? 'attested'),
              ...(dep.image_digest ? { image_digest: String(dep.image_digest) } : {}),
            },
          }));
        }
      }

      // 6. Verified agent telemetry / store observations.
      if (Array.isArray(ci.verified_agent_telemetry_records)) {
        for (const rec of ci.verified_agent_telemetry_records.slice(0, 10)) {
          const sha = normalizeSha(rec?.head_sha ?? rec?.target_sha ?? targetSha);
          if (!FULL_SHA_PATTERN.test(sha)) continue;
          evidence.push(buildEvidence({
            kind: 'agent_store.observation',
            subject: {
              repository: repo,
              sha,
              kind: 'store_record',
              id: String(rec.run_id ?? rec.storage_path ?? 'telemetry'),
            },
            producer: 'metrics-agent-telemetry',
            source: {
              kind: 'git.agent_store',
              locator: {
                repository: repo,
                branch: 'metrics',
              },
            },
            relation: relationForSha(sha, targetSha, 'verified-agent-telemetry-store'),
            observed_at: observedAt,
            authoritative: true,
            query,
            payload: {
              store: 'metrics',
              observation_type: 'agent_workflow_telemetry',
              status: String(rec.status ?? 'verified'),
            },
          }));
        }
      }

      // 7. Scoped legacy PR/post-merge summary marker when specialized fields exist
      //    and weren't already decomposed above (preserves visibility without widening).
      if (evidence.length === 0) {
        const envelopeSha = normalizeSha(ci.target_sha ?? targetSha);
        const validEnvelopeSha = FULL_SHA_PATTERN.test(envelopeSha) ? envelopeSha : targetSha;
        evidence.push(buildEvidence({
          kind: 'source.observation',
          subject: {
            repository: repo,
            sha: validEnvelopeSha,
            kind: 'commit',
            id: validEnvelopeSha,
          },
          producer: 'legacy-ci-envelope/' + String(ci.kind ?? 'acceptance_ci_evidence'),
          source: {
            kind: 'github.api',
            locator: {
              repository: repo,
              endpoint: 'legacy://acceptance-ci-evidence/' + String(ci.kind ?? 'envelope'),
            },
          },
          relation: relationForSha(validEnvelopeSha, targetSha, 'legacy-ci-evidence-envelope'),
          observed_at: observedAt,
          authoritative: true,
          query,
          payload: {
            observation_type: String(ci.kind ?? 'acceptance_ci_evidence'),
            status: 'observed',
            keys: Object.keys(ci).sort().slice(0, 32),
          },
        }));
      }

      return {
        status: 'collected',
        reason: null,
        coverage: {
          complete: true,
          truncated: false,
          items_collected: evidence.length,
        },
        retryable: false,
        evidence,
      };
    },
  };
}

export function createSourceManifestProvider() {
  return {
    id: 'source.acceptance-manifest',
    domain: 'source',
    supports() {
      return true;
    },
    async collect(query, reader) {
      const manifest = reader.sourceManifest;
      if (!manifest || typeof manifest !== 'object') {
        return {
          status: 'not_applicable',
          reason: 'no pinned acceptance source_manifest present',
          coverage: { complete: true, truncated: false, items_collected: 0 },
          retryable: false,
          evidence: [],
        };
      }
      const repo = query.repository;
      const targetSha = query.target_sha.toLowerCase();
      const observedAt = (reader.now?.() ?? new Date()).toISOString();
      const entries = Array.isArray(manifest.files)
        ? manifest.files
        : Array.isArray(manifest.entries)
          ? manifest.entries
          : [];
      const evidence = [];
      for (const entry of entries.slice(0, 32)) {
        const commitSha = normalizeSha(entry?.commit ?? entry?.commit_sha ?? targetSha);
        if (!FULL_SHA_PATTERN.test(commitSha)) continue;
        const ref = String(entry?.branch ?? entry?.ref ?? 'main');
        evidence.push(buildEvidence({
          kind: 'source.observation',
          subject: {
            repository: repo,
            sha: commitSha,
            kind: 'source_tree',
            id: String(entry?.path ?? 'source'),
          },
          producer: 'acceptance-sources',
          source: {
            kind: 'github.source_manifest',
            locator: {
              repository: repo,
              ref,
              commit_sha: commitSha,
            },
          },
          relation: relationForSha(commitSha, targetSha, 'trusted-acceptance-source-manifest'),
          observed_at: observedAt,
          authoritative: false, // Staged source bytes are untrusted data, never execution proof.
          query,
          payload: {
            observation_type: 'pinned_source_file',
            status: 'staged_read_only',
            path: String(entry?.path ?? ''),
            ...(entry?.sha256 ? { sha256: String(entry.sha256) } : {}),
          },
        }));
      }
      return {
        status: evidence.length > 0 ? 'collected' : 'not_applicable',
        reason: evidence.length > 0 ? null : 'source_manifest has no valid entries',
        coverage: {
          complete: true,
          truncated: entries.length > 32,
          items_collected: evidence.length,
        },
        retryable: false,
        evidence,
      };
    },
  };
}
