import { useEffect, useRef, useState } from 'react';
import { ProtocolDirectory, type ProtocolManifest } from '@/platform/protocol';
import type { ConnectionState, PluginSurface } from '@/platform/socket/types';
import {
  WIRE as ACCOUNTS_WIRE,
  type AgyAccountSummary,
  type AgyAccountsRequest,
  type AgyAccountsResponse,
} from '@/generated/protocol/agy/accounts/v1';
import { WIRE as ARTIFACTS_WIRE, type AgyArtifactsResponse } from '@/generated/protocol/agy/artifacts/v1';
import {
  WIRE as CONVERSATIONS_WIRE,
  type AgyConversationsResponse,
} from '@/generated/protocol/agy/conversations/v1';
import { WIRE as MESSAGES_WIRE, type AgyMessagesResponse } from '@/generated/protocol/agy/messages/v1';
import { WIRE as STATUS_WIRE, type AgyStatusResponse } from '@/generated/protocol/agy/status/v1';
import {
  WIRE as TRANSCRIPTS_WIRE,
  type AgyTranscriptsResponse,
} from '@/generated/protocol/agy/transcripts/v1';
import {
  WIRE as TRANSCRIPT_RECORDS_WIRE,
  type AgyTranscriptRecordsResponse,
} from '@/generated/protocol/agy/transcript-records/v1';
import { AGY_ACCOUNT_ALIAS_PATTERN } from '@/capabilities/agy';

export type FixtureAgyScenario =
  | 'ready'
  | 'zero'
  | 'loading'
  | 'offline'
  | 'unsupported'
  | 'denied'
  | 'error'
  | 'conv-error'
  | 'stale-race'
  | 'many';

const AGY_PROTOCOLS: ProtocolManifest['protocols'] = {
  'agy.status': { versions: [1], wire: ['agy.status'] },
  'agy.accounts': { versions: [1], wire: ['agy.accounts'] },
  'agy.conversations': { versions: [1], wire: ['agy.conversations'] },
  'agy.messages': { versions: [1], wire: ['agy.messages'] },
  'agy.transcripts': { versions: [1], wire: ['agy.transcripts'] },
  'agy.transcript-records': { versions: [1], wire: ['agy.transcript-records'] },
  'agy.transcript-record': { versions: [1], wire: ['agy.transcript-record'] },
  'agy.artifacts': { versions: [1], wire: ['agy.artifacts'] },
  'agy.artifact-read': { versions: [1], wire: ['agy.artifact-read'] },
};

const AGY_PROTOCOLS_WITHOUT_ACCOUNTS: ProtocolManifest['protocols'] = {
  'agy.status': { versions: [1], wire: ['agy.status'] },
  'agy.conversations': { versions: [1], wire: ['agy.conversations'] },
  'agy.messages': { versions: [1], wire: ['agy.messages'] },
  'agy.transcripts': { versions: [1], wire: ['agy.transcripts'] },
  'agy.transcript-records': { versions: [1], wire: ['agy.transcript-records'] },
  'agy.transcript-record': { versions: [1], wire: ['agy.transcript-record'] },
  'agy.artifacts': { versions: [1], wire: ['agy.artifacts'] },
  'agy.artifact-read': { versions: [1], wire: ['agy.artifact-read'] },
};

export function fixtureAgyScenario(search: string): FixtureAgyScenario {
  const value = new URLSearchParams(search).get('agy');
  switch (value) {
    case 'zero':
    case 'loading':
    case 'offline':
    case 'unsupported':
    case 'denied':
    case 'error':
    case 'conv-error':
    case 'stale-race':
    case 'many':
      return value;
    default:
      return 'ready';
  }
}

export function useFixtureAgySessionControl(enabled: boolean, initialId: string): string {
  const [sessionId, setSessionId] = useState(initialId);
  const ref = useRef(initialId);

  useEffect(() => {
    if (!enabled || typeof window === 'undefined') {
      return;
    }
    const control = window as Window & {
      fixtureAgySelectSession?: (id: string) => void;
      fixtureAgySelectedSession?: () => string;
    };
    control.fixtureAgySelectSession = (id) => {
      ref.current = id;
      setSessionId(id);
    };
    control.fixtureAgySelectedSession = () => ref.current;
    return () => {
      delete control.fixtureAgySelectSession;
      delete control.fixtureAgySelectedSession;
    };
  }, [enabled]);

  return sessionId;
}

