import { decodeTerminalData, encodeBase64 } from './base64';
import {
  readReconcileNotice,
  readResumeReply,
  type TerminalStreamResumeResult,
  type TerminalOutputAppliedAck,
  type TerminalReconcileNotice,
} from './agent';
import {
  readControlAcquireReply,
  readControlChanged,
  readInputAck,
  type InputAckFields,
} from './controlPayload';
import {
  decodeBootstrapMarker,
  type TerminalBootstrap,
} from '@/platform/terminal-runtime/bootstrap';
import { WIRE as RELAY_BEGIN_WIRE } from '@/generated/protocol/core/server-session-relay-begin/v1';
import { WIRE as RELAY_END_WIRE, type ClientRelayEndPayload } from '@/generated/protocol/core/server-session-relay-end/v1';
import { WIRE as TERMINAL_INPUT_WIRE } from '@/generated/protocol/core/agent-terminal-input/v1';
import { WIRE as TERMINAL_RESIZE_WIRE } from '@/generated/protocol/core/agent-terminal-resize/v1';
import { WIRE as TERMINAL_STREAM_RESUME_WIRE } from '@/generated/protocol/core/agent-terminal-stream-resume/v1';
import { WIRE as TERMINAL_OUTPUT_APPLIED_WIRE } from '@/generated/protocol/core/agent-terminal-output-applied/v1';
import type { TransportPlugin, PluginSurface, SentSocketMessage } from '@/platform/socket/types';
import { getOrCreateClientId } from '@/platform/socket/clientId';
import { getOrCreateSubscriptionId } from '@/platform/socket/subscriptionId';
import { controlRoleFor } from './agentControlLease';
import type { TerminalControlRole, TerminalControlState } from './state/terminalControl';
// The shared options shape, owned next to the runtime that drives relay. A
// type-only import across the layer boundary, which the rule allows — and the
// alternative (each side declaring its own) is how the two would drift.
import type { RelayBeginOptions } from '@/platform/attach/relayServerConnection';
import type { TerminalStreamPosition } from '@/platform/terminal-runtime/streamApply';
import { readAgentStreamPosition } from './streamPosition';

/**
 * A relay output frame. `bootstrap` is present when the bytes are the
 * session's **history** rather than its live output (#321) — the marker the
 * agent sets on the snapshot it sends an attaching client. It travels the
 * relay unchanged because the Server forwards the agent's
 * `agent.terminal.output` payload frame-for-frame; the only reason it needs
 * naming here is that this callback takes bytes rather than a frame. The
 * marker carries the agent's metadata about the snapshot, including whether a
 * byte ceiling cut it short (#1305).
 */
type RelayOutputCallback = (data: Uint8Array, bootstrap?: TerminalBootstrap, position?: TerminalStreamPosition) => void;
type RelayResizeCallback = (
  cols: number,
  rows: number,
  position?: TerminalStreamPosition,
  controlGeneration?: number,
) => void;
type RelayInputAckCallback = (ack: InputAckFields) => void;
type RelayReconcileCallback = (notice: TerminalReconcileNotice) => void;

/**
 * The ControlLease the Agent stated for THIS browser in its attach reply
 * (#2157), forwarded by the Server. Absent for an older Agent or a Server
 * that predates the field.
 */
export interface RelayControlLease {
  role: TerminalControlRole;
  generation?: number;
  controllerClientId?: string;
  controllerSubscriptionId?: string;
}

/** Informational proof only: this does NOT authorize parser ACK or Agent credit. */
export interface RelaySubscriptionProof {
  sessionName: string;
  browserClientId: string;
  relayRequestId: string;
  routeId: string;
  subscriberGeneration: number;
  streamEpoch: number;
  control?: RelayControlLease;
  /**
   * The Agent's notification capabilities, forwarded verbatim by the Server
   * (#2877). Absent means an older Agent; the browser then keeps the v1
   * `agent.terminal.output.applied` operation.
   */
  terminalCapabilities?: string[];
}

