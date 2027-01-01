import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ProtocolDirectory, type ProtocolManifest } from '@/platform/protocol';
import type { PluginSurface } from '@/platform/socket/types';
import type { WorkspaceContext } from '@/app/workspace/workspaceContext';
import type { AgyAccountsResponse, AgyAccountSummary } from '@/generated/protocol/agy/accounts/v1';
import type { Agent, Session } from '@/types';
import { AgyPlugin, agyApi } from '../../index';
import { AgyWorkspace } from '../../components/AgyWorkspace';

function makeAgent(id: string, status: Agent['status'] = 'online'): Agent {
  return {
    agent_id: id,
    hostname: id,
    display_name: id,
    ip_address: '10.0.0.10',
    port: 19091,
    status,
    session_count: 1,
    last_heartbeat: '2026-12-16T08:00:00Z',
  };
}

function makeSession(agentId: string, name = 'dev'): Session {
  return {
    session_id: `${agentId}:${name}`,
    agent_id: agentId,
    session_name: name,
    status: 'active',
    window_count: 1,
    attached_clients: 1,
    last_activity: '2026-12-16T08:00:00Z',
  };
}

function makeCtx(
  agent: Agent | undefined,
  session: Session | null,
  experience: 'web' | 'app' = 'web',
): WorkspaceContext {
  return {
    session,
    agent,
    agents: agent ? [agent] : [],
    domain: null,
    fileOps: null,
    experience,
    onToolChange: () => undefined,
  };
}

const ACCOUNT_WORK: AgyAccountSummary = {
  alias: 'work',
  auth_kind: 'native_o_auth_file',
  state: 'authenticated',
  display_identity: 'alex@example.com',
  observed_cli_version: '1.5.28',
  credential_generation: 2,
  in_use: true,
  updated_at: '2026-12-16T08:00:00Z',
};

const ACCOUNT_PERSONAL: AgyAccountSummary = {
  alias: 'personal',
  auth_kind: 'native_o_auth_file',
  state: 'pending_login',
  display_identity: null,
  observed_cli_version: null,
  credential_generation: 0,
  in_use: false,
  updated_at: '2026-12-16T07:30:00Z',
};

const ACCOUNT_AGENT_B: AgyAccountSummary = {
  alias: 'mac-local',
  auth_kind: 'native_o_auth_file',
  state: 'logged_out',
  display_identity: null,
  observed_cli_version: '1.5.28',
  credential_generation: 1,
  in_use: false,
  updated_at: '2026-12-15T19:00:00Z',
};

