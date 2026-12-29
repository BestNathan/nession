import type {
  CodingAgentEvent,
  PermissionRequest,
} from '@/generated/protocol/coding-agent/agent-coding-agent-changes/v1';
import type {
  ConversationCoverage,
  ConversationSnapshotV3,
  ConversationSummaryV3,
  MessageRecordV3,
  OperationCapability,
  ResetReason,
} from '@/generated/protocol/coding-agent/agent-coding-agent-messages/v3';
import type { ProviderInfoV3 } from '@/generated/protocol/coding-agent/agent-coding-agent-providers/v3';
import type {
  CodingAgentConversationRef,
  CodingAgentOperation,
  CodingAgentSessionRef,
  RuntimeStatusEntryV2,
} from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';
import type { ReceiptLookupResponseV1 } from '@/generated/protocol/coding-agent/agent-coding-agent-receipt/v1';

export type PendingCommandState = 'sending' | 'indeterminate' | 'reconciling' | 'refused';

export interface PendingCommand {
  requestId: string;
  idempotencyKey: string;
  operation: CodingAgentOperation;
  promptText?: string;
  state: PendingCommandState;
  error?: string;
}

export interface NativeNotice {
  kind: 'info' | 'warning' | 'reset' | 'offline';
  message: string;
}

export interface NativeWorkspaceState {
  sessionKey: string;
  sessionRef: CodingAgentSessionRef;
  sessionInstanceId: string | null;
  statusEntry: RuntimeStatusEntryV2 | null;
  providers: ProviderInfoV3[];
  viewMode: 'bound' | 'history';
  activeConversationRef: CodingAgentConversationRef | null;
  snapshotEpoch: string | null;
  sourceGeneration: string | null;
  watermarkSeq: number;
  snapshotRevision: number;
  capabilityGeneration: number;
  records: MessageRecordV3[];
  olderCursor: string | null;
  hasOlder: boolean;
  coverage: ConversationCoverage | null;
  permissions: PermissionRequest[];
  inFlightPermissions: string[];
  pendingPermissionReceipts: Record<string, { requestId: string; choiceId: string }>;
  pendingCommand: PendingCommand | null;
  connectionOnline: boolean;
  notice: NativeNotice | null;
  needsSnapshotReset: boolean;
  resetReason: ResetReason | null;
  conversations: ConversationSummaryV3[];
  loading: boolean;
  loadingOlder: boolean;
  loadError: string | null;
  olderError: string | null;
  readState: 'ready' | 'not_found' | 'unavailable' | 'error' | null;
  subscriptionId: string | null;
  replayCursor: string | null;
  activeStreamMessageId: string | null;
}

const RESET_REASON_LABELS: Record<ResetReason, string> = {
  source_replaced: 'Conversation source changed; transcript was refreshed from a new snapshot.',
  compacted_or_rewritten: 'Conversation history was compacted; transcript was refreshed from a new snapshot.',
  cursor_expired: 'Replay cursor expired; transcript was reset from a fresh snapshot.',
  epoch_changed: 'Event stream epoch changed; transcript was reset from a fresh snapshot.',
  authorization_changed: 'Authorization changed; transcript was refreshed from a fresh snapshot.',
  buffer_overflow: 'Event buffer overflowed; transcript was reset from a fresh snapshot.',
};

export function describeResetReason(reason: ResetReason | null | undefined): string {
  if (!reason) {
    return 'Transcript was refreshed from a fresh snapshot.';
  }
  return RESET_REASON_LABELS[reason] ?? 'Transcript was refreshed from a fresh snapshot.';
}

export function createInitialNativeState(
  sessionKey: string,
  sessionRef: CodingAgentSessionRef,
  online = true,
): NativeWorkspaceState {
  return {
    sessionKey,
    sessionRef,
    sessionInstanceId: sessionRef.session_instance_id ?? null,
    statusEntry: null,
    providers: [],
    viewMode: 'bound',
    activeConversationRef: null,
    snapshotEpoch: null,
    sourceGeneration: null,
    watermarkSeq: 0,
    snapshotRevision: 0,
    capabilityGeneration: 0,
    records: [],
    olderCursor: null,
    hasOlder: false,
    coverage: null,
    permissions: [],
    inFlightPermissions: [],
    pendingPermissionReceipts: {},
    pendingCommand: null,
    connectionOnline: online,
    notice: online
      ? null
      : {
          kind: 'offline',
          message: 'Disconnected — retaining last known transcript read-only.',
        },
    needsSnapshotReset: false,
    resetReason: null,
    conversations: [],
    loading: false,
    loadingOlder: false,
    loadError: null,
    olderError: null,
    readState: null,
    subscriptionId: null,
    replayCursor: null,
    activeStreamMessageId: null,
  };
}

