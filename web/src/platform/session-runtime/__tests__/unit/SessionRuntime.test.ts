import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { probeScheduler } from '@/platform/probe/ProbeScheduler';
import type { AddressProbeState } from '@/platform/probe/types';
import { createFilesApi } from '@/capabilities/files';
import { createTerminalAgentApi, type RelaySubscriptionProof } from '@/product/terminal';
import { SessionRuntime, type SessionRouteDiagnostic } from '@/platform/session-runtime/SessionRuntime';
import { ATTACH_TIMEOUT_MS, P2P_MAX_RECONNECT, type AttachTransitionResult } from '@/platform/attach/AttachStateMachine';
import { WebSocketService } from '@/platform/socket/WebSocketService';
import type { RelayServerTransport } from '@/platform/attach/relayServerConnection';
import type { ConnectionState } from '@/platform/socket/types';
import type { ConnectionOptions } from '@/platform/terminal-runtime/types';
import type { TerminalInputSeed, TerminalTransport } from '@/platform/terminal-runtime/transport/TerminalTransport';
import type { AttachInfo } from '@/types';

vi.mock('@/platform/socket/clientId', () => ({
  getOrCreateClientId: () => 'unit-client',
}));

const OriginalWebSocket = globalThis.WebSocket;

interface MockWs {
  url: string;
  readyState: number;
  onopen: ((ev: Event) => void) | null;
  onmessage: ((ev: MessageEvent) => void) | null;
  onclose: ((ev: CloseEvent) => void) | null;
  send: ReturnType<typeof vi.fn>;
}

let wsInstances: MockWs[] = [];

function lastWs(): MockWs {
  return wsInstances[wsInstances.length - 1];
}

/**
 * Drain a `client.auth` round trip's microtask chain — reply → router →
 * handshake → connection state → listener → attach. A loop rather than a timer
 * because some of this file's callers run on fake timers, and a loop rather
 * than `flushMicrotasks`' two hops because the chain is longer than the one
 * `requestRelayAttach` was measured for.
 */
async function drainHandshake(): Promise<void> {
  for (let i = 0; i < 8; i += 1) {
    await Promise.resolve();
  }
}

/**
 * Drive the latest mock ws to the open state and answer its `client.auth`
 * handshake — what the Agent does before any frame can be served by an
 * identity (#1429). Async because the handshake is a round trip: the
 * connection reaches 'connected' a microtask after the reply. Pass
 * `answerAuth: false` to leave the connection mid-handshake.
 */
async function openWs({ answerAuth = true }: { answerAuth?: boolean } = {}): Promise<void> {
  const ws = lastWs();
  ws.readyState = 1;
  ws.onopen?.(new Event('open'));
  if (answerAuth) {
    answerPending('client.auth', 'ok', {
      status: 'success',
      message: 'ok',
      client_id: 'unit-client',
    });
  }
  await drainHandshake();
}

/** Every frame the runtime sent, in send order, across all tracked sockets. */
function sentFrames(): { msg_type?: string; id?: string; payload?: unknown }[] {
  const frames: { msg_type?: string; id?: string; payload?: unknown }[] = [];
  for (const ws of wsInstances) {
    for (const call of ws.send.mock.calls) {
      try {
        frames.push(JSON.parse(String(call[0])));
      } catch {
        // non-JSON (binary) frame — ignore
      }
    }
  }
  return frames;
}

/** Count client.attach messages sent on any tracked ws. */
function countClientAttach(): number {
  let count = 0;
  for (const ws of wsInstances) {
    for (const call of ws.send.mock.calls) {
      try {
        const parsed = JSON.parse(String(call[0]));
        if (parsed.msg_type === 'agent.attach') {
          count += 1;
        }
      } catch {
        // non-JSON (binary) frame — ignore
      }
    }
  }
  return count;
}


/**
 * The `needs_bootstrap` value of every `agent.attach` sent on any tracked ws,
 * in send order. `undefined` for a frame that omitted the field — which is a
 * different claim from `false` and the one an older client makes (#321).
 */
function clientAttachBootstrapFlags(): (boolean | undefined)[] {
  const flags: (boolean | undefined)[] = [];
  for (const ws of wsInstances) {
    for (const call of ws.send.mock.calls) {
      try {
        const parsed = JSON.parse(String(call[0]));
        if (parsed.msg_type === 'agent.attach') {
          flags.push(parsed.payload.needs_bootstrap);
        }
      } catch {
        // non-JSON (binary) frame — ignore
      }
    }
  }
  return flags;
}

/** Flush one or two microtask hops (requestRelayAttach defers relay attach). */
async function flushMicrotasks(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
}

/**
 * A Promise whose settlement the test controls, so an in-flight
 * `requestFreshAttach` can be held across an attach-context rotation and then
 * resolved/rejected in a chosen order (#4290). No timer waits are needed.
 */
