import { useCallback, useEffect, useRef, useState } from 'react';
import type {
  AgyAccountSummary,
  AgyAccountsRequest,
  AgyAccountsResponse,
} from '@/generated/protocol/agy/accounts/v1';
import type { Agent } from '@/types';
import {
  agyApi,
  type AgyAccountHostConflict,
  type HostAgyAccountStatus,
  type ServerAgyAccountSummary,
} from '../AgyPlugin';

/** Canonical server-side alias contract from `crates/nession-agy/src/accounts.rs`. */
export const AGY_ACCOUNT_ALIAS_PATTERN = /^[a-z0-9][a-z0-9_-]{0,63}$/;

export type AgyAccountsLoadStatus =
  | 'idle'
  | 'loading'
  | 'ready'
  | 'offline'
  | 'unsupported'
  | 'unavailable'
  | 'denied'
  | 'error';

export type AgyAccountsMutationKind =
  | 'enroll'
  | 'reconcile'
  | 'remove'
  | 'import'
  | 'associate_alias'
  | 'login_start'
  | 'login_complete'
  | 'login_cancel'
  | 'sync_from_agent'
  | 'activate'
  | 'update_alias'
  | 'delete_server';

export interface AgyAccountsInventoryMeta {
  discoveredCount: number | null;
  verifiedCount: number | null;
  usableCount: number | null;
  lastReconciledAt: string | null;
}

export interface AgyLoginStartOutcome {
  ok: boolean;
  flowId?: string;
  oauthUrl?: string;
  expiresAt?: string;
  error?: string;
}

export interface AgyAccountsState {
  status: AgyAccountsLoadStatus;
  accounts: AgyAccountSummary[];
  /** Non-null ONLY when `status === 'ready'` (confirmed authoritative list for current Agent). */
  authoritativeCount: number | null;
  discoveredCount: number | null;
  verifiedCount: number | null;
  usableCount: number | null;
  lastReconciledAt: string | null;
  stale: boolean;
  refreshing: boolean;
  error: string | null;
  mutating: AgyAccountsMutationKind | null;
  mutationError: string | null;
  mutationNotice: string | null;
  /** Server-managed encrypted AGY multi-account library (#5835). */
  serverAccounts: ServerAgyAccountSummary[];
  serverStatus: AgyAccountsLoadStatus;
  serverError: string | null;
  hostStatus: HostAgyAccountStatus | null;
  hostConflict: AgyAccountHostConflict | null;
  refresh: () => Promise<void>;
  reconcile: () => Promise<void>;
  enroll: (rawAlias: string) => Promise<boolean>;
  importAccount: (
    accountId: string,
    rawAlias: string,
    explicitConsent: boolean,
  ) => Promise<boolean>;
  associateAlias: (accountId: string, rawAlias: string) => Promise<boolean>;
  remove: (alias: string, accountId?: string) => Promise<boolean>;
  startLogin: (rawAlias: string, reauthAccountId?: string) => Promise<AgyLoginStartOutcome>;
  completeLogin: (flowId: string, codeOrCallbackUrl: string) => Promise<boolean>;
  cancelLogin: (flowId: string) => Promise<boolean>;
  syncHostAccount: (
    rawAlias: string,
    explicitConsent: boolean,
    overwriteAccountId?: string,
  ) => Promise<boolean>;
  activateAccount: (accountIdOrAlias: { accountId?: string; alias?: string }) => Promise<boolean>;
  renameServerAccount: (accountId: string, rawAlias: string) => Promise<boolean>;
  deleteServerAccount: (accountId: string) => Promise<boolean>;
  clearMutationFeedback: () => void;
}

export function validateAgyAccountAlias(raw: string): string | null {
  const alias = raw.trim();
  if (!alias) {
    return 'Alias is required.';
  }
  if (!AGY_ACCOUNT_ALIAS_PATTERN.test(alias)) {
    return 'Alias must start with a lowercase letter or digit and use only a-z, 0-9, _ or - (max 64 chars).';
  }
  return null;
}