function mergeRecordsSorted(
  existing: readonly MessageRecordV3[],
  incoming: readonly MessageRecordV3[],
): MessageRecordV3[] {
  const byId = new Map<string, MessageRecordV3>();
  for (const record of existing) {
    byId.set(record.message_id, record);
  }
  for (const record of incoming) {
    const prev = byId.get(record.message_id);
    if (!prev || record.revision >= prev.revision) {
      byId.set(record.message_id, record);
    }
  }
  return [...byId.values()].sort((a, b) => a.source_order - b.source_order);
}

function upsertPermission(
  existing: readonly PermissionRequest[],
  incoming: PermissionRequest,
): PermissionRequest[] {
  const index = existing.findIndex((item) => item.permission_ref === incoming.permission_ref);
  if (index === -1) {
    return [...existing, incoming];
  }
  const prev = existing[index];
  if (incoming.revision < prev.revision) {
    return [...existing];
  }
  const next = [...existing];
  next[index] = incoming;
  return next;
}

function maxCapabilityGeneration(capabilities: readonly OperationCapability[]): number {
  let max = 0;
  for (const cap of capabilities) {
    if (cap.generation > max) {
      max = cap.generation;
    }
  }
  return max;
}

export function applyStatus(
  state: NativeWorkspaceState,
  entry: RuntimeStatusEntryV2,
): NativeWorkspaceState {
  const nextCapGen = maxCapabilityGeneration(entry.capabilities);
  const nextInstanceId =
    entry.runtime_ref?.session_instance_id ?? state.sessionInstanceId;
  const boundConversationRef =
    entry.binding.state === 'verified' ? entry.binding.conversation_ref : null;
  const activeConversationRef =
    state.viewMode === 'bound'
      ? boundConversationRef ?? state.activeConversationRef
      : state.activeConversationRef;
  return {
    ...state,
    sessionInstanceId: nextInstanceId,
    statusEntry: entry,
    capabilityGeneration: Math.max(state.capabilityGeneration, nextCapGen),
    activeConversationRef,
    loadError: null,
  };
}

export function applySnapshot(
  state: NativeWorkspaceState,
  snapshot: ConversationSnapshotV3,
  mode: 'initial' | 'reset' | 'older',
): NativeWorkspaceState {
  if (mode === 'older') {
    return {
      ...state,
      records: mergeRecordsSorted(snapshot.records, state.records),
      olderCursor: snapshot.older_cursor ?? null,
      hasOlder: snapshot.retained_boundary.has_older,
      coverage: snapshot.coverage,
      loadingOlder: false,
      olderError: null,
    };
  }

  const notice: NativeNotice | null =
    mode === 'reset'
      ? {
          kind: 'reset',
          message: describeResetReason(snapshot.reset_reason ?? state.resetReason),
        }
      : state.connectionOnline
        ? null
        : state.notice;

  return {
    ...state,
    activeConversationRef: snapshot.conversation.conversation_ref,
    snapshotEpoch: snapshot.epoch,
    sourceGeneration: snapshot.source_generation,
    watermarkSeq: snapshot.watermark_seq,
    snapshotRevision: snapshot.revision,
    coverage: snapshot.coverage,
    records: [...snapshot.records].sort((a, b) => a.source_order - b.source_order),
    olderCursor: snapshot.older_cursor ?? null,
    hasOlder: snapshot.retained_boundary.has_older,
    needsSnapshotReset: false,
    resetReason: null,
    notice,
    loading: false,
    loadError: null,
    readState: 'ready',
    activeStreamMessageId: null,
  };
}

function applyContentDelta(
  state: NativeWorkspaceState,
  payload: Extract<CodingAgentEvent['payload'], { event_kind: 'content_delta' }>,
): NativeWorkspaceState {
  const targetIndex = state.records.findIndex((record) => record.message_id === payload.message_id);
  if (targetIndex === -1) {
    return requestSnapshotReset(state, 'source_replaced');
  }
  const existing = state.records[targetIndex];
  if (existing.revision >= payload.new_revision) {
    return state;
  }
  if (existing.revision !== payload.base_revision) {
    return requestSnapshotReset(state, 'compacted_or_rewritten');
  }
  let foundBlock = false;
  const updatedBlocks = existing.blocks.map((block) => {
    if (block.kind === 'text' && block.block_id === payload.block_id) {
      foundBlock = true;
      return {
        ...block,
        text: block.text + payload.text_delta,
        bounds: {
          ...block.bounds,
          retained_bytes: block.bounds.retained_bytes + payload.text_delta.length,
        },
      };
    }
    return block;
  });
  if (!foundBlock) {
    return requestSnapshotReset(state, 'source_replaced');
  }
  const nextRecords = [...state.records];
  nextRecords[targetIndex] = { ...existing, revision: payload.new_revision, blocks: updatedBlocks };
  return { ...state, records: nextRecords, activeStreamMessageId: payload.message_id };
}

