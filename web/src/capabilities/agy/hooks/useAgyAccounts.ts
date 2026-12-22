import { useCallback, useEffect, useRef, useState } from 'react';
import type {
  AgyAccountSummary,
  AgyAccountsRequest,
  AgyAccountsResponse,
} from '@/generated/protocol/agy/accounts/v1';
import type { Agent } from '@/types';
import { agyApi } from '../AgyPlugin';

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
  | 'associate_alias';

export interface AgyAccountsInventoryMeta {
  discoveredCount: number | null;
  verifiedCount: number | null;
  usableCount: number | null;
  lastReconciledAt: string | null;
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
}

function useAgyMutationRunner(deps: Pick<MutationDeps, 'agentStatus' | 'scopeGenRef' | 'activeAgentIdRef'>) {
  const { agentStatus, scopeGenRef, activeAgentIdRef } = deps;
  const [mutating, setMutating] = useState<AgyAccountsMutationKind | null>(null);
  const [mutationError, setMutationError] = useState<string | null>(null);
  const [mutationNotice, setMutationNotice] = useState<string | null>(null);

  const resetMutations = useCallback(() => {
    setMutating(null);
    setMutationError(null);
    setMutationNotice(null);
  }, []);

  const clearMutationFeedback = useCallback(() => {
    setMutationError(null);
    setMutationNotice(null);
  }, []);

  const runMutation = useCallback(
    async (
      kind: AgyAccountsMutationKind,
      req: AgyAccountsRequest,
      onReady: (reply: AgyAccountsResponse) => Promise<void> | void,
    ): Promise<boolean> => {
      const targetAgentId = activeAgentIdRef.current;
      if (!targetAgentId) {
        return false;
      }
      if (agentStatus === 'offline') {
        setMutationError(`Agent is offline. Cannot ${kind} account.`);
        return false;
      }
      const reqGen = kind === 'reconcile' ? ++scopeGenRef.current : scopeGenRef.current;
      setMutating(kind);
      setMutationError(null);
      setMutationNotice(null);

      try {
        const reply = await agyApi.accounts({ agent_id: targetAgentId, ...req });
        if (scopeGenRef.current !== reqGen || activeAgentIdRef.current !== targetAgentId) {
          return false;
        }
        setMutating(null);
        if (reply.state === 'ready') {
          await onReady(reply);
          return true;
        }
        setMutationError(mapNonReadyResponse(reply).message);
        return false;
      } catch (err: unknown) {
        if (scopeGenRef.current !== reqGen || activeAgentIdRef.current !== targetAgentId) {
          return false;
        }
        setMutating(null);
        setMutationError(classifyTransportError(err).message);
        return false;
      }
    },
    [activeAgentIdRef, agentStatus, scopeGenRef],
  );

  return {
    mutating,
    mutationError,
    mutationNotice,
    setMutationError,
    setMutationNotice,
    resetMutations,
    clearMutationFeedback,
    runMutation,
  };
}

function useAgyAccountMutations(deps: MutationDeps) {
  const { applyReadyResponse, fetchList } = deps;
  const {
    mutating,
    mutationError,
    mutationNotice,
    setMutationError,
    setMutationNotice,
    resetMutations,
    clearMutationFeedback,
    runMutation,
  } = useAgyMutationRunner(deps);

  const reconcile = useCallback(async (): Promise<void> => {
    await runMutation('reconcile', { action: 'reconcile' }, (reply) => {
      applyReadyResponse(reply);
      setMutationNotice('Reconciled authorized AGY roots on this Agent.');
    });
  }, [applyReadyResponse, runMutation, setMutationNotice]);

  const enroll = useCallback(
    async (rawAlias: string): Promise<boolean> => {
      const err = validateAgyAccountAlias(rawAlias);
      if (err) {
        setMutationError(err);
        return false;
      }
      const alias = rawAlias.trim();
      return runMutation('enroll', { action: 'enroll', alias }, async () => {
        setMutationNotice(
          `Enrolled alias "${alias}". Complete native sign-in inside a Session terminal with agy login.`,
        );
        await fetchList();
      });
    },
    [fetchList, runMutation, setMutationError, setMutationNotice],
  );

  const importAccount = useCallback(
    async (accountId: string, rawAlias: string, explicitConsent: boolean): Promise<boolean> => {
      const err = !explicitConsent
        ? 'agy_import_consent_required: explicit opt-in consent is required before importing native credentials.'
        : validateAgyAccountAlias(rawAlias);
      if (err) {
        setMutationError(err);
        return false;
      }
      const alias = rawAlias.trim();
      return runMutation(
        'import',
        { action: 'import', account_id: accountId, alias, explicit_import_consent: true },
        async () => {
          setMutationNotice(
            `Imported discovered account into Agent-local managed store as "${alias}". Default native files were not modified.`,
          );
          await fetchList();
        },
      );
    },
    [fetchList, runMutation, setMutationError, setMutationNotice],
  );

  const associateAlias = useCallback(
    async (accountId: string, rawAlias: string): Promise<boolean> => {
      const err = validateAgyAccountAlias(rawAlias);
      if (err) {
        setMutationError(err);
        return false;
      }
      const alias = rawAlias.trim();
      return runMutation(
        'associate_alias',
        { action: 'associate_alias', account_id: accountId, alias },
        async () => {
          setMutationNotice(`Associated alias "${alias}" with account ${accountId}.`);
          await fetchList();
        },
      );
    },
    [fetchList, runMutation, setMutationError, setMutationNotice],
  );

  const remove = useCallback(
    async (alias: string, accountId?: string): Promise<boolean> => {
      const req: AgyAccountsRequest = accountId
        ? { action: 'remove', alias, account_id: accountId }
        : { action: 'remove', alias };
      return runMutation('remove', req, async () => {
        setMutationNotice(`Removed managed account "${alias}".`);
        await fetchList();
      });
    },
    [fetchList, runMutation, setMutationNotice],
  );

  return {
    mutating,
    mutationError,
    mutationNotice,
    reconcile,
    enroll,
    importAccount,
    associateAlias,
    remove,
    resetMutations,
    clearMutationFeedback,
  };
}

