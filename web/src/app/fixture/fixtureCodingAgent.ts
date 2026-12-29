import { ProtocolDirectory } from '@/platform/protocol';
import type { ConnectionState, PluginSurface } from '@/platform/socket/types';
import type { Agent, Session } from '@/types';
import type {
  CodingAgentEvent,
  PermissionRequest,
} from '@/generated/protocol/coding-agent/agent-coding-agent-changes/v1';
import type {
  ConversationCoverage,
  ConversationSnapshotV3,
  MessageRecordV3,
  OperationCapability,
  PayloadBounds,
} from '@/generated/protocol/coding-agent/agent-coding-agent-messages/v3';
import type {
  CodingAgentConversationRef,
  RuntimeStatusEntryV2,
} from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';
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
import { codingAgentApi } from '@/capabilities/coding-agent';

const AGENT_ID = 'devbox-01';

export const FIXTURE_CODING_AGENT_SESSIONS: Session[] = [
  {
    session_id: `${AGENT_ID}:claude-refactor`,
    agent_id: AGENT_ID,
    session_name: 'claude-refactor',
    instance_id: 'inst-claude-1',
    status: 'active',
    window_count: 1,
    attached_clients: 1,
    foreground_command: 'claude',
    last_activity: '2026-12-27T12:00:00Z',
    coding_agent_binding: {
      provider_id: 'claude-code',
      binding_state: 'verified',
      conversation_id: 'claude-7f2',
      storage_scope_id: 'scope-claude',
      activity: 'idle',
      freshness: 'current',
      updated_at_ms: 1_735_300_800_000,
    },
  },
  {
    session_id: `${AGENT_ID}:codex-tests`,
    agent_id: AGENT_ID,
    session_name: 'codex-tests',
    instance_id: 'inst-codex-2',
    status: 'active',
    window_count: 1,
    attached_clients: 1,
    foreground_command: 'codex',
    last_activity: '2026-12-27T11:58:00Z',
    coding_agent_binding: {
      provider_id: 'codex',
      binding_state: 'verified',
      conversation_id: 'thread-c18',
      storage_scope_id: 'scope-codex',
      activity: 'idle',
      freshness: 'current',
      updated_at_ms: 1_735_300_680_000,
    },
  },
  {
    session_id: `${AGENT_ID}:agy-protocol`,
    agent_id: AGENT_ID,
    session_name: 'agy-protocol',
    instance_id: 'inst-agy-3',
    status: 'active',
    window_count: 1,
    attached_clients: 1,
    foreground_command: 'agy',
    last_activity: '2026-12-27T11:55:00Z',
    coding_agent_binding: {
      provider_id: 'agy',
      binding_state: 'verified',
      conversation_id: 'agy-a32',
      storage_scope_id: 'scope-agy',
      activity: 'idle',
      freshness: 'current',
      updated_at_ms: 1_735_300_500_000,
    },
  },
];

export const FIXTURE_CODING_AGENT_SELECTED_ID = FIXTURE_CODING_AGENT_SESSIONS[0].session_id;

const UNIFIED_PROTOCOL_ENTRIES = {
  [providersV3.PROTOCOL]: { versions: [1, 2, 3], wire: [providersV3.WIRE] },
  [statusV2.PROTOCOL]: { versions: [1, 2], wire: [statusV2.WIRE] },
  [conversationsV3.PROTOCOL]: { versions: [1, 2, 3], wire: [conversationsV3.WIRE] },
  [messagesV3.PROTOCOL]: { versions: [1, 2, 3], wire: [messagesV3.WIRE] },
  [changesV1.PROTOCOL]: { versions: [1], wire: [changesV1.WIRE] },
  [permissionsV1.PROTOCOL]: { versions: [1], wire: [permissionsV1.WIRE] },
  [receiptV1.PROTOCOL]: { versions: [1], wire: [receiptV1.WIRE] },
  [enterV2.PROTOCOL]: { versions: [1, 2], wire: [enterV2.WIRE] },
  [submitV2.PROTOCOL]: { versions: [1, 2], wire: [submitV2.WIRE] },
  [cancelV2.PROTOCOL]: { versions: [1, 2], wire: [cancelV2.WIRE] },
  [exitV2.PROTOCOL]: { versions: [1, 2], wire: [exitV2.WIRE] },
  [permissionRespondV1.PROTOCOL]: { versions: [1], wire: [permissionRespondV1.WIRE] },
  [eventsSubscribeV1.PROTOCOL]: { versions: [1], wire: [eventsSubscribeV1.WIRE] },
};

export function fixtureCodingAgentEnabled(search: string): boolean {
  return new URLSearchParams(search).get('codingAgent') === 'native';
}

export function withFixtureCodingAgentAgents(agents: Agent[], search: string): Agent[] {
  if (!fixtureCodingAgentEnabled(search)) {
    return agents;
  }
  return agents.map((agent) =>
    agent.agent_id === AGENT_ID
      ? {
          ...agent,
          protocols: {
            provider: agent.protocols?.provider ?? 'fixture',
            protocols: { ...(agent.protocols?.protocols ?? {}), ...UNIFIED_PROTOCOL_ENTRIES },
          },
        }
      : agent,
  );
}

export function withFixtureCodingAgentSessions(sessions: Session[], search: string): Session[] {
  return fixtureCodingAgentEnabled(search) ? FIXTURE_CODING_AGENT_SESSIONS : sessions;
}

const BOUNDS: PayloadBounds = { retained_bytes: 64, truncated: false, redacted: false, availability: 'full' };

