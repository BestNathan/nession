'use strict';

const product = document.querySelector('#product');
const entry = document.querySelector('#entry');
const fixture = document.querySelector('#fixture');
const agents = [
  { id: 'cedar', name: 'Cedar', status: 'Online', platform: 'Linux · arm64 · 1.4.4', count: '3 registered · 1 attached', heartbeat: '10:42:14 UTC', probe: 'Reachable · 18 ms · Session v1' },
  { id: 'atlas', name: 'atlas.local', status: 'Offline', platform: 'Linux · x86_64 · 1.4.4', count: '3 registered · 0 attached · may be stale', heartbeat: '09:18:02 UTC', probe: 'Last probe unavailable · Session v1' },
  { id: 'birch', name: 'Birch', status: 'Degraded', platform: 'Linux · arm64 · 1.4.4', count: '0 registered · 0 attached', heartbeat: '10:40:04 UTC', probe: 'Last probe timed out' },
  { id: 'maple', name: 'maple.local', status: 'Unknown', platform: 'Platform unavailable', count: 'Counts unavailable', heartbeat: 'Unavailable', probe: 'No probe observation' },
];
const sessions = [
  { name: 'build', title: 'Build', instance: 'build-1', tags: 'release', command: 'cargo test', project: 'Workspace', windows: 2, clients: 1 },
  { name: 'scratch', title: 'scratch', instance: null, tags: '', command: null, project: null, windows: 1, clients: 0 },
  { name: 'notes', title: 'Notes', instance: 'notes-1', tags: 'docs', command: 'zsh', windows: 1, clients: 0 },
];
const screen = 'dev@cedar:~/workspace$ cargo test\n\n   Compiling workspace v0.4.0\n    Finished test profile in 1.62s\n     Running unit tests\n\n     session_scope ........ ok\n     snapshot_identity .... ok\n\n   2 passed; 0 failed\n\ndev@cedar:~/workspace$ _';
let stack = [];

function view(kind, scope = {}) {
  const mode = fixture.value === 'image' ? 'image' : fixture.value === 'text' ? 'text' : 'both';
  return { kind, ...scope, mode, tab: mode === 'text' ? 'text' : 'screen', revision: 0, error: '', pending: false, query: '', filter: 'all', sort: 'asc' };
}

function reset() {
  const kind = entry.value;
  stack = [kind === 'agents' ? view(kind) : view(kind, { agent: agents[0], session: sessions[0] })];
  render();
}

function listRows(current) {
  if (fixture.value === 'empty' || current.agent.id === 'birch') return '<p>No Sessions on this Agent.</p>';
  if (fixture.value === 'unavailable' || ['Offline', 'Unknown'].includes(current.agent.status)) {
    return '<p class="problem" role="alert">Agent unreachable. Session inventory is unavailable.</p>';
  }
  const query = current.query.toLowerCase().trim();
  const matching = sessions.filter(session =>
    [session.name, session.title, session.tags, session.command, session.project].join(' ').toLowerCase().includes(query)
    && (current.filter === 'all' || Boolean(session.clients) === (current.filter === 'attached'))
  ).sort((a, b) => a.title.localeCompare(b.title) * (current.sort === 'asc' ? 1 : -1));
  if (!matching.length) return '<p>No Sessions match these filters.</p>';
  return '<ul class="rows">' + matching.map(session => `
    <li>
      <div class="row-main">
        <div><strong>${session.title}</strong><p class="secondary">${session.name} · ${session.windows} windows · ${session.clients} attached clients</p></div>
        <button data-session="${session.name}" ${session.instance ? '' : 'disabled'}>Open ${session.title} capture</button>
      </div>
      <p class="secondary">${session.command ?? 'Command unavailable'} · ${session.project === null ? 'No project' : session.project ?? 'Project unknown'} · ${session.tags || 'No tags'}</p>
      ${session.instance ? '' : '<p class="secondary">Session identity unavailable</p>'}
    </li>`).join('') + '</ul>';
}

function capture(current) {
  return `
    <p class="secondary">80 columns × 24 rows · Captured at 10:42:${current.revision ? '24' : '16'} UTC</p>
    <div class="toolbar" aria-label="Snapshot format">
      <button data-tab="screen" aria-pressed="${current.tab === 'screen'}" ${current.mode === 'text' ? 'disabled' : ''}>Screen</button>
      <button data-tab="text" aria-pressed="${current.tab === 'text'}" ${current.mode === 'image' ? 'disabled' : ''}>Text</button>
    </div>
    ${current.mode === 'text' ? '<p class="secondary">Screen image unavailable in this result.</p>' : ''}
    ${current.mode === 'image' ? '<p class="secondary">Text unavailable in this result.</p>' : ''}
    ${current.tab === 'screen' ? '<img class="snapshot" src="./screen.png" width="640" height="360" alt="Terminal showing two passing tests">' : '<pre id="screen-text"></pre>'}
    ${current.mode === 'image' ? '' : '<details><summary>Earlier output (last 20 lines)</summary><pre>Preparing a clean test workspace\nRestored dependency cache</pre></details>'}`;
}

