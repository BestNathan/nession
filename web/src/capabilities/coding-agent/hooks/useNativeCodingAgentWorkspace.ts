import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  merging,
  type AIConversationItem,
  type AIConversationSnapshot,
} from '@/shared/ai-conversation';
import type { WorkspaceContext } from '@/app/workspace/workspaceContext';
import type {
  CodingAgentConversationRef,
  CodingAgentOperation,
  CodingAgentSessionRef,
  ControlTransport,
  RuntimeStatusEntryV2,
} from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';
import type { PermissionRequest } from '@/generated/protocol/coding-agent/agent-coding-agent-permissions/v1';
import type { CommandEnvelope } from '@/generated/protocol/coding-agent/agent-coding-agent-submit/v2';
import { codingAgentApi, CodingAgentRefusal } from '../CodingAgentPlugin';
import { agentSupportsUnifiedCodingAgent } from '../identity';
import { isOperationAvailable, providerDisplayName } from '../model/capabilities';
import {
  conversationRefKey,
  projectConversationSummary,
  projectSnapshotRecordsToItems,
} from '../model/projection';
import {
  applyEvents,
  applyPermissions,
  applySnapshot,
  applyStatus,
  clearPermissionReceipt,
  createInitialNativeState,
  markDisconnected,
  markPermissionUnknown,
  markReconnected,
  reconcileReceiptResult,
  requestSnapshotReset,
  type NativeWorkspaceState,
} from '../model/streamReducer';
import {
  buildNativeSessionKey,
  getCachedNativeState,
  setCachedNativeState,
} from '../state/nativeWorkspaceStore';

const CHANGES_POLL_INTERVAL_MS = 1500;

function makeRequestId(prefix: string): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return `${prefix}-${crypto.randomUUID()}`;
  }
  return `${prefix}-${Date.now()}-${Math.random().toString(16).slice(2, 10)}`;
}

function buildSessionRef(
  agentId: string,
  sessionName: string,
  instanceId?: string | null,
): CodingAgentSessionRef {
  return {
    agent_id: agentId,
    session: sessionName,
    ...(instanceId ? { session_instance_id: instanceId } : {}),
  };
}

function isTransportDisconnectError(error: unknown): boolean {
  if (error instanceof CodingAgentRefusal) {
    return false;
  }
  const message = error instanceof Error ? error.message.toLowerCase() : String(error).toLowerCase();
  return (
    message.includes('disconnect') ||
    message.includes('no connection') ||
    message.includes('closed') ||
    message.includes('timeout') ||
    message.includes('network')
  );
}

function errorMessageOf(error: unknown): string {
  return error instanceof Error ? error.message : 'Request failed';
}

function pickPrimaryStatusEntry(
  entries: readonly RuntimeStatusEntryV2[],
  sessionProvider?: string | null,
): RuntimeStatusEntryV2 | null {
  if (entries.length === 0) {
    return null;
  }
  if (sessionProvider) {
    const matched = entries.find((entry) => entry.provider_id === sessionProvider);
    if (matched) {
      return matched;
    }
  }
  return (
    entries.find((entry) => entry.binding.state === 'verified') ??
    entries.find((entry) => entry.control_mode === 'native_managed') ??
    entries[0]
  );
}

function normalizeProviderId(
  provider: string | null | undefined,
  foregroundCommand: string | null | undefined,
): string | null {
  if (provider === 'claude' || provider === 'claude-code') {
    return 'claude-code';
  }
  if (provider === 'codex' || provider === 'agy') {
    return provider;
  }
  const cmd = foregroundCommand?.toLowerCase() ?? '';
  if (cmd === 'claude' || cmd === 'claude.exe') {
    return 'claude-code';
  }
  if (cmd === 'codex' || cmd === 'codex.exe') {
    return 'codex';
  }
  if (cmd === 'agy' || cmd === 'agy.exe') {
    return 'agy';
  }
  return null;
}

interface SessionTarget {
  expectedKey: string;
  agentId: string;
  sessionName: string;
  sessionRef: CodingAgentSessionRef;
  sessionProviderHint: string | null;
}

interface SyncHelpers {
  isCurrent: (expectedKey: string) => boolean;
  commit: (updater: (prev: NativeWorkspaceState) => NativeWorkspaceState) => void;
  getState: () => NativeWorkspaceState;
}