const COVERAGE: ConversationCoverage = {
  source_completeness: 'complete',
  limits: {
    max_items: 200,
    max_bytes: 65536,
    filtered_count: 0,
    truncated_blocks: 0,
    unreadable_records: 0,
    omitted_hidden_reasoning: true,
  },
};

type CapOverride = {
  availability: OperationCapability['availability'];
  reason_code: OperationCapability['reason_code'];
  reason_detail?: string;
};

function makeCaps(overrides: Partial<Record<OperationCapability['operation'], CapOverride>> = {}): OperationCapability[] {
  const ops: OperationCapability['operation'][] = [
    'messages', 'conversations', 'submit_text', 'submit_image', 'submit_file',
    'cancel', 'exit', 'permission_respond', 'enter_new', 'enter_resume',
  ];
  return ops.map((operation) => {
    const custom = overrides[operation];
    const isAttachment = operation === 'submit_image' || operation === 'submit_file';
    const availability = custom?.availability ?? (isAttachment ? 'blocked' : 'available');
    return {
      operation,
      availability,
      runtime_readiness: availability === 'available' ? 'ready' : 'observe_only',
      authorization: availability === 'available' ? 'authorized' : 'control_not_held',
      provider_affordance: isAttachment ? 'observed_unsupported' : availability === 'available' ? 'observed_supported' : 'unknown',
      reason_code: custom?.reason_code ?? (isAttachment ? 'provider_affordance_unsupported' : 'ready'),
      reason_detail: custom?.reason_detail ?? null,
      generation: 1,
      observed_at_ms: 1_735_300_800_000,
    };
  });
}

interface SessionSeed {
  sessionName: string;
  instanceId: string;
  providerId: string;
  providerLabel: string;
  conversationId: string;
  storageScopeId: string;
  runtimeGeneration: number;
}

interface SessionState extends SessionSeed {
  conversationRef: CodingAgentConversationRef;
  epoch: string;
  seq: number;
  cursorExpired: boolean;
  failNextSubmitIndeterminate: boolean;
  failNextPermissionIndeterminate: boolean;
  permissionResolvedOnLookup: boolean;
  receiptAcceptedOnLookup: boolean;
  permissionReceipts: Map<string, { permissionRef: string; choiceId: string }>;
  statusEntry: RuntimeStatusEntryV2;
  olderRecords: MessageRecordV3[];
  records: MessageRecordV3[];
  events: CodingAgentEvent[];
  permissions: PermissionRequest[];
}

function buildInitialRecords(seed: SessionSeed, baseMs: number): MessageRecordV3[] {
  const summaryLines = Array.from(
    { length: 6 },
    (_, i) => `Line ${i + 1}: verified identity ${seed.conversationId} on rt-${seed.runtimeGeneration}.`,
  ).join('\n\n');
  return [
    {
      message_id: `${seed.sessionName}-u0`,
      id_provenance: 'native_stable_uid',
      revision: 1,
      source_order: 20,
      created_at_ms: baseMs + 20_000,
      role: 'user',
      actor: 'human',
      blocks: [{ kind: 'text', block_id: `${seed.sessionName}-u0-b`, format: 'markdown', text: `Review the ${seed.providerLabel} conversation adapter and verify identity stability.`, bounds: BOUNDS }],
      retracted: false,
    },
    {
      message_id: `${seed.sessionName}-t0-call`,
      id_provenance: 'native_stable_uid',
      revision: 1,
      source_order: 21,
      created_at_ms: baseMs + 21_000,
      role: 'assistant',
      actor: 'agent',
      blocks: [{
        kind: 'tool_call',
        block_id: `${seed.sessionName}-tc-0`,
        call_ref: `${seed.sessionName}-ref-0`,
        name: 'read_file',
        parameters: [{ key: 'path', value_preview: 'crates/nession-coding-agent/src/unified.rs', value_kind: 'path', truncated: false, redacted: false }],
        bounds: BOUNDS,
        native_paired: true,
      }],
      retracted: false,
    },
    {
      message_id: `${seed.sessionName}-t0-res`,
      id_provenance: 'native_stable_uid',
      revision: 1,
      source_order: 22,
      created_at_ms: baseMs + 22_000,
      role: 'tool',
      actor: 'agent',
      blocks: [{
        kind: 'tool_result',
        block_id: `${seed.sessionName}-tr-0`,
        call_ref: `${seed.sessionName}-ref-0`,
        outcome: 'succeeded',
        output_preview: 'MessageRecordV3 -> ordered blocks (1 file read)',
        bounds: BOUNDS,
        correlation_known: true,
      }],
      retracted: false,
    },
    {
      message_id: `${seed.sessionName}-t1-call`,
      id_provenance: 'native_stable_uid',
      revision: 1,
      source_order: 23,
      created_at_ms: baseMs + 23_000,
      role: 'assistant',
      actor: 'agent',
      blocks: [{
        kind: 'tool_call',
        block_id: `${seed.sessionName}-tc-1`,
        call_ref: `${seed.sessionName}-ref-1`,
        name: 'grep_search',
        parameters: [{ key: 'query', value_preview: 'MessageRecordV3', value_kind: 'string', truncated: false, redacted: false }],
        bounds: BOUNDS,
        native_paired: true,
      }],
      retracted: false,
    },
    {
      message_id: `${seed.sessionName}-t1-res`,
      id_provenance: 'native_stable_uid',
      revision: 1,
      source_order: 24,
      created_at_ms: baseMs + 24_000,
      role: 'tool',
      actor: 'agent',
      blocks: [{
        kind: 'tool_result',
        block_id: `${seed.sessionName}-tr-1`,
        call_ref: `${seed.sessionName}-ref-1`,
        outcome: 'succeeded',
        output_preview: 'Matched 4 files in crates/nession-coding-agent',
        bounds: BOUNDS,
        correlation_known: true,
      }],
      retracted: false,
    },
    {
      message_id: `${seed.sessionName}-a0`,
      id_provenance: 'native_stable_uid',
      revision: 1,
      source_order: 25,
      created_at_ms: baseMs + 25_000,
      role: 'assistant',
      actor: 'agent',
      blocks: [
        { kind: 'text', block_id: `${seed.sessionName}-a0-b`, format: 'markdown', text: `The canonical read model stays provider-independent while native authority remains with ${seed.providerLabel}.\n\n${summaryLines}`, bounds: BOUNDS },
        { kind: 'reasoning_summary', block_id: `${seed.sessionName}-hidden`, summary_text: 'PRIVATE_REASONING_NEVER_SHOWN', provider_authorized_visible: false, bounds: BOUNDS },
      ],
      retracted: false,
    },
  ];
}

