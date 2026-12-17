// Positive Agent verdicts under an independent proof policy require the
// complete registered bundle. Source binding codecs authenticate observations;
// model citations and ordinary Quality receipts cannot satisfy these entries.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { buildEvidence, canonicalJson, validateEvidence, FULL_SHA_PATTERN } from './contract.mjs';

const POLICIES = new Map([
  [5383, {
    repository: 'BestNathan/nession',
    contract: '9051ee11247eff5bf75f95b2d5a2ed02aa8dd80d5be6d59d15e85ee5f34352bf',
    // These protected PRs implement the Issue. Their Refs-only PR text
    // cannot establish closure on its own, so pin both GitHub identities.
    implementation_prs: [
      {number: 5417, head: '613f29753c59332e4fbf27c7a9760b15a20437c1',
        merge: 'e938434b823f1db79c1eea421273566e1c655dcc'},
      {number: 5427, head: '508310a56bab646903b13c66bc1a2dd15bf2ec04',
        merge: '4b94051ef4beeaa28b9730072fcc31ff8fcf45bd'},
      {number: 5446, head: 'a01c9a21fcedc85b9cf80c65366c1584e5b53520',
        merge: 'ec1b6335e75537ad950d31fcfc158c24ca33587f'},
      {number: 5452, head: '35815f1133f24cab99df236e5c0b75c52feec23b',
        merge: 'abe21295bc95452647d971e0b61e23d8bdfd0201'},
    ],
    criteria: {
      'SC-01': { stage: 'post-merge', bindings: ['merge-admission-readback-5383', 'merge-admission-controls-5383'] },
      'SC-03': { stage: 'post-merge', bindings: ['closure-canaries-5383', 'original-pr-recovery-5383'] },
      'SC-04': { stage: 'pr', bindings: ['deployment-demand-planner-5383', 'deployed-descendant-reuse-5383'] },
      'SC-05': { stage: 'pr', bindings: ['deployed-case-rejections-5383', 'deployment-receipt-replay-5383'] },
      'SC-07': { stage: 'post-merge', bindings: ['lifecycle-reconcile-recovery-5383', 'lifecycle-negative-and-history-5383'] },
    },
  }],
]);

export function agentProofPolicy(issue) {
  return POLICIES.get(Number(issue));
}

export function agentProofDigest(result, criterion, collection) {
  const policy = agentProofPolicy(result.issue);
  const requirement = policy?.criteria[criterion];
  const query = collection?.query;
  if (!requirement || !query || result.contract_sha256 !== policy.contract ||
      !FULL_SHA_PATTERN.test(result.target_ref ?? '') ||
      query.repository !== policy.repository || query.issue_number !== result.issue ||
      query.target_sha !== result.target_ref || query.stage !== result.stage ||
      query.stage !== requirement.stage || !Array.isArray(collection.evidence)) return null;

  const evidenceIds = [];
  for (const binding of requirement.bindings) {
    const matches = collection.evidence.filter(fact =>
      fact.kind === 'source.observation' && fact.authoritative === true &&
      fact.producer === 'binding/' + binding &&
      fact.payload?.observation_type === 'typed_source_binding' &&
      fact.payload.binding_id === binding && fact.payload.status === 'verified' &&
      fact.payload.receipt && fact.payload.receipt.truncated !== true &&
      fact.relation?.kind === 'exact_target' && validateEvidence(fact, query).ok);
    if (matches.length !== 1) return null;
    evidenceIds.push(matches[0].evidence_id);
  }
  return createHash('sha256').update(canonicalJson({
    query, contract: policy.contract, criterion, evidenceIds,
  })).digest('hex');
}