async function fetchSnapshotAndPermissions(
  target: SessionTarget,
  convRef: CodingAgentConversationRef,
  mode: 'initial' | 'reset',
  helpers: SyncHelpers,
): Promise<void> {
  const [msgRes, permRes] = await Promise.all([
    codingAgentApi.messagesV3({ agent_id: target.agentId, conversation_ref: convRef }),
    codingAgentApi.permissionsV1({
      agent_id: target.agentId,
      session_ref: target.sessionRef,
      provider_id: convRef.scope.provider_id,
      conversation_ref: convRef,
      include_resolved: true,
    }),
  ]);
  if (!helpers.isCurrent(target.expectedKey)) {
    return;
  }
  helpers.commit((prev) =>
    applyPermissions(applySnapshot(prev, msgRes.snapshot, mode), permRes.items),
  );
  try {
    const sub = await codingAgentApi.eventsSubscribeV1({
      agent_id: target.agentId,
      action: 'subscribe',
      scope: { scope_kind: 'conversation', conversation_ref: convRef },
      after_epoch: msgRes.snapshot.epoch,
      after_seq: msgRes.snapshot.watermark_seq,
    });
    if (!helpers.isCurrent(target.expectedKey)) {
      return;
    }
    if (sub.reset_required) {
      helpers.commit((prev) => requestSnapshotReset(prev, sub.reset_reason ?? 'cursor_expired'));
      return;
    }
    helpers.commit((prev) => ({
      ...applyEvents(prev, sub.buffered_events),
      subscriptionId: sub.subscription_id,
      replayCursor: sub.replay_cursor ?? prev.replayCursor,
    }));
  } catch {
    // Subscription is best-effort alongside changesV1 polling.
  }
}

async function replayChangesOrReset(
  target: SessionTarget,
  convRef: CodingAgentConversationRef,
  helpers: SyncHelpers,
): Promise<void> {
  const current = helpers.getState();
  const changes = await codingAgentApi.changesV1({
    agent_id: target.agentId,
    scope: { scope_kind: 'conversation', conversation_ref: convRef },
    after_epoch: current.snapshotEpoch!,
    after_seq: current.watermarkSeq,
    cursor: current.replayCursor,
  });
  if (!helpers.isCurrent(target.expectedKey)) {
    return;
  }
  if (changes.requires_fresh_snapshot || changes.epoch !== current.snapshotEpoch) {
    helpers.commit((prev) => requestSnapshotReset(prev, changes.reset_reason ?? 'cursor_expired'));
    await fetchSnapshotAndPermissions(target, convRef, 'reset', helpers);
    return;
  }
  if (changes.events.length > 0) {
    helpers.commit((prev) => ({
      ...applyEvents(prev, changes.events),
      replayCursor: changes.next_cursor ?? prev.replayCursor,
    }));
  }
  const permRes = await codingAgentApi.permissionsV1({
    agent_id: target.agentId,
    session_ref: target.sessionRef,
    provider_id: convRef.scope.provider_id,
    conversation_ref: convRef,
    include_resolved: true,
  });
  if (helpers.isCurrent(target.expectedKey)) {
    helpers.commit((prev) => applyPermissions(prev, permRes.items));
  }
}

async function reconcilePendingReceiptCall(
  target: SessionTarget,
  helpers: SyncHelpers,
): Promise<void> {
  const pending = helpers.getState().pendingCommand;
  if (!pending || pending.state === 'refused') {
    return;
  }
  helpers.commit((prev) =>
    prev.pendingCommand ? { ...prev, pendingCommand: { ...prev.pendingCommand, state: 'reconciling' } } : prev,
  );
  try {
    const lookup = await codingAgentApi.receiptV1({
      agent_id: target.agentId,
      session_ref: target.sessionRef,
      operation_request_id: pending.requestId,
      operation: pending.operation,
    });
    if (helpers.isCurrent(target.expectedKey)) {
      helpers.commit((prev) => reconcileReceiptResult(prev, lookup));
    }
  } catch (error) {
    if (!helpers.isCurrent(target.expectedKey)) {
      return;
    }
    if (isTransportDisconnectError(error)) {
      helpers.commit(markDisconnected);
      return;
    }
    helpers.commit((prev) =>
      prev.pendingCommand
        ? { ...prev, pendingCommand: { ...prev.pendingCommand, state: 'indeterminate', error: errorMessageOf(error) } }
        : prev,
    );
  }
}

async function syncConversationReadOnly(
  target: SessionTarget,
  entry: RuntimeStatusEntryV2 | null,
  forceReset: boolean,
  helpers: SyncHelpers,
): Promise<void> {
  const current = helpers.getState();
  const targetConvRef =
    current.viewMode === 'history'
      ? current.activeConversationRef
      : entry?.binding.state === 'verified'
        ? entry.binding.conversation_ref
        : current.activeConversationRef;
  if (!targetConvRef) {
    const providerId = entry?.provider_id ?? target.sessionProviderHint;
    if (!providerId) {
      helpers.commit((prev) => ({ ...prev, loading: false }));
      return;
    }
    const [listRes, permRes] = await Promise.all([
      codingAgentApi.conversationsV3({
        agent_id: target.agentId,
        provider_id: providerId,
        session_ref: target.sessionRef,
      }),
      codingAgentApi.permissionsV1({
        agent_id: target.agentId,
        session_ref: target.sessionRef,
        provider_id: providerId,
        include_resolved: true,
      }),
    ]);
    if (helpers.isCurrent(target.expectedKey)) {
      helpers.commit((prev) =>
        applyPermissions(
          { ...prev, conversations: listRes.items, loading: false, readState: 'ready' },
          permRes.items,
        ),
      );
    }
    return;
  }
  const changedConv =
    current.activeConversationRef !== null &&
    conversationRefKey(current.activeConversationRef) !== conversationRefKey(targetConvRef);
  const shouldReset =
    forceReset || current.needsSnapshotReset || current.snapshotEpoch === null || current.records.length === 0 || changedConv;
  if (shouldReset) {
    await fetchSnapshotAndPermissions(
      target,
      targetConvRef,
      current.needsSnapshotReset || forceReset ? 'reset' : 'initial',
      helpers,
    );
    return;
  }
  await replayChangesOrReset(target, targetConvRef, helpers);
}

