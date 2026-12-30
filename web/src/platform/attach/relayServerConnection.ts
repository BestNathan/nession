import type { WebSocketService } from '@/platform/socket';
import type { ConnectionState, SentSocketMessage } from '@/platform/socket/types';
// Type only. The capability singleton is passed in by the caller, which lives
// above this layer — `platform` may not import a `product` module (#783).
import type { TerminalServerApi, RelaySubscriptionProof, TerminalOutputAppliedAck, TerminalReconcileNotice } from '@/product/terminal';

/**
 * Everything optional about a relay begin. An object rather than a positional
 * tail because the fields are independent and all skippable: `relayUrl` is a
 * manual override most callers do not set, and a caller that wants to state
 * `needsBootstrap` would otherwise have to pass `undefined` for the three in
 * front of it.
 */
export interface RelayBeginOptions {
  /** Manual agent URL; omit to let the Server rank the agent's addresses. */
  relayUrl?: string;
  cols?: number;
  rows?: number;
  /**
   * Whether this client's Terminal needs the session's history sent as a
   * bootstrap (#321). Omitted means "decide it yourself", which is the agent's
   * own rule for a client that says nothing.
   */
  needsBootstrap?: boolean;
  confirmRetirement?: boolean;
}

/**
 * Relay-mode lifecycle surface SessionRuntime needs from the server
 * connection. A {@link RelayServerHandle} is the narrow, dependency-free view
 * of the app's server WebSocket plus the server-side terminal capability;
 * injecting the raw service into the runtime would couple it to the transport
 * implementation. Handles are built by {@link relayServerHandle}.
 */
export interface RelayServerHandle {
  /**
   * Subscribe to server-connection state ('connecting' | 'connected' |
   * 'disconnected' | 'reconnecting'). 'connected' is the post-handshake
   * state. Returns an unsubscribe function.
   */
  onConnectionStateChange(cb: (state: ConnectionState) => void): () => void;
  /** True once the handshake completed — connectionState === 'connected'. */
  isReady(): boolean;
  /**
   * Ask the server to relay terminal traffic for a session (server →
   * agent direction). No-op when the connection is not ready; the caller
   * (terminal state machine) gates on {@link isReady}.
   */
  beginRelay(sessionId: string, opts?: RelayBeginOptions): void;
  /** Optional for legacy handles. Returns the actual sent wire id or null (no fabricated id). */
  beginRelayTracked?(sessionId: string, opts?: RelayBeginOptions): SentSocketMessage | null;
  /** Informational Agent-origin proof, never parser ACK/issued-byte authority. */
  onRelayReady?(sessionName: string, cb: (proof: RelaySubscriptionProof, physicalGeneration: number) => void): () => void;
  /** Optional on legacy handle; Agent ACK credit is strictly guarded by SessionRuntime. */
  sendRelayOutputApplied?(sessionName: string, ack: TerminalOutputAppliedAck): boolean;
  /** Optional: response-less parser progress (#2877), only after negotiation. */
  sendRelayOutputProgress?(sessionName: string, ack: TerminalOutputAppliedAck): boolean;
  /** Optional: the Agent's exception-only reconcile notice (#2877). */
  onRelayReconcileRequired?(
    sessionName: string,
    cb: (notice: TerminalReconcileNotice) => void,
  ): () => void;
  /** Ask the server to stop relaying terminal traffic for a session. */
  endRelay(sessionId: string): void;
  /** Proves retirement only for this binding's exact begin and physical socket. */
  retireRelay?(sessionId: string, begin: SentSocketMessage): Promise<boolean>;
  /** Optional: wake/reconnect the underlying Server WS when disconnected. */
  reconnectNow?(): Promise<void>;
}

/**
 * The full relay surface shared by every relay consumer: the lifecycle
 * members above plus the per-session relay I/O of the server terminal
 * capability. `relayServerHandle` builds one object of this shape per
 * service, so SessionRuntime (which only needs {@link RelayServerHandle})
 * and ConnectionManager (which needs the I/O members) can share a single
 * handle — structural subtyping narrows it at each call site.
 */
export type RelayServerTransport = RelayServerHandle &
  Pick<
    TerminalServerApi,
    | 'sendRelayInput'
    | 'sendRelayResize'
    | 'onRelayOutput'
    | 'onRelayResize'
    | 'onRelayInputAck'
    | 'resumeRelayStream'
    | 'getControlState'
  >;

/**
 * Build a relay handle for a server WebSocket service. Transport state
 * (subscription + readiness) delegates to the service; the relay lifecycle
 * and terminal I/O delegate to the terminal-server capability singleton,
 * which binds to whichever service instance is currently installed.
 *
 * A stale handle (one whose service was disposed, e.g. after the app
 * reconnected and rebuilt the singleton) is inert: every outbound member
 * no-ops and subscriptions return no-op unsubscribes instead of registering
 * against the singleton on the handle's behalf. Without the guard, the
 * terminal-server singleton would route a stale handle's begin/end/I/O to
 * whichever *newer* service owns the binding — relaying a session the stale
 * consumer no longer owns on a connection it never authenticated for.
 */
