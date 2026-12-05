// #2345: durable singleflight projection for authenticated E2E failures.
// The caller must authenticate the source Run/Attempt/artifact before entry.
// This module owns no credentials, GitHub API calls, Agent execution, or Issue writes.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { fingerprint, decideAdmission } from '../../../e2e-failure-admission.mjs';
import { isTrustedMainFullEvent } from '../../../e2e-regression-policy.mjs';

const REPO = 'BestNathan/nession';
const HEX40 = /^[a-f0-9]{40}$/;
const HEX64 = /^[a-f0-9]{64}$/;
const POSITIVE = n => Number.isSafeInteger(n) && n > 0;
const ROOT = 'e2e-failures';
function fail(message) { throw new Error('e2e failure ledger: ' + message); }
function bytes(value) { return Buffer.from(JSON.stringify(value, null, 2) + '\n'); }
function hash(value) { return createHash('sha256').update(Buffer.isBuffer(value) ? value : JSON.stringify(value)).digest('hex'); }
function keyFor(fingerprintValue) {
  if (typeof fingerprintValue !== 'string' || !/^e2e1:[a-f0-9]{64}$/.test(fingerprintValue)) fail('invalid fingerprint');
  return fingerprintValue.slice(5);
}
function checkedDir(root, relative) {
  let current = path.resolve(root);
  const rootStat = fs.lstatSync(current);
  if (!rootStat.isDirectory() || rootStat.isSymbolicLink()) fail('unsafe Store root');
  for (const segment of relative.split('/').filter(Boolean)) {
    if (!/^[a-zA-Z0-9_-]+$/.test(segment) || segment === '.' || segment === '..') fail('unsafe Store path');
    current = path.join(current, segment);
    if (fs.existsSync(current)) {
      const stat = fs.lstatSync(current);
      if (!stat.isDirectory() || stat.isSymbolicLink()) fail('unsafe Store directory');
    } else fs.mkdirSync(current);
  }
  return current;
}
function readJson(root, relative, maxBytes = 256 * 1024) {
  const parent = checkedDir(root, path.posix.dirname(relative));
  const filename = path.join(parent, path.posix.basename(relative));
  if (!fs.existsSync(filename)) return null;
  const stat = fs.lstatSync(filename);
  if (!stat.isFile() || stat.isSymbolicLink() || stat.size > maxBytes) fail('unsafe ledger file');
  try { return JSON.parse(fs.readFileSync(filename, 'utf8')); } catch { fail('corrupt ledger JSON'); }
}
function putOnce(root, relative, value) {
  const parent = checkedDir(root, path.posix.dirname(relative));
  const filename = path.join(parent, path.posix.basename(relative));
  const content = bytes(value);
  if (fs.existsSync(filename)) {
    const stat = fs.lstatSync(filename);
    if (!stat.isFile() || stat.isSymbolicLink() || !fs.readFileSync(filename).equals(content)) {
      fail('immutable ledger collision');
    }
    return false;
  }
  fs.writeFileSync(filename, content, { flag: 'wx', mode: 0o600 });
  return true;
}
function validateAuthenticatedObservation(o) {
  if (!o || o.authenticated !== true || o.source?.repository !== REPO ||
      o.source?.workflow_path !== '.github/workflows/e2e-full-regression.yml' ||
      !isTrustedMainFullEvent(o.source?.event) || o.source?.branch !== 'main' ||
      o.source?.conclusion !== 'failure' || !Number.isFinite(Date.parse(o.source?.completed_at ?? '')) || !POSITIVE(o.source?.run_id) ||
      !POSITIVE(o.source?.run_attempt) || !HEX40.test(o.source?.target_sha ?? '') ||
      !/^sha256:[a-f0-9]{64}$/.test(o.artifact?.digest ?? '') ||
      !POSITIVE(o.artifact?.id) || !Array.isArray(o.results) || o.results.length > 64) {
    fail('observation lacks independently authenticated exact-run provenance');
  }
  const ids = new Set();
  for (const r of o.results) {
    if (!r || typeof r.test_id !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9_.:/-]{0,159}$/.test(r.test_id) ||
        ids.has(r.test_id) || typeof r.kind !== 'string') fail('invalid/duplicate per-ID observation');
    ids.add(r.test_id);
  }
}
function paths(digest, run, attempt) {
  return {
    root: ROOT + '/' + digest,
    head: ROOT + '/' + digest + '/head.json',
    state: version => ROOT + '/' + digest + '/states/' + String(version).padStart(8, '0') + '.json',
    observation: 'e2e-failure-observations/' + run + '-' + attempt + '-' + digest + '.json',
  };
}
function validateState(s, digest) {
  if (!s || s.schema_version !== 1 || s.kind !== 'e2e_failure_admission_state' ||
      s.fingerprint !== 'e2e1:' + digest || !POSITIVE(s.version) || !POSITIVE(s.epoch) ||
      !['claimed', 'in_flight', 'analyzed', 'issue_linked', 'retryable_failure', 'resolved'].includes(s.status) ||
      typeof s.lease_expires_at !== 'string' || !Number.isFinite(Date.parse(s.lease_expires_at)) ||
      typeof s.analysis_id !== 'string' || !/^[a-zA-Z0-9:_-]{1,160}$/.test(s.analysis_id)) {
    fail('invalid admission state');
  }
  if (s.dispatch_intent && (s.dispatch_intent.id !== s.analysis_id ||
      !['pending', 'dispatching', 'committed', 'reconcile', 'acknowledged'].includes(s.dispatch_intent.status))) {
    fail('invalid durable dispatch intent');
  }
  if (s.dispatch_intent?.attempts !== undefined &&
      (!Number.isSafeInteger(s.dispatch_intent.attempts) || s.dispatch_intent.attempts < 0)) {
    fail('invalid durable dispatch attempt count');
  }
  if (s.incident !== undefined) validateIncident(s.incident,s);
  if (s.selected_replay !== undefined) validateSelectedReplay(s.selected_replay,s);
  if (s.publication_intent !== undefined) {
    const t = s.publication_intent;
    if (!t || t.status !== 'create_pending' || t.analysis_id !== s.analysis_id ||
        !HEX64.test(t.id ?? '') || !HEX64.test(t.draft_digest ?? '') ||
        !HEX40.test(t.current_sha ?? '') || !Number.isFinite(Date.parse(t.at ?? '')) ||
        !['in_flight','analyzed'].includes(s.status) || s.dispatch_intent?.status !== 'committed') {
      fail('invalid durable publication intent');
    }
  }
  if (s.publication_triage !== undefined) {
    const t = s.publication_triage;
    if (!t || t.status !== 'replay_pending' || t.analysis_id !== s.analysis_id ||
        !HEX40.test(t.source_sha ?? '') || !HEX40.test(t.current_sha ?? '') ||
        t.source_sha === t.current_sha || !Number.isFinite(Date.parse(t.at ?? '')) ||
        typeof t.reason !== 'string') fail('invalid publication triage projection');
  }
  if (s.last_decision !== undefined) {
    if (!s.last_decision || typeof s.last_decision !== 'object' || Array.isArray(s.last_decision) ||
        typeof s.last_decision.action !== 'string' || typeof s.last_decision.reason !== 'string' ||
        !Number.isFinite(Date.parse(s.last_decision.at ?? ''))) fail('invalid durable dispatch decision');
  }
  return s;
}
function readCurrent(root, p, digest) {
  const head = readJson(root, p.head, 8192);
  if (!head) return { state: null, version: 0 };
  if (!POSITIVE(head.version) || head.path !== p.state(head.version) || !HEX64.test(head.sha256 ?? '')) {
    fail('invalid ledger CAS head');
  }
  const state = validateState(readJson(root, head.path), digest);
  if (state.version !== head.version || hash(bytes(state)) !== head.sha256) fail('ledger head digest mismatch');
  return { state, version: head.version };
}
function writeState(root, p, previousVersion, state) {
  const current = readCurrent(root, p, keyFor(state.fingerprint));
  if (current.version !== previousVersion || state.version !== previousVersion + 1) fail('stale ledger CAS version');
  putOnce(root, p.state(state.version), state);
  const head = { version: state.version, path: p.state(state.version), sha256: hash(bytes(state)) };
  const parent = checkedDir(root, p.root);
  const tmp = path.join(parent, '.head-' + state.version + '-' + process.pid);
  fs.writeFileSync(tmp, bytes(head), { flag: 'wx', mode: 0o600 });
  fs.renameSync(tmp, path.join(parent, 'head.json'));
}
function appendObservation(root, p, observation, fingerprintValue, outcome, now) {
  const record = {
    schema_version: 1, kind: 'e2e_failure_admission_observation',
    source: observation.source,
    artifact: { id: observation.artifact.id, digest: observation.artifact.digest },
    fingerprint: fingerprintValue ?? null,
    classification: observation.classification,
    observed_at: observation.source.completed_at,
    result_ids: observation.results.map(x => x.test_id),
    acceptance_record_path: observation.source.acceptance_record_path ?? null,
    failure_signatures: observation.results.map(x => ({
      test_id: x.test_id,
      kind: x.kind,
      actionable: x.actionable === true,
      signature: x.actionable === true ? {
        assertion_code: x.assertion_code,
        stable_frame: x.stable_frame,
        affected_invariant: x.affected_invariant,
        environment_specific: x.environment_specific === true,
      } : null,
    })),
    // Only the trusted allowlisted signature fields survive; no assertion text,
    // stack, trace, stdout, title, URL or model-authored text is persisted.
  };
  const pth = p.observation;
  putOnce(root, pth, record);
  return pth;
}