async function runReadOnlyRefresh(
  target: SessionTarget,
  forceReset: boolean,
  helpers: SyncHelpers,
): Promise<void> {
  if (codingAgentApi.connectionState() !== 'connected') {
    helpers.commit(markDisconnected);
    return;
  }
  if (helpers.getState().records.length === 0) {
    helpers.commit((prev) => ({ ...prev, loading: true, loadError: null }));
  }
  try {
    const [providersRes, statusRes] = await Promise.all([
      codingAgentApi.providersV3({ agent_id: target.agentId }),
      codingAgentApi.statusV2({
        agent_id: target.agentId,
        session_ref: target.sessionRef,
        provider_id: target.sessionProviderHint,
      }),
    ]);
    if (!helpers.isCurrent(target.expectedKey)) {
      return;
    }
    const entry = pickPrimaryStatusEntry(statusRes.entries, target.sessionProviderHint);
    helpers.commit((prev) => {
      const next = { ...prev, providers: providersRes.providers, connectionOnline: true };
      return entry ? applyStatus(next, entry) : { ...next, loading: false, readState: 'unavailable' };
    });
    await syncConversationReadOnly(target, entry, forceReset, helpers);
    if (helpers.getState().pendingCommand?.state === 'indeterminate') {
      await reconcilePendingReceiptCall(target, helpers);
    }
  } catch (error) {
    if (!helpers.isCurrent(target.expectedKey)) {
      return;
    }
    if (isTransportDisconnectError(error)) {
      helpers.commit(markDisconnected);
      return;
    }
    helpers.commit((prev) => ({
      ...prev,
      loading: false,
      loadError: errorMessageOf(error),
      readState: prev.records.length === 0 ? 'error' : prev.readState,
    }));
  }
}

function makeEnvelope(
  target: SessionTarget,
  state: NativeWorkspaceState,
  operation: CodingAgentOperation,
  extra: Partial<CommandEnvelope> = {},
): CommandEnvelope | null {
  const entry = state.statusEntry;
  if (!entry) {
    return null;
  }
  const instanceId = entry.runtime_ref?.session_instance_id ?? state.sessionInstanceId ?? target.sessionRef.session_instance_id;
  if (!instanceId) {
    return null;
  }
  const boundRef = entry.binding.state === 'verified' ? entry.binding.conversation_ref : null;
  return {
    request_id: makeRequestId(operation),
    operation,
    session_ref: buildSessionRef(target.agentId, target.sessionName, instanceId),
    expected_session_instance_id: instanceId,
    provider_id: entry.provider_id,
    expected_runtime_generation: entry.runtime_ref?.runtime_generation ?? null,
    expected_conversation_ref: boundRef,
    expected_turn_ref: entry.active_turn?.turn_id ?? null,
    expected_revision: entry.revision,
    ...extra,
  };
}

function buildConversationSnapshot(
  state: NativeWorkspaceState,
  sessionKey: string,
  items: AIConversationItem[],
  boundKey: string | null,
): AIConversationSnapshot {
  const activeKey = state.activeConversationRef ? conversationRefKey(state.activeConversationRef) : null;
  const activeSummary = state.conversations.find((item) => conversationRefKey(item.conversation_ref) === activeKey);
  return {
    listState: state.conversations.length > 0 ? 'ready' : null,
    conversations: state.conversations.map((summary) =>
      projectConversationSummary(summary, boundKey !== null && conversationRefKey(summary.conversation_ref) === boundKey),
    ),
    bindingId: boundKey,
    openId: activeKey,
    conversationKey: activeKey ? `coding-agent:${sessionKey}:${activeKey}` : null,
    state: state.readState,
    conversation: activeSummary ? projectConversationSummary(activeSummary, boundKey !== null && activeKey === boundKey) : null,
    activity: state.statusEntry?.state === 'working' ? 'active' : state.statusEntry?.state === 'idle' ? 'inactive' : 'unknown',
    items,
    hasMore: state.hasOlder,
    partialTail: state.statusEntry?.state === 'working' && state.activeStreamMessageId !== null,
    skipped: state.coverage?.limits.filtered_count ?? 0,
    listLoading: false,
    threadLoading: state.loading,
    loadingOlder: state.loadingOlder,
    olderError: state.olderError,
    listError: null,
    threadError: state.loadError,
  };
}

