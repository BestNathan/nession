import type {
  AIConversationContent,
  AIConversationItem,
  AIConversationSummary,
  AIToolCategory,
  AIToolItem,
  AIToolPayload,
  AIToolStatus,
} from '@/shared/ai-conversation';
import type {
  ConversationSummaryV3,
  MessageBlockV3,
  MessageRecordV3,
  RuntimeLifecycleState,
  SafeParameterEntry,
  ToolCallOutcome,
} from '@/generated/protocol/coding-agent/agent-coding-agent-messages/v3';

function toIsoTimestamp(ms: number | null | undefined): string | null {
  if (typeof ms !== 'number' || !Number.isFinite(ms)) {
    return null;
  }
  return new Date(ms).toISOString();
}

export function classifyToolCategory(name: string): AIToolCategory {
  const normalized = name.trim().toLowerCase();
  if (/^(bash|shell|sh|exec|command|run_command|terminal)/.test(normalized)) {
    return 'command';
  }
  if (/^(read|cat|view|open|inspect|read_file)/.test(normalized)) {
    return 'read';
  }
  if (/^(edit|patch|replace|diff|apply_patch|edit_file)/.test(normalized)) {
    return 'edit';
  }
  if (/^(write|create|save|write_file)/.test(normalized)) {
    return 'write';
  }
  if (/^(search|grep|rg|find|glob|list)/.test(normalized)) {
    return 'search';
  }
  if (/^(fetch|http|curl|web|browse)/.test(normalized)) {
    return 'fetch';
  }
  return 'other';
}

const PREFERRED_PARAMETER_KEYS = [
  'command',
  'commandline',
  'command_line',
  'cmd',
  'path',
  'file',
  'file_path',
  'filepath',
  'target_file',
  'targetfile',
  'absolute_path',
  'absolutepath',
  'url',
  'query',
  'pattern',
  'toolsummary',
  'tool_summary',
] as const;

function summarizeParameters(name: string, parameters: readonly SafeParameterEntry[]): string {
  if (parameters.length === 0) {
    return name;
  }
  const usable = parameters.filter(
    (entry) => !entry.redacted && entry.value_preview.trim().length > 0,
  );
  for (const preferredKey of PREFERRED_PARAMETER_KEYS) {
    const match = usable.find((entry) => entry.key.toLowerCase() === preferredKey);
    if (match) {
      return match.value_preview.trim();
    }
  }
  return usable[0]?.value_preview.trim() || name;
}

function formatParametersPayload(parameters: readonly SafeParameterEntry[]): AIToolPayload | null {
  if (parameters.length === 0) {
    return null;
  }
  const obj: Record<string, string> = {};
  let truncated = false;
  for (const param of parameters) {
    obj[param.key] = param.redacted ? '[redacted]' : param.value_preview;
    if (param.truncated) {
      truncated = true;
    }
  }
  return {
    text: JSON.stringify(obj, null, 2),
    kind: 'json',
    truncated,
  };
}

function mapToolOutcome(
  outcome: ToolCallOutcome,
  lifecycleState?: RuntimeLifecycleState,
): AIToolStatus {
  switch (outcome) {
    case 'succeeded':
      return 'success';
    case 'failed':
    case 'cancelled':
      return 'error';
    case 'pending':
      return lifecycleState === 'working' ? 'running' : 'unknown';
    case 'unknown':
    default:
      return 'unknown';
  }
}

function projectToolOutput(block: Extract<MessageBlockV3, { kind: 'tool_result' }>): AIToolPayload | null {
  if (block.output_preview === null || block.output_preview === undefined) {
    return null;
  }
  return {
    text: block.output_preview,
    kind: 'text',
    truncated: block.bounds.truncated,
  };
}

function projectAttachmentKind(
  kind: Extract<MessageBlockV3, { kind: 'attachment' }>['attachment_kind'],
): 'image' | 'file' | 'unknown' {
  if (kind === 'image') {
    return 'image';
  }
  if (kind === 'file' || kind === 'artifact') {
    return 'file';
  }
  return 'unknown';
}

