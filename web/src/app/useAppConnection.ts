import { useState, useEffect, useRef, useCallback } from 'react';
import { toast } from 'sonner';
import { WebSocketService } from '../platform/socket';
import type { ConnectionState, TransportDiagnostic, WebSocketServiceOptions } from '../platform/socket/types';
import type { AuthResponse } from '../types';
import { WIRE as AUTH_WIRE } from '@/generated/protocol/core/server-auth/v1';
import { agentDirectoryApi, agentsApi } from '@/product/agent';
import { sessionsApi } from '@/product/session';
import { serverApi } from '@/platform/server';
import { envApi } from '@/capabilities/env';
import { agyApi } from '@/capabilities/agy';
import { codingAgentApi } from '@/capabilities/coding-agent';
import { claudeCodeApi } from '@/capabilities/claude-code';
import { commandsApi } from '@/capabilities/commands';
import { sandboxApi, workspaceApi } from '@/capabilities/sandbox';
import { timersApi } from '@/capabilities/timers';
import { workApi } from '@/capabilities/work';
import { workersApi } from '@/capabilities/workers';
import { telemetryApi } from '@/capabilities/telemetry';
import { mcpConfigApi, skillsApi } from '@/capabilities/ai-resources';
import { gitApi, githubApi } from '@/capabilities/git';
import { chromeApi } from '@/capabilities/chrome';
import { projectsApi } from '@/product/project';
import { imagesApi } from '@/capabilities/images';
import { terminalServerApi } from '@/product/terminal';
import { getToken, setToken, clearToken, getRememberPreference } from './auth';
import { getOrCreateClientId } from '../platform/socket/clientId';
import { useRefreshSignals } from './useRefreshSignals';
import { useProbeLifecycle } from './useProbeLifecycle';
import { useBootstrapTokenConsumption } from './useBootstrapToken';
import { sessionRuntimeRegistry } from '@/platform/session-runtime/SessionRuntimeRegistry';
import { probeScheduler } from '@/platform/probe';
import { deriveServerSocketUrl } from '@/shared/lib/serverSocketUrl';

const DEFAULT_SERVER_URL = deriveServerSocketUrl(window.location.protocol, window.location.host);

// Every wire-protocol family this app knows how to speak. The singletons bind
// to whichever service instance installs them (use() in the service
// constructor); a later service simply re-installs them with its surface.
//
// Not to be confused with the app's Product Capabilities — what the Workspace
// can show and when, which lives in `product/capability` and
// `app/workspace/capabilities.ts`. These are transport plugins; see
// `services/socket/types.ts`.
const SERVER_PLUGINS = [
  agentsApi,
  agentDirectoryApi,
  sessionsApi,
  serverApi,
  envApi,
  agyApi,
  claudeCodeApi,
  codingAgentApi,
  gitApi,
  githubApi,
  chromeApi,
  commandsApi,
  projectsApi,
  imagesApi,
  terminalServerApi,
  sandboxApi,
  workspaceApi,
  timersApi,
  workApi,
  workersApi,
  telemetryApi,
  skillsApi,
  mcpConfigApi,
];

class AuthenticationRejectedError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'AuthenticationRejectedError';
  }
}

function retryCurrentTransport(service: WebSocketService | null): void {
  // A manual Retry refreshes the current probe/inventory as well as waking the
  // transport (#4618): recovery re-reads reachability rather than replaying a
  // stale candidate order.
  probeScheduler.refresh(null, 'manual');
  sessionRuntimeRegistry.resumeForeground();
  void service?.reconnectNow().catch((error) => console.error('[connection] Retry failed:', error));
}

/** Redacted by construction: no URL, token, or credential (#3358 SC-05). */
function logTransportDiagnostic(diagnostic: TransportDiagnostic): void {
  console.info('[connection] transport', diagnostic);
}

/**
 * The one logical Server connection's transport policy.
 *
 * There is no next candidate to rotate to, and losing the link must not tear
 * down the Workspace or send an authenticated user back to Login: keep the
 * low-frequency tail, stay `reconnecting`, recover a cold-start failure, and
 * treat only an explicit auth refusal as terminal (#3358 SC-01/02/04).
 */
