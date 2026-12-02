import { describe, expect, it } from 'vitest';
import { isAgyCommand, mapAgyMessagesToConversationItems, resolveAgyState } from '../index';

describe('agy capability presence and presentation adapter (#4873 P3)', () => {
  it('resolves active, relevant, available, and unavailable states truthfully', () => {
    expect(isAgyCommand('agy')).toBe(true);
    expect(isAgyCommand('agy.exe')).toBe(true);
    expect(isAgyCommand('claude')).toBe(false);

    expect(resolveAgyState(undefined, undefined)).toBe('unavailable');
    expect(resolveAgyState({ sessionForegroundCommand: 'agy' }, 'agent-1:dev')).toBe('active');
    expect(
      resolveAgyState({ sessionObservedCommands: ['zsh', 'agy'] }, 'agent-1:dev'),
    ).toBe('relevant');
    expect(resolveAgyState({ sessionObservedCommands: ['zsh'] }, 'agent-1:dev')).toBe(
      'available',
    );
  });

  it('maps native AGY trajectory messages to shared AIConversation items without fabricating oversized/malformed records', () => {
    const items = mapAgyMessagesToConversationItems([
      {
        item_id: 'gen1:0',
        record_ref: 'ref-0',
        step_index: 0,
        source: 'USER_EXPLICIT',
        record_type: 'USER_INPUT',
        status: 'DONE',
        created_at: '2026-12-02T05:40:00Z',
        content: 'ship4873',
        thinking: null,
        model: null,
        tool_call_count: 0,
        truncated_fields: [],
        oversized: false,
        parse_diagnostic: null,
        unknown_fields: [],
      },
      {
        item_id: 'gen1:100',
        record_ref: 'ref-1',
        step_index: null,
        source: 'UNKNOWN',
        record_type: 'OVERSIZED_RECORD',
        status: null,
        created_at: null,
        content: null,
        thinking: null,
        model: null,
        tool_call_count: 0,
        truncated_fields: [],
        oversized: true,
        parse_diagnostic: null,
        unknown_fields: [],
      },
      {
        item_id: 'gen1:200',
        record_ref: 'ref-2',
        step_index: null,
        source: 'UNKNOWN',
        record_type: 'MALFORMED_RECORD',
        status: null,
        created_at: null,
        content: null,
        thinking: null,
        model: null,
        tool_call_count: 0,
        truncated_fields: [],
        oversized: false,
        parse_diagnostic: 'malformed_json: unexpected eof',
        unknown_fields: [],
      },
    ]);

    expect(items).toHaveLength(3);
    expect(items[0]).toMatchObject({
      kind: 'message',
      id: 'gen1:0',
      role: 'user',
    });
    expect(items[1]).toEqual({
      kind: 'unknown',
      id: 'gen1:100',
      timestamp: null,
    });
    expect(items[2]).toEqual({
      kind: 'unknown',
      id: 'gen1:200',
      timestamp: null,
    });
  });
});
