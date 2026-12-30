import { WIRE as SESSION_ATTACH_WIRE } from '@/generated/protocol/core/server-session-attach/v1';
import { WIRE as SESSION_CAPTURE_PREVIEW_WIRE } from '@/generated/protocol/core/server-session-capture-preview/v1';
import {
  WIRE as SESSION_PROCESSES_WIRE,
  type ProcessSnapshot,
} from '@/generated/protocol/core/server-session-processes/v1';
import {
  WIRE as SESSION_CREATE_WIRE,
  type ClientManagedCreate,
  type EnvSelectionMode,
  type SessionCheckoutIntent,
} from '@/generated/protocol/core/server-session-create/v1';
import { WIRE as SESSION_KILL_WIRE } from '@/generated/protocol/core/server-session-kill/v1';
import { WIRE as SESSION_LIST_WIRE } from '@/generated/protocol/core/server-session-list/v1';
import {
  WIRE as SESSION_METADATA_GET_WIRE,
  type SessionMetadataResponse,
} from '@/generated/protocol/core/server-session-metadata-get/v1';
import { WIRE as SESSION_METADATA_UPDATE_WIRE } from '@/generated/protocol/core/server-session-metadata-update/v1';
import { WIRE as SESSION_PROJECT_SET_WIRE } from '@/generated/protocol/core/server-session-project-set/v1';
import {
  WIRE as SESSION_EVENT_LIST_WIRE,
  type ClientSessionEventListPayload,
  type ClientSessionEventListResponse,
} from '@/generated/protocol/core/server-session-event-list/v1';
import {
  WIRE as SESSION_ATTENTION_ACT_WIRE,
  type ClientSessionAttentionActPayload,
  type ClientSessionAttentionActResponse,
} from '@/generated/protocol/core/server-session-attention-act/v1';
import type { TransportPlugin, PluginSurface } from '@/platform/socket/types';
import type {
  AttachInfo,
  CreateSessionResponse,
  EnvFileRef,
  KillSessionResponse,
  Session,
  SessionMetadataInput,
  SessionProjectBindingResponse,
  SessionsListResponse,
} from './types';

type SessionsCallback = (sessions: Session[]) => void;

/** One registration, tagged with the install generation that created it. */
interface GenerationEntry<T> {
  cb: T;
  generation: number;
}

/**
 * sessions capability — `server.session.list` / `server.session.create|kill|
 * attach|capture-preview` plus the two change notifications that keep the UI's
 * session list fresh. The wire strings are the generated bindings; the typed
 * API is what consumers import (module singleton in index.ts).
 */
export class SessionsPlugin implements TransportPlugin {
  readonly name = 'sessions';

  private connection: PluginSurface | null = null;
  private generation = 0;
  private callbacks = new Set<GenerationEntry<SessionsCallback>>();
  private connectionListeners = new Set<() => void>();

