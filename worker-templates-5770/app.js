// Worker V1 (#5770) interactive prototype. Pure ES module with zero external dependencies.
// Exports pure domain helpers so Node smoke tests verify exact logic without a browser.

export const ALLOWED_PROVIDERS = ['claude-code', 'codex', 'agy'];
export const ALLOWED_LAUNCH_MODES = ['managed_acp', 'interactive_tui'];
export const FORBIDDEN_DUPLICATE_KEYS = ['model', 'account_ref'];

export function composePrompt({ basePrompt, work = null, extraPrompt = '' }) {
  const base = String(basePrompt || '').trim();
  const extra = String(extraPrompt || '').trim();
  let composed = base;

  if (work) {
    const contextBlock = [
      '## Work Context',
      `- Source: ${work.source}`,
      `- Ref: ${work.ref}`,
      `- Title: ${work.title}`,
      work.url ? `- URL: ${work.url}` : null,
      work.summary ? `- Summary: ${work.summary}` : null,
    ].filter(Boolean).join('\n');

    if (composed.includes('{{work}}')) {
      composed = composed.replaceAll('{{work}}', contextBlock);
    } else if (composed) {
      composed = `${composed}\n\n${contextBlock}`;
    } else {
      composed = contextBlock;
    }
  } else if (composed.includes('{{work}}')) {
    composed = composed.replaceAll('{{work}}', '').replace(/\n{3,}/g, '\n\n').trim();
  }

  if (extra) {
    composed = composed ? `${composed}\n\n## Additional Instructions\n${extra}` : extra;
  }
  return composed;
}

export function validateWorkerInput(input) {
  const errors = [];
  for (const forbidden of FORBIDDEN_DUPLICATE_KEYS) {
    if (Object.prototype.hasOwnProperty.call(input, forbidden)) {
      errors.push(`Field "${forbidden}" is rejected: owned solely by #170 ENV abstraction.`);
    }
  }
  if (!input.name || !String(input.name).trim()) {
    errors.push('Worker name is required.');
  }
  if (!input.target || !['project', 'direct'].includes(input.target.kind)) {
    errors.push('Target must be either Project or Direct.');
  } else if (input.target.kind === 'project') {
    if (!input.target.project_id) errors.push('Project is required in Project mode.');
  } else {
    if (!input.target.agent_id) errors.push('Agent is required in Direct mode.');
    if (!input.target.working_dir || !String(input.target.working_dir).startsWith('/')) {
      errors.push('Direct working directory must be an absolute path.');
    }
  }
  if (input.target?.kind === 'direct' && input.env_selection?.kind === 'inherit_project') {
    errors.push('InheritProject ENV selection is forbidden on Direct targets.');
  }
  if (!ALLOWED_PROVIDERS.includes(input.provider_id)) {
    errors.push(`Unsupported provider: ${input.provider_id}`);
  }
  if (!ALLOWED_LAUNCH_MODES.includes(input.launch_mode)) {
    errors.push(`Unsupported launch mode: ${input.launch_mode}`);
  }
  if (!input.base_prompt || !String(input.base_prompt).trim()) {
    errors.push('Base prompt is required.');
  }
  const timeout = Number(input.default_timeout_seconds);
  if (!Number.isInteger(timeout) || timeout < 30 || timeout > 86400) {
    errors.push('Default timeout must be between 30 and 86400 seconds.');
  }
  return errors;
}

export function resolveWorkContext(workRef, works, { githubOnline = true } = {}) {
  if (!workRef) return { ok: true, work: null };
  const found = works.find((w) => w.source === workRef.source && w.ref === workRef.ref);
  if (!found) {
    return { ok: false, error: `Work reference not found: ${workRef.source}:${workRef.ref}` };
  }
  if (found.source === 'github_issue' && !githubOnline) {
    return {
      ok: false,
      error: `Failed to resolve live GitHub Issue ${found.ref}: GitHub source offline (fail-closed; no stale body cached locally).`,
    };
  }
  return { ok: true, work: found };
}