function deriveInventoryMeta(
  reply: AgyAccountsResponse,
  items: AgyAccountSummary[],
): AgyAccountsInventoryMeta {
  const discoveredCount = reply.discovered_count ?? items.length;
  const verifiedCount =
    reply.verified_count ?? items.filter((item) => item.identity_verified === true).length;
  const usableCount =
    reply.usable_count ??
    items.filter(
      (item) =>
        item.inventory_state === 'enrolled' &&
        item.credential_observation === 'present' &&
        item.verified_auth === 'verified' &&
        item.acp_selection_support === 'acp_ready',
    ).length;
  return {
    discoveredCount,
    verifiedCount,
    usableCount,
    lastReconciledAt: reply.last_reconciled_at ?? null,
  };
}

function classifyTransportError(err: unknown): {
  status: 'offline' | 'unsupported' | 'unavailable' | 'error';
  message: string;
} {
  const message = err instanceof Error ? err.message : 'Unable to reach AGY accounts capability.';
  if (/does not advertise|cannot read|contract_not_supported|unsupported/i.test(message)) {
    return { status: 'unsupported', message };
  }
  if (/not connected|disconnected|agent.*offline|offline|not online/i.test(message)) {
    return { status: 'offline', message };
  }
  if (/not in the protocol directory|unavailable/i.test(message)) {
    return { status: 'unavailable', message };
  }
  return { status: 'error', message };
}

function mapNonReadyResponse(reply: AgyAccountsResponse): {
  status: 'unavailable' | 'denied' | 'error';
  message: string;
} {
  if (reply.state === 'unavailable') {
    return {
      status: 'unavailable',
      message: reply.error ?? 'AGY account storage is unavailable on this Agent.',
    };
  }
  if (reply.state === 'denied') {
    return {
      status: 'denied',
      message: reply.error ?? 'AGY account operation was denied by the Agent.',
    };
  }
  if (reply.state === 'not_found') {
    return {
      status: 'error',
      message: reply.error ?? 'AGY account was not found on this Agent.',
    };
  }
  return {
    status: 'error',
    message: reply.error ?? 'AGY account request failed.',
  };
}

interface MutationDeps {
  agentStatus: Agent['status'] | undefined;
  scopeGenRef: React.MutableRefObject<number>;
  activeAgentIdRef: React.MutableRefObject<string | undefined>;
  applyReadyResponse: (reply: AgyAccountsResponse) => void;
  fetchList: () => Promise<void>;
  fetchServerList: () => Promise<void>;
}

const EMPTY_META: AgyAccountsInventoryMeta = {
  discoveredCount: null,
  verifiedCount: null,
  usableCount: null,
  lastReconciledAt: null,
};

function useAgyMutationRunner(
  deps: Pick<MutationDeps, 'agentStatus' | 'scopeGenRef' | 'activeAgentIdRef'>,
) {
  const { agentStatus, scopeGenRef, activeAgentIdRef } = deps;
  const [mutating, setMutating] = useState<AgyAccountsMutationKind | null>(null);
  const [mutationError, setMutationError] = useState<string | null>(null);
  const [mutationNotice, setMutationNotice] = useState<string | null>(null);
  const [hostConflict, setHostConflict] = useState<AgyAccountHostConflict | null>(null);

  const resetMutations = useCallback(() => {
    setMutating(null);
    setMutationError(null);
    setMutationNotice(null);
    setHostConflict(null);
  }, []);

  const runMutation = useCallback(
    async (
      kind: AgyAccountsMutationKind,
      req: Omit<AgyAccountsRequest, 'agent_id'>,
      onSuccess: (reply: AgyAccountsResponse) => Promise<void>,
    ): Promise<boolean> => {
      const targetAgentId = activeAgentIdRef.current;
      if (!targetAgentId || agentStatus === 'offline') {
        setMutationError('Agent is offline. Account changes cannot be performed.');
        return false;
      }
      const reqGen = scopeGenRef.current;
      setMutating(kind);
      setMutationError(null);
      setMutationNotice(null);
      setHostConflict(null);
      try {
        const reply = await agyApi.accounts({ agent_id: targetAgentId, ...req });
        if (scopeGenRef.current !== reqGen || activeAgentIdRef.current !== targetAgentId) {
          return false;
        }
        if (reply.state !== 'ready') {
          setMutationError(mapNonReadyResponse(reply).message);
          return false;
        }
        await onSuccess(reply);
        return true;
      } catch (err: unknown) {
        if (scopeGenRef.current !== reqGen || activeAgentIdRef.current !== targetAgentId) {
          return false;
        }
        setMutationError(classifyTransportError(err).message);
        return false;
      } finally {
        if (scopeGenRef.current === reqGen) {
          setMutating(null);
        }
      }
    },
    [activeAgentIdRef, agentStatus, scopeGenRef],
  );

  return {
    mutating,
    setMutating,
    mutationError,
    setMutationError,
    mutationNotice,
    setMutationNotice,
    hostConflict,
    setHostConflict,
    resetMutations,
    runMutation,
  };
}