// One invocation records the observation and decides the durable singleflight outcome.
// The remote agent-store CAS publisher must commit this working tree; a CAS conflict
// means re-read latest Store and re-run this function, never blindly dispatch.
export function recordE2EFailureObservation(root, observation, {
  now = new Date().toISOString(), leaseMs = 15 * 60 * 1000,
  linkedIssue = null,
} = {}) {
  validateAuthenticatedObservation(observation);
  if (!Number.isFinite(Date.parse(now)) || !Number.isSafeInteger(leaseMs) ||
      leaseMs < 60_000 || leaseMs > 24 * 60 * 60 * 1000) fail('invalid clock or lease');
  const nowMs = Date.parse(now);
  const actionable = observation.classification === 'product_assertion_failure' ||
    observation.classification === 'actionable_test_timeout' ||
    observation.classification === 'candidate_test_failure';
  const representative = observation.results.find(x => x.actionable === true);
  const fp = actionable && representative ? fingerprint({
    test_id: representative.test_id, kind: representative.kind,
    assertion_code: representative.assertion_code, stable_frame: representative.stable_frame,
    affected_invariant: representative.affected_invariant,
    environment_specific: representative.environment_specific,
    environment_id: representative.environment_id,
  }) : { status: 'INSUFFICIENT_SIGNATURE', reason: 'failure is not classified as actionable product evidence' };
  if (fp.status !== 'FINGERPRINTED') {
    const unknownKey = hash([observation.source.run_id, observation.source.run_attempt, observation.source.target_sha]);
    const p = paths(unknownKey, observation.source.run_id, observation.source.run_attempt);
    const outcome = { action: 'TRIAGE_REQUIRED', reason: fp.reason };
    const observationPath = appendObservation(root, p, observation, null, outcome, nowMs);
    return { status: 'TRIAGE_REQUIRED', fingerprint: null, observation_path: observationPath, dispatch_allowed: false };
  }

  const digest = keyFor(fp.fingerprint);
  const p = paths(digest, observation.source.run_id, observation.source.run_attempt);
  const current = readCurrent(root, p, digest);
  const decision = decideAdmission(current.state, fp, new Date(nowMs).toISOString(), linkedIssue);
  const observationPath = appendObservation(root, p, observation, fp.fingerprint, decision, nowMs);
  let state = current.state;
  if (decision.action === 'RETRY_SAME_TASK') {
    // A later observation of the same fingerprint joins the existing durable
    // retry; it must never rebuild the claim and erase last_failed_run, the
    // dispatch intent or the backoff that fences the next POST. Only the
    // observation projection advances.
    state = {
      ...current.state,
      version: current.version + 1,
      latest_observation: { run_id: observation.source.run_id,
        run_attempt: observation.source.run_attempt,
        target_sha: observation.source.target_sha },
    };
    writeState(root, p, current.version, state);
  } else if (['CLAIM_NEW', 'CLAIM_RECURRENCE', 'LINK_EXISTING_BUG_NO_AGENT'].includes(decision.action)) {
    const epoch = decision.epoch;
    const analysisId = digest + ':' + epoch;
    state = {
      schema_version: 1, kind: 'e2e_failure_admission_state', fingerprint: fp.fingerprint,
      version: current.version + 1, epoch,
      status: decision.action === 'LINK_EXISTING_BUG_NO_AGENT' ? 'issue_linked' : 'claimed',
      analysis_id: analysisId,
      lease_expires_at: new Date(nowMs + leaseMs).toISOString(),
      dispatch_intent: { id: analysisId, status: decision.action === 'LINK_EXISTING_BUG_NO_AGENT' ? 'acknowledged' : 'pending' },
      bug_issue: decision.bug_issue ?? decision.prior_bug_issue ?? null,
      first_source: current.state?.first_source ?? {
        run_id: observation.source.run_id, run_attempt: observation.source.run_attempt,
        target_sha: observation.source.target_sha,
      },
      latest_observation: { run_id: observation.source.run_id, run_attempt: observation.source.run_attempt,
        target_sha: observation.source.target_sha },
      prior_bug_issue: decision.prior_bug_issue ?? null,
      ...(current.state?.incident ? {incident:current.state.incident} : {}),
    };
    writeState(root, p, current.version, state);
  }
  const typed = {
    CLAIM_NEW: 'ANALYSIS_CLAIMED',
    RECONCILE_EXPIRED_CLAIM: 'ADMISSION_RECONCILE_REQUIRED',
    RETRY_SAME_TASK: 'ANALYSIS_CLAIMED',
    CLAIM_RECURRENCE: 'ANALYSIS_CLAIMED',
    REUSE_ANALYSIS: current.state?.status === 'claimed' || current.state?.status === 'in_flight'
      ? 'ANALYSIS_IN_FLIGHT' : 'ANALYSIS_REUSED',
    LINK_EXISTING_BUG_NO_AGENT: 'ANALYSIS_REUSED',
    TRIAGE_REQUIRED: 'TRIAGE_REQUIRED',
    ERROR: 'ADMISSION_ERROR',
  }[decision.action] ?? 'ADMISSION_ERROR';
  return { status: typed, fingerprint: fp.fingerprint, analysis_id: state?.analysis_id ?? null,
    epoch: state?.epoch ?? decision.epoch ?? null, expected_version: current.version,
    observation_path: observationPath, dispatch_allowed: false, decision };
}

// Read the current admission projection for one fingerprint. The caller must
// still hold the Store CAS head; a conflict means re-read, never blind dispatch.
export function readFailureAdmission(root, fingerprintValue) {
  const digest = keyFor(fingerprintValue);
  const p = paths(digest, 0, 0);
  const current = readCurrent(root, p, digest);
  return { state: current.state, version: current.version };
}

// Read immutable prior Incident decisions, not mutable Issue prose, to
// establish which canonical owners have been superseded. No new Store path.
export function readIncidentArchiveOwners(root,fp) {
  const digest=keyFor(fp),p=paths(digest,0,0),current=readCurrent(root,p,digest);
  if(!current.state?.incident)return [];
  if(current.version>10000)fail('incident history exceeds bounded scan');
  const owners=new Set(),decisions=new Set();
  let prev=null;
  for(let v=1;v<=current.version;v++){
    const s=validateState(readJson(root,p.state(v)),digest);
    if(s.version!==v)fail('incident history version mismatch');
    const d=s.incident;
    if(d&&!decisions.has(d.decision_id)){
      if(d.previous_issue!==(prev?.bug_issue??prev?.prior_bug_issue??null)||
         d.previous_id!==incidentIdentity(prev??s))fail('incident history predecessor mismatch');
      if(d.previous_issue!==null&&d.previous_issue!==d.canonical_issue)owners.add(d.previous_issue);
      decisions.add(d.decision_id);
    }
    if(prev?.incident&&!d)fail('incident history lost in subsequent state');
    prev=s;
  }
  return [...owners].sort((x,y)=>x-y);
}

// Read the observation that justified the current claim (sanitized fields
// only). The dispatcher uses it to build the bounded Agent request.
export function readFailureObservation(root, fingerprintValue, runId, runAttempt) {
  const digest = keyFor(fingerprintValue);
  if (!POSITIVE(runId) || !POSITIVE(runAttempt)) fail('invalid observation identity');
  const relative = paths(digest, runId, runAttempt).observation;
  const record = readJson(root, relative);
  if (!record || record.kind !== 'e2e_failure_admission_observation' ||
      record.fingerprint !== fingerprintValue) fail('missing or mismatched observation record');
  return record;
}

// Current relevance may reuse an independently ingested failure for the same
// full fingerprint and exact current SHA. Do not replace the source of the
// existing analysis request. Old/expired artifacts never become a Pass.
export function findCurrentFailureObservation(root, fingerprintValue, currentSha) {
  const digest = keyFor(fingerprintValue);
  if (!HEX40.test(currentSha ?? '')) fail('invalid current target');
  const dir = path.join(root, 'e2e-failure-observations');
  if (!fs.existsSync(dir)) return null;
  const stat = fs.lstatSync(dir);
  if (!stat.isDirectory() || stat.isSymbolicLink()) fail('unsafe observation directory');
  const candidates = fs.readdirSync(dir).filter(name => name.endsWith('-' + digest + '.json'));
  if (candidates.length > 10000) fail('current evidence inventory exceeds bounded scan');
  const matches = [];
  for (const name of candidates) {
    const parts = /^([1-9][0-9]*)-([1-9][0-9]*)-[a-f0-9]{64}\.json$/.exec(name);
    if (!parts) fail('invalid observation filename');
    const runId = Number(parts[1]), attempt = Number(parts[2]);
    const record = readFailureObservation(root, fingerprintValue, runId, attempt);
    const source = record.source;
    if (source?.target_sha !== currentSha) continue;
    if (source.repository !== REPO || source.branch !== 'main' ||
        source.workflow_path !== '.github/workflows/e2e-full-regression.yml' ||
        !isTrustedMainFullEvent(source.event) || source.conclusion !== 'failure' ||
        source.run_id !== runId || source.run_attempt !== attempt ||
        !Number.isFinite(Date.parse(source.completed_at ?? '')) ||
        !POSITIVE(record.artifact?.id) || !/^sha256:[a-f0-9]{64}$/.test(record.artifact?.digest ?? '')) fail('invalid current observation provenance');
    const item = record.failure_signatures?.find(row => row.actionable === true);
    // V1 does not preserve an environment-specific ID in this projection;
    // do not infer cross-environment equivalence.
    if (!item?.signature || item.signature.environment_specific === true) continue;
    const calculated = fingerprint({ test_id: item.test_id, kind: item.kind, ...item.signature });
    if (calculated.status !== 'FINGERPRINTED' || calculated.fingerprint !== fingerprintValue) fail('current observation fingerprint mismatch');
    matches.push({ run_id: runId, run_attempt: attempt, target_sha: currentSha,
      completed_at: source.completed_at, artifact_digest: record.artifact.digest });
  }
  return matches.sort((a,b) => Date.parse(b.completed_at)-Date.parse(a.completed_at) ||
    b.run_id-a.run_id || b.run_attempt-a.run_attempt)[0] ?? null;
}


