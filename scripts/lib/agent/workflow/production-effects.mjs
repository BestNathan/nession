// Issue #4482 — canonical production effects composition for Agent Workflow V2.
//
// Adapts the 13 scoped effect ports required by `workflow/apply.mjs` onto the
// existing trusted main-owned GitHub Actions dispatch/ingest/Publisher/CI
// owners. Never holds model/provider credentials, never creates a second state
// machine, and never blindly repeats an ambiguous external POST.
import { createHash } from 'node:crypto';
import { createScopedEffects } from './apply.mjs';
import { ROLE_SOURCES, listReceipts } from './facts.mjs';
import { planGitHubDispatch } from '../orchestration/github-dispatch.mjs';
import {
  createGitHubResultArtifactReader,
  decodeResultZip,
} from '../orchestration/result-artifact.mjs';
import { readWorkerZipMember } from '../orchestration/worker-zip.mjs';
import { validateQwenPublisherIntent } from '../publisher/store-intent.mjs';
import { validateQwenRepairPublisherIntent } from '../publisher/qwen-repair-intent.mjs';

const REPO = 'BestNathan/nession';
const SHA40 = /^[a-f0-9]{40}$/;
const HEX64 = /^[a-f0-9]{64}$/;
const WORKFLOWS = Object.freeze({
  developer: 'agent-develop.yml',
  reviewer: 'agent-review.yml',
  publisher: 'store-qwen-publisher.yml',
  acceptor: 'agent-sc-acceptance.yml',
  devIngest: 'store-agent-development-ingest.yml',
  reviewIngest: 'store-agent-review-result-ingest.yml',
});

function reject(message) {
  throw new Error('agent workflow production-effects: ' + message);
}
function positive(value) {
  return Number.isSafeInteger(value) && value > 0;
}
function sha256(value) {
  return createHash('sha256').update(value).digest('hex');
}

function parseEvidenceRef(ref) {
  if (typeof ref !== 'string') return null;
  const match = /^run:([1-9][0-9]*)\/attempt:([1-9][0-9]*)\//.exec(ref);
  if (!match) return null;
  return { run_id: Number(match[1]), attempt: Number(match[2]) };
}

function failedInfraRun(state) {
  const checks = state?.ci?.checks;
  if (!Array.isArray(checks)) return null;
  for (const check of checks) {
    if (['failure', 'timed_out', 'cancelled'].includes(check?.conclusion)) {
      const parsed = parseEvidenceRef(check.evidence_ref);
      if (parsed != null) return parsed;
    }
  }
  return null;
}