function initialAccountsFor(scenario: FixtureAgyScenario): Record<string, AgyAccountSummary[]> {
  if (scenario === 'zero') {
    return { 'devbox-01': [], macbook: [] };
  }
  const macbookAccount: AgyAccountSummary = {
    alias: 'mac-local',
    auth_kind: 'native_o_auth_file',
    state: 'logged_out',
    display_identity: null,
    observed_cli_version: '1.5.28',
    credential_generation: 1,
    in_use: false,
    updated_at: '2026-12-15T19:00:00Z',
  };
  if (scenario === 'many') {
    const many: AgyAccountSummary[] = Array.from({ length: 12 }, (_, idx) => ({
      alias: `account-${String(idx + 1).padStart(2, '0')}`,
      auth_kind: 'native_o_auth_file',
      state: idx === 0 ? 'authenticated' : idx % 3 === 0 ? 'logged_out' : 'pending_login',
      display_identity: idx === 0 ? 'alex@example.com' : null,
      observed_cli_version: '1.5.28',
      credential_generation: idx === 0 ? 3 : 1,
      in_use: idx === 0,
      updated_at: '2026-12-16T08:00:00Z',
    }));
    return { 'devbox-01': many, macbook: [macbookAccount] };
  }
  return {
    'devbox-01': [
      {
        alias: 'work',
        auth_kind: 'native_o_auth_file',
        state: 'authenticated',
        display_identity: 'alex@example.com',
        observed_cli_version: '1.5.28',
        credential_generation: 2,
        in_use: true,
        updated_at: '2026-12-16T08:00:00Z',
      },
      {
        alias: 'personal',
        auth_kind: 'native_o_auth_file',
        state: 'pending_login',
        display_identity: null,
        observed_cli_version: null,
        credential_generation: 0,
        in_use: false,
        updated_at: '2026-12-16T07:30:00Z',
      },
    ],
    macbook: [macbookAccount],
  };
}

function mutateFixtureAccounts(
  store: Record<string, AgyAccountSummary[]>,
  agentId: string,
  req: AgyAccountsRequest,
): AgyAccountsResponse {
  const list = store[agentId] ?? [];
  if (req.action === 'list') {
    return { state: 'ready', accounts: [...list], account: null, error: null };
  }
  if (req.action === 'reconcile') {
    const reconciled = list.map((item) => ({
      ...item,
      credential_generation: item.credential_generation + 1,
      updated_at: '2026-12-16T09:00:00Z',
    }));
    store[agentId] = reconciled;
    return { state: 'ready', accounts: [...reconciled], account: null, error: null };
  }
  if (req.action === 'enroll') {
    const alias = req.alias?.trim() ?? '';
    if (!AGY_ACCOUNT_ALIAS_PATTERN.test(alias)) {
      return {
        state: 'error',
        accounts: [],
        account: null,
        error: 'invalid_agy_account_alias: alias must match ^[a-z0-9][a-z0-9_-]{0,63}$',
      };
    }
    if (list.some((item) => item.alias === alias)) {
      return { state: 'error', accounts: [], account: null, error: 'agy_account_already_exists' };
    }
    const created: AgyAccountSummary = {
      alias,
      auth_kind: 'native_o_auth_file',
      state: 'pending_login',
      display_identity: null,
      observed_cli_version: null,
      credential_generation: 0,
      in_use: false,
      updated_at: '2026-12-16T09:05:00Z',
    };
    store[agentId] = [...list, created];
    return { state: 'ready', accounts: [], account: created, error: null };
  }
  const alias = req.alias?.trim() ?? '';
  const target = list.find((item) => item.alias === alias);
  if (!target) {
    return { state: 'not_found', accounts: [], account: null, error: 'unknown_agy_account' };
  }
  if (target.in_use) {
    return {
      state: 'denied',
      accounts: [],
      account: null,
      error: 'agy_account_in_use: cannot remove an account currently selected by an active Session',
    };
  }
  store[agentId] = list.filter((item) => item.alias !== alias);
  return { state: 'ready', accounts: [], account: null, error: null };
}

