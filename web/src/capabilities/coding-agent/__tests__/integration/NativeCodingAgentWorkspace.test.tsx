import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { codingAgentApi } from '@/capabilities/coding-agent/CodingAgentPlugin';
import { NativeCodingAgentWorkspace } from '@/capabilities/coding-agent/components/NativeCodingAgentWorkspace';
import { clearNativeWorkspaceCache } from '@/capabilities/coding-agent/state/nativeWorkspaceStore';
import { ProtocolDirectory } from '@/platform/protocol';
import type { ConnectionState, PluginSurface } from '@/platform/socket/types';
import type { WorkspaceContext, WorkspaceDepthControl, WorkspacePush } from '@/app/workspace/workspaceContext';
import type {
  CodingAgentEvent,
  PermissionRequest,
} from '@/generated/protocol/coding-agent/agent-coding-agent-changes/v1';
import type {
  ConversationSnapshotV3,
  MessageRecordV3,
  OperationCapability,
  PayloadBounds,
} from '@/generated/protocol/coding-agent/agent-coding-agent-messages/v3';
import type { RuntimeStatusEntryV2 } from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';
import * as cancelV2 from '@/generated/protocol/coding-agent/agent-coding-agent-cancel/v2';
import * as changesV1 from '@/generated/protocol/coding-agent/agent-coding-agent-changes/v1';
import * as conversationsV3 from '@/generated/protocol/coding-agent/agent-coding-agent-conversations/v3';
import * as enterV2 from '@/generated/protocol/coding-agent/agent-coding-agent-enter/v2';
import * as eventsSubscribeV1 from '@/generated/protocol/coding-agent/agent-coding-agent-events-subscribe/v1';
import * as exitV2 from '@/generated/protocol/coding-agent/agent-coding-agent-exit/v2';
import * as messagesV3 from '@/generated/protocol/coding-agent/agent-coding-agent-messages/v3';
import * as permissionRespondV1 from '@/generated/protocol/coding-agent/agent-coding-agent-permission-respond/v1';
import * as permissionsV1 from '@/generated/protocol/coding-agent/agent-coding-agent-permissions/v1';
import * as providersV3 from '@/generated/protocol/coding-agent/agent-coding-agent-providers/v3';
import * as receiptV1 from '@/generated/protocol/coding-agent/agent-coding-agent-receipt/v1';
import * as statusV2 from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';
import * as submitV2 from '@/generated/protocol/coding-agent/agent-coding-agent-submit/v2';

const BOUNDS: PayloadBounds = {
  retained_bytes: 16,
  truncated: false,
  redacted: false,
  availability: 'full',
};

const CONV_REF = {
  scope: { agent_id: 'agent-1', provider_id: 'claude-code', storage_scope_id: 'scope-1' },
  provider_conversation_id: 'claude-7f2',
};

const UNIFIED_MANIFEST = {
  [providersV3.PROTOCOL]: { versions: [1, 2, 3] },
  [statusV2.PROTOCOL]: { versions: [1, 2] },
  [conversationsV3.PROTOCOL]: { versions: [1, 2, 3] },
  [messagesV3.PROTOCOL]: { versions: [1, 2, 3] },
  [changesV1.PROTOCOL]: { versions: [1] },
  [permissionsV1.PROTOCOL]: { versions: [1] },
  [receiptV1.PROTOCOL]: { versions: [1] },
  [enterV2.PROTOCOL]: { versions: [1, 2] },
  [submitV2.PROTOCOL]: { versions: [1, 2] },
  [cancelV2.PROTOCOL]: { versions: [1, 2] },
  [exitV2.PROTOCOL]: { versions: [1, 2] },
  [permissionRespondV1.PROTOCOL]: { versions: [1] },
  [eventsSubscribeV1.PROTOCOL]: { versions: [1] },
};

function makeCaps(overrides: Partial<Record<OperationCapability['operation'], OperationCapability['availability']>> = {}): OperationCapability[] {
  const ops: OperationCapability['operation'][] = [
    'messages',
    'conversations',
    'submit_text',
    'submit_image',
    'submit_file',
    'cancel',
    'exit',
    'permission_respond',
    'enter_new',
    'enter_resume',
  ];
  return ops.map((operation) => {
    const availability =
      overrides[operation] ??
      (operation === 'submit_image' || operation === 'submit_file' ? 'blocked' : 'available');
    return {
      operation,
      availability,
      runtime_readiness: availability === 'available' ? 'ready' : 'observe_only',
      authorization: availability === 'available' ? 'authorized' : 'control_not_held',
      provider_affordance: availability === 'available' ? 'observed_supported' : 'observed_unsupported',
      reason_code:
        availability === 'available'
          ? 'ready'
          : operation === 'submit_image' || operation === 'submit_file'
            ? 'provider_affordance_unsupported'
            : 'manual_observe_only',
      generation: 1,
      observed_at_ms: 1000,
    };
  });
}