export function enforceAgentProofPolicy(result, collection, { projection = false } = {}) {
  const policy = agentProofPolicy(result.issue);
  if (!policy) return result;
  return {
    ...result,
    criteria: result.criteria.map(item => {
      const rule = policy.criteria[item.criterion];
      if (!rule || !['Pass', 'N/A'].includes(item.result)) return item;
      const digest = item.result === 'Pass' && /^agent(?:-|$)/.test(result.source)
        ? agentProofDigest(result, item.criterion, collection) : null;
      const claimed = item.evidence.filter(entry => entry.type === 'verified-proof');
      if (digest && (!projection || (claimed.length === 1 && claimed[0].value === digest))) {
        return { ...item, evidence: [{ type: 'verified-proof', value: digest }],
          summary: 'Verified required source bindings: ' + rule.bindings.join(', ') };
      }
      return { ...item, result: 'Pending', evidence: [],
        summary: 'Awaiting complete independent proof: ' + rule.bindings.join(', ') };
    }),
  };
}

export function selfTestIndependentAgentProof() {
  const issue = 5383;
  const policy = agentProofPolicy(issue);
  const target = '1'.repeat(40);
  const query = {repository: policy.repository, stage: 'pr', target_sha: target, issue_number: issue};
  const checks = ['SC-04', 'SC-05'];
  const verdict = {
    issue, stage: query.stage, target_ref: target, contract_sha256: policy.contract,
    source: 'agent-qwen',
    criteria: checks.map(criterion => ({criterion, result: 'Pass',
      summary: 'claimed complete', evidence: [{type: 'workflow', value: 'green Quality'}]})),
  };
  const facts = policy.criteria['SC-04'].bindings.map(binding => buildEvidence({
    kind: 'source.observation', subject: {repository: query.repository, sha: target, kind: 'commit'},
    producer: 'binding/' + binding,
    source: {kind: 'github.api', locator: {repository: query.repository, endpoint: '/repos/BestNathan/nession/issues/5383'}},
    relation: {kind: 'exact_target', target_sha: target}, query,
    payload: {observation_type: 'typed_source_binding', binding_id: binding,
      status: 'verified', receipt: {run_id: 100, run_attempt: 1}},
  }));
  const collection = {query, evidence: facts};
  const outcomes = result => result.criteria.map(item => item.result);
  const normalize = (input, readback) => outcomes(enforceAgentProofPolicy(input, readback));
  const project = (input, readback) =>
    outcomes(enforceAgentProofPolicy(input, readback, {projection: true}));

  assert.deepEqual(normalize(verdict, {query, evidence: facts.slice(0, 1)}), ['Pending', 'Pending']);
  assert.deepEqual(normalize(verdict, collection), ['Pass', 'Pending']);
  assert.deepEqual(project(verdict, collection), ['Pending', 'Pending']);
  const frozen = enforceAgentProofPolicy(verdict, collection);
  assert.deepEqual(project(frozen, collection), ['Pass', 'Pending']);
  assert.deepEqual(project(frozen, {query, evidence: []}), ['Pending', 'Pending']);
  const newAttempt = buildEvidence({
    ...facts[0], query,
    payload: {...facts[0].payload, receipt: {...facts[0].payload.receipt, run_attempt: 2}},
  });
  const changedReceipt = {query, evidence: [newAttempt, facts[1]]};
  assert.deepEqual(normalize(verdict, changedReceipt), ['Pass', 'Pending']);
  assert.deepEqual(project(frozen, changedReceipt), ['Pending', 'Pending']);
  const duplicateFact = {query, evidence: [...facts, facts[0]]};
  assert.deepEqual(normalize(verdict, duplicateFact), ['Pending', 'Pending']);
  const wrongRef = {...verdict, target_ref: '2'.repeat(40)};
  assert.deepEqual(normalize(wrongRef, collection), ['Pending', 'Pending']);
  const staleContract = {...verdict, contract_sha256: '2'.repeat(64)};
  assert.deepEqual(normalize(staleContract, collection), ['Pending', 'Pending']);
  const wrongStage = {...verdict, stage: 'post-merge'};
  assert.deepEqual(normalize(wrongStage, collection), ['Pending', 'Pending']);
  const guessedNa = {...verdict, criteria: verdict.criteria.map(item => ({...item, result: 'N/A'}))};
  assert.deepEqual(normalize(guessedNa, collection), ['Pending', 'Pending']);
  assert.deepEqual(normalize({...verdict, issue: 123}, null), ['Pass', 'Pass']);
}