// A replay receipt is an epoch-bound projection, not a Full observation,
// release verdict or closure. The trusted publisher authenticates the run,
// artifact and recomputes the selected result before calling this transition.
function validateSelectedReplay(r,s) {
  if(!r||r.fingerprint!==s.fingerprint||r.epoch!==s.epoch||
    !HEX40.test(r.target_sha??'')||!HEX64.test(r.plan_digest??'')||
    !POSITIVE(r.run_id)||!POSITIVE(r.run_attempt)||!POSITIVE(r.artifact_id)||
    !/^sha256:[a-f0-9]{64}$/.test(r.artifact_digest??'')||
    !Number.isFinite(Date.parse(r.completed_at??''))||
    !['reproduced-at-target','not-reproduced-at-target','not-comparable','unverified'].includes(r.relevance)||
    !/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(r.test_id??'')||
    !POSITIVE(r.source?.run_id)||!POSITIVE(r.source?.run_attempt)||
    !HEX40.test(r.source?.target_sha??'')||
    !/^sha256:[a-f0-9]{64}$/.test(r.source?.artifact_digest??''))fail('invalid selected replay receipt');
  const x=r.execution_profile;
  if(x&&(!HEX64.test(x.profile_digest??'')||!HEX64.test(x.case_set_digest??'')||!['Pass','Fail'].includes(x.outcome)))fail('invalid comparable execution profile');
  const proof=r.historical_comparison;
  if(r.relevance==='not-reproduced-at-target'){
    if(x?.outcome!=='Pass'||!proof||!POSITIVE(proof.run_id)||!POSITIVE(proof.run_attempt)||
       !HEX40.test(proof.target_sha??'')||proof.target_sha===r.target_sha||
       !/^sha256:[a-f0-9]{64}$/.test(proof.artifact_digest??'')||
       proof.profile_digest!==x.profile_digest||proof.case_set_digest!==x.case_set_digest)fail('invalid comparable Pass evidence');
  }else if(proof!==undefined)fail('unexpected historical comparison');
}
// Only the trusted replay receipt consumer can supply execution profiles.
// Comparable Pass is a derived Store projection referencing an earlier
// authenticated matching failure. A v1 or changed-profile Pass stays unknown.
function projectComparablePass(prior,r) {
  const x=r.execution_profile,y=prior?.execution_profile;
  if(r.relevance!=='not-comparable'||x?.outcome!=='Pass'||!y||
     x.profile_digest!==y.profile_digest||x.case_set_digest!==y.case_set_digest||
     prior.epoch!==r.epoch||prior.fingerprint!==r.fingerprint||
     JSON.stringify(prior.source)!==JSON.stringify(r.source)||
     Date.parse(prior.completed_at)>=Date.parse(r.completed_at))return r;
  const old=prior.relevance==='reproduced-at-target'&&y.outcome==='Fail'?
    {run_id:prior.run_id,run_attempt:prior.run_attempt,target_sha:prior.target_sha,
      artifact_digest:prior.artifact_digest,profile_digest:y.profile_digest,case_set_digest:y.case_set_digest}:
    prior.relevance==='not-reproduced-at-target'?prior.historical_comparison:null;
  if(!old||old.target_sha===r.target_sha)return r;
  return {...r,relevance:'not-reproduced-at-target',historical_comparison:old};
}
function rawSelectedReplay(r) {
  if(r?.relevance!=='not-reproduced-at-target')return r;
  const {historical_comparison,...raw}=r;
  return {...raw,relevance:'not-comparable'};
}

export function recordSelectedFailureReplay(root,receipt,{expectedVersion}={}) {
  const fp=receipt?.fingerprint,digest=keyFor(fp),p=paths(digest,0,0);
  const current=readCurrent(root,p,digest),state=current.state;
  if(!state||state.epoch!==receipt.epoch)fail('selected replay epoch changed');
  validateSelectedReplay(receipt,state);
  if(receipt.relevance==='not-reproduced-at-target'||receipt.historical_comparison!==undefined)fail('comparable Pass must be derived from durable evidence');
  if(state.selected_replay&&JSON.stringify(rawSelectedReplay(state.selected_replay))===JSON.stringify(receipt))return {replayed:true,version:current.version,state};
  if(current.version!==expectedVersion)fail('stale selected replay CAS version');
  const source=state.latest_observation;
  if(source?.run_id!==receipt.source.run_id||source?.run_attempt!==receipt.source.run_attempt||
     source?.target_sha!==receipt.source.target_sha)fail('selected replay historical source changed');
  const original=readFailureObservation(root,fp,source.run_id,source.run_attempt);
  if(original.artifact.digest!==receipt.source.artifact_digest||
     !original.result_ids.includes(receipt.test_id))fail('selected replay source artifact or test mismatch');
  const prior=state.selected_replay;
  if(prior&&Date.parse(prior.completed_at)>Date.parse(receipt.completed_at))return {replayed:true,version:current.version,state};
  if(prior&&prior.run_id===receipt.run_id&&prior.run_attempt===receipt.run_attempt)fail('conflicting selected replay receipt');
  const projected=projectComparablePass(prior,receipt);
  validateSelectedReplay(projected,state);
  const next={...state,version:current.version+1,selected_replay:projected};
  writeState(root,p,current.version,next);
  return {replayed:false,version:next.version,state:next};
}
export function currentSelectedReplayRelevance(root,fp,sha) {
  const state=readFailureAdmission(root,fp).state,r=state?.selected_replay;
  if(!r||r.epoch!==state.epoch||r.target_sha!==sha||
     state.latest_observation?.run_id!==r.source.run_id||
     state.latest_observation?.run_attempt!==r.source.run_attempt||
     state.latest_observation?.target_sha!==r.source.target_sha)return 'unverified';
  return r.relevance==='reproduced-at-target'?'reproduced-current':
    r.relevance==='not-reproduced-at-target'?'not-reproduced-current':r.relevance;
}
export function currentSelectedFailureReplay(root,fp,sha) {
  const state=readFailureAdmission(root,fp).state,r=state?.selected_replay;
  if(!r||r.epoch!==state.epoch||r.target_sha!==sha||r.relevance!=='reproduced-at-target')return null;
  if(state.latest_observation?.run_id!==r.source.run_id||
     state.latest_observation?.run_attempt!==r.source.run_attempt||
     state.latest_observation?.target_sha!==r.source.target_sha)return null;
  return {run_id:r.run_id,run_attempt:r.run_attempt,target_sha:r.target_sha,
    completed_at:r.completed_at,artifact_digest:r.artifact_digest,kind:'authenticated-selected-replay'};
}


