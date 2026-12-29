import { describe, expect, it } from 'vitest';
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
} from '@/capabilities/coding-agent/model/streamReducer';
import type { PermissionRequest } from '@/generated/protocol/coding-agent/agent-coding-agent-permissions/v1';
import type {
  ConversationSnapshotV3,
  MessageRecordV3,
  PayloadBounds,
} from '@/generated/protocol/coding-agent/agent-coding-agent-messages/v3';
import type { RuntimeStatusEntryV2 } from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';

const BOUNDS: PayloadBounds = {
  retained_bytes: 5,
  truncated: false,
  redacted: false,
  availability: 'full',
};

const CONV_REF = {
  scope: { agent_id: 'a1', provider_id: 'claude-code', storage_scope_id: 'sc1' },
  provider_conversation_id: 'conv-1',
};

const COVERAGE = {
  source_completeness: 'complete' as const,
  limits: {
    max_items: 200,
    max_bytes: 65536,
    filtered_count: 0,
    truncated_blocks: 0,
    unreadable_records: 0,
    omitted_hidden_reasoning: true,
  },
};

function makeSnapshot(records: MessageRecordV3[], overrides: Partial<ConversationSnapshotV3> = {}): ConversationSnapshotV3 {
  return {
    conversation: {
      conversation_ref: CONV_REF,
      title: 'Test',
      coverage: COVERAGE,
      source_generation: 'sg-1',
    },
    epoch: 'ep-1',
    source_generation: 'sg-1',
    watermark_seq: 10,
    revision: 1,
    coverage: COVERAGE,
    records,
    retained_boundary: {
      has_older: true,
      has_newer: false,
      retention_capped: false,
    },
    ...overrides,
  };
}

function makePermission(overrides: Partial<PermissionRequest> = {}): PermissionRequest {
  return {
    permission_ref: 'perm-1',
    session_ref: { agent_id: 'a1', session: 's1', session_instance_id: 'inst-1' },
    session_instance_id: 'inst-1',
    runtime_generation: 1,
    conversation_ref: CONV_REF,
    provider_id: 'claude-code',
    action_kind: 'command',
    action_description: 'Run tests',
    parameters: [],
    choices: [
      { choice_id: 'allow_once', label: 'Allow once', decision_kind: 'allow_once', is_destructive: false },
      { choice_id: 'deny', label: 'Deny', decision_kind: 'deny', is_destructive: false },
    ],
    revision: 1,
    created_at_ms: 1000,
    outcome: 'pending',
    read_only_fallback: false,
    ...overrides,
  };
}

