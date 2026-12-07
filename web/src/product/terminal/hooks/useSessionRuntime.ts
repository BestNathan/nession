import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { useAtom, useAtomValue, useSetAtom } from 'jotai';
import {
  agentIdAtom, attachInfoAtom, manualOverrideAtom,
  orderedUrlsAtom, routeSelectedAtAtom, sessionIdAtom, sessionNameAtom, sessionWireNameAtom,
} from '@/product/session/state';
import { routeIntentEpochAtom } from '@/platform/attach/state';
import { sessionsApi } from '@/product/session';
import { inputDropAtomFamily } from '@/product/terminal/state/ui';
import { useAddressPlan } from '@/shared/hooks/useAddressPlan';
import { useAttachedAgentProbe } from '@/product/terminal/hooks/useAttachedAgentProbe';
import { sessionRuntimeRegistry } from '@/platform/session-runtime/SessionRuntimeRegistry';
import { createFilesApi, type FileOps } from '@/capabilities/files';
import { createTerminalAgentApi, type TerminalAgentApi } from '@/product/terminal';
import { ConnectionManager } from '@/platform/terminal-runtime/ConnectionManager';
import type { SessionRuntime, SessionRuntimeConfig, SessionRuntimeSnapshot } from '@/platform/session-runtime/SessionRuntime';
import type { ConnectionState } from '@/platform/socket/types';
import type { RelayServerTransport } from '@/platform/attach/relayServerConnection';

export interface UseSessionRuntimeOptions {
  /** When true, this hook instance drives registry.update (single config owner). */
  configOwner?: boolean;
  /** Relay-mode server connection handle (build via relayServerHandle(service)). Required for hidden-viewport recovery. */
  serverConnection?: RelayServerTransport;
  /**
   * Whether the Terminal already holds this session's history (#321) — see
   * `SessionRuntimeConfig.hasSessionOutput`. A reader rather than a boolean, so
   * the answer is taken at attach time from the live Terminal.
   */
  hasSessionOutput?: () => boolean;
  /**
   * Whether the renderer mounted now parsed a capture of this session
   * (#2194) — see `SessionRuntimeConfig.hasSessionHistory`.
   */
  hasSessionHistory?: () => boolean;
}

export interface UseSessionRuntimeResult {
  runtime: SessionRuntime | null;
  snapshot: SessionRuntimeSnapshot | null;
  /**
   * Live agent-transport terminal capability — null outside the P2P transport
   * (relay mode, or no candidate selected yet). Connection identity changes
   * flow through this field; consumers bind I/O to it, never to an atom.
   */
  agentTerminalApi: TerminalAgentApi | null;
  /**
   * Live agent-transport connection state. Gated to the P2P transport —
   * 'disconnected' while relay mode owns the session (the relay transport's
   * state is the serverConnection handle, not this).
   */
  connectionState: ConnectionState;
  fileOps: FileOps | null;
  activeUrl: string | null;

  addressUrls: string[];
}

const EMPTY_RUNTIME_SNAPSHOT: SessionRuntimeSnapshot = {
  sessionId: '',
  phase: 'idle',
  transportGeneration: 0,
  connectionState: 'disconnected',
  agentTerminalApi: null,
  activeUrl: null,

  forcedRelay: false,
  transportReady: false,
  lastResize: null,
  reconnectCount: 0,
  historyDegraded: false,
  streamState: 'unavailable',
};
const EMPTY_RUNTIME_SUBSCRIBE = () => () => {};
const EMPTY_RUNTIME_GET_SNAPSHOT = () => EMPTY_RUNTIME_SNAPSHOT;

/** React bridge for runtime-owned state. Jotai remains for UI preferences. */
export function useSessionRuntimeSnapshot(runtime: SessionRuntime | null): SessionRuntimeSnapshot | null {
  const subscribe = runtime?.subscribe ?? EMPTY_RUNTIME_SUBSCRIBE;
  const getSnapshot = runtime?.getSnapshot ?? EMPTY_RUNTIME_GET_SNAPSHOT;
  const snapshot = useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
  return runtime ? snapshot : null;
}

