(() => {
  const SESSIONS = [
    { id: 'agent-1:repo-a', instanceId: 'inst-a-91f2', cwd: '/workspace/nession', boundConv: '11111111-2222-3333-4444-555555555555' },
    { id: 'agent-1:repo-b', instanceId: 'inst-b-44c8', cwd: '/workspace/nession', boundConv: null },
  ];

  const SCENARIOS = {
    'bound-idle': {
      availability: 'available',
      version: '1.5.21',
      envProvenance: 'session_observed',
      processLive: true,
      liveProcessCount: 1,
      activity: 'idle',
      bindingState: 'bound',
      completeness: 'unknown',
      staleCursor: false,
      fenceReason: 'Native AGY TUI is live (idle). Idle TUI is not an ACP writer grant; read-only inspection only.',
    },
    busy: {
      availability: 'available',
      version: '1.5.21',
      envProvenance: 'session_observed',
      processLive: true,
      liveProcessCount: 1,
      activity: 'busy',
      bindingState: 'bound',
      completeness: 'partial',
      staleCursor: false,
      fenceReason: 'Native AGY TUI is busy executing PreToolUse. Mutations blocked.',
    },
    approval: {
      availability: 'available',
      version: '1.5.21',
      envProvenance: 'session_observed',
      processLive: true,
      liveProcessCount: 1,
      activity: 'waiting',
      bindingState: 'bound',
      completeness: 'unknown',
      staleCursor: false,
      fenceReason: 'Pending dangerous action in native TUI. Policy: never_auto_approve. Handle directly in Terminal.',
    },
    'stale-cursor': {
      availability: 'available',
      version: '1.5.21',
      envProvenance: 'session_observed',
      processLive: true,
      liveProcessCount: 1,
      activity: 'idle',
      bindingState: 'bound',
      completeness: 'partial',
      staleCursor: true,
      fenceReason: 'Transcript prefix changed (same-size rewrite / compaction detected). Reload snapshot required.',
    },
    absent: {
      availability: 'absent',
      version: null,
      envProvenance: 'session_observed',
      processLive: false,
      liveProcessCount: 0,
      activity: 'unknown',
      bindingState: 'unbound',
      completeness: 'unsupported',
      staleCursor: false,
      fenceReason: 'agy executable not found in Session PATH. Normal state; Session creation is unaffected.',
    },
    unobservable: {
      availability: 'unobservable',
      version: null,
      envProvenance: 'unobservable',
      processLive: false,
      liveProcessCount: 0,
      activity: 'unknown',
      bindingState: 'unbound',
      completeness: 'unknown',
      staleCursor: false,
      fenceReason: 'Session PATH/HOME is unobservable. Refusing Agent daemon PATH/HOME fallback.',
    },
    ambiguous: {
      availability: 'available',
      version: '1.5.21',
      envProvenance: 'session_observed',
      processLive: true,
      liveProcessCount: 2,
      activity: 'unknown',
      bindingState: 'ambiguous',
      completeness: 'unknown',
      staleCursor: false,
      fenceReason: '2 live agy processes in this Session without unique PID correlation. Failed closed to unbound/read-only.',
    },
  };

  const CONVERSATIONS = [
    {
      id: '11111111-2222-3333-4444-555555555555',
      title: 'Implement native AGY P0/P1 extension',
      size: '18 KB',
      modified: '2026-12-02 14:17',
      nativeStatus: 'active',
      idComplete: true,
    },
    {
      id: 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee',
      title: 'Audit transcript cursor generations',
      size: '6 KB',
      modified: '2026-12-02 11:05',
      nativeStatus: 'idle',
      idComplete: true,
    },
  ];

  const MESSAGES = [
    { step: 0, source: 'USER_EXPLICIT', type: 'USER_INPUT', status: 'DONE', content: 'Inspect native AGY transcript layout and verify cursor stability.' },
    { step: 1, source: 'MODEL', type: 'PLANNER_RESPONSE', status: 'DONE', thinking: 'Check Standard vs Full transcript variants without auto-concatenation.', toolCalls: 2, content: 'Discovered transcript.jsonl (Standard) and transcript_full.jsonl (Full).' },
    { step: 2, source: 'MODEL', type: 'GENERIC', status: 'DONE', truncatedFields: ['content'], content: '[REDACTED] token scrubbed at trust boundary.' },
  ];

  const RAW_RECORDS = [
    { offset: 0, sizeBytes: 142, oversized: false, diagnostic: null, raw: '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"Inspect native AGY transcript layout..."}' },
    { offset: 143, sizeBytes: 71204, oversized: true, diagnostic: null, raw: null, chunk: '{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[...chunk 0..512...]}' },
    { offset: 71348, sizeBytes: 28, oversized: false, diagnostic: 'malformed_json: expected value at line 1 column 1', raw: 'not-valid-jsonl-record' },
  ];

  const ARTIFACTS = [
    { id: 'art-plan', name: 'implementation_plan.md', kind: 'text/markdown', size: '2.1 KB', preview: '# AGY P0/P1 Plan\n- Session-scoped discovery\n- Single Raw Transcript Reader\n- Secret redaction: Bearer [REDACTED]' },
  ];

  const state = {
    scenario: 'bound-idle',
    sessionId: 'agent-1:repo-a',
    surface: 'terminal', // 'terminal' | 'workspace'
    peekOpen: false,
    tab: 'messages', // 'conversations' | 'messages' | 'raw' | 'artifacts'
    transcriptKind: 'full',
    selectedConv: '11111111-2222-3333-4444-555555555555',
    expandedChunk: false,
    reloadedSnapshot: false,
    mode: 'web', // 'web' | 'app'
  };

  const productEl = document.getElementById('product');
  const inspectorEl = document.getElementById('inspector');

  function currentSession() {
    return SESSIONS.find((s) => s.id === state.sessionId) || SESSIONS[0];
  }

  function currentScenario() {
    const base = SCENARIOS[state.scenario];
    const sess = currentSession();
    // Same-cwd second session (repo-b) has NO hook binding — must never misbind!
    if (!sess.boundConv && base.bindingState === 'bound') {
      return { ...base, bindingState: 'unbound', activity: 'unknown', fenceReason: 'Same cwd as repo-a, but no Hook binding for this Session instance. Never misbinds by cwd.' };
    }
    return base;
  }

  function badgeClass(val) {
    if (val === 'available' || val === 'bound' || val === 'idle') return 'ok';
    if (val === 'busy') return 'busy';
    if (val === 'waiting' || val === 'partial' || val === 'ambiguous') return 'warn';
    if (val === 'absent' || val === 'unobservable' || val === 'stale') return 'err';
    return '';
  }

  function renderWorkspaceBody(sc) {
    const isStale = sc.staleCursor && !state.reloadedSnapshot;
    const isUnavailable = sc.availability === 'absent' || sc.availability === 'unobservable';

    const bannerHtml = `
      <div class="ns-banner ${sc.activity === 'waiting' || sc.bindingState === 'ambiguous' || isStale ? 'warn' : ''}">
        <strong>${sc.availability === 'available' ? `agy ${sc.version}` : sc.availability}</strong> ·
        provenance: <code>${sc.envProvenance}</code> ·
        binding: <code>${sc.bindingState}</code> ·
        activity: <code>${sc.activity}</code><br>
        ${sc.fenceReason}
      </div>
    `;

    if (isUnavailable) {
      return `${bannerHtml}<div class="ns-card"><strong>No AGY runtime available in this Session</strong><p style="margin:0;color:#6b7280">You can still use the Terminal normally. Authentication and installation remain user-owned in the Session environment.</p></div>`;
    }

    if (state.tab === 'conversations') {
      return `
        ${bannerHtml}
        ${CONVERSATIONS.map((c) => `
          <div class="ns-card">
            <div class="ns-card-head">
              <strong>${c.title}</strong>
              <span class="ns-badge">${c.nativeStatus} (opened ≠ busy)</span>
            </div>
            <div style="font-size:11px;color:#6b7280">ID: <code>${c.id}</code> · ${c.size} · ${c.modified}</div>
            <div>
              <button type="button" class="ns-btn-secondary" data-select-conv="${c.id}">
                ${state.selectedConv === c.id ? 'Selected' : 'Inspect conversation'}
              </button>
            </div>
          </div>
        `).join('')}
      `;
    }

    if (state.tab === 'messages') {
      if (isStale) {
        return `
          ${bannerHtml}
          <div class="ns-banner err">
            <strong>Stale cursor (<code>reload_required: true</code>)</strong> — Transcript prefix hash changed (in-place rewrite or compaction).
            <div style="margin-top:8px"><button type="button" class="ns-btn-primary" data-action="reload-snapshot">Reload coherent snapshot</button></div>
          </div>
        `;
      }
      return `
        ${bannerHtml}
        <div style="font-size:11px;color:#6b7280">
          Source: <code>transcript_full.jsonl</code> (Full, never auto-concatenated with Standard) · completeness: <code>${sc.completeness}</code>
        </div>
        ${MESSAGES.map((m) => `
          <div class="ns-card">
            <div class="ns-card-head">
              <strong>#${m.step} · ${m.source} / ${m.type}</strong>
              <span class="ns-badge">${m.status}</span>
            </div>
            ${m.thinking ? `<div style="font-size:11px;color:#6b7280">Thinking: ${m.thinking}</div>` : ''}
            <div>${m.content}</div>
            ${m.truncatedFields ? `<div style="font-size:11px;color:#b45309">truncated_fields: ${m.truncatedFields.join(', ')} (marks completeness: partial)</div>` : ''}
          </div>
        `).join('')}
      `;
    }

    if (state.tab === 'raw') {
      if (isStale) {
        return `
          ${bannerHtml}
          <div class="ns-banner err">
            <strong>Stale cursor (<code>stale_cursor</code>)</strong> — File generation/prefix mismatch.
            <div style="margin-top:8px"><button type="button" class="ns-btn-primary" data-action="reload-snapshot">Reload snapshot</button></div>
          </div>
        `;
      }
      return `
        ${bannerHtml}
        <div style="display:flex;gap:6px;align-items:center">
          <button type="button" class="ns-btn-secondary" data-kind="full" ${state.transcriptKind === 'full' ? 'disabled' : ''}>Full (transcript_full.jsonl)</button>
          <button type="button" class="ns-btn-secondary" data-kind="standard" ${state.transcriptKind === 'standard' ? 'disabled' : ''}>Standard (transcript.jsonl)</button>
        </div>
        ${RAW_RECORDS.map((r) => `
          <div class="ns-card">
            <div class="ns-card-head">
              <code>offset ${r.offset} · ${r.sizeBytes} B</code>
              ${r.oversized ? '<span class="ns-badge warn">oversized</span>' : ''}
              ${r.diagnostic ? '<span class="ns-badge err">malformed</span>' : ''}
            </div>
            ${r.raw ? `<pre class="ns-mono">${r.raw}</pre>` : ''}
            ${r.oversized ? (state.expandedChunk
              ? `<pre class="ns-mono">${r.chunk}</pre>`
              : `<div><button type="button" class="ns-btn-secondary" data-action="expand-chunk">Load bounded chunk (agy.transcript-record)</button></div>`) : ''}
            ${r.diagnostic ? `<div style="font-size:11px;color:#b91c1c">${r.diagnostic}</div>` : ''}
          </div>
        `).join('')}
      `;
    }

    // artifacts
    return `
      ${bannerHtml}
      ${ARTIFACTS.map((a) => `
        <div class="ns-card">
          <div class="ns-card-head">
            <strong>${a.name}</strong>
            <span class="ns-badge">${a.kind} · ${a.size}</span>
          </div>
          <pre class="ns-mono">${a.preview}</pre>
        </div>
      `).join('')}
    `;
  }

  function render() {
    const sess = currentSession();
    const sc = currentScenario();
    productEl.dataset.mode = state.mode;
    productEl.dataset.surface = state.surface;

    const peekHtml = state.peekOpen ? `
      <div class="ns-peek" role="dialog" aria-label="AGY Capability Peek">
        <div class="ns-peek-head">
          <strong>Antigravity CLI (agy)</strong>
          <span class="ns-badge ${badgeClass(sc.availability)}">${sc.availability}${sc.version ? ` ${sc.version}` : ''}</span>
        </div>
        <dl class="ns-kv">
          <dt>Session</dt><dd><code>${sess.id}</code></dd>
          <dt>Instance</dt><dd><code>${sess.instanceId}</code></dd>
          <dt>Process</dt><dd>${sc.processLive ? `live (${sc.liveProcessCount})` : 'not running'}</dd>
          <dt>Binding</dt><dd><span class="ns-badge ${badgeClass(sc.bindingState)}">${sc.bindingState}</span></dd>
          <dt>Activity</dt><dd><span class="ns-badge ${badgeClass(sc.activity)}">${sc.activity}</span></dd>
        </dl>
        <div style="display:flex;gap:8px;justify-content:flex-end">
          <button type="button" class="ns-btn-secondary" data-action="close-peek">Close</button>
          <button type="button" class="ns-btn-primary" data-action="open-workspace">Open AGY Workspace</button>
        </div>
      </div>
    ` : '';

    const terminalHtml = `
      <div class="ns-terminal" role="region" aria-label="Terminal">
        <div class="ns-term-dim">${sess.id} (${sess.cwd}) · instance ${sess.instanceId}</div>
        <div>$ agy --version</div>
        <div class="${sc.availability === 'available' ? 'ns-term-ok' : 'ns-term-warn'}">
          ${sc.availability === 'available' ? sc.version : (sc.availability === 'absent' ? 'zsh: command not found: agy' : '[Session environment unobservable]')}
        </div>
        ${sc.processLive ? `<div>$ agy</div><div class="ns-term-dim">[Native AGY TUI running in Session · user-owned auth · ${sc.activity}]</div>` : ''}
      </div>
    `;

    const workspaceHtml = `
      <div class="ns-workspace">
        <div class="ns-ws-bar">
          <div class="ns-tabs" role="tablist">
            ${['conversations', 'messages', 'raw', 'artifacts'].map((t) => `
              <button type="button" class="ns-tab" role="tab" aria-selected="${state.tab === t}" data-tab="${t}">
                ${t === 'conversations' ? 'Conversations' : t === 'messages' ? 'Messages' : t === 'raw' ? 'Raw Transcripts' : 'Artifacts'}
              </button>
            `).join('')}
          </div>
          ${state.mode === 'web' ? '<button type="button" class="ns-btn-secondary" data-action="back-terminal">Back to Terminal</button>' : ''}
        </div>
        <div class="ns-scroll">${renderWorkspaceBody(sc)}</div>
      </div>
    `;

    const capsuleHtml = `
      <div class="ns-capsule-zone">
        ${peekHtml}
        ${state.surface === 'workspace' && state.mode === 'web' ? '<button type="button" class="ns-capsule-pill" data-action="back-terminal">Terminal</button>' : ''}
        <button type="button" class="ns-capsule-pill ${state.peekOpen || state.surface === 'workspace' ? 'active' : ''}" aria-expanded="${state.peekOpen}" data-action="toggle-peek">
          <span class="ns-dot ${badgeClass(sc.activity === 'busy' ? 'busy' : sc.availability)}"></span>
          + AGY
        </button>
      </div>
    `;

    if (state.mode === 'app') {
      // Single AppPageHeader owner (one Back button, one title, one scroll container).
      productEl.innerHTML = `
        <header class="ns-app-header" data-app-header-owner="single">
          ${state.surface === 'workspace'
            ? '<button type="button" class="ns-back-btn" data-action="back-terminal">← Terminal</button>'
            : `<button type="button" class="ns-back-btn" data-action="switch-session">${sess.id === 'agent-1:repo-a' ? 'Switch → repo-b' : 'Switch → repo-a'}</button>`}
          <span class="ns-app-title">${state.surface === 'workspace' ? 'AGY · ' + sess.id : sess.id}</span>
        </header>
        <div class="ns-main">
          ${state.surface === 'terminal' ? terminalHtml : workspaceHtml}
          ${state.surface === 'terminal' ? capsuleHtml : ''}
        </div>
      `;
    } else {
      productEl.innerHTML = `
        <div class="ns-web-layout">
          <aside class="ns-sidebar" aria-label="Sessions">
            <div class="ns-sidebar-title">Agent · agent-1</div>
            ${SESSIONS.map((s) => `
              <button type="button" class="ns-session-btn" aria-current="${s.id === state.sessionId}" data-session="${s.id}">
                <strong>${s.id}</strong>
                <span class="ns-session-sub">${s.cwd}</span>
              </button>
            `).join('')}
          </aside>
          <div class="ns-main">
            ${state.surface === 'terminal' ? terminalHtml : workspaceHtml}
            ${capsuleHtml}
          </div>
        </div>
      `;
    }

    if (inspectorEl) {
      inspectorEl.textContent = JSON.stringify({
        mode: state.mode,
        surface: state.surface,
        scenario: state.scenario,
        session_id: sess.id,
        session_instance_id: sess.instanceId,
        binding: sc.bindingState,
        activity: sc.activity,
        tab: state.tab,
        reloaded_snapshot: state.reloadedSnapshot,
      }, null, 2);
    }
  }

  // External scenario buttons
  document.querySelectorAll('[data-scenario]').forEach((btn) => {
    btn.addEventListener('click', () => {
      state.scenario = btn.dataset.scenario;
      state.reloadedSnapshot = false;
      state.expandedChunk = false;
      document.querySelectorAll('[data-scenario]').forEach((b) => {
        b.setAttribute('aria-pressed', String(b === btn));
      });
      render();
    });
  });

  // Product delegated click handler
  productEl.addEventListener('click', (ev) => {
    const target = ev.target.closest('button');
    if (!target) return;
    if (target.dataset.session) {
      state.sessionId = target.dataset.session;
      state.peekOpen = false;
      state.reloadedSnapshot = false;
      render();
      return;
    }
    if (target.dataset.tab) {
      state.tab = target.dataset.tab;
      render();
      return;
    }
    if (target.dataset.kind) {
      state.transcriptKind = target.dataset.kind;
      render();
      return;
    }
    if (target.dataset.selectConv) {
      state.selectedConv = target.dataset.selectConv;
      state.tab = 'messages';
      render();
      return;
    }
    switch (target.dataset.action) {
      case 'toggle-peek':
        state.peekOpen = !state.peekOpen;
        render();
        break;
      case 'close-peek':
        state.peekOpen = false;
        render();
        break;
      case 'open-workspace':
        state.peekOpen = false;
        state.surface = 'workspace';
        render();
        break;
      case 'back-terminal':
        state.surface = 'terminal';
        state.peekOpen = false;
        render();
        break;
      case 'switch-session':
        state.sessionId = state.sessionId === 'agent-1:repo-a' ? 'agent-1:repo-b' : 'agent-1:repo-a';
        state.peekOpen = false;
        render();
        break;
      case 'expand-chunk':
        state.expandedChunk = true;
        render();
        break;
      case 'reload-snapshot':
        state.reloadedSnapshot = true;
        render();
        break;
    }
  });

  // Follow device viewport width dynamically (Web >= 768 vs App < 768)
  function syncModeFromWidth() {
    const w = productEl.clientWidth || 1180;
    const nextMode = w < 768 ? 'app' : 'web';
    if (nextMode !== state.mode) {
      state.mode = nextMode;
      render();
    }
  }
  if (typeof ResizeObserver !== 'undefined') {
    new ResizeObserver(syncModeFromWidth).observe(productEl);
  }
  window.addEventListener('resize', syncModeFromWidth);

  const resetBtn = document.querySelector('[data-np-reset]');
  if (resetBtn) {
    resetBtn.addEventListener('click', () => {
      state.scenario = 'bound-idle';
      state.sessionId = 'agent-1:repo-a';
      state.surface = 'terminal';
      state.peekOpen = false;
      state.tab = 'messages';
      state.reloadedSnapshot = false;
      state.expandedChunk = false;
      render();
    });
  }

  render();
})();