export function createInitialState(fixture = 'normal') {
  const projects = [
    {
      id: 'project-nession',
      name: 'nession',
      default_agent_id: 'agent-mac-studio',
      default_path: '/Users/dev/workspace/nession',
      default_envs: ['claude-default.env', 'github-ro.env'],
    },
    {
      id: 'project-docs',
      name: 'nession-docs',
      default_agent_id: 'agent-linux-01',
      default_path: '/srv/repos/nession-docs',
      default_envs: ['codex-default.env'],
    },
  ];
  const agents = [
    { id: 'agent-mac-studio', name: 'mac-studio.local', status: 'online' },
    { id: 'agent-linux-01', name: 'linux-ci-01', status: 'online' },
    { id: 'agent-mbp', name: 'macbook-pro', status: 'online' },
  ];
  const works = [
    {
      source: 'native',
      ref: 'work-101',
      title: 'Split Timer into worker_execution and session_submit_execution',
      status: 'open',
      url: '',
      summary: 'Retire monolithic session v1 inline form; keep model/account in #170 ENV.',
      bindings: ['dev-session'],
    },
    {
      source: 'github_issue',
      ref: 'BestNathan/nession#5770',
      title: 'Worker V1 — reusable execution configuration templates with Work prompt augmentation',
      status: 'open',
      url: 'https://github.com/BestNathan/nession/issues/5770',
      summary: 'Server-owned Worker template with optional Project, PromptComposer, and unified WorkerLauncher.',
      bindings: [],
    },
    {
      source: 'github_issue',
      ref: 'BestNathan/nession#5769',
      title: 'Align AGY conversation and message protocol mapping',
      status: 'open',
      url: 'https://github.com/BestNathan/nession/issues/5769',
      summary: 'Full SYSTEM_MESSAGE, retain is_internal conversations, collapsible ReasoningSummary.',
      bindings: ['agy-5769-proto'],
    },
  ];
  const sessions = [
    {
      name: 'dev-session',
      agent_id: 'agent-mac-studio',
      project_id: 'project-nession',
      origin: 'manual',
      worker_id: null,
      worker_revision: null,
      provider_id: 'claude-code',
      status: 'active',
      created_at: '10:12',
    },
    {
      name: 'agy-5769-proto',
      agent_id: 'agent-mac-studio',
      project_id: 'project-nession',
      origin: 'worker',
      worker_id: 'worker-interactive-fix',
      worker_revision: 2,
      provider_id: 'agy',
      status: 'active',
      created_at: '11:40',
    },
  ];
  const workers = fixture === 'empty' ? [] : [
    {
      worker_id: 'worker-pr-review',
      name: 'PR Review Worker',
      description: 'Read-only code & architecture review worker for nession.',
      revision: 3,
      target: { kind: 'project', project_id: 'project-nession', agent_id: 'agent-mac-studio', path: '/Users/dev/workspace/nession' },
      env_selection: { kind: 'inherit_project', env_files: [] },
      sandbox_profile: 'read-only-strict',
      permission_scope: 'read_only',
      provider_id: 'claude-code',
      launch_mode: 'managed_acp',
      base_prompt: 'Review the target work carefully and report concrete correctness, ownership, and test risks.\n\n{{work}}',
      cleanup_policy: 'reclaim_on_success',
      default_timeout_seconds: 900,
    },
    {
      worker_id: 'worker-daily-triage',
      name: 'Daily Ops Triage',
      description: 'Direct-directory triage worker with explicit ENV override.',
      revision: 1,
      target: { kind: 'direct', agent_id: 'agent-mbp', working_dir: '/srv/ops/triage' },
      env_selection: { kind: 'replace', env_files: ['prod-triage.env'] },
      sandbox_profile: 'standard',
      permission_scope: 'read_only',
      provider_id: 'codex',
      launch_mode: 'managed_acp',
      base_prompt: 'Inspect service health, recent warnings, and summarize actionable items.',
      cleanup_policy: 'reclaim_on_success',
      default_timeout_seconds: 600,
    },
    {
      worker_id: 'worker-interactive-fix',
      name: 'Interactive Fix Worker',
      description: 'Spawns an interactive AGY TUI Session kept alive for pair review.',
      revision: 2,
      target: { kind: 'project', project_id: 'project-nession', agent_id: 'agent-mac-studio', path: '/Users/dev/workspace/nession' },
      env_selection: { kind: 'replace', env_files: ['agy-work.env', 'github-rw.env'] },
      sandbox_profile: '',
      permission_scope: 'workspace_write',
      provider_id: 'agy',
      launch_mode: 'interactive_tui',
      base_prompt: 'Implement the requested change in a dedicated worktree and run targeted verification.\n\n{{work}}',
      cleanup_policy: 'retain_always',
      default_timeout_seconds: 1800,
    },
  ];

  return {
    fixture,
    githubOnline: fixture !== 'github-offline',
    mode: 'web',
    surface: 'workspace', // 'workspace' | 'terminal'
    capability: 'workers', // 'workers' | 'work'
    workSource: 'native', // 'native' | 'github_issue'
    view: 'list', // 'list' | 'detail'
    selectedWorkerId: workers[0]?.worker_id || null,
    selectedSessionName: sessions[0]?.name || null,
    search: '',
    targetFilter: 'all', // 'all' | 'project' | 'direct'
    projects,
    agents,
    works,
    sessions,
    workers,
    overlay: null, // null | { kind: 'form', workerId? } | { kind: 'run', workerId, workRef? } | { kind: 'delete', workerId }
    lastLaunchReceipt: null,
    toast: null,
    seq: 100,
  };
}

export function deleteWorkerPreservingSessions(state, workerId) {
  const beforeSessions = state.sessions.length;
  state.workers = state.workers.filter((w) => w.worker_id !== workerId);
  if (state.selectedWorkerId === workerId) {
    state.selectedWorkerId = state.workers[0]?.worker_id || null;
    state.view = 'list';
  }
  return state.sessions.length === beforeSessions;
}

export function runWorkerAction(state, { workerId, workRef = null, extraPrompt = '' }) {
  const worker = state.workers.find((w) => w.worker_id === workerId);
  if (!worker) return { ok: false, error: 'Worker not found.' };
  const resolved = resolveWorkContext(workRef, state.works, { githubOnline: state.githubOnline });
  if (!resolved.ok) return resolved;

  const prompt = composePrompt({
    basePrompt: worker.base_prompt,
    work: resolved.work,
    extraPrompt,
  });

  state.seq += 1;
  const sessionName = `${worker.worker_id.replace('worker-', 'wk-')}-${state.seq}`;
  const agentId = worker.target.kind === 'project'
    ? (worker.target.agent_id || state.projects.find((p) => p.id === worker.target.project_id)?.default_agent_id || 'agent-mac-studio')
    : worker.target.agent_id;

  const session = {
    name: sessionName,
    agent_id: agentId,
    project_id: worker.target.kind === 'project' ? worker.target.project_id : null,
    origin: 'worker',
    worker_id: worker.worker_id,
    worker_revision: worker.revision,
    provider_id: worker.provider_id,
    launch_mode: worker.launch_mode,
    status: 'active',
    created_at: 'just now',
    work_ref: workRef,
  };
  state.sessions.unshift(session);
  state.selectedSessionName = sessionName;

  if (resolved.work && !resolved.work.bindings.includes(sessionName)) {
    resolved.work.bindings.push(sessionName);
  }

  state.lastLaunchReceipt = {
    sessionName,
    workerId: worker.worker_id,
    workerRevision: worker.revision,
    workRef,
    prompt,
  };
  return { ok: true, session, prompt };
}