function render(focusHeading = false) {
  const current = stack.at(-1);
  const title = { agents: 'Agents', sessions: 'Sessions', capture: current.session?.title }[current.kind];
  let content;
  if (current.kind === 'agents') {
    content = fixture.value === 'empty' ? '<p>No registered Agents.</p>' : `
      <p class="secondary">Server registry observations</p>
      <ul class="rows">${agents.map(agent => `
        <li><div class="row-main">
          <div><strong>${agent.name}</strong> <span class="secondary">${agent.status}</span><p class="secondary">${agent.count}</p></div>
          <button data-agent="${agent.id}">Sessions on ${agent.name}</button>
        </div>
        <details><summary>Registry details</summary><p>${agent.platform}</p><p>Heartbeat · ${agent.heartbeat}</p><p>Probe · ${agent.probe}</p></details></li>
      `).join('')}</ul>`;
  } else if (current.kind === 'sessions') {
    content = `<div class="toolbar">
      <input type="search" aria-label="Search Sessions" placeholder="Search Sessions">
      <select aria-label="Attachment filter"><option value="all">All Sessions</option><option value="attached">With attached clients</option><option value="detached">Without attached clients</option></select>
      <select aria-label="Sort Sessions"><option value="asc">Name A–Z</option><option value="desc">Name Z–A</option></select>
    </div><div id="session-results" aria-live="polite">${listRows(current)}</div>`;
  } else {
    content = capture(current);
  }
  product.innerHTML = `<header>
    ${stack.length > 1 ? '<button data-back>Back</button>' : ''}
    <div class="heading"><h2 tabindex="-1">${title}</h2>${current.agent ? `<p class="secondary">${current.agent.name}${current.session && current.kind === 'capture' ? ` · ${current.session.name}` : ''}</p>` : ''}</div>
    <button data-refresh ${current.pending || current.replaced ? 'disabled' : ''}>Refresh</button>
  </header>
  ${current.pending ? '<p role="status">Refreshing…</p>' : ''}
  ${current.error ? `<p class="problem" role="alert">${current.error}</p>` : ''}
  ${content}`;
  if (current.kind === 'sessions') {
    product.querySelector('input').value = current.query;
    const [filter, sort] = product.querySelectorAll('select');
    filter.value = current.filter;
    sort.value = current.sort;
  }
  const text = product.querySelector('#screen-text');
  if (text) text.textContent = screen;
  if (focusHeading) product.querySelector('h2').focus();
}

product.addEventListener('input', event => {
  const current = stack.at(-1);
  if (current.kind !== 'sessions') return;
  const [filter, sort] = product.querySelectorAll('select');
  current.query = product.querySelector('input').value;
  current.filter = filter.value;
  current.sort = sort.value;
  product.querySelector('#session-results').innerHTML = listRows(current);
});

product.addEventListener('click', event => {
  const button = event.target.closest('button');
  if (!button) return;
  const current = stack.at(-1);
  if ('back' in button.dataset) {
    stack.pop();
    render(true);
  } else if (button.dataset.agent) {
    stack.push(view('sessions', { agent: agents.find(agent => agent.id === button.dataset.agent) }));
    render(true);
  } else if (button.dataset.session) {
    const session = sessions.find(session => session.name === button.dataset.session);
    if (!session?.instance) return;
    stack.push(view('capture', { agent: current.agent, session }));
    render(true);
  } else if (button.dataset.tab) {
    current.tab = button.dataset.tab;
    render();
    product.querySelector(`[data-tab="${current.tab}"]`).focus();
  } else if ('refresh' in button.dataset) {
    current.pending = true;
    const response = fixture.value;
    render();
    window.setTimeout(() => {
      current.pending = false;
      if (current.kind === 'capture' && response === 'replaced') {
        current.replaced = true;
        current.error = 'Stale snapshot. This Session instance was replaced. Return to Sessions to select a current instance.';
      } else if (response === 'retry') {
        current.error = 'Refresh timed out. Showing last available data.';
      } else {
        current.error = '';
        current.revision += 1;
        if (current.kind === 'capture') current.mode = 'both';
      }
      if (stack.at(-1) === current) {
        render();
        (product.querySelector('[data-refresh]:enabled') ?? product.querySelector('h2')).focus();
      }
    }, 320);
  }
});

entry.addEventListener('change', reset);
fixture.addEventListener('change', () => {
  if (fixture.value === 'retry' || fixture.value === 'replaced') return;
  reset();
});
reset();
