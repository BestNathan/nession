// Unified Project Location & Git Worktree Isolation (#5787). Pure ES module, zero dependencies.

export function defaultWorktreeBaseDir(locationId) {
  return `~/.nession/worktrees/${locationId}`;
}

export function resolveWorktreePath(location, slug) {
  const base = (location.checkout_policy.worktree_base_dir || defaultWorktreeBaseDir(location.location_id)).replace(/\/+$/, '');
  const cleanSlug = String(slug || 'session').toLowerCase().replace(/[^a-z0-9._-]+/g, '-').replace(/^-+|-+$/g, '') || 'session';
  return `${base}/${cleanSlug}`;
}

export function evaluateWorktreeRemoval(wt, activeSessionIds = []) {
  if (wt.ownership !== 'nession_managed') {
    return { allowed: false, code: 'not_managed', reason: `Only nession_managed worktrees can be removed automatically (ownership: ${wt.ownership}).` };
  }
  const boundActive = wt.bound_sessions.filter((id) => activeSessionIds.includes(id));
  if (boundActive.length > 0) {
    return { allowed: false, code: 'retained_active_sibling', reason: `Gate 1 failed: ${boundActive.length} active Session(s) still bound (${boundActive.join(', ')}).` };
  }
  if (wt.dirty) {
    return { allowed: false, code: 'retained_dirty', reason: 'Gate 2 failed: working tree is dirty (uncommitted or untracked files present).' };
  }
  if (wt.unpushed) {
    return { allowed: false, code: 'retained_unpushed', reason: 'Gate 3 failed: branch has unpushed/unmerged commits.' };
  }
  if (wt.outside_base_dir) {
    return { allowed: false, code: 'path_escape', reason: 'Gate 4 failed: canonical path is outside authorized worktree_base_dir.' };
  }
  return { allowed: true, code: 'removed', reason: 'All 4 safety gates passed; worktree cleanly removed.' };
}

export function evaluateLocationDelete(location) {
  if (location.kind === 'existing') {
    return { allowed: true, note: 'Removes Server declaration only; host directory and worktrees are never deleted.' };
  }
  if (location.managed.status !== 'available' || location.managed.lease_count > 0) {
    return { allowed: false, note: `Managed Location delete refused: status=${location.managed.status}, lease_count=${location.managed.lease_count}.` };
  }
  return { allowed: true, note: 'Managed Location is available with 0 leases; safe to delete.' };
}