describe('AgyWorkspace Accounts tab (#5393)', () => {
  beforeEach(() => {
    vi.spyOn(agyApi, 'status').mockResolvedValue({
      state: 'ready',
      runtime: {
        installed: 'available',
        available: 'available',
        relevant: false,
        active: false,
        process_live: false,
        live_process_count: 0,
        conversation_bound: false,
        activity: 'unknown',
      },
      compatibility: {
        availability: 'available',
        binary_name: 'agy',
        version: '1.5.28',
        env_provenance: 'session_observed',
        capabilities: {
          conversations_list: 'available',
          conversations_list_limit_zero: 'available',
          acp_stdio: 'available',
          resume_flag: 'available',
          headless_stream_json: 'available',
          hooks_supported: 'unobservable',
          shared_bidirectional_control: 'unsupported',
        },
      },
      binding: { state: 'unbound', reason: 'not running' },
    });
    vi.spyOn(agyApi, 'conversations').mockResolvedValue({
      state: 'ready',
      completeness: 'complete',
      items: [],
    });
    vi.spyOn(agyApi, 'messages').mockResolvedValue({
      state: 'ready',
      completeness: 'unknown',
      has_more: false,
      partial_tail: false,
      reload_required: false,
      items: [],
    });
    vi.spyOn(agyApi, 'transcripts').mockResolvedValue({
      state: 'ready',
      items: [],
    });
    vi.spyOn(agyApi, 'artifacts').mockResolvedValue({
      state: 'ready',
      truncated: false,
      items: [],
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('shows exact authoritative count (including 0) and works without a Session or running AGY process (SC-01)', async () => {
    const accountsSpy = vi.spyOn(agyApi, 'accounts').mockResolvedValue({
      state: 'ready',
      accounts: [],
      account: null,
      error: null,
    });

    const agent = makeAgent('agent-a');
    render(<AgyWorkspace ctx={makeCtx(agent, null)} />);

    await waitFor(() => {
      expect(screen.getByTestId('agy-accounts-tab-count')).toHaveTextContent('0');
    });
    expect(screen.getByTestId('agy-accounts-empty')).toBeInTheDocument();
    expect(accountsSpy).toHaveBeenCalledWith({ agent_id: 'agent-a', action: 'list' });
  });

  it('keeps account inventory independent of conversation/status fetch failures (SC-01/SC-02)', async () => {
    vi.spyOn(agyApi, 'status').mockRejectedValue(new Error('status probe failed'));
    vi.spyOn(agyApi, 'conversations').mockRejectedValue(new Error('conv list failed'));
    vi.spyOn(agyApi, 'accounts').mockResolvedValue({
      state: 'ready',
      accounts: [ACCOUNT_WORK, ACCOUNT_PERSONAL],
      account: null,
      error: null,
    });

    const agent = makeAgent('agent-a');
    render(<AgyWorkspace ctx={makeCtx(agent, makeSession('agent-a'))} />);

    await waitFor(() => {
      expect(screen.getByTestId('agy-accounts-tab-count')).toHaveTextContent('2');
    });

    fireEvent.click(screen.getByTestId('agy-tab-accounts'));
    await waitFor(() => {
      expect(screen.getByTestId('agy-account-row-work')).toBeInTheDocument();
    });
    expect(screen.getByTestId('agy-account-row-personal')).toBeInTheDocument();
    expect(screen.getByText('alex@example.com')).toBeInTheDocument();
    expect(screen.getByTestId('agy-accounts-session-selected')).toHaveTextContent('Unknown');
  });

  it('fences stale out-of-order replies across Agent scopes so another Agent inventory never leaks (SC-02)', async () => {
    let resolveAgentA!: (resp: AgyAccountsResponse) => void;
    const agentAPromise = new Promise<AgyAccountsResponse>((resolve) => {
      resolveAgentA = resolve;
    });

    vi.spyOn(agyApi, 'accounts').mockImplementation((req) => {
      if (req.agent_id === 'agent-a') {
        return agentAPromise;
      }
      return Promise.resolve({
        state: 'ready',
        accounts: [ACCOUNT_AGENT_B],
        account: null,
        error: null,
      });
    });

    const agentA = makeAgent('agent-a');
    const agentB = makeAgent('agent-b');
    const { rerender } = render(<AgyWorkspace ctx={makeCtx(agentA, makeSession('agent-a'))} />);

    // While agent-a is loading, tab must NOT show confirmed 0.
    expect(screen.queryByTestId('agy-accounts-tab-count')).not.toBeInTheDocument();
    expect(screen.getByTestId('agy-accounts-tab-status')).toHaveAttribute('data-status', 'loading');

    // Switch to agent-b before agent-a resolves.
    rerender(<AgyWorkspace ctx={makeCtx(agentB, makeSession('agent-b'))} />);
    fireEvent.click(screen.getByTestId('agy-tab-accounts'));

    await waitFor(() => {
      expect(screen.getByTestId('agy-accounts-tab-count')).toHaveTextContent('1');
    });
    expect(screen.getByTestId('agy-account-row-mac-local')).toBeInTheDocument();

    // Now resolve the stale agent-a reply — must be ignored completely!
    await act(async () => {
      resolveAgentA({
        state: 'ready',
        accounts: [ACCOUNT_WORK, ACCOUNT_PERSONAL],
        account: null,
        error: null,
      });
      await Promise.resolve();
    });

    expect(screen.getByTestId('agy-accounts-tab-count')).toHaveTextContent('1');
    expect(screen.getByTestId('agy-account-row-mac-local')).toBeInTheDocument();
    expect(screen.queryByTestId('agy-account-row-work')).not.toBeInTheDocument();
  });

  it('never presents offline, unsupported, denied, or error states as confirmed zero accounts (SC-02)', async () => {
    const agentOffline = makeAgent('agent-off', 'offline');
    const { rerender } = render(<AgyWorkspace ctx={makeCtx(agentOffline, null)} />);

    expect(screen.queryByTestId('agy-accounts-tab-count')).not.toBeInTheDocument();
    expect(screen.getByTestId('agy-accounts-tab-status')).toHaveAttribute('data-status', 'offline');
    expect(screen.getByTestId('agy-accounts-status-banner')).toHaveAttribute('data-status', 'offline');

    // Unsupported protocol
    vi.spyOn(agyApi, 'accounts').mockRejectedValue(
      new Error('`agent-old` does not advertise `agy.accounts`'),
    );
    rerender(<AgyWorkspace ctx={makeCtx(makeAgent('agent-old'), null)} />);
    await waitFor(() => {
      expect(screen.getByTestId('agy-accounts-tab-status')).toHaveAttribute(
        'data-status',
        'unsupported',
      );
    });
    expect(screen.queryByTestId('agy-accounts-tab-count')).not.toBeInTheDocument();

    // Denied
    vi.spyOn(agyApi, 'accounts').mockResolvedValue({
      state: 'denied',
      accounts: [],
      account: null,
      error: 'permission_denied',
    });
    rerender(<AgyWorkspace ctx={makeCtx(makeAgent('agent-denied'), null)} />);
    await waitFor(() => {
      expect(screen.getByTestId('agy-accounts-tab-status')).toHaveAttribute('data-status', 'denied');
    });
    expect(screen.queryByTestId('agy-accounts-tab-count')).not.toBeInTheDocument();

    // Error
    vi.spyOn(agyApi, 'accounts').mockResolvedValue({
      state: 'error',
      accounts: [],
      account: null,
      error: 'storage_error',
    });
    rerender(<AgyWorkspace ctx={makeCtx(makeAgent('agent-err'), null)} />);
    await waitFor(() => {
      expect(screen.getByTestId('agy-accounts-tab-status')).toHaveAttribute('data-status', 'error');
    });
    expect(screen.queryByTestId('agy-accounts-tab-count')).not.toBeInTheDocument();
  });

  it('marks previously loaded list stale on subsequent refresh failure instead of confirmed zero (SC-02)', async () => {
    let callCount = 0;
    vi.spyOn(agyApi, 'accounts').mockImplementation(async () => {
      callCount += 1;
      if (callCount === 1) {
        return {
          state: 'ready',
          accounts: [ACCOUNT_WORK],
          account: null,
          error: null,
        };
      }
      return {
        state: 'error',
        accounts: [],
        account: null,
        error: 'temporary read error',
      };
    });

    const agent = makeAgent('agent-a');
    render(<AgyWorkspace ctx={makeCtx(agent, makeSession('agent-a'))} />);

    await waitFor(() => {
      expect(screen.getByTestId('agy-accounts-tab-count')).toHaveTextContent('1');
    });

    // Clicking Accounts tab triggers refresh on tab entry, which fails -> stale!
    fireEvent.click(screen.getByTestId('agy-tab-accounts'));
    await waitFor(() => {
      expect(screen.getByTestId('agy-accounts-stale-banner')).toBeInTheDocument();
    });
    expect(screen.getByTestId('agy-accounts-tab-status')).toHaveAttribute('data-status', 'stale');
    expect(screen.queryByTestId('agy-accounts-tab-count')).not.toBeInTheDocument();
    expect(screen.getByTestId('agy-account-row-work')).toBeInTheDocument();
  });

  it('enrolls valid alias, reconciles, confirms removal, and preserves denied in-use removal errors without optimistic success (SC-03)', async () => {
    let items: AgyAccountSummary[] = [ACCOUNT_WORK, ACCOUNT_PERSONAL];
    vi.spyOn(agyApi, 'accounts').mockImplementation(async (req) => {
      if (req.action === 'list') {
        return { state: 'ready', accounts: [...items], account: null, error: null };
      }
      if (req.action === 'enroll') {
        const created: AgyAccountSummary = {
          alias: req.alias ?? 'staging',
          auth_kind: 'native_o_auth_file',
          state: 'pending_login',
          display_identity: null,
          observed_cli_version: null,
          credential_generation: 0,
          in_use: false,
          updated_at: '2026-12-16T09:00:00Z',
        };
        items = [...items, created];
        return { state: 'ready', accounts: [], account: created, error: null };
      }
      if (req.action === 'reconcile') {
        return { state: 'ready', accounts: [...items], account: null, error: null };
      }
      if (req.action === 'remove') {
        if (req.alias === 'work') {
          return {
            state: 'denied',
            accounts: [],
            account: null,
            error: 'agy_account_in_use: cannot remove an account currently selected by an active Session',
          };
        }
        items = items.filter((a) => a.alias !== req.alias);
        return { state: 'ready', accounts: [], account: null, error: null };
      }
      return { state: 'error', accounts: [], account: null, error: 'unexpected' };
    });

    const agent = makeAgent('agent-a');
    render(<AgyWorkspace ctx={makeCtx(agent, makeSession('agent-a'))} />);
    fireEvent.click(screen.getByTestId('agy-tab-accounts'));

    await waitFor(() => {
      expect(screen.getByTestId('agy-account-row-work')).toBeInTheDocument();
    });

    // Invalid alias rejected locally
    fireEvent.click(screen.getByTestId('agy-accounts-add-toggle'));
    fireEvent.change(screen.getByTestId('agy-accounts-alias-input'), {
      target: { value: 'BAD ALIAS!' },
    });
    fireEvent.click(screen.getByTestId('agy-accounts-enroll-submit'));
    expect(screen.getByTestId('agy-accounts-alias-validation-error')).toBeInTheDocument();

    // Valid alias enrolled and refreshed
    fireEvent.change(screen.getByTestId('agy-accounts-alias-input'), {
      target: { value: 'staging' },
    });
    fireEvent.click(screen.getByTestId('agy-accounts-enroll-submit'));
    await waitFor(() => {
      expect(screen.getByTestId('agy-account-row-staging')).toBeInTheDocument();
    });
    expect(screen.getByTestId('agy-accounts-tab-count')).toHaveTextContent('3');

    // Reconcile
    fireEvent.click(screen.getByTestId('agy-accounts-reconcile'));
    await waitFor(() => {
      expect(screen.getByTestId('agy-accounts-mutation-notice')).toHaveTextContent('Reconciled');
    });

    // Denied in-use removal stays visible without removing `work`
    fireEvent.click(screen.getByTestId('agy-account-remove-work'));
    expect(screen.getByTestId('agy-account-remove-dialog')).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('agy-account-remove-confirm'));
    await waitFor(() => {
      expect(screen.getByTestId('agy-accounts-mutation-error')).toHaveTextContent(
        'agy_account_in_use',
      );
    });
    expect(screen.getByTestId('agy-account-row-work')).toBeInTheDocument();
    expect(screen.getByTestId('agy-accounts-tab-count')).toHaveTextContent('3');

    // Unused removal succeeds after confirmation
    fireEvent.click(screen.getByTestId('agy-account-remove-personal'));
    fireEvent.click(screen.getByTestId('agy-account-remove-confirm'));
    await waitFor(() => {
      expect(screen.queryByTestId('agy-account-row-personal')).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('agy-accounts-tab-count')).toHaveTextContent('2');
  });

  it('keeps existing AGY conversations functional alongside Accounts tab (SC-04)', async () => {
    vi.spyOn(agyApi, 'conversations').mockResolvedValue({
      state: 'ready',
      completeness: 'complete',
      items: [
        {
          conversation_id: '11111111-2222-4333-8444-555555555555',
          id_complete: true,
          title: 'Existing AGY conversation',
          native_status: 'idle',
          source: 'cli_list',
        },
      ],
    });
    vi.spyOn(agyApi, 'accounts').mockResolvedValue({
      state: 'ready',
      accounts: [ACCOUNT_WORK],
      account: null,
      error: null,
    });

    const agent = makeAgent('agent-a');
    render(<AgyWorkspace ctx={makeCtx(agent, makeSession('agent-a'))} />);

    await waitFor(() => {
      expect(screen.getByText('Existing AGY conversation')).toBeInTheDocument();
    });
    expect(screen.getByTestId('agy-accounts-tab-count')).toHaveTextContent('1');
  });

  it('addresses agy.accounts v1 without session_id and refuses Agents that do not advertise agy.accounts (SC-01/SC-02)', async () => {
    const plugin = new AgyPlugin();
    const protocols = new ProtocolDirectory();
    const fullManifest: ProtocolManifest = {
      provider: 'test',
      protocols: { 'agy.accounts': { versions: [1], wire: ['agy.accounts'] } },
    };
    const legacyManifest: ProtocolManifest = {
      provider: 'test',
      protocols: { 'agy.status': { versions: [1], wire: ['agy.status'] } },
    };
    protocols.publish(
      new Map<string, ProtocolManifest | null>([
        ['agent-v1', fullManifest],
        ['agent-legacy', legacyManifest],
      ]),
    );

    const requestSpy = vi.fn<
      (type: string, payload: Record<string, unknown>) => Promise<AgyAccountsResponse>
    >(async () => ({
      state: 'ready',
      accounts: [ACCOUNT_WORK],
      account: null,
      error: null,
    }));
    const surface: PluginSurface = {
      connectionState: 'connected',
      protocols,
      send: () => undefined,
      subscribe: () => () => undefined,
      onBinary: () => () => undefined,
      waitForConnection: async () => undefined,
      onConnectionStateChange: () => () => undefined,
      request: requestSpy as unknown as PluginSurface['request'],
    };

    const release = plugin.install(surface);
    try {
      await plugin.accounts({ agent_id: 'agent-v1', action: 'list' });
      expect(requestSpy).toHaveBeenCalledWith('agy.accounts', {
        agent_id: 'agent-v1',
        action: 'list',
        contract_version: 1,
      });
      expect(requestSpy.mock.calls[0]?.[1]).not.toHaveProperty('session_id');

      await expect(
        plugin.accounts({ agent_id: 'agent-legacy', action: 'list' }),
      ).rejects.toThrow(/does not advertise `agy\.accounts`/);
    } finally {
      release();
    }
  });

  it('uses bounded scrollport on Web and delegates to host document scroll on App while keeping tabs and actions usable (SC-04)', async () => {
    vi.spyOn(agyApi, 'accounts').mockResolvedValue({
      state: 'ready',
      accounts: [ACCOUNT_WORK],
      account: null,
      error: null,
    });

    const agent = makeAgent('agent-a');
    const session = makeSession('agent-a');
    const { container, rerender } = render(<AgyWorkspace ctx={makeCtx(agent, session, 'web')} />);
    await waitFor(() => {
      expect(screen.getByTestId('agy-accounts-tab-count')).toHaveTextContent('1');
    });
    expect(container.querySelector('[data-workspace-scrollport="bounded"]')).not.toBeNull();

    rerender(<AgyWorkspace ctx={makeCtx(agent, session, 'app')} />);
    fireEvent.click(screen.getByTestId('agy-tab-accounts'));
    await waitFor(() => {
      expect(screen.getByTestId('agy-account-row-work')).toBeInTheDocument();
    });
    expect(container.querySelector('[data-workspace-scrollport="bounded"]')).toBeNull();
    expect(screen.getByTestId('agy-accounts-add-toggle')).toBeVisible();
    expect(screen.getByTestId('agy-accounts-reconcile')).toBeVisible();
  });

  it('displays separate discovered/verified/usable counts, requires explicit opt-in consent for import, and keeps unknown identities provisional (#5624 SC-05)', async () => {
    const discoveredDefault: AgyAccountSummary = {
      alias: 'acct_01j9default001',
      account_id: 'acct_01j9default001',
      aliases: [],
      auth_kind: 'native_o_auth_file',
      state: 'unknown',
      display_identity: 'alex.dev@example.test',
      observed_cli_version: '1.6.1',
      credential_generation: 2,
      in_use: false,
      updated_at: '2026-12-22T14:38:12Z',
      inventory_state: 'discovered',
      credential_observation: 'present',
      verified_auth: 'verified',
      provenance: 'default_native_root',
      acp_selection_support: 'requires_import',
      identity_verified: true,
    };
    const provisionalUnknown: AgyAccountSummary = {
      alias: 'sandbox-exp',
      account_id: 'acct_01j9prov003',
      aliases: ['sandbox-exp'],
      auth_kind: 'native_o_auth_file',
      state: 'unknown',
      display_identity: null,
      observed_cli_version: '1.5.28',
      credential_generation: 1,
      in_use: false,
      updated_at: '2026-12-22T13:12:40Z',
      inventory_state: 'provisional',
      credential_observation: 'stale',
      verified_auth: 'unknown',
      provenance: 'managed_root',
      acp_selection_support: 'isolation_unsupported',
      identity_verified: false,
    };

    let currentAccounts: AgyAccountSummary[] = [discoveredDefault, provisionalUnknown];
    const accountsSpy = vi.spyOn(agyApi, 'accounts').mockImplementation((req) => {
      if (req.action === 'list') {
        const verified = currentAccounts.filter((a) => a.identity_verified === true).length;
        const usable = currentAccounts.filter(
          (a) => a.inventory_state === 'enrolled' && a.acp_selection_support === 'acp_ready',
        ).length;
        return Promise.resolve({
          state: 'ready',
          accounts: currentAccounts,
          account: null,
          error: null,
          total: currentAccounts.length,
          truncated: false,
          discovered_count: currentAccounts.length,
          verified_count: verified,
          usable_count: usable,
          last_reconciled_at: '2026-12-22T14:40:00Z',
        });
      }
      if (req.action === 'import') {
        expect(req.explicit_import_consent).toBe(true);
        const imported: AgyAccountSummary = {
          ...discoveredDefault,
          alias: req.alias ?? 'default-imported',
          aliases: [req.alias ?? 'default-imported'],
          provenance: 'managed_root',
          inventory_state: 'enrolled',
          acp_selection_support: 'acp_ready',
          state: 'authenticated',
          credential_generation: 3,
        };
        currentAccounts = [imported, provisionalUnknown];
        return Promise.resolve({
          state: 'ready',
          accounts: [],
          account: imported,
          error: null,
        });
      }
      return Promise.resolve({ state: 'ready', accounts: currentAccounts, account: null, error: null });
    });

    const agent = makeAgent('agent-discovery');
    render(<AgyWorkspace ctx={makeCtx(agent, null)} />);

    await waitFor(() => {
      expect(screen.getByTestId('agy-accounts-count-discovered')).toHaveTextContent('2 discovered');
    });
    expect(screen.getByTestId('agy-accounts-count-verified')).toHaveTextContent('1 verified');
    expect(screen.getByTestId('agy-accounts-count-usable')).toHaveTextContent('0 usable (ACP)');
    expect(screen.getByTestId('agy-accounts-last-sync')).toBeInTheDocument();
    expect(screen.getByTestId('agy-account-identity-unknown-acct_01j9prov003')).toBeInTheDocument();

    // Open explicit import consent dialog; confirm button stays disabled until checkbox is checked
    fireEvent.click(screen.getByTestId('agy-account-import-acct_01j9default001'));
    await waitFor(() => {
      expect(screen.getByTestId('agy-account-import-dialog')).toBeInTheDocument();
    });
    expect(screen.getByTestId('agy-account-import-confirm')).toBeDisabled();

    fireEvent.click(screen.getByTestId('agy-account-import-consent-checkbox'));
    expect(screen.getByTestId('agy-account-import-confirm')).not.toBeDisabled();
    fireEvent.click(screen.getByTestId('agy-account-import-confirm'));

    await waitFor(() => {
      expect(screen.getByTestId('agy-accounts-count-usable')).toHaveTextContent('1 usable (ACP)');
    });
    expect(accountsSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        agent_id: 'agent-discovery',
        action: 'import',
        account_id: 'acct_01j9default001',
        explicit_import_consent: true,
      }),
    );
  });

  it('supports #5835 Server account library, host sync consent, managed login dialog, and conflict feedback', async () => {
    const serverAccounts = [
      {
        account_id: 'agy-acct-work',
        alias: 'work',
        display_identity: 'alex.work@example.test',
        cli_version: '1.6.7',
        bundle_generation: 2,
        status: 'active' as const,
        created_at: 1735000000000,
        updated_at: 1735000500000,
        in_use: true,
        active_agent_ids: ['agent-srv'],
      },
      {
        account_id: 'agy-acct-personal',
        alias: 'personal',
        display_identity: 'alex.personal@example.test',
        cli_version: '1.6.7',
        bundle_generation: 1,
        status: 'active' as const,
        created_at: 1735000100000,
        updated_at: 1735000100000,
        in_use: false,
        active_agent_ids: [],
      },
    ];
    let hostState = {
      agent_id: 'agent-srv',
      status: 'unsynced_local' as 'unsynced_local' | 'synced',
      agy_installed: true,
      cli_version: '1.6.7',
      display_identity: 'alex.local@example.test',
      active_account_id: null as string | null,
      active_alias: null as string | null,
      active_bundle_generation: null as number | null,
      active_agy_sessions: ['dev-work'],
      active_agy_process_count: 1,
      observed_at: '2026-12-31T05:00:00Z',
    };

    const requestSpy = vi.spyOn(agyApi, 'serverAccountList').mockImplementation(async () => ({
      success: true,
      accounts: [...serverAccounts],
      host_status: { ...hostState },
    }));
    const loginStartSpy = vi.spyOn(agyApi, 'serverAccountLoginStart').mockResolvedValue({
      success: true,
      flow_id: 'flow-test-1',
      oauth_url: 'https://accounts.google.com/o/oauth2/auth?client_id=test',
      expires_at: new Date(Date.now() + 300_000).toISOString(),
    });
    const loginCompleteSpy = vi.spyOn(agyApi, 'serverAccountLoginComplete').mockResolvedValue({
      success: true,
      account: {
        account_id: 'agy-acct-new',
        alias: 'ci-bot',
        display_identity: 'ci@example.test',
        cli_version: '1.6.7',
        bundle_generation: 1,
        status: 'active',
        created_at: 1735000200000,
        updated_at: 1735000200000,
        in_use: false,
        active_agent_ids: [],
      },
    });
    const syncSpy = vi.spyOn(agyApi, 'serverAccountSyncFromAgent').mockImplementation(async () => {
      hostState = {
        ...hostState,
        status: 'synced',
        active_account_id: 'agy-acct-synced',
        active_alias: 'host-sync',
        active_bundle_generation: 1,
      };
      return {
        success: true,
        host_status: { ...hostState },
      };
    });
    const activateSpy = vi.spyOn(agyApi, 'serverAccountActivate').mockResolvedValue({
      success: false,
      already_active: false,
      restarted_idle_server: false,
      conflict: {
        occupying_account_id: 'agy-acct-work',
        occupying_alias: 'work',
        occupying_sessions: ['dev-work'],
        occupying_process_count: 1,
      },
      error: 'agy_account_host_conflict: host is occupied by work',
      error_kind: 'agy_account_host_conflict',
    });
    vi.spyOn(agyApi, 'accounts').mockResolvedValue({
      state: 'ready',
      accounts: [],
      account: null,
      error: null,
    });

    render(<AgyWorkspace ctx={makeCtx(makeAgent('agent-srv'), null)} />);

    await waitFor(() => {
      expect(screen.getByTestId('agy-server-accounts-count')).toHaveTextContent('2 stored');
    });
    expect(requestSpy).toHaveBeenCalledWith({ agent_id: 'agent-srv' });
    expect(screen.getByTestId('agy-host-status-badge')).toHaveTextContent('unsynced local');

    // Sync host account with explicit consent (compliant DialogBody / DialogFooter)
    fireEvent.click(screen.getByTestId('agy-host-sync-button'));
    await waitFor(() => {
      expect(screen.getByTestId('agy-host-sync-dialog')).toBeInTheDocument();
    });
    expect(
      screen.getByTestId('agy-host-sync-dialog').querySelector('[data-slot="dialog-body"]'),
    ).not.toBeNull();
    expect(
      screen.getByTestId('agy-host-sync-dialog').querySelector('[data-slot="dialog-footer"]'),
    ).not.toBeNull();
    expect(screen.getByTestId('agy-host-sync-confirm')).toBeDisabled();
    fireEvent.change(screen.getByTestId('agy-host-sync-alias-input'), {
      target: { value: 'host-sync' },
    });
    fireEvent.click(screen.getByTestId('agy-host-sync-consent-checkbox'));
    fireEvent.click(screen.getByTestId('agy-host-sync-confirm'));
    await waitFor(() => {
      expect(syncSpy).toHaveBeenCalledWith({
        agent_id: 'agent-srv',
        alias: 'host-sync',
        explicit_consent: true,
        overwrite_account_id: null,
      });
    });

    // Managed login dialog flow (start -> OAuth URL -> submit callback URL)
    fireEvent.click(screen.getByTestId('agy-login-start-button'));
    await waitFor(() => {
      expect(screen.getByTestId('agy-login-dialog')).toBeInTheDocument();
    });
    expect(
      screen.getByTestId('agy-login-dialog').querySelector('[data-slot="dialog-body"]'),
    ).not.toBeNull();
    fireEvent.change(screen.getByTestId('agy-login-alias-input'), {
      target: { value: 'ci-bot' },
    });
    fireEvent.click(screen.getByTestId('agy-login-generate-url'));
    await waitFor(() => {
      expect(screen.getByTestId('agy-login-oauth-url')).toHaveTextContent(
        'https://accounts.google.com/o/oauth2/auth',
      );
    });
    expect(loginStartSpy).toHaveBeenCalledWith({
      agent_id: 'agent-srv',
      alias: 'ci-bot',
      reauth_account_id: null,
    });
    fireEvent.change(screen.getByTestId('agy-login-code-input'), {
      target: { value: 'https://antigravity.google/oauth-callback?code=TESTCODE' },
    });
    fireEvent.click(screen.getByTestId('agy-login-complete-submit'));
    await waitFor(() => {
      expect(loginCompleteSpy).toHaveBeenCalledWith({
        flow_id: 'flow-test-1',
        code_or_callback_url: 'https://antigravity.google/oauth-callback?code=TESTCODE',
      });
    });

    // Activate conflict surfaces structured agy_account_host_conflict banner
    fireEvent.click(screen.getByTestId('agy-server-account-activate-personal'));
    await waitFor(() => {
      expect(screen.getByTestId('agy-host-conflict-banner')).toBeInTheDocument();
    });
    expect(activateSpy).toHaveBeenCalled();
    expect(screen.getByTestId('agy-host-conflict-banner')).toHaveTextContent(
      'agy_account_host_conflict',
    );
    expect(screen.getByTestId('agy-host-conflict-banner')).toHaveTextContent('dev-work');
  });
});
