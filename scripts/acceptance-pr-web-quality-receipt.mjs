#!/usr/bin/env node
// Trusted-main PR Acceptance proof boundary for explicitly required Web tests.
// Model prose/test source is never evidence that a GitHub Quality Gate executed.
import {observedAtomicGateJobs,observedSealedQualityPlan,readQualityAttemptJobs,readQualifiedQualityAttemptJobs} from './evidence/quality-attempt.mjs';
import {completeAttemptJobs} from './evidence/reader.mjs';
import assert from 'node:assert/strict';
import {readSuite} from '../gates/lib/catalog.mjs';
import {fileURLToPath} from 'node:url';
import { execFileSync } from 'node:child_process';

const REPO = 'BestNathan/nession';
const WORKFLOW = '.github/workflows/ci-quality.yml';
const SHA = /^[a-f0-9]{40}$/i;
const GATE_STEP = 'Verify Web and design Gates';
const RUST_STEP = 'Verify Rust and Acceptance Gates';
const CHECK_STEP = 'Enforce applicable Quality results at the stable check name';

// A criterion can require executed Web Quality in two explicit ways:
// (1) its own text demands integration-test/Gate execution;
// (2) the Issue's scoped SCN-01 mapping explicitly binds that SC to Web
// unit-test CI and an independent exact-head CI receipt as a Pass condition.
// Merely mentioning a test file or policy is never an execution obligation.
// One classifier owns both, not a separate CI/Acceptance test catalog.
export function requiresWebIntegrationExecution(criterion, issueBody = '') {
  const text = String(criterion?.text ?? '');
  if (!/\bweb\b|\bchromium\b|\.tsx\b|web-test-integration/i.test(String(issueBody))) return false;
  const executedTest = /\bintegration[ -]+tests?\s+(?:records?|checks?|verifies?|asserts?|runs?|executes?|passes?|covers?|fails?)\b|\b(?:run|execute|pass|verify)\s+(?:the\s+)?(?:deterministic\s+)?(?:web\s+)?integration[ -]+tests?\b/i.test(text);
  // #3528 SC-02 says the commit "passes the source-aligned Web
  // Integration/Quality check", not "an integration test records ...".
  // This is also an executable exact-head obligation, unlike policy text
  // which merely describes when a future criterion may be accepted.
  const gateResult = /\b(?:pass(?:es|ed)?|succeed(?:s|ed)?|complete(?:s|d)?|execut(?:e|ed)|verif(?:y|ies))\b.{0,130}\b(?:web-test-integration|web[ -]+integration(?:\/quality)?|web[ -]+quality)\b/i.test(text) ||
    /\b(?:web-test-integration|web[ -]+integration\/quality)\b.{0,100}\b(?:pass(?:ed)?|success|successful|green|completed|executed)\b/i.test(text);
  // #3552 / #3433: unit-test-backed behavior SCs often describe WHAT must
  // happen, while their SCN-01 mapping states HOW Pass is proved. This
  // mandatory, criterion-specific receipt contract cannot be replaced by
  // model inspection of source/test assertions. Keep the match narrow:
  // the same mapping line must name the SC, SCN-01, Web unit-test CI, and
  // an independent exact-SHA CI receipt REQUIRED for Pass.
  // Only the Issue's own SC → scenario mapping can bind mandatory CI
  // execution. Quoted contracts in Description/Reproduction (such as #3433
  // cited by #3552) describe *another* Requirement and must not bind this one.
  const mappingLines = [];
  let inMapping = false;
  for (const line of String(issueBody).split(/\r?\n/)) {
    if (/^\s*(?:#{1,6}\s+|\*\*)SC\s*(?:→|->)\s*scenario\s+mapping\b/i.test(line)) {
      inMapping = true;
    } else if (inMapping && /^\s*#{1,6}\s+/.test(line)) {
      inMapping = false;
    }
    if (inMapping) mappingLines.push(line);
  }
  const requiredUnitReceipt = /^SC-\d{2,}$/.test(String(criterion?.criterion ?? '')) &&
    mappingLines.some(line =>
      (line.match(/\bSC-\d{2,}\b/g) ?? []).includes(criterion.criterion) &&
      /\bSCN-01\b/.test(line) &&
      /\bWeb\s+unit[- ]test\s+CI\b/i.test(line) &&
      /\b(?:independent\s+)?exact[- ]SHA\s+CI\s+receipts?\s+(?:are\s+)?required\s+for\s+Pass\b/i.test(line));
  return executedTest || gateResult || requiredUnitReceipt;
}

function positiveInteger(value) {
  return Number.isSafeInteger(value) && value > 0;
}

// Keep the original Web assertion's full named Gate group. A Rust execution
// receipt covers the canonical Rust Quality profile, including coverage. An
// atomic run lacking those Gates remains useful aggregate evidence only.
const suiteRoot=fileURLToPath(new URL('../',import.meta.url));
const webExecutionIds=['design-system-full','web-eslint','web-typecheck','web-test-unit','web-test-integration'];
const INVENTORY_QUALITY_GATES = Object.freeze([
  'run-store-inventory',
  'test-isolation',
  'test-isolation-selftest',
  'websocket-route-inventory',
]);
const GATE_ID = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;
function validAtomicExecution(receipt,ids) {
  return /^[a-f0-9]{64}$/.test(receipt.plan_digest ?? '') &&
    positiveInteger(receipt.verifier_job_id) && Array.isArray(receipt.gate_jobs) &&
    receipt.gate_jobs.length===ids.length &&
    ids.every(id=>receipt.gate_jobs.filter(g=>g.id===id && positiveInteger(g.jobId)).length===1);
}
function sameIdList(actual, expected) {
  return Array.isArray(actual) && actual.length === expected.length &&
    actual.every((id, index) => id === expected[index]);
}
function atomicObservation(run,payload) {
  try { return observedAtomicGateJobs(run,payload.jobs); }
  catch (error) { return {reason:'Atomic execution evidence unavailable: '+error.message}; }
}
function atomicFields(observation,ids) {
  const gate_jobs=observation.gates.filter(g=>ids.includes(g.id));
  if (!ids.length || gate_jobs.length !== ids.length) return null;
  return {plan_digest:observation.digest,verifier_job_id:observation.verifierId,gate_jobs};
}
export function validWebQualityReceipt(receipt, sha) {
  return Boolean(receipt && SHA.test(String(sha)) &&
    ((receipt.kind === 'pr_web_quality_execution_v1' && receipt.web_gate_step === GATE_STEP) ||
     (receipt.kind === 'pr_web_quality_execution_v2' && validAtomicExecution(receipt,webExecutionIds))) &&
    receipt.repository === REPO && receipt.workflow === WORKFLOW &&
    receipt.head_sha === sha && receipt.result === 'success' &&
    positiveInteger(receipt.run_id) && positiveInteger(receipt.run_attempt) &&
    positiveInteger(receipt.web_tests_job_id) &&
    positiveInteger(receipt.web_check_job_id) &&
    receipt.web_check_step === CHECK_STEP);
}

export function validRustQualityReceipt(receipt, sha, criterion = null) {
  if (!receipt || !SHA.test(String(sha)) ||
      receipt.repository !== REPO || receipt.workflow !== WORKFLOW ||
      receipt.head_sha !== sha || receipt.result !== 'success' ||
      !positiveInteger(receipt.run_id) || !positiveInteger(receipt.run_attempt) ||
      !positiveInteger(receipt.rust_job_id)) {
    return false;
  }
  const qualityRust = readSuite(suiteRoot, 'quality-rust');
  if (receipt.kind === 'pr_rust_quality_execution_v1') {
    return receipt.rust_gate_step === RUST_STEP;
  }
  if (receipt.kind === 'pr_rust_quality_execution_v2') {
    return validAtomicExecution(receipt, qualityRust);
  }
  if (receipt.kind === 'pr_rust_affected_quality_execution_v1') {
    if (!criterion || !requiresAffectedRustQuality(criterion)) return false;
    if (!SHA.test(String(receipt.base_sha ?? '')) || !SHA.test(String(receipt.policy_sha ?? ''))) {
      return false;
    }
    if (!Array.isArray(receipt.selected_ids) || !receipt.selected_ids.length ||
        receipt.selected_ids.some(id => !GATE_ID.test(String(id))) ||
        new Set(receipt.selected_ids).size !== receipt.selected_ids.length) {
      return false;
    }
    if (!validAtomicExecution(receipt, receipt.selected_ids)) return false;
    const expectedRust = receipt.selected_ids.filter(id => qualityRust.includes(id));
    if (!expectedRust.length || !sameIdList(receipt.rust_selected_ids, expectedRust)) return false;
    const expectedInventory = receipt.selected_ids.filter(id => INVENTORY_QUALITY_GATES.includes(id));
    if (!sameIdList(receipt.inventory_selected_ids, expectedInventory)) return false;
    if (requiresInventoryQuality(criterion) && !expectedInventory.length) return false;
    return true;
  }
  return false;
}

function successfulJob(jobs, name, step, run, attempt) {
  const matches = jobs.filter(job => job?.name === name);
  if (matches.length !== 1) return { reason: name + ' job is missing or ambiguous' };
  const job = matches[0];
  if (job.run_id !== run.id ||
      (job.run_attempt != null && job.run_attempt !== attempt)) {
    return { reason: name + ' job has wrong run/attempt identity' };
  }
  if (job.status !== 'completed' || job.conclusion !== 'success') {
    return { reason: name + ' job is ' + String(job.status ?? 'missing') +
      '/' + String(job.conclusion ?? 'pending') };
  }
  if (!positiveInteger(job.id) || !Array.isArray(job.steps)) {
    return { reason: name + ' job has no verifiable steps' };
  }
  const steps = job.steps.filter(item => item.name === step);
  if (steps.length !== 1 || steps[0].status !== 'completed' ||
      steps[0].conclusion !== 'success') {
    return { reason: name + ' required step ' + step + ' has not passed' };
  }
  return { id: job.id };
}

// Pure attestation: callers supply GitHub REST run/job observations obtained
// using read-only trusted-main credentials, never from the PR or model.
function matchingQualityRuns(runs, sha) {
  return (Array.isArray(runs) ? runs : []).filter(run =>
    run?.name === 'CI / Quality Gate' &&
    [WORKFLOW, WORKFLOW + '@refs/heads/main'].includes(run.path) &&
    run.event === 'pull_request' && run.head_sha === sha &&
    run.repository?.full_name === REPO &&
    run.head_repository?.full_name === REPO &&
    positiveInteger(run.id) && positiveInteger(run.run_attempt))
    .sort((a, b) => String(b.created_at ?? '').localeCompare(String(a.created_at ?? '')) ||
      b.id - a.id);
}

export function requiresPrToolingEvidence(context) {
  // SCN-05 is the existing CI/GitHub-governance proof scenario. Only
  // criteria that explicitly concern Gate/CI execution ask for this receipt.
  // It documents tested tooling, never a successful Web integration run.
  return context?.stage === 'pr' &&
    /\bSCN-05\b/.test(String(context.requirement_body ?? '')) &&
    (context.criteria ?? []).some(item =>
      /\b(?:CI|Quality|Gate|workflow|test)\b/i.test(String(item.text ?? '')));
}

// #4231: a web-check-only PR path-scopes `web-tests` to completed/skipped, so
// `pr_web_quality` correctly refuses it as execution proof. A criterion may
// instead explicitly make the authenticated aggregate exact-head Quality
// receipt its proof; activation is opt-in by exact text so ordinary PR SCs
// never receive the aggregate as a proxy for executed test evidence.
export function requiresPrRequiredQualityEvidence(context) {
  if (context?.stage !== 'pr') return false;
  return (context.criteria ?? []).some(item =>
    /\baggregate\s+`?pr_required_quality`?\s+receipt\b/i.test(String(item.text ?? '')));
}

// A PR-stage criterion can make the exact-head Rust Quality job its own
// proof obligation ("Exact-head Rust coverage/Quality ... completes
// successfully", #3584 SC-02). The obligation is deliberately narrow: the
// same criterion must name Rust, an exact head/SHA, a Quality/coverage/CI/
// test boundary, and an execution outcome. Merely mentioning Rust source or
// a policy narrative never activates collection.
export function requiresExactHeadRustQuality(criterion) {
  const text = String(criterion?.text ?? '');
  // All four parts of the obligation must be stated about the same Rust
  // execution. Independent whole-text matches across a multi-sentence SC made
  // unrelated words such as "Rust", "Exact SHA" and "green" activate the
  // exact-head Rust Quality receipt requirement (#5312 SC-06).
  return text.split(/(?<=[.!?])\s+/).some(sentence =>
    /\brust\b/i.test(sentence) &&
    /\b(?:exact[- ]head|exact[- ]sha|pr[- ]head|head[- ]sha)\b/i.test(sentence) &&
    /\b(?:quality|coverage|ci|test|gate)\b/i.test(sentence) &&
    /\b(?:pass(?:es|ed)?|succeed(?:s|ed)?|complete(?:s|d)?|execut(?:e|ed)|run(?:s|ning)?|green)\b/i.test(sentence));
}

export function requiresAffectedRustQuality(criterion) {
  const text = String(criterion?.text ?? '');
  return text.split(/(?<=[.!?])\s+/).some(sentence =>
    /\brust\b/i.test(sentence) &&
    /\b(?:exact[- ]head|exact[- ]sha|pr[- ]head|head[- ]sha)\b/i.test(sentence) &&
    /\b(?:quality|coverage|ci|test|gate)\b/i.test(sentence) &&
    /\b(?:pass(?:es|ed)?|succeed(?:s|ed)?|complete(?:s|d)?|execut(?:e|ed)|run(?:s|ning)?|green)\b/i.test(sentence) &&
    /\b(?:all\s+(?:affected|applicable)|(?:affected|applicable)\s+(?:rust|inventory|quality))\b/i.test(sentence) &&
    !/\b(?:full[- ]profile|quality-rust|all\s+rust\s+quality|rust\s+coverage)\b/i.test(sentence));
}

function requiresInventoryQuality(criterion) {
  const text = String(criterion?.text ?? '');
  return text.split(/(?<=[.!?])\s+/).some(sentence =>
    /\brust\b/i.test(sentence) &&
    /\binventory\b/i.test(sentence) &&
    /\b(?:exact[- ]head|exact[- ]sha|pr[- ]head|head[- ]sha)\b/i.test(sentence));
}

export function requiresPrRustQualityEvidence(context) {
  return context?.stage === 'pr' &&
    (context.criteria ?? []).some(requiresExactHeadRustQuality);
}

export function attestPrWebQuality(sha, runsPayload, jobsPayload) {
  if (!SHA.test(String(sha))) throw new Error('exact PR HEAD SHA is required');
  if (!Array.isArray(runsPayload?.workflow_runs)) {
    return { status: 'pending', reason: 'Quality workflow run listing unavailable' };
  }
  const matching = matchingQualityRuns(runsPayload.workflow_runs, sha);
  if (!matching.length) {
    return { status: 'pending', reason: 'no authenticated exact-HEAD PR Quality run' };
  }
  // A new run/attempt supersedes an earlier one; never borrow an earlier
  // successful attempt while its rerun is still pending or has failed.
  const run = matching[0];
  if (!completeAttemptJobs(jobsPayload)) {
    return { status: 'pending', reason: 'exact-attempt Quality jobs unavailable/incomplete' };
  }
  const atomic=atomicObservation(run,jobsPayload);
  if (atomic) {
    if (atomic.reason) return {status:'pending',reason:atomic.reason};
    const fields=atomicFields(atomic,webExecutionIds);
    const web=successfulJob(jobsPayload.jobs,'web-tests','Confirm selected Web Gate outcomes',run,run.run_attempt);
    const check=successfulJob(jobsPayload.jobs,'web-check',CHECK_STEP,run,run.run_attempt);
    if (!fields || !web.id || !check.id) return {status:'pending',reason:'Required exact-head Web Gate group has not executed'};
    return {status:'pass',receipt:{kind:'pr_web_quality_execution_v2',repository:REPO,workflow:WORKFLOW,
      head_sha:sha,result:'success',run_id:run.id,run_attempt:run.run_attempt,web_tests_job_id:web.id,
      web_check_job_id:check.id,web_check_step:CHECK_STEP,...fields}};
  }
  const web = successfulJob(jobsPayload.jobs, 'web-tests', GATE_STEP, run, run.run_attempt);
  const check = successfulJob(jobsPayload.jobs, 'web-check', CHECK_STEP, run, run.run_attempt);
  if (!web.id || !check.id) {
    const reason = [web.reason, check.reason].filter(Boolean).join('; ');
    const failed = jobsPayload.jobs.some(job =>
      ['web-tests','web-check'].includes(job.name) &&
      job.status === 'completed' &&
      ['failure','timed_out','cancelled','skipped'].includes(job.conclusion));
    return { status: failed ? 'fail' : 'pending', reason };
  }
  return {
    status: 'pass',
    receipt: {
      kind: 'pr_web_quality_execution_v1',
      repository: REPO,
      workflow: WORKFLOW,
      head_sha: sha,
      result: 'success',
      run_id: run.id,
      run_attempt: run.run_attempt,
      web_tests_job_id: web.id,
      web_check_job_id: check.id,
      web_gate_step: GATE_STEP,
      web_check_step: CHECK_STEP,
    },
  };
}

function githubJson(path) {
  return JSON.parse(execFileSync('gh', ['api', path], {
    encoding: 'utf8', timeout: 20000, maxBuffer: 32 * 1024 * 1024,
    stdio: ['ignore', 'pipe', 'pipe'],
  }));
}

export function collectPrWebQuality(sha, request = githubJson) {
  if (!SHA.test(String(sha))) throw new Error('exact PR HEAD SHA is required');
  try {
    const q = new URLSearchParams({ head_sha: sha, event: 'pull_request', per_page: '25' });
    const runs = request('/repos/' + REPO + '/actions/workflows/ci-quality.yml/runs?' + q);
    if (!Array.isArray(runs?.workflow_runs)) {
      return { status: 'pending', reason: 'GitHub Quality run listing unavailable' };
    }
    const candidates = matchingQualityRuns(runs.workflow_runs, sha);
    if (!candidates.length) return attestPrWebQuality(sha, runs, null);
    const run = candidates[0];
    const jobs = readQualityAttemptJobs(request, run, '/repos/' + REPO + '/actions/runs/' + run.id +
      '/attempts/' + run.run_attempt + '/jobs?per_page=100');
    return attestPrWebQuality(sha, runs, jobs);
  } catch (error) {
    console.error('Trusted PR Quality readback failed:', error instanceof Error ? error.message : String(error));
    return { status: 'pending', reason: 'authenticated GitHub Quality readback unavailable' };
  }
}


// This second typed receipt comes from the SAME PR Quality run selector as
// Web execution proof. It attests the canonical tooling self-test suite for
// CI-governance SCs (SCN-05). A skipped web-tests job is not promoted to Pass.
export function attestPrToolingQuality(sha, runsPayload, jobsPayload) {
  if (!SHA.test(String(sha))) throw new Error('exact PR HEAD SHA is required');
  const matching = matchingQualityRuns(runsPayload?.workflow_runs, sha);
  if (!matching.length) {
    return { status: 'pending', reason: 'no authenticated exact-HEAD PR Quality run' };
  }
  const run = matching[0];
  if (run.status !== 'completed' || run.conclusion !== 'success') {
    return { status: run.status === 'completed' ? 'fail' : 'pending',
      reason: 'Quality workflow is ' + String(run.status ?? 'unknown') +
        '/' + String(run.conclusion ?? 'pending') };
  }
  if (!completeAttemptJobs(jobsPayload)) {
    return { status: 'pending', reason: 'exact-attempt Quality job evidence unavailable' };
  }
  const atomic=atomicObservation(run,jobsPayload);
  if (atomic) {
    if (atomic.reason) return {status:'pending',reason:atomic.reason};
    const suite=readSuite(suiteRoot,'quality-tooling');
    const ids=atomic.gates.map(g=>g.id).filter(id=>suite.includes(id));
    const fields=atomicFields(atomic,ids);
    const tooling=successfulJob(jobsPayload.jobs,'tooling-check','Confirm selected tooling Gate outcomes',run,run.run_attempt);
    const check=successfulJob(jobsPayload.jobs,'web-check',CHECK_STEP,run,run.run_attempt);
    if (!fields || !tooling.id || !check.id) return {status:'pending',reason:'No authenticated tooling Gate execution'};
    return {status:'pass',receipt:{kind:'pr_tooling_quality_execution_v2',repository:REPO,workflow:WORKFLOW,
      head_sha:sha,result:'success',run_id:run.id,run_attempt:run.run_attempt,tooling_job_id:tooling.id,
      aggregate_job_id:check.id,aggregate_step:CHECK_STEP,...fields}};
  }
  const tooling = successfulJob(jobsPayload.jobs, 'tooling-check',
    'Verify repository tooling Gates', run, run.run_attempt);
  const aggregate = successfulJob(jobsPayload.jobs, 'web-check',
    CHECK_STEP, run, run.run_attempt);
  if (!tooling.id || !aggregate.id) {
    // A path-scoped Quality job that was skipped is NOT APPLICABLE to this
    // exact-head change (for example a Rust-only PR whose tooling Gates were
    // not selected). It is not a failure, and must not be reported as one.
    // The aggregate `web-check` is unconditional, so its skip stays a failure.
    const skippedTooling = jobsPayload.jobs.some(job =>
      job.name === 'tooling-check' && job.status === 'completed' &&
      job.conclusion === 'skipped');
    const reason = [tooling.reason, aggregate.reason].filter(Boolean).join('; ') +
      (skippedTooling && !tooling.id
        ? ' (tooling Gates were not applicable to the exact-head change)' : '');
    const fail = jobsPayload.jobs.some(job =>
      ['tooling-check', 'web-check'].includes(job.name) &&
      job.status === 'completed' &&
      (['failure', 'timed_out', 'cancelled'].includes(job.conclusion) ||
        (job.name === 'web-check' && job.conclusion === 'skipped')));
    return { status: fail ? 'fail' : 'pending', reason };
  }
  return { status: 'pass', receipt: {
    kind: 'pr_tooling_quality_execution_v1', repository: REPO,
    workflow: WORKFLOW, head_sha: sha,
    run_id: run.id, run_attempt: run.run_attempt, result: 'success',
    tooling_job_id: tooling.id, aggregate_job_id: aggregate.id,
    tooling_gate_step: 'Verify repository tooling Gates',
    aggregate_step: CHECK_STEP,
    note: 'Verified Quality tooling Gates only; not a Web integration test receipt',
  }};
}

export function collectPrToolingQuality(sha, request = githubJson) {
  if (!SHA.test(String(sha))) throw new Error('exact PR HEAD SHA is required');
  try {
    const q = new URLSearchParams({head_sha: sha, event: 'pull_request', per_page: '25'});
    const runs = request('/repos/' + REPO + '/actions/workflows/ci-quality.yml/runs?' + q);
    const candidate = matchingQualityRuns(runs?.workflow_runs, sha)[0];
    const jobs = candidate ? readQualityAttemptJobs(request, candidate, '/repos/' + REPO + '/actions/runs/' + candidate.id +
      '/attempts/' + candidate.run_attempt + '/jobs?per_page=100') : null;
    return attestPrToolingQuality(sha, runs, jobs);
  } catch (error) {
    console.error('Trusted PR tooling Quality readback failed:',
      error instanceof Error ? error.message : String(error));
    return { status: 'pending', reason: 'authenticated GitHub tooling Quality readback unavailable' };
  }
}

// A third typed receipt from the SAME exact-attempt PR Quality run selector.
// It attests that the canonical Rust Quality job (including the Rust
// coverage Gate owned by `--suite quality-rust`) actually executed and
// passed at the exact PR head. A skipped rust-check proves inapplicability,
// never execution; a failed/cancelled one is a real fail.
export function attestPrRustQuality(sha, runsPayload, jobsPayload) {
  if (!SHA.test(String(sha))) throw new Error('exact PR HEAD SHA is required');
  const matching = matchingQualityRuns(runsPayload?.workflow_runs, sha);
  if (!matching.length) {
    return { status: 'pending', reason: 'no authenticated exact-HEAD PR Quality run' };
  }
  const run = matching[0];
  if (run.status !== 'completed' || run.conclusion !== 'success') {
    return { status: run.status === 'completed' ? 'fail' : 'pending',
      reason: 'Quality workflow is ' + String(run.status ?? 'unknown') +
        '/' + String(run.conclusion ?? 'pending') };
  }
  if (!completeAttemptJobs(jobsPayload)) {
    return { status: 'pending', reason: 'exact-attempt Quality job evidence unavailable' };
  }
  const atomic=atomicObservation(run,jobsPayload);
  if (atomic) {
    if (atomic.reason) return {status:'pending',reason:atomic.reason};
    const qualityRust = readSuite(suiteRoot,'quality-rust');
    const fields=atomicFields(atomic,qualityRust);
    const rust=successfulJob(jobsPayload.jobs,'rust-check','Confirm selected Rust Gate outcomes',run,run.run_attempt);
    if (fields && rust.id) {
      return {status:'pass',receipt:{kind:'pr_rust_quality_execution_v2',repository:REPO,workflow:WORKFLOW,
        head_sha:sha,result:'success',run_id:run.id,run_attempt:run.run_attempt,rust_job_id:rust.id,...fields}};
    }
    if (rust.id) {
      let sealed = null;
      try { sealed = observedSealedQualityPlan(run, jobsPayload.jobs); }
      catch { sealed = null; }
      if (sealed && sealed.flags?.rust === true && sealed.digest === atomic.digest &&
          Array.isArray(sealed.selectedIds) && sealed.selectedIds.length > 0 &&
          new Set(sealed.selectedIds).size === sealed.selectedIds.length) {
        const selectedFields = atomicFields(atomic, sealed.selectedIds);
        const rustSelectedIds = sealed.selectedIds.filter(id => qualityRust.includes(id));
        const inventorySelectedIds = sealed.selectedIds.filter(id => INVENTORY_QUALITY_GATES.includes(id));
        if (selectedFields && selectedFields.gate_jobs.length === atomic.gates.length &&
            rustSelectedIds.length > 0) {
          return {status:'pass',receipt:{
            kind:'pr_rust_affected_quality_execution_v1',repository:REPO,workflow:WORKFLOW,
            head_sha:sha,base_sha:sealed.base,policy_sha:sealed.policySha,result:'success',
            run_id:run.id,run_attempt:run.run_attempt,rust_job_id:rust.id,
            selected_ids:[...sealed.selectedIds],rust_selected_ids:rustSelectedIds,
            inventory_selected_ids:inventorySelectedIds,...selectedFields}};
        }
      }
    }
    return {status:'pending',reason:'Required exact-head Rust Quality profile has not executed'};
  }
  const rust = successfulJob(jobsPayload.jobs, 'rust-check', RUST_STEP,
    run, run.run_attempt);
  if (!rust.id) {
    const rustJobs = jobsPayload.jobs.filter(job => job?.name === 'rust-check');
    const failed = rustJobs.some(job => job.status === 'completed' &&
      ['failure', 'timed_out', 'cancelled'].includes(job.conclusion));
    const skipped = rustJobs.some(job => job.status === 'completed' &&
      job.conclusion === 'skipped');
    return { status: failed ? 'fail' : 'pending',
      reason: rust.reason +
        (skipped ? ' (Rust Quality was not applicable to the exact-head change)' : '') };
  }
  return { status: 'pass', receipt: {
    kind: 'pr_rust_quality_execution_v1', repository: REPO,
    workflow: WORKFLOW, head_sha: sha,
    run_id: run.id, run_attempt: run.run_attempt, result: 'success',
    rust_job_id: rust.id, rust_gate_step: RUST_STEP,
    note: 'Verified exact-head Rust Quality execution only; not a Web or tooling receipt',
  }};
}

export function collectPrRustQuality(sha, request = githubJson) {
  if (!SHA.test(String(sha))) throw new Error('exact PR HEAD SHA is required');
  try {
    const q = new URLSearchParams({head_sha: sha, event: 'pull_request', per_page: '25'});
    const runs = request('/repos/' + REPO + '/actions/workflows/ci-quality.yml/runs?' + q);
    const candidate = matchingQualityRuns(runs?.workflow_runs, sha)[0];
    const jobs = candidate ? readQualityAttemptJobs(request, candidate, '/repos/' + REPO + '/actions/runs/' + candidate.id +
      '/attempts/' + candidate.run_attempt + '/jobs?per_page=100') : null;
    return attestPrRustQuality(sha, runs, jobs);
  } catch (error) {
    console.error('Trusted PR Rust Quality readback failed:',
      error instanceof Error ? error.message : String(error));
    return { status: 'pending', reason: 'authenticated GitHub Rust Quality readback unavailable' };
  }
}

export function enforcePrWebQuality(context, normalized) {
  if (context.stage !== 'pr') return normalized;
  const required = new Set((context.criteria ?? [])
    .filter(item => requiresWebIntegrationExecution(item, context.requirement_body))
    .map(item => item.criterion));
  if (!required.size) return normalized;
  const observation = context.pr_web_quality;
  const receipt = observation?.status === 'pass' &&
    validWebQualityReceipt(observation.receipt, context.target_ref)
    ? observation.receipt : null;
  const criteria = normalized.criteria.map(item => {
    if (!required.has(item.criterion) || item.result !== 'Pass') return item;
    if (!receipt) {
      return {
        ...item, result: 'Pending',
        summary: 'Required exact-HEAD Web integration execution not verified: ' +
          String(observation?.reason ?? 'missing authenticated Quality Gate receipt').slice(0,240),
        evidence: [{ type: 'quality-gate', value: 'Pending: required Web Gate is not completed successfully at ' +
          context.target_ref }],
      };
    }
    return { ...item, evidence: [...item.evidence, {
      type: 'quality-gate',
      value: 'CI / Quality Gate run ' + receipt.run_id + '/' + receipt.run_attempt +
        ' head ' + receipt.head_sha + ' web-tests job ' + receipt.web_tests_job_id +
        ' web-check job ' + receipt.web_check_job_id + ': succeeded',
    }] };
  });
  return {
    ...normalized, criteria,
    ...(receipt ? { pr_web_quality_receipt: receipt } : {}),
  };
}

export function enforcePrRustQuality(context, normalized) {
  if (context.stage !== 'pr') return normalized;
  const requiredById = new Map((context.criteria ?? [])
    .filter(requiresExactHeadRustQuality)
    .map(item => [item.criterion, item]));
  if (!requiredById.size) return normalized;
  const observation = context.pr_rust_quality;
  let acceptedReceipt = null;
  const criteria = normalized.criteria.map(item => {
    const criterion = requiredById.get(item.criterion);
    if (!criterion || item.result !== 'Pass') return item;
    const receipt = observation?.status === 'pass' &&
      validRustQualityReceipt(observation.receipt, context.target_ref, criterion)
      ? observation.receipt : null;
    if (!receipt) {
      const reason = observation?.status === 'pass' &&
        observation.receipt?.kind === 'pr_rust_affected_quality_execution_v1'
        ? (requiresAffectedRustQuality(criterion)
          ? 'sealed affected Rust/inventory Quality receipt does not satisfy criterion requirements'
          : 'Required exact-head Rust Quality profile has not executed')
        : String(observation?.reason ?? 'missing authenticated Quality Gate receipt');
      return {
        ...item, result: 'Pending',
        summary: 'Required exact-HEAD Rust Quality execution not verified: ' + reason.slice(0,240),
        evidence: [{ type: 'quality-gate', value: 'Pending: required Rust Quality job is not completed successfully at ' +
          context.target_ref }],
      };
    }
    acceptedReceipt = receipt;
    return { ...item, evidence: [...item.evidence, {
      type: 'quality-gate',
      value: 'CI / Quality Gate run ' + receipt.run_id + '/' + receipt.run_attempt +
        ' head ' + receipt.head_sha + ' rust-check job ' + receipt.rust_job_id + ': succeeded',
    }] };
  });
  return {
    ...normalized, criteria,
    ...(acceptedReceipt ? { pr_rust_quality_receipt: acceptedReceipt } : {}),
  };
}


// #4146: a model-approved SC is not a Quality-qualified source. This is the
// canonical, all-PR gate over the SAME read-only exact-HEAD Quality source
// already used by the more specific Web/Tooling/Rust execution receipts.
// Path-scoped skips are recorded as inapplicable, never called executed.
const REQUIRED_QUALITY_JOBS = Object.freeze([
  ['instruction-check', 'Verify canonical repository instruction graph'],
  ['workflow-check', 'Validate workflow taxonomy and references'],
  ['rust-check', RUST_STEP],
  ['tooling-check', 'Verify repository tooling Gates'],
  ['web-tests', GATE_STEP],
]);

export function validPrRequiredQualityReceipt(receipt, sha) {
  return Boolean(receipt && SHA.test(String(sha)) &&
    receipt.kind === 'pr_required_quality_v1' &&
    receipt.repository === REPO && receipt.workflow === WORKFLOW &&
    receipt.head_sha === sha && receipt.result === 'success' &&
    positiveInteger(receipt.run_id) && positiveInteger(receipt.run_attempt) &&
    positiveInteger(receipt.scope_job_id) &&
    positiveInteger(receipt.web_check_job_id) &&
    receipt.scope_step === 'Classify the exact PR or main-push change' &&
    receipt.web_check_step === CHECK_STEP &&
    receipt.job_outcomes && typeof receipt.job_outcomes === 'object' &&
    REQUIRED_QUALITY_JOBS.every(([name]) =>
      ['success', 'skipped'].includes(receipt.job_outcomes[name])));
}

export function attestPrRequiredQuality(sha, runsPayload, jobsPayload) {
  if (!SHA.test(String(sha))) throw new Error('exact PR HEAD SHA is required');
  const run = matchingQualityRuns(runsPayload?.workflow_runs, sha)[0];
  if (!run) return { status: 'pending', reason: 'no authenticated exact-HEAD PR Quality run' };
  if (run.status !== 'completed' || run.conclusion !== 'success') {
    return { status: run.status === 'completed' ? 'fail' : 'pending',
      reason: 'exact-HEAD Quality run ' + run.id + '/' + run.run_attempt +
        ' is ' + String(run.status ?? 'unknown') + '/' +
        String(run.conclusion ?? 'pending') };
  }
  if (!completeAttemptJobs(jobsPayload)) {
    return { status: 'pending', reason: 'exact-attempt Quality job listing incomplete' };
  }
  const jobs = jobsPayload.jobs;
  const scopeStep = 'Classify the exact PR or main-push change';
  const scope = successfulJob(jobs, 'scope', scopeStep, run, run.run_attempt);
  const aggregate = successfulJob(jobs, 'web-check', CHECK_STEP, run, run.run_attempt);
  if (!scope.id || !aggregate.id) {
    return { status: 'pending',
      reason: [scope.reason, aggregate.reason].filter(Boolean).join('; ') };
  }
  const atomic=atomicObservation(run,jobsPayload);
  if (atomic?.reason) return {status:'pending',reason:atomic.reason};
  const activeSteps={'instruction-check':'Confirm selected instruction Gate outcomes','workflow-check':'Confirm selected workflow Gate outcomes',
    'rust-check':'Confirm selected Rust Gate outcomes','tooling-check':'Confirm selected tooling Gate outcomes','web-tests':'Confirm selected Web Gate outcomes'};
  const jobOutcomes = {};
  for (const [name, step] of REQUIRED_QUALITY_JOBS) {
    const matches = jobs.filter(job => job?.name === name);
    if (matches.length !== 1) {
      return { status: 'pending', reason: name + ' job is missing or ambiguous' };
    }
    const job = matches[0];
    if (!positiveInteger(job.id) || job.run_id !== run.id ||
        (job.run_attempt != null && job.run_attempt !== run.run_attempt)) {
      return { status: 'pending', reason: name + ' lacks exact Run/Attempt identity' };
    }
    if (job.status !== 'completed') {
      return { status: 'pending', reason: name + ' is not completed' };
    }
    if (job.conclusion === 'skipped') {
      jobOutcomes[name] = 'skipped'; // not execution evidence
      continue;
    }
    if (job.conclusion !== 'success') {
      return { status: 'fail', reason: name + ' concluded ' + String(job.conclusion) };
    }
    const verified = successfulJob(jobs, name, atomic ? activeSteps[name] : step, run, run.run_attempt);
    if (!verified.id) return { status: 'pending', reason: verified.reason };
    jobOutcomes[name] = 'success';
  }
  return { status: 'pass', receipt: {
    kind: 'pr_required_quality_v1', repository: REPO, workflow: WORKFLOW,
    head_sha: sha, result: 'success', run_id: run.id,
    run_attempt: run.run_attempt, scope_job_id: scope.id,
    web_check_job_id: aggregate.id, scope_step: scopeStep,
    web_check_step: CHECK_STEP, job_outcomes: jobOutcomes,
    ...(atomic ? {plan_digest:atomic.digest,verifier_job_id:atomic.verifierId} : {}),
  }};
}

export function collectPrRequiredQuality(sha, request = githubJson) {
  if (!SHA.test(String(sha))) throw new Error('exact PR HEAD SHA is required');
  try {
    const q = new URLSearchParams({head_sha: sha, event: 'pull_request', per_page: '25'});
    const runs = request('/repos/' + REPO + '/actions/workflows/ci-quality.yml/runs?' + q);
    const run = matchingQualityRuns(runs?.workflow_runs, sha)[0];
    const jobs = run ? readQualityAttemptJobs(request, run, '/repos/' + REPO + '/actions/runs/' + run.id +
      '/attempts/' + run.run_attempt + '/jobs?per_page=100') : null;
    return attestPrRequiredQuality(sha, runs, jobs);
  } catch (error) {
    console.error('Trusted required Quality readback failed:',
      error instanceof Error ? error.message : String(error));
    return { status: 'pending', reason: 'authenticated exact-HEAD Quality unavailable' };
  }
}

// Async adapter for the trusted Issue lifecycle writer. Both adapters consume
// the same exact-run/attempt attestor; no second Quality policy is introduced.
export async function collectPrRequiredQualityAsync(sha, request, options = {}) {
  if (!SHA.test(String(sha))) throw new Error('exact PR HEAD SHA is required');
  if (typeof request !== 'function') throw new Error('trusted GitHub request required');
  try {
    const q = new URLSearchParams({head_sha: sha, event: 'pull_request', per_page: '25'});
    const runs = await request('/repos/' + REPO + '/actions/workflows/ci-quality.yml/runs?' + q);
    const run = matchingQualityRuns(runs?.workflow_runs, sha)[0];
    const jobs = run ? await readQualifiedQualityAttemptJobs(request, run, '/repos/' + REPO + '/actions/runs/' + run.id +
      '/attempts/' + run.run_attempt + '/jobs?per_page=100', undefined, undefined, options) : null;
    return attestPrRequiredQuality(sha, runs, jobs);
  } catch (error) {
    console.error('Trusted async required Quality readback failed:',
      error instanceof Error ? error.message : String(error));
    return { status: 'pending', reason: 'authenticated exact-HEAD Quality unavailable' };
  }
}

export function enforcePrRequiredQuality(context, normalized) {
  if (context?.stage !== 'pr') return normalized;
  const observation = context.pr_required_quality;
  const receipt = observation?.status === 'pass' &&
    validPrRequiredQualityReceipt(observation.receipt, context.target_ref)
    ? observation.receipt : null;
  return {
    ...normalized,
    criteria: (normalized.criteria ?? []).map(item =>
      item.result !== 'Pass' || receipt ? item : {
        ...item, result: 'Pending',
        summary: 'Required exact-HEAD Quality not qualified: ' +
          String(observation?.reason ?? 'authenticated Quality is missing').slice(0, 240),
        evidence: [{type: 'quality-gate',
          value: 'Pending: required Quality run/attempt/steps at ' + context.target_ref}],
      }),
    ...(receipt ? {pr_required_quality_receipt: receipt} : {}),
  };
}

function selfTest() {
  const sha = 'a'.repeat(40), other = 'b'.repeat(40);
  const run = {
    id: 42, run_attempt: 2, name: 'CI / Quality Gate', path: WORKFLOW,
    event: 'pull_request', head_sha: sha, created_at: '2026-11-14T12:00:00Z',
    repository: { full_name: REPO }, head_repository: { full_name: REPO },
  };
  const job = (name,id,step) => ({
    id, run_id: 42, run_attempt: 2, name, status: 'completed', conclusion: 'success',
    steps: [{ name: step, status: 'completed', conclusion: 'success' }],
  });
  const jobs = { total_count: 2, jobs: [job('web-tests', 10, GATE_STEP),
    job('web-check', 11, CHECK_STEP)] };
  const runs = { workflow_runs: [run] };
  const pass = attestPrWebQuality(sha, runs, jobs);
  assert.equal(pass.status, 'pass');
  assert.equal(pass.receipt.run_attempt, 2);
  assert.equal(attestPrWebQuality(other, runs, jobs).status, 'pending');
  assert.equal(attestPrWebQuality(sha, runs, null).status, 'pending');
  assert.equal(attestPrWebQuality(sha, runs, { jobs: [] }).status, 'pending');
  assert.equal(attestPrWebQuality(sha, runs, { jobs: [jobs.jobs[0]] }).status, 'pending');
  assert.equal(attestPrWebQuality(sha, runs, { jobs: [{ ...jobs.jobs[0], status: 'in_progress', conclusion: null }, jobs.jobs[1]] }).status, 'pending');
  assert.equal(attestPrWebQuality(sha, runs, { jobs: [{ ...jobs.jobs[0], conclusion: 'failure' }, jobs.jobs[1]] }).status, 'fail');
  assert.equal(attestPrWebQuality(sha, runs, { jobs: [{ ...jobs.jobs[0], conclusion: 'skipped' }, jobs.jobs[1]] }).status, 'fail');
  assert.equal(attestPrWebQuality(sha, runs, { jobs: [{ ...jobs.jobs[0], run_attempt: 1 }, jobs.jobs[1]] }).status, 'pending');
  assert.equal(attestPrWebQuality(sha, runs, { jobs: [{ ...jobs.jobs[0], steps: [] }, jobs.jobs[1]] }).status, 'pending');
  assert.equal(attestPrWebQuality(sha, { workflow_runs: [{ ...run, head_sha: other }] }, jobs).status, 'pending');
  const previousRun = { ...run, id: 41, run_attempt: 1, created_at: '2026-11-14T11:00:00Z' };
  const newestPending = { workflow_runs: [previousRun, run] };
  assert.equal(attestPrWebQuality(sha, newestPending, {
    jobs: [job('web-tests', 10, GATE_STEP), { ...jobs.jobs[1], status: 'in_progress', conclusion: null }],
  }).status, 'pending');
  // Real SCN-05 fixtures must observe the successfully executed canonical
  // tooling suite while still refusing to claim a skipped Web test executed.
  const toolingJobs = { total_count: 2,
    jobs: [job('tooling-check', 12, 'Verify repository tooling Gates'),
      jobs.jobs[1]] };
  const completed = { workflow_runs: [{
    ...run, status: 'completed', conclusion: 'success',
  }] };
  const tooling = attestPrToolingQuality(sha, completed, toolingJobs);
  assert.equal(tooling.status, 'pass');
  assert.equal(tooling.receipt.tooling_job_id, 12);
  assert.equal(attestPrToolingQuality(sha, completed, {
    ...toolingJobs, jobs: [jobs.jobs[0], jobs.jobs[1]],
  }).status, 'pending');
  assert.equal(attestPrToolingQuality(sha, completed, {
    ...toolingJobs, jobs: [{ ...toolingJobs.jobs[0], conclusion: 'failure' }, jobs.jobs[1]],
  }).status, 'fail');
  assert.equal(attestPrToolingQuality(sha, completed, {
    ...toolingJobs, jobs: [{ ...toolingJobs.jobs[0], run_attempt: 1 }, jobs.jobs[1]],
  }).status, 'pending');
  assert.equal(attestPrToolingQuality(other, completed, toolingJobs).status, 'pending');
  assert.equal(attestPrToolingQuality(sha, { workflow_runs: [run] },
    toolingJobs).status, 'pending');
  assert.equal(requiresPrToolingEvidence({ stage: 'pr',
    requirement_body: 'SCN-05 (trusted CI / Workflow provenance)',
    criteria: [{ text: 'An exact-head Web Gate cannot Pass while pending' }] }), true);
  assert.equal(requiresPrToolingEvidence({ stage: 'pr',
    requirement_body: 'SCN-01 Web fixtures',
    criteria: [{ text: 'An exact-head Web Gate cannot Pass while pending' }] }), false);
  assert.equal(requiresPrRequiredQualityEvidence({ stage: 'pr',
    criteria: [{ text: 'The exact-head web-check passed, as attested by the authenticated aggregate `pr_required_quality` receipt for the repair PR head.' }] }), true);
  assert.equal(requiresPrRequiredQualityEvidence({ stage: 'pr',
    criteria: [{ text: 'The exact-head web-check passed at the repair PR head.' }] }), false);
  assert.equal(requiresPrRequiredQualityEvidence({ stage: 'staging',
    criteria: [{ text: 'aggregate `pr_required_quality` receipt' }] }), false);
  assert.equal(requiresPrRequiredQualityEvidence({ stage: 'pr', criteria: [] }), false);

  // #3584 SC-02: the exact-head Rust Quality job is positive evidence; a
  // skipped job is inapplicable (never a failure) and a failed one is Fail.
  const rustJobs = { total_count: 2, jobs: [
    job('rust-check', 13, RUST_STEP), jobs.jobs[1]] };
  const rust = attestPrRustQuality(sha, completed, rustJobs);
  assert.equal(rust.status, 'pass');
  assert.equal(rust.receipt.rust_job_id, 13);
  assert.equal(validRustQualityReceipt(rust.receipt, sha), true);
  assert.equal(validRustQualityReceipt(rust.receipt, other), false);
  assert.equal(validRustQualityReceipt({
    ...rust.receipt, kind: 'pr_tooling_quality_execution_v1',
  }, sha), false);
  assert.equal(attestPrRustQuality(sha, completed, {
    ...rustJobs, jobs: [{ ...rustJobs.jobs[0], conclusion: 'skipped' }, jobs.jobs[1]],
  }).status, 'pending');
  assert.equal(attestPrRustQuality(sha, completed, {
    ...rustJobs, jobs: [{ ...rustJobs.jobs[0], conclusion: 'failure' }, jobs.jobs[1]],
  }).status, 'fail');
  assert.equal(attestPrRustQuality(sha, completed, {
    ...rustJobs, jobs: [{ ...rustJobs.jobs[0], steps: [] }, jobs.jobs[1]],
  }).status, 'pending');
  assert.equal(attestPrRustQuality(sha, completed, {
    ...rustJobs, jobs: [{ ...rustJobs.jobs[0], run_attempt: 1 }, jobs.jobs[1]],
  }).status, 'pending');
  assert.equal(attestPrRustQuality(other, completed, rustJobs).status, 'pending');
  assert.equal(attestPrRustQuality(sha, { workflow_runs: [run] }, rustJobs).status,
    'pending');
  // A skipped path-scoped tooling job is inapplicability, not failure (#3584).
  const skippedTooling = { ...toolingJobs,
    jobs: [{ ...toolingJobs.jobs[0], conclusion: 'skipped' }, jobs.jobs[1]] };
  assert.equal(attestPrToolingQuality(sha, completed, skippedTooling).status, 'pending');
  assert.match(attestPrToolingQuality(sha, completed, skippedTooling).reason,
    /not applicable/);
  // Classifier: only an explicit exact-head Rust Quality execution obligation.
  const rustSc = { criterion: 'SC-02',
    text: 'Exact-head Rust coverage/Quality on the repair PR completes successfully; no quality or Acceptance Gate is waived.' };
  assert.equal(requiresExactHeadRustQuality(rustSc), true);
  assert.equal(requiresExactHeadRustQuality({ criterion: 'SC-01',
    text: 'The Rust attach route rejects an unauthenticated P2P candidate.' }), false);
  assert.equal(requiresExactHeadRustQuality({ criterion: 'SC-02',
    text: 'The exact-head Web Quality check passes.' }), false);
  assert.equal(requiresExactHeadRustQuality({ criterion: 'SC-02',
    text: 'Rust test source at the exact head is reviewed.' }), false);
  // Exact #5312 SC-06 spans two sentences: Rust/coverage in the first and
  // exact-SHA/green in the second. It must not demand an exact-head Rust run.
  assert.equal(requiresExactHeadRustQuality({ criterion: 'SC-06',
    text: 'Missing E2E or coverage cannot block independent repository metrics or valid Rust/Web metrics. Exact SHA, stale ancestor, mixed SHA and unavailable cases rendered correctly in JSON/SVG/Pages; null never shown as zero or green.' }), false);
  assert.equal(requiresPrRustQualityEvidence({ stage: 'pr', criteria: [rustSc] }), true);
  assert.equal(requiresPrRustQualityEvidence({ stage: 'staging', criteria: [rustSc] }), false);
  // Enforcement mirrors Web: a Pass needs the valid exact-head receipt.
  const rustContext = { stage: 'pr', target_ref: sha, requirement_body: '',
    criteria: [rustSc] };
  const rustProposal = { criteria: [{ criterion: 'SC-02', result: 'Pass',
    evidence: [{ type: 'source', value: 'source assertions only' }] }] };
  assert.equal(enforcePrRustQuality({ ...rustContext,
    pr_rust_quality: { status: 'pending', reason: 'rust-check in progress' } },
    rustProposal).criteria[0].result, 'Pending');
  const rustPassed = enforcePrRustQuality({ ...rustContext,
    pr_rust_quality: rust }, rustProposal);
  assert.equal(rustPassed.criteria[0].result, 'Pass');
  assert.equal(validRustQualityReceipt(rustPassed.pr_rust_quality_receipt, sha), true);
  assert.equal(enforcePrRustQuality({ ...rustContext,
    pr_rust_quality: { status: 'pass', receipt: { ...rust.receipt, head_sha: other } } },
    rustProposal).criteria[0].result, 'Pending');
  assert.deepEqual(enforcePrRustQuality({ ...rustContext, stage: 'staging' }, rustProposal),
    rustProposal);

  // Narrow affected-gate Rust + inventory receipt (#5368 SC-02 verbatim).
  const affectedSc02 = {
    criterion: 'SC-02',
    text: 'Non-vanished procfs errors (`EACCES`, `EPERM`, `EIO`, `ErrorKind::PermissionDenied`) remain fail-closed (`Err`) preserving the underlying `std::io::Error`, and all affected Rust and inventory Quality Gates pass at PR HEAD.',
  };
  const fullProfileSc = {
    criterion: 'SC-03',
    text: 'All quality-rust Gates pass at PR HEAD.',
  };
  assert.equal(requiresExactHeadRustQuality(affectedSc02), true);
  assert.equal(requiresAffectedRustQuality(affectedSc02), true);
  assert.equal(requiresAffectedRustQuality(rustSc), false, 'full Rust coverage criterion must stay full-profile');
  assert.equal(requiresAffectedRustQuality(fullProfileSc), false, 'explicit quality-rust criterion must stay full-profile');
  const affectedReceipt = {
    kind: 'pr_rust_affected_quality_execution_v1',
    repository: REPO,
    workflow: WORKFLOW,
    head_sha: sha,
    base_sha: other,
    policy_sha: other,
    result: 'success',
    run_id: 42,
    run_attempt: 2,
    rust_job_id: 21,
    plan_digest: 'c'.repeat(64),
    verifier_job_id: 22,
    selected_ids: ['rust-format', 'rust-clippy', 'rust-test-unit', 'test-isolation-selftest'],
    rust_selected_ids: ['rust-format', 'rust-clippy', 'rust-test-unit'],
    inventory_selected_ids: ['test-isolation-selftest'],
    gate_jobs: [
      { id: 'rust-format', jobId: 30, step: 2, durationSeconds: 1 },
      { id: 'rust-clippy', jobId: 31, step: 2, durationSeconds: 1 },
      { id: 'rust-test-unit', jobId: 32, step: 2, durationSeconds: 1 },
      { id: 'test-isolation-selftest', jobId: 33, step: 2, durationSeconds: 1 },
    ],
  };
  assert.equal(validRustQualityReceipt(affectedReceipt, sha, affectedSc02), true);
  assert.equal(validRustQualityReceipt(affectedReceipt, sha), false, 'affected receipt without criterion must fail closed');
  assert.equal(validRustQualityReceipt(affectedReceipt, sha, rustSc), false, 'affected receipt must not satisfy full-profile criterion');
  assert.equal(validRustQualityReceipt(affectedReceipt, sha, fullProfileSc), false, 'affected receipt must not satisfy quality-rust criterion');
  assert.equal(validRustQualityReceipt({ ...affectedReceipt, head_sha: other }, sha, affectedSc02), false, 'wrong head_sha rejected');
  assert.equal(validRustQualityReceipt({ ...affectedReceipt, base_sha: 'invalid' }, sha, affectedSc02), false, 'invalid base_sha rejected');
  assert.equal(validRustQualityReceipt({ ...affectedReceipt, gate_jobs: affectedReceipt.gate_jobs.slice(0, 3) }, sha, affectedSc02), false, 'missing selected gate_job row rejected');
  assert.equal(validRustQualityReceipt({
    ...affectedReceipt,
    selected_ids: ['rust-format', 'rust-clippy', 'rust-test-unit'],
    inventory_selected_ids: [],
    gate_jobs: affectedReceipt.gate_jobs.slice(0, 3),
  }, sha, affectedSc02), false, 'missing inventory gate rejected when criterion requires inventory');
  assert.equal(validRustQualityReceipt({
    ...affectedReceipt,
    rust_selected_ids: ['rust-format'],
  }, sha, affectedSc02), false, 'forged rust_selected_ids subset rejected');
  assert.equal(validRustQualityReceipt({
    ...affectedReceipt,
    plan_digest: 'not-a-digest',
  }, sha, affectedSc02), false, 'forged plan_digest rejected');
  // Enforcement: affected SC passes while sibling full-profile SC stays Pending.
  const mixedEnforced = enforcePrRustQuality({
    stage: 'pr',
    target_ref: sha,
    requirement_body: '',
    criteria: [affectedSc02, { ...rustSc, criterion: 'SC-03' }],
    pr_rust_quality: { status: 'pass', receipt: affectedReceipt },
  }, {
    criteria: [
      { criterion: 'SC-02', result: 'Pass', evidence: [{ type: 'source', value: 'native.rs' }] },
      { criterion: 'SC-03', result: 'Pass', evidence: [{ type: 'source', value: 'coverage' }] },
    ],
  });
  assert.equal(mixedEnforced.criteria[0].result, 'Pass');
  assert.equal(mixedEnforced.criteria[1].result, 'Pending');
  assert.equal(mixedEnforced.pr_rust_quality_receipt?.kind, 'pr_rust_affected_quality_execution_v1');

  // Narrow applicable-gate Rust + Quality receipt (#5866 SC-03 verbatim, #5870).
  const applicableSc03 = {
    criterion: 'SC-03',
    text: '`E2E / Tests` executes regression `mcp-apps-readonly-workspace` and passes at exact PR HEAD alongside all applicable Rust/test-isolation/Quality Gates with zero bypasses.',
  };
  const applicableInventorySc = {
    criterion: 'SC-04',
    text: 'Applicable Rust and inventory Quality Gates pass at PR HEAD.',
  };
  const applicableQualitySc = {
    criterion: 'SC-05',
    text: 'Applicable quality Rust checks pass at PR HEAD.',
  };
  assert.equal(requiresExactHeadRustQuality(applicableSc03), true);
  assert.equal(requiresAffectedRustQuality(applicableSc03), true);
  assert.equal(validRustQualityReceipt(affectedReceipt, sha, applicableSc03), true);
  assert.equal(requiresAffectedRustQuality(applicableInventorySc), true);
  assert.equal(validRustQualityReceipt(affectedReceipt, sha, applicableInventorySc), true);
  assert.equal(validRustQualityReceipt({
    ...affectedReceipt,
    selected_ids: ['rust-format', 'rust-clippy', 'rust-test-unit'],
    inventory_selected_ids: [],
    gate_jobs: affectedReceipt.gate_jobs.slice(0, 3),
  }, sha, applicableInventorySc), false, 'missing inventory gate rejected when applicable criterion requires inventory');
  assert.equal(requiresAffectedRustQuality(applicableQualitySc), true);
  // Enforcement: applicable SC passes while sibling full-profile SC stays Pending.
  const applicableMixedEnforced = enforcePrRustQuality({
    stage: 'pr',
    target_ref: sha,
    requirement_body: '',
    criteria: [applicableSc03, { ...rustSc, criterion: 'SC-04' }],
    pr_rust_quality: { status: 'pass', receipt: affectedReceipt },
  }, {
    criteria: [
      { criterion: 'SC-03', result: 'Pass', evidence: [{ type: 'source', value: 'e2e+rust' }] },
      { criterion: 'SC-04', result: 'Pass', evidence: [{ type: 'source', value: 'coverage' }] },
    ],
  });
  assert.equal(applicableMixedEnforced.criteria[0].result, 'Pass');
  assert.equal(applicableMixedEnforced.criteria[1].result, 'Pending');
  assert.equal(applicableMixedEnforced.pr_rust_quality_receipt?.kind, 'pr_rust_affected_quality_execution_v1');
  // Negative counterexamples: full-profile guards always override "all applicable".
  for (const fullProfileApplicable of [
    { criterion: 'SC-04', text: 'All applicable full-profile Rust Quality Gates pass at PR HEAD.' },
    { criterion: 'SC-05', text: 'All applicable quality-rust Gates pass at PR HEAD.' },
    { criterion: 'SC-06', text: 'All applicable checks and all Rust quality Gates pass at PR HEAD.' },
    { criterion: 'SC-07', text: 'All applicable Rust coverage Gates pass at PR HEAD.' },
  ]) {
    assert.equal(requiresAffectedRustQuality(fullProfileApplicable), false,
      'full-profile guard must reject: ' + fullProfileApplicable.text);
    assert.equal(validRustQualityReceipt(affectedReceipt, sha, fullProfileApplicable), false,
      'affected receipt must not satisfy full-profile wording: ' + fullProfileApplicable.text);
  }
  // Fail-closed receipt validation against applicableSc03.
  assert.equal(validRustQualityReceipt({ ...affectedReceipt, head_sha: other }, sha, applicableSc03), false, 'wrong head_sha rejected for applicable SC');
  assert.equal(validRustQualityReceipt({ ...affectedReceipt, base_sha: 'invalid' }, sha, applicableSc03), false, 'invalid base_sha rejected for applicable SC');
  assert.equal(validRustQualityReceipt({ ...affectedReceipt, gate_jobs: affectedReceipt.gate_jobs.slice(0, 3) }, sha, applicableSc03), false, 'missing gate_jobs row rejected for applicable SC');
  assert.equal(validRustQualityReceipt({ ...affectedReceipt, selected_ids: ['rust-format', 'rust-format'] }, sha, applicableSc03), false, 'duplicate selected_ids rejected for applicable SC');
  assert.equal(validRustQualityReceipt({ ...affectedReceipt, selected_ids: ['INVALID_ID'] }, sha, applicableSc03), false, 'invalid selected_ids entry rejected for applicable SC');
  assert.equal(validRustQualityReceipt({
    ...affectedReceipt,
    selected_ids: [...affectedReceipt.selected_ids, 'rust-coverage'],
  }, sha, applicableSc03), false, 'mismatched extra selected_ids rejected for applicable SC');
  assert.equal(validRustQualityReceipt({ ...affectedReceipt, rust_selected_ids: ['rust-format'] }, sha, applicableSc03), false, 'forged rust_selected_ids subset rejected for applicable SC');
  assert.equal(validRustQualityReceipt({ ...affectedReceipt, plan_digest: 'not-a-digest' }, sha, applicableSc03), false, 'forged plan_digest rejected for applicable SC');

  const body = 'Scenario mapping: SCN-01 Web integration fixtures; exact PR HEAD Quality/Web.';
  const executable = { criterion: 'SC-03', text: 'A deterministic integration test records bounded requests and checks navigation-away behavior.' };
  const staticSc = { criterion: 'SC-01', text: 'Opening an App Files directory issues a bounded number of requests.' };
  const governance = { criterion: 'SC-02', text: 'For a PR SC explicitly requiring executable Web integration-test evidence, source review cannot produce Pass.' };
  assert.equal(requiresWebIntegrationExecution(executable, body), true);
  assert.equal(requiresWebIntegrationExecution(staticSc, body), false);
  assert.equal(requiresWebIntegrationExecution(governance, body), false);
  // Real #3528 SC-02: positive exact-head Quality proof must be made visible
  // to Agent; the earlier implementation accidentally classified it as static.
  const qualitySc = { criterion: 'SC-02',
    text: 'The new test-only commit passes the source-aligned Web Integration/Quality check at its exact PR head and leaves the Issues list/row assertions intact.' };
  assert.equal(requiresWebIntegrationExecution(qualitySc, body), true);
  // Active verification verbs still require exact-head Web execution.
  const verifySc = { criterion: 'SC-04',
    text: 'The PR verifies the Web Quality check on its exact HEAD.' };
  assert.equal(requiresWebIntegrationExecution(verifySc, body), true);
  const policySc = { criterion: 'SC-01',
    text: 'For a PR SC explicitly requiring executable Web integration-test evidence, a successful source review of the test file cannot produce Pass while its exact-head Web Gate is pending.' };
  assert.equal(requiresWebIntegrationExecution(policySc, body), false);
  const governancePositive = { criterion: 'SC-02',
    text: 'Once the independent required exact-head Gate actually completes success, the existing source-aligned Agent/ingester may issue Pass.' };
  assert.equal(requiresWebIntegrationExecution(governancePositive, body), false);
  // #3433: each SC describes terminal behavior; the issue-level SCN-01
  // contract explicitly requires independent Web unit-test CI receipts.
  const unitBody = '### SC → scenario mapping\n' +
    'SC-01 and SC-02: **SCN-01**, deterministic Web transport contract. ' +
    'Existing ConnectionManager.test.ts / inputQueue.test.ts and Web unit-test CI ' +
    'provide the source-aligned PR-head lane; independent exact-SHA CI receipts are required for Pass.';
  const unit01 = { criterion: 'SC-01', text: 'A quiet reconnect drops expired terminal input before flush.' };
  const unit02 = { criterion: 'SC-02', text: 'A valid reconnect preserves only unapplied input in order.' };
  const unitStatic = { criterion: 'SC-03', text: 'The implementation docs name the timeout owner.' };
  assert.equal(requiresWebIntegrationExecution(unit01, unitBody), true);
  assert.equal(requiresWebIntegrationExecution(unit02, unitBody), true);
  assert.equal(requiresWebIntegrationExecution(unit02,
    unitBody.replace('mapping\\nSC-01', 'mapping\\n\\nSC-01')), true,
    'optional Markdown blank line after the mapping heading must not erase mandatory CI proof');
  assert.equal(requiresWebIntegrationExecution(unitStatic, unitBody), false);
  assert.equal(requiresWebIntegrationExecution(unit01,
    unitBody.replace('required for Pass', 'recorded for reference')), false);
  assert.equal(requiresWebIntegrationExecution(unit01,
    unitBody.replace('Web unit-test CI', 'Rust unit-test CI')), false);
  // #3552 is an Acceptance/CI classifier requirement, not a Web runtime
  // change. A quoted #3433 unit-test proof contract must not bind #3552's
  // own SCs, nor may "verified successful Web Quality run" be mistaken for
  // a requirement that this tooling-only PR executes Web tests.
  const governanceBody = '### Verified production counterexample\n' +
    '- [#3433] SC-01 and SC-02: SCN-01. Web unit-test CI provides source ' +
    'verification; independent exact-SHA CI receipts are required for Pass.\n\n' +
    '**SC → scenario mapping:** SC-01/02 → SCN-01 deterministic classifier ' +
    'fixtures + SCN-05 existing GitHub Quality proof.\n\n## Acceptance Plan';
  const governance01 = { criterion: 'SC-01',
    text: "#3433's exact SCN-01 Web unit-test-required contract cannot project " +
      'Pass while its PR-head web-tests or web-check fails or remains pending.' };
  const governance02 = { criterion: 'SC-02',
    text: 'A verified successful exact-SHA Web Quality run allows those SCs ' +
      'source-aligned Pass; static-only Web and Rust/governance SCs remain unaffected.' };
  assert.equal(requiresWebIntegrationExecution(governance01, governanceBody), false);
  assert.equal(requiresWebIntegrationExecution(governance02, governanceBody), false);
  const governanceContext = { stage: 'pr', target_ref: sha,
    requirement_body: governanceBody, criteria: [governance01, governance02],
    pr_web_quality: { status: 'fail', reason: 'web-tests completed/skipped' } };
  const governanceProposal = { criteria: [governance01, governance02].map(sc => ({
    criterion: sc.criterion, result: 'Pass',
    evidence: [{ type: 'source', value: 'source-aligned tooling proof' }],
  })) };
  assert.deepEqual(enforcePrWebQuality(governanceContext, governanceProposal),
    governanceProposal, 'tooling-only governance SCs must not inherit Web execution');
  assert.equal(requiresWebIntegrationExecution(unit01, unitBody), true,
    'the genuine #3433 unit-test execution obligation remains mandatory');

  const unitContext = { stage: 'pr', target_ref: sha, requirement_body: unitBody,
    criteria: [unit01,unit02,unitStatic],
    pr_web_quality: { status: 'fail', reason: 'web-tests completed/failure' } };
  const unitProposal = { criteria: [unit01,unit02,unitStatic].map(sc=>({
    criterion: sc.criterion, result:'Pass',
    evidence:[{type:'source',value:'source assertions only'}] })) };
  const unitBlocked = enforcePrWebQuality(unitContext, unitProposal);
  assert.equal(unitBlocked.criteria[0].result, 'Pending');
  assert.equal(unitBlocked.criteria[1].result, 'Pending');
  assert.equal(unitBlocked.criteria[2].result, 'Pass');
  assert.match(unitBlocked.criteria[0].summary, /web-tests completed\/failure/);
  assert.equal(enforcePrWebQuality({...unitContext,
    pr_web_quality:{status:'pending',reason:'Web Quality in_progress'}},
    unitProposal).criteria[0].result, 'Pending');
  const unitPassed = enforcePrWebQuality({...unitContext,pr_web_quality:pass},unitProposal);
  assert.equal(unitPassed.criteria[0].result, 'Pass');
  assert.equal(unitPassed.criteria[1].result, 'Pass');
  assert.equal(unitPassed.criteria[2].result, 'Pass');
  assert.equal(enforcePrWebQuality({...unitContext,pr_web_quality:{
    status:'pass',receipt:{...pass.receipt,head_sha:other}}},
    unitProposal).criteria[0].result, 'Pending');

  const qualityContext = {
    stage: 'pr', target_ref: sha, requirement_body: body,
    criteria: [staticSc, qualitySc], pr_web_quality: { status: 'pending', reason: 'Web Quality still running' },
  };
  const qualityResult = {
    criteria: [{ criterion: 'SC-01', result: 'Pass', evidence: [{ type: 'source', value: 'source only' }] },
      { criterion: 'SC-02', result: 'Pass', evidence: [{ type: 'source', value: 'test source only' }] }],
  };
  assert.equal(enforcePrWebQuality(qualityContext, qualityResult).criteria[1].result, 'Pending');
  assert.equal(enforcePrWebQuality({ ...qualityContext, pr_web_quality: pass },
    qualityResult).criteria[1].result, 'Pass');
  assert.equal(requiresWebIntegrationExecution(executable, 'Rust backend integration tests'), false);
  const context = {
    stage: 'pr', target_ref: sha, requirement_body: body,
    criteria: [staticSc, executable], pr_web_quality: { status: 'pending', reason: 'web-tests in progress' },
  };
  const result = {
    criteria: [{ criterion: 'SC-01', result: 'Pass', evidence: [{ type: 'source', value: 'source only' }] },
      { criterion: 'SC-03', result: 'Pass', evidence: [{ type: 'source', value: 'test source only' }] }],
  };
  const pending = enforcePrWebQuality(context, result);
  assert.equal(pending.criteria[0].result, 'Pass');
  assert.equal(pending.criteria[1].result, 'Pending');
  assert.match(pending.criteria[1].summary, /web-tests in progress/);
  assert.equal(enforcePrWebQuality({ ...context, pr_web_quality: pass }, result).criteria[1].result, 'Pass');
  assert.equal(validWebQualityReceipt(enforcePrWebQuality({ ...context, pr_web_quality: pass }, result).pr_web_quality_receipt, sha), true);
  assert.equal(enforcePrWebQuality({ ...context, pr_web_quality: { status: 'pass', receipt: { ...pass.receipt, head_sha: other } } }, result).criteria[1].result, 'Pending');
  assert.deepEqual(enforcePrWebQuality({ ...context, stage: 'staging' }, result), result);
  // #4146: the actual #4143 failure cannot qualify despite Reviewer approved.
  const qHead = 'fa04599e1e9bb3f344d9dc43597f477c4063afc2';
  const qRun = { id: 44694739296, run_attempt: 1, name: 'CI / Quality Gate',
    path: WORKFLOW, event: 'pull_request', head_sha: qHead,
    repository: {full_name: REPO}, head_repository: {full_name: REPO},
    status: 'completed', conclusion: 'failure', created_at: '2026-11-20T07:25:00Z' };
  assert.equal(attestPrRequiredQuality(qHead, {workflow_runs:[qRun]}, null).status, 'fail');
  const step = name => ({name, status:'completed', conclusion:'success'});
  const qualityJobFixture = (name, id, nameOfStep, conclusion='success') => ({
    name, id, run_id: qRun.id, status:'completed', conclusion,
    steps: conclusion === 'success' ? [step(nameOfStep)] : [],
  });
  const requiredJobs = {jobs:[
    qualityJobFixture('scope', 11, 'Classify the exact PR or main-push change'),
    qualityJobFixture('web-check', 12, CHECK_STEP),
    qualityJobFixture('instruction-check', 13, '', 'skipped'),
    qualityJobFixture('workflow-check', 14, '', 'skipped'),
    qualityJobFixture('rust-check', 15, '', 'skipped'),
    qualityJobFixture('tooling-check', 16, 'Verify repository tooling Gates'),
    qualityJobFixture('web-tests', 17, GATE_STEP),
  ], total_count:7};
  const green = {...qRun, conclusion:'success'};
  const good = attestPrRequiredQuality(qHead, {workflow_runs:[green]}, requiredJobs);
  assert.equal(good.status, 'pass');
  assert.equal(validPrRequiredQualityReceipt(good.receipt, qHead), true);
  assert.equal(validPrRequiredQualityReceipt(good.receipt, 'f'.repeat(40)), false);
  assert.equal(attestPrRequiredQuality(qHead, {workflow_runs:[green]}, {
    ...requiredJobs, jobs:requiredJobs.jobs.filter(j=>j.name!=='web-check')}).status, 'pending');
  assert.equal(attestPrRequiredQuality(qHead, {workflow_runs:[green]}, {
    ...requiredJobs, jobs:requiredJobs.jobs.map(j=>j.name==='web-tests'
      ? {...j,conclusion:'failure'} : j)}).status, 'fail');
  assert.equal(attestPrRequiredQuality(qHead, {workflow_runs:[green]}, {
    ...requiredJobs, jobs:requiredJobs.jobs.map(j=>j.name==='rust-check'
      ? {...j,run_attempt:2} : j)}).status, 'pending');
  assert.equal(attestPrRequiredQuality(qHead, {workflow_runs:[green]}, {
    ...requiredJobs, jobs:requiredJobs.jobs.map(j=>j.name==='web-tests'
      ? {...j,status:'in_progress',conclusion:null} : j)}).status, 'pending');
  assert.equal(attestPrRequiredQuality(qHead, {workflow_runs:[green]}, {
    ...requiredJobs, jobs:requiredJobs.jobs.map(j=>j.name==='web-tests'
      ? {...j,conclusion:'skipped',steps:[]} : j)}).status, 'pass',
    'skipped path-scoped job is explicitly inapplicable, not executed');
  const fakeApproval = {criteria:[{criterion:'SC-01',result:'Pass',evidence:[],summary:'model approved'}]};
  assert.equal(enforcePrRequiredQuality({stage:'pr',target_ref:qHead,
    pr_required_quality:{status:'fail',reason:'web-check failed'}},fakeApproval)
    .criteria[0].result, 'Pending');
  assert.equal(enforcePrRequiredQuality({stage:'pr',target_ref:qHead,
    pr_required_quality:good},fakeApproval).criteria[0].result, 'Pass');

  // Atomic pr_tooling_quality_execution_v2 parity for acceptance-cases-contract (#5873).
  assert.ok(readSuite(suiteRoot, 'quality-tooling').includes('acceptance-cases-contract'),
    'quality-tooling suite must include acceptance-cases-contract');
  const policySha = '1'.repeat(40);
  const planDigest = '2'.repeat(64);
  const atomicRun = {
    id: 53075442587, run_attempt: 1, name: 'CI / Quality Gate', path: WORKFLOW,
    event: 'pull_request', head_sha: sha, status: 'completed', conclusion: 'success',
    created_at: '2026-12-31T09:00:00Z',
    repository: { full_name: REPO }, head_repository: { full_name: REPO },
    pull_requests: [{ head: { sha }, base: { sha: policySha } }],
  };
  const atomicStep = (name, number, conclusion = 'success') => ({
    name, number, status: 'completed', conclusion,
    started_at: '2026-12-31T09:01:00Z', completed_at: '2026-12-31T09:01:05Z',
  });
  const atomicJob = (name, jobId, stepSpecs) => ({
    id: jobId, run_id: atomicRun.id, run_attempt: 1, head_sha: sha, name,
    status: 'completed', conclusion: 'success',
    steps: stepSpecs.map(([stepName, conclusion = 'success'], index) =>
      atomicStep(stepName, index + 1, conclusion)),
  });
  const makeTree = (entries) => ({
    truncated: false,
    tree: entries.map(([entryPath, type, entrySha]) => ({
      path: entryPath, type, sha: entrySha, mode: type === 'tree' ? '040000' : '100755',
    })),
  });
  const policyTrees = new Map([
    [policySha, makeTree([['.github', 'tree', '3'.repeat(40)], ['gates', 'tree', 'd'.repeat(40)]])],
    [sha, makeTree([['.github', 'tree', '3'.repeat(40)], ['gates', 'tree', 'e'.repeat(40)]])],
    ['3'.repeat(40), makeTree([['workflows', 'tree', '4'.repeat(40)]])],
    ['4'.repeat(40), makeTree([['ci-quality.yml', 'blob', '5'.repeat(40)]])],
    ['d'.repeat(40), makeTree([['run', 'blob', '7'.repeat(40)], ['lib', 'tree', '8'.repeat(40)]])],
    ['e'.repeat(40), makeTree([['run', 'blob', '7'.repeat(40)], ['lib', 'tree', '8'.repeat(40)]])],
    ['8'.repeat(40), makeTree([['common.sh', 'blob', '9'.repeat(40)]])],
  ]);
  const atomicJobsRoute = '/repos/' + REPO + '/actions/runs/' + atomicRun.id + '/attempts/1/jobs?per_page=100';
  const authenticateAtomicJobs = (jobList) => readQualityAttemptJobs(
    (url) => {
      if (url === atomicJobsRoute) return { total_count: jobList.length, jobs: jobList };
      const resource = url.slice(('/repos/' + REPO + '/').length);
      if (resource.startsWith('compare/')) return { merge_base_commit: { sha: policySha } };
      return policyTrees.get(resource.split('/').at(-1));
    },
    atomicRun,
    atomicJobsRoute,
  );
  const scopeJob = atomicJob('scope', 201, [
    ['Bind protected Quality policy [' + policySha + ']'],
    ['Preserve exact-source Quality plan [' + planDigest + ']'],
    ['Plan exact-source Quality Gates and producers'],
  ]);
  const verifierJob = atomicJob('atomic-receipts', 202, [
    ['Authenticate planned Gate jobs'],
  ]);
  const groupJob = atomicJob('Gate group light-1 [' + planDigest + ']', 203, [
    ['Prepare isolated Linux Gate environment'],
    ['Execute Gate acceptance-cases-contract'],
    ['Execute Gate evidence-architecture'],
    ['Execute Gate acceptance-agent-selftest', 'skipped'],
  ]);
  const rustFormatJob = atomicJob('Gate rust-format [' + planDigest + ']', 204, [
    ['Verify required execution capabilities'],
    ['Execute Gate rust-format'],
  ]);
  const toolingSummaryJob = atomicJob('tooling-check', 205, [
    ['Confirm selected tooling Gate outcomes'],
  ]);
  const webCheckSummaryJob = atomicJob('web-check', 206, [
    [CHECK_STEP],
  ]);
  const atomicToolingJobs = authenticateAtomicJobs([
    scopeJob, verifierJob, groupJob, rustFormatJob, toolingSummaryJob, webCheckSummaryJob,
  ]);
  const atomicTooling = attestPrToolingQuality(sha, { workflow_runs: [atomicRun] }, atomicToolingJobs);
  assert.equal(atomicTooling.status, 'pass');
  assert.equal(atomicTooling.receipt.kind, 'pr_tooling_quality_execution_v2');
  assert.equal(atomicTooling.receipt.tooling_job_id, 205);
  assert.equal(atomicTooling.receipt.aggregate_job_id, 206);
  assert.deepEqual(
    atomicTooling.receipt.gate_jobs.map((g) => g.id),
    ['acceptance-cases-contract', 'evidence-architecture'],
    'pr_tooling_quality_execution_v2 must include acceptance-cases-contract and exclude skipped/non-tooling Gates',
  );
  const rustOnlyAtomicJobs = authenticateAtomicJobs([
    scopeJob, verifierJob, rustFormatJob, toolingSummaryJob, webCheckSummaryJob,
  ]);
  const rustOnlyAtomic = attestPrToolingQuality(sha, { workflow_runs: [atomicRun] }, rustOnlyAtomicJobs);
  assert.equal(rustOnlyAtomic.status, 'pending');
  assert.equal(rustOnlyAtomic.reason, 'No authenticated tooling Gate execution');
  console.log('PR Web/Rust/tooling Quality receipt self-test: pending/fail/skip/SHA/attempt/jobs/steps and scoped Pass passed');
}

if (process.argv[1]?.endsWith('/acceptance-pr-web-quality-receipt.mjs') && process.argv[2] === 'self-test') {
  selfTest();
}
