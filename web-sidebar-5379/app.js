'use strict';

const projects = [
  {id: 'nession', name: 'Nession', detail: 'Git Source · 3 workspace locations'},
  {id: 'ops', name: 'Ops notes', detail: 'No Source · 1 workspace location'},
  {id: 'design', name: 'Design library', detail: 'Git Source · 1 workspace location'},
];
const agents = [
  {id: 'devbox-01', name: 'devbox', status: 'online', detail: 'Linux'},
  {id: 'devbox-02', name: 'devbox', status: 'offline', detail: 'Linux'},
  {id: 'macbook', name: 'macbook', status: 'online', detail: 'macOS'},
  {id: 'sg-prod', name: 'sg-prod', status: 'offline', detail: 'Linux'},
];
const sessions = [
  {id: 'reconnect', name: 'fix-terminal-reconnect-and-restore-focus', project: 'nession', agent: 'devbox-01', minutes: 2},
  {id: 'review', name: 'review-sidebar-search', project: 'nession', agent: 'macbook', minutes: 16},
  {id: 'plan', name: 'reconnect-test-plan', project: 'nession', agent: 'devbox-01', minutes: 22, parent: 'reconnect'},
  {id: 'deploy', name: 'staging-deploy', project: 'ops', agent: 'devbox-01', minutes: 28},
  {id: 'replay', name: 'terminal-replay', project: 'nession', agent: 'devbox-02', minutes: 48},
  {id: 'shared', name: 'shared-components', project: 'design', agent: 'macbook', minutes: 91},
  {id: 'prod', name: 'prod-shell', project: 'ops', agent: 'sg-prod', minutes: 130},
  {id: 'dotfiles', name: 'dotfiles', project: '', agent: 'macbook', minutes: 340},
  {id: 'archive', name: 'release-archive', project: 'archived-project', agent: 'retired-box', minutes: 1800},
  {id: 'audit', name: 'tokens-audit', project: 'design', agent: 'devbox-02', minutes: 2400},
];

const byId = id => document.getElementById(id);
const projectOf = id => projects.find(project => project.id === id);
const agentOf = id => agents.find(agent => agent.id === id);
const agentLabel = id => {
  const agent = agentOf(id);
  if (!agent) return id;
  return agents.filter(candidate => candidate.name === agent.name).length > 1
    ? agent.name + ' · ' + id
    : agent.name;
};
const statusOf = id => agentOf(id)?.status ?? 'unknown';
const projectLabel = id => projectOf(id)?.name ?? (id ? 'Project unavailable' : 'No project');
const titleCase = text => text[0].toUpperCase() + text.slice(1);
const node = (tag, className, text) => {
  const element = document.createElement(tag);
  if (className) element.className = className;
  if (text !== undefined) element.textContent = text;
  return element;
};
const button = (className, text, action) => {
  const element = node('button', className, text);
  element.type = 'button';
  element.addEventListener('click', action);
  return element;
};

const state = {
  view: 'flat', query: '', project: '', agent: '', status: '', sort: 'recent',
  selected: 'reconnect', relations: false, rail: false, compact: false, detail: '',
};
const sectionKey = 'nession-prototype-5379-fixture-server-sections';
let sectionState = {};
try { sectionState = JSON.parse(localStorage.getItem(sectionKey)) ?? {}; } catch { /* Fresh preview. */ }
const closedGroups = {flat: new Set(), project: new Set(), agent: new Set()};
const temporaryGroups = {flat: new Set(), project: new Set(), agent: new Set()};
const transcripts = new Map();
const results = byId('results');
const sidebar = byId('sidebar');
const drawer = byId('drawer');
const drawerLayer = byId('drawer-layer');
const creator = byId('create');
let creationKind = '';
let createTrigger;

function filtered() {
  const words = state.query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  return sessions.filter(session => {
    const fields = [session.name, projectLabel(session.project), agentOf(session.agent)?.name, session.agent].join(' ').toLowerCase();
    return words.every(word => fields.includes(word))
      && matchProjectFilter(session)
      && (!state.agent || session.agent === state.agent)
      && (!state.status || statusOf(session.agent) === state.status);
  }).sort((left, right) => {
    if (state.sort === 'name') return left.name.localeCompare(right.name);
    if (state.sort === 'reverse') return right.name.localeCompare(left.name);
    return state.sort === 'oldest' ? right.minutes - left.minutes : left.minutes - right.minutes;
  });
}