function makeFakeBackend() {
  const protocols = new ProtocolDirectory();
  protocols.publish(
    new Map([
      [
        'agent-1',
        {
          provider: 'agent-1',
          protocols: UNIFIED_MANIFEST,
        },
      ],
    ]),
  );

  let connectionState: ConnectionState = 'connected';
  const listeners = new Set<(state: ConnectionState) => void>();
  let seq = 2;
  let epoch = 'ep-1';
  let requireReset = false;
  let failNextSubmit = false;
  let failNextPermissionMode: 'none' | 'indeterminate' | 'throw' = 'none';
  let lastPermissionReqId: string | null = null;
  let hasOlder = false;
  const historicRef = {
    scope: CONV_REF.scope,
    provider_conversation_id: 'claude-old-1',
  };
  let statusEntry: RuntimeStatusEntryV2 = {
    provider_id: 'claude-code',
    runtime_ref: {
      session_ref: { agent_id: 'agent-1', session: 'claude-refactor', session_instance_id: 'inst-1' },
      session_instance_id: 'inst-1',
      runtime_instance_id: 'rt-1',
      runtime_generation: 1,
      provider_id: 'claude-code',
    },
    binding: {
      state: 'verified',
      conversation_ref: CONV_REF,
      confidence: 'authoritative',
      source: 'managed_handshake',
    },
    state: 'idle',
    control_mode: 'native_managed',
    freshness: 'current',
    observed_at_ms: 1000,
    revision: 1,
    capabilities: makeCaps(),
  };

  let records: MessageRecordV3[] = [
    {
      message_id: 'u-1',
      id_provenance: 'native_stable_uid',
      revision: 1,
      source_order: 1,
      role: 'user',
      actor: 'human',
      blocks: [{ kind: 'text', block_id: 'b-u1', format: 'markdown', text: 'Inspect adapter', bounds: BOUNDS }],
      retracted: false,
    },
    {
      message_id: 'a-1',
      id_provenance: 'native_stable_uid',
      revision: 1,
      source_order: 2,
      role: 'assistant',
      actor: 'agent',
      blocks: [
        { kind: 'text', block_id: 'b-a1', format: 'markdown', text: 'Initial answer', bounds: BOUNDS },
        {
          kind: 'reasoning_summary',
          block_id: 'r-hidden',
          summary_text: 'SECRET_HIDDEN_REASONING',
          provider_authorized_visible: false,
          bounds: BOUNDS,
        },
      ],
      retracted: false,
    },
  ];
  let permissions: PermissionRequest[] = [];
  let events: CodingAgentEvent[] = [];
  const callCounts = {
    enter: 0,
    exit: 0,
    submit: 0,
    cancel: 0,
    permissionRespond: 0,
    receipt: 0,
    older: 0,
  };
  let lastEnterTransport: string | undefined;

  const snapshot = (): ConversationSnapshotV3 => ({
    conversation: {
      conversation_ref: CONV_REF,
      title: 'Refactor adapter',
      coverage: {
        source_completeness: 'complete',
        limits: {
          max_items: 100,
          max_bytes: 65536,
          filtered_count: 0,
          truncated_blocks: 0,
          unreadable_records: 0,
          omitted_hidden_reasoning: true,
        },
      },
      source_generation: 'sg-1',
    },
    epoch,
    source_generation: 'sg-1',
    watermark_seq: seq,
    revision: 1,
    coverage: {
      source_completeness: 'complete',
      limits: {
        max_items: 100,
        max_bytes: 65536,
        filtered_count: 0,
        truncated_blocks: 0,
        unreadable_records: 0,
        omitted_hidden_reasoning: true,
      },
    },
    records,
    retained_boundary: { has_older: hasOlder, has_newer: false, retention_capped: false },
    older_cursor: hasOlder ? 'older-cursor-1' : null,
    reset_reason: requireReset ? 'cursor_expired' : null,
  });

  const makePermissionReceipt = (requestId: string, executionOutcome: string, extra: Record<string, unknown> = {}) => ({
    request_id: requestId,
    idempotency_key: 'perm-idem-1',
    payload_fingerprint: 'fp',
    operation: 'permission_respond',
    session_ref: { agent_id: 'agent-1', session: 'claude-refactor', session_instance_id: 'inst-1' },
    session_instance_id: 'inst-1',
    transport_ack: 'admitted',
    native_submit: executionOutcome === 'unknown' ? 'unknown' : 'accepted',
    execution_outcome: executionOutcome,
    replayed: false,
    reconciled: false,
    recorded_at_ms: 1000,
    ...extra,
  });

  const handlePermissionRespond = (payload: Record<string, unknown> | undefined) => {
    callCounts.permissionRespond += 1;
    const env = payload?.envelope as { request_id?: string } | undefined;
    lastPermissionReqId = env?.request_id ?? 'perm-req-1';
    if (failNextPermissionMode === 'throw') {
      failNextPermissionMode = 'none';
      throw new Error('WebSocket disconnected during permission response');
    }
    if (failNextPermissionMode === 'indeterminate') {
      failNextPermissionMode = 'none';
      permissions = permissions.map((perm) => ({ ...perm, revision: perm.revision + 1, outcome: 'unknown' }));
      return {
        contract_version: 1,
        already_resolved: false,
        permission: permissions[0],
        receipt: makePermissionReceipt(lastPermissionReqId, 'unknown'),
        error: {
          code: 'indeterminate',
          message: 'Permission decision outcome is unknown; reconcile before retrying.',
          retryable: false,
          receipt_id: lastPermissionReqId,
        },
      };
    }
    permissions = permissions.map((perm) => ({ ...perm, revision: perm.revision + 1, outcome: 'resolved', resolved_choice_id: 'allow_once' }));
    return {
      contract_version: 1,
      already_resolved: false,
      permission: permissions[0],
      receipt: makePermissionReceipt(lastPermissionReqId, 'succeeded'),
    };
  };

  const handleReceiptLookup = (payload: Record<string, unknown> | undefined) => {
    callCounts.receipt += 1;
    const reqId = String(payload?.operation_request_id ?? 'req-1');
    if (lastPermissionReqId && reqId === lastPermissionReqId) {
      permissions = permissions.map((perm) => ({ ...perm, revision: perm.revision + 1, outcome: 'resolved', resolved_choice_id: 'allow_once' }));
      return { contract_version: 1, found: true, receipt: makePermissionReceipt(reqId, 'succeeded', { reconciled: true }) };
    }
    return {
      contract_version: 1,
      found: true,
      receipt: {
        request_id: 'req-1',
        idempotency_key: 'idem-1',
        payload_fingerprint: 'fp',
        operation: 'submit_text',
        session_ref: { agent_id: 'agent-1', session: 'claude-refactor', session_instance_id: 'inst-1' },
        session_instance_id: 'inst-1',
        transport_ack: 'admitted',
        native_submit: 'accepted',
        execution_outcome: 'pending',
        replayed: false,
        reconciled: true,
        recorded_at_ms: 1000,
      },
    };
  };

  const surface: PluginSurface = {
    get connectionState() {
      return connectionState;
    },
    protocols,
    request: async <T,>(wire: string, payload?: Record<string, unknown>) => {
      if (wire === providersV3.WIRE) {
        return {
          contract_version: 3,
          providers: [
            { provider_id: 'claude-code', display_name: 'Claude Code' },
            { provider_id: 'codex', display_name: 'Codex' },
            { provider_id: 'agy', display_name: 'Antigravity CLI' },
          ],
        } as T;
      }
      if (wire === statusV2.WIRE) {
        return {
          contract_version: 2,
          session_ref: { agent_id: 'agent-1', session: 'claude-refactor', session_instance_id: 'inst-1' },
          entries: [statusEntry],
          observed_at_ms: 1000,
        } as T;
      }
      if (wire === messagesV3.WIRE) {
        const snap = snapshot();
        const requestedRef = payload?.conversation_ref as typeof CONV_REF | undefined;
        requireReset = false;
        return {
          contract_version: 3,
          snapshot: requestedRef
            ? {
                ...snap,
                conversation: {
                  ...snap.conversation,
                  conversation_ref: requestedRef,
                },
              }
            : snap,
        } as T;
      }
      if (wire === permissionsV1.WIRE) {
        return { contract_version: 1, items: permissions, revision: 1, observed_at_ms: 1000 } as T;
      }
      if (wire === conversationsV3.WIRE) {
        return {
          contract_version: 3,
          items: [
            snapshot().conversation,
            {
              conversation_ref: historicRef,
              title: 'Older refactor thread',
              coverage: snapshot().coverage,
              source_generation: 'sg-1',
            },
          ],
          coverage: snapshot().coverage,
          source_generation: 'sg-1',
        } as T;
      }
      if (wire === eventsSubscribeV1.WIRE) {
        return {
          contract_version: 1,
          subscription_id: 'sub-1',
          epoch,
          watermark_seq: seq,
          reset_required: false,
          buffered_events: [],
          max_buffer_events: 100,
        } as T;
      }
      if (wire === changesV1.WIRE) {
        if (requireReset) {
          return {
            contract_version: 1,
            epoch: 'ep-2',
            watermark_seq: seq,
            events: [],
            has_more: false,
            reset_reason: 'cursor_expired',
            requires_fresh_snapshot: true,
          } as T;
        }
        return {
          contract_version: 1,
          epoch,
          watermark_seq: seq,
          events,
          has_more: false,
          requires_fresh_snapshot: false,
        } as T;
      }
      if (wire === cancelV2.WIRE) {
        callCounts.cancel += 1;
        return {
          contract_version: 2,
          receipt: {
            request_id: 'cancel-1',
            idempotency_key: 'cancel-idem-1',
            payload_fingerprint: 'fp',
            operation: 'cancel',
            session_ref: { agent_id: 'agent-1', session: 'claude-refactor', session_instance_id: 'inst-1' },
            session_instance_id: 'inst-1',
            transport_ack: 'admitted',
            native_submit: 'accepted',
            execution_outcome: 'succeeded',
            replayed: false,
            reconciled: false,
            recorded_at_ms: 1000,
          },
        } as T;
      }
      if (wire === enterV2.WIRE) {
        callCounts.enter += 1;
        const requested = payload?.control_transport as string | undefined;
        lastEnterTransport = requested;
        const nextTransport =
          (requested as RuntimeStatusEntryV2['control_transport'] | undefined) ??
          (statusEntry.provider_id === 'agy' ? 'managed_pty' : statusEntry.control_transport);
        statusEntry = {
          ...statusEntry,
          state: 'idle',
          control_mode: 'native_managed',
          control_transport: nextTransport,
          binding: {
            state: 'verified',
            conversation_ref: CONV_REF,
            confidence: 'authoritative',
            source: 'managed_handshake',
          },
          capabilities: makeCaps(),
        };
        return { contract_version: 2, control_transport: nextTransport } as T;
      }
      if (wire === exitV2.WIRE) {
        callCounts.exit += 1;
        statusEntry = {
          ...statusEntry,
          state: 'offline',
          control_mode: 'detached',
          binding: { state: 'unbound', reason: 'runtime_exited' },
          capabilities: makeCaps({ submit_text: 'blocked', exit: 'blocked' }),
        };
        return { contract_version: 2, session_preserved: true } as T;
      }
      if (wire === submitV2.WIRE) {
        callCounts.submit += 1;
        if (failNextSubmit) {
          failNextSubmit = false;
          throw new Error('WebSocket disconnected');
        }
        return {
          contract_version: 2,
          receipt: {
            request_id: 'req-1',
            idempotency_key: 'idem-1',
            payload_fingerprint: 'fp',
            operation: 'submit_text',
            session_ref: { agent_id: 'agent-1', session: 'claude-refactor', session_instance_id: 'inst-1' },
            session_instance_id: 'inst-1',
            transport_ack: 'admitted',
            native_submit: 'accepted',
            execution_outcome: 'pending',
            replayed: false,
            reconciled: false,
            recorded_at_ms: 1000,
          },
        } as T;
      }
      if (wire === permissionRespondV1.WIRE) {
        return handlePermissionRespond(payload) as T;
      }
      if (wire === receiptV1.WIRE) {
        return handleReceiptLookup(payload) as T;
      }
      throw new Error(`Unhandled wire: ${wire}`);
    },
    send: vi.fn(),
    subscribe: () => () => {},
    onBinary: () => () => {},
    waitForConnection: async () => {},
    onConnectionStateChange: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };

  const uninstall = codingAgentApi.install(surface);
  return {
    callCounts,
    getLastEnterTransport: () => lastEnterTransport,
    uninstall,
    setAgyManagedPty() {
      statusEntry = {
        ...statusEntry,
        provider_id: 'agy',
        control_transport: 'managed_pty',
        runtime_ref: statusEntry.runtime_ref
          ? { ...statusEntry.runtime_ref, provider_id: 'agy' }
          : undefined,
      };
    },
    setConnectionState(next: ConnectionState) {
      connectionState = next;
      for (const listener of listeners) {
        listener(next);
      }
    },
    setPermission(permission: PermissionRequest) {
      permissions = [permission];
      events = [
        {
          epoch,
          seq: ++seq,
          occurred_at_ms: 1005,
          payload: { event_kind: 'permission_requested', permission },
        },
      ];
    },
    revokeControl() {
      statusEntry = {
        ...statusEntry,
        control_mode: 'manual_observe_only',
        capabilities: makeCaps({ submit_text: 'blocked', permission_respond: 'blocked', cancel: 'blocked' }),
      };
    },
    setWorking() {
      statusEntry = { ...statusEntry, state: 'working' };
    },
    enableOlderPage() {
      hasOlder = true;
    },
    failNextSubmitWithDisconnect() {
      failNextSubmit = true;
    },
    failNextPermissionIndeterminate() {
      failNextPermissionMode = 'indeterminate';
    },
    failNextPermissionThrow() {
      failNextPermissionMode = 'throw';
    },
    triggerEpochReset() {
      epoch = 'ep-2';
      requireReset = true;
      records = [
        ...records,
        {
          message_id: 'a-2',
          id_provenance: 'native_stable_uid',
          revision: 1,
          source_order: 3,
          role: 'assistant',
          actor: 'agent',
          blocks: [{ kind: 'text', block_id: 'b-a2', format: 'markdown', text: 'Recovered snapshot', bounds: BOUNDS }],
          retracted: false,
        },
      ];
    },
  };
}