function useRuntimeOwnership(
  sessionId: string | null,
  attachSessionId: string | undefined,
  runtimeConfig: SessionRuntimeConfig | null,
): SessionRuntime | null {
  const configRef = useRef(runtimeConfig);
  configRef.current = runtimeConfig;
  const [runtime, setRuntime] = useState<SessionRuntime | null>(null);

  useEffect(() => {
    if (!sessionId || !attachSessionId || attachSessionId !== sessionId) {
      setRuntime(null);
      return;
    }
    const config = configRef.current;
    if (!config || config.sessionId !== sessionId) {
      setRuntime(null);
      return;
    }

    const lease = sessionRuntimeRegistry.acquire(sessionId, config);
    setRuntime(lease.runtime);

    return () => {
      lease.release();
      if (!sessionRuntimeRegistry.get(sessionId)) {
        setRuntime(null);
      }
    };
  }, [sessionId, attachSessionId]);

  if (!sessionId || !runtime || runtime.sessionId !== sessionId) {
    return null;
  }
  return runtime;
}

export function useSessionRuntime(options: UseSessionRuntimeOptions): UseSessionRuntimeResult {
  const [sessionId] = useAtom(sessionIdAtom);
  const probeAgentId = useAtomValue(agentIdAtom);
  const routeSelectedAt = useAtomValue(routeSelectedAtAtom);
  const [sessionName] = useAtom(sessionNameAtom);
  const [sessionWireName] = useAtom(sessionWireNameAtom);
  const [attachInfo, setAttachInfo] = useAtom(attachInfoAtom);
  const [orderedUrls] = useAtom(orderedUrlsAtom);
  const [manualOverride] = useAtom(manualOverrideAtom);
  const routeIntentEpoch = useAtomValue(routeIntentEpochAtom);
  // The session's own record of input that was lost rather than delivered
  // (#1307 SC-09). Kept in an atom — UI state, not a runtime fact — so the
  // notice survives the transport generation that recorded it; the runtime
  // routes the transport's report here through its config.
  const setInputDrop = useSetAtom(inputDropAtomFamily(sessionId));

  const addressUrls = useAddressPlan(attachInfo, { orderedUrls: null, manualUrl: manualOverride });

  // Relay has two sources with two owners (#1309 SC-02): the static intent
  // (the attach choice was not P2P) is a config fact this hook computes, and
  // the dynamic fallback (every candidate failed) is a verdict the runtime
  // reached and publishes on its snapshot. The deleted forcedRelayAtom used
  // to round-trip the verdict through React — and a steady-state config sync
  // could clobber it on the way back. The config now carries the intent only;
  // the effective mode is read from the snapshot below.
  const p2pIntent = attachInfo?.mode === 'p2p';

  const runtimeConfig = useMemo((): SessionRuntimeConfig | null => {
    if (!sessionId || !attachInfo) {
      return null;
    }
    return {
      sessionId,
      // The terminal protocol addresses the Agent-side identity: a legacy
      // Session's bare name or a scoped Session's opaque id (#4601). The
      // display name stays in `sessionNameAtom` for UI.
      sessionName: sessionWireName || sessionName,
      attachInfo,
      orderedUrls,
      probeAgentId,
      routeSelectedAt,
      onRouteDiagnostic: (event) => console.info('[session-route]', event),
      manualOverride,
      // Static intent only — the runtime's own fallback lives inside the
      // runtime and must never be overwritten by a config sync.
      forcedRelay: !p2pIntent,
      // No P2P intent means no P2P addresses to rotate: the empty plan is the
      // answer, not a pending one (#1430).
      addressUrls: p2pIntent ? addressUrls : [],
      routeIntentEpoch,
      // Retained even while P2P is active: the runtime needs the relay-capable
      // server WS handle in hand when a fallback happens with the Terminal
      // config-owner subtree unmounted.
      serverConnection: attachInfo ? options.serverConnection ?? null : null,
      // Handed to the runtime rather than imported by it — the terminal feature
      // sits above `core/`, so the dependency has to point this way (#783).
      createFilesApi,
      createTerminalAgentApi,
      // The runtime decides when a transport exists and which identity it
      // binds (#1309); the concrete I/O object stays the product layer's.
      createTransport: (opts) => new ConnectionManager(opts),
      // The authenticated Server attach operation is the only credential
      // issuer; the runtime injects the call at the P2P reconnect boundary so
      // an expired lease never reaches an Agent upgrade (#2645).
      requestFreshAttach: (targetSessionId, timeoutMs) => timeoutMs === undefined
        ? sessionsApi.requestAttach(targetSessionId, 'p2p')
        : sessionsApi.requestAttach(targetSessionId, 'p2p', undefined, timeoutMs),
      onInputDrop: (drop) => setInputDrop(drop),
      hasSessionOutput: options.hasSessionOutput,
      hasSessionHistory: options.hasSessionHistory,
    };
  }, [
    sessionId,
    sessionName,
    sessionWireName,
    attachInfo,
    orderedUrls,
    probeAgentId,
    routeSelectedAt,
    manualOverride,
    p2pIntent,
    addressUrls,
    options.serverConnection,
    options.hasSessionOutput,
    options.hasSessionHistory,
    routeIntentEpoch,
    setInputDrop,
  ]);

  const runtime = useRuntimeOwnership(sessionId, attachInfo?.session_id, runtimeConfig);
  const snapshot = useSessionRuntimeSnapshot(runtime);

  useEffect(() => {
    if (options.configOwner && runtime && runtimeConfig?.sessionId === runtime.sessionId) {
      sessionRuntimeRegistry.update(runtime.sessionId, runtimeConfig);
    }
  }, [options.configOwner, runtime, runtimeConfig]);

  // Mirror a runtime-adopted fresh attach inventory into the Session atom so the
  // address plan reconciles to the new membership (#4618 SC-06). The runtime is
  // the authority; this is the composition owner publishing its fact to React,
  // not a second attach path. A stale React sync cannot revert it (runtime fence).
  useEffect(() => {
    if (!runtime || runtime.sessionId !== sessionId) {
      return;
    }
    return runtime.subscribeRuntimeEvents((event) => {
      if (event.type === 'attach-inventory-adopted' && event.attachInfo.session_id === sessionId) {
        setAttachInfo(event.attachInfo);
      }
    });
  }, [runtime, sessionId, setAttachInfo]);

  // Maintain the attached Agent's reachability and wake existing recovery when a
  // candidate becomes reachable while the route is unhealthy (#4618 SC-02/04).
  useAttachedAgentProbe({ runtime, snapshot, attachInfo, sessionId, probeAgentId });

  // The effective transport: P2P only when the intent is P2P AND the runtime
  // has not fallen back to relay. Before the runtime exists (no snapshot)
  // there is no fallback, so the intent alone decides — the same initial
  // value the deleted atom carried.
  const runtimeForcedRelay = snapshot?.forcedRelay ?? !p2pIntent;
  const inP2PTransport = p2pIntent && !runtimeForcedRelay;

  // Auto publishes its selected API after the socket authenticates. Read the
  // runtime snapshot so observers see it even when there was no live
  // 'connecting' event, and lose it when the runtime retires that transport.
  const agentTerminalApi = inP2PTransport ? snapshot?.agentTerminalApi ?? null : null;
  const connectionState = inP2PTransport ? snapshot?.connectionState ?? 'disconnected' : 'disconnected';

  const fileOps: FileOps | null = useMemo(() => {
    if (!inP2PTransport || !runtime || runtime.sessionId !== sessionId || !agentTerminalApi) {
      return null;
    }
    return runtime.getFilesApi()?.toFileOps() ?? null;
  }, [inP2PTransport, runtime, sessionId, agentTerminalApi]);

  return {
    runtime,
    snapshot,
    agentTerminalApi,
    connectionState,
    fileOps,
    activeUrl: inP2PTransport ? snapshot?.activeUrl ?? null : null,
    addressUrls,
  };
}