function useAgyServerAccountMutations(deps: Pick<MutationDeps, 'scopeGenRef' | 'activeAgentIdRef' | 'fetchServerList'> & {
  setMutating: (k: AgyAccountsMutationKind | null) => void;
  setMutationError: (e: string | null) => void;
  setMutationNotice: (n: string | null) => void;
  setHostConflict: (c: AgyAccountHostConflict | null) => void;
}) {
  const {
    activeAgentIdRef,
    scopeGenRef,
    fetchServerList,
    setMutating,
    setMutationError,
    setMutationNotice,
    setHostConflict,
  } = deps;

  const startLogin = useCallback(
    async (rawAlias: string, reauthAccountId?: string): Promise<AgyLoginStartOutcome> => {
      const targetAgentId = activeAgentIdRef.current;
      if (!targetAgentId) {
        return { ok: false, error: 'Select an online Agent to run managed AGY login.' };
      }
      const validationError = validateAgyAccountAlias(rawAlias);
      if (validationError) {
        setMutationError(validationError);
        return { ok: false, error: validationError };
      }
      const reqGen = scopeGenRef.current;
      setMutating('login_start');
      setMutationError(null);
      setMutationNotice(null);
      setHostConflict(null);
      try {
        const reply = await agyApi.serverAccountLoginStart({
          agent_id: targetAgentId,
          alias: rawAlias.trim(),
          reauth_account_id: reauthAccountId ?? null,
        });
        if (scopeGenRef.current !== reqGen) {
          return { ok: false, error: 'Agent scope changed.' };
        }
        if (!reply.success || !reply.flow_id || !reply.oauth_url) {
          const msg = reply.error ?? 'Failed to start managed AGY login.';
          setMutationError(msg);
          return { ok: false, error: msg };
        }
        return {
          ok: true,
          flowId: reply.flow_id,
          oauthUrl: reply.oauth_url,
          expiresAt: reply.expires_at ?? undefined,
        };
      } catch (err: unknown) {
        const msg = classifyTransportError(err).message;
        setMutationError(msg);
        return { ok: false, error: msg };
      } finally {
        if (scopeGenRef.current === reqGen) {
          setMutating(null);
        }
      }
    },
    [activeAgentIdRef, scopeGenRef, setHostConflict, setMutating, setMutationError, setMutationNotice],
  );

  const completeLogin = useCallback(
    async (flowId: string, codeOrCallbackUrl: string): Promise<boolean> => {
      const trimmed = codeOrCallbackUrl.trim();
      if (!trimmed) {
        setMutationError('Paste the authorization code or callback URL.');
        return false;
      }
      const reqGen = scopeGenRef.current;
      setMutating('login_complete');
      setMutationError(null);
      setMutationNotice(null);
      try {
        const reply = await agyApi.serverAccountLoginComplete({
          flow_id: flowId,
          code_or_callback_url: trimmed,
        });
        if (scopeGenRef.current !== reqGen) {
          return false;
        }
        if (!reply.success) {
          setMutationError(reply.error ?? 'Failed to complete managed AGY login.');
          return false;
        }
        setMutationNotice(
          reply.account
            ? `Saved encrypted Server account "${reply.account.alias}" (gen #${reply.account.bundle_generation}).`
            : 'Saved encrypted Server AGY account.',
        );
        await fetchServerList();
        return true;
      } catch (err: unknown) {
        setMutationError(classifyTransportError(err).message);
        return false;
      } finally {
        if (scopeGenRef.current === reqGen) {
          setMutating(null);
        }
      }
    },
    [fetchServerList, scopeGenRef, setMutating, setMutationError, setMutationNotice],
  );

  const cancelLogin = useCallback(async (flowId: string): Promise<boolean> => {
    try {
      await agyApi.serverAccountLoginCancel({ flow_id: flowId });
      return true;
    } catch {
      return false;
    }
  }, []);

  return { startLogin, completeLogin, cancelLogin };
}