function makeInitialSessionState(seed: SessionSeed): SessionState {
  const baseMs = 1_735_300_500_000;
  const conversationRef: CodingAgentConversationRef = {
    scope: { agent_id: AGENT_ID, provider_id: seed.providerId, storage_scope_id: seed.storageScopeId },
    provider_conversation_id: seed.conversationId,
  };
  const olderRecords: MessageRecordV3[] = Array.from({ length: 8 }, (_, idx) => ({
    message_id: `${seed.sessionName}-old-${idx}`,
    id_provenance: 'native_stable_uid',
    revision: 1,
    source_order: idx + 1,
    created_at_ms: baseMs + idx * 1000,
    role: idx % 2 === 0 ? 'user' : 'assistant',
    actor: idx % 2 === 0 ? 'human' : 'agent',
    blocks: [{ kind: 'text', block_id: `${seed.sessionName}-old-b-${idx}`, format: 'markdown', text: `Earlier history record ${idx + 1} for ${seed.providerLabel}.`, bounds: BOUNDS }],
    retracted: false,
  }));
  return {
    ...seed,
    conversationRef,
    epoch: `ep-${seed.sessionName}-1`,
    seq: 1,
    cursorExpired: false,
    failNextSubmitIndeterminate: false,
    failNextPermissionIndeterminate: false,
    permissionResolvedOnLookup: true,
    receiptAcceptedOnLookup: true,
    permissionReceipts: new Map(),
    statusEntry: {
      provider_id: seed.providerId,
      runtime_ref: {
        session_ref: { agent_id: AGENT_ID, session: seed.sessionName, session_instance_id: seed.instanceId },
        session_instance_id: seed.instanceId,
        runtime_instance_id: `rt-${seed.runtimeGeneration}`,
        runtime_generation: seed.runtimeGeneration,
        provider_id: seed.providerId,
      },
      binding: { state: 'verified', conversation_ref: conversationRef, confidence: 'authoritative', source: 'managed_handshake' },
      state: 'idle',
      control_mode: 'native_managed',
      control_transport: seed.providerId === 'agy' ? 'managed_pty' : seed.providerId === 'codex' ? 'native_app_server' : 'native_stream_json',
      freshness: 'current',
      observed_at_ms: 1_735_300_800_000,
      revision: 1,
      capabilities: makeCaps(),
    },
    olderRecords,
    records: buildInitialRecords(seed, baseMs),
    events: [],
    permissions: [],
  };
}

export interface EmitPermissionOptions {
  permissionRef?: string;
  actionKind?: string;
  parameters?: PermissionRequest['parameters'];
  readOnlyFallback?: boolean;
  nativeDetailSummary?: string;
  controlTransport?: RuntimeStatusEntryV2['control_transport'];
  syncAttention?: boolean;
  emitPairedRuntimeWait?: boolean;
}

export interface FixtureCodingAgentControl {
  emitStreamDelta: (sessionName: string, textDelta: string) => void;
  emitRunningTool: (sessionName: string, callRef: string, name: string, command: string) => void;
  emitTurnSettled: (sessionName: string) => void;
  emitPermission: (sessionName: string, actionDescription?: string, options?: EmitPermissionOptions) => void;
  setWaitingStartupPrompt: (sessionName: string, reason?: 'startup_prompt' | 'auth') => void;
  revokeControl: (sessionName: string, reason?: string) => void;
  setOffline: (offline: boolean) => void;
  expireCursor: (sessionName: string) => void;
  failNextSubmitIndeterminate: (sessionName: string, acceptedOnLookup?: boolean) => void;
  failNextPermissionIndeterminate: (sessionName: string, resolvedOnLookup?: boolean) => void;
  getCallCounts: () => CallCounts;
}

interface CallCounts {
  enter: number;
  exit: number;
  submit: number;
  cancel: number;
  permissionRespond: number;
  receipt: number;
  messages: number;
  changes: number;
}

interface FixtureStore {
  states: Map<string, SessionState>;
  callCounts: CallCounts;
  bySession: (name: string) => SessionState;
  byConvRef: (ref: CodingAgentConversationRef) => SessionState;
}

declare global {
  interface Window {
    fixtureCodingAgent?: FixtureCodingAgentControl;
  }
}

