// Timer Multi-Execution (#5771) interactive prototype. Pure ES module, zero external dependencies.

export const EXECUTION_TYPES = ['worker_execution', 'session_submit_execution'];
export const FORBIDDEN_DUPLICATE_KEYS = ['model', 'account_ref'];

export function materializeWorkerExecution(timer, workers) {
  if (timer.executor.type !== 'worker_execution') return null;
  const worker = workers.find((w) => w.worker_id === timer.executor.worker_id);
  if (!worker) return null;
  const rev = timer.executor.version_mode === 'pinned'
    ? timer.executor.pinned_revision
    : worker.revision;
  return {
    worker_id: worker.worker_id,
    worker_revision: rev,
    agent_id: worker.agent_id,
    working_dir: worker.working_dir,
    env_files: [...worker.env_files],
    provider_id: worker.provider_id,
    launch_mode: worker.launch_mode,
    cleanup_policy: timer.executor.cleanup_policy_override || worker.cleanup_policy,
    work_ref: timer.executor.work_ref || null,
    base_prompt: worker.base_prompt,
    extra_prompt: timer.executor.extra_prompt || '',
  };
}

export function validateExecutionBinding(binding) {
  const errors = [];
  for (const key of FORBIDDEN_DUPLICATE_KEYS) {
    if (Object.prototype.hasOwnProperty.call(binding, key)) {
      errors.push(`Field "${key}" is rejected: owned solely by #170 ENV abstraction.`);
    }
  }
  if (!EXECUTION_TYPES.includes(binding.type)) {
    errors.push(`Unsupported execution type: ${binding.type}`);
  }
  if (binding.type === 'worker_execution') {
    if (!binding.worker_id) errors.push('Worker is required.');
    if (binding.version_mode === 'pinned' && (!Number.isInteger(Number(binding.pinned_revision)) || Number(binding.pinned_revision) < 1)) {
      errors.push('Pinned revision must be >= 1.');
    }
  } else if (binding.type === 'session_submit_execution') {
    if (!binding.target_session) errors.push('Target session is required.');
    if (!binding.target_instance_id) errors.push('Target instance_id is required for SessionAffinity fencing.');
    if (!binding.prompt || !String(binding.prompt).trim()) errors.push('Prompt is required.');
  }
  return errors;
}

export function applyWorkerRevisionUpdate(state, workerId) {
  const worker = state.workers.find((w) => w.worker_id === workerId);
  if (!worker) return { updated: [], skippedPinned: [] };
  worker.revision += 1;
  const updated = [];
  const skippedPinned = [];
  for (const t of state.timers) {
    if (t.executor.type !== 'worker_execution' || t.executor.worker_id !== workerId) continue;
    if (t.executor.version_mode === 'follow_latest') {
      t.materialized = materializeWorkerExecution(t, state.workers);
      t.revision += 1;
      updated.push(t.timer_id);
    } else {
      skippedPinned.push(t.timer_id);
    }
  }
  return { updated, skippedPinned };
}

export function triggerTimerRun(state, timerId) {
  const timer = state.timers.find((t) => t.timer_id === timerId);
  if (!timer) return { ok: false, error: 'Timer not found.' };
  state.seq += 1;
  const runId = `run-${state.seq}`;

  if (!state.agentOnline && timer.connectivity === 'online_required') {
    const run = {
      run_id: runId,
      timer_id: timerId,
      execution_type: timer.executor.type,
      status: 'blocked',
      cleanup_status: 'not_applicable',
      keep_session: false,
      detail: 'Blocked: online_required timer cannot run while Agent is offline.',
      at: 'just now',
    };
    timer.runs.unshift(run);
    return { ok: false, run, error: run.detail };
  }

  if (timer.executor.type === 'session_submit_execution') {
    const sess = state.sessions.find((s) => s.name === timer.executor.target_session);
    if (!sess || sess.instance_id !== timer.executor.target_instance_id) {
      const run = {
        run_id: runId,
        timer_id: timerId,
        execution_type: 'session_submit_execution',
        status: 'blocked',
        cleanup_status: 'not_applicable',
        keep_session: true,
        detail: 'Blocked: target Session instance_id mismatch (stale incarnation fenced).',
        at: 'just now',
      };
      timer.runs.unshift(run);
      return { ok: false, run, error: run.detail };
    }
    if (state.targetBusyOrStale || sess.busy || sess.manually_controlled) {
      const run = {
        run_id: runId,
        timer_id: timerId,
        execution_type: 'session_submit_execution',
        status: 'blocked',
        cleanup_status: 'not_applicable',
        keep_session: true,
        detail: 'Refused: target Session is busy or manually controlled.',
        at: 'just now',
      };
      timer.runs.unshift(run);
      return { ok: false, run, error: run.detail };
    }
  }

  const hasActive = timer.runs.some((r) => ['running', 'waiting_attention'].includes(r.status));
  if (hasActive) {
    if (timer.overlap === 'queue') {
      const run = {
        run_id: runId,
        timer_id: timerId,
        execution_type: timer.executor.type,
        status: 'scheduled',
        cleanup_status: timer.executor.type === 'session_submit_execution' ? 'not_applicable' : 'pending',
        keep_session: timer.executor.type === 'session_submit_execution',
        detail: 'Queued behind active run (overlap policy: queue).',
        at: 'just now',
      };
      timer.runs.unshift(run);
      return { ok: true, run };
    }
    const run = {
      run_id: runId,
      timer_id: timerId,
      execution_type: timer.executor.type,
      status: 'skipped',
      cleanup_status: 'not_applicable',
      keep_session: false,
      detail: 'Skipped: previous run still active (overlap policy: skip).',
      at: 'just now',
    };
    timer.runs.unshift(run);
    return { ok: true, run };
  }

  const run = timer.executor.type === 'worker_execution'
    ? {
        run_id: runId,
        timer_id: timerId,
        execution_type: 'worker_execution',
        worker_id: timer.materialized.worker_id,
        worker_revision: timer.materialized.worker_revision,
        status: 'running',
        cleanup_status: 'pending',
        keep_session: false,
        detail: state.agentOnline
          ? `Running via WorkerLauncher (${timer.materialized.worker_id}@rev${timer.materialized.worker_revision})`
          : `Running offline via lease + materialized snapshot (${timer.materialized.worker_id}@rev${timer.materialized.worker_revision})`,
        at: 'just now',
      }
    : {
        run_id: runId,
        timer_id: timerId,
        execution_type: 'session_submit_execution',
        session_name: timer.executor.target_session,
        runtime_instance_id: state.sessions.find((s) => s.name === timer.executor.target_session)?.runtime_instance_id,
        status: 'running',
        cleanup_status: 'not_applicable',
        keep_session: true,
        detail: `Submitted prompt to ${timer.executor.target_session} (runtime_instance_id verified)`,
        at: 'just now',
      };

  timer.runs.unshift(run);
  return { ok: true, run };
}

