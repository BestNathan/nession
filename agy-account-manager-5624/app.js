(() => {
  'use strict';

  const ALIAS_RE = /^[a-z0-9][a-z0-9_-]{0,63}$/;

  const AGENTS = {
    'mac-studio': {
      id: 'mac-studio',
      label: 'mac-studio (local)',
      online: true,
      sessions: [
        { id: 'sess-agy-main', label: 'agy-account-work', active: true },
        { id: 'sess-shell-02', label: 'shell-diagnostics', active: false },
      ],
      conversations: [
        { id: 'conv-9a12', title: 'Discovery-first store design', updatedAt: '2m ago', status: 'idle' },
        { id: 'conv-4f08', title: 'Protocol v1 compatibility audit', updatedAt: '41m ago', status: 'idle' },
      ],
    },
    'linux-dev': {
      id: 'linux-dev',
      label: 'linux-dev (remote)',
      online: true,
      sessions: [{ id: 'sess-linux-01', label: 'ci-runner-debug', active: true }],
      conversations: [
        { id: 'conv-7c31', title: 'Sandbox mount verification', updatedAt: '14m ago', status: 'idle' },
      ],
    },
  };

  function makeScenarioState(scenario) {
    const base = {
      scenario,
      mode: 'web',
      deviceWidth: 1180,
      agentId: 'mac-studio',
      activeTab: 'accounts',
      status: 'ready',
      stale: false,
      lastSyncAt: '2026-12-22T14:40:00Z',
      error: null,
      notice: null,
      addOpen: false,
      importTargetId: null,
      removeTargetId: null,
      aliasTargetId: null,
      tombstones: [],
      watcherCount: 0,
      accountsByAgent: {
        'mac-studio': [
          {
            accountId: 'acct_01j9default001',
            aliases: [],
            displayLabel: 'alex.dev@example.test',
            identityConfidence: 'verified',
            provenance: 'default_native_root',
            inventoryState: 'discovered',
            credentialObservation: 'present',
            verifiedAuth: 'verified',
            usage: 'unknown',
            acpSelectionSupport: 'requires_import',
            generation: 3,
            updatedAt: '2026-12-22T14:38:12Z',
          },
          {
            accountId: 'acct_01j9managed002',
            aliases: ['work'],
            displayLabel: 'alex.work@example.test',
            identityConfidence: 'verified',
            provenance: 'managed_root',
            inventoryState: 'enrolled',
            credentialObservation: 'present',
            verifiedAuth: 'verified',
            usage: 'in_use',
            acpSelectionSupport: 'acp_ready',
            generation: 5,
            updatedAt: '2026-12-22T14:35:00Z',
          },
          {
            accountId: 'acct_01j9prov003',
            aliases: ['sandbox-exp'],
            displayLabel: null,
            identityConfidence: 'unknown',
            provenance: 'managed_root',
            inventoryState: 'provisional',
            credentialObservation: 'present',
            verifiedAuth: 'unknown',
            usage: 'unknown',
            acpSelectionSupport: 'isolation_unsupported',
            generation: 1,
            updatedAt: '2026-12-22T13:12:40Z',
          },
        ],
        'linux-dev': [
          {
            accountId: 'acct_01j9linux001',
            aliases: ['ci-bot'],
            displayLabel: 'linux-ci@example.test',
            identityConfidence: 'verified',
            provenance: 'managed_root',
            inventoryState: 'enrolled',
            credentialObservation: 'missing',
            verifiedAuth: 'logged_out',
            usage: 'unknown',
            acpSelectionSupport: 'acp_ready',
            generation: 2,
            updatedAt: '2026-12-22T12:00:00Z',
          },
        ],
      },
    };

    if (scenario === 'import-consent') {
      base.importTargetId = 'acct_01j9default001';
    } else if (scenario === 'unknown-identity') {
      base.accountsByAgent['mac-studio'] = [
        base.accountsByAgent['mac-studio'][2],
        {
          accountId: 'acct_01j9prov004',
          aliases: [],
          displayLabel: null,
          identityConfidence: 'unknown',
          provenance: 'default_native_root',
          inventoryState: 'provisional',
          credentialObservation: 'present',
          verifiedAuth: 'unknown',
          usage: 'unknown',
          acpSelectionSupport: 'requires_import',
          generation: 1,
          updatedAt: '2026-12-22T14:39:00Z',
        },
      ];
    } else if (scenario === 'stale-and-error') {
      base.stale = true;
      base.error = 'Last background reconciliation encountered a transient read error; preserving last-known generation.';
      base.accountsByAgent['mac-studio'][0].credentialObservation = 'stale';
    } else if (scenario === 'in-use-removal') {
      base.removeTargetId = 'acct_01j9managed002';
    } else if (scenario === 'empty-unauthorized') {
      base.accountsByAgent['mac-studio'] = [];
    }
    return base;
  }

  let state = makeScenarioState('discovery-ready');

  function currentAccounts() {
    return state.accountsByAgent[state.agentId] || [];
  }

  function computeCounts(accounts) {
    const discovered = accounts.length;
    const verified = accounts.filter((a) => a.identityConfidence === 'verified').length;
    const usable = accounts.filter(
      (a) =>
        a.inventoryState === 'enrolled' &&
        a.credentialObservation === 'present' &&
        a.verifiedAuth === 'verified' &&
        a.acpSelectionSupport === 'acp_ready',
    ).length;
    return { discovered, verified, usable };
  }

  function escapeHtml(str) {
    return String(str)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;');
  }

  function renderAccountCard(acct) {
    const needsImport = acct.provenance === 'default_native_root' && acct.inventoryState !== 'enrolled';
    const provenanceLabel =
      acct.provenance === 'default_native_root' ? 'Default native root (authorized)' : 'Managed store root';
    const identityBadge =
      acct.identityConfidence === 'verified'
        ? `<span class="badge badge-ok">Identity verified</span>`
        : `<span class="badge badge-warn">Identity unknown (provisional)</span>`;
    const obsBadge =
      acct.credentialObservation === 'present'
        ? `<span class="badge">Credential: present</span>`
        : acct.credentialObservation === 'stale'
          ? `<span class="badge badge-warn">Credential: stale</span>`
          : `<span class="badge badge-err">Credential: ${escapeHtml(acct.credentialObservation)}</span>`;
    const authBadge =
      acct.verifiedAuth === 'verified'
        ? `<span class="badge badge-ok">Auth: verified (observed)</span>`
        : acct.verifiedAuth === 'logged_out'
          ? `<span class="badge badge-warn">Auth: logged out</span>`
          : `<span class="badge">Auth: unknown</span>`;
    const acpBadge =
      acct.acpSelectionSupport === 'acp_ready'
        ? `<span class="badge badge-info">Managed ACP selectable</span>`
        : acct.acpSelectionSupport === 'requires_import'
          ? `<span class="badge badge-info">Import required for selection</span>`
          : `<span class="badge badge-warn">Isolation unsupported (fail-closed)</span>`;

    const aliasText = acct.aliases.length > 0 ? acct.aliases.map((a) => `<code>${escapeHtml(a)}</code>`).join(', ') : '<em>none</em>';

    return `
      <article class="account-card ${needsImport ? 'pending-consent' : ''}" data-testid="account-card-${escapeHtml(acct.accountId)}">
        <div class="account-card-top">
          <div class="account-title-group">
            <strong class="mono">${escapeHtml(acct.displayLabel || 'Identity unknown')}</strong>
            ${identityBadge}
            <span class="badge">${escapeHtml(acct.inventoryState)}</span>
            ${acct.usage === 'in_use' ? '<span class="badge badge-info">In use on Agent</span>' : ''}
          </div>
          <div class="btn-row">
            ${
              needsImport
                ? `<button type="button" class="btn btn-primary" data-action="open-import" data-id="${escapeHtml(acct.accountId)}">Import to managed store</button>`
                : ''
            }
            <button type="button" class="btn" data-action="open-alias" data-id="${escapeHtml(acct.accountId)}">Associate alias</button>
            ${
              acct.inventoryState === 'enrolled' || acct.inventoryState === 'provisional'
                ? `<button type="button" class="btn btn-danger" data-action="open-remove" data-id="${escapeHtml(acct.accountId)}">Remove</button>`
                : ''
            }
          </div>
        </div>
        <div class="account-meta-grid">
          <span>ID: <code class="mono">${escapeHtml(acct.accountId)}</code></span>
          <span>Source: ${escapeHtml(provenanceLabel)}</span>
          <span>Aliases: ${aliasText}</span>
          <span>Gen: ${acct.generation}</span>
          <span>Observed: ${escapeHtml(acct.updatedAt)}</span>
        </div>
        <div class="btn-row">
          ${obsBadge}
          ${authBadge}
          ${acpBadge}
        </div>
        ${
          acct.identityConfidence === 'unknown'
            ? `<div class="muted">Native status surface did not return a verified issuer/subject. Kept separate as a provisional record — never auto-merged or treated as verified OAuth.</div>`
            : ''
        }
      </article>
    `;
  }

  function renderAccountsTab() {
    const agent = AGENTS[state.agentId];
    const accounts = currentAccounts();
    const counts = computeCounts(accounts);

    return `
      <div class="accounts-header" data-testid="agy-accounts-header">
        <div class="accounts-header-top">
          <div class="accounts-counts">
            <span class="mono"><strong>Agent:</strong> ${escapeHtml(agent.label)}</span>
            <span class="count-pill" data-testid="count-discovered"><strong>${counts.discovered}</strong> Discovered</span>
            <span class="count-pill ok" data-testid="count-verified"><strong>${counts.verified}</strong> Verified</span>
            <span class="count-pill info" data-testid="count-usable"><strong>${counts.usable}</strong> Usable (ACP)</span>
          </div>
          <div class="btn-row">
            <button type="button" class="btn" data-action="refresh">Refresh</button>
            <button type="button" class="btn btn-primary" data-action="toggle-add">Enroll alias</button>
          </div>
        </div>
        <div class="muted">
          Last sync: <span class="mono">${escapeHtml(state.lastSyncAt)}</span> · Scope: Agent-local authorized roots only (no Session required, no cross-Agent sync).
        </div>
      </div>

      ${
        state.stale
          ? `<div class="banner banner-warn" role="status" data-testid="stale-banner">
              <span>Showing last-known good generation (<strong>stale</strong> — latest reconciliation did not complete).</span>
              <button type="button" class="btn" data-action="refresh">Retry sync</button>
            </div>`
          : ''
      }
      ${
        state.error
          ? `<div class="banner banner-err" role="alert" data-testid="error-banner">
              <span>${escapeHtml(state.error)}</span>
              <button type="button" class="btn btn-ghost" data-action="clear-feedback">Dismiss</button>
            </div>`
          : ''
      }
      ${
        state.notice
          ? `<div class="banner banner-info" role="status" data-testid="notice-banner">
              <span>${escapeHtml(state.notice)}</span>
              <button type="button" class="btn btn-ghost" data-action="clear-feedback">Dismiss</button>
            </div>`
          : ''
      }

      ${
        state.addOpen
          ? `<form class="inline-form" id="enroll-form" data-testid="enroll-form">
              <strong>Enroll new managed alias (no credential solicitation)</strong>
              <div class="inline-form-row">
                <input class="text-input" id="enroll-alias-input" placeholder="e.g. personal or work" autocomplete="off" />
                <button type="submit" class="btn btn-primary">Enroll</button>
                <button type="button" class="btn" data-action="toggle-add">Cancel</button>
              </div>
              <div class="muted">Registers an Agent-local private directory. Complete sign-in natively with <code>agy login</code> in your Session terminal.</div>
            </form>`
          : ''
      }

      ${
        accounts.length === 0
          ? `<div class="account-card" data-testid="accounts-empty">
              <strong>No AGY accounts discovered or enrolled on this Agent (0).</strong>
              <span class="muted">Only explicitly user-authorized native roots for the effective OS user are scanned. Unauthorized roots and other OS users are never enumerated.</span>
            </div>`
          : `<div class="account-list" data-testid="accounts-list">${accounts.map(renderAccountCard).join('')}</div>`
      }

      <div class="guidance-box">
        <strong>Credential &amp; runtime boundaries</strong>
        <span>• Enabling file token storage is not consent to import credentials. Secrets and raw filesystem paths are never displayed or transferred.</span>
        <span>• Managed ACP binds to immutable <code>account_id</code> + generation and fails closed when isolation or usage is ambiguous; manual <code>agy</code> TUI remains observation-only.</span>
      </div>
    `;
  }

  function renderConversationsTab() {
    const agent = AGENTS[state.agentId];
    return `
      <div class="conversation-stub" data-testid="conversations-intact">
        <strong>Conversations on ${escapeHtml(agent.label)} (intact)</strong>
        <span class="muted">Existing AGY Workspace tabs remain untouched by the Accounts tab lifecycle.</span>
        ${agent.conversations
          .map(
            (c) => `
            <div class="account-card">
              <div class="account-card-top">
                <strong>${escapeHtml(c.title)}</strong>
                <span class="badge">${escapeHtml(c.status)}</span>
              </div>
              <span class="muted mono">${escapeHtml(c.id)} · updated ${escapeHtml(c.updatedAt)}</span>
            </div>`,
          )
          .join('')}
      </div>
    `;
  }

  function renderModal() {
    const accounts = currentAccounts();
    if (state.importTargetId) {
      const acct = accounts.find((a) => a.accountId === state.importTargetId);
      if (!acct) return '';
      return `
        <div class="modal-backdrop" role="dialog" aria-modal="true" data-testid="import-consent-dialog">
          <form class="modal-card" id="import-consent-form">
            <h3>Import discovered account into Agent-local store?</h3>
            <p>
              Nession discovered native OAuth credentials in your authorized default native root
              (<strong>${escapeHtml(acct.displayLabel || 'Identity unknown — provisional')}</strong>).
            </p>
            <ul class="modal-checklist">
              <li>Creates an opaque, private (<code>0700/0600</code>) local copy under this Agent's plugin store.</li>
              <li>Your default native AGY files are <strong>not</strong> modified or deleted.</li>
              <li>No secrets are displayed, logged, exported, or synced to other Agents.</li>
            </ul>
            <label class="muted" for="import-alias-input">Optional alias (<code>^[a-z0-9][a-z0-9_-]{0,63}$</code>):</label>
            <input class="text-input" id="import-alias-input" value="default-imported" autocomplete="off" />
            <div class="modal-actions">
              <button type="button" class="btn" data-action="close-modal">Cancel</button>
              <button type="submit" class="btn btn-primary" data-testid="confirm-import-btn">Confirm local import</button>
            </div>
          </form>
        </div>
      `;
    }
    if (state.removeTargetId) {
      const acct = accounts.find((a) => a.accountId === state.removeTargetId);
      if (!acct) return '';
      return `
        <div class="modal-backdrop" role="dialog" aria-modal="true" data-testid="remove-dialog">
          <div class="modal-card">
            <h3>Remove managed account record?</h3>
            <p>
              Target: <code class="mono">${escapeHtml(acct.accountId)}</code>
              ${acct.aliases.length ? `(${escapeHtml(acct.aliases.join(', '))})` : ''}.
            </p>
            <p>
              ${
                acct.usage === 'in_use'
                  ? '<strong>Active binding detected:</strong> this account is marked in use on this Agent. The Agent will refuse removal while an active or ambiguous binding exists.'
                  : 'This removes the Agent-local managed record and writes a scoped tombstone so watcher events will not resurrect it. Default native credentials outside Nession are untouched.'
              }
            </p>
            <div class="modal-actions">
              <button type="button" class="btn" data-action="close-modal">Cancel</button>
              <button type="button" class="btn btn-danger" data-action="confirm-remove" data-id="${escapeHtml(acct.accountId)}">Remove account</button>
            </div>
          </div>
        </div>
      `;
    }
    if (state.aliasTargetId) {
      const acct = accounts.find((a) => a.accountId === state.aliasTargetId);
      if (!acct) return '';
      return `
        <div class="modal-backdrop" role="dialog" aria-modal="true" data-testid="alias-dialog">
          <form class="modal-card" id="alias-form">
            <h3>Associate alias with ${escapeHtml(acct.displayLabel || acct.accountId)}</h3>
            <p>Aliases provide stable non-secret selectors for <code>NESSION_AGY_ACCOUNT</code> while preserving existing aliases.</p>
            <input class="text-input" id="associate-alias-input" placeholder="e.g. primary" autocomplete="off" />
            <div class="modal-actions">
              <button type="button" class="btn" data-action="close-modal">Cancel</button>
              <button type="submit" class="btn btn-primary">Save alias</button>
            </div>
          </form>
        </div>
      `;
    }
    return '';
  }

  function renderWorkspaceShell() {
    const tabs = [
      { id: 'conversations', label: 'Conversations' },
      { id: 'messages', label: 'Messages' },
      { id: 'raw', label: 'Raw Transcripts' },
      { id: 'artifacts', label: 'Artifacts' },
      { id: 'accounts', label: 'Accounts' },
    ];
    const body = state.activeTab === 'accounts' ? renderAccountsTab() : renderConversationsTab();
    return `
      <div class="workspace-main" data-testid="workspace-shell">
        <div class="workspace-tabs" role="tablist" aria-label="AGY Workspace sections">
          ${tabs
            .map(
              (t) => `<button type="button" class="workspace-tab" role="tab" aria-selected="${
                state.activeTab === t.id ? 'true' : 'false'
              }" data-action="select-tab" data-tab="${t.id}">${t.label}</button>`,
            )
            .join('')}
        </div>
        <div class="workspace-scroll">${body}</div>
      </div>
    `;
  }

  function render() {
    const product = document.getElementById('product');
    if (!product) return;
    product.dataset.mode = state.mode;

    if (state.mode === 'app') {
      product.innerHTML = `
        <div class="app-layout" data-testid="app-layout">
          <header class="app-page-header" data-testid="app-page-header">
            <div class="app-page-header-left">
              <button type="button" class="app-back-btn" data-action="app-back">← Back</button>
              <strong>AGY Workspace</strong>
            </div>
            <select class="app-agent-select" id="app-agent-select" aria-label="Select Agent">
              ${Object.values(AGENTS)
                .map(
                  (a) =>
                    `<option value="${a.id}" ${a.id === state.agentId ? 'selected' : ''}>${escapeHtml(a.label)}</option>`,
                )
                .join('')}
            </select>
          </header>
          ${renderWorkspaceShell()}
        </div>
        ${renderModal()}
      `;
    } else {
      const agent = AGENTS[state.agentId];
      product.innerHTML = `
        <div class="web-layout" data-testid="web-layout">
          <aside class="web-sidebar" aria-label="Agents and Sessions">
            <div>
              <h3 class="sidebar-section-title">Agents</h3>
              <div class="sidebar-list">
                ${Object.values(AGENTS)
                  .map(
                    (a) => `
                    <button type="button" class="sidebar-item" data-action="switch-agent" data-agent="${a.id}" aria-current="${
                      a.id === state.agentId ? 'true' : 'false'
                    }">
                      <span>${escapeHtml(a.label)}</span>
                      <span class="dot ${a.online ? 'dot-online' : 'dot-offline'}"></span>
                    </button>`,
                  )
                  .join('')}
              </div>
            </div>
            <div>
              <h3 class="sidebar-section-title">Sessions (${escapeHtml(agent.id)})</h3>
              <div class="sidebar-list">
                ${agent.sessions
                  .map(
                    (s) => `
                    <div class="sidebar-item" aria-current="${s.active ? 'true' : 'false'}">
                      <span>${escapeHtml(s.label)}</span>
                    </div>`,
                  )
                  .join('')}
              </div>
            </div>
          </aside>
          ${renderWorkspaceShell()}
        </div>
        ${renderModal()}
      `;
    }

    const inspector = document.getElementById('inspector');
    if (inspector) {
      inspector.textContent = JSON.stringify(
        {
          scenario: state.scenario,
          mode: state.mode,
          deviceWidth: state.deviceWidth,
          agentId: state.agentId,
          activeTab: state.activeTab,
          counts: computeCounts(currentAccounts()),
          stale: state.stale,
          tombstones: state.tombstones,
          watcherEventsProcessed: state.watcherCount,
        },
        null,
        2,
      );
    }

    bindProductEvents(product);
  }

  function bindProductEvents(root) {
    root.querySelectorAll('[data-action]').forEach((el) => {
      el.addEventListener('click', () => {
        const action = el.dataset.action;
        if (action === 'switch-agent') {
          state.agentId = el.dataset.agent;
          state.error = null;
          state.notice = `Switched Agent scope to ${state.agentId}; fenced previous Agent replies.`;
          state.importTargetId = null;
          state.removeTargetId = null;
          state.aliasTargetId = null;
          render();
        } else if (action === 'select-tab') {
          state.activeTab = el.dataset.tab;
          render();
        } else if (action === 'app-back') {
          state.notice = 'AppPageHeader Back returns to Terminal/Workspace parent depth (single Back owner).';
          render();
        } else if (action === 'refresh') {
          state.stale = false;
          state.error = null;
          state.lastSyncAt = new Date().toISOString().replace(/\.\d+Z$/, 'Z');
          currentAccounts().forEach((a) => {
            if (a.credentialObservation === 'stale') a.credentialObservation = 'present';
          });
          state.notice = 'Reconciled authorized roots; converged without duplicate records.';
          render();
        } else if (action === 'toggle-add') {
          state.addOpen = !state.addOpen;
          render();
        } else if (action === 'clear-feedback') {
          state.error = null;
          state.notice = null;
          render();
        } else if (action === 'open-import') {
          state.importTargetId = el.dataset.id;
          render();
        } else if (action === 'open-remove') {
          state.removeTargetId = el.dataset.id;
          render();
        } else if (action === 'open-alias') {
          state.aliasTargetId = el.dataset.id;
          render();
        } else if (action === 'close-modal') {
          state.importTargetId = null;
          state.removeTargetId = null;
          state.aliasTargetId = null;
          render();
        } else if (action === 'confirm-remove') {
          const id = el.dataset.id;
          const list = currentAccounts();
          const target = list.find((a) => a.accountId === id);
          if (!target) return;
          if (target.usage === 'in_use') {
            state.removeTargetId = null;
            state.error = 'agy_account_in_use: cannot remove an account currently selected by an active Session.';
            state.notice = null;
            render();
            return;
          }
          state.accountsByAgent[state.agentId] = list.filter((a) => a.accountId !== id);
          state.tombstones.push(`${state.agentId}:${id}`);
          state.removeTargetId = null;
          state.error = null;
          state.notice = `Removed ${id} and recorded scoped tombstone (watcher will not resurrect).`;
          render();
        }
      });
    });

    const appSelect = root.querySelector('#app-agent-select');
    if (appSelect) {
      appSelect.addEventListener('change', (ev) => {
        state.agentId = ev.target.value;
        state.notice = `Switched Agent scope to ${state.agentId}; fenced previous Agent replies.`;
        render();
      });
    }

    const enrollForm = root.querySelector('#enroll-form');
    if (enrollForm) {
      enrollForm.addEventListener('submit', (ev) => {
        ev.preventDefault();
        const input = root.querySelector('#enroll-alias-input');
        const alias = (input?.value || '').trim();
        if (!ALIAS_RE.test(alias)) {
          state.error = 'invalid_agy_account_alias: alias must match ^[a-z0-9][a-z0-9_-]{0,63}$';
          render();
          return;
        }
        const list = currentAccounts();
        if (list.some((a) => a.aliases.includes(alias))) {
          state.error = 'agy_account_already_exists: alias is already registered on this Agent.';
          render();
          return;
        }
        list.push({
          accountId: `acct_01j9enroll_${alias}`,
          aliases: [alias],
          displayLabel: null,
          identityConfidence: 'unknown',
          provenance: 'managed_root',
          inventoryState: 'enrolled',
          credentialObservation: 'missing',
          verifiedAuth: 'unknown',
          usage: 'unknown',
          acpSelectionSupport: 'acp_ready',
          generation: 0,
          updatedAt: new Date().toISOString().replace(/\.\d+Z$/, 'Z'),
        });
        state.addOpen = false;
        state.error = null;
        state.notice = `Enrolled alias "${alias}" in pending login state.`;
        render();
      });
    }

    const importForm = root.querySelector('#import-consent-form');
    if (importForm) {
      importForm.addEventListener('submit', (ev) => {
        ev.preventDefault();
        const alias = (root.querySelector('#import-alias-input')?.value || '').trim();
        if (alias && !ALIAS_RE.test(alias)) {
          state.error = 'invalid_agy_account_alias: alias must match ^[a-z0-9][a-z0-9_-]{0,63}$';
          state.importTargetId = null;
          render();
          return;
        }
        const target = currentAccounts().find((a) => a.accountId === state.importTargetId);
        if (target) {
          target.inventoryState = 'enrolled';
          target.provenance = 'managed_root';
          target.acpSelectionSupport = 'acp_ready';
          target.generation += 1;
          if (alias && !target.aliases.includes(alias)) target.aliases.push(alias);
          state.notice = `Imported ${target.accountId} with explicit consent (generation ${target.generation}).`;
          state.error = null;
        }
        state.importTargetId = null;
        render();
      });
    }

    const aliasForm = root.querySelector('#alias-form');
    if (aliasForm) {
      aliasForm.addEventListener('submit', (ev) => {
        ev.preventDefault();
        const alias = (root.querySelector('#associate-alias-input')?.value || '').trim();
        if (!ALIAS_RE.test(alias)) {
          state.error = 'invalid_agy_account_alias: alias must match ^[a-z0-9][a-z0-9_-]{0,63}$';
          state.aliasTargetId = null;
          render();
          return;
        }
        const target = currentAccounts().find((a) => a.accountId === state.aliasTargetId);
        if (target && !target.aliases.includes(alias)) {
          target.aliases.push(alias);
          state.notice = `Associated alias "${alias}" with ${target.accountId}.`;
          state.error = null;
        }
        state.aliasTargetId = null;
        render();
      });
    }
  }

  function applyWidth(width) {
    const num = Number(width) || 1180;
    state.deviceWidth = num;
    state.mode = num <= 480 ? 'app' : 'web';
    render();
  }

  function init() {
    document.querySelectorAll('.acct-scenarios button[data-scenario]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const scenario = btn.dataset.scenario;
        document.querySelectorAll('.acct-scenarios button[data-scenario]').forEach((b) => {
          b.setAttribute('aria-pressed', b === btn ? 'true' : 'false');
        });
        const prevWidth = state.deviceWidth;
        state = makeScenarioState(scenario);
        applyWidth(prevWidth);
      });
    });

    const watcherBtn = document.getElementById('sim-watcher-btn');
    if (watcherBtn) {
      watcherBtn.addEventListener('click', () => {
        state.watcherCount += 1;
        state.lastSyncAt = new Date().toISOString().replace(/\.\d+Z$/, 'Z');
        const list = currentAccounts();
        if (list.length > 0) {
          list[0].generation += 1;
          list[0].updatedAt = state.lastSyncAt;
        }
        state.notice = `Watcher event #${state.watcherCount} reconciled: advanced generation without duplicates; ${state.tombstones.length} tombstone(s) stayed suppressed.`;
        render();
      });
    }

    const device = document.querySelector('[data-np-device]');
    if (device) {
      device.addEventListener('np:resize', (ev) => {
        if (ev?.detail?.width) applyWidth(ev.detail.width);
      });
    }

    const root = document.querySelector('[data-np-root]');
    if (root) {
      root.addEventListener('np:reset', () => {
        const prevWidth = state.deviceWidth;
        state = makeScenarioState(state.scenario);
        applyWidth(prevWidth);
      });
    }

    applyWidth(1180);
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
})();
