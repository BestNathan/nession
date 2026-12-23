/* App Sessions Spatial Layer Prototype (#5670)
   Pure navigation/state model + DOM controller (browser & Node smoke-test compatible). */
(() => {
  'use strict';

  const VIEW_OPTIONS = [
    { value: 'flat', label: 'List', icon: '#i-list' },
    { value: 'project', label: 'By Project', icon: '#i-folder' },
    { value: 'agent', label: 'By Agent', icon: '#i-server' },
  ];

  const SORT_OPTIONS = [
    { value: 'recent', label: 'Last active ↓', field: 'activity', direction: 'desc' },
    { value: 'oldest', label: 'Last active ↑', field: 'activity', direction: 'asc' },
    { value: 'name', label: 'Name A–Z', field: 'name', direction: 'asc' },
    { value: 'reverse', label: 'Name Z–A', field: 'name', direction: 'desc' },
  ];

  const AGENT_STATUS_LABELS = {
    online: 'Online',
    offline: 'Offline',
    unknown: 'Unknown',
    degraded: 'Degraded',
  };

  const VIEWPORT_HEIGHTS = {
    375: 812,
    390: 844,
    430: 932,
    844: 390,
  };

  function createInitialFixtures(nowMs = Date.UTC(2026, 11, 23, 10, 0, 0)) {
    const min = 60 * 1000;
    const day = 24 * 60 * min;
    const projects = [
      { project_id: 'proj-nession', name: 'Nession', source: 'git@github.com:BestNathan/nession.git', path: '~/workspace/nession' },
      { project_id: 'proj-infra', name: 'Edge Runtime', source: 'git@github.com:BestNathan/edge-runtime.git', path: '/srv/edge-runtime' },
      { project_id: 'proj-notes', name: 'Scratchpad', source: '', path: '~/notes' },
    ];
    const agents = [
      { agent_id: 'devbox-01', hostname: 'devbox-01.internal', display_name: 'devbox-01', status: 'online' },
      { agent_id: 'macbook-pro', hostname: 'nathan-mbp.local', display_name: 'macbook', status: 'online' },
      { agent_id: 'runner-eu-1', hostname: 'eu-west-runner-1', display_name: 'build-runner', status: 'online' },
      { agent_id: 'runner-us-2', hostname: 'us-east-runner-2', display_name: 'build-runner', status: 'online' },
      { agent_id: 'sg-prod', hostname: 'sg-prod-gateway', display_name: 'sg-prod', status: 'offline' },
    ];
    const staleAgentIds = ['runner-us-2'];
    const sessions = [
      {
        session_id: 'devbox-01:fix-terminal-reconnect',
        instance_id: 'inst-101',
        session_name: 'fix-terminal-reconnect',
        title: 'Stabilize mobile App Sessions spatial layer and landscape filter sheet ergonomics',
        description: 'Verify AppSessionsSurface views, filter bottom sheet and 44px touch targets.',
        tags: ['app', 'navigation'],
        agent_id: 'devbox-01',
        project_id: 'proj-nession',
        foreground_command: 'claude',
        activity: { state: 'working', attention: null },
        last_activity: new Date(nowMs - 4 * min).toISOString(),
        parent: null,
      },
      {
        session_id: 'macbook-pro:design-tokens-audit',
        instance_id: 'inst-102',
        session_name: 'design-tokens-audit',
        title: 'Design tokens & 16px input floor',
        description: 'Compare App typography ramp against generated web.css.',
        tags: ['design'],
        agent_id: 'macbook-pro',
        project_id: 'proj-nession',
        foreground_command: 'codex',
        activity: { state: 'working', attention: 'input_required' },
        last_activity: new Date(nowMs - 22 * min).toISOString(),
        parent: { session_id: 'devbox-01:fix-terminal-reconnect', instance_id: 'inst-101' },
      },
      {
        session_id: 'runner-eu-1:ci-browser-matrix',
        instance_id: 'inst-103',
        session_name: 'ci-browser-matrix',
        title: '',
        description: 'Playwright App viewport suite.',
        tags: ['ci'],
        agent_id: 'runner-eu-1',
        project_id: 'proj-nession',
        foreground_command: 'cargo',
        activity: { state: 'working', attention: null },
        last_activity: new Date(nowMs - 55 * min).toISOString(),
        parent: { session_id: 'devbox-01:fix-terminal-reconnect', instance_id: 'inst-101' },
      },
      {
        session_id: 'runner-us-2:erofs-cache-bench',
        instance_id: 'inst-104',
        session_name: 'erofs-cache-bench',
        title: 'EROFS image cache benchmark',
        description: 'Runs on stale US runner.',
        tags: ['perf'],
        agent_id: 'runner-us-2',
        project_id: 'proj-infra',
        foreground_command: 'hyperfine',
        activity: { state: 'working', attention: null },
        last_activity: new Date(nowMs - 2 * day).toISOString(),
        parent: null,
      },
      {
        session_id: 'sg-prod:gateway-tail',
        instance_id: 'inst-105',
        session_name: 'gateway-tail',
        title: 'Production gateway logs',
        description: 'Tail nginx/probe logs on sg-prod.',
        tags: ['ops'],
        agent_id: 'sg-prod',
        project_id: 'proj-infra',
        foreground_command: 'journalctl',
        activity: { state: 'idle', attention: null },
        last_activity: new Date(nowMs - 4 * day).toISOString(),
        parent: null,
      },
      {
        session_id: 'macbook-pro:quick-shell',
        instance_id: 'inst-106',
        session_name: 'quick-shell',
        title: '',
        description: 'Unbound local scratch zsh.',
        tags: [],
        agent_id: 'macbook-pro',
        project_id: null,
        foreground_command: 'zsh',
        activity: { state: 'idle', attention: null },
        last_activity: new Date(nowMs - 5 * day).toISOString(),
        parent: { session_id: 'devbox-01:fix-terminal-reconnect', instance_id: 'inst-OLD-99' },
      },
      {
        session_id: 'devbox-01:legacy-migration',
        instance_id: 'inst-107',
        session_name: 'legacy-migration',
        title: 'Archived migration check',
        description: 'References a deleted project ID to verify Project unavailable.',
        tags: [],
        agent_id: 'devbox-01',
        project_id: 'proj-deleted-404',
        foreground_command: 'nvim',
        activity: { state: 'idle', attention: null },
        last_activity: new Date(nowMs - 14 * day).toISOString(),
        parent: null,
      },
    ];
    return { nowMs, projects, agents, staleAgentIds, sessions };
  }

  function displayTitleOf(session) {
    return (session.title && session.title.trim()) ? session.title.trim() : session.session_name;
  }

  function agentDisplayName(agent) {
    return (agent.display_name && agent.display_name.trim()) ? agent.display_name.trim() : agent.hostname;
  }

  function formatRelativeTime(iso, nowMs) {
    const diffSec = Math.max(0, Math.floor((nowMs - Date.parse(iso)) / 1000));
    if (diffSec < 60) return 'just now';
    const diffMin = Math.floor(diffSec / 60);
    if (diffMin < 60) return `${diffMin}m ago`;
    const diffHr = Math.floor(diffMin / 60);
    if (diffHr < 24) return `${diffHr}h ago`;
    const diffDay = Math.floor(diffHr / 24);
    return `${diffDay}d ago`;
  }

  function bucketSessions(rows, nowMs) {
    const startOfToday = new Date(nowMs);
    startOfToday.setUTCHours(0, 0, 0, 0);
    const todayMs = startOfToday.getTime();
    const sevenDaysMs = todayMs - 7 * 24 * 60 * 60 * 1000;

    const buckets = [
      { key: 'today', label: 'Today', sessions: [] },
      { key: 'previous-7-days', label: 'Previous 7 days', sessions: [] },
      { key: 'older', label: 'Older', sessions: [] },
    ];
    for (const s of rows) {
      const t = Date.parse(s.last_activity);
      if (t >= todayMs) buckets[0].sessions.push(s);
      else if (t >= sevenDaysMs) buckets[1].sessions.push(s);
      else buckets[2].sessions.push(s);
    }
    return buckets.filter((b) => b.sessions.length > 0);
  }

  function sortSessions(rows, sortKey) {
    const opt = SORT_OPTIONS.find((o) => o.value === sortKey) || SORT_OPTIONS[0];
    const dir = opt.direction === 'asc' ? 1 : -1;
    return [...rows].sort((a, b) => {
      if (opt.field === 'name') {
        const cmp = displayTitleOf(a).localeCompare(displayTitleOf(b));
        return cmp !== 0 ? cmp * dir : a.session_id.localeCompare(b.session_id);
      }
      const diff = Date.parse(a.last_activity) - Date.parse(b.last_activity);
      return diff !== 0 ? diff * dir : a.session_id.localeCompare(b.session_id);
    });
  }

  function buildSessionRelations(sessions, expandedIds, forceExpandAll) {
    const byId = new Map(sessions.map((s) => [s.session_id, s]));
    const expandedSet = new Set(expandedIds);
    const childrenByParent = new Map();
    const meta = new Map();

    for (const s of sessions) {
      if (!s.parent) {
        meta.set(s.session_id, { parentSession: null, parentState: 'none' });
        continue;
      }
      const candidate = byId.get(s.parent.session_id);
      if (!candidate) {
        meta.set(s.session_id, { parentSession: null, parentState: 'missing' });
      } else if (candidate.instance_id !== s.parent.instance_id) {
        meta.set(s.session_id, { parentSession: null, parentState: 'replaced' });
      } else {
        meta.set(s.session_id, { parentSession: candidate, parentState: 'ok' });
      }
    }

    // Break any malformed cycle safely
    for (const s of sessions) {
      const seen = new Set([s.session_id]);
      let cur = meta.get(s.session_id)?.parentSession;
      while (cur) {
        if (seen.has(cur.session_id)) {
          meta.set(s.session_id, { parentSession: null, parentState: 'cycle' });
          break;
        }
        seen.add(cur.session_id);
        cur = meta.get(cur.session_id)?.parentSession;
      }
    }

    const roots = [];
    for (const s of sessions) {
      const info = meta.get(s.session_id);
      if (info && info.parentState === 'ok' && info.parentSession) {
        const pid = info.parentSession.session_id;
        if (!childrenByParent.has(pid)) childrenByParent.set(pid, []);
        childrenByParent.get(pid).push(s);
      } else {
        roots.push(s);
      }
    }

    const rows = [];
    const bySessionId = new Map();
    function visit(s, depth) {
      const kids = childrenByParent.get(s.session_id) || [];
      const info = meta.get(s.session_id) || { parentSession: null, parentState: 'none' };
      const isExpanded = forceExpandAll || expandedSet.has(s.session_id);
      const entry = {
        session: s,
        parentSession: info.parentSession,
        parentState: info.parentState,
        depth: Math.min(depth, 4),
        hasChildren: kids.length > 0,
        expanded: isExpanded,
      };
      bySessionId.set(s.session_id, entry);
      rows.push(entry);
      if (kids.length > 0 && isExpanded) {
        for (const child of kids) visit(child, depth + 1);
      }
    }
    for (const r of roots) visit(r, 0);
    // Ensure hidden descendants also have relation metadata for lookup
    for (const s of sessions) {
      if (!bySessionId.has(s.session_id)) {
        const info = meta.get(s.session_id) || { parentSession: null, parentState: 'none' };
        bySessionId.set(s.session_id, {
          session: s,
          parentSession: info.parentSession,
          parentState: info.parentState,
          depth: 1,
          hasChildren: (childrenByParent.get(s.session_id) || []).length > 0,
          expanded: false,
        });
      }
    }
    return { rows, bySessionId };
  }

  function computeNavigation({ sessions, agents, projects, staleAgentIds, query, filters, sort, view, nowMs }) {
    const projectById = new Map(projects.map((p) => [p.project_id, p]));
    const agentById = new Map(agents.map((a) => [a.agent_id, a]));
    const staleSet = new Set(staleAgentIds || []);
    const nameCounts = new Map();
    for (const a of agents) {
      const n = agentDisplayName(a);
      nameCounts.set(n, (nameCounts.get(n) || 0) + 1);
    }

    const noProject = { value: 'unbound', label: 'No project' };
    const unavailableProject = { value: 'unavailable', label: 'Project unavailable' };

    function projectOption(session) {
      if (!session.project_id) return noProject;
      const p = projectById.get(session.project_id);
      if (p) return { value: `project:${p.project_id}`, label: p.name };
      return unavailableProject;
    }

    function agentOption(agentId) {
      const a = agentById.get(agentId);
      if (!a) return { value: agentId, label: agentId };
      const n = agentDisplayName(a);
      return { value: agentId, label: (nameCounts.get(n) || 0) > 1 ? `${n} · ${agentId}` : n };
    }

    function agentStatus(agentId) {
      const a = agentById.get(agentId);
      if (!a) return 'unknown';
      if (a.status === 'offline') return 'offline';
      if (staleSet.has(agentId)) return 'unknown';
      return a.status || 'unknown';
    }

    const projectOptionsMap = new Map(
      projects.map((p) => [`project:${p.project_id}`, { value: `project:${p.project_id}`, label: p.name }]),
    );
    const agentOptionsMap = new Map(
      agents.map((a) => [a.agent_id, agentOption(a.agent_id)]),
    );
    for (const s of sessions) {
      const po = projectOption(s);
      projectOptionsMap.set(po.value, po);
      agentOptionsMap.set(s.agent_id, agentOption(s.agent_id));
    }

    const terms = String(query || '').trim().toLowerCase().split(/\s+/).filter(Boolean);
    const filtered = sessions.filter((s) => {
      const po = projectOption(s);
      const a = agentById.get(s.agent_id);
      const haystack = [
        displayTitleOf(s),
        s.session_name,
        po.label,
        a ? a.hostname : '',
        a ? a.display_name : '',
        s.agent_id,
      ].join(' ').toLowerCase();
      return (!filters.project || filters.project === po.value)
        && (!filters.agent || filters.agent === s.agent_id)
        && (!filters.status || filters.status === agentStatus(s.agent_id))
        && terms.every((t) => haystack.includes(t));
    });

    const results = sortSessions(filtered, sort);
    const hasFilters = Boolean(filters.project || filters.agent || filters.status);
    const filtering = terms.length > 0 || hasFilters;
    const historyBuckets = bucketSessions(results, nowMs);

    let groups = [];
    if (view === 'project' || view === 'agent') {
      const primary = new Map();
      const trailing = new Map();
      for (const s of results) {
        const g = view === 'project' ? projectOption(s) : agentOption(s.agent_id);
        const dest = (view === 'project' && !g.value.startsWith('project:')) ? trailing : primary;
        if (dest.has(g.value)) {
          dest.get(g.value).sessions.push(s);
        } else {
          const stKey = view === 'agent' ? agentStatus(s.agent_id) : undefined;
          dest.set(g.value, {
            key: g.value,
            name: g.label,
            statusKey: stKey,
            statusLabel: stKey ? AGENT_STATUS_LABELS[stKey] : undefined,
            sessions: [s],
          });
        }
      }
      groups = [...primary.values(), ...trailing.values()];
    }

    return {
      results,
      filtering,
      hasFilters,
      historyBuckets,
      groups,
      projectOptions: [...projectOptionsMap.values()],
      agentOptions: [...agentOptionsMap.values()],
      agentOption,
      agentStatus,
      projectOption,
    };
  }

  function resistedTravel(travel, preferred, limit) {
    const forward = Math.max(0, travel);
    if (!Number.isFinite(preferred) || preferred <= 0 || forward <= preferred) return forward;
    const room = Math.max(0, limit - preferred);
    if (room === 0) return preferred;
    return preferred + room * (1 - Math.exp(-(forward - preferred) / room));
  }

  const exportedApi = {
    VIEW_OPTIONS,
    SORT_OPTIONS,
    AGENT_STATUS_LABELS,
    createInitialFixtures,
    displayTitleOf,
    agentDisplayName,
    formatRelativeTime,
    bucketSessions,
    sortSessions,
    buildSessionRelations,
    computeNavigation,
    resistedTravel,
  };

  globalThis.NessionAppSessions5670 = exportedApi;
  if (typeof module !== 'undefined' && module.exports) {
    module.exports = exportedApi;
  }

  if (typeof document === 'undefined') return;

  // Browser interactive runtime
  const STORAGE_PREFIX = 'nession:proto-5670:section:';
  function readSectionPref(key) {
    try {
      return window.localStorage.getItem(STORAGE_PREFIX + key) === 'true';
    } catch {
      return false;
    }
  }
  function writeSectionPref(key, open) {
    try {
      window.localStorage.setItem(STORAGE_PREFIX + key, open ? 'true' : 'false');
    } catch {
      // ignore sandboxed storage error
    }
  }

  const base = createInitialFixtures();
  const state = {
    nowMs: base.nowMs,
    projects: structuredClone(base.projects),
    agents: structuredClone(base.agents),
    staleAgentIds: [...base.staleAgentIds],
    sessions: structuredClone(base.sessions),
    preset: 'normal',
    connectionStatus: 'connected',
    layer: 'sessions',
    selectedId: base.sessions[0].session_id,
    selectedProjectId: null,
    view: 'flat',
    searchOpen: false,
    query: '',
    filters: { project: '', agent: '', status: '' },
    sort: 'recent',
    relationshipMode: false,
    expandedSessionIds: new Set(['devbox-01:fix-terminal-reconnect']),
    closedGroups: new Set(),
    sections: {
      projects: readSectionPref('projects'),
      agents: readSectionPref('agents'),
    },
    currentScrolledOut: false,
    refreshingSessions: false,
    refreshingProjects: false,
    refreshingAgents: false,
    lastRefreshNote: '',
    peekOpen: false,
    workspaceTool: 'git',
    terminalMountCount: 1,
    transcripts: new Map(),
    activePopup: null,
    filterSheetOpen: false,
    activeModal: null,
    viewportWidth: 390,
    viewportHeight: 844,
  };

  for (const s of state.sessions) {
    state.transcripts.set(s.session_id, [
      `Connected to ${s.session_id} (${s.foreground_command})`,
      `cwd: ${s.project_id === 'proj-nession' ? '~/workspace/nession' : s.project_id === 'proj-infra' ? '/srv/edge-runtime' : '~'}`,
      `$ git status --short`,
      ` M web/src/app/experiences/app/AppSessionsSurface.tsx`,
    ]);
  }

  // DOM references
  const appRoot = document.getElementById('app-root');
  const deviceEl = document.querySelector('[data-np-device]');
  const sizeLabelEl = document.querySelector('[data-np-current-size]');
  const layerTerminal = document.getElementById('layer-terminal');
  const layerSessions = document.getElementById('layer-sessions');
  const layerWorkspace = document.getElementById('layer-workspace');
  const sessionsSurface = document.getElementById('app-sessions-surface');
  const projectDetailEl = document.getElementById('app-project-detail');
  const sessionsCountEl = document.getElementById('sessions-count');
  const btnSearchToggle = document.getElementById('btn-search-toggle');
  const btnViewMenu = document.getElementById('btn-view-menu');
  const viewTriggerIcon = document.getElementById('view-trigger-icon');
  const btnFiltersSheet = document.getElementById('btn-filters-sheet');
  const filtersActiveDot = document.getElementById('filters-active-dot');
  const btnCreateSession = document.getElementById('btn-create-session');
  const searchRowEl = document.getElementById('sessions-search-row');
  const searchInputEl = document.getElementById('sessions-search-input');
  const chipsRowEl = document.getElementById('sessions-chips-row');
  const currentHintBtn = document.getElementById('current-session-hint');
  const currentHintTitle = document.getElementById('current-session-hint-title');
  const scrollportEl = document.getElementById('sessions-scrollport');
  const rowsWrapEl = document.getElementById('sessions-rows-wrap');
  const footerResourcesEl = document.getElementById('sessions-footer-resources');
  const problemStripEl = document.getElementById('sessions-problem-strip');
  const problemStripText = document.getElementById('problem-strip-text');
  const pullHostEl = document.getElementById('sessions-pull-host');
  const pullIndicatorEl = document.getElementById('pull-indicator');
  const pullLabelEl = document.getElementById('pull-label');
  const swipePreviewEl = document.getElementById('swipe-preview-pill');
  const popupLayerEl = document.getElementById('popup-layer');
  const sheetLayerEl = document.getElementById('sheet-layer');
  const modalLayerEl = document.getElementById('modal-layer');
  const debugInspectorEl = document.getElementById('debug-inspector');

  const terminalHeaderEl = document.getElementById('terminal-header');
  const terminalTitleEl = document.getElementById('terminal-session-title');
  const terminalStatusEl = document.getElementById('terminal-session-status');
  const btnOpenWorkspace = document.getElementById('btn-open-workspace');
  const terminalHomeEl = document.getElementById('terminal-home-container');
  const terminalWorkEl = document.getElementById('terminal-work-container');
  const terminalTranscriptEl = document.getElementById('terminal-transcript');
  const terminalInputEl = document.getElementById('terminal-input');
  const terminalPeekEl = document.getElementById('terminal-peek');
  const btnCapsulePlus = document.getElementById('btn-capsule-plus');
  const workspaceTitleEl = document.getElementById('workspace-cap-title');
  const workspaceSubEl = document.getElementById('workspace-cap-sub');
  const workspaceBodyEl = document.getElementById('workspace-body');

  if (!appRoot) return;

  function escapeHtml(value) {
    return String(value ?? '')
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;');
  }

  function isGroupClosed(view, key, filtering) {
    return !filtering && state.closedGroups.has(`${view}:${key}`);
  }

  function toggleGroup(view, key) {
    const k = `${view}:${key}`;
    if (state.closedGroups.has(k)) state.closedGroups.delete(k);
    else state.closedGroups.add(k);
    render();
  }

  function getSelectedSession() {
    return state.sessions.find((s) => s.session_id === state.selectedId) || null;
  }

  function checkCurrentScrolledOut() {
    if (state.layer !== 'sessions' || state.selectedProjectId) return false;
    const row = rowsWrapEl.querySelector('[data-selected="true"]');
    if (!row) return false;
    const vpRect = scrollportEl.getBoundingClientRect();
    const rowRect = row.getBoundingClientRect();
    if (vpRect.height <= 0) return false;
    return rowRect.bottom < vpRect.top + 4 || rowRect.top > vpRect.bottom - 4;
  }

  function closePopups() {
    if (!state.activePopup) return;
    state.activePopup = null;
    popupLayerEl.hidden = true;
    popupLayerEl.innerHTML = '';
    btnViewMenu.setAttribute('aria-expanded', 'false');
  }

  function closeFilterSheet(restoreFocus = true) {
    if (!state.filterSheetOpen) return;
    state.filterSheetOpen = false;
    sheetLayerEl.hidden = true;
    sheetLayerEl.innerHTML = '';
    btnFiltersSheet.setAttribute('aria-expanded', 'false');
    if (restoreFocus) btnFiltersSheet.focus();
  }

  function closeModal(restoreEl = null) {
    state.activeModal = null;
    modalLayerEl.hidden = true;
    modalLayerEl.innerHTML = '';
    if (restoreEl && typeof restoreEl.focus === 'function') restoreEl.focus();
  }

  function triggerRefresh(scope = 'sessions') {
    if (scope === 'sessions') {
      state.refreshingSessions = true;
      render();
      setTimeout(() => {
        state.refreshingSessions = false;
        state.nowMs += 30 * 1000;
        state.lastRefreshNote = `Refreshed at ${new Date().toLocaleTimeString()}`;
        render();
        if (state.filterSheetOpen) renderFilterSheet();
      }, 240);
    } else if (scope === 'projects') {
      state.refreshingProjects = true;
      render();
      setTimeout(() => {
        state.refreshingProjects = false;
        render();
      }, 200);
    } else if (scope === 'agents') {
      state.refreshingAgents = true;
      render();
      setTimeout(() => {
        state.refreshingAgents = false;
        render();
      }, 200);
    }
  }

  function setLayer(nextLayer) {
    const workspaceAvailable = getSelectedSession() !== null;
    if (nextLayer === 'workspace' && !workspaceAvailable) return;
    closePopups();
    closeFilterSheet(false);
    if (state.layer === 'terminal' && nextLayer !== 'terminal') {
      if (document.activeElement === terminalInputEl) terminalInputEl.blur();
    }
    state.layer = nextLayer;
    render();
  }

  function applyLayerTransforms(dragOffset = 0, moving = false, settling = false) {
    const width = deviceEl ? deviceEl.clientWidth || state.viewportWidth : state.viewportWidth;
    const workspaceAvailable = getSelectedSession() !== null;

    const sessionsX = Math.min(0, Math.max(-width, state.layer === 'sessions' ? dragOffset : -width + dragOffset));
    const workspaceX = Math.min(width, Math.max(0, state.layer === 'workspace' ? dragOffset : width + dragOffset));

    const showSessions = sessionsX > -width;
    const showWorkspace = workspaceAvailable && workspaceX < width;

    layerSessions.hidden = !showSessions;
    if (showSessions) {
      layerSessions.style.transform = `translateX(${sessionsX}px)`;
      layerSessions.classList.toggle('settling', settling);
      if (moving) layerSessions.setAttribute('data-swipe-moving', 'true');
      else layerSessions.removeAttribute('data-swipe-moving');
    }

    layerWorkspace.hidden = !showWorkspace;
    if (showWorkspace) {
      layerWorkspace.style.transform = `translateX(${workspaceX}px)`;
      layerWorkspace.classList.toggle('settling', settling);
      if (moving) layerWorkspace.setAttribute('data-swipe-moving', 'true');
      else layerWorkspace.removeAttribute('data-swipe-moving');
    }
  }

  function renderActivityGlyph(session, statusKey) {
    const stale = statusKey !== 'online';
    const actState = stale ? 'unknown' : (session.activity?.state || 'unknown');
    const attention = (!stale && session.activity?.attention === 'input_required') ? 'input_required' : 'none';
    if (attention === 'input_required') {
      return `<span class="activity-slot" data-testid="session-item-activity" data-activity="working" data-attention="input_required" aria-hidden="true"><svg class="glyph glyph-sm"><use href="#i-alert"/></svg></span>`;
    }
    if (actState === 'working') {
      return `<span class="activity-slot" data-testid="session-item-activity" data-activity="working" data-attention="none" aria-hidden="true"><svg class="glyph glyph-sm spin-arc"><use href="#i-working"/></svg></span>`;
    }
    if (actState === 'idle') {
      return `<span class="activity-slot" data-testid="session-item-activity" data-activity="idle" data-attention="none" aria-hidden="true"><svg class="glyph glyph-sm"><use href="#i-idle"/></svg></span>`;
    }
    return `<span class="activity-slot" data-testid="session-item-activity" data-activity="unknown" data-attention="none" aria-hidden="true"><svg class="glyph glyph-sm"><use href="#i-unknown"/></svg></span>`;
  }

  function renderSessionRow(session, nav, relation, relationshipMode, showRecency) {
    const selected = session.session_id === state.selectedId;
    const title = displayTitleOf(session);
    const agentLabel = nav.agentOption(session.agent_id).label;
    const statusKey = nav.agentStatus(session.agent_id);
    const workload = session.foreground_command || 'unknown';
    const stale = statusKey !== 'online';
    const attention = (!stale && session.activity?.attention === 'input_required');
    const spoken = stale
      ? 'Unknown — Agent unreachable'
      : attention
        ? 'Working — needs user input'
        : (session.activity?.state === 'working' ? 'Working' : session.activity?.state === 'idle' ? 'Idle' : 'Unknown');

    let parentHtml = '';
    if (relation && relation.parentState !== 'none') {
      if (relation.parentState === 'missing' || relation.parentState === 'replaced' || relation.parentState === 'cycle') {
        const msg = relation.parentState === 'replaced'
          ? 'Parent instance replaced'
          : relation.parentState === 'cycle'
            ? 'Parent reference cycle'
            : 'Parent unavailable';
        parentHtml = `<span class="session-sub-line warning" data-testid="session-item-parent" data-unavailable="true">⚠ ${escapeHtml(msg)}</span>`;
      } else if (!relationshipMode && relation.parentSession) {
        parentHtml = `<span class="session-sub-line" data-testid="session-item-parent">↳ Started from ${escapeHtml(displayTitleOf(relation.parentSession))}</span>`;
      }
    }

    const attentionHtml = attention
      ? `<span class="session-sub-line warning" data-testid="session-item-attention">Needs input</span>`
      : '';
    const agentReachHtml = statusKey === 'offline'
      ? `<span class="session-sub-line">Agent unreachable</span>`
      : statusKey === 'unknown'
        ? `<span class="session-sub-line warning">Agent status unverified</span>`
        : '';

    const treeControlsHtml = relationshipMode && relation
      ? `<span class="tree-indent" aria-hidden="true" style="width:${relation.depth * 14}px"></span>
         <button type="button" class="tree-expander ${relation.hasChildren ? '' : 'invisible'}"
           data-tree-toggle="${escapeHtml(session.session_id)}"
           ${relation.hasChildren ? `aria-expanded="${relation.expanded}" aria-label="${relation.expanded ? 'Collapse' : 'Expand'} children of ${escapeHtml(title)}"` : 'aria-hidden="true" tabindex="-1"'}>
           <svg class="glyph glyph-sm chev-rot ${relation.expanded ? 'open' : ''}" aria-hidden="true"><use href="#i-chevron"/></svg>
         </button>`
      : '';

    const recencyPart = showRecency ? ` · ${escapeHtml(formatRelativeTime(session.last_activity, state.nowMs))}` : '';

    return `
      <div class="session-row" data-testid="session-item-row" data-session-row="${escapeHtml(session.session_id)}" data-selected="${selected}">
        ${treeControlsHtml}
        <button type="button" class="session-select-btn"
          data-select-session="${escapeHtml(session.session_id)}"
          data-testid="session-item-${escapeHtml(session.session_id)}"
          ${selected ? 'aria-current="true"' : ''}
          aria-label="${escapeHtml(title)}. Activity: ${escapeHtml(spoken)}. ${escapeHtml(workload)}, ${escapeHtml(agentLabel)}">
          <span class="session-primary-line">
            ${renderActivityGlyph(session, statusKey)}
            <span class="session-title-text" data-testid="session-item-title">${escapeHtml(title)}</span>
          </span>
          <span class="session-meta-line" data-testid="session-item-meta"><span class="workload-mono">${escapeHtml(workload)}</span> · ${escapeHtml(agentLabel)}${recencyPart}</span>
          ${parentHtml}
          ${attentionHtml}
          ${agentReachHtml}
        </button>
        <button type="button" class="icon-btn"
          data-row-menu="${escapeHtml(session.session_id)}"
          data-testid="session-actions-${escapeHtml(session.session_id)}"
          aria-label="Session actions for ${escapeHtml(session.session_name)}">
          <svg class="glyph" aria-hidden="true"><use href="#i-more"/></svg>
        </button>
      </div>
    `;
  }

  function renderTerminalLayer() {
    const selected = getSelectedSession();
    const onlineCount = state.agents.filter((a) => a.status === 'online').length;
    if (!selected) {
      terminalTitleEl.textContent = 'Nession';
      terminalStatusEl.textContent = '';
      btnOpenWorkspace.hidden = true;
      terminalWorkEl.hidden = true;
      terminalHomeEl.hidden = false;
      terminalHomeEl.innerHTML = `
        <h2>Start a session</h2>
        <p>Open a terminal workspace on an Agent.</p>
        <button type="button" class="btn-primary" id="btn-home-create" data-testid="app-home-new-session" ${onlineCount === 0 ? 'disabled' : ''}>
          <svg class="glyph glyph-sm" aria-hidden="true"><use href="#i-plus"/></svg>
          New Session
        </button>
        ${onlineCount === 0 ? '<p data-testid="app-home-no-agent">No online Agent available</p>' : ''}
        <button type="button" class="btn-ghost" id="btn-home-browse" data-testid="app-home-browse-sessions">Browse sessions</button>
      `;
      return;
    }

    terminalHomeEl.hidden = true;
    terminalWorkEl.hidden = false;
    btnOpenWorkspace.hidden = false;
    terminalTitleEl.textContent = displayTitleOf(selected);

    const agent = state.agents.find((a) => a.agent_id === selected.agent_id);
    const isStale = state.staleAgentIds.includes(selected.agent_id);
    if (!agent || agent.status === 'offline') {
      terminalStatusEl.textContent = 'Agent offline';
    } else if (isStale) {
      terminalStatusEl.textContent = 'Status unverified';
    } else if (state.connectionStatus !== 'connected') {
      terminalStatusEl.textContent = 'Reconnecting…';
    } else {
      terminalStatusEl.textContent = '';
    }

    const lines = state.transcripts.get(selected.session_id) || [];
    terminalTranscriptEl.innerHTML = lines
      .map((line) => line.startsWith('$')
        ? `<span class="term-prompt">${escapeHtml(line)}</span>`
        : escapeHtml(line))
      .join('\n') + '\n<span class="term-prompt">~/workspace › </span>▍';
    terminalPeekEl.hidden = !state.peekOpen;
    btnCapsulePlus.setAttribute('aria-expanded', String(state.peekOpen));
  }

  function renderWorkspaceLayer() {
    const selected = getSelectedSession();
    if (!selected) return;
    const toolTitles = { git: 'Git', files: 'Files', env: 'Environment' };
    workspaceTitleEl.textContent = toolTitles[state.workspaceTool] || 'Git';
    workspaceSubEl.textContent = `${displayTitleOf(selected)} · ${selected.agent_id}`;
    if (state.workspaceTool === 'files') {
      workspaceBodyEl.innerHTML = `
        <div class="ws-section-label">~/workspace/nession/web/src/app/experiences/app</div>
        <div class="ws-group">
          <div class="ws-row"><span>AppSessionsSurface.tsx</span><span class="term-dim">Modified</span></div>
          <div class="ws-row"><span>AppLayers.tsx</span><span class="term-dim">12.1 KB</span></div>
          <div class="ws-row"><span>AppLayout.tsx</span><span class="term-dim">6.4 KB</span></div>
        </div>`;
    } else if (state.workspaceTool === 'env') {
      workspaceBodyEl.innerHTML = `
        <div class="ws-section-label">Effective Session Environment</div>
        <div class="ws-group">
          <div class="ws-row"><span class="workload-mono">NESSION_EXPERIENCE</span><span class="term-dim">app (in sync)</span></div>
          <div class="ws-row"><span class="workload-mono">RUST_LOG</span><span class="term-dim">info</span></div>
        </div>`;
    } else {
      workspaceBodyEl.innerHTML = `
        <div class="ws-section-label">Branch · feat/app-sessions-5670</div>
        <div class="ws-group">
          <div class="ws-row"><span>AppSessionsSurface.tsx</span><span style="color:var(--nession-warning)">M +84 -62</span></div>
          <div class="ws-row"><span>ProjectsSection.tsx</span><span style="color:var(--nession-action)">M +28 -11</span></div>
        </div>`;
    }
  }

  function renderProjectDetail() {
    const project = state.projects.find((p) => p.project_id === state.selectedProjectId);
    if (!project) {
      projectDetailEl.hidden = true;
      sessionsSurface.hidden = false;
      return;
    }
    sessionsSurface.hidden = true;
    projectDetailEl.hidden = false;
    const related = state.sessions.filter((s) => s.project_id === project.project_id);
    const onlineCount = state.agents.filter((a) => a.status === 'online').length;
    projectDetailEl.innerHTML = `
      <header class="app-header-band" style="border-bottom:1px solid var(--nession-border);">
        <button type="button" class="icon-btn" id="btn-project-back" data-testid="app-project-back" aria-label="Back to Sessions">
          <svg class="glyph" aria-hidden="true"><use href="#i-back"/></svg>
        </button>
        <h1 class="app-title" style="flex:1">${escapeHtml(project.name)}</h1>
        <button type="button" class="btn-outline" id="btn-project-new-session" style="min-height:38px;padding:0 12px;" ${onlineCount === 0 ? 'disabled' : ''}>New Session</button>
      </header>
      <div class="project-detail-body">
        <div class="ws-section-label">Project definition</div>
        <div class="ws-group">
          <div class="ws-row"><span>Source</span><span class="term-dim">${escapeHtml(project.source || 'No Git source')}</span></div>
          <div class="ws-row"><span>Existing location</span><span class="workload-mono term-dim">${escapeHtml(project.path || '—')}</span></div>
          <div class="ws-row"><span>Associated sessions</span><span>${related.length}</span></div>
        </div>
        <div class="ws-section-label">Project sessions</div>
        <div class="ws-group">
          ${related.length === 0
            ? `<div class="ws-row"><span class="term-dim">No sessions bound to ${escapeHtml(project.name)} yet.</span></div>`
            : related.map((s) => `
              <button type="button" class="ws-row" data-select-session="${escapeHtml(s.session_id)}" style="width:100%;text-align:left;">
                <span style="font-weight:550;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${escapeHtml(displayTitleOf(s))}</span>
                <span class="term-dim" style="flex:none">${escapeHtml(s.agent_id)} →</span>
              </button>
            `).join('')}
        </div>
        <button type="button" class="btn-outline" id="btn-filter-by-this-project">Filter Sessions list by ${escapeHtml(project.name)}</button>
      </div>
    `;
  }

  function renderFilterSheet() {
    if (!state.filterSheetOpen) {
      sheetLayerEl.hidden = true;
      sheetLayerEl.innerHTML = '';
      return;
    }
    const nav = computeNavigation({
      sessions: state.sessions,
      agents: state.agents,
      projects: state.projects,
      staleAgentIds: state.staleAgentIds,
      query: state.query,
      filters: state.filters,
      sort: state.sort,
      view: state.view,
      nowMs: state.nowMs,
    });
    const anyActive = nav.hasFilters || (state.view === 'flat' && state.relationshipMode);
    sheetLayerEl.hidden = false;
    sheetLayerEl.innerHTML = `
      <div class="sheet-scrim" id="filter-sheet-scrim">
        <div class="bottom-sheet" role="dialog" aria-modal="true" aria-label="Filters and sort" data-testid="session-list-filters-panel">
          <div class="sheet-head">
            <h2>Filters &amp; sort</h2>
            <button type="button" class="icon-btn" id="btn-sheet-done" aria-label="Close filters">
              <svg class="glyph glyph-sm" aria-hidden="true"><use href="#i-close"/></svg>
            </button>
          </div>
          <div class="sheet-body">
            <div class="sheet-field">
              <label for="f-project">Project</label>
              <select id="f-project" aria-label="Project">
                <option value="">All projects</option>
                ${nav.projectOptions.map((o) => `<option value="${escapeHtml(o.value)}" ${state.filters.project === o.value ? 'selected' : ''}>${escapeHtml(o.label)}</option>`).join('')}
              </select>
            </div>
            <div class="sheet-field">
              <label for="f-agent">Agent</label>
              <select id="f-agent" aria-label="Agent">
                <option value="">All agents</option>
                ${nav.agentOptions.map((o) => `<option value="${escapeHtml(o.value)}" ${state.filters.agent === o.value ? 'selected' : ''}>${escapeHtml(o.label)}</option>`).join('')}
              </select>
            </div>
            <div class="sheet-field">
              <label for="f-status">Agent status</label>
              <select id="f-status" aria-label="Agent status">
                <option value="">All statuses</option>
                ${Object.entries(AGENT_STATUS_LABELS).map(([val, lbl]) => `<option value="${val}" ${state.filters.status === val ? 'selected' : ''}>${lbl}</option>`).join('')}
              </select>
            </div>
            <div class="sheet-field">
              <label for="f-sort">Sort by</label>
              <select id="f-sort" aria-label="Sort by">
                ${SORT_OPTIONS.map((o) => `<option value="${o.value}" ${state.sort === o.value ? 'selected' : ''}>${escapeHtml(o.label)}</option>`).join('')}
              </select>
            </div>
            ${state.view === 'flat' ? `
              <label class="sheet-toggle-row" for="f-relationships">
                <span>Show session relationships</span>
                <input type="checkbox" id="f-relationships" ${state.relationshipMode ? 'checked' : ''}>
              </label>
            ` : ''}
            ${state.lastRefreshNote ? `<div style="font-size:12px;color:var(--nession-muted-foreground)">${escapeHtml(state.lastRefreshNote)}</div>` : ''}
          </div>
          <div class="sheet-foot">
            <button type="button" class="btn-outline" id="btn-sheet-refresh" aria-label="Refresh sessions" ${state.refreshingSessions ? 'disabled' : ''}>
              <svg class="glyph glyph-sm ${state.refreshingSessions ? 'spin-arc' : ''}" aria-hidden="true"><use href="#i-refresh"/></svg>
              ${state.refreshingSessions ? 'Refreshing…' : 'Refresh'}
            </button>
            <div style="display:flex;gap:8px;">
              ${anyActive ? `<button type="button" class="btn-ghost" id="btn-sheet-clear">Clear</button>` : ''}
              <button type="button" class="btn-primary" id="btn-sheet-apply">Done</button>
            </div>
          </div>
        </div>
      </div>
    `;
  }

  function render() {
    appRoot.setAttribute('data-layer', state.layer);
    for (const b of document.querySelectorAll('[data-ext-layer]')) {
      b.setAttribute('aria-pressed', String(b.getAttribute('data-ext-layer') === state.layer));
    }
    for (const b of document.querySelectorAll('[data-ext-preset]')) {
      b.setAttribute('aria-pressed', String(b.getAttribute('data-ext-preset') === state.preset));
    }

    renderTerminalLayer();
    renderWorkspaceLayer();
    applyLayerTransforms(0, false, false);
    renderProjectDetail();

    const onlineCount = state.agents.filter((a) => a.status === 'online').length;
    const nav = computeNavigation({
      sessions: state.sessions,
      agents: state.agents,
      projects: state.projects,
      staleAgentIds: state.staleAgentIds,
      query: state.query,
      filters: state.filters,
      sort: state.sort,
      view: state.view,
      nowMs: state.nowMs,
    });

    const relationshipMode = state.view === 'flat' && state.relationshipMode;
    const relationHints = buildSessionRelations(nav.results, [], true).bySessionId;
    const relationshipView = relationshipMode
      ? buildSessionRelations(nav.results, state.expandedSessionIds, nav.filtering)
      : null;

    // Header actions & count
    const viewOpt = VIEW_OPTIONS.find((v) => v.value === state.view) || VIEW_OPTIONS[0];
    viewTriggerIcon.innerHTML = `<use href="${viewOpt.icon}"/>`;
    btnViewMenu.title = `Session view · ${viewOpt.label}`;
    btnSearchToggle.setAttribute('aria-expanded', String(state.searchOpen));
    btnCreateSession.disabled = onlineCount === 0;

    const filterDotActive = nav.hasFilters || relationshipMode;
    filtersActiveDot.hidden = !filterDotActive;
    btnFiltersSheet.setAttribute('data-active', String(filterDotActive));

    if (nav.filtering) {
      sessionsCountEl.hidden = false;
      sessionsCountEl.textContent = `${nav.results.length} of ${state.sessions.length}`;
    } else {
      sessionsCountEl.hidden = true;
      sessionsCountEl.textContent = '';
    }

    // Search row
    searchRowEl.hidden = !state.searchOpen;
    if (state.searchOpen && searchInputEl.value !== state.query) {
      searchInputEl.value = state.query;
    }

    // Active chips row
    const chips = [];
    if (state.filters.project) {
      const lbl = nav.projectOptions.find((o) => o.value === state.filters.project)?.label || state.filters.project;
      chips.push({ key: 'project', label: lbl, aria: 'Clear Project filter' });
    }
    if (state.filters.agent) {
      const lbl = nav.agentOptions.find((o) => o.value === state.filters.agent)?.label || state.filters.agent;
      chips.push({ key: 'agent', label: lbl, aria: 'Clear Agent filter' });
    }
    if (state.filters.status) {
      chips.push({ key: 'status', label: AGENT_STATUS_LABELS[state.filters.status] || state.filters.status, aria: 'Clear Agent status filter' });
    }
    if (relationshipMode) {
      chips.push({ key: 'relationships', label: 'Relationships', aria: 'Turn off session relationships' });
    }
    if (chips.length > 0) {
      chipsRowEl.hidden = false;
      chipsRowEl.innerHTML = chips.map((c) => `
        <button type="button" class="filter-chip" data-clear-chip="${c.key}" data-testid="session-list-filter-chip" aria-label="${escapeHtml(c.aria)}">
          <span>${escapeHtml(c.label)}</span>
          <svg class="glyph glyph-sm" aria-hidden="true"><use href="#i-close"/></svg>
        </button>
      `).join('');
    } else {
      chipsRowEl.hidden = true;
      chipsRowEl.innerHTML = '';
    }

    // Pull indicator busy state
    if (state.refreshingSessions) {
      pullIndicatorEl.style.height = '38px';
      pullIndicatorEl.setAttribute('data-phase', 'busy');
      pullLabelEl.textContent = 'Refreshing sessions…';
    } else if (pullIndicatorEl.getAttribute('data-phase') === 'busy') {
      pullIndicatorEl.style.height = '0px';
      pullIndicatorEl.setAttribute('data-phase', 'idle');
      pullLabelEl.textContent = 'Pull to refresh';
    }

    // Session rows rendering
    const groupedByTime = state.view === 'flat' && !relationshipMode && nav.historyBuckets.length > 1;
    const showRowRecency = state.view !== 'flat' || (!groupedByTime && !relationshipMode);

    if (state.sessions.length === 0) {
      rowsWrapEl.innerHTML = `
        <div class="empty-block" data-testid="app-sessions-empty">
          <h2>Start a session</h2>
          <p>Open a terminal workspace on an Agent.</p>
          <button type="button" class="btn-primary" data-empty-create="true" data-testid="app-sessions-empty-new-session" ${onlineCount === 0 ? 'disabled' : ''}>
            <svg class="glyph glyph-sm" aria-hidden="true"><use href="#i-plus"/></svg>
            New Session
          </button>
          ${onlineCount === 0 ? '<p data-testid="app-sessions-empty-no-agent">No online Agent available</p>' : ''}
        </div>
      `;
    } else if (nav.results.length === 0) {
      const hasQuery = state.query.trim().length > 0;
      const msg = hasQuery
        ? `No sessions match “${state.query.trim()}”`
        : 'No sessions match these filters.';
      const btnText = hasQuery && nav.hasFilters
        ? 'Clear search and filters'
        : hasQuery
          ? 'Clear search'
          : 'Clear filters';
      rowsWrapEl.innerHTML = `
        <div class="empty-block" data-testid="app-sessions-search-miss">
          <p>${escapeHtml(msg)}</p>
          <button type="button" class="btn-outline" data-clear-all-conditions="true" data-testid="app-sessions-clear-search">${escapeHtml(btnText)}</button>
        </div>
      `;
    } else if (relationshipMode && relationshipView) {
      rowsWrapEl.innerHTML = relationshipView.rows
        .map((rel) => renderSessionRow(rel.session, nav, rel, true, false))
        .join('');
    } else if (state.view === 'project' || state.view === 'agent') {
      rowsWrapEl.innerHTML = nav.groups.map((g) => {
        const closed = isGroupClosed(state.view, g.key, nav.filtering);
        const isOpen = !closed;
        return `
          <div class="session-group-block">
            <button type="button" class="collapsible-group-btn"
              data-toggle-group="${escapeHtml(g.key)}"
              data-testid="sidebar-session-group"
              aria-expanded="${isOpen}"
              ${nav.filtering ? 'disabled' : ''}>
              <svg class="glyph glyph-sm chev-rot ${isOpen ? 'open' : ''}" aria-hidden="true"><use href="#i-chevron"/></svg>
              <span class="group-title-stack">
                <span class="group-title-main">${escapeHtml(g.name)}</span>
                ${g.statusLabel ? `<span class="group-title-status" data-status="${escapeHtml(g.statusKey)}">${escapeHtml(g.statusLabel)}</span>` : ''}
              </span>
              <span class="group-count">${g.sessions.length}</span>
            </button>
            ${isOpen ? g.sessions.map((s) => renderSessionRow(s, nav, relationHints.get(s.session_id), false, showRowRecency)).join('') : ''}
          </div>
        `;
      }).join('');
    } else if (groupedByTime) {
      rowsWrapEl.innerHTML = nav.historyBuckets.map((b) => `
        <h2 class="time-group-label" data-testid="session-group-label">${escapeHtml(b.label)}</h2>
        ${b.sessions.map((s) => renderSessionRow(s, nav, relationHints.get(s.session_id), false, false)).join('')}
      `).join('');
    } else {
      rowsWrapEl.innerHTML = nav.results
        .map((s) => renderSessionRow(s, nav, relationHints.get(s.session_id), false, true))
        .join('');
    }

    // Symmetric collapsible Projects & Agents in scroll footer
    footerResourcesEl.innerHTML = `
      <section class="resource-section" data-testid="projects-section" aria-label="Projects">
        <div class="resource-head-grid">
          <button type="button" class="resource-toggle-btn"
            data-toggle-section="projects"
            data-testid="app-projects-disclosure"
            aria-expanded="${state.sections.projects}"
            aria-label="Projects. ${state.projects.length}">
            <span class="resource-label-wrap">
              <svg class="glyph glyph-sm" aria-hidden="true"><use href="#i-folder"/></svg>
              <span class="resource-label-text">Projects</span>
              <span aria-hidden="true">·</span>
              <span class="resource-count-summary" data-testid="app-projects-count">${state.projects.length}</span>
            </span>
            <span class="resource-chev-cell">
              <svg class="glyph glyph-sm chev-rot ${state.sections.projects ? 'open' : ''}" aria-hidden="true"><use href="#i-chevron"/></svg>
            </span>
          </button>
          <div class="resource-actions-cell">
            <button type="button" class="icon-btn" data-resource-menu="projects" data-testid="app-projects-actions" aria-label="Projects actions">
              <svg class="glyph glyph-sm" aria-hidden="true"><use href="#i-more"/></svg>
            </button>
          </div>
        </div>
        <div class="resource-panel-body" ${state.sections.projects ? '' : 'hidden'}>
          ${state.projects.length === 0
            ? `<div style="padding:6px 10px;font-size:13px;color:var(--nession-muted-foreground)">No Projects yet</div>`
            : state.projects.map((p) => `
              <div class="project-row-wrap">
                <button type="button" class="project-select-btn" data-open-project="${escapeHtml(p.project_id)}" data-testid="project-item-row">
                  <svg class="glyph glyph-sm" style="color:var(--nession-muted-foreground)" aria-hidden="true"><use href="#i-folder"/></svg>
                  <span style="min-width:0;flex:1;">
                    <span class="project-row-title">${escapeHtml(p.name)}</span>
                    <span class="project-row-sub">${p.source ? 'Git Source' : 'No Source'}</span>
                  </span>
                </button>
              </div>
            `).join('')}
        </div>
      </section>

      <section class="resource-section" data-testid="agents-section" aria-label="Agents">
        <div class="resource-head-grid">
          <button type="button" class="resource-toggle-btn"
            data-toggle-section="agents"
            data-testid="app-agents-disclosure"
            aria-expanded="${state.sections.agents}"
            aria-label="Agents and locations. ${state.agents.length} agents, ${onlineCount} online">
            <span class="resource-label-wrap">
              <svg class="glyph glyph-sm" aria-hidden="true"><use href="#i-server"/></svg>
              <span class="resource-label-text">Agents</span>
              <span aria-hidden="true">·</span>
              <span class="resource-count-summary" data-testid="app-agents-count">${onlineCount} online</span>
            </span>
            <span class="resource-chev-cell">
              <svg class="glyph glyph-sm chev-rot ${state.sections.agents ? 'open' : ''}" aria-hidden="true"><use href="#i-chevron"/></svg>
            </span>
          </button>
          <div class="resource-actions-cell">
            <button type="button" class="icon-btn" data-resource-menu="agents" data-testid="app-agents-actions" aria-label="Agents actions">
              <svg class="glyph glyph-sm" aria-hidden="true"><use href="#i-more"/></svg>
            </button>
          </div>
        </div>
        <div class="resource-panel-body" data-testid="sidebar-agents" ${state.sections.agents ? '' : 'hidden'}>
          ${state.agents.map((a) => {
            const st = nav.agentStatus(a.agent_id);
            const lbl = nav.agentOption(a.agent_id).label;
            return `
              <div class="agent-node-row" data-testid="sidebar-agent-${escapeHtml(a.agent_id)}">
                <span class="agent-dot" data-status="${st}"></span>
                <span style="min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${escapeHtml(lbl)}</span>
                <span class="agent-node-meta">${AGENT_STATUS_LABELS[st]}</span>
              </div>
            `;
          }).join('')}
        </div>
      </section>
    `;

    // Current session visibility check
    const active = getSelectedSession();
    state.currentScrolledOut = checkCurrentScrolledOut();
    const selectedInResults = Boolean(active && nav.results.some((s) => s.session_id === active.session_id));
    const selectedGroup = (state.view === 'project' || state.view === 'agent')
      ? nav.groups.find((g) => g.sessions.some((s) => s.session_id === state.selectedId))
      : null;
    const inClosedGroup = Boolean(selectedGroup && isGroupClosed(state.view, selectedGroup.key, nav.filtering));
    const treeMissing = Boolean(relationshipMode && selectedInResults && !rowsWrapEl.querySelector('[data-selected="true"]'));

    const showCurrentHint = Boolean(
      active && (!selectedInResults || inClosedGroup || treeMissing || state.currentScrolledOut),
    );
    if (showCurrentHint && active) {
      currentHintBtn.hidden = false;
      currentHintTitle.textContent = displayTitleOf(active);
    } else {
      currentHintBtn.hidden = true;
    }

    // Healthy link renders NO problem strip (#1083 §8)
    if (state.connectionStatus === 'connected') {
      problemStripEl.hidden = true;
    } else {
      problemStripEl.hidden = false;
      problemStripText.textContent = 'Reconnecting · Server link degraded';
    }

    // Update external live debug inspector
    if (debugInspectorEl) {
      debugInspectorEl.textContent = JSON.stringify({
        viewport: `${state.viewportWidth}×${state.viewportHeight}`,
        layer: state.layer,
        selectedSessionId: state.selectedId,
        terminalMountCount: state.terminalMountCount,
        view: state.view,
        relationshipMode,
        searchOpen: state.searchOpen,
        query: state.query,
        filters: state.filters,
        sort: state.sort,
        visibleSessionIds: nav.results.map((s) => s.session_id),
        currentSessionLocatorVisible: showCurrentHint,
        sections: state.sections,
        connectionStatus: state.connectionStatus,
      }, null, 2);
    }
  }

  function locateCurrentSession() {
    const active = getSelectedSession();
    if (!active) return;
    const nav = computeNavigation({
      sessions: state.sessions,
      agents: state.agents,
      projects: state.projects,
      staleAgentIds: state.staleAgentIds,
      query: state.query,
      filters: state.filters,
      sort: state.sort,
      view: state.view,
      nowMs: state.nowMs,
    });
    const inResults = nav.results.some((s) => s.session_id === active.session_id);
    if (!inResults) {
      state.query = '';
      searchInputEl.value = '';
      state.filters = { project: '', agent: '', status: '' };
    }
    if (state.view === 'project' || state.view === 'agent') {
      for (const key of [...state.closedGroups]) {
        if (key.startsWith(`${state.view}:`)) state.closedGroups.delete(key);
      }
    }
    if (state.relationshipMode) {
      for (const s of state.sessions) state.expandedSessionIds.add(s.session_id);
    }
    render();
    const rowBtn = rowsWrapEl.querySelector('button[aria-current="true"]');
    if (rowBtn) {
      rowBtn.scrollIntoView({ block: 'nearest' });
      rowBtn.focus({ preventScroll: true });
      state.currentScrolledOut = checkCurrentScrolledOut();
      currentHintBtn.hidden = !state.currentScrolledOut;
    }
  }

  function openAnchoredMenu(anchorEl, itemsHtml, kind) {
    const rootRect = appRoot.getBoundingClientRect();
    const btnRect = anchorEl.getBoundingClientRect();
    const top = Math.min(rootRect.height - 220, Math.max(48, btnRect.bottom - rootRect.top + 4));
    const right = Math.max(10, rootRect.right - btnRect.right);
    state.activePopup = kind;
    popupLayerEl.hidden = false;
    popupLayerEl.innerHTML = `
      <div class="anchored-backdrop" id="popup-backdrop"></div>
      <div class="popup-menu" role="menu" style="top:${Math.max(8, top)}px;right:${right}px;">
        ${itemsHtml}
      </div>
    `;
  }

  function openSessionModal(mode, session, triggerEl) {
    closePopups();
    state.activeModal = { mode, session, triggerEl };
    modalLayerEl.hidden = false;
    const onlineAgents = state.agents.filter((a) => a.status === 'online');

    if (mode === 'create-session') {
      modalLayerEl.innerHTML = `
        <div class="modal-scrim" data-modal-scrim="true">
          <form class="modal-card" id="modal-form" role="dialog" aria-modal="true" aria-label="New Session">
            <div class="sheet-head"><h2>New Session</h2><button type="button" class="icon-btn" data-modal-close="true" aria-label="Close"><svg class="glyph glyph-sm"><use href="#i-close"/></svg></button></div>
            <div class="modal-body">
              <label class="dialog-field"><span>Session name</span><input type="text" id="m-session-name" required placeholder="e.g. hotfix-auth" maxlength="64"></label>
              <label class="dialog-field"><span>Agent</span>
                <select id="m-session-agent">
                  ${onlineAgents.map((a) => `<option value="${escapeHtml(a.agent_id)}">${escapeHtml(agentDisplayName(a))} (${escapeHtml(a.agent_id)})</option>`).join('')}
                </select>
              </label>
              <label class="dialog-field"><span>Project (optional)</span>
                <select id="m-session-project">
                  <option value="">No project</option>
                  ${state.projects.map((p) => `<option value="${escapeHtml(p.project_id)}" ${state.selectedProjectId === p.project_id ? 'selected' : ''}>${escapeHtml(p.name)}</option>`).join('')}
                </select>
              </label>
            </div>
            <div class="sheet-foot"><button type="button" class="btn-ghost" data-modal-close="true">Cancel</button><button type="submit" class="btn-primary">Create</button></div>
          </form>
        </div>`;
      document.getElementById('m-session-name')?.focus();
      return;
    }

    if (mode === 'create-project') {
      modalLayerEl.innerHTML = `
        <div class="modal-scrim" data-modal-scrim="true">
          <form class="modal-card" id="modal-form" role="dialog" aria-modal="true" aria-label="Create Project">
            <div class="sheet-head"><h2>Create Project</h2><button type="button" class="icon-btn" data-modal-close="true" aria-label="Close"><svg class="glyph glyph-sm"><use href="#i-close"/></svg></button></div>
            <div class="modal-body">
              <label class="dialog-field"><span>Project name</span><input type="text" id="m-project-name" required placeholder="e.g. Mobile SDK" maxlength="64"></label>
            </div>
            <div class="sheet-foot"><button type="button" class="btn-ghost" data-modal-close="true">Cancel</button><button type="submit" class="btn-primary">Create</button></div>
          </form>
        </div>`;
      document.getElementById('m-project-name')?.focus();
      return;
    }

    if (!session) return;

    if (mode === 'details' || mode === 'edit') {
      const readonly = mode === 'details';
      modalLayerEl.innerHTML = `
        <div class="modal-scrim" data-modal-scrim="true">
          <form class="modal-card" id="modal-form" role="dialog" aria-modal="true" aria-label="${readonly ? 'Session details' : 'Edit details'}">
            <div class="sheet-head"><h2>${readonly ? 'Session details' : 'Edit details'}</h2><button type="button" class="icon-btn" data-modal-close="true" aria-label="Close"><svg class="glyph glyph-sm"><use href="#i-close"/></svg></button></div>
            <div class="modal-body">
              <div style="font-size:12px;color:var(--nession-muted-foreground)">Immutable tmux name: <code class="workload-mono">${escapeHtml(session.session_name)}</code> · Agent: <code class="workload-mono">${escapeHtml(session.agent_id)}</code></div>
              <label class="dialog-field"><span>Display title</span><input type="text" id="m-edit-title" value="${escapeHtml(session.title || '')}" placeholder="${escapeHtml(session.session_name)}" ${readonly ? 'disabled' : ''}></label>
              <label class="dialog-field"><span>Description</span><textarea id="m-edit-desc" ${readonly ? 'disabled' : ''}>${escapeHtml(session.description || '')}</textarea></label>
            </div>
            <div class="sheet-foot">
              <button type="button" class="btn-ghost" data-modal-close="true">${readonly ? 'Close' : 'Cancel'}</button>
              ${readonly ? '' : '<button type="submit" class="btn-primary">Save</button>'}
            </div>
          </form>
        </div>`;
      return;
    }

    if (mode === 'attach') {
      modalLayerEl.innerHTML = `
        <div class="modal-scrim" data-modal-scrim="true">
          <form class="modal-card" id="modal-form" role="dialog" aria-modal="true" aria-label="Attach settings">
            <div class="sheet-head"><h2>Attach settings</h2><button type="button" class="icon-btn" data-modal-close="true" aria-label="Close"><svg class="glyph glyph-sm"><use href="#i-close"/></svg></button></div>
            <div class="modal-body">
              <div style="font-size:13px;color:var(--nession-text-secondary)">Configure transport preference for <strong>${escapeHtml(displayTitleOf(session))}</strong> without switching the mounted Terminal.</div>
              <label class="dialog-field"><span>Transport route</span>
                <select id="m-attach-mode"><option value="auto">Auto (P2P preferred, Server relay fallback)</option><option value="relay">Force Server relay</option></select>
              </label>
            </div>
            <div class="sheet-foot"><button type="button" class="btn-ghost" data-modal-close="true">Cancel</button><button type="submit" class="btn-primary">Save settings</button></div>
          </form>
        </div>`;
      return;
    }

    if (mode === 'project') {
      modalLayerEl.innerHTML = `
        <div class="modal-scrim" data-modal-scrim="true">
          <form class="modal-card" id="modal-form" role="dialog" aria-modal="true" aria-label="Associate Project">
            <div class="sheet-head"><h2>Project association</h2><button type="button" class="icon-btn" data-modal-close="true" aria-label="Close"><svg class="glyph glyph-sm"><use href="#i-close"/></svg></button></div>
            <div class="modal-body">
              <label class="dialog-field"><span>Project for ${escapeHtml(displayTitleOf(session))}</span>
                <select id="m-bind-project">
                  <option value="">No project</option>
                  ${state.projects.map((p) => `<option value="${escapeHtml(p.project_id)}" ${session.project_id === p.project_id ? 'selected' : ''}>${escapeHtml(p.name)}</option>`).join('')}
                </select>
              </label>
            </div>
            <div class="sheet-foot"><button type="button" class="btn-ghost" data-modal-close="true">Cancel</button><button type="submit" class="btn-primary">Save</button></div>
          </form>
        </div>`;
      return;
    }

    if (mode === 'kill') {
      modalLayerEl.innerHTML = `
        <div class="modal-scrim" data-modal-scrim="true">
          <form class="modal-card" id="modal-form" role="dialog" aria-modal="true" aria-label="Kill session">
            <div class="sheet-head"><h2>Kill session</h2><button type="button" class="icon-btn" data-modal-close="true" aria-label="Close"><svg class="glyph glyph-sm"><use href="#i-close"/></svg></button></div>
            <div class="modal-body">
              <div style="font-size:13px;color:var(--nession-text-secondary)">Type the exact immutable tmux name <code class="workload-mono">${escapeHtml(session.session_name)}</code> to terminate this session (display alias is not accepted).</div>
              <label class="dialog-field"><span>Confirm tmux name</span><input type="text" id="m-kill-confirm" required placeholder="${escapeHtml(session.session_name)}"></label>
              <div id="m-kill-err" style="font-size:12px;color:var(--nession-destructive)" hidden>Exact tmux session name does not match.</div>
            </div>
            <div class="sheet-foot"><button type="button" class="btn-ghost" data-modal-close="true">Cancel</button><button type="submit" class="btn-danger">Kill session</button></div>
          </form>
        </div>`;
      document.getElementById('m-kill-confirm')?.focus();
    }
  }

  // Event bindings
  document.addEventListener('np:resize', (event) => {
    const width = Number(event.detail?.width) || 390;
    const height = VIEWPORT_HEIGHTS[width] || 844;
    state.viewportWidth = width;
    state.viewportHeight = height;
    if (deviceEl) deviceEl.style.setProperty('--np-device-height', `${height}px`);
    if (sizeLabelEl) {
      sizeLabelEl.textContent = `${width} × ${height} CSS px · ${width === 844 ? 'Landscape ' : ''}1:1`;
    }
    render();
  });

  // External scenario preset controls
  document.querySelectorAll('[data-ext-layer]').forEach((btn) => {
    btn.addEventListener('click', () => setLayer(btn.getAttribute('data-ext-layer')));
  });

  document.querySelectorAll('[data-ext-preset]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const preset = btn.getAttribute('data-ext-preset');
      const fresh = createInitialFixtures();
      state.preset = preset;
      state.projects = structuredClone(fresh.projects);
      state.agents = structuredClone(fresh.agents);
      state.staleAgentIds = [...fresh.staleAgentIds];
      state.sessions = structuredClone(fresh.sessions);
      state.connectionStatus = 'connected';
      state.selectedProjectId = null;

      if (preset === 'degraded') {
        state.connectionStatus = 'reconnecting';
      } else if (preset === 'offline') {
        state.agents.forEach((a) => { a.status = 'offline'; });
      } else if (preset === 'empty') {
        state.sessions = [];
        state.selectedId = null;
      }
      if (preset !== 'empty' && !state.selectedId) {
        state.selectedId = state.sessions[0]?.session_id || null;
      }
      render();
    });
  });

  // Header & navigation clicks
  document.getElementById('btn-open-sessions')?.addEventListener('click', () => setLayer('sessions'));
  document.getElementById('btn-open-workspace')?.addEventListener('click', () => setLayer('workspace'));
  document.getElementById('btn-workspace-back')?.addEventListener('click', () => setLayer('terminal'));
  document.getElementById('btn-peek-open-ws')?.addEventListener('click', () => {
    state.peekOpen = false;
    setLayer('workspace');
  });
  btnCapsulePlus?.addEventListener('click', () => {
    state.peekOpen = !state.peekOpen;
    renderTerminalLayer();
  });

  document.getElementById('terminal-composer-form')?.addEventListener('submit', (e) => {
    e.preventDefault();
    const selected = getSelectedSession();
    const cmd = terminalInputEl.value.trim();
    if (!selected || !cmd) return;
    const log = state.transcripts.get(selected.session_id) || [];
    log.push(`$ ${cmd}`);
    log.push(`[mock output] executed "${cmd}" on ${selected.agent_id}`);
    state.transcripts.set(selected.session_id, log);
    terminalInputEl.value = '';
    renderTerminalLayer();
    terminalTranscriptEl.scrollTop = terminalTranscriptEl.scrollHeight;
  });

  document.querySelectorAll('[data-ws-tool]').forEach((btn) => {
    btn.addEventListener('click', () => {
      state.workspaceTool = btn.getAttribute('data-ws-tool') || 'git';
      renderWorkspaceLayer();
    });
  });

  btnSearchToggle.addEventListener('click', () => {
    closePopups();
    if (state.searchOpen) {
      state.searchOpen = false;
      state.query = '';
      searchInputEl.value = '';
      render();
    } else {
      state.searchOpen = true;
      render();
      searchInputEl.focus();
    }
  });

  document.getElementById('btn-search-close')?.addEventListener('click', () => {
    state.searchOpen = false;
    state.query = '';
    searchInputEl.value = '';
    render();
    btnSearchToggle.focus();
  });

  searchInputEl.addEventListener('input', () => {
    state.query = searchInputEl.value;
    render();
  });

  btnViewMenu.addEventListener('click', () => {
    if (state.activePopup === 'view') {
      closePopups();
      return;
    }
    btnViewMenu.setAttribute('aria-expanded', 'true');
    const html = VIEW_OPTIONS.map((opt) => `
      <button type="button" class="popup-item" role="menuitemradio" aria-checked="${state.view === opt.value}" data-pick-view="${opt.value}">
        <svg class="glyph glyph-sm" aria-hidden="true"><use href="${opt.icon}"/></svg>
        <span>${escapeHtml(opt.label)}</span>
      </button>
    `).join('');
    openAnchoredMenu(btnViewMenu, html, 'view');
  });

  btnFiltersSheet.addEventListener('click', () => {
    closePopups();
    state.filterSheetOpen = true;
    btnFiltersSheet.setAttribute('aria-expanded', 'true');
    renderFilterSheet();
    document.getElementById('f-project')?.focus();
  });

  btnCreateSession.addEventListener('click', () => openSessionModal('create-session', null, btnCreateSession));
  document.getElementById('btn-problem-refresh')?.addEventListener('click', () => triggerRefresh('sessions'));
  currentHintBtn.addEventListener('click', () => locateCurrentSession());

  // Scroll listener on SessionList viewport: dismiss row menus & update Current session locator
  scrollportEl.addEventListener('scroll', () => {
    if (state.activePopup && state.activePopup.startsWith('row:')) {
      closePopups();
    }
    const nextOut = checkCurrentScrolledOut();
    if (nextOut !== state.currentScrolledOut) {
      state.currentScrolledOut = nextOut;
      const active = getSelectedSession();
      if (active && nextOut) {
        currentHintBtn.hidden = false;
        currentHintTitle.textContent = displayTitleOf(active);
      } else {
        render();
      }
    }
  }, { passive: true });

  // Delegated click handler inside appRoot
  appRoot.addEventListener('click', (e) => {
    const target = e.target instanceof Element ? e.target : null;
    if (!target) return;

    if (target.id === 'popup-backdrop') {
      closePopups();
      return;
    }

    const pickView = target.closest('[data-pick-view]');
    if (pickView) {
      state.view = pickView.getAttribute('data-pick-view');
      closePopups();
      render();
      return;
    }

    const clearChip = target.closest('[data-clear-chip]');
    if (clearChip) {
      const k = clearChip.getAttribute('data-clear-chip');
      if (k === 'relationships') state.relationshipMode = false;
      else if (k === 'project' || k === 'agent' || k === 'status') state.filters[k] = '';
      render();
      return;
    }

    if (target.closest('[data-clear-all-conditions]')) {
      state.query = '';
      searchInputEl.value = '';
      state.filters = { project: '', agent: '', status: '' };
      render();
      return;
    }

    if (target.closest('[data-empty-create]') || target.closest('#btn-home-create')) {
      openSessionModal('create-session', null, btnCreateSession);
      return;
    }

    if (target.closest('#btn-home-browse')) {
      setLayer('sessions');
      return;
    }

    const toggleGroupBtn = target.closest('[data-toggle-group]');
    if (toggleGroupBtn) {
      toggleGroup(state.view, toggleGroupBtn.getAttribute('data-toggle-group'));
      return;
    }

    const treeBtn = target.closest('[data-tree-toggle]');
    if (treeBtn) {
      const id = treeBtn.getAttribute('data-tree-toggle');
      if (state.expandedSessionIds.has(id)) state.expandedSessionIds.delete(id);
      else state.expandedSessionIds.add(id);
      render();
      return;
    }

    const selectBtn = target.closest('[data-select-session]');
    if (selectBtn) {
      const id = selectBtn.getAttribute('data-select-session');
      state.selectedId = id;
      state.selectedProjectId = null;
      setLayer('terminal');
      return;
    }

    const rowMenuBtn = target.closest('[data-row-menu]');
    if (rowMenuBtn) {
      const id = rowMenuBtn.getAttribute('data-row-menu');
      if (state.activePopup === `row:${id}`) {
        closePopups();
        return;
      }
      const session = state.sessions.find((s) => s.session_id === id);
      if (!session) return;
      openAnchoredMenu(rowMenuBtn, `
        <button type="button" class="popup-item" role="menuitem" data-row-action="details" data-sid="${escapeHtml(id)}" data-testid="session-actions-details-${escapeHtml(id)}">
          <svg class="glyph glyph-sm" aria-hidden="true"><use href="#i-info"/></svg><span>Session details</span>
        </button>
        <button type="button" class="popup-item" role="menuitem" data-row-action="edit" data-sid="${escapeHtml(id)}" data-testid="session-actions-edit-${escapeHtml(id)}">
          <svg class="glyph glyph-sm" aria-hidden="true"><use href="#i-edit"/></svg><span>Edit details</span>
        </button>
        <button type="button" class="popup-item" role="menuitem" data-row-action="attach" data-sid="${escapeHtml(id)}" data-testid="session-actions-settings-${escapeHtml(id)}">
          <svg class="glyph glyph-sm" aria-hidden="true"><use href="#i-settings"/></svg><span>Attach settings</span>
        </button>
        <button type="button" class="popup-item" role="menuitem" data-row-action="project" data-sid="${escapeHtml(id)}" data-testid="session-actions-project-${escapeHtml(id)}">
          <svg class="glyph glyph-sm" aria-hidden="true"><use href="#i-folder"/></svg><span>Project…</span>
        </button>
        <div class="popup-sep" role="separator"></div>
        <button type="button" class="popup-item destructive" role="menuitem" data-row-action="kill" data-sid="${escapeHtml(id)}" data-testid="session-actions-kill-${escapeHtml(id)}">
          <svg class="glyph glyph-sm" aria-hidden="true"><use href="#i-trash"/></svg><span>Kill session</span>
        </button>
      `, `row:${id}`);
      return;
    }

    const rowAction = target.closest('[data-row-action]');
    if (rowAction) {
      const act = rowAction.getAttribute('data-row-action');
      const sid = rowAction.getAttribute('data-sid');
      const session = state.sessions.find((s) => s.session_id === sid);
      const trigger = appRoot.querySelector(`[data-row-menu="${CSS.escape(sid)}"]`);
      openSessionModal(act, session, trigger);
      return;
    }

    const sectionToggle = target.closest('[data-toggle-section]');
    if (sectionToggle) {
      const sec = sectionToggle.getAttribute('data-toggle-section');
      state.sections[sec] = !state.sections[sec];
      writeSectionPref(sec, state.sections[sec]);
      render();
      return;
    }

    const resMenuBtn = target.closest('[data-resource-menu]');
    if (resMenuBtn) {
      const res = resMenuBtn.getAttribute('data-resource-menu');
      if (state.activePopup === `res:${res}`) {
        closePopups();
        return;
      }
      const html = res === 'projects'
        ? `<button type="button" class="popup-item" role="menuitem" data-res-action="create-project"><svg class="glyph glyph-sm"><use href="#i-plus"/></svg><span>Create Project</span></button>
           <button type="button" class="popup-item" role="menuitem" data-res-action="refresh-projects"><svg class="glyph glyph-sm"><use href="#i-refresh"/></svg><span>Refresh Projects</span></button>`
        : `<button type="button" class="popup-item" role="menuitem" data-res-action="refresh-agents"><svg class="glyph glyph-sm"><use href="#i-refresh"/></svg><span>Refresh Agents</span></button>`;
      openAnchoredMenu(resMenuBtn, html, `res:${res}`);
      return;
    }

    const resAct = target.closest('[data-res-action]');
    if (resAct) {
      const act = resAct.getAttribute('data-res-action');
      closePopups();
      if (act === 'create-project') openSessionModal('create-project', null, appRoot.querySelector('[data-resource-menu="projects"]'));
      else if (act === 'refresh-projects') triggerRefresh('projects');
      else if (act === 'refresh-agents') triggerRefresh('agents');
      return;
    }

    const openProj = target.closest('[data-open-project]');
    if (openProj) {
      state.selectedProjectId = openProj.getAttribute('data-open-project');
      render();
      return;
    }

    if (target.closest('#btn-project-back')) {
      state.selectedProjectId = null;
      render();
      return;
    }

    if (target.closest('#btn-project-new-session')) {
      openSessionModal('create-session', null, document.getElementById('btn-project-new-session'));
      return;
    }

    if (target.closest('#btn-filter-by-this-project')) {
      if (state.selectedProjectId) {
        state.filters.project = `project:${state.selectedProjectId}`;
        state.selectedProjectId = null;
        render();
      }
      return;
    }

    // Bottom sheet controls
    if (target.id === 'filter-sheet-scrim' || target.closest('#btn-sheet-done') || target.closest('#btn-sheet-apply')) {
      closeFilterSheet(true);
      return;
    }
    if (target.closest('#btn-sheet-refresh')) {
      triggerRefresh('sessions');
      return;
    }
    if (target.closest('#btn-sheet-clear')) {
      state.filters = { project: '', agent: '', status: '' };
      state.relationshipMode = false;
      render();
      renderFilterSheet();
      return;
    }

    // Modal controls
    if (target.hasAttribute('data-modal-scrim') || target.closest('[data-modal-close]')) {
      closeModal(state.activeModal?.triggerEl);
    }
  });

  // Bottom sheet field changes
  sheetLayerEl.addEventListener('change', (e) => {
    const t = e.target;
    if (!(t instanceof HTMLElement)) return;
    if (t.id === 'f-project') state.filters.project = t.value;
    else if (t.id === 'f-agent') state.filters.agent = t.value;
    else if (t.id === 'f-status') state.filters.status = t.value;
    else if (t.id === 'f-sort') state.sort = t.value;
    else if (t.id === 'f-relationships') state.relationshipMode = t.checked;
    render();
    renderFilterSheet();
  });

  // Modal form submissions
  modalLayerEl.addEventListener('submit', (e) => {
    if (!(e.target instanceof HTMLFormElement) || e.target.id !== 'modal-form') return;
    e.preventDefault();
    const modal = state.activeModal;
    if (!modal) return;

    if (modal.mode === 'create-session') {
      const rawName = document.getElementById('m-session-name')?.value.trim();
      const agentId = document.getElementById('m-session-agent')?.value;
      const projectId = document.getElementById('m-session-project')?.value || null;
      if (!rawName || !agentId) return;
      const slug = rawName.toLowerCase().replace(/[^a-z0-9_-]+/g, '-');
      const newId = `${agentId}:${slug}-${state.sessions.length + 1}`;
      const created = {
        session_id: newId,
        instance_id: `inst-${200 + state.sessions.length}`,
        session_name: slug,
        title: rawName !== slug ? rawName : '',
        description: '',
        tags: [],
        agent_id: agentId,
        project_id: projectId,
        foreground_command: 'zsh',
        activity: { state: 'idle', attention: null },
        last_activity: new Date(state.nowMs + 1000).toISOString(),
        parent: null,
      };
      state.sessions.unshift(created);
      state.transcripts.set(newId, [`Connected to ${newId} (zsh)`, `cwd: ~`]);
      state.selectedId = newId;
      state.selectedProjectId = null;
      closeModal();
      setLayer('terminal');
      return;
    }

    if (modal.mode === 'create-project') {
      const name = document.getElementById('m-project-name')?.value.trim();
      if (!name) return;
      const pid = `proj-${name.toLowerCase().replace(/[^a-z0-9]+/g, '-')}-${state.projects.length + 1}`;
      state.projects.push({ project_id: pid, name, source: '', path: `~/workspace/${name.toLowerCase()}` });
      state.sections.projects = true;
      writeSectionPref('projects', true);
      closeModal(modal.triggerEl);
      render();
      return;
    }

    if (modal.mode === 'edit' && modal.session) {
      modal.session.title = document.getElementById('m-edit-title')?.value.trim() || '';
      modal.session.description = document.getElementById('m-edit-desc')?.value.trim() || '';
      closeModal(modal.triggerEl);
      render();
      return;
    }

    if (modal.mode === 'attach') {
      closeModal(modal.triggerEl);
      return;
    }

    if (modal.mode === 'project' && modal.session) {
      modal.session.project_id = document.getElementById('m-bind-project')?.value || null;
      closeModal(modal.triggerEl);
      render();
      return;
    }

    if (modal.mode === 'kill' && modal.session) {
      const typed = document.getElementById('m-kill-confirm')?.value || '';
      if (typed !== modal.session.session_name) {
        const err = document.getElementById('m-kill-err');
        if (err) err.hidden = false;
        return;
      }
      state.sessions = state.sessions.filter((s) => s.session_id !== modal.session.session_id);
      if (state.selectedId === modal.session.session_id) {
        state.selectedId = state.sessions[0]?.session_id || null;
      }
      closeModal();
      render();
    }
  });

  // Escape key dismissal
  document.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape') return;
    if (state.activeModal) {
      e.preventDefault();
      closeModal(state.activeModal.triggerEl);
    } else if (state.filterSheetOpen) {
      e.preventDefault();
      closeFilterSheet(true);
    } else if (state.activePopup) {
      e.preventDefault();
      closePopups();
    } else if (state.searchOpen && document.activeElement === searchInputEl) {
      e.preventDefault();
      state.searchOpen = false;
      state.query = '';
      searchInputEl.value = '';
      render();
      btnSearchToggle.focus();
    }
  });

  // Host pull-to-refresh gesture (#4602: >=64px downward pull at scrollTop === 0)
  let pullContact = null;
  pullHostEl.addEventListener('pointerdown', (e) => {
    if (state.connectionStatus !== 'connected' || state.refreshingSessions) return;
    if (scrollportEl.scrollTop > 0) return;
    if (e.target instanceof Element && e.target.closest('button,input,select')) return;
    pullContact = { id: e.pointerId, startX: e.clientX, startY: e.clientY, locked: null, travel: 0 };
  });

  pullHostEl.addEventListener('pointermove', (e) => {
    if (!pullContact || e.pointerId !== pullContact.id) return;
    const dx = e.clientX - pullContact.startX;
    const dy = e.clientY - pullContact.startY;
    if (!pullContact.locked) {
      if (Math.hypot(dx, dy) < 12) return;
      if (dy > 0 && Math.abs(dy) > Math.abs(dx) * 1.15 && scrollportEl.scrollTop <= 0) {
        pullContact.locked = 'pull';
        pullIndicatorEl.classList.add('dragging');
      } else {
        pullContact = null;
        return;
      }
    }
    if (pullContact.locked === 'pull') {
      pullContact.travel = Math.max(0, dy);
      const h = Math.min(68, pullContact.travel * 0.65);
      pullIndicatorEl.style.height = `${h}px`;
      pullIndicatorEl.setAttribute('data-phase', pullContact.travel >= 64 ? 'armed' : 'pulling');
      pullLabelEl.textContent = pullContact.travel >= 64 ? 'Release to refresh' : 'Pull to refresh';
    }
  });

  function finishPull() {
    if (!pullContact) return;
    const committed = pullContact.locked === 'pull' && pullContact.travel >= 64;
    pullContact = null;
    pullIndicatorEl.classList.remove('dragging');
    if (committed) {
      triggerRefresh('sessions');
    } else if (!state.refreshingSessions) {
      pullIndicatorEl.style.height = '0px';
      pullIndicatorEl.setAttribute('data-phase', 'idle');
    }
  }
  pullHostEl.addEventListener('pointerup', finishPull);
  pullHostEl.addEventListener('pointercancel', finishPull);

  // Spatial horizontal swipe pager (#2724 / #4185: 24px OS guard + 28px work-surface edge band)
  let swipe = null;
  appRoot.addEventListener('pointerdown', (e) => {
    if (state.activeModal || state.filterSheetOpen || state.activePopup) return;
    if (e.target instanceof Element && e.target.closest('button,input,select,textarea,a')) return;
    const rect = appRoot.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const guard = 24;
    const band = 28;
    if (x < guard || x > rect.width - guard) return;
    const inWorkSurface = e.target instanceof Element && Boolean(e.target.closest('[data-swipe-work-surface]'));
    let allowedDir = 'both';
    if (inWorkSurface && state.layer === 'terminal') {
      if (x <= guard + band) allowedDir = 'right';
      else if (x >= rect.width - guard - band) allowedDir = 'left';
      else return;
    }
    swipe = { id: e.pointerId, startX: e.clientX, startY: e.clientY, startTime: performance.now(), locked: null, allowedDir, dx: 0 };
  });

  appRoot.addEventListener('pointermove', (e) => {
    if (!swipe || e.pointerId !== swipe.id) return;
    const dx = e.clientX - swipe.startX;
    const dy = e.clientY - swipe.startY;
    if (!swipe.locked) {
      if (Math.hypot(dx, dy) < 12) return;
      if (Math.abs(dy) > Math.abs(dx) * 0.85) {
        swipe = null;
        return;
      }
      if ((swipe.allowedDir === 'right' && dx < 0) || (swipe.allowedDir === 'left' && dx > 0)) {
        swipe = null;
        return;
      }
      swipe.locked = 'horizontal';
    }

    const width = deviceEl ? deviceEl.clientWidth || state.viewportWidth : state.viewportWidth;
    const workspaceAvailable = getSelectedSession() !== null;
    const idx = state.layer === 'sessions' ? 0 : state.layer === 'terminal' ? 1 : 2;
    const targetIdx = dx > 0 ? idx - 1 : idx + 1;
    const maxIdx = workspaceAvailable ? 2 : 1;

    if (targetIdx < 0 || targetIdx > maxIdx) {
      const damped = Math.sign(dx) * Math.min(24, Math.abs(dx) * 0.18);
      swipe.dx = damped;
      swipe.targetIdx = null;
      swipePreviewEl.hidden = true;
      applyLayerTransforms(damped, true, false);
      return;
    }

    const sign = Math.sign(dx);
    const eff = sign * resistedTravel(Math.abs(dx), width * 0.8, width * 0.92);
    swipe.dx = dx;
    swipe.targetIdx = targetIdx;
    const destName = targetIdx === 0 ? '← Sessions' : targetIdx === 2 ? 'Workspace →' : (workspaceAvailable ? 'Terminal' : 'Home');
    swipePreviewEl.hidden = false;
    swipePreviewEl.textContent = destName;
    applyLayerTransforms(eff, true, false);
  });

  function finishSwipe() {
    if (!swipe) return;
    const cur = swipe;
    swipe = null;
    swipePreviewEl.hidden = true;
    if (cur.locked !== 'horizontal') return;
    const width = deviceEl ? deviceEl.clientWidth || state.viewportWidth : state.viewportWidth;
    const dt = Math.max(1, performance.now() - cur.startTime);
    const vel = Math.abs(cur.dx) / dt;
    const commitThreshold = Math.max(64, width * 0.18);
    const committed = cur.targetIdx !== null && (Math.abs(cur.dx) >= commitThreshold || (Math.abs(cur.dx) >= 40 && vel >= 0.45));
    if (committed) {
      const next = cur.targetIdx === 0 ? 'sessions' : cur.targetIdx === 2 ? 'workspace' : 'terminal';
      state.layer = next;
    }
    render();
    applyLayerTransforms(0, false, true);
  }
  appRoot.addEventListener('pointerup', finishSwipe);
  appRoot.addEventListener('pointercancel', finishSwipe);

  render();
})();