function makeReceipt(
  requestId: string,
  operation: string,
  st: SessionState,
  opts: {
    nativeSubmit?: string;
    executionOutcome?: string;
    reconciled?: boolean;
    error?: unknown;
  } = {},
) {
  return {
    request_id: requestId,
    idempotency_key: requestId,
    payload_fingerprint: 'fp',
    operation,
    session_ref: { agent_id: AGENT_ID, session: st.sessionName, session_instance_id: st.instanceId },
    session_instance_id: st.instanceId,
    transport_ack: 'admitted',
    native_submit: opts.nativeSubmit ?? 'accepted',
    execution_outcome: opts.executionOutcome ?? 'pending',
    replayed: false,
    reconciled: opts.reconciled ?? false,
    recorded_at_ms: Date.now(),
    ...(opts.error !== undefined ? { error: opts.error } : {}),
  };
}

function handleMessages(store: FixtureStore, payload: Record<string, unknown>): unknown {
  store.callCounts.messages += 1;
  const convRef = payload.conversation_ref as CodingAgentConversationRef;
  const st = store.byConvRef(convRef);
  const older = payload.direction === 'older';
  const resetReason = !older && st.cursorExpired ? 'cursor_expired' : null;
  if (!older) {
    st.cursorExpired = false;
  }
  const snap: ConversationSnapshotV3 = {
    conversation: { conversation_ref: convRef, title: `${st.providerLabel} active session`, coverage: COVERAGE, source_generation: 'sg-1' },
    epoch: st.epoch,
    source_generation: 'sg-1',
    watermark_seq: st.seq,
    revision: 1,
    coverage: COVERAGE,
    records: older ? st.olderRecords : st.records,
    older_cursor: older ? null : 'older-1',
    retained_boundary: { has_older: !older, has_newer: older, retention_capped: false },
    reset_reason: resetReason,
  };
  return { contract_version: 3, snapshot: snap };
}

function handleSubmit(store: FixtureStore, payload: Record<string, unknown>): unknown {
  store.callCounts.submit += 1;
  const env = payload.envelope as { request_id: string; session_ref: { session: string } };
  const blocks = payload.blocks as Array<{ text?: string }>;
  const st = store.bySession(env.session_ref.session);
  if (st.failNextSubmitIndeterminate) {
    st.failNextSubmitIndeterminate = false;
    throw new Error('WebSocket disconnected before ack');
  }
  const order = st.records.length + 30;
  const userRec: MessageRecordV3 = {
    message_id: `${st.sessionName}-u-${store.callCounts.submit}`,
    id_provenance: 'native_stable_uid',
    revision: 1,
    source_order: order,
    created_at_ms: Date.now(),
    role: 'user',
    actor: 'human',
    blocks: [{ kind: 'text', block_id: `bu-${store.callCounts.submit}`, format: 'markdown', text: blocks[0]?.text ?? '', bounds: BOUNDS }],
    retracted: false,
  };
  const streamId = `${st.sessionName}-stream`;
  const existing = st.records.find((r) => r.message_id === streamId);
  const streamRec: MessageRecordV3 = existing ?? {
    message_id: streamId,
    id_provenance: 'native_stable_uid',
    revision: 1,
    source_order: order + 1,
    created_at_ms: Date.now() + 10,
    role: 'assistant',
    actor: 'agent',
    blocks: [{ kind: 'text', block_id: 'bs-0', format: 'markdown', text: 'Working on it… ', bounds: BOUNDS }],
    retracted: false,
  };
  st.records = existing ? [...st.records, userRec] : [...st.records, userRec, streamRec];
  st.statusEntry = { ...st.statusEntry, state: 'working' };
  st.events.push(
    { epoch: st.epoch, seq: ++st.seq, occurred_at_ms: Date.now(), payload: { event_kind: 'record_upsert', record: userRec } },
    { epoch: st.epoch, seq: ++st.seq, occurred_at_ms: Date.now(), payload: { event_kind: 'record_upsert', record: streamRec } },
    { epoch: st.epoch, seq: ++st.seq, occurred_at_ms: Date.now(), payload: { event_kind: 'turn_activity', state: 'working' } },
  );
  return { contract_version: 2, conversation_ref: st.conversationRef, receipt: makeReceipt(env.request_id, 'submit_text', st) };
}

function syncFixtureAttentionResolved(
  sessionName: string,
  providerId: string,
  permRef: string,
  instanceId?: string,
): void {
  const ctl = window.nessionFixtureSessionAttention;
  if (!ctl) {
    return;
  }
  const sessionId = `${AGENT_ID}:${sessionName}`;
  ctl.resolveRequest(sessionId, `${providerId}:perm:${permRef}`, instanceId);
  ctl.resolveRequest(sessionId, `${providerId}:permission_required`, instanceId);
}