export function dispatchSession(state, { locationId, checkoutMode, sessionName, branch = '', worktreeId = '' }) {
  const loc = state.locations.find((l) => l.location_id === locationId);
  if (!loc) return { ok: false, error: 'Location not found.' };

  if (loc.kind === 'managed') {
    if (checkoutMode !== 'direct') {
      return { ok: false, error: 'Managed EROFS Location uses its Overlay workspace directly.' };
    }
    const sess = {
      session_id: sessionName,
      location_id: loc.location_id,
      checkout_mode: 'direct',
      worktree_id: null,
      effective_display: `Managed Overlay (${loc.managed.workspace_id})`,
      active: true,
    };
    state.sessions.unshift(sess);
    loc.managed.lease_count += 1;
    loc.managed.status = 'in_use';
    return { ok: true, session: sess };
  }

  // Existing Location
  if (checkoutMode === 'direct') {
    if (loc.checkout_policy.root_protection === 'forbid_direct') {
      return { ok: false, error: 'Direct root checkout refused by root_protection=forbid_direct. Choose New Worktree or Attach Worktree.' };
    }
    const sess = {
      session_id: sessionName,
      location_id: loc.location_id,
      checkout_mode: 'direct',
      worktree_id: null,
      effective_display: loc.path,
      warning: loc.checkout_policy.root_protection === 'warn' ? 'Warning: running directly in root checkout.' : null,
      active: true,
    };
    state.sessions.unshift(sess);
    return { ok: true, session: sess };
  }

  if (!loc.git.is_git_repo) {
    return { ok: false, error: 'Non-Git Existing Location supports direct mode only.' };
  }

  if (checkoutMode === 'new_worktree') {
    if (loc.checkout_policy.fetch_before_worktree && state.fetchOffline) {
      return { ok: false, error: 'git fetch failed (fetch_before_worktree=true); refusing to create worktree from stale base.' };
    }
    const slug = branch || sessionName;
    const wtPath = resolveWorktreePath(loc, slug);
    state.seq += 1;
    const wt = {
      worktree_id: `wt-${state.seq}`,
      path: wtPath,
      branch: branch || `feat/${sessionName}`,
      base_ref: loc.checkout_policy.default_base_ref || 'origin/main',
      ownership: 'nession_managed',
      dirty: false,
      unpushed: false,
      outside_base_dir: false,
      bound_sessions: [sessionName],
    };
    loc.git.worktrees.unshift(wt);
    const sess = {
      session_id: sessionName,
      location_id: loc.location_id,
      checkout_mode: 'worktree',
      worktree_id: wt.worktree_id,
      effective_display: wt.path,
      active: true,
    };
    state.sessions.unshift(sess);
    return { ok: true, session: sess, worktree: wt };
  }

  if (checkoutMode === 'attach_worktree') {
    const wt = loc.git.worktrees.find((w) => w.worktree_id === worktreeId);
    if (!wt) return { ok: false, error: 'Select an existing worktree to attach.' };
    if (!wt.bound_sessions.includes(sessionName)) wt.bound_sessions.push(sessionName);
    const sess = {
      session_id: sessionName,
      location_id: loc.location_id,
      checkout_mode: 'worktree',
      worktree_id: wt.worktree_id,
      effective_display: wt.path,
      active: true,
    };
    state.sessions.unshift(sess);
    return { ok: true, session: sess, worktree: wt };
  }

  return { ok: false, error: `Unknown checkout mode: ${checkoutMode}` };
}

