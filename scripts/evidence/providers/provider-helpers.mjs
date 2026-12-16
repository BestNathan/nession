// Shared provider plumbing (#4892).
// Converts data-binding receipts into typed, bounded Evidence facts and
// normalizes provider status without creating a second trust owner.

import crypto from 'node:crypto';
import {
  EXECUTION_CONCLUSIONS,
  FULL_SHA_PATTERN,
  buildEvidence,
} from '../contract.mjs';

const MAX_SUMMARY_STRING = 256;
const MAX_SUMMARY_ARRAY = 16;
const MAX_RECEIPT_BYTES = 4096;

export function findReceiptSha(value) {
  if (!value || typeof value !== 'object') return null;
  const candidates = Array.isArray(value) ? value.slice(0, MAX_SUMMARY_ARRAY) : [value];
  for (const item of candidates) {
    if (!item || typeof item !== 'object') continue;
    for (const key of ['target_sha', 'head_sha', 'source_sha', 'sha', 'merge_sha',
      'revision', 'selected_source_run_sha']) {
      const candidate = String(item[key] ?? '').toLowerCase();
      if (FULL_SHA_PATTERN.test(candidate)) return candidate;
    }
  }
  return null;
}

function boundedValue(value, depth = 0) {
  if (value === null || value === undefined) return value;
  if (typeof value === 'string') return value.slice(0, MAX_SUMMARY_STRING);
  if (typeof value === 'number' || typeof value === 'boolean') return value;
  if (depth >= 2) return Array.isArray(value) ? '[array:' + value.length + ']' : '[object]';
  if (Array.isArray(value)) {
    return value.slice(0, MAX_SUMMARY_ARRAY).map((item) => boundedValue(item, depth + 1));
  }
  const out = {};
  for (const [key, item] of Object.entries(value)) {
    if (out && JSON.stringify(out).length > MAX_RECEIPT_BYTES / 2) break;
    out[key] = boundedValue(item, depth + 1);
  }
  return out;
}

export function summarizeReceipt(value) {
  const bounded = boundedValue(value);
  const text = JSON.stringify(bounded ?? null);
  return text.length <= MAX_RECEIPT_BYTES
    ? bounded
    : { truncated: true, bytes: text.length, keys: Object.keys(value ?? {}).slice(0, 32) };
}

export function bindingEvidence(query, reader, binding, result) {
  const repo = query.repository;
  const targetSha = query.target_sha.toLowerCase();
  const observedAt = (reader.now?.() ?? new Date()).toISOString();
  const receiptSha = findReceiptSha(result.value) ?? binding.anchor_sha ?? null;
  // Never infer the target SHA. A receipt with no authenticated subject and no
  // declared historical anchor cannot become authoritative evidence.
  if (!receiptSha) return null;
  const exact = receiptSha === targetSha;
  const receipt = summarizeReceipt(result.value);
  const actionsRoot = '/repos/' + repo + '/actions/';
  const locator = result.value?.source_endpoint;
  const endpoint = typeof locator === 'string' && locator.startsWith(actionsRoot) &&
    /^runs\/[1-9]\d*\/attempts\/[1-9]\d*$/.test(locator.slice(actionsRoot.length))
    ? locator : '/repos/' + repo + '/issues/' + query.issue_number;
  const receiptDigest = crypto.createHash('sha256')
    .update(JSON.stringify(receipt ?? null)).digest('hex');
  // `authenticated: true` is only a summary bit; the proof names the exact
  // trusted-main codec, owner, anchor SHA and receipt digest that a reviewer
  // can independently re-read.
  const relation = exact
    ? { kind: 'exact_target', target_sha: targetSha }
    : {
        kind: 'authenticated_lineage',
        target_sha: targetSha,
        authenticated: true,
        proof: 'binding=' + binding.id + '; codec=' + binding.codec +
          '; owner=' + binding.owner + '; anchor=' + receiptSha +
          '; receipt_sha256=' + receiptDigest,
      };
  return buildEvidence({
    kind: 'source.observation',
    subject: {
      repository: repo,
      sha: receiptSha,
      kind: 'commit',
      id: receiptSha,
    },
    producer: 'binding/' + binding.id,
    source: {
      kind: 'github.api',
      locator: {
        repository: repo,
        endpoint,
      },
    },
    relation,
    observed_at: observedAt,
    authoritative: true,
    query,
    payload: {
      observation_type: 'typed_source_binding',
      binding_id: binding.id,
      codec: binding.codec,
      legacy_field: binding.field,
      status: 'verified',
      receipt,
      receipt_sha256: receiptDigest,
    },
  });
}

