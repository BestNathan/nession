// Canonical Unified Evidence Infrastructure contract (#4859).
// Versioned, snake_case, machine-validated envelopes for read-only facts.
// Evidence is a fact, never an SC verdict; schema validation alone is not
// source authentication.

import crypto from 'node:crypto';

export const EVIDENCE_SCHEMA_VERSION = 1;
export const MAX_EVIDENCE_PAYLOAD_BYTES = 262144;
export const MAX_EVIDENCE_ITEMS = 256;
export const MAX_REASON_LENGTH = 512;

export const REPOSITORY_PATTERN = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/;
export const FULL_SHA_PATTERN = /^[a-f0-9]{40}$/i;
export const ISO_TIMESTAMP_PATTERN = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,6})?Z$/;
export const PROVIDER_ID_PATTERN = /^[a-z0-9][a-z0-9._-]{1,63}$/;

export const EVIDENCE_STAGES = Object.freeze(['pr', 'staging', 'post-merge']);

export const PROVIDER_STATUSES = Object.freeze([
  'collected',
  'not_applicable',
  'unavailable',
  'error',
  'partial',
]);

export const EXECUTION_LIFECYCLE_STATUSES = Object.freeze([
  'queued',
  'in_progress',
  'completed',
]);

export const EXECUTION_CONCLUSIONS = Object.freeze([
  'success',
  'failure',
  'skipped',
  'cancelled',
  'timed_out',
  'action_required',
  'neutral',
  'stale',
  'startup_failure',
  null,
]);

export const RELATION_KINDS = Object.freeze([
  'exact_target',
  'associated_pr_head',
  'authenticated_lineage',
  'authenticated_replay',
]);

export const SUBJECT_KINDS = Object.freeze([
  'commit',
  'pull_request',
  'workflow_run',
  'workflow_job',
  'deployment',
  'case',
  'e2e_run',
  'store_record',
  'source_tree',
]);

const FORBIDDEN_SECRET_KEY_PATTERN = /(?:^|_)(?:token|secret|password|api_key|auth_token|private_key|authorization|cookie)(?:$|_)/i;

function isPlainObject(value) {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

function isPositiveInteger(value) {
  return Number.isSafeInteger(value) && value > 0;
}

function isNonNegativeInteger(value) {
  return Number.isSafeInteger(value) && value >= 0;
}

function isNonEmptyString(value, maxLen = 512) {
  return typeof value === 'string' && value.trim().length > 0 && value.length <= maxLen;
}

function normalizeSha(sha) {
  return String(sha ?? '').trim().toLowerCase();
}

export function canonicalJson(value) {
  if (value === null || typeof value !== 'object') {
    return JSON.stringify(value);
  }
  if (Array.isArray(value)) {
    return '[' + value.map((item) => canonicalJson(item === undefined ? null : item)).join(',') + ']';
  }
  const keys = Object.keys(value)
    .filter((key) => value[key] !== undefined)
    .sort();
  return '{' + keys.map((key) => JSON.stringify(key) + ':' + canonicalJson(value[key])).join(',') + '}';
}

export function containsForbiddenSecretKey(value, path = '') {
  if (!value || typeof value !== 'object') return null;
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i += 1) {
      const hit = containsForbiddenSecretKey(value[i], path + '[' + i + ']');
      if (hit) return hit;
    }
    return null;
  }
  for (const key of Object.keys(value)) {
    const next = path ? path + '.' + key : key;
    if (FORBIDDEN_SECRET_KEY_PATTERN.test(key)) return next;
    const hit = containsForbiddenSecretKey(value[key], next);
    if (hit) return hit;
  }
  return null;
}

// Deterministic evidence_id derived from canonical identity + semantic payload.
// Explicitly excludes observed_at so repeated identical readbacks deduplicate,
// while newer attempts or changed observations remain distinct.
export function computeEvidenceId({
  schema_version = EVIDENCE_SCHEMA_VERSION,
  kind,
  subject,
  producer,
  source,
  relation,
  payload,
  authoritative = true,
}) {
  const canonical = canonicalJson({
    schema_version,
    kind,
    subject,
    producer,
    source,
    relation,
    payload,
    authoritative: Boolean(authoritative),
  });
  return 'ev1:' + crypto.createHash('sha256').update(canonical).digest('hex');
}

