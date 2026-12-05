import {
  WIRE as CONTEXT_WIRE,
  type SandboxActionResult,
  type SandboxContextResponse,
  type SandboxImageSelection,
  type SandboxPolicyDraft,
  type SandboxPreflightResult,
} from '@/generated/protocol/core/server-session-sandbox-context/v1';
import { WIRE as ENTER_WIRE } from '@/generated/protocol/core/server-session-sandbox-enter/v1';
import { WIRE as FOCUS_WIRE } from '@/generated/protocol/core/server-session-sandbox-focus/v1';
import { WIRE as PREFLIGHT_WIRE } from '@/generated/protocol/core/server-session-sandbox-preflight/v1';
import {
  WIRE as IMAGE_PREPARE_WIRE,
  type SandboxImagePrepareIntent,
  type SandboxImagePrepareResponse,
} from '@/generated/protocol/core/server-session-sandbox-image-prepare/v1';
import { WIRE as RETURN_WIRE } from '@/generated/protocol/core/server-session-sandbox-return-to-native/v1';
import {
  WIRE as IMAGE_MOUNT_WIRE,
  type SessionImageMountResponse,
} from '@/generated/protocol/core/server-session-image-mount/v1';
import {
  WIRE as IMAGE_UNMOUNT_WIRE,
  type SessionImageUnmountResponse,
} from '@/generated/protocol/core/server-session-image-unmount/v1';
import {
  WIRE as IMAGE_MOUNTS_WIRE,
  type SessionImageMountsResponse,
} from '@/generated/protocol/core/server-session-image-mounts/v1';

import type { PluginSurface, TransportPlugin } from '@/platform/socket/types';

/**
 * Sandbox capability (#3124) — the context read, preflight, Enter and the two
 * focus transitions. Wire strings come from the generated bindings, so one
 * that drifts from the Rust contract fails the build; consumers use the typed
 * methods and never spell a wire themselves.
 *
 * The plugin has no presence: it is a transport adapter. Whether Sandbox
 * appears at all is the Product Capability layer's decision.
 */
export class SandboxPlugin implements TransportPlugin {
  readonly name = 'sandbox';

  private connection: PluginSurface | null = null;
  private generation = 0;

  /** Bind to a connection; a later install replaces an earlier one. */
  install(connection: PluginSurface): () => void {
    const generation = ++this.generation;
    this.connection = connection;
    return () => {
      if (this.generation === generation && this.connection === connection) {
        this.connection = null;
      }
    };
  }

  /** The active Pane's authenticated context for one Session. */
  async context(
    sessionId: string,
    cacheDigests: readonly string[] = [],
  ): Promise<SandboxContextResponse> {
    return this.requireConnection().request<SandboxContextResponse>(CONTEXT_WIRE, {
      session_id: sessionId,
      cache_digests: [...cacheDigests],
    });
  }

  /**
   * Per-digest Agent cache observations. This reuses the context wire so the
   * Agent answers with the same authenticated Session identity; it does not
   * create a second cache-status protocol.
   */
  async imageCacheStatuses(
    sessionId: string,
    cacheDigests: readonly string[],
  ): Promise<SandboxContextResponse['cache_statuses']> {
    const response = await this.context(sessionId, cacheDigests);
    if (!response.success) {
      throw new Error(response.error ?? 'Agent image cache status is unavailable');
    }
    return response.cache_statuses;
  }

  /**
   * Measured per-digest transfer observations (#3412): phase, downloaded and
   * total bytes, activity and a bounded detail. A partial download is never
   * reported as verified or mount-ready.
   */
  async imageCacheObservations(
    sessionId: string,
    cacheDigests: readonly string[],
  ): Promise<SandboxContextResponse['cache_observations']> {
    const response = await this.context(sessionId, cacheDigests);
    if (!response.success) {
      throw new Error(response.error ?? 'Agent image cache progress is unavailable');
    }
    return response.cache_observations;
  }

  /**
   * One explicit, user-authorized prepare/resume/retry of one Image identity
   * in the current Session Agent's cache (#3796).
   *
   * The response is the Agent's authoritative aggregate observation for the
   * identity's required closure. An observation-only read never reaches this
   * method: the user chooses the intent.
   */
  async imagePrepare(
    sessionId: string,
    digest: string,
    intent: SandboxImagePrepareIntent,
  ): Promise<SandboxImagePrepareResponse> {
    return this.requireConnection().request<SandboxImagePrepareResponse>(
      IMAGE_PREPARE_WIRE,
      { session_id: sessionId, digest, intent },
    );
  }

