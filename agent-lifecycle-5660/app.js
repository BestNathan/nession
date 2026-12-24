/* Interactive mock runtime for Nession Requirement #5660 (Agent lifecycle management).
 * Runs purely in-memory; never calls external APIs or mutates real registries. */
(() => {
  'use strict';

  function createInitialState() {
    return {
      experience: 'web', // 'web' | 'app'
      sidebarCollapsed: false,
      searchOpen: false,
      searchQuery: '',
      projectsOpen: false,
      agentsOpen: true,
      selectedSessionId: 'agent-devbox-01:fix-terminal-reconnect',
      agentFilterId: null,
      detailAgentId: null,
      appLayer: 'sessions', // 'sessions' | 'terminal' | 'agent-detail'
      openMenuAgentId: null,
      scopedAclRedacted: false,
      failNextRemove: false,
      removalFlow: null, // { agentId, preview, phase: 'preview'|'pending'|'error'|'committed', error, idempotencyKey, committedResult }
      lastCommittedRequest: null, // { agentId, idempotencyKey, expectedRevision, expectedConnectivityGeneration }
      tombstones: {}, // agentId -> { removedRevision, minConnectivityGeneration, removedAt, displayName }
      idempotencyStore: {}, // idempotencyKey -> committedResult
      auditLog: [],
      protocolLog: [],
      projects: [
        { id: 'proj-core', name: 'nession-core', locations: [{ agentId: 'agent-devbox-01', path: '/srv/nession' }] },
        { id: 'proj-ml', name: 'nession-ml', restricted: true, locations: [{ agentId: 'agent-gpu-03', path: '/srv/models/nession-ml' }] },
      ],
      timers: [
        { id: 'timer-nightly-eval', name: 'nightly-eval-sync', schedule: '0 2 * * * (UTC)', agentId: 'agent-gpu-03' },
      ],
      pendingDispatches: [
        { id: 'create-attempt-9f2a', kind: 'session.create', status: 'in_flight', agentId: 'agent-gpu-03' },
      ],
      sessions: [
        {
          id: 'agent-devbox-01:fix-terminal-reconnect',
          name: 'fix-terminal-reconnect',
          agentId: 'agent-devbox-01',
          workload: 'Claude Code',
          lifecycle: 'active',
          activity: 'working',
          attached: true,
          attention: { id: 'att-1', summary: 'Approve test command execution', waiting: '4m' },
        },
        {
          id: 'agent-devbox-01:protocol-audit',
          name: 'protocol-audit',
          agentId: 'agent-devbox-01',
          workload: 'zsh',
          lifecycle: 'active',
          activity: 'idle',
          attached: false,
          attention: null,
        },
        {
          id: 'agent-macbook-02:design-tokens',
          name: 'design-tokens',
          agentId: 'agent-macbook-02',
          workload: 'Codex',
          lifecycle: 'unknown',
          activity: 'unknown',
          attached: false,
          attention: null,
        },
        {
          id: 'agent-gpu-03:train-eval',
          name: 'train-eval',
          agentId: 'agent-gpu-03',
          workload: 'Claude Code',
          lifecycle: 'unknown',
          activity: 'unknown',
          attached: false,
          attention: { id: 'att-2', summary: 'Confirm checkpoint upload', waiting: '19m' },
        },
      ],
      agents: [
        {
          agentId: 'agent-devbox-01',
          displayName: 'devbox-01',
          hostname: 'devbox-01.internal',
          status: 'online',
          revision: 14,
          connectivityGeneration: 9,
          lastHeartbeatLabel: '2s ago',
          lastHeartbeatIso: '2026-12-24T08:05:18Z',
          platform: 'Ubuntu 24.04 · x86_64',
          nessionVersion: '1.6.0',
          tmuxVersion: '3.5a',
          endpoint: 'wss://devbox-01.lan:19091/ws',
          resourceMetrics: null,
          resourceMetricsReason: 'Unavailable (#4851 telemetry not configured on this node)',
          capabilities: [
            { name: 'agent.attach v1', available: true },
            { name: 'agent.session.* v1', available: true },
            { name: 'agent.file.* v1', available: true },
            { name: 'agent.timer.apply v1', available: true },
            { name: 'agent.sandbox.* v1', available: true },
            { name: 'telemetry.metrics', available: false },
          ],
          historicalRecords: 12,
        },
        {
          agentId: 'agent-macbook-02',
          displayName: 'macbook-pro',
          hostname: 'nathan-mbp.local',
          status: 'unknown',
          revision: 8,
          connectivityGeneration: 4,
          lastHeartbeatLabel: '2m ago · stale',
          lastHeartbeatIso: '2026-12-24T08:03:10Z',
          platform: 'macOS 15.2 · arm64',
          nessionVersion: '1.6.0',
          tmuxVersion: '3.5a',
          endpoint: 'ws://192.168.1.42:19091/ws',
          resourceMetrics: null,
          resourceMetricsReason: 'Unavailable (last-known snapshot stale)',
          capabilities: [
            { name: 'agent.attach v1', available: true },
            { name: 'agent.session.* v1', available: true },
            { name: 'agent.file.* v1', available: true },
            { name: 'agent.sandbox.* v1', available: false },
          ],
          historicalRecords: 5,
        },
        {
          agentId: 'agent-gpu-03',
          displayName: 'gpu-remote-03',
          hostname: 'gpu-remote-03.cloud',
          status: 'offline',
          revision: 22,
          connectivityGeneration: 6,
          lastHeartbeatLabel: '18m ago · offline',
          lastHeartbeatIso: '2026-12-24T07:47:02Z',
          platform: 'Debian 12 · aarch64',
          nessionVersion: '1.5.2',
          tmuxVersion: '3.4',
          endpoint: 'wss://gpu-03.tunnel.example/ws',
          resourceMetrics: null,
          resourceMetricsReason: 'Unavailable (node offline; no telemetry snapshot)',
          capabilities: null, // Offline: protocol manifest deliberately not persisted as live
          historicalRecords: 9,
        },
        {
          agentId: 'agent-retired-04',
          displayName: 'retired-box',
          hostname: 'retired-box.old',
          status: 'offline',
          revision: 11,
          connectivityGeneration: 3,
          lastHeartbeatLabel: '4d ago · offline',
          lastHeartbeatIso: '2026-12-20T09:12:44Z',
          platform: 'Ubuntu 22.04 · x86_64',
          nessionVersion: '1.4.8',
          tmuxVersion: '3.3a',
          endpoint: 'ws://10.0.4.18:19091/ws',
          resourceMetrics: null,
          resourceMetricsReason: 'Unavailable (node offline; unsupported on v1.4.8)',
          capabilities: null,
          historicalRecords: 3,
        },
      ],
    };
  }

  let state = createInitialState();
  let lastMenuTriggerEl = null;

  function escapeHtml(str) {
    return String(str)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;');
  }

  function findAgent(agentId) {
    return state.agents.find((a) => a.agentId === agentId) || null;
  }

  function agentSessions(agentId) {
    return state.sessions.filter((s) => s.agentId === agentId);
  }

  function statusLabel(status) {
    if (status === 'online') return 'Online';
    if (status === 'unknown') return 'Unknown · stale';
    return 'Offline';
  }

  function removeDisabledReason(agent) {
    if (agent.status === 'online') {
      return 'Online agents cannot be removed. Stop or disconnect the agent first.';
    }
    if (agent.status === 'unknown') {
      return 'Connectivity is unknown/stale. Wait for confirmed offline state before removing.';
    }
    return null;
  }

  function logProtocol(unit, summary) {
    state.protocolLog.unshift({
      at: new Date().toISOString().slice(11, 19) + 'Z',
      unit,
      summary,
    });
    if (state.protocolLog.length > 24) state.protocolLog.pop();
    renderInspector();
  }

  function recordAudit(actor, agentId, outcome, detail) {
    // Audit deliberately records actor/time/identity/outcome with zero credentials/secrets.
    state.auditLog.unshift({
      at: new Date().toISOString(),
      actor,
      agentId,
      outcome,
      detail,
    });
    renderInspector();
  }

  /* ---------- Server-owned Mock Protocol Units ---------- */

  function mockServerAgentGet(agentId) {
    const agent = findAgent(agentId);
    const tombstone = state.tombstones[agentId] || null;
    if (agent) {
      logProtocol('server.agent.get', `200 OK · ${agent.agentId} rev=${agent.revision} gen=${agent.connectivityGeneration} status=${agent.status}`);
      return { ok: true, agent, tombstone: null };
    }
    if (tombstone) {
      logProtocol('server.agent.get', `410 GONE · ${agentId} tombstoned at rev=${tombstone.removedRevision}`);
      return { ok: false, tombstoned: true, tombstone };
    }
    return { ok: false, tombstoned: false, error: 'Agent not found' };
  }

  function mockServerAgentRemovePreview(agentId) {
    const agent = findAgent(agentId);
    if (!agent) {
      const tomb = state.tombstones[agentId];
      logProtocol('server.agent.remove.preview', tomb ? `410 GONE · ${agentId} already removed` : `404 · ${agentId} not found`);
      return {
        ok: false,
        code: tomb ? 'ALREADY_REMOVED' : 'NOT_FOUND',
        message: tomb
          ? `Agent ${agentId} was already removed at revision ${tomb.removedRevision}.`
          : `Agent ${agentId} not found.`,
      };
    }

    const blockers = [];

    if (agent.status !== 'offline') {
      blockers.push({
        kind: 'Connectivity',
        title: `Agent is currently ${statusLabel(agent.status)}`,
        remediation: 'Only confirmed offline agents can be removed from the Server registry.',
        redacted: false,
      });
    }

    for (const s of agentSessions(agent.agentId)) {
      blockers.push({
        kind: 'Session',
        title: `${s.name} (${s.lifecycle}${s.attention ? ' · pending attention' : ''})`,
        remediation: s.lifecycle === 'unknown'
          ? 'Session lifecycle is unconfirmed while offline. Reconnect the agent or confirm session termination before removing.'
          : 'Exit or kill the active Session before removing this Agent.',
        redacted: false,
      });
    }

    for (const proj of state.projects) {
      const locs = proj.locations.filter((l) => l.agentId === agent.agentId);
      for (const loc of locs) {
        if (state.scopedAclRedacted && proj.restricted) {
          blockers.push({
            kind: 'Project Location',
            title: '1 restricted Project Location (details redacted)',
            remediation: 'An owner with access to the restricted Project must remove or reassign this Location.',
            redacted: true,
          });
        } else {
          blockers.push({
            kind: 'Project Location',
            title: `${proj.name} · ${loc.path}`,
            remediation: 'Remove or reassign this Location in Project settings. Agent removal never cascades to Projects.',
            redacted: false,
          });
        }
      }
    }

    for (const timer of state.timers.filter((t) => t.agentId === agent.agentId)) {
      blockers.push({
        kind: 'Timer Assignment',
        title: `${timer.name} (${timer.schedule})`,
        remediation: 'Reassign or delete this Timer. Nession performs no automatic task migration on Agent removal.',
        redacted: false,
      });
    }

    for (const disp of state.pendingDispatches.filter((d) => d.agentId === agent.agentId)) {
      blockers.push({
        kind: 'Pending Dispatch',
        title: `${disp.kind} · ${disp.id} (${disp.status})`,
        remediation: 'Wait for the in-flight dispatch to settle or cancel it before removing this Agent.',
        redacted: false,
      });
    }

    const preview = {
      ok: true,
      agentId: agent.agentId,
      displayName: agent.displayName,
      status: agent.status,
      registryRevision: agent.revision,
      connectivityGeneration: agent.connectivityGeneration,
      historicalRecordsPreserved: agent.historicalRecords,
      blockers,
      permitted: blockers.length === 0,
      checkedAt: new Date().toISOString(),
    };

    logProtocol(
      'server.agent.remove.preview',
      `${preview.permitted ? 'PERMITTED' : 'BLOCKED(' + blockers.length + ')'} · ${agent.agentId} rev=${agent.revision} gen=${agent.connectivityGeneration}`,
    );
    return preview;
  }

  function mockServerAgentRemove({ agentId, expectedRevision, expectedConnectivityGeneration, idempotencyKey }) {
    const actor = state.scopedAclRedacted ? 'scoped-viewer' : 'owner-session';

    if (state.idempotencyStore[idempotencyKey]) {
      const prior = state.idempotencyStore[idempotencyKey];
      logProtocol('server.agent.remove', `200 IDEMPOTENT REPLAY · key=${idempotencyKey} committed_rev=${prior.committedRevision}`);
      recordAudit(actor, agentId, 'idempotent_replay', `key=${idempotencyKey} rev=${prior.committedRevision}`);
      return { ...prior, replayed: true };
    }

    if (state.failNextRemove) {
      state.failNextRemove = false;
      syncExternalButtons();
      logProtocol('server.agent.remove', `503 TRANSIENT_ERROR · ${agentId} (no mutation committed)`);
      recordAudit(actor, agentId, 'error_503', 'transient storage coordination failure');
      return {
        ok: false,
        code: 'TRANSIENT_ERROR',
        message: 'Server could not complete fenced store coordination (503). Context preserved — preview refreshed.',
      };
    }

    const agent = findAgent(agentId);
    if (!agent) {
      const tomb = state.tombstones[agentId];
      logProtocol('server.agent.remove', `410 ALREADY_REMOVED · ${agentId}`);
      return {
        ok: false,
        code: 'ALREADY_REMOVED',
        message: tomb
          ? `Agent ${agentId} is already tombstoned at revision ${tomb.removedRevision}.`
          : `Agent ${agentId} not found.`,
      };
    }

    if (agent.connectivityGeneration !== expectedConnectivityGeneration || agent.status !== 'offline') {
      logProtocol(
        'server.agent.remove',
        `409 STALE_CONNECTIVITY_GENERATION · expected gen=${expectedConnectivityGeneration}, live gen=${agent.connectivityGeneration} status=${agent.status}`,
      );
      recordAudit(actor, agentId, 'rejected_stale_generation', `expected=${expectedConnectivityGeneration} actual=${agent.connectivityGeneration}`);
      return {
        ok: false,
        code: 'STALE_CONNECTIVITY_GENERATION',
        message: `Removal rejected: ${agent.displayName} reconnected (connectivity generation ${agent.connectivityGeneration}, status ${statusLabel(agent.status)}). Preview refreshed.`,
      };
    }

    if (agent.revision !== expectedRevision) {
      logProtocol(
        'server.agent.remove',
        `409 STALE_REVISION · expected rev=${expectedRevision}, live rev=${agent.revision}`,
      );
      recordAudit(actor, agentId, 'rejected_stale_revision', `expected=${expectedRevision} actual=${agent.revision}`);
      return {
        ok: false,
        code: 'STALE_REVISION',
        message: `Removal rejected: registry revision changed (${expectedRevision} → ${agent.revision}). Preview refreshed.`,
      };
    }

    // Re-check blockers atomically under the fenced removal guard
    const recheck = mockServerAgentRemovePreview(agentId);
    if (!recheck.permitted) {
      logProtocol('server.agent.remove', `409 BLOCKERS_PRESENT · ${recheck.blockers.length} blocker(s) detected on atomic recheck`);
      recordAudit(actor, agentId, 'rejected_blockers', `${recheck.blockers.length} blocker(s)`);
      return {
        ok: false,
        code: 'BLOCKERS_PRESENT',
        message: `Removal rejected: ${recheck.blockers.length} live reference blocker(s) now exist. Preview refreshed.`,
      };
    }

    // Commit durable tombstone + remove from active registry
    const committedRevision = agent.revision + 1;
    state.tombstones[agent.agentId] = {
      agentId: agent.agentId,
      displayName: agent.displayName,
      removedRevision: committedRevision,
      minConnectivityGeneration: agent.connectivityGeneration + 1,
      removedAt: new Date().toISOString(),
      historicalRecordsPreserved: agent.historicalRecords,
    };
    state.agents = state.agents.filter((a) => a.agentId !== agent.agentId);

    // State sync convergence: clear stale filter if it pointed at the removed agent, never erase pending attention
    if (state.agentFilterId === agent.agentId) {
      state.agentFilterId = null;
    }

    const result = {
      ok: true,
      agentId: agent.agentId,
      displayName: agent.displayName,
      committedRevision,
      fencedThroughGeneration: agent.connectivityGeneration,
      historicalRecordsPreserved: agent.historicalRecords,
      idempotencyKey,
      replayed: false,
    };
    state.idempotencyStore[idempotencyKey] = result;
    state.lastCommittedRequest = {
      agentId: agent.agentId,
      idempotencyKey,
      expectedRevision,
      expectedConnectivityGeneration,
    };

    logProtocol(
      'server.agent.remove',
      `200 COMMITTED · ${agent.agentId} tombstone rev=${committedRevision} (server.agents.changed broadcast)`,
    );
    recordAudit(actor, agent.agentId, 'removed', `rev=${committedRevision} fenced_gen=${agent.connectivityGeneration} history_preserved=${agent.historicalRecords}`);
    return result;
  }

  /* ---------- Rendering ---------- */

  function render() {
    const root = document.getElementById('product-root');
    if (!root) return;

    root.setAttribute('data-experience', state.experience);
    root.setAttribute('data-app-layer', state.appLayer);
    root.setAttribute('data-testid', state.experience === 'app' ? 'app-layer-root' : 'web-layout');

    // Web collapsed rail vs expanded sidebar
    const rail = document.getElementById('web-rail');
    const sidebar = document.getElementById('sidebar');
    if (state.experience === 'web') {
      rail.hidden = !state.sidebarCollapsed;
      sidebar.hidden = state.sidebarCollapsed;
    } else {
      rail.hidden = true;
      sidebar.hidden = false;
    }

    // Search box
    const searchBox = document.getElementById('search-box');
    const searchInput = document.getElementById('search-input');
    searchBox.hidden = !state.searchOpen;
    if (searchInput.value !== state.searchQuery) {
      searchInput.value = state.searchQuery;
    }

    renderAttention();
    renderSessions();
    renderProjects();
    renderAgents();
    renderTerminal();
    renderDetail();
    renderMenu();
    renderInspector();
    syncExternalButtons();
  }

  function renderAttention() {
    const attentionItems = state.sessions.filter((s) => s.attention);
    document.getElementById('attention-count').textContent = String(attentionItems.length);
    const list = document.getElementById('attention-list');
    list.innerHTML = attentionItems
      .map((s) => {
        const agent = findAgent(s.agentId);
        const agentName = agent ? agent.displayName : s.agentId;
        return `<button type="button" class="attention-row" data-attention-session="${escapeHtml(s.id)}">
          <span class="attention-row-title"><span class="attention-dot" aria-hidden="true"></span><span>${escapeHtml(s.name)}</span></span>
          <span class="attention-row-meta">${escapeHtml(s.attention.summary)} · ${escapeHtml(agentName)} · ${escapeHtml(s.attention.waiting)}</span>
        </button>`;
      })
      .join('');
  }

  function renderSessions() {
    const chips = document.getElementById('filter-chips');
    const q = state.searchQuery.trim().toLowerCase();

    if (state.agentFilterId) {
      const agent = findAgent(state.agentFilterId);
      const label = agent ? agent.displayName : state.agentFilterId;
      chips.hidden = false;
      chips.innerHTML = `<button type="button" class="filter-chip" id="btn-clear-agent-filter" data-testid="agent-filter-chip" aria-label="Clear agent filter ${escapeHtml(label)}">
        <span>Agent: ${escapeHtml(label)}</span>
        <svg class="glyph" style="width:12px;height:12px" aria-hidden="true"><use href="#i-close"/></svg>
      </button>`;
    } else {
      chips.hidden = true;
      chips.innerHTML = '';
    }

    const filtered = state.sessions.filter((s) => {
      if (state.agentFilterId && s.agentId !== state.agentFilterId) return false;
      if (q && !s.name.toLowerCase().includes(q) && !s.workload.toLowerCase().includes(q)) return false;
      return true;
    });

    document.getElementById('sessions-count').textContent = String(filtered.length);
    const container = document.getElementById('session-list');
    if (filtered.length === 0) {
      container.innerHTML = `<div class="empty-note">No matching sessions for the current filter. Needs attention stays visible above.</div>`;
      return;
    }

    container.innerHTML = filtered
      .map((s) => {
        const agent = findAgent(s.agentId);
        const agentLabel = agent ? agent.displayName : s.agentId;
        const selected = s.id === state.selectedSessionId;
        const lifeNote = s.lifecycle === 'unknown' ? ' · lifecycle unknown' : '';
        return `<button type="button" class="session-row" data-session-id="${escapeHtml(s.id)}" aria-current="${selected ? 'true' : 'false'}">
          <span class="activity-dot ${escapeHtml(s.activity)}" aria-hidden="true"></span>
          <span class="session-row-body">
            <span class="session-row-name">${escapeHtml(s.name)}</span>
            <span class="session-row-meta">${escapeHtml(s.workload)} · ${escapeHtml(agentLabel)}${escapeHtml(lifeNote)}</span>
          </span>
        </button>`;
      })
      .join('');
  }

  function renderProjects() {
    const toggle = document.getElementById('projects-toggle');
    const panel = document.getElementById('projects-panel');
    toggle.setAttribute('aria-expanded', String(state.projectsOpen));
    panel.hidden = !state.projectsOpen;
    document.getElementById('projects-count').textContent = String(state.projects.length);
    panel.innerHTML = state.projects
      .map((p) => {
        const locCount = p.locations.length;
        return `<div class="project-row">
          <span>${escapeHtml(p.name)}</span>
          <span class="tabular">${locCount} loc</span>
        </div>`;
      })
      .join('');
  }

  function renderAgents() {
    const toggle = document.getElementById('agents-toggle');
    const panel = document.getElementById('agents-panel');
    toggle.setAttribute('aria-expanded', String(state.agentsOpen));
    panel.hidden = !state.agentsOpen;

    const onlineCount = state.agents.filter((a) => a.status === 'online').length;
    document.getElementById('agents-count').textContent = `${state.agents.length} · ${onlineCount} online`;

    const list = document.getElementById('agent-list');
    if (state.agents.length === 0) {
      list.innerHTML = `<li class="empty-note">No Agents registered.</li>`;
      return;
    }

    list.innerHTML = state.agents
      .map((a) => {
        const sessCount = agentSessions(a.agentId).length;
        const isSelected = state.detailAgentId === a.agentId || state.agentFilterId === a.agentId;
        const isMenuOpen = state.openMenuAgentId === a.agentId;
        return `<li class="agent-row" data-agent-row="${escapeHtml(a.agentId)}" data-selected="${isSelected ? 'true' : 'false'}">
          <button type="button" class="agent-row-main" data-agent-filter="${escapeHtml(a.agentId)}" aria-label="Filter sessions by ${escapeHtml(a.displayName)} (${escapeHtml(statusLabel(a.status))})">
            <span class="agent-status-mark" data-status="${escapeHtml(a.status)}" aria-hidden="true"></span>
            <span class="agent-row-text">
              <span class="agent-row-name">${escapeHtml(a.displayName)}</span>
              <span class="agent-row-sub">${escapeHtml(statusLabel(a.status))}</span>
            </span>
            <span class="agent-row-count tabular">${sessCount}</span>
          </button>
          <button type="button" class="row-more-btn" data-agent-menu-trigger="${escapeHtml(a.agentId)}" aria-haspopup="menu" aria-expanded="${isMenuOpen ? 'true' : 'false'}" aria-label="Actions for ${escapeHtml(a.displayName)}">
            <svg class="glyph" aria-hidden="true"><use href="#i-more"/></svg>
          </button>
        </li>`;
      })
      .join('');
  }

  function renderTerminal() {
    const termSurface = document.getElementById('terminal-surface');
    const showDetail = Boolean(state.detailAgentId);
    // In Web, Agent Detail replaces the ShellMain region; in App, Terminal stays mounted underneath!
    if (state.experience === 'web') {
      termSurface.hidden = showDetail;
    } else {
      termSurface.hidden = false;
    }

    const backToSessions = document.getElementById('btn-terminal-to-sessions');
    backToSessions.hidden = state.experience !== 'app';

    const session = state.sessions.find((s) => s.id === state.selectedSessionId) || state.sessions[0];
    if (!session) return;
    const agent = findAgent(session.agentId);
    const agentName = agent ? agent.displayName : session.agentId;
    const agentStatus = agent ? statusLabel(agent.status) : 'Removed';

    document.getElementById('terminal-title').textContent = session.name;
    document.getElementById('terminal-subtitle').textContent = `${agentName} (${agentStatus}) · ${session.workload} · ${session.attached ? 'attached' : 'detached'}`;

    const body = document.getElementById('terminal-body');
    body.innerHTML = `
      <div class="term-line-dim">$ # Session ${escapeHtml(session.id)}</div>
      <div>$ cargo test -p nession-server --lib agent</div>
      <div class="term-line-dim">running 14 tests ... ok. 14 passed; 0 failed</div>
      <div>$ _</div>
      ${
        session.attention
          ? `<div class="term-banner"><strong>Needs attention:</strong> ${escapeHtml(session.attention.summary)} (waiting ${escapeHtml(session.attention.waiting)})</div>`
          : ''
      }
    `;
  }

  function renderDetail() {
    const route = document.getElementById('agent-detail-route');
    const showDetail = Boolean(state.detailAgentId) && (state.experience === 'web' || state.appLayer === 'agent-detail');
    route.hidden = !showDetail;
    if (!showDetail) return;

    const backLabel = document.getElementById('detail-back-label');
    backLabel.textContent = state.experience === 'app' ? 'Sessions' : 'Back to session';

    const agentId = state.detailAgentId;
    const agent = findAgent(agentId);
    const tombstone = state.tombstones[agentId];
    const scroll = document.getElementById('detail-scroll');

    if (!agent && tombstone) {
      document.getElementById('detail-header-name').textContent = tombstone.displayName;
      document.getElementById('detail-header-sub').textContent = `${tombstone.agentId} · Removed from registry`;

      const commitNotice = state.removalFlow && state.removalFlow.agentId === agentId && state.removalFlow.committedResult;
      scroll.innerHTML = `
        <div class="detail-hero">
          <div>
            <span class="status-pill removed">Removed · Tombstone rev ${tombstone.removedRevision}</span>
          </div>
        </div>
        ${
          commitNotice
            ? `<div class="removal-success" data-testid="removal-committed-banner">
                <strong>${escapeHtml(tombstone.displayName)} removed from Server registry</strong> (committed revision ${tombstone.removedRevision}, fenced through connectivity generation ${tombstone.minConnectivityGeneration - 1}${commitNotice.replayed ? ' · idempotent replay' : ''}).
                Remote host processes and files were not touched; ${tombstone.historicalRecordsPreserved} historical conversation/event records retain their stable identity snapshot.
              </div>`
            : ''
        }
        <div class="fact-group">
          <h3>Tombstone &amp; Re-enrollment Policy</h3>
          <dl class="fact-list">
            <div class="fact-row"><dt>Agent ID</dt><dd class="mono">${escapeHtml(tombstone.agentId)}</dd></div>
            <div class="fact-row"><dt>Committed revision</dt><dd class="mono">${tombstone.removedRevision}</dd></div>
            <div class="fact-row"><dt>Fenced generation</dt><dd class="mono">&lt; ${tombstone.minConnectivityGeneration}</dd></div>
            <div class="fact-row"><dt>Removed at</dt><dd class="mono">${escapeHtml(tombstone.removedAt)}</dd></div>
            <div class="fact-row"><dt>Historical records</dt><dd>${tombstone.historicalRecordsPreserved} preserved (stable identity)</dd></div>
            <div class="fact-row"><dt>Re-enrollment</dt><dd>Explicit authenticated re-enrollment required</dd></div>
          </dl>
        </div>
      `;
      return;
    }

    if (!agent) {
      document.getElementById('detail-header-name').textContent = 'Agent unavailable';
      document.getElementById('detail-header-sub').textContent = agentId;
      scroll.innerHTML = `<p class="empty-note">Agent record is no longer present in the registry.</p>`;
      return;
    }

    document.getElementById('detail-header-name').textContent = agent.displayName;
    document.getElementById('detail-header-sub').textContent = `${agent.agentId} · ${agent.hostname}`;

    const sessions = agentSessions(agent.agentId);
    const activeSessions = sessions.filter((s) => s.lifecycle === 'active').length;
    const unconfirmedSessions = sessions.filter((s) => s.lifecycle === 'unknown').length;
    const disabledReason = removeDisabledReason(agent);
    const isStale = agent.status !== 'online';

    let removalHtml = '';
    if (state.removalFlow && state.removalFlow.agentId === agent.agentId && (state.removalFlow.preview || state.removalFlow.error)) {
      const flow = state.removalFlow;
      const pv = flow.preview;
      const isPending = flow.phase === 'pending';

      removalHtml = `
        <section class="removal-card ${pv && pv.permitted ? 'permitted' : 'blocked'}" data-testid="agent-removal-panel" aria-label="Registry removal preview">
          <div class="removal-card-head">
            <div>
              <h3>${pv && pv.permitted ? `Confirm registry removal: ${escapeHtml(agent.displayName)}` : `Removal blocked for ${escapeHtml(agent.displayName)}`}</h3>
              ${pv ? `<p class="removal-meta mono">agent_id=${escapeHtml(pv.agentId)} · rev=${pv.registryRevision} · conn_gen=${pv.connectivityGeneration}</p>` : ''}
            </div>
            <button type="button" class="btn" id="btn-refresh-preview" ${isPending ? 'disabled' : ''}>
              <svg class="glyph" aria-hidden="true"><use href="#i-refresh"/></svg>
              <span>Refresh preview</span>
            </button>
          </div>

          ${flow.error ? `<div class="removal-alert" data-testid="removal-error-alert" role="alert">${escapeHtml(flow.error)}</div>` : ''}

          ${
            pv && pv.permitted
              ? `
                <ul class="scope-list">
                  <li><strong>Server registry only:</strong> never uninstalls the remote agent, kills remote processes, cleans files, or exposes credentials.</li>
                  <li><strong>History preserved:</strong> ${pv.historicalRecordsPreserved} historical records retain stable identity and display snapshot.</li>
                  <li><strong>Durable tombstone:</strong> fences generation ≤ ${pv.connectivityGeneration}; stale events cannot resurrect this record; explicit authenticated re-enrollment is required to return.</li>
                </ul>
              `
              : pv
                ? `
                  <p style="margin:0;font-size:12.5px"><strong>${pv.blockers.length} blocker(s)</strong> prevent removal (no force or cascade delete in P0):</p>
                  <ul class="blocker-list" data-testid="removal-blocker-list">
                    ${pv.blockers
                      .map(
                        (b) => `<li class="blocker-item">
                          <div class="blocker-item-head">
                            <span>${escapeHtml(b.title)}</span>
                            <span class="blocker-kind">${escapeHtml(b.kind)}</span>
                          </div>
                          <p class="blocker-remediation">${escapeHtml(b.remediation)}</p>
                        </li>`,
                      )
                      .join('')}
                  </ul>
                `
                : ''
          }

          <div class="removal-actions">
            <button type="button" class="btn" id="btn-cancel-remove" ${isPending ? 'disabled' : ''}>Cancel</button>
            <button type="button" class="btn btn-danger-solid" id="btn-confirm-remove" data-testid="btn-confirm-remove" ${!pv || !pv.permitted || isPending ? 'disabled' : ''}>
              ${isPending ? 'Removing…' : `Remove ${escapeHtml(agent.displayName)} from registry`}
            </button>
          </div>
        </section>
      `;
    }

    const capsHtml = agent.capabilities
      ? `<div class="cap-list">${agent.capabilities
          .map(
            (c) => `<span class="cap-tag ${c.available ? '' : 'unavailable'} mono">${escapeHtml(c.name)}${c.available ? '' : ' · unavailable'}</span>`,
          )
          .join('')}</div>`
      : `<p class="fact-unavailable" style="margin:0;font-size:12.5px">Unavailable — Agent is offline; live protocol manifest is not cached as active capability.</p>`;

    scroll.innerHTML = `
      <div class="detail-hero">
        <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
          <span class="status-pill ${agent.status === 'unknown' ? 'unknown' : isStale ? 'stale' : ''}" data-testid="agent-detail-status">
            <span class="agent-status-mark" data-status="${escapeHtml(agent.status)}" aria-hidden="true"></span>
            ${escapeHtml(statusLabel(agent.status))}
          </span>
          <span class="mono" style="color:var(--nession-muted-foreground)">rev ${agent.revision} · gen ${agent.connectivityGeneration}</span>
        </div>
        <div class="detail-hero-actions">
          <button type="button" class="btn" id="btn-detail-view-sessions">View sessions (${sessions.length})</button>
          <button type="button" class="btn btn-danger" id="btn-detail-remove" ${disabledReason ? 'disabled' : ''} title="${escapeHtml(disabledReason || 'Preview registry removal')}">
            Remove agent
          </button>
        </div>
      </div>

      ${
        isStale
          ? `<div class="stale-notice" data-testid="stale-snapshot-notice">
              <strong>Last-known snapshot (stale):</strong> ${escapeHtml(agent.displayName)} is currently <strong>${escapeHtml(statusLabel(agent.status))}</strong>. Last heartbeat recorded ${escapeHtml(agent.lastHeartbeatLabel)}. Registry removal does not prove remote processes stopped.
            </div>`
          : ''
      }

      ${
        disabledReason
          ? `<p style="margin:0;font-size:12px;color:var(--nession-muted-foreground)">${escapeHtml(disabledReason)}</p>`
          : ''
      }

      ${removalHtml}

      <div class="detail-grid">
        <section class="fact-group">
          <h3>Identity &amp; Connectivity</h3>
          <dl class="fact-list">
            <div class="fact-row"><dt>Agent ID</dt><dd class="mono">${escapeHtml(agent.agentId)}</dd></div>
            <div class="fact-row"><dt>Hostname</dt><dd>${escapeHtml(agent.hostname)}</dd></div>
            <div class="fact-row"><dt>Connectivity</dt><dd>${escapeHtml(statusLabel(agent.status))}</dd></div>
            <div class="fact-row"><dt>Last heartbeat</dt><dd class="mono">${escapeHtml(agent.lastHeartbeatIso)}</dd></div>
            <div class="fact-row"><dt>Endpoint</dt><dd class="mono">${escapeHtml(agent.endpoint)}</dd></div>
          </dl>
        </section>

        <section class="fact-group">
          <h3>Platform &amp; Runtime</h3>
          <dl class="fact-list">
            <div class="fact-row"><dt>Platform</dt><dd>${escapeHtml(agent.platform)}</dd></div>
            <div class="fact-row"><dt>Nession version</dt><dd class="mono">${escapeHtml(agent.nessionVersion)}</dd></div>
            <div class="fact-row"><dt>tmux version</dt><dd class="mono">${escapeHtml(agent.tmuxVersion)}</dd></div>
            <div class="fact-row"><dt>Sessions summary</dt><dd>${activeSessions} active · ${unconfirmedSessions} unconfirmed · ${agent.historicalRecords} historical</dd></div>
          </dl>
        </section>

        <section class="fact-group">
          <h3>Observed Resource Metrics</h3>
          <dl class="fact-list">
            <div class="fact-row"><dt>CPU / Memory / Load</dt><dd class="fact-unavailable" data-testid="metrics-status">Unavailable</dd></div>
            <div class="fact-row"><dt>Observed at</dt><dd class="fact-unavailable">Unavailable</dd></div>
            <div class="fact-row"><dt>Source note</dt><dd class="fact-unavailable">${escapeHtml(agent.resourceMetricsReason)}</dd></div>
          </dl>
        </section>

        <section class="fact-group">
          <h3>Supported Capabilities</h3>
          ${capsHtml}
        </section>
      </div>
    `;
  }

  function renderMenu() {
    const menu = document.getElementById('agent-menu');
    if (!state.openMenuAgentId) {
      menu.hidden = true;
      menu.innerHTML = '';
      return;
    }

    const agent = findAgent(state.openMenuAgentId);
    if (!agent) {
      state.openMenuAgentId = null;
      menu.hidden = true;
      return;
    }

    const disabledReason = removeDisabledReason(agent);
    menu.hidden = false;
    menu.innerHTML = `
      <button type="button" class="agent-menu-item" role="menuitem" data-menu-action="details" data-agent-id="${escapeHtml(agent.agentId)}">
        <svg class="glyph" style="margin-top:2px" aria-hidden="true"><use href="#i-info"/></svg>
        <span>Details</span>
      </button>
      <button type="button" class="agent-menu-item" role="menuitem" data-menu-action="sessions" data-agent-id="${escapeHtml(agent.agentId)}">
        <svg class="glyph" style="margin-top:2px" aria-hidden="true"><use href="#i-list"/></svg>
        <span>View sessions</span>
      </button>
      <div class="agent-menu-sep" role="separator"></div>
      <button type="button" class="agent-menu-item danger" role="menuitem" data-menu-action="remove" data-agent-id="${escapeHtml(agent.agentId)}" ${disabledReason ? 'disabled' : ''}>
        <svg class="glyph" style="margin-top:2px" aria-hidden="true"><use href="#i-trash"/></svg>
        <span>
          <span>Remove agent</span>
          ${disabledReason ? `<span class="agent-menu-hint">${escapeHtml(disabledReason)}</span>` : ''}
        </span>
      </button>
    `;

    positionMenu(agent.agentId);
  }

  function positionMenu(agentId) {
    const root = document.getElementById('product-root');
    const menu = document.getElementById('agent-menu');
    const trigger = root.querySelector(`[data-agent-menu-trigger="${CSS.escape(agentId)}"]`);
    if (!trigger || menu.hidden) return;

    const rootRect = root.getBoundingClientRect();
    const trigRect = trigger.getBoundingClientRect();
    const menuWidth = menu.offsetWidth || 224;
    const menuHeight = menu.offsetHeight || 156;
    const pad = 8;

    let left = trigRect.right - rootRect.left - menuWidth;
    if (state.experience === 'web' && trigRect.right - rootRect.left + menuWidth + pad <= rootRect.width) {
      left = trigRect.right - rootRect.left + 4;
    }
    left = Math.max(pad, Math.min(left, rootRect.width - menuWidth - pad));

    let top = trigRect.bottom - rootRect.top + 4;
    if (top + menuHeight + pad > rootRect.height) {
      top = Math.max(pad, trigRect.top - rootRect.top - menuHeight - 4);
    }

    menu.style.left = `${Math.round(left)}px`;
    menu.style.top = `${Math.round(top)}px`;
  }

  function renderInspector() {
    const countEl = document.getElementById('inspector-count');
    const outEl = document.getElementById('inspector-output');
    if (!countEl || !outEl) return;

    const total = state.protocolLog.length + state.auditLog.length;
    countEl.textContent = String(total);

    const sections = [];
    sections.push('=== PROTOCOL CALLS ===');
    if (state.protocolLog.length === 0) {
      sections.push('(none yet)');
    } else {
      for (const item of state.protocolLog) {
        sections.push(`[${item.at}] ${item.unit} -> ${item.summary}`);
      }
    }

    sections.push('\n=== TOMBSTONES (DURABLE) ===');
    const tombs = Object.values(state.tombstones);
    if (tombs.length === 0) {
      sections.push('(none)');
    } else {
      for (const t of tombs) {
        sections.push(`${t.agentId} (${t.displayName}) · removed_rev=${t.removedRevision} · min_gen=${t.minConnectivityGeneration} · history_preserved=${t.historicalRecordsPreserved}`);
      }
    }

    sections.push('\n=== AUDIT LOG (ZERO SECRETS) ===');
    if (state.auditLog.length === 0) {
      sections.push('(none)');
    } else {
      for (const a of state.auditLog) {
        sections.push(`[${a.at}] actor=${a.actor} agent=${a.agentId} outcome=${a.outcome} (${a.detail})`);
      }
    }

    outEl.textContent = sections.join('\n');
  }

  function syncExternalButtons() {
    const errBtn = document.getElementById('sim-error');
    const aclBtn = document.getElementById('sim-scoped-acl');
    if (errBtn) errBtn.setAttribute('aria-pressed', String(state.failNextRemove));
    if (aclBtn) aclBtn.setAttribute('aria-pressed', String(state.scopedAclRedacted));
  }

  /* ---------- Actions ---------- */

  function closeMenu(restoreFocus) {
    if (!state.openMenuAgentId) return;
    state.openMenuAgentId = null;
    renderMenu();
    if (restoreFocus && lastMenuTriggerEl && lastMenuTriggerEl.isConnected) {
      lastMenuTriggerEl.focus();
    }
  }

  function openAgentDetail(agentId, startRemoval) {
    state.openMenuAgentId = null;
    state.detailAgentId = agentId;
    if (state.experience === 'app') {
      state.appLayer = 'agent-detail';
    }
    mockServerAgentGet(agentId);

    if (startRemoval) {
      const preview = mockServerAgentRemovePreview(agentId);
      state.removalFlow = {
        agentId,
        preview: preview.ok ? preview : null,
        phase: 'preview',
        error: preview.ok ? null : preview.message,
        idempotencyKey: `rm-${agentId}-rev${preview.registryRevision || 0}-${Date.now()}`,
        committedResult: null,
      };
    } else if (!state.removalFlow || state.removalFlow.agentId !== agentId) {
      state.removalFlow = null;
    }
    render();
  }

  function closeAgentDetail() {
    state.detailAgentId = null;
    state.removalFlow = null;
    if (state.experience === 'app') {
      state.appLayer = 'sessions';
    }
    render();
  }

  function refreshRemovalPreview(agentId, errorMsg) {
    const preview = mockServerAgentRemovePreview(agentId);
    state.removalFlow = {
      agentId,
      preview: preview.ok ? preview : null,
      phase: errorMsg ? 'error' : 'preview',
      error: errorMsg || (preview.ok ? null : preview.message),
      idempotencyKey: `rm-${agentId}-rev${preview.registryRevision || 0}-${Date.now()}`,
      committedResult: null,
    };
    render();
  }

  function submitRemoval() {
    const flow = state.removalFlow;
    if (!flow || !flow.preview || !flow.preview.permitted || flow.phase === 'pending') return;

    flow.phase = 'pending';
    flow.error = null;
    render();

    // Short deterministic delay so the pending duplicate-submit lock is genuinely observable
    window.setTimeout(() => {
      if (!state.removalFlow || state.removalFlow.idempotencyKey !== flow.idempotencyKey) return;
      const res = mockServerAgentRemove({
        agentId: flow.agentId,
        expectedRevision: flow.preview.registryRevision,
        expectedConnectivityGeneration: flow.preview.connectivityGeneration,
        idempotencyKey: flow.idempotencyKey,
      });
      if (res.ok) {
        state.removalFlow = {
          ...flow,
          phase: 'committed',
          committedResult: res,
          error: null,
        };
        render();
      } else {
        refreshRemovalPreview(flow.agentId, res.message);
      }
    }, 180);
  }

  /* ---------- Event Wiring ---------- */

  function bindEvents() {
    const root = document.getElementById('product-root');
    const scrollEl = document.getElementById('sidebar-scroll');

    // Dismiss anchored non-modal menu on sidebar scroll
    scrollEl.addEventListener('scroll', () => {
      if (state.openMenuAgentId) closeMenu(false);
    });

    // Global outside click & Escape dismissal for non-modal menu
    document.addEventListener('click', (e) => {
      if (!state.openMenuAgentId) return;
      const menu = document.getElementById('agent-menu');
      if (menu.contains(e.target)) return;
      if (e.target.closest('[data-agent-menu-trigger]')) return;
      closeMenu(false);
    });

    document.addEventListener('keydown', (e) => {
      if (!state.openMenuAgentId) return;
      const menu = document.getElementById('agent-menu');
      if (e.key === 'Escape') {
        e.preventDefault();
        closeMenu(true);
        return;
      }
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        const items = [...menu.querySelectorAll('[role="menuitem"]:not(:disabled)')];
        if (!items.length) return;
        e.preventDefault();
        const idx = items.indexOf(document.activeElement);
        const next = e.key === 'ArrowDown'
          ? items[(idx + 1) % items.length]
          : items[(idx - 1 + items.length) % items.length];
        next.focus();
      }
    });

    // Delegated product click handling
    root.addEventListener('click', (e) => {
      const target = e.target;

      // Sidebar collapse/expand (Web)
      if (target.closest('#btn-sidebar-collapse')) {
        state.sidebarCollapsed = true;
        closeMenu(false);
        render();
        return;
      }
      if (target.closest('#btn-rail-expand')) {
        state.sidebarCollapsed = false;
        render();
        return;
      }
      if (target.closest('#btn-rail-search')) {
        state.sidebarCollapsed = false;
        state.searchOpen = true;
        render();
        document.getElementById('search-input').focus();
        return;
      }

      // Search toggle
      if (target.closest('#btn-search-toggle') || target.closest('#btn-app-search')) {
        state.searchOpen = !state.searchOpen;
        if (!state.searchOpen) state.searchQuery = '';
        render();
        if (state.searchOpen) document.getElementById('search-input').focus();
        return;
      }

      // App layer switch Sessions <-> Terminal
      if (target.closest('#btn-app-terminal')) {
        state.appLayer = 'terminal';
        closeMenu(false);
        render();
        return;
      }
      if (target.closest('#btn-terminal-to-sessions')) {
        state.appLayer = 'sessions';
        render();
        return;
      }

      // Collapsible sections
      if (target.closest('#projects-toggle')) {
        state.projectsOpen = !state.projectsOpen;
        render();
        return;
      }
      if (target.closest('#agents-toggle')) {
        state.agentsOpen = !state.agentsOpen;
        closeMenu(false);
        render();
        return;
      }

      // Needs attention row -> select session
      const attBtn = target.closest('[data-attention-session]');
      if (attBtn) {
        state.selectedSessionId = attBtn.getAttribute('data-attention-session');
        state.detailAgentId = null;
        if (state.experience === 'app') state.appLayer = 'terminal';
        render();
        return;
      }

      // Clear agent filter chip
      if (target.closest('#btn-clear-agent-filter')) {
        state.agentFilterId = null;
        render();
        return;
      }

      // Ordinary Session row
      const sessBtn = target.closest('[data-session-id]');
      if (sessBtn) {
        state.selectedSessionId = sessBtn.getAttribute('data-session-id');
        state.detailAgentId = null;
        if (state.experience === 'app') state.appLayer = 'terminal';
        render();
        return;
      }

      // Agent row main click -> toggle Agent filter without hiding Needs attention
      const agentFilterBtn = target.closest('[data-agent-filter]');
      if (agentFilterBtn) {
        const aid = agentFilterBtn.getAttribute('data-agent-filter');
        state.agentFilterId = state.agentFilterId === aid ? null : aid;
        closeMenu(false);
        render();
        return;
      }

      // Agent row ellipsis menu trigger
      const menuTrigger = target.closest('[data-agent-menu-trigger]');
      if (menuTrigger) {
        const aid = menuTrigger.getAttribute('data-agent-menu-trigger');
        lastMenuTriggerEl = menuTrigger;
        state.openMenuAgentId = state.openMenuAgentId === aid ? null : aid;
        renderMenu();
        if (state.openMenuAgentId) {
          const first = document.querySelector('#agent-menu [role="menuitem"]:not(:disabled)');
          if (first) first.focus();
        }
        return;
      }

      // Menu item actions
      const menuItem = target.closest('[data-menu-action]');
      if (menuItem && !menuItem.disabled) {
        const action = menuItem.getAttribute('data-menu-action');
        const aid = menuItem.getAttribute('data-agent-id');
        if (action === 'details') {
          openAgentDetail(aid, false);
        } else if (action === 'sessions') {
          state.agentFilterId = aid;
          closeMenu(true);
          render();
        } else if (action === 'remove') {
          openAgentDetail(aid, true);
        }
        return;
      }

      // Detail Back button
      if (target.closest('#btn-detail-back')) {
        closeAgentDetail();
        return;
      }

      // Detail quick actions
      if (target.closest('#btn-detail-view-sessions') && state.detailAgentId) {
        state.agentFilterId = state.detailAgentId;
        closeAgentDetail();
        return;
      }
      if (target.closest('#btn-detail-remove') && state.detailAgentId) {
        openAgentDetail(state.detailAgentId, true);
        return;
      }
      if (target.closest('#btn-refresh-preview') && state.removalFlow) {
        refreshRemovalPreview(state.removalFlow.agentId, null);
        return;
      }
      if (target.closest('#btn-cancel-remove')) {
        state.removalFlow = null;
        render();
        return;
      }
      if (target.closest('#btn-confirm-remove')) {
        submitRemoval();
      }
    });

    // Search input
    document.getElementById('search-input').addEventListener('input', (e) => {
      state.searchQuery = e.target.value;
      renderSessions();
    });

    // External simulation controls (strictly outside product viewport)
    document.getElementById('sim-reconnect').addEventListener('click', () => {
      const target = findAgent('agent-retired-04');
      if (target) {
        target.status = 'online';
        target.connectivityGeneration += 1;
        target.revision += 1;
        target.lastHeartbeatLabel = 'just now';
        target.lastHeartbeatIso = new Date().toISOString();
        target.capabilities = [
          { name: 'agent.attach v1', available: true },
          { name: 'agent.session.* v1', available: true },
        ];
        logProtocol('server.agent.register', `RECONNECTED · agent-retired-04 gen=${target.connectivityGeneration} rev=${target.revision}`);
        render();
      } else if (state.tombstones['agent-retired-04']) {
        const t = state.tombstones['agent-retired-04'];
        logProtocol(
          'server.agent.register',
          `REJECTED (agent_removed_requires_reenrollment) · agent-retired-04 tombstoned at rev=${t.removedRevision} (no resurrection)`,
        );
        recordAudit('agent-retired-04', 'agent-retired-04', 'register_rejected_tombstone', `fenced_min_gen=${t.minConnectivityGeneration}`);
      }
    });

    document.getElementById('sim-blocker').addEventListener('click', () => {
      const target = findAgent('agent-retired-04');
      if (!target) {
        logProtocol('server.timer.create', 'REJECTED · agent-retired-04 is tombstoned');
        return;
      }
      if (!state.timers.some((t) => t.agentId === 'agent-retired-04')) {
        state.timers.push({
          id: 'timer-concurrent-backup',
          name: 'concurrent-backup',
          schedule: '*/30 * * * * (UTC)',
          agentId: 'agent-retired-04',
        });
        target.revision += 1;
        logProtocol('server.timer.create', `ATTACHED BLOCKER · timer-concurrent-backup -> agent-retired-04 (rev=${target.revision})`);
        render();
      }
    });

    document.getElementById('sim-error').addEventListener('click', () => {
      state.failNextRemove = !state.failNextRemove;
      syncExternalButtons();
    });

    document.getElementById('sim-idempotent').addEventListener('click', () => {
      if (!state.lastCommittedRequest) {
        logProtocol('server.agent.remove', 'No committed removal yet — remove retired-box first to test idempotent replay.');
        return;
      }
      const res = mockServerAgentRemove(state.lastCommittedRequest);
      if (res.ok && state.detailAgentId === res.agentId) {
        state.removalFlow = {
          agentId: res.agentId,
          preview: null,
          phase: 'committed',
          error: null,
          idempotencyKey: res.idempotencyKey,
          committedResult: res,
        };
        render();
      }
    });

    document.getElementById('sim-stale-event').addEventListener('click', () => {
      const tombIds = Object.keys(state.tombstones);
      if (!tombIds.length) {
        logProtocol('server.agent.session-update', 'No tombstoned agent yet — remove retired-box first to verify tombstone fencing.');
        return;
      }
      const aid = tombIds[0];
      const t = state.tombstones[aid];
      logProtocol(
        'server.agent.session-update',
        `FENCED & DROPPED · stale event for ${aid} (gen=${t.minConnectivityGeneration - 1} < min_gen=${t.minConnectivityGeneration}); tombstone intact`,
      );
      recordAudit('stale-connection', aid, 'event_fenced', `gen=${t.minConnectivityGeneration - 1}`);
    });

    document.getElementById('sim-scoped-acl').addEventListener('click', () => {
      state.scopedAclRedacted = !state.scopedAclRedacted;
      if (state.removalFlow && state.removalFlow.agentId) {
        refreshRemovalPreview(state.removalFlow.agentId, null);
      } else {
        render();
      }
    });

    // Responsive handoff from shared #2758 frame
    document.addEventListener('np:resize', (e) => {
      const width = Number(e.detail && e.detail.width);
      const device = document.querySelector('[data-np-device]');
      closeMenu(false);
      if (width < 600) {
        state.experience = 'app';
        state.appLayer = state.detailAgentId ? 'agent-detail' : 'sessions';
        if (device) device.style.setProperty('--np-device-height', width <= 375 ? '812px' : '844px');
      } else {
        state.experience = 'web';
        if (device) device.style.setProperty('--np-device-height', '760px');
      }
      render();
    });
  }

  function init() {
    const device = document.querySelector('[data-np-device]');
    if (device) {
      const w = parseInt(getComputedStyle(device).getPropertyValue('--np-device-width'), 10) || 1180;
      state.experience = w < 600 ? 'app' : 'web';
    }
    bindEvents();
    render();
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init, { once: true });
  } else {
    init();
  }
})();