async function submitPromptAction(
  target: SessionTarget | null,
  helpers: SyncHelpers,
  text: string,
): Promise<void> {
  const trimmed = text.trim();
  const current = helpers.getState();
  if (!target || !trimmed || !current.connectionOnline || current.viewMode !== 'bound') {
    return;
  }
  const entry = current.statusEntry;
  if (!entry || !isOperationAvailable(entry.capabilities, 'submit_text')) {
    return;
  }
  if (current.pendingCommand?.state === 'indeterminate' || current.pendingCommand?.state === 'sending') {
    return;
  }
  const envelope = makeEnvelope(target, current, 'submit_text');
  if (!envelope) {
    return;
  }
  helpers.commit((prev) => ({
    ...prev,
    pendingCommand: { requestId: envelope.request_id, idempotencyKey: envelope.request_id, operation: 'submit_text', promptText: trimmed, state: 'sending' },
    notice: null,
  }));
  try {
    const res = await codingAgentApi.submitV2({ agent_id: target.agentId, envelope, blocks: [{ block_kind: 'text', text: trimmed }] });
    if (!helpers.isCurrent(target.expectedKey)) {
      return;
    }
    if (res.error?.code === 'indeterminate') {
      helpers.commit((prev) => ({
        ...prev,
        pendingCommand: prev.pendingCommand ? { ...prev.pendingCommand, state: 'indeterminate', error: res.error?.message } : null,
        notice: { kind: 'warning', message: res.error?.message ?? 'Send outcome is indeterminate.' },
      }));
      return;
    }
    if (res.error || res.receipt.transport_ack === 'rejected' || res.receipt.native_submit === 'rejected') {
      const msg = res.error?.message ?? 'Message submission was refused.';
      helpers.commit((prev) => ({
        ...prev,
        pendingCommand: { requestId: envelope.request_id, idempotencyKey: res.receipt.idempotency_key, operation: 'submit_text', promptText: trimmed, state: 'refused', error: msg },
        notice: { kind: 'warning', message: msg },
      }));
      return;
    }
    helpers.commit((prev) => ({
      ...prev,
      pendingCommand: null,
      statusEntry: prev.statusEntry ? { ...prev.statusEntry, state: 'working', active_turn: res.turn_ref ?? prev.statusEntry.active_turn } : prev.statusEntry,
    }));
  } catch (error) {
    if (helpers.isCurrent(target.expectedKey)) {
      helpers.commit((prev) => ({
        ...markDisconnected(prev),
        pendingCommand: prev.pendingCommand ? { ...prev.pendingCommand, state: 'indeterminate', error: errorMessageOf(error) } : null,
      }));
    }
  }
}

async function reconcilePermissionAction(
  target: SessionTarget | null,
  helpers: SyncHelpers,
  permissionRef: string,
): Promise<void> {
  if (!target || codingAgentApi.connectionState() !== 'connected') {
    return;
  }
  const current = helpers.getState();
  const pendingReceipt = current.pendingPermissionReceipts[permissionRef];
  try {
    if (pendingReceipt) {
      const lookup = await codingAgentApi.receiptV1({
        agent_id: target.agentId,
        session_ref: target.sessionRef,
        operation_request_id: pendingReceipt.requestId,
        operation: 'permission_respond',
      });
      if (!helpers.isCurrent(target.expectedKey)) {
        return;
      }
      if (
        lookup.found &&
        lookup.receipt &&
        (lookup.receipt.execution_outcome === 'succeeded' ||
          lookup.receipt.transport_ack === 'rejected' ||
          lookup.receipt.native_submit === 'rejected')
      ) {
        helpers.commit((prev) => clearPermissionReceipt(prev, permissionRef));
      }
    }
    const [statusRes, permRes] = await Promise.all([
      codingAgentApi.statusV2({
        agent_id: target.agentId,
        session_ref: target.sessionRef,
        provider_id: target.sessionProviderHint,
      }),
      codingAgentApi.permissionsV1({
        agent_id: target.agentId,
        session_ref: target.sessionRef,
        provider_id: current.statusEntry?.provider_id ?? target.sessionProviderHint,
        include_resolved: true,
      }),
    ]);
    if (!helpers.isCurrent(target.expectedKey)) {
      return;
    }
    const entry = pickPrimaryStatusEntry(statusRes.entries, target.sessionProviderHint);
    helpers.commit((prev) => {
      const withStatus = entry ? applyStatus(prev, entry) : prev;
      const next = applyPermissions(withStatus, permRes.items);
      const refreshed = next.permissions.find((p) => p.permission_ref === permissionRef);
      const stillUnknown = refreshed?.outcome === 'unknown';
      return {
        ...next,
        notice: stillUnknown
          ? { kind: 'warning', message: 'Permission outcome is still unconfirmed. It was not automatically resent.' }
          : { kind: 'info', message: 'Permission state reconciled without resending.' },
      };
    });
  } catch (error) {
    if (helpers.isCurrent(target.expectedKey)) {
      helpers.commit((prev) =>
        isTransportDisconnectError(error)
          ? markDisconnected(prev)
          : { ...prev, notice: { kind: 'warning', message: errorMessageOf(error) } },
      );
    }
  }
}