function matchProjectFilter(session) {
  if (!state.project) return true;
  if (state.project === ':none') return !session.project;
  if (state.project === ':missing') return Boolean(session.project && !projectOf(session.project));
  return session.project === state.project;
}

function filtering() {
  return Boolean(state.query.trim() || state.project || state.agent || state.status);
}

function groupFor(session) {
  if (state.view === 'project') return projectOf(session.project) ? 'project:' + session.project : (session.project ? 'missing-project' : 'no-project');
  if (state.view === 'agent') return 'agent:' + session.agent;
  if (state.relations) return '';
  return session.minutes < 1440 ? 'Today' : 'Previous 7 days';
}

function groupLabel(key, rows) {
  if (key.startsWith('agent:')) return agentLabel(rows[0].agent);
  if (state.view === 'project') return projectLabel(rows[0].project);
  return key;
}

function appendOption(select, value, label) {
  select.append(new Option(label, value));
}

function buildFilterOptions() {
  const projectList = byId('project-filter');
  const agentList = byId('agent-filter');
  projectList.length = 1;
  agentList.length = 1;
  for (const project of projects) appendOption(projectList, project.id, project.name);
  appendOption(projectList, ':none', 'No project');
  appendOption(projectList, ':missing', 'Project unavailable');
  for (const agent of agents) appendOption(agentList, agent.id, agentLabel(agent.id));
  for (const id of new Set(sessions.map(session => session.agent))) {
    if (!agentOf(id)) appendOption(agentList, id, id);
  }
  projectList.value = state.project;
  agentList.value = state.agent;
}

function updateCurrent() {
  const hint = byId('current');
  const selected = sessions.find(session => session.id === state.selected);
  if (!selected) return;
  const row = [...results.querySelectorAll('[data-session]')].find(item => item.dataset.session === selected.id);
  const area = results.getBoundingClientRect();
  const bounds = row?.getBoundingClientRect();
  const outside = bounds && (bounds.bottom <= area.top || bounds.top >= area.bottom);
  hint.hidden = Boolean(row && !outside);
  hint.querySelector('strong').textContent = selected.name;
  hint.title = 'Locate current session: ' + selected.name;
  byId('expand-nav').setAttribute('aria-label', 'Expand sidebar. Current session: ' + selected.name);
  byId('expand-nav').title = 'Current session: ' + selected.name;
}

function chooseSession(id) {
  state.selected = id;
  state.detail = '';
  renderWork();
  if (!drawerLayer.hidden) closeDrawer('work');
  renderResults();
  if (!state.compact) {
    results.querySelector('[aria-current="true"]')?.focus({preventScroll: true});
  }
}

function sessionRow(session, depth = 0, relationshipNote = '') {
  const reachability = statusOf(session.agent);
  const row = button('session-row', undefined, () => chooseSession(session.id));
  row.dataset.session = session.id;
  row.setAttribute('aria-current', String(session.id === state.selected));
  const metadata = state.view === 'agent' ? projectLabel(session.project) : agentLabel(session.agent);
  const recency = session.minutes < 60 ? session.minutes + 'm' : Math.floor(session.minutes / 60) + 'h';
  const statusLabel = reachability === 'offline' ? 'Agent offline' : reachability === 'unknown' ? 'Agent status unknown' : '';
  row.title = [session.name, metadata, recency, statusLabel].filter(Boolean).join(' · ');
  if (statusLabel) row.setAttribute('aria-label', session.name + ', ' + statusLabel);
  if (depth) row.style.marginInlineStart = '14px';
  const dot = node('span', 'state-dot');
  dot.dataset.status = reachability;
  dot.setAttribute('aria-hidden', 'true');
  if (statusLabel && session.id !== state.selected) {
    dot.innerHTML = '<svg class="glyph" aria-hidden="true"><use href="#i-alert"/></svg>';
  }
  const body = node('span');
  body.append(node('span', 'session-name', session.name));
  if (relationshipNote) body.append(node('span', 'session-meta', relationshipNote));
  row.append(dot, body);
  return row;
}