function readRelayControl(payload: Record<string, unknown>): RelayControlLease | undefined {
  const role = payload.control_role;
  if (role !== 'controller' && role !== 'observer') {
    return undefined;
  }
  const generation = payload.control_generation;
  const controllerClientId = payload.controller_client_id;
  const controllerSubscriptionId = payload.controller_subscription_id;
  return {
    role,
    ...(typeof generation === 'number' && Number.isSafeInteger(generation)
      && generation >= 0 ? { generation } : {}),
    ...(typeof controllerClientId === 'string' && controllerClientId
      ? { controllerClientId } : {}),
    ...(typeof controllerSubscriptionId === 'string' && controllerSubscriptionId
      ? { controllerSubscriptionId } : {}),
  };
}

function readRelayReady(payload: Record<string, unknown>): RelaySubscriptionProof | null {
  const { session_name, browser_client_id, relay_request_id, route_id,
    subscriber_generation, stream_epoch } = payload;
  if (typeof session_name !== 'string' || !session_name
    || typeof browser_client_id !== 'string' || !browser_client_id
    || typeof relay_request_id !== 'string' || !relay_request_id
    || typeof route_id !== 'string'
    || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(route_id)
    || typeof subscriber_generation !== 'number'
    || !Number.isSafeInteger(subscriber_generation) || subscriber_generation <= 0
    || typeof stream_epoch !== 'number'
    || !Number.isSafeInteger(stream_epoch) || stream_epoch <= 0) {
    return null;
  }
  const control = readRelayControl(payload);
  const rawCapabilities = payload.terminal_capabilities;
  const terminalCapabilities = Array.isArray(rawCapabilities)
    ? rawCapabilities.filter((entry): entry is string =>
      typeof entry === 'string' && entry.length > 0)
    : undefined;
  return {
    sessionName: session_name, browserClientId: browser_client_id,
    relayRequestId: relay_request_id, routeId: route_id,
    subscriberGeneration: subscriber_generation, streamEpoch: stream_epoch,
    ...(control ? { control } : {}),
    ...(terminalCapabilities ? { terminalCapabilities } : {}),
  };
}

/**
 * The position a relay input frame carries (#1307).
 *
 * The same three fields the direct path sends, because they are one statement
 * about the bytes rather than a property of the transport: the Server's merge
 * carries them across a burst (it states the first frame's `seq_start` through
 * the last frame's `seq_end`, and refuses to merge a burst that has no single
 * range), so what the Agent reads is what this client sent.
 */
export interface RelayInputOptions {
  inputEpoch: number;
  seqStart: number;
  seqEnd: number;
}

/** One registration, tagged with the install generation that created it. */
interface GenerationEntry<T> {
  cb: T;
  generation: number;
}

/**
 * Session key used by relay frames — session_name (short name), not session_id.
 */
function getSessionId(payload: Record<string, unknown>): string {
  return (payload.session_name ?? payload.session_id) as string;
}

/**
 * Server (relay) terminal capability — the application's single server
 * connection. Relay traffic (begin/end, terminal I/O proxied by the server)
 * travels this connection, so the plugin owns both the outbound relay
 * lifecycle and the inbound per-session terminal.output / terminal.resize
 * fan-out. The wire strings are the generated bindings, except
 * `agent.terminal.output` — a notification the agent declares next to its
 * dispatcher, with no Protocol Unit of its own.
 *
 * Decode semantics: this relay path decodes terminal.output data *tolerantly*
 * (see ./base64) because relay frames arrive via the server's per-connection
 * EventPlugin twin; the P2P path in agent.ts decodes the same wire shape
 * *strictly* (ConnectionManager twin). The relay side identifies base64
 * frames per frame via the isRelay discriminator below.
 */