async function respondPermissionAction(
  target: SessionTarget | null,
  helpers: SyncHelpers,
  permissionRef: string,
  choiceId: string,
): Promise<void> {
  const current = helpers.getState();
  if (!target || !current.connectionOnline || !current.statusEntry || !isOperationAvailable(current.statusEntry.capabilities, 'permission_respond')) {
    return;
  }
  if (current.inFlightPermissions.includes(permissionRef)) {
    return;
  }
  const permission = current.permissions.find((p) => p.permission_ref === permissionRef);
  if (!permission || permission.outcome !== 'pending' || permission.read_only_fallback) {
    return;
  }
  const envelope = makeEnvelope(target, current, 'permission_respond', { expected_permission_ref: permissionRef, expected_revision: permission.revision });
  if (!envelope) {
    return;
  }
  helpers.commit((prev) => ({ ...prev, inFlightPermissions: [...prev.inFlightPermissions, permissionRef] }));
  try {
    const res = await codingAgentApi.permissionRespondV1({ agent_id: target.agentId, envelope, permission_ref: permissionRef, choice_id: choiceId });
    if (!helpers.isCurrent(target.expectedKey)) {
      return;
    }
    if (res.error?.code === 'indeterminate' || res.receipt.execution_outcome === 'unknown') {
      helpers.commit((prev) =>
        markPermissionUnknown(prev, {
          permissionRef,
          requestId: envelope.request_id,
          choiceId,
          message: res.error?.message ?? 'Permission decision outcome is unconfirmed; reconcile before retrying.',
        }),
      );
      return;
    }
    helpers.commit((prev) => ({
      ...clearPermissionReceipt(prev, permissionRef),
      inFlightPermissions: prev.inFlightPermissions.filter((id) => id !== permissionRef),
      permissions: res.permission ? prev.permissions.map((item) => (item.permission_ref === permissionRef ? res.permission! : item)) : prev.permissions,
      ...(res.error ? { notice: { kind: 'warning', message: res.error.message } } : res.already_resolved ? { notice: { kind: 'info', message: 'Permission request was already resolved.' } } : {}),
    }));
  } catch (error) {
    if (helpers.isCurrent(target.expectedKey)) {
      helpers.commit((prev) =>
        markPermissionUnknown(isTransportDisconnectError(error) ? markDisconnected(prev) : prev, {
          permissionRef,
          requestId: envelope.request_id,
          choiceId,
          message: errorMessageOf(error),
        }),
      );
    }
  }
}

async function exitRuntimeAction(
  target: SessionTarget | null,
  helpers: SyncHelpers,
  refresh: (forceReset?: boolean) => Promise<void>,
): Promise<void> {
  const current = helpers.getState();
  if (!target || !current.connectionOnline || !current.statusEntry || !isOperationAvailable(current.statusEntry.capabilities, 'exit')) {
    return;
  }
  const envelope = makeEnvelope(target, current, 'exit');
  if (!envelope) {
    return;
  }
  try {
    const res = await codingAgentApi.exitV2({
      agent_id: target.agentId,
      envelope,
      preserve_session: true,
    });
    if (res.error) {
      helpers.commit((prev) => ({ ...prev, notice: { kind: 'warning', message: res.error!.message } }));
      return;
    }
    await refresh(true);
  } catch (error) {
    helpers.commit((prev) => ({ ...prev, notice: { kind: 'warning', message: errorMessageOf(error) } }));
  }
}