export function applyRunEvent(timer, eventKind) {
  const active = timer.runs.find((r) => ['running', 'waiting_attention'].includes(r.status));
  if (!active) return { changed: false, dequeued: null };

  if (eventKind === 'quiet-terminal') {
    // QuietTerminal must NEVER infer completion.
    active.detail = `${active.detail.split(' · ')[0]} · QuietTerminal observed (still Running; awaiting #5581 event)`;
    return { changed: true, dequeued: null };
  }
  if (eventKind === 'attention') {
    active.status = 'waiting_attention';
    active.detail = 'WaitingAttention (#5581): human confirmation needed; Session preserved.';
    return { changed: true, dequeued: null };
  }
  if (eventKind === 'complete') {
    active.status = 'completed';
    if (active.execution_type === 'session_submit_execution') {
      active.cleanup_status = 'not_applicable';
      active.detail = 'Completed (#5581). Borrowed Session is never auto-reclaimed.';
    } else if (active.keep_session) {
      active.cleanup_status = 'detached_keep_session';
      active.detail = 'Completed (#5581). keep_session fence prevented auto-reclaim.';
    } else if (timer.materialized?.cleanup_policy === 'retain_always') {
      active.cleanup_status = 'retained';
      active.detail = 'Completed (#5581). cleanup_policy=retain_always.';
    } else {
      active.cleanup_status = 'reclaimed';
      active.detail = 'Completed (#5581). All 9 safety checks passed → managed Session reclaimed.';
    }
    return { changed: true, dequeued: dequeueNextScheduled(timer) };
  }
  if (eventKind === 'timeout-stop') {
    active.status = 'failed';
    active.possible_external_side_effect = false;
    active.cleanup_status = active.execution_type === 'session_submit_execution' ? 'not_applicable' : 'retained';
    active.detail = 'Timed out; cancel confirmed Stopped.';
    return { changed: true, dequeued: dequeueNextScheduled(timer) };
  }
  if (eventKind === 'timeout-ambiguous') {
    active.status = 'unknown';
    active.possible_external_side_effect = true;
    active.cleanup_status = active.execution_type === 'session_submit_execution' ? 'not_applicable' : 'retained';
    active.detail = 'Timed out; cancel ambiguous (possible_external_side_effect=true).';
    return { changed: true, dequeued: dequeueNextScheduled(timer) };
  }
  return { changed: false, dequeued: null };
}

function dequeueNextScheduled(timer) {
  const next = [...timer.runs].reverse().find((r) => r.status === 'scheduled');
  if (!next) return null;
  next.status = 'running';
  next.detail = 'Dequeued from overlap Queue after prior run finished.';
  return next.run_id;
}

export function keepSessionFence(timer, runId) {
  const run = timer.runs.find((r) => r.run_id === runId);
  if (!run || run.execution_type === 'session_submit_execution') return false;
  run.keep_session = true;
  if (run.cleanup_status !== 'reclaimed') {
    run.cleanup_status = 'detached_keep_session';
  }
  return true;
}