function handlePermissionRespond(store: FixtureStore, payload: Record<string, unknown>): unknown {
  store.callCounts.permissionRespond += 1;
  const env = payload.envelope as { request_id: string; session_ref: { session: string } };
  const permRef = payload.permission_ref as string;
  const choiceId = payload.choice_id as string;
  const st = store.bySession(env.session_ref.session);
  if (st.failNextPermissionIndeterminate) {
    st.failNextPermissionIndeterminate = false;
    st.permissionReceipts.set(env.request_id, { permissionRef: permRef, choiceId });
    let unknownPerm: PermissionRequest | null = null;
    st.permissions = st.permissions.map((perm) => {
      if (perm.permission_ref !== permRef) {
        return perm;
      }
      unknownPerm = { ...perm, revision: perm.revision + 1, outcome: 'unknown' };
      return unknownPerm;
    });
    return {
      contract_version: 1,
      already_resolved: false,
      permission: unknownPerm,
      receipt: makeReceipt(env.request_id, 'permission_respond', st, {
        nativeSubmit: 'unknown',
        executionOutcome: 'unknown',
        reconciled: false,
        error: { code: 'indeterminate', message: 'Permission decision outcome is unknown; reconcile before retrying.', retryable: false, receipt_id: env.request_id },
      }),
      error: { code: 'indeterminate', message: 'Permission decision outcome is unknown; reconcile before retrying.', retryable: false, receipt_id: env.request_id },
    };
  }
  let updated: PermissionRequest | null = null;
  st.permissions = st.permissions.map((perm) => {
    if (perm.permission_ref !== permRef || (perm.outcome !== 'pending' && perm.outcome !== 'unknown')) {
      if (perm.permission_ref === permRef) {
        updated = perm;
      }
      return perm;
    }
    updated = { ...perm, revision: perm.revision + 1, outcome: 'resolved', resolved_choice_id: choiceId, winner_request_id: env.request_id };
    return updated;
  });
  if (updated) {
    const resolved = updated as PermissionRequest;
    st.events.push({
      epoch: st.epoch,
      seq: ++st.seq,
      occurred_at_ms: Date.now(),
      payload: { event_kind: 'permission_resolved', permission_ref: permRef, revision: resolved.revision, outcome: 'resolved', resolved_choice_id: choiceId, winner_request_id: env.request_id },
    });
    syncFixtureAttentionResolved(st.sessionName, st.providerId, permRef, st.instanceId);
  }
  return { contract_version: 1, already_resolved: false, permission: updated, receipt: makeReceipt(env.request_id, 'permission_respond', st, { executionOutcome: 'succeeded' }) };
}

function handleChanges(store: FixtureStore, payload: Record<string, unknown>): unknown {
  store.callCounts.changes += 1;
  const scope = payload.scope as { conversation_ref?: CodingAgentConversationRef; session_ref?: { session: string } };
  const st = scope.conversation_ref ? store.byConvRef(scope.conversation_ref) : store.bySession(scope.session_ref?.session ?? 'claude-refactor');
  if (st.cursorExpired) {
    return { contract_version: 1, epoch: st.epoch, watermark_seq: st.seq, events: [], has_more: false, reset_reason: 'cursor_expired', requires_fresh_snapshot: true };
  }
  const afterSeq = Number(payload.after_seq ?? 0);
  return {
    contract_version: 1,
    epoch: st.epoch,
    watermark_seq: st.seq,
    events: st.events.filter((ev) => ev.epoch === st.epoch && ev.seq > afterSeq),
    has_more: false,
    requires_fresh_snapshot: false,
  };
}

function handleConversations(store: FixtureStore, payload: Record<string, unknown>): unknown {
  const ref = payload.session_ref as { session: string } | undefined;
  const st = store.bySession(ref?.session ?? 'claude-refactor');
  const historicRef: CodingAgentConversationRef = { scope: st.conversationRef.scope, provider_conversation_id: `${st.conversationRef.provider_conversation_id}-historic` };
  return {
    contract_version: 3,
    items: [
      { conversation_ref: st.conversationRef, title: `${st.providerLabel} active session`, last_message_preview: 'Verified binding', last_activity_at_ms: 1_735_300_800_000, coverage: COVERAGE, source_generation: 'sg-1' },
      { conversation_ref: historicRef, title: `Archived ${st.providerLabel} review`, last_message_preview: 'Read-only history', last_activity_at_ms: 1_735_200_000_000, coverage: COVERAGE, source_generation: 'sg-old' },
    ],
    coverage: COVERAGE,
    source_generation: 'sg-1',
  };
}

function handleEventsSubscribe(store: FixtureStore, payload: Record<string, unknown>): unknown {
  const scope = payload.scope as { conversation_ref?: CodingAgentConversationRef; session_ref?: { session: string } };
  const st = scope.conversation_ref ? store.byConvRef(scope.conversation_ref) : store.bySession(scope.session_ref?.session ?? 'claude-refactor');
  return {
    contract_version: 1,
    subscription_id: `sub-${st.sessionName}`,
    epoch: st.epoch,
    watermark_seq: st.seq,
    reset_required: st.cursorExpired,
    reset_reason: st.cursorExpired ? 'cursor_expired' : null,
    buffered_events: [],
    max_buffer_events: 100,
  };
}

function handleCancel(store: FixtureStore, payload: Record<string, unknown>): unknown {
  store.callCounts.cancel += 1;
  const env = payload.envelope as { request_id: string; session_ref: { session: string } };
  const st = store.bySession(env.session_ref.session);
  st.statusEntry = { ...st.statusEntry, state: 'idle' };
  st.events.push({ epoch: st.epoch, seq: ++st.seq, occurred_at_ms: Date.now(), payload: { event_kind: 'turn_activity', state: 'idle' } });
  return { contract_version: 2, receipt: makeReceipt(env.request_id, 'cancel', st, { executionOutcome: 'cancelled' }) };
}

