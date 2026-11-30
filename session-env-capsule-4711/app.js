/*
 * #4711 Session Environment Capsule prototype.
 *
 * One local state machine drives the product viewport: Context Capsule → Peek →
 * Workspace, with source freshness and runtime convergence kept apart. Nothing
 * here talks to a Server, Agent, tmux or profile file; every value is synthetic.
 */
(() => {
  'use strict';

  const product = document.getElementById('product');
  const device = document.querySelector('[data-np-device]');
  const inspector = document.getElementById('inspector');

  const PROFILES = {
    'staging.env': {
      vars: {
        MODE: 'old',
        CAPSULE_PUBLIC: 'public',
        DB_PASSWORD: 'synthetic-canary',
        EMPTY_FLAG: '',
      },
      latest: {
        MODE: 'new',
        CAPSULE_PUBLIC: 'public',
        DB_PASSWORD: 'synthetic-canary',
        EMPTY_FLAG: '',
      },
    },
    'base.env': { vars: { REGION: 'eu', CAPSULE_PUBLIC: 'public' } },
    'prod.env': { vars: { MODE: 'prod', NODE_ENV: 'production' } },
  };
  const PROFILE_NAMES = Object.keys(PROFILES);
  const SESSIONS = ['atlas-api', 'webhook-worker'];
  const SESSION_AGENT = 'devbox-01';

  let timers = [];
  let lastStructure = '';
  let state = initialState();

  function clearTimers() {
    for (const timer of timers) clearTimeout(timer);
    timers = [];
  }

  function merged(refs, latest) {
    const values = {};
    const sources = {};
    for (const name of refs) {
      const profile = PROFILES[name];
      if (!profile) continue;
      const vars = latest ? (profile.latest ?? profile.vars) : profile.vars;
      for (const [key, value] of Object.entries(vars)) {
        values[key] = value;
        sources[key] = name;
      }
    }
    return { values, sources };
  }

  function initialState() {
    const base = merged(['staging.env'], false);
    return {
      scenario: 'in-sync',
      mode: 'web',
      width: 1180,
      sessionId: 'atlas-api',
      surface: 'terminal',
      workspaceView: 'session',
      upper: 'none',
      online: true,
      pending: false,
      bindingUnavailable: false,
      desiredRevision: 12,
      appliedRevision: 12,
      shellRevision: 12,
      status: 'in_sync',
      shell: 'bash',
      lastError: null,
      profiles: ['staging.env'],
      outdatedProfiles: [],
      appliedValues: base.values,
      appliedSources: base.sources,
      draft: null,
      conflict: false,
      conflictArmed: false,
      externalCommitted: false,
      epoch: 0,
      lastNote: 'local simulation ready',
    };
  }

  function sessionDefault(sessionId) {
    const next = initialState();
    next.sessionId = sessionId;
    next.epoch = state.epoch + 1;
    if (sessionId === 'webhook-worker') {
      const base = merged(['base.env'], false);
      next.profiles = ['base.env'];
      next.desiredRevision = 4;
      next.appliedRevision = 4;
      next.shellRevision = 4;
      next.appliedValues = base.values;
      next.appliedSources = base.sources;
      next.scenario = 'in-sync';
    }
    next.mode = state.mode;
    next.width = state.width;
    next.lastNote = `switched to ${sessionId}`;
    return next;
  }

  function scenarioState(name) {
    const next = initialState();
    next.mode = state.mode;
    next.width = state.width;
    // The review presets describe the primary Session; a preset click is a
    // deliberate return to it, not a hidden mutation of the current one.
    next.sessionId = 'atlas-api';
    next.epoch = state.epoch + 1;
    next.scenario = name;
    if (name === 'outdated') {
      const base = merged(['staging.env'], false);
      next.outdatedProfiles = ['staging.env'];
      next.appliedValues = base.values;
      next.appliedSources = base.sources;
      next.lastNote = 'profile source changed; applied revision 12 still MODE=old';
    } else if (name === 'pending') {
      const latest = merged(['staging.env'], true);
      next.desiredRevision = 13;
      next.appliedRevision = 13;
      next.shellRevision = 12;
      next.status = 'pending_shell';
      next.appliedValues = latest.values;
      next.appliedSources = latest.sources;
      next.lastNote = 'tmux holds revision 13; the interactive shell is at 12';
    } else if (name === 'empty') {
      next.desiredRevision = 0;
      next.appliedRevision = 0;
      next.shellRevision = 0;
      next.status = 'empty';
      next.profiles = [];
      next.appliedValues = {};
      next.appliedSources = {};
      next.lastNote = 'empty binding is configurable';
    } else if (name === 'error') {
      next.desiredRevision = 13;
      next.appliedRevision = 12;
      next.shellRevision = 12;
      next.status = 'error';
      next.lastError = 'Failed to write the Session environment: permission denied.';
      next.lastNote = 'materialization failed after a committed revision';
    } else if (name === 'unavailable') {
      next.bindingUnavailable = true;
      next.status = 'unavailable';
      next.lastNote = 'Agent did not report the observed environment';
    } else if (name === 'conflict') {
      next.conflictArmed = true;
      next.lastNote = 'another client is about to advance this binding';
    }
    return next;
  }

  // ── derived view model ────────────────────────────────────────────────────

  function statusView() {
    if (!state.online) {
      return {
        status: 'offline',
        tone: 'warning',
        title: 'Offline',
        detail: 'The Agent is unreachable. Existing state is not a fresh convergence claim.',
      };
    }
    if (state.bindingUnavailable) {
      return {
        status: 'unavailable',
        tone: 'warning',
        title: 'Status unavailable',
        detail: 'The Agent did not report an observed state for this Session.',
      };
    }
    if (state.status === 'empty') {
      return {
        status: 'empty',
        tone: 'quiet',
        title: 'No environment applied',
        detail: null,
      };
    }
    if (state.status === 'pending_shell') {
      return {
        status: 'pending_shell',
        tone: 'info',
        title: 'Waiting for the next shell prompt',
        detail: 'The running shell updates at its next prompt.',
      };
    }
    if (state.status === 'applying') {
      return {
        status: 'applying',
        tone: 'info',
        title: 'Applying the new revision',
        detail: null,
      };
    }
    if (state.status === 'error') {
      return {
        status: 'error',
        tone: 'error',
        title: 'Environment error',
        detail: state.lastError ?? 'The Agent reported a materialization error.',
      };
    }
    if (state.status === 'unsupported_shell') {
      return {
        status: 'unsupported_shell',
        tone: 'warning',
        title: 'Unsupported shell',
        detail: 'New panes inherit the environment; the running shell has no adapter.',
      };
    }
    return { status: 'in_sync', tone: 'quiet', title: 'In sync', detail: null };
  }

  function sourceOutdated() {
    return state.outdatedProfiles.length > 0;
  }

  function canMutate() {
    return state.online && !state.bindingUnavailable && !state.pending;
  }

  function managedEntries() {
    return Object.keys(state.appliedValues).map((key) => ({
      key,
      value: state.appliedValues[key],
      source: state.appliedSources[key] ?? 'unknown',
      availability:
        key === 'CAPSULE_PUBLIC' || key === 'MODE'
          ? 'available'
          : state.appliedValues[key] === ''
            ? 'empty'
            : 'redacted',
    }));
  }

  function availabilityLabel(availability) {
    return {
      available: 'value',
      empty: 'empty',
      redacted: 'value hidden',
      absent: 'not present',
      error: 'unavailable',
    }[availability];
  }

  function effectiveError() {
    if (!state.online) return 'The environment is offline; status is stale.';
    if (state.bindingUnavailable) return 'The effective environment is unavailable.';
    if (state.status === 'error') return state.lastError;
    return null;
  }

  // ── markup ────────────────────────────────────────────────────────────────

  function glyph(name) {
    const paths = {
      env: '<path d="M4 7h9M17 7h3M4 17h3M11 17h9"/><circle cx="15" cy="7" r="2"/><circle cx="9" cy="17" r="2"/>',
      claude: '<rect x="4" y="5" width="16" height="14" rx="3"/><path d="M9 10h6M9 14h4"/>',
      keys: '<rect x="3" y="6" width="18" height="12" rx="2"/><path d="M7 10h.01M11 10h.01M15 10h.01M7 14h10"/>',
      commands: '<path d="M4 6h16M4 12h10M4 18h7"/>',
      close: '<path d="M6 6l12 12M18 6L6 18"/>',
      plus: '<path d="M12 5v14M5 12h14"/>',
      send: '<path d="M12 19V5M6 11l6-6 6 6"/>',
      back: '<path d="M15 5l-7 7 7 7"/>',
      sessions: '<path d="M4 7h16M4 12h16M4 17h10"/>',
      terminal: '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M7 9l3 3-3 3M13 15h4"/>',
      up: '<path d="M12 19V5M6 11l6-6 6 6"/>',
      down: '<path d="M12 5v14M6 13l6 6 6-6"/>',
    };
    return `<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${paths[name] ?? ''}</svg>`;
  }

  function sessionRows(extraClass) {
    return SESSIONS.map(
      (id) => `
      <button type="button" class="session-row ${extraClass ?? ''}" data-action="select-session" data-session="${id}" aria-current="${id === state.sessionId}">
        <span class="dot" aria-hidden="true"></span>
        <span class="name">${id}</span>
        <span class="metadata">${id === state.sessionId ? state.appliedRevision : '—'}</span>
      </button>`,
    ).join('');
  }

  function sidebar() {
    return `
      <aside class="sidebar" aria-label="Sessions">
        <div class="brand"><strong>Nession</strong><span class="metadata">devbox-01</span></div>
        <div class="agent"><span class="dot" aria-hidden="true"></span><span class="secondary">Agent online</span></div>
        <div class="session-list">${sessionRows()}</div>
        <div class="sidebar-foot"><span class="metadata">2 sessions · 1 agent</span></div>
      </aside>`;
  }

  function shell() {
    return `
      ${state.mode === 'web' ? sidebar() : ''}
      <div class="main">
        <header class="topbar" id="topbar"></header>
        <div class="content">
          <section class="terminal-layer" id="terminal-layer" ${state.surface === 'workspace' ? 'hidden' : ''}>
            <pre class="terminal" id="terminal" aria-label="Terminal output"></pre>
            <div class="dock">
              <div class="upper" id="upper"></div>
              <div class="composer">
                <button type="button" class="plus" data-action="toggle-context" aria-label="More capabilities">${glyph('plus')}</button>
                <input id="composer-input" placeholder="Ask Nession…" aria-label="Conversation input" />
                <button type="button" class="send" data-action="send" aria-label="Send">${glyph('send')}</button>
              </div>
            </div>
          </section>
          <section class="workspace-layer" id="workspace-layer" ${state.surface === 'terminal' ? 'hidden' : ''}></section>
        </div>
      </div>
      <div class="sessions-overlay" id="sessions-overlay" hidden>
        <header>
          <h2>${SESSION_AGENT}</h2>
          <button type="button" class="icon-button" data-action="close-sessions" aria-label="Close sessions">${glyph('close')}</button>
        </header>
        <div class="session-list">${sessionRows()}</div>
      </div>`;
  }

  function terminalText() {
    if (state.sessionId === 'webhook-worker') {
      return [
        '<span class="dim">$</span> npm run worker',
        '<span class="dim">ready</span> webhook-worker listening on :8787',
        '<span class="dim">$</span> env | grep REGION',
        'REGION=eu',
      ].join('\n');
    }
    return [
      '<span class="dim">$</span> git status --short',
      '<span class="dim"> M</span> src/session/environment.ts',
      '<span class="dim">$</span> env | grep -E "^(MODE|CAPSULE_PUBLIC)="',
      'MODE=old',
      'CAPSULE_PUBLIC=public',
      '<span class="dim">$</span> nession env status',
      `<span class="ok">applied revision ${state.appliedRevision}</span> · shell ${state.shell} · ${statusView().status}`,
    ].join('\n');
  }

  function renderTopbar() {
    const topbar = document.getElementById('topbar');
    if (!topbar) return;
    if (state.mode === 'app') {
      topbar.innerHTML =
        state.surface === 'workspace'
          ? `<button type="button" class="text-button" data-action="back-terminal">${glyph('back')} Back</button>
             <h1>${state.workspaceView === 'draft' ? 'Manage binding' : 'Session environment'}</h1>`
          : `<button type="button" class="icon-button" data-action="open-sessions" aria-label="Sessions">${glyph('sessions')}</button>
             <h1>${state.sessionId}</h1><span class="dot" aria-hidden="true"></span>`;
      return;
    }
    topbar.innerHTML =
      state.surface === 'workspace'
        ? `<h1>Environment</h1><span class="metadata">${state.sessionId} · desired revision ${state.desiredRevision}</span>`
        : `<h1>${state.sessionId}</h1><span class="metadata">${SESSION_AGENT} · ${state.online ? 'connected' : 'offline'}</span>`;
  }

  function renderTerminal() {
    const terminal = document.getElementById('terminal');
    if (terminal) terminal.innerHTML = terminalText();
  }

  function upperHead(title) {
    return `<div class="upper-head"><h2>${title}</h2><button type="button" class="upper-close" data-action="close-upper" aria-label="Dismiss ${title}">${glyph('close')}</button></div>`;
  }

  function contextMenu() {
    const summary =
      state.profiles.length === 0
        ? 'no profiles · configure'
        : `${state.profiles.length} profile${state.profiles.length === 1 ? '' : 's'} · ${statusView().title.toLowerCase()}${sourceOutdated() ? ' · update available' : ''}`;
    return `
      ${upperHead('Nession capabilities')}
      <div class="context-list">
        <button type="button" class="context-row" data-action="choose-env">
          <span class="glyph">${glyph('env')}</span>
          <span class="row-main"><span class="primary">Environment</span><small>${summary}</small></span>
        </button>
        <button type="button" class="context-row" disabled title="This prototype focuses on Environment">
          <span class="glyph">${glyph('claude')}</span>
          <span class="row-main"><span class="primary">Claude Code</span><small>open in this pane</small></span>
        </button>
        <button type="button" class="context-row" disabled title="This prototype focuses on Environment">
          <span class="glyph">${glyph('keys')}</span>
          <span class="row-main"><span class="primary">Terminal Keys</span><small>touch controls</small></span>
        </button>
        <button type="button" class="context-row" disabled title="This prototype focuses on Environment">
          <span class="glyph">${glyph('commands')}</span>
          <span class="row-main"><span class="primary">Quick Commands</span><small>saved commands</small></span>
        </button>
      </div>`;
  }

  function profileLines() {
    if (state.profiles.length === 0) {
      return '<p class="empty-note">No profiles are bound to this Session.</p>';
    }
    return `
      <p class="profile-count">${state.profiles.length} profile${state.profiles.length === 1 ? '' : 's'} · later wins</p>
      <ol>${state.profiles
        .map(
          (name, index) => `<li><span class="idx">${index + 1}</span><span class="grow">${name}</span>${
            state.outdatedProfiles.includes(name)
              ? '<span class="source-changed">source changed</span>'
              : ''
          }</li>`,
        )
        .join('')}</ol>`;
  }

  function keyLines(entries, limit) {
    const shown = limit ? entries.slice(0, limit) : entries;
    return `
      <div>${shown
        .map(
          (entry) => `<div class="key-row"><span class="key">${entry.key}</span><span class="state">${
            entry.availability === 'available' ? entry.value : availabilityLabel(entry.availability)
          }</span></div>`,
        )
        .join('')}</div>${
        limit && entries.length > shown.length
          ? `<p class="metadata">+${entries.length - shown.length} more</p>`
          : ''
      }`;
  }

  function peek() {
    const status = statusView();
    const entries = managedEntries();
    const reapplyMeaningful = sourceOutdated() || status.status === 'error';
    return `
      ${upperHead('Environment')}
      <div class="peek">
        <div class="status" data-tone="${status.tone}">
          <strong class="${status.tone === 'error' ? 'danger' : status.tone === 'warning' ? 'warning' : ''}">${status.title}</strong>
          ${status.detail ? `<span class="metadata">${status.detail}</span>` : ''}
        </div>
        ${profileLines()}
        <p class="metadata">
          Applied revision ${state.appliedRevision} · ${entries.length} managed key${entries.length === 1 ? '' : 's'}${
            sourceOutdated() ? ' · update available' : ''
          }
        </p>
        ${entries.length ? keyLines(entries, 5) : '<p class="metadata">No applied variables were observed.</p>'}
        ${effectiveError() ? `<p class="metadata warning">${effectiveError()}</p>` : ''}
        <div class="actions">
          ${reapplyMeaningful ? `<button type="button" class="text-button" data-action="reapply" ${canMutate() ? '' : 'disabled'}>${state.pending ? 'Applying…' : 'Reapply'}</button>` : ''}
          ${status.status === 'unavailable' || !state.online ? '<button type="button" class="text-button" data-action="retry">Retry</button>' : ''}
          <button type="button" class="text-button" data-action="open-workspace-effective" ${canMutate() || state.surface === 'workspace' ? '' : ''}>View all variables</button>
          <button type="button" class="text-button primary-button" data-action="open-workspace-binding" ${canMutate() ? '' : 'disabled'}>Manage binding</button>
        </div>
      </div>`;
  }

  function renderUpper() {
    const upper = document.getElementById('upper');
    if (!upper) return;
    if (state.upper === 'context') upper.innerHTML = contextMenu();
    else if (state.upper === 'peek') upper.innerHTML = peek();
    else upper.innerHTML = '';
  }

  function statusPanel() {
    const status = statusView();
    return `
      <div class="panel status-panel" data-tone="${status.tone}" data-status="${status.status}">
        <div><strong class="${status.tone === 'error' ? 'danger' : status.tone === 'warning' ? 'warning' : ''}">${status.title}</strong></div>
        ${status.detail ? `<div class="metadata">${status.detail}</div>` : ''}
        <div class="kv metadata">
          <span>Desired ${state.desiredRevision}</span>
          <span>Applied ${state.appliedRevision}</span>
          <span>Shell ${state.shellRevision}</span>
        </div>
      </div>`;
  }

  function sessionWorkspace() {
    const entries = managedEntries();
    const reapplyMeaningful = sourceOutdated() || statusView().status === 'error';
    return `
      <div class="workspace-scroll">
        <div class="workspace-head">
          <div class="workspace-title">
            <h2>Session environment</h2>
            <span class="metadata">${state.sessionId} · ${
              state.profiles.length === 0
                ? 'No profiles included'
                : `${state.profiles.length} profile${state.profiles.length === 1 ? '' : 's'} · later profiles win`
            }</span>
          </div>
          <div class="workspace-actions">
            ${statusView().status === 'unavailable' || !state.online ? '<button type="button" class="text-button" data-action="retry">Retry</button>' : ''}
            ${reapplyMeaningful ? `<button type="button" class="text-button" data-action="reapply" ${canMutate() ? '' : 'disabled'}>Reapply</button>` : ''}
            <button type="button" class="text-button primary-button" data-action="open-workspace-binding" ${canMutate() ? '' : 'disabled'}>Manage binding</button>
          </div>
        </div>
        ${statusPanel()}
        <div class="panel">
          <h3>Applied variables</h3>
          ${
            entries.length === 0
              ? '<p class="empty-note">This binding manages no keys.</p>'
              : `<ul class="key-list">${entries
                  .map(
                    (entry) => `<li><span class="key">${entry.key}</span><span class="source">${entry.source}</span><span class="availability">${
                      entry.availability === 'available' ? entry.value : availabilityLabel(entry.availability)
                    }</span></li>`,
                  )
                  .join('')}</ul>`
          }
          <p class="metadata">Observed from the Agent. Only binding-managed keys appear, and a value is shown only for a key the Agent explicitly allowlists.</p>
        </div>
        <div class="panel">
          <h3>Included profiles</h3>
          ${
            state.profiles.length === 0
              ? '<p class="empty-note">No environment is applied to this Session. Manage binding to choose an ordered selection.</p>'
              : `<ol class="profile-list">${state.profiles
                  .map(
                    (name, index) => `<li><span class="idx">${index + 1}</span><span class="grow">${name}</span>${
                      state.outdatedProfiles.includes(name)
                        ? '<span class="source-changed">source changed</span>'
                        : ''
                    }</li>`,
                  )
                  .join('')}</ol>`
          }
        </div>
      </div>
      <div class="workspace-capsule">
        <button type="button" class="terminal-return" data-action="back-terminal">${glyph('terminal')} Terminal</button>
      </div>`;
  }

  function draftWorkspace() {
    const draft = state.draft;
    if (!draft) return sessionWorkspace();
    const latest = merged(draft.refs, true);
    const changed = Object.keys(latest.values).filter(
      (key) => state.appliedValues[key] !== latest.values[key],
    );
    const available = PROFILE_NAMES.filter((name) => !draft.refs.includes(name));
    return `
      <div class="workspace-scroll">
        <div class="workspace-head">
          <div class="workspace-title">
            <h2>Manage binding</h2>
            <span class="metadata">The whole ordered selection is replaced in one revision. Later profiles win. Cancel changes nothing.</span>
          </div>
          <div class="workspace-actions">
            <button type="button" class="text-button" data-action="draft-cancel" ${state.pending ? 'disabled' : ''}>Cancel</button>
            <button type="button" class="text-button primary-button" data-action="draft-apply" ${draft.dirty && canMutate() ? '' : 'disabled'}>Apply changes</button>
          </div>
        </div>
        ${
          state.conflict
            ? '<div class="conflict">Another client changed this Session’s binding. Your ordered selection is preserved; review the updated state and Apply again to pin the current revision.</div>'
            : ''
        }
        <div class="panel">
          <h3>Binding order <span class="muted">· later wins</span></h3>
          ${
            draft.refs.length === 0
              ? '<p class="empty-note" data-testid="draft-empty">The Session will have no environment. Add a profile below.</p>'
              : `<ol class="profile-list">${draft.refs
                  .map(
                    (name, index) => `<li><span class="idx">${index + 1}</span><span class="grow">${name}</span>
                      <span class="move">
                        <button type="button" data-action="draft-up" data-index="${index}" aria-label="Move ${name} earlier" ${index === 0 || state.pending ? 'disabled' : ''}>${glyph('up')}</button>
                        <button type="button" data-action="draft-down" data-index="${index}" aria-label="Move ${name} later" ${index === draft.refs.length - 1 || state.pending ? 'disabled' : ''}>${glyph('down')}</button>
                        <button type="button" data-action="draft-remove" data-index="${index}" aria-label="Remove ${name}" ${state.pending ? 'disabled' : ''}>${glyph('close')}</button>
                      </span></li>`,
                  )
                  .join('')}</ol>`
          }
        </div>
        <div class="panel">
          <h3>Add a profile</h3>
          <div class="draft-add">
            <select id="draft-add-select" aria-label="Profile to add">
              ${
                available.length === 0
                  ? '<option value="">No more profiles are available.</option>'
                  : available.map((name) => `<option value="${name}">${name}</option>`).join('')
              }
            </select>
            <button type="button" class="text-button" data-action="draft-add" ${available.length === 0 || state.pending ? 'disabled' : ''}>Add</button>
          </div>
        </div>
        <div class="panel">
          <h3>Latest source preview</h3>
          <p class="secondary">${latest.values.MODE ? `MODE: ${latest.values.MODE} · ` : ''}${Object.keys(latest.values).length} effective variables</p>
          <p class="metadata">${changed.length === 0 ? 'No latest-source value changes against the applied revision.' : `Changed from applied: ${changed.join(', ')}`}</p>
          <p class="metadata">Preview of the latest profile content. The Session keeps its applied revision until an explicit Reapply.</p>
        </div>
      </div>
      <div class="workspace-capsule">
        <button type="button" class="terminal-return" data-action="back-terminal">${glyph('terminal')} Terminal</button>
      </div>`;
  }

  function renderWorkspace() {
    const layer = document.getElementById('workspace-layer');
    if (!layer) return;
    layer.innerHTML = state.workspaceView === 'draft' ? draftWorkspace() : sessionWorkspace();
  }

  function renderSessionsOverlay() {
    const overlay = document.getElementById('sessions-overlay');
    if (!overlay) return;
    overlay.hidden = !state.sessionsOpen;
    const list = overlay.querySelector('.session-list');
    if (list) list.innerHTML = sessionRows();
  }

  function renderInspector() {
    const upper = document.getElementById('upper');
    const payload = {
      mode: state.mode,
      viewport: `${state.width}px`,
      session: state.sessionId,
      surface: state.surface,
      upper: state.upper,
      desiredRevision: state.desiredRevision,
      appliedRevision: state.appliedRevision,
      shellRevision: state.shellRevision,
      status: statusView().status,
      sourceOutdated: sourceOutdated(),
      online: state.online,
      managedKeys: managedEntries().map((entry) => entry.key),
      draft: state.draft
        ? {
            refs: state.draft.refs,
            baseRevision: state.draft.baseRevision,
            dirty: state.draft.dirty,
          }
        : null,
      conflict: state.conflict,
      peekHostPreserved: Boolean(upper && upper.__stable === true),
      note: state.lastNote,
    };
    inspector.textContent = JSON.stringify(payload, null, 2);
  }

  function render() {
    if (!product) return;
    const structure = `${state.mode}:${state.sessionId}:${state.surface}`;
    if (structure !== lastStructure) {
      product.dataset.mode = state.mode;
      product.dataset.surface = state.surface;
      product.innerHTML = shell();
      lastStructure = structure;
      const upper = document.getElementById('upper');
      if (upper) upper.__stable = true;
    }
    renderTopbar();
    renderTerminal();
    renderUpper();
    renderWorkspace();
    renderSessionsOverlay();
    renderInspector();
  }

  // ── actions ───────────────────────────────────────────────────────────────

  function openBindingDraft() {
    if (!canMutate()) return;
    state.upper = 'none';
    state.surface = 'workspace';
    state.workspaceView = 'draft';
    state.conflict = false;
    state.draft = {
      refs: [...state.profiles],
      baseRevision: state.desiredRevision,
      dirty: false,
    };
    state.lastNote = `draft pinned to revision ${state.desiredRevision}`;
    render();
  }

  function openEffectiveList() {
    state.upper = 'none';
    state.surface = 'workspace';
    state.workspaceView = 'session';
    state.draft = null;
    state.lastNote = 'deep link preserved Session and applied-variable destination';
    render();
  }

  function backToTerminal() {
    state.surface = 'terminal';
    state.workspaceView = 'session';
    state.draft = null;
    state.lastNote = 'returned to the same Terminal and Session';
    render();
  }

  function changeDraft(mutator) {
    if (!state.draft || !canMutate()) return;
    mutator(state.draft.refs);
    state.draft.dirty = JSON.stringify(state.draft.refs) !== JSON.stringify(state.profiles);
    render();
  }

  function applyDraft() {
    if (!state.draft || !canMutate() || !state.draft.dirty) return;
    if (state.conflictArmed) {
      // Another client won first. The draft survives and the next Apply is an
      // explicit review against the revision the re-read proved.
      state.conflictArmed = false;
      state.conflict = true;
      state.desiredRevision += 1;
      state.draft.baseRevision = state.desiredRevision;
      state.lastNote = 'revision conflict: draft preserved, base re-read';
      render();
      return;
    }
    const refs = [...state.draft.refs];
    // A binding.set resolves the profiles' *current* content; the draft's
    // latest-source preview is what the Server materializes for this revision.
    const materialized = merged(refs, true);
    state.profiles = refs;
    state.desiredRevision += 1;
    state.status = 'pending_shell';
    state.appliedValues = materialized.values;
    state.appliedSources = materialized.sources;
    state.outdatedProfiles = [];
    // The Agent materialized the new revision into tmux; only the running
    // shell is still at the previous one until its next prompt.
    state.appliedRevision = state.desiredRevision;
    state.draft = null;
    state.workspaceView = 'session';
    state.conflict = false;
    state.lastNote = 'committed desired revision; Agent applied; shell awaits prompt';
    render();
    const epoch = state.epoch;
    const target = state.desiredRevision;
    timers.push(
      setTimeout(() => {
        if (state.epoch !== epoch || state.status !== 'pending_shell') return;
        state.status = 'in_sync';
        state.shellRevision = target;
        state.lastNote = 'shell reported convergence at its next prompt';
        render();
      }, 1200),
    );
  }

  function startReapply() {
    if (!canMutate()) return;
    const epoch = state.epoch;
    const target = state.desiredRevision;
    state.pending = true;
    state.status = 'applying';
    state.lastNote = `reapply requested for revision ${target}`;
    render();
    timers.push(
      setTimeout(() => {
        if (state.epoch !== epoch) return;
        const latest = merged(state.profiles, true);
        state.pending = false;
        state.status = 'pending_shell';
        state.appliedRevision = target;
        state.appliedValues = latest.values;
        state.appliedSources = latest.sources;
        state.outdatedProfiles = [];
        state.lastNote = 'tmux holds the new revision; waiting for the shell prompt';
        render();
        timers.push(
          setTimeout(() => {
            if (state.epoch !== epoch) return;
            state.status = 'in_sync';
            state.shellRevision = target;
            state.lastNote = 'shell reported convergence at its next prompt';
            render();
          }, 1200),
        );
      }, 700),
    );
  }

  function selectSession(id) {
    if (id === state.sessionId) {
      state.sessionsOpen = false;
      render();
      return;
    }
    clearTimers();
    state = sessionDefault(id);
    state.sessionsOpen = false;
    lastStructure = '';
    render();
  }

  function loadScenario(name) {
    clearTimers();
    state = scenarioState(name);
    state.upper = 'none';
    state.surface = 'terminal';
    state.workspaceView = 'session';
    state.draft = null;
    state.sessionsOpen = false;
    lastStructure = '';
    render();
    for (const button of document.querySelectorAll('[data-scenario]')) {
      button.setAttribute('aria-pressed', String(button.dataset.scenario === name));
    }
  }

  function externalCommit() {
    state.desiredRevision += 1;
    state.appliedRevision = state.desiredRevision;
    state.shellRevision = state.desiredRevision;
    state.status = 'in_sync';
    state.outdatedProfiles = [];
    const latest = merged(state.profiles, true);
    state.appliedValues = latest.values;
    state.appliedSources = latest.sources;
    state.externalCommitted = true;
    state.lastNote = 'another client committed a revision; invalidation re-read in place';
    render();
  }

  function toggleOffline() {
    state.online = !state.online;
    state.lastNote = state.online ? 'Agent reconnected; manual refresh available' : 'Agent offline';
    render();
  }

  function switchMidFlight() {
    if (state.surface !== 'terminal') {
      state.surface = 'terminal';
      state.upper = 'peek';
      lastStructure = '';
      render();
    }
    if (canMutate() && (sourceOutdated() || state.status === 'error')) {
      startReapply();
    }
    const old = state.sessionId;
    timers.push(
      setTimeout(() => {
        selectSession(old === 'atlas-api' ? 'webhook-worker' : 'atlas-api');
        state.lastNote = `switched away from ${old}; its late reapply was fenced`;
        renderInspector();
      }, 250),
    );
  }

  product.addEventListener('click', (event) => {
    const target = event.target.closest('[data-action]');
    if (!target) return;
    const action = target.dataset.action;
    if (action === 'toggle-context') {
      state.upper = state.upper === 'context' ? 'none' : 'context';
    } else if (action === 'choose-env') {
      state.upper = 'peek';
    } else if (action === 'close-upper') {
      state.upper = 'none';
    } else if (action === 'reapply') {
      startReapply();
      return;
    } else if (action === 'retry') {
      state.online = true;
      state.bindingUnavailable = false;
      state.status = 'in_sync';
      state.lastNote = 'retry re-read the observed state';
    } else if (action === 'open-workspace-effective') {
      openEffectiveList();
      return;
    } else if (action === 'open-workspace-binding') {
      openBindingDraft();
      return;
    } else if (action === 'back-terminal') {
      backToTerminal();
      return;
    } else if (action === 'open-sessions') {
      state.sessionsOpen = true;
    } else if (action === 'close-sessions') {
      state.sessionsOpen = false;
    } else if (action === 'select-session') {
      selectSession(target.dataset.session);
      return;
    } else if (action === 'draft-up') {
      changeDraft((refs) => {
        const index = Number(target.dataset.index);
        const [item] = refs.splice(index, 1);
        refs.splice(index - 1, 0, item);
      });
      return;
    } else if (action === 'draft-down') {
      changeDraft((refs) => {
        const index = Number(target.dataset.index);
        const [item] = refs.splice(index, 1);
        refs.splice(index + 1, 0, item);
      });
      return;
    } else if (action === 'draft-remove') {
      changeDraft((refs) => refs.splice(Number(target.dataset.index), 1));
      return;
    } else if (action === 'draft-add') {
      const select = document.getElementById('draft-add-select');
      const name = select?.value;
      if (name) {
        changeDraft((refs) => {
          if (!refs.includes(name)) refs.push(name);
        });
      }
      return;
    } else if (action === 'draft-cancel') {
      state.draft = null;
      state.conflict = false;
      state.workspaceView = 'session';
      state.lastNote = 'cancel sent nothing';
    } else if (action === 'draft-apply') {
      applyDraft();
      return;
    } else if (action === 'send') {
      const input = document.getElementById('composer-input');
      const text = input?.value?.trim();
      if (text) {
        const terminal = document.getElementById('terminal');
        if (terminal) terminal.innerHTML += `\n<span class="dim">$</span> ${text.replace(/[<>&]/g, '')}`;
        input.value = '';
        state.lastNote = 'composer sent to the same Terminal';
      }
      return;
    }
    render();
  });

  document.addEventListener('click', (event) => {
    const scenario = event.target.closest('[data-scenario]');
    if (scenario) loadScenario(scenario.dataset.scenario);
    const fixture = event.target.closest('[data-fixture]');
    if (!fixture) return;
    if (fixture.dataset.fixture === 'external') externalCommit();
    else if (fixture.dataset.fixture === 'offline') toggleOffline();
    else if (fixture.dataset.fixture === 'switch-session') switchMidFlight();
    else if (fixture.dataset.fixture === 'reset') window.location.reload();
  });

  // The selected device width is the product's layout input, not the reviewer
  // window width. Observe the device itself so Web → App → Web changes the
  // composition without a reload.
  function syncViewport() {
    if (!device) return;
    const width = Math.round(device.getBoundingClientRect().width);
    if (!width) return;
    const mode = width < 600 ? 'app' : 'web';
    device.style.setProperty('--np-device-height', mode === 'app' ? '844px' : '760px');
    state.width = width;
    if (state.mode !== mode) {
      state.mode = mode;
      state.upper = 'none';
      state.surface = 'terminal';
      state.workspaceView = 'session';
      state.draft = null;
      state.sessionsOpen = false;
      lastStructure = '';
      state.lastNote = `viewport switched to ${mode} at ${width}px`;
      render();
    } else {
      renderInspector();
    }
  }

  if (device && 'ResizeObserver' in window) {
    new ResizeObserver(syncViewport).observe(device);
  }
  window.addEventListener('np:resize', syncViewport);
  window.addEventListener('load', syncViewport);
  requestAnimationFrame(syncViewport);
  render();
})();