function deferred<T>(): {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason: unknown) => void;
} {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

/** The `auth_token` of every `client.auth` sent, in send order, across sockets. */
function authTokens(): unknown[] {
  return sentFrames()
    .filter((frame) => frame.msg_type === 'client.auth')
    .map((frame) => (frame.payload as { auth_token?: unknown } | undefined)?.auth_token);
}

/** Open the latest socket and answer its `client.auth` with a refusal. */
function rejectAuth(): void {
  lastWs().readyState = 1;
  lastWs().onopen?.(new Event('open'));
  answerPending('client.auth', 'ok', { status: 'failed', message: 'bad token' });
}

/** Open the latest socket and answer its `client.auth` with success. */
function acceptAuth(): void {
  lastWs().readyState = 1;
  lastWs().onopen?.(new Event('open'));
  answerPending('client.auth', 'ok', {
    status: 'success',
    message: 'ok',
    client_id: 'unit-client',
  });
}

function makeAttachInfo(): AttachInfo {
  return {
    mode: 'p2p',
    session_id: 'agent:s1',
    agent_address: 'ws://a/ws',
    agent_token: 'tok',
    addresses: [
      { url: 'ws://a/ws', label: 'A', network_type: 'lan', priority: 10, status: 'reachable' },
      { url: 'ws://b/ws', label: 'B', network_type: 'vpn', priority: 5, status: 'reachable' },
    ],
  };
}

/**
 * A transport the runtime can hand out in tests: records the options it was
 * built with (which agent API it binds is the whole point of #1309 SC-04)
 * and vi.fn-tracks the seed/flush surface the runtime applies on attach.
 */
interface MockTransport extends TerminalTransport {
  readonly builtWith: ConnectionOptions;
  seedInputCursor: ReturnType<typeof vi.fn<(seed: TerminalInputSeed | undefined) => void>>;
  seedStreamCursor: ReturnType<typeof vi.fn<(streamEpoch: number | undefined, streamCursor: number | undefined) => void>>;
  flushAllOutbound: ReturnType<typeof vi.fn<() => void>>;
  requestReconcile: ReturnType<typeof vi.fn<(epoch: number, afterSeq: number) => Promise<boolean>>>;
}

function makeMockTransport(opts: ConnectionOptions): MockTransport {
  return {
    mode: opts.mode,
    builtWith: opts,
    onOutput: null,
    onResize: null,
    onError: null,
    send: vi.fn(),
    sendResize: vi.fn(),
    seedStreamCursor: vi.fn<(streamEpoch: number | undefined, streamCursor: number | undefined) => void>(),
    seedInputCursor: vi.fn<(seed: TerminalInputSeed | undefined) => void>(),
    flushInputBuffer: vi.fn(),
    flushPendingResize: vi.fn(),
    flushAllOutbound: vi.fn<() => void>(),
    requestReconcile: vi.fn<(epoch: number, afterSeq: number) => Promise<boolean>>()
      .mockResolvedValue(true),
    dispose: vi.fn(),
  };
}

/** Every transport the runtime built, in build order. */
let builtTransports: MockTransport[] = [];

function lastTransport(): MockTransport {
  return builtTransports[builtTransports.length - 1];
}

function makeConfig(overrides: Partial<ConstructorParameters<typeof SessionRuntime>[0]> = {}) {
  return {
    sessionId: 'agent:s1',
    sessionName: 's1',
    attachInfo: makeAttachInfo(),
    orderedUrls: ['ws://a/ws', 'ws://b/ws'],
    manualOverride: null,
    forcedRelay: false,
    addressUrls: ['ws://a/ws', 'ws://b/ws'],
    routeIntentEpoch: 0,
    createFilesApi,
    createTerminalAgentApi,
    createTransport: (opts: ConnectionOptions) => {
      const transport = makeMockTransport(opts);
      builtTransports.push(transport);
      return transport;
    },
    ...overrides,
  };
}

function makeRelayServerConnection(initialState: ConnectionState = 'disconnected') {
  const listeners = new Set<(state: ConnectionState) => void>();
  let current: ConnectionState = initialState;
  const beginRelay = vi.fn();
  return {
    beginRelay,
    endRelay: vi.fn(),
    isReady: () => current === 'connected',
    emit(next: ConnectionState) {
      current = next;
      for (const cb of listeners) {
        cb(current);
      }
    },
    onConnectionStateChange(cb: (state: ConnectionState) => void) {
      listeners.add(cb);
      return () => listeners.delete(cb);
    },
    // The relay-I/O half of RelayServerTransport: the runtime never drives it —
    // that is the transport's half — so inert stubs are the faithful shape here.
    sendRelayInput: vi.fn(),
    sendRelayResize: vi.fn(),
    onRelayOutput: () => () => {},
    onRelayResize: () => () => {},
    onRelayInputAck: () => () => {},
    getControlState: () => ({ role: 'controller' as const }),
    resumeRelayStream: vi.fn().mockRejectedValue(new Error('no Relay stream baseline')),
  } satisfies RelayServerTransport & { emit(state: ConnectionState): void };
}

/** Ids already answered, so a helper cannot settle the same request twice. */
let answeredIds = new Set<string>();

/** How many `control.ping` requests have gone out on any tracked ws. */
function countPings(): number {
  let count = 0;
  for (const ws of wsInstances) {
    for (const call of ws.send.mock.calls) {
      try {
        if (JSON.parse(String(call[0])).msg_type === 'control.ping') {
          count += 1;
        }
      } catch {
        // non-JSON (binary) frame — ignore
      }
    }
  }
  return count;
}

/**
 * Reply to every tracked request of `type` that has not been answered yet.
 *
 * Tracked by id rather than "always the first": answering an already-settled
 * request is a no-op, so a helper that re-answered the oldest ping would leave
 * every later one to time out and would make a healthy transport look dead.
 */
function answerPending(type: string, replyType: string, payload: unknown = {}): number {
  let answered = 0;
  for (const ws of wsInstances) {
    for (const call of ws.send.mock.calls) {
      let parsed: { msg_type?: string; id?: string };
      try {
        parsed = JSON.parse(String(call[0]));
      } catch {
        continue;
      }
      if (parsed.msg_type !== type || !parsed.id || answeredIds.has(parsed.id)) {
        continue;
      }
      answeredIds.add(parsed.id);
      // The agent answers as `make_response(&self.id, …)` — the reply
      // carries the request's own id, which is what the request layer
      // matches on. Reproducing that is the point: a reply with a different
      // id would prove nothing about correlation.
      ws.onmessage?.({
        // The canonical envelope always carries its sender timestamp; the P2P
        // transport now rejects a frame that lacks it (#4070).
        data: JSON.stringify({
          msg_type: replyType,
          id: parsed.id,
          timestamp: Date.now(),
          payload,
        }),
      } as MessageEvent);
      answered += 1;
    }
  }
  return answered;
}

/** Ack every pending `agent.attach`: the difference between a runtime that
 * reaches `attached` and one that sits in `connecting` until it times out. */
function answerAttach(): number {
  return answerPending('agent.attach', 'ok');
}

function answerPings(): number {
  return answerPending('control.ping', 'control.pong');
}

describe('SessionRuntime', () => {
  beforeEach(() => {
    wsInstances = [];
    answeredIds = new Set();
    builtTransports = [];
    vi.stubGlobal('WebSocket', class {
      static CONNECTING = 0;
      static OPEN = 1;
      url: string;
      readyState = 0;
      binaryType = 'arraybuffer';
      onopen: ((ev: Event) => void) | null = null;
      onmessage: ((ev: MessageEvent) => void) | null = null;
      onerror: ((ev: Event) => void) | null = null;
      onclose: ((ev: CloseEvent) => void) | null = null;
      send = vi.fn();
      close = vi.fn();

      constructor(url: string) {
        this.url = url;
        wsInstances.push(this);
      }
    });
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    globalThis.WebSocket = OriginalWebSocket;
  });

  it('never infers a parser-applied cursor from a socket, bootstrap, or untrusted event (#1965)', () => {
    const rt = new SessionRuntime(makeConfig({ attachInfo: null, addressUrls: [] }));
    expect(rt.terminalAppliedSnapshot).toBeNull();
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 });
    rt.noteBootstrapApplied();
    expect(rt.terminalAppliedSnapshot).toBeNull();
    rt.dispose();
  });

  it('advances parsed output only from an explicit verified epoch baseline (#1965)', () => {
    const rt = new SessionRuntime(makeConfig({ attachInfo: null, addressUrls: [] }));
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 4 });
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 6 });
    expect(rt.terminalAppliedSnapshot?.appliedSeq).toBe(4);
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 5 });
    expect(rt.terminalAppliedSnapshot?.appliedSeq).toBe(6);
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 5 });
    expect(rt.terminalAppliedSnapshot?.appliedSeq).toBe(6);
    expect(rt.terminalAppliedSnapshot?.ackSentSeq).toBe(0); // no network output ACK
    rt.dispose();
  });

  it('surfaces an observed history gap and clears it only on a complete repair (#2155)', async () => {
    const rt = new SessionRuntime(makeConfig({ hasSessionOutput: () => true }));
    expect(rt.getSnapshot().historyDegraded).toBe(false);

    // A first attach that asked for history is not a degraded session: no
    // output was lost, the buffer was simply empty.
    rt.setTransportReady(true);
    rt.buildTransport();
    await openWs();
    answerAttach();
    await flushMicrotasks();
    expect(rt.getSnapshot().historyDegraded).toBe(false);

    // An observed hole is.
    rt.noteStreamTruncated();
    expect(rt.getSnapshot().historyDegraded).toBe(true);

    // The transport drops, the Auto policy retires the candidate, and the next
    // attach requests a bootstrap — that request arms the repair.
    lastWs().onclose?.(new Event('close') as unknown as CloseEvent);
    expect(rt.onCandidateDisconnected()).toBe('next-candidate');
    await openWs();
    answerAttach();
    await flushMicrotasks();
    // Only the applied complete snapshot clears the notice.
    rt.noteBootstrapApplied();
    expect(rt.getSnapshot().historyDegraded).toBe(false);
    rt.dispose();
  });

  it('submits P2P output ACK only after verified contiguous parser callbacks (#2006)', async () => {
    const rt = new SessionRuntime(makeConfig({ hasSessionOutput: () => true }));
    rt.setTransportReady(true);
    rt.buildTransport();
    await openWs();
    await flushMicrotasks();
    answerPending('agent.attach', 'ok', {
      stream_epoch: 7, stream_cursor: 3, subscriber_generation: 41,
    });
    await flushMicrotasks();
    expect(rt.attachState.phase).toBe('attached');
    vi.useFakeTimers();
    const outputAcks = () => sentFrames()
      .filter((frame) => frame.msg_type === 'agent.terminal.output.applied');
    // Socket receipt and an attach cursor cannot establish parser progress.
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 });
    expect(outputAcks()).toHaveLength(0);
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 2 }); // gap, do not ACK
    expect(outputAcks()).toHaveLength(0);
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 });
    expect(outputAcks()).toHaveLength(0); // contiguous progress is batched
    await vi.advanceTimersByTimeAsync(32);
    expect(outputAcks()).toHaveLength(1);
    expect(outputAcks()[0].payload).toEqual({
      session_name: 's1',
      subscriber_generation: 41,
      stream_epoch: 7,
      renderer_generation: rt.terminalAppliedSnapshot?.generation,
      applied_through: 2,
    });
    expect(rt.terminalAppliedSnapshot?.ackSentSeq).toBe(2);
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 2 }); // duplicate
    expect(outputAcks()).toHaveLength(1);
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 3 });
    expect(outputAcks()).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(32);
    expect(outputAcks()).toHaveLength(2);
    expect(rt.terminalAppliedSnapshot?.ackSentSeq).toBe(3);
    rt.noteStreamTruncated(); // revoked proof, no phantom future ACK
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 4 });
    expect(outputAcks()).toHaveLength(2);
    rt.dispose();
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 5 });
    expect(outputAcks()).toHaveLength(2);
  });

  it('bounds parser ACK chatter and flushes early at byte or event pressure (#2867)', async () => {
    const rt = new SessionRuntime(makeConfig({ hasSessionOutput: () => true }));
    rt.setTransportReady(true);
    rt.buildTransport();
    await openWs();
    await flushMicrotasks();
    answerPending('agent.attach', 'ok', {
      stream_epoch: 7, stream_cursor: 200, subscriber_generation: 41,
    });
    await flushMicrotasks();
    vi.useFakeTimers();
    const acks = () => sentFrames()
      .filter((f) => f.msg_type === 'agent.terminal.output.applied');
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });

    for (let seq = 1; seq <= 63; seq += 1) {
      rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: seq }, 1);
    }
    expect(acks()).toHaveLength(0);
    await vi.advanceTimersByTimeAsync(31);
    expect(acks()).toHaveLength(0);
    await vi.advanceTimersByTimeAsync(1);
    expect(acks()).toHaveLength(1);
    expect(acks()[0].payload).toMatchObject({ applied_through: 63 });

    // A 256 KiB parsed output frame must not wait behind the timer.
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 64 }, 256 * 1024);
    expect(acks()).toHaveLength(2);
    expect(acks()[1].payload).toMatchObject({ applied_through: 64 });

    // Similarly, many tiny output/resize positions cannot exhaust the
    // Agent's 1024-event credit ledger while a timer waits.
    for (let seq = 65; seq <= 128; seq += 1) {
      rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: seq }, 0);
    }
    expect(acks()).toHaveLength(3);
    expect(acks()[2].payload).toMatchObject({ applied_through: 128 });
    await vi.advanceTimersByTimeAsync(32);
    expect(acks()).toHaveLength(3); // no trailing duplicate timer
    rt.dispose();
  });

  it('revokes queued parser ACKs across generation changes and retries only real send failures (#2867)', async () => {
    const rt = new SessionRuntime(makeConfig({ hasSessionOutput: () => true }));
    rt.setTransportReady(true);
    rt.buildTransport();
    await openWs();
    await flushMicrotasks();
    answerPending('agent.attach', 'ok', {
      stream_epoch: 7, stream_cursor: 10, subscriber_generation: 41,
    });
    await flushMicrotasks();
    vi.useFakeTimers();
    const acks = () => sentFrames()
      .filter((f) => f.msg_type === 'agent.terminal.output.applied');
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 }, 12);
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
    await vi.advanceTimersByTimeAsync(32);
    expect(acks()).toHaveLength(0); // old renderer's timer cannot flush

    const api = rt.getAgentTerminalApi()!;
    const send = api.sendOutputApplied;
    api.sendOutputApplied = () => false;
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 }, 10);
    await vi.advanceTimersByTimeAsync(32);
    expect(rt.terminalAppliedSnapshot?.ackSentSeq).toBe(0);
    api.sendOutputApplied = send;
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 2 }, 10);
    await vi.advanceTimersByTimeAsync(32);
    expect(acks()).toHaveLength(1);
    expect(acks()[0].payload).toMatchObject({ applied_through: 2 });
    expect(rt.terminalAppliedSnapshot?.ackSentSeq).toBe(2);

    // A stream hole revokes the queued prefix.
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 3 }, 1);
    rt.noteStreamTruncated();
    await vi.advanceTimersByTimeAsync(32);
    expect(acks()).toHaveLength(1);

    // A replaced renderer cannot let the old timer confirm its prefix.
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 }, 1);
    rt.noteRendererReplaced();
    await vi.advanceTimersByTimeAsync(32);
    expect(acks()).toHaveLength(1);

    // A route-intent change retires the old batch before its timer fires.
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 }, 1);
    rt.updateContext({ routeIntentEpoch: 1 });
    await vi.advanceTimersByTimeAsync(32);
    expect(acks()).toHaveLength(1);

    // Disposal cancels a final queued prefix.
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 }, 1);
    rt.dispose();
    await vi.advanceTimersByTimeAsync(32);
    expect(acks()).toHaveLength(1); // disposed runtime never sends
  });

  it('defers the atomic-bootstrap ACK until the attach reply states its identity (#2120)', async () => {
    const rt = new SessionRuntime(makeConfig({ hasSessionOutput: () => true }));
    rt.setTransportReady(true);
    rt.buildTransport();
    await openWs();
    await flushMicrotasks();
    // The Agent sends its atomic event-log prefix *before* the attach reply,
    // so the parser frontier can exist while the subscriber identity does not.
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 3 });
    const acks = () => sentFrames()
      .filter((frame) => frame.msg_type === 'agent.terminal.output.applied');
    expect(acks()).toHaveLength(0);
    answerPending('agent.attach', 'ok', {
      stream_epoch: 7, stream_cursor: 3, subscriber_generation: 41,
    });
    await flushMicrotasks();
    expect(rt.attachState.phase).toBe('attached');
    expect(acks()).toHaveLength(1);
    expect(acks()[0].payload).toEqual({
      session_name: 's1',
      subscriber_generation: 41,
      stream_epoch: 7,
      renderer_generation: rt.terminalAppliedSnapshot?.generation,
      applied_through: 3,
    });
    expect(rt.terminalAppliedSnapshot?.ackSentSeq).toBe(3);
    rt.dispose();
  });

  it('legacy P2P attach without subscriber generation never sends output ACK (#2006)', async () => {
    const rt = new SessionRuntime(makeConfig({ hasSessionOutput: () => true }));
    rt.setTransportReady(true);
    rt.buildTransport();
    await openWs();
    await flushMicrotasks();
    answerPending('agent.attach', 'ok', { stream_epoch: 7, stream_cursor: 1 });
    await flushMicrotasks();
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 });
    expect(sentFrames().filter((f) => f.msg_type === 'agent.terminal.output.applied')).toHaveLength(0);
    expect(rt.terminalAppliedSnapshot?.ackSentSeq).toBe(0);
    rt.dispose();
  });

  it('uses the response-less progress notification only when the Agent negotiated it (#2877)', async () => {
    const rt = new SessionRuntime(makeConfig({ hasSessionOutput: () => true }));
    rt.setTransportReady(true);
    rt.buildTransport();
    await openWs();
    await flushMicrotasks();
    answerPending('agent.attach', 'ok', {
      stream_epoch: 7, stream_cursor: 3, subscriber_generation: 41,
      terminal_capabilities: ['terminal-progress-notifications-v1'],
    });
    await flushMicrotasks();
    expect(rt.attachState.phase).toBe('attached');

    const progress = () => sentFrames()
      .filter((frame) => frame.msg_type === 'client.terminal.output.progress');
    const applied = () => sentFrames()
      .filter((frame) => frame.msg_type === 'agent.terminal.output.applied');
    vi.useFakeTimers();
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 });
    expect(progress()).toHaveLength(0); // #2867 batching still owns cadence
    await vi.advanceTimersByTimeAsync(32);

    expect(progress()).toHaveLength(1);
    // The negotiated path never sends the v1 operation, so no `ok` reply is
    // possible for ordinary parser progress.
    expect(applied()).toHaveLength(0);
    expect(progress()[0].payload).toEqual({
      session_name: 's1',
      subscriber_generation: 41,
      stream_epoch: 7,
      renderer_generation: rt.terminalAppliedSnapshot?.generation,
      applied_through: 1,
    });
    vi.useRealTimers();
    rt.dispose();
  });

  it('recovers once from a valid reconcile notice, from the trusted parser prefix (#2877)', async () => {
    const rt = new SessionRuntime(makeConfig({ hasSessionOutput: () => true }));
    rt.setTransportReady(true);
    rt.buildTransport();
    await openWs();
    await flushMicrotasks();
    answerPending('agent.attach', 'ok', {
      stream_epoch: 7, stream_cursor: 3, subscriber_generation: 41,
      terminal_capabilities: ['terminal-progress-notifications-v1'],
    });
    await flushMicrotasks();
    vi.useFakeTimers();
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 });
    await vi.advanceTimersByTimeAsync(32);
    const progress = () => sentFrames()
      .filter((frame) => frame.msg_type === 'client.terminal.output.progress');
    expect(progress()).toHaveLength(1);

    let settle!: (ok: boolean) => void;
    const recovery = new Promise<boolean>((resolve) => { settle = resolve; });
    lastTransport().requestReconcile.mockReturnValue(recovery);
    rt.noteReconcileRequired({
      sessionName: 's1', subscriberGeneration: 41, streamEpoch: 7,
      headSeq: 5, reason: 'progress-ahead-of-issued', action: 'resume',
    });

    // Exactly one recovery, from the last trusted parser-applied position.
    expect(lastTransport().requestReconcile).toHaveBeenCalledTimes(1);
    expect(lastTransport().requestReconcile).toHaveBeenCalledWith(7, 1);
    // A second notice while recovery is in flight is ignored (single-flight).
    rt.noteReconcileRequired({
      sessionName: 's1', subscriberGeneration: 41, streamEpoch: 7,
      headSeq: 5, reason: 'progress-ahead-of-issued', action: 'resume',
    });
    expect(lastTransport().requestReconcile).toHaveBeenCalledTimes(1);
    expect(rt.getSnapshot().streamState).toBe('degraded-live');

    // Parser progress is not submitted while the proof is outstanding, even
    // when the #2867 cadence timer fires.
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 2 });
    await vi.advanceTimersByTimeAsync(32);
    expect(progress()).toHaveLength(1);

    settle(true);
    await flushMicrotasks();
    // The complete replay resumes reporting at the advanced frontier.
    expect(progress()).toHaveLength(2);
    expect(progress()[1].payload).toMatchObject({ applied_through: 2 });
    expect(rt.getSnapshot().streamState).toBe('synchronized');
    vi.useRealTimers();
    rt.dispose();
  });

  it('ignores a stale or foreign reconcile notice and degrades when replay cannot prove continuity (#2877)', async () => {
    const rt = new SessionRuntime(makeConfig({ hasSessionOutput: () => true }));
    rt.setTransportReady(true);
    rt.buildTransport();
    await openWs();
    await flushMicrotasks();
    answerPending('agent.attach', 'ok', {
      stream_epoch: 7, stream_cursor: 3, subscriber_generation: 41,
      terminal_capabilities: ['terminal-progress-notifications-v1'],
    });
    await flushMicrotasks();
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 });

    for (const notice of [
      { sessionName: 'other', subscriberGeneration: 41, streamEpoch: 7,
        headSeq: 5, reason: 'progress-ahead-of-issued' as const, action: 'resume' as const },
      { sessionName: 's1', subscriberGeneration: 40, streamEpoch: 7,
        headSeq: 5, reason: 'progress-ahead-of-issued' as const, action: 'resume' as const },
      { sessionName: 's1', subscriberGeneration: 41, streamEpoch: 8,
        headSeq: 5, reason: 'progress-ahead-of-issued' as const, action: 'resume' as const },
    ]) {
      rt.noteReconcileRequired(notice);
    }
    expect(lastTransport().requestReconcile).not.toHaveBeenCalled();
    expect(rt.terminalAppliedSnapshot).not.toBeNull();

    // A current notice whose replay cannot be proven takes the checkpoint
    // path and leaves the terminal explicitly degraded, never synchronized.
    lastTransport().requestReconcile.mockResolvedValue(false);
    rt.noteReconcileRequired({
      sessionName: 's1', subscriberGeneration: 41, streamEpoch: 7,
      headSeq: 9, reason: 'progress-ahead-of-issued', action: 'resume',
    });
    await flushMicrotasks();
    await flushMicrotasks();
    expect(rt.terminalAppliedSnapshot).toBeNull();
    expect(rt.getSnapshot().historyDegraded).toBe(true);
    // The fresh attach may already have moved the phase out of `attached`;
    // either way the terminal never claims synchronization.
    expect(['degraded-live', 'unavailable']).toContain(rt.getSnapshot().streamState);
    rt.dispose();
  });

  it('invalidates parser proof on a gap, transport loss or invalid rebind (#1965)', () => {
    const rt = new SessionRuntime(makeConfig({ attachInfo: null, addressUrls: [] }));
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 1 });
    rt.noteStreamTruncated();
    expect(rt.terminalAppliedSnapshot).toBeNull();
    rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 2 });
    expect(rt.terminalAppliedSnapshot).toBeNull();

    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 8, appliedThrough: 0 });
    rt.setTransportReady(true);
    rt.setTransportReady(false);
    expect(rt.terminalAppliedSnapshot).toBeNull();

    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 9, appliedThrough: 0 });
    expect(() => rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 0, appliedThrough: 0 })).toThrow(RangeError);
    expect(rt.terminalAppliedSnapshot).toBeNull();

    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 10, appliedThrough: 0 });
    rt.dispose();
    rt.noteStreamEventParsed({ streamEpoch: 10, streamSeq: 1 });
    expect(rt.terminalAppliedSnapshot).toBeNull();
  });

  it('selects its session at construction — idle promotes to connecting with no React driver (#1309 SC-01)', () => {
    const rt = new SessionRuntime(makeConfig());
    // The dispatch is synchronous in the constructor: a runtime that outlives
    // its React tree (registry lease) still attaches, because selection is a
    // construction fact rather than an effect noticing the runtime.
    expect(rt.attachState.phase).toBe('connecting');
    expect(rt.getSnapshot().phase).toBe('connecting');
    rt.dispose();
  });

  it('binds the browser identity on the P2P socket before anything depends on it (#1429)', async () => {
    // The Agent roles and authorizes every attach/control/input by the
    // connection's `client_id`, which only `client.auth` sets — without it the
    // connection is `unknown-client`, a different principal from the browser's
    // own id, and the two sides disagree about who controls the session.
    const rt = new SessionRuntime(makeConfig());
    rt.setTransportReady(true);
    await openWs();

    const frames = sentFrames();
    const authIndex = frames.findIndex((f) => f.msg_type === 'client.auth');
    expect(authIndex).toBeGreaterThanOrEqual(0);
    expect(frames[authIndex].payload).toMatchObject({ client_id: 'unit-client' });
    // The attach's meaning depends on that identity, so the Agent must read it
    // after the auth: order on this one socket is what guarantees it.
    const attachIndex = frames.findIndex((f) => f.msg_type === 'agent.attach');
    expect(attachIndex).toBeGreaterThan(authIndex);
    rt.dispose();
  });

  it('holds the attach until the identity handshake is answered (#1429)', async () => {
    // The gate is the point: an identity sent *at some point* would still race
    // the attach, and the Agent would serve it as `unknown-client`.
    const rt = new SessionRuntime(makeConfig());
    rt.setTransportReady(true);
    await openWs({ answerAuth: false });

    expect(rt.connectionState).toBe('connecting');
    expect(countClientAttach()).toBe(0);

    answerPending('client.auth', 'ok', {
      status: 'success',
      message: 'ok',
      client_id: 'unit-client',
    });
    await drainHandshake();

    expect(rt.connectionState).toBe('connected');
    expect(countClientAttach()).toBe(1);
    rt.dispose();
  });

  it('dials the plan\'s first candidate at construction — no gate, no probe wait (#1430)', () => {
    // The issue's scenario, at the runtime's level: candidate A answers in
    // 30 ms and candidate B would time out at 3 s, but the runtime can see
    // neither measurement — the plan is the advertisement's own order and the
    // first entry is dialled synchronously, with no readiness signal to wait
    // for and no second socket.
    const rt = new SessionRuntime(makeConfig());
    expect(wsInstances).toHaveLength(1);
    expect(lastWs().url).toBe('ws://a/ws');
    expect(rt.activeUrl).toBe('ws://a/ws');
    expect(rt.getAgentTerminalApi()).not.toBeNull();
    expect(rt.getFilesApi()).not.toBeNull();
    rt.dispose();
  });

  it('clears client when forced to relay', () => {
    const rt = new SessionRuntime(makeConfig());
    rt.updateContext({ forcedRelay: true });
    expect(rt.activeUrl).toBeNull();
    expect(rt.getAgentTerminalApi()).toBeNull();
    expect(rt.getFilesApi()).toBeNull();
    rt.dispose();
  });

  it('advances candidate and reconfigures client on disconnect', () => {
    const rt = new SessionRuntime(makeConfig());
    expect(rt.onCandidateDisconnected()).toBe('next-candidate');
    expect(rt.activeUrl).toBe('ws://b/ws');
    rt.dispose();
  });

  it('presents the durable Agent token as client.auth and keeps it out of the URL (#3440)', async () => {
    const rt = new SessionRuntime(makeConfig());
    rt.setTransportReady(true);
    rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
    await openWs();
    await flushMicrotasks();
    answerAttach();
    await flushMicrotasks();

    expect(lastWs().url).toBe('ws://a/ws');
    const auth = sentFrames().filter((frame) => frame.msg_type === 'client.auth');
    expect(auth).toHaveLength(1);
    expect(auth[0].payload).toMatchObject({
      auth_token: 'tok',
      client_id: 'unit-client',
      capabilities: ['session.scoped_id.v1'],
    });
    rt.dispose();
  });

  it('reuses the cached Agent token on an ordinary reconnect without refetching (#3440)', async () => {
    const requestFreshAttach = vi.fn();
    const rt = new SessionRuntime(makeConfig({ requestFreshAttach }));
    rt.setTransportReady(true);
    rt.buildTransport();
    await openWs();
    await flushMicrotasks();
    answerAttach();
    await flushMicrotasks();

    lastWs().onclose?.(new Event('close') as unknown as CloseEvent);
    rt.resumeOnForeground();
    await flushMicrotasks();
    await openWs();

    expect(requestFreshAttach).not.toHaveBeenCalled();
    const auth = sentFrames().filter((frame) => frame.msg_type === 'client.auth');
    expect(auth).toHaveLength(2);
    expect(auth[1].payload).toMatchObject({ auth_token: 'tok' });
    rt.dispose();
  });

  it('refetches the Agent token after an identity rejection and redials with it (#3440)', async () => {
    vi.useFakeTimers();
    try {
      const fresh: AttachInfo = { ...makeAttachInfo(), agent_token: 'fresh-token' };
      const requestFreshAttach = vi.fn().mockResolvedValue(fresh);
      const rt = new SessionRuntime(makeConfig({ requestFreshAttach }));
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      const before = wsInstances.length;

      lastWs().readyState = 1;
      lastWs().onopen?.(new Event('open'));
      answerPending('client.auth', 'ok', { status: 'failed', message: 'bad token' });
      await drainHandshake();
      await vi.advanceTimersByTimeAsync(2_000);
      await drainHandshake();

      expect(requestFreshAttach).toHaveBeenCalledWith('agent:s1');
      expect(wsInstances.length).toBe(before + 1);
      expect(lastWs().url).toBe('ws://a/ws');
      await openWs();
      const auth = sentFrames().filter((frame) => frame.msg_type === 'client.auth');
      expect(auth[auth.length - 1].payload).toMatchObject({ auth_token: 'fresh-token' });
      rt.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it('refetches after the Server authenticates when the rejection could not reach it (#3440)', async () => {
    const fresh: AttachInfo = { ...makeAttachInfo(), agent_token: 'fresh-token' };
    const requestFreshAttach = vi.fn()
      .mockRejectedValueOnce(new Error('server unavailable'))
      .mockResolvedValueOnce(fresh);
    const rt = new SessionRuntime(makeConfig({ requestFreshAttach }));
    rt.setTransportReady(true);
    rt.attachController.dispatch({ type: 'SESSION_SELECTED' });

    lastWs().readyState = 1;
    lastWs().onopen?.(new Event('open'));
    answerPending('client.auth', 'ok', { status: 'failed', message: 'bad token' });
    await drainHandshake();
    await flushMicrotasks();
    expect(requestFreshAttach).toHaveBeenCalledTimes(1);

    const before = wsInstances.length;
    rt.resumeAfterServerAuthenticated();
    await drainHandshake();
    expect(requestFreshAttach).toHaveBeenCalledTimes(2);
    expect(wsInstances.length).toBe(before + 1);
    await openWs();
    const auth = sentFrames().filter((frame) => frame.msg_type === 'client.auth');
    expect(auth[auth.length - 1].payload).toMatchObject({ auth_token: 'fresh-token' });
    rt.dispose();
  });

  it('adopts fresh candidate membership for the same Session and fences a backwards stale sync (#4618 SC-06)', async () => {
    vi.useFakeTimers();
    try {
      const base = makeAttachInfo();
      const fresh: AttachInfo = {
        ...base,
        agent_token: 'fresh-token',
        agent_address: 'ws://c/ws',
        addresses: [
          { url: 'ws://c/ws', label: 'C', network_type: 'lan', priority: 10, status: 'reachable' },
        ],
      };
      const requestFreshAttach = vi.fn().mockResolvedValue(fresh);
      const rt = new SessionRuntime(makeConfig({ requestFreshAttach }));
      const events: { type: string; attachInfo?: AttachInfo }[] = [];
      rt.subscribeRuntimeEvents((event) => events.push(event as { type: string; attachInfo?: AttachInfo }));
      const previousGeneration = rt.getSnapshot().transportGeneration;
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });

      lastWs().readyState = 1;
      lastWs().onopen?.(new Event('open'));
      answerPending('client.auth', 'ok', { status: 'failed', message: 'bad token' });
      await drainHandshake();
      await vi.advanceTimersByTimeAsync(2_000);
      await drainHandshake();

      // The fresh reply adopted new membership for the SAME Session, atomically
      // with the credential, and announced it for the composition owner.
      expect(requestFreshAttach).toHaveBeenCalledWith('agent:s1');
      expect(events.some((e) => e.type === 'attach-inventory-adopted'
        && e.attachInfo?.agent_token === 'fresh-token')).toBe(true);
      expect(rt.activeUrl).toBe('ws://c/ws');
      expect(rt.getSnapshot().transportGeneration).toBeGreaterThan(previousGeneration);

      // A backwards React sync still carrying the superseded credential and the
      // old addresses must not revert the adopted inventory/credential.
      rt.updateContext({ attachInfo: base, addressUrls: ['ws://a/ws', 'ws://b/ws'] });
      expect(rt.activeUrl).toBe('ws://c/ws');
      rt.updateContext({ routeIntentEpoch: 1 });
      await drainHandshake();
      await openWs();
      const auth = sentFrames().filter((frame) => frame.msg_type === 'client.auth');
      expect(auth[auth.length - 1].payload).toMatchObject({ auth_token: 'fresh-token' });
      rt.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it('ignores a pending Auto credential refresh after the user pins a P2P route', async () => {
    const pending = deferred<AttachInfo>();
    const requestFreshAttach = vi.fn().mockReturnValue(pending.promise);
    const rt = new SessionRuntime(makeConfig({ requestFreshAttach }));
    const events = vi.fn();
    rt.subscribeRuntimeEvents(events);

    rejectAuth();
    await drainHandshake();
    expect(requestFreshAttach).toHaveBeenCalledTimes(1);
    rt.updateContext({ routeIntentEpoch: 1, manualOverride: 'ws://b/ws', addressUrls: ['ws://b/ws'] });
    pending.resolve({ ...makeAttachInfo(), agent_token: 'retired-refresh' });
    await drainHandshake();

    expect(rt.activeUrl).toBe('ws://b/ws');
    expect(events.mock.calls.some(([event]) => event.type === 'attach-inventory-adopted')).toBe(false);
    rt.dispose();
  });

  it('fences a superseded token refresh: a stale response never replaces the newer attach token (#4290 SC-01)', async () => {
    vi.useFakeTimers();
    try {
      const staleA = deferred<AttachInfo>();
      const requestFreshAttach = vi.fn()
        .mockImplementationOnce(() => staleA.promise)
        .mockResolvedValue({ ...makeAttachInfo(), agent_token: 'T1' });
      const rt = new SessionRuntime(makeConfig({ requestFreshAttach }));
      rt.setTransportReady(true);

      // The Agent refuses T0, so refresh A starts through requestFreshAttach and
      // is held pending.
      rejectAuth();
      await drainHandshake();
      expect(requestFreshAttach).toHaveBeenCalledTimes(1);
      expect(requestFreshAttach).toHaveBeenCalledWith('agent:s1');

      // A newer attach context for the SAME public Session rotates the token to
      // T1; updateContext invalidates the cached token and fences A.
      rt.updateContext({ attachInfo: { ...makeAttachInfo(), agent_token: 'T1' } });

      // The old request A resolves late with the stale T0.
      staleA.resolve({ ...makeAttachInfo(), agent_token: 'tok' });
      await drainHandshake();

      // The rejection's scheduled reconnect now dials. It must present the
      // newer T1, never the stale T0 the superseded response carried.
      const before = wsInstances.length;
      await vi.advanceTimersByTimeAsync(2_000);
      expect(wsInstances.length).toBe(before + 1);
      lastWs().readyState = 1;
      lastWs().onopen?.(new Event('open'));
      const tokens = authTokens();
      expect(tokens[tokens.length - 1]).toBe('T1');

      // T1 is accepted and the Session continues without another refetch.
      acceptAuth();
      await drainHandshake();
      expect(rt.connectionState).toBe('connected');
      expect(requestFreshAttach).toHaveBeenCalledTimes(1);
      rt.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it('a superseded refresh cannot drive an obsolete forced reconnect (#4290 SC-02)', async () => {
    vi.useFakeTimers();
    try {
      const staleA = deferred<AttachInfo>();
      const requestFreshAttach = vi.fn()
        .mockImplementationOnce(() => staleA.promise)
        .mockResolvedValue({ ...makeAttachInfo(), agent_token: 'T1' });
      const rt = new SessionRuntime(makeConfig({ requestFreshAttach }));
      rt.setTransportReady(true);
      rejectAuth();
      await drainHandshake();
      expect(requestFreshAttach).toHaveBeenCalledTimes(1);

      // The Server authenticated-ready wake (#3358) shares the in-flight A.
      rt.resumeAfterServerAuthenticated();
      await drainHandshake();
      expect(requestFreshAttach).toHaveBeenCalledTimes(1);

      // A newer attach context T1 supersedes A's generation.
      rt.updateContext({ attachInfo: { ...makeAttachInfo(), agent_token: 'T1' } });

      const before = wsInstances.length;
      staleA.resolve({ ...makeAttachInfo(), agent_token: 'tok' });
      await drainHandshake();

      // A superseded refresh returns false, so refreshAgentTokenAndReconnect
      // must NOT rebuild the transport with the obsolete credential.
      expect(wsInstances.length).toBe(before);

      // The rejection's own scheduled reconnect still recovers, presenting T1.
      await vi.advanceTimersByTimeAsync(2_000);
      expect(wsInstances.length).toBe(before + 1);
      lastWs().readyState = 1;
      lastWs().onopen?.(new Event('open'));
      const tokens = authTokens();
      expect(tokens[tokens.length - 1]).toBe('T1');
      acceptAuth();
      await drainHandshake();
      expect(rt.connectionState).toBe('connected');
      rt.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it('a superseded refresh cannot clear a newer refresh single-flight ownership (#4290 SC-02)', async () => {
    vi.useFakeTimers();
    try {
      const staleA = deferred<AttachInfo>();
      const freshB = deferred<AttachInfo>();
      const requestFreshAttach = vi.fn()
        .mockImplementationOnce(() => staleA.promise)
        .mockImplementationOnce(() => freshB.promise);
      const rt = new SessionRuntime(makeConfig({ requestFreshAttach }));
      rt.setTransportReady(true);
      rejectAuth();
      await drainHandshake();
      expect(requestFreshAttach).toHaveBeenCalledTimes(1);

      // Rotate to T1; A is superseded but still running.
      rt.updateContext({ attachInfo: { ...makeAttachInfo(), agent_token: 'T1' } });

      // A fresh dial presents T1 and is refused too, starting refresh B, which
      // now owns the single-flight pointer.
      rt.updateContext({ routeIntentEpoch: 1 });
      rejectAuth();
      await drainHandshake();
      expect(requestFreshAttach).toHaveBeenCalledTimes(2);

      // The stale A resolves late with T0.
      staleA.resolve({ ...makeAttachInfo(), agent_token: 'tok' });
      await drainHandshake();

      // B must still own the pointer: the next refused dial presents the
      // current T1 (not A's stale T0) and starts no third overlapping refresh.
      rt.updateContext({ routeIntentEpoch: 2 });
      lastWs().readyState = 1;
      lastWs().onopen?.(new Event('open'));
      const tokens = authTokens();
      expect(tokens[tokens.length - 1]).toBe('T1');
      answerPending('client.auth', 'ok', { status: 'failed', message: 'bad token' });
      await drainHandshake();
      expect(requestFreshAttach).toHaveBeenCalledTimes(2);

      // B resolves with the valid fresh T2 and recovery presents it.
      freshB.resolve({ ...makeAttachInfo(), agent_token: 'T2' });
      await drainHandshake();
      rt.updateContext({ routeIntentEpoch: 3 });
      lastWs().readyState = 1;
      lastWs().onopen?.(new Event('open'));
      const recovered = authTokens();
      expect(recovered[recovered.length - 1]).toBe('T2');
      acceptAuth();
      await drainHandshake();
      expect(rt.connectionState).toBe('connected');
      rt.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it('reverse completion: a late stale refresh cannot overwrite a newer published token (#4290)', async () => {
    vi.useFakeTimers();
    try {
      const staleA = deferred<AttachInfo>();
      const freshB = deferred<AttachInfo>();
      const requestFreshAttach = vi.fn()
        .mockImplementationOnce(() => staleA.promise)
        .mockImplementationOnce(() => freshB.promise);
      const rt = new SessionRuntime(makeConfig({ requestFreshAttach }));
      rt.setTransportReady(true);
      rejectAuth();
      await drainHandshake();
      rt.updateContext({ attachInfo: { ...makeAttachInfo(), agent_token: 'T1' } });
      rt.updateContext({ routeIntentEpoch: 1 });
      rejectAuth();
      await drainHandshake();
      expect(requestFreshAttach).toHaveBeenCalledTimes(2);

      // The current episode B resolves FIRST with the valid T2.
      freshB.resolve({ ...makeAttachInfo(), agent_token: 'T2' });
      await drainHandshake();
      // Then the superseded A resolves LATE with the stale T0.
      staleA.resolve({ ...makeAttachInfo(), agent_token: 'tok' });
      await drainHandshake();

      // The next dial still presents T2 — A's late result is fenced.
      rt.updateContext({ routeIntentEpoch: 2 });
      lastWs().readyState = 1;
      lastWs().onopen?.(new Event('open'));
      const tokens = authTokens();
      expect(tokens[tokens.length - 1]).toBe('T2');
      acceptAuth();
      await drainHandshake();
      expect(rt.connectionState).toBe('connected');
      rt.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it('failure path: a superseded refresh that rejects cannot clear a newer refresh ownership (#4290)', async () => {
    vi.useFakeTimers();
    try {
      const staleA = deferred<AttachInfo>();
      const freshB = deferred<AttachInfo>();
      const requestFreshAttach = vi.fn()
        .mockImplementationOnce(() => staleA.promise)
        .mockImplementationOnce(() => freshB.promise)
        .mockResolvedValue({ ...makeAttachInfo(), agent_token: 'T2' });
      const rt = new SessionRuntime(makeConfig({ requestFreshAttach }));
      rt.setTransportReady(true);
      rejectAuth();
      await drainHandshake();
      rt.updateContext({ attachInfo: { ...makeAttachInfo(), agent_token: 'T1' } });
      rt.updateContext({ routeIntentEpoch: 1 });
      rejectAuth();
      await drainHandshake();
      expect(requestFreshAttach).toHaveBeenCalledTimes(2);

      // The superseded A FAILS after the rotation (Server unavailable).
      staleA.reject(new Error('server unavailable'));
      await drainHandshake();

      // B still owns the pointer: the authenticated-ready wake re-arms recovery
      // through B rather than starting a new overlapping request.
      rt.resumeAfterServerAuthenticated();
      await drainHandshake();
      expect(requestFreshAttach).toHaveBeenCalledTimes(2);

      // B resolves with the valid fresh token and recovery presents it.
      freshB.resolve({ ...makeAttachInfo(), agent_token: 'T2' });
      await drainHandshake();
      rt.updateContext({ routeIntentEpoch: 2 });
      lastWs().readyState = 1;
      lastWs().onopen?.(new Event('open'));
      const tokens = authTokens();
      expect(tokens[tokens.length - 1]).toBe('T2');
      acceptAuth();
      await drainHandshake();
      expect(rt.connectionState).toBe('connected');
      rt.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it('builds no agent API when the plan carries no addresses (#1430)', () => {
    // An empty plan is a resolved answer now: there is no "not ready" state
    // left to wait in, so it means the advertisement named no candidate and
    // there is no legacy address either — nothing to dial.
    const rt = new SessionRuntime(makeConfig({ addressUrls: [] }));
    expect(rt.activeUrl).toBeNull();
    expect(rt.getAgentTerminalApi()).toBeNull();
    rt.dispose();
  });

  it('subscribeConnectionState returns noop when no client', () => {
    const rt = new SessionRuntime(makeConfig({ attachInfo: null }));
    const unsub = rt.subscribeConnectionState(() => {});
    expect(unsub).toBeTypeOf('function');
    unsub();
  });

  it('resets address index and attach phase when route epoch changes', () => {
    const rt = new SessionRuntime(makeConfig());
    expect(rt.onCandidateDisconnected()).toBe('next-candidate');
    expect(rt.activeUrl).toBe('ws://b/ws');
    rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
    rt.attachController.dispatch({ type: 'ATTACH_OK' });
    rt.updateContext({ routeIntentEpoch: 1 });
    expect(rt.activeUrl).toBe('ws://a/ws');
    expect(rt.attachState.phase).toBe('connecting');
    rt.dispose();
  });

  it('route intent change emits route-intent-changed event', () => {
    const rt = new SessionRuntime(makeConfig());
    rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
    rt.attachController.dispatch({ type: 'ATTACH_OK' });
    const events: string[] = [];
    rt.subscribeRuntimeEvents((e) => events.push(e.type));
    rt.updateContext({ routeIntentEpoch: 1, manualOverride: 'ws://a/ws' });
    expect(rt.attachState.phase).toBe('connecting');
    expect(events).toContain('route-intent-changed');
    rt.dispose();
  });

  it('emits runtime events on candidate advancement', () => {
    const rt = new SessionRuntime(makeConfig());
    const events: string[] = [];
    rt.subscribeRuntimeEvents((e) => events.push(e.type));
    expect(rt.onCandidateDisconnected()).toBe('next-candidate');
    expect(rt.activeUrl).toBe('ws://b/ws');
    expect(events).toEqual(['next-candidate']);
    rt.dispose();
  });

  it('notifies connection state subscribers when socket connects', () => {
    const rt = new SessionRuntime(makeConfig());
    const states: string[] = [];
    const unsub = rt.subscribeConnectionState((s) => states.push(s));
    expect(rt.getAgentTerminalApi()).not.toBeNull();
    unsub();
    rt.dispose();
  });

  it('emits transport-exhausted for manual route disconnect', () => {
    const rt = new SessionRuntime(makeConfig({ manualOverride: 'ws://manual/ws' }));
    const events: string[] = [];
    rt.subscribeRuntimeEvents((e) => events.push(e.type));
    expect(rt.onCandidateDisconnected()).toBe('transport-exhausted');
    expect(rt.attachState.phase).toBe('failed');
    expect(events).toEqual(['transport-exhausted']);
    rt.dispose();
  });

  it('clears client when attachInfo becomes unavailable', () => {
    const rt = new SessionRuntime(makeConfig());
    rt.updateContext({ attachInfo: null });
    expect(rt.getAgentTerminalApi()).toBeNull();
    rt.dispose();
  });

  it('returns mirror snapshot from updateContext', () => {
    const rt = new SessionRuntime(makeConfig());
    rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
    const snapshot = rt.updateContext({ routeIntentEpoch: 1 });
    expect(snapshot.phase).toBe('connecting');
    expect(snapshot.transportGeneration).toBeGreaterThan(0);
    rt.dispose();
  });

  it('publishes a cached session snapshot for React external stores', () => {
    const rt = new SessionRuntime(makeConfig());
    const changes = vi.fn();
    const unsubscribe = rt.subscribe(changes);

    expect(rt.getSnapshot().activeUrl).toBe('ws://a/ws');
    rt.setTransportReady(true);
    rt.updateViewportSize({ cols: 120, rows: 40 });

    expect(changes).toHaveBeenCalledTimes(2);
    expect(rt.getSnapshot()).toMatchObject({
      transportReady: true,
      lastResize: { cols: 120, rows: 40 },
    });
    unsubscribe();
    rt.dispose();
  });

  it('leaves the published snapshot untouched when the context does not change', () => {
    const rt = new SessionRuntime(makeConfig());
    const published = rt.getSnapshot();
    const changes = vi.fn();
    const unsubscribe = rt.subscribe(changes);

    // Callers rebuild the context object on every render, so a value-equal
    // update has to be a no-op. Notifying here re-renders the external-store
    // subscriber, whose next render rebuilds the context again — the loop that
    // any extra render source above the terminal used to fall into.
    rt.updateContext({ forcedRelay: false });
    rt.updateContext({});
    // The plan arrives as a fresh array whenever the memo recomputes
    // (`attachInfo` is itself rebuilt per attach reply), so the same contents
    // in a new array must also be a no-op: no republish, no second socket.
    rt.updateContext({ addressUrls: ['ws://a/ws', 'ws://b/ws'] });

    expect(rt.getSnapshot()).toBe(published);
    expect(changes).not.toHaveBeenCalled();
    expect(wsInstances).toHaveLength(1);

    unsubscribe();
    rt.dispose();
  });

  it('still publishes when the context actually changes', () => {
    const rt = new SessionRuntime(makeConfig());
    const changes = vi.fn();
    const unsubscribe = rt.subscribe(changes);

    // forcedRelay flips the transport identity the snapshot publishes, so the
    // subscriber must hear about it.
    rt.updateContext({ forcedRelay: true });

    expect(changes).toHaveBeenCalledTimes(1);
    expect(rt.getSnapshot().activeUrl).toBeNull();

    unsubscribe();
    rt.dispose();
  });

  it('opens one socket when route changes with same URL (configure + forceReconnect)', async () => {
    let openCount = 0;
    vi.stubGlobal('WebSocket', class {
      static CONNECTING = 0;
      static OPEN = 1;
      readyState = 0;
      binaryType = 'arraybuffer';
      onopen: ((ev: Event) => void) | null = null;
      onmessage: ((ev: MessageEvent) => void) | null = null;
      onerror: ((ev: Event) => void) | null = null;
      onclose: ((ev: CloseEvent) => void) | null = null;
      send = vi.fn();
      close = vi.fn();
      constructor() {
        openCount += 1;
      }
    });

    const rt = new SessionRuntime(makeConfig());
    rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
    rt.attachController.dispatch({ type: 'ATTACH_OK' });
    const before = openCount;
    rt.updateContext({ routeIntentEpoch: 1 });
    expect(openCount - before).toBe(1);
    rt.dispose();
  });

  it('applies forceRelay internally without React subscriber', () => {
    const rt = new SessionRuntime(makeConfig());
    rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
    rt.attachController.dispatch({ type: 'ATTACH_ERROR', manualRoute: false });
    expect(rt.getAgentTerminalApi()).toBeNull();
    rt.dispose();
  });




  describe('relay reconnect across intra-budget server-ws loss', () => {
    it('starts relay when the viewport is already ready before session lifecycle effects run', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({
        forcedRelay: true,
        serverConnection,
      }));

      rt.setTransportReady(true);
      await flushMicrotasks();

      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);
      expect(rt.attachState.phase).toBe('attached');
      rt.dispose();
    });

    it('accepts only the current Agent-authored receipt on the same physical socket, never ACKs it (#2100)', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const callbacks = new Set<(proof: RelaySubscriptionProof, physicalGeneration: number) => void>();
      let wireNumber = 0;
      const conn = Object.assign(serverConnection, {
        beginRelayTracked: vi.fn(() => ({ id: 'wire-' + ++wireNumber, physicalGeneration: wireNumber + 2 })),
        onRelayReady: (_session: string, cb: (proof: RelaySubscriptionProof, gen: number) => void) => {
          callbacks.add(cb);
          return () => { callbacks.delete(cb); };
        },
      });
      const rt = new SessionRuntime(makeConfig({ forcedRelay: true, serverConnection: conn }));
      const base: RelaySubscriptionProof = {
        sessionName: 's1', browserClientId: 'unit-client',
        relayRequestId: 'wire-1', routeId: 'aabbccdd-1234-4000-8000-aabbccddeeff',
        subscriberGeneration: 41, streamEpoch: 7,
      };
      const publish = (proof: RelaySubscriptionProof, gen = 3) => {
        for (const cb of callbacks) { cb(proof, gen); }
      };
      rt.setTransportReady(true);
      await flushMicrotasks();
      expect(conn.beginRelayTracked).toHaveBeenCalledTimes(1);
      expect(rt.relaySubscriptionProofSnapshot).toBeNull();
      publish({ ...base, relayRequestId: 'other' });
      publish({ ...base, browserClientId: 'other' });
      publish({ ...base, sessionName: 'other' });
      publish(base, 9);
      expect(rt.relaySubscriptionProofSnapshot).toBeNull();
      publish(base);
      expect(rt.relaySubscriptionProofSnapshot).toEqual(base);
      publish({ ...base, routeId: 'forged-new-route' }); // cannot replace the first proof
      expect(rt.relaySubscriptionProofSnapshot?.routeId).toBe(base.routeId);

      // An informational receipt may never release Agent issued-byte credit.
      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
      rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 });
      expect(sentFrames().filter((m) => m.msg_type === 'agent.terminal.output.applied')).toHaveLength(0);

      serverConnection.emit('connecting');
      expect(rt.relaySubscriptionProofSnapshot).toBeNull();
      serverConnection.emit('connected');
      await flushMicrotasks();
      expect(conn.beginRelayTracked).toHaveBeenCalledTimes(2);
      publish(base); // old request + old physical generation
      publish({ ...base, relayRequestId: 'wire-2' }, 3);
      expect(rt.relaySubscriptionProofSnapshot).toBeNull();
      const fresh = { ...base, relayRequestId: 'wire-2', routeId: 'aaaaaaaa-1234-4000-8000-aabbccddeeff' };
      publish(fresh, 4);
      expect(rt.relaySubscriptionProofSnapshot).toEqual(fresh);
      rt.updateContext({ routeIntentEpoch: 1 });
      expect(rt.relaySubscriptionProofSnapshot).toBeNull();
      rt.dispose();
      publish(fresh, 4);
      expect(rt.relaySubscriptionProofSnapshot).toBeNull();
    });

    it('Relay output ACK requires current Agent proof and verified parser prefix, never a socket receipt (#2103)', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const callbacks = new Set<(proof: RelaySubscriptionProof, gen: number) => void>();
      const ack = vi.fn(() => true);
      const conn = Object.assign(serverConnection, {
        beginRelayTracked: vi.fn(() => ({ id: 'real-begin', physicalGeneration: 3 })),
        onRelayReady: (_session: string, cb: (proof: RelaySubscriptionProof, gen: number) => void) => {
          callbacks.add(cb);
          return () => { callbacks.delete(cb); };
        },
        sendRelayOutputApplied: ack,
      });
      const rt = new SessionRuntime(makeConfig({ forcedRelay: true, serverConnection: conn }));
      rt.setTransportReady(true);
      rt.buildTransport();
      await flushMicrotasks();
      const proof: RelaySubscriptionProof = {
        sessionName: 's1', browserClientId: 'unit-client',
        relayRequestId: 'real-begin', routeId: 'aabbccdd-1234-4000-8000-aabbccddeeff',
        subscriberGeneration: 41, streamEpoch: 7,
      };

      // No verified parser baseline: Agent receipt and a positioned event prove nothing.
      for (const cb of callbacks) { cb(proof, 3); }
      rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 });
      expect(ack).not.toHaveBeenCalled();

      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
      vi.useFakeTimers();
      rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 2 }); // gap
      expect(ack).not.toHaveBeenCalled();
      rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 }); // contiguous parser completed
      expect(ack).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(32);
      expect(ack).toHaveBeenCalledWith('s1', {
        subscriberGeneration: 41, streamEpoch: 7,
        rendererGeneration: rt.terminalAppliedSnapshot?.generation, appliedThrough: 2,
      });
      expect(rt.terminalAppliedSnapshot?.ackSentSeq).toBe(2);
      rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 }); // duplicate
      expect(ack).toHaveBeenCalledTimes(1);
      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 8, appliedThrough: 0 });
      rt.noteStreamEventParsed({ streamEpoch: 8, streamSeq: 1 }); // wrong Agent epoch
      expect(ack).toHaveBeenCalledTimes(1);

      // Reconnect revokes the subscription before any new Agent attach can be used.
      serverConnection.emit('connecting');
      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
      rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 });
      expect(ack).toHaveBeenCalledTimes(1);
      rt.dispose();
      expect(rt.relaySubscriptionProofSnapshot).toBeNull();
    });

    it('uses the response-less Relay progress notification only when the forwarded proof states it (#2877)', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const readyCallbacks = new Set<(proof: RelaySubscriptionProof, gen: number) => void>();
      const reconcileCallbacks = new Set<(notice: import('@/product/terminal').TerminalReconcileNotice) => void>();
      const progress = vi.fn(() => true);
      const applied = vi.fn(() => true);
      const conn = Object.assign(serverConnection, {
        beginRelayTracked: vi.fn(() => ({ id: 'real-begin', physicalGeneration: 3 })),
        onRelayReady: (_session: string, cb: (proof: RelaySubscriptionProof, gen: number) => void) => {
          readyCallbacks.add(cb);
          return () => { readyCallbacks.delete(cb); };
        },
        onRelayReconcileRequired: (
          _session: string,
          cb: (notice: import('@/product/terminal').TerminalReconcileNotice) => void,
        ) => {
          reconcileCallbacks.add(cb);
          return () => { reconcileCallbacks.delete(cb); };
        },
        sendRelayOutputApplied: applied,
        sendRelayOutputProgress: progress,
      });
      const rt = new SessionRuntime(makeConfig({ forcedRelay: true, serverConnection: conn }));
      rt.setTransportReady(true);
      rt.buildTransport();
      await flushMicrotasks();

      const proof: RelaySubscriptionProof = {
        sessionName: 's1', browserClientId: 'unit-client',
        relayRequestId: 'real-begin', routeId: 'aabbccdd-1234-4000-8000-aabbccddeeff',
        subscriberGeneration: 41, streamEpoch: 7,
        terminalCapabilities: ['terminal-progress-notifications-v1'],
      };
      for (const cb of readyCallbacks) { cb(proof, 3); }
      vi.useFakeTimers();
      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
      rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 });
      await vi.advanceTimersByTimeAsync(32);

      expect(progress).toHaveBeenCalledWith('s1', {
        subscriberGeneration: 41, streamEpoch: 7,
        rendererGeneration: rt.terminalAppliedSnapshot?.generation, appliedThrough: 1,
      });
      expect(applied).not.toHaveBeenCalled();

      // A notice forwarded by the Server is validated against that same proof
      // and reuses the runtime's single-flight resume.
      for (const cb of reconcileCallbacks) {
        cb({
          sessionName: 's1', subscriberGeneration: 41, streamEpoch: 7,
          headSeq: 9, reason: 'progress-ahead-of-issued', action: 'resume',
        });
      }
      expect(lastTransport().requestReconcile).toHaveBeenCalledWith(7, 1);

      // A route swap replaces the Agent-minted subscription. A notice from the
      // retired generation is stale even though it names the same session and
      // epoch; only the fresh binding may start recovery.
      serverConnection.emit('connecting');
      serverConnection.emit('connected');
      await flushMicrotasks();
      const fresh: RelaySubscriptionProof = {
        ...proof, subscriberGeneration: 42,
        relayRequestId: 'real-begin', routeId: 'bbbbbbbb-1234-4000-8000-aabbccddeeff',
      };
      for (const cb of readyCallbacks) { cb(fresh, 3); }
      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
      rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 });
      for (const cb of reconcileCallbacks) {
        cb({
          sessionName: 's1', subscriberGeneration: 41, streamEpoch: 7,
          headSeq: 9, reason: 'progress-ahead-of-issued', action: 'resume',
        });
      }
      expect(lastTransport().requestReconcile).toHaveBeenCalledTimes(1);
      for (const cb of reconcileCallbacks) {
        cb({
          sessionName: 's1', subscriberGeneration: 42, streamEpoch: 7,
          headSeq: 9, reason: 'progress-ahead-of-issued', action: 'resume',
        });
      }
      expect(lastTransport().requestReconcile).toHaveBeenCalledTimes(2);
      expect(lastTransport().requestReconcile).toHaveBeenLastCalledWith(7, 1);
      vi.useRealTimers();
      rt.dispose();
    });

    it('takes the checkpoint path immediately when the Agent requires a fresh binding (#2877)', async () => {
      const rt = new SessionRuntime(makeConfig({ hasSessionOutput: () => true }));
      rt.setTransportReady(true);
      rt.buildTransport();
      await openWs();
      await flushMicrotasks();
      answerPending('agent.attach', 'ok', {
        stream_epoch: 7, stream_cursor: 3, subscriber_generation: 41,
        terminal_capabilities: ['terminal-progress-notifications-v1'],
      });
      await flushMicrotasks();
      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
      rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 1 });

      rt.noteReconcileRequired({
        sessionName: 's1', subscriberGeneration: 41, streamEpoch: 7,
        headSeq: 9, reason: 'renderer-replaced', action: 'reattach',
      });
      expect(lastTransport().requestReconcile).not.toHaveBeenCalled();
      expect(rt.terminalAppliedSnapshot).toBeNull();
      expect(rt.getSnapshot().historyDegraded).toBe(true);
      rt.dispose();
    });

    it('re-begins exactly once across connected -> connecting -> connected (recoverable loss cycle)', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({ forcedRelay: true, serverConnection }));
      rt.setTransportReady(true);

      // Construction selected the session (#1309 SC-01), and the viewport's
      // ready push completed the attach — no React driver exists.
      await flushMicrotasks();
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);
      expect(rt.attachState.phase).toBe('attached');

      // Recoverable loss: state leaves 'connected' for 'connecting' (intra-budget
      // drop — the new transport surfaces it distinctly from 'disconnected').
      serverConnection.emit('connecting');
      expect(rt.attachState.phase).toBe('reconnecting');
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);

      // Post-handshake 'connected' (old 'authenticated') handoff re-drives relay.
      serverConnection.emit('connected');
      await flushMicrotasks();
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(2);
      expect(rt.attachState.phase).toBe('attached');

      // A full second loss cycle re-begins once more.
      serverConnection.emit('connecting');
      serverConnection.emit('connected');
      await flushMicrotasks();
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(3);
      expect(rt.attachState.phase).toBe('attached');
      rt.dispose();
    });

    it('states the loss when a re-attach lands on a renderer with no parsed capture (#2194)', async () => {
      let parsedCapture = false;
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({
        forcedRelay: true,
        serverConnection,
        hasSessionOutput: () => true,
        hasSessionHistory: () => parsedCapture,
      }));
      rt.setTransportReady(true);
      await flushMicrotasks();
      expect(rt.attachState.phase).toBe('attached');
      // The first attach asks for the capture it has none of, but nothing has
      // been lost yet: a healthy first attach is not a degraded session.
      expect(serverConnection.beginRelay.mock.calls[0]?.[1]).toMatchObject({
        needsBootstrap: true,
      });
      expect(rt.getSnapshot().historyDegraded).toBe(false);

      // A route change onto a renderer that never parsed a capture: the
      // buffer the attached session filled is gone.
      rt.updateContext({ routeIntentEpoch: 1 });
      await flushMicrotasks();
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(2);
      expect(serverConnection.beginRelay.mock.calls[1]?.[1]).toMatchObject({
        needsBootstrap: true,
      });
      expect(rt.getSnapshot().historyDegraded).toBe(true);

      // A capture parsed into the replacement is the repair; only then does
      // the statement clear.
      parsedCapture = true;
      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 9, appliedThrough: 0 });
      rt.noteBootstrapApplied();
      expect(rt.getSnapshot().historyDegraded).toBe(false);
      expect(rt.getSnapshot().streamState).toBe('synchronized');
      rt.dispose();
    });

    it('requires a new bootstrap after relay loss even if an old P2P cursor exists (#1645)', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({
        forcedRelay: true,
        serverConnection,
        hasSessionOutput: () => true,
      }));
      rt.setTransportReady(true);
      await flushMicrotasks();

      // A fully populated browser buffer needs no initial capture.
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);
      expect(serverConnection.beginRelay.mock.calls[0]?.[1]).toMatchObject({
        needsBootstrap: false,
      });
      // The relay path has no output sequence/cursor and cannot prove a
      // continuous range across a server websocket outage.
      serverConnection.emit('connecting');
      serverConnection.emit('connected');
      await flushMicrotasks();
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(2);
      expect(serverConnection.beginRelay.mock.calls[1]?.[1]).toMatchObject({
        needsBootstrap: true,
      });
      rt.dispose();
    });

    it('re-drives the relay attach with a bootstrap after the renderer was replaced (#2196)', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({
        forcedRelay: true,
        serverConnection,
        hasSessionOutput: () => true,
      }));
      rt.setTransportReady(true);
      await flushMicrotasks();
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);
      expect(serverConnection.beginRelay.mock.calls[0]?.[1]).toMatchObject({
        needsBootstrap: false,
      });

      rt.noteRendererReplaced();
      await flushMicrotasks();
      // The relay path has no P2P binding to retire, so the repair itself must
      // ask again — with the bootstrap the empty replacement needs.
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(2);
      expect(serverConnection.beginRelay.mock.calls[1]?.[1]).toMatchObject({
        needsBootstrap: true,
      });
      expect(rt.attachState.phase).toBe('attached');
      rt.dispose();
    });

    it('ignores repeated connecting while already reconnecting (no double TRANSPORT_LOST)', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({ forcedRelay: true, serverConnection }));
      rt.setTransportReady(true);

      // Construction selected the session (#1309 SC-01) and the ready push
      // completed the attach.
      await flushMicrotasks();
      expect(rt.attachState.phase).toBe('attached');

      const events: string[] = [];
      rt.subscribeRuntimeEvents((e) => events.push(e.type));
      serverConnection.emit('connecting');
      serverConnection.emit('connecting');
      expect(rt.attachState.phase).toBe('reconnecting');
      expect(events.filter((t) => t === 'route-intent-changed')).toHaveLength(1);

      serverConnection.emit('connected');
      await flushMicrotasks();
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(2);
      rt.dispose();
    });
  });

  describe('atomic P2P -> relay fallback (runtime-owned beginRelay)', () => {
    it('attach-error fallback begins relay immediately when the server ws is already connected', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({ serverConnection }));
      rt.setTransportReady(true);

      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await flushMicrotasks();
      // P2P transport active — no relay attach yet.
      expect(serverConnection.beginRelay).not.toHaveBeenCalled();
      expect(rt.attachState.phase).toBe('connecting');

      rt.attachController.dispatch({ type: 'ATTACH_ERROR', manualRoute: false });
      await flushMicrotasks();
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);
      expect(rt.attachState.phase).toBe('attached');
      expect(rt.activeUrl).toBeNull();
      expect(rt.getAgentTerminalApi()).toBeNull();
      rt.dispose();
    });

    it('defers beginRelay while the server ws is not ready, then begins exactly once on connected', async () => {
      const serverConnection = makeRelayServerConnection('connecting');
      const rt = new SessionRuntime(makeConfig({ serverConnection }));
      rt.setTransportReady(true);

      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      rt.attachController.dispatch({ type: 'ATTACH_ERROR', manualRoute: false });
      await flushMicrotasks();
      expect(serverConnection.beginRelay).not.toHaveBeenCalled();
      expect(rt.attachState.phase).toBe('connecting');

      serverConnection.emit('connected');
      await flushMicrotasks();
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);
      expect(rt.attachState.phase).toBe('attached');

      // A second connected (no loss in between) must not re-begin.
      serverConnection.emit('connected');
      await flushMicrotasks();
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);
      rt.dispose();
    });

    it('a synchronously failing candidate build still advances the Auto policy (#2156)', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({ serverConnection }));
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });

      // Candidate 1 is the mock socket built above. The *next* candidate's
      // transport cannot be constructed at all — the failure a blocked or
      // unusable WebSocket constructor produces. Auto must still observe it
      // and reach force-relay instead of stranding on the dead candidate.
      vi.stubGlobal('WebSocket', class {
        static CONNECTING = 0;
        static OPEN = 1;
        constructor() {
          throw new Error('unit: agent transport unavailable');
        }
      });

      expect(rt.onCandidateDisconnected()).toBe('next-candidate');
      await flushMicrotasks();
      expect(rt.getSnapshot().forcedRelay).toBe(true);
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);
      rt.dispose();
    });

    it('candidate/address exhaustion routes through applyForceRelay (single force-relay event, p2p torn down)', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({ serverConnection }));
      rt.setTransportReady(true);
      const events: string[] = [];
      rt.subscribeRuntimeEvents((e) => events.push(e.type));

      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      expect(rt.onCandidateDisconnected()).toBe('next-candidate');
      expect(rt.onCandidateDisconnected()).toBe('force-relay');
      await flushMicrotasks();

      expect(events.filter((t) => t === 'force-relay')).toHaveLength(1);
      expect(rt.activeUrl).toBeNull();
      expect(rt.getAgentTerminalApi()).toBeNull();
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);
      expect(rt.attachState.phase).toBe('attached');
      rt.dispose();
    });
  });


  it('ranks actual initial and standby dials from current browser observations', () => {
    function observation(url: string, latencyMs: number | null): AddressProbeState {
      return {
        targetId: 'rank-test', addressId: url, wsUrl: url, inventoryGeneration: 1,
        networkEpoch: 0, probeGeneration: 1, probing: false, method: 'http',
        reachability: latencyMs === null ? 'unreachable' : 'reachable',
        latencyMs, measuredAt: 1, lastReachableAt: latencyMs === null ? null : 1,
      };
    }
    const a = 'ws://a/ws';
    const b = 'ws://b/ws';
    const c = 'ws://c/ws';
    const observations = vi.spyOn(probeScheduler, 'freshTargetStates')
      .mockReturnValue([observation(b, 10), observation(a, 20)]);
    const rt = new SessionRuntime(makeConfig({ probeAgentId: 'rank-test', addressUrls: [a, b, c],
      attachInfo: { ...makeAttachInfo(), addresses: [a, b, c].map((url) => ({
        url, label: url, network_type: 'lan', priority: 0, status: 'reachable',
      })) }, }));
    try {
      expect(rt.activeUrl).toBe(b);
      observations.mockReturnValue([observation(a, null), observation(b, 1)]);
      expect(rt.onCandidateDisconnected()).toBe('next-candidate');
      expect(rt.activeUrl).toBe(c);
    } finally {
      rt.dispose();
      observations.mockRestore();
    }
  });

  describe('bounded Auto preparation', () => {
    const raceInfo = { ...makeAttachInfo(), p2p_preparation_safe: true };

    beforeEach(() => vi.useFakeTimers());
    afterEach(() => vi.useRealTimers());

    it('binds capabilities and commits only on the authenticated winner, then races recovery', async () => {
      const createFiles = vi.fn(createFilesApi);
      const rt = new SessionRuntime(makeConfig({
        attachInfo: raceInfo,
        addressUrls: ['ws://a/ws', 'ws://b/ws', 'ws://c/ws'],
        createFilesApi: createFiles,
      }));
      try {
        rt.setTransportReady(true);
        await vi.advanceTimersByTimeAsync(500);
        expect(wsInstances.map(({ url }) => url)).toEqual(['ws://a/ws', 'ws://b/ws', 'ws://c/ws']);
        expect(createFiles).not.toHaveBeenCalled();
        expect(countClientAttach()).toBe(0);
        await openWs();
        await vi.advanceTimersByTimeAsync(0);
        expect(rt.activeUrl).toBe('ws://c/ws');
        expect(createFiles).toHaveBeenCalledTimes(1);
        expect(countClientAttach()).toBe(1);
        expect(wsInstances[0].send).not.toHaveBeenCalled();
        expect(wsInstances[1].send).not.toHaveBeenCalled();
        answerAttach();
        await drainHandshake();
        expect(rt.attachState.phase).toBe('attached');
        lastWs().onclose?.(new Event('close') as CloseEvent);
        expect(rt.attachState.phase).toBe('reconnecting');
        expect(lastWs().url).toBe('ws://a/ws');
        expect(createFiles).toHaveBeenCalledTimes(1);
      } finally {
        rt.dispose();
      }
    });

    it('keeps a timed-out attach fenced until the same peer confirms detach', async () => {
      const conn = makeRelayServerConnection('connected');
      const fence = { pending: false };
      const rt = new SessionRuntime(makeConfig({
        attachInfo: raceInfo, serverConnection: conn, routeCommitFence: fence,
      }));
      try {
        rt.setTransportReady(true);
        await openWs();
        await vi.advanceTimersByTimeAsync(0);
        expect(fence.pending).toBe(true);
        expect(countClientAttach()).toBe(1);
        await vi.advanceTimersByTimeAsync(3001);
        expect(rt.attachState.phase).toBe('failed');
        expect(fence.pending).toBe(true);
        expect(countClientAttach()).toBe(1);
        expect(conn.beginRelay).not.toHaveBeenCalled();
        expect(answerPending('agent.detach', 'ok', { session_name: 's1' })).toBe(1);
        await drainHandshake();
        expect(fence.pending).toBe(false);
        rt.resumeOnForeground();
        expect(lastWs().url).toBe('ws://a/ws');
        expect(rt.attachState.phase).toBe('connecting');
      } finally {
        rt.dispose();
      }
    });

    it('retains the original P2P peer long enough to prove retirement on disposal', async () => {
      const fence = { pending: false };
      const rt = new SessionRuntime(makeConfig({ attachInfo: raceInfo, routeCommitFence: fence }));
      rt.setTransportReady(true);
      await openWs();
      await vi.advanceTimersByTimeAsync(0);
      expect(countClientAttach()).toBe(1);

      rt.dispose();
      expect(fence.pending).toBe(true);
      const replacement = new SessionRuntime(makeConfig({ attachInfo: raceInfo, routeCommitFence: fence }));
      try {
        expect(replacement.attachState.phase).toBe('failed');
        expect(countClientAttach()).toBe(1);
        expect(answerPending('agent.detach', 'ok', { session_name: 's1' })).toBe(1);
        await vi.advanceTimersByTimeAsync(0);
        expect(fence.pending).toBe(false);
        replacement.resumeOnForeground();
        expect(replacement.attachState.phase).toBe('connecting');
      } finally {
        replacement.dispose();
      }
    });

    it('commits Relay once at 750 ms and requires matching Agent readiness', async () => {
      const fence = { pending: false };
      const ready = new Set<(proof: RelaySubscriptionProof, generation: number) => void>();
      const server = {
        ...makeRelayServerConnection('connected'),
        beginRelayTracked: vi.fn(() => ({ id: 'route-begin', physicalGeneration: 1 })),
        onRelayReady: (_: string, callback: (proof: RelaySubscriptionProof, generation: number) => void) => {
          ready.add(callback);
          return () => { ready.delete(callback); };
        },
      };
      const rt = new SessionRuntime(makeConfig({
        attachInfo: raceInfo, serverConnection: server, routeCommitFence: fence,
      }));
      const proof = {
        sessionName: 's1', browserClientId: 'unit-client', relayRequestId: 'route-begin',
        routeId: 'aabbccdd-1234-4000-8000-aabbccddeeff', subscriberGeneration: 2, streamEpoch: 1,
      };
      try {
        rt.setTransportReady(true);
        await vi.advanceTimersByTimeAsync(749);
        expect(server.beginRelayTracked).not.toHaveBeenCalled();
        await vi.advanceTimersByTimeAsync(1);
        expect(server.beginRelayTracked).toHaveBeenCalledTimes(1);
        expect(countClientAttach()).toBe(0);
        expect(rt.attachState.phase).toBe('connecting');
        expect(fence.pending).toBe(true);
        for (const callback of ready) { callback(proof, 0); }
        expect(rt.attachState.phase).toBe('connecting');
        for (const callback of ready) { callback(proof, 1); }
        expect(rt.attachState.phase).toBe('attached');
        expect(fence.pending).toBe(false);
      } finally {
        rt.dispose();
      }
    });

    function summarizeRouteSamples(samples: number[]) {
      const ordered = [...samples].sort((a, b) => a - b);
      const at = (percentile: number) => ordered[Math.ceil(percentile * ordered.length) - 1];
      return { count: ordered.length, p50: at(0.5), p95: at(0.95), p99: at(0.99) };
    }

    it('benchmarks thirty deterministic cold attach samples against serial dialing', async () => {
      const rows: Record<'serial' | 'race', number[]> = { serial: [], race: [] };
      const socketHighWater = { serial: 0, race: 0 };
      for (const mode of ['serial', 'race'] as const) {
        for (let sample = 0; sample < 30; sample += 1) {
          wsInstances = [];
          const started = performance.now();
          const rt = new SessionRuntime(makeConfig({
            attachInfo: { ...raceInfo, p2p_preparation_safe: mode === 'race' },
            addressUrls: ['ws://a/ws', 'ws://b/ws', 'ws://c/ws'],
          }));
          try {
            rt.setTransportReady(true);
            await vi.advanceTimersByTimeAsync((mode === 'race' ? 500 : 10_000) + 50);
            expect(lastWs().url).toBe('ws://c/ws');
            socketHighWater[mode] = Math.max(socketHighWater[mode],
              wsInstances.filter((ws) => ws.onclose !== null).length);
            await openWs({ answerAuth: false });
            await vi.advanceTimersByTimeAsync(100);
            expect(answerPending('client.auth', 'ok', { status: 'success' })).toBe(1);
            await vi.advanceTimersByTimeAsync(0);
            expect(answerAttach()).toBe(1);
            await drainHandshake();
            expect(rt.attachState.phase).toBe('attached');
            rows[mode].push(performance.now() - started);
          } finally {
            rt.dispose();
          }
          expect(wsInstances.every((ws) => ws.onclose === null)).toBe(true);
        }
      }
      const serial = summarizeRouteSamples(rows.serial);
      const race = summarizeRouteSamples(rows.race);
      expect(race.p95).toBeLessThanOrEqual(1000);
      expect(serial.p50).toBeGreaterThanOrEqual(10_000);
      expect(socketHighWater).toEqual({ serial: 1, race: 3 });
      console.log('SESSION_ROUTE_BENCHMARK', {
        clock: 'Vitest virtual timers',
        milestone: 'attach-confirmed', dialMs: 50, authMs: 100, serial, race,
        socketHighWater, activeSocketsAfterDispose: 0,
      });
    });

    it('benchmarks verified stream readiness at selection and after detected loss', async () => {
      const initial: number[] = [];
      const recovery: number[] = [];
      let socketHighWater = 0;
      for (let sample = 0; sample < 30; sample += 1) {
        wsInstances = [];
        const diagnostics: SessionRouteDiagnostic[] = [];
        const rt = new SessionRuntime(makeConfig({
          attachInfo: raceInfo,
          onRouteDiagnostic: (event) => {
            diagnostics.push(event);
            if (event.phase === 'dial') { throw new Error('diagnostic sink unavailable'); }
          },
        }));
        try {
          rt.setTransportReady(true);
          for (const [recovering, results] of [[false, initial], [true, recovery]] as const) {
            if (recovering) { lastWs().onclose?.(new CloseEvent('close')); }
            await vi.advanceTimersByTimeAsync(50);
            socketHighWater = Math.max(socketHighWater, wsInstances.filter(
              (ws) => ws.onclose !== null,
            ).length);
            await openWs({ answerAuth: false });
            await vi.advanceTimersByTimeAsync(100);
            expect(answerPending('client.auth', 'ok', { status: 'success' })).toBe(1);
            await vi.advanceTimersByTimeAsync(0);
            const streamEpoch = recovering ? 8 : 7;
            expect(answerPending('agent.attach', 'ok', {
              stream_epoch: streamEpoch, stream_cursor: 0, subscriber_generation: 1,
            })).toBe(1);
            await drainHandshake();
            expect(rt.attachState.phase).toBe('attached');
            expect(rt.getSnapshot().streamState).toBe('degraded-live');
            await vi.advanceTimersByTimeAsync(25);
            rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch, appliedThrough: 0 });
            rt.noteBootstrapApplied();
            rt.noteStreamEventParsed({ streamEpoch, streamSeq: 1 }, 32);
            expect(rt.getSnapshot().streamState).toBe('synchronized');
            expect(rt.terminalAppliedSnapshot?.appliedSeq).toBe(1);
            const routeEvents = diagnostics.filter((event) => event.recovering === recovering);
            expect(routeEvents.map((event) => event.phase)).toEqual([
              'discovery', 'dial', 'auth', 'commit', 'attached', 'usable', 'first-output',
            ]);
            for (const event of routeEvents) {
              expect(Object.keys(event).sort()).toEqual(['durationMs', 'phase', 'recovering']);
            }
            results.push(routeEvents[routeEvents.length - 1].durationMs);
          }
        } finally {
          rt.dispose();
        }
        expect(wsInstances.every((ws) => ws.onclose === null)).toBe(true);
      }
      expect(socketHighWater).toBe(1);
      const selectedToParser = summarizeRouteSamples(initial);
      const detectedLossToParser = summarizeRouteSamples(recovery);
      expect(selectedToParser.p95).toBeLessThanOrEqual(2000);
      expect(detectedLossToParser.p95).toBeLessThanOrEqual(3000);
      console.log('SESSION_ROUTE_BENCHMARK', {
        clock: 'Vitest virtual timers', milestone: 'verified-stream-and-parser-output',
        dialMs: 50, authMs: 100, parserMs: 25, socketHighWater, activeSocketsAfterDispose: 0,
        selectedToParser, detectedLossToParser,
      });
    });

    it('fences a refused Auto route after one authoritative credential refresh', async () => {
      const server = {
        ...makeRelayServerConnection('connected'),
        beginRelayTracked: vi.fn(),
        onRelayReady: () => () => {},
      };
      const requestFreshAttach = vi.fn().mockResolvedValue({ ...raceInfo, agent_token: 'refreshed' });
      const rt = new SessionRuntime(makeConfig({
        attachInfo: raceInfo, serverConnection: server, requestFreshAttach,
      }));
      try {
        rt.setTransportReady(true);
        for (const expected of ['tok', 'refreshed']) {
          await openWs({ answerAuth: false });
          expect(sentFrames().slice(-1)[0]?.payload).toMatchObject({ auth_token: expected });
          expect(answerPending('client.auth', 'ok', { status: 'failed', message: 'bad token' })).toBe(1);
          await vi.advanceTimersByTimeAsync(0);
        }
        expect(requestFreshAttach).toHaveBeenCalledTimes(1);
        expect(rt.attachState.phase).toBe('failed');
        rt.resumeOnForeground();
        await vi.advanceTimersByTimeAsync(60_000);
        expect(countClientAttach()).toBe(0);
        expect(server.beginRelayTracked).not.toHaveBeenCalled();
        expect(requestFreshAttach).toHaveBeenCalledTimes(1);
      } finally {
        rt.dispose();
      }
    });

    it('counts discovery in the eight-second foreground budget and waits before a background retry', async () => {
      const selectedAt = performance.now();
      await vi.advanceTimersByTimeAsync(1500);
      const rt = new SessionRuntime(makeConfig({
        attachInfo: raceInfo,
        routeSelectedAt: selectedAt,
        addressUrls: ['ws://a/ws', 'ws://b/ws', 'ws://c/ws', 'ws://d/ws'],
      }));
      try {
        rt.setTransportReady(true);
        await vi.advanceTimersByTimeAsync(6499);
        expect(rt.attachState.phase).toBe('connecting');
        await vi.advanceTimersByTimeAsync(1);
        expect(rt.attachState.phase).toBe('failed');
        expect(countClientAttach()).toBe(0);
        await vi.advanceTimersByTimeAsync(14_999);
        expect(rt.attachState.phase).toBe('failed');
        await vi.advanceTimersByTimeAsync(1001);
        expect(rt.attachState.phase).toBe('connecting');
      } finally {
        rt.dispose();
      }
    });
  });

  describe('relay fallback ownership (#1309 SC-02)', () => {
    /** Drive a default (two-candidate) runtime into its relay fallback. */
    function forceRelayNow(rt: InstanceType<typeof SessionRuntime>): void {
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      expect(rt.onCandidateDisconnected()).toBe('next-candidate');
      expect(rt.onCandidateDisconnected()).toBe('force-relay');
      expect(rt.getSnapshot().forcedRelay).toBe(true);
    }

    it('states the gap and asks for a capture on a fallback over a live buffer (#2194)', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({
        serverConnection,
        hasSessionOutput: () => true,
      }));
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      // Settle the P2P attach the mock socket does not model, and prove a
      // baseline so the session is explicitly synchronized before the cut.
      rt.attachController.dispatch({ type: 'ATTACH_OK' });
      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 3 });
      expect(rt.getSnapshot().streamState).toBe('synchronized');

      // The fallback happens because the P2P transport dropped.
      rt.attachController.dispatch({ type: 'TRANSPORT_LOST' });
      expect(rt.onCandidateDisconnected()).toBe('next-candidate');
      expect(rt.onCandidateDisconnected()).toBe('force-relay');
      await flushMicrotasks();
      expect(rt.attachState.phase).toBe('attached');
      // The Relay route cannot prove continuity with the P2P transport, so
      // the attach asks for the capture that can.
      expect(serverConnection.beginRelay.mock.calls[0]?.[1]).toMatchObject({
        needsBootstrap: true,
      });
      // And the cut is stated, not presented as synchronized.
      expect(rt.getSnapshot().historyDegraded).toBe(true);

      // A parsed capture that proves its cut is the repair.
      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 9, appliedThrough: 0 });
      rt.noteBootstrapApplied();
      expect(rt.getSnapshot().historyDegraded).toBe(false);
      rt.dispose();
    });

    it('a steady-state config sync does not clobber the runtime-owned fallback', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({ serverConnection }));
      rt.setTransportReady(true);
      forceRelayNow(rt);
      await flushMicrotasks();
      expect(rt.attachState.phase).toBe('attached');

      // The config channel carries the static intent only — `false` here is
      // what used to tear the fallback down on every registry.update.
      rt.updateContext({ sessionName: 's1', forcedRelay: false });
      expect(rt.getSnapshot().forcedRelay).toBe(true);
      expect(rt.attachState.phase).toBe('attached');
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);

      // And a re-allocated plan of equal contents — what a recomputed memo
      // sends — is the same statement: it is compared by content, so it must
      // not clear the fallback either (#1430), or every re-render would retry
      // P2P and flap back into the relay it just left.
      const socketsBefore = wsInstances.length;
      rt.updateContext({ addressUrls: ['ws://a/ws', 'ws://b/ws'] });
      expect(rt.getSnapshot().forcedRelay).toBe(true);
      expect(rt.activeUrl).toBeNull();
      expect(wsInstances).toHaveLength(socketsBefore);
      rt.dispose();
    });

    it('keeps a healthy fallback attached when standby addresses reorder', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({ serverConnection }));
      rt.setTransportReady(true);
      forceRelayNow(rt);
      await flushMicrotasks();

      const before = rt.getSnapshot();
      rt.updateContext({ addressUrls: ['ws://b/ws', 'ws://a/ws'] });
      expect(rt.getSnapshot()).toBe(before);
      expect(rt.attachState.phase).toBe('attached');
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);
      expect(serverConnection.endRelay).not.toHaveBeenCalled();
      rt.dispose();
    });

    it('a route intent change clears the fallback and rebuilds P2P', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({ serverConnection }));
      rt.setTransportReady(true);
      forceRelayNow(rt);
      await flushMicrotasks();
      const wsBefore = wsInstances.length;

      rt.updateContext({ routeIntentEpoch: 1, manualOverride: 'ws://a/ws' });
      expect(rt.getSnapshot().forcedRelay).toBe(false);
      expect(rt.activeUrl).toBe('ws://a/ws');
      expect(wsInstances.length).toBeGreaterThan(wsBefore);
      rt.dispose();
    });

    it('a fresh address plan clears the fallback (the probe verdict it was based on is stale)', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({ serverConnection }));
      rt.setTransportReady(true);
      forceRelayNow(rt);
      await flushMicrotasks();
      const wsBefore = wsInstances.length;

      rt.updateContext({
        orderedUrls: ['ws://c/ws'],
        addressUrls: ['ws://c/ws'],
      });
      expect(rt.getSnapshot().forcedRelay).toBe(false);
      expect(rt.activeUrl).toBe('ws://c/ws');
      expect(wsInstances.length).toBeGreaterThan(wsBefore);
      rt.dispose();
    });
  });


  describe('dispose ends the relay (#1309 SC-08)', () => {
    it('ends the server-side relay with the runtime that began it', () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({ serverConnection, forcedRelay: true }));
      rt.dispose();
      expect(serverConnection.endRelay).toHaveBeenCalledTimes(1);
      expect(serverConnection.endRelay).toHaveBeenCalledWith('agent:s1');
    });

    it('ends the relay after a dynamic fallback, not only a static relay intent', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({ serverConnection }));
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      expect(rt.onCandidateDisconnected()).toBe('next-candidate');
      expect(rt.onCandidateDisconnected()).toBe('force-relay');
      await flushMicrotasks();
      rt.dispose();
      expect(serverConnection.endRelay).toHaveBeenCalledTimes(1);
    });

    it('does not end a relay the runtime never used', () => {
      const serverConnection = makeRelayServerConnection('connected');
      // P2P intent, no fallback: the relay handle was retained for a possible
      // fallback but nothing was ever begun on it.
      const rt = new SessionRuntime(makeConfig({ serverConnection }));
      rt.dispose();
      expect(serverConnection.endRelay).not.toHaveBeenCalled();
    });

    it('does not end relay against a server connection that is not ready', () => {
      const serverConnection = makeRelayServerConnection('disconnected');
      const rt = new SessionRuntime(makeConfig({ serverConnection, forcedRelay: true }));
      rt.dispose();
      expect(serverConnection.endRelay).not.toHaveBeenCalled();
    });
  });


  describe('self-driving attach retry', () => {
    afterEach(() => {
      vi.useRealTimers();
    });

    it('asks the agent for a bootstrap only when its Terminal says it has no history (#321)', async () => {
      const empty = new SessionRuntime(makeConfig({
        hasSessionOutput: () => false,
      }));
      empty.setTransportReady(true);
      empty.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      expect(clientAttachBootstrapFlags()).toEqual([true]);
      empty.dispose();

      wsInstances = [];
      const holding = new SessionRuntime(makeConfig({
        hasSessionOutput: () => true,
      }));
      holding.setTransportReady(true);
      holding.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      // `false`, not absent: this client *has* an opinion, and its opinion is
      // that re-sending the history would duplicate what is already on screen.
      expect(clientAttachBootstrapFlags()).toEqual([false]);
      holding.dispose();
    });

    it('asks for a bootstrap when the mounted renderer never parsed a capture (#2194)', async () => {
      // A replacement renderer latches `hasSessionOutput` as soon as live
      // frames arrive, but it holds no history. The narrower reader is what
      // the attach must ask.
      const rt = new SessionRuntime(makeConfig({
        hasSessionOutput: () => true,
        hasSessionHistory: () => false,
      }));
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      expect(clientAttachBootstrapFlags()).toEqual([true]);
      rt.dispose();

      wsInstances = [];
      const provisioned = new SessionRuntime(makeConfig({
        hasSessionOutput: () => true,
        hasSessionHistory: () => true,
      }));
      provisioned.setTransportReady(true);
      provisioned.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      expect(clientAttachBootstrapFlags()).toEqual([false]);
      provisioned.dispose();
    });

    it('re-attaches with a bootstrap after the renderer was replaced (#2196)', async () => {
      const rt = new SessionRuntime(makeConfig({ hasSessionOutput: () => true }));
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      expect(clientAttachBootstrapFlags()).toEqual([false]);
      // The mock P2P socket does not model the attach reply; settle the phase
      // the way the runtime would on that reply.
      rt.attachController.dispatch({ type: 'ATTACH_OK' });
      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 2 });
      expect(rt.getSnapshot().streamState).toBe('synchronized');

      // The controller replaced a halted renderer. The replacement holds
      // nothing, so a live continuation is not an option: the runtime retires
      // the transport and asks for history on the next attach.
      rt.noteRendererReplaced();
      await openWs();
      await flushMicrotasks();
      expect(clientAttachBootstrapFlags()).toEqual([false, true]);
      // After the reply lands, attached is still not synchronized: only a
      // parsed cut can prove the replacement's history.
      rt.attachController.dispatch({ type: 'ATTACH_OK' });
      expect(rt.getSnapshot().streamState).toBe('degraded-live');

      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 0 });
      rt.noteBootstrapApplied();
      expect(rt.getSnapshot().streamState).toBe('synchronized');
      rt.dispose();
    });

    it('asks for a bootstrap when no Terminal reader is wired at all', async () => {
      // The safe direction for a consumer with no Terminal to ask — the CLI's
      // own attach makes the same choice for the same reason, and the
      // alternative silently withholds history from whoever needed it.
      const rt = new SessionRuntime(makeConfig());
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      expect(clientAttachBootstrapFlags()).toEqual([true]);
      rt.dispose();
    });

    it('asks for a bootstrap after the stream itself reports a hole (#1304)', async () => {
      // The second road to "my buffer is incomplete". A replay answer whose
      // window has passed this client's cursor leaves a Terminal that is
      // non-empty and wrong — `hasSessionOutput()` still says `true`, and
      // asking only that is what would carry the hole into the next session of
      // this buffer's life. The repair is the same snapshot a transport loss
      // asks for, which is why it is the same flag.
      //
      // No ack is sent for this attach — `openWs()` only opens the socket — so
      // the runtime never reaches `attached` here, and it is the *first
      // attach timing out* that drives the second `client.attach` (the same
      // setup the sibling timeout test asserts as `phase === 'connecting'`).
      // What this pins is the part that holds on that path too: a flag set
      // between two attempts reaches the next request. The production shape —
      // attached, then truncated, then a later attach — is the test below.
      vi.useFakeTimers();
      const rt = new SessionRuntime(makeConfig({
        hasSessionOutput: () => true,
      }));
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      // Attached, holding output, nothing lost yet: no history requested.
      expect(clientAttachBootstrapFlags()).toEqual([false]);

      rt.noteStreamTruncated();
      vi.advanceTimersByTime(ATTACH_TIMEOUT_MS);
      await flushMicrotasks();

      expect(clientAttachBootstrapFlags()).toEqual([false, true]);
      rt.dispose();
      vi.useRealTimers();
    });

    it('holds the stream\'s hole across the next attach, and clears it once repaired (#1304)', async () => {
      // The production shape the test above cannot reach: a runtime that is
      // *attached* when the stream reports a hole, and stays attached — the
      // repair is deferred to the next attach by design (a snapshot cannot be
      // asked for on a live transport), so the flag has to survive the whole
      // interval between the two. A route switch stands in for that interval:
      // a fresh transport for the same session, and no loss, so nothing but
      // the truncation is setting the flag.
      const rt = new SessionRuntime(makeConfig({
        hasSessionOutput: () => true,
      }));
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      answerAttach();
      await flushMicrotasks();

      // Attached, holding output, nothing lost: no history requested.
      expect(rt.attachState.phase).toBe('attached');
      expect(clientAttachBootstrapFlags()).toEqual([false]);

      rt.noteStreamTruncated();

      rt.updateContext({ routeIntentEpoch: 1 });
      await openWs();
      await flushMicrotasks();

      // The hole is still there, and this attach is where the repair is asked
      // for: `hasSessionOutput()` still says `true`, and only the flag the
      // stream set can say the buffer is incomplete rather than non-empty.
      expect(clientAttachBootstrapFlags()).toEqual([false, true]);

      // Attach success is NOT parser success. A complete bootstrap, after
      // being parsed by xterm, is what proves that history was restored.
      answerAttach();
      await flushMicrotasks();
      expect(rt.attachState.phase).toBe('attached');
      rt.noteBootstrapApplied();

      rt.updateContext({ routeIntentEpoch: 2 });
      await openWs();
      await flushMicrotasks();

      expect(clientAttachBootstrapFlags()).toEqual([false, true, false]);
      rt.dispose();
    });

    it('does not clear the history gap on attach success without a parsed bootstrap (#1645)', async () => {
      const rt = new SessionRuntime(makeConfig({ hasSessionOutput: () => true }));
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      answerAttach();
      await flushMicrotasks();
      expect(clientAttachBootstrapFlags()).toEqual([false]);

      rt.noteStreamTruncated();
      rt.updateContext({ routeIntentEpoch: 1 });
      await openWs();
      await flushMicrotasks();
      expect(clientAttachBootstrapFlags()).toEqual([false, true]);
      // The agent can successfully attach even if capture-pane returned
      // nothing, or if xterm has not parsed the snapshot yet.
      answerAttach();
      await flushMicrotasks();
      expect(rt.attachState.phase).toBe('attached');

      rt.updateContext({ routeIntentEpoch: 2 });
      await openWs();
      await flushMicrotasks();
      // Still needs the snapshot; a live output frame in an old xterm must
      // not be treated as proof the hole was filled.
      expect(clientAttachBootstrapFlags()).toEqual([false, true, true]);
      rt.dispose();
    });

    it('keeps a newer gap when a stale bootstrap callback arrives (#1645)', async () => {
      const rt = new SessionRuntime(makeConfig({ hasSessionOutput: () => true }));
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      answerAttach();
      await flushMicrotasks();

      rt.noteStreamTruncated();
      rt.updateContext({ routeIntentEpoch: 1 });
      await openWs();
      await flushMicrotasks();
      expect(clientAttachBootstrapFlags()).toEqual([false, true]);
      answerAttach();
      await flushMicrotasks();

      // A second gap while the previous capture is still being parsed makes
      // its callback insufficient to re-establish continuity.
      rt.noteStreamTruncated();
      rt.noteBootstrapApplied();
      rt.updateContext({ routeIntentEpoch: 2 });
      await openWs();
      await flushMicrotasks();
      expect(clientAttachBootstrapFlags()).toEqual([false, true, true]);
      rt.dispose();
    });

    it('re-sends client.attach automatically after each attach timeout until the budget is exhausted (auto route)', async () => {
      vi.useFakeTimers();
      const rt = new SessionRuntime(makeConfig());
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      expect(rt.attachState.phase).toBe('connecting');
      expect(countClientAttach()).toBe(1);

      // No React/manual re-invocation — each timeout must schedule the next
      // attach itself. The timeout now flows router timer → request rejection →
      // feature mapping → controller resolution, so flush microtasks after each
      // advance before the next attach can be counted.
      for (let i = 0; i < P2P_MAX_RECONNECT; i += 1) {
        vi.advanceTimersByTime(ATTACH_TIMEOUT_MS);
        await flushMicrotasks();
        expect(countClientAttach()).toBe(i + 2);
      }
      // Budget exhausted on the auto route: force-relay, P2P client torn down, no further attach.
      vi.advanceTimersByTime(ATTACH_TIMEOUT_MS);
      await flushMicrotasks();
      expect(countClientAttach()).toBe(P2P_MAX_RECONNECT + 1);
      expect(rt.attachState.phase).toBe('connecting');
      expect(rt.getAgentTerminalApi()).toBeNull();
      vi.advanceTimersByTime(ATTACH_TIMEOUT_MS * 2);
      expect(countClientAttach()).toBe(P2P_MAX_RECONNECT + 1);
      rt.dispose();
    });

    it('stops retrying with failed on a manual route after the budget is exhausted', async () => {
      vi.useFakeTimers();
      const rt = new SessionRuntime(makeConfig({ manualOverride: 'ws://a/ws' }));
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      expect(countClientAttach()).toBe(1);

      for (let i = 0; i < P2P_MAX_RECONNECT; i += 1) {
        vi.advanceTimersByTime(ATTACH_TIMEOUT_MS);
        await flushMicrotasks();
      }
      expect(countClientAttach()).toBe(P2P_MAX_RECONNECT + 1);
      vi.advanceTimersByTime(ATTACH_TIMEOUT_MS);
      await flushMicrotasks();
      expect(rt.attachState.phase).toBe('failed');
      vi.advanceTimersByTime(ATTACH_TIMEOUT_MS * 2);
      expect(countClientAttach()).toBe(P2P_MAX_RECONNECT + 1);
      rt.dispose();
    });

    it('updateContext churn during an in-flight attach neither cancels nor duplicates the attempt', async () => {
      vi.useFakeTimers();
      const rt = new SessionRuntime(makeConfig());
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      expect(countClientAttach()).toBe(1);

      rt.updateContext({ sessionName: 's1' });
      rt.updateContext({});
      expect(countClientAttach()).toBe(1);

      vi.advanceTimersByTime(ATTACH_TIMEOUT_MS);
      await flushMicrotasks();
      expect(countClientAttach()).toBe(2);
      expect(rt.attachState.reconnectCount).toBe(1);
      rt.dispose();
    });
  });

  it('keeps a relay-begin send race out of the React update path (#3358 SC-10)', async () => {
    const serverConnection = makeRelayServerConnection('connected');
    // `isReady()` passed, then the socket closed before the send: the legacy
    // path throws synchronously from inside updateContext.
    let allowRelay = false;
    serverConnection.beginRelay.mockImplementation(() => {
      if (!allowRelay) { throw new Error('WebSocket not connected'); }
    });
    const rt = new SessionRuntime(makeConfig({ forcedRelay: true, serverConnection }));

    expect(() => rt.setTransportReady(true)).not.toThrow();
    await flushMicrotasks();
    expect(serverConnection.beginRelay).toHaveBeenCalled();
    expect(rt.attachState.phase).toBe('connecting');

    // The next authenticated state re-drives the relay; the failed attempts
    // were not terminal and never escaped into React.
    allowRelay = true;
    serverConnection.emit('reconnecting');
    serverConnection.emit('connected');
    await flushMicrotasks();
    expect(rt.attachState.phase).toBe('attached');
    rt.dispose();
  });

  it('re-begins relay after server websocket reconnect', async () => {
    const serverConnection = makeRelayServerConnection('connected');
    const rt = new SessionRuntime(makeConfig({
      forcedRelay: true,
      serverConnection,
    }));

    // Relay attach needs no React driver (#1309 SC-01/02): construction
    // selects the session, and the viewport's ready report — a direct push,
    // not a config round-trip — lets the already-connected server WS begin.
    rt.setTransportReady(true);
    await flushMicrotasks();
    expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);
    expect(rt.attachState.phase).toBe('attached');

    serverConnection.emit('disconnected');
    expect(rt.attachState.phase).toBe('reconnecting');
    expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);

    serverConnection.emit('connected');
    await flushMicrotasks();
    expect(serverConnection.beginRelay).toHaveBeenCalledTimes(2);
    expect(rt.attachState.phase).toBe('attached');
    rt.dispose();
  });

  /**
   * A peer that goes silent leaves the browser socket *open*: no `close`, so
   * `WebSocketService`'s loss path never runs, `connectionState` stays
   * `'connected'`, and keystrokes are written into a socket nothing is reading
   * — with no error and nothing on screen (#1233). The liveness probe is the
   * only thing that can notice, so these tests are about it noticing, and about
   * it not firing when the peer is fine.
   */
  describe('P2P liveness probe (#1233)', () => {
    beforeEach(() => {
      vi.useFakeTimers();
    });

    afterEach(() => {
      vi.useRealTimers();
    });

    it('declares the transport lost when the agent stops answering', async () => {
      const rt = new SessionRuntime(makeConfig());
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      answerAttach();
      await flushMicrotasks();
      expect(rt.attachState.phase).toBe('attached');
      expect(rt.connectionState).toBe('connected');
      const socketsBefore = wsInstances.length;

      // Nothing answers: the probe fires, its request times out, and the
      // transport is declared gone. Deliberately a generous span rather than
      // `interval + timeout` — a test that restates the probe's constants would
      // break when they change for good reasons, and the claim here is only
      // "within a minute of a peer going silent, the user stops being lied to".
      await vi.advanceTimersByTimeAsync(60_000);
      await flushMicrotasks();

      expect(countPings()).toBeGreaterThan(0);
      // Stated as the thing only the loss path does — it tears the socket down
      // and dials a replacement — rather than as a specific later state, since
      // by the time the timer span elapses the reconnect has already moved on
      // from `'reconnecting'`. Asserting the state *after* would be asserting
      // whichever phase the recovery happened to be in.
      expect(wsInstances.length).toBeGreaterThan(socketsBefore);
      expect(rt.connectionState).not.toBe('connected');
      expect(rt.attachState.phase).not.toBe('attached');
      rt.dispose();
    });

    it('leaves a healthy transport alone when the agent answers', async () => {
      const rt = new SessionRuntime(makeConfig());
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      answerAttach();
      await flushMicrotasks();

      // Answer every probe as it arrives, for well past several intervals.
      for (let i = 0; i < 12; i += 1) {
        await vi.advanceTimersByTimeAsync(5_000);
        answerPings();
        await flushMicrotasks();
      }
      await vi.advanceTimersByTimeAsync(1_000);
      await flushMicrotasks();

      // The mutation this pins is treating "a ping was sent" as the signal.
      // A fire-and-forget probe would report `attached` here too, and the
      // assertion above would still pass — this one is what separates them.
      expect(countPings()).toBeGreaterThan(0);
      expect(rt.connectionState).toBe('connected');
      expect(rt.attachState.phase).toBe('attached');
      rt.dispose();
    });

    it('foreground probes an attached healthy P2P peer without waiting for the interval (#1213)', async () => {
      const rt = new SessionRuntime(makeConfig());
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      answerAttach();
      await flushMicrotasks();
      expect(rt.attachState.phase).toBe('attached');
      const socketsBefore = wsInstances.length;
      const pingsBefore = countPings();

      rt.resumeOnForeground();
      rt.resumeOnForeground();
      await flushMicrotasks();
      expect(countPings()).toBe(pingsBefore + 1);
      answerPings();
      await flushMicrotasks();
      expect(wsInstances.length).toBe(socketsBefore);
      expect(rt.connectionState).toBe('connected');
      rt.dispose();
    });

    it('questions the link as soon as input is sent (#1264)', async () => {
      const rt = new SessionRuntime(makeConfig());
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      answerAttach();
      await flushMicrotasks();
      expect(rt.attachState.phase).toBe('attached');
      const before = countPings();

      // Deliberately **no** timer advance: the claim is that input asks now,
      // not that the probe happens to fire soon. Advancing would let the
      // interval probe answer and this would pass without the input path.
      rt.probeLivenessNow();
      await flushMicrotasks();

      expect(countPings()).toBe(before + 1);
      rt.dispose();
    });

    it('does not stack probes while the user keeps typing (#1264)', async () => {
      const rt = new SessionRuntime(makeConfig());
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      answerAttach();
      await flushMicrotasks();
      const before = countPings();

      // Typing is continuous; one answer at a time settles the question, and a
      // probe per keystroke would stack deadlines on the same socket.
      rt.probeLivenessNow();
      rt.probeLivenessNow();
      rt.probeLivenessNow();
      await flushMicrotasks();

      expect(countPings()).toBe(before + 1);
      rt.dispose();
    });

    it('ignores an input-triggered probe before the session is attached (#1264)', async () => {
      const rt = new SessionRuntime(makeConfig());
      rt.setTransportReady(true);
      const before = countPings();

      // An unattached transport is already driven by the attach retry budget;
      // probing underneath it would race a mechanism that is mid-recovery —
      // the same reason the interval probe skips this phase.
      rt.probeLivenessNow();
      await flushMicrotasks();

      expect(countPings()).toBe(before);
      rt.dispose();
    });

    it('prefers retained P2P replay after transport loss when Terminal has output (#1213 SC-10)', async () => {
      const rt = new SessionRuntime(makeConfig({
        hasSessionOutput: () => true,
      }));
      rt.setTransportReady(true);
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      answerPending('agent.attach', 'ok', { stream_epoch: 1, stream_cursor: 2 });
      await flushMicrotasks();

      // Attached, Terminal non-empty, nothing lost: no history requested. The
      // fix must add nothing to the ordinary path.
      expect(clientAttachBootstrapFlags()).toEqual([false]);

      // The peer goes silent and the probe declares the transport lost — the
      // only thing that tells this client its buffer is suspect. The liveness
      // probe fires at 15s and times out at 20s; the first reconnect dials at
      // ~21s. Open that socket within the physical dial deadline (#4618 SC-05)
      // rather than letting a CONNECTING socket sit indefinitely.
      await vi.advanceTimersByTimeAsync(21_000);
      await flushMicrotasks();

      // The shared Session-scoped Agent stream (#1619) can keep recording
      // while another P2P observer remains connected. Reconnecting with a
      // nonempty local buffer must first replay from its applied cursor, not
      // immediately replace the buffer with a tmux snapshot. A confirmed
      // retention miss still calls noteStreamTruncated and requests bootstrap
      // on the following attach.
      await openWs();
      await flushMicrotasks();

      const flags = clientAttachBootstrapFlags();
      expect(flags.length).toBeGreaterThan(1);
      expect(flags[flags.length - 1]).toBe(false);

      rt.dispose();
    });

    // The flag being *cleared* on a successful attach used to be listed here
    // as uncovered — an assertion that could not fail, since this harness had
    // no way to start a second attach. It is covered now, by the route-switch
    // sequence in `holds the stream's hole across the next attach, and clears
    // it once repaired (#1304)` above: the third attach there is one that
    // follows a repair and must not ask. Not separately asserted: the same
    // clear on a loss-driven re-attach — the line is the same one, and it now
    // has a failing mutation behind it.

    // NOTE: there is deliberately no "stops probing once disposed" test here.
    // One was written and then deleted: removing `stopLivenessProbe()` from
    // `teardownConnectionHandler` — the mutation it was meant to catch — left
    // all 32 tests green, because two other guards already cover it (`dispose()`
    // nulls the agent api, and the tick returns early unless the phase is
    // 'attached'). A test that cannot fail is worse than no test: it is the
    // artefact a reviewer stops looking at.
  });

  describe('stale resolutions from an old generation (#1309 SC-10)', () => {
    it('a route change strands the in-flight attach: its disposal rejection is no spurious timeout', async () => {
      const rt = new SessionRuntime(makeConfig());
      rt.setTransportReady(true);
      rt.subscribeTransportSwap(() => {
        rt.buildTransport();
      });
      rt.buildTransport();
      // Construction selected the session; connecting starts the first attach.
      await openWs();
      await flushMicrotasks();
      expect(countClientAttach()).toBe(1);
      expect(rt.attachState.phase).toBe('connecting');

      const outcomes: AttachTransitionResult[] = [];
      rt.subscribeAttachOutcomes((r) => outcomes.push(r));

      // The route intent changes mid-attach. The teardown cancels the
      // in-flight request synchronously (epoch bump, in both
      // handleRouteIntentChange and the socket rebuild), so the disposal's
      // rejection of the pending client.attach — which settles a microtask
      // later — is a no-op. The mutation this pins is dropping those
      // cancels, which turns the rejection into a spurious ATTACH_TIMEOUT
      // that burns a reconnect-budget attempt on a route the user just
      // switched away from.
      rt.updateContext({ routeIntentEpoch: 1 });
      await flushMicrotasks();

      expect(rt.currentTransportGeneration).toBe(1);
      // The phase is the NEW selection's, the budget is untouched, and no
      // retry/force-relay outcome escaped the stranded attach.
      expect(rt.attachState.phase).toBe('connecting');
      expect(rt.attachState.reconnectCount).toBe(0);
      expect(outcomes.some((r) => r.retryAttach || r.forceRelay)).toBe(false);

      // The new generation's own attach proceeds untouched by the wreckage.
      await openWs();
      await flushMicrotasks();
      expect(countClientAttach()).toBe(2);
      answerPending('agent.attach', 'ok', { stream_epoch: 1, stream_cursor: 2 });
      await flushMicrotasks();
      expect(rt.attachState.phase).toBe('attached');
      expect(lastTransport().seedStreamCursor).toHaveBeenCalledWith(1, 2, { preserveAppliedCursor: false });
      rt.dispose();
    });

    it('a probe left in flight by a transport swap cannot declare the replacement dead', async () => {
      const unresponsive = vi.spyOn(WebSocketService.prototype, 'reportUnresponsive');
      const rt = new SessionRuntime(makeConfig());
      rt.setTransportReady(true);
      await openWs();
      await flushMicrotasks();
      answerAttach();
      await flushMicrotasks();
      expect(rt.attachState.phase).toBe('attached');

      // Input asks "is the link alive" — the question is now outstanding on
      // the first socket, with a deadline that has not elapsed.
      rt.probeLivenessNow();
      await flushMicrotasks();
      expect(countPings()).toBe(1);

      // The transport moves on before the answer comes back: candidate
      // rotation disposes the socket, which rejects the in-flight ping late.
      // That rejection belongs to the generation already being replaced;
      // acting on it would schedule a reconnect on top of the rotation (the
      // mutation this pins is deleting the probe-token guard).
      expect(rt.onCandidateDisconnected()).toBe('next-candidate');
      await flushMicrotasks();

      expect(rt.currentTransportGeneration).toBe(1);
      expect(unresponsive).not.toHaveBeenCalled();
      rt.dispose();
    });
  });

  describe('transport binding (#1309)', () => {
    it('a P2P→Relay flip revokes the parser cursor instead of continuing across routes (#1645)', () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({
        serverConnection,
        hasSessionOutput: () => true,
      }));

      // A verified parser position on the P2P route. The renderer really does
      // hold those bytes, but the proof is bound to that subscription.
      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 2 });
      expect(rt.terminalAppliedSnapshot?.appliedSeq).toBe(2);

      rt.updateContext({ forcedRelay: true });

      // The relay is a different subscription on a different transport. No
      // one has proved it continues the same stream from this renderer, so
      // the parsed frontier cannot be carried across the cut.
      expect(rt.terminalAppliedSnapshot).toBeNull();

      // A late callback from the old binding cannot revive it.
      rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 3 });
      expect(rt.terminalAppliedSnapshot).toBeNull();

      rt.dispose();
    });

    it('a P2P→Relay→P2P round trip never revives a cursor from an earlier hop (#1926 SC-03)', () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({
        serverConnection,
        hasSessionOutput: () => true,
      }));

      // A verified parser position on the first P2P subscription. The renderer
      // really holds those bytes; the proof belongs to that subscription.
      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 2 });
      expect(rt.terminalAppliedSnapshot?.appliedSeq).toBe(2);

      // Hop 1: P2P → Relay. The Relay is a different subscription on a
      // different transport and nothing has proven it continues the stream.
      rt.updateContext({ forcedRelay: true });
      expect(rt.terminalAppliedSnapshot).toBeNull();

      // A late frame from the first P2P binding cannot revive the cursor.
      rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 3 });
      expect(rt.terminalAppliedSnapshot).toBeNull();

      // Hop 2: Relay → P2P. The returning P2P subscription is again a new
      // route generation, so the *first* P2P proof is not revived either —
      // continuity is never inferred from sharing a transport kind.
      rt.updateContext({ forcedRelay: false });
      expect(rt.terminalAppliedSnapshot).toBeNull();
      rt.noteStreamEventParsed({ streamEpoch: 7, streamSeq: 4 });
      expect(rt.terminalAppliedSnapshot).toBeNull();

      // Only a baseline that proves this renderer's new subscription may
      // claim continuity again.
      rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 5 });
      expect(rt.terminalAppliedSnapshot?.appliedSeq).toBe(5);

      rt.dispose();
    });

    it('posts the swap only after the new generation is installed (SC-04)', () => {
      const rt = new SessionRuntime(makeConfig());
      const oldApi = rt.getAgentTerminalApi();
      const oldGeneration = rt.currentTransportGeneration;
      expect(oldApi).not.toBeNull();

      const seen: Array<{ api: unknown; boundApi: unknown; generation: number }> = [];
      rt.subscribeTransportSwap(() => {
        seen.push({
          api: rt.getAgentTerminalApi(),
          boundApi: (rt.buildTransport() as MockTransport).builtWith.agentApi,
          generation: rt.currentTransportGeneration,
        });
      });

      expect(rt.onCandidateDisconnected()).toBe('next-candidate');

      expect(seen).toHaveLength(1);
      // Everything read inside the notification is already the new
      // generation's: a binding rebuilt here binds the new agent api and
      // cannot capture the disposed socket's — #668's race closed by
      // construction, not by React effect ordering.
      expect(seen[0].api).not.toBeNull();
      expect(seen[0].api).not.toBe(oldApi);
      expect(seen[0].boundApi).toBe(seen[0].api);
      expect(seen[0].generation).toBe(oldGeneration + 1);
      rt.dispose();
    });

    it('fences each built transport by its captured route generation (#2055)', () => {
      const rt = new SessionRuntime(makeConfig({
        serverConnection: makeRelayServerConnection('connected'),
      }));
      const first = (rt.buildTransport() as MockTransport).builtWith;
      expect(first.isCurrentGeneration?.()).toBe(true);

      rt.updateContext({ forcedRelay: true });
      expect(first.isCurrentGeneration?.()).toBe(false);
      const relay = (rt.buildTransport() as MockTransport).builtWith;
      expect(relay.mode).toBe('relay');
      expect(relay.isCurrentGeneration?.()).toBe(true);

      rt.updateContext({ forcedRelay: false });
      expect(relay.isCurrentGeneration?.()).toBe(false);
      const newer = (rt.buildTransport() as MockTransport).builtWith;
      expect(newer.mode).toBe('p2p');
      expect(newer.isCurrentGeneration?.()).toBe(true);

      rt.dispose();
      expect(newer.isCurrentGeneration?.()).toBe(false);
    });

    it('posts the swap on both directions of the P2P ↔ relay flip', () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({ serverConnection }));
      const p2pApi = rt.getAgentTerminalApi();

      const builds: ConnectionOptions[] = [];
      rt.subscribeTransportSwap(() => {
        builds.push((rt.buildTransport() as MockTransport).builtWith);
      });

      rt.updateContext({ forcedRelay: true });
      expect(builds).toHaveLength(1);
      expect(builds[0].mode).toBe('relay');
      expect(builds[0].agentApi).toBeUndefined();
      expect(builds[0].serverConnection).toBe(serverConnection);

      rt.updateContext({ forcedRelay: false });
      expect(builds).toHaveLength(2);
      expect(builds[1].mode).toBe('p2p');
      // The P2P rebuild binds a fresh agent api — never the disposed one.
      expect(builds[1].agentApi).not.toBeUndefined();
      expect(builds[1].agentApi).not.toBe(p2pApi);
      expect(builds[1].agentApi).toBe(rt.getAgentTerminalApi());
      rt.dispose();
    });

    it('does not post a swap for a context echo that keeps the live socket', () => {
      const rt = new SessionRuntime(makeConfig());
      const swaps = vi.fn();
      rt.subscribeTransportSwap(swaps);

      // The product layer rebuilds the context object on every render; only an
      // identity change may rewire a binding — otherwise every render would
      // churn transports.
      rt.updateContext({});
      expect(swaps).not.toHaveBeenCalled();
      rt.dispose();
    });

    it('applies the attach seed to the live transport in reconcile → flush → seed order (#1094, #1307)', async () => {
      const rt = new SessionRuntime(makeConfig());
      rt.setTransportReady(true);
      rt.buildTransport();
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();

      answerPending('agent.attach', 'ok', {
        stream_epoch: 7,
        stream_cursor: 42,
        input_epoch: 3,
        input_applied_through: 11,
        control_generation: 2,
      });
      await flushMicrotasks();

      expect(rt.attachState.phase).toBe('attached');
      const transport = lastTransport();
      // The reply's snake_case wire fields land on the binding as one seed.
      expect(transport.seedInputCursor).toHaveBeenCalledWith({
        inputEpoch: 3,
        appliedThrough: 11,
        controlGeneration: 2,
      });
      expect(transport.seedStreamCursor).toHaveBeenCalledWith(7, 42, { preserveAppliedCursor: false });
      expect(transport.flushAllOutbound).toHaveBeenCalledTimes(1);
      // In the order the handoff requires: the input cursor is reconciled
      // BEFORE the flush (the flush is numbered against it), the stream cursor
      // is seeded AFTER it.
      const inputOrder = transport.seedInputCursor.mock.invocationCallOrder[0];
      const flushOrder = transport.flushAllOutbound.mock.invocationCallOrder[0];
      const streamOrder = transport.seedStreamCursor.mock.invocationCallOrder[0];
      expect(inputOrder).toBeLessThan(flushOrder);
      expect(flushOrder).toBeLessThan(streamOrder);
      rt.dispose();
    });

    it('retires the P2P seed with its transport — a relay attach applies no P2P cursors', async () => {
      const serverConnection = makeRelayServerConnection('connected');
      const rt = new SessionRuntime(makeConfig({ serverConnection }));
      rt.setTransportReady(true);
      rt.buildTransport();
      rt.attachController.dispatch({ type: 'SESSION_SELECTED' });
      await openWs();
      await flushMicrotasks();
      answerPending('agent.attach', 'ok', { stream_epoch: 7, stream_cursor: 42 });
      await flushMicrotasks();
      expect(rt.attachState.phase).toBe('attached');
      // Sanity: the P2P binding took the seed this test is about to strand.
      expect(lastTransport().seedStreamCursor).toHaveBeenCalledWith(7, 42, { preserveAppliedCursor: false });

      // The controller's half of a swap: rebuild the binding on the new
      // identity. Subscribed now so it sees every swap below.
      rt.subscribeTransportSwap(() => {
        rt.buildTransport();
      });
      // First candidate drops: the replacement socket reports 'connecting',
      // which the connection handler surfaces as TRANSPORT_LOST — dispatched
      // directly here, since this harness drives the policy step synchronously.
      expect(rt.onCandidateDisconnected()).toBe('next-candidate');
      rt.attachController.dispatch({ type: 'TRANSPORT_LOST' });
      // Second candidate drops: relay takes over.
      expect(rt.onCandidateDisconnected()).toBe('force-relay');
      await flushMicrotasks();

      expect(rt.attachState.phase).toBe('attached');
      const relayTransport = lastTransport();
      expect(relayTransport.builtWith.mode).toBe('relay');
      // Buffered output still drains — but cursors a different transport
      // stated must not land on this one.
      expect(relayTransport.flushAllOutbound).toHaveBeenCalledTimes(1);
      expect(relayTransport.seedInputCursor).not.toHaveBeenCalled();
      expect(relayTransport.seedStreamCursor).not.toHaveBeenCalled();
      rt.dispose();
    });
  });

  describe('explicit retry() recovery (#5806)', () => {
    const raceInfo = { ...makeAttachInfo(), p2p_preparation_safe: true };

    beforeEach(() => vi.useFakeTimers());
    afterEach(() => vi.useRealTimers());

    it('recovers from a dead P2P commit fence when the socket closes mid-attach', async () => {
      const fence = { pending: false };
      const rt = new SessionRuntime(makeConfig({
        attachInfo: raceInfo,
        routeCommitFence: fence,
      }));
      try {
        rt.setTransportReady(true);
        await openWs();
        await vi.advanceTimersByTimeAsync(0);
        expect(fence.pending).toBe(true);
        expect(countClientAttach()).toBe(1);

        // Original peer drops before detach can be answered.
        lastWs().readyState = 3;
        lastWs().onclose?.(new CloseEvent('close'));
        await vi.advanceTimersByTimeAsync(0);
        expect(fence.pending).toBe(false);
        expect(rt.attachState.phase).toBe('failed');

        await rt.retry();
        expect(rt.attachState.phase).toBe('connecting');
        await openWs();
        await vi.advanceTimersByTimeAsync(0);
        answerAttach();
        await drainHandshake();
        expect(rt.attachState.phase).toBe('attached');
        expect(fence.pending).toBe(false);
      } finally {
        rt.dispose();
      }
    });

    it('bounds wedged P2P detach timeout, disposes the old peer, and allows retry()', async () => {
      const fence = { pending: false };
      const rt = new SessionRuntime(makeConfig({
        attachInfo: raceInfo,
        routeCommitFence: fence,
      }));
      try {
        rt.setTransportReady(true);
        await openWs();
        await vi.advanceTimersByTimeAsync(0);
        const wedgedWs = lastWs();
        expect(fence.pending).toBe(true);

        // Attach times out on a still-connected socket; detach is sent and fenced (#4991).
        await vi.advanceTimersByTimeAsync(3001);
        expect(rt.attachState.phase).toBe('failed');
        expect(fence.pending).toBe(true);
        expect(sentFrames().some((f) => f.msg_type === 'agent.detach')).toBe(true);

        // Detach hangs past ROUTE_AUTH_MS (2000ms): socket must be severed and fence released.
        await vi.advanceTimersByTimeAsync(2000);
        expect(wedgedWs.onclose).toBeNull();
        expect(fence.pending).toBe(false);

        await rt.retry();
        expect(rt.attachState.phase).toBe('connecting');
        await openWs();
        await vi.advanceTimersByTimeAsync(0);
        answerAttach();
        await drainHandshake();
        expect(rt.attachState.phase).toBe('attached');
      } finally {
        rt.dispose();
      }
    });

    it('keeps live-peer single-commit fence during explicit retry() and resumes once detach settles', async () => {
      const fence = { pending: false };
      const rt = new SessionRuntime(makeConfig({
        attachInfo: raceInfo,
        routeCommitFence: fence,
      }));
      try {
        rt.setTransportReady(true);
        await openWs();
        await vi.advanceTimersByTimeAsync(0);
        expect(fence.pending).toBe(true);
        await vi.advanceTimersByTimeAsync(3001);
        expect(rt.attachState.phase).toBe('failed');
        expect(fence.pending).toBe(true);

        // Explicit retry moves UI to 'connecting' but MUST NOT send a second attach yet.
        await rt.retry();
        expect(rt.attachState.phase).toBe('connecting');
        expect(countClientAttach()).toBe(1);
        expect(fence.pending).toBe(true);

        // Once the live peer confirms detach, retry proceeds automatically.
        expect(answerPending('agent.detach', 'ok', { session_name: 's1' })).toBe(1);
        await drainHandshake();
        expect(fence.pending).toBe(false);
        await openWs();
        await vi.advanceTimersByTimeAsync(0);
        expect(countClientAttach()).toBe(2);
        answerAttach();
        await drainHandshake();
        expect(rt.attachState.phase).toBe('attached');
      } finally {
        rt.dispose();
      }
    });

    it('waits on a disposed runtime fence.onSettled during explicit retry() on a replacement runtime', async () => {
      const fence = { pending: false };
      const first = new SessionRuntime(makeConfig({ attachInfo: raceInfo, routeCommitFence: fence }));
      first.setTransportReady(true);
      await openWs();
      await vi.advanceTimersByTimeAsync(0);
      expect(fence.pending).toBe(true);

      first.dispose();
      expect(fence.pending).toBe(true);
      const replacement = new SessionRuntime(makeConfig({ attachInfo: raceInfo, routeCommitFence: fence }));
      try {
        replacement.setTransportReady(true);
        expect(replacement.attachState.phase).toBe('failed');
        await replacement.retry();
        expect(replacement.attachState.phase).toBe('connecting');
        expect(countClientAttach()).toBe(1);

        expect(answerPending('agent.detach', 'ok', { session_name: 's1' })).toBe(1);
        await drainHandshake();
        expect(fence.pending).toBe(false);
        await openWs();
        await vi.advanceTimersByTimeAsync(0);
        expect(countClientAttach()).toBe(2);
        answerAttach();
        await drainHandshake();
        expect(replacement.attachState.phase).toBe('attached');
      } finally {
        replacement.dispose();
      }
    });

    it('clears a disconnected Relay commit fence and wakes Server WS on retry()', async () => {
      const fence = { pending: false };
      const reconnectNow = vi.fn().mockImplementation(async () => {
        server.emit('connected');
      });
      const ready = new Set<(proof: RelaySubscriptionProof, generation: number) => void>();
      const retireRelay = vi.fn().mockRejectedValue(new Error('timeout'));
      let beginCount = 0;
      const server = {
        ...makeRelayServerConnection('connected'),
        reconnectNow,
        retireRelay,
        beginRelayTracked: vi.fn(() => ({ id: `relay-begin-${++beginCount}`, physicalGeneration: 1 })),
        onRelayReady: (_: string, callback: (proof: RelaySubscriptionProof, generation: number) => void) => {
          ready.add(callback);
          return () => { ready.delete(callback); };
        },
      };
      const rt = new SessionRuntime(makeConfig({
        forcedRelay: true,
        attachInfo: { ...raceInfo, mode: 'relay' },
        serverConnection: server,
        routeCommitFence: fence,
      }));
      try {
        rt.setTransportReady(true);
        await vi.advanceTimersByTimeAsync(0);
        expect(server.beginRelayTracked).toHaveBeenCalledTimes(1);
        expect(fence.pending).toBe(true);

        // Server WS drops while tracked relay commit is pending.
        server.emit('disconnected');
        await vi.advanceTimersByTimeAsync(0);
        expect(fence.pending).toBe(false);
        expect(rt.attachState.phase).toBe('failed');

        await rt.retry();
        expect(reconnectNow).toHaveBeenCalledOnce();
        await drainHandshake();
        expect(server.beginRelayTracked).toHaveBeenCalledTimes(2);
        const proof: RelaySubscriptionProof = {
          sessionName: 's1',
          browserClientId: 'unit-client',
          relayRequestId: 'relay-begin-2',
          routeId: 'aabbccdd-1234-4000-8000-aabbccddeeff',
          subscriberGeneration: 2,
          streamEpoch: 1,
        };
        for (const cb of ready) { cb(proof, 1); }
        expect(rt.attachState.phase).toBe('attached');
        expect(fence.pending).toBe(false);
      } finally {
        rt.dispose();
      }
    });

    it('recovers from a wedged retireRelay rejection on a live Server WS', async () => {
      const fence = { pending: false };
      const retireRelay = vi.fn().mockRejectedValue(new Error('retire timeout'));
      const server = {
        ...makeRelayServerConnection('connected'),
        retireRelay,
        beginRelayTracked: vi.fn(() => ({ id: 'relay-wedged', physicalGeneration: 1 })),
        onRelayReady: () => () => {},
      };
      const rt = new SessionRuntime(makeConfig({
        forcedRelay: true,
        attachInfo: { ...raceInfo, mode: 'relay' },
        serverConnection: server,
        routeCommitFence: fence,
      }));
      try {
        rt.setTransportReady(true);
        await vi.advanceTimersByTimeAsync(0);
        expect(fence.pending).toBe(true);
        await vi.advanceTimersByTimeAsync(3001);
        await drainHandshake();
        expect(retireRelay).toHaveBeenCalledTimes(1);
        expect(server.endRelay).toHaveBeenCalledWith('agent:s1');
        expect(fence.pending).toBe(false);
      } finally {
        rt.dispose();
      }
    });

    it('recovers when agentWs is still connected in failed (manual route attach exhaustion)', async () => {
      const rt = new SessionRuntime(makeConfig({ manualOverride: 'ws://manual/ws' }));
      try {
        rt.setTransportReady(true);
        await openWs();
        expect(countClientAttach()).toBe(1);
        for (let i = 0; i <= P2P_MAX_RECONNECT; i += 1) {
          vi.advanceTimersByTime(ATTACH_TIMEOUT_MS);
          await flushMicrotasks();
        }
        expect(rt.attachState.phase).toBe('failed');
        expect(rt.connectionState).toBe('connected');

        // Steady-state updateContext churn must NOT spuriously re-attach.
        const before = countClientAttach();
        rt.updateContext({ sessionName: 's1' });
        await flushMicrotasks();
        expect(countClientAttach()).toBe(before);

        // Passive resumeOnForeground is a no-op probe in failed.
        rt.resumeOnForeground();
        await flushMicrotasks();
        expect(rt.attachState.phase).toBe('failed');
        expect(countClientAttach()).toBe(before);

        // Explicit retry replaces the socket, moves to 'connecting', and attaches.
        await rt.retry();
        expect(rt.attachState.phase).toBe('connecting');
        await openWs();
        await vi.advanceTimersByTimeAsync(0);
        expect(countClientAttach()).toBe(before + 1);
        answerAttach();
        await drainHandshake();
        expect(rt.attachState.phase).toBe('attached');
      } finally {
        rt.dispose();
      }
    });

    it('clears routeAuthorizationRefused on retry(), refreshes attachInfo, and falls back when refresh fails', async () => {
      const refreshedAttach: AttachInfo = {
        ...raceInfo,
        agent_token: 'fresh-token',
        addresses: [
          { url: 'ws://fresh/ws', label: 'Fresh', network_type: 'lan', priority: 10, status: 'reachable' },
        ],
      };
      const requestFreshAttach = vi.fn()
        .mockResolvedValueOnce({ ...raceInfo, agent_token: 'refreshed-once' })
        .mockResolvedValueOnce(refreshedAttach)
        .mockRejectedValueOnce(new Error('server unavailable'));
      const rt = new SessionRuntime(makeConfig({
        attachInfo: raceInfo,
        requestFreshAttach,
      }));
      try {
        rt.setTransportReady(true);
        for (const expected of ['tok', 'refreshed-once']) {
          await openWs({ answerAuth: false });
          expect(sentFrames().slice(-1)[0]?.payload).toMatchObject({ auth_token: expected });
          expect(answerPending('client.auth', 'ok', { status: 'failed', message: 'bad token' })).toBe(1);
          await vi.advanceTimersByTimeAsync(0);
        }
        expect(rt.attachState.phase).toBe('failed');

        // Passive foreground resume stays fenced (#4991).
        rt.resumeOnForeground();
        await vi.advanceTimersByTimeAsync(60_000);
        expect(requestFreshAttach).toHaveBeenCalledTimes(1);
        expect(rt.attachState.phase).toBe('failed');

        // Explicit retry clears refusal, refreshes attachInfo, and connects to fresh address/token.
        await rt.retry();
        expect(requestFreshAttach).toHaveBeenCalledTimes(2);
        expect(lastWs().url).toBe('ws://fresh/ws');
        await openWs({ answerAuth: false });
        expect(sentFrames().slice(-1)[0]?.payload).toMatchObject({ auth_token: 'fresh-token' });
        expect(answerPending('client.auth', 'ok', { status: 'success', message: 'ok', client_id: 'unit-client' })).toBe(1);
        await drainHandshake();
        await vi.advanceTimersByTimeAsync(0);
        answerAttach();
        await drainHandshake();
        expect(rt.attachState.phase).toBe('attached');

        // Force failure again and ensure a failed requestFreshAttach falls back to cached creds.
        rt.attachController.dispatch({ type: 'TRANSPORT_EXHAUSTED', manualRoute: true });
        await rt.retry();
        expect(requestFreshAttach).toHaveBeenCalledTimes(3);
        expect(rt.attachState.phase).toBe('connecting');
        expect(lastWs().url).toBe('ws://fresh/ws');
      } finally {
        rt.dispose();
      }
    });

    it('supports retry() on pure Relay (connected and disconnected), Manual P2P with refresh, and legacy P2P Agents', async () => {
      // 1. Pure Relay with already-connected Server WS.
      const connectedRelay = makeRelayServerConnection('connected');
      const relayRt = new SessionRuntime(makeConfig({
        forcedRelay: true,
        attachInfo: { ...makeAttachInfo(), mode: 'relay' },
        serverConnection: connectedRelay,
      }));
      try {
        relayRt.setTransportReady(true);
        await flushMicrotasks();
        connectedRelay.beginRelay.mockClear();
        relayRt.attachController.dispatch({ type: 'DISCONNECT' });
        relayRt.attachController.dispatch({ type: 'SESSION_SELECTED' });
        relayRt.attachController.dispatch({ type: 'TRANSPORT_EXHAUSTED', manualRoute: true });
        expect(relayRt.attachState.phase).toBe('failed');
        await relayRt.retry();
        expect(connectedRelay.beginRelay).toHaveBeenCalledTimes(1);
        expect(relayRt.attachState.phase).toBe('attached');
      } finally {
        relayRt.dispose();
      }

      // 2. Manual P2P refreshes token while preserving manual URL.
      const requestFreshAttach = vi.fn().mockResolvedValue({
        ...makeAttachInfo(),
        agent_token: 'manual-fresh-tok',
      });
      const manualRt = new SessionRuntime(makeConfig({
        manualOverride: 'ws://manual/ws',
        requestFreshAttach,
      }));
      try {
        manualRt.setTransportReady(true);
        manualRt.attachController.dispatch({ type: 'TRANSPORT_EXHAUSTED', manualRoute: true });
        expect(manualRt.attachState.phase).toBe('failed');
        await manualRt.retry();
        expect(requestFreshAttach).toHaveBeenCalledTimes(1);
        expect(lastWs().url).toBe('ws://manual/ws');
        await openWs({ answerAuth: false });
        expect(sentFrames().slice(-1)[0]?.payload).toMatchObject({ auth_token: 'manual-fresh-tok' });
        expect(answerPending('client.auth', 'ok', { status: 'success', message: 'ok', client_id: 'unit-client' })).toBe(1);
        await drainHandshake();
        answerAttach();
        await drainHandshake();
        expect(manualRt.attachState.phase).toBe('attached');
      } finally {
        manualRt.dispose();
      }

      // 3. Legacy P2P Agent (no p2p_preparation_safe) clears forcedRelayFallback on retry().
      const legacyRelay = makeRelayServerConnection('connected');
      const legacyRt = new SessionRuntime(makeConfig({
        attachInfo: makeAttachInfo(), // p2p_preparation_safe unset
        serverConnection: legacyRelay,
      }));
      try {
        legacyRt.setTransportReady(true);
        expect(legacyRt.onCandidateDisconnected()).toBe('next-candidate');
        expect(legacyRt.onCandidateDisconnected()).toBe('force-relay');
        expect(legacyRt.getSnapshot().forcedRelay).toBe(true);
        await legacyRt.retry();
        expect(legacyRt.getSnapshot().forcedRelay).toBe(false);
        expect(legacyRt.attachState.phase).toBe('connecting');
        expect(legacyRt.activeUrl).toBe('ws://a/ws');
        await openWs();
        answerAttach();
        await drainHandshake();
        expect(legacyRt.attachState.phase).toBe('attached');
      } finally {
        legacyRt.dispose();
      }
    });

    it('maybeStartP2PAttach recovers out of failed when the transport reconnects', async () => {
      const rt = new SessionRuntime(makeConfig({ manualOverride: 'ws://manual/ws' }));
      try {
        rt.setTransportReady(true);
        rt.attachController.dispatch({ type: 'TRANSPORT_EXHAUSTED', manualRoute: true });
        expect(rt.attachState.phase).toBe('failed');

        // Socket finishes connecting -> must leave 'failed' and send agent.attach.
        await openWs();
        expect(countClientAttach()).toBe(1);
        answerAttach();
        await drainHandshake();
        expect(rt.attachState.phase).toBe('attached');
      } finally {
        rt.dispose();
      }
    });
  });
});