function groupOrder(key, entries) {
  if (key === 'no-project' || key === 'missing-project') return entries.length;
  return entries.findIndex(([candidate]) => candidate === key);
}

function renderRelationships(rows) {
  const matchingIds = new Set(rows.map(row => row.id));
  const children = new Map(rows.filter(row => row.parent && matchingIds.has(row.parent)).map(row => [row.parent, []]));
  for (const row of rows) children.get(row.parent)?.push(row);
  const collapsed = filtering() ? temporaryGroups.flat : closedGroups.flat;
  for (const row of rows.filter(row => !row.parent || !matchingIds.has(row.parent))) {
    const descendants = children.get(row.id);
    if (descendants) {
      const control = button('group', 'Related sessions · ' + descendants.length, () => {
        if (collapsed.has(row.id)) collapsed.delete(row.id);
        else collapsed.add(row.id);
        renderResults();
        [...results.querySelectorAll('[data-relation]')].find(item => item.dataset.relation === row.id)?.focus();
      });
      control.dataset.relation = row.id;
      control.setAttribute('aria-expanded', String(!collapsed.has(row.id)));
      results.append(sessionRow(row), control);
      if (!collapsed.has(row.id)) for (const child of descendants) results.append(sessionRow(child, 1));
    } else {
      results.append(sessionRow(row, 0, row.parent ? 'Parent outside current results' : ''));
    }
  }
}

function renderGrouped(rows) {
  const groups = new Map();
  for (const session of rows) {
    const key = groupFor(session);
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(session);
  }
  const order = [...groups];
  const entries = [...order].sort(([left], [right]) => groupOrder(left, order) - groupOrder(right, order));
  const collapsed = filtering() ? temporaryGroups[state.view] : closedGroups[state.view];
  for (const [key, members] of entries) {
    if (state.view === 'flat' && groups.size === 1) {
      results.append(...members.map(session => sessionRow(session)));
      continue;
    }
    const control = button('group', undefined, () => {
      if (collapsed.has(key)) collapsed.delete(key);
      else collapsed.add(key);
      renderResults();
      [...results.querySelectorAll('[data-group]')].find(item => item.dataset.group === key)?.focus();
    });
    const label = node('span', 'group-label', groupLabel(key, members));
    if (state.view === 'agent') label.append(node('small', 'session-meta', titleCase(statusOf(members[0].agent))));
    control.dataset.group = key;
    control.setAttribute('aria-expanded', String(!collapsed.has(key)));
    control.append(node('span', 'chevron'), label, node('span', '', String(members.length)));
    results.append(control);
    if (!collapsed.has(key)) results.append(...members.map(session => sessionRow(session)));
  }
}

function renderResults() {
  const rows = filtered();
  const scrollTop = results.scrollTop;
  results.replaceChildren();
  byId('count').hidden = !filtering();
  byId('count').textContent = filtering() ? rows.length + ' of ' + sessions.length : String(rows.length);
  if (rows.length === 0) {
    const empty = node('div', 'empty', 'No sessions match' + (state.query.trim() ? ' “' + state.query.trim() + '”' : ' these filters') + '.');
    empty.append(button('outline', 'Clear search and filters', () => {
      clearConditions();
      showSearch(true, true);
    }));
    results.append(empty);
  } else if (state.view === 'flat' && state.relations) renderRelationships(rows);
  else renderGrouped(rows);
  results.scrollTop = scrollTop;
  updateCurrent();
}

function renderChips() {
  const chips = byId('chips');
  const labels = {
    project: state.project && byId('project-filter').selectedOptions[0]?.text,
    agent: state.agent && agentLabel(state.agent),
    status: state.status && 'Agent ' + state.status,
  };
  chips.replaceChildren();
  for (const [key, label] of Object.entries(labels)) {
    if (!label) continue;
    const chip = button('', label + ' ×', () => {
      applyCondition(key, '');
      showSearch(true, true);
    });
    chip.setAttribute('aria-label', 'Clear ' + key + ' filter: ' + label);
    chips.append(chip);
  }
  chips.hidden = chips.childElementCount === 0;
}

