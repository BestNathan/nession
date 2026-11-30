'use strict';

/* Synthetic fixtures only. Nothing here contacts a Server, Agent or tmux. */
const I = {
  coordinator: '11111111-1111-4111-8111-111111111111',
  developer: '22222222-2222-4222-8222-222222222222',
  docs: '33333333-3333-4333-8333-333333333333',
  reviewer: '44444444-4444-4444-8444-444444444444',
  orphan: '55555555-5555-4555-8555-555555555555',
  retired: '66666666-6666-4666-8666-666666666666',
  scratch: '77777777-7777-4777-8777-777777777777',
  api: '88888888-8888-4888-8888-888888888888',
  successor: '99999999-9999-4999-8999-999999999999',
};

const BASE = [
  { key: 'coordinator', agent: 'mac-agent', name: 'coordinator', instance: I.coordinator,
    title: 'Release coordination', workload: 'claude', age: '2m', group: 'Today', parent: null },
  { key: 'developer', agent: 'k8s-agent', name: 'developer', instance: I.developer,
    title: 'Implement #4729', workload: 'claude', age: '14m', group: 'Today',
    parent: { session_id: 'mac-agent:coordinator', instance_id: I.coordinator } },
  { key: 'reviewer', agent: 'k8s-agent', name: 'reviewer', instance: I.reviewer,
    title: 'Review the contract', workload: 'claude', age: '1h', group: 'Today',
    parent: { session_id: 'k8s-agent:developer', instance_id: I.developer } },
  { key: 'docs', agent: 'mac-agent', name: 'docs', instance: I.docs,
    title: 'Session docs pass', workload: 'zsh', age: '3h', group: 'Today',
    parent: { session_id: 'mac-agent:coordinator', instance_id: I.coordinator } },
  { key: 'api', agent: 'k8s-agent', name: 'api', instance: I.api,
    title: 'Protocol negative tests', workload: 'codex', age: '5h', group: 'Today',
    parent: { session_id: 'k8s-agent:developer', instance_id: I.developer } },
  { key: 'solo', agent: 'mac-agent', name: 'scratch', instance: I.scratch,
    title: 'Independent exploration', workload: 'bash', age: '1d', group: 'Previous 7 days', parent: null },
  { key: 'orphan', agent: 'win-agent', name: 'orphan-report', instance: I.orphan,
    title: 'Legacy report run', workload: 'bash', age: '2d', group: 'Previous 7 days',
    parent: { session_id: 'retired-agent:old-coordinator', instance_id: I.retired } },
  { key: 'successor', agent: 'win-agent', name: 'successor', instance: I.successor,
    title: 'Same-name replacement', workload: 'bash', age: '2d', group: 'Previous 7 days',
    parent: { session_id: 'win-agent:orphan-report', instance_id: I.retired } },
];