describe('explicit stream state (#1926 SC-08)', () => {
  it('is unavailable until a stream is attached', () => {
    const rt = new SessionRuntime(makeConfig());
    expect(rt.getSnapshot().streamState).toBe('unavailable');
    rt.dispose();
  });

  it('is degraded-live when attached without a verified baseline, and never claims synchronized on an observed gap', () => {
    const rt = new SessionRuntime(makeConfig({ hasSessionOutput: () => true }));
    rt.attachController.dispatch({ type: 'ATTACH_OK' });
    // Attached is not synchronized: a screen-only capture is live output
    // whose history has no proof behind it.
    expect(rt.getSnapshot().streamState).toBe('degraded-live');

    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 2 });
    expect(rt.getSnapshot().streamState).toBe('synchronized');

    rt.noteStreamTruncated();
    expect(rt.getSnapshot().streamState).toBe('degraded-live');
    rt.dispose();
  });

  it('a route change revokes the claim until a new baseline proves the new subscription', () => {
    const serverConnection = makeRelayServerConnection('connected');
    const rt = new SessionRuntime(makeConfig({
      serverConnection,
      hasSessionOutput: () => true,
    }));
    rt.attachController.dispatch({ type: 'ATTACH_OK' });
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 7, appliedThrough: 2 });
    expect(rt.getSnapshot().streamState).toBe('synchronized');

    rt.updateContext({ forcedRelay: true });
    expect(rt.getSnapshot().streamState).toBe('degraded-live');

    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 8, appliedThrough: 0 });
    expect(rt.getSnapshot().streamState).toBe('synchronized');
    rt.dispose();
  });
});

