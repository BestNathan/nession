import type { AttachInfo } from '@/types';
import type { RelayServerTransport } from '@/platform/attach/relayServerConnection';
import { WebSocketService } from '@/platform/socket';
import type { ConnectionState, HandshakeSurface, SentSocketMessage } from '@/platform/socket/types';
import { getOrCreateClientId } from '@/platform/socket/clientId';
import { WIRE as AGENT_DETACH_WIRE, type ClientDetachResponse } from '@/generated/protocol/core/agent-detach/v1';
import { WIRE as CLIENT_AUTH_WIRE, type AuthResponsePayload } from '@/generated/protocol/core/client-auth/v1';
import { probeScheduler } from '@/platform/probe/ProbeScheduler';
import { AddressAttachPolicy, rankObservedAddresses } from '@/platform/attach/AddressAttachPolicy';
import { AttachStateMachine, type AttachPhase, type AttachTransitionResult } from '@/platform/attach/AttachStateMachine';
import { SessionAttachController } from '@/platform/attach/SessionAttachController';
import { ConnectionRace, ROUTE_DISCOVERY_MS, ROUTE_FOREGROUND_MS, type ConnectionRaceResult } from '@/platform/attach/ConnectionRace';
// Types only, like the capability factories below: the runtime decides WHEN a
// transport is built and with WHICH identity, but the concrete transport is the
// caller's — `createTransport` is injected for the same reason
// `createTerminalAgentApi` is (#783), and a value import of ConnectionManager
// here would put terminal-runtime's construction details into the layer that
// owns none of them.
import type { ConnectionOptions } from '@/platform/terminal-runtime/types';
import type { TerminalTransport } from '@/platform/terminal-runtime/transport/TerminalTransport';
import type { InputDrop } from '@/platform/terminal-runtime/inputQueue';
import {
  AppliedTerminalCursor,
  type AppliedCursorBinding,
  type AppliedCursorSnapshot,
  type VerifiedTerminalBaseline,
} from '@/platform/terminal-runtime/AppliedTerminalCursor';
import type { TerminalStreamPosition } from '@/platform/terminal-runtime/streamApply';
// Types only. The capability *factories* are injected through
// SessionRuntimeConfig instead of imported, because `platform` sits below
// `product` and `capabilities` and may not import either — while the runtime is
// genuinely below the terminal concept, which consumes it (#783). This was
// written when the module lived at `runtime/` and the layer was called `core`;
// the constraint is the same one, and it is why the type-only imports below are
// legal while a value import of the same modules would not be.
import type { FilesPlugin } from '@/capabilities/files';
import type {
  TerminalAgentApi,
  RelaySubscriptionProof,
  TerminalReconcileNotice,
} from '@/product/terminal';
import { TERMINAL_PROGRESS_NOTIFICATIONS_V1 } from '@/platform/terminal-runtime/terminalCapabilities';

export interface RouteCommitFence {
  pending: boolean;
  onSettled?: Set<() => void>;
}

export interface SessionRouteDiagnostic {
  phase: 'discovery' | 'dial' | 'auth' | 'commit' | 'relay-ready' | 'attached'
    | 'timeout' | 'refused' | 'cancelled' | 'first-output' | 'usable';
  durationMs: number;
  recovering: boolean;
}

export interface SessionRuntimeConfig {
  sessionId: string;
  sessionName: string;
  attachInfo: AttachInfo | null;
  orderedUrls: string[] | null;
  /** Agent identified by the selected Session, for browser-vantage observations. */
  probeAgentId?: string | null;
  routeSelectedAt?: number | null;
  onRouteDiagnostic?: (event: SessionRouteDiagnostic) => void;
  /** Registry-owned across remounts so abandoning a runtime cannot admit another commit. */
  routeCommitFence?: RouteCommitFence;
  manualOverride: string | null;
  /**
   * The STATIC relay intent (the attach choice was not P2P). The dynamic
   * fallback — every P2P candidate failed, so the session continues through
   * the server — is runtime-owned state on top of this, never a config round
   * trip: carrying the effective value here let a stale React-side `false`
   * clobber the runtime's own fallback on every updateContext (#1309 SC-02).
   * The effective mode is `forcedRelay || internalFallback`, published on the
   * snapshot.
   */
  forcedRelay: boolean;
  /** Ordered candidate URLs, best-first (#1430: resolved synchronously). */
  addressUrls: string[];
  /** User-initiated route identity (manual switch); resets candidate selection when changed. */
  routeIntentEpoch: number;
  /**
   * Relay-mode server connection — runtime re-begins relay after server
   * reconnect. The full transport shape rather than the narrow handle because
   * the runtime hands it to the relay transport it builds; the runtime itself
   * still uses only the lifecycle members.
   */
  serverConnection?: RelayServerTransport | null;
  /**
   * Capability factories the runtime needs for a P2P attach.
   *
   * Injected rather than imported: `platform` may not import a `product`
   * module, but the terminal concept needs the runtime, so the dependency has
   * to point one way. The caller — `product/terminal`, which owns both — hands
   * them over. See #783.
   */
  createFilesApi: () => FilesPlugin;
  createTerminalAgentApi: (ws: WebSocketService) => TerminalAgentApi;
  /**
   * Build the session's I/O transport from runtime-owned facts (#1309).
   *
   * The runtime calls this inside {@link SessionRuntime.buildTransport} with
   * the mode, identity and callbacks it owns; the caller (product/terminal)
   * turns that into the concrete ConnectionManager. Injecting it keeps the
   * runtime free of terminal-runtime construction details while making the
   * runtime the single authority that decides when a transport exists and
   * which agent API it binds — the property the transportEpoch effect used to
   * approximate from React.
   */
  createTransport: (opts: ConnectionOptions) => TerminalTransport;
  /**
   * Fetch this Agent's current durable token through the authenticated Server
   * attach operation (#3440).
   *
   * Used only to recover from an Agent rejection or after a Server outage — an
   * ordinary reconnect reuses the cached token. Injected by `product/terminal`
   * because `platform` may not import the Sessions plugin.
   */
  requestFreshAttach?: (sessionId: string, timeoutMs?: number) => Promise<AttachInfo>;
  /**
   * Told when input the user typed is lost rather than delivered (#1307
   * SC-09). The runtime routes the fact from the transport it built to the
   * product surface that states it; the runtime itself keeps no copy.
   */
  onInputDrop?: (drop: InputDrop) => void;
  /**
   * Whether the Terminal already holds this session's history (#321).
   *
   * A **reader**, not a flag, and deliberately: the xterm outlives this runtime
   * (a rewire rebuilds the runtime under a surviving Terminal), so a value
   * latched here could say "empty" about a buffer that is full — and the cost
   * of being wrong in that direction is the user seeing their history twice.
   * Asking the Terminal keeps one authority for a fact about the Terminal.
   *
   * Absent means "no" — ask for a bootstrap. That is the safe direction for a
   * consumer with no Terminal to ask (the CLI's own `attach_frame` makes the
   * same choice for the same reason), and it is visible in a test rather than
   * silently suppressing history.
   */
  hasSessionOutput?: () => boolean;
  /**
   * Whether the **renderer mounted now** parsed a capture of this session
   * (#2194).
   *
   * `hasSessionOutput` answers "does the Terminal hold any output"; that is
   * true for a replacement renderer as soon as live frames reach it, which is
   * before any attach and therefore before any capture. A renderer that only
   * ever saw live output holds no history: attaching without asking for one
   * starts a new timeline silently. This reader is the narrower question and
   * the one attach must ask.
   *
   * A reader rather than a flag for the same reason as `hasSessionOutput`: the
   * renderer can be replaced under a surviving runtime, so only the Terminal
   * can answer. Absent means "assume it does" — the pre-#2194 behaviour for
   * consumers that have no Terminal to ask (and for tests that predate the
   * distinction).
   */
  hasSessionHistory?: () => boolean;
}

export interface RuntimeMirrorSnapshot {
  phase: AttachPhase;
  transportGeneration: number;
  connectionState: ConnectionState;
  /** Agent terminal capability — null outside the P2P transport. */
  agentTerminalApi: TerminalAgentApi | null;
}

export interface SessionRuntimeSnapshot extends RuntimeMirrorSnapshot {
  sessionId: string;
  activeUrl: string | null;
  /**
   * The EFFECTIVE relay mode: static intent OR the runtime's own fallback
   * (#1309 SC-02). This is the only place the fallback is published — React
   * consumers derive the effective mode from it instead of mirroring it into
   * an atom of their own.
   */
  forcedRelay: boolean;
  transportReady: boolean;
  lastResize: { cols: number; rows: number } | null;
  reconnectCount: number;
  /**
   * The runtime noticed output it cannot prove it received (#2155): a lost
   * transport whose replay cannot reach back, a truncated stream, or a hole a
   * replay gave up on. This is the **observed gap** fact — not "needs a
   * bootstrap" (a fresh attach asks for history without a hole) and not
   * "recovery proven" (cleared only by a complete repair). The surface shows
   * a quiet notice while it is true.
   */
  historyDegraded: boolean;
  /**
   * The explicit tri-state the UI and tests read (#1926 SC-08).
   *
   * `attached` is not `synchronized`: a route that is attached but has no
   * proven parser baseline for its **current** subscription is displaying live
   * output whose history it cannot vouch for. This is the runtime's one answer
   * to "may I call this synchronized", so no consumer has to recompute it from
   * phase plus gap flags:
   *
   * - `unavailable` — no attached stream at all (attaching, reconnecting,
   *   failed, transport-exhausted);
   * - `degraded-live` — attached, but either an observed gap is open or the
   *   current subscription has no verified baseline (screen-only capture,
   *   unproven route cutover, or a route change that revoked the old proof);
   * - `synchronized` — attached **and** the current subscription has a
   *   verified parser baseline with no observed gap.
   */
  streamState: TerminalStreamState;
}

export type TerminalStreamState = 'synchronized' | 'degraded-live' | 'unavailable';

export type SessionRuntimeEvent =
  | { type: 'next-candidate'; activeUrl: string | null }
  | { type: 'force-relay' }
  | { type: 'transport-exhausted'; manualRoute: boolean }
  | { type: 'route-intent-changed'; phase: AttachPhase }
  /** The Agent stated the live Session's authoritative fixed columns (#2487). */
  | { type: 'session-terminal-cols'; cols: number }
  /** A fresh authenticated attach adopted new candidate membership for the same
   *  Session (#4618 SC-06). The composition owner mirrors it to `attachInfoAtom`
   *  so the plan reconciles; the runtime keeps it authoritative over stale syncs. */
  | { type: 'attach-inventory-adopted'; attachInfo: AttachInfo }

/**
 * Value equality for the published snapshot.
 *
 * The store has to be idempotent: subscribers re-render on every notification,
 * and a caller that rebuilds its context on every render would otherwise feed
 * its own re-render back through `updateContext` → `emitSnapshot` — an
 * unbounded loop that any extra render source above the terminal falls into.
 * Republishing a value-equal snapshot is the only thing that makes that
 * feedback possible, so the identity changes only when the content does.
 *
 * Mirrors the fields `buildSnapshot` publishes — the two lists move together.
 * `lastResize` compares by value: callers may hand over an equal but freshly
 * built size.
 */
function isSameSnapshot(a: SessionRuntimeSnapshot, b: SessionRuntimeSnapshot): boolean {
  return a.sessionId === b.sessionId
    && a.phase === b.phase
    && a.transportGeneration === b.transportGeneration
    && a.connectionState === b.connectionState
    && a.agentTerminalApi === b.agentTerminalApi
    && a.activeUrl === b.activeUrl
    && a.forcedRelay === b.forcedRelay
    && a.transportReady === b.transportReady
    && a.lastResize?.cols === b.lastResize?.cols
    && a.lastResize?.rows === b.lastResize?.rows
    && a.reconnectCount === b.reconnectCount
    && a.historyDegraded === b.historyDegraded
    && a.streamState === b.streamState;
}

/**
 * How often the live P2P transport is asked to prove it is still there.
 *
 * Short enough that a user typing into a dead socket finds out in seconds
 * rather than never, long enough not to be the "high-frequency heartbeat"
 * #1213 rules out. Worst-case detection is this plus {@link P2P_PROBE_TIMEOUT_MS}.
 */
const P2P_PROBE_INTERVAL_MS = 15_000;

/** Cumulative parser ACKs are bounded by time and output-credit pressure.
 * The Agent owns actual issued-byte accounting; the browser's byte count is
 * only an early-flush hint, never a credit receipt. */
const OUTPUT_ACK_MAX_DELAY_MS = 32;
const OUTPUT_ACK_MAX_EVENTS = 64;
const OUTPUT_ACK_MAX_PARSED_BYTES = 256 * 1024;

/**
 * How long a probe may go unanswered before the peer is declared gone.
 *
 * Generous next to a LAN/tunnel round trip (measured ~90 ms in the attach
 * dialog), because a false positive costs a reconnect. The failure this guards
 * against never answers at all, so the deadline does not need to be tight.
 */
const P2P_PROBE_TIMEOUT_MS = 5_000;

/** The Agent explicitly refused the P2P identity handshake (#3358 SC-08). */
class P2PAuthenticationRejectedError extends Error {
  /** True only for the first rejection in an episode, which may be retried. */
  retryable = false;

  constructor(message: string) {
    super(message);
    this.name = 'P2PAuthenticationRejectedError';
  }
}

/**
 * The identity handshake this socket presents before anything else is served
 * (#1429).
 *
 * The Agent roles and authorizes every attach, control change and input by the
 * connection's `client_id`, and `client.auth` is the only thing that sets it:
 * an unauthenticated connection is `unknown-client`, a principal that is *not*
 * the browser's stable id. The two sides then disagree about who controls the
 * session — the Web compares the control reply against its own id while the
 * Agent compares the caller's — so input is either withheld locally as an
 * observer or refused agent-side. The Server connection has always sent this
 * (`useAppConnection`); this socket did not.
 *
 * Run as the service's handshake, so it is a readiness gate (no frame can be
 * requested before it succeeds) and it repeats on every physical socket, which
 * is what a reconnect needs. The Agent serves it inline after draining the
 * lanes it was read behind, so the frames that follow are served by the
 * identity it establishes.
 *
 * `auth_token` is the resolved Agent's durable token (#3440). The Agent
 * verifies it before serving any other frame; the Server Token is never
 * accepted here, and this socket presents no credential in its URL.
 */
const ROUTE_DIAL_MS = 5000;
const ROUTE_AUTH_MS = 2000;
const ROUTE_ATTACH_MS = 3000;
const EARLY_RELAY_MS = 750;
const ROUTE_RETRY_BASE_MS = 15_000;
const ROUTE_RETRY_MAX_MS = 60_000;