export interface TerminalServerApi {
  beginRelay(sessionId: string, opts?: RelayBeginOptions): void;
  /** Track the exact emitted envelope. Legacy surfaces still send, but return no proof. */
  beginRelayTracked(sessionId: string, opts?: RelayBeginOptions): SentSocketMessage | null;
  /** Parsed Server-owned proof, stamped with the receiving physical socket generation. */
  onRelayReady(sessionName: string, cb: (proof: RelaySubscriptionProof, physicalGeneration: number) => void): () => void;
  /** Real owning plugin surface; socket generation numbers can collide. */
  isBoundTo?(connection: PluginSurface): boolean;
  endRelay(sessionId: string): void;
  retireRelay(sessionId: string, beginId: string): Promise<ClientRelayEndPayload>;
  /**
   * Relay terminal input — base64-wrapped, mirroring the server wire.
   *
   * `opts` states the chunk's position (#1307). Omitted means unsequenced,
   * which is what a client with no input epoch sends and what a sender from
   * before the contract always sent.
   */
  sendRelayInput(sessionName: string, data: string, opts?: RelayInputOptions): void;
  sendRelayResize(
    sessionName: string,
    cols: number,
    rows: number,
    controlGeneration?: number,
  ): void;
  /**
   * Relay the existing versioned Agent output.applied contract. Only a caller
   * holding a verified parser cursor and current Agent-authored subscription
   * proof may invoke this; sending is NOT confirmation that credit was granted.
   */
  sendRelayOutputApplied(sessionName: string, ack: TerminalOutputAppliedAck): boolean;
  /**
   * Relay the response-less parser progress notification (#2877). Only sent
   * when the Agent stated `terminal-progress-notifications-v1` in its attach
   * reply; the Server forwards the wire unchanged to the exact relay.
   */
  sendRelayOutputProgress(sessionName: string, ack: TerminalOutputAppliedAck): boolean;
  /**
   * Subscribe to the Agent's exception-only reconcile notice (#2877), routed
   * by session_name. The Server forwards it unchanged; the browser validates
   * the exact subscription identity before acting.
   */
  onRelayReconcileRequired(sessionName: string, cb: RelayReconcileCallback): () => void;
  /** Subscribe to relay output frames for one session (routed by session_name). */
  onRelayOutput(sessionName: string, cb: RelayOutputCallback): () => void;
  /** Subscribe to relay resize frames for one session (routed by session_name). */
  onRelayResize(sessionName: string, cb: RelayResizeCallback): () => void;
  /**
   * Subscribe to the agent's input cursor as the relay carries it back
   * (routed by session_name).
   *
   * The Server forwards every agent frame to the browser unchanged, so this
   * notification arrives on the same lane the output does — there is nothing
   * for the relay to do with it and deliberately nothing it does. What needed
   * adding was the subscription: without one the frame reached the browser and
   * was dropped, and a client whose queue never drains is a client that
   * re-sends everything it ever typed.
   */
  onRelayInputAck(sessionName: string, cb: RelayInputAckCallback): () => void;
  /** Authenticated Relay uses the same Agent-owned complete-only replay as P2P. */
  resumeRelayStream(sessionName: string, epoch: number, afterSeq: number): Promise<TerminalStreamResumeResult>;
  /**
   * The ControlLease as the Agent publishes it (#2157).
   *
   * Under Relay the attach reply belongs to the Server, so the Agent's
   * `agent.terminal.control.changed` notification is the only channel that
   * reaches the browser. It is a level: the role is derived from
   * `controller_client_id` and the browser's own client id.
   */
  getControlState(sessionName: string): TerminalControlState;
  onControlChanged(cb: (sessionName: string, state: TerminalControlState) => void): () => void;
  /**
   * Acquire the lease through the relay. The request and its reply travel as
   * `agent.` wires the relay forwards; the Agent then broadcasts the change.
   */
  acquireControl(sessionName: string): Promise<
    | { ok: true; generation: number; role: TerminalControlRole }
    | { ok: false; error: string }
  >;
}