function handleReceipt(store: FixtureStore, payload: Record<string, unknown>): unknown {
  store.callCounts.receipt += 1;
  const ref = payload.session_ref as { session: string };
  const reqId = String(payload.operation_request_id);
  const st = store.bySession(ref.session);
  const permReceipt = st.permissionReceipts.get(reqId);
  if (permReceipt) {
    if (!st.permissionResolvedOnLookup) {
      return { contract_version: 1, found: false };
    }
    st.permissions = st.permissions.map((perm) =>
      perm.permission_ref === permReceipt.permissionRef
        ? { ...perm, revision: perm.revision + 1, outcome: 'resolved', resolved_choice_id: permReceipt.choiceId, winner_request_id: reqId }
        : perm,
    );
    syncFixtureAttentionResolved(st.sessionName, st.providerId, permReceipt.permissionRef, st.instanceId);
    return { contract_version: 1, found: true, receipt: makeReceipt(reqId, 'permission_respond', st, { executionOutcome: 'succeeded', reconciled: true }) };
  }
  if (!st.receiptAcceptedOnLookup) {
    return { contract_version: 1, found: false };
  }
  return { contract_version: 1, found: true, receipt: makeReceipt(reqId, 'submit_text', st, { reconciled: true }) };
}

function dispatchFixtureRequest(store: FixtureStore, wire: string, payload: Record<string, unknown>): unknown {
  const handlers: Record<string, () => unknown> = {
    [providersV3.WIRE]: () => ({
      contract_version: 3,
      providers: [
        { provider_id: 'claude-code', display_name: 'Claude Code' },
        { provider_id: 'codex', display_name: 'Codex' },
        { provider_id: 'agy', display_name: 'Antigravity CLI' },
      ],
    }),
    [statusV2.WIRE]: () => {
      const ref = payload.session_ref as { session: string };
      const st = store.bySession(ref.session);
      return { contract_version: 2, session_ref: { agent_id: AGENT_ID, session: st.sessionName, session_instance_id: st.instanceId }, entries: [st.statusEntry], observed_at_ms: Date.now() };
    },
    [conversationsV3.WIRE]: () => handleConversations(store, payload),
    [messagesV3.WIRE]: () => handleMessages(store, payload),
    [permissionsV1.WIRE]: () => ({ contract_version: 1, items: store.bySession((payload.session_ref as { session: string }).session).permissions, revision: 1, observed_at_ms: Date.now() }),
    [eventsSubscribeV1.WIRE]: () => handleEventsSubscribe(store, payload),
    [changesV1.WIRE]: () => handleChanges(store, payload),
    [submitV2.WIRE]: () => handleSubmit(store, payload),
    [cancelV2.WIRE]: () => handleCancel(store, payload),
    [permissionRespondV1.WIRE]: () => handlePermissionRespond(store, payload),
    [receiptV1.WIRE]: () => handleReceipt(store, payload),
    [enterV2.WIRE]: () => {
      store.callCounts.enter += 1;
      const env = payload.envelope as { request_id: string; session_ref: { session: string } };
      const st = store.bySession(env.session_ref.session);
      const requested = (payload.control_transport as string | undefined) ?? (st.providerId === 'agy' ? 'managed_pty' : st.statusEntry.control_transport ?? 'native_acp');
      if (st.statusEntry.state !== 'offline') {
        throw new Error('Unexpected auto-enter in fixture: cannot enter while runtime is still active');
      }
      if (st.providerId === 'agy' && requested !== 'managed_pty' && requested !== 'native_acp') {
        return {
          contract_version: 2,
          receipt: makeReceipt(env.request_id, 'enter_new', st, { executionOutcome: 'failed' }),
          error: { code: 'unsupported', message: `Unsupported transport ${requested}`, retryable: false },
        };
      }
      const nextGen = (st.statusEntry.runtime_ref?.runtime_generation ?? st.runtimeGeneration) + 1;
      st.runtimeGeneration = nextGen;
      const rtRef = {
        session_ref: { agent_id: AGENT_ID, session: st.sessionName, session_instance_id: st.instanceId },
        session_instance_id: st.instanceId,
        runtime_instance_id: `rt-${nextGen}`,
        runtime_generation: nextGen,
        provider_id: st.providerId,
      };
      st.statusEntry = {
        ...st.statusEntry,
        runtime_ref: rtRef,
        binding: { state: 'verified', conversation_ref: st.conversationRef, confidence: 'authoritative', source: 'managed_handshake' },
        state: 'idle',
        waiting_reason: null,
        control_mode: 'native_managed',
        control_transport: requested as RuntimeStatusEntryV2['control_transport'],
        revision: st.statusEntry.revision + 1,
        capabilities: makeCaps(),
      };
      return {
        contract_version: 2,
        receipt: makeReceipt(env.request_id, 'enter_new', st, { executionOutcome: 'succeeded' }),
        runtime_ref: rtRef,
        binding: st.statusEntry.binding,
        control_mode: 'native_managed',
        control_transport: requested,
      };
    },
    [exitV2.WIRE]: () => {
      store.callCounts.exit += 1;
      const env = payload.envelope as { request_id: string; session_ref: { session: string } };
      const st = store.bySession(env.session_ref.session);
      st.statusEntry = {
        ...st.statusEntry,
        runtime_ref: null,
        binding: { state: 'unbound', reason: 'no running provider process in session' },
        state: 'offline',
        waiting_reason: null,
        control_mode: 'unknown',
        control_transport: null,
        revision: st.statusEntry.revision + 1,
        capabilities: makeCaps({
          submit_text: { availability: 'blocked', reason_code: 'runtime_not_running', reason_detail: 'Runtime exited; shell preserved.' },
          cancel: { availability: 'blocked', reason_code: 'runtime_not_running' },
          exit: { availability: 'blocked', reason_code: 'runtime_not_running' },
          permission_respond: { availability: 'blocked', reason_code: 'runtime_not_running' },
        }),
      };
      return {
        contract_version: 2,
        receipt: makeReceipt(env.request_id, 'exit', st, { executionOutcome: 'succeeded' }),
        session_preserved: true,
      };
    },
  };
  return handlers[wire] ? handlers[wire]() : { contract_version: 1 };
}