function useAgyServerSyncAndActivate(deps: Pick<MutationDeps, 'scopeGenRef' | 'activeAgentIdRef' | 'fetchServerList'> & {
  setMutating: (k: AgyAccountsMutationKind | null) => void;
  setMutationError: (e: string | null) => void;
  setMutationNotice: (n: string | null) => void;
  setHostConflict: (c: AgyAccountHostConflict | null) => void;
}) {
  const {
    activeAgentIdRef,
    scopeGenRef,
    fetchServerList,
    setMutating,
    setMutationError,
    setMutationNotice,
    setHostConflict,
  } = deps;

  const syncHostAccount = useCallback(
    async (rawAlias: string, explicitConsent: boolean, overwriteAccountId?: string): Promise<boolean> => {
      const targetAgentId = activeAgentIdRef.current;
      if (!targetAgentId) {
        setMutationError('Select an online Agent to sync from.');
        return false;
      }
      if (!explicitConsent) {
        setMutationError('Explicit consent is required to sync host AGY credentials to the Server.');
        return false;
      }
      const validationError = validateAgyAccountAlias(rawAlias);
      if (validationError) {
        setMutationError(validationError);
        return false;
      }
      const reqGen = scopeGenRef.current;
      setMutating('sync_from_agent');
      setMutationError(null);
      setMutationNotice(null);
      setHostConflict(null);
      try {
        const reply = await agyApi.serverAccountSyncFromAgent({
          agent_id: targetAgentId,
          alias: rawAlias.trim(),
          explicit_consent: true,
          overwrite_account_id: overwriteAccountId ?? null,
        });
        if (scopeGenRef.current !== reqGen) {
          return false;
        }
        if (!reply.success) {
          setMutationError(reply.error ?? 'Failed to sync host AGY account to Server.');
          return false;
        }
        setMutationNotice(`Synced host AGY account as "${reply.account?.alias ?? rawAlias.trim()}" into Server library.`);
        await fetchServerList();
        return true;
      } catch (err: unknown) {
        setMutationError(classifyTransportError(err).message);
        return false;
      } finally {
        if (scopeGenRef.current === reqGen) {
          setMutating(null);
        }
      }
    },
    [activeAgentIdRef, fetchServerList, scopeGenRef, setHostConflict, setMutating, setMutationError, setMutationNotice],
  );

  const activateAccount = useCallback(
    async (accountIdOrAlias: { accountId?: string; alias?: string }): Promise<boolean> => {
      const targetAgentId = activeAgentIdRef.current;
      if (!targetAgentId) {
        setMutationError('Select an online Agent to activate an account on.');
        return false;
      }
      const reqGen = scopeGenRef.current;
      setMutating('activate');
      setMutationError(null);
      setMutationNotice(null);
      setHostConflict(null);
      try {
        const reply = await agyApi.serverAccountActivate({
          agent_id: targetAgentId,
          account_id: accountIdOrAlias.accountId ?? null,
          alias: accountIdOrAlias.alias ?? null,
        });
        if (scopeGenRef.current !== reqGen) {
          return false;
        }
        if (!reply.success) {
          if (reply.conflict) {
            setHostConflict(reply.conflict);
          }
          setMutationError(reply.error ?? 'Failed to activate AGY account on this Agent.');
          return false;
        }
        const aliasLabel = reply.account?.alias ?? accountIdOrAlias.alias ?? 'account';
        setMutationNotice(
          reply.already_active
            ? `"${aliasLabel}" is already active on this Agent.`
            : reply.restarted_idle_server
              ? `Activated "${aliasLabel}" and restarted idle shared agy server.`
              : `Activated "${aliasLabel}" on this Agent.`,
        );
        await fetchServerList();
        return true;
      } catch (err: unknown) {
        setMutationError(classifyTransportError(err).message);
        return false;
      } finally {
        if (scopeGenRef.current === reqGen) {
          setMutating(null);
        }
      }
    },
    [activeAgentIdRef, fetchServerList, scopeGenRef, setHostConflict, setMutating, setMutationError, setMutationNotice],
  );

  return { syncHostAccount, activateAccount };
}