export function relayServerHandle(
  service: WebSocketService,
  terminalServerApi: TerminalServerApi,
): RelayServerTransport {
  // Socket-generation integers are scoped to their own WebSocketService.
  const stale = (): boolean =>
    service.isDisposed || terminalServerApi.isBoundTo?.(service) === false;
  return {
    onConnectionStateChange: (cb) => {
      if (stale()) { return () => {}; }
      return service.onConnectionStateChange((state) => {
        if (!stale()) { cb(state); }
      });
    },
    isReady: () => !stale() && service.connectionState === 'connected',
    beginRelay: (sessionId, opts) => {
      if (stale()) { return; }
      terminalServerApi.beginRelay(sessionId, opts);
    },
    beginRelayTracked: (sessionId, opts) => {
      if (stale()) { return null; }
      return terminalServerApi.beginRelayTracked(sessionId, opts);
    },
    onRelayReady: (sessionName, cb) => {
      if (stale()) { return () => {}; }
      return terminalServerApi.onRelayReady(sessionName, (proof, physicalGeneration) => {
        if (!stale() && service.connectionState === 'connected'
          && service.physicalGeneration === physicalGeneration) {
          cb(proof, physicalGeneration);
        }
      });
    },
    endRelay: (sessionId) => {
      if (stale()) { return; }
      terminalServerApi.endRelay(sessionId);
    },
    retireRelay: async (sessionId, begin) => {
      const legGone = (): boolean =>
        stale() || service.connectionState !== 'connected'
        || service.physicalGeneration !== begin.physicalGeneration;
      if (legGone()) { return true; }
      try {
        const reply = await terminalServerApi.retireRelay(sessionId, begin.id);
        if (legGone()) { return true; }
        return reply.session_id === sessionId && reply.relay_request_id === begin.id;
      } catch (error) {
        if (legGone()) { return true; }
        throw error;
      }
    },
    reconnectNow: () => {
      if (stale()) { return Promise.resolve(); }
      return service.reconnectNow();
    },
    sendRelayOutputApplied: (sessionName, ack) => {
      if (stale() || service.connectionState !== 'connected') { return false; }
      return terminalServerApi.sendRelayOutputApplied(sessionName, ack);
    },
    sendRelayOutputProgress: (sessionName, ack) => {
      if (stale() || service.connectionState !== 'connected') { return false; }
      return terminalServerApi.sendRelayOutputProgress(sessionName, ack);
    },
    onRelayReconcileRequired: (sessionName, cb) => {
      if (stale()) { return () => {}; }
      return terminalServerApi.onRelayReconcileRequired(sessionName, (notice) => {
        // Same physical-socket fence as every relay subscription: a notice
        // read on a replaced connection must not start recovery for the
        // binding the new one holds.
        if (!stale() && service.connectionState === 'connected') {
          cb(notice);
        }
      });
    },
    sendRelayInput: (sessionName, data, opts) => {
      if (stale()) { return; }
      terminalServerApi.sendRelayInput(sessionName, data, opts);
    },
    sendRelayResize: (sessionName, cols, rows, controlGeneration) => {
      if (stale()) { return; }
      terminalServerApi.sendRelayResize(sessionName, cols, rows, controlGeneration);
    },
    // A stale handle relays nothing, so its lease view is the inert one: an
    // observer may not resize. The live handle forwards the capability's own
    // level, which is the Agent's statement (#2157).
    getControlState: (sessionName) =>
      stale()
        ? { role: 'observer', sessionName }
        : terminalServerApi.getControlState(sessionName),
    onRelayOutput: (sessionName, cb) => {
      if (stale()) { return () => {}; }
      return terminalServerApi.onRelayOutput(sessionName, (...args) => {
        if (!stale()) { cb(...args); }
      });
    },
    onRelayResize: (sessionName, cb) => {
      if (stale()) { return () => {}; }
      return terminalServerApi.onRelayResize(sessionName, (...args) => {
        if (!stale()) { cb(...args); }
      });
    },
    onRelayInputAck: (sessionName, cb) => {
      if (stale()) { return () => {}; }
      return terminalServerApi.onRelayInputAck(sessionName, (ack) => {
        if (!stale()) { cb(ack); }
      });
    },
    resumeRelayStream: (sessionName, epoch, afterSeq) => {
      if (stale() || service.connectionState !== 'connected') {
        return Promise.reject(new Error('Relay transport is not attached'));
      }
      return terminalServerApi.resumeRelayStream(sessionName, epoch, afterSeq);
    },
  };
}