const CYCLE = [
  { key: 'cycle-a', agent: 'cycle-agent', name: 'alpha', instance: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
    title: 'Cycle alpha', workload: 'bash', age: '4d', group: 'Previous 7 days',
    parent: { session_id: 'cycle-agent:beta', instance_id: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb' } },
  { key: 'cycle-b', agent: 'cycle-agent', name: 'beta', instance: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb',
    title: 'Cycle beta', workload: 'bash', age: '4d', group: 'Previous 7 days',
    parent: { session_id: 'cycle-agent:alpha', instance_id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa' } },
];

const state = {
  mode: 'web',
  view: 'flat',
  selected: 'coordinator',
  expanded: new Set(['coordinator', 'developer']),
  query: '',
  cycle: false,
  appPage: 'sessions',
};

const product = document.getElementById('product');
const device = document.querySelector('[data-np-device]');

function sessions() {
  return state.cycle ? BASE.concat(CYCLE) : BASE.slice();
}

function sessionId(s) { return `${s.agent}:${s.name}`; }
function byId(list) { return new Map(list.map((s) => [s.key, s])); }
function bySessionId(list) { return new Map(list.map((s) => [sessionId(s), s])); }

/** Exact-incarnation parent link, or the reason there is none. */
function parentLink(s, all) {
  if (!s.parent) { return { kind: 'none' }; }
  const candidate = bySessionId(all).get(s.parent.session_id);
  if (!candidate) { return { kind: 'missing' }; }
  if (!candidate.instance || candidate.instance !== s.parent.instance_id) {
    return { kind: 'replaced' };
  }
  return { kind: 'linked', parent: candidate };
}

/** Break cycles so the renderer always terminates. */
function linkMap(all) {
  const links = new Map();
  const cyclic = new Set();
  for (const s of all) {
    const link = parentLink(s, all);
    if (link.kind === 'linked') { links.set(s.key, link.parent.key); }
  }
  for (const s of all) {
    const seen = new Set([s.key]);
    let cursor = links.get(s.key);
    while (cursor !== undefined) {
      if (seen.has(cursor)) { cyclic.add(s.key); break; }
      seen.add(cursor);
      cursor = links.get(cursor);
    }
  }
  for (const key of cyclic) { links.delete(key); }
  return { links, cyclic };
}

function matches(s, query, all) {
  if (!query) { return true; }
  const link = parentLink(s, all);
  const parentTitle = link.kind === 'linked' ? link.parent.title : '';
  const hay = [s.title, s.name, s.agent, parentTitle, s.parent ? s.parent.session_id : '']
    .join(' ').toLowerCase();
  return hay.includes(query.toLowerCase());
}

function escapeHtml(value) {
  return String(value).replace(/[&<>"']/g, (c) => ({
    '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
  })[c]);
}

const icons = {
  chevron: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M6 3.5 10.5 8 6 12.5"/></svg>',
  search: '<svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="7" cy="7" r="4.2"/><path d="m10.2 10.2 3 3"/></svg>',
  plus: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 3v10M3 8h10"/></svg>',
  flat: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 5h10M3 8h10M3 11h10"/></svg>',
  tree: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 4h3M3 8h3M3 12h3M9 4h4M9 8h4M9 12h4"/><path d="M3 4v8"/></svg>',
  branch: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4 3v7a3 3 0 0 0 3 3h5"/><path d="m9 10 3 3-3 3" transform="translate(0,-3)"/></svg>',
  warning: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.5 14 13H2z"/><path d="M8 6.5v3M8 11.4v.1"/></svg>',
  back: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="m9.5 3.5-4.5 4.5 4.5 4.5"/></svg>',
  send: '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="m3 8 10-5-3.5 10L8 9z"/></svg>',
  sidebar: '<svg viewBox="0 0 16 16" aria-hidden="true"><rect x="2.5" y="3" width="11" height="10" rx="1.5"/><path d="M6.5 3v10"/></svg>',
};

function rowHint(s, all, inView) {
  const link = parentLink(s, all);
  if (link.kind === 'none') { return ''; }
  if (link.kind === 'linked') {
    if (!inView.has(link.parent.key)) {
      return `<span class="mock-parent" data-parent="outside">${icons.branch} Parent outside this view</span>`;
    }
    return `<span class="mock-parent" data-parent="linked">${icons.branch} Started from ${escapeHtml(link.parent.title)}</span>`;
  }
  const why = link.kind === 'replaced' ? 'Parent instance replaced' : 'Parent unavailable';
  return `<span class="mock-parent" data-unavailable="true" data-parent="${link.kind}">${icons.warning} ${why}</span>`;
}

function rowHtml(s, all, opts) {
  const selected = state.selected === s.key;
  const children = opts.children instanceof Set && opts.children.has(s.key);
  const depth = opts.depth || 0;
  const expandable = Boolean(children);
  const expanded = state.expanded.has(s.key) || (state.query !== '');
  const pad = `padding-left:${8 + depth * 16}px`;
  const context = opts.context ? ' data-context="true"' : '';
  return `
    <button type="button" class="mock-row" data-select="${s.key}" aria-current="${selected}"${context}
      style="${pad}" title="${escapeHtml(s.title)}">
      <span class="mock-expander" role="button" tabindex="0" data-expand="${s.key}"
        data-leaf="${expandable ? 'false' : 'true'}"
        aria-expanded="${expandable ? String(expanded) : 'false'}"
        aria-label="${expandable ? 'Toggle children of ' + escapeHtml(s.title) : ''}">${icons.chevron}</span>
      <span class="mock-row-copy">
        <span class="mock-row-title">${escapeHtml(s.title)}</span>
        <span class="mock-row-meta">${escapeHtml(s.workload)} · ${escapeHtml(s.agent)} · ${escapeHtml(s.age)}</span>
        ${rowHint(s, all, opts.inView)}
      </span>
      ${selected ? '<span class="mock-selected-mark">Selected</span>' : ''}
    </button>`;
}

function flatList(all) {
  const query = state.query.trim();
  const visible = all.filter((s) => matches(s, query, all));
  if (visible.length === 0) {
    return `<div class="mock-empty">${query ? 'No Sessions match this search' : 'No Sessions yet'}</div>`;
  }
  const groups = [];
  for (const s of visible) {
    const label = s.group;
    const last = groups[groups.length - 1];
    if (!last || last.label !== label) { groups.push({ label, rows: [s] }); }
    else { last.rows.push(s); }
  }
  const inView = new Set(visible.map((s) => s.key));
  return groups.map((g) => `
    <div class="mock-group-label">${escapeHtml(g.label)}</div>
    ${g.rows.map((s) => rowHtml(s, all, { inView })).join('')}
  `).join('');
}

function treeList(all) {
  const query = state.query.trim();
  const inView = new Set(all.filter((s) => matches(s, query, all)).map((s) => s.key));
  if (inView.size === 0) {
    return `<div class="mock-empty">${query ? 'No Sessions match this search' : 'No Sessions yet'}</div>`;
  }
  const { links } = linkMap(all);
  const children = new Map();
  for (const [child, parent] of links) {
    if (!inView.has(child) || !inView.has(parent)) { continue; }
    if (!children.has(parent)) { children.set(parent, []); }
    children.get(parent).push(child);
  }
  const roots = [...inView].filter((key) => {
    const parent = links.get(key);
    return parent === undefined || !inView.has(parent);
  });
  const order = new Map(all.map((s, i) => [s.key, i]));
  roots.sort((a, b) => (order.get(a) || 0) - (order.get(b) || 0));
  const rendered = new Set();
  const out = [];
  const childSet = new Set([...children.keys()]);
  function walk(key, depth) {
    if (rendered.has(key)) { return; }
    rendered.add(key);
    const s = all.find((item) => item.key === key);
    if (!s) { return; }
    out.push(rowHtml(s, all, { children: childSet, depth, inView }));
    const open = state.expanded.has(key) || query !== '';
    if (open && children.has(key)) {
      const kids = children.get(key).slice().sort((a, b) => (order.get(a) || 0) - (order.get(b) || 0));
      for (const kid of kids) { walk(kid, depth + 1); }
    }
  }
  // Cycles were already broken into roots by `linkMap`, so walking the roots
  // reaches every visible node. A descendant of a collapsed parent is
  // intentionally not walked; it is not a lost row.
  for (const root of roots) { walk(root, 0); }
  return out.join('');
}

function listHtml(all) {
  return state.view === 'tree' ? treeList(all) : flatList(all);
}

function viewToggle() {
  return `
    <span class="mock-viewtoggle" role="group" aria-label="Session list grouping">
      <button type="button" data-view-choice="flat" aria-pressed="${state.view === 'flat'}" aria-label="Flat list">${icons.flat} Flat</button>
      <button type="button" data-view-choice="tree" aria-pressed="${state.view === 'tree'}" aria-label="Relationship mode">${icons.tree} Tree</button>
    </span>`;
}

function searchBox() {
  return `
    <label class="mock-search">
      ${icons.search}
      <input type="search" data-search placeholder="Search sessions…" value="${escapeHtml(state.query)}"
        aria-label="Search Sessions">
    </label>`;
}

function selectedSession() {
  return sessions().find((s) => s.key === state.selected) || sessions()[0];
}

function terminalLines(s) {
  return `
    <p class="dim"># ${escapeHtml(s.title)}</p>
    <p class="dim">agent ${escapeHtml(s.agent)} · instance ${escapeHtml(s.instance.slice(0, 8))}…</p>
    <p><span class="mock-prompt">$</span> git status --short</p>
    <p> M crates/nession-protocol/src/contracts/session/v1.rs</p>
    <p> M crates/nession-agent/src/tmux/manager.rs</p>
    <p><span class="mock-prompt">$</span> <span class="dim">working…</span></p>`;
}

function webHtml(all) {
  const s = selectedSession();
  return `
    <div class="mock-web">
      <div class="mock-sidebar">
        <div class="mock-side-top">
          <button type="button" class="mock-new">${icons.plus} New Session</button>
          <button type="button" class="mock-icon" aria-label="Collapse sidebar">${icons.sidebar}</button>
        </div>
        ${searchBox()}
        <div class="mock-side-head">
          <strong>SESSIONS</strong>
          <span class="mock-count">${sessions().length}</span>
        </div>
        <div class="mock-viewrow">${viewToggle()}</div>
        <div class="mock-scroll" data-list>${listHtml(all)}</div>
      </div>
      <div class="mock-work">
        <div class="mock-work-head">
          <strong>${escapeHtml(s.title)}</strong>
          <span>${escapeHtml(s.agent)}:${escapeHtml(s.name)}</span>
        </div>
        <div class="mock-work-body">${terminalLines(s)}</div>
        <div class="mock-compose">Ask this Session… <button type="button" aria-label="Send">${icons.send}</button></div>
      </div>
    </div>`;
}

function appHtml(all) {
  const s = selectedSession();
  const sessionsPage = `
    <div class="mock-app-head">
      <div class="mock-app-titlerow">
        <h2>Sessions</h2>
        ${viewToggle()}
      </div>
      ${searchBox()}
    </div>
    <div class="mock-app-list" data-list>${listHtml(all)}</div>`;
  const terminalPage = `
    <div class="mock-app-terminal">
      <div class="mock-app-terminal-head">
        <button type="button" class="mock-back" data-back aria-label="Back to Sessions">${icons.back}</button>
        <strong>${escapeHtml(s.title)}</strong>
      </div>
      <div class="mock-app-terminal-body">${terminalLines(s)}</div>
    </div>`;
  const workspacePage = `
    <div class="mock-app-workspace">
      <h3>Workspace</h3>
      <p>Project membership and the Session's workspace are unchanged by this relationship
      prototype. Return to Sessions to inspect how the parent hint and relationship mode behave.</p>
    </div>`;
  const page = state.appPage === 'terminal' ? terminalPage
    : state.appPage === 'workspace' ? workspacePage : sessionsPage;
  return `
    <div class="mock-app">
      ${page}
      <div class="mock-app-tabs">
        <button type="button" data-app-tab="sessions" aria-current="${state.appPage === 'sessions' ? 'page' : 'false'}">Sessions</button>
        <button type="button" data-app-tab="terminal" aria-current="${state.appPage === 'terminal' ? 'page' : 'false'}">Terminal</button>
        <button type="button" data-app-tab="workspace" aria-current="${state.appPage === 'workspace' ? 'page' : 'false'}">Workspace</button>
      </div>
    </div>`;
}

function render() {
  const all = sessions();
  const searchHadFocus = document.activeElement && document.activeElement.matches('[data-search]');
  const focusExpand = document.activeElement && document.activeElement.matches('[data-expand]')
    ? document.activeElement.getAttribute('data-expand') : null;
  const selectionStart = searchHadFocus ? document.activeElement.selectionStart : null;

  product.dataset.mode = state.mode;
  product.dataset.listView = state.view;
  product.innerHTML = state.mode === 'app' ? appHtml(all) : webHtml(all);

  if (searchHadFocus) {
    const input = product.querySelector('[data-search]');
    if (input) {
      input.focus();
      if (selectionStart !== null) { input.setSelectionRange(selectionStart, selectionStart); }
    }
  } else if (focusExpand) {
    const button = product.querySelector(`[data-expand="${focusExpand}"]`);
    if (button) { button.focus(); }
  }
}

product.addEventListener('click', (event) => {
  const expander = event.target.closest('[data-expand]');
  if (expander) {
    event.preventDefault();
    event.stopPropagation();
    const key = expander.getAttribute('data-expand');
    if (state.expanded.has(key)) { state.expanded.delete(key); } else { state.expanded.add(key); }
    render();
    return;
  }
  const view = event.target.closest('[data-view-choice]');
  if (view) {
    state.view = view.getAttribute('data-view-choice');
    render();
    return;
  }
  const row = event.target.closest('[data-select]');
  if (row) {
    state.selected = row.getAttribute('data-select');
    render();
    return;
  }
  const tab = event.target.closest('[data-app-tab]');
  if (tab) {
    state.appPage = tab.getAttribute('data-app-tab');
    render();
    return;
  }
  if (event.target.closest('[data-back]')) {
    state.appPage = 'sessions';
    render();
  }
});

product.addEventListener('keydown', (event) => {
  if ((event.key === 'Enter' || event.key === ' ') && event.target.matches('[data-expand]')) {
    event.preventDefault();
    event.target.click();
  }
});

product.addEventListener('input', (event) => {
  if (event.target.matches('[data-search]')) {
    state.query = event.target.value;
    render();
  }
});

document.querySelectorAll('[data-fixture]').forEach((button) => {
  button.addEventListener('click', () => {
    if (button.dataset.fixture === 'cycle') {
      state.cycle = !state.cycle;
      state.view = 'tree';
      state.query = '';
      state.appPage = 'sessions';
      if (state.cycle) { state.expanded.add('cycle-a'); state.expanded.add('cycle-b'); }
    } else {
      state.cycle = false;
      state.view = 'flat';
      state.selected = 'coordinator';
      state.query = '';
      state.appPage = 'sessions';
      state.expanded = new Set(['coordinator', 'developer']);
    }
    render();
  });
});

function applyDeviceWidth(width) {
  if (!Number.isFinite(width) || width <= 0) { return; }
  const next = width <= 430 ? 'app' : 'web';
  if (next !== state.mode) {
    state.mode = next;
    state.appPage = 'sessions';
    render();
  }
}

if (device) {
  device.addEventListener('np:resize', (event) => {
    applyDeviceWidth(event.detail && event.detail.width);
  });
  if (typeof ResizeObserver === 'function') {
    new ResizeObserver(() => applyDeviceWidth(device.getBoundingClientRect().width)).observe(device);
  }
  applyDeviceWidth(device.getBoundingClientRect().width);
}
render();
