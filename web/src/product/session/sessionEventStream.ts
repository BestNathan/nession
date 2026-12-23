import type {
  ClientSessionEventAckPayload,
  ClientSessionEventAckResponse,
} from '@/generated/protocol/core/server-session-event-ack/v1';
import type { SessionEventStreamFrame } from '@/generated/protocol/core/server-session-event-list/v1';
import type {
  ClientSessionEventSubscribeResponse,
  SessionEventFilter,
  SessionEventStartPosition,
} from '@/generated/protocol/core/server-session-event-subscribe/v1';
import { deriveServerHttpOrigin } from '@/shared/lib/serverSocketUrl';

export interface ParsedSseMessage {
  id: string | null;
  event: string;
  frame: SessionEventStreamFrame;
}

function parseSingleSseBlock(block: string): ParsedSseMessage | null {
  const trimmed = block.trim();
  if (!trimmed || trimmed.startsWith(':')) {
    return null;
  }

  let id: string | null = null;
  let eventName = 'message';
  const dataLines: string[] = [];

  for (const line of block.split('\n')) {
    if (!line || line.startsWith(':')) {
      continue;
    }
    const colonIdx = line.indexOf(':');
    const field = colonIdx === -1 ? line : line.slice(0, colonIdx);
    const rawValue = colonIdx === -1 ? '' : line.slice(colonIdx + 1);
    const value = rawValue.startsWith(' ') ? rawValue.slice(1) : rawValue;

    if (field === 'id') {
      id = value;
    } else if (field === 'event') {
      eventName = value;
    } else if (field === 'data') {
      dataLines.push(value);
    }
  }

  if (dataLines.length === 0) {
    return null;
  }

  try {
    const parsed = JSON.parse(dataLines.join('\n')) as {
      payload?: SessionEventStreamFrame;
      frame?: SessionEventStreamFrame['frame'];
    };
    const frame =
      parsed.payload ?? (parsed.frame ? (parsed as SessionEventStreamFrame) : null);
    if (frame && typeof frame === 'object' && 'frame' in frame) {
      return { id, event: eventName, frame };
    }
  } catch {
    // Ignore malformed frame rather than crashing the consumer loop.
  }

  return null;
}

/**
 * Parse complete SSE blocks (`\n\n` or `\r\n\r\n`) from a streaming text buffer,
 * returning parsed canonical `SessionEventStreamFrame` messages and any
 * trailing partial buffer.
 */
export function consumeSseBlocks(buffer: string): {
  messages: ParsedSseMessage[];
  remainder: string;
} {
  const normalized = buffer.replace(/\r\n/g, '\n');
  const parts = normalized.split('\n\n');
  const remainder = parts.pop() ?? '';
  const messages: ParsedSseMessage[] = [];

  for (const block of parts) {
    const parsed = parseSingleSseBlock(block);
    if (parsed) {
      messages.push(parsed);
    }
  }

  return { messages, remainder };
}

export interface SessionEventStreamOptions {
  serverUrl: string;
  authToken?: string | null;
  subscriptionId?: string | null;
  start?: 'latest' | 'earliest' | null;
  initialStoreEpoch?: string | null;
  initialOffset?: string | null;
  onFrame: (frame: SessionEventStreamFrame) => void;
  onStaleChange?: (stale: boolean) => void;
  fetchImpl?: typeof fetch;
}

interface StreamCursorState {
  storeEpoch: string | null;
  cursorOffset: string | null;
  includeSnapshot: boolean;
}

function buildStreamUrlAndHeaders(
  options: SessionEventStreamOptions,
  cursor: StreamCursorState,
): { url: string; headers: Record<string, string> } {
  const origin = deriveServerHttpOrigin(options.serverUrl);
  const params = new URLSearchParams();
  params.set('include_snapshot', cursor.includeSnapshot ? 'true' : 'false');
  if (options.subscriptionId) {
    params.set('subscription_id', options.subscriptionId);
  } else {
    if (options.start) {
      params.set('start', options.start);
    }
    if (cursor.cursorOffset !== null) {
      params.set('after_offset', cursor.cursorOffset);
    }
    if (cursor.storeEpoch !== null) {
      params.set('expected_store_epoch', cursor.storeEpoch);
    }
  }

  const headers: Record<string, string> = {
    Accept: 'text/event-stream',
  };
  const trimmedToken = options.authToken?.trim() ?? '';
  if (trimmedToken.length > 0) {
    headers.Authorization = `Bearer ${trimmedToken}`;
  }
  if (!options.subscriptionId && cursor.cursorOffset !== null) {
    headers['Last-Event-ID'] = cursor.cursorOffset;
  }

  return {
    url: `${origin}/api/v1/events/stream?${params.toString()}`,
    headers,
  };
}

