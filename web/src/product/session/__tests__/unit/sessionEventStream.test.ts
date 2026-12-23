import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  ackSessionEventSubscription,
  connectSessionEventStream,
  consumeSseBlocks,
  createSessionEventSubscription,
  deleteSessionEventSubscription,
  listSessionEventSubscriptions,
  resetSessionEventSubscription,
} from '../../sessionEventStream';
import type { SessionEventStreamFrame } from '@/generated/protocol/core/server-session-event-list/v1';

function makeSseStream(chunks: string[]): ReadableStream<Uint8Array> {
  const encoder = new TextEncoder();
  return new ReadableStream<Uint8Array>({
    start(controller) {
      for (const chunk of chunks) {
        controller.enqueue(encoder.encode(chunk));
      }
      controller.close();
    },
  });
}

function encodeEnvelope(msgType: string, payload: SessionEventStreamFrame, id?: string): string {
  const idLine = id !== undefined ? `id: ${id}\n` : '';
  return `${idLine}event: ${msgType}\ndata: ${JSON.stringify({
    msg_type: msgType,
    id: 'env-1',
    timestamp: 1,
    payload,
  })}\n\n`;
}

describe('sessionEventStream', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('parses SSE blocks with comments, CRLF, malformed JSON, and trailing remainder', () => {
    const raw =
      ': heartbeat\r\n\r\n' +
      'event: bad\r\ndata: {not-json}\r\n\r\n' +
      'id: 42\r\nevent: session.event.checkpoint\r\n' +
      'data: {"frame":"checkpoint","store_epoch":"ep-1","scanned_through_offset":"42"}\r\n\r\n' +
      'id: 43\r\ndata: partial';
    const parsed = consumeSseBlocks(raw);
    expect(parsed.messages).toHaveLength(1);
    expect(parsed.messages[0]).toEqual({
      id: '42',
      event: 'session.event.checkpoint',
      frame: {
        frame: 'checkpoint',
        store_epoch: 'ep-1',
        scanned_through_offset: '42',
      },
    });
    expect(parsed.remainder).toBe('id: 43\ndata: partial');
  });

  it('streams snapshot, event, checkpoint, reset_required, and omits Last-Event-ID for durable subscriptions', async () => {
    const frames: SessionEventStreamFrame[] = [];
    const staleStates: boolean[] = [];
    const calls: Array<{ url: string; headers: Record<string, string> }> = [];

    const firstBody = makeSseStream([
      encodeEnvelope('session.event.snapshot', {
        frame: 'snapshot',
        store_epoch: 'ep-1',
        retention_floor_offset: '0',
        watermark_offset: '5',
        open_attention: [],
        execution_states: [],
        project_attention_counts: [],
        subscription_id: 'sub-1',
        lease_generation: 2,
        filter_revision: 1,
      }),
      encodeEnvelope(
        'session.event.checkpoint',
        {
          frame: 'checkpoint',
          store_epoch: 'ep-1',
          scanned_through_offset: '6',
          subscription_id: 'sub-1',
          lease_generation: 2,
          filter_revision: 1,
        },
        '6',
      ),
      encodeEnvelope('session.event.reset_required', {
        frame: 'reset_required',
        error_code: 'offset_expired',
        store_epoch: 'ep-1',
        retention_floor_offset: '10',
        high_watermark_offset: '12',
        reason: 'expired',
        irrecoverable_history_gap: true,
      }),
    ]);

    const fetchImpl = vi.fn<typeof fetch>(async (input, init) => {
      calls.push({
        url: String(input),
        headers: (init?.headers ?? {}) as Record<string, string>,
      });
      return new Response(firstBody, { status: 200 });
    });

    const stop = connectSessionEventStream({
      serverUrl: 'wss://nession.example.test/ws',
      authToken: 'secret-token',
      subscriptionId: 'sub-1',
      initialStoreEpoch: 'ep-1',
      initialOffset: '5',
      onFrame: (frame) => frames.push(frame),
      onStaleChange: (stale) => staleStates.push(stale),
      fetchImpl,
    });

    await vi.waitFor(() => {
      expect(frames).toHaveLength(3);
    });
    stop();

    expect(calls[0].url).toContain('/api/v1/events/stream?');
    expect(calls[0].url).toContain('subscription_id=sub-1');
    expect(calls[0].headers.Authorization).toBe('Bearer secret-token');
    expect(calls[0].headers['Last-Event-ID']).toBeUndefined();
    expect(staleStates).toContain(false);
    expect(frames.map((f) => f.frame)).toEqual(['snapshot', 'checkpoint', 'reset_required']);
  });

  it('handles ephemeral start=latest, 410 Gone snapshot reset, and 401/403 terminal stale state', async () => {
    const calls: Array<{ url: string; headers: Record<string, string> }> = [];
    const staleStates: boolean[] = [];

    const fetchImpl = vi
      .fn<typeof fetch>()
      .mockImplementationOnce(async (input, init) => {
        calls.push({
          url: String(input),
          headers: (init?.headers ?? {}) as Record<string, string>,
        });
        return new Response('gone', { status: 410 });
      })
      .mockImplementationOnce(async (input, init) => {
        calls.push({
          url: String(input),
          headers: (init?.headers ?? {}) as Record<string, string>,
        });
        return new Response('unauthorized', { status: 401 });
      });

    const stop = connectSessionEventStream({
      serverUrl: 'https://nession.example.test',
      authToken: 'tok',
      start: 'latest',
      initialStoreEpoch: 'ep-old',
      initialOffset: '3',
      onFrame: () => {},
      onStaleChange: (stale) => staleStates.push(stale),
      fetchImpl,
    });

    await vi.waitFor(() => {
      expect(calls).toHaveLength(2);
    });
    stop();

    expect(calls[0].url).toContain('start=latest');
    expect(calls[0].url).toContain('after_offset=3');
    expect(calls[0].headers['Last-Event-ID']).toBe('3');
    expect(calls[1].url).toContain('include_snapshot=true');
    expect(calls[1].url).not.toContain('after_offset=');
    expect(staleStates).toContain(true);
  });

  it('backs off on non-ok responses and network errors', async () => {
    const staleStates: boolean[] = [];
    const fetchImpl = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(new Response('server error', { status: 503 }))
      .mockRejectedValueOnce(new Error('network down'));

    const stop = connectSessionEventStream({
      serverUrl: 'http://127.0.0.1:8080',
      onFrame: () => {},
      onStaleChange: (stale) => staleStates.push(stale),
      fetchImpl,
    });

    await vi.waitFor(
      () => {
        expect(fetchImpl).toHaveBeenCalledTimes(2);
        expect(staleStates.length).toBeGreaterThanOrEqual(2);
      },
      { timeout: 3000 },
    );
    stop();
  });

  it('calls durable subscription and ACK HTTP endpoints with bearer and CSRF headers', async () => {
    const calls: Array<{ url: string; method: string; headers: Record<string, string>; body?: string }> = [];
    const fetchImpl = vi.fn<typeof fetch>(async (input, init) => {
      calls.push({
        url: String(input),
        method: init?.method ?? 'GET',
        headers: (init?.headers ?? {}) as Record<string, string>,
        body: typeof init?.body === 'string' ? init.body : undefined,
      });
      return new Response(
        JSON.stringify({
          ok: true,
          store_epoch: 'ep-1',
          retention_floor_offset: '0',
          high_watermark_offset: '5',
        }),
        { status: 200, headers: { 'Content-Type': 'application/json' } },
      );
    });

    const opts = {
      serverUrl: 'wss://nession.example.test/ws',
      authToken: 'tok-abc',
      fetchImpl,
    };

    await createSessionEventSubscription(opts, {
      name: 'audit',
      filter: { agent_ids: ['agent-1'] },
      start_position: { mode: 'earliest' },
    });
    await listSessionEventSubscriptions(opts);
    await resetSessionEventSubscription(opts, 'sub/1', {
      expected_filter_revision: 1,
      start_position: { mode: 'latest' },
    });
    await ackSessionEventSubscription(opts, {
      subscription_id: 'sub/1',
      lease_generation: 2,
      store_epoch: 'ep-1',
      scanned_through_offset: '5',
    });
    await deleteSessionEventSubscription(opts, 'sub/1');

    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      'POST https://nession.example.test/api/v1/events/subscriptions',
      'GET https://nession.example.test/api/v1/events/subscriptions',
      'POST https://nession.example.test/api/v1/events/subscriptions/sub%2F1/reset',
      'POST https://nession.example.test/api/v1/events/subscriptions/sub%2F1/ack',
      'DELETE https://nession.example.test/api/v1/events/subscriptions/sub%2F1',
    ]);
    for (const call of calls) {
      expect(call.headers.Authorization).toBe('Bearer tok-abc');
      expect(call.headers['X-Requested-With']).toBe('XMLHttpRequest');
      expect(call.headers['Content-Type']).toBe('application/json');
    }
  });
});