// The singleton identity is an opaque stable alias, independent of epoch.
// Explicit association/split changes all affected member heads in ONE Store
// CAS commit; immutable previous states retain historical membership.
export function incidentIdentity(state) {
  return state.incident?.id ?? 'inc-'+hash(['e2e-incident-singleton-v1',state.fingerprint]).slice(0,32);
}
function validateIncident(i,s) {
  if(!i||!/^inc-[a-f0-9]{32}$/.test(i.id??'')||!HEX64.test(i.decision_id??'')||
     !POSITIVE(i.canonical_issue)||i.canonical_issue!==(s.bug_issue??s.prior_bug_issue)||
     !POSITIVE(i.decision_epoch)||i.decision_epoch>s.epoch||
     !['associate','split'].includes(i.action)||!HEX64.test(i.evidence_digest??'')||
     !Number.isFinite(Date.parse(i.at??'')))fail('invalid incident membership');
}
function exactIssueMarker(issue,marker) {
  return typeof issue?.body==='string'&&issue.body.split(/\r?\n/).filter(x=>x===marker).length===1;
}
function markerFor(fp){return '<!-- nession-e2e-failure-fingerprint: '+fp+' -->';}
function archivedMarkerFor(fp){return '<!-- nession-e2e-historical-fingerprint: '+fp+' -->';}
export function applyIncidentDecision(root,{decision,issues,now=new Date().toISOString()}={}) {
  if(!decision||!['associate','split'].includes(decision.action)||
     !HEX40.test(decision.target_sha??'')||!POSITIVE(decision.review_run_id)||!POSITIVE(decision.review_attempt)||
     !Array.isArray(decision.groups)||!decision.groups.length||decision.groups.length>16||
     !Number.isFinite(Date.parse(now))||!Array.isArray(issues))fail('invalid incident decision');
  if(decision.action==='associate'&&decision.groups.length!==1||
     decision.action==='split'&&decision.groups.length<2)fail('invalid incident group count');
  checkedReason(decision.reason,'incident evidence reason');
  checkedReason(decision.contradictions,'incident contradictory evidence review');
  if(!['shared-invariant','independent-invariant'].includes(decision.basis)||
     (decision.action==='associate'&&decision.basis!=='shared-invariant')||
     (decision.action==='split'&&decision.basis!=='independent-invariant'))fail('explicit evidence-qualified basis required');
  const issueByNumber=new Map();
  for(const issue of issues){
    if(!POSITIVE(issue?.number)||issueByNumber.has(issue.number))fail('incomplete or duplicate Issue inventory');
    issueByNumber.set(issue.number,issue);
  }
  const states=new Map(),dir=path.join(root,ROOT);
  if(!fs.existsSync(dir)||!fs.lstatSync(dir).isDirectory()||fs.lstatSync(dir).isSymbolicLink())fail('unsafe or missing failure inventory');
  for(const key of fs.readdirSync(dir).sort()){
    if(!HEX64.test(key))fail('unexpected failure inventory path');
    const state=readFailureAdmission(root,'e2e1:'+key).state;
    if(!state)fail('missing failure state');
    states.set(state.fingerprint,state);
  }
  // Repeating the same approved payload on a later Run/Attempt is idempotent;
  // the first actual review Run remains in immutable membership history.
  const {review_run_id,review_attempt,...identity}=decision;
  const id=hash(identity),selected=new Map(),targets=new Set();
  for(const [index,group] of decision.groups.entries()){
    if(!POSITIVE(group.canonical_issue)||targets.has(group.canonical_issue)||
       !Array.isArray(group.members)||!group.members.length||group.members.length>128)fail('invalid incident group');
    targets.add(group.canonical_issue);
    const issue=issueByNumber.get(group.canonical_issue);
    if(!issue||issue.pull_request||String(issue.state).toLowerCase()!=='open'||
       !(issue.labels??[]).some(x=>(typeof x==='string'?x:x.name)==='source:e2e'))fail('canonical open Issue readback required');
    const targetMarkers=[...String(issue.body??'').matchAll(/^<!-- nession-e2e-failure-fingerprint: (e2e1:[a-f0-9]{64}) -->\r?$/gm)].map(m=>m[1]);
    const plannedMarkers=group.members.map(m=>m.fingerprint).sort();
    if(JSON.stringify(targetMarkers.sort())!==JSON.stringify(plannedMarkers))fail('canonical Issue has omitted or extra incident members');
    for(const member of group.members){
      const fp=member.fingerprint;keyFor(fp);
      if(selected.has(fp)||!POSITIVE(member.epoch)||!POSITIVE(member.expected_version)||
         !POSITIVE(member.source?.run_id)||!POSITIVE(member.source?.run_attempt)||
         !HEX40.test(member.source?.target_sha??'')||
         !/^sha256:[a-f0-9]{64}$/.test(member.source?.artifact_digest??''))fail('invalid/duplicate incident member');
      const state=states.get(fp);
      if(!state||state.epoch!==member.epoch)fail('incident member epoch changed');
      const obs=readFailureObservation(root,fp,member.source.run_id,member.source.run_attempt);
      if(obs.source.target_sha!==member.source.target_sha||obs.artifact.digest!==member.source.artifact_digest)fail('incident source evidence mismatch');
      const marker=markerFor(fp);
      const matches=issues.filter(x=>!x.pull_request&&typeof x.body==='string'&&x.body.includes(marker));
      if(matches.length!==1||matches[0].number!==issue.number||!exactIssueMarker(issue,marker))fail('canonical full marker not uniquely present');
      selected.set(fp,{member,state,issue,index,group});
    }
  }
  if(selected.size<2||selected.size>128)fail('incident decision member budget');
  const replayed=[...selected.values()].every(x=>x.state.incident?.decision_id===id&&x.state.bug_issue===x.issue.number);
  if(replayed)return {decision_id:id,replayed:true,member_count:selected.size};
  const priorIds=new Set([...selected.values()].map(x=>incidentIdentity(x.state)));
  if(decision.action==='associate'&&priorIds.size<2)fail('association requires separate incidents');
  if(decision.action==='split'&&priorIds.size!==1)fail('split requires one existing incident');
  // Whole prior groups must participate; no partial reparenting or hidden alias.
  for(const state of states.values())if(priorIds.has(incidentIdentity(state))&&!selected.has(state.fingerprint))fail('incomplete prior incident membership');
  const next=[];
  for(const [fp,{member,state,issue,index}] of selected){
    if(state.version!==member.expected_version)fail('stale incident member CAS version');
    if(state.publication_intent||!['claimed','issue_linked'].includes(state.status)||
       (state.status==='claimed'&&(state.dispatch_intent?.status!=='pending'||state.dispatch_run))||
       (state.status==='issue_linked'&&state.dispatch_intent?.status!=='acknowledged'))fail('incident member has active work or publication');
    const previous=state.bug_issue??state.prior_bug_issue??null;
    if(previous!==null&&previous!==issue.number){
      const old=issueByNumber.get(previous);
      if(!old||old.pull_request||!exactIssueMarker(old,archivedMarkerFor(fp)))fail('prior Issue historical marker/backlink required before rebinding');
    }
    const membership={id:'inc-'+hash(['e2e-incident-decision-v1',id,index]).slice(0,32),decision_id:id,
      action:decision.action,canonical_issue:issue.number,decision_epoch:state.epoch,
      previous_id:incidentIdentity(state),previous_issue:previous,
      evidence_digest:hash({basis:decision.basis,source:member.source,reason:decision.reason,contradictions:decision.contradictions}),
      source:member.source,review_run_id:decision.review_run_id,review_attempt:decision.review_attempt,
      target_sha:decision.target_sha,basis:decision.basis,reason:decision.reason,contradictions:decision.contradictions,at:now};
    const updated={...state,version:state.version+1,incident:membership,
      bug_issue:issue.number,prior_bug_issue:previous,status:'issue_linked',
      dispatch_intent:{...state.dispatch_intent,status:'acknowledged'},linked_at:now};
    validateState(updated,keyFor(fp));
    next.push({state:updated,prior:state.version,p:paths(keyFor(fp),0,0)});
  }
  // Validate every member before any write. The caller publishes the whole
  // transaction via one remote CAS. A remote conflict requires fresh review.
  for(const n of next)writeState(root,n.p,n.prior,n.state);
  return {decision_id:id,replayed:false,member_count:next.length,groups:decision.groups.map((x,i)=>({id:'inc-'+hash(['e2e-incident-decision-v1',id,i]).slice(0,32),canonical_issue:x.canonical_issue,member_count:x.members.length}))};
}

function checkedReason(reason, label) {
  const text = typeof reason === 'string' ? reason.trim() : '';
  if (!text || text.length > 512 || /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/.test(text)) {
    fail('invalid ' + label);
  }
  return text;
}
function checkedWake(wakeRunId, wakeAttempt) {
  if (!POSITIVE(wakeRunId) || !POSITIVE(wakeAttempt)) fail('invalid wake run identity');
}
function optionalWake(wakeRunId, wakeAttempt) {
  if (wakeRunId === undefined && wakeAttempt === undefined) return { runId: null, attempt: null };
  checkedWake(wakeRunId, wakeAttempt);
  return { runId: wakeRunId, attempt: wakeAttempt };
}

// Write-ahead dispatch intent: the claim exists and this transition is durable
// BEFORE the external POST. A crash after this write without a later
// acknowledgment leaves `dispatching`, which may only be reconciled against a
// complete downstream run inventory.
export function markFailureDispatchAttempt(root, fingerprintValue, {
  now = new Date().toISOString(), wakeRunId, wakeAttempt = 1,
  reason = 'pending durable claim', mode = 'wake', leaseMs = 60 * 60 * 1000,
} = {}) {
  if (!Number.isFinite(Date.parse(now))) fail('invalid dispatch clock');
  checkedWake(wakeRunId, wakeAttempt);
  const text = checkedReason(reason, 'dispatch reason');
  if (!['wake', 'manual'].includes(mode)) fail('invalid dispatch mode');
  if (!Number.isSafeInteger(leaseMs) || leaseMs < 60_000 || leaseMs > 24 * 60 * 60 * 1000) {
    fail('invalid dispatch lease');
  }
  const digest = keyFor(fingerprintValue);
  const p = paths(digest, 0, 0);
  const current = readCurrent(root, p, digest);
  const state = current.state;
  if (!state) fail('unknown fingerprint admission');
  if (!['claimed', 'in_flight', 'retryable_failure'].includes(state.status)) {
    fail('admission is not dispatchable: ' + state.status);
  }
  const attempts = Number.isSafeInteger(state.dispatch_intent?.attempts)
    ? state.dispatch_intent.attempts : 0;
  if (attempts >= 3 && mode !== 'manual') fail('bounded analysis attempts exhausted');
  if (!['pending', 'reconcile'].includes(state.dispatch_intent?.status)) {
    fail('dispatch intent is not dispatchable: ' + String(state.dispatch_intent?.status));
  }
  const next = {
    ...state,
    version: current.version + 1,
    dispatch_intent: {
      ...state.dispatch_intent,
      status: 'dispatching',
      attempts: attempts + 1,
      last_attempt: { at: now, wake_run_id: wakeRunId, wake_attempt: wakeAttempt, mode, reason: text },
    },
    // The new attempt has no acknowledged run yet. last_failed_run retains the
    // previous run for audit and for excluding it from the new attempt's search.
    dispatch_run: null,
    lease_expires_at: new Date(Date.parse(now) + leaseMs).toISOString(),
    last_decision: { action: 'DISPATCH_ATTEMPT', reason: text, at: now,
      by: mode, wake_run_id: wakeRunId, wake_attempt: wakeAttempt },
  };
  writeState(root, p, current.version, next);
  return { state: next, version: next.version };
}