export class TerminalServerPlugin implements TransportPlugin, TerminalServerApi {
  readonly name = 'terminal-server';

  private connection: PluginSurface | null = null;
  private generation = 0;
  private outputCallbacks = new Map<string, Array<GenerationEntry<RelayOutputCallback>>>();
  private resizeCallbacks = new Map<string, Array<GenerationEntry<RelayResizeCallback>>>();
  private inputAckCallbacks = new Map<string, Array<GenerationEntry<RelayInputAckCallback>>>();
  private reconcileCallbacks = new Map<string, Array<GenerationEntry<RelayReconcileCallback>>>();
  private readyCallbacks = new Map<string, Array<GenerationEntry<(proof: RelaySubscriptionProof, physicalGeneration: number) => void>>>();
  private controlBySession = new Map<string, TerminalControlState>();
  private controlCallbacks = new Set<(sessionName: string, state: TerminalControlState) => void>();

  /**
   * Bind the plugin to the server connection. A later install replaces an
   * earlier binding (same instance, new surface — StrictMode remount).
   *
   * Registration lifecycle contract: every onRelayOutput/onRelayResize
   * subscription is tagged with the generation of the install that registered
   * it. The returned teardown releases generation G:
   * - unsubscribes G's surface subscriptions;
   * - if G is still the current release, nulls `this.connection` and clears
   *   ALL registrations (nothing newer exists);
   * - otherwise a newer binding owns the connection — only registrations
   *   tagged G are dropped, so the newer binding's consumers keep firing.
   */
  install(connection: PluginSurface): () => void {
    const generation = ++this.generation;
    this.connection = connection;

    const unsubs = [
      connection.subscribe('agent.terminal.output', (payload) => {
        this.handleRelayOutput(payload as Record<string, unknown>);
      }),
      connection.subscribe(TERMINAL_RESIZE_WIRE, (payload) => {
        this.handleRelayResize(payload as Record<string, unknown>);
      }),
      // Server and Agent now share the canonical agent.terminal.resize
      // notification and short session_name (server_agent_terminal_resize_v1).
      // Do not subscribe to legacy terminal.resize: it has no protocol owner.
      // Spelled as a literal rather than through a constant, like the direct
      // path in ./agent and for the same measured reason: `just check-protocol`
      // resolves a subscription by reading a dotted literal at the call site,
      // so a name reached through a `const` is a name it cannot see (#913).
      connection.subscribe('agent.terminal.input.ack', (payload) => {
        this.handleRelayInputAck(payload as Record<string, unknown>);
      }),
      // The Agent's exception-only reconcile notice (#2877), forwarded by the
      // Server unchanged. Spelled as a literal for the same reason as the
      // input-ack wire above.
      connection.subscribe('agent.terminal.reconcile-required', (payload) => {
        this.handleRelayReconcileRequired(payload as Record<string, unknown>);
      }),
      connection.subscribe('server.session.relay.ready', (payload) => {
        if (payload !== null && typeof payload === 'object' && !Array.isArray(payload)) {
          this.handleRelayReady(payload as Record<string, unknown>, connection.physicalGeneration ?? -1);
        }
      }),
      // Spelled as a literal for the same reason as the input-ack wire above
      // (#913); the Agent publishes the lease on every attach (#2157).
      connection.subscribe('agent.terminal.control.changed', (payload) => {
        const changed = readControlChanged(payload);
        if (!changed) { return; }
        const state: TerminalControlState = {
          sessionName: changed.sessionName,
          role: controlRoleFor(
            {
              clientId: changed.controllerClientId,
              subscriptionId: changed.controllerSubscriptionId,
            },
            {
              clientId: getOrCreateClientId(),
              subscriptionId: getOrCreateSubscriptionId(),
            },
          ),
          generation: changed.generation,
          controllerClientId: changed.controllerClientId,
          controllerSubscriptionId: changed.controllerSubscriptionId,
        };
        this.controlBySession.set(changed.sessionName, state);
        for (const cb of this.controlCallbacks) {
          cb(changed.sessionName, state);
        }
      }),
    ];

    return () => {
      for (const unsub of unsubs) {
        unsub();
      }
      if (this.generation === generation && this.connection === connection) {
        this.connection = null;
        // Current release — no newer binding exists, so every remaining
        // registration belongs to this release. Drop them all.
        this.outputCallbacks.clear();
        this.resizeCallbacks.clear();
        this.inputAckCallbacks.clear();
        this.reconcileCallbacks.clear();
        this.readyCallbacks.clear();
        this.controlBySession.clear();
        this.controlCallbacks.clear();
      } else {
        // Stale release — a newer binding is active. Drop only the
        // registrations this release created; never touch newer ones.
        this.dropGeneration(generation);
      }
    };
  }