function applyCondition(key, value) {
  if (key !== 'sort') for (const groups of Object.values(temporaryGroups)) groups.clear();
  state[key] = value;
  const control = {project: 'project-filter', agent: 'agent-filter', status: 'status-filter', query: 'query', sort: 'sort'}[key];
  if (byId(control).value !== value) byId(control).value = value;
  renderChips();
  renderResults();
}

function clearConditions() {
  for (const [key, id] of [['query', 'query'], ['project', 'project-filter'], ['agent', 'agent-filter'], ['status', 'status-filter']]) {
    state[key] = '';
    byId(id).value = '';
  }
  for (const groups of Object.values(temporaryGroups)) groups.clear();
  renderChips();
  renderResults();
}

function locateCurrent() {
  const selected = sessions.find(session => session.id === state.selected);
  if (!filtered().includes(selected)) clearConditions();
  const group = groupFor(selected);
  const collapsed = filtering() ? temporaryGroups[state.view] : closedGroups[state.view];
  collapsed.delete(state.relations && state.view === 'flat' ? selected.parent : group);
  renderResults();
  const row = results.querySelector('[aria-current="true"]');
  row?.scrollIntoView({block: 'nearest'});
  row?.focus({preventScroll: true});
  updateCurrent();
}

function setSection(name, expanded) {
  sectionState[name] = expanded;
  byId(name).hidden = !expanded;
  document.querySelector('[data-section="' + name + '"]').setAttribute('aria-expanded', String(expanded));
  try { localStorage.setItem(sectionKey, JSON.stringify(sectionState)); } catch { /* Preview still works. */ }
  updateCurrent();
}

function renderResources() {
  const projectRegion = byId('projects');
  projectRegion.replaceChildren(...projects.map(project => button('', project.name, () => {
    state.detail = project.id;
    if (!drawerLayer.hidden) closeDrawer('work');
    renderWork();
    byId('project-detail').focus();
  })));
  byId('projects-count').textContent = String(projects.length);
  const agentRegion = byId('agents');
  agentRegion.replaceChildren(...agents.map(agent => {
    const row = node('div', 'agent-row', agentLabel(agent.id));
    row.append(node('span', '', titleCase(agent.status) + ' · ' + agent.detail));
    return row;
  }));
  byId('agents-count').textContent = String(agents.length);
  for (const name of ['projects', 'agents']) setSection(name, Boolean(sectionState[name]));
}

function renderWork() {
  const session = sessions.find(candidate => candidate.id === state.selected);
  if (!transcripts.has(session.id)) {
    const path = session.project ? '~/work/' + session.project : '~';
    const lines = ['$ cd ' + path, '$ git status --short', ' M web/src/app/Sidebar.tsx', ' M docs/design/interaction/web.md', '', '$ npm run lint', '✓ No lint errors found', '', '$ '];
    transcripts.set(session.id, lines.join('\n'));
  }
  byId('output').textContent = transcripts.get(session.id);
  byId('terminal').hidden = Boolean(state.detail);
  byId('project-detail').hidden = !state.detail;
  const project = projectOf(state.detail);
  if (project) {
    byId('project-name').textContent = project.name;
    byId('project-info').textContent = project.detail;
  }
}

function openDrawer() {
  drawerLayer.hidden = false;
  byId('work').inert = true;
  byId('close-nav').focus();
}

function closeDrawer(target) {
  drawerLayer.hidden = true;
  byId('work').inert = false;
  if (target === 'work') (state.detail ? byId('project-detail') : byId('terminal')).focus();
  if (target === 'button') byId('open-drawer').focus();
}