export function conversationRefKey(ref: {
  scope: { agent_id: string; provider_id: string; storage_scope_id: string };
  provider_conversation_id: string;
}): string {
  return `${ref.scope.agent_id}:${ref.scope.provider_id}:${ref.scope.storage_scope_id}:${ref.provider_conversation_id}`;
}

/**
 * Projects canonical `MessageRecordV3` rows into `#1363` shared
 * `AIConversationItem` entries without provider-specific branches.
 *
 * Guarantees:
 * - Retracted records are omitted.
 * - Hidden reasoning (`provider_authorized_visible !== true`) is never exposed.
 * - `tool_call` and `tool_result` pair deterministically by `call_ref` into one
 *   `AIToolItem` with a stable `id` across streaming updates.
 * - Missing/uncorrelated tool outcomes remain `'unknown'` (or `'running'` while
 *   the runtime is actively working) — never fabricated as `'success'`.
 * - Unknown blocks are surfaced explicitly rather than dropped silently.
 */
interface ProjectionContext {
  ordered: readonly MessageRecordV3[];
  resultsByCallRef: ReadonlyMap<string, Extract<MessageBlockV3, { kind: 'tool_result' }>>;
  consumedResultRefs: Set<string>;
  lifecycleState?: RuntimeLifecycleState;
}

function projectSingleRecord(
  record: MessageRecordV3,
  ctx: ProjectionContext,
): AIConversationItem[] {
  const timestamp = toIsoTimestamp(record.created_at_ms);
  const messageBlocks: AIConversationContent[] = [];
  const trailingItems: AIConversationItem[] = [];
  let sawHiddenReasoning = false;

  for (const block of record.blocks) {
    if (block.kind === 'text') {
      messageBlocks.push({
        type: 'text',
        text: block.text,
        ...(block.bounds.truncated ? { truncated: true } : {}),
      });
    } else if (block.kind === 'attachment') {
      messageBlocks.push({
        type: 'attachment',
        attachmentKind: projectAttachmentKind(block.attachment_kind),
        displayName: block.display_name,
        mimeType: block.mime_type ?? null,
        byteSize: block.byte_size ?? null,
        ...(block.bounds.truncated ? { truncated: true } : {}),
      });
    } else if (block.kind === 'unknown') {
      messageBlocks.push({ type: 'unknown', sourceType: block.native_kind });
    } else if (block.kind === 'reasoning_summary') {
      if (!block.provider_authorized_visible) {
        sawHiddenReasoning = true;
      } else {
        trailingItems.push({
          kind: 'reasoning',
          id: `reasoning:${record.message_id}:${block.block_id}`,
          timestamp,
          summary: block.summary_text,
          status: ctx.lifecycleState === 'working' ? 'running' : 'success',
        });
      }
    } else if (block.kind === 'runtime_status') {
      trailingItems.push({
        kind: 'status',
        id: `status:${record.message_id}:${block.block_id}`,
        timestamp,
        text: block.summary,
      });
    } else if (block.kind === 'tool_call') {
      trailingItems.push(projectToolCallBlock(record, block, timestamp, ctx));
    } else if (block.kind === 'tool_result') {
      const standalone = projectStandaloneToolResult(record, block, timestamp, ctx);
      if (standalone) {
        trailingItems.push(standalone);
      }
    }
  }

  return finalizeRecordItems(record, { timestamp, messageBlocks, trailingItems, sawHiddenReasoning });
}

function projectToolCallBlock(
  record: MessageRecordV3,
  block: Extract<MessageBlockV3, { kind: 'tool_call' }>,
  timestamp: string | null,
  ctx: ProjectionContext,
): AIToolItem {
  const callRef = block.call_ref ?? `${record.message_id}:${block.block_id}`;
  const paired = block.call_ref ? ctx.resultsByCallRef.get(block.call_ref) : undefined;
  if (paired && block.call_ref) {
    ctx.consumedResultRefs.add(block.call_ref);
  }
  const status: AIToolStatus = paired
    ? mapToolOutcome(paired.outcome, ctx.lifecycleState)
    : ctx.lifecycleState === 'working'
      ? 'running'
      : 'unknown';
  return {
    kind: 'tool',
    id: `tool:${callRef}`,
    timestamp,
    callId: callRef,
    name: block.name,
    category: classifyToolCategory(block.name),
    status,
    summary: summarizeParameters(block.name, block.parameters),
    input: formatParametersPayload(block.parameters),
    output: paired ? projectToolOutput(paired) : null,
  };
}