  /** Validate one draft against the exact context generation. */
  async preflight(request: {
    sessionId: string;
    generation: string;
    probeGeneration: string;
    policy: SandboxPolicyDraft;
    images?: readonly SandboxImageSelection[];
    workingDir: string;
  }): Promise<SandboxPreflightResult> {
    return this.requireConnection().request<SandboxPreflightResult>(PREFLIGHT_WIRE, {
      session_id: request.sessionId,
      generation: request.generation,
      probe_generation: request.probeGeneration,
      policy: request.policy,
      images: request.images ? [...request.images] : [],
      working_dir: request.workingDir,
    });
  }

  /**
   * The one explicit Enter. `enterId` is the client's idempotency key: a
   * repeated delivery of the same attempt replays its outcome on the Agent
   * instead of launching a second Pane.
   */
  async enter(request: {
    sessionId: string;
    generation: string;
    probeGeneration: string;
    enterId: string;
    policy: SandboxPolicyDraft;
    images?: readonly SandboxImageSelection[];
    workingDir: string;
  }): Promise<SandboxActionResult> {
    return this.requireConnection().request<SandboxActionResult>(ENTER_WIRE, {
      session_id: request.sessionId,
      generation: request.generation,
      probe_generation: request.probeGeneration,
      enter_id: request.enterId,
      policy: request.policy,
      images: request.images ? [...request.images] : [],
      working_dir: request.workingDir,
    });
  }

  /** Focus the preserved Native Pane; the Sandbox execution keeps running. */
  async returnToNative(sessionId: string): Promise<SandboxActionResult> {
    return this.requireConnection().request<SandboxActionResult>(RETURN_WIRE, {
      session_id: sessionId,
    });
  }

  /** Focus an existing, tracked Sandbox Pane of the Session. */
  async focus(sessionId: string, paneId: string): Promise<SandboxActionResult> {
    return this.requireConnection().request<SandboxActionResult>(FOCUS_WIRE, {
      session_id: sessionId,
      pane_id: paneId,
    });
  }

  /**
   * Read-only Session-scoped observation of actual Image usages across manual
   * mounts, Sandbox executions, and Image-backed capabilities (#4887).
   */
  async sessionImageMounts(
    sessionId: string,
    expectedInstanceId?: string,
  ): Promise<SessionImageMountsResponse> {
    return this.requireConnection().request<SessionImageMountsResponse>(IMAGE_MOUNTS_WIRE, {
      session_id: sessionId,
      ...(expectedInstanceId ? { expected_instance_id: expectedInstanceId } : {}),
    });
  }

  /**
   * Temporarily expose an authorized EROFS Image as a read-only local
   * directory for the exact Session incarnation (#4887).
   */
  async sessionImageMount(request: {
    sessionId: string;
    expectedInstanceId: string;
    requestId: string;
    imageDigest: string;
    alias?: string;
  }): Promise<SessionImageMountResponse> {
    return this.requireConnection().request<SessionImageMountResponse>(IMAGE_MOUNT_WIRE, {
      session_id: request.sessionId,
      expected_instance_id: request.expectedInstanceId,
      request_id: request.requestId,
      image_digest: request.imageDigest,
      ...(request.alias?.trim() ? { alias: request.alias.trim() } : {}),
    });
  }

  /**
   * Release one manual EROFS Image lease owned by the exact Session
   * incarnation (#4887).
   */
  async sessionImageUnmount(request: {
    sessionId: string;
    expectedInstanceId: string;
    mountId: string;
  }): Promise<SessionImageUnmountResponse> {
    return this.requireConnection().request<SessionImageUnmountResponse>(IMAGE_UNMOUNT_WIRE, {
      session_id: request.sessionId,
      expected_instance_id: request.expectedInstanceId,
      mount_id: request.mountId,
    });
  }

  private requireConnection(): PluginSurface {
    if (!this.connection) {
      throw new Error('sandbox capability is not connected');
    }
    return this.connection;
  }
}

/** App-level singleton — one capability binding per WebSocketService lifetime. */
export const sandboxApi = new SandboxPlugin();