export function computeCollectionDigest(collection) {
  const canonical = canonicalJson({
    schema_version: collection.schema_version,
    query: collection.query,
    evidence_ids: (collection.evidence ?? []).map((item) => item.evidence_id),
    providers: (collection.providers ?? []).map((provider) => ({
      provider_id: provider.provider_id,
      status: provider.status,
      evidence_count: provider.evidence_count,
    })),
  });
  return crypto.createHash('sha256').update(canonical).digest('hex');
}

// Source identity validators per registered source.kind.
export const SOURCE_KIND_VALIDATORS = Object.freeze({
  'github.workflow_run': (locator, errors) => {
    if (!REPOSITORY_PATTERN.test(String(locator.repository ?? ''))) {
      errors.push('source.locator.repository must be owner/repo');
    }
    if (!isNonEmptyString(locator.workflow_path, 256)) {
      errors.push('source.locator.workflow_path is required');
    }
    if (!isNonEmptyString(locator.event, 64)) {
      errors.push('source.locator.event is required');
    }
    if (!FULL_SHA_PATTERN.test(String(locator.head_sha ?? ''))) {
      errors.push('source.locator.head_sha must be a 40-char hex SHA');
    }
    if (!isPositiveInteger(locator.run_id)) {
      errors.push('source.locator.run_id must be a positive integer');
    }
    if (!isPositiveInteger(locator.run_attempt)) {
      errors.push('source.locator.run_attempt must be a positive integer');
    }
  },
  'github.workflow_job': (locator, errors) => {
    SOURCE_KIND_VALIDATORS['github.workflow_run'](locator, errors);
    if (!isPositiveInteger(locator.job_id)) {
      errors.push('source.locator.job_id must be a positive integer');
    }
    if (!isNonEmptyString(locator.job_name, 256)) {
      errors.push('source.locator.job_name is required');
    }
  },
  'github.workflow_step': (locator, errors) => {
    SOURCE_KIND_VALIDATORS['github.workflow_job'](locator, errors);
    if (!isNonEmptyString(locator.step_name, 256)) {
      errors.push('source.locator.step_name is required');
    }
  },
  'github.case_receipt': (locator, errors) => {
    if (!REPOSITORY_PATTERN.test(String(locator.repository ?? ''))) {
      errors.push('source.locator.repository must be owner/repo');
    }
    if (!isNonEmptyString(locator.receipt_kind, 128)) {
      errors.push('source.locator.receipt_kind is required');
    }
    if (locator.head_sha !== undefined && !FULL_SHA_PATTERN.test(String(locator.head_sha))) {
      errors.push('source.locator.head_sha must be a 40-char hex SHA');
    }
    if (locator.run_id !== undefined && !isPositiveInteger(locator.run_id)) {
      errors.push('source.locator.run_id must be a positive integer');
    }
    if (locator.run_attempt !== undefined && !isPositiveInteger(locator.run_attempt)) {
      errors.push('source.locator.run_attempt must be a positive integer');
    }
  },
  'github.e2e_receipt': (locator, errors) => {
    SOURCE_KIND_VALIDATORS['github.case_receipt'](locator, errors);
  },
  'github.deployment_attestation': (locator, errors) => {
    if (!REPOSITORY_PATTERN.test(String(locator.repository ?? ''))) {
      errors.push('source.locator.repository must be owner/repo');
    }
    if (!isNonEmptyString(locator.environment, 128)) {
      errors.push('source.locator.environment is required');
    }
    if (locator.head_sha !== undefined && !FULL_SHA_PATTERN.test(String(locator.head_sha))) {
      errors.push('source.locator.head_sha must be a 40-char hex SHA');
    }
    if (locator.run_id !== undefined && !isPositiveInteger(locator.run_id)) {
      errors.push('source.locator.run_id must be a positive integer');
    }
    if (locator.run_attempt !== undefined && !isPositiveInteger(locator.run_attempt)) {
      errors.push('source.locator.run_attempt must be a positive integer');
    }
  },
  'git.object': (locator, errors) => {
    if (!REPOSITORY_PATTERN.test(String(locator.repository ?? ''))) {
      errors.push('source.locator.repository must be owner/repo');
    }
    if (!FULL_SHA_PATTERN.test(String(locator.sha ?? ''))) {
      errors.push('source.locator.sha must be a 40-char hex SHA');
    }
  },
  'github.source_manifest': (locator, errors) => {
    if (!REPOSITORY_PATTERN.test(String(locator.repository ?? ''))) {
      errors.push('source.locator.repository must be owner/repo');
    }
    if (!isNonEmptyString(locator.ref, 256)) {
      errors.push('source.locator.ref is required');
    }
    if (!FULL_SHA_PATTERN.test(String(locator.commit_sha ?? ''))) {
      errors.push('source.locator.commit_sha must be a 40-char hex SHA');
    }
  },
  'github.api': (locator, errors) => {
    if (!REPOSITORY_PATTERN.test(String(locator.repository ?? ''))) {
      errors.push('source.locator.repository must be owner/repo');
    }
    if (!isNonEmptyString(locator.endpoint, 512)) {
      errors.push('source.locator.endpoint is required');
    }
  },
  'git.agent_store': (locator, errors) => {
    if (!REPOSITORY_PATTERN.test(String(locator.repository ?? ''))) {
      errors.push('source.locator.repository must be owner/repo');
    }
    if (!isNonEmptyString(locator.branch, 128)) {
      errors.push('source.locator.branch is required');
    }
    if (locator.revision !== undefined && !FULL_SHA_PATTERN.test(String(locator.revision))) {
      errors.push('source.locator.revision must be a 40-char hex SHA');
    }
  },
  'github.artifact': (locator, errors) => {
    if (!REPOSITORY_PATTERN.test(String(locator.repository ?? ''))) {
      errors.push('source.locator.repository must be owner/repo');
    }
    if (!isPositiveInteger(locator.run_id)) {
      errors.push('source.locator.run_id must be a positive integer');
    }
    if (!isPositiveInteger(locator.run_attempt)) {
      errors.push('source.locator.run_attempt must be a positive integer');
    }
    if (!isNonEmptyString(locator.artifact_name, 256)) {
      errors.push('source.locator.artifact_name is required');
    }
  },
});