function useAgyServerAccountCrud(deps: Pick<MutationDeps, 'scopeGenRef' | 'activeAgentIdRef' | 'fetchServerList'> & {
  setMutating: (k: AgyAccountsMutationKind | null) => void;
  setMutationError: (e: string | null) => void;
  setMutationNotice: (n: string | null) => void;
  setHostConflict: (c: AgyAccountHostConflict | null) => void;
}) {
  const { scopeGenRef, fetchServerList, setMutating, setMutationError, setMutationNotice } = deps;
  const syncAndActivate = useAgyServerSyncAndActivate(deps);

  const renameServerAccount = useCallback(
    async (accountId: string, rawAlias: string): Promise<boolean> => {
      const validationError = validateAgyAccountAlias(rawAlias);
      if (validationError) {
        setMutationError(validationError);
        return false;
      }
      const reqGen = scopeGenRef.current;
      setMutating('update_alias');
      setMutationError(null);
      setMutationNotice(null);
      try {
        const reply = await agyApi.serverAccountUpdateAlias({ account_id: accountId, alias: rawAlias.trim() });
        if (scopeGenRef.current !== reqGen) {
          return false;
        }
        if (!reply.success) {
          setMutationError(reply.error ?? 'Failed to rename Server AGY account.');
          return false;
        }
        setMutationNotice(`Renamed Server account alias to "${rawAlias.trim()}".`);
        await fetchServerList();
        return true;
      } catch (err: unknown) {
        setMutationError(classifyTransportError(err).message);
        return false;
      } finally {
        if (scopeGenRef.current === reqGen) {
          setMutating(null);
        }
      }
    },
    [fetchServerList, scopeGenRef, setMutating, setMutationError, setMutationNotice],
  );

  const deleteServerAccount = useCallback(
    async (accountId: string): Promise<boolean> => {
      const reqGen = scopeGenRef.current;
      setMutating('delete_server');
      setMutationError(null);
      setMutationNotice(null);
      try {
        const reply = await agyApi.serverAccountDelete({ account_id: accountId });
        if (scopeGenRef.current !== reqGen) {
          return false;
        }
        if (!reply.success) {
          setMutationError(reply.error ?? 'Failed to delete Server AGY account.');
          return false;
        }
        setMutationNotice('Deleted account from Server library.');
        await fetchServerList();
        return true;
      } catch (err: unknown) {
        setMutationError(classifyTransportError(err).message);
        return false;
      } finally {
        if (scopeGenRef.current === reqGen) {
          setMutating(null);
        }
      }
    },
    [fetchServerList, scopeGenRef, setMutating, setMutationError, setMutationNotice],
  );

  return { ...syncAndActivate, renameServerAccount, deleteServerAccount };
}