function handleFixtureAgyRead(scenario: FixtureAgyScenario, type: string): unknown {
  if (type === STATUS_WIRE) {
    if (scenario === 'conv-error') {
      throw new Error('agy.status failed: simulated conversation probe error');
    }
    const statusResp: AgyStatusResponse = {
      state: 'ready',
      runtime: {
        installed: 'available',
        available: 'available',
        relevant: scenario !== 'zero',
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
        },
      },
      binding: { state: 'unbound', reason: 'no active agy process' },
    };
    return statusResp;
  }
  if (type === CONVERSATIONS_WIRE) {
    if (scenario === 'conv-error') {
      throw new Error('agy.conversations failed: simulated conversation list error');
    }
    const convsResp: AgyConversationsResponse = {
      state: 'ready',
      completeness: 'complete',
      items:
        scenario === 'zero'
          ? []
          : [
              {
                conversation_id: '11111111-2222-4333-8444-555555555555',
                id_complete: true,
                title: 'AGY Workspace verification',
                native_status: 'idle',
                source: 'cli_list',
              },
            ],
    };
    return convsResp;
  }
  if (type === MESSAGES_WIRE) {
    const msgResp: AgyMessagesResponse = {
      state: 'ready',
      completeness: 'unknown',
      has_more: false,
      partial_tail: false,
      reload_required: false,
      items: [
        {
          item_id: 'gen1:0',
          record_ref: 'ref-0',
          step_index: 0,
          source: 'USER_EXPLICIT',
          record_type: 'USER_INPUT',
          status: 'DONE',
          created_at: '2026-12-16T08:00:00Z',
          content: 'Check AGY accounts status',
          thinking: null,
          model: null,
          tool_call_count: 0,
          truncated_fields: [],
          oversized: false,
          parse_diagnostic: null,
          unknown_fields: [],
        },
      ],
    };
    return msgResp;
  }
  if (type === TRANSCRIPTS_WIRE) {
    const trResp: AgyTranscriptsResponse = { state: 'ready', items: [] };
    return trResp;
  }
  if (type === TRANSCRIPT_RECORDS_WIRE) {
    const rawResp: AgyTranscriptRecordsResponse = {
      state: 'ready',
      has_more: false,
      reload_required: false,
      partial_tail: false,
      records: [],
    };
    return rawResp;
  }
  if (type === ARTIFACTS_WIRE) {
    const artResp: AgyArtifactsResponse = { state: 'ready', truncated: false, items: [] };
    return artResp;
  }
  throw new Error(`Unexpected fixture AGY wire: ${type}`);
}

/**
 * Deterministic AGY transport stub for `/#/fixture/workspace?capability=agy`
 * and `/#/fixture/app?agy=...` (#5393).
 */
export function fixtureAgySurface(search: string): PluginSurface {
  const scenario = fixtureAgyScenario(search);
  const store = initialAccountsFor(scenario);
  const protocols = new ProtocolDirectory();
  const manifestForDevbox: ProtocolManifest = {
    provider: 'fixture',
    protocols: scenario === 'unsupported' ? AGY_PROTOCOLS_WITHOUT_ACCOUNTS : AGY_PROTOCOLS,
  };
  const manifestFull: ProtocolManifest = { provider: 'fixture', protocols: AGY_PROTOCOLS };
  protocols.publish(
    new Map<string, ProtocolManifest | null>([
      ['devbox-01', manifestForDevbox],
      ['macbook', manifestFull],
      ['sg-prod', manifestFull],
    ]),
  );

  const slowResolvers: Array<() => void> = [];
  let slowReleased = false;
  if (scenario === 'stale-race' && typeof window !== 'undefined') {
    const win = window as Window & { fixtureAgyReleaseSlowList?: () => void };
    win.fixtureAgyReleaseSlowList = () => {
      slowReleased = true;
      while (slowResolvers.length > 0) {
        slowResolvers.shift()?.();
      }
    };
  }

  const connectionState: ConnectionState = scenario === 'offline' ? 'disconnected' : 'connected';

  const handleAccounts = async (
    agentId: string,
    req: AgyAccountsRequest,
  ): Promise<AgyAccountsResponse> => {
    if (scenario === 'offline') {
      throw new Error('Agent is offline');
    }
    if (scenario === 'loading' && req.action === 'list') {
      return new Promise<AgyAccountsResponse>(() => undefined);
    }
    if (scenario === 'denied' && req.action === 'list') {
      return {
        state: 'denied',
        accounts: [],
        account: null,
        error: 'permission_denied: AGY account inventory access denied',
      };
    }
    if (scenario === 'error' && req.action === 'list') {
      return {
        state: 'error',
        accounts: [],
        account: null,
        error: 'agy_account_storage_error: failed to read metadata store',
      };
    }
    if (scenario === 'stale-race' && req.action === 'list' && agentId === 'devbox-01' && !slowReleased) {
      await new Promise<void>((resolve) => {
        slowResolvers.push(resolve);
      });
    }
    return mutateFixtureAccounts(store, agentId, req);
  };

  return {
    connectionState,
    protocols,
    send: () => undefined,
    subscribe: () => () => undefined,
    onBinary: () => () => undefined,
    waitForConnection: async () => undefined,
    onConnectionStateChange: () => () => undefined,
    request: async <T,>(type: string, payload: Record<string, unknown>): Promise<T> => {
      if (type === ACCOUNTS_WIRE) {
        return (await handleAccounts(
          String(payload.agent_id ?? ''),
          payload as unknown as AgyAccountsRequest,
        )) as unknown as T;
      }
      return handleFixtureAgyRead(scenario, type) as T;
    },
  };
}