function setViewport(width) {
  const compact = width <= 480;
  byId('product').classList.toggle('wide-phone', width >= 390);
  if (compact === state.compact) return;
  state.compact = compact;
  byId('product').classList.toggle('compact', compact);
  byId('open-drawer').hidden = !compact;
  byId('close-nav').setAttribute('aria-label', compact ? 'Close sessions' : 'Collapse sidebar');
  byId('close-nav').title = compact ? 'Close sessions' : 'Collapse sidebar';
  byId('close-nav').querySelector('use').setAttribute('href', compact ? '#i-close' : '#i-sidebar');
  if (compact) {
    drawer.append(sidebar);
    byId('nav-home').hidden = true;
    byId('rail').hidden = true;
    openDrawer();
  } else {
    if (!drawerLayer.hidden) closeDrawer('none');
    byId('nav-home').append(sidebar);
    showRail(state.rail, null);
  }
}

function showRail(value, focus) {
  state.rail = value;
  byId('nav-home').hidden = value;
  byId('rail').hidden = !value;
  updateCurrent();
  if (focus) byId(focus).focus();
}

function openCreator(trigger) {
  const menu = trigger.closest('.quick-menu');
  createTrigger = menu?.querySelector('summary') ?? trigger;
  if (menu) menu.open = false;
  creationKind = trigger.dataset.create;
  byId('create-title').textContent = 'New ' + creationKind;
  byId('new-agent-label').hidden = creationKind === 'Project';
  byId('new-name').value = '';
  creator.showModal();
  byId('new-name').focus();
}

function showSearch(open, focus) {
  byId('session-search').hidden = !open;
  byId('search-toggle').setAttribute('aria-expanded', String(open));
  if (open && focus) byId('query').focus();
}
byId('search-toggle').addEventListener('click', () => {
  const open = byId('session-search').hidden;
  if (!open) applyCondition('query', '');
  showSearch(open, true);
});
for (const item of document.querySelectorAll('[data-view]')) {
  item.setAttribute('aria-pressed', String(item.dataset.view === state.view));
  item.addEventListener('click', () => {
    byId('view').value = item.dataset.view;
    byId('view').dispatchEvent(new Event('change'));
    byId('view-menu').open = false;
    byId('view-menu').querySelector('summary').focus();
  });
}
let resourceNoticeTimer;
for (const item of document.querySelectorAll('[data-refresh-resource]')) {
  item.addEventListener('click', () => {
    const notice = byId('resource-status');
    notice.textContent = item.dataset.refreshResource + ' refreshed';
    notice.hidden = false;
    clearTimeout(resourceNoticeTimer);
    resourceNoticeTimer = setTimeout(() => { notice.hidden = true; }, 2200);
    item.closest('details').open = false;
    item.closest('details').querySelector('summary').focus();
  });
}
document.addEventListener('click', event => {
  for (const menu of document.querySelectorAll('.quick-menu[open]')) {
    if (!menu.contains(event.target)) menu.open = false;
  }
});
document.addEventListener('keydown', event => {
  if (event.key !== 'Escape') return;
  const menu = event.target.closest('.quick-menu[open]');
  if (!menu) return;
  event.preventDefault();
  event.stopPropagation();
  menu.open = false;
  menu.querySelector('summary').focus();
}, true);
byId('view').addEventListener('change', event => {
  state.view = event.target.value;
  const summary = byId('view-menu').querySelector('summary');
  summary.title = 'Session view: ' + event.target.selectedOptions[0].text;
  summary.querySelector('use').setAttribute('href', '#i-' + ({flat:'list', project:'folder', agent:'agent'})[state.view]);
  for (const item of document.querySelectorAll('[data-view]')) item.setAttribute('aria-pressed', String(item.dataset.view === state.view));
  if (!byId('filters').hidden) byId('relations-label').hidden = state.view !== 'flat';
  renderResults();
});
byId('relations').addEventListener('change', event => {
  state.relations = event.target.checked;
  renderResults();
});
for (const [key, id] of [['project', 'project-filter'], ['agent', 'agent-filter'], ['status', 'status-filter'], ['sort', 'sort']]) {
  byId(id).addEventListener('change', event => applyCondition(key, event.target.value));
}
byId('query').addEventListener('input', event => applyCondition('query', event.target.value));
byId('filter-toggle').addEventListener('click', event => {
  const filters = byId('filters');
  filters.hidden = !filters.hidden;
  event.currentTarget.setAttribute('aria-expanded', String(!filters.hidden));
  byId('relations-label').hidden = filters.hidden || state.view !== 'flat';
  updateCurrent();
});
byId('refresh').addEventListener('click', () => {
  byId('refresh-note').hidden = false;
  renderResults();
});
for (const control of document.querySelectorAll('[data-section]')) {
  control.addEventListener('click', () => setSection(control.dataset.section, byId(control.dataset.section).hidden));
}
results.addEventListener('scroll', updateCurrent, {passive: true});
new ResizeObserver(updateCurrent).observe(results);
byId('current').addEventListener('click', locateCurrent);
byId('close-nav').addEventListener('click', () => state.compact ? closeDrawer('button') : showRail(true, 'expand-nav'));
byId('expand-nav').addEventListener('click', () => showRail(false, 'close-nav'));
byId('rail-search').addEventListener('click', () => { showRail(false, null); showSearch(true, true); });
byId('rail-projects').addEventListener('click', () => {
  showRail(false, 'projects-toggle');
  setSection('projects', true);
});
byId('open-drawer').addEventListener('click', openDrawer);
byId('drawer-scrim').addEventListener('click', () => closeDrawer('button'));
drawer.addEventListener('keydown', event => {
  if (event.key === 'Escape') {
    event.preventDefault();
    closeDrawer('button');
  }
  if (event.key !== 'Tab') return;
  const focusable = [...drawer.querySelectorAll('button:not(:disabled), select, input, summary')]
    .filter(control => control.tabIndex >= 0 && control.getClientRects().length > 0);
  const first = focusable[0];
  const last = focusable.at(-1);
  if (event.shiftKey && event.target === first) {
    event.preventDefault();
    last?.focus();
  } else if (!event.shiftKey && event.target === last) {
    event.preventDefault();
    first?.focus();
  }
});
byId('return-terminal').addEventListener('click', () => {
  state.detail = '';
  renderWork();
  byId('terminal').focus();
});
byId('project-sessions').addEventListener('click', () => {
  const id = state.detail;
  state.detail = '';
  renderWork();
  if (state.compact) openDrawer();
  clearConditions();
  applyCondition('project', id);
  showSearch(true, true);
});
byId('composer').addEventListener('submit', event => {
  event.preventDefault();
  const field = byId('command');
  const value = field.value.trim();
  if (!value) return;
  transcripts.set(state.selected, transcripts.get(state.selected) + value + '\n' + (value === 'pwd' ? '~/work' : 'Command entered') + '\n$ ');
  field.value = '';
  renderWork();
  byId('output').scrollTop = byId('output').scrollHeight;
});