function useAgyAccountMutations(deps: MutationDeps) {
  const { applyReadyResponse, fetchList, fetchServerList, activeAgentIdRef, scopeGenRef } = deps;
  const runner = useAgyMutationRunner(deps);
  const { mutating, setMutating, mutationError, setMutationError, mutationNotice, setMutationNotice, hostConflict, setHostConflict, resetMutations, runMutation } = runner;

  const reconcile = useCallback(async (): Promise<void> => {
    await runMutation('reconcile', { action: 'reconcile' }, async (reply) => {
      applyReadyResponse(reply);
      setMutationNotice('Reconciled account inventory from authorized roots.');
    });
  }, [applyReadyResponse, runMutation, setMutationNotice]);

  const enroll = useCallback(async (rawAlias: string): Promise<boolean> => {
    const validationError = validateAgyAccountAlias(rawAlias);
    if (validationError) {
      setMutationError(validationError);
      return false;
    }
    const alias = rawAlias.trim();
    return runMutation('enroll', { action: 'enroll', alias }, async () => {
      setMutationNotice(`Enrolled alias "${alias}".`);
      await fetchList();
    });
  }, [fetchList, runMutation, setMutationError, setMutationNotice]);

  const importAccount = useCallback(async (accountId: string, rawAlias: string, explicitConsent: boolean): Promise<boolean> => {
    if (!explicitConsent) {
      setMutationError('Explicit opt-in consent is required before importing credentials.');
      return false;
    }
    const validationError = validateAgyAccountAlias(rawAlias);
    if (validationError) {
      setMutationError(validationError);
      return false;
    }
    const alias = rawAlias.trim();
    return runMutation('import', { action: 'import', account_id: accountId, alias, explicit_import_consent: true }, async () => {
      setMutationNotice(`Imported discovered account as "${alias}".`);
      await fetchList();
    });
  }, [fetchList, runMutation, setMutationError, setMutationNotice]);

  const associateAlias = useCallback(async (accountId: string, rawAlias: string): Promise<boolean> => {
    const validationError = validateAgyAccountAlias(rawAlias);
    if (validationError) {
      setMutationError(validationError);
      return false;
    }
    const alias = rawAlias.trim();
    return runMutation('associate_alias', { action: 'associate_alias', account_id: accountId, alias }, async () => {
      setMutationNotice(`Associated alias "${alias}".`);
      await fetchList();
    });
  }, [fetchList, runMutation, setMutationError, setMutationNotice]);

  const remove = useCallback(async (alias: string, accountId?: string): Promise<boolean> =>
    runMutation('remove', { action: 'remove', alias, account_id: accountId }, async () => {
      setMutationNotice(`Removed managed account "${alias}".`);
      await fetchList();
    }), [fetchList, runMutation, setMutationNotice]);

  const serverDeps = { activeAgentIdRef, scopeGenRef, fetchServerList, setMutating, setMutationError, setMutationNotice, setHostConflict };
  const loginMutations = useAgyServerAccountMutations(serverDeps);
  const serverCrud = useAgyServerAccountCrud(serverDeps);

  return {
    mutating, mutationError, mutationNotice, hostConflict, resetMutations,
    reconcile, enroll, importAccount, associateAlias, remove,
    ...loginMutations, ...serverCrud,
    clearMutationFeedback: () => { setMutationError(null); setMutationNotice(null); setHostConflict(null); },
  };
}

function useAgyServerAccountsList(
  scopeGenRef: React.MutableRefObject<number>,
  activeAgentIdRef: React.MutableRefObject<string | undefined>,
) {
  const [serverAccounts, setServerAccounts] = useState<ServerAgyAccountSummary[]>([]);
  const [serverStatus, setServerStatus] = useState<AgyAccountsLoadStatus>('idle');
  const [serverError, setServerError] = useState<string | null>(null);
  const [hostStatus, setHostStatus] = useState<HostAgyAccountStatus | null>(null);

  const fetchServerList = useCallback(async (): Promise<void> => {
    const targetAgentId = activeAgentIdRef.current;
    const reqGen = scopeGenRef.current;
    setServerStatus((prev) => (prev === 'ready' ? 'ready' : 'loading'));
    setServerError(null);
    try {
      const reply = await agyApi.serverAccountList({ agent_id: targetAgentId ?? null });
      if (scopeGenRef.current !== reqGen) {
        return;
      }
      if (!reply.success) {
        setServerStatus('error');
        setServerError(reply.error ?? 'Failed to load Server AGY account library.');
        return;
      }
      setServerAccounts(reply.accounts ?? []);
      setHostStatus(reply.host_status ?? null);
      setServerStatus('ready');
      setServerError(null);
    } catch (err: unknown) {
      if (scopeGenRef.current !== reqGen) {
        return;
      }
      const classified = classifyTransportError(err);
      setServerStatus(classified.status);
      setServerError(classified.message);
      setHostStatus(null);
    }
  }, [activeAgentIdRef, scopeGenRef]);

  const resetServerScope = useCallback(() => {
    setHostStatus(null);
  }, []);

  return { serverAccounts, serverStatus, serverError, hostStatus, fetchServerList, resetServerScope };
}

