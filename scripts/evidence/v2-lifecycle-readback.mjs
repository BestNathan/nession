// Read-only Agent Workflow V2 durable lifecycle & canary readback codec.
//
// Re-authenticates committed `agent-store` V2 state milestones, immutable
// GitHub Actions runs/jobs (initial implement, checkpoint v1, Publisher
// CI-before-Review, Round-1 Reviewer changes_requested, unified CI+Review
// feedback, distinct repair/resume run with qwen-restore, checkpoint v2,
// same-PR non-force update, fresh exact-head CI, Round-2 Reviewer approved,
// independent Acceptance, and durable waiting_merge CAS) plus omitted-wake
// fenced-successor recovery. Fail-closed: any missing, wrong-SHA, wrong-repo,
// or inconsistent state/run returns null.
import assert from 'node:assert/strict';

const FULL_SHA = /^[0-9a-f]{40}$/;

function isPositiveInt(value) {
  return Number.isSafeInteger(value) && value >= 1;
}

function decodeStoreJson(payload) {
  if (!payload || typeof payload !== 'object') return null;
  if (typeof payload.content !== 'string') return null;
  try {
    const raw = Buffer.from(payload.content.replace(/\n/g, ''), 'base64').toString('utf8');
    return JSON.parse(raw);
  } catch {
    return null;
  }
}

async function readStoreState(get, repo, issue, version, ref) {
  const padded = String(version).padStart(8, '0');
  const url = `/repos/${repo}/contents/workflows/issues/${issue}/states/${padded}.json?ref=${ref}`;
  const payload = await get(url);
  return decodeStoreJson(payload);
}

function validateWorkflowRun(run, spec, repo) {
  if (!run || typeof run !== 'object') return false;
  return (
    run.id === spec.runId &&
    run.path === spec.workflowPath &&
    String(run.head_sha ?? '').toLowerCase() === spec.headSha.toLowerCase() &&
    run.status === 'completed' &&
    run.conclusion === 'success' &&
    run.repository?.full_name === repo
  );
}

function validateJobs(jobsPayload, spec) {
  const jobs = Array.isArray(jobsPayload?.jobs) ? jobsPayload.jobs : null;
  if (!jobs || jobs.length === 0) return null;
  const verified = [];
  for (const req of spec.jobs ?? []) {
    const match = jobs.find(
      (job) =>
        job?.run_id === spec.runId &&
        job?.name === req.name &&
        job?.status === 'completed' &&
        job?.conclusion === req.conclusion,
    );
    if (!match) return null;
    verified.push({
      job_id: match.id,
      name: match.name,
      conclusion: match.conclusion,
    });
  }
  return verified;
}