for (const trigger of document.querySelectorAll('[data-create]')) trigger.addEventListener('click', () => openCreator(trigger));
byId('cancel-create').addEventListener('click', () => creator.close());
creator.addEventListener('close', () => {
  if (createTrigger && !createTrigger.closest('[hidden]')) createTrigger.focus();
});
byId('create-form').addEventListener('submit', event => {
  event.preventDefault();
  const name = byId('new-name').value.trim();
  if (!name) return;
  if (creationKind === 'Project') {
    projects.push({id: 'project-' + projects.length, name, detail: 'No Source · No workspace location'});
    buildFilterOptions();
    renderResources();
    setSection('projects', true);
  } else {
    const id = 'session-' + sessions.length;
    sessions.push({id, name, agent: byId('new-agent').value, project: '', minutes: 0});
    state.selected = id;
    state.detail = '';
    renderWork();
    clearConditions();
  }
  creator.close();
});

for (const agent of agents.filter(agent => agent.status === 'online')) appendOption(byId('new-agent'), agent.id, agentLabel(agent.id));
buildFilterOptions();
renderResources();
renderResults();
renderWork();

document.querySelector('[data-np-root]').addEventListener('np:resize', event => setViewport(event.detail.width));
setViewport(document.querySelector('[data-np-device]').clientWidth);
document.querySelector('[data-np-reset]').addEventListener('click', () => {
  try { localStorage.removeItem(sectionKey); } catch { /* Reload is sufficient. */ }
}, {capture: true});