  beginRelay(sessionId: string, opts?: RelayBeginOptions): void {
    this.requireConnection().send(RELAY_BEGIN_WIRE, this.relayBeginPayload(sessionId, opts));
  }

  beginRelayTracked(sessionId: string, opts?: RelayBeginOptions): SentSocketMessage | null {
    const connection = this.requireConnection();
    const payload = this.relayBeginPayload(sessionId, opts);
    if (!connection.sendTracked) {
      connection.send(RELAY_BEGIN_WIRE, payload); // legacy, permanently non-credit
      return null;
    }
    return connection.sendTracked(RELAY_BEGIN_WIRE, payload);
  }

  onRelayReady(sessionName: string, cb: (proof: RelaySubscriptionProof, physicalGeneration: number) => void): () => void {
    return this.addMapCallback(this.readyCallbacks, sessionName, cb);
  }

  /** Old live services must never borrow a newer terminal-server binding. */
  isBoundTo(connection: PluginSurface): boolean {
    return this.connection === connection;
  }

  private relayBeginPayload(sessionId: string, opts?: RelayBeginOptions): Record<string, unknown> {
    const payload: Record<string, unknown> = {
      session_id: sessionId,
      // The page's subscription, forwarded by the Server into the Agent
      // attach. Two same-origin tabs are two relays with one browser id; this
      // is what keeps them separate subscriptions (and lets each recognise
      // itself in `agent.terminal.control.changed`).
      subscription_id: getOrCreateSubscriptionId(),
    };
    if (opts?.relayUrl) {
      payload.relay_url = opts.relayUrl;
    }
    if (opts?.cols !== undefined) {
      payload.cols = opts.cols;
    }
    if (opts?.rows !== undefined) {
      payload.rows = opts.rows;
    }
    // Columns left unsent are not "80×24" — they are a Terminal that has not
    // been laid out yet, and the payload's own default would otherwise be
    // acted on: the attach resizes the **shared** window to the placeholder
    // and back, and an application drawing inline repaints its screen into
    // the scrollback on each of those, leaving a duplicate the user finds by
    // scrolling (#1265). This is what says the columns were not measured.
    if (opts?.cols === undefined || opts?.rows === undefined) {
      payload.size_known = false;
    }
    // Sent only when the caller has an opinion — omitted asks the agent to
    // decide, which is what a caller that says nothing has always got (#321).
    if (opts?.needsBootstrap !== undefined) {
      payload.needs_bootstrap = opts.needsBootstrap;
    }
    if (opts?.confirmRetirement) {
      payload.confirm_retirement = true;
    }
    return payload;
  }

  endRelay(sessionId: string): void {
    this.requireConnection().send(RELAY_END_WIRE, { session_id: sessionId });
  }

  retireRelay(sessionId: string, beginId: string): Promise<ClientRelayEndPayload> {
    return this.requireConnection().request<ClientRelayEndPayload>(RELAY_END_WIRE, {
      session_id: sessionId,
      relay_request_id: beginId,
    }, { timeoutMs: 2500 });
  }

