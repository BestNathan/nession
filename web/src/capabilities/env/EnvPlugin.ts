import { WIRE as ENV_DELETE_WIRE } from '@/generated/protocol/core/server-env-delete/v1';
import { WIRE as ENV_GET_WIRE } from '@/generated/protocol/core/server-env-get/v1';
import { WIRE as ENV_LIST_WIRE } from '@/generated/protocol/core/server-env-list/v1';
import { WIRE as ENV_WRITE_WIRE } from '@/generated/protocol/core/server-env-write/v1';
import { WIRE as SESSION_ENV_ACTIVE_WIRE } from '@/generated/protocol/core/server-session-env-active/v1';
import { WIRE as SESSION_ENV_APPLY_WIRE } from '@/generated/protocol/core/server-session-env-apply/v1';
import { WIRE as SESSION_ENV_BINDING_GET_WIRE } from '@/generated/protocol/core/server-session-env-binding-get/v1';
import { WIRE as SESSION_ENV_BINDING_REAPPLY_WIRE } from '@/generated/protocol/core/server-session-env-binding-reapply/v1';
import { WIRE as SESSION_ENV_BINDING_SET_WIRE } from '@/generated/protocol/core/server-session-env-binding-set/v1';
import { WIRE as SESSION_ENV_EFFECTIVE_GET_WIRE } from '@/generated/protocol/core/server-session-env-effective-get/v1';
import { WIRE as SESSION_ENV_QUERY_WIRE } from '@/generated/protocol/core/server-session-env-query/v1';
import { WIRE as SESSION_ENV_UNSET_WIRE } from '@/generated/protocol/core/server-session-env-unset/v1';
import type {
  ConnectionState,
  TransportPlugin,
  PluginSurface,
} from '@/platform/socket/types';
import type {
  EnvChangedEvent,
  EnvDeleteResponse,
  EnvFileRef,
  EnvGetResponse,
  EnvListResponse,
  EnvWriteResponse,
  SessionEnvActiveResponse,
  SessionEnvBindingResponse,
  SessionEnvChangedEvent,
  SessionEnvEffectiveResponse,
  SessionEnvQueryResponse,
  SessionEnvResponse,
} from './types';

/** Notification wires this plugin consumes (#4711). Declared beside the
 *  generated operation wires it sends; neither carries content. */
const ENV_CHANGED_WIRE = 'server.env.changed';
const SESSION_ENV_CHANGED_WIRE = 'server.session.env.changed';

/**
 * env capability — `server.env.list|get|write|delete` plus the per-session
 * env-file operations `client.session.env.apply|unset|active|query`. The wire
 * strings are the generated bindings, so one that drifts from the Rust fails
 * the build; the typed API is what consumers import (module singleton in
 * index.ts).
 */
export class EnvPlugin implements TransportPlugin {
  readonly name = 'env';

  private connection: PluginSurface | null = null;
  private generation = 0;
  private profileListeners = new Set<(event: EnvChangedEvent) => void>();
  private sessionListeners = new Set<(event: SessionEnvChangedEvent) => void>();
  private connectionListeners = new Set<(state: ConnectionState) => void>();
  /** Bumped on every profile identity change; preview caches key on it. */
  private contentVersionValue = 0;

  /**
   * Bind the plugin to a connection. A later install replaces an earlier
   * binding (same instance, new surface — StrictMode remount); the returned
   * teardown is generation-guarded so a stale release can never detach the
   * newer binding.
   *
   * The two invalidation notifications are subscribed here, once per physical
   * install: they carry identities/versions only, so a client learns that a
   * re-read is due without the Server opening a second content channel.
   */
  install(connection: PluginSurface): () => void {
    const generation = ++this.generation;
    this.connection = connection;
    const unsubscribers = [
      connection.subscribe(ENV_CHANGED_WIRE, (payload) => {
        if (this.generation !== generation) {
          return;
        }
        const event = parseEnvChanged(payload);
        if (!event) {
          return;
        }
        this.publishProfileChange(event);
      }),
      connection.subscribe(SESSION_ENV_CHANGED_WIRE, (payload) => {
        if (this.generation !== generation) {
          return;
        }
        const event = parseSessionEnvChanged(payload);
        if (event) {
          this.emitSessionChange(event);
        }
      }),
      connection.onConnectionStateChange((state) => {
        if (this.generation !== generation) {
          return;
        }
        this.emitConnection(state);
      }),
    ];
    // A surface can be installed after a capability surface mounted (the
    // fixture route installs it in the shell, while a child hook may attach
    // first). Announce the now-known state so a controller that started
    // disabled re-enables and reads; the event is idempotent.
    this.emitConnection(connection.connectionState);
    return () => {
      if (this.generation === generation && this.connection === connection) {
        this.connection = null;
        this.emitConnection('disconnected');
        for (const unsubscribe of unsubscribers) {
          unsubscribe();
        }
      }
    };
  }