// A dispatch POST succeeded but the downstream run could not be observed yet
// (GitHub has no dispatch response body). The intent becomes `reconcile`: no
// further POST may happen until a complete run search proves the original never
// landed. Repeating this transition is idempotent.
export function markFailureDispatchAmbiguous(root, fingerprintValue, {
  now = new Date().toISOString(), wakeRunId, wakeAttempt = 1,
  reason = 'dispatch outcome is uncertain', mode = 'wake', leaseMs = 60 * 60 * 1000,
} = {}) {
  if (!Number.isFinite(Date.parse(now))) fail('invalid dispatch clock');
  checkedWake(wakeRunId, wakeAttempt);
  const text = checkedReason(reason, 'dispatch reason');
  if (!['wake', 'manual'].includes(mode)) fail('invalid dispatch mode');
  if (!Number.isSafeInteger(leaseMs) || leaseMs < 60_000 || leaseMs > 24 * 60 * 60 * 1000) {
    fail('invalid dispatch lease');
  }
  const digest = keyFor(fingerprintValue);
  const p = paths(digest, 0, 0);
  const current = readCurrent(root, p, digest);
  const state = current.state;
  if (!state) fail('unknown fingerprint admission');
  if (state.dispatch_intent?.status === 'reconcile') {
    return { state, version: current.version, replayed: true };
  }
  if (!['claimed', 'in_flight', 'retryable_failure'].includes(state.status)) {
    fail('admission is not dispatchable: ' + state.status);
  }
  if (!['pending', 'dispatching'].includes(state.dispatch_intent?.status)) {
    fail('dispatch intent is not dispatchable: ' + String(state.dispatch_intent?.status));
  }
  const next = {
    ...state,
    version: current.version + 1,
    dispatch_intent: { ...state.dispatch_intent, status: 'reconcile' },
    lease_expires_at: new Date(Date.parse(now) + leaseMs).toISOString(),
    last_decision: { action: 'DISPATCH_UNCERTAIN', reason: text, at: now,
      by: mode, wake_run_id: wakeRunId, wake_attempt: wakeAttempt },
  };
  writeState(root, p, current.version, next);
  return { state: next, version: next.version };
}

// The dispatch command failed before any remote effect was proven (usage,
// local workspace, or an explicit pre-POST validation error). The same logical
// analysis task remains retryable after a bounded backoff, but never inside the
// same wake.
export function markFailureDispatchLocalFailure(root, fingerprintValue, {
  now = new Date().toISOString(), reason, wakeRunId, wakeAttempt = 1,
  mode = 'wake', backoffMs = 5 * 60 * 1000,
} = {}) {
  if (!Number.isFinite(Date.parse(now))) fail('invalid dispatch clock');
  checkedWake(wakeRunId, wakeAttempt);
  const text = checkedReason(reason, 'local dispatch failure reason');
  if (!['wake', 'manual'].includes(mode)) fail('invalid dispatch mode');
  if (!Number.isSafeInteger(backoffMs) || backoffMs < 60_000 || backoffMs > 24 * 60 * 60 * 1000) {
    fail('invalid dispatch backoff');
  }
  const digest = keyFor(fingerprintValue);
  const p = paths(digest, 0, 0);
  const current = readCurrent(root, p, digest);
  const state = current.state;
  if (!state) fail('unknown fingerprint admission');
  if (state.dispatch_intent?.status !== 'dispatching') fail('dispatch intent is not in flight');
  if (!['claimed', 'in_flight', 'retryable_failure'].includes(state.status)) {
    fail('admission is not dispatchable: ' + state.status);
  }
  const next = {
    ...state,
    version: current.version + 1,
    dispatch_intent: { ...state.dispatch_intent, status: 'pending' },
    lease_expires_at: new Date(Date.parse(now) + backoffMs).toISOString(),
    last_decision: { action: 'LOCAL_FAILURE_RETRYABLE', reason: text, at: now,
      by: mode, wake_run_id: wakeRunId, wake_attempt: wakeAttempt,
      next_eligible_at: new Date(Date.parse(now) + backoffMs).toISOString() },
  };
  writeState(root, p, current.version, next);
  return { state: next, version: next.version };
}

// The committed downstream analysis run completed without a successful
// diagnosis. Retry the same logical task under a bounded backoff; the analysis
// id and epoch never change.
export function markFailureAnalysisRetryable(root, fingerprintValue, {
  now = new Date().toISOString(), reason, runId, runAttempt, wakeRunId, wakeAttempt = 1,
  mode = 'wake', backoffMs = 15 * 60 * 1000,
} = {}) {
  if (!Number.isFinite(Date.parse(now))) fail('invalid retry clock');
  checkedWake(wakeRunId, wakeAttempt);
  const text = checkedReason(reason, 'analysis retry reason');
  if (!['wake', 'manual'].includes(mode)) fail('invalid dispatch mode');
  if (!POSITIVE(runId) || !POSITIVE(runAttempt)) fail('invalid analysis run identity');
  if (!Number.isSafeInteger(backoffMs) || backoffMs < 60_000 || backoffMs > 24 * 60 * 60 * 1000) {
    fail('invalid analysis retry backoff');
  }
  const digest = keyFor(fingerprintValue);
  const p = paths(digest, 0, 0);
  const current = readCurrent(root, p, digest);
  const state = current.state;
  if (!state) fail('unknown fingerprint admission');
  if (state.publication_intent) fail('publication intent requires reconciliation before another analysis');
  if (!['claimed', 'in_flight', 'retryable_failure'].includes(state.status)) {
    fail('analysis is not retryable: ' + state.status);
  }
  if (!['dispatching', 'committed', 'reconcile', 'acknowledged'].includes(state.dispatch_intent?.status)) {
    fail('analysis was never dispatched for this claim');
  }
  if (state.dispatch_run &&
      (state.dispatch_run.run_id !== runId || state.dispatch_run.run_attempt !== runAttempt)) {
    fail('analysis run is not the committed dispatch for this claim');
  }
  const next = {
    ...state,
    version: current.version + 1,
    status: 'retryable_failure',
    dispatch_intent: { ...state.dispatch_intent, status: 'pending' },
    dispatch_run: { run_id: runId, run_attempt: runAttempt },
    last_failed_run: { run_id: runId, run_attempt: runAttempt },
    lease_expires_at: new Date(Date.parse(now) + backoffMs).toISOString(),
    last_decision: { action: 'ANALYSIS_RETRYABLE', reason: text, at: now,
      by: mode, wake_run_id: wakeRunId, wake_attempt: wakeAttempt,
      run_id: runId, run_attempt: runAttempt,
      next_eligible_at: new Date(Date.parse(now) + backoffMs).toISOString() },
  };
  writeState(root, p, current.version, next);
  return { state: next, version: next.version };
}

// A trusted, verified existing Bug (hidden fingerprint marker) suppresses only
// the model call: the claim is linked and no Agent is invoked.
export function recordFailureExistingBugLink(root, fingerprintValue, {
  now = new Date().toISOString(), bugIssue, reason = 'verified existing Bug',
  wakeRunId, wakeAttempt = 1, mode = 'wake',
} = {}) {
  if (!Number.isFinite(Date.parse(now))) fail('invalid link clock');
  checkedWake(wakeRunId, wakeAttempt);
  if (!POSITIVE(bugIssue)) fail('invalid Bug Issue number');
  const text = checkedReason(reason, 'Bug link reason');
  if (!['wake', 'manual'].includes(mode)) fail('invalid link mode');
  const digest = keyFor(fingerprintValue);
  const p = paths(digest, 0, 0);
  const current = readCurrent(root, p, digest);
  const state = current.state;
  if (!state) fail('unknown fingerprint admission');
  const boundIssue = state.bug_issue ?? state.prior_bug_issue ?? null;
  if (boundIssue != null && boundIssue !== bugIssue) fail('cannot replace durable Bug binding');
  if (state.publication_intent) fail('publication intent requires exact publisher reconciliation');
  if (!['claimed', 'in_flight', 'retryable_failure'].includes(state.status)) {
    fail('admission is not linkable: ' + state.status);
  }
  if (!['pending', 'dispatching', 'reconcile'].includes(state.dispatch_intent?.status)) {
    fail('admission already has a committed dispatch');
  }
  const next = {
    ...state,
    version: current.version + 1,
    status: 'issue_linked',
    bug_issue: bugIssue,
    dispatch_intent: { ...state.dispatch_intent, status: 'acknowledged' },
    linked_at: now,
    last_decision: { action: 'EXISTING_BUG_LINKED', reason: text, at: now,
      by: mode, wake_run_id: wakeRunId, wake_attempt: wakeAttempt, bug_issue: bugIssue },
  };
  writeState(root, p, current.version, next);
  return { state: next, version: next.version };
}