function useNativeMutations(
  target: SessionTarget | null,
  helpers: SyncHelpers,
  setHistoryOpen: (open: boolean) => void,
  refresh: (forceReset?: boolean) => Promise<void>,
) {
  const submitPrompt = useCallback(
    (text: string) => submitPromptAction(target, helpers, text),
    [target, helpers],
  );
  const respondPermission = useCallback(
    (permissionRef: string, choiceId: string) =>
      respondPermissionAction(target, helpers, permissionRef, choiceId),
    [target, helpers],
  );
  const reconcilePermission = useCallback(
    (permissionRef: string) => reconcilePermissionAction(target, helpers, permissionRef),
    [target, helpers],
  );
  const cancelTurn = useCallback(async () => {
    const current = helpers.getState();
    if (!target || !current.connectionOnline || !current.statusEntry || !isOperationAvailable(current.statusEntry.capabilities, 'cancel')) {
      return;
    }
    const envelope = makeEnvelope(target, current, 'cancel');
    if (!envelope) {
      return;
    }
    try {
      await codingAgentApi.cancelV2({ agent_id: target.agentId, envelope });
      if (helpers.isCurrent(target.expectedKey)) {
        helpers.commit((prev) => ({ ...prev, notice: { kind: 'info', message: 'Cancel requested.' } }));
      }
    } catch (error) {
      if (helpers.isCurrent(target.expectedKey)) {
        helpers.commit((prev) => (isTransportDisconnectError(error) ? markDisconnected(prev) : { ...prev, notice: { kind: 'warning', message: errorMessageOf(error) } }));
      }
    }
  }, [target, helpers]);

  const enterNew = useCallback(async (controlTransport?: ControlTransport) => {
    const current = helpers.getState();
    if (!target || !current.connectionOnline || !current.statusEntry || !isOperationAvailable(current.statusEntry.capabilities, 'enter_new')) {
      return;
    }
    const envelope = makeEnvelope(target, current, 'enter_new');
    if (!envelope) {
      return;
    }
    try {
      const res = await codingAgentApi.enterV2({
        agent_id: target.agentId,
        envelope,
        mode: { mode: 'new' },
        ...(controlTransport ? { control_transport: controlTransport } : {}),
      });
      if (res.error) {
        helpers.commit((prev) => ({ ...prev, notice: { kind: 'warning', message: res.error!.message } }));
        return;
      }
      await refresh(true);
    } catch (error) {
      helpers.commit((prev) => ({ ...prev, notice: { kind: 'warning', message: errorMessageOf(error) } }));
    }
  }, [target, helpers, refresh]);

  const enterResume = useCallback(async (
    conversationRef: CodingAgentConversationRef,
    controlTransport?: ControlTransport,
  ) => {
    const current = helpers.getState();
    if (!target || !current.connectionOnline || !current.statusEntry || !isOperationAvailable(current.statusEntry.capabilities, 'enter_resume')) {
      return;
    }
    const envelope = makeEnvelope(target, current, 'enter_resume', { expected_conversation_ref: conversationRef });
    if (!envelope) {
      return;
    }
    try {
      const res = await codingAgentApi.enterV2({
        agent_id: target.agentId,
        envelope,
        mode: { mode: 'resume', conversation_ref: conversationRef },
        ...(controlTransport ? { control_transport: controlTransport } : {}),
      });
      if (res.error) {
        helpers.commit((prev) => ({ ...prev, notice: { kind: 'warning', message: res.error!.message } }));
        return;
      }
      setHistoryOpen(false);
      helpers.commit((prev) => ({ ...prev, viewMode: 'bound' }));
      await refresh(true);
    } catch (error) {
      helpers.commit((prev) => ({ ...prev, notice: { kind: 'warning', message: errorMessageOf(error) } }));
    }
  }, [target, helpers, setHistoryOpen, refresh]);

  const exitRuntime = useCallback(
    () => exitRuntimeAction(target, helpers, refresh),
    [target, helpers, refresh],
  );

  const reconcilePendingReceipt = useCallback(async () => {
    if (target) {
      await reconcilePendingReceiptCall(target, helpers);
    }
  }, [target, helpers]);

  return { submitPrompt, cancelTurn, respondPermission, reconcilePermission, enterNew, enterResume, exitRuntime, reconcilePendingReceipt };
}

function useNativePolling(
  target: SessionTarget | null,
  enabled: boolean,
  helpers: SyncHelpers,
) {
  useEffect(() => {
    if (!target || !enabled) {
      return undefined;
    }
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'hidden') {
        return;
      }
      const current = helpers.getState();
      if (!current.connectionOnline || !current.activeConversationRef || !current.snapshotEpoch || current.viewMode !== 'bound') {
        return;
      }
      const convRef = current.activeConversationRef;
      const run = current.needsSnapshotReset
        ? fetchSnapshotAndPermissions(target, convRef, 'reset', helpers)
        : replayChangesOrReset(target, convRef, helpers);
      void run.catch((error) => {
        if (helpers.isCurrent(target.expectedKey) && isTransportDisconnectError(error)) {
          helpers.commit(markDisconnected);
        }
      });
    }, CHANGES_POLL_INTERVAL_MS);
    return () => window.clearInterval(timer);
  }, [target, enabled, helpers]);
}

