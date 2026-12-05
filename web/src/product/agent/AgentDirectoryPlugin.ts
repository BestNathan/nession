import {
  WIRE,
  type DirectoryErrorKind,
  type DirectoryListResponse,
  type FileEntry,
} from '@/generated/protocol/core/server-agent-directory-list/v1';
import { RequestTimeoutError } from '@/platform/socket';
import type { PluginSurface, TransportPlugin } from '@/platform/socket/types';

/** A bounded directory answer from one explicitly named Agent. */
export interface AgentDirectoryListing {
  /** Canonical absolute directory the Agent listed. */
  path: string;
  /** Immediate child directories only. */
  entries: FileEntry[];
  /** The Agent stopped before the directory ended. */
  truncated: boolean;
}

/**
 * A directory request that did not produce a listing.
 *
 * `kind` is the shared contract vocabulary, not a transport-specific string:
 * callers decide save gating from `not_found`/`not_a_directory`/
 * `permission_denied` versus the explicitly unverified `offline`/`unsupported`/
 * `timeout`/`failed`.
 */
export class AgentDirectoryError extends Error {
  constructor(
    readonly kind: DirectoryErrorKind,
    message: string,
  ) {
    super(message);
    this.name = 'AgentDirectoryError';
  }
}

/**
 * Agent directory transport — `server.agent.directory.list` (#4869).
 *
 * This is a transport plugin, not a Product Capability: it has no presence and
 * no UI. The Server owns routing and the Agent owns the filesystem read. The
 * plugin only exposes the typed list operation and the connection identity a
 * caller fences its requests with.
 */
export class AgentDirectoryPlugin implements TransportPlugin {
  readonly name = 'agent-directory';

  private connection: PluginSurface | null = null;
  private generation = 0;
  private releaseStateListener: (() => void) | null = null;
  private readonly connectionListeners = new Set<() => void>();

  install(connection: PluginSurface): () => void {
    const generation = ++this.generation;
    this.releaseStateListener?.();
    this.connection = connection;
    // A physical reconnect keeps the service and plugin installed. Callers
    // still have to drop in-flight picker state, so surface the transport's own
    // state transitions through the same change signal.
    this.releaseStateListener = connection.onConnectionStateChange(() => {
      for (const listener of this.connectionListeners) {
        listener();
      }
    });
    for (const listener of this.connectionListeners) {
      listener();
    }
    return () => {
      if (this.generation === generation && this.connection === connection) {
        this.releaseStateListener?.();
        this.releaseStateListener = null;
        this.connection = null;
        for (const listener of this.connectionListeners) {
          listener();
        }
      }
    };
  }

  /** Opaque identity of the installed transport, `0` when unbound. */
  connectionRevision(): number {
    return this.connection ? this.generation : 0;
  }

  /**
   * Identity of the transport *and* the physical socket.
   *
   * A reconnect may keep the service and plugin instance while replacing the
   * socket. Callers capture this before a request and compare it after, so a
   * reply that crossed a reconnect cannot settle a newer picker state.
   */
  connectionKey(): string {
    return `${this.connectionRevision()}:${this.connection?.physicalGeneration ?? 0}`;
  }

  onConnectionChange(listener: () => void): () => void {
    this.connectionListeners.add(listener);
    return () => {
      this.connectionListeners.delete(listener);
    };
  }

  /**
   * List immediate child directories on exactly `agentId`.
   *
   * There is no fallback: an unbound transport, a disconnected Server, an
   * offline Agent, an unsupported Agent and a timeout all reject with their own
   * `kind`. An empty `path` asks the Agent for its configured file root.
   */
  async listDirectories(
    agentId: string,
    path: string,
    limit?: number,
  ): Promise<AgentDirectoryListing> {
    const connection = this.connection;
    if (!connection) {
      throw new AgentDirectoryError('offline', 'Agent directory transport is not connected');
    }
    let response: DirectoryListResponse;
    try {
      response = await connection.request<DirectoryListResponse>(
        WIRE,
        {
          agent_id: agentId,
          path,
          ...(limit === undefined ? {} : { limit }),
        },
        // The Server's own deadline is 10s. Reaching the browser deadline first
        // would hide the Server's `timeout` answer behind a local rejection.
        { timeoutMs: 12_000 },
      );
    } catch (cause) {
      if (cause instanceof RequestTimeoutError) {
        throw new AgentDirectoryError('timeout', 'The Agent did not answer in time');
      }
      const message = cause instanceof Error ? cause.message : String(cause);
      if (/connect|closed|socket|not connected/i.test(message)) {
        throw new AgentDirectoryError('offline', message);
      }
      throw new AgentDirectoryError('failed', message || 'Directory could not be listed');
    }
    if (!response.success) {
      throw new AgentDirectoryError(
        response.error_kind ?? 'failed',
        response.error ?? 'Agent could not list the directory',
      );
    }
    if (!response.path) {
      throw new AgentDirectoryError('failed', 'Agent did not return the directory it listed');
    }
    return {
      path: response.path,
      entries: response.entries,
      truncated: response.truncated,
    };
  }
}

/** App-level singleton — one binding per WebSocketService lifetime. */
export const agentDirectoryApi = new AgentDirectoryPlugin();