function p2pClientAuthHandshake(
  surface: HandshakeSurface,
  agentToken: string,
  timeoutMs?: number,
): Promise<void> {
  return surface
    .request<AuthResponsePayload>(CLIENT_AUTH_WIRE, {
      auth_token: agentToken,
      client_id: getOrCreateClientId(),
      capabilities: ['session.scoped_id.v1'],
    }, { timeoutMs })
    .then((res) => {
      if (res.status !== 'success') {
        throw new P2PAuthenticationRejectedError(res.message || 'P2P client authentication failed');
      }
    });
}

export class SessionRuntime {
  readonly sessionId: string;
  readonly attachState: AttachStateMachine;
  readonly attachController: SessionAttachController;
  private addressPolicy: AddressAttachPolicy;
  private routeRace: ConnectionRace<WebSocketService> | null = null;
  private routeProbeUnsub: (() => void) | undefined;
  private routeDeadline: number | null = null;
  private routeStartedAt: number | null = null;
  private routeOutputPending = false;
  private routeUsablePending = false;
  private routeRecovering = false;
  private initialRouteSelectedAt: number | null;
  private routeDeadlineTimer: ReturnType<typeof setTimeout> | undefined;
  private relayEligibilityTimer: ReturnType<typeof setTimeout> | undefined;
  private routeTokenRefreshed = false;
  private routeCommitPending = false;
  private routeRetirementRequired = false;
  private routeAuthorizationRefused = false;
  private trackedRelay: { conn: RelayServerTransport; begin: SentSocketMessage } | null = null;
  private retiringRelay = false;
  private retiringP2p: Promise<void> | null = null;
  private switchAfterRetirement = false;
  private retryAfterRetirement = false;
  private retryAttemptEpoch = 0;
  private fenceSettledCleanup: (() => void) | null = null;
  private routeRetryTimer: ReturnType<typeof setTimeout> | undefined;
  private routeRetryDelay = ROUTE_RETRY_BASE_MS;
  /** Live P2P WebSocket service to the current agent candidate (or null in relay). */
  private agentWs: WebSocketService | null = null;
  private agentTerminalApi: TerminalAgentApi | null = null;
  /** Files capability of the live P2P transport — null outside it. */
  private filesApi: FilesPlugin | null = null;
  /**
   * The durable Agent Token cached for this runtime's Agent, in memory only
   * (#3440). Never persisted, never placed in a URL; cleared on rejection,
   * Agent/Session replacement, logout and disposal.
   */
  private agentToken: string | null = null;
  private agentTokenSessionId: string | null = null;
  /** The last presented token was refused; a refresh is owed before the next dial. */
  private agentTokenRejected = false;
  /** Single-flight token refetch through the authenticated attach. */
  private agentTokenRefresh: Promise<boolean> | null = null;
  /**
   * Monotonic attach-context generation fencing an in-flight token refetch
   * (#4290). Bumped whenever a newer attach context invalidates the cached
   * token, so a `requestFreshAttach` result that resolves *after* the rotation
   * cannot publish a stale credential over the newer one, nor clear a newer
   * refresh's single-flight pointer. Mirrors the `reconcileEpoch` fence idiom.
   */
  private agentTokenEpoch = 0;
  /**
   * Runtime-owned fresh attach inventory adopted by a credential refresh
   * (#4618 SC-06). Authoritative over a steady-state React sync carrying the
   * same credential, so stale addresses/orderedUrls cannot resurrect a candidate
   * the fresh advertisement removed. Cleared by a genuinely new attach.
   */
  private freshAttach: AttachInfo | null = null;
  /** The credential superseded by the last fresh adoption; a React sync still
   *  carrying it is a backwards stale sync and must not revert membership. */
  private supersededAttachToken: string | null = null;
  private routeIntentEpoch: number;
  private transportGeneration = 0;
  private lastResize: { cols: number; rows: number } | null = null;
  /**
   * The size the in-flight attach carried, held from the moment it is sent.
   *
   * Not `lastResize`: that is the *latest* viewport, which may have moved while
   * the attach was in flight — and in that case the newer size is exactly the
   * one the flush must still send. The attach states this pair and the agent
   * applies it, so it is the pair the transport may treat as already known
   * (#1503 follow-up); read once by {@link applyAttachSeedToLiveTransport}.
   */
  private attachedSize: { cols: number; rows: number } | null = null;
  private transportReady = false;
  /** A parser-completed stream position is distinct from attach/stream receipt.
   * Null until an externally verified baseline is explicitly supplied (#1965).
   * No network ACK or recovery claim is generated here. */
  private readonly terminalAppliedCursor = new AppliedTerminalCursor();
  private terminalAppliedBinding: AppliedCursorBinding | null = null;
  private outputAckTimer: ReturnType<typeof setTimeout> | null = null;
  private outputAckParsedEvents = 0;
  private outputAckParsedBytes = 0;
  /**
   * Runtime-owned dynamic relay fallback: every P2P candidate failed, so the
   * session continues through the server. Deliberately NOT part of the config
   * — it is a verdict the runtime reached, not an intent the caller holds. It
   * is cleared only by a new route intent or a fresh address plan (both arrive
   * via updateContext), never by a steady-state config sync (#1309 SC-02).
   */
  private forcedRelayFallback = false;
  /** Transport generation for which client.attach succeeded. */
  private attachedTransportGeneration: number | null = null;
  /**
   * The transport dropped while this runtime was attached, so the Terminal's
   * buffer may have a hole and must not be trusted as complete.
   *
   * A transport outage alone is NOT proof of missing P2P output: the Agent
   * holds a Session-scoped stream while another subscriber remains (#1619).
   * Replay from the consumer's committed cursor first. A confirmed truncated
   * replay triggers this flag and requests capture-pane on the next attach.
   * Relay (which has no stream cursor) still marks an outage here.
   */
  private historyMayHaveGap = false;
  /**
   * The runtime *observed* output it cannot prove it received: a truncated
   * replay, a hole a replay gave up on, or a lost unsequenced transport.
   *
   * Distinct from {@link historyMayHaveGap}, which also covers "this fresh
   * attach has no buffer yet and wants the history" — a healthy first attach
   * is not a degraded session (#2155). It is cleared only by a complete repair
   * applied to the current renderer, never by a reconnect or attach success.
   */
  private gapDetected = false;
  /**
   * Whether this runtime ever reached `attached` (#2194).
   *
   * A later attach whose mounted renderer parsed no capture is then a
   * **replacement**: the buffer the earlier attach filled is gone, which is an
   * observed loss — not the healthy first attach's "I have nothing yet".
   */
  private everAttached = false;
  /**
   * The last stream epoch this runtime adopted from an attach seed or a relay
   * proof (#2194). A new epoch is a new timeline: the old timeline's ring never
   * held it, so a buffer kept from the previous one cannot be proven
   * continuous with it.
   */
  private lastObservedStreamEpoch: number | null = null;
  /**
   * A requested bootstrap is not a repaired buffer until the *current*
   * xterm has parsed a complete snapshot. Agent attach success does not
   * prove capture succeeded or that the parser applied its bytes (#1645).
   */
  private bootstrapRepairPending = false;
  /**
   * Latest P2P attach cursor from agent.attach — the stream timeline's
   * (#1094) and the input cursor's (#1307).
   *
   * One seed rather than two, because they are stated by one reply and are read
   * at one moment: the effect that consumes this runs on the transition to
   * `attached`, and two getters would let a caller read one without the other
   * and seed a stream cursor against an input cursor from a different attach.
   */
  private p2pAttachSeed: {
    streamEpoch?: number;
    streamCursor?: number;
    preserveAppliedCursor?: boolean;
    subscriberGeneration?: number;
    inputEpoch?: number;
    inputAppliedThrough?: number;
    controlGeneration?: number;
    /** Notification capabilities stated by this attach (#2877). */
    terminalCapabilities?: string[];
  } | null = null;
  private connectionUnsub: (() => void) | null = null;
  /** P2P reconcile-notice subscription for the current Agent transport. */
  private reconcileUnsub: (() => void) | null = null;
  /**
   * The transport most recently handed out by {@link buildTransport}, and the
   * transport generation it was built at. The pair is what lets the runtime
   * apply an attach's cursors to the binding that attach belongs to — and
   * only that binding.
   */
  private liveTransport: TerminalTransport | null = null;
  private liveTransportGeneration = -1;
  private readonly transportSwapListeners = new Set<() => void>();
  /** Liveness probe for the live P2P transport — see `startLivenessProbe`. */
  private livenessTimer: ReturnType<typeof setInterval> | null = null;
  /**
   * Invalidates in-flight probes. Bumped whenever the probe is disarmed, so a
   * pong deadline that expires *after* the transport already moved on cannot
   * declare a dead socket the recovery is in the middle of replacing.
   */
  private livenessProbeToken = 0;
  /** One outstanding input-triggered probe — see `probeLivenessNow`. */
  private livenessProbeInFlight = false;
  private readonly connectionStateListeners = new Set<(state: ConnectionState) => void>();
  private readonly runtimeEventListeners = new Set<(event: SessionRuntimeEvent) => void>();
  private readonly attachOutcomeListeners = new Set<(result: AttachTransitionResult) => void>();
  /** Guards against re-entrant / duplicate terminal-disconnect handling. */
  private disconnectHandling = false;
  private relayServerUnsub: (() => void) | null = null;
  private relayReadyUnsub: (() => void) | null = null;
  private relayReconcileUnsub: (() => void) | null = null;
  /**
   * A current reconcile notice is being recovered (#2877). While set, no
   * parser proof is submitted as progress, and every later notice for the same
   * episode is ignored — recovery is single-flight.
   */
  private reconcileInFlight = false;
  /** Fences a reconcile result away from a binding that replaced it. */
  private reconcileEpoch = 0;
  /** Exact begin envelope, scoped to its physical Server socket. */
  private relayBeginWire: SentSocketMessage | null = null;
  /** Informational only: no verified renderer baseline or ACK credit. */
  private relayProof: RelaySubscriptionProof | null = null;
  private disposed = false;
  private snapshot: SessionRuntimeSnapshot;
  private readonly snapshotListeners = new Set<() => void>();

  constructor(private config: SessionRuntimeConfig) {
    this.sessionId = config.sessionId;
    this.initialRouteSelectedAt = config.routeSelectedAt ?? null;
    this.routeIntentEpoch = config.routeIntentEpoch;
    // Every UI uses the same transport-first attach protocol: the state
    // machine gates attach on the terminal viewport being transport-ready.
    this.attachState = new AttachStateMachine({ transportFirst: true });
    this.attachController = new SessionAttachController(this.attachState);
    this.addressPolicy = new AddressAttachPolicy({
      attachInfo: config.attachInfo,
      orderedUrls: config.orderedUrls,
      manualOverride: config.manualOverride,
      forcedRelay: config.forcedRelay,
      addressUrls: this.rankedAddressUrls(),
    });
    // transportReady and lastResize are NOT config: they are facts about the
    // live xterm viewport, pushed by its adapter (setTransportReady /
    // updateViewportSize). Carrying them in the config let a stale React-side
    // value clobber the fresher push on every updateContext (#1309 SC-02).
    this.snapshot = this.buildSnapshot();
    this.attachController.subscribeOutcomes((result) => {
      if (result.phase === 'attached') {
        if (this.routeDeadline !== null) { this.recordRouteDiagnostic('attached'); }
        this.completeRouteCommit();
        this.endRouteEpisode();
        this.routeRetryDelay = ROUTE_RETRY_BASE_MS;
        this.everAttached = true;
        this.attachedTransportGeneration = this.transportGeneration;
        // Attach confirms the PTY subscription, not the xterm buffer.
        // Only noteBootstrapApplied() may clear a pending history repair.
        this.applyAttachSeedToLiveTransport();
        // An atomic bootstrap can be parsed before this reply installs the
        // subscriber generation; now that the identity exists, offer the
        // already-proven parser frontier as the first output ACK.
        this.submitPendingAppliedAck();
      }
      if (result.forceRelay) {
        this.applyForceRelay();
      } else if (result.retryAttach) {
        // Self-driving retry: an attach timeout with budget remaining must
        // schedule the next client.attach without any React/Jotai tick.
        this.maybeStartP2PAttach();
      } else if (result.phase === 'connecting' || result.phase === 'reconnecting') {
        // A relay attach opportunity appeared (SESSION_SELECTED, relay loss,
        // failed recovery). Deferred a tick: this listener runs inside the
        // controller's outcome emission, and RELAY_BEGIN_OK would otherwise be
        // delivered to React mirrors before the outcome being processed here.
        this.requestRelayAttach();
      }
      for (const listener of this.attachOutcomeListeners) {
        listener(result);
      }
      this.emitSnapshot();
    });
    // The runtime exists because a session was selected — attach begins here,
    // not in a React effect that notices the runtime (#1309 SC-01). A runtime
    // that outlives its React tree (registry lease) never re-selects:
    // selection is a construction fact; later route intents arrive via
    // updateContext.
    this.attachController.dispatch({ type: 'SESSION_SELECTED' });
    if (this.config.routeCommitFence?.pending) {
      this.routeRetirementRequired = true;
      this.attachController.dispatch({ type: 'TRANSPORT_EXHAUSTED', manualRoute: true });
    }
    this.syncAgentConnection();
    this.wireRelayServerHandler();
    this.driveRelayAttach();
    this.snapshot = this.buildSnapshot();
  }

  getMirrorSnapshot(): RuntimeMirrorSnapshot {
    return {
      phase: this.attachState.phase,
      transportGeneration: this.transportGeneration,
      connectionState: this.connectionState,
      agentTerminalApi: this.effectiveForcedRelay ? null : this.agentTerminalApi,
    };
  }

  /** Cached external-store snapshot consumed by either terminal UI. */
  getSnapshot = (): SessionRuntimeSnapshot => this.snapshot;

  subscribe = (listener: () => void): (() => void) => {
    this.snapshotListeners.add(listener);
    return () => this.snapshotListeners.delete(listener);
  };

  setTransportReady(ready: boolean): void {
    if (this.transportReady === ready) {
      return;
    }
    this.transportReady = ready;
    if (!ready) {
      // Replacing a transport can replace its xterm binding; retained stream
      // receipt is never proof that the *new* renderer parsed those bytes.
      this.resetTerminalAppliedCursor();
    }
    if (ready) {
      if (this.effectiveForcedRelay && this.attachState.phase === 'idle') {
        this.attachController.dispatch({ type: 'SESSION_SELECTED' });
      }
      this.maybeStartP2PAttach();
      this.considerEarlyRelay();
      this.driveRelayAttach();
    }
    this.emitSnapshot();
  }