function escapeHtml(value) {
  return String(value ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

function highlightPlaceholder(text) {
  return escapeHtml(text).replaceAll('{{work}}', '<span class="w-token">{{work}}</span>');
}

function mountApp() {
  const root = document.getElementById('worker-product');
  if (!root) return;
  const page = root.closest('[data-np-root]') || document;
  const device = page.querySelector('[data-np-device]');

  let state = createInitialState('normal');
  let toastTimer = null;

  const showToast = (msg) => {
    state.toast = msg;
    if (toastTimer) clearTimeout(toastTimer);
    render();
    toastTimer = setTimeout(() => {
      state.toast = null;
      render();
    }, 3200);
  };

  const syncMode = (width) => {
    const nextMode = Number(width) < 760 ? 'app' : 'web';
    if (state.mode !== nextMode) {
      state.mode = nextMode;
      render();
    }
  };

  // Register resize listener BEFORE initial read so Web -> App -> Web transitions always update DOM.
  page.addEventListener('np:resize', (event) => {
    const width = event.detail?.width;
    if (width) syncMode(width);
  });

  if (device) {
    const cssWidth = parseFloat(getComputedStyle(device).getPropertyValue('--np-device-width')) || device.clientWidth || 1180;
    state.mode = cssWidth < 760 ? 'app' : 'web';
  }

  // External scenario switcher (strictly outside .np-device).
  const fixtureButtons = [...page.querySelectorAll('[data-fixture]')];
  const setFixture = (name) => {
    const prevMode = state.mode;
    state = createInitialState(name);
    state.mode = prevMode;
    fixtureButtons.forEach((btn) => btn.setAttribute('aria-pressed', String(btn.dataset.fixture === name)));
    render();
  };
  fixtureButtons.forEach((btn) => btn.addEventListener('click', () => setFixture(btn.dataset.fixture)));

  const projectName = (id) => state.projects.find((p) => p.id === id)?.name || id;
  const agentName = (id) => state.agents.find((a) => a.id === id)?.name || id;

  const filteredWorkers = () => {
    const q = state.search.trim().toLowerCase();
    return state.workers.filter((w) => {
      if (state.targetFilter !== 'all' && w.target.kind !== state.targetFilter) return false;
      if (!q) return true;
      return `${w.name} ${w.worker_id} ${w.provider_id} ${w.description}`.toLowerCase().includes(q);
    });
  };

  const renderEnvSummary = (w) => {
    if (w.env_selection.kind === 'inherit_project') {
      const p = state.projects.find((x) => x.id === w.target.project_id);
      return `Inherit Project (${p ? p.default_envs.join(', ') : 'defaults'})`;
    }
    return w.env_selection.env_files.length
      ? `Replace (${w.env_selection.env_files.join(', ')})`
      : 'None (explicit empty)';
  };

  const renderWorkersList = () => {
    const list = filteredWorkers();
    return `
      <div class="w-head">
        <div>
          <h1>Workers</h1>
          <p>Reusable execution templates. Model, account &amp; credentials are owned by <code>#170</code> ENV.</p>
        </div>
        <div class="w-head-actions">
          <button type="button" class="w-btn primary" data-action="new-worker">New Worker</button>
        </div>
      </div>
      <div class="w-toolbar">
        <input class="w-input w-search" type="search" data-action="search" value="${escapeHtml(state.search)}" placeholder="Search workers or provider…">
        <div class="w-seg" role="group" aria-label="Filter by target kind">
          ${['all', 'project', 'direct'].map((k) => `<button type="button" data-action="filter-target" data-value="${k}" class="${state.targetFilter === k ? 'active' : ''}">${k === 'all' ? 'All' : k === 'project' ? 'Project' : 'Direct'}</button>`).join('')}
        </div>
      </div>
      ${list.length === 0 ? `
        <div class="w-empty">
          <h3>No Workers configured</h3>
          <p>Create a reusable Worker template to run manually, dispatch from Work, or schedule with a Timer.</p>
          <button type="button" class="w-btn primary" data-action="new-worker">Create first Worker</button>
        </div>
      ` : `
        <div class="w-list">
          ${list.map((w) => `
            <div class="w-row">
              <button type="button" class="w-row-main" data-action="open-worker" data-id="${escapeHtml(w.worker_id)}">
                <div class="w-row-title">
                  <strong>${escapeHtml(w.name)}</strong>
                  <span class="w-pill ${w.target.kind}">${w.target.kind === 'project' ? 'Project' : 'Direct'}</span>
                  <span class="w-pill">rev ${w.revision}</span>
                </div>
                <div class="w-row-sub">${escapeHtml(w.description || w.worker_id)}</div>
              </button>
              <div class="w-meta-cell">
                <div><strong>${escapeHtml(w.provider_id)}</strong> · ${escapeHtml(w.launch_mode)}</div>
                <div class="w-row-sub">${escapeHtml(w.target.kind === 'project' ? `Project: ${projectName(w.target.project_id)}` : `${agentName(w.target.agent_id)}:${w.target.working_dir}`)}</div>
              </div>
              <div class="w-meta-cell">
                <div>${escapeHtml(w.permission_scope)}</div>
                <div class="w-row-sub">${escapeHtml(w.cleanup_policy)}</div>
              </div>
              <div class="w-row-actions">
                <button type="button" class="w-btn sm accent" data-action="open-run" data-id="${escapeHtml(w.worker_id)}">Run</button>
              </div>
            </div>
          `).join('')}
        </div>
      `}
      ${state.lastLaunchReceipt ? `
        <div class="w-section">
          <div class="w-note ok">
            <strong>Last launch receipt:</strong> Session <code>${escapeHtml(state.lastLaunchReceipt.sessionName)}</code> created from <code>${escapeHtml(state.lastLaunchReceipt.workerId)}@rev${state.lastLaunchReceipt.workerRevision}</code>${state.lastLaunchReceipt.workRef ? ` · bound to <code>${escapeHtml(state.lastLaunchReceipt.workRef.ref)}</code>` : ''}.
          </div>
        </div>
      ` : ''}
    `;
  };

  const renderWorkerDetail = () => {
    const w = state.workers.find((x) => x.worker_id === state.selectedWorkerId);
    if (!w) return renderWorkersList();
    const spawned = state.sessions.filter((s) => s.worker_id === w.worker_id);
    return `
      <div class="w-detail-header">
        <div>
          <h1>${escapeHtml(w.name)}</h1>
          <div class="w-detail-meta">
            <code>${escapeHtml(w.worker_id)}@rev${w.revision}</code>
            <span class="w-pill ${w.target.kind}">${w.target.kind === 'project' ? 'Project' : 'Direct'}</span>
            <span class="w-pill">${escapeHtml(w.provider_id)}</span>
            <span class="w-pill">${escapeHtml(w.launch_mode)}</span>
          </div>
        </div>
        <div class="w-detail-actions">
          <button type="button" class="w-btn accent" data-action="open-run" data-id="${escapeHtml(w.worker_id)}">Run Worker</button>
          <button type="button" class="w-btn" data-action="edit-worker" data-id="${escapeHtml(w.worker_id)}">Edit</button>
          <button type="button" class="w-btn danger" data-action="confirm-delete" data-id="${escapeHtml(w.worker_id)}">Delete</button>
        </div>
      </div>

      <div class="w-facts">
        <div class="w-fact"><label>Target</label><div>${w.target.kind === 'project' ? `Project <strong>${escapeHtml(projectName(w.target.project_id))}</strong> (${escapeHtml(w.target.path || 'default location')})` : `Direct <code>${escapeHtml(agentName(w.target.agent_id))}:${escapeHtml(w.target.working_dir)}</code>`}</div></div>
        <div class="w-fact"><label>ENV Selection (#170 owns model / account)</label><div>${escapeHtml(renderEnvSummary(w))}</div></div>
        <div class="w-fact"><label>Provider &amp; Launch Mode</label><div><code>${escapeHtml(w.provider_id)}</code> · <code>${escapeHtml(w.launch_mode)}</code></div></div>
        <div class="w-fact"><label>Sandbox &amp; Permission</label><div>${escapeHtml(w.sandbox_profile || 'default')} · <code>${escapeHtml(w.permission_scope)}</code></div></div>
        <div class="w-fact"><label>Cleanup Policy</label><div><code>${escapeHtml(w.cleanup_policy)}</code></div></div>
        <div class="w-fact"><label>Default Timeout</label><div>${w.default_timeout_seconds}s</div></div>
      </div>

      <div class="w-section">
        <h3>Base Prompt Template</h3>
        <div class="w-code-box">${highlightPlaceholder(w.base_prompt)}</div>
        <p class="w-row-sub" style="margin-top:8px">When run with a Work reference, <code>{{work}}</code> is replaced with live <code>## Work Context</code> (or appended automatically if omitted).</p>
      </div>

      <div class="w-section">
        <h3>Spawned Sessions (${spawned.length})</h3>
        ${spawned.length === 0 ? `<p class="w-row-sub">No Sessions launched from this Worker yet.</p>` : spawned.map((s) => `
          <div class="w-session-spawn-row">
            <div>
              <strong>${escapeHtml(s.name)}</strong>
              <span class="w-pill green">rev ${s.worker_revision}</span>
              ${s.work_ref ? `<span class="w-pill">${escapeHtml(s.work_ref.ref)}</span>` : ''}
            </div>
            <span class="w-row-sub">${escapeHtml(agentName(s.agent_id))} · ${escapeHtml(s.created_at)}</span>
          </div>
        `).join('')}
      </div>
    `;
  };

  const renderWorkCapability = () => {
    const items = state.works.filter((w) => w.source === state.workSource);
    return `
      <div class="w-head">
        <div>
          <h1>Work</h1>
          <p>Source-isolated pure references (<code>#2541</code>). Dispatch any Work directly through a reusable Worker template.</p>
        </div>
      </div>
      <div class="w-toolbar">
        <div class="w-seg" role="group" aria-label="Work source">
          <button type="button" data-action="work-source" data-value="native" class="${state.workSource === 'native' ? 'active' : ''}">Nession</button>
          <button type="button" data-action="work-source" data-value="github_issue" class="${state.workSource === 'github_issue' ? 'active' : ''}">GitHub</button>
        </div>
      </div>
      ${state.workSource === 'github_issue' && !state.githubOnline ? `
        <div class="w-note danger" style="margin-bottom:14px">GitHub source is offline. Dispatching a GitHub Work will fail closed without reading stale cached bodies.</div>
      ` : ''}
      <div class="w-list">
        ${items.map((w) => `
          <div class="w-row">
            <div class="w-row-main">
              <div class="w-row-title">
                <strong>${escapeHtml(w.title)}</strong>
                <span class="w-pill">${escapeHtml(w.ref)}</span>
              </div>
              <div class="w-row-sub">${escapeHtml(w.summary)}</div>
            </div>
            <div class="w-meta-cell">${escapeHtml(w.source)}</div>
            <div class="w-meta-cell">${w.bindings.length ? `${w.bindings.length} bound: ${escapeHtml(w.bindings.join(', '))}` : 'No bound Session'}</div>
            <div class="w-row-actions">
              <button type="button" class="w-btn sm accent" data-action="dispatch-work" data-source="${escapeHtml(w.source)}" data-ref="${escapeHtml(w.ref)}" ${state.workers.length === 0 ? 'disabled' : ''}>Dispatch with Worker</button>
            </div>
          </div>
        `).join('')}
      </div>
    `;
  };

  const renderFormOverlay = (overlay) => {
    const existing = overlay.workerId ? state.workers.find((w) => w.worker_id === overlay.workerId) : null;
    const draft = overlay.draft;
    const isDirect = draft.targetKind === 'direct';
    return `
      <div class="w-overlay" data-action="overlay-bg">
        <div class="w-dialog" role="dialog" aria-modal="true" aria-label="${existing ? 'Edit Worker' : 'New Worker'}">
          <div class="w-dialog-head">
            <h2>${existing ? `Edit Worker · rev ${existing.revision}` : 'New Worker'}</h2>
            <button type="button" class="w-btn sm" data-action="close-overlay">Close</button>
          </div>
          <div class="w-dialog-body">
            ${overlay.error ? `<div class="w-note danger">${escapeHtml(overlay.error)}</div>` : ''}
            <label class="w-field">
              <span>Name</span>
              <input class="w-input" data-draft="name" value="${escapeHtml(draft.name)}" placeholder="e.g. PR Review Worker">
            </label>
            <label class="w-field">
              <span>Description</span>
              <input class="w-input" data-draft="description" value="${escapeHtml(draft.description)}" placeholder="Optional short summary">
            </label>
            <div class="w-field">
              <span>Target (Project is optional)</span>
              <div class="w-radio-row">
                <button type="button" class="w-radio-card ${!isDirect ? 'selected' : ''}" data-action="set-target-kind" data-value="project">
                  <strong>Project</strong>
                  <small>Reuse Project Location &amp; defaults</small>
                </button>
                <button type="button" class="w-radio-card ${isDirect ? 'selected' : ''}" data-action="set-target-kind" data-value="direct">
                  <strong>Direct Directory</strong>
                  <small>Specify Agent + absolute path</small>
                </button>
              </div>
            </div>
            ${!isDirect ? `
              <label class="w-field">
                <span>Project</span>
                <select class="w-select" data-draft="projectId">
                  ${state.projects.map((p) => `<option value="${escapeHtml(p.id)}" ${draft.projectId === p.id ? 'selected' : ''}>${escapeHtml(p.name)} (${escapeHtml(p.default_path)})</option>`).join('')}
                </select>
              </label>
            ` : `
              <div class="w-cols-2">
                <label class="w-field">
                  <span>Agent</span>
                  <select class="w-select" data-draft="agentId">
                    ${state.agents.map((a) => `<option value="${escapeHtml(a.id)}" ${draft.agentId === a.id ? 'selected' : ''}>${escapeHtml(a.name)}</option>`).join('')}
                  </select>
                </label>
                <label class="w-field">
                  <span>Working Directory</span>
                  <input class="w-input" data-draft="workingDir" value="${escapeHtml(draft.workingDir)}" placeholder="/srv/ops/triage">
                </label>
              </div>
            `}
            <div class="w-field">
              <span>ENV Selection (<code>#170</code> owns model, account &amp; credentials)</span>
              <div class="w-radio-row">
                <button type="button" class="w-radio-card ${draft.envKind === 'inherit_project' ? 'selected' : ''}" data-action="set-env-kind" data-value="inherit_project" ${isDirect ? 'disabled' : ''}>
                  <strong>Inherit Project ENV</strong>
                  <small>${isDirect ? 'Unavailable in Direct mode' : 'Uses Project default env_profile_ids'}</small>
                </button>
                <button type="button" class="w-radio-card ${draft.envKind === 'replace' ? 'selected' : ''}" data-action="set-env-kind" data-value="replace">
                  <strong>Custom ENV Files</strong>
                  <small>Explicit ordered env files</small>
                </button>
              </div>
              ${draft.envKind === 'replace' ? `<input class="w-input" style="margin-top:6px" data-draft="envFiles" value="${escapeHtml(draft.envFiles)}" placeholder="claude-work.env, github-ro.env">` : ''}
              <small>Model &amp; account fields are intentionally omitted here and resolved from ENV at launch.</small>
            </div>
            <div class="w-cols-2">
              <label class="w-field">
                <span>Provider</span>
                <select class="w-select" data-draft="providerId">
                  ${ALLOWED_PROVIDERS.map((p) => `<option value="${p}" ${draft.providerId === p ? 'selected' : ''}>${p}</option>`).join('')}
                </select>
              </label>
              <label class="w-field">
                <span>Launch Mode</span>
                <select class="w-select" data-draft="launchMode">
                  ${ALLOWED_LAUNCH_MODES.map((m) => `<option value="${m}" ${draft.launchMode === m ? 'selected' : ''}>${m}</option>`).join('')}
                </select>
              </label>
            </div>
            <div class="w-cols-2">
              <label class="w-field">
                <span>Permission Scope</span>
                <select class="w-select" data-draft="permissionScope">
                  <option value="read_only" ${draft.permissionScope === 'read_only' ? 'selected' : ''}>read_only</option>
                  <option value="workspace_write" ${draft.permissionScope === 'workspace_write' ? 'selected' : ''}>workspace_write</option>
                </select>
              </label>
              <label class="w-field">
                <span>Cleanup Policy</span>
                <select class="w-select" data-draft="cleanupPolicy">
                  <option value="reclaim_on_success" ${draft.cleanupPolicy === 'reclaim_on_success' ? 'selected' : ''}>reclaim_on_success</option>
                  <option value="retain_always" ${draft.cleanupPolicy === 'retain_always' ? 'selected' : ''}>retain_always</option>
                </select>
              </label>
            </div>
            <div class="w-cols-2">
              <label class="w-field">
                <span>Sandbox Profile (optional)</span>
                <input class="w-input" data-draft="sandboxProfile" value="${escapeHtml(draft.sandboxProfile)}" placeholder="read-only-strict">
              </label>
              <label class="w-field">
                <span>Default Timeout (seconds)</span>
                <input class="w-input" type="number" data-draft="timeout" value="${escapeHtml(draft.timeout)}">
              </label>
            </div>
            <label class="w-field">
              <span>Base Prompt (supports optional <code>{{work}}</code>)</span>
              <textarea class="w-textarea" data-draft="basePrompt">${escapeHtml(draft.basePrompt)}</textarea>
            </label>
          </div>
          <div class="w-dialog-foot">
            <button type="button" class="w-btn" data-action="close-overlay">Cancel</button>
            <button type="button" class="w-btn primary" data-action="save-worker">${existing ? 'Save revision' : 'Create Worker'}</button>
          </div>
        </div>
      </div>
    `;
  };

  const renderRunOverlay = (overlay) => {
    const worker = state.workers.find((w) => w.worker_id === overlay.workerId) || state.workers[0];
    if (!worker) return '';
    const workRef = overlay.workKey
      ? (() => {
          const [source, ...rest] = overlay.workKey.split(':');
          return { source, ref: rest.join(':') };
        })()
      : null;
    const resolved = resolveWorkContext(workRef, state.works, { githubOnline: state.githubOnline });
    const preview = resolved.ok
      ? composePrompt({ basePrompt: worker.base_prompt, work: resolved.work, extraPrompt: overlay.extraPrompt })
      : '';
    return `
      <div class="w-overlay" data-action="overlay-bg">
        <div class="w-dialog" role="dialog" aria-modal="true" aria-label="Run Worker">
          <div class="w-dialog-head">
            <h2>${overlay.fromWork ? 'Dispatch Work with Worker' : `Run ${escapeHtml(worker.name)}`}</h2>
            <button type="button" class="w-btn sm" data-action="close-overlay">Close</button>
          </div>
          <div class="w-dialog-body">
            ${overlay.fromWork ? `
              <label class="w-field">
                <span>Worker</span>
                <select class="w-select" data-run="workerId">
                  ${state.workers.map((w) => `<option value="${escapeHtml(w.worker_id)}" ${w.worker_id === worker.worker_id ? 'selected' : ''}>${escapeHtml(w.name)} (${escapeHtml(w.provider_id)} · rev ${w.revision})</option>`).join('')}
                </select>
              </label>
            ` : ''}
            <label class="w-field">
              <span>Link Work (optional — pure reference, auto-augments prompt)</span>
              <select class="w-select" data-run="workKey">
                <option value="">None (run base prompt only)</option>
                ${state.works.map((w) => {
                  const key = `${w.source}:${w.ref}`;
                  return `<option value="${escapeHtml(key)}" ${overlay.workKey === key ? 'selected' : ''}>[${escapeHtml(w.source)}] ${escapeHtml(w.ref)} — ${escapeHtml(w.title)}</option>`;
                }).join('')}
              </select>
            </label>
            <label class="w-field">
              <span>Extra Prompt (optional)</span>
              <textarea class="w-textarea" style="min-height:60px" data-run="extraPrompt" placeholder="Optional run-specific note…">${escapeHtml(overlay.extraPrompt || '')}</textarea>
            </label>
            <div class="w-field">
              <span>PromptComposer Preview</span>
              ${resolved.ok
                ? `<div class="w-code-box">${escapeHtml(preview)}</div>`
                : `<div class="w-note danger">${escapeHtml(resolved.error)}</div>`}
              <small>Session provenance records <code>${escapeHtml(worker.worker_id)}@rev${worker.revision}</code>${workRef ? ` and binds <code>${escapeHtml(workRef.ref)}</code>` : ''}.</small>
            </div>
            ${overlay.error ? `<div class="w-note danger">${escapeHtml(overlay.error)}</div>` : ''}
          </div>
          <div class="w-dialog-foot">
            <button type="button" class="w-btn" data-action="close-overlay">Cancel</button>
            <button type="button" class="w-btn accent" data-action="confirm-run">Launch Session</button>
          </div>
        </div>
      </div>
    `;
  };

  const renderDeleteOverlay = (overlay) => {
    const worker = state.workers.find((w) => w.worker_id === overlay.workerId);
    if (!worker) return '';
    return `
      <div class="w-overlay" data-action="overlay-bg">
        <div class="w-dialog" role="dialog" aria-modal="true" aria-label="Delete Worker">
          <div class="w-dialog-head">
            <h2>Delete Worker?</h2>
            <button type="button" class="w-btn sm" data-action="close-overlay">Close</button>
          </div>
          <div class="w-dialog-body">
            <p>Deleting <strong>${escapeHtml(worker.name)}</strong> (<code>${escapeHtml(worker.worker_id)}</code>) removes only the template definition. Existing Projects, Works, and Sessions are preserved.</p>
          </div>
          <div class="w-dialog-foot">
            <button type="button" class="w-btn" data-action="close-overlay">Cancel</button>
            <button type="button" class="w-btn danger" data-action="execute-delete" data-id="${escapeHtml(worker.worker_id)}">Delete Worker</button>
          </div>
        </div>
      </div>
    `;
  };

  const renderOverlay = () => {
    if (!state.overlay) return '';
    if (state.overlay.kind === 'form') return renderFormOverlay(state.overlay);
    if (state.overlay.kind === 'run') return renderRunOverlay(state.overlay);
    if (state.overlay.kind === 'delete') return renderDeleteOverlay(state.overlay);
    return '';
  };

  const renderContent = () => {
    if (state.capability === 'work') return renderWorkCapability();
    return state.view === 'detail' ? renderWorkerDetail() : renderWorkersList();
  };

  const renderTerminal = () => {
    const s = state.sessions.find((x) => x.name === state.selectedSessionName) || state.sessions[0];
    return `
      <div class="w-terminal">
        <div class="w-row-sub">${escapeHtml(s ? `${s.name} · ${agentName(s.agent_id)}` : 'terminal')}</div>
        <pre>~/workspace/nession $ cargo test -p nession-protocol
running 42 tests
test result: ok. 42 passed; 0 failed

~/workspace/nession $ ▋</pre>
        <button type="button" class="w-btn" data-action="open-workspace">Open Workspace</button>
      </div>
    `;
  };

  const render = () => {
    const crumbLabel = state.capability === 'work'
      ? 'Work'
      : (state.view === 'detail'
        ? (state.workers.find((w) => w.worker_id === state.selectedWorkerId)?.name || 'Detail')
        : 'Workers');

    if (state.mode === 'app') {
      root.innerHTML = `
        <div class="w-app-layout" data-mode="app">
          <header class="w-app-header">
            <button type="button" class="w-app-back" data-action="app-back" aria-label="Back">‹</button>
            <strong>${state.surface === 'terminal' ? 'Terminal' : escapeHtml(crumbLabel)}</strong>
            <div class="w-app-header-end">
              ${state.capability === 'workers' && state.view === 'list' && state.surface === 'workspace'
                ? `<button type="button" class="w-btn sm primary" data-action="new-worker">New</button>`
                : ''}
            </div>
          </header>
          ${state.surface === 'terminal' ? renderTerminal() : `
            <div class="w-app-scroll">${renderContent()}</div>
            <div class="w-capsule-zone">
              <button type="button" class="w-return-circle" data-action="open-terminal" aria-label="Return to Terminal">↶</button>
              <div class="w-capsule-pill" role="tablist" aria-label="Workspace capabilities">
                <button type="button" class="w-cap-tab ${state.capability === 'workers' ? 'active' : ''}" data-action="switch-cap" data-value="workers">Workers</button>
                <button type="button" class="w-cap-tab ${state.capability === 'work' ? 'active' : ''}" data-action="switch-cap" data-value="work">Work</button>
              </div>
            </div>
          `}
          ${renderOverlay()}
          ${state.toast ? `<div class="w-toast" role="status">${escapeHtml(state.toast)}</div>` : ''}
        </div>
      `;
    } else {
      root.innerHTML = `
        <div class="w-web-layout" data-mode="web">
          <aside class="w-sidebar" aria-label="Agents and Sessions">
            <div class="w-brand"><span class="w-mark">N</span><span>Nession</span></div>
            <div class="w-sidebar-scroll">
              <div class="w-sidebar-label"><span>Agents</span><span>${state.agents.length}</span></div>
              ${state.agents.map((a) => `
                <div class="w-agent-row"><span class="w-dot ${a.status}"></span><span>${escapeHtml(a.name)}</span><small>${a.status}</small></div>
              `).join('')}
              <div class="w-session-divider"><span>Sessions</span><span>${state.sessions.length}</span></div>
              ${state.sessions.map((s) => `
                <button type="button" class="w-session-row ${s.name === state.selectedSessionName ? 'selected' : ''}" data-action="select-session" data-name="${escapeHtml(s.name)}">
                  <div class="w-session-top">
                    <span class="w-dot online"></span>
                    <strong>${escapeHtml(s.name)}</strong>
                    ${s.origin === 'worker' ? '<span class="w-badge-mini">worker</span>' : ''}
                  </div>
                  <small>${escapeHtml(s.provider_id)}${s.work_ref ? ` · ${escapeHtml(s.work_ref.ref)}` : ''}</small>
                </button>
              `).join('')}
            </div>
            <div class="w-sidebar-foot"><span>Active</span><span>${state.workers.length} workers</span></div>
          </aside>
          <div class="w-web-main">
            ${state.surface === 'terminal' ? renderTerminal() : `
              <div class="w-shell">
                <div class="w-context-bar">
                  <div class="w-crumbs">
                    <span>Workspace</span><span>/</span>
                    ${state.capability === 'workers' && state.view === 'detail'
                      ? `<button type="button" data-action="back-list">Workers</button><span>/</span><strong>${escapeHtml(crumbLabel)}</strong>`
                      : `<strong>${escapeHtml(crumbLabel)}</strong>`}
                  </div>
                  <span>${escapeHtml(state.selectedSessionName || 'no session')}</span>
                </div>
                <div class="w-scroll">${renderContent()}</div>
                <div class="w-capsule-zone">
                  <button type="button" class="w-return-circle" data-action="open-terminal" aria-label="Return to Terminal">↶</button>
                  <div class="w-capsule-pill" role="tablist" aria-label="Workspace capabilities">
                    <button type="button" class="w-cap-tab ${state.capability === 'workers' ? 'active' : ''}" data-action="switch-cap" data-value="workers">Workers</button>
                    <button type="button" class="w-cap-tab ${state.capability === 'work' ? 'active' : ''}" data-action="switch-cap" data-value="work">Work</button>
                  </div>
                </div>
              </div>
            `}
          </div>
          ${renderOverlay()}
          ${state.toast ? `<div class="w-toast" role="status">${escapeHtml(state.toast)}</div>` : ''}
        </div>
      `;
    }
    bindEvents();
  };

  const openForm = (workerId = null) => {
    const existing = workerId ? state.workers.find((w) => w.worker_id === workerId) : null;
    state.overlay = {
      kind: 'form',
      workerId,
      error: '',
      draft: existing ? {
        name: existing.name,
        description: existing.description,
        targetKind: existing.target.kind,
        projectId: existing.target.project_id || state.projects[0].id,
        agentId: existing.target.agent_id || state.agents[0].id,
        workingDir: existing.target.working_dir || '/srv/app',
        envKind: existing.env_selection.kind,
        envFiles: existing.env_selection.env_files.join(', '),
        providerId: existing.provider_id,
        launchMode: existing.launch_mode,
        permissionScope: existing.permission_scope,
        cleanupPolicy: existing.cleanup_policy,
        sandboxProfile: existing.sandbox_profile || '',
        timeout: String(existing.default_timeout_seconds),
        basePrompt: existing.base_prompt,
      } : {
        name: '',
        description: '',
        targetKind: 'project',
        projectId: state.projects[0].id,
        agentId: state.agents[0].id,
        workingDir: '/srv/app',
        envKind: 'inherit_project',
        envFiles: '',
        providerId: 'claude-code',
        launchMode: 'managed_acp',
        permissionScope: 'read_only',
        cleanupPolicy: 'reclaim_on_success',
        sandboxProfile: '',
        timeout: '900',
        basePrompt: 'Analyze the task and report results.\n\n{{work}}',
      },
    };
    render();
  };

  const bindEvents = () => {
    root.querySelectorAll('[data-draft]').forEach((el) => {
      el.addEventListener('input', () => {
        if (state.overlay?.kind === 'form') state.overlay.draft[el.dataset.draft] = el.value;
      });
      el.addEventListener('change', () => {
        if (state.overlay?.kind === 'form') state.overlay.draft[el.dataset.draft] = el.value;
      });
    });

    root.querySelectorAll('[data-run]').forEach((el) => {
      el.addEventListener('input', () => {
        if (state.overlay?.kind === 'run') {
          state.overlay[el.dataset.run] = el.value;
          if (el.dataset.run === 'extraPrompt') {
            const box = root.querySelector('.w-dialog .w-code-box');
            const w = state.workers.find((x) => x.worker_id === state.overlay.workerId);
            const workRef = state.overlay.workKey
              ? { source: state.overlay.workKey.split(':')[0], ref: state.overlay.workKey.split(':').slice(1).join(':') }
              : null;
            const res = resolveWorkContext(workRef, state.works, { githubOnline: state.githubOnline });
            if (box && w && res.ok) {
              box.textContent = composePrompt({ basePrompt: w.base_prompt, work: res.work, extraPrompt: el.value });
            }
          }
        }
      });
      el.addEventListener('change', () => {
        if (state.overlay?.kind === 'run') {
          state.overlay[el.dataset.run] = el.value;
          state.overlay.error = '';
          render();
        }
      });
    });

    root.querySelectorAll('[data-action]').forEach((el) => {
      el.addEventListener('click', (event) => {
        const action = el.dataset.action;
        if (action === 'overlay-bg') {
          if (event.target === el) { state.overlay = null; render(); }
          return;
        }
        if (action === 'close-overlay') { state.overlay = null; render(); return; }
        if (action === 'switch-cap') {
          state.capability = el.dataset.value;
          state.view = 'list';
          state.surface = 'workspace';
          render();
          return;
        }
        if (action === 'work-source') { state.workSource = el.dataset.value; render(); return; }
        if (action === 'open-terminal') { state.surface = 'terminal'; render(); return; }
        if (action === 'open-workspace') { state.surface = 'workspace'; render(); return; }
        if (action === 'app-back') {
          if (state.surface === 'terminal') state.surface = 'workspace';
          else if (state.overlay) state.overlay = null;
          else if (state.capability === 'workers' && state.view === 'detail') state.view = 'list';
          else state.surface = 'terminal';
          render();
          return;
        }
        if (action === 'back-list') { state.view = 'list'; render(); return; }
        if (action === 'select-session') { state.selectedSessionName = el.dataset.name; render(); return; }
        if (action === 'filter-target') { state.targetFilter = el.dataset.value; render(); return; }
        if (action === 'open-worker') { state.selectedWorkerId = el.dataset.id; state.view = 'detail'; render(); return; }
        if (action === 'new-worker') { openForm(null); return; }
        if (action === 'edit-worker') { openForm(el.dataset.id); return; }
        if (action === 'set-target-kind' && state.overlay?.kind === 'form') {
          state.overlay.draft.targetKind = el.dataset.value;
          if (el.dataset.value === 'direct' && state.overlay.draft.envKind === 'inherit_project') {
            state.overlay.draft.envKind = 'replace';
          }
          render();
          return;
        }
        if (action === 'set-env-kind' && state.overlay?.kind === 'form') {
          if (el.dataset.value === 'inherit_project' && state.overlay.draft.targetKind === 'direct') return;
          state.overlay.draft.envKind = el.dataset.value;
          render();
          return;
        }
        if (action === 'save-worker' && state.overlay?.kind === 'form') {
          const d = state.overlay.draft;
          const payload = {
            name: d.name.trim(),
            description: d.description.trim(),
            target: d.targetKind === 'project'
              ? { kind: 'project', project_id: d.projectId, path: state.projects.find((p) => p.id === d.projectId)?.default_path }
              : { kind: 'direct', agent_id: d.agentId, working_dir: d.workingDir.trim() },
            env_selection: d.envKind === 'inherit_project'
              ? { kind: 'inherit_project', env_files: [] }
              : { kind: 'replace', env_files: d.envFiles.split(',').map((s) => s.trim()).filter(Boolean) },
            provider_id: d.providerId,
            launch_mode: d.launchMode,
            permission_scope: d.permissionScope,
            cleanup_policy: d.cleanupPolicy,
            sandbox_profile: d.sandboxProfile.trim(),
            default_timeout_seconds: Number(d.timeout),
            base_prompt: d.basePrompt,
          };
          const errs = validateWorkerInput(payload);
          if (errs.length > 0) {
            state.overlay.error = errs[0];
            render();
            return;
          }
          if (state.overlay.workerId) {
            const idx = state.workers.findIndex((w) => w.worker_id === state.overlay.workerId);
            if (idx >= 0) {
              const prev = state.workers[idx];
              state.workers[idx] = { ...prev, ...payload, revision: prev.revision + 1 };
              state.selectedWorkerId = prev.worker_id;
              state.view = 'detail';
              state.overlay = null;
              showToast(`Saved ${payload.name} (rev ${prev.revision + 1})`);
            }
          } else {
            state.seq += 1;
            const id = `worker-${payload.name.toLowerCase().replace(/[^a-z0-9]+/g, '-').slice(0, 24)}-${state.seq}`;
            state.workers.unshift({ worker_id: id, revision: 1, ...payload });
            state.selectedWorkerId = id;
            state.view = 'detail';
            state.overlay = null;
            showToast(`Created ${payload.name} (rev 1)`);
          }
          return;
        }
        if (action === 'confirm-delete') {
          state.overlay = { kind: 'delete', workerId: el.dataset.id };
          render();
          return;
        }
        if (action === 'execute-delete') {
          deleteWorkerPreservingSessions(state, el.dataset.id);
          state.overlay = null;
          showToast('Worker deleted · existing Sessions preserved');
          return;
        }
        if (action === 'open-run') {
          state.overlay = { kind: 'run', workerId: el.dataset.id, workKey: '', extraPrompt: '', fromWork: false, error: '' };
          render();
          return;
        }
        if (action === 'dispatch-work') {
          state.overlay = {
            kind: 'run',
            workerId: state.workers[0]?.worker_id,
            workKey: `${el.dataset.source}:${el.dataset.ref}`,
            extraPrompt: '',
            fromWork: true,
            error: '',
          };
          render();
          return;
        }
        if (action === 'confirm-run' && state.overlay?.kind === 'run') {
          const workRef = state.overlay.workKey
            ? { source: state.overlay.workKey.split(':')[0], ref: state.overlay.workKey.split(':').slice(1).join(':') }
            : null;
          const res = runWorkerAction(state, {
            workerId: state.overlay.workerId,
            workRef,
            extraPrompt: state.overlay.extraPrompt,
          });
          if (!res.ok) {
            state.overlay.error = res.error;
            render();
            return;
          }
          state.overlay = null;
          showToast(`Launched ${res.session.name}${workRef ? ` · bound ${workRef.ref}` : ''}`);
        }
      });
    });

    const search = root.querySelector('[data-action="search"]');
    if (search) {
      search.addEventListener('input', () => {
        state.search = search.value;
        const pos = search.selectionStart;
        render();
        const next = root.querySelector('[data-action="search"]');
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