function validateExecutionLifecycle(payload, errors) {
  if (!EXECUTION_LIFECYCLE_STATUSES.includes(payload.status)) {
    errors.push('payload.status must be queued|in_progress|completed');
  }
  if (!EXECUTION_CONCLUSIONS.includes(payload.conclusion ?? null)) {
    errors.push('payload.conclusion is not a supported execution conclusion');
  }
  if (payload.status !== 'completed' && payload.conclusion !== null && payload.conclusion !== undefined) {
    errors.push('non-completed execution must have null conclusion');
  }
}

// Registered Evidence Kind definitions with allowed source kinds and payload validators.
export const EVIDENCE_KIND_REGISTRY = Object.freeze({
  'workflow.execution': Object.freeze({
    allowed_sources: Object.freeze(['github.workflow_run']),
    validatePayload(payload, errors) {
      if (!isNonEmptyString(payload.workflow_name, 256)) errors.push('payload.workflow_name is required');
      if (!isNonEmptyString(payload.workflow_path, 256)) errors.push('payload.workflow_path is required');
      if (!isNonEmptyString(payload.event, 64)) errors.push('payload.event is required');
      if (!FULL_SHA_PATTERN.test(String(payload.head_sha ?? ''))) errors.push('payload.head_sha must be 40-char hex');
      if (!isPositiveInteger(payload.run_id)) errors.push('payload.run_id must be a positive integer');
      if (!isPositiveInteger(payload.run_attempt)) errors.push('payload.run_attempt must be a positive integer');
      validateExecutionLifecycle(payload, errors);
    },
  }),
  'job.execution': Object.freeze({
    allowed_sources: Object.freeze(['github.workflow_job']),
    validatePayload(payload, errors) {
      if (!isNonEmptyString(payload.workflow_path, 256)) errors.push('payload.workflow_path is required');
      if (!isNonEmptyString(payload.job_name, 256)) errors.push('payload.job_name is required');
      if (!FULL_SHA_PATTERN.test(String(payload.head_sha ?? ''))) errors.push('payload.head_sha must be 40-char hex');
      if (!isPositiveInteger(payload.run_id)) errors.push('payload.run_id must be a positive integer');
      if (!isPositiveInteger(payload.run_attempt)) errors.push('payload.run_attempt must be a positive integer');
      if (!isPositiveInteger(payload.job_id)) errors.push('payload.job_id must be a positive integer');
      validateExecutionLifecycle(payload, errors);
      if (payload.steps !== undefined) {
        if (!Array.isArray(payload.steps)) {
          errors.push('payload.steps must be an array when present');
        } else {
          for (const step of payload.steps) {
            if (!isPlainObject(step) || !isNonEmptyString(step.name, 256) ||
                !EXECUTION_LIFECYCLE_STATUSES.includes(step.status) ||
                !EXECUTION_CONCLUSIONS.includes(step.conclusion ?? null)) {
              errors.push('payload.steps contains an invalid step entry');
              break;
            }
          }
        }
      }
    },
  }),
  'gate.execution': Object.freeze({
    allowed_sources: Object.freeze(['github.workflow_step']),
    validatePayload(payload, errors) {
      if (!isNonEmptyString(payload.gate_id, 128)) errors.push('payload.gate_id is required');
      if (!FULL_SHA_PATTERN.test(String(payload.head_sha ?? ''))) errors.push('payload.head_sha must be 40-char hex');
      if (!isPositiveInteger(payload.run_id)) errors.push('payload.run_id must be a positive integer');
      if (!isPositiveInteger(payload.run_attempt)) errors.push('payload.run_attempt must be a positive integer');
      if (!isPositiveInteger(payload.job_id)) errors.push('payload.job_id must be a positive integer');
      if (!isNonEmptyString(payload.step_name, 256)) errors.push('payload.step_name is required');
      if (payload.attested !== true) {
        errors.push('gate.execution requires independently attested execution (payload.attested === true)');
      }
      validateExecutionLifecycle(payload, errors);
    },
  }),
  'case.result': Object.freeze({
    allowed_sources: Object.freeze(['github.case_receipt', 'git.agent_store']),
    validatePayload(payload, errors) {
      if (!isNonEmptyString(payload.receipt_kind, 128)) errors.push('payload.receipt_kind is required');
      if (!isNonEmptyString(payload.status, 64)) errors.push('payload.status is required');
      if (payload.case_id !== undefined && !isNonEmptyString(payload.case_id, 128)) {
        errors.push('payload.case_id must be a non-empty string');
      }
      if (payload.source_sha !== undefined && !FULL_SHA_PATTERN.test(String(payload.source_sha))) {
        errors.push('payload.source_sha must be a 40-char hex SHA');
      }
    },
  }),
  'e2e.result': Object.freeze({
    allowed_sources: Object.freeze(['github.e2e_receipt', 'github.workflow_run', 'git.agent_store']),
    validatePayload(payload, errors) {
      if (!isNonEmptyString(payload.mode, 64)) errors.push('payload.mode is required');
      if (!isNonEmptyString(payload.status, 64)) errors.push('payload.status is required');
      if (payload.head_sha !== undefined && !FULL_SHA_PATTERN.test(String(payload.head_sha))) {
        errors.push('payload.head_sha must be a 40-char hex SHA');
      }
    },
  }),
  'deployment.attestation': Object.freeze({
    allowed_sources: Object.freeze(['github.deployment_attestation', 'github.workflow_run']),
    validatePayload(payload, errors) {
      if (!isNonEmptyString(payload.environment, 128)) errors.push('payload.environment is required');
      if (!isNonEmptyString(payload.revision, 256)) errors.push('payload.revision is required');
      if (!isNonEmptyString(payload.rollout_status, 64)) errors.push('payload.rollout_status is required');
      if (!isNonEmptyString(payload.status, 64)) errors.push('payload.status is required');
    },
  }),
  'source.observation': Object.freeze({
    allowed_sources: Object.freeze(['git.object', 'github.source_manifest', 'github.api']),
    validatePayload(payload, errors) {
      if (!isNonEmptyString(payload.observation_type, 128)) errors.push('payload.observation_type is required');
      if (!isNonEmptyString(payload.status, 64)) errors.push('payload.status is required');
    },
  }),
  'agent_store.observation': Object.freeze({
    allowed_sources: Object.freeze(['git.agent_store', 'github.artifact', 'github.api']),
    validatePayload(payload, errors) {
      if (!isNonEmptyString(payload.store, 128)) errors.push('payload.store is required');
      if (!isNonEmptyString(payload.observation_type, 128)) errors.push('payload.observation_type is required');
      if (!isNonEmptyString(payload.status, 64)) errors.push('payload.status is required');
    },
  }),
});

