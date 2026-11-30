import { ProtocolDirectory } from '@/platform/protocol';
import type { ConnectionState, PluginSurface, SocketMessage } from '@/platform/socket/types';
import { WIRE as ENV_LIST_WIRE } from '@/generated/protocol/core/server-env-list/v1';
import { WIRE as ENV_GET_WIRE } from '@/generated/protocol/core/server-env-get/v1';
import { WIRE as ENV_WRITE_WIRE } from '@/generated/protocol/core/server-env-write/v1';
import { WIRE as ENV_DELETE_WIRE } from '@/generated/protocol/core/server-env-delete/v1';
import { WIRE as SESSION_ENV_ACTIVE_WIRE } from '@/generated/protocol/core/server-session-env-active/v1';
import { WIRE as SESSION_ENV_APPLY_WIRE } from '@/generated/protocol/core/server-session-env-apply/v1';
import { WIRE as SESSION_ENV_UNSET_WIRE } from '@/generated/protocol/core/server-session-env-unset/v1';
import { WIRE as SESSION_ENV_BINDING_GET_WIRE } from '@/generated/protocol/core/server-session-env-binding-get/v1';
import { WIRE as SESSION_ENV_BINDING_SET_WIRE } from '@/generated/protocol/core/server-session-env-binding-set/v1';
import { WIRE as SESSION_ENV_BINDING_REAPPLY_WIRE } from '@/generated/protocol/core/server-session-env-binding-reapply/v1';
import { WIRE as SESSION_ENV_EFFECTIVE_GET_WIRE } from '@/generated/protocol/core/server-session-env-effective-get/v1';
import {
  envApi,
  type ActiveEnvFile,
  type EnvChangedEvent,
  type EnvFileInfo,
  type EnvFileRef,
  type EnvGetResponse,
  type EnvWriteResponse,
  type SessionEnvBindingResponse,
  type SessionEnvBindingState,
  type SessionEnvChangedEvent,
  type SessionEnvEffectiveResponse,
} from '@/capabilities/env';

/**
 * A canned `server.env.*` / `server.session.env.*` backend for integration
 * tests of the Environment surfaces.
 *
 * This installs a stub `PluginSurface` on the REAL `envApi` singleton instead
 * of `vi.mock`-ing the capability barrel, because the barrel mock is circular
 * here: the barrel creates the singleton and re-exports the hooks, the hooks
 * import the singleton back from the barrel, and a
 * `vi.mock('@/capabilities/env', importOriginal-spread)` factory evaluates the
 * real hook modules while the factory is still running — which binds the REAL
 * singleton inside those modules. The symptom is the navigator rendering "env
 * feature is not connected" despite the mock. Hook-level tests avoid the cycle
 * because they enter through the hook's deep path, so the mock factory
 * completes before any real hook module evaluates. Layout tests enter through
 * the barrel itself, so they cannot. Installing a surface on the real
 * singleton (the same move `fixtureGitSurface` makes for the fixture route)
 * has no cycle at all.
 *
 * Answers route on the generated WIRE constants, so a renamed wire fails the
 * build rather than silently falling into the reject branch.
 */
export interface EnvStubRequest {
  type: string;
  payload: Record<string, unknown>;
}

export interface EnvStub {
  /** Every request the surfaces sent, in order (for assertions). */
  readonly requests: EnvStubRequest[];
  setFiles(files: EnvFileInfo[]): void;
  setFile(response: EnvGetResponse): void;
  setWrite(response: EnvWriteResponse): void;
  setActiveSessionFiles(active: ActiveEnvFile[]): void;
  setBinding(response: SessionEnvBindingResponse): void;
  setEffective(response: SessionEnvEffectiveResponse): void;
  /** Deliver an identity-only profile invalidation like the Server would. */
  emitProfileChanged(event: EnvChangedEvent): void;
  /** Deliver a convergence invalidation for one Session. */
  emitSessionChanged(event: SessionEnvChangedEvent): void;
  /** Change the physical connection state reported to the capability. */
  setConnectionState(state: ConnectionState): void;
  /** Detach the stub — call in `afterEach` so the singleton goes back to unbound. */
  teardown(): void;
}