  sendRelayInput(sessionName: string, data: string, opts?: RelayInputOptions): void {
    const encoded = encodeBase64(data);
    this.requireConnection().send(TERMINAL_INPUT_WIRE, {
      session_name: sessionName,
      data: encoded,
      // Absent rather than null, like every other optional field on this wire:
      // the Agent reads the three as one statement (`InputSequence::of`), and a
      // `null` is something an older build has never seen.
      ...(opts
        ? {
            input_epoch: opts.inputEpoch,
            seq_start: opts.seqStart,
            seq_end: opts.seqEnd,
          }
        : {}),
    });
  }

  sendRelayResize(
    sessionName: string,
    cols: number,
    rows: number,
    controlGeneration?: number,
  ): void {
    // The generation travels with the request exactly as it does on the direct
    // path (#2286): the Agent refuses a resize from a lease it has moved past,
    // and a delayed frame from a previous controller must name the lease it
    // believed it held rather than arrive as an anonymous observer request.
    this.requireConnection().send(TERMINAL_RESIZE_WIRE, {
      session_name: sessionName,
      cols,
      rows,
      ...(controlGeneration !== undefined ? { control_generation: controlGeneration } : {}),
    });
  }

  sendRelayOutputApplied(sessionName: string, ack: TerminalOutputAppliedAck): boolean {
    const payload = this.outputProgressPayload(sessionName, ack);
    if (!payload) {
      return false;
    }
    try {
      this.requireConnection().send(TERMINAL_OUTPUT_APPLIED_WIRE, payload);
      return true;
    } catch {
      return false;
    }
  }

  sendRelayOutputProgress(sessionName: string, ack: TerminalOutputAppliedAck): boolean {
    // A notification the Server forwards unchanged (#2877). No reply exists;
    // the only Agent reaction is an exception-only reconcile notice. Spelled
    // as a literal at the send site so `just check-protocol` sees a sender.
    const payload = this.outputProgressPayload(sessionName, ack);
    if (!payload) {
      return false;
    }
    try {
      this.requireConnection().send('client.terminal.output.progress', payload);
      return true;
    } catch {
      return false;
    }
  }

  private outputProgressPayload(
    sessionName: string,
    ack: TerminalOutputAppliedAck,
  ): Record<string, unknown> | null {
    const fields = [
      ack.subscriberGeneration, ack.streamEpoch,
      ack.rendererGeneration, ack.appliedThrough,
    ];
    if (!fields.every(Number.isSafeInteger)
      || ack.subscriberGeneration <= 0 || ack.streamEpoch <= 0
      || ack.rendererGeneration <= 0 || ack.appliedThrough < 0) {
      return null;
    }
    return {
      session_name: sessionName,
      subscriber_generation: ack.subscriberGeneration,
      stream_epoch: ack.streamEpoch,
      renderer_generation: ack.rendererGeneration,
      applied_through: ack.appliedThrough,
    };
  }

  onRelayOutput(sessionName: string, cb: RelayOutputCallback): () => void {
    return this.addMapCallback(this.outputCallbacks, sessionName, cb);
  }

  onRelayResize(sessionName: string, cb: RelayResizeCallback): () => void {
    return this.addMapCallback(this.resizeCallbacks, sessionName, cb);
  }

  onRelayInputAck(sessionName: string, cb: RelayInputAckCallback): () => void {
    return this.addMapCallback(this.inputAckCallbacks, sessionName, cb);
  }

  onRelayReconcileRequired(sessionName: string, cb: RelayReconcileCallback): () => void {
    return this.addMapCallback(this.reconcileCallbacks, sessionName, cb);
  }