export function validateEvidenceQuery(query) {
  const errors = [];
  if (!isPlainObject(query)) {
    return { ok: false, errors: ['query must be a plain object'] };
  }
  if (!REPOSITORY_PATTERN.test(String(query.repository ?? ''))) {
    errors.push('query.repository must be owner/repo');
  }
  if (!FULL_SHA_PATTERN.test(String(query.target_sha ?? ''))) {
    errors.push('query.target_sha must be a 40-char hex SHA');
  }
  if (!EVIDENCE_STAGES.includes(query.stage)) {
    errors.push('query.stage must be one of: ' + EVIDENCE_STAGES.join(', '));
  }
  if (query.issue_number !== undefined && query.issue_number !== null && !isPositiveInteger(query.issue_number)) {
    errors.push('query.issue_number must be a positive integer when present');
  }
  if (query.pr_number !== undefined && query.pr_number !== null && !isPositiveInteger(query.pr_number)) {
    errors.push('query.pr_number must be a positive integer when present');
  }
  if (query.environment !== undefined && query.environment !== null && !isNonEmptyString(query.environment, 128)) {
    errors.push('query.environment must be a non-empty string when present');
  }
  return { ok: errors.length === 0, errors };
}

export function validateEvidence(item, query = null) {
  const errors = [];
  if (!isPlainObject(item)) {
    return { ok: false, errors: ['evidence item must be a plain object'] };
  }
  if (item.schema_version !== EVIDENCE_SCHEMA_VERSION) {
    errors.push('evidence.schema_version must be ' + EVIDENCE_SCHEMA_VERSION);
  }
  const kindSpec = Object.prototype.hasOwnProperty.call(EVIDENCE_KIND_REGISTRY, item.kind)
    ? EVIDENCE_KIND_REGISTRY[item.kind]
    : null;
  if (!kindSpec) {
    errors.push('unsupported evidence.kind: ' + String(item.kind));
  }
  if (!isPlainObject(item.subject)) {
    errors.push('evidence.subject must be an object');
  } else {
    if (!REPOSITORY_PATTERN.test(String(item.subject.repository ?? ''))) {
      errors.push('evidence.subject.repository must be owner/repo');
    }
    if (!FULL_SHA_PATTERN.test(String(item.subject.sha ?? ''))) {
      errors.push('evidence.subject.sha must be a 40-char hex SHA');
    }
    if (!SUBJECT_KINDS.includes(item.subject.kind)) {
      errors.push('evidence.subject.kind is not a registered subject kind');
    }
    if (item.subject.id !== undefined && !isNonEmptyString(String(item.subject.id), 256)) {
      errors.push('evidence.subject.id must be a non-empty string when present');
    }
    if (item.subject.environment !== undefined && !isNonEmptyString(item.subject.environment, 128)) {
      errors.push('evidence.subject.environment must be a non-empty string when present');
    }
  }
  if (!isNonEmptyString(item.producer, 256)) {
    errors.push('evidence.producer must be a non-empty string');
  }
  if (!isPlainObject(item.source)) {
    errors.push('evidence.source must be an object');
  } else {
    const sourceValidator = Object.prototype.hasOwnProperty.call(SOURCE_KIND_VALIDATORS, item.source.kind)
      ? SOURCE_KIND_VALIDATORS[item.source.kind]
      : null;
    if (!sourceValidator) {
      errors.push('unsupported evidence.source.kind: ' + String(item.source.kind));
    } else if (!isPlainObject(item.source.locator)) {
      errors.push('evidence.source.locator must be an object');
    } else {
      if (kindSpec && !kindSpec.allowed_sources.includes(item.source.kind)) {
        errors.push('source.kind ' + item.source.kind + ' is not allowed for ' + item.kind);
      }
      sourceValidator(item.source.locator, errors);
      // Cross-check source locator vs subject identity when both carry repository/SHA.
      if (isPlainObject(item.subject)) {
        if (item.source.locator.repository && item.source.locator.repository !== item.subject.repository) {
          errors.push('source.locator.repository must match subject.repository');
        }
        const locatorSha = item.source.locator.head_sha ?? item.source.locator.sha ?? item.source.locator.commit_sha;
        if (locatorSha && normalizeSha(locatorSha) !== normalizeSha(item.subject.sha)) {
          errors.push('source.locator SHA must match subject.sha');
        }
      }
    }
  }
  if (!isPlainObject(item.relation)) {
    errors.push('evidence.relation must be an object');
  } else {
    if (!RELATION_KINDS.includes(item.relation.kind)) {
      errors.push('evidence.relation.kind must be one of: ' + RELATION_KINDS.join(', '));
    }
    if (!FULL_SHA_PATTERN.test(String(item.relation.target_sha ?? ''))) {
      errors.push('evidence.relation.target_sha must be a 40-char hex SHA');
    }
    if (item.relation.kind === 'exact_target') {
      if (isPlainObject(item.subject) &&
          normalizeSha(item.subject.sha) !== normalizeSha(item.relation.target_sha)) {
        errors.push('exact_target relation requires subject.sha === relation.target_sha');
      }
    } else {
      if (item.relation.authenticated !== true) {
        errors.push('non-exact relation requires relation.authenticated === true');
      }
      if (!isNonEmptyString(item.relation.proof, 512)) {
        errors.push('non-exact relation requires non-empty relation.proof');
      }
    }
  }
  if (!ISO_TIMESTAMP_PATTERN.test(String(item.observed_at ?? ''))) {
    errors.push('evidence.observed_at must be an ISO-8601 UTC timestamp');
  }
  if (typeof item.authoritative !== 'boolean') {
    errors.push('evidence.authoritative must be a boolean');
  }
  if (item.establishes_sc_verdict !== false) {
    errors.push('evidence.establishes_sc_verdict must be false (evidence is a fact, not an SC verdict)');
  }
  if (!isPlainObject(item.payload)) {
    errors.push('evidence.payload must be an object');
  } else {
    const payloadBytes = Buffer.byteLength(JSON.stringify(item.payload), 'utf8');
    if (payloadBytes > MAX_EVIDENCE_PAYLOAD_BYTES) {
      errors.push('evidence.payload exceeds size limit (' + payloadBytes + ' > ' + MAX_EVIDENCE_PAYLOAD_BYTES + ')');
    }
    const secretKey = containsForbiddenSecretKey(item.payload, 'payload');
    if (secretKey) {
      errors.push('evidence.payload contains forbidden secret-like key: ' + secretKey);
    }
    if (kindSpec) {
      kindSpec.validatePayload(item.payload, errors);
      // Cross-check execution payload head_sha/run_id/attempt/job_id against source locator.
      if (item.source?.locator) {
        const loc = item.source.locator;
        if (payloadHas(item.payload, 'head_sha') && loc.head_sha &&
            normalizeSha(item.payload.head_sha) !== normalizeSha(loc.head_sha)) {
          errors.push('payload.head_sha must match source.locator.head_sha');
        }
        if (payloadHas(item.payload, 'run_id') && loc.run_id !== undefined &&
            item.payload.run_id !== loc.run_id) {
          errors.push('payload.run_id must match source.locator.run_id');
        }
        if (payloadHas(item.payload, 'run_attempt') && loc.run_attempt !== undefined &&
            item.payload.run_attempt !== loc.run_attempt) {
          errors.push('payload.run_attempt must match source.locator.run_attempt');
        }
        if (payloadHas(item.payload, 'job_id') && loc.job_id !== undefined &&
            item.payload.job_id !== loc.job_id) {
          errors.push('payload.job_id must match source.locator.job_id');
        }
      }
    }
  }
  // Bind to query when supplied: repository and relation target_sha must match.
  if (query) {
    if (isPlainObject(item.subject) && item.subject.repository !== query.repository) {
      errors.push('evidence.subject.repository does not match query.repository');
    }
    if (isPlainObject(item.relation) &&
        normalizeSha(item.relation.target_sha) !== normalizeSha(query.target_sha)) {
      errors.push('evidence.relation.target_sha does not match query.target_sha');
    }
    if (item.relation?.kind === 'exact_target' &&
        isPlainObject(item.subject) &&
        normalizeSha(item.subject.sha) !== normalizeSha(query.target_sha)) {
      errors.push('exact_target evidence subject.sha must equal query.target_sha');
    }
  }
  if (errors.length === 0) {
    const expectedId = computeEvidenceId(item);
    if (item.evidence_id !== expectedId) {
      errors.push('evidence.evidence_id does not match canonical deterministic digest');
    }
  }
  return { ok: errors.length === 0, errors };
}