export function createInitialState(scenario = 'healthy') {
  const workers = [
    {
      worker_id: 'worker-pr-review',
      name: 'PR Review Worker',
      revision: 3,
      agent_id: 'agent-mac-studio',
      working_dir: '/Users/dev/workspace/nession',
      env_files: ['claude-default.env', 'github-ro.env'],
      provider_id: 'claude-code',
      launch_mode: 'managed_acp',
      cleanup_policy: 'reclaim_on_success',
      base_prompt: 'Review changes and report risks.\n\n{{work}}',
    },
    {
      worker_id: 'worker-daily-triage',
      name: 'Daily Ops Triage',
      revision: 2,
      agent_id: 'agent-mbp',
      working_dir: '/srv/ops/triage',
      env_files: ['prod-triage.env'],
      provider_id: 'codex',
      launch_mode: 'managed_acp',
      cleanup_policy: 'reclaim_on_success',
      base_prompt: 'Summarize warnings and anomalies.',
    },
  ];
  const sessions = [
    { name: 'dev-session', instance_id: 'inst-dev-91f2', runtime_instance_id: 'rt-claude-aa11', provider_id: 'claude-code', busy: false, manually_controlled: false },
    { name: 'release-watch', instance_id: 'inst-rel-44c0', runtime_instance_id: 'rt-codex-bb22', provider_id: 'codex', busy: false, manually_controlled: false },
  ];

  const t1 = {
    timer_id: 'timer-nightly-review',
    name: 'Nightly PR Review',
    schedule_kind: 'cron',
    schedule_expr: '0 2 * * * (Asia/Shanghai)',
    connectivity: 'offline_allowed',
    overlap: 'queue',
    timeout_seconds: 900,
    enabled: true,
    revision: 4,
    executor: {
      type: 'worker_execution',
      worker_id: 'worker-pr-review',
      version_mode: 'follow_latest',
      pinned_revision: null,
      work_ref: 'github_issue:BestNathan/nession#5770',
      extra_prompt: 'Prioritize protocol boundary checks.',
      cleanup_policy_override: null,
    },
    materialized: null,
    runs: [
      {
        run_id: 'run-204',
        timer_id: 'timer-nightly-review',
        execution_type: 'worker_execution',
        worker_id: 'worker-pr-review',
        worker_revision: 3,
        status: 'completed',
        cleanup_status: 'reclaimed',
        keep_session: false,
        detail: 'Completed (#5581). All 9 safety checks passed → managed Session reclaimed.',
        at: '02:04',
      },
    ],
  };
  t1.materialized = materializeWorkerExecution(t1, workers);

  const t2 = {
    timer_id: 'timer-pinned-audit',
    name: 'Release Audit (Pinned)',
    schedule_kind: 'once',
    schedule_expr: '2026-12-30 09:00 (local TZ · launchd one-shot cleanup)',
    connectivity: 'online_required',
    overlap: 'skip',
    timeout_seconds: 600,
    enabled: true,
    revision: 2,
    executor: {
      type: 'worker_execution',
      worker_id: 'worker-pr-review',
      version_mode: 'pinned',
      pinned_revision: 3,
      work_ref: null,
      extra_prompt: '',
      cleanup_policy_override: 'retain_always',
    },
    materialized: null,
    runs: [],
  };
  t2.materialized = materializeWorkerExecution(t2, workers);

  const t3 = {
    timer_id: 'timer-standup-ping',
    name: 'Standup Prompt to dev-session',
    schedule_kind: 'interval',
    schedule_expr: 'every 1800s',
    connectivity: 'online_required',
    overlap: 'skip',
    timeout_seconds: 300,
    enabled: true,
    revision: 1,
    executor: {
      type: 'session_submit_execution',
      target_session: 'dev-session',
      target_instance_id: 'inst-dev-91f2',
      expected_conversation_id: 'conv-dev-100',
      prompt: 'Summarize completed tasks and open blockers.',
      work_ref: null,
    },
    materialized: null,
    runs: [
      {
        run_id: 'run-201',
        timer_id: 'timer-standup-ping',
        execution_type: 'session_submit_execution',
        session_name: 'dev-session',
        runtime_instance_id: 'rt-claude-aa11',
        status: 'completed',
        cleanup_status: 'not_applicable',
        keep_session: true,
        detail: 'Completed (#5581). Borrowed Session is never auto-reclaimed.',
        at: '09:30',
      },
    ],
  };

  const timers = scenario === 'empty' ? [] : [t1, t2, t3];
  return {
    scenario,
    agentOnline: scenario !== 'offline',
    targetBusyOrStale: scenario === 'busy',
    mode: 'web',
    surface: 'workspace',
    view: 'list',
    detailTab: 'overview',
    filterType: 'all',
    selectedTimerId: timers[0]?.timer_id || null,
    workers,
    sessions,
    timers,
    overlay: null,
    toast: null,
    seq: 300,
  };
}