export function createInitialState(scenario = 'healthy') {
  const managedInUse = scenario === 'managed-in-use';
  const nonGit = scenario === 'non-git';
  const locations = [
    {
      location_id: 'loc-mac-main',
      name: 'Mac Local Main',
      kind: 'existing',
      agent_id: 'agent-mac-studio',
      agent_name: 'mac-studio.local',
      path: '/Users/dev/workspace/learn/nession',
      is_default: true,
      checkout_policy: {
        default_mode: nonGit ? 'direct' : 'worktree',
        root_protection: nonGit ? 'none' : 'forbid_direct',
        worktree_base_dir: '',
        default_base_ref: 'origin/main',
        fetch_before_worktree: true,
      },
      git: nonGit
        ? { is_git_repo: false, common_dir: null, head_branch: null, dirty: false, worktrees: [] }
        : {
            is_git_repo: true,
            common_dir: '/Users/dev/workspace/learn/nession/.git',
            head_branch: 'main',
            dirty: false,
            worktrees: [
              {
                worktree_id: 'wt-root',
                path: '/Users/dev/workspace/learn/nession',
                branch: 'main',
                base_ref: 'origin/main',
                ownership: 'attached_existing',
                dirty: false,
                unpushed: false,
                outside_base_dir: false,
                bound_sessions: ['nession-main'],
              },
              {
                worktree_id: 'wt-clean',
                path: '~/.nession/worktrees/loc-mac-main/feat-5770-worker',
                branch: 'feat/5770-worker',
                base_ref: 'origin/main',
                ownership: 'nession_managed',
                dirty: false,
                unpushed: false,
                outside_base_dir: false,
                bound_sessions: [],
              },
              {
                worktree_id: 'wt-dirty',
                path: '~/.nession/worktrees/loc-mac-main/feat-5767-allowlist',
                branch: 'feat/5767-allowlist',
                base_ref: 'origin/main',
                ownership: 'nession_managed',
                dirty: true,
                unpushed: false,
                outside_base_dir: false,
                bound_sessions: [],
              },
              {
                worktree_id: 'wt-unpushed',
                path: '~/.nession/worktrees/loc-mac-main/feat-2541-work',
                branch: 'feat/2541-work',
                base_ref: 'origin/main',
                ownership: 'nession_managed',
                dirty: false,
                unpushed: true,
                outside_base_dir: false,
                bound_sessions: ['agy-2541-work'],
              },
              {
                worktree_id: 'wt-ext',
                path: '/Users/dev/tmp/manual-debug-wt',
                branch: 'debug/local',
                base_ref: 'main',
                ownership: 'external_discovered',
                dirty: false,
                unpushed: false,
                outside_base_dir: true,
                bound_sessions: [],
              },
            ],
          },
    },
    {
      location_id: 'loc-linux-erofs',
      name: 'Linux EROFS Workspace',
      kind: 'managed',
      agent_id: 'agent-linux-01',
      agent_name: 'linux-ci-01',
      is_default: false,
      checkout_policy: {
        default_mode: 'direct',
        root_protection: 'none',
        worktree_base_dir: '',
        default_base_ref: '',
        fetch_before_worktree: false,
      },
      managed: {
        workspace_id: 'ws_8f31a2c4',
        status: managedInUse ? 'in_use' : 'available',
        mounted: managedInUse,
        lease_count: managedInUse ? 1 : 0,
        used_bytes: '412 MB',
        lower_digests: ['sha256:4f9c...e21b', 'sha256:8a11...09d4'],
        overlay_storage: true,
      },
    },
  ];

  const sessions = [
    { session_id: 'nession-main', location_id: 'loc-mac-main', checkout_mode: 'direct', worktree_id: 'wt-root', effective_display: '/Users/dev/workspace/learn/nession', active: true },
    { session_id: 'agy-2541-work', location_id: 'loc-mac-main', checkout_mode: 'worktree', worktree_id: 'wt-unpushed', effective_display: '~/.nession/worktrees/loc-mac-main/feat-2541-work', active: true },
  ];
  if (managedInUse) {
    sessions.push({ session_id: 'linux-build-1', location_id: 'loc-linux-erofs', checkout_mode: 'direct', worktree_id: null, effective_display: 'Managed Overlay (ws_8f31a2c4)', active: true });
  }

  return {
    scenario,
    fetchOffline: scenario === 'fetch-offline',
    mode: 'web',
    view: 'list', // 'list' | 'detail'
    selectedLocationId: locations[0].location_id,
    detailTab: 'overview', // 'overview' | 'worktrees' | 'sessions'
    locations,
    sessions,
    overlay: null,
    toast: null,
    seq: 100,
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

function mountApp() {
  const root = document.getElementById('loc-product');
  if (!root) return;
  const page = root.closest('[data-np-root]') || document;
  const device = page.querySelector('[data-np-device]');

  let state = createInitialState('healthy');
  let toastTimer = null;

  const showToast = (msg) => {
    state.toast = msg;
    if (toastTimer) clearTimeout(toastTimer);
    render();
    toastTimer = setTimeout(() => { state.toast = null; render(); }, 3400);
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
    const prevMode = state.mode;
    state = createInitialState(btn.dataset.scenario);
    state.mode = prevMode;
    scenBtns.forEach((b) => b.setAttribute('aria-pressed', String(b === btn)));
    render();
  }));

  const currentLoc = () => state.locations.find((l) => l.location_id === state.selectedLocationId) || state.locations[0];
  const activeSessionIds = () => state.sessions.filter((s) => s.active).map((s) => s.session_id);

  const renderList = () => `
    <div class="pl-head">
      <div>
        <h1>Project Locations</h1>
        <p>Unified workspace anchors for <code>nession</code> — both user-owned <code>Existing</code> directories and Agent-owned <code>Managed</code> EROFS workspaces.</p>
      </div>
      <div class="pl-actions">
        <button type="button" class="pl-btn accent" data-action="open-dispatch" data-id="${escapeHtml(currentLoc()?.location_id || '')}">Dispatch Session</button>
      </div>
    </div>
    ${state.fetchOffline ? '<div class="pl-note warn" style="margin-bottom:12px">Remote fetch is offline: creating a new worktree with <code>fetch_before_worktree=true</code> will fail closed.</div>' : ''}
    <div class="pl-list">
      ${state.locations.map((loc) => `
        <div class="pl-row">
          <button type="button" class="pl-row-main" data-action="open-loc" data-id="${escapeHtml(loc.location_id)}">
            <div class="pl-row-title">
              <strong>${escapeHtml(loc.name)}</strong>
              <span class="pl-pill ${loc.kind}">${loc.kind}</span>
              ${loc.is_default ? '<span class="pl-pill ok">default</span>' : ''}
              ${loc.kind === 'existing' && loc.checkout_policy.root_protection === 'forbid_direct' ? '<span class="pl-pill warn">forbid_direct</span>' : ''}
            </div>
            <div class="pl-row-sub">
              ${loc.kind === 'existing'
                ? `<code>${escapeHtml(loc.path)}</code>`
                : `<code>${escapeHtml(loc.managed.workspace_id)}</code> · host cache path hidden`}
            </div>
          </button>
          <div class="pl-meta-cell">
            <div>${escapeHtml(loc.agent_name)}</div>
            <div class="pl-row-sub">${loc.kind === 'existing'
              ? (loc.git.is_git_repo ? `Git · ${loc.git.worktrees.length} worktrees` : 'Non-Git (direct only)')
              : `${loc.managed.status} · ${loc.managed.used_bytes}`}</div>
          </div>
          <div class="pl-meta-cell">
            <div><code>${escapeHtml(loc.location_id)}</code></div>
            <div class="pl-row-sub">${state.sessions.filter((s) => s.active && s.location_id === loc.location_id).length} active session(s)</div>
          </div>
          <button type="button" class="pl-btn sm" data-action="open-loc" data-id="${escapeHtml(loc.location_id)}">Open</button>
        </div>
      `).join('')}
    </div>
  `;

  const renderDetail = () => {
    const loc = currentLoc();
    if (!loc) return renderList();
    const locSessions = state.sessions.filter((s) => s.location_id === loc.location_id);
    const delCheck = evaluateLocationDelete(loc);
    return `
      <div class="pl-detail-head">
        <div>
          <h1>${escapeHtml(loc.name)}</h1>
          <div class="pl-meta-row">
            <code>${escapeHtml(loc.location_id)}</code>
            <span class="pl-pill ${loc.kind}">${loc.kind}</span>
            ${loc.is_default ? '<span class="pl-pill ok">default</span>' : ''}
            <span class="pl-pill">${escapeHtml(loc.agent_name)}</span>
          </div>
        </div>
        <div class="pl-actions">
          <button type="button" class="pl-btn accent" data-action="open-dispatch" data-id="${escapeHtml(loc.location_id)}">Dispatch Session</button>
          <button type="button" class="pl-btn danger" data-action="try-delete-loc" data-id="${escapeHtml(loc.location_id)}">Delete Location</button>
        </div>
      </div>

      <div class="pl-tabs" role="tablist">
        <button type="button" class="pl-tab ${state.detailTab === 'overview' ? 'active' : ''}" data-action="tab" data-value="overview">Overview</button>
        ${loc.kind === 'existing' ? `<button type="button" class="pl-tab ${state.detailTab === 'worktrees' ? 'active' : ''}" data-action="tab" data-value="worktrees">Worktrees (${loc.git.worktrees.length})</button>` : ''}
        <button type="button" class="pl-tab ${state.detailTab === 'sessions' ? 'active' : ''}" data-action="tab" data-value="sessions">Sessions (${locSessions.length})</button>
      </div>

      ${state.detailTab === 'overview' ? `
        <div class="pl-facts">
          ${loc.kind === 'existing' ? `
            <div class="pl-fact"><label>Host Directory (user-owned)</label><div><code>${escapeHtml(loc.path)}</code></div></div>
            <div class="pl-fact"><label>Checkout Policy</label><div>default: <code>${escapeHtml(loc.checkout_policy.default_mode)}</code> · root_protection: <code>${escapeHtml(loc.checkout_policy.root_protection)}</code></div></div>
            <div class="pl-fact"><label>Worktree Base Directory</label><div><code>${escapeHtml(loc.checkout_policy.worktree_base_dir || defaultWorktreeBaseDir(loc.location_id))}</code> (default external)</div></div>
            <div class="pl-fact"><label>Git Topology</label><div>${loc.git.is_git_repo ? `<code>common_dir</code> matched · head: <code>${escapeHtml(loc.git.head_branch)}</code> · fetch_before_worktree=${loc.checkout_policy.fetch_before_worktree}` : 'Non-Git directory (direct mode only)'}</div></div>
          ` : `
            <div class="pl-fact"><label>Managed Workspace ID</label><div><code>${escapeHtml(loc.managed.workspace_id)}</code> (host cache path never exposed)</div></div>
            <div class="pl-fact"><label>Overlay Status &amp; Leases</label><div><code>${escapeHtml(loc.managed.status)}</code> · mounted=${loc.managed.mounted} · lease_count=${loc.managed.lease_count}</div></div>
            <div class="pl-fact"><label>Ordered Lower Digests</label><div>${loc.managed.lower_digests.map((d) => `<code>${escapeHtml(d)}</code>`).join(' → ')}</div></div>
            <div class="pl-fact"><label>Durable Usage</label><div>${escapeHtml(loc.managed.used_bytes)} (overlay_storage=${loc.managed.overlay_storage})</div></div>
          `}
        </div>
        <div class="pl-note ${delCheck.allowed ? '' : 'warn'}"><strong>Delete policy:</strong> ${escapeHtml(delCheck.note)}</div>
      ` : state.detailTab === 'worktrees' ? `
        ${!loc.git.is_git_repo ? '<div class="pl-note">This Existing Location is not a Git repository; Worktrees are unavailable.</div>' : loc.git.worktrees.map((wt) => `
          <div class="pl-card">
            <div class="pl-card-top">
              <div>
                <strong>${escapeHtml(wt.branch)}</strong>
                <span class="pl-pill ${wt.ownership === 'nession_managed' ? 'ok' : wt.ownership === 'external_discovered' ? 'warn' : ''}">${escapeHtml(wt.ownership)}</span>
                ${wt.dirty ? '<span class="pl-pill danger">dirty</span>' : ''}
                ${wt.unpushed ? '<span class="pl-pill warn">unpushed</span>' : ''}
              </div>
              <div class="pl-actions">
                <button type="button" class="pl-btn sm" data-action="attach-wt" data-id="${escapeHtml(loc.location_id)}" data-wt="${escapeHtml(wt.worktree_id)}">Attach Session</button>
                <button type="button" class="pl-btn sm danger" data-action="remove-wt" data-id="${escapeHtml(loc.location_id)}" data-wt="${escapeHtml(wt.worktree_id)}">Remove</button>
              </div>
            </div>
            <div class="pl-row-sub"><code>${escapeHtml(wt.path)}</code></div>
            <div class="pl-row-sub">Bound Sessions (${wt.bound_sessions.length}): ${wt.bound_sessions.length ? wt.bound_sessions.map((s) => `<code>${escapeHtml(s)}</code>`).join(', ') : 'none'}</div>
          </div>
        `).join('')}
      ` : `
        ${locSessions.length === 0 ? '<div class="pl-note">No Sessions bound to this Location yet.</div>' : locSessions.map((s) => `
          <div class="pl-card">
            <div class="pl-card-top">
              <div>
                <strong>${escapeHtml(s.session_id)}</strong>
                <span class="pl-pill ${s.active ? 'ok' : ''}">${s.active ? 'active' : 'exited'}</span>
                <span class="pl-pill">${escapeHtml(s.checkout_mode)}</span>
              </div>
              ${s.active ? `<button type="button" class="pl-btn sm danger" data-action="kill-session" data-sid="${escapeHtml(s.session_id)}">Kill Session</button>` : ''}
            </div>
            <div class="pl-row-sub"><code>${escapeHtml(s.effective_display)}</code></div>
          </div>
        `).join('')}
      `}
    `;
  };

  const renderDispatchOverlay = (ov) => {
    const loc = state.locations.find((l) => l.location_id === ov.locationId) || state.locations[0];
    const isManaged = loc.kind === 'managed';
    const isGit = !isManaged && loc.git.is_git_repo;
    const directBlocked = !isManaged && loc.checkout_policy.root_protection === 'forbid_direct';
    const previewPath = isGit && ov.checkoutMode === 'new_worktree' ? resolveWorktreePath(loc, ov.branch || ov.sessionName) : null;
    return `
      <div class="pl-overlay" data-action="overlay-bg">
        <div class="pl-dialog" role="dialog" aria-modal="true" aria-label="Dispatch Session">
          <div class="pl-dialog-head">
            <h2>Dispatch Project Session</h2>
            <button type="button" class="pl-btn sm" data-action="close-overlay">Close</button>
          </div>
          <div class="pl-dialog-body">
            ${ov.error ? `<div class="pl-note danger">${escapeHtml(ov.error)}</div>` : ''}
            <label class="pl-field">
              <span>Project Location</span>
              <select class="pl-select" data-draft="locationId">
                ${state.locations.map((l) => `<option value="${escapeHtml(l.location_id)}" ${l.location_id === loc.location_id ? 'selected' : ''}>${escapeHtml(l.name)} [${l.kind}]${l.is_default ? ' (default)' : ''}</option>`).join('')}
              </select>
            </label>
            <label class="pl-field">
              <span>Session Name</span>
              <input class="pl-input" data-draft="sessionName" value="${escapeHtml(ov.sessionName)}" placeholder="e.g. agy-5787-test">
            </label>
            <div class="pl-field">
              <span>Checkout Mode</span>
              <div class="pl-radio-row">
                <button type="button" class="pl-radio-card ${ov.checkoutMode === 'direct' ? 'selected' : ''}" data-action="set-mode" data-value="direct">
                  <strong>Direct</strong>
                  <small>${directBlocked ? 'Blocked by forbid_direct' : isManaged ? 'Managed Overlay workspace' : 'Use Location root'}</small>
                </button>
                <button type="button" class="pl-radio-card ${ov.checkoutMode === 'new_worktree' ? 'selected' : ''}" data-action="set-mode" data-value="new_worktree" ${!isGit ? 'disabled' : ''}>
                  <strong>New Worktree</strong>
                  <small>${isGit ? 'External isolated checkout' : 'Requires Git repo'}</small>
                </button>
                <button type="button" class="pl-radio-card ${ov.checkoutMode === 'attach_worktree' ? 'selected' : ''}" data-action="set-mode" data-value="attach_worktree" ${!isGit ? 'disabled' : ''}>
                  <strong>Attach Worktree</strong>
                  <small>${isGit ? 'Share existing (1:N)' : 'Requires Git repo'}</small>
                </button>
              </div>
            </div>
            ${ov.checkoutMode === 'new_worktree' && isGit ? `
              <label class="pl-field">
                <span>Branch / Slug</span>
                <input class="pl-input" data-draft="branch" value="${escapeHtml(ov.branch)}" placeholder="feat/5787-locations">
                <small>Worktree path: <code>${escapeHtml(previewPath)}</code></small>
              </label>
            ` : ''}
            ${ov.checkoutMode === 'attach_worktree' && isGit ? `
              <label class="pl-field">
                <span>Existing Worktree</span>
                <select class="pl-select" data-draft="worktreeId">
                  ${loc.git.worktrees.map((w) => `<option value="${escapeHtml(w.worktree_id)}" ${ov.worktreeId === w.worktree_id ? 'selected' : ''}>${escapeHtml(w.branch)} (${escapeHtml(w.ownership)} · ${w.bound_sessions.length} bound)</option>`).join('')}
                </select>
              </label>
            ` : ''}
          </div>
          <div class="pl-dialog-foot">
            <button type="button" class="pl-btn" data-action="close-overlay">Cancel</button>
            <button type="button" class="pl-btn accent" data-action="confirm-dispatch">Create &amp; Bind Session</button>
          </div>
        </div>
      </div>
    `;
  };

  const render = () => {
    const loc = currentLoc();
    const crumb = state.view === 'detail' && loc ? loc.name : 'Locations';
    if (state.mode === 'app') {
      root.innerHTML = `
        <div class="pl-app-layout" data-mode="app">
          <header class="pl-app-header">
            <button type="button" class="pl-app-back" data-action="app-back" aria-label="Back">‹</button>
            <strong>${escapeHtml(crumb)}</strong>
            <div class="pl-app-header-end">
              <button type="button" class="pl-btn sm accent" data-action="open-dispatch" data-id="${escapeHtml(loc?.location_id || '')}">New</button>
            </div>
          </header>
          <div class="pl-app-scroll">${state.view === 'detail' ? renderDetail() : renderList()}</div>
          <div class="pl-capsule-zone">
            <button type="button" class="pl-return-circle" data-action="app-back" aria-label="Back">↶</button>
            <div class="pl-capsule-pill">Projects · nession</div>
          </div>
          ${state.overlay ? renderDispatchOverlay(state.overlay) : ''}
          ${state.toast ? `<div class="pl-toast" role="status">${escapeHtml(state.toast)}</div>` : ''}
        </div>
      `;
    } else {
      root.innerHTML = `
        <div class="pl-web-layout" data-mode="web">
          <aside class="pl-sidebar">
            <div class="pl-brand"><span class="pl-mark">N</span><span>Nession</span></div>
            <div class="pl-side-scroll">
              <div class="pl-side-label">Projects</div>
              <div class="pl-side-row active"><span class="pl-dot"></span><span>nession</span><small>${state.locations.length} loc</small></div>
              <div class="pl-side-label" style="margin-top:12px">Sessions (${state.sessions.filter((s) => s.active).length})</div>
              ${state.sessions.filter((s) => s.active).map((s) => `
                <div class="pl-side-row"><span class="pl-dot"></span><span>${escapeHtml(s.session_id)}</span><small>${escapeHtml(s.checkout_mode)}</small></div>
              `).join('')}
            </div>
            <div class="pl-side-foot"><span>Worktrees</span><span>1:N enabled</span></div>
          </aside>
          <div class="pl-web-main">
            <div class="pl-shell">
              <div class="pl-context-bar">
                <div class="pl-crumbs">
                  <span>Workspace</span><span>/</span><span>Projects</span><span>/</span><span>nession</span><span>/</span>
                  ${state.view === 'detail' ? `<button type="button" data-action="back-list">Locations</button><span>/</span><strong>${escapeHtml(crumb)}</strong>` : '<strong>Locations</strong>'}
                </div>
                <span class="pl-pill ${state.fetchOffline ? 'warn' : 'ok'}">${state.fetchOffline ? 'fetch offline' : 'Git ready'}</span>
              </div>
              <div class="pl-scroll">${state.view === 'detail' ? renderDetail() : renderList()}</div>
              <div class="pl-capsule-zone">
                <button type="button" class="pl-return-circle" data-action="back-list" aria-label="Locations">↶</button>
                <div class="pl-capsule-pill">Projects · nession</div>
              </div>
            </div>
          </div>
          ${state.overlay ? renderDispatchOverlay(state.overlay) : ''}
          ${state.toast ? `<div class="pl-toast" role="status">${escapeHtml(state.toast)}</div>` : ''}
        </div>
      `;
    }
    bindEvents();
  };

  const bindEvents = () => {
    root.querySelectorAll('[data-draft]').forEach((el) => {
      el.addEventListener('input', () => {
        if (state.overlay) state.overlay[el.dataset.draft] = el.value;
      });
      el.addEventListener('change', () => {
        if (state.overlay) {
          state.overlay[el.dataset.draft] = el.value;
          if (el.dataset.draft === 'locationId') {
            const next = state.locations.find((l) => l.location_id === el.value);
            state.overlay.checkoutMode = next?.kind === 'managed' || !next?.git?.is_git_repo ? 'direct' : 'new_worktree';
            state.overlay.error = '';
          }
          render();
        }
      });
    });

    root.querySelectorAll('[data-action]').forEach((el) => {
      el.addEventListener('click', (ev) => {
        const a = el.dataset.action;
        if (a === 'overlay-bg') { if (ev.target === el) { state.overlay = null; render(); } return; }
        if (a === 'close-overlay') { state.overlay = null; render(); return; }
        if (a === 'open-loc') { state.selectedLocationId = el.dataset.id; state.view = 'detail'; state.detailTab = 'overview'; render(); return; }
        if (a === 'back-list' || a === 'app-back') { state.view = 'list'; render(); return; }
        if (a === 'tab') { state.detailTab = el.dataset.value; render(); return; }
        if (a === 'set-mode' && state.overlay) { state.overlay.checkoutMode = el.dataset.value; state.overlay.error = ''; render(); return; }
        if (a === 'open-dispatch') {
          const loc = state.locations.find((l) => l.location_id === el.dataset.id) || state.locations[0];
          state.seq += 1;
          state.overlay = {
            locationId: loc.location_id,
            checkoutMode: loc.kind === 'existing' && loc.git.is_git_repo ? 'new_worktree' : 'direct',
            sessionName: `sess-${state.seq}`,
            branch: `feat/task-${state.seq}`,
            worktreeId: loc.kind === 'existing' && loc.git.worktrees[0] ? loc.git.worktrees[0].worktree_id : '',
            error: '',
          };
          render();
          return;
        }
        if (a === 'attach-wt') {
          const loc = state.locations.find((l) => l.location_id === el.dataset.id);
          state.seq += 1;
          state.overlay = {
            locationId: loc.location_id,
            checkoutMode: 'attach_worktree',
            sessionName: `test-runner-${state.seq}`,
            branch: '',
            worktreeId: el.dataset.wt,
            error: '',
          };
          render();
          return;
        }
        if (a === 'confirm-dispatch' && state.overlay) {
          const res = dispatchSession(state, state.overlay);
          if (!res.ok) { state.overlay.error = res.error; render(); return; }
          state.selectedLocationId = state.overlay.locationId;
          state.view = 'detail';
          state.detailTab = res.worktree ? 'worktrees' : 'sessions';
          state.overlay = null;
          showToast(`Created ${res.session.session_id} (${res.session.checkout_mode})`);
          return;
        }
        if (a === 'remove-wt') {
          const loc = state.locations.find((l) => l.location_id === el.dataset.id);
          const wt = loc?.git.worktrees.find((w) => w.worktree_id === el.dataset.wt);
          if (!wt) return;
          const check = evaluateWorktreeRemoval(wt, activeSessionIds());
          if (!check.allowed) return showToast(check.reason);
          loc.git.worktrees = loc.git.worktrees.filter((w) => w.worktree_id !== wt.worktree_id);
          showToast(check.reason);
          return;
        }
        if (a === 'try-delete-loc') {
          const loc = state.locations.find((l) => l.location_id === el.dataset.id);
          const check = evaluateLocationDelete(loc);
          showToast(check.note);
          return;
        }
        if (a === 'kill-session') {
          const sess = state.sessions.find((s) => s.session_id === el.dataset.sid);
          if (!sess) return;
          sess.active = false;
          const loc = state.locations.find((l) => l.location_id === sess.location_id);
          if (loc?.kind === 'managed' && loc.managed.lease_count > 0) {
            loc.managed.lease_count -= 1;
            if (loc.managed.lease_count === 0) loc.managed.status = 'available';
          }
          showToast(`Killed ${sess.session_id}`);
        }
      });
    });
  };

  render();
}

if (typeof document !== 'undefined') {
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', mountApp, { once: true });
  else mountApp();
}