function serverTransportOptions(
  authToken: string,
  wasAuthenticated: () => boolean,
  onExplicitRefusal: () => void,
): WebSocketServiceOptions {
  return {
    maxReconnectAttempts: 5,
    persistentReconnect: true,
    reportExhaustion: false,
    reconnectOnInitialFailure: true,
    isHandshakeRefusal: (error) => error instanceof AuthenticationRejectedError,
    onDiagnostic: logTransportDiagnostic,
    onHandshakeRejected: (error) => {
      if (wasAuthenticated() && error instanceof AuthenticationRejectedError) {
        onExplicitRefusal();
      }
    },
    handshake: (surface) => surface
      .request<AuthResponse>(AUTH_WIRE, {
        auth_token: authToken,
        client_id: getOrCreateClientId(),
        capabilities: ['session.scoped_id.v1'],
      })
      .then((res) => {
        if (res.status !== 'success') {
          throw new AuthenticationRejectedError(res.message || 'Authentication failed');
        }
      }),
  };
}

function invalidateSessionRoutes(disconnect: boolean): void {
  if (disconnect) { sessionRuntimeRegistry.disconnectAll(); }
  probeScheduler.invalidateObservations();
}

export function useAppConnection() {
  const params = new URLSearchParams(window.location.search);
  // Whether to restore a session on load, frozen at the first render. Reading
  // this per render would flip it true the moment a connect() writes the token
  // to storage, and the auto-connect effect below would then supersede the
  // connection that just started (#688).
  const [autoConnect] = useState(() => params.get('token') !== null || getToken() !== null);
  const [connectionStatus, setConnectionStatus] = useState<ConnectionState>(
    () => autoConnect ? 'connecting' : 'disconnected',
  );
  const [wsService, setWsService] = useState<WebSocketService | null>(null);
  // Stored credentials mean we're restoring a session after refresh — skip the
  // login router until auto-connect proves the token is invalid (#424).
  const [wasEverAuthed, setWasEverAuthed] = useState(() => autoConnect);
  const [authToken, setAuthToken] = useState(() => {
    const t = params.get('token');
    if (t !== null) { setToken(t, false); return t; }
    return getToken() || '';
  });
  const [serverUrl, setServerUrl] = useState(
    () => params.get('server_url') || localStorage.getItem('nession_server_url') || DEFAULT_SERVER_URL,
  );
  // The initializers above have already read `token` into auth state and
  // storage. Remove the credential-bearing URL copy now, before the handshake
  // settles, so success, rejection and Disconnect all leave a non-reloadable
  // URL while preserving route, hash and unrelated parameters.
  useBootstrapTokenConsumption();
  // The service instance this render currently owns. Cleanup disposes only
  // when it is still the owner — a later connectInternal() replaces the ref
  // before the effect cleanup of the superseded instance runs (StrictMode
  // and token/status updates both re-run the effects).
  const serviceRef = useRef<WebSocketService | null>(null);

  useEffect(() => {
    return () => {
      // Only tear down the service if it is still this instance. Otherwise a
      // later connectInternal() would have already replaced it, and disposing
      // here would close the *new* socket (StrictMode double-mount).
      if (wsService && serviceRef.current === wsService) {
        serviceRef.current?.dispose();
        serviceRef.current = null;
      }
    };
  }, [wsService]);

  const connectInternal = useCallback(async (remember: boolean, auto: boolean) => {
    invalidateSessionRoutes(serviceRef.current !== null);
    setToken(authToken, remember);
    localStorage.setItem('nession_server_url', serverUrl);

    let service: WebSocketService | null = null;
    try {
      // A previous service (StrictMode twin, reconnect after disconnect) must
      // stop before the new one opens — two transports would race the state.
      serviceRef.current?.dispose();
      let authenticatedOnce = false;
      const onExplicitRefusal = (): void => {
        // A post-resume explicit refusal is different from network loss:
        // preserve its auth meaning and exit to Login. A superseded service's
        // late refusal must not dispose its successor.
        if (!service || serviceRef.current !== service) { return; }
        invalidateSessionRoutes(true);
        serviceRef.current = null;
        service.dispose();
        setWsService(null);
        clearToken();
        setWasEverAuthed(false);
        setConnectionStatus('disconnected');
      };
      service = new WebSocketService(serverUrl, SERVER_PLUGINS,
        serverTransportOptions(authToken, () => authenticatedOnce, onExplicitRefusal));
      serviceRef.current = service;
      setWsService(service);

      // Unsubscribed by dispose() (it clears the listener set) rather than by
      // an effect cleanup. An effect that unsubscribed on StrictMode's
      // simulated unmount would leave the live service silent — nothing would
      // ever drive this hook to 'connected' again (#697).
      service.onConnectionStateChange((status) => {
        if (status === 'connected') {
          authenticatedOnce = true;
          setWasEverAuthed(true);
          // Server WS authenticated-ready is the wake signal for every
          // SessionRuntime that is waiting for a P2P credential issuer
          // (#3358). Runtimes that are not waiting ignore it.
          sessionRuntimeRegistry.resumeServerAuthenticated();
        }
        setConnectionStatus(status);
      });

      // Await the handshake so an auth failure lands in the catch below. The
      // try used to be sync-only, letting the rejection escape to callers —
      // handleConnect swallowed it and the manual path lost its toast.
      await service.connect();
    } catch (error) {
      // A rejection from a superseded service (disposed by a newer connect or
      // by unmount) is not this attempt's failure — the successor owns the
      // outcome and surfaces its own result. Only the current owner handles
      // the error: auto-connect clears the token silently, manual connect
      // toasts and drops back to the disconnected (login) state.
      if (service === null || serviceRef.current === service) {
        if (auto && error instanceof AuthenticationRejectedError) {
          // Restoring a stored session: the credentials are what failed, so
          // drop them and fall back to the login page. This sits here, not in
          // the auto-connect effect's rejection handler, so it fires on
          // ownership — an effect cleanup StrictMode also runs mid-life would
          // otherwise leave the restore flag set for the rest of the session.
          clearToken();
          setWasEverAuthed(false);
          setConnectionStatus('disconnected');
        } else if (!auto) {
          toast.error(`Connection failed: ${error instanceof Error ? error.message : 'Unknown error'}`);
          // The transport owns recovery now: a transient failure is already
          // retrying as `reconnecting`, and only an explicit refusal (or a
          // disposed service) actually landed at `disconnected`. Forcing
          // `disconnected` here would show Login over a transport that is
          // still recovering (#3358 SC-04).
          setConnectionStatus(service?.connectionState ?? 'disconnected');
        }
      }
      throw error;
    }
  }, [authToken, serverUrl]);

  const handleConnect = useCallback((remember: boolean) => {
    connectInternal(remember, false).catch(() => {
      // Failure already surfaced inside connectInternal (toast + state) when
      // this attempt owned the service; superseded rejections stay silent.
    });
  }, [connectInternal]);

  // Auto-connect is a load-time action: it runs once, for the credentials the
  // page loaded with. Keeping connectInternal out of the deps (a ref holds it)
  // is what stops a token or URL edit from re-arming a connect that would
  // supersede whatever is already live.
  const connectInternalRef = useRef(connectInternal);
  // "Once" needs a ref, not just the frozen deps array: StrictMode runs every
  // effect body twice (mount→cleanup→mount) on the same instance, and the
  // second pass would start a second transport, disposing the first while its
  // socket was still CONNECTING (#697). A real remount gets a fresh ref, so
  // the restore still runs again when the page is actually reloaded.
  const autoConnectStartedRef = useRef(false);

  useEffect(() => {
    if (!autoConnect || autoConnectStartedRef.current) {
      return;
    }
    autoConnectStartedRef.current = true;

    connectInternalRef.current(getRememberPreference(), true).catch(() => {
      // Failure is surfaced inside connectInternal, on ownership — a rejection
      // from a transport a newer connect replaced stays silent.
    });
  }, [autoConnect]);

  // Owns foreground recovery (useVisibilityReconnect) and publishes the
  // reconnect/foreground facts business lists refresh on (#4602).
  useRefreshSignals(wasEverAuthed, wsService);

  // Network-aware reachability probing (#4618): observes the active Server and
  // wakes on lifecycle/transport facts. Recovery authority stays with the
  // transport below — a probe success never clears a WS failure budget.
  useProbeLifecycle({
    wasEverAuthed,
    isAuthenticated: connectionStatus === 'connected' && wsService !== null,
    serverUrl,
    connectionStatus,
  });

  const handleRetry = useCallback(() => retryCurrentTransport(wsService), [wsService]);

  const handleDisconnect = useCallback(() => {
    if (serviceRef.current) {
      invalidateSessionRoutes(true);
      serviceRef.current.dispose();
      serviceRef.current = null;
      setWsService(null);
      setWasEverAuthed(false);
      setConnectionStatus('disconnected');
    }
  }, []);

  // App shell is ready only after the handshake succeeded — never while
  // connecting/reconnecting/disconnected. 'connected' on the transport IS the
  // post-handshake state (there is no separate 'authenticated' anymore).
  const isAuthenticated = connectionStatus === 'connected' && wsService !== null;
  // Stored credentials or a prior session: hold reconnecting UI instead of LoginPage (#424).
  const isRestoringSession =
    wasEverAuthed && connectionStatus !== 'disconnected' && !isAuthenticated;

  return {
    connectionStatus,
    wsService,
    authToken,
    setAuthToken,
    serverUrl,
    setServerUrl,
    handleConnect,
    handleDisconnect,
    handleRetry,
    isAuthenticated,
    isRestoringSession,
  };
}