  async resumeRelayStream(sessionName: string, epoch: number, afterSeq: number): Promise<TerminalStreamResumeResult> {
    if (!Number.isSafeInteger(epoch) || epoch <= 0
      || !Number.isSafeInteger(afterSeq) || afterSeq < 0) {
      throw new RangeError('invalid Relay stream cursor');
    }
    const reply = await this.requireConnection().request(TERMINAL_STREAM_RESUME_WIRE, {
      session_name: sessionName,
      stream_epoch: epoch,
      after_seq: afterSeq,
    });
    // The Server tunnel forwards this request to Agent unchanged. Only Agent
    // can judge a complete replay; no Server/Relay-specific cursor exists.
    return readResumeReply(reply, epoch);
  }

  getControlState(sessionName: string): TerminalControlState {
    return this.controlBySession.get(sessionName) ?? { role: 'controller', sessionName };
  }

  onControlChanged(cb: (sessionName: string, state: TerminalControlState) => void): () => void {
    this.controlCallbacks.add(cb);
    return () => {
      this.controlCallbacks.delete(cb);
    };
  }

  async acquireControl(sessionName: string): Promise<
    | { ok: true; generation: number; role: TerminalControlRole }
    | { ok: false; error: string }
  > {
    let reply: unknown;
    try {
      reply = await this.requireConnection().request('agent.terminal.control.acquire', {
        session_name: sessionName,
      });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      return { ok: false, error: message.startsWith('Request timeout: ') ? 'timeout' : message };
    }
    const fields = readControlAcquireReply(reply);
    if (fields.generation === undefined) {
      return { ok: false, error: 'missing control generation in acquire response' };
    }
    // The Agent broadcasts the change to every peer; this local write only
    // spares the caller a round trip before the UI reflects its own action.
    const role: TerminalControlRole = fields.role ?? 'controller';
    this.controlBySession.set(sessionName, {
      role,
      generation: fields.generation,
      controllerClientId: fields.controllerClientId ?? getOrCreateClientId(),
      controllerSubscriptionId:
        fields.controllerSubscriptionId ?? getOrCreateSubscriptionId(),
      sessionName,
    });
    return { ok: true, generation: fields.generation, role };
  }

  private handleRelayReady(payload: Record<string, unknown>, physicalGeneration: number): void {
    const proof = readRelayReady(payload);
    if (!proof || !Number.isSafeInteger(physicalGeneration) || physicalGeneration < 0) {
      return;
    }
    // The lease the Agent stated for this browser at attach (#2157). This is
    // the deterministic seed: the attach reply itself is consumed by the
    // Server, and an Agent notification fired during that reply would be
    // dropped there while it awaits the reply by id.
    if (proof.control) {
      const state: TerminalControlState = {
        sessionName: proof.sessionName,
        role: proof.control.role,
        generation: proof.control.generation,
        controllerClientId: proof.control.controllerClientId,
        controllerSubscriptionId: proof.control.controllerSubscriptionId,
      };
      this.controlBySession.set(proof.sessionName, state);
      for (const cb of this.controlCallbacks) {
        cb(proof.sessionName, state);
      }
    }
    for (const entry of this.readyCallbacks.get(proof.sessionName) ?? []) {
      entry.cb(proof, physicalGeneration);
    }
  }

  private handleRelayInputAck(payload: Record<string, unknown>): void {
    // The same reader the direct path uses, so the two transports cannot
    // disagree about what counts as an acknowledgement — a half-stated one is
    // dropped here exactly as it is there.
    const ack = readInputAck(payload);
    if (ack === null) {
      return;
    }
    const callbacks = this.inputAckCallbacks.get(ack.sessionName);
    if (callbacks) {
      for (const entry of callbacks) {
        entry.cb(ack);
      }
    }
  }

  private handleRelayReconcileRequired(payload: Record<string, unknown>): void {
    // The same strict reader as the direct path: a stale/foreign/malformed
    // notice is dropped here, and SessionRuntime still re-checks the exact
    // subscription generation before starting recovery.
    const notice = readReconcileNotice(payload);
    if (notice === null) {
      return;
    }
    const callbacks = this.reconcileCallbacks.get(notice.sessionName);
    if (callbacks) {
      for (const entry of callbacks) {
        entry.cb(notice);
      }
    }
  }