export function stubEnvApi(): EnvStub {
  const requests: EnvStubRequest[] = [];
  let files: EnvFileInfo[] = [];
  let getResponse: EnvGetResponse = { success: true, content: '', in_use_by: [] };
  let writeResponse: EnvWriteResponse = { success: true };
  let active: ActiveEnvFile[] = [];
  let bindingResponse: SessionEnvBindingResponse = {
    success: true,
    binding: {
      session_id: 's1',
      desired_revision: 0,
      desired_profiles: [],
    },
    warnings: [],
  };
  let effectiveResponse: SessionEnvEffectiveResponse = {
    session_id: 's1',
    success: true,
    effective: {
      bound: true,
      applied_revision: 0,
      observed_at: 0,
      status: 'in_sync',
      keys: [],
    },
  };
  let connectionState: ConnectionState = 'connected';
  const subscriptions = new Map<string, Set<(payload: unknown, raw: SocketMessage) => void>>();
  const connectionListeners = new Set<(state: ConnectionState) => void>();

  const simulate = (
    refs: EnvFileRef[],
    revision: number,
  ): SessionEnvBindingState => ({
    session_id: bindingResponse.binding?.session_id ?? 's1',
    desired_revision: revision,
    desired_profiles: refs.map((profile) => ({
      profile,
      phase: 'attach',
      content_hash: null,
      outdated: false,
    })),
    observed: {
      applied_revision: revision,
      status: refs.length === 0 ? 'in_sync' : 'pending_shell',
      profiles: refs,
      managed_keys: [],
      shell: 'bash',
      shell_revision: refs.length === 0 ? revision : null,
      last_error: null,
    },
  });

  const surface: PluginSurface = {
    get connectionState() {
      return connectionState;
    },
    protocols: new ProtocolDirectory(),
    request<T>(type: string, payload: Record<string, unknown>): Promise<T> {
      requests.push({ type, payload });
      if (type === ENV_LIST_WIRE) {
        return Promise.resolve({ files } as T);
      }
      if (type === ENV_GET_WIRE) {
        return Promise.resolve(getResponse as T);
      }
      if (type === ENV_WRITE_WIRE) {
        return Promise.resolve(writeResponse as T);
      }
      if (type === ENV_DELETE_WIRE) {
        return Promise.resolve({ success: true } as T);
      }
      if (type === SESSION_ENV_ACTIVE_WIRE) {
        return Promise.resolve({ active } as T);
      }
      if (type === SESSION_ENV_BINDING_GET_WIRE) {
        return Promise.resolve(bindingResponse as T);
      }
      if (type === SESSION_ENV_EFFECTIVE_GET_WIRE) {
        return Promise.resolve({
          ...effectiveResponse,
          session_id:
            typeof payload.session_id === 'string'
              ? payload.session_id
              : effectiveResponse.session_id,
        } as T);
      }
      if (type === SESSION_ENV_BINDING_SET_WIRE) {
        const refs = (payload.profiles as EnvFileRef[] | undefined) ?? [];
        const current = bindingResponse.binding?.desired_revision ?? 0;
        bindingResponse = {
          success: true,
          binding: simulate(refs, refs.length === 0 ? 0 : current + 1),
          warnings: [],
        };
        return Promise.resolve(bindingResponse as T);
      }
      if (type === SESSION_ENV_BINDING_REAPPLY_WIRE) {
        const current = bindingResponse.binding;
        const refs = (current?.desired_profiles ?? []).map(
          (entry) => entry.profile,
        );
        bindingResponse = {
          success: true,
          binding: simulate(
            refs,
            (current?.desired_revision ?? 0) + 1,
          ),
          warnings: [],
        };
        return Promise.resolve(bindingResponse as T);
      }
      if (type === SESSION_ENV_APPLY_WIRE || type === SESSION_ENV_UNSET_WIRE) {
        return Promise.resolve({ success: true } as T);
      }
      return Promise.reject(new Error(`env stub does not answer ${type}`));
    },
    send(): void {},
    subscribe(type: string, handler: (payload: unknown, raw: SocketMessage) => void): () => void {
      const handlers = subscriptions.get(type) ?? new Set();
      handlers.add(handler);
      subscriptions.set(type, handlers);
      return () => {
        handlers.delete(handler);
      };
    },
    onBinary(): () => void {
      return () => {};
    },
    waitForConnection(): Promise<void> {
      return Promise.resolve();
    },
    onConnectionStateChange(handler: (state: ConnectionState) => void): () => void {
      connectionListeners.add(handler);
      return () => {
        connectionListeners.delete(handler);
      };
    },
  };

  const release = envApi.install(surface);
  return {
    requests,
    setFiles(next) {
      files = next;
    },
    setFile(next) {
      getResponse = next;
    },
    setWrite(next) {
      writeResponse = next;
    },
    setActiveSessionFiles(next) {
      active = next;
    },
    setBinding(next) {
      bindingResponse = next;
    },
    setEffective(next) {
      effectiveResponse = next;
    },
    emitProfileChanged(event) {
      for (const handler of subscriptions.get('server.env.changed') ?? []) {
        handler(event, {
          msg_type: 'server.env.changed',
          id: '',
          timestamp: Date.now(),
          payload: event,
        });
      }
    },
    emitSessionChanged(event) {
      for (const handler of subscriptions.get('server.session.env.changed') ?? []) {
        handler(event, {
          msg_type: 'server.session.env.changed',
          id: '',
          timestamp: Date.now(),
          payload: event,
        });
      }
    },
    setConnectionState(state) {
      connectionState = state;
      for (const handler of connectionListeners) {
        handler(state);
      }
    },
    teardown: release,
  };
}