function payloadHas(payload, key) {
  return isPlainObject(payload) && payload[key] !== undefined && payload[key] !== null;
}

export function buildEvidence({
  kind,
  subject,
  producer,
  source,
  relation,
  payload,
  observed_at = new Date().toISOString(),
  authoritative = true,
  query = null,
}) {
  const item = {
    schema_version: EVIDENCE_SCHEMA_VERSION,
    evidence_id: '',
    kind,
    subject,
    producer,
    source,
    relation,
    observed_at,
    authoritative: Boolean(authoritative),
    establishes_sc_verdict: false,
    payload,
  };
  item.evidence_id = computeEvidenceId(item);
  const check = validateEvidence(item, query);
  if (!check.ok) {
    throw new Error('invalid evidence envelope: ' + check.errors.join('; '));
  }
  return item;
}

export function validateProviderObservation(obs) {
  const errors = [];
  if (!isPlainObject(obs)) {
    return { ok: false, errors: ['provider observation must be an object'] };
  }
  if (!PROVIDER_ID_PATTERN.test(String(obs.provider_id ?? ''))) {
    errors.push('provider_id must match ' + PROVIDER_ID_PATTERN);
  }
  if (!PROVIDER_STATUSES.includes(obs.status)) {
    errors.push('provider status must be one of: ' + PROVIDER_STATUSES.join(', '));
  }
  if (obs.reason !== null && obs.reason !== undefined &&
      (typeof obs.reason !== 'string' || obs.reason.length > MAX_REASON_LENGTH)) {
    errors.push('provider reason must be null or bounded string');
  }
  if (!isPlainObject(obs.coverage)) {
    errors.push('provider coverage must be an object');
  } else {
    if (typeof obs.coverage.complete !== 'boolean') errors.push('coverage.complete must be boolean');
    if (typeof obs.coverage.truncated !== 'boolean') errors.push('coverage.truncated must be boolean');
    if (!isNonNegativeInteger(obs.coverage.items_collected)) errors.push('coverage.items_collected must be non-negative int');
  }
  if (!isNonNegativeInteger(obs.elapsed_ms)) {
    errors.push('provider elapsed_ms must be a non-negative integer');
  }
  if (typeof obs.retryable !== 'boolean') {
    errors.push('provider retryable must be boolean');
  }
  if (!isNonNegativeInteger(obs.evidence_count)) {
    errors.push('provider evidence_count must be a non-negative integer');
  }
  return { ok: errors.length === 0, errors };
}