  /**
   * Bind the plugin to a connection. A later install replaces an earlier
   * binding (same instance, new surface — StrictMode remount).
   *
   * Registration lifecycle contract: every onSessionsChanged subscription is
   * tagged with the generation of the install that registered it. The
   * returned teardown releases generation G:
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
      // `<emitter>.<subject>.<event>` — the server pushes this, so the server
      // is the first segment. It used to be `sessions.changed`, with no
      // emitter at all; see `AgentsPlugin`'s subscription for what that cost.
      connection.subscribe('server.sessions.changed', (payload) => {
        const sessions = (payload as { sessions?: Session[] })?.sessions;
        if (sessions) {
          this.notify(sessions);
        }
      }),
      // The list's own wire, so a message of this type that is *not* a pending
      // reply still reaches consumers. It used to be a hand-written name that
      // nothing sent — the same name the request does not use, which is how a
      // subscription stops firing without anyone noticing.
      connection.subscribe(SESSION_LIST_WIRE, (payload) => {
        const sessions = (payload as { sessions?: Session[] })?.sessions;
        if (sessions) {
          this.notify(sessions);
        }
      }),
    ];

    // A (re)installed surface is a new transport generation. Views that hold
    // an on-demand snapshot — not a subscription — use this to re-ask after a
    // reconnect instead of rendering a request that died with the old socket.
    for (const listener of this.connectionListeners) {
      listener();
    }

    return () => {
      for (const unsub of unsubs) {
        unsub();
      }
      if (this.generation === generation && this.connection === connection) {
        this.connection = null;
        // Current release — no newer binding exists, so every remaining
        // registration belongs to this release. Drop them all.
        this.callbacks.clear();
        for (const listener of this.connectionListeners) {
          listener();
        }
      } else {
        // Stale release — a newer binding is active. Drop only the
        // registrations this release created; never touch newer ones.
        this.dropGeneration(generation);
      }
    };
  }

  /**
   * Opaque identity of the installed transport, `0` when unbound.
   *
   * It changes on every install, so a consumer can tell "the request I sent
   * belonged to the previous socket" from "the server answered this socket".
   */
  connectionRevision(): number {
    return this.connection ? this.generation : 0;
  }

  /** Subscribe to transport install/teardown; returns the unsubscribe. */
  onConnectionChange(listener: () => void): () => void {
    this.connectionListeners.add(listener);
    return () => {
      this.connectionListeners.delete(listener);
    };
  }

  /**
   * Fetch sessions and return the full response, including `stale_agents`.
   *
   * With `force: true` the server queries every online agent for its live
   * tmux state before answering, so the list is strongly consistent rather
   * than whatever the last watcher poll left in the registry. Agents that
   * fail to answer are named in `stale_agents` — their sessions are still
   * returned, but may be out of date.
   */
  async fetchSessions(
    opts: { agentId?: string; force?: boolean } = {},
  ): Promise<SessionsListResponse> {
    const payload: Record<string, unknown> = {};
    if (opts.agentId) {
      payload.agent_id = opts.agentId;
    }
    if (opts.force) {
      payload.force = true;
    }
    const response = await this.requireConnection().request<SessionsListResponse>(
      SESSION_LIST_WIRE,
      payload,
    );
    return { sessions: response.sessions, stale_agents: response.stale_agents ?? [] };
  }

  /** Fetch sessions for all agents (or one agent) as a bare list. */
  async listSessions(agentId?: string): Promise<Session[]> {
    const response = await this.fetchSessions({ agentId });
    return response.sessions;
  }

  /**
   * Read one Session's user-owned metadata (#2789).
   *
   * The Agent is the writer; the Server authorizes and routes. A refusal is a
   * typed `SessionMetadataResponse` with `error_kind`, not a thrown request
   * timeout — the view renders the kind, so an offline Agent is not mistaken
   * for a missing Session.
   */
  async getMetadata(sessionId: string): Promise<SessionMetadataResponse> {
    return this.requireConnection().request<SessionMetadataResponse>(
      SESSION_METADATA_GET_WIRE,
      { session_id: sessionId },
    );
  }

  /**
   * Replace the user-owned fields for the incarnation and revision the caller read.
   *
   * `expectedRevision` 0 is the first save on a legacy Session; a stale value
   * comes back with `error_kind: 'conflict'` and leaves the stored metadata
   * untouched.
   */
  async updateMetadata(
    sessionId: string,
    input: SessionMetadataInput,
  ): Promise<SessionMetadataResponse> {
    return this.requireConnection().request<SessionMetadataResponse>(
      SESSION_METADATA_UPDATE_WIRE,
      {
        session_id: sessionId,
        title: input.title,
        description: input.description,
        tags: input.tags,
        expected_revision: input.expectedRevision,
        ...(input.expectedInstanceId ? { expected_instance_id: input.expectedInstanceId } : {}),
      },
    );
  }

