// Type definitions for nession Web UI

import type { ProtocolManifest } from '@/platform/protocol';
import type {
  SessionCodingAgentBindingProjection,
  SessionWorkspaceBinding,
} from '@/generated/protocol/core/server-session-list/v1';

export type { SessionCodingAgentBindingProjection, SessionWorkspaceBinding };

export interface Agent {
  agent_id: string;
  hostname: string;
  /** Human-readable display name. Falls back to hostname when absent. */
  display_name?: string;
  ip_address: string;
  port: number;
  status: 'online' | 'offline' | 'degraded';
  session_count: number;
  active_sessions?: number;
  last_heartbeat: string; // ISO 8601 timestamp
  registered_at?: string; // ISO 8601 timestamp (added for uptime display)
  /** What the Agent reported about its runtime and build. */
  metadata?: {
    tmux_version: string;
    os_version: string;
    nession_version: string;
    image_tag?: string;
    /** OCI architecture and OS the Agent executes on (#3499). */
    architecture?: string;
    os?: string;
    variant?: string | null;
  };
  /** Monotonic persisted registry revision used for removal CAS (#5660). */
  registry_revision?: number | null;
  /** Monotonic persisted connectivity generation used to fence reconnects (#5660). */
  connectivity_generation?: number | null;
  /** Candidate P2P endpoints with server probe status (issue #51). Empty for
   *  legacy servers that don't yet send them in agents.list. */
  addresses?: ProbedAddress[];
  /**
   * What this agent reported it can serve (`#678`).
   *
   * `null` — not absent — for an agent that advertised none, which the design
   * calls a **Legacy Peer** and relays to exactly as it did before manifests
   * existed. `undefined` here means the server did not say, which is the same
   * answer for the same reason; `ProtocolDirectory` collapses them, so nothing
   * downstream has to care which it got.
   *
   * Type-only import: `ProtocolManifest` is the wire shape of a peer's protocol
   * set, and this is the record that carries it. No runtime edge is created.
   */
  protocols?: ProtocolManifest | null;
}

/**
 * One Session incarnation: a canonical address plus its durable identity
 * (#4729). Declared creation-time context, never authority.
 */
export interface SessionRef {
  session_id: string;
  instance_id: string;
}

export interface Session {
  session_id: string; // Format: "agent_id:session_name"
  agent_id: string;
  session_name: string;
  status: 'active' | 'detached' | 'zombie';
  window_count: number;
  attached_clients: number;
  /**
   * Foreground command of the session's active pane, as reported by the agent.
   * Absent when the agent does not report one (older agent, or no pane).
   */
  foreground_command?: string | null;
  /** Live cwd when the agent last reported the session (force refresh). */
  working_dir?: string | null;
  /**
   * Durable tmux Session instance identity (`@nession_instance_id`).
   *
   * `session_id` is recyclable: killing and recreating the same name yields a
   * new instance under the same public id. Name-addressed Web projections
   * (Session metadata, #3424) compare this value to invalidate the previous
   * incarnation's cached context. Absent for a legacy Session that has not
   * been asked yet — absence is not an incarnation change.
   */
  instance_id?: string | null;
  /**
   * Verified tmux server instance hosting this Session (#4601).
   *
   * An opaque `srv_…` id, never a socket path or PID. Absent from a legacy
   * Agent or a primary-only inventory; when present, `session_id` is the
   * opaque scoped id for the verified server/native incarnation. Scoped ids
   * are decoded by the canonical protocol codec, never by splitting on `:`.
   */
  server_instance_id?: string | null;
  /**
   * Native tmux session id (`$N`) scoped to `server_instance_id` (#4601).
   * It is not a display name and is never used without the server scope.
   */
  native_session_id?: string | null;
  /**
   * The explicit parent association this incarnation declared at creation
   * (#4729). Absent means independent, or a legacy peer that does not report
   * associations — never an inferred link.
   */
  parent?: SessionRef | null;
  /** Server-owned explicit Project membership (#3082); absent when unbound. */
  project_id?: string | null;
  /** Incarnation-fenced Session workspace binding (#5787). */
  workspace_binding?: SessionWorkspaceBinding | null;
  /**
   * The membership revision the Server reported for this Session (#4234).
   *
   * Echo it as `expected_revision` on the next association, change or removal.
   * `0` is the unassociated token. It is scoped to the current Session
   * incarnation: a same-name replacement reports `0` for its own absent
   * membership. Absent from an older Server, in which case the mutation omits
   * `expected_revision` and keeps the documented last-writer-wins behavior.
   */
  project_revision?: number | null;
  /**
   * The Agent's current Session Activity (#3804): a fourth, independent
   * dimension. Absent means the Agent has not reported a level (legacy or not
   * reconciled yet) and must render as `unknown` — never `idle`. A level is
   * only currently verified while its Agent is online; offline/stale Agents
   * render `unknown` regardless of the last reported value.
   */
  activity?: SessionActivity | null;
  /**
   * Authoritative Coding Agent binding & activity projection (#5707), populated
   * in batch from `session_execution_projections` without N+1 provider scans.
   */
  coding_agent_binding?: SessionCodingAgentBindingProjection | null;
  last_activity: string; // ISO 8601 timestamp
}

/** The capability-reported work dimension of a Session (#3804). */
export interface SessionActivity {
  state: 'working' | 'idle' | 'unknown';
  /** Orthogonal to `state`; `working` + input required is one reading. */
  attention?: 'input_required' | null;
  /** The capability that contributed the aggregate level, when known. */
  capability_id?: string | null;
  /** When the Agent observed this level (Unix milliseconds). */
  observed_at_ms: number;
}

/**
 * Network category of an advertised agent address (mirrors the Rust
 * `NetworkType` enum). Used for UI labelling and ordering.
 */