export function detectContradictions(evidenceList) {
  const groups = new Map();
  for (const item of evidenceList) {
    if (!['workflow.execution', 'job.execution', 'gate.execution'].includes(item.kind)) continue;
    const loc = item.source?.locator ?? {};
    const key = canonicalJson({
      kind: item.kind,
      producer: item.producer,
      subject_sha: normalizeSha(item.subject?.sha),
      run_id: loc.run_id ?? null,
      run_attempt: loc.run_attempt ?? null,
      job_id: loc.job_id ?? null,
      step_name: loc.step_name ?? null,
    });
    const list = groups.get(key) ?? [];
    list.push(item);
    groups.set(key, list);
  }
  const contradictions = [];
  for (const list of groups.values()) {
    if (list.length < 2) continue;
    const outcomes = new Set(list.map((item) =>
      String(item.payload?.status) + '/' + String(item.payload?.conclusion ?? 'null')));
    if (outcomes.size > 1) {
      contradictions.push({
        kind: list[0].kind,
        producer: list[0].producer,
        subject_sha: list[0].subject.sha,
        evidence_ids: list.map((item) => item.evidence_id).sort(),
        outcomes: [...outcomes].sort(),
      });
    }
  }
  return contradictions;
}

export function validateEvidenceCollection(collection) {
  const errors = [];
  if (!isPlainObject(collection)) {
    return { ok: false, errors: ['collection must be a plain object'] };
  }
  if (collection.schema_version !== EVIDENCE_SCHEMA_VERSION) {
    errors.push('collection.schema_version must be ' + EVIDENCE_SCHEMA_VERSION);
  }
  const queryCheck = validateEvidenceQuery(collection.query);
  if (!queryCheck.ok) {
    errors.push(...queryCheck.errors);
  }
  if (!Array.isArray(collection.evidence)) {
    errors.push('collection.evidence must be an array');
  } else {
    if (collection.evidence.length > MAX_EVIDENCE_ITEMS) {
      errors.push('collection.evidence exceeds MAX_EVIDENCE_ITEMS');
    }
    const seenIds = new Set();
    for (let i = 0; i < collection.evidence.length; i += 1) {
      const item = collection.evidence[i];
      const check = validateEvidence(item, queryCheck.ok ? collection.query : null);
      if (!check.ok) {
        errors.push('evidence[' + i + ']: ' + check.errors.join('; '));
      } else if (seenIds.has(item.evidence_id)) {
        errors.push('duplicate evidence_id in collection: ' + item.evidence_id);
      } else {
        seenIds.add(item.evidence_id);
      }
    }
  }
  if (!Array.isArray(collection.providers)) {
    errors.push('collection.providers must be an array');
  } else {
    const seenProviders = new Set();
    for (let i = 0; i < collection.providers.length; i += 1) {
      const obs = collection.providers[i];
      const check = validateProviderObservation(obs);
      if (!check.ok) {
        errors.push('providers[' + i + ']: ' + check.errors.join('; '));
      } else if (seenProviders.has(obs.provider_id)) {
        errors.push('duplicate provider_id in collection: ' + obs.provider_id);
      } else {
        seenProviders.add(obs.provider_id);
      }
    }
  }
  return { ok: errors.length === 0, errors };
}