const EMPTY_META: AgyAccountsInventoryMeta = {
  discoveredCount: null,
  verifiedCount: null,
  usableCount: null,
  lastReconciledAt: null,
};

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

  const applyReadyResponse = useCallback((reply: AgyAccountsResponse) => {
    const items = reply.accounts ?? [];
    hasAuthoritativeRef.current = true;
    setAccounts(items);
    setMeta(deriveInventoryMeta(reply, items));
    setStatus('ready');
    setStale(false);
    setError(null);
    setRefreshing(false);
  }, []);

  const applyListFailure = useCallback(
    (nextStatus: 'offline' | 'unsupported' | 'unavailable' | 'denied' | 'error', message: string) => {
      setStatus(nextStatus);
      setError(message);
      setRefreshing(false);
      if (hasAuthoritativeRef.current) {
        setStale(true);
      } else {
        setAccounts([]);
        setMeta(EMPTY_META);
        setStale(false);
      }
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
  }, []);

  const fetchList = useCallback(
    async (opts?: { clearBeforeFetch?: boolean }): Promise<void> => {
      const targetAgentId = activeAgentIdRef.current;
      const reqGen = ++scopeGenRef.current;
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
    applyReadyResponse,
    applyListFailure,
    resetScope,
    fetchList,
  };
}

/**
 * Agent-scoped AGY account inventory and lifecycle state (#5393, #5624).
 *
 * Strictly fenced by owning `agentId`, request generation, and connection
 * transitions so stale replies or another Agent's inventory can never
 * contaminate the current scope, and non-authoritative states never present
 * as confirmed zero accounts.
 */
export function useAgyAccounts(
  agentId: string | undefined,
  agentStatus: Agent['status'] | undefined,
): AgyAccountsState {
  const scopeGenRef = useRef(0);
  const activeAgentIdRef = useRef<string | undefined>(agentId);
  const prevAgentIdRef = useRef<string | undefined>(agentId);

  const list = useAgyAccountsList(agentStatus, scopeGenRef, activeAgentIdRef);
  const { setStatus, applyReadyResponse, applyListFailure, resetScope, fetchList } = list;

  const mutations = useAgyAccountMutations({
    agentStatus,
    scopeGenRef,
    activeAgentIdRef,
    applyReadyResponse,
    fetchList,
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
      return;
    }
    void fetchList({ clearBeforeFetch: agentChanged });
  }, [agentId, agentStatus, fetchList, applyListFailure, resetScope, resetMutations, setStatus]);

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
        }
      }),
    [agentStatus, applyListFailure, fetchList],
  );

  const refresh = useCallback(async (): Promise<void> => {
    await fetchList();
  }, [fetchList]);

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
    mutating: mutations.mutating,
    mutationError: mutations.mutationError,
    mutationNotice: mutations.mutationNotice,
    refresh,
    reconcile: mutations.reconcile,
    enroll: mutations.enroll,
    importAccount: mutations.importAccount,
    associateAlias: mutations.associateAlias,
    remove: mutations.remove,
    clearMutationFeedback: mutations.clearMutationFeedback,
  };
}