  private handleRelayOutput(payload: Record<string, unknown>): void {
    const sessionId = getSessionId(payload);
    const rawData = (payload.data ?? '') as string;

    // Relay frames wrap bytes in base64; anything else is a plain byte string.
    const isRelay = typeof payload.session_name === 'string' && typeof payload.session_id !== 'string';
    let data: Uint8Array;
    if (isRelay) {
      data = decodeTerminalData(rawData);
    } else {
      data = new TextEncoder().encode(rawData);
    }

    // Presence is the fact, the contents qualify it — the same reading the P2P
    // path in ./agent gives it, through the same decoder, so the two transports
    // cannot drift on what a bootstrap means (#1305).
    const bootstrap = decodeBootstrapMarker(payload.bootstrap);

    const callbacks = this.outputCallbacks.get(sessionId);
    if (callbacks) {
      for (const entry of callbacks) {
        const position = Object.prototype.hasOwnProperty.call(payload, 'bootstrap')
          ? undefined
          : readAgentStreamPosition(payload);
        if (position) {
          entry.cb(data, bootstrap, position);
        } else {
          // Legacy subscribers see the exact original callback arity.
          entry.cb(data, bootstrap);
        }
      }
    }
  }

  private handleRelayResize(payload: Record<string, unknown>): void {
    const sessionId = getSessionId(payload);
    const cols = (payload.cols as number) ?? 0;
    const rows = (payload.rows as number) ?? 0;

    const callbacks = this.resizeCallbacks.get(sessionId);
    if (callbacks) {
      const generation = payload.control_generation;
      const controlGeneration =
        typeof generation === 'number'
        && Number.isSafeInteger(generation)
        && generation >= 0
          ? generation
          : undefined;
      for (const entry of callbacks) {
        const position = readAgentStreamPosition(payload);
        if (position) {
          if (controlGeneration !== undefined) {
            entry.cb(cols, rows, position, controlGeneration);
          } else {
            entry.cb(cols, rows, position);
          }
        } else {
          // Preserve the historical two-argument Relay level-resize contract.
          entry.cb(cols, rows);
        }
      }
    }
  }

  private addMapCallback<T>(
    map: Map<string, Array<GenerationEntry<T>>>,
    key: string,
    cb: T,
  ): () => void {
    const entry: GenerationEntry<T> = { cb, generation: this.generation };
    const list = map.get(key);
    if (list) {
      list.push(entry);
    } else {
      map.set(key, [entry]);
    }

    return () => {
      const current = map.get(key);
      if (!current) {
        return;
      }
      const index = current.indexOf(entry);
      if (index > -1) {
        current.splice(index, 1);
      }
      if (current.length === 0) {
        map.delete(key);
      }
    };
  }

  /** Drop every registration tagged with `generation` across both maps. */
  private dropGeneration(generation: number): void {
    this.dropGenerationFrom(this.outputCallbacks, generation);
    this.dropGenerationFrom(this.resizeCallbacks, generation);
    this.dropGenerationFrom(this.inputAckCallbacks, generation);
    this.dropGenerationFrom(this.readyCallbacks, generation);
  }

  private dropGenerationFrom<T>(
    map: Map<string, Array<GenerationEntry<T>>>,
    generation: number,
  ): void {
    for (const [key, list] of map) {
      const kept = list.filter((entry) => entry.generation !== generation);
      if (kept.length === 0) {
        map.delete(key);
      } else if (kept.length !== list.length) {
        map.set(key, kept);
      }
    }
  }

  private requireConnection(): PluginSurface {
    if (!this.connection) {
      throw new Error('terminal-server feature is not connected');
    }
    return this.connection;
  }
}

/** App-level singleton — one terminal-server binding per server connection lifetime. */
export const terminalServerApi = new TerminalServerPlugin();