export function createProductionEffects({
  actionsToken, signingKey, keyId = 'main-controller', issuerRunId,
  registry, storeRoot, repository = REPO, fetchFn = fetch,
  now = () => Date.now(),
}) {
  if (typeof actionsToken !== 'string' || actionsToken.length < 8) {
    reject('scoped Actions dispatch token required');
  }
  if (!Buffer.isBuffer(signingKey) || signingKey.length < 32) {
    reject('dispatch signing key (>=32 bytes) required');
  }
  if (!positive(issuerRunId)) reject('positive issuerRunId required');
  if (registry == null || typeof registry !== 'object' || registry.instances == null) {
    reject('agent registry required');
  }
  if (typeof storeRoot !== 'string' || !storeRoot) reject('trusted storeRoot required');
  if (typeof fetchFn !== 'function') reject('fetchFn required');

  const apiBase = 'https://api.github.com/repos/' + repository + '/';
  const headers = {
    Authorization: 'Bearer ' + actionsToken,
    Accept: 'application/vnd.github+json',
    'X-GitHub-Api-Version': '2022-11-28',
  };
  const requestJson = async (endpoint, { method = 'GET', body = null } = {}) => {
    const response = await fetchFn(apiBase + endpoint, {
      method,
      headers: body == null ? headers : { ...headers, 'Content-Type': 'application/json' },
      ...(body == null ? {} : { body: JSON.stringify(body) }),
      signal: AbortSignal.timeout(20000),
    });
    if (!response.ok) {
      return { ok: false, status: response.status, json: null };
    }
    if (response.status === 204) return { ok: true, status: 204, json: null };
    let json = null;
    try { json = await response.json(); } catch { json = null; }
    return { ok: true, status: response.status, json };
  };

  const artifactReader = createGitHubResultArtifactReader(actionsToken, { fetchFn });
  const preparedPlans = new Map();

  async function dispatchWorkflow(workflowFile, inputs) {
    const res = await requestJson('actions/workflows/' + workflowFile + '/dispatches', {
      method: 'POST',
      body: { ref: 'main', return_run_details: true, inputs },
    });
    if (!res.ok) return { status: 'ambiguous' };
    const runId = res.json?.workflow_run_id;
    if (positive(runId)) return { status: 'accepted', run_id: runId, attempt: 1 };
    return { status: 'ambiguous' };
  }

  async function readClaimActionId(run, role) {
    const list = await artifactReader.listRunArtifacts(run.id);
    if (!Array.isArray(list?.artifacts)) return null;
    const isReviewer = role === 'reviewer';
    const expectedName = (isReviewer ? 'review-claim-' : 'development-worker-claim-') +
      run.id + '-' + run.run_attempt;
    const expectedMember = isReviewer ? 'review-claim.json' : 'development-worker-claim.json';
    const art = list.artifacts.find((a) => a.name === expectedName && a.expired === false);
    if (!art || !positive(art.id) || !/^sha256:[a-f0-9]{64}$/.test(art.digest ?? '')) return null;
    const zip = await artifactReader.downloadZip(art.id);
    if (!Buffer.isBuffer(zip) || zip.length !== art.size_in_bytes ||
        sha256(zip) !== art.digest.slice(7)) return null;
    const rawBytes = isReviewer ?
      decodeResultZip(zip, expectedMember) :
      readWorkerZipMember(zip, expectedMember);
    const doc = JSON.parse(new TextDecoder('utf8', { fatal: true }).decode(rawBytes));
    return isReviewer ? doc?.action_id ?? null : doc?.inputs?.action_id ?? null;
  }

  return createScopedEffects({
    mode: 'production',
    description: 'Trusted-main V2 scoped GitHub Actions effect adapters',

    async prepareDispatch({ state, action }) {
      const plan = planGitHubDispatch(state, action.id, registry, {
        key: signingKey, key_id: keyId, issuer_run_id: issuerRunId, now: now(),
      });
      const ticketSha256 = sha256(plan.ticket);
      preparedPlans.set(action.id, plan);
      return { issuer_run_id: issuerRunId, ticket_sha256: ticketSha256 };
    },

    async dispatch({ action }) {
      const plan = preparedPlans.get(action.id);
      if (plan == null) reject('missing prepared dispatch plan for ' + action.id);
      preparedPlans.delete(action.id);
      return dispatchWorkflow(plan.workflow_id, plan.inputs);
    },

    async readbackDispatch({ action }) {
      const workflow = WORKFLOWS[action.role];
      const expectedSource = ROLE_SOURCES[action.role];
      if (!workflow || !expectedSource) return { status: 'absent' };
      const res = await requestJson(
        'actions/workflows/' + workflow + '/runs?branch=main&event=workflow_dispatch&per_page=20');
      if (!res.ok || !Array.isArray(res.json?.workflow_runs)) return { status: 'unknown' };
      for (const run of res.json.workflow_runs) {
        if (run?.path !== expectedSource.path || run?.head_branch !== 'main' ||
            !positive(run?.id) || !positive(run?.run_attempt)) continue;
        try {
          const claimed = await readClaimActionId(run, action.role);
          if (claimed === action.id) {
            return { status: 'found', run_id: run.id, attempt: run.run_attempt };
          }
        } catch {
          continue;
        }
      }
      return { status: 'absent' };
    },

    async preparePublish({ state, action }) {
      const digest = sha256(JSON.stringify([
        'agent-workflow-v2-publish', state.issue, action.id, action.sha,
      ]));
      return { issuer_run_id: issuerRunId, ticket_sha256: digest };
    },

    async publish({ state, action }) {
      const devTx = [...state.transitions].reverse().find((t) =>
        t.kind === 'developer' && t.outcome === 'implementation_ready' && positive(t.run_id));
      if (devTx == null) reject('missing developer transition for publisher dispatch');
      const receipts = listReceipts(storeRoot, state.issue);
      const match = receipts.find((r) =>
        r?.result?.kind === 'developer' && r.result.run_id === devTx.run_id &&
        positive(r?.source?.ingest_run_id ?? r?.ingest_run_id));
      const ingestRunId = match?.source?.ingest_run_id ?? match?.ingest_run_id ?? null;
      if (!positive(ingestRunId)) {
        return { status: 'ambiguous' };
      }
      return dispatchWorkflow(WORKFLOWS.publisher, {
        source_ingest_run_id: String(ingestRunId),
      });
    },

    async readbackPublish({ state, action }) {
      const receipts = listReceipts(storeRoot, state.issue);
      const devTx = [...(state.transitions ?? [])].reverse().find((t) =>
        t.kind === 'developer' && t.outcome === 'implementation_ready' && positive(t.run_id));
      for (const receipt of receipts) {
        let intent = null;
        let branch = null;
        if (receipt?.kind === 'trusted_qwen_publisher_write_ahead_intent') {
          try { intent = validateQwenPublisherIntent(receipt); } catch { continue; }
          branch = intent.branch;
        } else if (receipt?.kind === 'trusted_qwen_repair_publisher_write_ahead') {
          try { intent = validateQwenRepairPublisherIntent(receipt); } catch { continue; }
          branch = intent.branch.replace(/^refs\/heads\//, '');
        } else {
          continue;
        }
        if (intent.issue !== state.issue || !positive(intent.publisher_run_id)) continue;
        if (devTx != null && intent.worker_run_id !== devTx.run_id) continue;
        const pullsRes = await requestJson(
          'pulls?state=all&per_page=10&head=' +
          encodeURIComponent('BestNathan:' + branch));
        if (!pullsRes.ok || !Array.isArray(pullsRes.json) || pullsRes.json.length !== 1) {
          continue;
        }
        const pull = pullsRes.json[0];
        if (!positive(pull?.number) || !SHA40.test(pull?.head?.sha ?? '') ||
            !SHA40.test(pull?.base?.sha ?? '')) continue;
        if (action?.sha && pull.head.sha !== action.sha) continue;
        return {
          status: 'found',
          run_id: intent.publisher_run_id,
          attempt: 1,
          pr: {
            number: pull.number,
            head_sha: pull.head.sha,
            base_sha: pull.base.sha,
            state: pull.merged === true ? 'merged' : pull.state,
            merged_sha: pull.merged === true ? pull.merge_commit_sha : null,
          },
        };
      }
      return { status: 'absent' };
    },

    async prepareAccept({ state, action }) {
      const digest = sha256(JSON.stringify([
        'agent-workflow-v2-accept', state.issue, action.id, action.gate, action.sha,
      ]));
      return { issuer_run_id: issuerRunId, ticket_sha256: digest };
    },

    async accept({ state, action }) {
      const stage = action.gate === 'merged' ? 'post-merge' : 'pr';
      return dispatchWorkflow(WORKFLOWS.acceptor, {
        issue_number: String(state.issue),
        stage,
        target_ref: action.sha,
      });
    },

    async readbackAccept({ state, action }) {
      const res = await requestJson(
        'actions/workflows/' + WORKFLOWS.acceptor + '/runs?branch=main&event=workflow_dispatch&per_page=20');
      if (!res.ok || !Array.isArray(res.json?.workflow_runs)) return { status: 'unknown' };
      const stage = action.gate === 'merged' ? 'post-merge' : 'pr';
      for (const run of res.json.workflow_runs) {
        if (!positive(run?.id) || !positive(run?.run_attempt)) continue;
        const list = await artifactReader.listRunArtifacts(run.id).catch(() => null);
        const expected = 'acceptance-result-' + state.issue + '-' + stage + '-' +
          run.id + '-' + run.run_attempt;
        if (Array.isArray(list?.artifacts) && list.artifacts.some((a) => a.name === expected)) {
          return { status: 'found', run_id: run.id, attempt: run.run_attempt };
        }
      }
      return { status: 'absent' };
    },

    async notify() {
      return { status: 'accepted' };
    },

    async retryCi({ state }) {
      const target = failedInfraRun(state);
      if (target == null) return { status: 'failed', failure: { code: 'no_infra_run_ref' } };
      const res = await requestJson(
        'actions/runs/' + target.run_id + '/rerun-failed-jobs', { method: 'POST' });
      if (!res.ok) return { status: 'ambiguous' };
      const check = await requestJson('actions/runs/' + target.run_id);
      if (check.ok && positive(check.json?.run_attempt) &&
          check.json.run_attempt > target.attempt) {
        return { status: 'accepted', run_id: target.run_id, attempt: check.json.run_attempt };
      }
      return { status: 'ambiguous' };
    },

    async readbackCiRetry({ state }) {
      const target = failedInfraRun(state);
      if (target == null) return { status: 'absent' };
      const check = await requestJson('actions/runs/' + target.run_id);
      if (!check.ok || !positive(check.json?.run_attempt)) return { status: 'unknown' };
      if (check.json.run_attempt > target.attempt) {
        return { status: 'found', run_id: target.run_id, attempt: check.json.run_attempt };
      }
      return { status: 'absent' };
    },

    async reingest({ state, intent }) {
      const action = state.outbox.find((a) => a.id === intent.action_id);
      if (action == null || !positive(intent.run_id)) reject('invalid reingest intent');
      if (action.role === 'developer') {
        return dispatchWorkflow(WORKFLOWS.devIngest, {
          source_run_id: String(intent.run_id),
        });
      }
      if (action.role === 'reviewer') {
        return dispatchWorkflow(WORKFLOWS.reviewIngest, {
          source_run_id: String(intent.run_id),
          source_run_attempt: String(intent.attempt ?? 1),
        });
      }
      return { status: 'ambiguous' };
    },
  });
}

export { WORKFLOWS };