export function appendBindingEvidence(evidence, errors, query, reader, binding, result) {
  const fact = bindingEvidence(query, reader, binding, result);
  if (fact) {
    evidence.push(fact);
    return true;
  }
  errors.push(binding.id + ': receipt exposes no authenticated subject SHA');
  return false;
}

export function providerResult({ evidence = [], errors = [], collected = 0,
  notApplicable = 0, reason = null, pagination = false, truncated = false } = {}) {
  const hasErrors = errors.length > 0;
  const status = hasErrors
    ? (evidence.length > 0 ? 'partial' : 'error')
    : collected > 0
      ? 'collected'
      : notApplicable > 0
        ? 'not_applicable'
        : 'unavailable';
  return {
    status,
    reason: hasErrors ? errors.join('; ') : reason,
    coverage: {
      complete: !hasErrors && !pagination && !truncated,
      truncated: hasErrors || pagination || truncated,
      items_collected: evidence.length,
      ...(pagination ? { pagination_limit_hit: true } : {}),
    },
    retryable: hasErrors,
    evidence,
  };
}

// Typed facts for ordinary workflow observations that are already exact-head
// filtered by the shared source snapshot.
export function workflowEvidence(query, reader, run, producer) {
  const repo = query.repository;
  const targetSha = query.target_sha.toLowerCase();
  const runSha = String(run?.head_sha ?? '').toLowerCase();
  if (!FULL_SHA_PATTERN.test(runSha) || runSha !== targetSha) return null;
  const attempt = run.run_attempt;
  if (!Number.isSafeInteger(attempt) || attempt < 1) return null;
  if (!Number.isSafeInteger(run.id) || run.id < 1) return null;
  const workflowPath = String(run.path ?? '').replace(/@refs\/[^\s]+$/, '');
  if (!workflowPath) return null;
  // Missing event/name/status/conclusion identity is unavailable, never an
  // "unknown" authoritative fact. GitHub's run listing supplies all of them.
  const event = String(run.event ?? '');
  const workflowName = String(run.name ?? '');
  if (!event || !workflowName) return null;
  if (!['queued', 'in_progress', 'completed'].includes(run.status)) return null;
  const conclusion = run.status === 'completed' ? (run.conclusion ?? null) : null;
  if (!EXECUTION_CONCLUSIONS.includes(conclusion)) return null;
  const observedAt = (reader.now?.() ?? new Date()).toISOString();
  const status = run.status;
  return buildEvidence({
    kind: 'workflow.execution',
    subject: {
      repository: repo,
      sha: targetSha,
      kind: 'workflow_run',
      id: String(run.id) + ':' + String(attempt),
    },
    producer,
    source: {
      kind: 'github.workflow_run',
      locator: {
        repository: repo,
        workflow_path: workflowPath,
        event,
        head_sha: targetSha,
        run_id: run.id,
        run_attempt: attempt,
      },
    },
    relation: { kind: 'exact_target', target_sha: targetSha },
    observed_at: observedAt,
    authoritative: true,
    query,
    payload: {
      workflow_name: workflowName,
      workflow_path: workflowPath,
      event,
      head_sha: targetSha,
      run_id: run.id,
      run_attempt: attempt,
      status,
      conclusion,
    },
  });
}