function makeCtx(experience: 'web' | 'app', onReturnToTerminal = vi.fn()): WorkspaceContext {
  return {
    session: {
      session_id: 'agent-1:claude-refactor',
      agent_id: 'agent-1',
      session_name: 'claude-refactor',
      instance_id: 'inst-1',
      status: 'active',
      window_count: 1,
      attached_clients: 1,
      last_activity: '2026-12-27T00:00:00Z',
    },
    agent: {
      agent_id: 'agent-1',
      hostname: 'hs-mac',
      ip_address: '127.0.0.1',
      port: 8080,
      status: 'online',
      session_count: 1,
      last_heartbeat: '2026-12-27T00:00:00Z',
      protocols: {
        provider: 'agent-1',
        protocols: UNIFIED_MANIFEST,
      },
    },
    agents: [],
    domain: null,
    fileOps: null,
    experience,
    onToolChange: vi.fn(),
    onReturnToTerminal,
  };
}

describe('NativeCodingAgentWorkspace integration', () => {
  afterEach(() => {
    clearNativeWorkspaceCache();
  });

  it('loads transcript read-only without auto-enter, hides hidden reasoning, and supports permission allow', async () => {
    const backend = makeFakeBackend();
    backend.setPermission({
      permission_ref: 'perm-1',
      session_ref: { agent_id: 'agent-1', session: 'claude-refactor', session_instance_id: 'inst-1' },
      session_instance_id: 'inst-1',
      runtime_generation: 1,
      conversation_ref: CONV_REF,
      provider_id: 'claude-code',
      action_kind: 'command',
      action_description: 'Run test suite',
      parameters: [{ key: 'command', value_preview: 'npm test', value_kind: 'command', truncated: false, redacted: false }],
      choices: [
        { choice_id: 'allow_once', label: 'Allow once', decision_kind: 'allow_once', is_destructive: false },
        { choice_id: 'deny', label: 'Deny', decision_kind: 'deny', is_destructive: false },
      ],
      revision: 1,
      created_at_ms: 1000,
      outcome: 'pending',
      read_only_fallback: false,
    });

    try {
      render(<NativeCodingAgentWorkspace ctx={makeCtx('web')} />);

      await waitFor(() => {
        expect(screen.getByText('Initial answer')).toBeInTheDocument();
      });
      // SC-01: never calls enter on view mount.
      expect(backend.callCounts.enter).toBe(0);
      // Hidden reasoning never leaked.
      expect(screen.queryByText(/SECRET_HIDDEN_REASONING/)).not.toBeInTheDocument();
      // Identity retained.
      expect(screen.getByTestId('coding-agent-identity-meta').textContent).toContain('claude-7f2');

      // SC-03: approve permission once.
      const allowBtn = await screen.findByTestId('native-permission-choice-allow_once');
      fireEvent.click(allowBtn);
      await waitFor(() => {
        expect(backend.callCounts.permissionRespond).toBe(1);
        expect(screen.getByTestId('native-permission-status').textContent).toContain('Resolved');
      });
    } finally {
      backend.uninstall();
    }
  });

  it('switches to observe-only with Terminal return and handles disconnect/receipt reconcile without auto-resubmit', async () => {
    const backend = makeFakeBackend();
    const onReturnToTerminal = vi.fn();

    try {
      const { unmount } = render(
        <NativeCodingAgentWorkspace ctx={makeCtx('web', onReturnToTerminal)} />,
      );

      await waitFor(() => {
        expect(screen.getByTestId('coding-agent-composer-input')).toBeInTheDocument();
      });

      // Trigger indeterminate submit -> disconnect.
      backend.failNextSubmitWithDisconnect();
      fireEvent.change(screen.getByTestId('coding-agent-composer-input'), {
        target: { value: 'Check build' },
      });
      fireEvent.click(screen.getByTestId('coding-agent-send-button'));

      await waitFor(() => {
        expect(screen.getByTestId('coding-agent-indeterminate-banner')).toBeInTheDocument();
      });
      expect(backend.callCounts.submit).toBe(1);

      // Reconnect with epoch reset -> reconciles receipt & resets snapshot, NEVER auto-resubmits.
      backend.triggerEpochReset();
      act(() => {
        backend.setConnectionState('disconnected');
      });
      act(() => {
        backend.setConnectionState('connected');
      });

      await waitFor(() => {
        expect(screen.getByText('Recovered snapshot')).toBeInTheDocument();
        expect(backend.callCounts.receipt).toBe(1);
      });
      expect(backend.callCounts.submit).toBe(1);

      // Observe-only transition + Terminal return.
      backend.revokeControl();
      unmount();
      clearNativeWorkspaceCache();

      render(<NativeCodingAgentWorkspace ctx={makeCtx('web', onReturnToTerminal)} />);
      const returnBtn = await screen.findByTestId('coding-agent-return-terminal');
      fireEvent.click(returnBtn);
      expect(onReturnToTerminal).toHaveBeenCalledTimes(1);
    } finally {
      backend.uninstall();
    }
  });

  it('registers History depth via App host WorkspaceDepthControl instead of rendering a local header', async () => {
    const backend = makeFakeBackend();
    const setPush = vi.fn<(push: WorkspacePush | null) => void>();
    const depth: WorkspaceDepthControl = { setPush };

    try {
      render(<NativeCodingAgentWorkspace ctx={makeCtx('app')} depth={depth} />);
      await waitFor(() => {
        expect(screen.getByTestId('coding-agent-history-open')).toBeInTheDocument();
      });
      fireEvent.click(screen.getByTestId('coding-agent-history-open'));
      await waitFor(() => {
        expect(setPush).toHaveBeenCalledWith(
          expect.objectContaining({ title: 'Conversations' }),
        );
      });
      // Must never render a capability-local page header.
      expect(screen.queryByTestId('app-page-header')).not.toBeInTheDocument();

      // History panel lists the conversation and allows selecting back into the reader.
      const candidate = await screen.findByText('Refactor adapter (Bound)');
      fireEvent.click(candidate);
      await waitFor(() => {
        expect(screen.getByTestId('coding-agent-identity-strip')).toBeInTheDocument();
      });
    } finally {
      backend.uninstall();
    }
  });

  it('shows unsupported recovery UI with Terminal return when Agent lacks unified protocol', () => {
    const onReturnToTerminal = vi.fn();
    const ctx = makeCtx('web', onReturnToTerminal);
    ctx.agent = { ...ctx.agent!, protocols: { provider: 'agent-1', protocols: {} } };
    render(<NativeCodingAgentWorkspace ctx={ctx} />);
    expect(screen.getByTestId('coding-agent-workspace-unsupported')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /Return to Terminal/i }));
    expect(onReturnToTerminal).toHaveBeenCalledTimes(1);
  });

  it('shows empty prompt guidance when no Session is selected', () => {
    const ctx = makeCtx('web');
    ctx.session = null;
    render(<NativeCodingAgentWorkspace ctx={ctx} />);
    expect(screen.getByText(/Select a Session/i)).toBeInTheDocument();
  });

  it('submits text prompts and allows cancelling an active turn', async () => {
    const backend = makeFakeBackend();
    try {
      render(<NativeCodingAgentWorkspace ctx={makeCtx('web')} />);
      const input = await screen.findByTestId('coding-agent-composer-input');
      fireEvent.change(input, { target: { value: 'Run verification' } });
      fireEvent.click(screen.getByTestId('coding-agent-send-button'));
      await waitFor(() => {
        expect(backend.callCounts.submit).toBe(1);
      });

      const stopBtn = await screen.findByTestId('coding-agent-stop-button');
      fireEvent.click(stopBtn);
      await waitFor(() => {
        expect(backend.callCounts.cancel).toBe(1);
      });
      expect(await screen.findByText(/Cancel requested/i)).toBeInTheDocument();
    } finally {
      backend.uninstall();
    }
  });

  it('allows inspecting a historic conversation and resuming it explicitly', async () => {
    const backend = makeFakeBackend();
    try {
      render(<NativeCodingAgentWorkspace ctx={makeCtx('web')} />);
      await waitFor(() => {
        expect(screen.getByTestId('coding-agent-history-open')).toBeInTheDocument();
      });
      fireEvent.click(screen.getByTestId('coding-agent-history-open'));
      const historic = await screen.findByText('Older refactor thread');
      fireEvent.click(historic);

      // Re-open history to access Resume selected for the historic thread.
      const reopen = await screen.findByTestId('coding-agent-history-open');
      fireEvent.click(reopen);
      const resumeBtn = await screen.findByTestId('coding-agent-resume-button');
      fireEvent.click(resumeBtn);
      await waitFor(() => {
        expect(backend.callCounts.enter).toBe(1);
      });
    } finally {
      backend.uninstall();
    }
  });

  it('handles disconnect during submit with manual receipt check and zero auto re-submit', async () => {
    const backend = makeFakeBackend();
    backend.failNextSubmitWithDisconnect();
    try {
      render(<NativeCodingAgentWorkspace ctx={makeCtx('web')} />);
      const input = await screen.findByTestId('coding-agent-composer-input');
      fireEvent.change(input, { target: { value: 'Check receipt path' } });
      fireEvent.click(screen.getByTestId('coding-agent-send-button'));

      await waitFor(() => {
        expect(backend.callCounts.submit).toBe(1);
        expect(screen.getByTestId('coding-agent-workspace')).toHaveAttribute('data-online', 'false');
        expect(screen.getByTestId('coding-agent-indeterminate-banner')).toBeInTheDocument();
      });

      act(() => {
        backend.setConnectionState('connected');
      });

      await waitFor(() => {
        expect(backend.callCounts.receipt).toBeGreaterThanOrEqual(1);
      });
      expect(backend.callCounts.submit).toBe(1);
    } finally {
      backend.uninstall();
    }
  });

  it('focuses targeted permission card and hides Return to Terminal for headless unavailable fallback (#5755)', async () => {
    const backend = makeFakeBackend();
    backend.setPermission({
      permission_ref: 'perm-headless-5755',
      session_ref: { agent_id: 'agent-1', session: 'claude-refactor', session_instance_id: 'inst-1' },
      session_instance_id: 'inst-1',
      runtime_generation: 1,
      conversation_ref: CONV_REF,
      provider_id: 'agy',
      action_kind: 'headless_permission_unavailable',
      action_description: 'Permission approval unavailable for headless runtime',
      parameters: [
        {
          key: 'path',
          value_preview: '/Users/dev/very/long/path/to/a/file/that/must/wrap/cleanly.rs',
          value_kind: 'path',
          truncated: false,
          redacted: false,
        },
      ],
      choices: [],
      revision: 1,
      created_at_ms: 1000,
      outcome: 'pending',
      read_only_fallback: true,
      native_detail_summary: 'No interactive terminal attached.',
    });
    const onFocusConsumed = vi.fn();
    try {
      render(
        <NativeCodingAgentWorkspace
          ctx={{
            ...makeCtx('web'),
            focus: { capabilityId: 'coding-agent', resourceId: 'perm-headless-5755' },
            onFocusConsumed,
            onReturnToTerminal: vi.fn(),
          }}
        />,
      );
      const card = await screen.findByTestId('native-permission-card');
      expect(card).toHaveAttribute('data-permission-ref', 'perm-headless-5755');
      expect(screen.queryByTestId('native-permission-return-terminal')).not.toBeInTheDocument();
      expect(screen.getByTestId('native-permission-readonly-note')).toHaveTextContent(
        'No interactive terminal',
      );
      await waitFor(() => {
        expect(onFocusConsumed).toHaveBeenCalledTimes(1);
      });
    } finally {
      backend.uninstall();
    }
  });

  it('reconciles indeterminate permission responses without re-sending and supports cancel recovery (#5755)', async () => {
    const backend = makeFakeBackend();
    backend.failNextPermissionIndeterminate();
    backend.setPermission({
      permission_ref: 'perm-indet-5755',
      session_ref: { agent_id: 'agent-1', session: 'claude-refactor', session_instance_id: 'inst-1' },
      session_instance_id: 'inst-1',
      runtime_generation: 1,
      conversation_ref: CONV_REF,
      provider_id: 'agy',
      action_kind: 'command',
      action_description: 'Run targeted check',
      parameters: [{ key: 'command', value_preview: 'cargo check', value_kind: 'command', truncated: false, redacted: false }],
      choices: [
        { choice_id: 'allow_once', label: 'Allow once', decision_kind: 'allow_once', is_destructive: false },
        { choice_id: 'deny', label: 'Deny', decision_kind: 'deny', is_destructive: false },
      ],
      revision: 1,
      created_at_ms: 1000,
      outcome: 'pending',
      read_only_fallback: false,
    });
    try {
      render(<NativeCodingAgentWorkspace ctx={makeCtx('web')} />);
      const allowBtn = await screen.findByTestId('native-permission-choice-allow_once');
      fireEvent.click(allowBtn);
      await waitFor(() => {
        expect(screen.getByTestId('native-permission-status')).toHaveTextContent('Outcome unknown');
        expect(screen.getByTestId('native-permission-unknown-note')).toBeInTheDocument();
      });
      const reconcileBtn = screen.getByTestId('native-permission-reconcile');
      fireEvent.click(reconcileBtn);
      await waitFor(() => {
        expect(screen.getByTestId('native-permission-status')).toHaveTextContent('Resolved');
      });
      expect(backend.callCounts.permissionRespond).toBe(1);
      expect(backend.callCounts.receipt).toBeGreaterThanOrEqual(1);
    } finally {
      backend.uninstall();
    }
  });

  it('shows Terminal return for read-only fallback, Cancel turn for headless unavailable, and Refresh when blocked (#5755)', async () => {
    const backend = makeFakeBackend();
    const onReturnToTerminal = vi.fn();
    backend.setPermission({
      permission_ref: 'perm-pty-fb-5755',
      session_ref: { agent_id: 'agent-1', session: 'claude-refactor', session_instance_id: 'inst-1' },
      session_instance_id: 'inst-1',
      runtime_generation: 1,
      conversation_ref: CONV_REF,
      provider_id: 'codex',
      action_kind: 'native_terminal_prompt',
      action_description: 'Resolve in terminal',
      parameters: [{ key: 'path', value_preview: '/tmp/a/b/c.rs', value_kind: 'path', truncated: false, redacted: false }],
      choices: [],
      revision: 1,
      created_at_ms: 1000,
      outcome: 'pending',
      read_only_fallback: true,
    });
    try {
      const { unmount } = render(<NativeCodingAgentWorkspace ctx={makeCtx('web', onReturnToTerminal)} />);
      const termBtn = await screen.findByTestId('native-permission-return-terminal');
      fireEvent.click(termBtn);
      expect(onReturnToTerminal).toHaveBeenCalledTimes(1);
      const detailsToggle = screen.getByText(/Details/i);
      fireEvent.click(detailsToggle);
      unmount();
      clearNativeWorkspaceCache();

      backend.setPermission({
        permission_ref: 'perm-headless-cancel-5755',
        session_ref: { agent_id: 'agent-1', session: 'claude-refactor', session_instance_id: 'inst-1' },
        session_instance_id: 'inst-1',
        runtime_generation: 1,
        conversation_ref: CONV_REF,
        provider_id: 'agy',
        action_kind: 'headless_permission_unavailable',
        action_description: 'No terminal attached',
        parameters: [],
        choices: [],
        revision: 1,
        created_at_ms: 1000,
        outcome: 'pending',
        read_only_fallback: true,
      });
      const first = render(<NativeCodingAgentWorkspace ctx={makeCtx('web', onReturnToTerminal)} />);
      const cancelBtn = await screen.findByTestId('native-permission-cancel-turn');
      fireEvent.click(cancelBtn);
      await waitFor(() => {
        expect(backend.callCounts.cancel).toBe(1);
      });
      first.unmount();
      clearNativeWorkspaceCache();

      backend.revokeControl();
      backend.setPermission({
        permission_ref: 'perm-blocked-5755',
        session_ref: { agent_id: 'agent-1', session: 'claude-refactor', session_instance_id: 'inst-1' },
        session_instance_id: 'inst-1',
        runtime_generation: 1,
        conversation_ref: CONV_REF,
        provider_id: 'claude-code',
        action_kind: 'command',
        action_description: 'Blocked command approval',
        parameters: [],
        choices: [{ choice_id: 'allow_once', label: 'Allow once', decision_kind: 'allow_once', is_destructive: false }],
        revision: 1,
        created_at_ms: 1000,
        outcome: 'pending',
        read_only_fallback: false,
      });
      render(<NativeCodingAgentWorkspace ctx={makeCtx('web', onReturnToTerminal)} />);
      const refreshBtn = await screen.findByTestId('native-permission-refresh');
      fireEvent.click(refreshBtn);
    } finally {
      backend.uninstall();
    }
  });

  it('marks permission unknown when respond transport throws (#5755)', async () => {
    const backend = makeFakeBackend();
    backend.failNextPermissionThrow();
    backend.setPermission({
      permission_ref: 'perm-throw-5755',
      session_ref: { agent_id: 'agent-1', session: 'claude-refactor', session_instance_id: 'inst-1' },
      session_instance_id: 'inst-1',
      runtime_generation: 1,
      conversation_ref: CONV_REF,
      provider_id: 'agy',
      action_kind: 'command',
      action_description: 'Thrown response test',
      parameters: [],
      choices: [{ choice_id: 'allow_once', label: 'Allow once', decision_kind: 'allow_once', is_destructive: false }],
      revision: 1,
      created_at_ms: 1000,
      outcome: 'pending',
      read_only_fallback: false,
    });
    try {
      render(<NativeCodingAgentWorkspace ctx={makeCtx('web')} />);
      const allowBtn = await screen.findByTestId('native-permission-choice-allow_once');
      fireEvent.click(allowBtn);
      await waitFor(() => {
        expect(screen.getByTestId('native-permission-status')).toHaveTextContent('Outcome unknown');
      });
      expect(backend.callCounts.permissionRespond).toBe(1);
    } finally {
      backend.uninstall();
    }
  });

  it('supports AGY managed PTY exit, explicit ACP launch, and PTY/ACP history resume', async () => {
    const backend = makeFakeBackend();
    backend.setAgyManagedPty();
    try {
      render(<NativeCodingAgentWorkspace ctx={makeCtx('web')} />);
      expect(await screen.findByTestId('coding-agent-transport-badge')).toHaveTextContent(
        'Managed PTY',
      );

      // Exit runtime (preserve shell) from Capabilities popover.
      fireEvent.click(screen.getByTestId('coding-agent-capabilities-trigger'));
      fireEvent.click(await screen.findByTestId('coding-agent-exit-runtime'));
      await waitFor(() => {
        expect(backend.callCounts.exit).toBe(1);
      });

      // Both AGY launch options appear when offline; launch explicit Headless ACP.
      const enterPtyBtn = await screen.findByTestId('coding-agent-enter-new');
      const enterAcpBtn = await screen.findByTestId('coding-agent-enter-new-acp');
      expect(enterPtyBtn).toHaveTextContent('Start managed PTY');
      expect(enterAcpBtn).toHaveTextContent('Headless ACP');
      fireEvent.click(enterAcpBtn);
      await waitFor(() => {
        expect(backend.callCounts.enter).toBe(1);
        expect(backend.getLastEnterTransport()).toBe('native_acp');
      });
      await waitFor(() => {
        expect(screen.getByTestId('coding-agent-transport-badge')).toHaveTextContent(
          'Headless ACP',
        );
      });

      // Select historic conversation and resume via ACP then PTY.
      fireEvent.click(screen.getByTestId('coding-agent-history-open'));
      fireEvent.click(await screen.findByText('Older refactor thread'));
      fireEvent.click(await screen.findByTestId('coding-agent-history-open'));
      fireEvent.click(await screen.findByTestId('coding-agent-resume-acp-button'));
      await waitFor(() => {
        expect(backend.callCounts.enter).toBe(2);
        expect(backend.getLastEnterTransport()).toBe('native_acp');
      });

      fireEvent.click(await screen.findByTestId('coding-agent-history-open'));
      fireEvent.click(await screen.findByText('Older refactor thread'));
      fireEvent.click(await screen.findByTestId('coding-agent-history-open'));
      fireEvent.click(await screen.findByTestId('coding-agent-resume-button'));
      await waitFor(() => {
        expect(backend.callCounts.enter).toBe(3);
        expect(backend.getLastEnterTransport()).toBe('managed_pty');
      });

      // Exit again and relaunch default Managed PTY.
      await waitFor(() => {
        expect(screen.getByTestId('coding-agent-transport-badge')).toHaveTextContent(
          'Managed PTY',
        );
      });
      fireEvent.click(screen.getByTestId('coding-agent-capabilities-trigger'));
      fireEvent.click(await screen.findByTestId('coding-agent-exit-runtime'));
      await waitFor(() => {
        expect(backend.callCounts.exit).toBe(2);
      });
      fireEvent.click(await screen.findByTestId('coding-agent-enter-new'));
      await waitFor(() => {
        expect(backend.callCounts.enter).toBe(4);
        expect(backend.getLastEnterTransport()).toBe('managed_pty');
      });
    } finally {
      backend.uninstall();
    }
  });
});