function escapeHtml(value) {
  return String(value ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

function statusPillClass(status) {
  if (status === 'completed' || status === 'reclaimed') return 'ok';
  if (status === 'running' || status === 'scheduled') return 'worker';
  if (status === 'waiting_attention' || status === 'unknown' || status === 'detached_keep_session') return 'warn';
  if (status === 'failed' || status === 'blocked') return 'danger';
  return '';
}

function mountApp() {
  const root = document.getElementById('timer-product');
  if (!root) return;
  const page = root.closest('[data-np-root]') || document;
  const device = page.querySelector('[data-np-device]');

  let state = createInitialState('healthy');
  let toastTimer = null;

  const showToast = (msg) => {
    state.toast = msg;
    if (toastTimer) clearTimeout(toastTimer);
    render();
    toastTimer = setTimeout(() => { state.toast = null; render(); }, 3400);
  };

  const syncMode = (width) => {
    const next = Number(width) < 760 ? 'app' : 'web';
    if (state.mode !== next) {
      state.mode = next;
      render();
    }
  };
  page.addEventListener('np:resize', (ev) => { if (ev.detail?.width) syncMode(ev.detail.width); });
  if (device) {
    const w = parseFloat(getComputedStyle(device).getPropertyValue('--np-device-width')) || device.clientWidth || 1180;
    state.mode = w < 760 ? 'app' : 'web';
  }

  // External scenario buttons (outside .np-device)
  const scenarioBtns = [...page.querySelectorAll('[data-scenario]')];
  scenarioBtns.forEach((btn) => btn.addEventListener('click', () => {
    const s = btn.dataset.scenario;
    const prevMode = state.mode;
    state = createInitialState(s);
    state.mode = prevMode;
    scenarioBtns.forEach((b) => b.setAttribute('aria-pressed', String(b === btn)));
    render();
  }));

  page.querySelectorAll('[data-sim]').forEach((btn) => btn.addEventListener('click', () => {
    const sim = btn.dataset.sim;
    if (sim === 'bump-worker') {
      const { updated, skippedPinned } = applyWorkerRevisionUpdate(state, 'worker-pr-review');
      const w = state.workers.find((x) => x.worker_id === 'worker-pr-review');
      showToast(`Worker bumped to rev ${w.revision} · re-materialized: ${updated.length}, pinned kept: ${skippedPinned.length}`);
      return;
    }
    const timer = state.timers.find((t) => t.timer_id === state.selectedTimerId) || state.timers[0];
    if (!timer) return showToast('No timer selected');
    const res = applyRunEvent(timer, sim);
    if (!res.changed) return showToast('No active Running run — click Run Now first.');
    state.view = 'detail';
    state.selectedTimerId = timer.timer_id;
    state.detailTab = 'runs';
    showToast(`Applied ${sim}${res.dequeued ? ` · dequeued ${res.dequeued}` : ''}`);
  }));

  const currentTimer = () => state.timers.find((t) => t.timer_id === state.selectedTimerId);

  const renderList = () => {
    const items = state.timers.filter((t) => state.filterType === 'all' || t.executor.type === state.filterType);
    return `
      <div class="tm-head">
        <div>
          <h1>Timers</h1>
          <p>Schedules trigger pluggable Executions in <code>ExecutorRegistry</code> (model/account live in <code>#170</code> ENV).</p>
        </div>
        <button type="button" class="tm-btn primary" data-action="new-timer">New Timer</button>
      </div>
      <div class="tm-toolbar">
        <div class="tm-seg" role="group" aria-label="Filter by execution type">
          <button type="button" data-action="filter" data-value="all" class="${state.filterType === 'all' ? 'active' : ''}">All</button>
          <button type="button" data-action="filter" data-value="worker_execution" class="${state.filterType === 'worker_execution' ? 'active' : ''}">Worker Execution</button>
          <button type="button" data-action="filter" data-value="session_submit_execution" class="${state.filterType === 'session_submit_execution' ? 'active' : ''}">Session Submit</button>
        </div>
        ${!state.agentOnline ? '<span class="tm-pill warn">Agent offline · offline_allowed leases active</span>' : ''}
        ${state.targetBusyOrStale ? '<span class="tm-pill danger">Target session busy</span>' : ''}
      </div>
      ${items.length === 0 ? `
        <div class="tm-empty">
          <h3>No Timers</h3>
          <p>Create a Timer bound to a reusable Worker or an existing Session.</p>
          <button type="button" class="tm-btn primary" data-action="new-timer">Create Timer</button>
        </div>
      ` : `
        <div class="tm-list">
          ${items.map((t) => {
            const latest = t.runs[0];
            const isWorker = t.executor.type === 'worker_execution';
            return `
              <div class="tm-row">
                <button type="button" class="tm-row-main" data-action="open-timer" data-id="${escapeHtml(t.timer_id)}">
                  <div class="tm-row-title">
                    <strong>${escapeHtml(t.name)}</strong>
                    <span class="tm-pill ${isWorker ? 'worker' : 'submit'}">${isWorker ? 'worker_execution' : 'session_submit'}</span>
                    ${!t.enabled ? '<span class="tm-pill">Paused</span>' : ''}
                  </div>
                  <div class="tm-row-sub">${escapeHtml(t.schedule_expr)}</div>
                </button>
                <div class="tm-meta-cell">
                  ${isWorker
                    ? `<div><code>${escapeHtml(t.materialized?.worker_id)}@rev${t.materialized?.worker_revision}</code></div><div class="tm-row-sub">${escapeHtml(t.executor.version_mode)}</div>`
                    : `<div><code>${escapeHtml(t.executor.target_session)}</code></div><div class="tm-row-sub">inst: ${escapeHtml(t.executor.target_instance_id)}</div>`}
                </div>
                <div class="tm-meta-cell">
                  <div>${escapeHtml(t.connectivity)}</div>
                  <div class="tm-row-sub">${latest ? `<span class="tm-pill ${statusPillClass(latest.status)}">${escapeHtml(latest.status)}</span>` : 'No runs'}</div>
                </div>
                <button type="button" class="tm-btn sm accent" data-action="run-now" data-id="${escapeHtml(t.timer_id)}">Run Now</button>
              </div>
            `;
          }).join('')}
        </div>
      `}
    `;
  };

  const renderDetail = () => {
    const t = currentTimer();
    if (!t) return renderList();
    const isWorker = t.executor.type === 'worker_execution';
    return `
      <div class="tm-detail-head">
        <div>
          <h1>${escapeHtml(t.name)}</h1>
          <div class="tm-detail-meta">
            <span class="tm-pill ${isWorker ? 'worker' : 'submit'}">${escapeHtml(t.executor.type)} v1</span>
            <code>rev ${t.revision}</code>
            <span class="tm-pill">${escapeHtml(t.connectivity)}</span>
            <span class="tm-pill">overlap: ${escapeHtml(t.overlap)}</span>
          </div>
        </div>
        <div class="tm-actions">
          <button type="button" class="tm-btn accent" data-action="run-now" data-id="${escapeHtml(t.timer_id)}">Run Now</button>
          <button type="button" class="tm-btn" data-action="toggle-pause" data-id="${escapeHtml(t.timer_id)}">${t.enabled ? 'Pause' : 'Resume'}</button>
          <button type="button" class="tm-btn danger" data-action="delete-timer" data-id="${escapeHtml(t.timer_id)}">Delete</button>
        </div>
      </div>

      <div class="tm-tabs" role="tablist">
        <button type="button" class="tm-tab ${state.detailTab === 'overview' ? 'active' : ''}" data-action="tab" data-value="overview">Overview</button>
        <button type="button" class="tm-tab ${state.detailTab === 'runs' ? 'active' : ''}" data-action="tab" data-value="runs">Runs (${t.runs.length})</button>
        ${isWorker ? `<button type="button" class="tm-tab ${state.detailTab === 'snapshot' ? 'active' : ''}" data-action="tab" data-value="snapshot">Materialized Snapshot</button>` : ''}
      </div>

      ${state.detailTab === 'overview' ? `
        <div class="tm-facts">
          <div class="tm-fact"><label>Schedule</label><div>${escapeHtml(t.schedule_expr)}</div></div>
          <div class="tm-fact"><label>Execution Policy</label><div>${escapeHtml(t.connectivity)} · overlap=${escapeHtml(t.overlap)} · timeout=${t.timeout_seconds}s</div></div>
          ${isWorker ? `
            <div class="tm-fact"><label>Worker Reference</label><div><code>${escapeHtml(t.executor.worker_id)}</code> · <strong>${escapeHtml(t.executor.version_mode)}</strong> (materialized <code>rev ${t.materialized?.worker_revision}</code>)</div></div>
            <div class="tm-fact"><label>Work Ref / Extra Prompt</label><div>${escapeHtml(t.executor.work_ref || 'none')}${t.executor.extra_prompt ? ` · ${escapeHtml(t.executor.extra_prompt)}` : ''}</div></div>
          ` : `
            <div class="tm-fact"><label>Target SessionAffinity</label><div><code>${escapeHtml(t.executor.target_session)}</code> (instance <code>${escapeHtml(t.executor.target_instance_id)}</code>)</div></div>
            <div class="tm-fact"><label>Cleanup Policy</label><div><code>NotApplicable</code> (borrowed Session is never auto-reclaimed)</div></div>
          `}
        </div>
        ${!isWorker ? `<div class="tm-code-box">${escapeHtml(t.executor.prompt)}</div>` : ''}
      ` : state.detailTab === 'runs' ? `
        ${t.runs.length === 0 ? '<div class="tm-empty"><h3>No runs yet</h3><p>Click Run Now to trigger this Timer.</p></div>' : t.runs.map((r) => `
          <div class="tm-run-card">
            <div class="tm-run-top">
              <div>
                <strong>${escapeHtml(r.run_id)}</strong>
                <span class="tm-pill ${statusPillClass(r.status)}">${escapeHtml(r.status)}</span>
                <span class="tm-pill ${statusPillClass(r.cleanup_status)}">cleanup: ${escapeHtml(r.cleanup_status)}</span>
              </div>
              <div class="tm-actions">
                ${r.execution_type === 'worker_execution' && !r.keep_session && ['running', 'waiting_attention'].includes(r.status)
                  ? `<button type="button" class="tm-btn sm" data-action="keep-session" data-timer="${escapeHtml(t.timer_id)}" data-run="${escapeHtml(r.run_id)}">Keep Session</button>`
                  : ''}
                <span class="tm-row-sub">${escapeHtml(r.at)}</span>
              </div>
            </div>
            <div class="tm-run-meta">
              ${r.worker_id ? `<span>worker: <code>${escapeHtml(r.worker_id)}@rev${r.worker_revision}</code></span>` : ''}
              ${r.runtime_instance_id ? `<span>runtime_instance_id: <code>${escapeHtml(r.runtime_instance_id)}</code></span>` : ''}
              ${r.possible_external_side_effect ? '<span class="tm-pill warn">possible_external_side_effect</span>' : ''}
            </div>
            <div class="tm-row-sub">${escapeHtml(r.detail)}</div>
          </div>
        `).join('')}
      ` : `
        <p class="tm-row-sub" style="margin-bottom:10px">Server pre-materializes this snapshot into <code>TimerDesiredItem</code> (stored <code>0600</code> on Agent) so offline leases run deterministically with exact revision audit.</p>
        <pre class="tm-code-box">${escapeHtml(JSON.stringify(t.materialized, null, 2))}</pre>
      `}
    `;
  };

  const renderCreateOverlay = (ov) => {
    const d = ov.draft;
    const isWorker = d.execType === 'worker_execution';
    return `
      <div class="tm-overlay" data-action="overlay-bg">
        <div class="tm-dialog" role="dialog" aria-modal="true" aria-label="New Timer">
          <div class="tm-dialog-head">
            <h2>New Timer</h2>
            <button type="button" class="tm-btn sm" data-action="close-overlay">Close</button>
          </div>
          <div class="tm-dialog-body">
            ${ov.error ? `<div class="tm-note danger">${escapeHtml(ov.error)}</div>` : ''}
            <label class="tm-field">
              <span>Name</span>
              <input class="tm-input" data-draft="name" value="${escapeHtml(d.name)}" placeholder="e.g. Morning Worker Run">
            </label>
            <div class="tm-field">
              <span>Execution Type (<code>ExecutorRegistry</code> · legacy inline <code>session</code> v1 retired)</span>
              <div class="tm-radio-row">
                <button type="button" class="tm-radio-card ${isWorker ? 'selected' : ''}" data-action="set-exec-type" data-value="worker_execution">
                  <strong>Worker Execution</strong>
                  <small>Trigger a #5770 Worker template</small>
                </button>
                <button type="button" class="tm-radio-card ${!isWorker ? 'selected' : ''}" data-action="set-exec-type" data-value="session_submit_execution">
                  <strong>Session Submit</strong>
                  <small>Submit prompt into existing Session</small>
                </button>
              </div>
              <small>Extensible registry: future types (e.g. command / webhook) plug in here without changing Timer scheduling. Model &amp; account live in <code>#170</code> ENV.</small>
            </div>
            ${isWorker ? `
              <div class="tm-cols-2">
                <label class="tm-field">
                  <span>Worker</span>
                  <select class="tm-select" data-draft="workerId">
                    ${state.workers.map((w) => `<option value="${escapeHtml(w.worker_id)}" ${d.workerId === w.worker_id ? 'selected' : ''}>${escapeHtml(w.name)} (rev ${w.revision})</option>`).join('')}
                  </select>
                </label>
                <label class="tm-field">
                  <span>Version Mode</span>
                  <select class="tm-select" data-draft="versionMode">
                    <option value="follow_latest" ${d.versionMode === 'follow_latest' ? 'selected' : ''}>follow_latest</option>
                    <option value="pinned" ${d.versionMode === 'pinned' ? 'selected' : ''}>pinned revision</option>
                  </select>
                </label>
              </div>
              ${d.versionMode === 'pinned' ? `<label class="tm-field"><span>Pinned Revision</span><input class="tm-input" type="number" data-draft="pinnedRev" value="${escapeHtml(d.pinnedRev)}"></label>` : ''}
              <label class="tm-field">
                <span>Extra Prompt (optional)</span>
                <input class="tm-input" data-draft="extraPrompt" value="${escapeHtml(d.extraPrompt)}" placeholder="Optional additional instruction">
              </label>
            ` : `
              <label class="tm-field">
                <span>Target Session (SessionAffinity pinned)</span>
                <select class="tm-select" data-draft="targetSession">
                  ${state.sessions.map((s) => `<option value="${escapeHtml(s.name)}" ${d.targetSession === s.name ? 'selected' : ''}>${escapeHtml(s.name)} (${escapeHtml(s.instance_id)} · ${escapeHtml(s.runtime_instance_id)})</option>`).join('')}
                </select>
              </label>
              <label class="tm-field">
                <span>Prompt</span>
                <textarea class="tm-textarea" data-draft="prompt">${escapeHtml(d.prompt)}</textarea>
              </label>
              <div class="tm-note">Borrowed Session: never auto-reclaimed (<code>cleanup_status = not_applicable</code>, <code>keep_session = true</code>).</div>
            `}
            <div class="tm-cols-2">
              <label class="tm-field">
                <span>Schedule</span>
                <select class="tm-select" data-draft="scheduleKind">
                  <option value="cron" ${d.scheduleKind === 'cron' ? 'selected' : ''}>Cron (0 9 * * *)</option>
                  <option value="interval" ${d.scheduleKind === 'interval' ? 'selected' : ''}>Interval (every 1800s)</option>
                  <option value="once" ${d.scheduleKind === 'once' ? 'selected' : ''}>Once (local TZ · auto-cleanup)</option>
                </select>
              </label>
              <label class="tm-field">
                <span>Connectivity / Overlap</span>
                <select class="tm-select" data-draft="connectivity">
                  <option value="offline_allowed" ${d.connectivity === 'offline_allowed' ? 'selected' : ''}>offline_allowed (lease)</option>
                  <option value="online_required" ${d.connectivity === 'online_required' ? 'selected' : ''}>online_required</option>
                </select>
              </label>
            </div>
          </div>
          <div class="tm-dialog-foot">
            <button type="button" class="tm-btn" data-action="close-overlay">Cancel</button>
            <button type="button" class="tm-btn primary" data-action="save-timer">Create Timer</button>
          </div>
        </div>
      </div>
    `;
  };

  const renderTerminal = () => `
    <div class="tm-terminal">
      <div class="tm-row-sub">dev-session · agent-mac-studio</div>
      <pre>~/workspace/nession $ cargo test -p nession-agent timer
running 29 tests
test result: ok. 29 passed; 0 failed

~/workspace/nession $ ▋</pre>
      <button type="button" class="tm-btn" data-action="open-workspace">Open Workspace</button>
    </div>
  `;

  const render = () => {
    const t = currentTimer();
    const crumb = state.view === 'detail' && t ? t.name : 'Timers';
    if (state.mode === 'app') {
      root.innerHTML = `
        <div class="tm-app-layout" data-mode="app">
          <header class="tm-app-header">
            <button type="button" class="tm-app-back" data-action="app-back" aria-label="Back">‹</button>
            <strong>${state.surface === 'terminal' ? 'Terminal' : escapeHtml(crumb)}</strong>
            <div class="tm-app-header-end">
              ${state.view === 'list' && state.surface === 'workspace' ? '<button type="button" class="tm-btn sm primary" data-action="new-timer">New</button>' : ''}
            </div>
          </header>
          ${state.surface === 'terminal' ? renderTerminal() : `
            <div class="tm-app-scroll">${state.view === 'detail' ? renderDetail() : renderList()}</div>
            <div class="tm-capsule-zone">
              <button type="button" class="tm-return-circle" data-action="open-terminal" aria-label="Return to Terminal">↶</button>
              <div class="tm-capsule-pill">Workspace · Timers</div>
            </div>
          `}
          ${state.overlay ? renderCreateOverlay(state.overlay) : ''}
          ${state.toast ? `<div class="tm-toast" role="status">${escapeHtml(state.toast)}</div>` : ''}
        </div>
      `;
    } else {
      root.innerHTML = `
        <div class="tm-web-layout" data-mode="web">
          <aside class="tm-sidebar" aria-label="Agents and Sessions">
            <div class="tm-brand"><span class="tm-mark">N</span><span>Nession</span></div>
            <div class="tm-sidebar-scroll">
              <div class="tm-sidebar-label"><span>Agents</span><span>2</span></div>
              <div class="tm-agent-row"><span class="tm-dot ${state.agentOnline ? 'online' : 'offline'}"></span><span>mac-studio.local</span><small>${state.agentOnline ? 'online' : 'offline'}</small></div>
              <div class="tm-agent-row"><span class="tm-dot online"></span><span>macbook-pro</span><small>online</small></div>
              <div class="tm-session-divider"><span>Sessions</span><span>${state.sessions.length}</span></div>
              ${state.sessions.map((s) => `
                <div class="tm-side-item">
                  <div class="tm-side-item-top"><span class="tm-dot online"></span><span>${escapeHtml(s.name)}</span></div>
                  <small>${escapeHtml(s.provider_id)} · ${escapeHtml(s.instance_id)}</small>
                </div>
              `).join('')}
            </div>
            <div class="tm-sidebar-foot"><span>Executors</span><span>2 registered</span></div>
          </aside>
          <div class="tm-web-main">
            ${state.surface === 'terminal' ? renderTerminal() : `
              <div class="tm-shell">
                <div class="tm-context-bar">
                  <div class="tm-crumbs">
                    <span>Workspace</span><span>/</span>
                    ${state.view === 'detail' ? `<button type="button" data-action="back-list">Timers</button><span>/</span><strong>${escapeHtml(crumb)}</strong>` : '<strong>Timers</strong>'}
                  </div>
                  <span>${state.timers.length} timers</span>
                </div>
                <div class="tm-scroll">${state.view === 'detail' ? renderDetail() : renderList()}</div>
                <div class="tm-capsule-zone">
                  <button type="button" class="tm-return-circle" data-action="open-terminal" aria-label="Return to Terminal">↶</button>
                  <div class="tm-capsule-pill">Workspace · Timers</div>
                </div>
              </div>
            `}
          </div>
          ${state.overlay ? renderCreateOverlay(state.overlay) : ''}
          ${state.toast ? `<div class="tm-toast" role="status">${escapeHtml(state.toast)}</div>` : ''}
        </div>
      `;
    }
    bindEvents();
  };

  const bindEvents = () => {
    root.querySelectorAll('[data-draft]').forEach((el) => {
      el.addEventListener('input', () => { if (state.overlay) state.overlay.draft[el.dataset.draft] = el.value; });
      el.addEventListener('change', () => {
        if (state.overlay) {
          state.overlay.draft[el.dataset.draft] = el.value;
          if (el.dataset.draft === 'versionMode') render();
        }
      });
    });

    root.querySelectorAll('[data-action]').forEach((el) => {
      el.addEventListener('click', (ev) => {
        const a = el.dataset.action;
        if (a === 'overlay-bg') { if (ev.target === el) { state.overlay = null; render(); } return; }
        if (a === 'close-overlay') { state.overlay = null; render(); return; }
        if (a === 'open-terminal') { state.surface = 'terminal'; render(); return; }
        if (a === 'open-workspace') { state.surface = 'workspace'; render(); return; }
        if (a === 'back-list') { state.view = 'list'; render(); return; }
        if (a === 'app-back') {
          if (state.surface === 'terminal') state.surface = 'workspace';
          else if (state.overlay) state.overlay = null;
          else if (state.view === 'detail') state.view = 'list';
          else state.surface = 'terminal';
          render();
          return;
        }
        if (a === 'filter') { state.filterType = el.dataset.value; render(); return; }
        if (a === 'tab') { state.detailTab = el.dataset.value; render(); return; }
        if (a === 'open-timer') { state.selectedTimerId = el.dataset.id; state.view = 'detail'; state.detailTab = 'overview'; render(); return; }
        if (a === 'new-timer') {
          state.overlay = {
            error: '',
            draft: {
              name: '',
              execType: 'worker_execution',
              workerId: state.workers[0].worker_id,
              versionMode: 'follow_latest',
              pinnedRev: String(state.workers[0].revision),
              extraPrompt: '',
              targetSession: state.sessions[0].name,
              prompt: 'Check status and summarize updates.',
              scheduleKind: 'cron',
              connectivity: 'offline_allowed',
            },
          };
          render();
          return;
        }
        if (a === 'set-exec-type' && state.overlay) {
          state.overlay.draft.execType = el.dataset.value;
          state.overlay.error = '';
          render();
          return;
        }
        if (a === 'save-timer' && state.overlay) {
          const d = state.overlay.draft;
          if (!d.name.trim()) { state.overlay.error = 'Timer name is required.'; render(); return; }
          const binding = d.execType === 'worker_execution'
            ? {
                type: 'worker_execution',
                worker_id: d.workerId,
                version_mode: d.versionMode,
                pinned_revision: d.versionMode === 'pinned' ? Number(d.pinnedRev) : null,
                work_ref: null,
                extra_prompt: d.extraPrompt.trim(),
                cleanup_policy_override: null,
              }
            : {
                type: 'session_submit_execution',
                target_session: d.targetSession,
                target_instance_id: state.sessions.find((s) => s.name === d.targetSession)?.instance_id || '',
                prompt: d.prompt,
                work_ref: null,
              };
          const errs = validateExecutionBinding(binding);
          if (errs.length > 0) { state.overlay.error = errs[0]; render(); return; }
          state.seq += 1;
          const timer = {
            timer_id: `timer-${state.seq}`,
            name: d.name.trim(),
            schedule_kind: d.scheduleKind,
            schedule_expr: d.scheduleKind === 'cron' ? '0 9 * * * (local TZ)' : d.scheduleKind === 'interval' ? 'every 1800s' : 'once (local TZ · launchd cleanup)',
            connectivity: d.connectivity,
            overlap: 'queue',
            timeout_seconds: 600,
            enabled: true,
            revision: 1,
            executor: binding,
            materialized: null,
            runs: [],
          };
          timer.materialized = materializeWorkerExecution(timer, state.workers);
          state.timers.unshift(timer);
          state.selectedTimerId = timer.timer_id;
          state.view = 'detail';
          state.overlay = null;
          showToast(`Created ${timer.name} (${binding.type})`);
          return;
        }
        if (a === 'run-now') {
          const res = triggerTimerRun(state, el.dataset.id);
          state.selectedTimerId = el.dataset.id;
          state.view = 'detail';
          state.detailTab = 'runs';
          showToast(res.ok ? `Run ${res.run.run_id}: ${res.run.status}` : res.error);
          return;
        }
        if (a === 'keep-session') {
          const t = state.timers.find((x) => x.timer_id === el.dataset.timer);
          if (t && keepSessionFence(t, el.dataset.run)) {
            showToast('keep_session fence enabled · auto-reclaim blocked');
          }
          return;
        }
        if (a === 'toggle-pause') {
          const t = state.timers.find((x) => x.timer_id === el.dataset.id);
          if (t) { t.enabled = !t.enabled; showToast(t.enabled ? 'Timer resumed' : 'Timer paused'); }
          return;
        }
        if (a === 'delete-timer') {
          state.timers = state.timers.filter((x) => x.timer_id !== el.dataset.id);
          state.selectedTimerId = state.timers[0]?.timer_id || null;
          state.view = 'list';
          showToast('Timer deleted (tombstoned)');
        }
      });
    });
  };

  render();
}

if (typeof document !== 'undefined') {
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', mountApp, { once: true });
  else mountApp();
}