function useAgyAccountsList(
  agentStatus: Agent['status'] | undefined,
  scopeGenRef: React.MutableRefObject<number>,
  activeAgentIdRef: React.MutableRefObject<string | undefined>,
) {
  const [status, setStatus] = useState<AgyAccountsLoadStatus>('idle');
  const [accounts, setAccounts] = useState<AgyAccountSummary[]>([]);
  const [meta, setMeta] = useState<AgyAccountsInventoryMeta>(EMPTY_META);
  const [stale, setStale] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const hasAuthoritativeRef = useRef(false);
  const serverList = useAgyServerAccountsList(scopeGenRef, activeAgentIdRef);
  const { resetServerScope } = serverList;

  const applyReadyResponse = useCallback((reply: AgyAccountsResponse) => {
    const items = reply.accounts ?? [];
    hasAuthoritativeRef.current = true;
    setAccounts(items);
    setMeta(deriveInventoryMeta(reply, items));
    setStale(false);
    setStatus('ready');
    setError(null);
    setRefreshing(false);
  }, []);

  const applyListFailure = useCallback(
    (nextStatus: AgyAccountsLoadStatus, nextError: string) => {
      if (hasAuthoritativeRef.current) {
        setStale(true);
      } else {
        setAccounts([]);
        setMeta(EMPTY_META);
      }
      setStatus(nextStatus);
      setError(nextError);
      setRefreshing(false);
    },
    [],
  );

  const resetScope = useCallback(() => {
    hasAuthoritativeRef.current = false;
    setAccounts([]);
    setMeta(EMPTY_META);
    setStale(false);
    setRefreshing(false);
    setError(null);
    resetServerScope();
  }, [resetServerScope]);

  const fetchList = useCallback(
    async (opts?: { clearBeforeFetch?: boolean }): Promise<void> => {
      const targetAgentId = activeAgentIdRef.current;
      const reqGen = scopeGenRef.current;
      if (!targetAgentId) {
        resetScope();
        setStatus('idle');
        return;
      }
      if (agentStatus === 'offline') {
        applyListFailure('offline', 'Agent is offline. Managed AGY accounts cannot be verified.');
        return;
      }
      if (opts?.clearBeforeFetch || !hasAuthoritativeRef.current) {
        hasAuthoritativeRef.current = false;
        setAccounts([]);
        setMeta(EMPTY_META);
        setStale(false);
        setStatus('loading');
        setRefreshing(false);
      } else {
        setRefreshing(true);
      }
      setError(null);

      try {
        const reply = await agyApi.accounts({ agent_id: targetAgentId, action: 'list' });
        if (scopeGenRef.current !== reqGen || activeAgentIdRef.current !== targetAgentId) {
          return;
        }
        if (reply.state === 'ready') {
          applyReadyResponse(reply);
          return;
        }
        const mapped = mapNonReadyResponse(reply);
        applyListFailure(mapped.status, mapped.message);
      } catch (err: unknown) {
        if (scopeGenRef.current !== reqGen || activeAgentIdRef.current !== targetAgentId) {
          return;
        }
        const classified = classifyTransportError(err);
        applyListFailure(classified.status, classified.message);
      }
    },
    [activeAgentIdRef, agentStatus, applyListFailure, applyReadyResponse, resetScope, scopeGenRef],
  );

  return {
    status,
    setStatus,
    accounts,
    meta,
    stale,
    refreshing,
    error,
    serverAccounts: serverList.serverAccounts,
    serverStatus: serverList.serverStatus,
    serverError: serverList.serverError,
    hostStatus: serverList.hostStatus,
    applyReadyResponse,
    applyListFailure,
    resetScope,
    fetchList,
    fetchServerList: serverList.fetchServerList,
  };
}