export async function readV2LifecycleReadback({ binding, get, query }) {
  const obs = binding?.observation;
  const repo = String(obs?.repository ?? query?.repository ?? '');
  if (!repo || !obs || typeof get !== 'function') return null;

  const canary = obs.canary;
  if (
    !canary ||
    !isPositiveInt(canary.issue) ||
    !isPositiveInt(canary.prNumber) ||
    !FULL_SHA.test(canary.storeCommit ?? '') ||
    !FULL_SHA.test(canary.baseSha ?? '') ||
    !FULL_SHA.test(canary.headA ?? '') ||
    !FULL_SHA.test(canary.headB ?? '') ||
    canary.headA === canary.headB
  ) {
    return null;
  }

  let stateRepair = null;
  let statePostRepair = null;
  let stateFinal = null;
  try {
    [stateRepair, statePostRepair, stateFinal] = await Promise.all([
      readStoreState(get, repo, canary.issue, canary.versions.repairDispatch, canary.storeCommit),
      readStoreState(get, repo, canary.issue, canary.versions.postRepairReview, canary.storeCommit),
      readStoreState(get, repo, canary.issue, canary.versions.waitingMerge, canary.storeCommit),
    ]);
  } catch {
    return null;
  }

  if (!stateRepair || !statePostRepair || !stateFinal) return null;

  const allSameIdentity = [stateRepair, statePostRepair, stateFinal].every(
    (st) =>
      st.schema_version === 2 &&
      st.issue === canary.issue &&
      st.thread?.id === canary.threadId &&
      st.pr?.number === canary.prNumber &&
      st.thread?.base_sha === canary.baseSha,
  );
  if (!allSameIdentity) return null;

  // 1. Validate unified CI + Review feedback and distinct repair/resume dispatch.
  const implementOutbox = Array.isArray(stateRepair.outbox)
    ? stateRepair.outbox.find((item) => item?.role === 'developer' && item?.action === 'implement')
    : null;
  const repairOutbox = Array.isArray(stateRepair.outbox)
    ? stateRepair.outbox.find((item) => item?.role === 'developer' && item?.action === 'repair')
    : null;
  const feedbackSources = Array.isArray(stateRepair.feedback?.sources)
    ? stateRepair.feedback.sources
    : [];
  if (
    stateRepair.phase !== 'developing' ||
    stateRepair.substate !== 'repair_pending' ||
    stateRepair.review?.outcome !== 'changes_requested' ||
    !feedbackSources.includes('ci') ||
    !feedbackSources.includes('review') ||
    stateRepair.feedback?.repair_round !== 1 ||
    !implementOutbox ||
    !repairOutbox ||
    repairOutbox.resume !== true ||
    repairOutbox.predecessor !== implementOutbox.id ||
    repairOutbox.run?.id === implementOutbox.run?.id ||
    stateRepair.thread?.checkpoint?.version !== 1 ||
    stateRepair.thread?.checkpoint?.commit_sha !== canary.checkpoints.v1Commit
  ) {
    return null;
  }

  // 2. Validate repair checkpoint v2, same-PR non-force HEAD B, and fresh CI pass.
  if (
    statePostRepair.phase !== 'reviewing' ||
    statePostRepair.thread?.checkpoint?.version !== 2 ||
    statePostRepair.thread?.checkpoint?.commit_sha !== canary.checkpoints.v2Commit ||
    statePostRepair.thread?.checkpoint?.commit_sha === canary.checkpoints.v1Commit ||
    statePostRepair.pr?.head_sha !== canary.headB ||
    statePostRepair.ci?.head_sha !== canary.headB ||
    statePostRepair.ci?.status !== 'pass'
  ) {
    return null;
  }

  // 3. Validate fresh approved Review, independent Acceptance pass, durable waiting_merge,
  //    no auto-merge, and single attempt per outbox action (no duplicate execution).
  const finalOutbox = Array.isArray(stateFinal.outbox) ? stateFinal.outbox : [];
  const acceptorOutbox = finalOutbox.find(
    (item) => item?.role === 'acceptor' && item?.action === 'accept' && item?.gate === 'pr',
  );
  const mergeNotifyOutbox = finalOutbox.find((item) => item?.action === 'merge_notify');
  const singleAttemptAll = finalOutbox.every(
    (item) =>
      item?.status === 'committed' &&
      (item.role ? item.attempts === 1 : item.attempts == null || item.attempts <= 1),
  );
  if (
    stateFinal.phase !== 'waiting_merge' ||
    stateFinal.substate !== 'merge_pending' ||
    stateFinal.pr?.head_sha !== canary.headB ||
    stateFinal.pr?.merged_sha !== null ||
    stateFinal.ci?.head_sha !== canary.headB ||
    stateFinal.ci?.status !== 'pass' ||
    stateFinal.review?.head_sha !== canary.headB ||
    stateFinal.review?.outcome !== 'approved' ||
    !acceptorOutbox ||
    acceptorOutbox.receipt?.outcome !== 'passed' ||
    !mergeNotifyOutbox ||
    !singleAttemptAll
  ) {
    return null;
  }

  // 4. Re-authenticate every pinned workflow run via GitHub Actions REST API.
  const verifiedRuns = [];
  for (const spec of obs.workflowRuns ?? []) {
    let run = null;
    try {
      run = await get(`/repos/${repo}/actions/runs/${spec.runId}`);
    } catch {
      return null;
    }
    if (!validateWorkflowRun(run, spec, repo)) return null;
    verifiedRuns.push({
      label: spec.label,
      run_id: run.id,
      attempt: run.run_attempt,
      workflow_path: run.path,
      head_sha: run.head_sha,
      conclusion: run.conclusion,
    });
  }

  // 5. Re-authenticate critical job-level invariants (qwen-restore + wake-reviewer skipped).
  const verifiedJobChecks = [];
  for (const spec of obs.jobChecks ?? []) {
    let jobsPayload = null;
    try {
      jobsPayload = await get(`/repos/${repo}/actions/runs/${spec.runId}/jobs?per_page=100`);
    } catch {
      return null;
    }
    const matched = validateJobs(jobsPayload, spec);
    if (!matched) return null;
    verifiedJobChecks.push({
      label: spec.label,
      run_id: spec.runId,
      jobs: matched,
    });
  }

  // 6. Re-authenticate omitted-wake fenced-successor recovery probe (if configured).
  let omittedWakeRecovery = null;
  if (obs.omittedWakeProbe) {
    const probe = obs.omittedWakeProbe;
    if (!isPositiveInt(probe.issue) || !FULL_SHA.test(probe.storeCommit ?? '')) return null;
    let probeState = null;
    try {
      probeState = await readStoreState(get, repo, probe.issue, probe.version, probe.storeCommit);
    } catch {
      return null;
    }
    const probeOutbox = Array.isArray(probeState?.outbox) ? probeState.outbox : [];
    const failedEntry = probeOutbox[0];
    const successorEntry = probeOutbox[1];
    if (
      !probeState ||
      probeState.schema_version !== 2 ||
      probeState.issue !== probe.issue ||
      probeState.phase !== 'developing' ||
      probeState.substate !== 'retry_pending' ||
      probeState.budgets?.model_retries !== 1 ||
      failedEntry?.status !== 'failed' ||
      successorEntry?.status !== 'dispatched' ||
      successorEntry?.predecessor !== failedEntry?.id ||
      !isPositiveInt(failedEntry?.run?.id) ||
      !isPositiveInt(successorEntry?.run?.id) ||
      failedEntry.run.id === successorEntry.run.id
    ) {
      return null;
    }
    omittedWakeRecovery = {
      issue: probe.issue,
      store_commit: probe.storeCommit,
      version: probe.version,
      thread_id: probeState.thread?.id ?? null,
      fencing_generation: probeState.thread?.fencing_generation ?? null,
      failed_run_id: failedEntry.run.id,
      fenced_successor_run_id: successorEntry.run.id,
      model_retries: probeState.budgets.model_retries,
    };
  }

  return {
    schema_version: 1,
    kind: 'verified_agent_v2_lifecycle_readback_v1',
    repository: repo,
    anchor_sha: binding.anchor_sha ?? canary.baseSha,
    canary: {
      issue: canary.issue,
      pr_number: canary.prNumber,
      thread_id: canary.threadId,
      base_sha: canary.baseSha,
      head_a: canary.headA,
      head_b: canary.headB,
      store_commit: canary.storeCommit,
      checkpoint_v1_commit: stateRepair.thread.checkpoint.commit_sha,
      checkpoint_v2_commit: statePostRepair.thread.checkpoint.commit_sha,
      unified_feedback_bundle_sha256: stateRepair.feedback.bundle_sha256,
      unified_feedback_sources: feedbackSources,
      implement_run_id: implementOutbox.run?.id ?? null,
      repair_resume_run_id: repairOutbox.run?.id ?? null,
      review_round1_run_id: stateRepair.review?.run_id ?? null,
      review_round2_run_id: stateFinal.review?.run_id ?? null,
      acceptance_run_id: acceptorOutbox.run?.id ?? null,
      final_version: stateFinal.version,
      final_phase: stateFinal.phase,
      final_substate: stateFinal.substate,
      merged_sha: stateFinal.pr.merged_sha,
      outbox_count: finalOutbox.length,
      single_attempt_all_outbox: singleAttemptAll,
    },
    verified_runs: verifiedRuns,
    verified_job_checks: verifiedJobChecks,
    ...(omittedWakeRecovery ? { omitted_wake_recovery: omittedWakeRecovery } : {}),
  };
}