  updateViewportSize(size: { cols: number; rows: number }): void {
    if (this.lastResize?.cols === size.cols && this.lastResize?.rows === size.rows) {
      return;
    }
    this.lastResize = size;
    this.emitSnapshot();
  }

  /**
   * The effective relay mode: static config intent OR the runtime's own
   * fallback. Every behavioral read of "are we relay" goes through here —
   * reading `config.forcedRelay` directly would miss the fallback, and the
   * fallback is what keeps a session alive after its candidates fail.
   */
  private get effectiveForcedRelay(): boolean {
    return this.config.forcedRelay || this.forcedRelayFallback;
  }

  subscribeAttachOutcomes(handler: (result: AttachTransitionResult) => void): () => void {
    this.attachOutcomeListeners.add(handler);
    return () => {
      this.attachOutcomeListeners.delete(handler);
    };
  }

  get activeUrl(): string | null {
    return this.addressPolicy.activeUrl;
  }

  /** Bumps on internal candidate rotation; distinct from routeIntentEpoch. */
  get currentTransportGeneration(): number {
    return this.transportGeneration;
  }

  get currentRouteIntentEpoch(): number {
    return this.routeIntentEpoch;
  }

  getAgentTerminalApi(): TerminalAgentApi | null {
    return this.agentTerminalApi;
  }

  getP2pAttachSeed(): {
    streamEpoch?: number;
    streamCursor?: number;
    subscriberGeneration?: number;
    inputEpoch?: number;
    inputAppliedThrough?: number;
    controlGeneration?: number;
    terminalCapabilities?: string[];
  } | null {
    return this.p2pAttachSeed;
  }

  /** Live agent-transport connection state ('disconnected' outside the P2P transport). */
  get connectionState(): ConnectionState {
    return this.agentWs?.connectionState ?? (this.routeRace ? 'connecting' : 'disconnected');
  }

  getFilesApi(): FilesPlugin | null {
    return this.filesApi;
  }

  /**
   * The client's half of the bootstrap handshake (#321): whether an attach made
   * now should ask the agent for the session's history.
   *
   * Read at each attach rather than cached, because the answer changes exactly
   * when output first arrives and this runtime may have been built before or
   * after that — see {@link SessionRuntimeConfig.hasSessionOutput}.
   *
   * **Two questions, and only one of them was being asked.**
   * `hasSessionOutput` answers "does my Terminal hold anything". A client whose
   * transport dropped mid-session holds plenty — it holds a buffer with a hole
   * in it — so it answered *yes* and skipped the snapshot, which is how a
   * recovered session kept the gap (#1233).
   *
   * {@link historyMayHaveGap} is the second question: "can my buffer be trusted
   * to be complete". A bootstrap is the right repair for it and not merely a
   * convenient one — it **replaces** the buffer from tmux's own scrollback,
   * which tmux retains regardless of who is attached, so refilling a hole
   * cannot duplicate what the client already has.
   *
   * **The third question is who holds the buffer now** (#2194).
   * A replacement renderer receives live frames as soon as a transport is
   * bound, so `hasSessionOutput` answers *yes* for a terminal that holds no
   * history at all — and the attach then skips the capture. `hasSessionHistory`
   * asks the narrower question: did a capture parse into the renderer that is
   * mounted now. Absent readers keep the pre-#2194 answer.
   */
  private needsBootstrap(): boolean {
    return this.historyMayHaveGap
      || !(this.config.hasSessionOutput?.() ?? false)
      || !(this.config.hasSessionHistory?.() ?? true);
  }

  /**
   * Capture the bootstrap decision *before* sending attach. Even on the
   * first attach, session output can arrive while capture fails; a live
   * frame must not make the next attach assume history is complete.
   */
  private requestBootstrapForAttach(): boolean {
    const needed = this.needsBootstrap();
    if (needed) {
      this.historyMayHaveGap = true;
      this.bootstrapRepairPending = true;
      // A re-attach onto a renderer that parsed no capture is a replacement:
      // whatever the previous attach filled is gone. That is an observed loss,
      // and the degraded statement must survive until a capture proves it
      // repaired — a transport swap alone must not present a fresh buffer as
      // continuous (#2194).
      if (this.everAttached && !(this.config.hasSessionHistory?.() ?? true)) {
        this.gapDetected = true;
        this.emitSnapshot();
      }
    }
    return needed;
  }

  /**
   * Called only after a non-truncated bootstrap's xterm write callback,
   * and only from the currently bound Terminal transport. A successful
   * attach response alone is insufficient (#1645).
   */
  /**
   * Only a source that actually proves its checkpoint/empty-renderer cut may
   * call this. Not agent.attach cursor, not a plain tmux capture, not an
   * onBootstrapApplied boolean. A failed rebind invalidates the old cursor.
   */
  setVerifiedTerminalBaseline(baseline: VerifiedTerminalBaseline): void {
    this.resetTerminalAppliedCursor();
    if (this.disposed) { return; }
    this.terminalAppliedBinding = this.terminalAppliedCursor.beginFromVerifiedBaseline(baseline);
    // The capture names the timeline this renderer is now proven against.
    // The attach reply and the Relay proof arrive *after* the history they
    // describe, so adopting their (same) epoch must not count as a change —
    // treating it as one re-degraded a terminal the capture had just repaired
    // (#2194). A genuinely different epoch still differs from this value.
    this.lastObservedStreamEpoch = baseline.streamEpoch;
    // The bootstrap that proves this cut is delivered *before* the attach
    // reply that states the subscriber generation (and before a Relay ready
    // proof), so the identity may not exist yet. Try now for the orderings
    // where it does; the attach/proof owners retry when it lands.
    this.submitPendingAppliedAck();
    // `streamState` is derived from this proof: an attached stream that was
    // degraded-live becomes synchronized at this exact moment, and subscribers
    // must be told (the value-equality filter drops a no-op).
    this.emitSnapshot();
  }

  /** Current renderer's parser-applied *proof*, never transport receipt. */
  get terminalAppliedSnapshot(): AppliedCursorSnapshot | null {
    const binding = this.terminalAppliedBinding;
    return binding ? this.terminalAppliedCursor.snapshot(binding) : null;
  }

  /** TerminalController only emits this after its xterm callback / FIFO resize. */
  noteStreamEventParsed(position: TerminalStreamPosition, parsedBytes = 0): void {
    const binding = this.terminalAppliedBinding;
    if (this.disposed || !binding) { return; }
    if (this.terminalAppliedCursor.recordParsed(binding, position) !== 'advanced') {
      return;
    }
    this.outputAckParsedEvents += 1;
    if (Number.isSafeInteger(parsedBytes) && parsedBytes > 0) {
      this.outputAckParsedBytes += parsedBytes;
      if (this.routeOutputPending) {
        this.routeOutputPending = false;
        this.recordRouteDiagnostic('first-output');
      }
    }
    // A timer caps ACK latency for quiet output. Large parser-completed
    // bursts flush early to avoid exhausting the Agent's 1024-event/2MiB
    // subscriber credit window; the timer must not be reset per event.
    if (this.outputAckParsedEvents >= OUTPUT_ACK_MAX_EVENTS
      || this.outputAckParsedBytes >= OUTPUT_ACK_MAX_PARSED_BYTES) {
      this.flushOutputAppliedAck();
    } else if (this.outputAckTimer === null) {
      const generation = this.transportGeneration;
      const expectedBinding = binding;
      this.outputAckTimer = setTimeout(() => {
        this.outputAckTimer = null;
        // A stale timer can never confirm a new route or renderer.
        if (this.transportGeneration !== generation
          || this.terminalAppliedBinding !== expectedBinding) {
          return;
        }
        this.flushOutputAppliedAck();
      }, OUTPUT_ACK_MAX_DELAY_MS);
    }
  }

  private clearOutputAppliedAckBatch(): void {
    if (this.outputAckTimer !== null) {
      clearTimeout(this.outputAckTimer);
      this.outputAckTimer = null;
    }
    this.outputAckParsedEvents = 0;
    this.outputAckParsedBytes = 0;
  }

  private flushOutputAppliedAck(): void {
    this.clearOutputAppliedAckBatch();
    this.submitPendingAppliedAck();
  }

  /**
   * Offer the current parser-applied frontier as an output ACK, if this
   * runtime holds the current route/subscriber/renderer proof for it.
   *
   * Only parser-completed, contiguous events in a verified renderer
   * generation may advance Agent credit. A relay receipt/stream delivery,
   * screen-only capture or duplicate callback cannot cross this gate. Sending
   * does not prove the Agent accepted or credited it — `recordAckSubmitted`
   * records only a frame the transport accepted.
   */
  private submitPendingAppliedAck(force = false): void {
    // A reconcile episode invalidates the proof this ACK would stand on until
    // the Agent proves a complete same-epoch replay (#2877).
    if (this.reconcileInFlight) { return; }
    const binding = this.terminalAppliedBinding;
    if (this.disposed || !binding) { return; }
    const snapshot = this.terminalAppliedCursor.snapshot(binding);
    if (!snapshot) {
      this.terminalAppliedBinding = null;
      return;
    }
    if ((!force && snapshot.appliedSeq <= snapshot.ackSentSeq)
      || this.attachState.phase !== 'attached'
      || this.liveTransportGeneration !== this.transportGeneration) {
      return;
    }

    if (this.effectiveForcedRelay) {
      this.sendVerifiedRelayOutputAck(binding, snapshot);
      return;
    }

    const seed = this.p2pAttachSeed;
    const api = this.agentTerminalApi;
    const subscriberGeneration = seed?.subscriberGeneration;
    if (this.attachedTransportGeneration !== this.transportGeneration
      || !api
      || !Number.isSafeInteger(subscriberGeneration) || !subscriberGeneration
      || !seed?.streamEpoch || seed.streamEpoch !== snapshot.streamEpoch) {
      return;
    }
    const ack = {
      subscriberGeneration,
      streamEpoch: snapshot.streamEpoch,
      rendererGeneration: snapshot.generation,
      appliedThrough: snapshot.appliedSeq,
    };
    // The negotiated path sends a notification with no reply. An older Agent
    // keeps the v1 operation; the reply is not awaited either way (#2877).
    const sent = this.p2pSupportsProgress
      ? api.sendOutputProgress?.(this.config.sessionName, ack)
      : api.sendOutputApplied?.(this.config.sessionName, ack);
    if (sent) {
      this.terminalAppliedCursor.recordAckSubmitted(binding, snapshot.appliedSeq);
      this.clearOutputAppliedAckBatch();
    }
  }

  /** Separate current-route proof admission from parser prefix accounting.
   * A Server receipt alone is never a parser baseline or issued-byte credit.
   */
  private sendVerifiedRelayOutputAck(
    binding: AppliedCursorBinding,
    snapshot: AppliedCursorSnapshot,
  ): void {
    const conn = this.config.serverConnection;
    const proof = this.relayProof;
    const sent = this.relayBeginWire;
    if (!conn?.isReady() || !proof || !sent
      || proof.streamEpoch !== snapshot.streamEpoch
      || proof.sessionName !== this.config.sessionName
      || proof.browserClientId !== getOrCreateClientId()) {
      return; // unverified/legacy/stale routes have no credit
    }
    const ack = {
      subscriberGeneration: proof.subscriberGeneration,
      streamEpoch: snapshot.streamEpoch,
      rendererGeneration: snapshot.generation,
      appliedThrough: snapshot.appliedSeq,
    };
    // The proof carries the Agent's own capability list, forwarded verbatim by
    // the Server (#2877). The notification is only sent when the Agent stated
    // it accepts the response-less wire; otherwise this stays v1.
    const sentAck = this.relaySupportsProgress
      ? conn.sendRelayOutputProgress?.(this.config.sessionName, ack)
      : conn.sendRelayOutputApplied?.(this.config.sessionName, ack);
    if (sentAck) {
      this.terminalAppliedCursor.recordAckSubmitted(binding, snapshot.appliedSeq);
      this.clearOutputAppliedAckBatch();
    }
  }

  /** The Agent negotiated the response-less progress wire on this P2P attach. */
  private get p2pSupportsProgress(): boolean {
    return this.p2pAttachSeed?.terminalCapabilities
      ?.includes(TERMINAL_PROGRESS_NOTIFICATIONS_V1) === true;
  }

  /** The Agent negotiated the response-less progress wire on this relay. */
  private get relaySupportsProgress(): boolean {
    return this.relayProof?.terminalCapabilities
      ?.includes(TERMINAL_PROGRESS_NOTIFICATIONS_V1) === true;
  }

  private resetTerminalAppliedCursor(): void {
    this.clearOutputAppliedAckBatch();
    this.terminalAppliedBinding = null;
    this.terminalAppliedCursor.reset();
  }

  noteBootstrapApplied(): void {
    if (!this.bootstrapRepairPending) {
      return;
    }
    this.bootstrapRepairPending = false;
    this.historyMayHaveGap = false;
    // The repair was applied to the current renderer; the observed gap it was
    // repairing is closed. A later loss sets it again on its own.
    this.gapDetected = false;
    this.emitSnapshot();
  }

  /**
   * The stream reported that replay cannot reach back to this client's cursor
   * (#1304): the agent's retained window has passed it, or a hole was given up
   * on and the frames in hand committed over it. Either way the buffer this
   * Terminal holds has a hole in it that no later replay can fill.
   *
   * It is the same fact a lost transport leaves behind — "my buffer may not be
   * complete" — and it takes the same repair, which is why it sets the same
   * flag rather than a new one: a bootstrap **replaces** the buffer from tmux's
   * own scrollback, so refilling a hole cannot duplicate what the client
   * already has.
   *
   * The repair rides the next attach, deliberately. A snapshot cannot be asked
   * for on a live transport — `client.attach` carries the request and
   * `canStartAttach` refuses one while the phase is `attached` — so the choice
   * here is between remembering and tearing down a healthy transport to force
   * one. Remembering loses nothing that was still reachable: the events the
   * hole is missing are already unrecoverable, and everything the buffer holds
   * is still on screen.
   */
  noteStreamTruncated(): void {
    this.resetTerminalAppliedCursor();
    this.historyMayHaveGap = true;
    // This is the one place the runtime *observed* a hole. The bootstrap need
    // and the degraded notice share the trigger but not the lifetime: the
    // first attach also requests a bootstrap, yet nothing was lost (#2155).
    this.gapDetected = true;
    // A newly discovered hole invalidates a repair that was in flight
    // before the loss was reported, even if its parser callback is late.
    this.bootstrapRepairPending = false;
    this.emitSnapshot();
  }

