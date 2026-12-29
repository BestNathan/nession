import { describe, expect, it } from 'vitest';
import {
  classifyToolCategory,
  projectConversationSummary,
  projectSnapshotRecordsToItems,
} from '@/capabilities/coding-agent/model/projection';
import type {
  ConversationSummaryV3,
  MessageRecordV3,
  PayloadBounds,
} from '@/generated/protocol/coding-agent/agent-coding-agent-messages/v3';

const BOUNDS: PayloadBounds = {
  retained_bytes: 12,
  truncated: false,
  redacted: false,
  availability: 'full',
};

function makeRecord(overrides: Partial<MessageRecordV3>): MessageRecordV3 {
  return {
    message_id: 'm1',
    id_provenance: 'native_stable_uid',
    revision: 1,
    source_order: 1,
    created_at_ms: 1_700_000_000_000,
    role: 'assistant',
    actor: 'agent',
    blocks: [],
    retracted: false,
    ...overrides,
  };
}

describe('coding-agent projection', () => {
  it('pairs tool_call and tool_result by call_ref and preserves honest outcomes', () => {
    const records: MessageRecordV3[] = [
      makeRecord({
        message_id: 'call-1',
        source_order: 1,
        blocks: [
          {
            kind: 'tool_call',
            block_id: 'tc-1',
            call_ref: 'ref-1',
            name: 'read_file',
            parameters: [
              { key: 'path', value_preview: 'src/app.ts', value_kind: 'path', truncated: false, redacted: false },
              { key: 'token', value_preview: 'secret', value_kind: 'redacted', truncated: false, redacted: true },
            ],
            bounds: BOUNDS,
            native_paired: true,
          },
          {
            kind: 'tool_call',
            block_id: 'tc-2',
            call_ref: 'ref-2',
            name: 'Bash',
            parameters: [
              { key: 'command', value_preview: 'cargo test', value_kind: 'command', truncated: false, redacted: false },
            ],
            bounds: BOUNDS,
            native_paired: false,
          },
        ],
      }),
      makeRecord({
        message_id: 'res-1',
        source_order: 2,
        role: 'tool',
        blocks: [
          {
            kind: 'tool_result',
            block_id: 'tr-1',
            call_ref: 'ref-1',
            outcome: 'succeeded',
            output_preview: 'file contents',
            bounds: { ...BOUNDS, truncated: true, availability: 'truncated' },
            correlation_known: true,
          },
        ],
      }),
    ];

    const idleItems = projectSnapshotRecordsToItems(records, 'idle');
    expect(idleItems).toHaveLength(2);
    expect(idleItems[0]).toMatchObject({
      kind: 'tool',
      id: 'tool:ref-1',
      status: 'success',
      category: 'read',
      summary: 'src/app.ts',
    });
    if (idleItems[0].kind === 'tool') {
      expect(idleItems[0].input?.text).toContain('[redacted]');
      expect(idleItems[0].output?.truncated).toBe(true);
    }
    // Unpaired tool_call while idle MUST be 'unknown', never fabricated as 'success'.
    expect(idleItems[1]).toMatchObject({
      kind: 'tool',
      id: 'tool:ref-2',
      status: 'unknown',
      category: 'command',
    });

    const workingItems = projectSnapshotRecordsToItems(records, 'working');
    expect(workingItems[1]).toMatchObject({
      kind: 'tool',
      id: 'tool:ref-2',
      status: 'running',
    });
  });

  it('hides unauthorized reasoning, omits retracted records, and surfaces unknown/truncated/attachment blocks', () => {
    const records: MessageRecordV3[] = [
      makeRecord({
        message_id: 'retracted',
        source_order: 1,
        retracted: true,
        blocks: [{ kind: 'text', block_id: 'b1', format: 'markdown', text: 'hidden', bounds: BOUNDS }],
      }),
      makeRecord({
        message_id: 'hidden-reasoning',
        source_order: 2,
        blocks: [
          {
            kind: 'reasoning_summary',
            block_id: 'r1',
            summary_text: 'INTERNAL CHAIN OF THOUGHT',
            provider_authorized_visible: false,
            bounds: BOUNDS,
          },
        ],
      }),
      makeRecord({
        message_id: 'mixed',
        source_order: 3,
        blocks: [
          {
            kind: 'text',
            block_id: 't1',
            format: 'markdown',
            text: 'See file',
            bounds: { ...BOUNDS, truncated: true },
          },
          {
            kind: 'attachment',
            block_id: 'a1',
            attachment_kind: 'image',
            display_name: 'shot.png',
            safe_ref: 'ref://shot',
            mime_type: 'image/png',
            byte_size: 4096,
            bounds: BOUNDS,
          },
          {
            kind: 'runtime_status',
            block_id: 's1',
            status_code: 'interrupted',
            summary: 'Turn interrupted by operator',
            bounds: BOUNDS,
          },
        ],
      }),
      makeRecord({
        message_id: 'unk',
        source_order: 4,
        blocks: [
          {
            kind: 'unknown',
            block_id: 'u1',
            native_kind: 'provider_widget',
            bounds: BOUNDS,
          },
        ],
      }),
    ];

    const items = projectSnapshotRecordsToItems(records, 'idle');
    expect(items).toHaveLength(3);
    expect(items[0]).toMatchObject({
      kind: 'message',
      id: 'mixed',
      content: [
        { type: 'text', text: 'See file', truncated: true },
        { type: 'attachment', attachmentKind: 'image', displayName: 'shot.png', mimeType: 'image/png', byteSize: 4096 },
      ],
    });
    expect(items[1]).toMatchObject({ kind: 'status', text: 'Turn interrupted by operator' });
    expect(items[2]).toMatchObject({ kind: 'unknown', id: 'unk' });
  });

  it('classifies tool categories and projects conversation summaries', () => {
    expect(classifyToolCategory('shell')).toBe('command');
    expect(classifyToolCategory('view_file')).toBe('read');
    expect(classifyToolCategory('apply_patch')).toBe('edit');
    expect(classifyToolCategory('grep_search')).toBe('search');
    expect(classifyToolCategory('custom_tool')).toBe('other');

    const summary: ConversationSummaryV3 = {
      conversation_ref: {
        scope: { agent_id: 'a1', provider_id: 'codex', storage_scope_id: 's1' },
        provider_conversation_id: 'thread-1',
      },
      title: 'Fix tests',
      last_message_preview: 'Checking assertions',
      last_activity_at_ms: 1_700_000_000_000,
      coverage: {
        source_completeness: 'complete',
        limits: {
          max_items: 100,
          max_bytes: 10000,
          filtered_count: 0,
          truncated_blocks: 0,
          unreadable_records: 0,
          omitted_hidden_reasoning: true,
        },
      },
      source_generation: 'gen-1',
    };
    const projected = projectConversationSummary(summary, true);
    expect(projected.activity).toBe('active');
    expect(projected.title).toBe('Fix tests');
    expect(projected.id).toContain('thread-1');
  });

  it('summarizes expanded AGY parameters, pairs agy:step call_refs, and shows authorized thinking', () => {
    const records: MessageRecordV3[] = [
      makeRecord({
        message_id: 'agy-planner',
        source_order: 1,
        blocks: [
          {
            kind: 'reasoning_summary',
            block_id: 'r-auth',
            summary_text: 'Checking git status first',
            provider_authorized_visible: true,
            bounds: BOUNDS,
          },
          {
            kind: 'tool_call',
            block_id: 'tc-cmd',
            call_ref: 'agy:step:4:tc:0',
            name: 'run_command',
            parameters: [
              { key: 'WaitMsBeforeAsync', value_preview: '5000', value_kind: 'number', truncated: false, redacted: false },
              { key: 'CommandLine', value_preview: 'git status', value_kind: 'command', truncated: false, redacted: false },
            ],
            bounds: BOUNDS,
            native_paired: true,
          },
          {
            kind: 'tool_call',
            block_id: 'tc-path',
            call_ref: 'agy:step:4:tc:1',
            name: 'read_file',
            parameters: [
              { key: 'Path', value_preview: 'src/app.ts', value_kind: 'path', truncated: false, redacted: false },
            ],
            bounds: BOUNDS,
            native_paired: false,
          },
        ],
      }),
      makeRecord({
        message_id: 'agy-generic-0',
        source_order: 2,
        role: 'tool',
        blocks: [
          {
            kind: 'tool_result',
            block_id: 'tr-0',
            call_ref: 'agy:step:4:tc:0',
            outcome: 'succeeded',
            output_preview: 'clean tree',
            bounds: BOUNDS,
            correlation_known: true,
          },
        ],
      }),
    ];

    const items = projectSnapshotRecordsToItems(records, 'idle');
    expect(items).toHaveLength(3);
    expect(items[0]).toMatchObject({
      kind: 'reasoning',
      summary: 'Checking git status first',
      status: 'success',
    });
    expect(items[1]).toMatchObject({
      kind: 'tool',
      id: 'tool:agy:step:4:tc:0',
      summary: 'git status',
      status: 'success',
      category: 'command',
    });
    expect(items[2]).toMatchObject({
      kind: 'tool',
      id: 'tool:agy:step:4:tc:1',
      summary: 'src/app.ts',
      status: 'unknown',
      category: 'read',
    });
  });
});
