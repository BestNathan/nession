/* Interactive mock state machine for #5712:
   Chrome extension browser-level authorization & remote background tab automation.
   Pure client-side mock — zero network calls, zero live Chrome/Agent/credentials. */
(() => {
  'use strict';

  const DEFAULT_AGENT = { agent_id: 'hs-mac-01', display_name: 'HS Mac' };
  const PROFILES = [
    {
      chrome_id: 'daily-chrome',
      display_name: 'HS Mac · Daily Chrome',
      ownership: 'external',
      browser_label: 'Daily Chrome Profile',
    },
    {
      chrome_id: 'managed-ci',
      display_name: 'Isolated Managed Chrome',
      ownership: 'managed',
      browser_label: 'Managed Persistent Profile',
    },
  ];

  function createInitialState() {
    return {
      surface: 'workspace', // 'workspace' | 'mcp-trusted' | 'mcp-handoff'
      deviceWidth: 1180,
      appDepth: 'profile', // 'profiles' | 'profile' | 'tab'
      selectedChromeId: 'daily-chrome',
      managedState: 'running',
      scenario: 'connected-request',
      extension: {
        connected: true,
        paired: true,
        optInRemote: true,
        defaultProfile: true,
        legacyManualMode: false,
        permission: 'granted', // 'granted' | 'missing' | 'revoked'
        clientCap: 'remote-auth-v1', // 'remote-auth-v1' | 'legacy-per-tab'
        generation: 4,
        instanceId: 'inst-gen-4',
        userActiveTab: 'https://mail.personal.example/inbox',
      },
      policies: [
        // { origin, scope, decision: 'allowed_persistent' | 'denied', revision, updatedAt }
      ],
      pendingRequest: null,
      deniedTaskIds: [],
      ownedTab: null, // { tab_id, origin, url, title, docEpoch, active: false, scope, lastReceipt }
      activeTaskCounter: 1,
      audit: [],
      lastNotice: null,
    };
  }

  let state = createInitialState();

  function nowStamp() {
    const d = new Date();
    return d.toISOString().replace('T', ' ').slice(11, 19) + 'Z';
  }

  function logAudit(event, detail) {
    state.audit.unshift({
      ts: nowStamp(),
      event,
      agent_id: DEFAULT_AGENT.agent_id,
      profile: state.selectedChromeId,
      instance_id: state.extension.instanceId,
      detail,
    });
    if (state.audit.length > 40) state.audit.length = 40;
  }

  function effectiveReadiness() {
    const ext = state.extension;
    if (ext.clientCap !== 'remote-auth-v1') return 'unsupported';
    if (!ext.paired) return 'unpaired';
    if (!ext.connected) return 'offline';
    if (ext.permission !== 'granted') return 'local_setup_required';
    if (!ext.optInRemote) return 'manual_only';
    return 'ready';
  }

  function findPolicy(origin) {
    return state.policies.find((p) => p.origin === origin && p.decision === 'allowed_persistent');
  }

  function openOwnedTab(origin, url, title, scope, reason) {
    const nextEpoch = state.ownedTab && state.ownedTab.origin === origin ? state.ownedTab.docEpoch + 1 : 1;
    state.ownedTab = {
      tab_id: state.ownedTab?.tab_id || `owned-bg-${Math.floor(100 + Math.random() * 899)}`,
      origin,
      url,
      title,
      docEpoch: nextEpoch,
      active: false,
      scope,
      lastReceipt: `${reason} · inactive tab · doc_epoch=${nextEpoch} · user active tab unchanged`,
    };
    state.lastNotice = { tone: 'ok', text: `Background owned tab active on ${origin} (doc_epoch=${nextEpoch}). User active tab untouched.` };
    logAudit('tab.owned_opened', `${state.ownedTab.tab_id} origin=${origin} active=false epoch=${nextEpoch}`);
  }

  function clearOwnedTab(reason) {
    if (!state.ownedTab) return;
    const oldId = state.ownedTab.tab_id;
    state.ownedTab = null;
    logAudit('tab.owned_detached', `${oldId} reason=${reason}`);
  }

  function applyScenario(name) {
    const prevSurface = state.surface;
    const prevWidth = state.deviceWidth;
    state = createInitialState();
    state.surface = prevSurface;
    state.deviceWidth = prevWidth;
    state.scenario = name;
    state.appDepth = 'profile';

    switch (name) {
      case 'connected-request':
        state.pendingRequest = {
          request_id: 'req-5712-gh-1',
          task_id: 'task-101',
          origin: 'https://github.com',
          purpose: 'Inspect open PR checks and review comments in BestNathan/nession',
          scope: 'read_and_navigate',
          status: 'pending',
          isCrossOrigin: false,
          expiresIn: '4m 55s',
        };
        logAudit('auth.requested', 'req-5712-gh-1 origin=https://github.com scope=read_and_navigate');
        break;
      case 'cross-origin':
        state.policies.push({
          origin: 'https://github.com',
          scope: 'read_and_navigate',
          decision: 'allowed_persistent',
          revision: 1,
          updatedAt: nowStamp(),
        });
        openOwnedTab(
          'https://github.com',
          'https://github.com/BestNathan/nession/pull/5712',
          'GitHub · PR #5712 (synthetic logged-in)',
          'read_and_navigate',
          'Policy allowed',
        );
        state.pendingRequest = {
          request_id: 'req-5712-xo-2',
          task_id: 'task-102',
          origin: 'https://accounts.other.example',
          purpose: 'Cross-origin navigation triggered from PR link (blocked before attach/read)',
          scope: 'read_only',
          status: 'pending',
          isCrossOrigin: true,
          expiresIn: '4m 40s',
        };
        logAudit('auth.cross_origin_blocked', 'origin=https://accounts.other.example requires fresh approval');
        break;
      case 'remembered-policy':
        state.policies.push({
          origin: 'https://github.com',
          scope: 'read_and_navigate',
          decision: 'allowed_persistent',
          revision: 2,
          updatedAt: nowStamp(),
        });
        openOwnedTab(
          'https://github.com',
          'https://github.com/BestNathan/nession/issues/5712',
          'GitHub · Issue #5712 (synthetic logged-in)',
          'read_and_navigate',
          'Matched remembered policy rev=2 (no prompt)',
        );
        state.lastNotice = { tone: 'ok', text: 'Remembered origin policy allowed https://github.com without prompting.' };
        break;
      case 'permission-missing':
        state.extension.permission = 'missing';
        state.pendingRequest = {
          request_id: 'req-5712-perm-3',
          task_id: 'task-103',
          origin: 'https://github.com',
          purpose: 'Open PR status page',
          scope: 'read_and_navigate',
          status: 'local_setup_required',
          isCrossOrigin: false,
          expiresIn: '-',
        };
        state.lastNotice = { tone: 'error', text: 'local_setup_required: Chrome optional tabs permission is missing. Remote approval cannot bypass Chrome permission prompts.' };
        logAudit('auth.local_setup_required', 'chrome optional tabs permission missing');
        break;
      case 'offline-reconnect':
        state.policies.push({
          origin: 'https://github.com',
          scope: 'read_and_navigate',
          decision: 'allowed_persistent',
          revision: 3,
          updatedAt: nowStamp(),
        });
        state.extension.connected = false;
        state.extension.generation = 4;
        state.extension.instanceId = 'inst-gen-4';
        state.lastNotice = { tone: 'warn', text: 'Extension offline. Durable origin policy preserved; stale document refs rejected. Click Reconnect to establish generation 5.' };
        logAudit('bridge.disconnected', 'inst-gen-4 retired; durable policy kept; user tabs untouched');
        break;
      case 'pending-timeout':
        state.pendingRequest = {
          request_id: 'req-5712-exp-4',
          task_id: 'task-104',
          origin: 'https://github.com',
          purpose: 'Read CI logs in background tab',
          scope: 'read_only',
          status: 'expired',
          isCrossOrigin: false,
          expiresIn: '0s',
        };
        state.lastNotice = { tone: 'warn', text: 'Pending authorization expired before human decision. Zero tabs created.' };
        logAudit('auth.expired', 'req-5712-exp-4 expired; tabs_created=0');
        break;
      case 'unsupported-legacy':
        state.extension.clientCap = 'legacy-per-tab';
        state.lastNotice = { tone: 'error', text: 'unsupported: Legacy extension does not advertise remote-auth v1. Fail closed — no silent fallback to activeTab or Managed Chrome.' };
        logAudit('capability.unsupported', 'legacy extension refused for remote owned-tab creation');
        break;
      default:
        break;
    }
    render();
  }

  function approveRequest(mode) {
    const req = state.pendingRequest;
    if (!req || req.status !== 'pending') return;
    if (effectiveReadiness() !== 'ready') {
      state.lastNotice = { tone: 'error', text: `Cannot execute: profile is ${effectiveReadiness()}.` };
      render();
      return;
    }
    if (mode === 'always') {
      const existing = state.policies.find((p) => p.origin === req.origin);
      if (existing) {
        existing.decision = 'allowed_persistent';
        existing.scope = req.scope;
        existing.revision += 1;
        existing.updatedAt = nowStamp();
      } else {
        state.policies.push({
          origin: req.origin,
          scope: req.scope,
          decision: 'allowed_persistent',
          revision: 1,
          updatedAt: nowStamp(),
        });
      }
      req.status = 'allowed_persistent';
      logAudit('auth.decision', `${req.request_id} decision=always_allow origin=${req.origin}`);
    } else {
      req.status = 'allowed_once';
      logAudit('auth.decision', `${req.request_id} decision=allow_once origin=${req.origin}`);
    }
    openOwnedTab(
      req.origin,
      req.origin === 'https://github.com'
        ? 'https://github.com/BestNathan/nession/pull/5712'
        : `${req.origin}/verify`,
      req.origin === 'https://github.com'
        ? 'GitHub · PR #5712 (synthetic logged-in)'
        : `${new URL(req.origin).host} · Authorized tab`,
      req.scope,
      mode === 'always' ? 'Always allow saved' : 'Allow once approved',
    );
    if (state.deviceWidth < 700) state.appDepth = 'tab';
    render();
  }

  function denyRequest() {
    const req = state.pendingRequest;
    if (!req || req.status !== 'pending') return;
    req.status = 'denied';
    if (!state.deniedTaskIds.includes(req.task_id)) state.deniedTaskIds.push(req.task_id);
    if (req.isCrossOrigin && state.ownedTab) {
      state.ownedTab.lastReceipt = `Cross-origin ${req.origin} denied · remained on ${state.ownedTab.origin}`;
    }
    state.lastNotice = { tone: 'warn', text: `Denied ${req.origin} for ${req.task_id}. Task will not re-prompt.` };
    logAudit('auth.decision', `${req.request_id} decision=deny origin=${req.origin} task=${req.task_id}`);
    render();
  }

  function revokePolicy(origin) {
    state.policies = state.policies.filter((p) => p.origin !== origin);
    if (state.ownedTab && state.ownedTab.origin === origin) {
      clearOwnedTab('policy_revoked');
    }
    state.lastNotice = { tone: 'warn', text: `Revoked ${origin}. Future actions denied and owned tab detached.` };
    logAudit('policy.revoked', `origin=${origin} immediate_detach=true`);
    render();
  }

  function simulateNewAiTask() {
    const origin = 'https://github.com';
    const ready = effectiveReadiness();
    if (ready !== 'ready') {
      state.lastNotice = { tone: 'error', text: `Task blocked: profile state is ${ready}.` };
      logAudit('task.blocked', `reason=${ready}`);
      render();
      return;
    }
    if (findPolicy(origin)) {
      state.activeTaskCounter += 1;
      openOwnedTab(
        origin,
        `https://github.com/BestNathan/nession/pull/5712?task=${state.activeTaskCounter}`,
        `GitHub · PR #5712 (Task #${state.activeTaskCounter})`,
        'read_and_navigate',
        'Remembered policy (no prompt)',
      );
      if (state.deviceWidth < 700) state.appDepth = 'tab';
      render();
      return;
    }
    state.activeTaskCounter += 1;
    state.pendingRequest = {
      request_id: `req-5712-task-${state.activeTaskCounter}`,
      task_id: `task-${200 + state.activeTaskCounter}`,
      origin,
      purpose: `Check CI status and comment draft (Task #${state.activeTaskCounter})`,
      scope: 'read_and_navigate',
      status: 'pending',
      isCrossOrigin: false,
      expiresIn: '5m 00s',
    };
    state.lastNotice = { tone: 'warn', text: 'New task requires origin authorization.' };
    logAudit('auth.requested', `${state.pendingRequest.request_id} origin=${origin}`);
    render();
  }

  function simulateSameOriginNav() {
    if (!state.ownedTab) return;
    if (effectiveReadiness() !== 'ready') {
      state.lastNotice = { tone: 'error', text: `Navigation refused: ${effectiveReadiness()}.` };
      render();
      return;
    }
    const nextUrl = state.ownedTab.url.includes('/issues/')
      ? 'https://github.com/BestNathan/nession/pull/5712'
      : 'https://github.com/BestNathan/nession/issues/5712';
    state.ownedTab.url = nextUrl;
    state.ownedTab.docEpoch += 1;
    state.ownedTab.lastReceipt = `Same-origin nav · doc_epoch=${state.ownedTab.docEpoch} (no local Share Tab)`;
    logAudit('tab.same_origin_nav', `${state.ownedTab.tab_id} doc_epoch=${state.ownedTab.docEpoch}`);
    render();
  }

  function simulateCrossOriginAttempt(kind) {
    if (!state.ownedTab) return;
    const targetOrigin = 'https://accounts.other.example';
    state.pendingRequest = {
      request_id: `req-5712-xo-${Math.floor(10 + Math.random() * 89)}`,
      task_id: `task-xo-${state.activeTaskCounter}`,
      origin: targetOrigin,
      purpose: kind === 'redirect'
        ? 'Automatic 302 redirect detected — read/write/attach stopped'
        : 'Cross-origin navigation requested before issuing navigate',
      scope: 'read_only',
      status: 'pending',
      isCrossOrigin: true,
      expiresIn: '4m 59s',
    };
    state.ownedTab.lastReceipt = `Blocked ${targetOrigin} (${kind}) — awaiting fresh origin approval`;
    state.lastNotice = { tone: 'warn', text: `Cross-origin ${kind} to ${targetOrigin} blocked until approved.` };
    logAudit('auth.cross_origin_blocked', `kind=${kind} origin=${targetOrigin}`);
    render();
  }

  function simulateReconnect() {
    state.extension.connected = true;
    state.extension.paired = true;
    state.extension.generation += 1;
    state.extension.instanceId = `inst-gen-${state.extension.generation}`;
    clearOwnedTab('generation_replaced');
    state.lastNotice = {
      tone: 'ok',
      text: `Reconnected as ${state.extension.instanceId}. Remembered policies (${state.policies.length}) preserved; stale refs rejected; user tabs untouched.`,
    };
    logAudit('bridge.reconnected', `new_generation=${state.extension.instanceId} policies_kept=${state.policies.length}`);
    render();
  }

  function expirePending() {
    if (!state.pendingRequest || state.pendingRequest.status !== 'pending') return;
    state.pendingRequest.status = 'expired';
    state.pendingRequest.expiresIn = '0s';
    state.lastNotice = { tone: 'warn', text: 'Pending request expired. Zero tabs created.' };
    logAudit('auth.expired', `${state.pendingRequest.request_id} tabs_created=0`);
    render();
  }

  function drawOwnedCanvas(canvas, tab) {
    if (!canvas || !tab) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    const w = canvas.width;
    const h = canvas.height;
    ctx.fillStyle = '#ffffff';
    ctx.fillRect(0, 0, w, h);

    // Quiet synthetic logged-in header
    ctx.fillStyle = '#f4f6f8';
    ctx.fillRect(0, 0, w, 46);
    ctx.fillStyle = '#e5e8eb';
    ctx.fillRect(0, 45, w, 1);

    ctx.fillStyle = '#222629';
    ctx.font = '600 14px system-ui, sans-serif';
    ctx.fillText(tab.title, 18, 28);

    ctx.fillStyle = '#2e7d5b';
    ctx.font = '600 11px ui-monospace, monospace';
    ctx.fillText('INACTIVE OWNED TAB · MOCK CAPTURE', w - 238, 27);

    // Synthetic logged-in content
    ctx.fillStyle = '#222629';
    ctx.font = '600 18px system-ui, sans-serif';
    ctx.fillText('Synthetic logged-in session active inside Chrome', 18, 86);

    ctx.fillStyle = '#5f6670';
    ctx.font = '13px system-ui, sans-serif';
    ctx.fillText('Origin: ' + tab.origin + '  ·  doc_epoch: ' + tab.docEpoch + '  ·  tab_id: ' + tab.tab_id, 18, 112);

    ctx.fillStyle = '#f7f8fa';
    ctx.fillRect(18, 134, w - 36, 76);
    ctx.strokeStyle = '#e5e8eb';
    ctx.strokeRect(18, 134, w - 36, 76);

    ctx.fillStyle = '#222629';
    ctx.font = '600 13px system-ui, sans-serif';
    ctx.fillText('CI / Checks summary (synthetic fixture)', 32, 160);
    ctx.fillStyle = '#2e7d5b';
    ctx.font = '12px ui-monospace, monospace';
    ctx.fillText('✓ protocol-integrity   ✓ web-typecheck   ✓ chrome-extension-build', 32, 185);

    ctx.fillStyle = '#697078';
    ctx.font = '11.5px ui-monospace, monospace';
    ctx.fillText('No cookies exported · No OS mouse/keyboard · Preexisting user active tab untouched', 18, h - 18);
  }

  function h(tag, attrs, ...children) {
    const el = document.createElement(tag);
    if (attrs) {
      for (const [k, v] of Object.entries(attrs)) {
        if (v === undefined || v === null || v === false) continue;
        if (k === 'class') el.className = v;
        else if (k === 'text') el.textContent = v;
        else if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2), v);
        else el.setAttribute(k, v === true ? '' : String(v));
      }
    }
    for (const child of children.flat()) {
      if (child === undefined || child === null || child === false) continue;
      el.append(typeof child === 'string' ? document.createTextNode(child) : child);
    }
    return el;
  }

  function readinessBadge(readiness) {
    const map = {
      ready: ['Connected · Remote opt-in active', 'ok'],
      local_setup_required: ['local_setup_required', 'error'],
      manual_only: ['Manual Share Tab only', 'warn'],
      offline: ['Offline', 'warn'],
      unpaired: ['Unpaired', 'warn'],
      unsupported: ['Unsupported legacy client', 'error'],
    };
    const [label, tone] = map[readiness] || [readiness, 'warn'];
    return h('span', { class: 'n-pill', 'data-state': tone, text: label });
  }

  function buildApprovalCard(hostKind) {
    // hostKind: 'workspace' | 'mcp-trusted' | 'mcp-handoff'
    const req = state.pendingRequest;
    if (!req) return null;
    const isPending = req.status === 'pending';
    const tone = req.status === 'denied' || req.status === 'expired' || req.status === 'local_setup_required'
      ? 'error'
      : req.status === 'allowed_once' || req.status === 'allowed_persistent'
        ? 'ok'
        : 'warn';

    const statusLabel = {
      pending: 'Awaiting approval',
      allowed_once: 'Allowed once (this task)',
      allowed_persistent: 'Always allowed (origin policy)',
      denied: 'Denied (no re-prompt)',
      expired: 'Expired (0 tabs created)',
      local_setup_required: 'local_setup_required',
    }[req.status] || req.status;

    const actions = [];
    if (isPending && effectiveReadiness() === 'ready') {
      if (hostKind === 'mcp-handoff') {
        actions.push(
          h('div', {
            class: 'n-mcp-host-note',
            text: 'This host cannot verify an authenticated human click inside the card. Approval cannot be submitted by the assistant or tool arguments.',
          }),
          h('button', {
            type: 'button',
            class: 'n-btn-primary',
            'data-action': 'handoff-to-nession',
            text: 'Open in Nession to approve',
            onclick: () => {
              state.surface = 'workspace';
              logAudit('mcp.handoff', 'opened authenticated Nession Workspace for human decision');
              render();
            },
          }),
        );
      } else {
        actions.push(
          h('button', {
            type: 'button',
            class: 'n-btn-primary',
            'data-action': 'allow-once',
            text: 'Allow once',
            onclick: () => approveRequest('once'),
          }),
          h('button', {
            type: 'button',
            'data-action': 'always-allow',
            text: 'Always allow',
            onclick: () => approveRequest('always'),
          }),
          h('button', {
            type: 'button',
            class: 'n-btn-danger',
            'data-action': 'deny',
            text: 'Deny',
            onclick: denyRequest,
          }),
        );
      }
    }

    const title = req.isCrossOrigin
      ? `Allow cross-origin access to ${new URL(req.origin).host}?`
      : `Allow AI to use ${req.origin.includes('github.com') ? 'GitHub' : new URL(req.origin).host} on HS Mac · Daily Chrome?`;

    return h(
      'section',
      { class: 'n-card n-approval-card', 'aria-label': 'Authorization request' },
      h('div', { class: 'n-card-title' }, h('span', { text: title }), h('span', { class: 'n-pill', 'data-state': tone, text: statusLabel })),
      h(
        'dl',
        { class: 'n-kv' },
        h('dt', { text: 'Origin' }), h('dd', {}, h('code', { text: req.origin })),
        h('dt', { text: 'Purpose' }), h('dd', { text: req.purpose }),
        h('dt', { text: 'Scope' }), h('dd', {}, h('code', { text: req.scope })),
        h('dt', { text: 'Profile' }), h('dd', { text: `HS Mac · Daily Chrome (${state.extension.instanceId})` }),
        h('dt', { text: 'Expires' }), h('dd', { text: req.expiresIn }),
      ),
      actions.length ? h('div', { class: 'n-approval-actions' }, actions) : null,
    );
  }

  function buildNotice() {
    if (!state.lastNotice) return null;
    return h('div', { class: 'n-banner', 'data-tone': state.lastNotice.tone, text: state.lastNotice.text });
  }

  function buildPolicySection() {
    const rows = state.policies.map((p) =>
      h(
        'li',
        { class: 'n-policy-row' },
        h(
          'div',
          { class: 'n-policy-row-info' },
          h('strong', { text: p.origin }),
          h('small', { text: `Always allow · ${p.scope} · rev ${p.revision}` }),
        ),
        h('button', {
          type: 'button',
          class: 'n-btn-sm n-btn-danger',
          'data-action': 'revoke-origin',
          text: 'Revoke',
          onclick: () => revokePolicy(p.origin),
        }),
      ),
    );
    return h(
      'section',
      { class: 'n-card', 'aria-label': 'Origin authorization policy' },
      h('div', { class: 'n-card-title' }, h('span', { text: 'Origin policies' }), h('span', { class: 'n-pill', text: `${state.policies.length} active` })),
      rows.length
        ? h('ul', { class: 'n-policy-list' }, rows)
        : h('p', { class: 'n-muted', text: 'No persistent origins yet. Choose "Always allow" on a request to remember an origin across reconnects.' }),
    );
  }

  function buildOwnedTabPanel() {
    const readiness = effectiveReadiness();
    if (state.selectedChromeId === 'managed-ci') {
      return h(
        'section',
        { class: 'n-card', 'aria-label': 'Managed Chrome profile' },
        h('div', { class: 'n-card-title' }, h('span', { text: 'Isolated Managed Chrome' }), h('span', { class: 'n-pill', 'data-state': 'ok', text: `Managed · ${state.managedState}` })),
        h('p', { class: 'n-muted', text: 'Existing Managed persistent/temporary profile behavior is unchanged. Supports Start / Stop / Delete — separate from Daily Chrome external extension authorization.' }),
        h(
          'div',
          { class: 'n-approval-actions' },
          h('button', { type: 'button', onclick: () => { state.managedState = state.managedState === 'running' ? 'stopped' : 'running'; render(); }, text: state.managedState === 'running' ? 'Stop' : 'Start' }),
          h('button', { type: 'button', class: 'n-btn-danger', disabled: true, text: 'Delete (unchanged)' }),
        ),
      );
    }

    if (readiness === 'local_setup_required') {
      return h(
        'div',
        { class: 'n-empty-viewport', 'data-state-view': 'local_setup_required' },
        h('span', { class: 'n-pill', 'data-state': 'error', text: 'local_setup_required' }),
        h('strong', { text: 'Local Chrome permission required' }),
        h('p', { class: 'n-muted', text: 'Enable optional tabs permission inside Chrome on HS Mac. Remote MCP approvals never simulate or bypass Chrome permission dialogs.' }),
      );
    }
    if (readiness === 'unsupported') {
      return h(
        'div',
        { class: 'n-empty-viewport', 'data-state-view': 'unsupported' },
        h('span', { class: 'n-pill', 'data-state': 'error', text: 'unsupported' }),
        h('strong', { text: 'Upgrade Chrome extension for remote authorization' }),
        h('p', { class: 'n-muted', text: 'Legacy extension detected. Fail closed — no silent fallback to activeTab or Managed Chrome.' }),
      );
    }
    if (readiness === 'manual_only') {
      return h(
        'div',
        { class: 'n-empty-viewport', 'data-state-view': 'manual_only' },
        h('span', { class: 'n-pill', 'data-state': 'warn', text: 'Manual mode' }),
        h('strong', { text: 'Remote browser access is off' }),
        h('p', { class: 'n-muted', text: 'Turn on "Allow AI to use this browser remotely" in the local extension popup. Legacy manual Share Tab remains opt-in.' }),
      );
    }
    if (!state.ownedTab) {
      return h(
        'div',
        { class: 'n-empty-viewport' },
        h('strong', { text: 'No active owned background tab' }),
        h('p', { class: 'n-muted', text: 'Approve a request to create a dedicated inactive tab. User-created tabs remain unlisted and untouched.' }),
      );
    }

    const canvas = h('canvas', { width: 720, height: 270, 'aria-label': 'Owned background tab capture' });
    drawOwnedCanvas(canvas, state.ownedTab);

    return h(
      'div',
      { style: 'display:flex;flex-direction:column;gap:10px;' },
      h(
        'div',
        { class: 'n-tab-toolbar' },
        h('div', { class: 'n-address', text: state.ownedTab.url }),
        h('button', { type: 'button', class: 'n-btn-sm', text: 'Same-origin nav', onclick: simulateSameOriginNav }),
        h('button', { type: 'button', class: 'n-btn-sm', text: 'Cross-origin nav', onclick: () => simulateCrossOriginAttempt('navigate') }),
        h('button', { type: 'button', class: 'n-btn-sm', text: '302 redirect', onclick: () => simulateCrossOriginAttempt('redirect') }),
        h('button', { type: 'button', class: 'n-btn-sm n-btn-danger', text: 'Close owned tab', onclick: () => { clearOwnedTab('explicit_close'); render(); } }),
      ),
      h(
        'div',
        { class: 'n-canvas-wrap' },
        canvas,
        h('div', { class: 'n-receipt-bar' }, h('span', { text: state.ownedTab.lastReceipt }), h('span', { text: `active: false · ${state.ownedTab.scope}` })),
      ),
    );
  }

  function renderWebWorkspace(root) {
    const readiness = effectiveReadiness();
    const shell = h('div', { class: 'n-ws-shell', 'data-owner': 'WorkspaceShell' });

    const instanceBar = h(
      'div',
      { class: 'n-instance-bar' },
      h(
        'div',
        { class: 'n-instance-tabs', role: 'tablist', 'aria-label': 'Chrome profiles' },
        PROFILES.map((p) => {
          const dotState = p.ownership === 'managed' ? (state.managedState === 'running' ? 'ok' : 'warn') : readiness === 'ready' ? 'ok' : readiness === 'local_setup_required' || readiness === 'unsupported' ? 'error' : 'warn';
          return h(
            'button',
            {
              type: 'button',
              role: 'tab',
              class: 'n-instance-chip',
              'aria-selected': String(state.selectedChromeId === p.chrome_id),
              onclick: () => { state.selectedChromeId = p.chrome_id; render(); },
            },
            h('span', { class: 'n-dot', 'data-state': dotState }),
            p.display_name,
          );
        }),
      ),
      h(
        'div',
        { class: 'n-instance-meta' },
        readinessBadge(readiness),
        state.selectedChromeId === 'daily-chrome'
          ? h('button', { type: 'button', class: 'n-btn-sm', text: 'Disconnect', onclick: () => { state.extension.connected = false; clearOwnedTab('disconnect'); logAudit('instance.disconnect', 'external profile disconnected'); render(); } })
          : null,
      ),
    );

    const leftCol = h(
      'div',
      { class: 'n-col-left' },
      buildNotice(),
      buildApprovalCard('workspace'),
      buildPolicySection(),
      h(
        'section',
        { class: 'n-card' },
        h('div', { class: 'n-card-title' }, h('span', { text: 'Connection & privacy' })),
        h(
          'dl',
          { class: 'n-kv' },
          h('dt', { text: 'Generation' }), h('dd', {}, h('code', { text: state.extension.instanceId })),
          h('dt', { text: 'User tabs' }), h('dd', { text: 'Unlisted & untouched by default' }),
          h('dt', { text: 'Manual mode' }), h('dd', { text: state.extension.legacyManualMode ? 'Opt-in compatibility enabled' : 'Off (remote opt-in default)' }),
        ),
      ),
    );

    const rightCol = h('div', { class: 'n-col-right' }, buildOwnedTabPanel());

    const capsuleZone = h(
      'div',
      { class: 'n-capsule-zone', 'data-owner': 'CapsuleZone' },
      h('button', { type: 'button', class: 'n-return-circle', 'aria-label': 'Return to Terminal', title: 'Return to Terminal', text: '>_', onclick: () => { state.lastNotice = { tone: 'ok', text: 'Returned focus to Terminal (mock). Session remains mounted.' }; render(); } }),
      h(
        'div',
        { class: 'n-capability-capsule', role: 'navigation', 'aria-label': 'Workspace capabilities' },
        h('button', { type: 'button', class: 'n-capsule-item', text: 'Files' }),
        h('button', { type: 'button', class: 'n-capsule-item', text: 'Git' }),
        h('button', { type: 'button', class: 'n-capsule-item', 'aria-current': 'true', text: 'Chrome' }),
      ),
    );

    shell.append(instanceBar, h('div', { class: 'n-web-body' }, leftCol, rightCol), capsuleZone);
    root.append(shell);
  }

  function renderAppWorkspace(root) {
    const readiness = effectiveReadiness();
    const panel = h('div', { class: 'n-app-panel', 'data-owner': 'WorkspacePanel' });

    const titles = {
      profiles: 'Chrome',
      profile: state.selectedChromeId === 'daily-chrome' ? 'HS Mac · Daily Chrome' : 'Isolated Managed Chrome',
      tab: state.ownedTab ? new URL(state.ownedTab.origin).host : 'Owned tab',
    };
    const backTarget = state.appDepth === 'tab' ? 'profile' : state.appDepth === 'profile' ? 'profiles' : null;
    const header = h(
      'header',
      { class: 'n-app-page-header', 'data-owner': 'AppPageHeader' },
      h('button', {
        type: 'button',
        class: 'n-btn-sm',
        'data-action': 'app-back',
        'aria-label': backTarget ? `Back to ${backTarget}` : 'Back to Terminal',
        text: '← Back',
        onclick: () => {
          if (backTarget) {
            state.appDepth = backTarget;
          } else {
            state.lastNotice = { tone: 'ok', text: 'Returned to Terminal (mock). Session remains mounted.' };
          }
          render();
        },
      }),
      h('h1', { text: titles[state.appDepth] }),
      readinessBadge(readiness),
    );

    const scroll = h('div', { class: 'n-app-scroll' });
    if (state.appDepth === 'profiles') {
      scroll.append(
        buildNotice(),
        h(
          'ul',
          { class: 'n-app-list' },
          PROFILES.map((p) =>
            h(
              'li',
              {},
              h(
                'button',
                {
                  type: 'button',
                  class: 'n-app-row-btn',
                  onclick: () => { state.selectedChromeId = p.chrome_id; state.appDepth = 'profile'; render(); },
                },
                h('div', { class: 'n-app-row-meta' }, h('strong', { text: p.display_name }), h('small', { text: p.browser_label })),
                h('span', { text: '›' }),
              ),
            ),
          ),
        ),
      );
    } else if (state.appDepth === 'profile') {
      scroll.append(
        buildNotice(),
        buildApprovalCard('workspace'),
        state.ownedTab
          ? h('button', {
              type: 'button',
              class: 'n-app-row-btn',
              onclick: () => { state.appDepth = 'tab'; render(); },
            }, h('div', { class: 'n-app-row-meta' }, h('strong', { text: 'Open owned background tab' }), h('small', { text: `${state.ownedTab.origin} · doc_epoch=${state.ownedTab.docEpoch}` })), h('span', { text: '›' }))
          : null,
        buildPolicySection(),
      );
    } else {
      scroll.append(buildNotice(), buildOwnedTabPanel(), buildApprovalCard('workspace'));
    }

    const capsuleZone = h(
      'div',
      { class: 'n-capsule-zone', 'data-owner': 'CapsuleZone' },
      h(
        'div',
        { class: 'n-capability-capsule', role: 'navigation', 'aria-label': 'Workspace capabilities' },
        h('button', { type: 'button', class: 'n-capsule-item', text: 'Files' }),
        h('button', { type: 'button', class: 'n-capsule-item', text: 'Git' }),
        h('button', { type: 'button', class: 'n-capsule-item', 'aria-current': 'true', text: 'Chrome' }),
      ),
    );

    panel.append(header, scroll, capsuleZone);
    root.append(panel);
  }

  function renderMcpApp(root, trusted) {
    const readiness = effectiveReadiness();
    const shell = h('div', { class: 'n-mcp-shell', 'data-owner': trusted ? 'McpAppTrusted' : 'McpAppHandoff' });
    shell.append(
      h(
        'div',
        { class: 'n-mcp-topbar' },
        h('strong', { text: 'Conversation host · Nession MCP App' }),
        readinessBadge(readiness),
      ),
    );
    const thread = h('div', { class: 'n-mcp-thread' });
    const msg = h('div', { class: 'n-mcp-msg' });
    msg.append(
      h('div', { class: 'n-mcp-user', text: 'Check the open PR checks for BestNathan/nession #5712 using my signed-in Daily Chrome.' }),
      h('p', { class: 'n-mcp-assistant-text', text: readiness === 'ready' ? 'I requested background access through Nession using your paired Daily Chrome profile:' : `Nession reported profile status: ${readiness}.` }),
      buildNotice(),
    );
    const card = buildApprovalCard(trusted ? 'mcp-trusted' : 'mcp-handoff');
    if (card) msg.append(card);
    if (state.ownedTab) {
      const canvas = h('canvas', { width: 640, height: 240, 'aria-label': 'Owned background tab capture in MCP App' });
      drawOwnedCanvas(canvas, state.ownedTab);
      msg.append(
        h(
          'div',
          { class: 'n-canvas-wrap' },
          canvas,
          h('div', { class: 'n-receipt-bar' }, h('span', { text: state.ownedTab.lastReceipt }), h('span', { text: 'Same state store as Workspace' })),
        ),
      );
    } else if (!card) {
      msg.append(h('div', { class: 'n-mcp-card' }, h('p', { class: 'n-muted', text: `No active authorization request or owned tab (profile: ${readiness}).` })));
    }
    thread.append(msg);
    shell.append(thread);
    root.append(shell);
  }

  function syncExternalControls() {
    const badge = document.getElementById('ext-conn-badge');
    const readiness = effectiveReadiness();
    if (badge) {
      badge.textContent = {
        ready: 'Paired · Remote ON',
        local_setup_required: 'Permission missing',
        manual_only: 'Manual only',
        offline: 'Offline',
        unpaired: 'Unpaired',
        unsupported: 'Legacy unsupported',
      }[readiness] || readiness;
      badge.setAttribute('data-tone', readiness === 'ready' ? 'ok' : readiness === 'local_setup_required' || readiness === 'unsupported' ? 'error' : 'warn');
    }
    const optIn = document.getElementById('ext-opt-in');
    if (optIn) optIn.checked = state.extension.optInRemote;
    const defProf = document.getElementById('ext-default-profile');
    if (defProf) defProf.checked = state.extension.defaultProfile;
    const manual = document.getElementById('ext-legacy-manual');
    if (manual) manual.checked = state.extension.legacyManualMode;
    const perm = document.getElementById('ext-permission');
    if (perm) perm.value = state.extension.permission;
    const cap = document.getElementById('ext-client-cap');
    if (cap) cap.value = state.extension.clientCap;
    const userTab = document.getElementById('ext-user-tab-note');
    if (userTab) {
      userTab.textContent = state.extension.legacyManualMode
        ? 'Active: mail.personal.example · manual Share Tab mode enabled (still unlisted unless clicked)'
        : 'Active: mail.personal.example · unlisted in Workspace/MCP · focus preserved';
    }

    document.querySelectorAll('[data-cra-scenario]').forEach((btn) => {
      btn.setAttribute('aria-pressed', String(btn.getAttribute('data-cra-scenario') === state.scenario));
    });
    document.querySelectorAll('[data-cra-surface]').forEach((btn) => {
      btn.setAttribute('aria-pressed', String(btn.getAttribute('data-cra-surface') === state.surface));
    });

    const auditLog = document.getElementById('audit-log');
    const auditCount = document.getElementById('audit-count');
    if (auditCount) auditCount.textContent = String(state.audit.length);
    if (auditLog) {
      auditLog.textContent = state.audit
        .map((e) => `[${e.ts}] ${e.event} (${e.instance_id}) ${e.detail}`)
        .join('\n') || 'No events yet.';
    }
  }

  function render() {
    const product = document.getElementById('product');
    if (!product) return;
    const isApp = state.deviceWidth < 700;
    product.setAttribute('data-surface-mode', isApp ? 'app' : 'web');
    product.setAttribute('data-surface-kind', state.surface);
    product.setAttribute('data-surface-width', String(state.deviceWidth));
    product.replaceChildren();

    if (state.surface === 'mcp-trusted') {
      renderMcpApp(product, true);
    } else if (state.surface === 'mcp-handoff') {
      renderMcpApp(product, false);
    } else if (isApp) {
      renderAppWorkspace(product);
    } else {
      renderWebWorkspace(product);
    }
    syncExternalControls();
  }

  function wire() {
    const root = document.querySelector('[data-np-root]');
    const device = document.querySelector('[data-np-device]');
    if (device) {
      const cssWidth = parseInt(getComputedStyle(device).getPropertyValue('--np-device-width'), 10);
      if (Number.isFinite(cssWidth) && cssWidth > 0) state.deviceWidth = cssWidth;
    }
    if (root) {
      root.addEventListener('np:resize', (ev) => {
        const w = ev?.detail?.width;
        if (Number.isFinite(w) && w > 0) {
          state.deviceWidth = w;
          render();
        }
      });
    }

    document.querySelectorAll('[data-cra-scenario]').forEach((btn) => {
      btn.addEventListener('click', () => applyScenario(btn.getAttribute('data-cra-scenario')));
    });
    document.querySelectorAll('[data-cra-surface]').forEach((btn) => {
      btn.addEventListener('click', () => {
        state.surface = btn.getAttribute('data-cra-surface');
        render();
      });
    });
    document.querySelectorAll('[data-cra-action]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const act = btn.getAttribute('data-cra-action');
        if (act === 'simulate-ai-task') simulateNewAiTask();
        if (act === 'simulate-timeout') expirePending();
        if (act === 'simulate-reconnect') simulateReconnect();
      });
    });

    const optIn = document.getElementById('ext-opt-in');
    if (optIn) optIn.addEventListener('change', (e) => {
      state.extension.optInRemote = e.target.checked;
      if (!e.target.checked) clearOwnedTab('opt_in_revoked');
      logAudit('extension.opt_in', `enabled=${e.target.checked}`);
      render();
    });
    const defProf = document.getElementById('ext-default-profile');
    if (defProf) defProf.addEventListener('change', (e) => {
      state.extension.defaultProfile = e.target.checked;
      logAudit('extension.default_profile', `enabled=${e.target.checked}`);
      render();
    });
    const manual = document.getElementById('ext-legacy-manual');
    if (manual) manual.addEventListener('change', (e) => {
      state.extension.legacyManualMode = e.target.checked;
      logAudit('extension.legacy_manual', `enabled=${e.target.checked}`);
      render();
    });
    const perm = document.getElementById('ext-permission');
    if (perm) perm.addEventListener('change', (e) => {
      state.extension.permission = e.target.value;
      if (state.extension.permission !== 'granted') clearOwnedTab('chrome_permission_revoked');
      logAudit('extension.permission', `state=${e.target.value}`);
      render();
    });
    const cap = document.getElementById('ext-client-cap');
    if (cap) cap.addEventListener('change', (e) => {
      state.extension.clientCap = e.target.value;
      if (state.extension.clientCap !== 'remote-auth-v1') clearOwnedTab('unsupported_client');
      logAudit('extension.capability', `client=${e.target.value}`);
      render();
    });
    const discBtn = document.getElementById('ext-disconnect-btn');
    if (discBtn) discBtn.addEventListener('click', () => {
      state.extension.connected = false;
      clearOwnedTab('disconnect');
      logAudit('bridge.disconnected', 'manual disconnect from popup');
      render();
    });
    const reconBtn = document.getElementById('ext-reconnect-btn');
    if (reconBtn) reconBtn.addEventListener('click', simulateReconnect);
    const revBtn = document.getElementById('ext-revoke-all-btn');
    if (revBtn) revBtn.addEventListener('click', () => {
      state.extension.optInRemote = false;
      state.policies = [];
      clearOwnedTab('revoke_all_opt_in');
      state.lastNotice = { tone: 'warn', text: 'Remote opt-in revoked and all persistent origin policies cleared.' };
      logAudit('extension.revoke_all', 'opt_in=false policies=0');
      render();
    });

    applyScenario('connected-request');
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', wire, { once: true });
  else wire();
})();