export type NetworkType = 'lan' | 'vpn' | 'tunnel' | 'public' | 'custom';

/** Server's latest TCP reachability probe result for an address. */
export type AddressStatus = 'unknown' | 'reachable' | 'unreachable';

/**
 * A single candidate P2P endpoint with the server's probe status. Flattened
 * wire shape: address fields + status/rtt at the top level.
 */
export interface ProbedAddress {
  url: string; // Complete WebSocket URL (e.g. "ws://192.168.1.5:8080/ws")
  label?: string;
  network_type: NetworkType;
  priority: number;
  status: AddressStatus;
  rtt_ms?: number; // Last successful probe round-trip, milliseconds
  /**
   * Owner-approved HTTP(S) reachability probe endpoint for this ingress
   * (#4618). Additive: absent on a legacy peer, which the browser probes
   * through the bounded WS-upgrade compatibility path instead. When present
   * the browser GETs it (credentials omitted) and validates `Nession-Probe: v1`.
   */
  probe_url?: string | null;
}

/** Result of the client's own latency test against one address. */
export interface AddressLatency {
  url: string;
  /** Handshake RTT in ms, or null when the test failed/timed out. */
  latencyMs: number | null;
}

export interface AttachInfo {
  mode: 'p2p' | 'relay';
  session_id: string;
  session_name?: string;
  // For P2P mode:
  agent_address?: string; // Legacy single URL (first/tunnel-preferred address)
  p2p_preparation_safe?: boolean;
  /**
   * The resolved target Agent's durable token (#3440).
   *
   * Handed off only by an authenticated attach for this Agent, kept in runtime
   * memory, presented as the first `client.auth` frame and never placed in a
   * URL or browser storage. Relay mode omits it: the Server dials the Agent.
   */
  agent_token?: string;
  /** Full candidate list with probe status (issue #43). Empty for relay. */
  addresses?: ProbedAddress[];
  /**
   * The fixed column count the Server was released with (#2487).
   *
   * The terminal renders this width rather than its own embedded build value
   * when they differ, so a mixed release cannot draw a grid the Server does
   * not agree with. An existing Session's Agent reply is authoritative on top
   * of it.
   */
  terminal_cols?: number;
  /** The Web maximum CSS font size the Server was released with (#2487). */
  terminal_web_font_size?: number;
}

/**
 * Connection mode the user requests when attaching.
 * - 'auto': try P2P, fall back to relay (default)
 * - 'p2p': force direct agent connection (error if unavailable)
 * - 'relay': force proxy through the server
 */
export type AttachMode = 'auto' | 'p2p' | 'relay';

export interface AuthResponse {
  status: 'success' | 'failed';
  message: string;
  client_id?: string;
}

export interface AgentsListResponse {
  agents: Agent[];
}

export interface SessionsListResponse {
  sessions: Session[];
  /** Agents that did not answer a force refresh, so their sessions above may
   *  be out of date. Absent on non-force requests. */
  stale_agents?: string[];
}

export interface CreateSessionResponse {
  success: boolean;
  session_id?: string;
  /** Durable tmux incarnation id (`@nession_instance_id`), present on success (#4081, #2541). */
  instance_id?: string | null;
  /** The Project membership committed with this create, when one was named. */
  project_id?: string | null;
  error?: string;
}

/** `server.session.project.set` (#3082): associate, change or remove. */
export interface SessionProjectBindingResponse {
  success: boolean;
  project_id?: string | null;
  /**
   * The committed revision on success, or the current revision on a
   * `conflict` so the caller can guard an intentional retry (#4234).
   */
  revision?: number;
  error?: string;
  /** `invalid`, `unauthorized`, `conflict`, `not_found` or `unavailable`. */
  error_kind?: string;
}

export interface KillSessionResponse {
  success: boolean;
  error?: string;
}

// Domain-specific types have been moved to their respective component folders.
// Re-exported here for backward compatibility.
export type {
  EnvSource,
  EnvFileInfo,
  EnvFileRef,
  EnvListResponse,
  EnvGetResponse,
  EnvWriteResponse,
  EnvDeleteResponse,
  ActiveEnvFile,
  SessionEnvActiveResponse,
  SessionEnvResponse,
  SessionEnvQueryResponse,
} from '@/capabilities/env';

/** Server info returned by client.server.info. */
export interface ServerInfo {
  version: string;
  image_tag?: string;
  uptime_seconds: number;
  agent_count: number;
  online_agent_count: number;
  session_count: number;
  /** ISO 8601 timestamp when the binary was built. */
  build_time?: string;
  /**
   * What the server serves (`#678`).
   *
   * The Server is a provider like any other — it answers `session.attach`,
   * `env.*`, `agent.register` — and this is where it says so, on the call a
   * client already makes to ask what this server is. `null`/absent is a server
   * that did not say, which is a different claim from an empty set.
   *
   * Same shape as an agent's `protocols`, deliberately: one manifest type for
   * every peer, so resolving against the server is not a second mechanism.
   */
  protocols?: ProtocolManifest | null;
}

/**
 * Attach lifecycle status of the local terminal connection.
 *
 * Lives here rather than beside the runtime that acts on it, because the state
 * atoms read it too and they sat in `atoms/`, which was the `shared` layer and
 * may not import `core`. `src/types.ts` is the documented home for core types,
 * and it sits outside the layer directories, so both sides can name it (#783).
 *
 * The actors have since moved — the readers are `product/session/state` and
 * `product/terminal/state` now, not `atoms/` — but the type stays here: it is a
 * root type by the rule above, and `platform/terminal-runtime` names it too.
 */
export type TerminalStatus =
  | 'idle'
  | 'connecting'
  | 'connected'
  | 'attached'
  | 'reconnecting'
  | 'failed';