  /**
   * Ask the server for attach information (server-side session attach;
   * distinct from the P2P `client.attach` used by the terminal runtime).
   */
  async requestAttach(
    sessionId: string,
    mode: 'p2p' | 'relay' = 'p2p',
    relayUrl?: string,
    timeoutMs?: number,
  ): Promise<AttachInfo> {
    const payload: Record<string, unknown> = {
      session_id: sessionId,
      preferred_mode: mode,
    };
    if (relayUrl) {
      payload.relay_url = relayUrl;
    }
    const connection = this.requireConnection();
    return timeoutMs === undefined
      ? connection.request<AttachInfo>(SESSION_ATTACH_WIRE, payload)
      : connection.request<AttachInfo>(SESSION_ATTACH_WIRE, payload, { timeoutMs });
  }

  /** Create a tmux session on an agent, optionally sourcing env files. */
  async createSession(
    agentId: string,
    name: string,
    envFiles: EnvFileRef[] = [],
    options: {
      workingDir?: string;
      projectId?: string;
      /**
       * Explicit create-time ENV intent (#3649). `inherit` resolves the
       * Project defaults; `replace` uses `envFiles` exactly, including empty.
       * Absent keeps the legacy inherit-on-empty behavior.
       */
      envSelectionMode?: EnvSelectionMode;
      /**
       * Managed EROFS creation (#3794). The Server resolves and authorizes
       * every named digest; the Web never sends a host path or a grant.
       */
      managed?: ClientManagedCreate;
      /**
       * Unified Project Location identity (`loc-<uuid>`, #5787).
       */
      locationId?: string;
      /**
       * Explicit Git checkout intent (`direct | new_worktree | attach_worktree`, #5787).
       */
      checkout?: SessionCheckoutIntent;
    } = {},
  ): Promise<CreateSessionResponse> {
    return this.requireConnection().request<CreateSessionResponse>(SESSION_CREATE_WIRE, {
      agent_id: agentId,
      name,
      env_files: envFiles,
      ...(options.workingDir ? { working_dir: options.workingDir } : {}),
      ...(options.projectId ? { project_id: options.projectId } : {}),
      ...(options.envSelectionMode
        ? { env_selection_mode: options.envSelectionMode }
        : {}),
      ...(options.managed ? { managed: options.managed } : {}),
      ...(options.locationId ? { location_id: options.locationId } : {}),
      ...(options.checkout ? { checkout: options.checkout } : {}),
    });
  }

  /**
   * Associate, change or remove one Session's Project membership (#3082).
   *
   * Membership is metadata only: the server never changes cwd, ENV, mounts or
   * the running process. `expected.revision` is the last revision the caller
   * observed and `expected.instanceId` the incarnation it read; both come from
   * the Session read model (#4234). Omit either only for a legacy Server that
   * does not report the token.
   */
  async setProjectBinding(
    sessionId: string,
    projectId: string | null,
    expected: { revision?: number; instanceId?: string | null } = {},
  ): Promise<SessionProjectBindingResponse> {
    return this.requireConnection().request<SessionProjectBindingResponse>(
      SESSION_PROJECT_SET_WIRE,
      {
        session_id: sessionId,
        project_id: projectId,
        ...(expected.revision === undefined
          ? {}
          : { expected_revision: expected.revision }),
        ...(expected.instanceId ? { expected_instance_id: expected.instanceId } : {}),
      },
    );
  }

  /**
   * Kill a tmux Session.
   *
   * `expectedInstanceId` is the incarnation the caller observed. A scoped
   * Session requires it (the Server refuses an unguarded externally
   * discovered Session); a legacy Session gains the guarded precondition when
   * it is supplied (#4302, #4601).
   */
  async killSession(
    sessionId: string,
    expectedInstanceId?: string | null,
  ): Promise<KillSessionResponse> {
    return this.requireConnection().request<KillSessionResponse>(SESSION_KILL_WIRE, {
      session_id: sessionId,
      ...(expectedInstanceId ? { expected_instance_id: expectedInstanceId } : {}),
    });
  }