function applyEventPayload(
  state: NativeWorkspaceState,
  payload: CodingAgentEvent['payload'],
): NativeWorkspaceState {
  switch (payload.event_kind) {
    case 'record_upsert':
      return { ...state, records: mergeRecordsSorted(state.records, [payload.record]) };
    case 'record_retract':
      return {
        ...state,
        records: state.records.map((record) =>
          record.message_id === payload.message_id && payload.revision >= record.revision
            ? { ...record, retracted: true, revision: payload.revision }
            : record,
        ),
      };
    case 'content_delta':
      return applyContentDelta(state, payload);
    case 'turn_activity':
      return {
        ...state,
        activeStreamMessageId: payload.state === 'working' ? state.activeStreamMessageId : null,
        statusEntry: state.statusEntry
          ? {
              ...state.statusEntry,
              state: payload.state,
              active_turn: payload.turn_ref ?? null,
              waiting_reason: payload.waiting_reason ?? null,
            }
          : null,
      };
    case 'capability_changed':
      return payload.generation >= state.capabilityGeneration
        ? {
            ...state,
            capabilityGeneration: payload.generation,
            statusEntry: state.statusEntry
              ? { ...state.statusEntry, capabilities: payload.capabilities }
              : null,
          }
        : state;
    case 'permission_requested':
      return { ...state, permissions: upsertPermission(state.permissions, payload.permission) };
    case 'permission_resolved':
      return {
        ...state,
        permissions: state.permissions.map((perm) =>
          perm.permission_ref === payload.permission_ref && payload.revision >= perm.revision
            ? {
                ...perm,
                revision: payload.revision,
                outcome: payload.outcome,
                resolved_choice_id: payload.resolved_choice_id ?? perm.resolved_choice_id,
                winner_request_id: payload.winner_request_id ?? perm.winner_request_id,
              }
            : perm,
        ),
        inFlightPermissions: state.inFlightPermissions.filter((ref) => ref !== payload.permission_ref),
      };
    case 'binding_changed':
      return state.statusEntry
        ? {
            ...state,
            statusEntry: {
              ...state.statusEntry,
              binding: payload.binding,
              runtime_ref: state.statusEntry.runtime_ref
                ? { ...state.statusEntry.runtime_ref, runtime_generation: payload.runtime_generation }
                : state.statusEntry.runtime_ref,
            },
          }
        : state;
    default:
      return state;
  }
}

function applySingleEvent(
  state: NativeWorkspaceState,
  event: CodingAgentEvent,
): NativeWorkspaceState {
  if (event.payload.event_kind === 'stream_reset') {
    return {
      ...state,
      needsSnapshotReset: event.payload.requires_fresh_snapshot,
      resetReason: event.payload.reason,
      notice: { kind: 'reset', message: describeResetReason(event.payload.reason) },
    };
  }
  if (state.snapshotEpoch !== null && event.epoch !== state.snapshotEpoch) {
    return requestSnapshotReset(state, 'epoch_changed');
  }
  if (event.seq <= state.watermarkSeq) {
    return state;
  }
  if (state.watermarkSeq > 0 && event.seq > state.watermarkSeq + 1) {
    return requestSnapshotReset(state, 'cursor_expired');
  }
  return applyEventPayload(
    { ...state, snapshotEpoch: state.snapshotEpoch ?? event.epoch, watermarkSeq: event.seq },
    event.payload,
  );
}

export function applyEvents(
  state: NativeWorkspaceState,
  events: readonly CodingAgentEvent[],
): NativeWorkspaceState {
  if (events.length === 0) {
    return state;
  }
  const ordered = [...events].sort((a, b) => a.seq - b.seq);
  let next = state;
  for (const event of ordered) {
    next = applySingleEvent(next, event);
    if (next.needsSnapshotReset) {
      break;
    }
  }
  return next;
}

export interface UnknownPermissionDetails {
  permissionRef: string;
  requestId: string;
  choiceId: string;
  message: string;
}

export function markPermissionUnknown(
  state: NativeWorkspaceState,
  details: UnknownPermissionDetails,
): NativeWorkspaceState {
  const { permissionRef, requestId, choiceId, message } = details;
  return {
    ...state,
    inFlightPermissions: state.inFlightPermissions.filter((id) => id !== permissionRef),
    pendingPermissionReceipts: {
      ...state.pendingPermissionReceipts,
      [permissionRef]: { requestId, choiceId },
    },
    permissions: state.permissions.map((perm) =>
      perm.permission_ref === permissionRef
        ? { ...perm, outcome: 'unknown' as const }
        : perm,
    ),
    notice: { kind: 'warning', message },
  };
}