function applyStreamFrameToCursor(
  frame: SessionEventStreamFrame,
  cursor: StreamCursorState,
  onFrame: (frame: SessionEventStreamFrame) => void,
): boolean {
  if (frame.frame === 'snapshot') {
    cursor.storeEpoch = frame.store_epoch;
    cursor.cursorOffset = frame.watermark_offset;
    cursor.includeSnapshot = false;
    onFrame(frame);
    return false;
  }
  if (frame.frame === 'event' || frame.frame === 'checkpoint') {
    cursor.storeEpoch = frame.store_epoch;
    cursor.cursorOffset = frame.scanned_through_offset;
    cursor.includeSnapshot = false;
    onFrame(frame);
    return false;
  }
  cursor.storeEpoch = null;
  cursor.cursorOffset = null;
  cursor.includeSnapshot = true;
  onFrame(frame);
  return true;
}

async function consumeStreamBody(
  body: ReadableStream<Uint8Array>,
  isDisposed: () => boolean,
  cursor: StreamCursorState,
  onFrame: (frame: SessionEventStreamFrame) => void,
): Promise<boolean> {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let buffer = '';
  let resetRequested = false;

  while (!isDisposed()) {
    const { value, done } = await reader.read();
    if (done) {
      break;
    }
    buffer += decoder.decode(value, { stream: true });
    const parsed = consumeSseBlocks(buffer);
    buffer = parsed.remainder;

    for (const msg of parsed.messages) {
      if (applyStreamFrameToCursor(msg.frame, cursor, onFrame)) {
        resetRequested = true;
      }
    }

    if (resetRequested) {
      await reader.cancel().catch(() => {});
      break;
    }
  }

  return resetRequested;
}

/**
 * Connect an authenticated HTTP/SSE stream to `GET /api/v1/events/stream`
 * (#5581, #5658 SC-04 & SC-06).
 *
 * Uses `fetch` + `ReadableStream` so `Authorization: Bearer` travels in HTTP
 * headers and is NEVER placed in URL query parameters. Automatically resets
 * from a fresh snapshot when the Server reports `410 Gone` (`offset_expired` /
 * `store_epoch_mismatch`) or a `reset_required` frame.
 */
export function connectSessionEventStream(options: SessionEventStreamOptions): () => void {
  const fetchFn = options.fetchImpl ?? globalThis.fetch?.bind(globalThis);
  if (!fetchFn) {
    return () => {};
  }

  let disposed = false;
  let activeAbort: AbortController | null = null;
  let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  let attempt = 0;
  const cursor: StreamCursorState = {
    storeEpoch: options.initialStoreEpoch ?? null,
    cursorOffset: options.initialOffset ?? null,
    includeSnapshot: (options.initialOffset ?? null) === null,
  };

  const scheduleReconnect = (delayMs: number) => {
    if (disposed) {
      return;
    }
    if (reconnectTimer !== null) {
      clearTimeout(reconnectTimer);
    }
    reconnectTimer = setTimeout(() => {
      reconnectTimer = null;
      void runStream();
    }, delayMs);
  };

  const scheduleBackoff = () => {
    options.onStaleChange?.(true);
    const backoff = Math.min(1000 * 2 ** Math.min(attempt, 4), 15_000);
    attempt += 1;
    scheduleReconnect(backoff);
  };

  const runStream = async () => {
    if (disposed) {
      return;
    }
    const controller = new AbortController();
    activeAbort = controller;
    const { url, headers } = buildStreamUrlAndHeaders(options, cursor);

    try {
      const response = await fetchFn(url, {
        method: 'GET',
        headers,
        signal: controller.signal,
      });
      if (disposed) {
        return;
      }
      if (response.status === 410) {
        cursor.storeEpoch = null;
        cursor.cursorOffset = null;
        cursor.includeSnapshot = true;
        attempt = 0;
        scheduleReconnect(50);
        return;
      }
      if (response.status === 401 || response.status === 403) {
        options.onStaleChange?.(true);
        return;
      }
      if (!response.ok || !response.body) {
        scheduleBackoff();
        return;
      }

      attempt = 0;
      options.onStaleChange?.(false);
      const resetRequested = await consumeStreamBody(
        response.body,
        () => disposed,
        cursor,
        options.onFrame,
      );
      if (!disposed) {
        options.onStaleChange?.(true);
        scheduleReconnect(resetRequested ? 50 : 1000);
      }
    } catch {
      if (!disposed) {
        scheduleBackoff();
      }
    }
  };

  void runStream();

  return () => {
    disposed = true;
    if (reconnectTimer !== null) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    activeAbort?.abort();
    activeAbort = null;
  };
}