  /**
   * Capture tmux session scrollback as ANSI text.
   * @param sessionId — "agentId:sessionName"
   * @param lines — number of lines to capture (must be > 0)
   * @returns object with decoded UTF-8 ANSI string and optional cols/rows (may
   *   be empty if session has no history)
   */
  async capturePreview(
    sessionId: string,
    lines: number,
  ): Promise<{ ansi: string; cols?: number; rows?: number }> {
    const connection = this.requireConnection();
    if (!Number.isInteger(lines) || lines <= 0) {
      throw new Error(`Invalid lines: ${lines}`);
    }
    const response = await connection.request<{
      ansi_b64?: string;
      cols?: number;
      rows?: number;
      error?: string;
    }>(SESSION_CAPTURE_PREVIEW_WIRE, { session_id: sessionId, lines });
    if (response.error) {
      throw new Error(response.error);
    }
    if (response.ansi_b64 === null || response.ansi_b64 === undefined) {
      throw new Error('Capture failed: no data returned');
    }
    const { decodeBase64Utf8 } = await import('@/shared/lib/encoding');
    return {
      ansi: decodeBase64Utf8(response.ansi_b64),
      cols: response.cols,
      rows: response.rows,
    };
  }

  /**
   * Fetch one Session's read-only process snapshot (`#2514`).
   *
   * The snapshot is an observation, not a live subscription: every call asks
   * the Agent again, and a refusal carries the Agent's own reason. `sessionId`
   * is `"agentId:sessionName"`, the same key the Session list uses.
   */
  async fetchProcessSnapshot(sessionId: string): Promise<ProcessSnapshot> {
    const response = await this.requireConnection().request<{
      snapshot?: ProcessSnapshot;
      status?: string;
      message?: string;
    }>(SESSION_PROCESSES_WIRE, { session_id: sessionId }, { timeoutMs: 20_000 });
    if (response.snapshot) {
      return response.snapshot;
    }
    throw new Error(response.message || 'Process snapshot unavailable');
  }

  /**
   * Bounded historical Session Event query and consistent open-attention /
   * execution snapshot (`server.session.event.list`, #5581 & #5658).
   */
  async listSessionEvents(
    payload: ClientSessionEventListPayload = { include_snapshot: true },
  ): Promise<ClientSessionEventListResponse> {
    return this.requireConnection().request<ClientSessionEventListResponse>(
      SESSION_EVENT_LIST_WIRE,
      payload,
    );
  }

  /**
   * Revision- and instance-fenced attention lifecycle action
   * (`server.session.attention.act`, #5658 SC-03 & SC-06).
   */
  async actOnSessionAttention(
    payload: ClientSessionAttentionActPayload,
  ): Promise<ClientSessionAttentionActResponse> {
    return this.requireConnection().request<ClientSessionAttentionActResponse>(
      SESSION_ATTENTION_ACT_WIRE,
      payload,
    );
  }

  /** Subscribe to session list changes (server push or list response). */
  onSessionsChanged(cb: SessionsCallback): () => void {
    const entry: GenerationEntry<SessionsCallback> = { cb, generation: this.generation };
    this.callbacks.add(entry);
    return () => {
      this.callbacks.delete(entry);
    };
  }

  private notify(sessions: Session[]): void {
    for (const entry of this.callbacks) {
      entry.cb(sessions);
    }
  }

  /** Drop the registrations made under one (now-released) install generation. */
  private dropGeneration(generation: number): void {
    for (const entry of this.callbacks) {
      if (entry.generation === generation) {
        this.callbacks.delete(entry);
      }
    }
  }

  private requireConnection(): PluginSurface {
    if (!this.connection) {
      throw new Error('sessions feature is not connected');
    }
    return this.connection;
  }
}
