/* Chrome Workspace (#5310) & Local Extension Popup (#5308) interactive mock.
   Pure local state machine + Canvas remote-page renderer. Zero network calls. */
(() => {
  'use strict';

  const TOKEN_BASELINE = 'main 5914dd56b160 (design/generated/web.css)';

  function clone(v) {
    return JSON.parse(JSON.stringify(v));
  }

  function createInitialState() {
    return {
      mode: 'web', // 'web' | 'app'
      viewportWidth: 1180,
      surface: 'workspace', // 'workspace' | 'terminal'
      activeCapability: 'chrome', // 'files' | 'git' | 'chrome' | 'agent'
      appDepth: 'instances', // 'instances' | 'tabs' | 'page'
      scenario: 'healthy-ai',
      inspectorOpen: false,
      modal: null, // null | { type: 'create' } | { type: 'confirm-close-tab', tabId } | { type: 'confirm-delete-instance', chromeId } | { type: 'pairing-guide' }
      addressDraft: null,
      addressError: null,
      typeDraft: '',
      terminalLog: [
        '$ nession status --agent macbook-pro-local',
        'agent macbook-pro-local · online · session sess_dev_41 mounted',
        '$ claude "Verify staging checkout flow in Chrome Workspace"',
        '→ Acquired lease_491a on chr_ext_9a1f / tab_ext_1 (read+interact granted)',
        '→ Waiting in Session — switch back from Workspace anytime without losing terminal state.',
      ],
      selectedAgentId: 'macbook-pro-local',
      selectedChromeId: 'chr_ext_9a1f',
      selectedTabId: 'tab_ext_1',
      activeSubscription: {
        agentId: 'macbook-pro-local',
        chromeId: 'chr_ext_9a1f',
        instanceId: 'inst_ext_gen4',
        tabId: 'tab_ext_1',
        streamMode: 'live-jpeg',
      },
      extensionPopup: {
        profileAlias: 'Personal · Work Profile',
        installationId: 'ext_prof_7c2e',
        pairedAgentId: 'macbook-pro-local',
        paired: true,
        online: true,
        debuggerAttached: true,
        pendingNonce: null,
        lastNotice: 'Connected via local Native Messaging bridge (same-user Unix socket).',
        localTabs: [
          {
            tabId: 'tab_ext_1',
            title: 'Staging Release Checklist · Nession',
            url: 'https://staging.example.test/releases/5310',
            origin: 'https://staging.example.test',
            grant: 'interactive', // 'none' | 'read-only' | 'interactive'
          },
          {
            tabId: 'tab_ext_2',
            title: 'API Latency Dashboard',
            url: 'https://metrics.example.test/latency',
            origin: 'https://metrics.example.test',
            grant: 'read-only',
          },
          {
            tabId: 'tab_ext_3',
            title: 'Personal Banking · Inbox (Unshared)',
            url: 'https://mail.personal.test/inbox',
            origin: 'https://mail.personal.test',
            grant: 'none',
          },
        ],
      },
      agents: {
        'macbook-pro-local': {
          agentId: 'macbook-pro-local',
          label: 'macbook-pro-local (Session Agent)',
          reachable: true,
          supportsHeadful: true,
          supportsHeadless: true,
          supportsExtension: true,
          chromeIds: ['chr_ext_9a1f', 'chr_mng_2b4c'],
        },
        'linux-ci-runner': {
          agentId: 'linux-ci-runner',
          label: 'linux-ci-runner (Remote Linux)',
          reachable: true,
          supportsHeadful: false,
          headfulReason: 'No graphical display session probed (Linux headless only).',
          supportsHeadless: true,
          supportsExtension: false,
          chromeIds: ['chr_mng_8f10'],
        },
      },
      instances: {
        chr_ext_9a1f: {
          chromeId: 'chr_ext_9a1f',
          agentId: 'macbook-pro-local',
          displayName: 'Personal · Work Profile',
          ownership: 'external', // 'external' | 'managed'
          mode: 'headful',
          transport: 'extension',
          persistence: 'external',
          lifecycle: 'running', // 'running' | 'stopped' | 'error'
          connection: 'connected', // 'connected' | 'offline' | 'replaced'
          instanceId: 'inst_ext_gen4',
          expectedInstanceId: 'inst_ext_gen4',
          streamSupported: true,
          tabIds: ['tab_ext_1', 'tab_ext_2'],
        },
        chr_mng_2b4c: {
          chromeId: 'chr_mng_2b4c',
          agentId: 'macbook-pro-local',
          displayName: 'Managed · QA Sandbox',
          ownership: 'managed',
          mode: 'headless',
          transport: 'cdp',
          persistence: 'persistent', // 'persistent' | 'ephemeral'
          accessScope: 'standard',
          lifecycle: 'running',
          connection: 'connected',
          instanceId: 'inst_mng_gen2',
          expectedInstanceId: 'inst_mng_gen2',
          streamSupported: true,
          tabIds: ['tab_mng_1'],
        },
        chr_mng_8f10: {
          chromeId: 'chr_mng_8f10',
          agentId: 'linux-ci-runner',
          displayName: 'CI Headless Verifier',
          ownership: 'managed',
          mode: 'headless',
          transport: 'cdp',
          persistence: 'ephemeral',
          accessScope: 'standard',
          lifecycle: 'running',
          connection: 'connected',
          instanceId: 'inst_ci_gen1',
          expectedInstanceId: 'inst_ci_gen1',
          streamSupported: false, // demonstrates explicit screenshot-refresh fallback
          tabIds: ['tab_ci_1'],
        },
      },
      tabs: {
        tab_ext_1: {
          tabId: 'tab_ext_1',
          chromeId: 'chr_ext_9a1f',
          title: 'Staging Release Checklist · Nession',
          url: 'https://staging.example.test/releases/5310',
          history: ['https://staging.example.test/releases', 'https://staging.example.test/releases/5310'],
          historyIndex: 1,
          docGen: 14,
          frameSeq: 128,
          stale: false,
          revoked: false,
          frameCleared: false,
          lastFrameAt: '17:24:11',
          grant: 'interactive',
          lease: {
            holder: 'ai', // 'none' | 'ai' | 'human'
            actorLabel: 'Claude Code',
            leaseId: 'lease_491a',
            lastAction: 'chrome.click ref_02 "Run preflight check"',
            conflictActive: false,
            conflictMessage: null,
          },
          pageState: {
            kind: 'release-checklist',
            checksRun: 2,
            searchQuery: 'chrome-workspace',
            scrollY: 0,
            lastInteraction: 'Preflight check #2 passed (2/3 checks)',
            axNodes: [
              { ref: 'ref_01', role: 'heading', name: 'Release 5310 Preflight', actionable: false },
              { ref: 'ref_02', role: 'button', name: 'Run preflight check', actionable: true, action: 'run-check' },
              { ref: 'ref_03', role: 'textbox', name: 'Filter checks', value: 'chrome-workspace', actionable: true, action: 'focus-input' },
              { ref: 'ref_04', role: 'button', name: 'Toggle canary flag', actionable: true, action: 'toggle-flag' },
              { ref: 'ref_05', role: 'textbox', name: 'Deploy token', value: '[redacted]', redacted: true, actionable: false },
            ],
            canaryEnabled: false,
          },
        },
        tab_ext_2: {
          tabId: 'tab_ext_2',
          chromeId: 'chr_ext_9a1f',
          title: 'API Latency Dashboard',
          url: 'https://metrics.example.test/latency',
          history: ['https://metrics.example.test/latency'],
          historyIndex: 0,
          docGen: 6,
          frameSeq: 41,
          stale: false,
          revoked: false,
          frameCleared: false,
          lastFrameAt: '17:23:58',
          grant: 'read-only',
          lease: {
            holder: 'none',
            actorLabel: null,
            leaseId: null,
            lastAction: null,
            conflictActive: false,
            conflictMessage: null,
          },
          pageState: {
            kind: 'metrics',
            checksRun: 0,
            searchQuery: '',
            scrollY: 0,
            lastInteraction: 'Read-only observation active',
            axNodes: [
              { ref: 'ref_10', role: 'heading', name: 'P95 API Latency (18ms)', actionable: false },
              { ref: 'ref_11', role: 'button', name: 'Refresh metrics', actionable: true, action: 'run-check' },
            ],
            canaryEnabled: false,
          },
        },
        tab_mng_1: {
          tabId: 'tab_mng_1',
          chromeId: 'chr_mng_2b4c',
          title: 'Sandbox Smoke Fixture · Local',
          url: 'https://fixture.local.test/app',
          history: ['https://fixture.local.test/app'],
          historyIndex: 0,
          docGen: 3,
          frameSeq: 19,
          stale: false,
          revoked: false,
          frameCleared: false,
          lastFrameAt: '17:24:04',
          grant: 'interactive',
          lease: {
            holder: 'none',
            actorLabel: null,
            leaseId: null,
            lastAction: null,
            conflictActive: false,
            conflictMessage: null,
          },
          pageState: {
            kind: 'sandbox-fixture',
            checksRun: 1,
            searchQuery: '',
            scrollY: 0,
            lastInteraction: 'Managed headless profile ready (persistent storage)',
            axNodes: [
              { ref: 'ref_20', role: 'heading', name: 'QA Sandbox Fixture', actionable: false },
              { ref: 'ref_21', role: 'button', name: 'Execute fixture step', actionable: true, action: 'run-check' },
              { ref: 'ref_22', role: 'textbox', name: 'Fixture input', value: '', actionable: true, action: 'focus-input' },
            ],
            canaryEnabled: true,
          },
        },
        tab_ci_1: {
          tabId: 'tab_ci_1',
          chromeId: 'chr_mng_8f10',
          title: 'Linux CI Headless Artifact',
          url: 'https://ci-fixture.internal.test/report',
          history: ['https://ci-fixture.internal.test/report'],
          historyIndex: 0,
          docGen: 2,
          frameSeq: 8,
          stale: false,
          revoked: false,
          frameCleared: false,
          lastFrameAt: '17:22:40',
          grant: 'interactive',
          lease: {
            holder: 'none',
            actorLabel: null,
            leaseId: null,
            lastAction: null,
            conflictActive: false,
            conflictMessage: null,
          },
          pageState: {
            kind: 'ci-report',
            checksRun: 4,
            searchQuery: '',
            scrollY: 0,
            lastInteraction: 'Screenshot refresh fallback (screencast unavailable)',
            axNodes: [
              { ref: 'ref_30', role: 'heading', name: 'Linux CI Headless Report', actionable: false },
              { ref: 'ref_31', role: 'button', name: 'Re-verify snapshot', actionable: true, action: 'run-check' },
            ],
            canaryEnabled: false,
          },
        },
      },
      nextId: 100,
      events: [
        {
          at: '17:24:11',
          unit: 'chrome.view-subscribe',
          scope: 'macbook-pro-local / chr_ext_9a1f@inst_ext_gen4 / tab_ext_1',
          detail: 'Subscribed live-jpeg stream (observe default; AI holds lease_491a)',
        },
      ],
    };
  }

  let state = createInitialState();

  function nowClock() {
    state.nextId += 1;
    const sec = String(10 + (state.nextId % 49)).padStart(2, '0');
    return `17:24:${sec}`;
  }

  function logEvent(unit, detail) {
    const inst = state.instances[state.selectedChromeId];
    const scope = [
      state.selectedAgentId || '-',
      inst ? `${inst.chromeId}@${inst.instanceId}` : '-',
      state.selectedTabId || '-',
    ].join(' / ');
    state.events.unshift({ at: nowClock(), unit, scope, detail });
    if (state.events.length > 24) state.events.pop();
  }

  function getSelectedAgent() {
    return state.agents[state.selectedAgentId] || null;
  }

  function getAgentInstances(agentId) {
    const agent = state.agents[agentId];
    if (!agent) return [];
    return agent.chromeIds
      .map((id) => state.instances[id])
      .filter((inst) => Boolean(inst));
  }

  function getSelectedInstance() {
    const inst = state.instances[state.selectedChromeId];
    if (!inst || inst.agentId !== state.selectedAgentId) return null;
    return inst;
  }

  function getAuthorizedTabs(inst) {
    if (!inst) return [];
    if (inst.ownership === 'external') {
      if (!state.extensionPopup.paired) return [];
      return inst.tabIds
        .map((id) => state.tabs[id])
        .filter((t) => {
          if (!t) return false;
          const local = state.extensionPopup.localTabs.find((lt) => lt.tabId === t.tabId);
          return local && local.grant !== 'none';
        });
    }
    return inst.tabIds.map((id) => state.tabs[id]).filter(Boolean);
  }

  function getSelectedTab() {
    const inst = getSelectedInstance();
    if (!inst) return null;
    const tab = state.tabs[state.selectedTabId];
    if (!tab || tab.chromeId !== inst.chromeId) return null;
    return tab;
  }

  function releaseHumanLease(reason) {
    for (const tab of Object.values(state.tabs)) {
      if (tab.lease.holder === 'human') {
        tab.lease.holder = 'none';
        tab.lease.actorLabel = null;
        tab.lease.leaseId = null;
        tab.lease.conflictActive = false;
        tab.lease.conflictMessage = null;
        logEvent('chrome.lease-release', `Released human lease on ${tab.tabId} (${reason})`);
      }
    }
  }

  function stopSubscription(reason) {
    if (state.activeSubscription) {
      const prev = state.activeSubscription;
      state.activeSubscription = null;
      logEvent(
        'chrome.view-unsubscribe',
        `Stopped stream on ${prev.chromeId}@${prev.instanceId}/${prev.tabId} (${reason})`,
      );
    }
  }

  function syncSubscription(reason) {
    const visible =
      state.surface === 'workspace' &&
      state.activeCapability === 'chrome' &&
      (state.mode === 'web' || state.appDepth === 'page');

    const agent = getSelectedAgent();
    const inst = getSelectedInstance();
    const tab = getSelectedTab();

    const canSubscribe =
      visible &&
      agent &&
      agent.reachable &&
      inst &&
      inst.lifecycle === 'running' &&
      inst.connection === 'connected' &&
      inst.instanceId === inst.expectedInstanceId &&
      tab &&
      !tab.revoked &&
      tab.grant !== 'none';

    if (!canSubscribe) {
      stopSubscription(reason);
      return;
    }

    const desired = {
      agentId: agent.agentId,
      chromeId: inst.chromeId,
      instanceId: inst.instanceId,
      tabId: tab.tabId,
      streamMode: inst.streamSupported ? 'live-jpeg' : 'screenshot-refresh',
    };

    const cur = state.activeSubscription;
    if (
      cur &&
      cur.agentId === desired.agentId &&
      cur.chromeId === desired.chromeId &&
      cur.instanceId === desired.instanceId &&
      cur.tabId === desired.tabId
    ) {
      return;
    }

    if (cur) stopSubscription(`retarget: ${reason}`);
    state.activeSubscription = desired;
    logEvent(
      'chrome.view-subscribe',
      `Subscribed ${desired.streamMode} on ${desired.chromeId}@${desired.instanceId}/${desired.tabId}`,
    );
  }

  function isTabInputAllowed(inst, tab) {
    const agent = getSelectedAgent();
    if (!agent || !agent.reachable) return { ok: false, reason: 'Agent unreachable' };
    if (!inst) return { ok: false, reason: 'No Chrome instance selected' };
    if (inst.lifecycle !== 'running') return { ok: false, reason: `Instance is ${inst.lifecycle}` };
    if (inst.connection !== 'connected') return { ok: false, reason: `Chrome is ${inst.connection}` };
    if (inst.instanceId !== inst.expectedInstanceId) {
      return { ok: false, reason: 'Instance generation replaced (stale expected_instance_id)' };
    }
    if (!tab) return { ok: false, reason: 'No tab selected' };
    if (tab.revoked || tab.grant === 'none') return { ok: false, reason: 'Local permission revoked' };
    if (tab.grant === 'read-only') return { ok: false, reason: 'External tab is Read only (grant Interactive in extension popup)' };
    if (tab.stale) return { ok: false, reason: 'Document/frame is stale — refresh before sending input' };
    if (tab.lease.holder !== 'human') {
      return { ok: false, reason: 'Observing only — click Take control to acquire mutation lease' };
    }
    return { ok: true, reason: null };
  }

  // ---------- Actions ----------
  function selectAgent(agentId) {
    if (!state.agents[agentId]) return;
    releaseHumanLease('agent-switch');
    stopSubscription('agent-switch');
    state.selectedAgentId = agentId;
    state.addressDraft = null;
    state.addressError = null;
    const instances = getAgentInstances(agentId);
    if (instances.length > 0) {
      state.selectedChromeId = instances[0].chromeId;
      const tabs = getAuthorizedTabs(instances[0]);
      state.selectedTabId = tabs.length > 0 ? tabs[0].tabId : null;
    } else {
      state.selectedChromeId = null;
      state.selectedTabId = null;
    }
    if (state.mode === 'app') state.appDepth = 'instances';
    logEvent('chrome.list', `Switched Agent scope to ${agentId} (no cross-Agent fallback)`);
    syncSubscription('agent-switch');
    renderAll();
  }

  function selectInstance(chromeId, pushToTabsInApp) {
    const inst = state.instances[chromeId];
    if (!inst || inst.agentId !== state.selectedAgentId) return;
    if (state.selectedChromeId !== chromeId) {
      releaseHumanLease('instance-switch');
      stopSubscription('instance-switch');
    }
    state.selectedChromeId = chromeId;
    state.addressDraft = null;
    state.addressError = null;
    const tabs = getAuthorizedTabs(inst);
    if (!tabs.some((t) => t.tabId === state.selectedTabId)) {
      state.selectedTabId = tabs.length > 0 ? tabs[0].tabId : null;
    }
    if (state.mode === 'app' && pushToTabsInApp) {
      state.appDepth = 'tabs';
    }
    logEvent('chrome.tabs', `Selected instance ${inst.chromeId}@${inst.instanceId}`);
    syncSubscription('instance-switch');
    renderAll();
  }

  function selectTab(tabId, pushToPageInApp) {
    const inst = getSelectedInstance();
    if (!inst) return;
    const tab = state.tabs[tabId];
    if (!tab || tab.chromeId !== inst.chromeId) return;
    if (state.selectedTabId !== tabId) {
      releaseHumanLease('tab-switch');
      stopSubscription('tab-switch');
    }
    state.selectedTabId = tabId;
    state.addressDraft = null;
    state.addressError = null;
    if (state.mode === 'app' && pushToPageInApp) {
      state.appDepth = 'page';
    }
    logEvent('chrome.tab-activate', `Focused ${tabId} (doc_gen=${tab.docGen})`);
    syncSubscription('tab-switch');
    renderAll();
  }

  function openNewTab() {
    const inst = getSelectedInstance();
    if (!inst || inst.lifecycle !== 'running' || inst.connection !== 'connected') return;
    if (inst.ownership === 'external' && (!state.extensionPopup.paired || !state.extensionPopup.online)) return;
    state.nextId += 1;
    const tabId = `tab_new_${state.nextId}`;
    const tab = {
      tabId,
      chromeId: inst.chromeId,
      title: 'New Tab · Nession Fixture',
      url: 'https://staging.example.test/new-check',
      history: ['https://staging.example.test/new-check'],
      historyIndex: 0,
      docGen: 1,
      frameSeq: 1,
      stale: false,
      revoked: false,
      frameCleared: false,
      lastFrameAt: nowClock(),
      grant: 'interactive',
      lease: {
        holder: 'none',
        actorLabel: null,
        leaseId: null,
        lastAction: null,
        conflictActive: false,
        conflictMessage: null,
      },
      pageState: {
        kind: 'sandbox-fixture',
        checksRun: 0,
        searchQuery: '',
        scrollY: 0,
        lastInteraction: 'Opened new authorized tab',
        axNodes: [
          { ref: `ref_${state.nextId}1`, role: 'heading', name: 'New Check Page', actionable: false },
          { ref: `ref_${state.nextId}2`, role: 'button', name: 'Run check', actionable: true, action: 'run-check' },
        ],
        canaryEnabled: false,
      },
    };
    state.tabs[tabId] = tab;
    inst.tabIds.push(tabId);
    if (inst.ownership === 'external') {
      state.extensionPopup.localTabs.push({
        tabId,
        title: tab.title,
        url: tab.url,
        origin: 'https://staging.example.test',
        grant: 'interactive',
      });
    }
    logEvent('chrome.tab-open', `Opened ${tabId} in ${inst.chromeId}`);
    selectTab(tabId, state.mode === 'app');
  }

  function requestCloseTab(tabId) {
    const inst = getSelectedInstance();
    if (!inst) return;
    if (inst.ownership === 'external') {
      state.modal = { type: 'confirm-close-tab', tabId };
      renderAll();
      return;
    }
    closeTabConfirmed(tabId);
  }

  function closeTabConfirmed(tabId) {
    const inst = getSelectedInstance();
    if (!inst) return;
    if (state.selectedTabId === tabId) {
      releaseHumanLease('tab-close');
      stopSubscription('tab-close');
    }
    inst.tabIds = inst.tabIds.filter((id) => id !== tabId);
    delete state.tabs[tabId];
    if (inst.ownership === 'external') {
      state.extensionPopup.localTabs = state.extensionPopup.localTabs.filter((t) => t.tabId !== tabId);
    }
    const remaining = getAuthorizedTabs(inst);
    if (state.selectedTabId === tabId) {
      state.selectedTabId = remaining.length > 0 ? remaining[0].tabId : null;
      if (state.mode === 'app' && !state.selectedTabId) state.appDepth = 'tabs';
    }
    state.modal = null;
    logEvent('chrome.tab-close', `Closed ${tabId} in ${inst.chromeId}`);
    syncSubscription('tab-close');
    renderAll();
  }

  function requestTakeControl(force) {
    const inst = getSelectedInstance();
    const tab = getSelectedTab();
    if (!inst || !tab) return;
    if (tab.revoked || tab.grant === 'none' || tab.grant === 'read-only' || tab.stale) return;
    if (inst.lifecycle !== 'running' || inst.connection !== 'connected' || inst.instanceId !== inst.expectedInstanceId) {
      return;
    }

    if (tab.lease.holder === 'ai' && tab.lease.conflictActive && !force) {
      tab.lease.conflictMessage =
        `Lease conflict: ${tab.lease.actorLabel} (${tab.lease.leaseId}) has an active mutation in flight. Use Force takeover to fence AI.`;
      logEvent('chrome.lease-acquire', `409 lease_conflict on ${tab.tabId} (held by ${tab.lease.leaseId})`);
      renderAll();
      return;
    }

    state.nextId += 1;
    const prev = tab.lease.holder === 'ai' ? ` (fenced ${tab.lease.leaseId})` : '';
    tab.lease = {
      holder: 'human',
      actorLabel: 'You (Workspace)',
      leaseId: `lease_h_${state.nextId}`,
      lastAction: null,
      conflictActive: false,
      conflictMessage: null,
    };
    logEvent('chrome.lease-acquire', `Acquired ${tab.lease.leaseId} on ${tab.tabId}${prev}`);
    renderAll();
  }

  function performPageAction(unit, detail, updater) {
    const inst = getSelectedInstance();
    const tab = getSelectedTab();
    const gate = isTabInputAllowed(inst, tab);
    if (!gate.ok) {
      logEvent(unit, `Denied: ${gate.reason}`);
      renderAll();
      return;
    }
    updater(tab);
    tab.frameSeq += 1;
    tab.lastFrameAt = nowClock();
    logEvent(
      unit,
      `${detail} [inst=${inst.instanceId} doc_gen=${tab.docGen} frame_seq=${tab.frameSeq} lease=${tab.lease.leaseId}]`,
    );
    renderAll();
  }

  function navigateTab(rawUrl) {
    const trimmed = String(rawUrl || '').trim();
    if (!/^https?:\/\/[a-z0-9.-]+/i.test(trimmed)) {
      state.addressError = 'Blocked URL: only http:// or https:// origins are permitted (no chrome://, file://, or javascript:).';
      logEvent('chrome.navigate', `Rejected invalid URL "${trimmed}"`);
      renderAll();
      return;
    }
    state.addressError = null;
    state.addressDraft = null;
    performPageAction('chrome.navigate', `Navigate to ${trimmed}`, (tab) => {
      tab.history = tab.history.slice(0, tab.historyIndex + 1);
      tab.history.push(trimmed);
      tab.historyIndex = tab.history.length - 1;
      tab.url = trimmed;
      tab.docGen += 1;
      tab.pageState.lastInteraction = `Navigated to ${trimmed} (doc_gen=${tab.docGen})`;
    });
  }

  function reloadOrRefreshTab() {
    const inst = getSelectedInstance();
    const tab = getSelectedTab();
    if (!inst || !tab || tab.revoked || inst.connection !== 'connected' || inst.lifecycle !== 'running') return;
    if (inst.instanceId !== inst.expectedInstanceId) {
      // Explicit rebind to new instance generation
      inst.expectedInstanceId = inst.instanceId;
      logEvent('chrome.status', `Explicitly accepted replacement generation ${inst.instanceId}`);
    }
    tab.stale = false;
    tab.frameSeq += 1;
    tab.lastFrameAt = nowClock();
    tab.pageState.lastInteraction = `Refreshed frame #${tab.frameSeq} (doc_gen=${tab.docGen})`;
    logEvent('chrome.screenshot', `Refreshed ${tab.tabId} doc_gen=${tab.docGen} frame_seq=${tab.frameSeq}`);
    syncSubscription('refresh');
    renderAll();
  }

  function createManagedInstance(form) {
    const agent = getSelectedAgent();
    if (!agent || !agent.reachable) return { error: 'Selected Agent is unreachable.' };
    const name = String(form.displayName || '').trim();
    if (!name) return { error: 'Display name is required.' };
    if (form.mode === 'headful' && !agent.supportsHeadful) {
      return { error: agent.headfulReason || 'Headful launch is unsupported on this Agent.' };
    }
    state.nextId += 1;
    const chromeId = `chr_mng_${state.nextId}`;
    const instanceId = `inst_mng_${state.nextId}_g1`;
    const tabId = `tab_mng_${state.nextId}`;
    state.instances[chromeId] = {
      chromeId,
      agentId: agent.agentId,
      displayName: name,
      ownership: 'managed',
      mode: form.mode,
      transport: 'cdp',
      persistence: form.persistence,
      accessScope: form.accessScope || 'standard',
      lifecycle: 'running',
      connection: 'connected',
      instanceId,
      expectedInstanceId: instanceId,
      streamSupported: true,
      tabIds: [tabId],
    };
    state.tabs[tabId] = {
      tabId,
      chromeId,
      title: `${name} · Ready`,
      url: 'https://fixture.local.test/start',
      history: ['https://fixture.local.test/start'],
      historyIndex: 0,
      docGen: 1,
      frameSeq: 1,
      stale: false,
      revoked: false,
      frameCleared: false,
      lastFrameAt: nowClock(),
      grant: form.accessScope === 'read-only' ? 'read-only' : 'interactive',
      lease: {
        holder: 'none',
        actorLabel: null,
        leaseId: null,
        lastAction: null,
        conflictActive: false,
        conflictMessage: null,
      },
      pageState: {
        kind: 'sandbox-fixture',
        checksRun: 0,
        searchQuery: '',
        scrollY: 0,
        lastInteraction: `Created ${form.mode} / ${form.persistence} managed Chrome`,
        axNodes: [
          { ref: `ref_${state.nextId}a`, role: 'heading', name: name, actionable: false },
          { ref: `ref_${state.nextId}b`, role: 'button', name: 'Run smoke step', actionable: true, action: 'run-check' },
        ],
        canaryEnabled: false,
      },
    };
    agent.chromeIds.push(chromeId);
    state.modal = null;
    logEvent('chrome.create', `Created managed ${chromeId} (${form.mode}, ${form.persistence}) on ${agent.agentId}`);
    selectInstance(chromeId, state.mode === 'app');
    return { ok: true, chromeId };
  }

  function stopOrStartManagedInstance(chromeId) {
    const inst = state.instances[chromeId];
    if (!inst || inst.ownership !== 'managed') return;
    if (inst.lifecycle === 'running') {
      releaseHumanLease('instance-stop');
      stopSubscription('instance-stop');
      inst.lifecycle = 'stopped';
      inst.connection = 'offline';
      logEvent(
        'chrome.stop',
        `Stopped ${chromeId} (${inst.persistence === 'persistent' ? 'persistent profile retained' : 'ephemeral runtime cleared'})`,
      );
    } else {
      state.nextId += 1;
      inst.lifecycle = 'running';
      inst.connection = 'connected';
      inst.instanceId = `inst_mng_${state.nextId}_g2`;
      inst.expectedInstanceId = inst.instanceId;
      logEvent('chrome.start', `Started ${chromeId} with new generation ${inst.instanceId}`);
      syncSubscription('instance-start');
    }
    renderAll();
  }

  function deleteManagedInstance(chromeId) {
    const inst = state.instances[chromeId];
    if (!inst || inst.ownership !== 'managed') return;
    releaseHumanLease('instance-delete');
    stopSubscription('instance-delete');
    const agent = state.agents[inst.agentId];
    if (agent) agent.chromeIds = agent.chromeIds.filter((id) => id !== chromeId);
    for (const tid of inst.tabIds) delete state.tabs[tid];
    delete state.instances[chromeId];
    const remaining = agent ? getAgentInstances(agent.agentId) : [];
    state.selectedChromeId = remaining.length > 0 ? remaining[0].chromeId : null;
    const tabs = state.selectedChromeId ? getAuthorizedTabs(state.instances[state.selectedChromeId]) : [];
    state.selectedTabId = tabs.length > 0 ? tabs[0].tabId : null;
    state.modal = null;
    if (state.mode === 'app') state.appDepth = 'instances';
    logEvent('chrome.delete', `Deleted managed instance ${chromeId} (${inst.persistence} data purged)`);
    syncSubscription('instance-delete');
    renderAll();
  }

  function disconnectExternalInstance() {
    const inst = state.instances.chr_ext_9a1f;
    if (!inst) return;
    releaseHumanLease('external-disconnect');
    stopSubscription('external-disconnect');
    state.extensionPopup.paired = false;
    state.extensionPopup.debuggerAttached = false;
    state.extensionPopup.lastNotice = 'Disconnected from Agent. Your Chrome process and tabs remain untouched.';
    inst.connection = 'offline';
    logEvent('chrome.disconnect', 'Disconnected external chr_ext_9a1f (user Chrome process never terminated)');
    renderAll();
  }

  // ---------- #5308 Extension Popup actions ----------
  function extStartPair() {
    state.nextId += 1;
    state.extensionPopup.pendingNonce = `pair_${state.nextId}9x`;
    state.extensionPopup.lastNotice = 'Confirm OS-user pairing nonce to bind this profile to macbook-pro-local.';
    renderAll();
  }

  function extConfirmPair() {
    const inst = state.instances.chr_ext_9a1f;
    state.extensionPopup.paired = true;
    state.extensionPopup.online = true;
    state.extensionPopup.pendingNonce = null;
    state.extensionPopup.debuggerAttached = state.extensionPopup.localTabs.some((t) => t.grant !== 'none');
    state.extensionPopup.lastNotice = 'Paired with macbook-pro-local (same-user Unix socket verified).';
    if (inst) {
      inst.connection = 'connected';
      inst.lifecycle = 'running';
      inst.expectedInstanceId = inst.instanceId;
    }
    logEvent('chrome.extension-pair', `Paired ${state.extensionPopup.installationId} with macbook-pro-local`);
    syncSubscription('extension-pair');
    renderAll();
  }

  function extSetTabGrant(tabId, grant) {
    const local = state.extensionPopup.localTabs.find((t) => t.tabId === tabId);
    if (!local) return;
    local.grant = grant;
    const inst = state.instances.chr_ext_9a1f;
    if (grant === 'none') {
      if (state.tabs[tabId]) {
        state.tabs[tabId].grant = 'none';
        state.tabs[tabId].revoked = true;
        state.tabs[tabId].frameCleared = true;
        if (state.tabs[tabId].lease.holder === 'human') releaseHumanLease('local-tab-revoke');
        state.tabs[tabId].lease.holder = 'none';
      }
      if (state.selectedTabId === tabId) stopSubscription('local-tab-revoke');
      state.extensionPopup.lastNotice = `Revoked "${local.title}" locally — frame cleared, tab remains open.`;
    } else {
      if (!state.tabs[tabId]) {
        state.tabs[tabId] = {
          tabId,
          chromeId: 'chr_ext_9a1f',
          title: local.title,
          url: local.url,
          history: [local.url],
          historyIndex: 0,
          docGen: 1,
          frameSeq: 1,
          stale: false,
          revoked: false,
          frameCleared: false,
          lastFrameAt: nowClock(),
          grant,
          lease: {
            holder: 'none',
            actorLabel: null,
            leaseId: null,
            lastAction: null,
            conflictActive: false,
            conflictMessage: null,
          },
          pageState: {
            kind: 'metrics',
            checksRun: 0,
            searchQuery: '',
            scrollY: 0,
            lastInteraction: `Shared locally as ${grant}`,
            axNodes: [{ ref: 'ref_90', role: 'heading', name: local.title, actionable: false }],
            canaryEnabled: false,
          },
        };
      } else {
        state.tabs[tabId].grant = grant;
        state.tabs[tabId].revoked = false;
        state.tabs[tabId].frameCleared = false;
        if (grant === 'read-only' && state.tabs[tabId].lease.holder === 'human') {
          releaseHumanLease('downgraded-read-only');
        }
      }
      if (inst && !inst.tabIds.includes(tabId)) inst.tabIds.push(tabId);
      state.extensionPopup.lastNotice = `Updated "${local.title}" to ${grant}.`;
    }
    state.extensionPopup.debuggerAttached =
      state.extensionPopup.paired &&
      state.extensionPopup.online &&
      state.extensionPopup.localTabs.some((t) => t.grant !== 'none');
    logEvent('chrome.extension-grant', `Local grant ${tabId} -> ${grant}`);
    syncSubscription('extension-grant');
    renderAll();
  }

  function extRevokeAll() {
    releaseHumanLease('local-revoke-all');
    stopSubscription('local-revoke-all');
    for (const lt of state.extensionPopup.localTabs) {
      lt.grant = 'none';
      if (state.tabs[lt.tabId]) {
        state.tabs[lt.tabId].grant = 'none';
        state.tabs[lt.tabId].revoked = true;
        state.tabs[lt.tabId].frameCleared = true;
        state.tabs[lt.tabId].lease.holder = 'none';
      }
    }
    state.extensionPopup.debuggerAttached = false;
    state.extensionPopup.lastNotice = 'Revoked all grants locally. Debugger detached; your Chrome tabs remain open.';
    logEvent('chrome.extension-revoke-all', 'Local Revoke All — debugger detached, frames cleared, streams cancelled');
    renderAll();
  }

  function extToggleSleep() {
    const inst = state.instances.chr_ext_9a1f;
    state.extensionPopup.online = !state.extensionPopup.online;
    if (!state.extensionPopup.online) {
      releaseHumanLease('extension-sleep');
      stopSubscription('extension-sleep');
      state.extensionPopup.debuggerAttached = false;
      if (inst) inst.connection = 'offline';
      state.extensionPopup.lastNotice = 'Extension service worker sleeping (offline). Reconnects on wake.';
      logEvent('chrome.status', 'chr_ext_9a1f offline (extension service worker sleep)');
    } else {
      if (inst && state.extensionPopup.paired) {
        inst.connection = 'connected';
        state.extensionPopup.debuggerAttached = state.extensionPopup.localTabs.some((t) => t.grant !== 'none');
      }
      state.extensionPopup.lastNotice = 'Extension service worker awake; tab inventory reconciled.';
      logEvent('chrome.status', 'chr_ext_9a1f reconnected & reconciled');
      syncSubscription('extension-wake');
    }
    renderAll();
  }

  // ---------- Scenarios (external harness) ----------
  function applyScenario(scenarioId) {
    const prevMode = state.mode;
    const prevWidth = state.viewportWidth;
    state = createInitialState();
    state.mode = prevMode;
    state.viewportWidth = prevWidth;
    state.scenario = scenarioId;

    if (scenarioId === 'healthy-ai') {
      state.appDepth = prevMode === 'app' ? 'instances' : 'instances';
    } else if (scenarioId === 'conflict') {
      state.tabs.tab_ext_1.lease.conflictActive = true;
      state.tabs.tab_ext_1.lease.lastAction = 'chrome.click ref_02 (in flight — step 2/3)';
      if (prevMode === 'app') state.appDepth = 'page';
    } else if (scenarioId === 'stale') {
      state.tabs.tab_ext_1.stale = true;
      state.tabs.tab_ext_1.docGen = 15;
      state.tabs.tab_ext_1.pageState.lastInteraction = 'Target navigated externally — frame doc_gen=14 is stale';
      if (prevMode === 'app') state.appDepth = 'page';
    } else if (scenarioId === 'revoked') {
      extRevokeAll();
      state.scenario = 'revoked';
      if (prevMode === 'app') state.appDepth = 'page';
      return;
    } else if (scenarioId === 'offline') {
      state.instances.chr_ext_9a1f.connection = 'replaced';
      state.instances.chr_ext_9a1f.instanceId = 'inst_ext_gen5';
      state.instances.chr_ext_9a1f.expectedInstanceId = 'inst_ext_gen4';
      stopSubscription('instance-replaced');
      if (prevMode === 'app') state.appDepth = 'page';
    } else if (scenarioId === 'empty') {
      state.agents['macbook-pro-local'].chromeIds = [];
      state.selectedChromeId = null;
      state.selectedTabId = null;
      stopSubscription('empty-agent');
      if (prevMode === 'app') state.appDepth = 'instances';
    } else if (scenarioId === 'agent-unreachable') {
      state.agents['macbook-pro-local'].reachable = false;
      stopSubscription('agent-unreachable');
      if (prevMode === 'app') state.appDepth = 'instances';
    }

    syncSubscription(`scenario:${scenarioId}`);
    renderAll();
  }

  // ---------- Surface / Capability / App Depth navigation ----------
  function setSurface(surface) {
    if (state.surface === surface) return;
    if (surface === 'terminal') {
      releaseHumanLease('leave-workspace');
      stopSubscription('leave-workspace');
    }
    state.surface = surface;
    syncSubscription(`surface:${surface}`);
    renderAll();
  }

  function setCapability(capId) {
    if (state.activeCapability === capId) return;
    if (state.activeCapability === 'chrome') {
      releaseHumanLease('switch-capability');
      stopSubscription('switch-capability');
    }
    state.activeCapability = capId;
    syncSubscription(`capability:${capId}`);
    renderAll();
  }

  function appNavigateBack() {
    if (state.activeCapability !== 'chrome') {
      setSurface('terminal');
      return;
    }
    if (state.appDepth === 'page') {
      releaseHumanLease('app-back-to-tabs');
      stopSubscription('app-back-to-tabs');
      state.appDepth = 'tabs';
      renderAll();
    } else if (state.appDepth === 'tabs') {
      state.appDepth = 'instances';
      renderAll();
    } else {
      setSurface('terminal');
    }
  }

  // ---------- Remote Canvas Renderer (never an iframe!) ----------
  function drawRemoteCanvas(canvas, inst, tab) {
    if (!canvas || !inst || !tab) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const w = 800;
    const h = 460;
    canvas.width = w;
    canvas.height = h;

    // Neutral browser document ground
    ctx.fillStyle = '#ffffff';
    ctx.fillRect(0, 0, w, h);

    // Top fixture app bar inside the remote page capture
    ctx.fillStyle = '#f6f8fa';
    ctx.fillRect(0, 0, w, 52);
    ctx.strokeStyle = '#e5e8eb';
    ctx.beginPath();
    ctx.moveTo(0, 52.5);
    ctx.lineTo(w, 52.5);
    ctx.stroke();

    ctx.fillStyle = '#1f2328';
    ctx.font = '600 15px -apple-system, BlinkMacSystemFont, Inter, sans-serif';
    ctx.fillText(tab.title, 24, 31);

    ctx.fillStyle = '#656d76';
    ctx.font = '12px ui-monospace, SFMono-Regular, Menlo, monospace';
    ctx.fillText(tab.url, 430, 31);

    // Scroll offset indicator
    const sy = tab.pageState.scrollY || 0;
    ctx.save();
    ctx.translate(0, -sy);

    // Card 1: Main interactive section
    ctx.fillStyle = '#ffffff';
    ctx.strokeStyle = '#d8dee4';
    ctx.lineWidth = 1;
    roundRect(ctx, 24, 76, 752, 168, 10);
    ctx.fill();
    ctx.stroke();

    ctx.fillStyle = '#1f2328';
    ctx.font = '600 18px -apple-system, BlinkMacSystemFont, Inter, sans-serif';
    ctx.fillText(
      tab.pageState.kind === 'metrics'
        ? 'API P95 Latency · 18ms (Healthy)'
        : tab.pageState.kind === 'ci-report'
          ? 'Linux CI Headless Sandbox Report'
          : 'Release 5310 · Preflight Verification',
      44,
      110,
    );

    ctx.fillStyle = '#57606a';
    ctx.font = '13px -apple-system, BlinkMacSystemFont, Inter, sans-serif';
    ctx.fillText(tab.pageState.lastInteraction || 'Remote page capture active', 44, 136);

    // Interactive Button 1 (hit box: x 44..228, y 156..196)
    ctx.fillStyle = '#222629';
    roundRect(ctx, 44, 156, 184, 38, 8);
    ctx.fill();
    ctx.fillStyle = '#ffffff';
    ctx.font = '600 13px -apple-system, BlinkMacSystemFont, Inter, sans-serif';
    ctx.fillText(`Run check (${tab.pageState.checksRun})`, 78, 180);

    // Interactive Button 2 (hit box: x 244..424, y 156..196)
    ctx.fillStyle = tab.pageState.canaryEnabled ? '#dff5ea' : '#f1f3f4';
    ctx.strokeStyle = tab.pageState.canaryEnabled ? '#2c7a5b' : '#d0d7de';
    roundRect(ctx, 244, 156, 180, 38, 8);
    ctx.fill();
    ctx.stroke();
    ctx.fillStyle = tab.pageState.canaryEnabled ? '#1d5c43' : '#222629';
    ctx.fillText(
      tab.pageState.canaryEnabled ? 'Canary flag: ON' : 'Canary flag: OFF',
      274,
      180,
    );

    // Search/text field preview
    ctx.fillStyle = '#f8f9fa';
    ctx.strokeStyle = '#d0d7de';
    roundRect(ctx, 444, 156, 312, 38, 8);
    ctx.fill();
    ctx.stroke();
    ctx.fillStyle = tab.pageState.searchQuery ? '#1f2328' : '#8c959f';
    ctx.font = '12.5px ui-monospace, SFMono-Regular, Menlo, monospace';
    ctx.fillText(tab.pageState.searchQuery || 'Type via input bar when controlling…', 458, 180);

    // Card 2: Secondary status grid
    ctx.fillStyle = '#f8fafc';
    ctx.strokeStyle = '#e5e8eb';
    roundRect(ctx, 24, 266, 752, 156, 10);
    ctx.fill();
    ctx.stroke();

    ctx.fillStyle = '#1f2328';
    ctx.font = '600 14px -apple-system, BlinkMacSystemFont, Inter, sans-serif';
    ctx.fillText('Observed page state (remote capture only — never an iframe)', 44, 296);

    const rows = [
      `Target scope: ${inst.chromeId} @ ${inst.instanceId} / ${tab.tabId}`,
      `Document generation: doc_gen=${tab.docGen} · Frame #${tab.frameSeq} · ScrollY=${sy}px`,
      `Credential fields: masked as [redacted] in AX snapshot; cookies never exported`,
      `Transport: ${inst.transport.toUpperCase()} (${inst.streamSupported ? 'Live JPEG screencast' : 'Screenshot refresh fallback'})`,
    ];
    ctx.fillStyle = '#57606a';
    ctx.font = '12px ui-monospace, SFMono-Regular, Menlo, monospace';
    rows.forEach((line, idx) => {
      ctx.fillText(line, 44, 326 + idx * 22);
    });

    ctx.restore();

    // If stale, draw subtle top-right stale stamp on capture
    if (tab.stale) {
      ctx.fillStyle = 'rgba(255, 248, 235, 0.92)';
      ctx.fillRect(0, 0, w, 34);
      ctx.fillStyle = '#8a5a00';
      ctx.font = '600 12px -apple-system, BlinkMacSystemFont, Inter, sans-serif';
      ctx.fillText('STALE FRAME — document generation changed; coordinate input fenced until refresh', 20, 21);
    }
  }

  function roundRect(ctx, x, y, w, h, r) {
    ctx.beginPath();
    ctx.moveTo(x + r, y);
    ctx.arcTo(x + w, y, x + w, y + h, r);
    ctx.arcTo(x + w, y + h, x, y + h, r);
    ctx.arcTo(x, y + h, x, y, r);
    ctx.arcTo(x, y, x + w, y, r);
    ctx.closePath();
  }

  function handleCanvasClick(event) {
    const canvas = event.currentTarget;
    const rect = canvas.getBoundingClientRect();
    const scaleX = canvas.width / Math.max(rect.width, 1);
    const scaleY = canvas.height / Math.max(rect.height, 1);
    const x = Math.round((event.clientX - rect.left) * scaleX);
    const y = Math.round((event.clientY - rect.top) * scaleY);

    performPageAction('chrome.click', `Pointer (${x}, ${y})`, (tab) => {
      const sy = tab.pageState.scrollY || 0;
      const docY = y + sy;
      if (x >= 44 && x <= 228 && docY >= 156 && docY <= 196) {
        tab.pageState.checksRun += 1;
        tab.pageState.lastInteraction = `Clicked "Run check" → count=${tab.pageState.checksRun}`;
      } else if (x >= 244 && x <= 424 && docY >= 156 && docY <= 196) {
        tab.pageState.canaryEnabled = !tab.pageState.canaryEnabled;
        tab.pageState.lastInteraction = `Toggled canary flag → ${tab.pageState.canaryEnabled ? 'ON' : 'OFF'}`;
      } else {
        tab.pageState.lastInteraction = `Clicked remote coordinate (${x}, ${docY})`;
      }
    });
  }

  // ---------- HTML Escaping ----------
  function esc(str) {
    return String(str == null ? '' : str)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;');
  }

  // ---------- Rendering ----------
  function renderStatusBanner(inst, tab) {
    if (!inst || !tab) return '';
    if (inst.instanceId !== inst.expectedInstanceId) {
      return `
        <div class="cw-status-banner" data-tone="danger" data-testid="chrome-status-banner">
          <span><strong>Instance replaced:</strong> expected <code>${esc(inst.expectedInstanceId)}</code>, observed <code>${esc(inst.instanceId)}</code>. No automatic retarget.</span>
          <button type="button" class="ns-btn ns-btn-sm" data-act="refresh-tab">Rebind &amp; refresh</button>
        </div>
      `;
    }
    if (tab.revoked || tab.grant === 'none') {
      return `
        <div class="cw-status-banner" data-tone="danger" data-testid="chrome-status-banner">
          <span><strong>Permission revoked locally:</strong> debugger detached, last frame cleared, input disabled.</span>
        </div>
      `;
    }
    if (tab.stale) {
      return `
        <div class="cw-status-banner" data-tone="warn" data-testid="chrome-status-banner">
          <span><strong>Stale document:</strong> target navigated (doc_gen=${tab.docGen}). Input disabled until refreshed.</span>
          <button type="button" class="ns-btn ns-btn-sm" data-act="refresh-tab">Refresh frame</button>
        </div>
      `;
    }
    if (tab.lease.conflictMessage) {
      return `
        <div class="cw-status-banner" data-tone="warn" data-testid="chrome-status-banner">
          <span>${esc(tab.lease.conflictMessage)}</span>
          <button type="button" class="ns-btn ns-btn-sm ns-btn-primary" data-act="force-takeover">Force takeover</button>
        </div>
      `;
    }
    if (tab.lease.holder === 'ai') {
      return `
        <div class="cw-status-banner" data-testid="chrome-status-banner">
          <span><strong>Observing AI:</strong> ${esc(tab.lease.actorLabel)} (${esc(tab.lease.leaseId)}) · last: <code>${esc(tab.lease.lastAction || 'idle')}</code></span>
          <button type="button" class="ns-btn ns-btn-sm ns-btn-primary" data-act="take-control" ${tab.grant === 'read-only' ? 'disabled' : ''}>Take control</button>
        </div>
      `;
    }
    if (tab.grant === 'read-only') {
      return `
        <div class="cw-status-banner" data-testid="chrome-status-banner">
          <span><strong>Read-only grant:</strong> viewing permitted, mutations disabled by local extension policy.</span>
        </div>
      `;
    }
    return '';
  }

  function renderPageViewport(inst, tab) {
    const agent = getSelectedAgent();
    if (!agent || !agent.reachable) {
      return `
        <div class="cw-canvas-stage">
          <div class="cw-state-card" data-testid="chrome-agent-unreachable">
            <h3>Agent unreachable</h3>
            <p><code>${esc(state.selectedAgentId)}</code> is currently offline. Last selected scope is preserved; no cross-Agent fallback is performed.</p>
            <div class="cw-state-actions">
              <button type="button" class="ns-btn ns-btn-primary" data-act="retry-agent">Retry connection</button>
              <button type="button" class="ns-btn" data-act="switch-agent" data-agent="linux-ci-runner">Select linux-ci-runner</button>
            </div>
          </div>
        </div>
      `;
    }

    if (!inst) {
      return `
        <div class="cw-canvas-stage">
          <div class="cw-state-card" data-testid="chrome-empty-state">
            <h3>No Chrome instances on ${esc(agent.agentId)}</h3>
            <p>Launch an isolated managed Chrome instance on this Agent, or pair your local Chrome profile via the #5308 extension popup.</p>
            <div class="cw-state-actions">
              <button type="button" class="ns-btn ns-btn-primary" data-act="open-create">New managed instance</button>
              ${agent.supportsExtension ? '<button type="button" class="ns-btn" data-act="open-pairing-guide">Connect external Chrome</button>' : ''}
            </div>
          </div>
        </div>
      `;
    }

    if (inst.lifecycle === 'stopped') {
      return `
        <div class="cw-canvas-stage">
          <div class="cw-state-card" data-testid="chrome-stopped-state">
            <h3>${esc(inst.displayName)} is stopped</h3>
            <p>${inst.persistence === 'persistent'
              ? 'Persistent profile data is preserved on the Agent and will resume on Start.'
              : 'Ephemeral runtime data was cleared on stop. Starting creates a fresh generation.'}</p>
            <div class="cw-state-actions">
              <button type="button" class="ns-btn ns-btn-primary" data-act="toggle-managed-lifecycle">Start instance</button>
              <button type="button" class="ns-btn ns-btn-danger" data-act="open-delete-instance">Delete</button>
            </div>
          </div>
        </div>
      `;
    }

    if (inst.connection === 'offline') {
      return `
        <div class="cw-canvas-stage">
          <div class="cw-state-card" data-testid="chrome-offline-state">
            <h3>${esc(inst.displayName)} is offline</h3>
            <p>${inst.ownership === 'external'
              ? 'The external Chrome extension is disconnected or sleeping. Your browser process and tabs remain untouched.'
              : 'Connection lost to managed instance.'}</p>
            <div class="cw-state-actions">
              ${inst.ownership === 'external'
                ? '<button type="button" class="ns-btn ns-btn-primary" data-act="open-pairing-guide">Pairing instructions</button>'
                : '<button type="button" class="ns-btn ns-btn-primary" data-act="refresh-tab">Retry</button>'}
            </div>
          </div>
        </div>
      `;
    }

    if (!tab || tab.revoked || tab.frameCleared || tab.grant === 'none') {
      return `
        <div class="cw-canvas-stage">
          <div class="cw-state-card" data-testid="chrome-revoked-state">
            <h3>${tab && (tab.revoked || tab.frameCleared) ? 'Tab access revoked locally' : 'No authorized tabs'}</h3>
            <p>${tab && (tab.revoked || tab.frameCleared)
              ? 'The local Chrome extension revoked access. The last authorized frame was cleared and all streams were cancelled.'
              : 'No tabs are currently shared from this Chrome instance. Open a tab or grant Read only / Interactive access in the local extension popup.'}</p>
            <div class="cw-state-actions">
              ${inst.ownership === 'managed'
                ? '<button type="button" class="ns-btn ns-btn-primary" data-act="new-tab">Open tab</button>'
                : '<button type="button" class="ns-btn" data-act="open-pairing-guide">Manage in extension</button>'}
            </div>
          </div>
        </div>
      `;
    }

    const gate = isTabInputAllowed(inst, tab);
    const streamLabel = inst.streamSupported ? 'Live JPEG screencast' : 'Screenshot refresh (fallback)';

    return `
      ${renderStatusBanner(inst, tab)}
      <div class="cw-canvas-stage">
        <div class="cw-canvas-frame">
          <canvas
            class="cw-remote-canvas"
            data-testid="chrome-remote-canvas"
            data-interactive="${gate.ok ? 'true' : 'false'}"
            aria-label="Remote Chrome page capture for ${esc(tab.title)}"
          ></canvas>
          ${gate.ok ? `
            <form class="cw-input-bar" data-form="type-input">
              <input type="text" name="text" placeholder="Type text into focused remote input…" value="${esc(state.typeDraft)}" aria-label="Remote page text input">
              <button type="submit" class="ns-btn ns-btn-sm ns-btn-primary">Send text</button>
              <button type="button" class="ns-btn ns-btn-sm" data-act="scroll-down">Scroll ↓</button>
              <button type="button" class="ns-btn ns-btn-sm" data-act="scroll-up">Scroll ↑</button>
            </form>
          ` : ''}
          <div class="cw-frame-footer">
            <span>${esc(streamLabel)} · ${esc(tab.lastFrameAt)}</span>
            <span>${esc(inst.chromeId)}@${esc(inst.instanceId)} · doc_gen=${tab.docGen} · seq=${tab.frameSeq}</span>
          </div>
        </div>
      </div>
    `;
  }

  function renderInspector(inst, tab) {
    if (!state.inspectorOpen || !inst || !tab || tab.revoked) return '';
    const gate = isTabInputAllowed(inst, tab);
    return `
      <aside class="cw-inspector-pane" data-testid="chrome-semantic-inspector" aria-label="Semantic snapshot inspector">
        <div class="cw-inspector-head">
          <span>Semantic Snapshot (doc_gen=${tab.docGen})</span>
          <button type="button" class="ns-btn ns-btn-sm" data-act="refresh-tab">Refresh</button>
        </div>
        <div class="cw-inspector-list">
          ${tab.pageState.axNodes
            .map(
              (node) => `
              <div class="cw-ax-node">
                <div class="cw-ax-top">
                  <span class="cw-ax-ref">${esc(node.ref)}</span>
                  <span class="cw-ax-role">${esc(node.role)}</span>
                </div>
                <div class="cw-ax-label">${esc(node.name)}${node.value !== undefined ? `: <code>${esc(node.value)}</code>` : ''}</div>
                ${node.actionable
                  ? `<button type="button" class="ns-btn ns-btn-sm" data-act="click-ax-ref" data-ref="${esc(node.ref)}" ${gate.ok ? '' : 'disabled'}>Click ${esc(node.ref)}</button>`
                  : ''}
              </div>
            `,
            )
            .join('')}
        </div>
      </aside>
    `;
  }

  function renderWebChromeView() {
    const agent = getSelectedAgent();
    const instances = getAgentInstances(state.selectedAgentId);
    const inst = getSelectedInstance();
    const tabs = getAuthorizedTabs(inst);
    const tab = getSelectedTab();
    const gate = isTabInputAllowed(inst, tab);

    const ownershipBadge = inst
      ? inst.ownership === 'external'
        ? `<span class="ns-pill" data-tone="${inst.connection === 'connected' ? 'remote' : 'danger'}"><span class="ns-pill-dot"></span>External · ${esc(inst.connection)}</span>`
        : `<span class="ns-pill" data-tone="${inst.lifecycle === 'running' ? 'live' : 'warn'}"><span class="ns-pill-dot"></span>Managed · ${esc(inst.mode)} · ${esc(inst.persistence)}</span>`
      : '';

    const controlButton =
      inst && tab && !tab.revoked && inst.lifecycle === 'running' && inst.connection === 'connected'
        ? tab.lease.holder === 'human'
          ? `<button type="button" class="ns-btn ns-btn-sm" data-act="release-control" data-testid="chrome-control-btn">Release control</button>`
          : `<button type="button" class="ns-btn ns-btn-sm ns-btn-primary" data-act="take-control" data-testid="chrome-control-btn" ${tab.grant === 'read-only' || tab.stale ? 'disabled' : ''}>Take control</button>`
        : '';

    return `
      <div class="cw-web-root" data-testid="chrome-web-view">
        <div class="cw-context-bar">
          <div class="cw-context-left">
            <select class="cw-select" data-act="select-agent" aria-label="Agent scope">
              ${Object.values(state.agents)
                .map(
                  (a) =>
                    `<option value="${esc(a.agentId)}" ${a.agentId === state.selectedAgentId ? 'selected' : ''}>${esc(a.label)}</option>`,
                )
                .join('')}
            </select>
            ${instances.length > 0
              ? `<select class="cw-select" data-act="select-instance" aria-label="Chrome instance">
                  ${instances
                    .map(
                      (i) =>
                        `<option value="${esc(i.chromeId)}" ${i.chromeId === state.selectedChromeId ? 'selected' : ''}>${esc(i.displayName)} (${esc(i.ownership)})</option>`,
                    )
                    .join('')}
                </select>`
              : ''}
            ${ownershipBadge}
          </div>
          <div class="cw-context-right">
            <button type="button" class="ns-btn ns-btn-sm" data-act="open-create" data-testid="chrome-new-instance-btn" ${!agent || !agent.reachable ? 'disabled' : ''}>+ New instance</button>
            ${inst && inst.ownership === 'managed'
              ? `<button type="button" class="ns-btn ns-btn-sm" data-act="toggle-managed-lifecycle">${inst.lifecycle === 'running' ? 'Stop' : 'Start'}</button>
                 <button type="button" class="ns-btn ns-btn-sm ns-btn-danger" data-act="open-delete-instance">Delete</button>`
              : ''}
            ${inst && inst.ownership === 'external'
              ? `<button type="button" class="ns-btn ns-btn-sm" data-act="disconnect-external" ${inst.connection !== 'connected' ? 'disabled' : ''}>Disconnect</button>`
              : ''}
          </div>
        </div>

        ${inst && inst.lifecycle === 'running' && inst.connection === 'connected'
          ? `
          <div class="cw-tab-strip" role="tablist" aria-label="Authorized tabs for selected Chrome instance">
            ${tabs
              .map(
                (t) => `
                <div class="cw-tab" role="tab" tabindex="0" aria-selected="${t.tabId === state.selectedTabId ? 'true' : 'false'}" data-act="select-tab" data-tab="${esc(t.tabId)}">
                  <span class="cw-tab-title">${esc(t.title)}</span>
                  ${t.grant === 'read-only' ? '<span class="ns-pill">RO</span>' : ''}
                  <button type="button" class="cw-tab-close" aria-label="Close ${esc(t.title)}" data-act="close-tab" data-tab="${esc(t.tabId)}">×</button>
                </div>
              `,
              )
              .join('')}
            <button type="button" class="ns-icon-btn" aria-label="Open new tab" title="Open new tab" data-act="new-tab">+</button>
          </div>

          <div class="cw-browser-toolbar">
            <button type="button" class="ns-icon-btn" aria-label="Back" data-act="nav-back" ${!gate.ok || !tab || tab.historyIndex <= 0 ? 'disabled' : ''}>←</button>
            <button type="button" class="ns-icon-btn" aria-label="Forward" data-act="nav-forward" ${!gate.ok || !tab || tab.historyIndex >= tab.history.length - 1 ? 'disabled' : ''}>→</button>
            <button type="button" class="ns-icon-btn" aria-label="Refresh frame" data-act="refresh-tab" ${!tab ? 'disabled' : ''}>↻</button>
            <form class="cw-address-form" data-form="address">
              <input
                type="text"
                name="url"
                class="cw-address-input"
                aria-label="Tab URL"
                value="${esc(state.addressDraft !== null ? state.addressDraft : tab ? tab.url : '')}"
                ${gate.ok ? '' : 'disabled'}
              >
            </form>
            ${controlButton}
            <button type="button" class="ns-btn ns-btn-sm" data-act="toggle-inspector" aria-pressed="${state.inspectorOpen ? 'true' : 'false'}">Inspector</button>
          </div>
          ${state.addressError ? `<div class="cw-status-banner" data-tone="danger"><span>${esc(state.addressError)}</span></div>` : ''}
        `
          : ''}

        <div class="cw-main-split">
          <div class="cw-viewport-col">
            ${renderPageViewport(inst, tab)}
          </div>
          ${renderInspector(inst, tab)}
        </div>
      </div>
    `;
  }

  function renderAppChromeView() {
    const agent = getSelectedAgent();
    const instances = getAgentInstances(state.selectedAgentId);
    const inst = getSelectedInstance();
    const tabs = getAuthorizedTabs(inst);
    const tab = getSelectedTab();

    if (!agent || !agent.reachable) {
      return renderPageViewport(null, null);
    }

    if (state.appDepth === 'instances') {
      return `
        <div class="cw-app-scroll" data-testid="chrome-app-instances">
          <div class="cw-field">
            <label for="cw-app-agent-select">Agent scope</label>
            <select id="cw-app-agent-select" data-act="select-agent">
              ${Object.values(state.agents)
                .map(
                  (a) =>
                    `<option value="${esc(a.agentId)}" ${a.agentId === state.selectedAgentId ? 'selected' : ''}>${esc(a.label)}</option>`,
                )
                .join('')}
            </select>
          </div>

          <p class="cw-app-section-label">Chrome Instances (${instances.length})</p>
          ${instances.length === 0
            ? `<div class="cw-state-card" data-testid="chrome-empty-state">
                <h3>No Chrome instances</h3>
                <p>Create a managed instance on ${esc(agent.agentId)} or pair an external Chrome profile.</p>
                <div class="cw-state-actions">
                  <button type="button" class="ns-btn ns-btn-primary" data-act="open-create">New managed instance</button>
                </div>
              </div>`
            : `<div class="cw-list-group">
                ${instances
                  .map(
                    (i) => `
                    <button type="button" class="cw-list-row" data-act="app-open-instance" data-chrome="${esc(i.chromeId)}">
                      <div class="cw-list-main">
                        <span class="cw-list-title">${esc(i.displayName)}</span>
                        <span class="cw-list-meta">${esc(i.ownership)} · ${esc(i.mode)} · ${esc(i.persistence)} · ${esc(i.connection)}</span>
                      </div>
                      <span aria-hidden="true">›</span>
                    </button>
                  `,
                  )
                  .join('')}
              </div>`}

          <div class="cw-state-actions">
            <button type="button" class="ns-btn ns-btn-primary" data-act="open-create">+ New managed instance</button>
            ${agent.supportsExtension ? '<button type="button" class="ns-btn" data-act="open-pairing-guide">External pairing</button>' : ''}
          </div>
        </div>
      `;
    }

    if (state.appDepth === 'tabs') {
      if (!inst) {
        state.appDepth = 'instances';
        return renderAppChromeView();
      }
      return `
        <div class="cw-app-scroll" data-testid="chrome-app-tabs">
          <div class="cw-state-actions">
            <span class="ns-pill" data-tone="${inst.connection === 'connected' ? 'live' : 'danger'}"><span class="ns-pill-dot"></span>${esc(inst.ownership)} · ${esc(inst.connection)}</span>
            ${inst.ownership === 'managed'
              ? `<button type="button" class="ns-btn ns-btn-sm" data-act="toggle-managed-lifecycle">${inst.lifecycle === 'running' ? 'Stop' : 'Start'}</button>
                 <button type="button" class="ns-btn ns-btn-sm ns-btn-danger" data-act="open-delete-instance">Delete</button>`
              : `<button type="button" class="ns-btn ns-btn-sm" data-act="disconnect-external" ${inst.connection !== 'connected' ? 'disabled' : ''}>Disconnect</button>`}
          </div>

          <p class="cw-app-section-label">Authorized Tabs (${tabs.length})</p>
          ${tabs.length === 0
            ? `<div class="cw-state-card">
                <h3>No authorized tabs</h3>
                <p>${inst.ownership === 'external'
                  ? 'Share a tab as Read only or Interactive in the local Chrome extension popup.'
                  : 'Open a new tab in this managed Chrome instance.'}</p>
              </div>`
            : `<div class="cw-list-group">
                ${tabs
                  .map(
                    (t) => `
                    <button type="button" class="cw-list-row" data-act="app-open-tab" data-tab="${esc(t.tabId)}">
                      <div class="cw-list-main">
                        <span class="cw-list-title">${esc(t.title)}</span>
                        <span class="cw-list-meta">${esc(t.url)} · ${esc(t.grant)}</span>
                      </div>
                      <span aria-hidden="true">›</span>
                    </button>
                  `,
                  )
                  .join('')}
              </div>`}

          ${inst.lifecycle === 'running' && inst.connection === 'connected'
            ? `<div class="cw-state-actions"><button type="button" class="ns-btn ns-btn-primary" data-act="new-tab">+ Open tab</button></div>`
            : ''}
        </div>
      `;
    }

    // appDepth === 'page'
    const gate = isTabInputAllowed(inst, tab);
    return `
      <div class="cw-web-root" data-testid="chrome-app-page">
        <div class="cw-browser-toolbar">
          <button type="button" class="ns-icon-btn" aria-label="Refresh frame" data-act="refresh-tab">↻</button>
          <form class="cw-address-form" data-form="address">
            <input type="text" name="url" class="cw-address-input" aria-label="Tab URL" value="${esc(tab ? tab.url : '')}" ${gate.ok ? '' : 'disabled'}>
          </form>
          ${tab && !tab.revoked && inst && inst.connection === 'connected'
            ? tab.lease.holder === 'human'
              ? '<button type="button" class="ns-btn ns-btn-sm" data-act="release-control">Release</button>'
              : `<button type="button" class="ns-btn ns-btn-sm ns-btn-primary" data-act="take-control" ${tab.grant === 'read-only' || tab.stale ? 'disabled' : ''}>Take control</button>`
            : ''}
        </div>
        ${renderPageViewport(inst, tab)}
      </div>
    `;
  }

  function renderAppPageHeader() {
    if (state.mode !== 'app') return '';
    const inst = getSelectedInstance();
    const tab = getSelectedTab();

    let title = 'Chrome';
    let subtitle = `sess_dev_41 · ${state.selectedAgentId}`;
    let backLabel = 'Terminal';
    let technical = false;

    if (state.activeCapability !== 'chrome') {
      title = state.activeCapability === 'files' ? 'Files' : state.activeCapability === 'git' ? 'Git' : 'Agent';
    } else if (state.appDepth === 'tabs' && inst) {
      title = inst.displayName;
      subtitle = 'Chrome · Instances';
      backLabel = 'Chrome';
    } else if (state.appDepth === 'page' && tab) {
      title = tab.title;
      subtitle = inst ? inst.displayName : 'Tabs';
      backLabel = 'Tabs';
      technical = true;
    }

    return `
      <header class="ns-app-page-header" data-testid="app-page-header">
        <button type="button" class="ns-app-back-btn" data-testid="app-page-back" data-act="app-back" aria-label="Back to ${esc(backLabel)}">
          ‹ ${esc(backLabel)}
        </button>
        <div class="ns-app-titleblock">
          <h1 class="ns-app-title ${technical ? 'is-mono' : ''}">${esc(title)}</h1>
          <span class="ns-app-subtitle">${esc(subtitle)}</span>
        </div>
        <div class="ns-app-header-actions">
          ${state.activeCapability === 'chrome' && state.appDepth === 'instances'
            ? '<button type="button" class="ns-icon-btn" aria-label="New managed instance" data-act="open-create">+</button>'
            : ''}
          ${state.activeCapability === 'chrome' && state.appDepth === 'page'
            ? '<button type="button" class="ns-icon-btn" aria-label="Refresh frame" data-act="refresh-tab">↻</button>'
            : ''}
        </div>
      </header>
    `;
  }

  function renderCapsuleZone() {
    const caps = [
      { id: 'files', label: 'Files', glyph: '▤' },
      { id: 'git', label: 'Git', glyph: '⎇' },
      { id: 'chrome', label: 'Chrome', glyph: '◎' },
      { id: 'agent', label: 'Agent', glyph: '⌘' },
    ];
    return `
      <div class="ns-capsule-zone" data-testid="workspace-tool-bar" data-navigation-mode="contextual">
        ${state.mode === 'web'
          ? `<nav class="ns-surface-nav" aria-label="Surface navigation" data-testid="workspace-surface-navigation">
              <button type="button" class="ns-surface-circle" data-act="go-terminal" aria-label="Return to Terminal" title="Return to Terminal">&gt;_</button>
            </nav>`
          : ''}
        <nav class="ns-capability-capsule" aria-label="Workspace capabilities" data-testid="workspace-capability-capsule">
          <div class="ns-capability-scroll">
            ${caps
              .map(
                (c) => `
                <button
                  type="button"
                  class="ns-cap-entry"
                  data-testid="workspace-tool-${c.id}"
                  data-act="select-cap"
                  data-cap="${c.id}"
                  aria-pressed="${state.activeCapability === c.id ? 'true' : 'false'}"
                  data-capability-active="${state.activeCapability === c.id ? 'true' : 'false'}"
                >
                  <span aria-hidden="true">${c.glyph}</span>
                  <span>${c.label}</span>
                </button>
              `,
              )
              .join('')}
          </div>
        </nav>
      </div>
    `;
  }

  function renderModal() {
    if (!state.modal) return '';
    if (state.modal.type === 'create') {
      const agent = getSelectedAgent();
      const headfulDisabled = !agent || !agent.supportsHeadful;
      const modeVal = state.modal.mode || 'headless';
      const persistVal = state.modal.persistence || 'persistent';
      const scopeVal = state.modal.accessScope || 'standard';
      return `
        <div class="cw-modal-backdrop" role="dialog" aria-modal="true" aria-label="Create managed Chrome instance">
          <form class="cw-modal" data-form="create-instance">
            <div class="cw-modal-head">
              <h3>New Managed Chrome</h3>
              <button type="button" class="ns-icon-btn" data-act="close-modal" aria-label="Close">×</button>
            </div>
            <div class="cw-modal-body">
              <div class="cw-field">
                <label>Target Agent</label>
                <input type="text" value="${esc(agent ? agent.agentId : '')}" disabled>
              </div>
              <div class="cw-field">
                <label for="cw-create-name">Display name</label>
                <input id="cw-create-name" name="displayName" type="text" placeholder="e.g. Staging Checkout QA" value="${esc(state.modal.displayName || '')}" required>
              </div>
              <div class="cw-field">
                <label>Launch mode</label>
                <div class="cw-radio-row">
                  <button type="button" class="cw-choice-card" data-act="modal-mode" data-val="headless" aria-pressed="${modeVal === 'headless'}">
                    <strong>Headless</strong>
                    <span>Isolated sandboxed Chromium</span>
                  </button>
                  <button type="button" class="cw-choice-card" data-act="modal-mode" data-val="headful" aria-pressed="${modeVal === 'headful'}" ${headfulDisabled ? 'disabled' : ''}>
                    <strong>Headful</strong>
                    <span>${headfulDisabled ? 'Unsupported (no display)' : 'Visible desktop window'}</span>
                  </button>
                </div>
              </div>
              <div class="cw-field">
                <label>Profile persistence</label>
                <div class="cw-radio-row">
                  <button type="button" class="cw-choice-card" data-act="modal-persist" data-val="persistent" aria-pressed="${persistVal === 'persistent'}">
                    <strong>Persistent</strong>
                    <span>Retains profile on stop</span>
                  </button>
                  <button type="button" class="cw-choice-card" data-act="modal-persist" data-val="ephemeral" aria-pressed="${persistVal === 'ephemeral'}">
                    <strong>Ephemeral</strong>
                    <span>Cleaned on stop/delete</span>
                  </button>
                </div>
              </div>
              <div class="cw-field">
                <label for="cw-create-scope">Allowed access scope</label>
                <select id="cw-create-scope" name="accessScope">
                  <option value="standard" ${scopeVal === 'standard' ? 'selected' : ''}>Standard (interactive)</option>
                  <option value="read-only" ${scopeVal === 'read-only' ? 'selected' : ''}>Read-only observation</option>
                </select>
              </div>
              ${state.modal.error ? `<p class="cw-error-text">${esc(state.modal.error)}</p>` : ''}
            </div>
            <div class="cw-modal-foot">
              <button type="button" class="ns-btn" data-act="close-modal">Cancel</button>
              <button type="submit" class="ns-btn ns-btn-primary">Create instance</button>
            </div>
          </form>
        </div>
      `;
    }

    if (state.modal.type === 'confirm-close-tab') {
      const tab = state.tabs[state.modal.tabId];
      return `
        <div class="cw-modal-backdrop" role="dialog" aria-modal="true" aria-label="Confirm closing external tab">
          <div class="cw-modal">
            <div class="cw-modal-head">
              <h3>Close external Chrome tab?</h3>
              <button type="button" class="ns-icon-btn" data-act="close-modal" aria-label="Close">×</button>
            </div>
            <div class="cw-modal-body">
              <p style="margin:0;color:var(--nession-text-secondary)">
                <strong>${esc(tab ? tab.title : state.modal.tabId)}</strong> belongs to your user-owned external Chrome profile.
                Closing it requires explicit confirmation. Your Chrome process will remain open.
              </p>
            </div>
            <div class="cw-modal-foot">
              <button type="button" class="ns-btn" data-act="close-modal">Cancel</button>
              <button type="button" class="ns-btn ns-btn-danger" data-act="confirm-close-tab" data-tab="${esc(state.modal.tabId)}">Close external tab</button>
            </div>
          </div>
        </div>
      `;
    }

    if (state.modal.type === 'confirm-delete-instance') {
      const inst = state.instances[state.modal.chromeId];
      return `
        <div class="cw-modal-backdrop" role="dialog" aria-modal="true" aria-label="Confirm deleting managed instance">
          <div class="cw-modal">
            <div class="cw-modal-head">
              <h3>Delete managed Chrome instance?</h3>
              <button type="button" class="ns-icon-btn" data-act="close-modal" aria-label="Close">×</button>
            </div>
            <div class="cw-modal-body">
              <p style="margin:0;color:var(--nession-text-secondary)">
                This stops <strong>${esc(inst ? inst.displayName : '')}</strong> and purges its Agent-owned profile directory.
              </p>
            </div>
            <div class="cw-modal-foot">
              <button type="button" class="ns-btn" data-act="close-modal">Cancel</button>
              <button type="button" class="ns-btn ns-btn-danger" data-act="confirm-delete-instance" data-chrome="${esc(state.modal.chromeId)}">Delete &amp; purge</button>
            </div>
          </div>
        </div>
      `;
    }

    if (state.modal.type === 'pairing-guide') {
      return `
        <div class="cw-modal-backdrop" role="dialog" aria-modal="true" aria-label="External Chrome pairing instructions">
          <div class="cw-modal">
            <div class="cw-modal-head">
              <h3>Connect External Chrome (#5308)</h3>
              <button type="button" class="ns-icon-btn" data-act="close-modal" aria-label="Close">×</button>
            </div>
            <div class="cw-modal-body">
              <p style="margin:0;color:var(--nession-text-secondary)">
                1. Install the local Native Messaging bridge via <code>nession chrome install</code>.<br>
                2. Open the <strong>Nession Chrome Extension Popup</strong> in your browser profile.<br>
                3. Confirm the OS-user pairing nonce for <code>${esc(state.selectedAgentId)}</code> and grant per-tab Read only or Interactive access.
              </p>
            </div>
            <div class="cw-modal-foot">
              <button type="button" class="ns-btn ns-btn-primary" data-act="close-modal">Done</button>
            </div>
          </div>
        </div>
      `;
    }
    return '';
  }

  function renderProduct() {
    const root = document.getElementById('product');
    if (!root) return;
    root.setAttribute('data-mode', state.mode);
    root.setAttribute('data-surface', state.surface);

    if (state.surface === 'terminal') {
      root.innerHTML = `
        <div class="ns-terminal-surface" data-testid="terminal-surface">
          ${state.terminalLog
            .map((line, i) => `<div class="ns-terminal-line ${i === 1 ? 'ns-terminal-muted' : ''}">${esc(line)}</div>`)
            .join('')}
        </div>
        <div class="ns-terminal-capsule-bar">
          <div class="ns-terminal-input-pill">
            <span>Session sess_dev_41 mounted · active subscriptions: ${state.activeSubscription ? 1 : 0}</span>
            <span>+</span>
          </div>
          <button type="button" class="ns-surface-circle" data-act="go-workspace" data-testid="open-workspace-btn" aria-label="Open Workspace" title="Open Workspace">◎</button>
        </div>
      `;
      return;
    }

    let capabilityBody = '';
    if (state.activeCapability === 'chrome') {
      capabilityBody = state.mode === 'web' ? renderWebChromeView() : renderAppChromeView();
    } else {
      const capName = state.activeCapability.charAt(0).toUpperCase() + state.activeCapability.slice(1);
      capabilityBody = `
        <div class="ns-sibling-placeholder" data-testid="sibling-capability-${esc(state.activeCapability)}">
          <h3 style="margin:0">${esc(capName)} capability</h3>
          <p style="margin:0;color:var(--nession-muted-foreground);max-width:340px">
            Chrome view subscriptions were stopped on switch (active: ${state.activeSubscription ? 1 : 0}).
            Return to Chrome in the Capability Capsule to resume your previous selection.
          </p>
        </div>
      `;
    }

    root.innerHTML = `
      <div class="ns-workspace-panel" role="region" id="workspace-capability-panel" aria-label="Workspace" data-testid="workspace-panel">
        ${renderAppPageHeader()}
        <div class="ns-workspace-shell" data-testid="workspace-shell">
          <div class="ns-workspace-tool-content" data-testid="workspace-tool-content">
            ${capabilityBody}
          </div>
          ${renderCapsuleZone()}
        </div>
        ${renderModal()}
      </div>
    `;

    // Draw remote page canvas if present
    const canvas = root.querySelector('[data-testid="chrome-remote-canvas"]');
    if (canvas) {
      drawRemoteCanvas(canvas, getSelectedInstance(), getSelectedTab());
      canvas.addEventListener('click', handleCanvasClick);
    }
  }

  function renderExtensionPopup() {
    const host = document.getElementById('cw-ext-popup-host');
    if (!host) return;
    const ext = state.extensionPopup;
    const statusTone = !ext.paired ? 'warn' : ext.online ? 'live' : 'danger';
    const statusText = !ext.paired ? 'Unpaired' : ext.online ? 'Paired · Connected' : 'Offline (SW sleeping)';

    host.innerHTML = `
      <div class="cw-ext-head">
        <div class="cw-ext-title">◎ Nession Chrome Bridge</div>
        <span class="ns-pill" data-tone="${statusTone}"><span class="ns-pill-dot"></span>${esc(statusText)}</span>
      </div>
      <div class="cw-ext-body">
        <div class="cw-ext-row">
          <div>
            <div style="font-weight:600">${esc(ext.profileAlias)}</div>
            <div class="cw-ext-meta">Local Agent: <code>${esc(ext.pairedAgentId)}</code> · no Server token</div>
          </div>
        </div>

        <div class="cw-ext-meta" data-testid="ext-popup-notice">${esc(ext.lastNotice)}</div>

        ${!ext.paired
          ? ext.pendingNonce
            ? `<div class="cw-ext-tab-item">
                <div class="cw-ext-tab-title">Confirm local OS-user pairing</div>
                <div class="cw-ext-tab-origin">Nonce: ${esc(ext.pendingNonce)} · peer UID verified</div>
                <div style="display:flex;gap:6px;margin-top:4px">
                  <button type="button" class="ns-btn ns-btn-sm ns-btn-primary" data-ext="confirm-pair">Approve pairing</button>
                  <button type="button" class="ns-btn ns-btn-sm" data-ext="cancel-pair">Cancel</button>
                </div>
              </div>`
            : `<button type="button" class="ns-btn ns-btn-sm ns-btn-primary" data-ext="start-pair">Pair with macbook-pro-local</button>`
          : ''}

        <div class="cw-ext-tab-list">
          <div class="cw-ext-meta">Per-tab local grants (Incognito &amp; chrome:// excluded):</div>
          ${ext.localTabs
            .map(
              (lt) => `
              <div class="cw-ext-tab-item" data-ext-tab="${esc(lt.tabId)}">
                <div class="cw-ext-tab-title">${esc(lt.title)}</div>
                <div class="cw-ext-tab-origin">${esc(lt.origin)}</div>
                <div class="cw-ext-grant-group" role="group" aria-label="Grant for ${esc(lt.title)}">
                  <button type="button" class="cw-ext-grant-btn" data-ext="grant" data-tab="${esc(lt.tabId)}" data-grant="none" aria-pressed="${lt.grant === 'none'}" ${!ext.paired || !ext.online ? 'disabled' : ''}>Not shared</button>
                  <button type="button" class="cw-ext-grant-btn" data-ext="grant" data-tab="${esc(lt.tabId)}" data-grant="read-only" aria-pressed="${lt.grant === 'read-only'}" ${!ext.paired || !ext.online ? 'disabled' : ''}>Read only</button>
                  <button type="button" class="cw-ext-grant-btn" data-ext="grant" data-tab="${esc(lt.tabId)}" data-grant="interactive" aria-pressed="${lt.grant === 'interactive'}" ${!ext.paired || !ext.online ? 'disabled' : ''}>Interactive</button>
                </div>
              </div>
            `,
            )
            .join('')}
        </div>

        <div class="cw-ext-actions">
          <button type="button" class="ns-btn ns-btn-sm ns-btn-danger" data-ext="revoke-all" ${!ext.paired ? 'disabled' : ''}>Revoke all</button>
          <button type="button" class="ns-btn ns-btn-sm" data-ext="toggle-sleep" ${!ext.paired ? 'disabled' : ''}>${ext.online ? 'Simulate SW sleep' : 'Wake extension'}</button>
          ${ext.paired ? '<button type="button" class="ns-btn ns-btn-sm" data-ext="disconnect">Disconnect</button>' : ''}
        </div>
      </div>
    `;
  }

  function renderInspectorOutput() {
    const pre = document.getElementById('cw-inspector');
    if (!pre) return;
    const inst = getSelectedInstance();
    const tab = getSelectedTab();
    const summary = {
      tokenBaseline: TOKEN_BASELINE,
      mode: state.mode,
      viewportWidth: state.viewportWidth,
      surface: state.surface,
      activeCapability: state.activeCapability,
      appDepth: state.mode === 'app' ? state.appDepth : null,
      selectedScope: {
        agent_id: state.selectedAgentId,
        chrome_id: inst ? inst.chromeId : null,
        instance_id: inst ? inst.instanceId : null,
        expected_instance_id: inst ? inst.expectedInstanceId : null,
        tab_id: tab ? tab.tabId : null,
        doc_gen: tab ? tab.docGen : null,
        frame_seq: tab ? tab.frameSeq : null,
        lease: tab ? tab.lease : null,
      },
      activeSubscription: state.activeSubscription,
      extensionPopup: {
        paired: state.extensionPopup.paired,
        online: state.extensionPopup.online,
        debuggerAttached: state.extensionPopup.debuggerAttached,
        sharedTabs: state.extensionPopup.localTabs.filter((t) => t.grant !== 'none').map((t) => `${t.tabId}:${t.grant}`),
      },
      recentEvents: state.events.slice(0, 8),
    };
    pre.textContent = JSON.stringify(summary, null, 2);
  }

  function syncScenarioButtons() {
    for (const btn of document.querySelectorAll('[data-cw-scenario]')) {
      btn.setAttribute('aria-pressed', String(btn.getAttribute('data-cw-scenario') === state.scenario));
    }
  }

  function renderAll() {
    renderProduct();
    renderExtensionPopup();
    renderInspectorOutput();
    syncScenarioButtons();
  }

  // ---------- Event Delegation ----------
  function bindEvents() {
    const review = document.getElementById('review');
    const product = document.getElementById('product');
    const extHost = document.getElementById('cw-ext-popup-host');
    const extToggle = document.getElementById('cw-ext-toggle');
    const extCompanion = document.getElementById('cw-ext-companion');

    if (extToggle && extCompanion) {
      extToggle.addEventListener('click', () => {
        const open = extToggle.getAttribute('aria-expanded') === 'true';
        extToggle.setAttribute('aria-expanded', String(!open));
        extCompanion.hidden = open;
      });
    }

    for (const btn of document.querySelectorAll('[data-cw-scenario]')) {
      btn.addEventListener('click', () => applyScenario(btn.getAttribute('data-cw-scenario')));
    }

    if (review) {
      review.addEventListener('np:resize', (ev) => {
        const w = Number(ev.detail && ev.detail.width);
        if (!w) return;
        const nextMode = w < 768 ? 'app' : 'web';
        const changed = state.mode !== nextMode || state.viewportWidth !== w;
        state.viewportWidth = w;
        if (state.mode !== nextMode) {
          state.mode = nextMode;
          if (nextMode === 'app') {
            state.inspectorOpen = false;
            state.appDepth = 'instances';
          }
        }
        if (changed) {
          syncSubscription(`resize:${w}`);
          renderAll();
        }
      });
    }

    if (product) {
      product.addEventListener('click', (ev) => {
        const el = ev.target.closest('[data-act]');
        if (!el) return;
        const act = el.getAttribute('data-act');
        if (act === 'close-tab') {
          ev.stopPropagation();
          requestCloseTab(el.getAttribute('data-tab'));
          return;
        }
        if (act === 'select-tab') {
          selectTab(el.getAttribute('data-tab'), false);
        } else if (act === 'new-tab') {
          openNewTab();
        } else if (act === 'take-control') {
          requestTakeControl(false);
        } else if (act === 'force-takeover') {
          requestTakeControl(true);
        } else if (act === 'release-control') {
          releaseHumanLease('manual-release');
          renderAll();
        } else if (act === 'refresh-tab') {
          reloadOrRefreshTab();
        } else if (act === 'toggle-inspector') {
          state.inspectorOpen = !state.inspectorOpen;
          renderAll();
        } else if (act === 'nav-back') {
          performPageAction('chrome.back', 'History back', (tab) => {
            if (tab.historyIndex > 0) {
              tab.historyIndex -= 1;
              tab.url = tab.history[tab.historyIndex];
              tab.docGen += 1;
              tab.pageState.lastInteraction = `Navigated back to ${tab.url}`;
            }
          });
        } else if (act === 'nav-forward') {
          performPageAction('chrome.forward', 'History forward', (tab) => {
            if (tab.historyIndex < tab.history.length - 1) {
              tab.historyIndex += 1;
              tab.url = tab.history[tab.historyIndex];
              tab.docGen += 1;
              tab.pageState.lastInteraction = `Navigated forward to ${tab.url}`;
            }
          });
        } else if (act === 'scroll-down') {
          performPageAction('chrome.scroll', 'Scroll +60px', (tab) => {
            tab.pageState.scrollY = Math.min(140, (tab.pageState.scrollY || 0) + 60);
            tab.pageState.lastInteraction = `Scrolled to Y=${tab.pageState.scrollY}px`;
          });
        } else if (act === 'scroll-up') {
          performPageAction('chrome.scroll', 'Scroll -60px', (tab) => {
            tab.pageState.scrollY = Math.max(0, (tab.pageState.scrollY || 0) - 60);
            tab.pageState.lastInteraction = `Scrolled to Y=${tab.pageState.scrollY}px`;
          });
        } else if (act === 'click-ax-ref') {
          const ref = el.getAttribute('data-ref');
          performPageAction('chrome.click', `AX ref ${ref}`, (tab) => {
            const node = tab.pageState.axNodes.find((n) => n.ref === ref);
            if (node && node.action === 'run-check') {
              tab.pageState.checksRun += 1;
              tab.pageState.lastInteraction = `Executed ${ref} ("${node.name}") → count=${tab.pageState.checksRun}`;
            } else if (node && node.action === 'toggle-flag') {
              tab.pageState.canaryEnabled = !tab.pageState.canaryEnabled;
              tab.pageState.lastInteraction = `Executed ${ref} → canary=${tab.pageState.canaryEnabled ? 'ON' : 'OFF'}`;
            } else {
              tab.pageState.lastInteraction = `Focused ${ref}`;
            }
          });
        } else if (act === 'open-create') {
          state.modal = { type: 'create', mode: 'headless', persistence: 'persistent', accessScope: 'standard', displayName: '' };
          renderAll();
        } else if (act === 'open-pairing-guide') {
          state.modal = { type: 'pairing-guide' };
          renderAll();
        } else if (act === 'open-delete-instance') {
          if (state.selectedChromeId) {
            state.modal = { type: 'confirm-delete-instance', chromeId: state.selectedChromeId };
            renderAll();
          }
        } else if (act === 'confirm-delete-instance') {
          deleteManagedInstance(el.getAttribute('data-chrome'));
        } else if (act === 'confirm-close-tab') {
          closeTabConfirmed(el.getAttribute('data-tab'));
        } else if (act === 'close-modal') {
          state.modal = null;
          renderAll();
        } else if (act === 'modal-mode' && state.modal) {
          state.modal.mode = el.getAttribute('data-val');
          renderAll();
        } else if (act === 'modal-persist' && state.modal) {
          state.modal.persistence = el.getAttribute('data-val');
          renderAll();
        } else if (act === 'toggle-managed-lifecycle') {
          if (state.selectedChromeId) stopOrStartManagedInstance(state.selectedChromeId);
        } else if (act === 'disconnect-external') {
          disconnectExternalInstance();
        } else if (act === 'retry-agent') {
          const agent = getSelectedAgent();
          if (agent) {
            agent.reachable = true;
            logEvent('chrome.list', `Reconnected Agent ${agent.agentId}`);
            syncSubscription('agent-retry');
            renderAll();
          }
        } else if (act === 'switch-agent') {
          selectAgent(el.getAttribute('data-agent'));
        } else if (act === 'go-terminal') {
          setSurface('terminal');
        } else if (act === 'go-workspace') {
          setSurface('workspace');
        } else if (act === 'select-cap') {
          setCapability(el.getAttribute('data-cap'));
        } else if (act === 'app-open-instance') {
          selectInstance(el.getAttribute('data-chrome'), true);
        } else if (act === 'app-open-tab') {
          selectTab(el.getAttribute('data-tab'), true);
        } else if (act === 'app-back') {
          appNavigateBack();
        }
      });

      product.addEventListener('change', (ev) => {
        const el = ev.target.closest('[data-act]');
        if (el) {
          const act = el.getAttribute('data-act');
          if (act === 'select-agent') selectAgent(el.value);
          else if (act === 'select-instance') selectInstance(el.value, false);
          return;
        }
        if (ev.target && ev.target.id === 'cw-create-scope' && state.modal && state.modal.type === 'create') {
          state.modal.accessScope = ev.target.value;
        }
      });

      product.addEventListener('input', (ev) => {
        if (!ev.target) return;
        if (ev.target.id === 'cw-create-name' && state.modal && state.modal.type === 'create') {
          state.modal.displayName = ev.target.value;
        } else if (ev.target.name === 'text') {
          state.typeDraft = ev.target.value;
        }
      });

      product.addEventListener('submit', (ev) => {
        const form = ev.target.closest('[data-form]');
        if (!form) return;
        ev.preventDefault();
        const kind = form.getAttribute('data-form');
        if (kind === 'address') {
          const input = form.querySelector('input[name="url"]');
          navigateTab(input ? input.value : '');
        } else if (kind === 'type-input') {
          const input = form.querySelector('input[name="text"]');
          const text = input ? input.value : '';
          state.typeDraft = '';
          performPageAction('chrome.type', `Typed "${text}"`, (tab) => {
            tab.pageState.searchQuery = text;
            tab.pageState.lastInteraction = `Typed "${text}" into focused input`;
          });
        } else if (kind === 'create-instance') {
          const nameInput = form.querySelector('input[name="displayName"]');
          const scopeSelect = form.querySelector('select[name="accessScope"]');
          const res = createManagedInstance({
            displayName: nameInput ? nameInput.value : '',
            mode: state.modal ? state.modal.mode : 'headless',
            persistence: state.modal ? state.modal.persistence : 'persistent',
            accessScope: scopeSelect ? scopeSelect.value : 'standard',
          });
          if (res.error && state.modal) {
            state.modal.displayName = nameInput ? nameInput.value : '';
            state.modal.error = res.error;
            renderAll();
          }
        }
      });
    }

    if (extHost) {
      extHost.addEventListener('click', (ev) => {
        const el = ev.target.closest('[data-ext]');
        if (!el) return;
        const cmd = el.getAttribute('data-ext');
        if (cmd === 'start-pair') extStartPair();
        else if (cmd === 'confirm-pair') extConfirmPair();
        else if (cmd === 'cancel-pair') {
          state.extensionPopup.pendingNonce = null;
          renderAll();
        } else if (cmd === 'grant') {
          extSetTabGrant(el.getAttribute('data-tab'), el.getAttribute('data-grant'));
        } else if (cmd === 'revoke-all') {
          extRevokeAll();
        } else if (cmd === 'toggle-sleep') {
          extToggleSleep();
        } else if (cmd === 'disconnect') {
          disconnectExternalInstance();
        }
      });
    }
  }

  function init() {
    const device = document.querySelector('[data-np-device]');
    if (device) {
      const styleWidth = parseInt(device.style.getPropertyValue('--np-device-width'), 10);
      const rectWidth = Math.round(device.getBoundingClientRect().width);
      const w = styleWidth || rectWidth || 1180;
      state.viewportWidth = w;
      state.mode = w < 768 ? 'app' : 'web';
    }
    bindEvents();
    renderAll();
  }

  if (typeof window !== 'undefined' && typeof document !== 'undefined') {
    window.__CHROME_WORKSPACE_MOCK__ = {
      getState: () => clone(state),
      applyScenario,
      createManagedInstance,
      extRevokeAll,
      extSetTabGrant,
    };
    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', init, { once: true });
    } else {
      init();
    }
  }
})();