describe('coding-agent streamReducer', () => {
  it('applies streaming content deltas in place and deduplicates replayed seq numbers (SC-02)', () => {
    const base = createInitialNativeState('a1:s1:inst-1', {
      agent_id: 'a1',
      session: 's1',
      session_instance_id: 'inst-1',
    });
    const withSnap = applySnapshot(
      base,
      makeSnapshot([
        {
          message_id: 'm1',
          id_provenance: 'native_stable_uid',
          revision: 1,
          source_order: 2,
          role: 'assistant',
          actor: 'agent',
          blocks: [{ kind: 'text', block_id: 'b1', format: 'markdown', text: 'Hello', bounds: BOUNDS }],
          retracted: false,
        },
      ]),
      'initial',
    );

    const updated = applyEvents(withSnap, [
      // Duplicate seq <= watermarkSeq must be ignored.
      {
        epoch: 'ep-1',
        seq: 10,
        occurred_at_ms: 1000,
        payload: {
          event_kind: 'content_delta',
          message_id: 'm1',
          block_id: 'b1',
          base_revision: 1,
          new_revision: 2,
          byte_offset: 5,
          text_delta: ' SHOULD_IGNORE',
        },
      },
      {
        epoch: 'ep-1',
        seq: 11,
        occurred_at_ms: 1001,
        payload: {
          event_kind: 'content_delta',
          message_id: 'm1',
          block_id: 'b1',
          base_revision: 1,
          new_revision: 2,
          byte_offset: 5,
          text_delta: ' world',
        },
      },
    ]);

    expect(updated.watermarkSeq).toBe(11);
    expect(updated.records).toHaveLength(1);
    expect(updated.records[0].message_id).toBe('m1');
    expect(updated.records[0].revision).toBe(2);
    expect(updated.records[0].blocks[0].kind === 'text' && updated.records[0].blocks[0].text).toBe('Hello world');

    // Older page prepend preserves newer records and watermark.
    const prepended = applySnapshot(
      updated,
      makeSnapshot(
        [
          {
            message_id: 'm0',
            id_provenance: 'native_stable_uid',
            revision: 1,
            source_order: 1,
            role: 'user',
            actor: 'human',
            blocks: [{ kind: 'text', block_id: 'b0', format: 'markdown', text: 'Earlier', bounds: BOUNDS }],
            retracted: false,
          },
        ],
        { retained_boundary: { has_older: false, has_newer: false, retention_capped: false } },
      ),
      'older',
    );
    expect(prepended.records.map((r) => r.message_id)).toEqual(['m0', 'm1']);
    expect(prepended.watermarkSeq).toBe(11);
    expect(prepended.hasOlder).toBe(false);
  });

  it('tracks permissions monotonically and clears in-flight lock on resolution (SC-03)', () => {
    const base = createInitialNativeState('a1:s1:inst-1', {
      agent_id: 'a1',
      session: 's1',
      session_instance_id: 'inst-1',
    });
    const withPerm = {
      ...applyPermissions(base, [makePermission()]),
      inFlightPermissions: ['perm-1'],
    };

    const resolved = applyEvents(withPerm, [
      {
        epoch: 'ep-1',
        seq: 1,
        occurred_at_ms: 1002,
        payload: {
          event_kind: 'permission_resolved',
          permission_ref: 'perm-1',
          revision: 2,
          outcome: 'resolved',
          resolved_choice_id: 'allow_once',
        },
      },
    ]);

    expect(resolved.permissions[0].outcome).toBe('resolved');
    expect(resolved.permissions[0].resolved_choice_id).toBe('allow_once');
    expect(resolved.inFlightPermissions).toEqual([]);
  });

  it('retains state on disconnect, triggers snapshot reset on gap/epoch change, and reconciles lost receipts without resubmitting (SC-05)', () => {
    const status: RuntimeStatusEntryV2 = {
      provider_id: 'claude-code',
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
      capabilities: [],
    };
    let state = applyStatus(
      createInitialNativeState('a1:s1:inst-1', {
        agent_id: 'a1',
        session: 's1',
        session_instance_id: 'inst-1',
      }),
      status,
    );
    state = applySnapshot(
      state,
      makeSnapshot([
        {
          message_id: 'm1',
          id_provenance: 'native_stable_uid',
          revision: 1,
          source_order: 1,
          role: 'assistant',
          actor: 'agent',
          blocks: [{ kind: 'text', block_id: 'b1', format: 'markdown', text: 'Kept', bounds: BOUNDS }],
          retracted: false,
        },
      ]),
      'initial',
    );
    state = applyPermissions(state, [makePermission()]);
    state = {
      ...state,
      pendingCommand: {
        requestId: 'req-42',
        idempotencyKey: 'idem-42',
        operation: 'submit_text',
        promptText: 'Run check',
        state: 'sending',
      },
    };

    const disconnected = markDisconnected(state);
    expect(disconnected.connectionOnline).toBe(false);
    expect(disconnected.records).toHaveLength(1);
    expect(disconnected.permissions).toHaveLength(1);
    expect(disconnected.pendingCommand?.state).toBe('indeterminate');

    const reconnected = markReconnected(disconnected);
    expect(reconnected.connectionOnline).toBe(true);

    // Gap in sequence triggers snapshot reset.
    const gapped = applyEvents(reconnected, [
      {
        epoch: 'ep-1',
        seq: 15,
        occurred_at_ms: 2000,
        payload: {
          event_kind: 'turn_activity',
          state: 'idle',
        },
      },
    ]);
    expect(gapped.needsSnapshotReset).toBe(true);
    expect(gapped.resetReason).toBe('cursor_expired');

    const reset = applySnapshot(gapped, makeSnapshot([], { epoch: 'ep-2', watermark_seq: 1, reset_reason: 'cursor_expired' }), 'reset');
    expect(reset.needsSnapshotReset).toBe(false);
    expect(reset.snapshotEpoch).toBe('ep-2');
    expect(reset.notice?.kind).toBe('reset');

    // Missing receipt stays indeterminate with explicit warning (never auto-resubmits).
    const missingReceipt = reconcileReceiptResult(reset, { contract_version: 1, found: false });
    expect(missingReceipt.pendingCommand?.state).toBe('indeterminate');
    expect(missingReceipt.notice?.message).toContain('not automatically resubmitted');

    // Accepted receipt clears pending command cleanly.
    const accepted = reconcileReceiptResult(missingReceipt, {
      contract_version: 1,
      found: true,
      receipt: {
        request_id: 'req-42',
        idempotency_key: 'idem-42',
        payload_fingerprint: 'fp',
        operation: 'submit_text',
        session_ref: { agent_id: 'a1', session: 's1', session_instance_id: 'inst-1' },
        session_instance_id: 'inst-1',
        transport_ack: 'admitted',
        native_submit: 'accepted',
        execution_outcome: 'pending',
        replayed: false,
        reconciled: true,
        recorded_at_ms: 3000,
      },
    });
    expect(accepted.pendingCommand).toBeNull();
    expect(accepted.notice?.message).toContain('without resubmitting');
  });

  it('handles upsert, retract, turn_activity, capability_changed, binding_changed, stream_reset and refused receipts', () => {
    const base = createInitialNativeState('a1:s1:inst-1', {
      agent_id: 'a1',
      session: 's1',
      session_instance_id: 'inst-1',
    });
    const status: RuntimeStatusEntryV2 = {
      provider_id: 'claude-code',
      runtime_ref: {
        session_ref: { agent_id: 'a1', session: 's1', session_instance_id: 'inst-1' },
        session_instance_id: 'inst-1',
        runtime_instance_id: 'rt-1',
        runtime_generation: 1,
        provider_id: 'claude-code',
      },
      binding: { state: 'verified', conversation_ref: CONV_REF, confidence: 'authoritative', source: 'managed_handshake' },
      state: 'idle',
      control_mode: 'native_managed',
      freshness: 'current',
      observed_at_ms: 1000,
      revision: 1,
      capabilities: [],
    };
    const withSnap = applySnapshot(applyStatus(base, status), makeSnapshot([]), 'initial');
    const afterEvents = applyEvents(withSnap, [
      {
        epoch: 'ep-1',
        seq: 11,
        occurred_at_ms: 1001,
        payload: {
          event_kind: 'record_upsert',
          record: {
            message_id: 'm-up',
            id_provenance: 'native_stable_uid',
            revision: 1,
            source_order: 2,
            role: 'assistant',
            actor: 'agent',
            blocks: [{ kind: 'text', block_id: 'b1', format: 'markdown', text: 'Hi', bounds: BOUNDS }],
            retracted: false,
          },
        },
      },
      {
        epoch: 'ep-1',
        seq: 12,
        occurred_at_ms: 1002,
        payload: { event_kind: 'record_retract', message_id: 'm-up', revision: 2 },
      },
      {
        epoch: 'ep-1',
        seq: 13,
        occurred_at_ms: 1003,
        payload: { event_kind: 'turn_activity', state: 'working', waiting_reason: 'permission' },
      },
      {
        epoch: 'ep-1',
        seq: 14,
        occurred_at_ms: 1004,
        payload: {
          event_kind: 'capability_changed',
          generation: 3,
          capabilities: [
            {
              operation: 'submit_text',
              availability: 'blocked',
              runtime_readiness: 'busy',
              authorization: 'authorized',
              provider_affordance: 'observed_supported',
              reason_code: 'runtime_busy',
              generation: 3,
              observed_at_ms: 1004,
            },
          ],
        },
      },
      {
        epoch: 'ep-1',
        seq: 15,
        occurred_at_ms: 1005,
        payload: {
          event_kind: 'binding_changed',
          runtime_generation: 2,
          binding: { state: 'stale', reason: 'restarted' },
        },
      },
      {
        epoch: 'ep-1',
        seq: 16,
        occurred_at_ms: 1006,
        payload: {
          event_kind: 'stream_reset',
          new_epoch: 'ep-2',
          new_watermark_seq: 1,
          reason: 'buffer_overflow',
          requires_fresh_snapshot: true,
        },
      },
    ]);
    expect(afterEvents.records[0].retracted).toBe(true);
    expect(afterEvents.statusEntry?.state).toBe('working');
    expect(afterEvents.statusEntry?.capabilities[0].reason_code).toBe('runtime_busy');
    expect(afterEvents.statusEntry?.runtime_ref?.runtime_generation).toBe(2);
    expect(afterEvents.needsSnapshotReset).toBe(true);
    expect(afterEvents.resetReason).toBe('buffer_overflow');

    const refused = reconcileReceiptResult(
      {
        ...afterEvents,
        pendingCommand: { requestId: 'r1', idempotencyKey: 'k1', operation: 'submit_text', state: 'indeterminate' },
      },
      {
        contract_version: 1,
        found: true,
        receipt: {
          request_id: 'r1',
          idempotency_key: 'k1',
          payload_fingerprint: 'fp',
          operation: 'submit_text',
          session_ref: { agent_id: 'a1', session: 's1', session_instance_id: 'inst-1' },
          session_instance_id: 'inst-1',
          transport_ack: 'rejected',
          native_submit: 'not_sent',
          execution_outcome: 'failed',
          replayed: false,
          reconciled: true,
          recorded_at_ms: 1010,
          error: { code: 'conflict', message: 'Stale revision', retryable: false },
        },
      },
    );
    expect(refused.pendingCommand?.state).toBe('refused');
    expect(refused.notice?.message).toBe('Stale revision');
  });

  it('preserves local unknown permission state across stale pending polls until reconciled (#5755)', () => {
    const base = createInitialNativeState('a1:s1:inst-1', {
      agent_id: 'a1',
      session: 's1',
      session_instance_id: 'inst-1',
    });
    const pending = applyPermissions(base, [makePermission({ permission_ref: 'perm-u', revision: 1 })]);
    const unknown = markPermissionUnknown(pending, {
      permissionRef: 'perm-u',
      requestId: 'req-u',
      choiceId: 'allow_once',
      message: 'Outcome unknown after disconnect',
    });
    expect(unknown.permissions[0].outcome).toBe('unknown');
    expect(unknown.pendingPermissionReceipts['perm-u']).toEqual({
      requestId: 'req-u',
      choiceId: 'allow_once',
    });

    // Stale pending poll at same revision must NOT revert `unknown` back to `pending`.
    const afterStale = applyPermissions(unknown, [makePermission({ permission_ref: 'perm-u', revision: 1 })]);
    expect(afterStale.permissions[0].outcome).toBe('unknown');

    // Resolved readback clears the receipt cleanly.
    const afterResolved = applyPermissions(afterStale, [
      makePermission({
        permission_ref: 'perm-u',
        revision: 2,
        outcome: 'resolved',
        resolved_choice_id: 'allow_once',
      }),
    ]);
    expect(afterResolved.permissions[0].outcome).toBe('resolved');
    expect(afterResolved.pendingPermissionReceipts['perm-u']).toBeUndefined();
    expect(clearPermissionReceipt(afterResolved, 'perm-u')).toBe(afterResolved);
  });
});