// Persist an explicit safety block (partial/truncated inventory, duplicate
// runs, cancelled analysis, exhausted budget) without changing the underlying
// dispatch intent or fabricating an effect.
export function recordFailureDispatchBlocked(root, fingerprintValue, {
  now = new Date().toISOString(), reason, wakeRunId, wakeAttempt = 1, mode = 'wake',
  nextEligibleAt = null,
} = {}) {
  if (!Number.isFinite(Date.parse(now))) fail('invalid decision clock');
  checkedWake(wakeRunId, wakeAttempt);
  const text = checkedReason(reason, 'blocked reason');
  if (!['wake', 'manual'].includes(mode)) fail('invalid decision mode');
  const digest = keyFor(fingerprintValue);
  const p = paths(digest, 0, 0);
  const current = readCurrent(root, p, digest);
  const state = current.state;
  if (!state) fail('unknown fingerprint admission');
  const decision = { action: 'BLOCKED', reason: text, at: now,
    by: mode, wake_run_id: wakeRunId, wake_attempt: wakeAttempt,
    next_eligible_at: nextEligibleAt };
  const prior = state.last_decision;
  if (prior?.action === 'BLOCKED' && prior.reason === text &&
      (prior.next_eligible_at ?? null) === nextEligibleAt &&
      prior.wake_run_id === wakeRunId) {
    return { state, version: current.version, replayed: true };
  }
  const next = { ...state, version: current.version + 1, last_decision: decision };
  writeState(root, p, current.version, next);
  return { state: next, version: next.version };
}

// The trusted publisher records the one canonical Bug bound to this
// fingerprint epoch. The analysis id must match the dispatch that produced the
// diagnosis, and the intent must already be committed.
// Publication relevance is a separate projection, not an E2E verdict or
// dispatch state. Retain the pending analysis and all immutable observations.
export function recordFailurePublicationDeferred(root, fingerprintValue, {
  now = new Date().toISOString(), analysisId, sourceSha, currentSha,
} = {}) {
  if (!Number.isFinite(Date.parse(now)) || !HEX40.test(sourceSha ?? '') ||
      !HEX40.test(currentSha ?? '') || sourceSha === currentSha) fail('invalid historical publication deferral');
  const digest = keyFor(fingerprintValue);
  const p = paths(digest, 0, 0);
  const current = readCurrent(root, p, digest);
  const state = current.state;
  if (!state || state.analysis_id !== analysisId || !['in_flight', 'analyzed'].includes(state.status) ||
      state.dispatch_intent?.status !== 'committed' || state.latest_observation?.target_sha !== sourceSha) {
    fail('deferral does not bind the active analysis and source');
  }
  const prior = state.publication_triage;
  if (prior?.status === 'replay_pending' && prior.analysis_id === analysisId &&
      prior.source_sha === sourceSha && prior.current_sha === currentSha) {
    return { state, version: current.version, replayed: true };
  }
  const next = { ...state, version: current.version + 1,
    publication_triage: { status: 'replay_pending', analysis_id: analysisId,
      source_sha: sourceSha, current_sha: currentSha, at: now,
      reason: 'historical observation needs comparable current E2E evidence' } };
  writeState(root, p, current.version, next);
  return { state: next, version: next.version, replayed: false };
}

// Durable single-attempt CREATE fence. The publisher must commit this CAS
// transition to remote Store before the external POST.
export function recordFailurePublicationIntent(root, fingerprintValue, {
  now = new Date().toISOString(), analysisId, expectedVersion, currentSha, draftDigest,
} = {}) {
  if (!Number.isFinite(Date.parse(now)) || !POSITIVE(expectedVersion) ||
      !HEX40.test(currentSha ?? '') || !HEX64.test(draftDigest ?? '')) fail('invalid publication intent input');
  const digest = keyFor(fingerprintValue), p = paths(digest,0,0);
  const current = readCurrent(root,p,digest), state=current.state;
  if (!state || state.analysis_id !== analysisId ||
      !['in_flight','analyzed'].includes(state.status) ||
      state.dispatch_intent?.status !== 'committed' ||
      (state.bug_issue ?? state.prior_bug_issue ?? null) !== null) fail('CREATE intent requires an unbound committed analysis');
  if (state.publication_intent) fail('existing CREATE intent requires reconciliation; never repeat POST');
  if (current.version !== expectedVersion) fail('stale publication CAS version');
  const intent={status:'create_pending',id:hash(['e2e-create-v1',fingerprintValue,analysisId,expectedVersion,currentSha,draftDigest]),
    analysis_id:analysisId,current_sha:currentSha,draft_digest:draftDigest,at:now};
  const next={...state,version:current.version+1,publication_intent:intent};
  writeState(root,p,current.version,next);
  return {state:next,version:next.version,intent};
}

// Only the live trusted publisher's proven pre-POST branch may cancel this
// exact intent. A process crash or ambiguous HTTP outcome is not cancellation.
export function cancelFailurePublicationBeforePost(root,fingerprintValue,{
  analysisId,intentId,now=new Date().toISOString(),
}={}) {
  const digest=keyFor(fingerprintValue),p=paths(digest,0,0);
  const current=readCurrent(root,p,digest),state=current.state;
  if(!state||state.analysis_id!==analysisId||state.publication_intent?.id!==intentId||
     !HEX64.test(intentId??'')||!Number.isFinite(Date.parse(now)))fail('pre-POST cancellation intent mismatch');
  const next={...state,version:current.version+1,
    last_decision:{action:'PUBLICATION_CANCELLED_BEFORE_POST',reason:'protected target advanced before any Issue POST',at:now,intent_id:intentId}};
  delete next.publication_intent;
  writeState(root,p,current.version,next);
  return {state:next,version:next.version};
}

export function recordFailureAnalysisLinked(root, fingerprintValue, {
  now = new Date().toISOString(), analysisId, bugIssue, intentId = null,
} = {}) {
  if (!Number.isFinite(Date.parse(now))) fail('invalid publication clock');
  if (!POSITIVE(bugIssue)) fail('invalid Bug Issue number');
  if (typeof analysisId !== 'string' || !/^[a-f0-9]{64}:[1-9][0-9]*$/.test(analysisId)) {
    fail('invalid analysis id');
  }
  const digest = keyFor(fingerprintValue);
  const p = paths(digest, 0, 0);
  const current = readCurrent(root, p, digest);
  const state = current.state;
  if (!state) fail('unknown fingerprint admission');
  const boundIssue = state.bug_issue ?? state.prior_bug_issue ?? null;
  if (boundIssue != null && boundIssue !== bugIssue) fail('cannot replace durable Bug binding');
  if (state.analysis_id !== analysisId) fail('analysis id does not match the claim');
  if (state.publication_intent ? state.publication_intent.id !== intentId : intentId !== null) {
    fail('publication intent mismatch');
  }
  if (state.dispatch_intent?.status !== 'committed' && state.dispatch_intent?.status !== 'acknowledged') {
    fail('analysis was never dispatched for this claim');
  }
  if (!['in_flight', 'analyzed'].includes(state.status)) {
    fail('claim is not awaiting a diagnosis: ' + state.status);
  }
  const next = {
    ...state,
    version: current.version + 1,
    status: 'issue_linked',
    bug_issue: bugIssue,
    dispatch_intent: { ...state.dispatch_intent, status: 'acknowledged' },
    linked_at: now,
  };
  delete next.publication_triage;
  delete next.publication_intent;
  writeState(root, p, current.version, next);
  return { state: next, version: next.version };
}