  /** Physical connection state, for surfaces that disable mutations offline. */
  get connectionState(): ConnectionState {
    return this.connection?.connectionState ?? 'disconnected';
  }

  /** A monotonically increasing profile-content generation. */
  get contentVersion(): number {
    return this.contentVersionValue;
  }

  subscribeProfileChanges(listener: (event: EnvChangedEvent) => void): () => void {
    this.profileListeners.add(listener);
    return () => {
      this.profileListeners.delete(listener);
    };
  }

  subscribeSessionChanges(listener: (event: SessionEnvChangedEvent) => void): () => void {
    this.sessionListeners.add(listener);
    return () => {
      this.sessionListeners.delete(listener);
    };
  }

  subscribeConnection(listener: (state: ConnectionState) => void): () => void {
    this.connectionListeners.add(listener);
    return () => {
      this.connectionListeners.delete(listener);
    };
  }

  /**
   * Report a profile change made by this client.
   *
   * The Server broadcasts the same identity to every authenticated client, so
   * this is a local fast path for surfaces whose mutation response returned
   * before the push (and for fixtures that do not run a Server). It carries no
   * content, and duplicate invalidations coalesce.
   */
  markProfileChanged(event: EnvChangedEvent): void {
    this.publishProfileChange(event);
  }

  private publishProfileChange(event: EnvChangedEvent): void {
    this.contentVersionValue += 1;
    for (const listener of this.profileListeners) {
      listener(event);
    }
  }

  private emitSessionChange(event: SessionEnvChangedEvent): void {
    for (const listener of this.sessionListeners) {
      listener(event);
    }
  }

  private emitConnection(state: ConnectionState): void {
    for (const listener of this.connectionListeners) {
      listener(state);
    }
  }

  /** List all environment-variable files visible to the server. */
  async listEnvFiles(): Promise<EnvListResponse> {
    return this.requireConnection().request<EnvListResponse>(ENV_LIST_WIRE, {});
  }

  /** Fetch a single env file's content and usage state. */
  async getEnvFile(ref: EnvFileRef): Promise<EnvGetResponse> {
    return this.requireConnection().request<EnvGetResponse>(ENV_GET_WIRE, {
      name: ref.name,
      source: ref.source,
      agent_id: ref.agent_id,
    });
  }

  /**
   * Write an env file. `overwrite: false` refuses when the file exists;
   * `force: true` overrides in-use protection.
   */
  async writeEnvFile(
    ref: EnvFileRef,
    content: string,
    overwrite: boolean,
    force = false,
  ): Promise<EnvWriteResponse> {
    return this.requireConnection().request<EnvWriteResponse>(ENV_WRITE_WIRE, {
      name: ref.name,
      source: ref.source,
      agent_id: ref.agent_id,
      content,
      overwrite,
      force,
    });
  }

  /** Delete an env file. */
  async deleteEnvFile(ref: EnvFileRef): Promise<EnvDeleteResponse> {
    return this.requireConnection().request<EnvDeleteResponse>(ENV_DELETE_WIRE, {
      name: ref.name,
      source: ref.source,
      agent_id: ref.agent_id,
    });
  }

  /** Source env files into a running session. */
  async applySessionEnv(
    sessionId: string,
    envFiles: EnvFileRef[],
  ): Promise<SessionEnvResponse> {
    return this.requireConnection().request<SessionEnvResponse>(SESSION_ENV_APPLY_WIRE, {
      session_id: sessionId,
      env_files: envFiles,
    });
  }

  /** Unset the variables a set of env files had sourced into a session. */
  async unsetSessionEnv(
    sessionId: string,
    envFiles: EnvFileRef[],
  ): Promise<SessionEnvResponse> {
    return this.requireConnection().request<SessionEnvResponse>(SESSION_ENV_UNSET_WIRE, {
      session_id: sessionId,
      env_files: envFiles,
    });
  }