  /**
   * Handle one Agent reconcile notice (#2877).
   *
   * The Agent sends this only for the exact subscription it authenticated.
   * The runtime still validates the notice against its own current binding —
   * a stale/foreign payload must never start recovery — then runs exactly one
   * recovery at a time: `terminal.stream.resume` from the last trusted
   * parser-applied prefix. While that proof is outstanding no progress is
   * submitted. A complete same-epoch replay resumes reporting; anything else
   * takes the proven checkpoint/reattach path and stays explicitly degraded.
   */
  noteReconcileRequired(notice: TerminalReconcileNotice): void {
    if (this.disposed || this.attachState.phase !== 'attached') {
      return;
    }
    if (notice.sessionName !== this.config.sessionName) {
      return;
    }
    const identity = this.currentProgressIdentity();
    if (!identity
      || notice.subscriberGeneration !== identity.subscriberGeneration
      || notice.streamEpoch !== identity.streamEpoch) {
      // Stale, foreign or replaced subscription: not our episode.
      return;
    }
    if (this.reconcileInFlight) {
      return;
    }
    const snapshot = this.terminalAppliedSnapshot;
    if (notice.action === 'reattach'
      || !snapshot
      || snapshot.streamEpoch !== notice.streamEpoch) {
      // The Agent proved the applied proof is unusable, or there is no
      // trustworthy prefix to resume from. Only a proven checkpoint/reattach
      // may reconstruct; never invent a synchronized state.
      this.degradeAndReattach();
      return;
    }
    const transport = this.liveTransport;
    if (!this.liveTransport || !transport?.requestReconcile
      || this.liveTransportGeneration !== this.transportGeneration) {
      this.degradeAndReattach();
      return;
    }
    const epoch = ++this.reconcileEpoch;
    this.reconcileInFlight = true;
    this.emitSnapshot();
    void transport.requestReconcile(notice.streamEpoch, snapshot.appliedSeq).then(
      (ok) => {
        if (this.disposed || !this.reconcileInFlight || epoch !== this.reconcileEpoch) {
          return;
        }
        this.reconcileInFlight = false;
        if (ok) {
          // The Agent proved a complete contiguous same-epoch run. Restate the
          // parser frontier even when it did not move: the claim from before
          // the episode was never accepted, so silence would leave the Agent
          // without an updated position.
          this.submitPendingAppliedAck(true);
          this.emitSnapshot();
          return;
        }
        this.degradeAndReattach();
      },
      () => {
        if (this.disposed || !this.reconcileInFlight || epoch !== this.reconcileEpoch) {
          return;
        }
        this.reconcileInFlight = false;
        this.degradeAndReattach();
      },
    );
  }

  /** The current transport's Agent-minted subscription identity. */
  private currentProgressIdentity(): {
    subscriberGeneration: number;
    streamEpoch: number;
  } | null {
    if (this.effectiveForcedRelay) {
      const proof = this.relayProof;
      if (!proof || !this.config.serverConnection?.isReady()) {
        return null;
      }
      return {
        subscriberGeneration: proof.subscriberGeneration,
        streamEpoch: proof.streamEpoch,
      };
    }
    const seed = this.p2pAttachSeed;
    const subscriberGeneration = seed?.subscriberGeneration;
    if (!Number.isSafeInteger(subscriberGeneration) || !subscriberGeneration
      || !seed?.streamEpoch) {
      return null;
    }
    return { subscriberGeneration, streamEpoch: seed.streamEpoch };
  }

  /**
   * Invalidate the applied proof and take the proven checkpoint path.
   *
   * Used when a reconcile notice names a fresh binding or when resume cannot
   * prove a complete run. The existing bootstrap/reattach machinery owns the
   * reconstruction; this only makes the loss explicit and stops progress
   * submission until a capture is parsed by the replacement renderer.
   */
  private degradeAndReattach(): void {
    if (this.disposed) {
      return;
    }
    this.reconcileInFlight = false;
    this.reconcileEpoch += 1;
    this.resetTerminalAppliedCursor();
    this.historyMayHaveGap = true;
    this.gapDetected = true;
    this.bootstrapRepairPending = true;
    this.emitSnapshot();
    this.forceBootstrapReattach();
  }

  /**
   * Adopt a stream epoch from an attach seed or a relay proof, stating the gap
   * when it changed (#2194).
   *
   * A different epoch means the process that owned the old timeline is gone.
   * The client may have kept the old buffer; nothing it holds can be proven
   * continuous with the new timeline, and the new Agent's ring never held the
   * events before it. Stating the gap is what makes the loss visible and makes
   * the next attach request the capture that repairs it, instead of seeding
   * the new epoch over the old buffer as if it continued.
   */
  private adoptStreamEpoch(epoch: number | undefined): void {
    if (epoch === undefined || !Number.isSafeInteger(epoch) || epoch <= 0) {
      return;
    }
    const previous = this.lastObservedStreamEpoch;
    this.lastObservedStreamEpoch = epoch;
    if (previous !== null && previous !== epoch) {
      this.noteStreamEpochChanged();
    }
  }

  /**
   * The epoch-change half of {@link noteStreamTruncated}.
   *
   * It deliberately keeps a requested bootstrap pending: unlike an observed
   * replay hole, the capture in flight may be exactly the new epoch's proven
   * cut, and `noteBootstrapApplied` is the one thing allowed to clear the gap.
   */
  private noteStreamEpochChanged(): void {
    this.resetTerminalAppliedCursor();
    this.historyMayHaveGap = true;
    this.gapDetected = true;
    this.emitSnapshot();
  }

  /**
   * The renderer was replaced because its parser writer halted (#2196).
   *
   * A halted writer drops operations and cannot vouch for the parser state
   * afterwards, so the replacement starts empty — the session's history is
   * gone with the old buffer. The only repair is a bootstrap parsed by the
   * replacement, and a bootstrap cannot be requested on a live attach
   * (`canStartAttach` refuses while attached), so this retires the current
   * transport and drives a fresh attach that asks for one.
   *
   * Unlike an observed replay hole, the repair here is being requested right
   * now: `bootstrapRepairPending` stays true so `noteBootstrapApplied` is the
   * only thing that clears the degraded state. A capture that reaches the new
   * renderer but does not prove its cut leaves the gap stated.
   */
  noteRendererReplaced(): void {
    if (this.disposed) { return; }
    this.resetTerminalAppliedCursor();
    this.historyMayHaveGap = true;
    this.gapDetected = true;
    this.bootstrapRepairPending = true;
    this.emitSnapshot();
    this.forceBootstrapReattach();
  }

  /**
   * Retire the current transport and start a fresh attach that carries
   * `needs_bootstrap` (#2196).
   *
   * Shaped like a route-intent change because it needs the same guarantees:
   * the old generation is fenced off before it is torn down, so no late frame
   * from the disposed transport can write into the replacement renderer, and
   * the new attach is driven by the runtime rather than by a React tick.
   */
  private forceBootstrapReattach(): void {
    if (this.routeCommitPending || this.trackedRelay) {
      this.switchAfterRetirement = true;
      this.failUnconfirmedRoute();
      return;
    }
    const hadP2PBinding = this.agentWs !== null || this.agentTerminalApi !== null;
    this.revokeRelayProof();
    this.attachedTransportGeneration = null;
    this.attachController.cancelActiveAttach();
    this.attachController.dispatch({ type: 'DISCONNECT' });
    const result = this.attachController.dispatch({ type: 'SESSION_SELECTED' });
    this.transportGeneration += 1;
    this.syncAgentConnection({ forceReconnect: true });
    if (this.effectiveForcedRelay) {
      // The relay branch has no P2P binding to retire, so syncAgentConnection
      // does not announce a swap; the controller's replacement renderer still
      // needs a transport built for the advanced generation, and the relay
      // attach has to be driven from here.
      if (!hadP2PBinding) {
        this.emitTransportSwap();
      }
      this.requestRelayAttach();
    }
    this.emitRuntimeEvent({ type: 'route-intent-changed', phase: result.phase });
    this.emitSnapshot();
  }

  /**
   * #4618 SC-06: a runtime-adopted fresh inventory is authoritative over a
   * steady-state or backwards React sync for the same Session. A genuinely new
   * attach (different Session or a new credential) supersedes it.
   */
  private fenceStaleAttachSync(next: Partial<SessionRuntimeConfig>): Partial<SessionRuntimeConfig> {
    if (!next.attachInfo || !this.freshAttach) {
      return next;
    }
    const incoming = next.attachInfo;
    const sameSession = incoming.session_id === this.freshAttach.session_id;
    const sameCredential = incoming.agent_token === this.freshAttach.agent_token;
    const backwards = incoming.agent_token !== undefined
      && incoming.agent_token === this.supersededAttachToken;
    if (sameSession && (sameCredential || backwards)) {
      const attachInfo = this.freshAttach;
      const manual = next.manualOverride === undefined ? this.config.manualOverride : next.manualOverride;
      return { ...next, attachInfo, addressUrls: this.freshInventoryUrls(attachInfo, manual) };
    }
    this.freshAttach = null;
    this.supersededAttachToken = null;
    return next;
  }

  updateContext(next: Partial<SessionRuntimeConfig>): RuntimeMirrorSnapshot {
    next = this.fenceStaleAttachSync(next);
    const previousServerConnection = this.config.serverConnection;
    const previousAttachInfo = this.config.attachInfo;
    const previousRelay = this.effectiveForcedRelay;
    const previousManualOverride = this.config.manualOverride;
    const previousUrl = this.activeUrl;
    const routeChanged =
      next.routeIntentEpoch !== undefined
      && next.routeIntentEpoch !== this.routeIntentEpoch;
    const planMembershipChanged = this.addressMembershipChanged(next.addressUrls);
    this.config = { ...this.config, ...next };
    // A fresh attach (a new token, or a different Session) is the new
    // authority; a steady-state sync carries the older attach and must leave a
    // renewed credential alone (#2645).
    const credentialChanged = next.attachInfo !== undefined
      && (next.attachInfo?.session_id !== previousAttachInfo?.session_id
        || next.attachInfo?.agent_token !== previousAttachInfo?.agent_token);
    if (credentialChanged || (routeChanged
      && (previousManualOverride !== this.config.manualOverride || previousRelay !== this.effectiveForcedRelay))) {
      this.cancelRouteRace();
      this.invalidateAgentToken();
    }
    const restartForInventory = planMembershipChanged && this.trackedRelay === null;
    if (previousServerConnection !== this.config.serverConnection
      || routeChanged || restartForInventory || previousRelay !== this.effectiveForcedRelay) {
      this.revokeRelayProof();
    }
    if (next.routeIntentEpoch !== undefined) {
      this.routeIntentEpoch = next.routeIntentEpoch;
    }
    if (routeChanged || restartForInventory) {
      // The fallback was a verdict about the old route's candidates; a new
      // route intent or a fresh address plan retries P2P (#1309 SC-02). A
      // steady-state config sync touches neither and must NOT clear it — that
      // round trip is what used to clobber the fallback.
      this.forcedRelayFallback = false;
    }

    // A route-mode flip retires the current transport even when the previous
    // candidate never opened a WebSocket. The generation must advance before
    // any teardown/relay attach notifies subscribers; relying only on
    // syncAgentConnection's hadBinding check leaves stale callbacks live.
    // Explicit route-intent changes already advance in handleRouteIntentChange.
    if (!routeChanged && previousRelay !== this.effectiveForcedRelay) {
      this.transportGeneration += 1;
      this.attachedTransportGeneration = null;
      this.resetTerminalAppliedCursor();
    }

    this.updateAddressSelection(previousUrl, previousRelay === this.effectiveForcedRelay, routeChanged);
    if (routeChanged || this.mustRetirePreviousRelay()) {
      this.handleRouteIntentChange();
      this.emitSnapshot();
      return this.getMirrorSnapshot();
    }

    this.syncAgentConnection();
    this.wireRelayServerHandler();
    this.considerEarlyRelay();
    // A relay attach may be due now: forced-relay context just applied, or the
    // xterm viewport became ready while relay attach was pending.
    this.driveRelayAttach();
    this.emitSnapshot();
    return this.getMirrorSnapshot();
  }

  private applyForceRelay(): void {
    if (this.effectiveForcedRelay || this.routeRetirementRequired) {
      return;
    }
    const hadP2PBinding = this.agentWs !== null;
    this.cancelRouteRace();
    // Moving to Relay ends P2P credential recovery for this route.
    this.invalidateAgentToken();
    this.revokeRelayProof();
    this.forcedRelayFallback = true;
    // A P2P → Relay fallback cuts the route: the Relay subscription cannot
    // prove continuity with the frames the P2P transport delivered, so a
    // buffer that holds output may have a hole only a capture can prove
    // closed. State that and request the capture. Gated on the renderer
    // holding output at all — a first attach whose terminal is still empty
    // loses nothing, and its normal bootstrap request carries no degradation
    // (#2155). Deliberately not gated on this runtime having attached: the
    // fallback can land on a runtime created after the loss, and the question
    // is about the renderer, not this object's history.
    if (this.config.hasSessionOutput?.() ?? false) {
      this.historyMayHaveGap = true;
      this.bootstrapRepairPending = true;
      this.gapDetected = true;
    }
    this.addressPolicy.update({ forcedRelay: true });
    this.attachedTransportGeneration = null;
    this.attachController.cancelActiveAttach();
    this.transportGeneration += 1;
    this.syncAgentConnection();
    if (!hadP2PBinding) { this.emitTransportSwap(); }
    this.wireRelayServerHandler();
    this.emitRuntimeEvent({ type: 'force-relay' });
    // The P2P → relay transport flip is complete; relay attach follows in the
    // same tick unless the server WS is not authenticated yet.
    this.requestRelayAttach();
    this.emitSnapshot();
  }

  private mustRetirePreviousRelay(): boolean {
    return this.trackedRelay !== null
      && (!this.effectiveForcedRelay || this.trackedRelay.conn !== this.config.serverConnection);
  }

  private handleRouteIntentChange(): void {
    this.retryAfterRetirement = false;
    this.clearFenceSettledListener();
    this.endRouteEpisode();
    this.routeAuthorizationRefused = false;
    if (this.routeCommitPending || this.trackedRelay) {
      this.switchAfterRetirement = true;
      this.failUnconfirmedRoute();
      return;
    }
    if (this.routeRetirementRequired) { return; }
    // The old route's queued prefix is not proof for the new route. The timer
    // is also generation-fenced, but dropping the batch immediately keeps its
    // event/byte counts from shaping the new route's first flush.
    this.clearOutputAppliedAckBatch();
    // A new route intent replaces the credential/issuer episode.
    this.revokeRelayProof();
    this.attachedTransportGeneration = null;
    this.attachController.cancelActiveAttach();
    this.attachController.dispatch({ type: 'DISCONNECT' });
    const result = this.attachController.dispatch({ type: 'SESSION_SELECTED' });
    this.transportGeneration += 1;
    this.syncAgentConnection({ forceReconnect: true });
    this.emitRuntimeEvent({ type: 'route-intent-changed', phase: result.phase });
  }