// Write-ahead dispatch intent: the claim exists BEFORE the external dispatch.
// This transition commits that intent with the exact downstream run identity.
// A crash after the HTTP POST but before this write is reconciled by adopting
// the downstream run that already carries the analysis id.
export function recordFailureDispatchCommitted(root, fingerprintValue, {
  now = new Date().toISOString(), runId, runAttempt, leaseMs = 60 * 60 * 1000,
  wakeRunId, wakeAttempt = 1, mode = 'wake',
} = {}) {
  if (!Number.isFinite(Date.parse(now))) fail('invalid dispatch clock');
  if (!POSITIVE(runId) || !POSITIVE(runAttempt)) fail('invalid dispatch run identity');
  if (!Number.isSafeInteger(leaseMs) || leaseMs < 60_000 || leaseMs > 24 * 60 * 60 * 1000) {
    fail('invalid dispatch lease');
  }
  const wake = optionalWake(wakeRunId, wakeAttempt);
  if (!['wake', 'manual'].includes(mode)) fail('invalid dispatch mode');
  const digest = keyFor(fingerprintValue);
  const p = paths(digest, runId, runAttempt);
  const current = readCurrent(root, p, digest);
  const state = current.state;
  if (!state) fail('unknown fingerprint admission');
  if (state.dispatch_intent?.status === 'committed' || state.dispatch_intent?.status === 'acknowledged') {
    if (state.dispatch_run?.run_id === runId && state.dispatch_run?.run_attempt === runAttempt) {
      return { state, version: current.version, replayed: true };
    }
    fail('dispatch intent is already committed');
  }
  if (!['claimed', 'in_flight', 'retryable_failure'].includes(state.status)) {
    fail('admission is not dispatchable: ' + state.status);
  }
  if (!['pending', 'dispatching', 'reconcile'].includes(state.dispatch_intent?.status)) {
    fail('dispatch intent is not committable: ' + String(state.dispatch_intent?.status));
  }
  const next = {
    ...state,
    version: current.version + 1,
    status: 'in_flight',
    dispatch_intent: { ...state.dispatch_intent, status: 'committed', run_id: runId, run_attempt: runAttempt },
    dispatch_run: { run_id: runId, run_attempt: runAttempt },
    lease_expires_at: new Date(Date.parse(now) + leaseMs).toISOString(),
    last_decision: { action: 'DISPATCH_COMMITTED', reason: 'downstream run identity observed',
      at: now, by: mode, wake_run_id: wake.runId, wake_attempt: wake.attempt,
      run_id: runId, run_attempt: runAttempt },
  };
  writeState(root, p, current.version, next);
  return { state: next, version: next.version };
}