export function clearPermissionReceipt(
  state: NativeWorkspaceState,
  permissionRef: string,
): NativeWorkspaceState {
  if (!(permissionRef in state.pendingPermissionReceipts)) {
    return state;
  }
  const next = { ...state.pendingPermissionReceipts };
  delete next[permissionRef];
  return { ...state, pendingPermissionReceipts: next };
}

export function applyPermissions(
  state: NativeWorkspaceState,
  items: readonly PermissionRequest[],
): NativeWorkspaceState {
  let permissions = state.permissions;
  let pendingPermissionReceipts = state.pendingPermissionReceipts;
  for (const item of items) {
    const prev = permissions.find((p) => p.permission_ref === item.permission_ref);
    // Preserve local `unknown` when a stale `pending` poll arrives before
    // explicit reconciliation settles the in-flight receipt (#5755).
    if (
      prev?.outcome === 'unknown' &&
      item.outcome === 'pending' &&
      item.permission_ref in pendingPermissionReceipts &&
      item.revision <= prev.revision
    ) {
      continue;
    }
    permissions = upsertPermission(permissions, item);
    if (
      item.outcome === 'resolved' ||
      item.outcome === 'expired'
    ) {
      if (item.permission_ref in pendingPermissionReceipts) {
        pendingPermissionReceipts = { ...pendingPermissionReceipts };
        delete pendingPermissionReceipts[item.permission_ref];
      }
    }
  }
  return {
    ...state,
    permissions,
    pendingPermissionReceipts,
  };
}

export function markDisconnected(state: NativeWorkspaceState): NativeWorkspaceState {
  const pendingCommand =
    state.pendingCommand && state.pendingCommand.state === 'sending'
      ? {
          ...state.pendingCommand,
          state: 'indeterminate' as const,
          error: 'Connection lost before confirmation. Check receipt before resending.',
        }
      : state.pendingCommand;
  return {
    ...state,
    connectionOnline: false,
    pendingCommand,
    notice: {
      kind: 'offline',
      message: 'Disconnected — retaining last known transcript read-only. Mutations disabled.',
    },
  };
}

export function markReconnected(state: NativeWorkspaceState): NativeWorkspaceState {
  return {
    ...state,
    connectionOnline: true,
    notice:
      state.notice?.kind === 'offline'
        ? null
        : state.notice,
  };
}

export function reconcileReceiptResult(
  state: NativeWorkspaceState,
  lookup: ReceiptLookupResponseV1,
): NativeWorkspaceState {
  if (!state.pendingCommand) {
    return state;
  }
  if (!lookup.found || !lookup.receipt) {
    return {
      ...state,
      pendingCommand: {
        ...state.pendingCommand,
        state: 'indeterminate',
        error:
          'No durable receipt found yet. Message was NOT automatically resubmitted.',
      },
      notice: {
        kind: 'warning',
        message: 'Previous send receipt was not found. It was not automatically resubmitted.',
      },
    };
  }
  const { receipt } = lookup;
  if (receipt.native_submit === 'accepted' || receipt.execution_outcome === 'succeeded') {
    return {
      ...state,
      pendingCommand: null,
      notice: {
        kind: 'info',
        message: 'Previous send was confirmed accepted without resubmitting.',
      },
    };
  }
  if (receipt.transport_ack === 'rejected' || receipt.native_submit === 'rejected') {
    return {
      ...state,
      pendingCommand: {
        ...state.pendingCommand,
        state: 'refused',
        error: receipt.error?.message ?? 'Previous send was refused.',
      },
      notice: {
        kind: 'warning',
        message: receipt.error?.message ?? 'Previous send was refused.',
      },
    };
  }
  return {
    ...state,
    pendingCommand: {
      ...state.pendingCommand,
      state: 'indeterminate',
      error:
        receipt.error?.message ??
        'Send outcome is still indeterminate. Do not blindly resubmit.',
    },
    notice: {
      kind: 'warning',
      message:
        'Send outcome is still indeterminate. It was not automatically resubmitted.',
    },
  };
}

export function requestSnapshotReset(
  state: NativeWorkspaceState,
  reason: ResetReason | null,
): NativeWorkspaceState {
  return {
    ...state,
    needsSnapshotReset: true,
    resetReason: reason,
    notice: {
      kind: 'reset',
      message: describeResetReason(reason),
    },
  };
}
