// Timer Run Timeline & On-Demand Execution Logs (#5773). Pure ES module, zero dependencies.

export const TIMELINE_MAX_EVENTS = 64;

export const SECRET_PREFIXES = ['sk-', 'ghp_', 'github_pat_', 'glpat-', 'xoxb-', 'xoxp-', 'AKIA'];

export function sanitizeLogText(input) {
  let out = String(input ?? '');
  for (const prefix of SECRET_PREFIXES) {
    let idx = out.indexOf(prefix);
    while (idx !== -1) {
      let end = out.length;
      for (let i = idx; i < out.length; i += 1) {
        if (/[\s"',;]/.test(out[i])) {
          end = i;
          break;
        }
      }
      out = `${out.slice(0, idx)}[REDACTED]${out.slice(end)}`;
      idx = out.indexOf(prefix, idx + '[REDACTED]'.length);
    }
  }
  return out;
}

export function truncateTimelineHeadTail(events, max = TIMELINE_MAX_EVENTS) {
  if (events.length <= max) return { events: [...events], truncated: false };
  const headCount = Math.floor(max / 2);
  const tailCount = max - headCount;
  return {
    events: [...events.slice(0, headCount), ...events.slice(events.length - tailCount)],
    truncated: true,
  };
}

export function fetchRunTimeline(state, runId) {
  const run = state.runs.find((r) => r.run_id === runId);
  if (!run) return { available: false, unavailable_reason: 'not_found', events: [], truncated: false };
  if (!state.agentOnline) {
    return { available: false, unavailable_reason: 'agent_offline', events: [], truncated: false };
  }
  if (run.pruned_locally) {
    return { available: false, unavailable_reason: 'pruned_locally', events: [], truncated: false };
  }
  return {
    available: true,
    events: run.local_timeline,
    quiet_terminal_count: run.quiet_terminal_count || 0,
    truncated: Boolean(run.timeline_truncated),
  };
}

export function fetchRunLog(state, runId, { level = 'all', query = '', showOlder = false } = {}) {
  const run = state.runs.find((r) => r.run_id === runId);
  if (!run) return { available: false, unavailable_reason: 'not_found', lines: [], has_more: false };
  if (!state.agentOnline) {
    return { available: false, unavailable_reason: 'agent_offline', lines: [], has_more: false };
  }
  if (run.pruned_locally) {
    return { available: false, unavailable_reason: 'pruned_locally', lines: [], has_more: false };
  }
  const all = showOlder ? [...(run.older_logs || []), ...run.local_logs] : [...run.local_logs];
  const q = query.trim().toLowerCase();
  const filtered = all
    .map((line) => ({ ...line, msg: sanitizeLogText(line.msg) }))
    .filter((line) => (level === 'all' || line.level === level) && (!q || `${line.stage} ${line.msg}`.toLowerCase().includes(q)));
  return {
    available: true,
    lines: filtered,
    has_more: !showOlder && Boolean(run.older_logs?.length),
    truncated: Boolean(run.logs_truncated),
  };
}

export function drillDownTarget(run) {
  if (['running', 'waiting_attention'].includes(run.status) || ['retained', 'detached_keep_session'].includes(run.cleanup_status)) {
    return run.session_name ? { kind: 'open_session', label: `Open Session (${run.session_name})` } : null;
  }
  if (run.cleanup_status === 'reclaimed' && run.conversation_id) {
    return { kind: 'view_conversation', label: `View Conversation (${run.conversation_id})` };
  }
  return null;
}

export function createInitialState(scenario = 'online') {
  const runs = [
    {
      run_id: 'run-410',
      timer_name: 'Nightly PR Review',
      execution_type: 'worker_execution',
      worker_ref: 'worker-pr-review@rev3',
      work_ref: 'BestNathan/nession#5770',
      status: 'running',
      cleanup_status: 'pending',
      session_name: 'wk-pr-review-410',
      conversation_id: 'conv-pr-410',
      duration_label: 'running · 52s',
      at: '15:02:00',
      failure_summary: null,
      quiet_terminal_count: 2,
      local_timeline: [
        { stage: 'trigger_received', tone: 'ok', time: '15:02:00.120', delta: '+0.0s', summary: 'Triggered by launchd (lag_ms: 120ms)', meta: 'source=launchd planned_slot=15:02:00' },
        { stage: 'policy_checked', tone: 'ok', time: '15:02:00.180', delta: '+0.1s', summary: 'Epoch 4 valid · offline_allowed lease OK · overlap allowed', meta: 'epoch=4 lease_ttl=6h overlap=queue' },
        { stage: 'prepared', tone: 'ok', time: '15:02:00.410', delta: '+0.2s', summary: 'Materialized worker-pr-review@rev3 + live #5770 Work Context', meta: 'env_keys=[ANTHROPIC_API_KEY,GITHUB_TOKEN] (values omitted)' },
        { stage: 'session_ready', tone: 'ok', time: '15:02:02.050', delta: '+1.6s', summary: 'Created managed Session wk-pr-review-410 with read-only sandbox', meta: 'cwd=/Users/dev/workspace/nession sandbox=read-only-strict' },
        { stage: 'prompt_submitted', tone: 'ok', time: '15:02:02.890', delta: '+0.8s', summary: 'Submitted prompt · recorded #2541 Work <-> Session binding', meta: 'receipt=turn-410-a conv=conv-pr-410' },
        { stage: 'event_observed', tone: 'warn', time: '15:02:48.200', delta: '+45.3s', summary: 'Running (#5581) · awaiting turn completion', meta: 'quiet_terminal_collapsed=2 (never treated as done)' },
      ],
      older_logs: [
        { ts: '15:02:00', stage: 'trigger', level: 'info', msg: 'Received opaque trigger trig-410 from launchd' },
      ],
      local_logs: [
        { ts: '15:02:00', stage: 'policy', level: 'info', msg: 'Verified epoch=4 lease valid; overlap=queue -> allow' },
        { ts: '15:02:00', stage: 'prepare', level: 'info', msg: 'Resolved ENV keys [ANTHROPIC_API_KEY, GITHUB_TOKEN] (values redacted)' },
        { ts: '15:02:02', stage: 'session', level: 'info', msg: 'Created tmux session wk-pr-review-410 (sandbox=read-only-strict)' },
        { ts: '15:02:02', stage: 'submit', level: 'info', msg: 'CodingAgentEndpoint::submit accepted receipt=turn-410-a' },
        { ts: '15:02:31', stage: 'observe', level: 'warn', msg: 'Quiet terminal observed (count=2); keeping status=running' },
      ],
      pruned_locally: false,
      logs_truncated: false,
      timeline_truncated: false,
    },
    {
      run_id: 'run-409',
      timer_name: 'Nightly PR Review',
      execution_type: 'worker_execution',
      worker_ref: 'worker-pr-review@rev3',
      work_ref: 'BestNathan/nession#5769',
      status: 'failed',
      cleanup_status: 'retained',
      session_name: 'wk-pr-review-409',
      conversation_id: 'conv-pr-409',
      duration_label: '14.3s',
      at: '14:10:00',
      // 2=A concise sanitized failure summary stored on Server TimerRunRecord
      failure_summary: [
        'provider enter refused: env profile claude-default.env missing required key',
        'worker=worker-pr-review@rev3 cwd=/Users/dev/workspace/nession',
        'session wk-pr-review-409 retained for inspection (no token emitted)',
      ].join('\n'),
      quiet_terminal_count: 0,
      local_timeline: [
        { stage: 'trigger_received', tone: 'ok', time: '14:10:00.090', delta: '+0.0s', summary: 'Triggered by manual Run Now', meta: 'source=manual' },
        { stage: 'policy_checked', tone: 'ok', time: '14:10:00.140', delta: '+0.1s', summary: 'Epoch 4 valid · online_required OK', meta: 'epoch=4' },
        { stage: 'prepared', tone: 'ok', time: '14:10:00.380', delta: '+0.2s', summary: 'Materialized worker-pr-review@rev3', meta: 'env_keys=[GITHUB_TOKEN]' },
        { stage: 'session_ready', tone: 'error', time: '14:10:14.210', delta: '+13.8s', summary: 'Provider enter failed: missing required ENV key', meta: 'error_code=env_missing_key' },
        { stage: 'finalized', tone: 'warn', time: '14:10:14.300', delta: '+0.1s', summary: 'Retained Session wk-pr-review-409 (run did not succeed)', meta: 'cleanup=retained' },
      ],
      local_logs: [
        { ts: '14:10:00', stage: 'prepare', level: 'info', msg: 'Bound env keys [GITHUB_TOKEN] (values omitted)' },
        { ts: '14:10:14', stage: 'session', level: 'error', msg: 'provider enter refused: missing ANTHROPIC_API_KEY in claude-default.env' },
        { ts: '14:10:14', stage: 'finalize', level: 'warn', msg: 'Skipping reclaim because status=failed; retaining wk-pr-review-409' },
      ],
      pruned_locally: false,
    },
    {
      run_id: 'run-408',
      timer_name: 'Nightly PR Review',
      execution_type: 'worker_execution',
      worker_ref: 'worker-pr-review@rev3',
      work_ref: 'BestNathan/nession#5767',
      status: 'completed',
      cleanup_status: 'reclaimed',
      session_name: 'wk-pr-review-408',
      conversation_id: 'conv-pr-408',
      duration_label: '1m 24s',
      at: '02:00:00',
      failure_summary: null,
      quiet_terminal_count: 3,
      local_timeline: [
        { stage: 'trigger_received', tone: 'ok', time: '02:00:00.080', delta: '+0.0s', summary: 'Triggered by launchd (lag_ms: 80ms)', meta: 'source=launchd' },
        { stage: 'policy_checked', tone: 'ok', time: '02:00:00.120', delta: '+0.0s', summary: 'Epoch 4 valid · offline_allowed lease OK', meta: 'overlap=queue' },
        { stage: 'prepared', tone: 'ok', time: '02:00:00.390', delta: '+0.3s', summary: 'Materialized worker-pr-review@rev3 + #5767 Work Context', meta: 'env_keys=[ANTHROPIC_API_KEY,GITHUB_TOKEN]' },
        { stage: 'session_ready', tone: 'ok', time: '02:00:02.110', delta: '+1.7s', summary: 'Created managed Session wk-pr-review-408', meta: 'sandbox=read-only-strict' },
        { stage: 'prompt_submitted', tone: 'ok', time: '02:00:02.980', delta: '+0.9s', summary: 'Submitted prompt · receipt turn-408-a', meta: 'conv=conv-pr-408' },
        { stage: 'event_observed', tone: 'ok', time: '02:01:22.400', delta: '+79.4s', summary: 'Completed (#5581) · 3 quiet_terminal ticks ignored', meta: 'business_outcome=ok' },
        { stage: 'user_action', tone: 'ok', time: '02:01:22.500', delta: '+0.1s', summary: 'No manual takeover or cancel requested', meta: 'keep_session=false' },
        { stage: 'finalized', tone: 'ok', time: '02:01:24.100', delta: '+1.6s', summary: '9/9 safety checks passed → managed Session reclaimed', meta: 'cleanup=reclaimed' },
      ],
      older_logs: [
        { ts: '02:00:00', stage: 'trigger', level: 'info', msg: 'launchd slot 02:00:00 delivered trigger trig-408' },
      ],
      local_logs: [
        { ts: '02:00:00', stage: 'prepare', level: 'info', msg: 'Composed prompt with WorkRef BestNathan/nession#5767' },
        { ts: '02:00:02', stage: 'submit', level: 'info', msg: 'Submitted with header token ghp_exampleSecretToken12345 stripped' },
        { ts: '02:00:44', stage: 'observe', level: 'warn', msg: 'Quiet terminal observed (count=3); waiting for #5581 completion' },
        { ts: '02:01:22', stage: 'observe', level: 'info', msg: 'Received #5581 ExecutionCompleted business_outcome=ok' },
        { ts: '02:01:23', stage: 'finalize', level: 'error', msg: 'Transient cleanup retry succeeded (attempt 2/2); no secret leaked sk-abc999' },
        { ts: '02:01:24', stage: 'finalize', level: 'info', msg: '9/9 reclaim checks passed -> session wk-pr-review-408 reclaimed' },
      ],
      pruned_locally: false,
    },
    {
      run_id: 'run-407',
      timer_name: 'Standup Ping',
      execution_type: 'session_submit_execution',
      worker_ref: null,
      work_ref: null,
      status: 'blocked',
      cleanup_status: 'not_applicable',
      session_name: 'dev-session',
      conversation_id: null,
      duration_label: '0.2s',
      at: '09:30:00',
      failure_summary: [
        'Refused before send: target Session dev-session is busy',
        'instance_id=inst-dev-91f2 runtime_instance_id=rt-claude-aa11',
        'borrowed Session untouched (cleanup_status=not_applicable)',
      ].join('\n'),
      quiet_terminal_count: 0,
      local_timeline: [
        { stage: 'trigger_received', tone: 'ok', time: '09:30:00.040', delta: '+0.0s', summary: 'Triggered by interval schedule', meta: 'source=launchd' },
        { stage: 'policy_checked', tone: 'error', time: '09:30:00.200', delta: '+0.2s', summary: 'Refused: target Session dev-session busy', meta: 'cleanup=not_applicable' },
      ],
      local_logs: [
        { ts: '09:30:00', stage: 'session', level: 'error', msg: 'Refused before send: dev-session busy (human/agent turn active)' },
      ],
      pruned_locally: false,
    },
    {
      run_id: 'run-301',
      timer_name: 'Nightly PR Review',
      execution_type: 'worker_execution',
      worker_ref: 'worker-pr-review@rev2',
      work_ref: null,
      status: 'completed',
      cleanup_status: 'reclaimed',
      session_name: 'wk-pr-review-301',
      conversation_id: 'conv-pr-301',
      duration_label: '1m 05s',
      at: 'Dec 18',
      failure_summary: null,
      quiet_terminal_count: 0,
      local_timeline: [],
      local_logs: [],
      pruned_locally: true,
    },
  ];

  return {
    scenario,
    agentOnline: scenario !== 'offline',
    mode: 'web',
    appView: 'detail', // 'runs' | 'detail'
    selectedRunId: 'run-408',
    activeTab: 'timeline', // 'timeline' | 'log'
    logLoadedFor: {}, // runId -> boolean (proves on-demand fetch!)
    showOlderFor: {},
    logLevel: 'all',
    logQuery: '',
    toast: null,
    runs,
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

function statusPill(status) {
  const cls = ['completed', 'reclaimed'].includes(status) ? 'ok'
    : ['running'].includes(status) ? 'info'
      : ['waiting_attention', 'retained', 'detached_keep_session'].includes(status) ? 'warn'
        : ['failed', 'blocked'].includes(status) ? 'danger' : '';
  return `<span class="ob-pill ${cls}">${escapeHtml(status)}</span>`;
}

function mountApp() {
  const root = document.getElementById('obs-product');
  if (!root) return;
  const page = root.closest('[data-np-root]') || document;
  const device = page.querySelector('[data-np-device]');

  let state = createInitialState('online');
  let toastTimer = null;
  let liveSeq = 1;

  const showToast = (msg) => {
    state.toast = msg;
    if (toastTimer) clearTimeout(toastTimer);
    render();
    toastTimer = setTimeout(() => { state.toast = null; render(); }, 3000);
  };

  const syncMode = (width) => {
    const next = Number(width) < 760 ? 'app' : 'web';
    if (state.mode !== next) { state.mode = next; render(); }
  };
  page.addEventListener('np:resize', (ev) => { if (ev.detail?.width) syncMode(ev.detail.width); });
  if (device) {
    const w = parseFloat(getComputedStyle(device).getPropertyValue('--np-device-width')) || device.clientWidth || 1180;
    state.mode = w < 760 ? 'app' : 'web';
  }

  const scenBtns = [...page.querySelectorAll('[data-scenario]')];
  scenBtns.forEach((btn) => btn.addEventListener('click', () => {
    state.scenario = btn.dataset.scenario;
    state.agentOnline = state.scenario !== 'offline';
    scenBtns.forEach((b) => b.setAttribute('aria-pressed', String(b === btn)));
    render();
  }));

  page.querySelectorAll('[data-sim="append-log"]').forEach((btn) => btn.addEventListener('click', () => {
    const r = state.runs.find((x) => x.run_id === 'run-410');
    if (r) {
      r.local_logs.push({ ts: `15:02:${50 + liveSeq}`, stage: 'observe', level: 'info', msg: `Live agent heartbeat #${liveSeq} (turn active)` });
      liveSeq += 1;
      showToast('Appended live Agent log line on run-410 — open Log & click Refresh tail');
    }
  }));

  const currentRun = () => state.runs.find((r) => r.run_id === state.selectedRunId) || state.runs[0];

  const renderRunsList = () => `
    <div class="ob-runs-title">Nightly PR Review · Runs (${state.runs.length})</div>
    ${state.runs.map((r) => `
      <button type="button" class="ob-run-item ${r.run_id === state.selectedRunId ? 'selected' : ''}" data-action="select-run" data-id="${escapeHtml(r.run_id)}">
        <div class="ob-run-item-top">
          <strong>${escapeHtml(r.run_id)}</strong>
          ${statusPill(r.status)}
        </div>
        <div class="ob-run-item-sub">
          <span>${escapeHtml(r.worker_ref || r.session_name)}</span>
          <span>·</span>
          <span>${escapeHtml(r.duration_label)}</span>
        </div>
        <div class="ob-run-item-sub">
          <span>cleanup: ${escapeHtml(r.cleanup_status)}</span>
          ${r.pruned_locally ? '<span>· pruned</span>' : ''}
        </div>
      </button>
    `).join('')}
  `;

  const renderTimeline = (run) => {
    const tl = fetchRunTimeline(state, run.run_id);
    if (!tl.available) {
      return `
        <div class="ob-banner warn">
          <strong>Execution Timeline unavailable (<code>${escapeHtml(tl.unavailable_reason)}</code>).</strong>
          <p style="margin-top:4px">${tl.unavailable_reason === 'agent_offline'
            ? 'Timeline lives exclusively on the executing Agent. Server does not store timeline events; reconnect Agent to inspect full steps.'
            : 'Local timeline exceeded Agent retention window and was pruned.'}</p>
        </div>
      `;
    }
    return `
      ${tl.quiet_terminal_count > 0 ? `
        <div class="ob-banner" style="margin-top:0;margin-bottom:14px">
          Collapsed <strong>${tl.quiet_terminal_count}</strong> <code>quiet_terminal</code> ticks (terminal silence is never inferred as completion).
        </div>
      ` : ''}
      <div class="ob-timeline">
        ${tl.events.map((ev) => `
          <div class="ob-event ${escapeHtml(ev.tone)}">
            <span class="ob-event-dot"></span>
            <div class="ob-event-top">
              <strong>${escapeHtml(ev.stage)}</strong>
              <span class="ob-delta">${escapeHtml(ev.delta)}</span>
              <span class="ob-event-time">${escapeHtml(ev.time)}</span>
            </div>
            <div class="ob-event-summary">${escapeHtml(ev.summary)}</div>
            <div class="ob-event-meta">${escapeHtml(ev.meta)}</div>
          </div>
        `).join('')}
      </div>
    `;
  };

  const renderLogs = (run) => {
    if (!state.logLoadedFor[run.run_id]) {
      return `
        <div class="ob-banner">
          Logs are fetched on demand from the executing Agent (<code>agent.timer.run-log</code>).
          <div style="margin-top:8px"><button type="button" class="ob-btn sm primary" data-action="load-log">Fetch Agent Logs</button></div>
        </div>
      `;
    }
    const res = fetchRunLog(state, run.run_id, {
      level: state.logLevel,
      query: state.logQuery,
      showOlder: Boolean(state.showOlderFor[run.run_id]),
    });
    if (!res.available) {
      return `
        <div class="ob-banner warn">
          <strong>Local execution log unavailable (<code>${escapeHtml(res.unavailable_reason)}</code>).</strong>
          <p style="margin-top:4px">${res.unavailable_reason === 'agent_offline'
            ? 'Agent is offline. Raw logs are never persisted on Server; concise failure summary above stays readable.'
            : 'Local log file expired and was pruned from Agent disk.'}</p>
        </div>
      `;
    }
    return `
      <div class="ob-log-toolbar">
        <div class="ob-seg" role="group" aria-label="Filter log level">
          ${['all', 'info', 'warn', 'error'].map((lv) => `<button type="button" data-action="log-level" data-value="${lv}" class="${state.logLevel === lv ? 'active' : ''}">${lv}</button>`).join('')}
        </div>
        <input class="ob-search" type="search" data-action="log-query" value="${escapeHtml(state.logQuery)}" placeholder="Search logs…">
        ${res.has_more ? '<button type="button" class="ob-btn sm" data-action="load-older">Load older</button>' : ''}
        ${run.status === 'running' ? '<button type="button" class="ob-btn sm" data-action="refresh-tail">Refresh tail</button>' : ''}
        <button type="button" class="ob-btn sm" data-action="copy-log">Copy</button>
      </div>
      <div class="ob-log-box">
        ${res.lines.length === 0 ? '<div style="color:#9aa3b2">No matching log lines.</div>' : res.lines.map((l) => `
          <div class="ob-log-line">
            <span class="ob-log-ts">${escapeHtml(l.ts)}</span>
            <span class="ob-log-stage">[${escapeHtml(l.stage)}]</span>
            <span class="ob-log-lvl-${escapeHtml(l.level)}">${escapeHtml(l.level.toUpperCase())}</span>
            <span class="ob-log-msg">${escapeHtml(l.msg).replaceAll('[REDACTED]', '<span class="ob-redacted">[REDACTED]</span>')}</span>
          </div>
        `).join('')}
      </div>
    `;
  };

  const renderDetail = () => {
    const run = currentRun();
    const drill = drillDownTarget(run);
    return `
      <div class="ob-head">
        <div>
          <h1>${escapeHtml(run.run_id)}</h1>
          <div class="ob-meta-row">
            ${statusPill(run.status)}
            ${statusPill(`cleanup: ${run.cleanup_status}`)}
            <span>${escapeHtml(run.execution_type)}</span>
            ${run.worker_ref ? `<code>${escapeHtml(run.worker_ref)}</code>` : ''}
            ${run.work_ref ? `<span>· Work: <code>${escapeHtml(run.work_ref)}</code></span>` : ''}
            <span>· ${escapeHtml(run.duration_label)}</span>
          </div>
        </div>
        <div class="ob-actions">
          ${drill ? `<button type="button" class="ob-btn sm accent" data-action="drill" data-kind="${drill.kind}">${escapeHtml(drill.label)}</button>` : ''}
          ${run.status === 'running' && run.execution_type === 'worker_execution'
            ? '<button type="button" class="ob-btn sm" data-action="keep-session">Keep Session</button>'
            : ''}
        </div>
      </div>

      ${run.failure_summary ? `
        <div class="ob-banner danger">
          <strong>Server failure summary (always available offline · sanitized 3 lines max):</strong>
          <pre>${escapeHtml(run.failure_summary)}</pre>
        </div>
      ` : ''}

      <div class="ob-tabs" role="tablist">
        <button type="button" class="ob-tab ${state.activeTab === 'timeline' ? 'active' : ''}" data-action="tab" data-value="timeline">Execution Timeline (Agent-local)</button>
        <button type="button" class="ob-tab ${state.activeTab === 'log' ? 'active' : ''}" data-action="tab" data-value="log">Execution Log (on-demand)</button>
      </div>

      ${state.activeTab === 'timeline' ? renderTimeline(run) : renderLogs(run)}
    `;
  };

  const render = () => {
    const run = currentRun();
    if (state.mode === 'app') {
      root.innerHTML = `
        <div class="ob-app-layout" data-mode="app">
          <header class="ob-app-header">
            <button type="button" class="ob-app-back" data-action="app-back" aria-label="Back">‹</button>
            <strong>${state.appView === 'detail' ? escapeHtml(run.run_id) : 'Timer Runs'}</strong>
          </header>
          <div class="ob-app-scroll">
            ${state.appView === 'runs' ? renderRunsList() : renderDetail()}
          </div>
          <div class="ob-capsule-zone">
            <button type="button" class="ob-return-circle" data-action="app-back" aria-label="Back">↶</button>
            <div class="ob-capsule-pill">Workspace · Timers</div>
          </div>
          ${state.toast ? `<div class="ob-toast" role="status">${escapeHtml(state.toast)}</div>` : ''}
        </div>
      `;
    } else {
      root.innerHTML = `
        <div class="ob-web-layout" data-mode="web">
          <aside class="ob-sidebar">
            <div class="ob-brand"><span class="ob-mark">N</span><span>Nession</span></div>
            <div class="ob-side-scroll">
              <div class="ob-side-label">Agents</div>
              <div class="ob-agent-row"><span class="ob-dot ${state.agentOnline ? 'online' : 'offline'}"></span><span>mac-studio.local</span><small>${state.agentOnline ? 'online' : 'offline'}</small></div>
            </div>
            <div class="ob-side-foot"><span>Logs</span><span>Agent-local</span></div>
          </aside>
          <div class="ob-web-main">
            <div class="ob-shell">
              <div class="ob-context-bar">
                <div class="ob-crumbs">
                  <span>Workspace</span><span>/</span><span>Timers</span><span>/</span><span>Nightly PR Review</span><span>/</span><strong>${escapeHtml(run.run_id)}</strong>
                </div>
                <span class="ob-pill ${state.agentOnline ? 'ok' : 'warn'}">${state.agentOnline ? 'Agent online' : 'Agent offline'}</span>
              </div>
              <div class="ob-split">
                <div class="ob-runs-pane">${renderRunsList()}</div>
                <div class="ob-detail-pane">${renderDetail()}</div>
              </div>
              <div class="ob-capsule-zone">
                <button type="button" class="ob-return-circle" data-action="noop" aria-label="Return to Terminal">↶</button>
                <div class="ob-capsule-pill">Workspace · Timers</div>
              </div>
            </div>
          </div>
          ${state.toast ? `<div class="ob-toast" role="status">${escapeHtml(state.toast)}</div>` : ''}
        </div>
      `;
    }
    bindEvents();
  };

  const bindEvents = () => {
    root.querySelectorAll('[data-action]').forEach((el) => {
      el.addEventListener('click', () => {
        const a = el.dataset.action;
        if (a === 'select-run') {
          state.selectedRunId = el.dataset.id;
          state.activeTab = 'timeline';
          state.appView = 'detail';
          render();
          return;
        }
        if (a === 'app-back') { state.appView = 'runs'; render(); return; }
        if (a === 'tab') {
          state.activeTab = el.dataset.value;
          if (state.activeTab === 'log') state.logLoadedFor[state.selectedRunId] = true;
          render();
          return;
        }
        if (a === 'load-log') { state.logLoadedFor[state.selectedRunId] = true; render(); return; }
        if (a === 'load-older') { state.showOlderFor[state.selectedRunId] = true; render(); return; }
        if (a === 'refresh-tail') { showToast('Refreshed tail from Agent'); return; }
        if (a === 'log-level') { state.logLevel = el.dataset.value; render(); return; }
        if (a === 'copy-log') { showToast('Copied sanitized log lines'); return; }
        if (a === 'drill') { showToast(`Navigating to ${el.dataset.kind.replace('_', ' ')}`); return; }
        if (a === 'keep-session') {
          const r = currentRun();
          r.cleanup_status = 'detached_keep_session';
          showToast('keep_session fence enabled · reclaim prevented');
        }
      });
    });
    const q = root.querySelector('[data-action="log-query"]');
    if (q) {
      q.addEventListener('input', () => {
        state.logQuery = q.value;
        const pos = q.selectionStart;
        render();
        const next = root.querySelector('[data-action="log-query"]');
        if (next) { next.focus(); try { next.setSelectionRange(pos, pos); } catch {} }
      });
    }
  };

  render();
}

if (typeof document !== 'undefined') {
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', mountApp, { once: true });
  else mountApp();
}