/**
 * Agent-scoped and Server-managed AGY account state (#5393, #5624, #5835).
 */
export function useAgyAccounts(
  agentId: string | undefined,
  agentStatus: Agent['status'] | undefined,
): AgyAccountsState {
  const scopeGenRef = useRef(0);
  const activeAgentIdRef = useRef<string | undefined>(agentId);
  const prevAgentIdRef = useRef<string | undefined>(agentId);

  const list = useAgyAccountsList(agentStatus, scopeGenRef, activeAgentIdRef);
  const {
    setStatus,
    applyReadyResponse,
    applyListFailure,
    resetScope,
    fetchList,
    fetchServerList,
  } = list;

  const mutations = useAgyAccountMutations({
    agentStatus,
    scopeGenRef,
    activeAgentIdRef,
    applyReadyResponse,
    fetchList,
    fetchServerList,
  });
  const { resetMutations } = mutations;

  useEffect(() => {
    const agentChanged = prevAgentIdRef.current !== agentId;
    prevAgentIdRef.current = agentId;
    activeAgentIdRef.current = agentId;
    if (agentChanged) {
      scopeGenRef.current += 1;
      resetScope();
      resetMutations();
    }
    if (!agentId) {
      setStatus('idle');
      return;
    }
    if (agentStatus === 'offline') {
      scopeGenRef.current += 1;
      applyListFailure('offline', 'Agent is offline. Managed AGY accounts cannot be verified.');
      void fetchServerList();
      return;
    }
    void fetchList({ clearBeforeFetch: agentChanged });
    void fetchServerList();
  }, [
    agentId,
    agentStatus,
    fetchList,
    fetchServerList,
    applyListFailure,
    resetScope,
    resetMutations,
    setStatus,
  ]);

  useEffect(
    () =>
      agyApi.onConnectionStateChange((connState) => {
        if (!activeAgentIdRef.current) {
          return;
        }
        if (connState === 'disconnected' || connState === 'reconnecting') {
          scopeGenRef.current += 1;
          applyListFailure(
            'offline',
            connState === 'reconnecting'
              ? 'Connection to Server is reconnecting. Managed AGY accounts cannot be verified.'
              : 'Disconnected from Server. Managed AGY accounts cannot be verified.',
          );
        } else if (connState === 'connected' && agentStatus !== 'offline') {
          void fetchList();
          void fetchServerList();
        }
      }),
    [agentStatus, applyListFailure, fetchList, fetchServerList],
  );

  const refresh = useCallback(async (): Promise<void> => {
    await Promise.all([fetchList(), fetchServerList()]);
  }, [fetchList, fetchServerList]);

  return {
    status: list.status,
    accounts: list.accounts,
    authoritativeCount: list.status === 'ready' ? list.accounts.length : null,
    discoveredCount: list.status === 'ready' ? list.meta.discoveredCount : null,
    verifiedCount: list.status === 'ready' ? list.meta.verifiedCount : null,
    usableCount: list.status === 'ready' ? list.meta.usableCount : null,
    lastReconciledAt: list.meta.lastReconciledAt,
    stale: list.stale,
    refreshing: list.refreshing,
    error: list.error,
    serverAccounts: list.serverAccounts,
    serverStatus: list.serverStatus,
    serverError: list.serverError,
    hostStatus: list.hostStatus,
    mutating: mutations.mutating,
    mutationError: mutations.mutationError,
    mutationNotice: mutations.mutationNotice,
    hostConflict: mutations.hostConflict,
    refresh,
    reconcile: mutations.reconcile,
    enroll: mutations.enroll,
    importAccount: mutations.importAccount,
    associateAlias: mutations.associateAlias,
    remove: mutations.remove,
    startLogin: mutations.startLogin,
    completeLogin: mutations.completeLogin,
    cancelLogin: mutations.cancelLogin,
    syncHostAccount: mutations.syncHostAccount,
    activateAccount: mutations.activateAccount,
    renameServerAccount: mutations.renameServerAccount,
    deleteServerAccount: mutations.deleteServerAccount,
    clearMutationFeedback: mutations.clearMutationFeedback,
  };
}