function useNativeHistoryControls(
  target: SessionTarget | null,
  helpers: SyncHelpers,
  setHistoryOpen: (open: boolean) => void,
) {
  const olderInFlightRef = useRef(false);
  const loadOlder = useCallback((): boolean => {
    const current = helpers.getState();
    if (!target || olderInFlightRef.current || !current.connectionOnline || !current.activeConversationRef || !current.hasOlder || !current.olderCursor) {
      return false;
    }
    olderInFlightRef.current = true;
    const convRef = current.activeConversationRef;
    const cursor = current.olderCursor;
    helpers.commit((prev) => ({ ...prev, loadingOlder: true, olderError: null }));
    void codingAgentApi
      .messagesV3({ agent_id: target.agentId, conversation_ref: convRef, cursor, direction: 'older' })
      .then((res) => {
        if (helpers.isCurrent(target.expectedKey)) {
          helpers.commit((prev) => applySnapshot(prev, res.snapshot, 'older'));
        }
      })
      .catch((error) => {
        if (helpers.isCurrent(target.expectedKey)) {
          helpers.commit((prev) => ({ ...prev, loadingOlder: false, olderError: errorMessageOf(error) }));
        }
      })
      .finally(() => {
        olderInFlightRef.current = false;
      });
    return true;
  }, [target, helpers]);

  const openHistoryList = useCallback(async () => {
    setHistoryOpen(true);
    if (!target || !helpers.getState().connectionOnline) {
      return;
    }
    const providerId = helpers.getState().statusEntry?.provider_id ?? helpers.getState().activeConversationRef?.scope.provider_id ?? target.sessionProviderHint;
    if (!providerId) {
      return;
    }
    try {
      const res = await codingAgentApi.conversationsV3({ agent_id: target.agentId, provider_id: providerId, session_ref: target.sessionRef });
      if (helpers.isCurrent(target.expectedKey)) {
        helpers.commit((prev) => ({ ...prev, conversations: res.items }));
      }
    } catch (error) {
      if (helpers.isCurrent(target.expectedKey)) {
        helpers.commit((prev) => ({ ...prev, loadError: errorMessageOf(error) }));
      }
    }
  }, [target, helpers, setHistoryOpen]);

  const selectConversation = useCallback((conversationRef: CodingAgentConversationRef) => {
    if (!target) {
      return;
    }
    const binding = helpers.getState().statusEntry?.binding;
    const boundRef = binding?.state === 'verified' ? binding.conversation_ref : null;
    const isBound = boundRef !== null && conversationRefKey(boundRef) === conversationRefKey(conversationRef);
    setHistoryOpen(false);
    helpers.commit((prev) => ({ ...prev, viewMode: isBound ? 'bound' : 'history', activeConversationRef: conversationRef, loading: true, loadError: null }));
    if (helpers.getState().connectionOnline) {
      void fetchSnapshotAndPermissions(target, conversationRef, 'initial', helpers).catch((error) => {
        if (helpers.isCurrent(target.expectedKey)) {
          helpers.commit((prev) => ({ ...prev, loading: false, loadError: errorMessageOf(error) }));
        }
      });
    }
  }, [target, helpers, setHistoryOpen]);

  const returnToBoundConversation = useCallback(() => {
    if (!target) {
      return;
    }
    const binding = helpers.getState().statusEntry?.binding;
    const boundRef = binding?.state === 'verified' ? binding.conversation_ref : null;
    setHistoryOpen(false);
    helpers.commit((prev) => ({ ...prev, viewMode: 'bound', ...(boundRef ? { activeConversationRef: boundRef } : {}) }));
    if (boundRef && helpers.getState().connectionOnline) {
      void fetchSnapshotAndPermissions(target, boundRef, 'initial', helpers).catch((error) => {
        if (helpers.isCurrent(target.expectedKey)) {
          helpers.commit((prev) => ({ ...prev, loadError: errorMessageOf(error) }));
        }
      });
    }
  }, [target, helpers, setHistoryOpen]);

  return { loadOlder, openHistoryList, selectConversation, returnToBoundConversation };
}

export interface NativeCodingAgentWorkspaceHandle {
  state: NativeWorkspaceState;
  agentId: string | null;
  sessionName: string | null;
  providerLabel: string;
  supported: boolean;
  snapshot: AIConversationSnapshot;
  boundConversationKey: string | null;
  activeConversationKey: string | null;
  historyOpen: boolean;
  setHistoryOpen: (open: boolean) => void;
  reload: () => void;
  loadOlder: () => boolean;
  selectConversation: (conversationRef: CodingAgentConversationRef) => void;
  returnToBoundConversation: () => void;
  submitPrompt: (text: string) => Promise<void>;
  cancelTurn: () => Promise<void>;
  respondPermission: (permissionRef: string, choiceId: string) => Promise<void>;
  reconcilePermission: (permissionRef: string) => Promise<void>;
  reconcilePendingReceipt: () => Promise<void>;
  enterNew: (controlTransport?: ControlTransport) => Promise<void>;
  enterResume: (conversationRef: CodingAgentConversationRef, controlTransport?: ControlTransport) => Promise<void>;
  exitRuntime: () => Promise<void>;
  openHistoryList: () => Promise<void>;
  pendingPermissions: PermissionRequest[];
  resolvedPermissions: PermissionRequest[];
}

function useConnectionSyncEffect(
  agentOffline: boolean,
  wasOnlineRef: React.MutableRefObject<boolean>,
  helpers: SyncHelpers,
  refresh: (forceReset?: boolean) => Promise<void>,
) {
  useEffect(() => {
    const sync = (online: boolean) => {
      const was = wasOnlineRef.current;
      wasOnlineRef.current = online;
      if (!online) {
        helpers.commit(markDisconnected);
      } else if (!was) {
        helpers.commit(markReconnected);
        void refresh(false);
      }
    };
    sync(!agentOffline && codingAgentApi.connectionState() === 'connected');
    return codingAgentApi.onConnectionStateChange((connState) => sync(!agentOffline && connState === 'connected'));
  }, [agentOffline, wasOnlineRef, helpers, refresh]);
}