  private canRecoverP2PPhase(recoverFromFailed: boolean): boolean {
    const phase = this.attachState.phase;
    if (phase === 'idle') {
      return false;
    }
    if (phase === 'attached' && this.attachedTransportGeneration === this.transportGeneration) {
      return false;
    }
    if (phase === 'failed') {
      if (!recoverFromFailed || this.routeRetirementRequired || this.routeAuthorizationRefused) {
        return false;
      }
      this.attachController.dispatch({ type: 'SESSION_SELECTED' });
    }
    return true;
  }

  private maybeStartP2PAttach(opts?: { recoverFromFailed?: boolean }): void {
    if (this.effectiveForcedRelay || !this.agentWs || !this.agentTerminalApi) {
      return;
    }
    if (this.agentWs.connectionState !== 'connected') {
      return;
    }
    if (!this.canRecoverP2PPhase(opts?.recoverFromFailed === true)) {
      return;
    }
    if (!this.attachController.canStartAttach(this.transportReady, true, false, 'p2p')) {
      return;
    }
    // Held for the attach's own lifetime: this is what the payload states, and
    // `lastResize` may move past it before the reply lands.
    const attachSize = this.lastResize;
    // If this client retained its Terminal buffer, the attach is a stream
    // continuation, not a fresh snapshot. The old *applied* cursor, rather
    // than the Agent's latest cursor, is the safe replay position (#1213).
    const needsBootstrap = this.requestBootstrapForAttach();
    const preserveAppliedCursor = !needsBootstrap
      && this.p2pAttachSeed?.streamEpoch !== undefined;
    const deadline = this.routeDeadline;
    if (deadline !== null) {
      if (this.routeCommitPending || this.routeRetirementRequired) { return; }
      if (performance.now() >= deadline) {
        this.expireRouteEpisode();
        return;
      }
      if (!this.beginRouteCommit()) { return; }
      this.recordRouteDiagnostic('commit');
    }
    this.attachController.startP2PAttach({
      sessionName: this.config.sessionName,
      agentApi: this.agentTerminalApi,
      manualRoute: this.config.manualOverride !== null,
      lastResize: attachSize,
      needsBootstrap,
      transportGeneration: this.transportGeneration,
      timeoutMs: deadline === null ? undefined : Math.min(ROUTE_ATTACH_MS, deadline - performance.now()),
      onUnconfirmedAttach: deadline === null ? undefined : () => this.failUnconfirmedRoute(),
      onAttachOk: (result) => {
        // A fresh binding replaces any reconcile episode: a result for the
        // previous subscription must not degrade the one just attached.
        this.reconcileEpoch += 1;
        this.reconcileInFlight = false;
        // An attach reply names the stream epoch this subscription continues.
        // If it differs from the last one adopted, the buffer kept across the
        // loss belongs to a timeline this Agent cannot replay (#2194).
        this.adoptStreamEpoch(result.streamEpoch);
        if (result.terminalCols !== undefined) {
          this.emitRuntimeEvent({ type: 'session-terminal-cols', cols: result.terminalCols });
        }
        this.attachedSize = attachSize;
        this.p2pAttachSeed = {
          streamEpoch: result.streamEpoch,
          streamCursor: result.streamCursor,
          subscriberGeneration: result.subscriberGeneration,
          preserveAppliedCursor,
          inputEpoch: result.inputEpoch,
          inputAppliedThrough: result.inputAppliedThrough,
          controlGeneration: result.controlGeneration,
          terminalCapabilities: result.terminalCapabilities,
        };
      },
    });
  }

  /**
   * Synchronously apply the address policy when the current P2P candidate
   * transport drops: advance to the next candidate, force relay, or exhaust.
   * The connection-loss handler routes through this under the re-entrancy
   * guard; kept public so tests can drive the policy step synchronously.
   */
  onCandidateDisconnected(): 'next-candidate' | 'force-relay' | 'transport-exhausted' | 'none' {
    return this.applyCandidateDisconnect();
  }

  /**
   * Build the session's I/O transport from the facts this runtime owns right
   * now: the mode, the live agent API of the current transport generation,
   * the relay handle, the attach gate, and the runtime's own callbacks.
   *
   * The transport is tagged with the generation it was built at, which is
   * what makes the #1309 transport-binding invariant structural rather than
   * procedural: a transport built for generation N carries generation N's
   * agent API because both were read from the same object in the same call,
   * and the swap notification that triggers a rebuild is emitted only AFTER
   * the new identity is installed — never before (#668's race, closed by
   * construction instead of by React effect ordering).
   */
  buildTransport(): TerminalTransport {
    const relay = this.effectiveForcedRelay;
    const owningGeneration = this.transportGeneration;
    const transport = this.config.createTransport({
      mode: relay ? 'relay' : 'p2p',
      sessionName: this.config.sessionName,
      sessionId: this.sessionId,
      agentApi: relay ? undefined : this.agentTerminalApi ?? undefined,
      serverConnection: relay ? this.config.serverConnection ?? undefined : undefined,
      isAttached: () => this.attachState.phase === 'attached',
      isCurrentGeneration: () => !this.disposed && owningGeneration === this.transportGeneration,
      // Input is the moment a dead-but-open socket stops being invisible
      // (#1264); a stream with a hole is a fact for the owner (#1304); input
      // that can never arrive is reported, not kept (#1307 SC-09).
      onInputSent: () => this.probeLivenessNow(),
      onStreamTruncated: () => this.noteStreamTruncated(),
      onInputDrop: (drop) => this.config.onInputDrop?.(drop),
    });
    this.liveTransport = transport;
    this.liveTransportGeneration = this.transportGeneration;
    return transport;
  }

  /**
   * Posted synchronously when the runtime has finished swapping the live
   * transport identity (candidate rotation, route switch, P2P↔relay flip) —
   * after the new identity is installed, so a listener that rebuilds its
   * binding inside the callback binds the new generation, never the old one.
   */
  subscribeTransportSwap(listener: () => void): () => void {
    this.transportSwapListeners.add(listener);
    return () => this.transportSwapListeners.delete(listener);
  }

  private emitTransportSwap(): void {
    this.resetTerminalAppliedCursor();
    for (const listener of this.transportSwapListeners) {
      listener();
    }
  }

  /**
   * Apply what a successful attach stated about the session's cursors, then
   * let buffered I/O out (#1094, #1307).
   *
   * This used to be a React effect on the 'attached' phase, but the runtime
   * owns both halves of the handoff — the seed (stated by the attach reply)
   * and the transport it applies to (built here, tagged with the generation
   * it binds) — so the effect was a courier between two things one owner
   * already holds. The order is load-bearing and unchanged: the input cursor
   * is reconciled BEFORE the flush (the flush is numbered against it), the
   * stream cursor is seeded AFTER it (it fills a timeline the reconciler
   * owns).
   */
  private applyAttachSeedToLiveTransport(): void {
    const transport = this.liveTransport;
    if (!transport || this.liveTransportGeneration !== this.attachedTransportGeneration) {
      return;
    }
    const seed = this.p2pAttachSeed;
    if (seed) {
      transport.seedInputCursor?.({
        inputEpoch: seed.inputEpoch,
        appliedThrough: seed.inputAppliedThrough,
        controlGeneration: seed.controlGeneration,
      });
    }
    // Before the flush, so a coalesced size that only repeats what the attach
    // already stated does not go back out as a change (#1503 follow-up).
    const attached = this.attachedSize;
    this.attachedSize = null;
    if (attached) {
      transport.noteAttachedSize?.(attached.cols, attached.rows);
    }
    transport.flushAllOutbound();
    if (seed) {
      transport.seedStreamCursor?.(seed.streamEpoch, seed.streamCursor, {
        preserveAppliedCursor: seed.preserveAppliedCursor,
      });
    }
  }

  subscribeConnectionState(handler: (state: ConnectionState) => void): () => void {
    this.connectionStateListeners.add(handler);
    return () => {
      this.connectionStateListeners.delete(handler);
    };
  }

  subscribeRuntimeEvents(handler: (event: SessionRuntimeEvent) => void): () => void {
    this.runtimeEventListeners.add(handler);
    return () => {
      this.runtimeEventListeners.delete(handler);
    };
  }

  dispose(): void {
    this.disposed = true;
    this.retryAfterRetirement = false;
    this.clearFenceSettledListener();
    this.endRouteEpisode();
    this.reconcileEpoch += 1;
    this.reconcileInFlight = false;
    this.invalidateAgentToken();
    this.revokeRelayProof();
    this.resetTerminalAppliedCursor();
    // End the server-side relay forwarding loop with the runtime that began
    // it (#1309 SC-08). Disposal covers every leave — disconnect, session
    // switch, unmount — so this is the one place an endRelay can never be
    // forgotten; the orchestration's dead controller.onDisconnect chain used
    // to pretend to cover exactly one of them. Best-effort: a gone server
    // connection has nothing to tell, and dispose must not throw.
    if (this.trackedRelay) {
      this.beginRouteCommit();
      void this.retireTrackedRelay();
    } else if (this.effectiveForcedRelay && this.config.attachInfo && this.config.serverConnection?.isReady()) {
      try {
        this.config.serverConnection.endRelay(this.sessionId);
      } catch { /* best-effort teardown */ }
    }
    this.teardownConnectionHandler();
    this.teardownRelayServerHandler();
    this.attachController.cancelActiveAttach();
    const ws = this.agentWs;
    if (ws && this.routeCommitPending && ws.connectionState === 'connected') {
      // Keep only the original peer until its bounded ordered detach settles.
      // UI bindings and the attach callback have already been retired above.
      void this.retireUnconfirmedP2p().finally(() => ws.dispose());
    } else {
      ws?.dispose();
      if (this.routeCommitPending && !this.trackedRelay) {
        this.completeRouteCommit();
      }
    }
    this.agentWs = null;
    this.agentTerminalApi = null;
    this.filesApi = null;
    this.liveTransport = null;
    this.connectionStateListeners.clear();
    this.runtimeEventListeners.clear();
    this.snapshotListeners.clear();
    this.transportSwapListeners.clear();
  }

  private emitConnectionState(state: ConnectionState): void {
    for (const listener of this.connectionStateListeners) {
      listener(state);
    }
    this.emitSnapshot();
  }

  private emitRuntimeEvent(event: SessionRuntimeEvent): void {
    for (const listener of this.runtimeEventListeners) {
      listener(event);
    }
  }

  private buildSnapshot(): SessionRuntimeSnapshot {
    return {
      ...this.getMirrorSnapshot(),
      sessionId: this.sessionId,
      activeUrl: this.activeUrl,
      forcedRelay: this.effectiveForcedRelay,
      transportReady: this.transportReady,
      lastResize: this.lastResize,
      reconnectCount: this.attachState.reconnectCount,
      historyDegraded: this.gapDetected,
      streamState: this.computeStreamState(),
    };
  }

  /**
   * The one derivation of {@link SessionRuntimeSnapshot.streamState}.
   *
   * A verified baseline is bound to the *current* subscription and renderer
   * generation; `terminalAppliedSnapshot` is null until one exists and is
   * revoked by a route change or an observed gap. Phase alone cannot answer
   * this: an attached stream with a screen-only capture is live output whose
   * history is unproven, and claiming it synchronized would be exactly the
   * false claim #1645 forbids.
   */
  private computeStreamState(): TerminalStreamState {
    if (this.attachState.phase !== 'attached') {
      return 'unavailable';
    }
    return this.gapDetected || this.reconcileInFlight || this.terminalAppliedSnapshot === null
      ? 'degraded-live'
      : 'synchronized';
  }

  private emitSnapshot(): void {
    if (this.disposed) {
      return;
    }
    const next = this.buildSnapshot();
    if (this.routeUsablePending && next.transportReady && next.streamState === 'synchronized') {
      this.routeUsablePending = false;
      this.recordRouteDiagnostic('usable');
    }
    if (this.snapshot && isSameSnapshot(this.snapshot, next)) {
      return;
    }
    this.snapshot = next;
    for (const listener of this.snapshotListeners) {
      listener();
    }
  }

  private addressMembershipChanged(urls: string[] | undefined): boolean {
    if (urls === undefined) { return false; }
    const current = new Set(this.config.addressUrls);
    return current.size !== new Set(urls).size || urls.some((url) => !current.has(url));
  }

  private updateAddressSelection(previousUrl: string | null, sameMode: boolean, routeChanged: boolean): void {
    this.addressPolicy.update({
      attachInfo: this.config.attachInfo,
      orderedUrls: this.config.orderedUrls,
      manualOverride: this.config.manualOverride,
      forcedRelay: this.effectiveForcedRelay,
      addressUrls: this.rankedAddressUrls(),
    });
    if (routeChanged) {
      this.addressPolicy.resetSelection();
    } else if (sameMode && previousUrl && previousUrl !== this.activeUrl) {
      if (this.routeCommitPending) { this.failUnconfirmedRoute(); }
      this.transportGeneration += 1;
      this.attachedTransportGeneration = null;
    }
  }

  private freshInventoryUrls(attachInfo: AttachInfo, manual: string | null): string[] {
    if (manual) { return [manual]; }
    if (attachInfo.addresses?.length) {
      return attachInfo.addresses.map((address) => address.url);
    }
    return attachInfo.agent_address ? [attachInfo.agent_address] : [];
  }

  getAutoP2pUrl(): string | null {
    const { attachInfo } = this.config;
    return attachInfo?.mode === 'p2p'
      ? this.rankedAddressUrls(this.freshInventoryUrls(attachInfo, null), null)[0] ?? null
      : null;
  }

  private rankedAddressUrls(
    addressUrls = this.config.addressUrls,
    manualOverride = this.config.manualOverride,
  ): string[] {
    const { probeAgentId, attachInfo } = this.config;
    if (!probeAgentId || manualOverride || attachInfo?.mode !== 'p2p') {
      return addressUrls;
    }
    return rankObservedAddresses(addressUrls, attachInfo.addresses, probeScheduler.freshTargetStates(probeAgentId));
  }