function emitPermissionOnSession(
  st: SessionState,
  actionDescription: string,
  options: EmitPermissionOptions,
): void {
  const permRef = options.permissionRef ?? `perm-${st.sessionName}-${st.seq + 1}`;
  const isFallback = Boolean(options.readOnlyFallback);
  const effectiveTransport = options.controlTransport ?? st.statusEntry.control_transport;
  const isHeadless =
    effectiveTransport === 'native_acp' || effectiveTransport === 'native_stream_json';
  const perm: PermissionRequest = {
    permission_ref: permRef,
    session_ref: { agent_id: AGENT_ID, session: st.sessionName, session_instance_id: st.instanceId },
    session_instance_id: st.instanceId,
    runtime_generation: st.runtimeGeneration,
    conversation_ref: st.conversationRef,
    provider_id: st.providerId,
    action_kind:
      options.actionKind ??
      (isFallback ? (isHeadless ? 'headless_permission_unavailable' : 'native_terminal_prompt') : 'command'),
    action_description: actionDescription,
    parameters: options.parameters ?? [{ key: 'command', value_preview: 'npm test', value_kind: 'command', truncated: false, redacted: false }],
    choices: isFallback
      ? []
      : [
          { choice_id: 'allow_once', label: 'Allow once', decision_kind: 'allow_once', is_destructive: false },
          { choice_id: 'deny', label: 'Deny', decision_kind: 'deny', is_destructive: false },
        ],
    revision: 1,
    created_at_ms: Date.now(),
    outcome: 'pending',
    read_only_fallback: isFallback,
    ...(options.nativeDetailSummary ? { native_detail_summary: options.nativeDetailSummary } : {}),
  };
  if (options.controlTransport) {
    st.statusEntry = { ...st.statusEntry, control_transport: options.controlTransport };
  }
  st.permissions = [...st.permissions, perm];
  st.events.push({ epoch: st.epoch, seq: ++st.seq, occurred_at_ms: Date.now(), payload: { event_kind: 'permission_requested', permission: perm } });
  if (options.syncAttention && window.nessionFixtureSessionAttention) {
    const sessionId = `${AGENT_ID}:${st.sessionName}`;
    window.nessionFixtureSessionAttention.addUrgentRequest(
      sessionId,
      `${st.providerId}:perm:${permRef}`,
      `${st.providerLabel} permission required`,
      { reference: permRef, providerId: st.providerId, instanceId: st.instanceId, summary: actionDescription },
    );
    if (options.emitPairedRuntimeWait) {
      window.nessionFixtureSessionAttention.addUrgentRequest(
        sessionId,
        `${st.providerId}:permission_required`,
        `${st.providerId} requires attention (permission_required)`,
        { providerId: st.providerId, instanceId: st.instanceId, summary: 'Runtime is waiting on permission_required' },
      );
    }
  }
}