function projectStandaloneToolResult(
  record: MessageRecordV3,
  block: Extract<MessageBlockV3, { kind: 'tool_result' }>,
  timestamp: string | null,
  ctx: ProjectionContext,
): AIToolItem | null {
  if (block.call_ref && ctx.consumedResultRefs.has(block.call_ref)) {
    return null;
  }
  if (block.call_ref && ctx.resultsByCallRef.has(block.call_ref)) {
    const hasCall = ctx.ordered.some((r) =>
      r.blocks.some((b) => b.kind === 'tool_call' && b.call_ref === block.call_ref),
    );
    if (hasCall) {
      return null;
    }
  }
  const callId = block.call_ref ?? `${record.message_id}:${block.block_id}`;
  return {
    kind: 'tool',
    id: `tool:${callId}`,
    timestamp,
    callId,
    name: 'Tool result',
    category: 'other',
    status: mapToolOutcome(block.outcome, ctx.lifecycleState),
    summary: block.outcome === 'unknown' ? 'Outcome unavailable' : `Result (${block.outcome})`,
    output: projectToolOutput(block),
  };
}

function finalizeRecordItems(
  record: MessageRecordV3,
  parts: {
    timestamp: string | null;
    messageBlocks: AIConversationContent[];
    trailingItems: AIConversationItem[];
    sawHiddenReasoning: boolean;
  },
): AIConversationItem[] {
  const { timestamp, messageBlocks, trailingItems, sawHiddenReasoning } = parts;
  const out: AIConversationItem[] = [];
  if (messageBlocks.length > 0) {
    const onlyUnknown = messageBlocks.every((block) => block.type === 'unknown');
    if (onlyUnknown && trailingItems.length === 0) {
      out.push({ kind: 'unknown', id: record.message_id, timestamp });
    } else {
      out.push({
        kind: 'message',
        id: record.message_id,
        role: record.role === 'user' ? 'user' : 'assistant',
        timestamp,
        content: messageBlocks,
      });
    }
  }
  if (trailingItems.length > 0) {
    out.push(...trailingItems);
  }
  if (out.length === 0 && !sawHiddenReasoning && record.role === 'unknown') {
    out.push({ kind: 'unknown', id: record.message_id, timestamp });
  }
  return out;
}

export function projectSnapshotRecordsToItems(
  records: readonly MessageRecordV3[],
  lifecycleState?: RuntimeLifecycleState,
): AIConversationItem[] {
  const ordered = [...records]
    .filter((record) => !record.retracted)
    .sort((a, b) => a.source_order - b.source_order);
  const resultsByCallRef = new Map<string, Extract<MessageBlockV3, { kind: 'tool_result' }>>();
  for (const record of ordered) {
    for (const block of record.blocks) {
      if (block.kind === 'tool_result' && block.call_ref) {
        resultsByCallRef.set(block.call_ref, block);
      }
    }
  }
  const ctx: ProjectionContext = {
    ordered,
    resultsByCallRef,
    consumedResultRefs: new Set<string>(),
    lifecycleState,
  };
  return ordered.flatMap((record) => projectSingleRecord(record, ctx));
}

export function projectConversationSummary(
  summary: ConversationSummaryV3,
  isBoundActive: boolean,
): AIConversationSummary {
  return {
    id: conversationRefKey(summary.conversation_ref),
    title: summary.title ?? null,
    preview: summary.last_message_preview ?? null,
    activity: isBoundActive ? 'active' : 'unknown',
    updatedAt: toIsoTimestamp(summary.last_activity_at_ms),
  };
}