  private applyCandidateDisconnect(): 'next-candidate' | 'force-relay' | 'transport-exhausted' | 'none' {
    this.addressPolicy.update({ addressUrls: this.rankedAddressUrls() });
    const action = this.addressPolicy.onCandidateDisconnected();
    if (this.config.probeAgentId && action.type !== 'none') {
      probeScheduler.noteTransportLoss(this.config.probeAgentId);
    }
    if (action.type === 'next-candidate') {
      this.attachedTransportGeneration = null;
      this.transportGeneration += 1;
      this.syncAgentConnection();
      this.emitRuntimeEvent({ type: 'next-candidate', activeUrl: this.activeUrl });
      this.emitSnapshot();
      return 'next-candidate';
    }
    if (action.type === 'force-relay') {
      // Same atomic transition as attach-error fallback — policy flip, P2P
      // teardown, and relay attach all happen inside applyForceRelay.
      this.applyForceRelay();
      return 'force-relay';
    }
    if (action.type === 'transport-exhausted') {
      this.attachController.dispatch({
        type: 'TRANSPORT_EXHAUSTED',
        manualRoute: action.manualRoute,
      });
      this.emitRuntimeEvent({
        type: 'transport-exhausted',
        manualRoute: action.manualRoute,
      });
      this.emitSnapshot();
      return 'transport-exhausted';
    }
    return 'none';
  }

  private handleTerminalDisconnect(): void {
    if (this.disconnectHandling) {
      return;
    }
    this.disconnectHandling = true;
    try {
      this.onCandidateDisconnected();
    } finally {
      this.disconnectHandling = false;
    }
  }

  private teardownConnectionHandler(): void {
    this.connectionUnsub?.();
    this.connectionUnsub = null;
    this.reconcileUnsub?.();
    this.reconcileUnsub = null;
    // Every path that drops the connection handler also ends the probe, and
    // `wireConnectionHandler` re-arms it on the next `'connected'`. Kept here
    // rather than in `dispose()` because the other three callers are the ones
    // that rebuild the transport — a probe left armed across a rebuild would
    // be questioning a socket that no longer exists.
    this.stopLivenessProbe();
  }

  /**
   * Ask the agent to prove it is still there, for as long as the P2P transport
   * *claims* to be connected.
   *
   * **This is the only client-side thing that can notice a half-open socket**,
   * and the reason the claim is the right trigger: when a peer goes silent the
   * browser fires no `close`, so `WebSocketService`'s loss path — wired to
   * `onclose` — never runs. `connectionState` stays `'connected'`, the attach
   * gate stays open, and `sendRaw`'s guard checks only `readyState`, which is
   * still 1. Keystrokes are written into the void with no error, no reconnect
   * and nothing on screen — the terminal stays interactive-looking while both
   * directions are dead (#1233).
   *
   * A missed pong is that missing signal. The agent already replies
   * (`make_response(&self.id, CONTROL_PONG, ())`), so the probe only has to
   * wait — and the failure is handed to `reportUnresponsive()`, which routes it
   * through the ordinary loss path so the reconnect budget, candidate rotation
   * and force-relay all apply unchanged.
   */
  private startLivenessProbe(): void {
    this.stopLivenessProbe();
    const api = this.agentTerminalApi;
    if (!api) {
      return;
    }
    const token = this.livenessProbeToken;
    this.livenessTimer = setInterval(() => {
      this.runLivenessProbe(token);
    }, P2P_PROBE_INTERVAL_MS);
  }

  /**
   * Question the link now instead of waiting for the next tick (#1264).
   *
   * Called when the user sends input, which is the moment the cost of a dead
   * socket stops being invisible: a half-open transport still reports
   * `attached`, so `ConnectionManager` keeps handing keystrokes to it and they
   * are dropped. Detection is what turns that around — once the loss is
   * reported, the ordinary path buffers input instead of dropping it.
   *
   * Same timeout as the timer, deliberately. A link slower than
   * `P2P_PROBE_TIMEOUT_MS` already trips the interval probe today, so firing
   * the same check earlier adds no failure class; shortening the deadline would
   * be the version that starts tearing down live-but-slow links, which is a
   * much worse trade than a slightly wider detection window.
   */
  /** Foreground is a hint to advance the existing recovery path (#1213). */
  resumeOnForeground(): void {
    if (this.routeDeadline !== null && performance.now() >= this.routeDeadline) {
      this.expireRouteEpisode();
      return;
    }
    this.routeRace?.update();
    const transport = this.agentWs;
    if (!transport) {
      if (this.attachState.phase === 'failed') { this.retryRouteEpisode(); }
      return;
    }
    if (transport.connectionState === 'connected') {
      this.probeLivenessNow();
    } else {
      // connect() shares an in-flight attempt; reconnectNow() cancels only
      // stale backoff, so duplicate pageshow/visibility events are harmless.
      void transport.reconnectNow().catch(() => {});
    }
  }

  probeLivenessNow(): void {
    if (this.attachState.phase !== 'attached') {
      return;
    }
    // At most one outstanding probe. Typing is continuous and a probe per
    // keystroke would both flood the request layer and stack deadlines on the
    // same socket — the question is "is the link alive", and one answer at a
    // time settles it.
    if (this.livenessProbeInFlight) {
      return;
    }
    this.livenessProbeInFlight = true;
    this.runLivenessProbe(this.livenessProbeToken, () => {
      this.livenessProbeInFlight = false;
    });
  }

  private runLivenessProbe(token: number, onSettled?: () => void): void {
    // Only the **attached** state has the hole this fills. An unattached
    // transport is already driven by the attach retry budget, which is
    // working as designed — probing underneath it would tear down a socket
    // mid-retry and race a mechanism that is mid-recovery. The state this
    // exists for is the one where the terminal looks interactive and nothing
    // else is watching (#1233).
    if (this.attachState.phase !== 'attached') {
      onSettled?.();
      return;
    }
    const live = this.agentTerminalApi;
    if (!live) {
      onSettled?.();
      return;
    }
    live
      .ping(P2P_PROBE_TIMEOUT_MS)
      .catch(() => {
        // Disarmed, or the transport was swapped while this ping was in
        // flight: either way the deadline that just expired belongs to a
        // socket that is already being replaced, and acting on it would
        // schedule a second reconnect on top of the running one.
        if (this.livenessProbeToken !== token) {
          return;
        }
        this.agentWs?.reportUnresponsive();
      })
      .finally(() => {
        onSettled?.();
      });
  }

  private stopLivenessProbe(): void {
    this.livenessProbeToken += 1;
    if (this.livenessTimer !== null) {
      clearInterval(this.livenessTimer);
      this.livenessTimer = null;
    }
  }

  /** Non-credit evidence only; not a synchronized cursor. */
  get relaySubscriptionProofSnapshot(): RelaySubscriptionProof | null {
    return !this.disposed && this.effectiveForcedRelay && this.attachState.phase === 'attached'
      && this.config.serverConnection?.isReady() ? this.relayProof : null;
  }

  private revokeRelayProof(): void {
    this.relayBeginWire = null;
    this.relayProof = null;
  }

  private teardownRelayServerHandler(): void {
    this.relayServerUnsub?.();
    this.relayServerUnsub = null;
    this.relayReadyUnsub?.();
    this.relayReadyUnsub = null;
    this.relayReconcileUnsub?.();
    this.relayReconcileUnsub = null;
  }

  private wireRelayServerHandler(): void {
    this.teardownRelayServerHandler();
    const conn = this.config.serverConnection;
    if (!this.effectiveForcedRelay || !conn || !this.config.attachInfo) {
      return;
    }

    this.relayReadyUnsub = conn.onRelayReady?.(this.config.sessionName, (proof, physicalGeneration) => {
      const sent = this.relayBeginWire;
      if (this.disposed || !this.effectiveForcedRelay || !conn.isReady()
        || (this.attachState.phase !== 'attached' && !this.routeCommitPending) || !sent || this.relayProof
        || sent.id !== proof.relayRequestId
        || sent.physicalGeneration !== physicalGeneration
        || this.config.sessionName !== proof.sessionName
        || proof.browserClientId !== getOrCreateClientId()) {
        return; // stale route, foreign browser, missing begin, duplicate or legacy
      }
      // A relay proof names the Agent stream this route is bound to. If it is a
      // different epoch than the last one this runtime adopted, the buffer may
      // be holding a timeline the new Agent cannot replay (#2194).
      this.adoptStreamEpoch(proof.streamEpoch);
      this.relayProof = proof;
      if (this.routeCommitPending) {
        this.recordRouteDiagnostic('relay-ready');
        const result = this.attachController.dispatch({ type: 'RELAY_BEGIN_OK' });
        this.emitRuntimeEvent({ type: 'route-intent-changed', phase: result.phase });
      }
      // The proof may arrive after the atomic bootstrap was parsed. It is the
      // first moment this route may submit a parser-applied ACK.
      this.submitPendingAppliedAck();
    }) ?? null;

    // The Agent's exception-only notice (#2877). The Server forwards it
    // unchanged; its identity fields are checked against the current route.
    this.relayReconcileUnsub = conn.onRelayReconcileRequired?.(
      this.config.sessionName,
      (notice) => this.noteReconcileRequired(notice),
    ) ?? null;

    this.relayServerUnsub = conn.onConnectionStateChange((state: ConnectionState) => {
      if (state !== 'connected' && this.trackedRelay?.conn === conn) {
        if (this.routeCommitPending) {
          this.failUnconfirmedRoute();
          return;
        }
        // A completed subscription can be replaced by the same page identity
        // after loss. An unconfirmed commit above cannot.
        this.trackedRelay = null;
      }
      if (state !== 'connected') {
        this.revokeRelayProof();
        // A route cutover replaces the subscription a reconcile result would
        // belong to.
        this.reconcileEpoch += 1;
        this.reconcileInFlight = false;
      }
      // Any loss of the server transport ends the server-side relay forwarding
      // loop: 'connecting' (first connect / handshake pending), 'reconnecting'
      // (recoverable intra-budget drop — the new transport surfaces this
      // distinctly), and 'disconnected' (budget exhausted or explicit
      // disconnect). The phase guard keeps this inert before the relay is live.
      if (state !== 'connected') {
        if (this.attachState.phase === 'attached') {
          // Relay carries an Agent-issued sequence and can resume since
          // #2043/#2050, and its parser-applied ACK is bound to the
          // Agent-minted subscription proof (#2060/#2120). The *disconnect*
          // is still treated as potentially lossy here: a route cutover
          // checkpoint is not independently proven, so output produced during
          // the gap may sit outside the retained window. Always request a
          // fresh history bootstrap on reattach; narrow this once a cutover
          // can prove its own continuity.
          this.noteStreamTruncated();
          const result = this.attachController.dispatch({ type: 'TRANSPORT_LOST' });
          this.emitRuntimeEvent({ type: 'route-intent-changed', phase: result.phase });
        }
      } else {
        // Server WS (re)established — begin (or re-begin) relay if attach is due.
        this.driveRelayAttach();
      }
    });
  }

  /**
   * Runtime-owned relay attach: begin relay when relay-capable, the viewport is
   * ready, and the attach phase is eligible. Called from updateContext,
   * applyForceRelay, the authenticated status event, and (deferred) outcome
   * transitions; phase guards make it idempotent per loss cycle.
   */
  private driveRelayAttach(): void {
    const conn = this.config.serverConnection;
    if (!conn || !this.config.attachInfo || this.routeCommitPending || this.routeRetirementRequired) {
      return;
    }
    if (!this.effectiveForcedRelay) {
      return; // P2P transport active — nothing to drive
    }
    if (!this.transportReady) {
      return; // shell waits for the xterm viewport
    }
    const phase = this.attachState.phase;
    if (phase === 'attached' || phase === 'idle') {
      return;
    }
    if (phase === 'failed') {
      // Relay-context recovery: a failed session re-attaches through relay.
      this.attachController.dispatch({ type: 'SESSION_SELECTED' });
    }
    if (conn.isReady()) {
      this.beginRelayOnce();
    }
  }

  private beginRelayOnce(): void {
    const conn = this.config.serverConnection;
    if (!conn || this.attachState.phase === 'attached') {
      return;
    }
    const selectedAgentSafe = this.config.attachInfo?.p2p_preparation_safe === true;
    if (selectedAgentSafe && this.routeDeadline === null && conn.retireRelay) {
      this.armRouteDeadline();
    }
    const trackedEpisode = this.routeDeadline !== null;
    if (trackedEpisode && !this.beginRouteCommit()) { return; }
    const resize = this.lastResize;
    this.revokeRelayProof();
    const opts = {
      cols: resize?.cols,
      rows: resize?.rows,
      confirmRetirement: trackedEpisode || undefined,
      needsBootstrap: this.requestBootstrapForAttach(),
    };
    // `isReady()` is a check, not a lock: the Server socket can close between
    // that check and the send. This method runs from `updateContext`, which
    // React calls during render/effect — letting a transport error escape here
    // unmounts the application root instead of recovering the Session. Drop
    // the attempt; the next Server connection state re-drives it.
    try {
      // Legacy continues non-credit; never fabricate an envelope id.
      if (conn.beginRelayTracked) {
        this.relayBeginWire = conn.beginRelayTracked(this.sessionId, opts);
        if (trackedEpisode) {
          if (this.relayBeginWire === null) {
            this.completeRouteCommit();
          } else {
            this.recordRouteDiagnostic('commit');
            this.trackedRelay = conn.retireRelay ? { conn, begin: this.relayBeginWire } : null;
            clearTimeout(this.routeDeadlineTimer);
            const remaining = this.routeDeadline! - performance.now();
            this.routeDeadlineTimer = setTimeout(() => this.expireRouteEpisode(), Math.min(remaining, ROUTE_ATTACH_MS));
          }
          return;
        }
      } else {
        conn.beginRelay(this.sessionId, opts);
      }
    } catch {
      if (trackedEpisode) { this.completeRouteCommit(); }
      this.relayBeginWire = null;
      return;
    }
    const result = this.attachController.dispatch({ type: 'RELAY_BEGIN_OK' });
    this.emitRuntimeEvent({ type: 'route-intent-changed', phase: result.phase });
  }

  /**
   * Defer relay attach by one microtask. Outcome-driven callers run inside the
   * controller's outcome emission; dispatching RELAY_BEGIN_OK synchronously
   * would deliver the resulting 'attached' outcome to React mirrors before the
   * outcome being processed, leaving the mirror on the pre-transition phase.
   */
  private requestRelayAttach(): void {
    queueMicrotask(() => {
      if (!this.disposed) {
        this.driveRelayAttach();
      }
    });
  }