function selfTest() {
  const root = fs.mkdtempSync(path.join(process.env.RUNNER_TEMP ?? '/tmp', 'e2e-failure-ledger-'));
  try {
    const sha = 'a'.repeat(40), digestValue = 'b'.repeat(64);
    const observation = {
      authenticated: true,
      source: { repository: REPO, workflow_path: '.github/workflows/e2e-full-regression.yml',
        event: 'schedule', branch: 'main', conclusion: 'failure', run_id: 501,
        run_attempt: 1, target_sha: sha, completed_at: '2026-10-24T11:59:00Z' },
      artifact: { id: 77, digest: 'sha256:' + digestValue },
      classification: 'product_assertion_failure',
      results: [{ test_id: 'terminal-attach', kind: 'assertion_failed', actionable: true,
        assertion_code: 'expected terminal buffer continuity', stable_frame: 'web/src/terminal/attach.ts:resume',
        affected_invariant: 'terminal-buffer-continuity' }],
    };
    const first = recordE2EFailureObservation(root, observation, { now: '2026-10-24T12:00:00Z' });
    assert.equal(first.status, 'ANALYSIS_CLAIMED');
    assert.equal(first.dispatch_allowed, false);
    assert.equal(first.epoch, 1);
    assert.equal(fs.existsSync(path.join(root, first.observation_path)), true);
    assert.equal(fs.existsSync(path.join(root, 'e2e-failures', first.fingerprint.slice(5), 'head.json')), true);
    const repeated = recordE2EFailureObservation(root, { ...observation,
      source: { ...observation.source, run_id: 502, target_sha: 'c'.repeat(40) } },
    { now: '2026-10-24T12:01:00Z' });
    assert.equal(repeated.status, 'ANALYSIS_IN_FLIGHT');
    assert.equal(repeated.analysis_id, first.analysis_id);
    assert.equal(repeated.epoch, 1);
    assert.equal(fs.existsSync(path.join(root, repeated.observation_path)), true);
    // The immediate post-promotion push route is the same trusted Main Full
    // source (#2323 SC-12): the same signature must join the existing claim,
    // never mint a second analysis for the same error.
    const pushRoute = recordE2EFailureObservation(root, { ...observation,
      source: { ...observation.source, event: 'push', run_id: 506,
        target_sha: 'd'.repeat(40) } }, { now: '2026-10-24T12:01:30Z' });
    assert.equal(pushRoute.status, 'ANALYSIS_IN_FLIGHT');
    assert.equal(pushRoute.analysis_id, first.analysis_id);
    const replay = recordE2EFailureObservation(root, observation, { now: '2026-10-24T12:04:00Z' });
    assert.equal(replay.status, 'ANALYSIS_IN_FLIGHT');
    assert.equal(replay.analysis_id, first.analysis_id, 'same Run/Attempt replay must not create a second analysis');
    const ledgerDir = path.join(root, 'e2e-failures', first.fingerprint.slice(5));
    const headFile = path.join(ledgerDir, 'head.json');
    const head = JSON.parse(fs.readFileSync(headFile, 'utf8'));
    const stateFile = path.join(root, head.path);
    const expiredState = JSON.parse(fs.readFileSync(stateFile, 'utf8'));
    expiredState.lease_expires_at = '2026-10-24T11:00:00.000Z';
    fs.writeFileSync(stateFile, bytes(expiredState));
    head.sha256 = hash(bytes(expiredState));
    fs.writeFileSync(headFile, bytes(head));
    const expired = recordE2EFailureObservation(root, { ...observation, source: {
      ...observation.source, run_id: 505 } }, { now: '2026-10-24T12:05:00Z' });
    assert.equal(expired.status, 'ADMISSION_RECONCILE_REQUIRED');
    assert.equal(expired.analysis_id, first.analysis_id);
    assert.equal(JSON.parse(fs.readFileSync(headFile, 'utf8')).version, 1,
      'expired lease must not advance claim or mint a second dispatch intent');
    const nonActionable = recordE2EFailureObservation(root, { ...observation, source: {
      ...observation.source, run_id: 503 }, classification: 'setup_or_ci_error' },
    { now: '2026-10-24T12:02:00Z' });
    assert.equal(nonActionable.status, 'TRIAGE_REQUIRED');
    assert.equal(nonActionable.dispatch_allowed, false);
    assert.throws(() => recordE2EFailureObservation(root, { ...observation,
      authenticated: false }, { now: '2026-10-24T12:03:00Z' }), /authenticated/);
    const badSha = { ...observation, source: { ...observation.source, run_id: 504, target_sha: 'main' } };
    assert.throws(() => recordE2EFailureObservation(root, badSha, { now: '2026-10-24T12:03:00Z' }), /authenticated/);
    const untrustedEvent = { ...observation, source: {
      ...observation.source, run_id: 507, event: 'pull_request' } };
    assert.throws(() => recordE2EFailureObservation(root, untrustedEvent,
      { now: '2026-10-24T12:03:00Z' }), /authenticated/);

    // Durable write-ahead attempt, ambiguous acknowledgment, retry and link
    // transitions. A crash before the acknowledgment leaves `dispatching`,
    // which the dispatcher may only reconcile against a complete inventory.
    const secondObservation = { ...observation,
      source: { ...observation.source, run_id: 601, completed_at: '2026-10-24T12:59:00Z' },
      results: [{ ...observation.results[0], test_id: 'session-lifecycle',
        assertion_code: 'expected session lifecycle transition',
        stable_frame: 'web/src/session/Lifecycle.spec.ts:18',
        affected_invariant: 'session-lifecycle' }] };
    const second = recordE2EFailureObservation(root, secondObservation,
      { now: '2026-10-24T13:00:00Z' });
    assert.equal(second.status, 'ANALYSIS_CLAIMED');
    const attempted = markFailureDispatchAttempt(root, second.fingerprint, {
      now: '2026-10-24T13:01:00Z', wakeRunId: 900, wakeAttempt: 1, reason: 'intake claim',
    });
    assert.equal(attempted.state.version, 2);
    assert.equal(attempted.state.dispatch_intent.status, 'dispatching');
    assert.equal(attempted.state.dispatch_intent.attempts, 1);
    assert.equal(attempted.state.last_decision.action, 'DISPATCH_ATTEMPT');
    const ambiguous = markFailureDispatchAmbiguous(root, second.fingerprint, {
      now: '2026-10-24T13:02:00Z', wakeRunId: 900,
    });
    assert.equal(ambiguous.state.version, 3);
    assert.equal(ambiguous.state.dispatch_intent.status, 'reconcile');
    assert.equal(markFailureDispatchAmbiguous(root, second.fingerprint, {
      now: '2026-10-24T13:02:30Z', wakeRunId: 900,
    }).replayed, true);
    const secondAttempt = markFailureDispatchAttempt(root, second.fingerprint, {
      now: '2026-10-24T14:03:00Z', wakeRunId: 901, reason: 'complete inventory proved absence',
    });
    assert.equal(secondAttempt.state.dispatch_intent.attempts, 2);
    const committed = recordFailureDispatchCommitted(root, second.fingerprint, {
      now: '2026-10-24T14:04:00Z', runId: 777, runAttempt: 1, wakeRunId: 901,
    });
    assert.equal(committed.state.status, 'in_flight');
    assert.equal(committed.state.dispatch_intent.status, 'committed');
    assert.equal(recordFailureDispatchCommitted(root, second.fingerprint, {
      now: '2026-10-24T14:04:30Z', runId: 777, runAttempt: 1, wakeRunId: 901,
    }).replayed, true);
    assert.throws(() => recordFailureDispatchCommitted(root, second.fingerprint, {
      now: '2026-10-24T14:04:30Z', runId: 778, runAttempt: 1, wakeRunId: 901,
    }), /already committed/);
    const retryable = markFailureAnalysisRetryable(root, second.fingerprint, {
      now: '2026-10-24T14:10:00Z', reason: 'analysis run ended failure',
      runId: 777, runAttempt: 1, wakeRunId: 901,
    });
    assert.equal(retryable.state.status, 'retryable_failure');
    assert.equal(retryable.state.dispatch_intent.status, 'pending');
    assert.equal(retryable.state.last_decision.action, 'ANALYSIS_RETRYABLE');
    const thirdAttempt = markFailureDispatchAttempt(root, second.fingerprint, {
      now: '2026-10-24T14:40:00Z', wakeRunId: 902, reason: 'retry after bounded backoff',
    });
    assert.equal(thirdAttempt.state.dispatch_intent.attempts, 3);
    assert.equal(thirdAttempt.state.status, 'retryable_failure');
    assert.equal(thirdAttempt.state.dispatch_run, null,
      'a new attempt must not keep the previous committed run as its identity');
    assert.equal(thirdAttempt.state.last_failed_run.run_id, 777);
    // A failed retry attempt is the new committed run for this attempt, even
    // though the previous failed run remains in history.
    const retriedFailure = markFailureAnalysisRetryable(root, second.fingerprint, {
      now: '2026-10-24T15:00:00Z', reason: 'retry attempt ended failure',
      runId: 779, runAttempt: 1, wakeRunId: 902, mode: 'manual',
    });
    assert.equal(retriedFailure.state.status, 'retryable_failure');
    assert.equal(retriedFailure.state.dispatch_run.run_id, 779);
    assert.equal(retriedFailure.state.last_failed_run.run_id, 779);
    assert.equal(retriedFailure.state.last_decision.by, 'manual');
    const blocked = recordFailureDispatchBlocked(root, second.fingerprint, {
      now: '2026-10-24T14:41:00Z', reason: 'bounded analysis attempts exhausted',
      wakeRunId: 902,
    });
    assert.equal(blocked.state.last_decision.action, 'BLOCKED');
    assert.equal(recordFailureDispatchBlocked(root, second.fingerprint, {
      now: '2026-10-24T14:41:30Z', reason: 'bounded analysis attempts exhausted',
      wakeRunId: 902,
    }).replayed, true);
    assert.throws(() => markFailureDispatchAttempt(root, second.fingerprint, {
      now: '2026-10-24T14:42:00Z', wakeRunId: 903,
    }), /bounded analysis attempts exhausted/);

    const thirdObservation = { ...observation,
      source: { ...observation.source, run_id: 602, completed_at: '2026-10-24T13:29:00Z' },
      results: [{ ...observation.results[0], test_id: 'terminal-reconnect',
        assertion_code: 'expected websocket reconnect after drop',
        stable_frame: 'web/src/terminal/Reconnect.spec.ts:27',
        affected_invariant: 'terminal-reconnect' }] };
    const third = recordE2EFailureObservation(root, thirdObservation,
      { now: '2026-10-24T13:30:00Z' });
    markFailureDispatchAttempt(root, third.fingerprint, {
      now: '2026-10-24T13:31:00Z', wakeRunId: 904,
    });
    const linked = recordFailureExistingBugLink(root, third.fingerprint, {
      now: '2026-10-24T13:32:00Z', bugIssue: 4242, wakeRunId: 904,
    });
    assert.equal(linked.state.status, 'issue_linked');
    assert.equal(linked.state.bug_issue, 4242);
    assert.equal(linked.state.dispatch_intent.status, 'acknowledged');

    const fourthObservation = { ...observation,
      source: { ...observation.source, run_id: 603, completed_at: '2026-10-24T13:39:00Z' },
      results: [{ ...observation.results[0], test_id: 'terminal-input',
        assertion_code: 'expected terminal input echo',
        stable_frame: 'web/src/terminal/Input.spec.ts:31',
        affected_invariant: 'terminal-input' }] };
    const fourth = recordE2EFailureObservation(root, fourthObservation,
      { now: '2026-10-24T13:40:00Z' });
    markFailureDispatchAttempt(root, fourth.fingerprint, {
      now: '2026-10-24T13:41:00Z', wakeRunId: 905,
    });
    const localFailure = markFailureDispatchLocalFailure(root, fourth.fingerprint, {
      now: '2026-10-24T13:42:00Z', reason: 'local pre-POST invocation failed',
      wakeRunId: 905,
    });
    assert.equal(localFailure.state.dispatch_intent.status, 'pending');
    assert.equal(localFailure.state.last_decision.action, 'LOCAL_FAILURE_RETRYABLE');
    assert.ok(Date.parse(localFailure.state.lease_expires_at) > Date.parse('2026-10-24T13:42:00Z'));
    // An orphan immutable state version is never overwritten silently.
    const digest = fourth.fingerprint.slice(5);
    const nextVersionPath = path.join(root, 'e2e-failures', digest, 'states', '00000000.json');
    assert.equal(fs.existsSync(nextVersionPath), false);
    const currentHead = JSON.parse(fs.readFileSync(
      path.join(root, 'e2e-failures', digest, 'head.json'), 'utf8'));
    const orphan = { ...JSON.parse(fs.readFileSync(path.join(root, currentHead.path), 'utf8')),
      version: currentHead.version + 1, last_decision: {
        action: 'BLOCKED', reason: 'orphan', at: '2026-10-24T13:43:00Z' } };
    fs.writeFileSync(path.join(root, 'e2e-failures', digest, 'states',
      String(currentHead.version + 1).padStart(8, '0') + '.json'), bytes(orphan));
    assert.throws(() => markFailureDispatchAttempt(root, fourth.fingerprint, {
      now: '2026-10-24T13:44:00Z', wakeRunId: 906,
    }), /immutable ledger collision|stale ledger CAS version/);
    // A later observation of the same fingerprint during a durable retry must
    // join the existing attempt state, not rebuild a fresh claim that loses the
    // failed-run history and the reconcile intent.
    const retryObservation = { ...observation,
      source: { ...observation.source, run_id: 604, completed_at: '2026-10-24T16:00:00Z' },
      results: [{ ...observation.results[0], test_id: 'terminal-retry-observation',
        assertion_code: 'expected durable retry observation',
        stable_frame: 'web/src/terminal/Retry.spec.ts:44',
        affected_invariant: 'terminal-retry-observation' }] };
    const fifth = recordE2EFailureObservation(root, retryObservation,
      { now: '2026-10-24T16:01:00Z' });
    assert.equal(fifth.status, 'ANALYSIS_CLAIMED');
    markFailureDispatchAttempt(root, fifth.fingerprint, {
      now: '2026-10-24T16:02:00Z', wakeRunId: 910,
    });
    recordFailureDispatchCommitted(root, fifth.fingerprint, {
      now: '2026-10-24T16:03:00Z', runId: 811, runAttempt: 1, wakeRunId: 910,
    });
    markFailureAnalysisRetryable(root, fifth.fingerprint, {
      now: '2026-10-24T16:04:00Z', reason: 'analysis run ended failure',
      runId: 811, runAttempt: 1, wakeRunId: 910,
    });
    markFailureDispatchAttempt(root, fifth.fingerprint, {
      now: '2026-10-24T16:20:00Z', wakeRunId: 911, reason: 'retry after backoff',
    });
    const ambiguousRetry = markFailureDispatchAmbiguous(root, fifth.fingerprint, {
      now: '2026-10-24T16:21:00Z', wakeRunId: 911,
    });
    assert.equal(ambiguousRetry.state.dispatch_intent.status, 'reconcile');
    const rejoined = recordE2EFailureObservation(root, retryObservation,
      { now: '2026-10-24T16:30:00Z' });
    assert.equal(rejoined.status, 'ANALYSIS_CLAIMED');
    const rejoinedHead = JSON.parse(fs.readFileSync(path.join(root, 'e2e-failures',
      fifth.fingerprint.slice(5), 'head.json'), 'utf8'));
    const rejoinedState = JSON.parse(fs.readFileSync(path.join(root, rejoinedHead.path), 'utf8'));
    assert.equal(rejoinedState.version, ambiguousRetry.state.version + 1);
    assert.equal(rejoinedState.status, 'retryable_failure');
    assert.equal(rejoinedState.dispatch_intent.status, 'reconcile');
    assert.equal(rejoinedState.dispatch_intent.attempts, 2);
    assert.equal(rejoinedState.dispatch_run, null);
    assert.equal(rejoinedState.last_failed_run.run_id, 811);
    assert.equal(rejoinedState.last_decision.action, 'DISPATCH_UNCERTAIN');
    assert.equal(rejoinedState.latest_observation.run_id, 604);
    assert.equal(rejoinedState.first_source.run_id, 604);
    console.log('e2e-failure-ledger self-test: PASS');
  } finally { fs.rmSync(root, { recursive: true, force: true }); }
}
if (process.argv[1]?.endsWith('e2e-failure-ledger.mjs')) {
  try { if (process.argv[2] !== 'self-test') throw new Error('usage: self-test'); selfTest(); }
  catch (error) { console.error('e2e-failure-ledger: ' + error.message); process.exitCode = 2; }
}