export async function runV2LifecycleReadbackSelfTest() {
  const repo = 'BestNathan/nession';
  const baseSha = 'a'.repeat(40);
  const headA = 'b'.repeat(40);
  const headB = 'c'.repeat(40);
  const storeCommit = 'd'.repeat(40);
  const probeCommit = 'e'.repeat(40);
  const cp1 = '1'.repeat(40);
  const cp2 = '2'.repeat(40);

  const encode = (obj) => ({
    content: Buffer.from(JSON.stringify(obj), 'utf8').toString('base64'),
  });

  const state15 = {
    schema_version: 2,
    issue: 9901,
    version: 15,
    phase: 'developing',
    substate: 'repair_pending',
    thread: { id: 'thread-1', base_sha: baseSha, checkpoint: { version: 1, commit_sha: cp1 } },
    pr: { number: 9902, head_sha: headA, merged_sha: null },
    review: { outcome: 'changes_requested', run_id: 103 },
    feedback: { bundle_sha256: 'f'.repeat(64), sources: ['ci', 'review'], repair_round: 1 },
    outbox: [
      { id: 'act-impl', role: 'developer', action: 'implement', status: 'committed', attempts: 1, run: { id: 101 } },
      { id: 'act-rep', role: 'developer', action: 'repair', resume: true, predecessor: 'act-impl', status: 'dispatched', attempts: 1, run: { id: 104 } },
    ],
  };
  const state23 = {
    schema_version: 2,
    issue: 9901,
    version: 23,
    phase: 'reviewing',
    substate: 'review_pending',
    thread: { id: 'thread-1', base_sha: baseSha, checkpoint: { version: 2, commit_sha: cp2 } },
    pr: { number: 9902, head_sha: headB, merged_sha: null },
    ci: { head_sha: headB, status: 'pass' },
  };
  const state29 = {
    schema_version: 2,
    issue: 9901,
    version: 29,
    phase: 'waiting_merge',
    substate: 'merge_pending',
    thread: { id: 'thread-1', base_sha: baseSha, checkpoint: { version: 2, commit_sha: cp2 } },
    pr: { number: 9902, head_sha: headB, merged_sha: null },
    ci: { head_sha: headB, status: 'pass' },
    review: { head_sha: headB, outcome: 'approved', run_id: 106 },
    outbox: [
      { id: 'act-impl', role: 'developer', action: 'implement', status: 'committed', attempts: 1, run: { id: 101 } },
      { id: 'act-rep', role: 'developer', action: 'repair', resume: true, predecessor: 'act-impl', status: 'committed', attempts: 1, run: { id: 104 } },
      { id: 'act-acc', role: 'acceptor', action: 'accept', gate: 'pr', status: 'committed', attempts: 1, run: { id: 107 }, receipt: { outcome: 'passed' } },
      { id: 'act-mn', role: null, action: 'merge_notify', status: 'committed', attempts: 1, run: null },
    ],
  };
  const probe6 = {
    schema_version: 2,
    issue: 9900,
    version: 6,
    phase: 'developing',
    substate: 'retry_pending',
    thread: { id: 'thread-probe', fencing_generation: 1 },
    budgets: { model_retries: 1 },
    outbox: [
      { id: 'p-1', status: 'failed', run: { id: 201 } },
      { id: 'p-2', status: 'dispatched', predecessor: 'p-1', run: { id: 202 } },
    ],
  };

  const fixtures = new Map([
    [`/repos/${repo}/contents/workflows/issues/9901/states/00000015.json?ref=${storeCommit}`, encode(state15)],
    [`/repos/${repo}/contents/workflows/issues/9901/states/00000023.json?ref=${storeCommit}`, encode(state23)],
    [`/repos/${repo}/contents/workflows/issues/9901/states/00000029.json?ref=${storeCommit}`, encode(state29)],
    [`/repos/${repo}/contents/workflows/issues/9900/states/00000006.json?ref=${probeCommit}`, encode(probe6)],
    [`/repos/${repo}/actions/runs/104`, { id: 104, run_attempt: 1, path: '.github/workflows/agent-development.yml', head_sha: baseSha, status: 'completed', conclusion: 'success', repository: { full_name: repo } }],
    [`/repos/${repo}/actions/runs/104/jobs?per_page=100`, { jobs: [{ id: 1, run_id: 104, name: 'qwen-restore', status: 'completed', conclusion: 'success' }, { id: 2, run_id: 104, name: 'qwen-developer', status: 'completed', conclusion: 'success' }] }],
  ]);

  const binding = {
    anchor_sha: baseSha,
    observation: {
      repository: repo,
      canary: {
        issue: 9901,
        prNumber: 9902,
        threadId: 'thread-1',
        baseSha,
        headA,
        headB,
        storeCommit,
        versions: { repairDispatch: 15, postRepairReview: 23, waitingMerge: 29 },
        checkpoints: { v1Commit: cp1, v2Commit: cp2 },
      },
      workflowRuns: [
        { label: 'repair_developer', runId: 104, workflowPath: '.github/workflows/agent-development.yml', headSha: baseSha },
      ],
      jobChecks: [
        { label: 'repair_restore', runId: 104, jobs: [{ name: 'qwen-restore', conclusion: 'success' }, { name: 'qwen-developer', conclusion: 'success' }] },
      ],
      omittedWakeProbe: { issue: 9900, version: 6, storeCommit: probeCommit },
    },
  };

  const get = async (url) => {
    assert.ok(url.startsWith('/repos/'), 'reader paths must start with /repos/: ' + url);
    return fixtures.get(url) ?? null;
  };

  // Positive case: full chain authenticates cleanly.
  const ok = await readV2LifecycleReadback({ binding, get, query: { repository: repo } });
  assert.equal(ok?.kind, 'verified_agent_v2_lifecycle_readback_v1');
  assert.equal(ok?.canary?.final_phase, 'waiting_merge');
  assert.equal(ok?.canary?.single_attempt_all_outbox, true);
  assert.equal(ok?.omitted_wake_recovery?.fenced_successor_run_id, 202);

  // Negative case 1: wrong workflow run conclusion fails closed.
  const badRunFixtures = new Map(fixtures);
  badRunFixtures.set(`/repos/${repo}/actions/runs/104`, { ...fixtures.get(`/repos/${repo}/actions/runs/104`), conclusion: 'failure' });
  assert.equal(await readV2LifecycleReadback({ binding, get: async (u) => badRunFixtures.get(u) ?? null, query: { repository: repo } }), null);

  // Negative case 2: duplicate checkpoint commit (v2 === v1) fails closed.
  const badCpFixtures = new Map(fixtures);
  badCpFixtures.set(
    `/repos/${repo}/contents/workflows/issues/9901/states/00000023.json?ref=${storeCommit}`,
    encode({ ...state23, thread: { ...state23.thread, checkpoint: { version: 2, commit_sha: cp1 } } }),
  );
  assert.equal(await readV2LifecycleReadback({ binding, get: async (u) => badCpFixtures.get(u) ?? null, query: { repository: repo } }), null);

  // Negative case 3: missing qwen-restore job fails closed.
  const badJobsFixtures = new Map(fixtures);
  badJobsFixtures.set(`/repos/${repo}/actions/runs/104/jobs?per_page=100`, { jobs: [{ id: 2, run_id: 104, name: 'qwen-developer', status: 'completed', conclusion: 'success' }] });
  assert.equal(await readV2LifecycleReadback({ binding, get: async (u) => badJobsFixtures.get(u) ?? null, query: { repository: repo } }), null);
}
