import type { AgyConversationMessage } from '@/generated/protocol/agy/messages/v1';
import type {
  AIConversationItem,
  AIMessageItem,
  AIUnknownItem,
} from '@/shared/ai-conversation';

/**
 * Pure presentation adapter mapping native AGY trajectory steps to Nession's
 * shared `AIConversationItem` view model (#4873 P3).
 *
 * Keeps `web/src/shared/ai-conversation/` completely provider-agnostic:
 * malformed or oversized physical records map honestly to `AIUnknownItem`
 * rather than fabricating message content.
 */
export function mapAgyMessagesToConversationItems(
  messages: readonly AgyConversationMessage[],
): AIConversationItem[] {
  return messages.map((msg): AIConversationItem => {
    if (msg.oversized || msg.parse_diagnostic) {
      const unknown: AIUnknownItem = {
        kind: 'unknown',
        id: msg.item_id,
        timestamp: msg.created_at ?? null,
      };
      return unknown;
    }

    const role = msg.source === 'USER_EXPLICIT' ? 'user' : 'assistant';
    const parts: string[] = [];
    if (msg.content) {
      parts.push(msg.content);
    } else if (msg.thinking) {
      parts.push(msg.thinking);
    } else if (msg.tool_call_count > 0) {
      parts.push(`${msg.tool_call_count} native tool call(s) — inspect Raw Transcripts for details.`);
    } else {
      parts.push(`${msg.source} / ${msg.record_type}`);
    }

    if (msg.truncated_fields && msg.truncated_fields.length > 0) {
      parts.push(`[truncated_fields: ${msg.truncated_fields.join(', ')}]`);
    }

    const item: AIMessageItem = {
      kind: 'message',
      id: msg.item_id,
      role,
      status: 'settled',
      content: [{ type: 'text', text: parts.join('\n') }],
      timestamp: msg.created_at ?? null,
    };
    return item;
  });
}