  private wireConnectionHandler(): void {
    this.teardownConnectionHandler();
    if (!this.agentWs) {
      return;
    }
    this.reconcileUnsub = this.agentTerminalApi?.onReconcileRequired?.(
      (notice) => this.noteReconcileRequired(notice),
    ) ?? null;
    this.connectionUnsub = this.agentWs.onConnectionStateChange((next) => {
      this.emitConnectionState(next);
      if (next === 'connected') {
        // The probe only means anything while the transport *claims* to be
        // connected — that is the exact state a half-open socket hides in.
        this.startLivenessProbe();
        // A completed identity handshake is a fresh authorization episode.
        this.agentTokenRejected = false;
        if (this.attachState.phase === 'failed'
          && !this.routeRetirementRequired
          && !this.routeAuthorizationRefused) {
          this.attachController.dispatch({ type: 'SESSION_SELECTED' });
        }
        this.maybeStartP2PAttach({ recoverFromFailed: true });
      } else {
        // Anything else: recovery is already running, and a probe tick would
        // only race it.
        this.stopLivenessProbe();
        // A route loss replaces the subscription a reconcile result would
        // belong to (#2877).
        this.reconcileEpoch += 1;
        this.reconcileInFlight = false;
        if (
          (next === 'reconnecting' || next === 'connecting')
          && this.attachState.phase === 'attached'
        ) {
          this.attachedTransportGeneration = null;
          // A transport loss is not evidence of a stream gap. When the
          // Session-scoped Agent stream has an epoch/cursor, replay can cover
          // output that was produced while this browser was disconnected
          // (#1619, #1213 SC-10). Keep the last applied cursor and defer the
          // bootstrap decision until resume actually reports truncation.
          // Older Agents cannot resume, so their existing bootstrap fallback
          // remains mandatory. A previously confirmed gap stays flagged.
          if (this.p2pAttachSeed?.streamEpoch === undefined) {
            this.noteStreamTruncated();
          }
          const result = this.attachController.dispatch({ type: 'TRANSPORT_LOST' });
          this.emitRuntimeEvent({ type: 'route-intent-changed', phase: result.phase });
        } else if (next === 'disconnected') {
          this.onCommittedTransportLoss();
        }
      }
    });
  }

  private onCommittedTransportLoss(): void {
    if (this.routeCommitPending) {
      this.failUnconfirmedRoute();
    } else if (this.config.attachInfo?.p2p_preparation_safe === true && !this.addressPolicy.isManualRoute) {
      if (this.config.probeAgentId) {
        probeScheduler.noteTransportLoss(this.config.probeAgentId);
      }
      this.attachController.dispatch({ type: 'TRANSPORT_LOST' });
      this.dropAgentConnection();
      this.syncAgentConnection();
    } else {
      this.handleTerminalDisconnect();
    }
  }

  /** The durable Agent Token this runtime would present next. */
  private currentAgentToken(): string | undefined {
    if (this.agentToken && this.agentTokenSessionId === this.config.sessionId) {
      return this.agentToken;
    }
    return this.config.attachInfo?.agent_token;
  }

  /**
   * Drop the cached token and fence any refetch still in flight (#4290).
   *
   * The generation bump is what makes the fence real: a `requestFreshAttach`
   * continuation captured the prior generation, so when it resolves it can
   * neither publish its (now stale) token over the newer attach context nor
   * clear a newer refresh's single-flight pointer. Resetting the fields alone
   * left the running Promise free to overwrite the rotation it was meant to
   * defer to.
   */
  private invalidateAgentToken(): void {
    this.agentTokenEpoch += 1;
    this.agentToken = null;
    this.agentTokenSessionId = null;
    this.agentTokenRejected = false;
    this.agentTokenRefresh = null;
  }

  /**
   * Fetch the Agent's current durable token through the authenticated attach.
   *
   * One round trip per rejection episode. The Server's authenticated-ready
   * signal re-arms it after an outage, so a Server that is down does not turn
   * into Agent socket churn. Returns whether a token is now cached.
   */
  private refreshAgentToken(timeoutMs?: number): Promise<boolean> {
    if (this.agentTokenRefresh) {
      return this.agentTokenRefresh;
    }
    const reissue = this.config.requestFreshAttach;
    if (!reissue) {
      return Promise.resolve(false);
    }
    // Capture the attach-context generation and this request's own pointer
    // identity. A newer attach context (invalidateAgentToken) bumps the
    // generation and may hand the pointer to a newer refresh; this continuation
    // must then publish nothing and clean up nothing that is not its own (#4290).
    // `flight.current` holds this request's promise so the closure can compare
    // ownership without referencing the const it is still initializing.
    const epoch = this.agentTokenEpoch;
    const routeIntent = this.routeDeadline === null ? null : this.routeIntentEpoch;
    const flight: { current: Promise<boolean> | null } = { current: null };
    const refresh = (async (): Promise<boolean> => {
      try {
        const deadline = this.routeDeadline;
        const effectiveTimeout = timeoutMs
          ?? (deadline === null ? undefined : Math.min(ROUTE_DISCOVERY_MS, Math.max(1, deadline - performance.now())));
        const fresh = effectiveTimeout === undefined
          ? await reissue(this.config.sessionId)
          : await reissue(this.config.sessionId, effectiveTimeout);
        if (
          this.disposed
          || epoch !== this.agentTokenEpoch
          || (routeIntent !== null && routeIntent !== this.routeIntentEpoch)
          || (deadline !== null && deadline !== this.routeDeadline)
          || this.effectiveForcedRelay
          || this.agentTokenRefresh !== flight.current
          || fresh.mode !== 'p2p'
          || fresh.session_id !== this.config.sessionId
          || !fresh.agent_token
        ) {
          return false;
        }
        this.agentToken = fresh.agent_token;
        this.agentTokenSessionId = fresh.session_id;
        this.agentTokenRejected = false;
        // Adopt the fresh candidate membership atomically with the credential
        // (#4618 SC-06): same Session, changed addresses replace stale ones.
        // The runtime owns this inventory until a genuinely new attach arrives;
        // the composition owner mirrors the event so the React plan reconciles.
        this.supersededAttachToken = this.config.attachInfo?.agent_token ?? null;
        this.freshAttach = fresh;
        this.config = { ...this.config, attachInfo: fresh };
        this.updateContext({ addressUrls: this.freshInventoryUrls(fresh, this.config.manualOverride) });
        this.emitRuntimeEvent({ type: 'attach-inventory-adopted', attachInfo: fresh });
        return true;
      } catch {
        return false;
      } finally {
        // Only the request that still owns the single-flight pointer may clear
        // it; a superseded request must not erase a newer refresh's ownership.
        if (this.agentTokenRefresh === flight.current) {
          this.agentTokenRefresh = null;
        }
      }
    })();
    flight.current = refresh;
    this.agentTokenRefresh = refresh;
    return refresh;
  }

  /**
   * Recover from a rejected or missing token by fetching the current one and
   * rebuilding the transport with it.
   */
  private async refreshAgentTokenAndReconnect(): Promise<void> {
    if (this.disposed || this.effectiveForcedRelay) {
      return;
    }
    const previousTransport = this.agentWs;
    const refreshed = await this.refreshAgentToken();
    if (!refreshed || this.disposed || this.agentWs !== previousTransport) {
      return;
    }
    this.agentTokenRejected = false;
    this.syncAgentConnection({ forceReconnect: true });
  }

  /**
   * The Server WS authenticated again (the registry's authenticated-ready
   * wake, #3358). A runtime whose last token was rejected re-fetches it; a
   * runtime with a live socket does nothing.
   */
  resumeAfterServerAuthenticated(): void {
    if (this.disposed || !this.agentTokenRejected) {
      return;
    }
    void this.refreshAgentTokenAndReconnect();
  }

  /**
   * Keep or rebuild the P2P agent WebSocket.
   *
   * Rebuilds (and only rebuilds) when the agent endpoint changed — candidate
   * rotation, a manual route switch, or the first sync — or when
   * `forceReconnect` is requested. A rebuild disposes the old service and
   * constructs a fresh one bound to a fresh files plugin and terminal agent
   * API. Same-endpoint updates keep the live socket and its reconnect budget.
   *
   * Teardown order matters: the in-flight attach is canceled (epoch bump)
   * BEFORE the old service is disposed, so the disposal's router rejection of
   * the pending client.attach is a no-op instead of a spurious ATTACH_ERROR.
   */
  private startRouteRace(token: string): void {
    if (this.routeRace) {
      this.routeRace.update();
      return;
    }
    const deadline = this.routeDeadline ?? this.armRouteDeadline();
    const race = new ConnectionRace({
      candidates: () => this.rankedAddressUrls(),
      deadline,
      prepare: (url) => this.prepareAgentConnection(url, token, deadline),
      isRefusal: (error) => error instanceof P2PAuthenticationRejectedError,
      isReady: (ws) => ws.connectionState === 'connected',
      finish: (outcome) => {
        if (this.routeRace !== race) { return; }
        this.cancelRouteRace();
        this.finishRouteRace(outcome);
      },
    });
    this.routeRace = race;
    const epoch = probeScheduler.observationEpoch;
    this.routeProbeUnsub = probeScheduler.subscribe(() => {
      if (this.routeRace !== race) { return; }
      if (probeScheduler.observationEpoch === epoch) {
        race.update();
      } else {
        this.cancelRouteRace();
        this.syncAgentConnection();
      }
    });
    race.start();
  }

  private armRouteDeadline(): number {
    const now = performance.now();
    const started = this.initialRouteSelectedAt ?? now;
    const deadline = started + ROUTE_FOREGROUND_MS;
    this.initialRouteSelectedAt = null;
    this.routeDeadline = deadline;
    this.routeStartedAt = started;
    this.routeOutputPending = true;
    this.routeUsablePending = true;
    this.routeRecovering = this.everAttached;
    this.recordRouteDiagnostic('discovery');
    this.routeDeadlineTimer = setTimeout(() => this.expireRouteEpisode(), deadline - now);
    this.relayEligibilityTimer = setTimeout(() => this.considerEarlyRelay(), started + EARLY_RELAY_MS - now);
    return deadline;
  }

  private prepareAgentConnection(url: string, token: string, deadline: number) {
    const started = performance.now();
    let opened = started;
    const ws = new WebSocketService(url, [], {
      maxReconnectAttempts: 0,
      dialTimeoutMs: Math.min(ROUTE_DIAL_MS, deadline - started),
      handshake: async (surface) => {
        opened = performance.now();
        this.recordRouteDiagnostic('dial', started);
        await p2pClientAuthHandshake(
          surface, token, Math.min(ROUTE_AUTH_MS, Math.max(1, deadline - opened)),
        );
      },
    });
    const result = ws.connect().then(() => {
      this.recordRouteDiagnostic('auth', opened);
      return ws;
    });
    return {
      result,
      cancel: () => {
        ws.dispose();
        this.recordRouteDiagnostic('cancelled', started);
      },
    };
  }

  private recordRouteDiagnostic(
    phase: SessionRouteDiagnostic['phase'],
    started = this.routeStartedAt,
  ): void {
    if (started === null) { return; }
    try {
      this.config.onRouteDiagnostic?.({
        phase, durationMs: performance.now() - started, recovering: this.routeRecovering,
      });
    } catch {
      // Diagnostics are optional and must never affect attachment.
    }
  }

  private finishRouteRace(outcome: ConnectionRaceResult<WebSocketService>): void {
    if (outcome.type === 'ready') {
      this.addressPolicy.selectPrepared(outcome.url);
      this.agentTokenRejected = false;
      this.transportGeneration += 1;
      this.bindAgentConnection(outcome.value);
      this.wireConnectionHandler();
      this.startLivenessProbe();
      this.emitConnectionState('connected');
      this.emitTransportSwap();
      this.maybeStartP2PAttach({ recoverFromFailed: true });
      this.emitSnapshot();
    } else if (outcome.type === 'refused' && !this.routeTokenRefreshed) {
      this.recordRouteDiagnostic('refused');
      this.routeTokenRefreshed = true;
      this.agentTokenRejected = true;
      const deadline = this.routeDeadline;
      void this.refreshAgentToken().then((refreshed) => {
        if (this.routeDeadline !== deadline || this.disposed) { return; }
        if (refreshed) {
          this.syncAgentConnection();
        } else {
          this.routeAuthorizationRefused = true;
          this.expireRouteEpisode();
        }
      });
    } else if (outcome.type === 'exhausted' && this.canCommitEarlyRelay()) {
      this.applyForceRelay();
    } else {
      this.routeAuthorizationRefused = outcome.type === 'refused';
      this.expireRouteEpisode();
    }
  }

  private bindAgentConnection(ws: WebSocketService): void {
    const files = this.config.createFilesApi();
    ws.use(files);
    this.agentWs = ws;
    this.filesApi = files;
    this.agentTerminalApi = this.config.createTerminalAgentApi(ws);
  }

  private canCommitEarlyRelay(): boolean {
    const conn = this.config.serverConnection;
    return Boolean(this.transportReady && conn?.isReady() && conn.beginRelayTracked && conn.onRelayReady);
  }

  private considerEarlyRelay(): void {
    if (!this.routeRace || this.routeTokenRefreshed || !this.canCommitEarlyRelay()) { return; }
    const deadline = this.routeDeadline;
    if (deadline !== null && performance.now() >= deadline - ROUTE_FOREGROUND_MS + EARLY_RELAY_MS) {
      this.applyForceRelay();
    }
  }

  private cancelRouteRace(): void {
    this.routeProbeUnsub?.();
    this.routeProbeUnsub = undefined;
    this.routeRace?.cancel();
    this.routeRace = null;
  }

  private endRouteEpisode(): void {
    this.cancelRouteRace();
    clearTimeout(this.routeRetryTimer);
    this.routeRetryTimer = undefined;
    clearTimeout(this.routeDeadlineTimer);
    clearTimeout(this.relayEligibilityTimer);
    this.routeDeadline = null;
    this.routeTokenRefreshed = false;
  }

  private beginRouteCommit(): boolean {
    const fence = this.config.routeCommitFence;
    if (this.routeCommitPending || this.routeRetirementRequired || fence?.pending) { return false; }
    if (fence) { fence.pending = true; }
    this.routeCommitPending = true;
    return true;
  }

  private clearFenceSettledListener(): void {
    this.fenceSettledCleanup?.();
    this.fenceSettledCleanup = null;
  }

  private transitionPhaseToConnecting(): void {
    this.attachController.dispatch({ type: 'DISCONNECT' });
    const result = this.attachController.dispatch({ type: 'SESSION_SELECTED' });
    this.emitRuntimeEvent({ type: 'route-intent-changed', phase: result.phase });
    this.emitSnapshot();
  }

  private completeRouteCommit(): void {
    const fence = this.config.routeCommitFence;
    if (this.routeCommitPending && fence) {
      fence.pending = false;
      const listeners = fence.onSettled ? [...fence.onSettled] : [];
      fence.onSettled?.clear();
      this.routeCommitPending = false;
      for (const listener of listeners) {
        listener();
      }
      return;
    }
    this.routeCommitPending = false;
  }