export interface SessionEventHttpOptions {
  serverUrl: string;
  authToken?: string | null;
  fetchImpl?: typeof fetch;
}

function buildJsonHeaders(authToken?: string | null): Record<string, string> {
  const headers: Record<string, string> = {
    Accept: 'application/json',
    'Content-Type': 'application/json',
    'X-Requested-With': 'XMLHttpRequest',
  };
  const trimmedToken = authToken?.trim() ?? '';
  if (trimmedToken.length > 0) {
    headers.Authorization = `Bearer ${trimmedToken}`;
  }
  return headers;
}

export async function createSessionEventSubscription(
  options: SessionEventHttpOptions,
  input: {
    name: string;
    filter?: SessionEventFilter;
    start_position?: SessionEventStartPosition;
  },
): Promise<ClientSessionEventSubscribeResponse> {
  const fetchFn = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
  const origin = deriveServerHttpOrigin(options.serverUrl);
  const response = await fetchFn(`${origin}/api/v1/events/subscriptions`, {
    method: 'POST',
    headers: buildJsonHeaders(options.authToken),
    body: JSON.stringify(input),
  });
  return (await response.json()) as ClientSessionEventSubscribeResponse;
}

export async function listSessionEventSubscriptions(
  options: SessionEventHttpOptions,
): Promise<ClientSessionEventSubscribeResponse> {
  const fetchFn = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
  const origin = deriveServerHttpOrigin(options.serverUrl);
  const response = await fetchFn(`${origin}/api/v1/events/subscriptions`, {
    method: 'GET',
    headers: buildJsonHeaders(options.authToken),
  });
  return (await response.json()) as ClientSessionEventSubscribeResponse;
}

export async function deleteSessionEventSubscription(
  options: SessionEventHttpOptions,
  subscriptionId: string,
): Promise<ClientSessionEventSubscribeResponse> {
  const fetchFn = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
  const origin = deriveServerHttpOrigin(options.serverUrl);
  const response = await fetchFn(
    `${origin}/api/v1/events/subscriptions/${encodeURIComponent(subscriptionId)}`,
    {
      method: 'DELETE',
      headers: buildJsonHeaders(options.authToken),
    },
  );
  return (await response.json()) as ClientSessionEventSubscribeResponse;
}

export async function resetSessionEventSubscription(
  options: SessionEventHttpOptions,
  subscriptionId: string,
  input: {
    filter?: SessionEventFilter;
    expected_filter_revision?: number;
    start_position?: SessionEventStartPosition;
  },
): Promise<ClientSessionEventSubscribeResponse> {
  const fetchFn = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
  const origin = deriveServerHttpOrigin(options.serverUrl);
  const response = await fetchFn(
    `${origin}/api/v1/events/subscriptions/${encodeURIComponent(subscriptionId)}/reset`,
    {
      method: 'POST',
      headers: buildJsonHeaders(options.authToken),
      body: JSON.stringify(input),
    },
  );
  return (await response.json()) as ClientSessionEventSubscribeResponse;
}

export async function ackSessionEventSubscription(
  options: SessionEventHttpOptions,
  payload: ClientSessionEventAckPayload,
): Promise<ClientSessionEventAckResponse> {
  const fetchFn = options.fetchImpl ?? globalThis.fetch.bind(globalThis);
  const origin = deriveServerHttpOrigin(options.serverUrl);
  const response = await fetchFn(
    `${origin}/api/v1/events/subscriptions/${encodeURIComponent(payload.subscription_id)}/ack`,
    {
      method: 'POST',
      headers: buildJsonHeaders(options.authToken),
      body: JSON.stringify(payload),
    },
  );
  return (await response.json()) as ClientSessionEventAckResponse;
}