export function useNativeCodingAgentWorkspace(ctx: WorkspaceContext): NativeCodingAgentWorkspaceHandle {
  const { session, agent, domain, facts } = ctx;
  const agentId = session?.agent_id ?? agent?.agent_id ?? null;
  const sessionName = session?.session_name ?? null;
  const sessionInstanceId = session?.instance_id ?? null;
  const sessionProviderHint = normalizeProviderId(
    session?.coding_agent_binding?.provider_id ?? null,
    facts?.sessionForegroundCommand ?? session?.foreground_command ?? null,
  );
  const supported = agentSupportsUnifiedCodingAgent(agent);
  const agentOffline = (domain !== null && (domain.agent.channel === 'offline' || domain.agent.channel === 'error')) || (agent !== undefined && agent.status !== 'online');
  const sessionKey = agentId && sessionName ? buildNativeSessionKey(agentId, sessionName, sessionInstanceId) : 'no-session';

  const target = useMemo<SessionTarget | null>(
    () =>
      agentId && sessionName
        ? { expectedKey: sessionKey, agentId, sessionName, sessionRef: buildSessionRef(agentId, sessionName, sessionInstanceId), sessionProviderHint }
        : null,
    [sessionKey, agentId, sessionName, sessionInstanceId, sessionProviderHint],
  );

  const [state, setState] = useState<NativeWorkspaceState>(() => {
    const cached = sessionKey !== 'no-session' ? getCachedNativeState(sessionKey) : undefined;
    if (cached) {
      return agentOffline ? markDisconnected(cached) : cached;
    }
    return createInitialNativeState(sessionKey, target?.sessionRef ?? { agent_id: '', session: '' }, !agentOffline && codingAgentApi.connectionState() === 'connected');
  });
  const [historyOpen, setHistoryOpen] = useState(false);

  const stateRef = useRef(state);
  const sessionKeyRef = useRef(sessionKey);
  const mountedRef = useRef(true);
  const wasOnlineRef = useRef(state.connectionOnline);
  const prevItemsRef = useRef<AIConversationItem[]>([]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const helpers = useMemo<SyncHelpers>(
    () => ({
      isCurrent: (expectedKey) => mountedRef.current && sessionKeyRef.current === expectedKey,
      getState: () => stateRef.current,
      commit: (updater) => {
        setState((prev) => {
          const next = updater(prev);
          stateRef.current = next;
          wasOnlineRef.current = next.connectionOnline;
          if (next.sessionKey !== 'no-session') {
            setCachedNativeState(next.sessionKey, next);
          }
          return next;
        });
      },
    }),
    [],
  );

  useEffect(() => {
    sessionKeyRef.current = sessionKey;
    prevItemsRef.current = [];
    setHistoryOpen(false);
    const cached = sessionKey !== 'no-session' ? getCachedNativeState(sessionKey) : undefined;
    const online = !agentOffline && codingAgentApi.connectionState() === 'connected';
    const next = cached
      ? online ? (cached.connectionOnline ? cached : markReconnected(cached)) : markDisconnected(cached)
      : createInitialNativeState(sessionKey, target?.sessionRef ?? { agent_id: '', session: '' }, online);
    stateRef.current = next;
    wasOnlineRef.current = next.connectionOnline;
    setState(next);
  }, [sessionKey, target, agentOffline]);

  const refresh = useCallback(
    async (forceReset = false) => {
      if (target && supported && !agentOffline) {
        await runReadOnlyRefresh(target, forceReset, helpers);
      }
    },
    [target, supported, agentOffline, helpers],
  );

  useEffect(() => {
    void refresh(false);
  }, [refresh]);

  useConnectionSyncEffect(agentOffline, wasOnlineRef, helpers, refresh);

  useNativePolling(target, supported && !agentOffline, helpers);
  const history = useNativeHistoryControls(target, helpers, setHistoryOpen);
  const mutations = useNativeMutations(target, helpers, setHistoryOpen, refresh);

  const boundRef = state.statusEntry?.binding.state === 'verified' ? state.statusEntry.binding.conversation_ref : null;
  const boundConversationKey = boundRef ? conversationRefKey(boundRef) : null;
  const activeConversationKey = state.activeConversationRef ? conversationRefKey(state.activeConversationRef) : null;
  const providerLabel = providerDisplayName(state.statusEntry?.provider_id ?? state.activeConversationRef?.scope.provider_id ?? sessionProviderHint, state.providers);

  const items = useMemo(() => {
    const merged = merging(prevItemsRef.current, projectSnapshotRecordsToItems(state.records, state.statusEntry?.state));
    prevItemsRef.current = merged;
    return merged;
  }, [state.records, state.statusEntry?.state]);

  const snapshot = useMemo(
    () => buildConversationSnapshot(state, sessionKey, items, boundConversationKey),
    [state, sessionKey, items, boundConversationKey],
  );

  return {
    state, agentId, sessionName, providerLabel, supported, snapshot,
    boundConversationKey, activeConversationKey, historyOpen, setHistoryOpen,
    reload: () => void refresh(false),
    ...history,
    ...mutations,
    pendingPermissions: useMemo(
      () => state.permissions.filter((p) => p.outcome === 'pending' || p.outcome === 'unknown'),
      [state.permissions],
    ),
    resolvedPermissions: useMemo(
      () => state.permissions.filter((p) => p.outcome !== 'pending' && p.outcome !== 'unknown'),
      [state.permissions],
    ),
  };
}