  /**
   * Replace a Session's whole Environment Binding (#170).
   *
   * The canonical mutation: the ordered list is the complete desired selection,
   * and the server materializes it as one revision. An empty list clears the
   * binding. `expectedRevision` is the revision this client last read; the
   * server refuses a stale value with `revision_conflict` instead of silently
   * overwriting a concurrent writer.
   */
  async setSessionEnvBinding(
    sessionId: string,
    envFiles: EnvFileRef[],
    expectedRevision?: number,
  ): Promise<SessionEnvBindingResponse> {
    return this.requireConnection().request<SessionEnvBindingResponse>(
      SESSION_ENV_BINDING_SET_WIRE,
      {
        session_id: sessionId,
        profiles: envFiles,
        ...(expectedRevision === undefined ? {} : { expected_revision: expectedRevision }),
      },
    );
  }

  /** Read a Session's desired + observed Environment Binding state. */
  async getSessionEnvBinding(sessionId: string): Promise<SessionEnvBindingResponse> {
    return this.requireConnection().request<SessionEnvBindingResponse>(
      SESSION_ENV_BINDING_GET_WIRE,
      { session_id: sessionId },
    );
  }

  /**
   * Read what the Agent has actually applied to one Session (#4711).
   *
   * `includeValues` defaults to false. Even when true, the Agent returns a
   * value only for a key its operator explicitly allowlisted; the browser is
   * not the security boundary.
   */
  async getSessionEnvEffective(
    sessionId: string,
    includeValues = false,
  ): Promise<SessionEnvEffectiveResponse> {
    return this.requireConnection().request<SessionEnvEffectiveResponse>(
      SESSION_ENV_EFFECTIVE_GET_WIRE,
      { session_id: sessionId, include_values: includeValues },
    );
  }

  /**
   * Re-resolve the currently desired profiles at a new revision. This is the
   * only ordinary path that applies a profile edit to an existing Session.
   * `expectedRevision` has the same compare-and-swap meaning as `set`.
   */
  async reapplySessionEnvBinding(
    sessionId: string,
    expectedRevision?: number,
  ): Promise<SessionEnvBindingResponse> {
    return this.requireConnection().request<SessionEnvBindingResponse>(
      SESSION_ENV_BINDING_REAPPLY_WIRE,
      {
        session_id: sessionId,
        ...(expectedRevision === undefined ? {} : { expected_revision: expectedRevision }),
      },
    );
  }

  /** List the env files currently sourced into a session. */
  async getSessionEnvActive(sessionId: string): Promise<SessionEnvActiveResponse> {
    return this.requireConnection().request<SessionEnvActiveResponse>(
      SESSION_ENV_ACTIVE_WIRE,
      { session_id: sessionId },
    );
  }

  /** Query an agent's full env-file state for a session. */
  async queryAgentEnvState(sessionId: string): Promise<SessionEnvQueryResponse> {
    return this.requireConnection().request<SessionEnvQueryResponse>(
      SESSION_ENV_QUERY_WIRE,
      { session_id: sessionId },
    );
  }

  private requireConnection(): PluginSurface {
    if (!this.connection) {
      throw new Error('env feature is not connected');
    }
    return this.connection;
  }
}

function recordOf(payload: unknown): Record<string, unknown> | null {
  return typeof payload === 'object' && payload !== null
    ? (payload as Record<string, unknown>)
    : null;
}

function parseEnvChanged(payload: unknown): EnvChangedEvent | null {
  const record = recordOf(payload);
  const name = record?.name;
  const source = record?.source;
  if (typeof name !== 'string' || name === '' || (source !== 'server' && source !== 'agent')) {
    return null;
  }
  const agentId = record?.agent_id;
  return {
    name,
    source,
    agent_id: typeof agentId === 'string' ? agentId : null,
  };
}

function parseSessionEnvChanged(payload: unknown): SessionEnvChangedEvent | null {
  const record = recordOf(payload);
  const sessionId = record?.session_id;
  if (typeof sessionId !== 'string' || sessionId === '') {
    return null;
  }
  const version = (value: unknown) => (typeof value === 'number' ? value : null);
  const status = record?.status;
  return {
    session_id: sessionId,
    desired_revision: version(record?.desired_revision),
    observed_revision: version(record?.observed_revision),
    status: typeof status === 'string' ? status : null,
  };
}
