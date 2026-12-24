(() => {
'use strict';
const root = document.getElementById('timer-product');
const webContent = document.getElementById('web-content');
const appContent = document.getElementById('app-content');
const overlay = document.getElementById('web-overlay');
const appTitle = document.getElementById('app-title');
const webCrumb = document.getElementById('web-crumb');
const toast = document.getElementById('toast');
const sidebarSessions = document.getElementById('web-sidebar-sessions');

const PROVIDER_CAPS = {
  'claude-code': {
    label: 'Claude Code',
    models: ['sonnet-4', 'opus-4'],
    accounts: ['default', 'team-eng'],
    supportsSandbox: true,
    note: 'Supports read_only permission scope, model override, and account ref.'
  },
  codex: {
    label: 'Codex',
    models: ['o4-mini', 'codex-1'],
    accounts: ['default'],
    supportsSandbox: true,
    note: 'Supports workspace_write or read_only sandbox profiles.'
  },
  agy: {
    label: 'Antigravity (agy)',
    models: ['gemini-pro', 'gemini-flash'],
    accounts: ['default', 'workspace-sso'],
    supportsSandbox: false,
    note: 'Uses host workspace permissions; sandbox profile override disabled by provider capability.'
  }
};

const seed = [
  {
    id: 'timer-01',
    name: 'Daily code review',
    owner: 'nession',
    schedule: 'daily',
    time: '09:00',
    tz: 'Asia/Shanghai',
    executorType: 'session',
    executorVersion: 1,
    sessionMode: 'existing_session',
    targetAgent: 'devbox-01',
    targetSession: 'session-review',
    targetInstanceId: 'inst-rev-09a',
    conversationIdentity: 'claude-code · conv-81a2',
    provider: 'claude-code',
    model: 'sonnet-4',
    account: 'default',
    envProfile: 'default',
    sandbox: 'read_only',
    permissionScope: 'read_only',
    template: 'code-review',
    cleanupPolicy: 'retain_always',
    keepSession: true,
    prompt: 'Review open changes against repository principles and summarize findings.',
    placement: 'agent',
    agent: 'devbox-01',
    location: 'devbox-location',
    enabled: true,
    revision: 3,
    epoch: 1,
    nextDue: 'Tomorrow 09:00 Asia/Shanghai',
    offline: 'online_required',
    overlap: 'skip',
    timeoutSec: 300,
    missedSlot: 'skip',
    runs: [
      {
        id: 'run-9102',
        at: 'Today 09:00',
        outcome: 'completed',
        businessResult: 'Reviewed 4 changed files; no blocking issues found.',
        duration: '2m 18s',
        sessionRef: 'devbox-01:session-review@inst-rev-09a',
        managed: false,
        kept: true,
        needsAttention: false,
        possibleEffect: false
      },
      {
        id: 'run-9088',
        at: 'Active · just now',
        outcome: 'running',
        businessResult: 'Waiting for provider turn completion receipt…',
        duration: '14s',
        sessionRef: 'devbox-01:session-review@inst-rev-09a',
        managed: false,
        kept: true,
        needsAttention: false,
        possibleEffect: false
      }
    ]
  },
  {
    id: 'timer-02',
    name: 'Repository health audit',
    owner: 'nession',
    schedule: 'interval',
    time: '01:00',
    tz: 'UTC',
    executorType: 'session',
    executorVersion: 1,
    sessionMode: 'new_session',
    targetAgent: 'macbook-offline',
    targetSession: '',
    targetInstanceId: '',
    conversationIdentity: '',
    provider: 'codex',
    model: 'codex-1',
    account: 'default',
    envProfile: 'ci-readonly',
    sandbox: 'read_only',
    permissionScope: 'read_only',
    template: 'repo-audit',
    cleanupPolicy: 'reclaim_on_success',
    keepSession: false,
    prompt: 'Inspect build/test health in read-only mode and report regressions.',
    placement: 'agent',
    agent: 'macbook-offline',
    location: 'macbook-location',
    enabled: true,
    revision: 1,
    epoch: 1,
    nextDue: 'Pending Agent online · UTC',
    offline: 'online_required',
    overlap: 'skip',
    timeoutSec: 600,
    missedSlot: 'bounded_catch_up',
    runs: []
  },
  {
    id: 'timer-03',
    name: 'Nightly release readiness check',
    owner: 'infrastructure',
    schedule: 'daily',
    time: '23:00',
    tz: 'Asia/Singapore',
    executorType: 'session',
    executorVersion: 1,
    sessionMode: 'new_session',
    targetAgent: 'devbox-01',
    targetSession: 'timer-rel-chk',
    targetInstanceId: 'inst-rel-77c',
    conversationIdentity: 'claude-code · conv-44f0',
    provider: 'claude-code',
    model: 'opus-4',
    account: 'team-eng',
    envProfile: 'staging-ro',
    sandbox: 'read_only',
    permissionScope: 'read_only',
    template: 'release-check',
    cleanupPolicy: 'reclaim_on_success',
    keepSession: false,
    prompt: 'Check release gates, open blockers, and post a concise readiness summary.',
    placement: 'affinity',
    agent: 'devbox-01',
    location: 'devbox-location',
    enabled: false,
    revision: 2,
    epoch: 1,
    nextDue: 'Paused on Server',
    offline: 'offline_allowed',
    overlap: 'skip',
    timeoutSec: 900,
    missedSlot: 'skip',
    runs: [
      {
        id: 'run-8811',
        at: 'Yesterday 23:00',
        outcome: 'unknown',
        businessResult: 'Agent restarted after submission receipt; external effect unknown (no blind retry).',
        duration: '4m 02s',
        sessionRef: 'devbox-01:timer-rel-chk@inst-rel-77c',
        managed: true,
        kept: false,
        needsAttention: true,
        attentionReason: 'Confirm turn state before re-running',
        possibleEffect: true
      }
    ]
  },
  {
    id: 'timer-04',
    name: 'Stale target status check',
    owner: 'nession',
    schedule: 'daily',
    time: '08:30',
    tz: 'Asia/Shanghai',
    executorType: 'session',
    executorVersion: 1,
    sessionMode: 'existing_session',
    targetAgent: 'devbox-01',
    targetSession: 'stale-session',
    targetInstanceId: 'inst-expired-01',
    conversationIdentity: 'agy · conv-expired',
    provider: 'agy',
    model: 'gemini-pro',
    account: 'default',
    envProfile: 'default',
    sandbox: 'read_only',
    permissionScope: 'read_only',
    template: '',
    cleanupPolicy: 'retain_always',
    keepSession: true,
    prompt: 'Summarize remaining items in the target session.',
    placement: 'affinity',
    agent: 'devbox-01',
    location: 'devbox-location',
    enabled: true,
    revision: 1,
    epoch: 1,
    nextDue: 'Blocked · stale instance',
    offline: 'online_required',
    overlap: 'skip',
    timeoutSec: 300,
    missedSlot: 'skip',
    runs: [
      {
        id: 'run-8720',
        at: 'Today 08:30',
        outcome: 'blocked',
        businessResult: 'Target Session instance inst-expired-01 is stale; no fallback session chosen.',
        duration: '0s',
        sessionRef: 'devbox-01:stale-session@inst-expired-01',
        managed: false,
        kept: true,
        needsAttention: false,
        possibleEffect: false
      }
    ]
  }
];

let state = {
  timers: JSON.parse(JSON.stringify(seed)),
  selected: 'timer-01',
  screen: 'list',
  detailTab: 'overview',
  filter: 'all',
  search: '',
  draft: null,
  editId: null,
  error: '',
  macOnline: false,
  empty: false
};

function esc(v) {
  return String(v == null ? '' : v).replace(/[&<>"']/g, c => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'
  }[c]));
}
function timer(id) { return state.timers.find(x => x.id === id); }
function agentFor(t) {
  return t.placement === 'affinity'
    ? (t.location === 'macbook-location' ? 'macbook-offline' : 'devbox-01')
    : t.agent;
}
function isOnline(agent) {
  return agent === 'devbox-01' || (agent === 'macbook-offline' && state.macOnline);
}
function status(t) {
  if (!t.enabled) return { value: 'Paused', kind: '' };
  if (t.sessionMode === 'existing_session' && t.targetSession === 'stale-session') {
    return { value: 'Blocked', kind: 'danger' };
  }
  if (!isOnline(agentFor(t))) return { value: 'Pending · Agent offline', kind: 'warn' };
  return { value: 'Ready', kind: '' };
}
function modeLabel(t) {
  return t.sessionMode === 'existing_session' ? 'Existing Session' : 'New Session';
}
function schedule(t) {
  return t.schedule === 'interval' ? 'Every hour' : t.schedule === 'once' ? 'Once · ' + t.time : 'Every day · ' + t.time;
}
function button(a, label, kind, extra) {
  return '<button type="button" class="t-btn ' + (kind || '') + '" data-action="' + a + '" ' + (extra || '') + '>' + label + '</button>';
}
function nameEl(t) { return '<span class="t-primary">' + esc(t.name) + '</span>'; }
function report() {
  const el = document.getElementById('review-state');
  if (el) el.textContent = 'macbook: ' + (state.macOnline ? 'online' : 'offline') + ' · ' + state.timers.length + ' mock timer definitions';
}
function showToast(s) {
  toast.textContent = s;
  toast.hidden = false;
  clearTimeout(showToast._t);
  showToast._t = setTimeout(() => { toast.hidden = true; }, 3200);
}
function outcomeBadge(outcome) {
  const map = {
    completed: ['', 'completed'],
    running: ['warn', 'running'],
    cancelled: ['', 'cancelled'],
    failed: ['danger', 'failed'],
    blocked: ['danger', 'blocked'],
    unknown: ['warn', 'unknown · check effect']
  };
  const info = map[outcome] || ['', outcome];
  return '<span class="t-status ' + info[0] + '">' + esc(info[1]) + '</span>';
}

function renderSidebarSessions() {
  if (!sidebarSessions) return;
  const hasAttention = state.timers.some(t => t.runs.some(r => r.needsAttention && r.outcome === 'unknown'));
  const rows = [
    '<button class="t-side-row selected" type="button" data-action="session"><span>◉ &nbsp; Review workspace</span></button>',
    '<button class="t-side-row t-side-row-meta" type="button" data-action="detail" data-id="timer-03"><span>◯ &nbsp; timer-rel-chk</span><span class="t-badge-origin">Timer</span>' +
      (hasAttention ? '<span class="t-badge-attn" title="Human blocker: confirm unknown turn state">Needs attention</span>' : '') +
      '</button>',
    '<button class="t-side-row" type="button" data-action="session"><span>◯ &nbsp; Local terminal</span></button>'
  ];
  sidebarSessions.innerHTML = rows.join('');
}

function renderList() {
  const list = state.empty ? [] : state.timers.filter(t => {
    const matchFilter = state.filter === 'all'
      || (state.filter === 'nession' && t.owner === 'nession')
      || (state.filter === 'pending' && status(t).value.startsWith('Pending'))
      || (state.filter === 'existing' && t.sessionMode === 'existing_session')
      || (state.filter === 'new' && t.sessionMode === 'new_session');
    const q = state.search.toLowerCase();
    const matchSearch = (t.name + ' ' + t.owner + ' ' + t.executorType + ' ' + modeLabel(t) + ' ' + t.provider).toLowerCase().includes(q);
    return matchFilter && matchSearch;
  });

  const rows = list.map(t => {
    const s = status(t);
    return '<button type="button" class="t-resource-row" data-action="detail" data-id="' + esc(t.id) + '">' +
      '<div>' + nameEl(t) + '<div class="t-secondary">' + esc(t.owner) + ' · session v' + t.executorVersion + ' · ' + esc(modeLabel(t)) + ' (' + esc(t.provider) + ')</div></div>' +
      '<div class="t-meta-col">' + esc(schedule(t)) + '<div class="t-secondary">' + esc(t.tz) + '</div></div>' +
      '<div class="t-meta-col">' + esc(agentFor(t)) + '</div>' +
      '<div style="display:flex;align-items:center;gap:8px"><span class="t-status ' + s.kind + '">' + esc(s.value) + '</span><span class="t-arrow">›</span></div></button>';
  }).join('');

  const h = '<div class="t-row-between t-content-head"><div><h1 class="t-page-title">Timers</h1><p class="t-page-desc">Server-owned schedules bound to versioned <code>session</code> v1 Executor. No script editor in P0.</p></div>' + button('new', '＋ New Timer', 'primary') + '</div>';
  const bar = '<div class="t-toolbar"><input class="t-input t-search" id="timer-search" aria-label="Search Timers" placeholder="Search timers…" value="' + esc(state.search) + '">' +
    '<select id="timer-filter" class="t-select t-filter" aria-label="Filter Timers">' +
    '<option value="all"' + (state.filter === 'all' ? ' selected' : '') + '>All timers</option>' +
    '<option value="existing"' + (state.filter === 'existing' ? ' selected' : '') + '>Existing Session</option>' +
    '<option value="new"' + (state.filter === 'new' ? ' selected' : '') + '>New Session</option>' +
    '<option value="nession"' + (state.filter === 'nession' ? ' selected' : '') + '>Project: nession</option>' +
    '<option value="pending"' + (state.filter === 'pending' ? ' selected' : '') + '>Pending</option>' +
    '</select></div>';
  const foot = '<div class="t-section"><div class="t-row-between"><div><h3 style="margin:0">Agent realizations</h3><p class="t-secondary">Inspect assigned instances, probed SchedulerProvider, and registered Executors.</p></div>' + button('agent', 'View Agent →') + '</div></div>';
  return h + bar + (list.length ? '<div class="t-resource-list">' + rows + '</div>' :
    '<div class="t-empty"><h3>' + (state.search ? 'No timers match your search' : 'Create a Timer') + '</h3><p>' +
    (state.search ? 'Change your search or clear the filter.' : 'Bind a session v1 Executor and assign an Agent.') + '</p></div>') + foot;
}

function runRows(t) {
  if (!t.runs.length) {
    return '<p class="t-page-desc">No runs yet. The assigned Agent has not reported any Run records.</p>';
  }
  return t.runs.map(r => {
    const canCancel = r.outcome === 'running';
    const canKeep = r.managed && !r.kept;
    return '<div class="t-run-card">' +
      '<div class="t-row-between">' +
        '<div><strong>' + esc(r.id) + '</strong> · ' + outcomeBadge(r.outcome) +
          (r.possibleEffect ? ' <span class="t-pill">possible external effect</span>' : '') +
          (r.needsAttention ? ' <span class="t-badge-attn">Needs attention</span>' : '') +
        '</div>' +
        '<span class="t-secondary">' + esc(r.at) + ' · ' + esc(r.duration) + '</span>' +
      '</div>' +
      '<div class="t-secondary"><strong>Business result:</strong> ' + esc(r.businessResult) + '</div>' +
      '<div class="t-secondary"><strong>Linked Session:</strong> <code>' + esc(r.sessionRef) + '</code>' +
        (r.managed ? (r.kept ? ' · management detached (kept)' : ' · Timer-managed (auto-reclaim on confirmed success)') : ' · borrowed existing Session (never auto-reclaimed)') +
      '</div>' +
      (canCancel || canKeep ? '<div class="t-inline-actions" style="margin-top:8px">' +
        (canCancel ? button('cancel-run', 'Cancel run', 'danger', 'data-run-id="' + esc(r.id) + '"') : '') +
        (canKeep ? button('keep-session', 'Keep Session', '', 'data-run-id="' + esc(r.id) + '"') : '') +
      '</div>' : '') +
    '</div>';
  }).join('');
}

function detail() {
  const t = timer(state.selected);
  if (!t) return renderList();
  const s = status(t);
  const caps = PROVIDER_CAPS[t.provider] || PROVIDER_CAPS['claude-code'];
  const top = '<div class="t-detail-top">' + (root.dataset.mode === 'app' ? '' : '<button type="button" class="t-link" data-action="list">← All Timers</button>') +
    '<div class="t-row-between"><div>' + nameEl(t) + '<div class="t-secondary">' + esc(t.owner) + ' · ' + esc(t.id) + ' · executor: <code>' + esc(t.executorType) + ' v' + t.executorVersion + '</code></div></div><span class="t-status ' + s.kind + '">' + esc(s.value) + '</span></div></div>';
  const banner = s.value === 'Ready' ? '' : '<div class="t-banner ' + s.kind + '">' +
    (s.value.startsWith('Pending')
      ? 'Server saved desired revision r' + t.revision + '. ' + esc(agentFor(t)) + ' is offline; local scheduler installation is Pending (not Ready).'
      : s.value === 'Blocked'
        ? 'Target Session instance ' + esc(t.targetInstanceId || t.targetSession) + ' is stale or missing. Fail-closed: no fallback Session chosen.'
        : 'Timer is paused on Server. Assigned Agent reconciles disabled state.') + '</div>';
  const actions = '<div class="t-inline-actions">' +
    button('edit', 'Edit') +
    button('toggle', t.enabled ? 'Pause' : 'Resume') +
    button('run', 'Run now', '', s.value === 'Ready' ? '' : 'disabled title="A ready target is required"') +
    button('delete', 'Delete', 'danger') +
  '</div>';
  const tabs = '<div class="t-detail-tabs">' +
    '<button type="button" class="t-tab ' + (state.detailTab === 'overview' ? 'active' : '') + '" data-action="tab-overview">Overview</button>' +
    '<button type="button" class="t-tab ' + (state.detailTab === 'runs' ? 'active' : '') + '" data-action="tab-runs">Runs (' + t.runs.length + ')</button>' +
  '</div>';
  const obs = '<div class="t-grid-facts">' +
    '<div class="t-fact"><label>Next due</label><div>' + esc(t.nextDue) + '</div></div>' +
    '<div class="t-fact"><label>Schedule</label><div>' + esc(schedule(t)) + ' · ' + esc(t.tz) + '</div></div>' +
    '<div class="t-fact"><label>Executor</label><div><code>session v1</code> · ' + esc(modeLabel(t)) + '</div></div>' +
    '<div class="t-fact"><label>Provider</label><div>' + esc(caps.label) + (t.model ? ' · ' + esc(t.model) : '') + '</div></div>' +
    '<div class="t-fact"><label>Permission / cleanup</label><div>' + esc(t.permissionScope) + ' · ' + esc(t.sessionMode === 'existing_session' ? 'never auto-reclaim' : t.cleanupPolicy) + '</div></div>' +
    '<div class="t-fact"><label>Desired vs Observed</label><div>r' + t.revision + ' desired · ' + (s.value === 'Ready' ? 'r' + t.revision + ' observed' : esc(s.value)) + '</div></div>' +
  '</div>';
  const targetLine = t.sessionMode === 'existing_session'
    ? esc(t.targetAgent + ':' + t.targetSession + '@' + (t.targetInstanceId || 'unverified')) + (t.conversationIdentity ? ' (' + esc(t.conversationIdentity) + ')' : '')
    : 'Template: ' + esc(t.template || 'default') + ' · env: ' + esc(t.envProfile || 'default') + ' · sandbox: ' + esc(caps.supportsSandbox ? t.sandbox : 'provider-managed');
  const advanced = '<details class="t-section"><summary style="cursor:pointer;font-weight:600">Deployment &amp; provider diagnostics</summary><div class="t-grid-facts">' +
    '<div class="t-fact"><label>Assignment / epoch</label><div>' + esc(agentFor(t)) + ' · epoch ' + t.epoch + '</div></div>' +
    '<div class="t-fact"><label>Scheduler provider</label><div>' + esc(agentFor(t) === 'devbox-01' ? 'systemd (user)' : 'launchd (user)') + (s.value === 'Ready' ? ' · available' : ' · unconfirmed') + '</div></div>' +
    '<div class="t-fact"><label>Execution policy</label><div>' + esc(t.offline) + ' · overlap: ' + esc(t.overlap) + ' · timeout: ' + t.timeoutSec + 's</div></div>' +
    '<div class="t-fact"><label>Target binding</label><div>' + targetLine + '</div></div>' +
    '<div class="t-fact"><label>Exactly-once</label><div>Not guaranteed (<code>unknown</code> retained on ambiguous exit)</div></div>' +
    '<div class="t-fact"><label>Logs</label><div>Raw logs retained locally on Agent (0600); sanitized summary on Server</div></div>' +
  '</div></details>';
  return top + banner + actions + tabs + (state.detailTab === 'runs'
    ? '<div class="t-section"><h3>Execution history (outcome vs business result)</h3>' + runRows(t) + '</div>'
    : '<div class="t-section"><h3>Definition and current realization</h3>' + obs + '</div>' + advanced + '<div class="t-section"><h3>Recent runs</h3>' + runRows(t) + '</div>');
}

function agentDetails() {
  const list = state.timers.filter(t => agentFor(t) === 'devbox-01');
  return (root.dataset.mode === 'app' ? '' : '<button class="t-link" type="button" data-action="list">← All Timers</button>') +
    '<div class="t-row-between t-content-head"><div><h1 class="t-page-title">devbox-01</h1><p class="t-page-desc">Assigned realizations only · Linux · user systemd</p></div><span class="t-status">Connected</span></div>' +
    '<div class="t-grid-facts">' +
      '<div class="t-fact"><label>Scheduler provider</label><div><code>systemd</code> (user) · available</div></div>' +
      '<div class="t-fact"><label>Registered Executor</label><div><code>session v1</code> · available (no shell executor in P0)</div></div>' +
      '<div class="t-fact"><label>Installed realizations</label><div>' + list.filter(t => status(t).value === 'Ready').length + ' ready / ' + list.length + ' assigned</div></div>' +
      '<div class="t-fact"><label>Capabilities</label><div>survives_agent_restart=true · linger=false (mock)</div></div>' +
    '</div>' +
    '<div class="t-section"><h3>Assigned Timers (read-only projection)</h3>' +
      list.map(t => {
        const s = status(t);
        return '<div class="t-agent-row"><div>' + nameEl(t) + '<div class="t-secondary">' + esc(schedule(t)) + ' · ' + esc(modeLabel(t)) + '</div></div><span class="t-status ' + s.kind + '">' + esc(s.value) + '</span></div>';
      }).join('') +
    '</div>' +
    '<div class="t-banner">AgentDetail reports only assigned realizations and probed providers/executors. Timer definitions remain Server-owned.</div>';
}

function options(items, current) {
  return items.map(x => '<option value="' + esc(x[0]) + '"' + (current === x[0] ? ' selected' : '') + '>' + esc(x[1]) + '</option>').join('');
}
function field(id, label, value, help) {
  return '<label class="t-field"><span>' + label + '</span><input id="' + id + '" class="t-input" value="' + esc(value) + '" ' + (id === 'draft-name' ? 'required maxlength="80"' : '') + '>' + (help ? '<div class="t-hint">' + help + '</div>' : '') + '</label>';
}

function formBody() {
  const d = state.draft;
  if (!d) return '';
  const caps = PROVIDER_CAPS[d.provider] || PROVIDER_CAPS['claude-code'];
  const scheduleOptions = [['daily', 'Daily'], ['interval', 'Every hour'], ['once', 'Once']];
  const placementOptions = [['agent', 'Specific Agent'], ['affinity', 'Project Location affinity']];
  const tzOptions = [['Asia/Shanghai', 'Asia/Shanghai'], ['Asia/Singapore', 'Asia/Singapore'], ['UTC', 'UTC']];
  const providerOptions = Object.keys(PROVIDER_CAPS).map(k => [k, PROVIDER_CAPS[k].label]);
  const modelOptions = caps.models.map(m => [m, m]);
  const accountOptions = caps.accounts.map(a => [a, a]);

  const executorFields = d.sessionMode === 'existing_session'
    ? '<div class="t-form-cols">' +
        field('draft-target-session', 'Existing Session name', d.targetSession, 'Exact target; never auto-reclaimed.') +
        field('draft-target-instance', 'Pinned instance_id', d.targetInstanceId, 'Stale instance fails closed.') +
      '</div>' +
      '<div class="t-hint">Existing Session mode sends one prompt per slot only when idle and not manually controlled.</div>'
    : '<div class="t-form-cols">' +
        '<label class="t-field"><span>Provider</span><select class="t-select" id="draft-provider">' + options(providerOptions, d.provider) + '</select></label>' +
        '<label class="t-field"><span>Model</span><select class="t-select" id="draft-model">' + options(modelOptions, d.model) + '</select></label>' +
      '</div>' +
      '<div class="t-form-cols">' +
        '<label class="t-field"><span>Account ref</span><select class="t-select" id="draft-account">' + options(accountOptions, d.account) + '</select></label>' +
        field('draft-template', 'Workspace template', d.template, '') +
      '</div>' +
      '<div class="t-form-cols">' +
        '<label class="t-field"><span>Permission scope</span><select class="t-select" id="draft-perm">' + options([['read_only', 'read_only (enforced)'], ['workspace_write', 'workspace_write']], d.permissionScope) + '</select></label>' +
        '<label class="t-field"><span>Sandbox</span><select class="t-select" id="draft-sandbox"' + (caps.supportsSandbox ? '' : ' disabled') + '>' + options([['read_only', 'read_only'], ['workspace_write', 'workspace_write']], d.sandbox) + '</select></label>' +
      '</div>' +
      '<label class="t-field"><span>Cleanup policy</span><select class="t-select" id="draft-cleanup">' + options([['reclaim_on_success', 'Reclaim on confirmed success'], ['retain_always', 'Always retain Session']], d.cleanupPolicy) + '</select></label>' +
      '<div class="t-hint">' + esc(caps.note) + '</div>';

  return '<form class="t-form" id="timer-form" novalidate><div class="t-form-body">' +
    '<div class="t-form-section"><h3>Basics</h3>' +
      field('draft-name', 'Name', d.name, 'Server-owned Timer definition; revisions use CAS.') +
      '<label class="t-field"><span>Owner</span><select class="t-select" id="draft-owner">' + options([['nession', 'Project · nession'], ['infrastructure', 'Project · infrastructure']], d.owner) + '</select></label>' +
    '</div>' +
    '<div class="t-form-section"><h3>Schedule</h3>' +
      '<div class="t-form-cols"><label class="t-field"><span>Frequency</span><select class="t-select" id="draft-schedule">' + options(scheduleOptions, d.schedule) + '</select></label>' +
      '<label class="t-field"><span>Time (HH:MM)</span><input class="t-input" id="draft-time" value="' + esc(d.time) + '" placeholder="09:00"></label></div>' +
      '<label class="t-field"><span>Timezone</span><select class="t-select" id="draft-tz">' + options(tzOptions, d.tz) + '</select></label>' +
    '</div>' +
    '<div class="t-form-section"><h3>Executor · <code>session v1</code></h3>' +
      '<label class="t-field"><span>Registered Executor</span><select class="t-select" id="draft-executor" disabled><option value="session:1" selected>session · v1 (P0 only — no generic script editor)</option></select></label>' +
      '<label class="t-field"><span>Session mode</span><select class="t-select" id="draft-mode">' + options([['existing_session', 'Existing Session (borrow & prompt)'], ['new_session', 'New Session (Run-owned managed lifecycle)']], d.sessionMode) + '</select></label>' +
      executorFields +
      '<label class="t-field"><span>Prompt</span><textarea class="t-textarea" id="draft-prompt" placeholder="Instruction sent to the Session (not a security boundary)">' + esc(d.prompt) + '</textarea></label>' +
    '</div>' +
    '<div class="t-form-section"><h3>Placement</h3>' +
      '<label class="t-field"><span>Selection mode</span><select class="t-select" id="draft-placement">' + options(placementOptions, d.placement) + '</select></label>' +
      (d.placement === 'agent'
        ? '<label class="t-field"><span>Agent</span><select class="t-select" id="draft-agent">' + options([['devbox-01', 'devbox-01 · Linux / systemd'], ['macbook-offline', 'macbook-offline · macOS / launchd']], d.agent) + '</select></label>'
        : '<label class="t-field"><span>Project Location</span><select class="t-select" id="draft-location">' + options([['devbox-location', 'nession · devbox location'], ['macbook-location', 'nession · macbook location']], d.location) + '</select></label>') +
      '<div class="t-banner ' + (isOnline(agentFor(d)) ? '' : 'warn') + '">Resolved Agent: <strong>' + esc(agentFor(d)) + '</strong> · ' +
        (isOnline(agentFor(d)) ? 'Connected; realization will be reconciled after save.' : 'Offline; saves as Pending on Server with no fallback.') + '</div>' +
    '</div>' +
    '<details class="t-form-section"><summary style="cursor:pointer;font-weight:600">Execution &amp; offline policy</summary>' +
      '<div class="t-form-cols">' +
        '<label class="t-field"><span>Connectivity mode</span><select id="draft-offline" class="t-select">' + options([['online_required', 'online_required'], ['offline_allowed', 'offline_allowed (bounded lease)']], d.offline || 'online_required') + '</select></label>' +
        '<label class="t-field"><span>Overlap</span><select id="draft-overlap" class="t-select">' + options([['skip', 'skip (default)'], ['queue', 'queue (bounded)']], d.overlap || 'skip') + '</select></label>' +
      '</div>' +
      '<div class="t-form-cols">' +
        '<label class="t-field"><span>Missed slot</span><select id="draft-missed" class="t-select">' + options([['skip', 'skip'], ['bounded_catch_up', 'bounded_catch_up']], d.missedSlot || 'skip') + '</select></label>' +
        '<label class="t-field"><span>Timeout (seconds)</span><input class="t-input" id="draft-timeout" value="' + esc(d.timeoutSec || 300) + '"></label>' +
      '</div>' +
    '</details>' +
    (state.error ? '<p class="t-error" role="alert">' + esc(state.error) + '</p>' : '') +
    '</div><div class="t-form-footer">' + (root.dataset.mode === 'app' ? '' : button('cancel', 'Cancel')) + '<button class="t-btn primary" type="submit">' + (state.editId ? 'Save changes' : 'Create Timer') + '</button></div></form>';
}

function confirmation() {
  const t = timer(state.selected);
  return '<div><h1 class="t-page-title">Delete Timer</h1><p class="t-confirm-copy">Delete <strong>' + esc(t ? t.name : 'Timer') + '</strong>? The Server will commit a durable deletion tombstone and advance epoch.</p><div class="t-stacked-actions">' + (root.dataset.mode === 'app' ? '' : button('cancel-delete', 'Cancel')) + button('confirm-delete', 'Delete Timer', 'danger') + '</div></div>';
}
function terminalView() {
  return '<div class="t-terminal-preview"><div class="t-terminal-path">~/nession · devbox-01</div><pre>~/nession $ cargo test&#10;running 84 tests&#10;test result: ok&#10;&#10;~/nession $ ▋</pre>' + button('workspace', 'Open Workspace') + '</div>';
}

function render() {
  renderSidebarSessions();
  const mobile = root.dataset.mode === 'app';
  const terminalPane = document.getElementById('web-terminal-pane');
  if (terminalPane) terminalPane.hidden = mobile || state.screen !== 'terminal';
  const workspacePane = document.querySelector('.t-workspace-panel');
  if (workspacePane) workspacePane.hidden = state.screen === 'terminal';
  const appDock = document.querySelector('.t-app-bottom');
  if (appDock) appDock.hidden = state.screen === 'form' || state.screen === 'confirm' || state.screen === 'terminal';
  const content = state.screen === 'terminal' ? terminalView()
    : state.screen === 'list' ? renderList()
    : state.screen === 'detail' ? detail()
    : state.screen === 'agent' ? agentDetails()
    : state.screen === 'confirm' ? confirmation()
    : formBody();
  webContent.innerHTML = mobile ? '' : content;
  appContent.innerHTML = mobile ? content : '';
  if (mobile) {
    appTitle.textContent = state.screen === 'form' ? (state.editId ? 'Edit Timer' : 'New Timer')
      : state.screen === 'detail' ? 'Timer details'
      : state.screen === 'agent' ? 'Agent details'
      : state.screen === 'confirm' ? 'Delete Timer'
      : state.screen === 'terminal' ? 'Terminal'
      : 'Timers';
  }
  webCrumb.textContent = state.screen === 'detail' ? 'Timer details'
    : state.screen === 'agent' ? 'Agent details'
    : state.screen === 'form' ? (state.editId ? 'Edit Timer' : 'New Timer')
    : 'Timers';
  overlay.hidden = true;
  overlay.innerHTML = '';
  if (!mobile && (state.screen === 'form' || state.screen === 'confirm')) {
    webContent.innerHTML = state.screen === 'form' ? renderList() : detail();
    overlay.hidden = false;
    overlay.innerHTML = '<section class="t-dialog" role="dialog" aria-modal="true" aria-label="' +
      (state.screen === 'confirm' ? 'Delete Timer' : state.editId ? 'Edit Timer' : 'New Timer') +
      '"><div class="t-dialog-title"><h2>' +
      (state.screen === 'confirm' ? 'Delete Timer' : state.editId ? 'Edit Timer' : 'New Timer') +
      '</h2><button type="button" class="t-icon" data-action="cancel" aria-label="Close">×</button></div>' +
      (state.screen === 'form' ? formBody() : '<div class="t-form-body">' + confirmation() + '</div>') + '</section>';
  }
  report();
}

function openForm(edit) {
  const t = edit ? timer(state.selected) : null;
  state.editId = t ? t.id : null;
  state.draft = t ? JSON.parse(JSON.stringify(t)) : {
    id: '', name: '', owner: 'nession', schedule: 'daily', time: '09:00', tz: 'Asia/Shanghai',
    executorType: 'session', executorVersion: 1, sessionMode: 'new_session',
    targetAgent: 'devbox-01', targetSession: '', targetInstanceId: '', conversationIdentity: '',
    provider: 'claude-code', model: 'sonnet-4', account: 'default', envProfile: 'default',
    sandbox: 'read_only', permissionScope: 'read_only', template: 'default',
    cleanupPolicy: 'reclaim_on_success', keepSession: false, prompt: '',
    placement: 'agent', agent: 'devbox-01', location: 'devbox-location',
    enabled: true, revision: 0, epoch: 1, nextDue: 'Pending reconciliation',
    offline: 'online_required', overlap: 'skip', timeoutSec: 300, missedSlot: 'skip', runs: []
  };
  state.error = '';
  state.screen = 'form';
  render();
}
function back() {
  if (state.screen === 'form') { state.screen = state.editId ? 'detail' : 'list'; state.draft = null; }
  else if (state.screen === 'confirm') { state.screen = 'detail'; }
  else if (state.screen === 'list') { state.screen = 'terminal'; }
  else state.screen = 'list';
  render();
}
function save() {
  const d = state.draft;
  if (!d) return;
  d.name = d.name.trim();
  if (!d.name) { state.error = 'Name is required.'; render(); return; }
  if (!/^([01]\d|2[0-3]):[0-5]\d$/.test(d.time)) { state.error = 'Enter a valid time, e.g. 09:00.'; render(); return; }
  if (!d.prompt.trim()) { state.error = 'Prompt is required for session v1.'; render(); return; }
  if (d.sessionMode === 'existing_session') {
    if (!d.targetSession.trim() || !d.targetInstanceId.trim()) {
      state.error = 'Existing Session mode requires exact session name and instance_id.';
      render();
      return;
    }
    if (d.targetSession === 'stale-session') {
      state.error = 'Target Session instance is stale or missing. No fallback chosen.';
      render();
      return;
    }
    d.cleanupPolicy = 'retain_always';
  }
  if (d.placement === 'affinity' && d.owner !== 'nession') {
    state.error = 'This owner has no matching Project Location to resolve.';
    render();
    return;
  }
  d.nextDue = isOnline(agentFor(d)) ? schedule(d) + ' · ' + d.tz : 'Pending Agent online · ' + d.tz;
  if (state.editId) {
    const old = timer(state.editId);
    d.id = old.id;
    d.revision = old.revision + 1;
    d.runs = old.runs;
    state.timers = state.timers.map(x => x.id === d.id ? d : x);
    state.selected = d.id;
    showToast('Desired revision r' + d.revision + ' saved on Server (mock).');
  } else {
    d.id = 'timer-' + String(Date.now()).slice(-5);
    d.revision = 1;
    d.runs = [];
    state.timers.unshift(d);
    state.selected = d.id;
    showToast('Timer saved on Server · ' + status(d).value);
  }
  state.draft = null;
  state.editId = null;
  state.screen = 'detail';
  render();
}
function runNow() {
  const t = timer(state.selected);
  if (!t || status(t).value !== 'Ready') return;
  const rid = 'run-' + String(Date.now()).slice(-4);
  const managed = t.sessionMode === 'new_session';
  t.runs.unshift({
    id: rid,
    at: 'Just now',
    outcome: 'completed',
    businessResult: 'Simulated session v1 turn completed (mock).',
    duration: '4s',
    sessionRef: agentFor(t) + ':' + (managed ? 'timer-' + rid : t.targetSession) + '@' + (managed ? 'inst-' + rid : t.targetInstanceId),
    managed,
    kept: !managed,
    needsAttention: false,
    possibleEffect: false
  });
  state.detailTab = 'runs';
  showToast('Simulated Run completed (no actual Coding Agent invoked).');
  render();
}
function action(a, el) {
  const id = el.dataset.id;
  const runId = el.dataset.runId;
  if (a === 'new') { openForm(false); return; }
  if (a === 'edit') { openForm(true); return; }
  if (a === 'cancel' || a === 'app-back') { back(); return; }
  if (a === 'list' || a === 'workspace') { state.screen = 'list'; state.search = ''; state.filter = 'all'; render(); return; }
  if (a === 'detail') { state.selected = id; state.screen = 'detail'; state.detailTab = 'overview'; render(); return; }
  if (a === 'agent') { state.screen = 'agent'; render(); return; }
  if (a === 'tab-overview') { state.detailTab = 'overview'; render(); return; }
  if (a === 'tab-runs') { state.detailTab = 'runs'; render(); return; }
  if (a === 'toggle') {
    const t = timer(state.selected);
    if (!t) return;
    t.enabled = !t.enabled;
    t.revision += 1;
    t.nextDue = t.enabled ? (isOnline(agentFor(t)) ? schedule(t) + ' · ' + t.tz : 'Pending Agent online · ' + t.tz) : 'Paused on Server';
    showToast(t.enabled ? 'Resume saved on Server (r' + t.revision + ')' : 'Pause saved on Server (r' + t.revision + ')');
    render();
    return;
  }
  if (a === 'run') { runNow(); return; }
  if (a === 'cancel-run') {
    const t = timer(state.selected);
    const r = t && t.runs.find(x => x.id === runId);
    if (r && r.outcome === 'running') {
      r.outcome = 'cancelled';
      r.businessResult = 'Cancellation confirmed by mock runtime.';
      showToast('Run ' + runId + ' cancelled.');
      render();
    }
    return;
  }
  if (a === 'keep-session') {
    const t = timer(state.selected);
    const r = t && t.runs.find(x => x.id === runId);
    if (r) {
      r.kept = true;
      r.needsAttention = false;
      t.keepSession = true;
      showToast('Session detached from auto-reclaim (keep_session=true).');
      render();
    }
    return;
  }
  if (a === 'delete') { state.screen = 'confirm'; render(); return; }
  if (a === 'cancel-delete') { state.screen = 'detail'; render(); return; }
  if (a === 'confirm-delete') {
    state.timers = state.timers.filter(t => t.id !== state.selected);
    state.screen = 'list';
    showToast('Deletion tombstone saved on Server (mock).');
    render();
    return;
  }
  if (a === 'collapse') { document.querySelector('.t-sidebar').classList.toggle('compact'); return; }
  if (a === 'terminal') { state.screen = 'terminal'; render(); return; }
  if (a === 'session' || a === 'project' || a === 'new-session') {
    showToast('Context entry only; no Session or Project is created in this mock.');
  }
}
function syncDraft(key, value) {
  if (!state.draft) return;
  const m = {
    'draft-name': 'name', 'draft-owner': 'owner', 'draft-schedule': 'schedule',
    'draft-time': 'time', 'draft-tz': 'tz', 'draft-mode': 'sessionMode',
    'draft-target-session': 'targetSession', 'draft-target-instance': 'targetInstanceId',
    'draft-provider': 'provider', 'draft-model': 'model', 'draft-account': 'account',
    'draft-template': 'template', 'draft-perm': 'permissionScope', 'draft-sandbox': 'sandbox',
    'draft-cleanup': 'cleanupPolicy', 'draft-prompt': 'prompt',
    'draft-placement': 'placement', 'draft-agent': 'agent', 'draft-location': 'location',
    'draft-offline': 'offline', 'draft-overlap': 'overlap', 'draft-missed': 'missedSlot',
    'draft-timeout': 'timeoutSec'
  };
  if (m[key]) state.draft[m[key]] = value;
  if (key === 'draft-provider') {
    const caps = PROVIDER_CAPS[value] || PROVIDER_CAPS['claude-code'];
    state.draft.model = caps.models[0];
    state.draft.account = caps.accounts[0];
  }
}
root.addEventListener('click', e => {
  const el = e.target.closest('[data-action]');
  if (!el) return;
  e.preventDefault();
  action(el.dataset.action, el);
});
root.addEventListener('input', e => {
  if (e.target.id === 'timer-search') {
    state.search = e.target.value;
    const pos = e.target.selectionStart;
    render();
    const i = document.getElementById('timer-search');
    if (i) { i.focus(); i.setSelectionRange(pos, pos); }
    return;
  }
  syncDraft(e.target.id, e.target.value);
});
root.addEventListener('change', e => {
  if (e.target.id === 'timer-filter') { state.filter = e.target.value; render(); return; }
  syncDraft(e.target.id, e.target.value);
  if (['draft-placement', 'draft-agent', 'draft-location', 'draft-owner', 'draft-schedule', 'draft-mode', 'draft-provider'].includes(e.target.id)) {
    render();
  }
});
root.addEventListener('submit', e => {
  if (e.target.id === 'timer-form') { e.preventDefault(); save(); }
});
document.getElementById('review-root').addEventListener('np:resize', e => {
  root.dataset.mode = e.detail.width <= 500 ? 'app' : 'web';
  render();
});
document.querySelectorAll('[data-review-action]').forEach(b => b.addEventListener('click', () => {
  if (b.dataset.reviewAction === 'online') state.macOnline = true;
  if (b.dataset.reviewAction === 'offline') state.macOnline = false;
  if (b.dataset.reviewAction === 'empty') state.empty = !state.empty;
  showToast('Mock infrastructure state updated');
  render();
}));
render();
})();