function buildFixtureControl(store: FixtureStore, setOffline: (offline: boolean) => void): FixtureCodingAgentControl {
  return {
    emitStreamDelta(sessionName, textDelta) {
      const st = store.bySession(sessionName);
      const streamId = `${st.sessionName}-stream`;
      const idx = st.records.findIndex((r) => r.message_id === streamId);
      if (idx === -1) {
        const rec: MessageRecordV3 = { message_id: streamId, id_provenance: 'native_stable_uid', revision: 1, source_order: 50, created_at_ms: Date.now(), role: 'assistant', actor: 'agent', blocks: [{ kind: 'text', block_id: 'bs-0', format: 'markdown', text: textDelta, bounds: BOUNDS }], retracted: false };
        st.records = [...st.records, rec];
        st.events.push({ epoch: st.epoch, seq: ++st.seq, occurred_at_ms: Date.now(), payload: { event_kind: 'record_upsert', record: rec } });
        return;
      }
      const prev = st.records[idx];
      const nextRev = prev.revision + 1;
      const updated: MessageRecordV3 = { ...prev, revision: nextRev, blocks: prev.blocks.map((b) => (b.kind === 'text' && b.block_id === 'bs-0' ? { ...b, text: b.text + textDelta } : b)) };
      st.records = [...st.records.slice(0, idx), updated, ...st.records.slice(idx + 1)];
      st.events.push({ epoch: st.epoch, seq: ++st.seq, occurred_at_ms: Date.now(), payload: { event_kind: 'content_delta', message_id: streamId, block_id: 'bs-0', base_revision: prev.revision, new_revision: nextRev, byte_offset: 0, text_delta: textDelta } });
    },
    emitRunningTool(sessionName, callRef, name, command) {
      const st = store.bySession(sessionName);
      const rec: MessageRecordV3 = { message_id: `${st.sessionName}-tool-${callRef}`, id_provenance: 'native_stable_uid', revision: 1, source_order: 45, created_at_ms: Date.now(), role: 'assistant', actor: 'agent', blocks: [{ kind: 'tool_call', block_id: `tc-${callRef}`, call_ref: callRef, name, parameters: [{ key: 'command', value_preview: command, value_kind: 'command', truncated: false, redacted: false }], bounds: BOUNDS, native_paired: false }], retracted: false };
      st.records = [...st.records, rec];
      st.statusEntry = { ...st.statusEntry, state: 'working' };
      st.events.push(
        { epoch: st.epoch, seq: ++st.seq, occurred_at_ms: Date.now(), payload: { event_kind: 'record_upsert', record: rec } },
        { epoch: st.epoch, seq: ++st.seq, occurred_at_ms: Date.now(), payload: { event_kind: 'turn_activity', state: 'working' } },
      );
    },
    emitTurnSettled(sessionName) {
      const st = store.bySession(sessionName);
      st.statusEntry = { ...st.statusEntry, state: 'idle' };
      st.events.push({ epoch: st.epoch, seq: ++st.seq, occurred_at_ms: Date.now(), payload: { event_kind: 'turn_activity', state: 'idle' } });
    },
    emitPermission(sessionName, actionDescription = 'Execute npm test in workspace', options = {}) {
      emitPermissionOnSession(store.bySession(sessionName), actionDescription, options);
    },
    setWaitingStartupPrompt(sessionName, reason = 'startup_prompt') {
      const st = store.bySession(sessionName);
      const nextCaps = makeCaps({
        submit_text: { availability: 'blocked', reason_code: 'runtime_waiting_permission', reason_detail: 'Waiting for startup prompt confirmation in Terminal.' },
      });
      st.statusEntry = { ...st.statusEntry, state: 'waiting_input', waiting_reason: reason, capabilities: nextCaps };
      st.events.push({ epoch: st.epoch, seq: ++st.seq, occurred_at_ms: Date.now(), payload: { event_kind: 'turn_activity', state: 'waiting_input', waiting_reason: reason } });
    },
    revokeControl(sessionName, reason = 'Manual CLI session is observe-only. Return to Terminal to interact.') {
      const st = store.bySession(sessionName);
      const nextCaps = makeCaps({
        submit_text: { availability: 'blocked', reason_code: 'manual_observe_only', reason_detail: reason },
        cancel: { availability: 'blocked', reason_code: 'manual_observe_only', reason_detail: reason },
        permission_respond: { availability: 'blocked', reason_code: 'manual_observe_only', reason_detail: reason },
      });
      st.statusEntry = {
        ...st.statusEntry,
        control_mode: 'manual_observe_only',
        control_transport: 'observation_only',
        capabilities: nextCaps,
      };
      st.events.push({ epoch: st.epoch, seq: ++st.seq, occurred_at_ms: Date.now(), payload: { event_kind: 'capability_changed', capabilities: nextCaps, generation: st.seq } });
    },
    setOffline,
    expireCursor(sessionName) {
      const st = store.bySession(sessionName);
      st.epoch = `ep-${st.sessionName}-${Date.now()}`;
      st.seq = 1;
      st.cursorExpired = true;
      st.events = [];
    },
    failNextSubmitIndeterminate(sessionName, acceptedOnLookup = true) {
      const st = store.bySession(sessionName);
      st.failNextSubmitIndeterminate = true;
      st.receiptAcceptedOnLookup = acceptedOnLookup;
    },
    failNextPermissionIndeterminate(sessionName, resolvedOnLookup = true) {
      const st = store.bySession(sessionName);
      st.failNextPermissionIndeterminate = true;
      st.permissionResolvedOnLookup = resolvedOnLookup;
    },
    getCallCounts: () => ({ ...store.callCounts }),
  };
}

export function installFixtureCodingAgentSurface(agents: Agent[]): () => void {
  const protocols = new ProtocolDirectory();
  protocols.publish(new Map(agents.map((agent) => [agent.agent_id, agent.protocols ?? null])));

  const states = new Map<string, SessionState>([
    ['claude-refactor', makeInitialSessionState({ sessionName: 'claude-refactor', instanceId: 'inst-claude-1', providerId: 'claude-code', providerLabel: 'Claude Code', conversationId: 'claude-7f2', storageScopeId: 'scope-claude', runtimeGeneration: 1 })],
    ['codex-tests', makeInitialSessionState({ sessionName: 'codex-tests', instanceId: 'inst-codex-2', providerId: 'codex', providerLabel: 'Codex', conversationId: 'thread-c18', storageScopeId: 'scope-codex', runtimeGeneration: 2 })],
    ['agy-protocol', makeInitialSessionState({ sessionName: 'agy-protocol', instanceId: 'inst-agy-3', providerId: 'agy', providerLabel: 'Antigravity CLI', conversationId: 'agy-a32', storageScopeId: 'scope-agy', runtimeGeneration: 3 })],
  ]);

  const store: FixtureStore = {
    states,
    callCounts: { enter: 0, exit: 0, submit: 0, cancel: 0, permissionRespond: 0, receipt: 0, messages: 0, changes: 0 },
    bySession: (name) => states.get(name) ?? states.get('claude-refactor')!,
    byConvRef: (ref) => [...states.values()].find((s) => s.conversationRef.provider_conversation_id === ref.provider_conversation_id) ?? states.get('claude-refactor')!,
  };

  let connectionState: ConnectionState = 'connected';
  const listeners = new Set<(state: ConnectionState) => void>();
  const surface: PluginSurface = {
    get connectionState() {
      return connectionState;
    },
    protocols,
    request: async <T,>(wire: string, payload: Record<string, unknown>): Promise<T> => {
      if (connectionState !== 'connected') {
        throw new Error('WebSocket disconnected');
      }
      return dispatchFixtureRequest(store, wire, payload) as T;
    },
    send: () => {},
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
  window.fixtureCodingAgent = buildFixtureControl(store, (offline) => {
    connectionState = offline ? 'disconnected' : 'connected';
    for (const listener of listeners) {
      listener(connectionState);
    }
  });
  return () => {
    delete window.fixtureCodingAgent;
    uninstall();
  };
}