  private expireRouteEpisode(): void {
    this.recordRouteDiagnostic('timeout');
    this.routeOutputPending = false;
    this.routeUsablePending = false;
    if (this.routeTokenRefreshed && this.agentTokenRejected) { this.routeAuthorizationRefused = true; }
    if (this.routeCommitPending) {
      this.failUnconfirmedRoute();
      return;
    }
    this.endRouteEpisode();
    this.dropAgentConnection();
    this.attachController.dispatch({ type: 'TRANSPORT_EXHAUSTED', manualRoute: true });
    this.scheduleRouteRetry();
  }

  private failUnconfirmedRoute(): void {
    if (this.trackedRelay && !this.routeCommitPending) { this.beginRouteCommit(); }
    this.routeRetirementRequired = true;
    this.endRouteEpisode();
    this.attachController.cancelActiveAttach();
    this.revokeRelayProof();
    this.attachController.dispatch({ type: 'TRANSPORT_EXHAUSTED', manualRoute: true });
    if (this.trackedRelay) {
      void this.retireTrackedRelay();
    } else {
      void this.retireUnconfirmedP2p();
    }
  }

  /**
   * Explicit user-initiated Retry (#5806). Unlike passive resumeOnForeground(),
   * clears authorization refusal, fallback and dead-transport latches, refreshes
   * P2P attach credentials when available, and wakes Relay Server WS as needed.
   */
  async retry(): Promise<void> {
    if (this.disposed) {
      return;
    }
    this.clearFenceSettledListener();
    if (this.deferRetryWhileLiveRetirementPending()) {
      return;
    }
    const retryEpoch = ++this.retryAttemptEpoch;
    const routeIntent = this.routeIntentEpoch;
    this.resetStateForExplicitRetry();
    if (this.effectiveForcedRelay) {
      this.restartRelayOnRetry();
      return;
    }
    await this.restartP2pOnRetry(retryEpoch, routeIntent);
  }

  private isPendingCommitTransportDead(): boolean {
    if (this.trackedRelay) {
      return !this.trackedRelay.conn.isReady();
    }
    return !this.agentWs || this.agentWs.connectionState !== 'connected';
  }

  private deferRetryWhileLiveRetirementPending(): boolean {
    const fence = this.config.routeCommitFence;
    if (!this.routeCommitPending && fence?.pending === false) {
      this.routeRetirementRequired = false;
    }
    if (this.routeCommitPending || this.trackedRelay) {
      if (this.isPendingCommitTransportDead()) {
        this.trackedRelay = null;
        this.finishRetirement();
        return false;
      }
      if (this.trackedRelay && !this.routeCommitPending) {
        this.beginRouteCommit();
      }
      this.routeRetirementRequired = true;
      this.retryAfterRetirement = true;
      this.endRouteEpisode();
      this.attachController.cancelActiveAttach();
      this.revokeRelayProof();
      this.transitionPhaseToConnecting();
      if (this.trackedRelay) {
        void this.retireTrackedRelay();
      } else {
        void this.retireUnconfirmedP2p();
      }
      return true;
    }
    if (fence?.pending) {
      this.routeRetirementRequired = true;
      this.transitionPhaseToConnecting();
      const listeners = fence.onSettled ?? new Set<() => void>();
      fence.onSettled = listeners;
      const onSettled = (): void => {
        this.clearFenceSettledListener();
        if (this.disposed) {
          return;
        }
        this.routeRetirementRequired = false;
        void this.retry();
      };
      listeners.add(onSettled);
      this.fenceSettledCleanup = () => {
        listeners.delete(onSettled);
      };
      return true;
    }
    this.routeRetirementRequired = false;
    return false;
  }

  private resetStateForExplicitRetry(): void {
    const hadP2PBinding = this.agentWs !== null || this.agentTerminalApi !== null;
    this.retryAfterRetirement = false;
    this.endRouteEpisode();
    this.routeRetryDelay = ROUTE_RETRY_BASE_MS;
    this.routeAuthorizationRefused = false;
    this.routeRetirementRequired = false;
    this.agentTokenRejected = false;
    this.agentTokenEpoch += 1;
    this.agentTokenRefresh = null;
    this.forcedRelayFallback = false;
    this.reconcileEpoch += 1;
    this.reconcileInFlight = false;
    this.revokeRelayProof();
    this.attachedTransportGeneration = null;
    this.attachController.cancelActiveAttach();
    this.dropAgentConnection();
    if (!hadP2PBinding) {
      this.transportGeneration += 1;
      this.emitTransportSwap();
    }
    this.addressPolicy.update({
      forcedRelay: this.effectiveForcedRelay,
      addressUrls: this.rankedAddressUrls(),
    });
    this.addressPolicy.resetSelection();
    this.transitionPhaseToConnecting();
  }

  private restartRelayOnRetry(): void {
    this.wireRelayServerHandler();
    const conn = this.config.serverConnection;
    if (!conn) {
      return;
    }
    if (!conn.isReady()) {
      void conn.reconnectNow?.().catch(() => {});
      return;
    }
    this.driveRelayAttach();
  }

  private async restartP2pOnRetry(retryEpoch: number, routeIntent: number): Promise<void> {
    if (this.config.requestFreshAttach) {
      if (this.config.serverConnection && !this.config.serverConnection.isReady()) {
        void this.config.serverConnection.reconnectNow?.().catch(() => {});
      }
      await this.refreshAgentToken(ROUTE_DISCOVERY_MS);
      if (this.disposed
        || this.retryAttemptEpoch !== retryEpoch
        || this.routeIntentEpoch !== routeIntent
        || this.effectiveForcedRelay
        || this.routeRetirementRequired) {
        return;
      }
      if (!this.agentWs && !this.routeRace) {
        this.syncAgentConnection({ forceReconnect: true });
      }
      return;
    }
    this.syncAgentConnection({ forceReconnect: true });
  }

  private async retireTrackedRelay(): Promise<void> {
    const route = this.trackedRelay;
    if (!route || this.retiringRelay) { return; }
    if (!route.conn.isReady()) {
      this.trackedRelay = null;
      this.finishRetirement();
      return;
    }
    this.retiringRelay = true;
    try {
      const retired = await route.conn.retireRelay?.(this.sessionId, route.begin);
      if (retired || !route.conn.isReady()) {
        this.trackedRelay = null;
        this.finishRetirement();
      }
    } catch {
      if (route.conn.isReady()) {
        try {
          route.conn.endRelay(this.sessionId);
        } catch { /* best-effort teardown */ }
      }
      this.trackedRelay = null;
      this.finishRetirement();
    } finally {
      this.retiringRelay = false;
    }
  }

  private retireUnconfirmedP2p(): Promise<void> {
    if (this.retiringP2p) { return this.retiringP2p; }
    const ws = this.agentWs;
    if (!ws || ws.connectionState !== 'connected') {
      ws?.dispose();
      this.finishRetirement();
      return Promise.resolve();
    }
    this.retiringP2p = this.requestP2pRetirement(ws).finally(() => {
      this.retiringP2p = null;
    });
    return this.retiringP2p;
  }

  private async requestP2pRetirement(ws: WebSocketService): Promise<void> {
    const generation = ws.physicalGeneration;
    const sessionName = this.config.sessionName;
    try {
      // Detach is ordered behind attach in the Agent's Session stream lane.
      // Its reply on the original peer proves that peer no longer owns it.
      const result = await ws.request<ClientDetachResponse>(
        AGENT_DETACH_WIRE, { session_name: sessionName }, { timeoutMs: ROUTE_AUTH_MS },
      );
      if (ws.physicalGeneration !== generation || result.session_name !== sessionName) {
        ws.dispose();
      }
      if (this.agentWs === ws || this.disposed) { this.finishRetirement(); }
    } catch {
      // Sever the wedged peer connection so the Agent drops its session lane.
      ws.dispose();
      if (this.agentWs === ws || this.disposed) { this.finishRetirement(); }
    }
  }

  private finishRetirement(): void {
    this.completeRouteCommit();
    if (this.disposed) { return; }
    this.routeRetirementRequired = false;
    this.dropAgentConnection();
    if (this.switchAfterRetirement) {
      this.switchAfterRetirement = false;
      this.retryAfterRetirement = false;
      this.handleRouteIntentChange();
    } else if (this.retryAfterRetirement) {
      this.retryAfterRetirement = false;
      void this.retry();
    } else {
      this.scheduleRouteRetry();
    }
  }

  private scheduleRouteRetry(): void {
    if (this.disposed || this.routeAuthorizationRefused || this.routeRetirementRequired) { return; }
    clearTimeout(this.routeRetryTimer);
    const delay = this.routeRetryDelay;
    this.routeRetryDelay = Math.min(delay * 2, ROUTE_RETRY_MAX_MS);
    this.routeRetryTimer = setTimeout(() => this.retryRouteEpisode(), delay + Math.random() * 1000);
  }

  private retryRouteEpisode(): void {
    if (!this.routeCommitPending && this.config.routeCommitFence?.pending === false) {
      this.routeRetirementRequired = false;
    }
    if (this.disposed || this.routeAuthorizationRefused || this.routeRetirementRequired
      || this.routeDeadline !== null || this.config.attachInfo?.p2p_preparation_safe !== true
      || this.addressPolicy.isManualRoute || this.config.forcedRelay) { return; }
    if (typeof document !== 'undefined' && document.visibilityState === 'hidden') {
      this.scheduleRouteRetry();
      return;
    }
    clearTimeout(this.routeRetryTimer);
    this.forcedRelayFallback = false;
    this.addressPolicy.update({ forcedRelay: false });
    this.addressPolicy.resetSelection();
    this.attachController.dispatch({ type: 'SESSION_SELECTED' });
    this.syncAgentConnection();
  }

  private dropAgentConnection(): void {
    const hadBinding = this.agentWs !== null || this.agentTerminalApi !== null;
    this.teardownConnectionHandler();
    this.attachController.cancelActiveAttach();
    this.agentWs?.dispose();
    this.agentWs = null;
    this.agentTerminalApi = null;
    this.filesApi = null;
    if (hadBinding) {
      this.transportGeneration += 1;
      this.attachedTransportGeneration = null;
      this.emitTransportSwap();
    }
  }

  private syncAgentConnection(opts?: { forceReconnect?: boolean }): void {
    const url = this.addressPolicy.activeUrl;
    const agentToken = this.currentAgentToken();

    if (this.routeRetirementRequired) { return; }
    if (!url || !this.config.attachInfo || this.effectiveForcedRelay || !agentToken) {
      this.cancelRouteRace();
      this.dropAgentConnection();
      this.p2pAttachSeed = null;
      return;
    }
    const managedAuto = this.config.attachInfo.p2p_preparation_safe === true && !this.addressPolicy.isManualRoute;
    if (managedAuto && (!this.agentWs || opts?.forceReconnect)) {
      this.dropAgentConnection();
      if (this.attachState.phase !== 'failed') { this.startRouteRace(agentToken); }
      return;
    }

    const builtUrl = url;
    const live = this.agentWs;
    if (live && !opts?.forceReconnect && live.getUrl() === builtUrl) {
      // Same agent endpoint: keep the live socket. The reconnect budget was
      // fixed at construction; endpoint or token changes rebuild below.
      if (live.connectionState === 'connected') {
        this.maybeStartP2PAttach();
      }
      return;
    }

    this.teardownConnectionHandler();
    this.attachController.cancelActiveAttach();
    live?.dispose();
    this.agentWs = null;
    this.agentTerminalApi = null;
    this.filesApi = null;

    const ws = new WebSocketService(builtUrl, [], {
      maxReconnectAttempts: this.addressPolicy.maxReconnectAttempts(),
      // Only where there is nothing to rotate to. Every other route needs the
      // transport to reach `disconnected` so the policy can advance a candidate
      // or force relay; keeping those open would stall the recovery they
      // already have (#1263).
      persistentReconnect: this.addressPolicy.isManualRoute,
      // Bind the browser's stable identity before any frame this socket
      // depends on is served (#1429) — see `p2pClientAuthHandshake`. The
      // presentation is the durable Agent token (#3440): one rejection clears
      // it, fetches the current value through the authenticated attach and
      // retries; a rejection of that fresh value is a real refusal.
      handshake: async (surface) => {
        const presented = this.currentAgentToken();
        if (!presented) {
          const missing = new P2PAuthenticationRejectedError(
            'No Agent token is available for this Session',
          );
          missing.retryable = true;
          throw missing;
        }
        try {
          await p2pClientAuthHandshake(surface, presented);
          this.agentTokenRejected = false;
        } catch (error) {
          if (error instanceof P2PAuthenticationRejectedError && !this.agentTokenRejected) {
            this.agentTokenRejected = true;
            this.agentToken = null;
            this.agentTokenSessionId = null;
            // Fetch before the transport's next dial. A failed fetch keeps
            // the rejection retryable; `resumeAfterServerAuthenticated`
            // re-arms it when the Server returns.
            await this.refreshAgentToken();
            error.retryable = true;
          }
          throw error;
        }
      },
      isHandshakeRefusal: (error) => !(error instanceof P2PAuthenticationRejectedError)
        || error.retryable !== true,
    });
    this.bindAgentConnection(ws);
    // Fire-and-forget like the legacy client: transport failures surface via
    // onConnectionStateChange (the router rejects in-flight requests). A
    // teardown/dispose while the socket is still opening rejects this pending
    // connect — swallow so it cannot dangle as an unhandled rejection.
    void ws.connect().catch(() => {});
    this.wireConnectionHandler();
    // A transport whose construction fails synchronously — a `WebSocket`
    // constructor that throws, an unusable URL — settles at `disconnected`
    // *inside* `connect()`, before the handler above exists. That transition
    // is what the address policy reads to advance a candidate or force Relay;
    // without it Auto strands on the dead candidate with no later state change
    // to wake it (#2156). Replay the settled state once, off this call: when
    // this build is itself a candidate rotation, the policy is running and
    // re-entering it synchronously would nest the rotation inside itself.
    if (ws.connectionState === 'disconnected') {
      queueMicrotask(() => {
        if (this.agentWs === ws && ws.connectionState === 'disconnected') {
          this.handleTerminalDisconnect();
        }
      });
    }
    // The swap is complete only now — new socket, new agent API, handler
    // wired — so this is the moment bindings may rebuild (never earlier:
    // a transport built before this point would bind the disposed socket).
    this.emitTransportSwap();
    if (ws.connectionState === 'connected') {
      this.maybeStartP2PAttach({ recoverFromFailed: true });
    }
  }
}