describe('stream epoch adoption (#2194)', () => {
  function relayWithProofs() {
    const serverConnection = makeRelayServerConnection('connected');
    const callbacks = new Set<(proof: RelaySubscriptionProof, physicalGeneration: number) => void>();
    let wireNumber = 0;
    const conn = Object.assign(serverConnection, {
      beginRelayTracked: vi.fn(() => ({
        id: 'wire-' + ++wireNumber,
        physicalGeneration: wireNumber + 2,
      })),
      onRelayReady: (
        _session: string,
        cb: (proof: RelaySubscriptionProof, gen: number) => void,
      ) => {
        callbacks.add(cb);
        return () => { callbacks.delete(cb); };
      },
    });
    const publish = (proof: RelaySubscriptionProof, generation: number) => {
      for (const cb of callbacks) { cb(proof, generation); }
    };
    return { conn, publish };
  }

  it('states the lost history when a different epoch is adopted, and not for the same epoch', async () => {
    const { conn, publish } = relayWithProofs();
    const rt = new SessionRuntime(makeConfig({ forcedRelay: true, serverConnection: conn }));
    const base: RelaySubscriptionProof = {
      sessionName: 's1', browserClientId: 'unit-client',
      relayRequestId: 'wire-1', routeId: 'aabbccdd-1234-4000-8000-aabbccddeeff',
      subscriberGeneration: 41, streamEpoch: 7,
    };
    rt.setTransportReady(true);
    await flushMicrotasks();
    publish(base, 3);
    expect(rt.relaySubscriptionProofSnapshot).not.toBeNull();
    expect(rt.getSnapshot().historyDegraded).toBe(false);

    // A route change that lands on the same epoch continues the same timeline.
    rt.updateContext({ routeIntentEpoch: 1 });
    await flushMicrotasks();
    publish({ ...base, relayRequestId: 'wire-2', routeId: 'bbbbccdd-1234-4000-8000-aabbccddeeff' }, 4);
    expect(rt.relaySubscriptionProofSnapshot?.relayRequestId).toBe('wire-2');
    expect(rt.getSnapshot().historyDegraded).toBe(false);

    // A different epoch means the old timeline is gone; state it.
    rt.updateContext({ routeIntentEpoch: 2 });
    await flushMicrotasks();
    publish({ ...base, relayRequestId: 'wire-3', routeId: 'ccccccdd-1234-4000-8000-aabbccddeeff', streamEpoch: 8 }, 5);
    expect(rt.relaySubscriptionProofSnapshot?.streamEpoch).toBe(8);
    expect(rt.getSnapshot().historyDegraded).toBe(true);
    // `noteStreamEpochChanged` deliberately keeps a requested bootstrap
    // pending, so the new epoch's proven cut can still repair the buffer.
    rt.noteBootstrapApplied();
    expect(rt.getSnapshot().historyDegraded).toBe(false);
    rt.dispose();
  });

  it('does not re-degrade when the proof restates the epoch its capture proved (#2194)', async () => {
    // The Agent sends the history, then the attach reply / Relay proof. The
    // capture is therefore parsed against the new epoch first; the proof that
    // names the same epoch afterwards is not a change.
    const { conn, publish } = relayWithProofs();
    const rt = new SessionRuntime(makeConfig({ forcedRelay: true, serverConnection: conn }));
    const base: RelaySubscriptionProof = {
      sessionName: 's1', browserClientId: 'unit-client',
      relayRequestId: 'wire-1', routeId: 'aabbccdd-1234-4000-8000-aabbccddeeff',
      subscriberGeneration: 41, streamEpoch: 7,
    };
    rt.setTransportReady(true);
    await flushMicrotasks();
    publish(base, 3);
    expect(rt.relaySubscriptionProofSnapshot?.streamEpoch).toBe(7);

    rt.updateContext({ routeIntentEpoch: 1 });
    await flushMicrotasks();
    // The replacement route's capture proves epoch 8 before its proof lands.
    rt.setVerifiedTerminalBaseline({ kind: 'verified', streamEpoch: 8, appliedThrough: 0 });
    expect(rt.getSnapshot().streamState).toBe('synchronized');

    publish({ ...base, relayRequestId: 'wire-2', routeId: 'bbbbccdd-1234-4000-8000-aabbccddeeff', streamEpoch: 8 }, 4);
    expect(rt.getSnapshot().historyDegraded).toBe(false);
    expect(rt.getSnapshot().streamState).toBe('synchronized');
    rt.dispose();
  });

});
