// @vitest-environment jsdom
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { render, renderHook, act, cleanup, waitFor } from '@testing-library/react';
import { createElement, StrictMode, type ReactNode } from 'react';
import { Provider, createStore } from 'jotai';
import { useSessionRuntime } from '@/product/terminal/hooks/useSessionRuntime';
import {
  sessionIdAtom,
  sessionNameAtom,
  attachInfoAtom,
  orderedUrlsAtom,
  manualOverrideAtom,
} from '@/product/session/state';
import { routeIntentEpochAtom } from '@/platform/attach/state';
import type { ConnectionState } from '@/platform/socket/types';
import type { RelayServerTransport } from '@/platform/attach/relayServerConnection';
import type { AttachInfo } from '@/types';
import { SessionRuntime } from '@/platform/session-runtime/SessionRuntime';
import { sessionRuntimeRegistry } from '@/platform/session-runtime/SessionRuntimeRegistry';

// #1430: the plan is the ordered URL list itself — no readiness state exists
// to gate on, so the mock is the list.
const addressPlanState = vi.hoisted(() => ({
  urls: ['ws://shared-agent/ws'] as string[],
}));

vi.mock('@/shared/hooks/useAddressPlan', () => ({
  useAddressPlan: () => addressPlanState.urls,
}));

const OriginalWebSocket = globalThis.WebSocket;
const WS = { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 };

interface MockWs {
  _readyState: number;
  binaryType: string;
  onopen: ((ev: Event) => void) | null;
  onmessage: ((ev: MessageEvent) => void) | null;
  onerror: ((ev: Event) => void) | null;
  onclose: ((ev: CloseEvent) => void) | null;
  send: ReturnType<typeof vi.fn>;
  close: ReturnType<typeof vi.fn>;
}

let instances: MockWs[] = [];

function setupMockWebSocket(): void {
  instances = [];
  function MockCtor(this: MockWs) {
    this._readyState = WS.CONNECTING;
    this.binaryType = 'arraybuffer';
    this.onopen = null;
    this.onmessage = null;
    this.onerror = null;
    this.onclose = null;
    this.send = vi.fn();
    this.close = vi.fn(() => {
      this._readyState = WS.CLOSED;
      this.onclose?.(new CloseEvent('close'));
    });
    Object.defineProperty(this, 'readyState', {
      get: () => this._readyState,
      set: (v: number) => { this._readyState = v; },
      configurable: true,
    });
    instances.push(this);
  }
  (MockCtor as unknown as { CONNECTING: number }).CONNECTING = WS.CONNECTING;
  (MockCtor as unknown as { OPEN: number }).OPEN = WS.OPEN;
  globalThis.WebSocket = MockCtor as unknown as typeof WebSocket;
}

function lastWs(): MockWs {
  return instances[instances.length - 1];
}

/**
 * Open the latest mock socket and answer its `client.auth` handshake — the
 * identity the Agent binds before it will serve an attach, and a readiness
 * gate on the client (#1429). Anything that expects the connection to come up
 * goes through here, exactly as it would against the real Agent; a socket
 * that never bound an identity is not one the Agent would attach.
 */
function openSocketWithAuth(): void {
  const ws = lastWs();
  ws._readyState = WS.OPEN;
  ws.onopen?.(new Event('open'));
  const authCall = ws.send.mock.calls.find((call: unknown[]) => {
    const raw = String(call[0]);
    try {
      return JSON.parse(raw).msg_type === 'client.auth';
    } catch {
      return false;
    }
  })?.[0] as string | undefined;
  if (authCall === undefined) {
    throw new Error(
      'no client.auth frame was sent on open — the P2P socket must bind the browser identity (#1429)',
    );
  }
  const parsed = JSON.parse(authCall) as { id: string };
  ws.onmessage?.({ data: JSON.stringify({
    msg_type: 'ok', id: parsed.id, timestamp: 0,
    payload: { status: 'success', message: 'ok' },
  }) } as MessageEvent);
}

/** Count client.attach frames sent on any tracked socket. */
function countAttachFrames(): number {
  let count = 0;
  for (const ws of instances) {
    for (const call of ws.send.mock.calls) {
      try {
        if (JSON.parse(String(call[0])).msg_type === 'agent.attach') {
          count += 1;
        }
      } catch {
        // non-JSON frame — ignore
      }
    }
  }
  return count;
}

function makeAttachInfo(sessionId: string, token: string): AttachInfo {
  return {
    mode: 'p2p',
    session_id: sessionId,
    agent_address: 'ws://shared-agent/ws',
    agent_token: token,
    addresses: [
      { url: 'ws://shared-agent/ws', label: 'A', network_type: 'lan', priority: 10, status: 'reachable' },
    ],
  };
}

function makeStore(sessionId: string, token: string) {
  const store = createStore();
  store.set(sessionIdAtom, sessionId);
  store.set(sessionNameAtom, sessionId.split(':')[1] ?? sessionId);
  store.set(attachInfoAtom, makeAttachInfo(sessionId, token));
  store.set(orderedUrlsAtom, ['ws://shared-agent/ws']);
  return store;
}

function wrapper(store: ReturnType<typeof createStore>) {
  const W = ({ children }: { children: ReactNode }) =>
    createElement(Provider, { store }, children);
  return W;
}

/**
 * Renders the hook inside a REAL StrictMode replay. StrictMode must be the
 * root element of the render call: measured on this React build (19.3),
 * StrictMode nested one level down — e.g. inside a renderHook `wrapper` —
 * never replays effects, so a wrapper-based StrictMode test mounts once and
 * proves nothing.
 */
function RuntimeHarness({
  options,
  onResult,
}: {
  options: Parameters<typeof useSessionRuntime>[0];
  onResult: (r: { runtime: SessionRuntime | null }) => void;
}) {
  onResult(useSessionRuntime(options));
  return null;
}

function renderStrict(
  store: ReturnType<typeof createStore>,
  options: Parameters<typeof useSessionRuntime>[0],
  onResult: (r: { runtime: SessionRuntime | null }) => void,
) {
  return render(
    createElement(
      StrictMode,
      null,
      createElement(
        Provider,
        { store },
        createElement(RuntimeHarness, { options, onResult }),
      ),
    ),
  );
}

const SESSION_IDS = ['agent:a', 'agent:b', 'agent:failover-b', 'agent:failover-relay', 'agent:manual-fail', 'agent:relay'];

/** Relay handle built fresh on every call — an unstable context value on purpose. */
function makeRelayHandle(state: ConnectionState): RelayServerTransport {
  return {
    beginRelay: vi.fn(),
    endRelay: vi.fn(),
    isReady: () => state === 'connected',
    onConnectionStateChange: () => () => {},
    sendRelayInput: vi.fn(),
    sendRelayResize: vi.fn(),
    onRelayOutput: () => () => {},
    onRelayResize: () => () => {},
    onRelayInputAck: () => () => {},
    getControlState: () => ({ role: 'controller' as const }),
    resumeRelayStream: vi.fn().mockRejectedValue(new Error('no Relay stream baseline')),
  };
}

function expectRegistryEmpty(): void {
  for (const sid of SESSION_IDS) {
    expect(sessionRuntimeRegistry.get(sid)).toBeNull();
  }
}

describe('useSessionRuntime integration', () => {
  beforeEach(() => {
    addressPlanState.urls = ['ws://shared-agent/ws'];
    setupMockWebSocket();
  });

  afterEach(async () => {
    // Unmount mounted trees so every hook's effect cleanup releases its
    // registry lease, then wait out the deferred-dispose macrotask.
    cleanup();
    await act(async () => {
      await new Promise((resolve) => {
        setTimeout(resolve, 5);
      });
    });
    expectRegistryEmpty();
    vi.clearAllMocks();
    globalThis.WebSocket = OriginalWebSocket;
  });

  it('exposes reactive connectionState when websocket connects (auto route)', async () => {
    const store = makeStore('agent:a', 'token-a');
    const { result } = renderHook(
      () => useSessionRuntime({ configOwner: true }),
      { wrapper: wrapper(store) },
    );

    await waitFor(() => {
      expect(result.current.agentTerminalApi).not.toBeNull();
      expect(instances.length).toBeGreaterThan(0);
    });
    expect(result.current.connectionState).toBe('connecting');

    act(() => {
      openSocketWithAuth();
    });

    await waitFor(() => {
      expect(result.current.connectionState).toBe('connected');
    });
  });

  it('publishes Files to observers when the Auto race adopts an authenticated P2P socket', async () => {
    const store = makeStore('agent:a', 'token-a');
    store.set(attachInfoAtom, {
      ...makeAttachInfo('agent:a', 'token-a'),
      p2p_preparation_safe: true,
    });
    const { result } = renderHook(() => {
      const owner = useSessionRuntime({ configOwner: true });
      const observer = useSessionRuntime({});
      return { owner, observer };
    }, { wrapper: wrapper(store) });

    await waitFor(() => expect(result.current.observer.runtime).not.toBeNull());
    expect(result.current.observer.runtime).toBe(result.current.owner.runtime);
    expect(result.current.observer.fileOps).toBeNull();

    await act(async () => {
      openSocketWithAuth();
    });

    expect(result.current.observer.connectionState).toBe('connected');
    expect(result.current.observer.fileOps).not.toBeNull();
  });

  it('does not apply session B config to runtime A on session switch', async () => {
    const store = makeStore('agent:a', 'token-a');

    const { result, rerender } = renderHook(
      () => useSessionRuntime({ configOwner: true }),
      { wrapper: wrapper(store) },
    );

    await waitFor(() => {
      expect(result.current.runtime?.sessionId).toBe('agent:a');
    });

    const runtimeA = result.current.runtime!;
    const aUpdateSpy = vi.spyOn(runtimeA, 'updateContext');

    act(() => {
      store.set(sessionIdAtom, 'agent:b');
      store.set(sessionNameAtom, 'b');
      store.set(attachInfoAtom, makeAttachInfo('agent:b', 'token-b'));
      store.set(orderedUrlsAtom, ['ws://shared-agent/ws']);
    });
    rerender();

    await waitFor(() => {
      expect(result.current.runtime?.sessionId).toBe('agent:b');
    });

    expect(aUpdateSpy).not.toHaveBeenCalledWith(
      expect.objectContaining({
        attachInfo: expect.objectContaining({ agent_token: 'token-b' }),
      }),
    );
    expect(result.current.runtime).not.toBe(runtimeA);
  });

  it('publishes fileOps once the plan carries an address (#1430)', async () => {
    addressPlanState.urls = [];

    const store = makeStore('agent:a', 'token-a');
    const { result, rerender } = renderHook(
      () => useSessionRuntime({ configOwner: true }),
      { wrapper: wrapper(store) },
    );

    await waitFor(() => {
      expect(result.current.runtime).not.toBeNull();
    });
    expect(result.current.fileOps).toBeNull();

    act(() => {
      addressPlanState.urls = ['ws://shared-agent/ws'];
    });
    rerender();

    await waitFor(() => {
      expect(result.current.agentTerminalApi).not.toBeNull();
    });
    await waitFor(() => {
      expect(result.current.fileOps).not.toBeNull();
    });
  });

  it('StrictMode replay does not dispose the session runtime (#1309 SC-11)', async () => {
    // dispose is the assertion because the rendered value cannot see the
    // defect: under a dispose-and-rebuild the effect replay's setStates
    // batch, the intermediate runtime never surfaces in a render, and an
    // identity check on the hook's return passes either way.
    const disposeSpy = vi.spyOn(SessionRuntime.prototype, 'dispose');
    const store = makeStore('agent:a', 'token-a');
    let current: SessionRuntime | null = null;

    renderStrict(store, { configOwner: true }, (r) => {
      current = r.runtime;
    });
    await waitFor(() => {
      expect(current).not.toBeNull();
    });
    // Let the transient unmount's deferred dispose fire if it is going to.
    await act(async () => {
      await new Promise((resolve) => {
        setTimeout(resolve, 5);
      });
    });

    expect(disposeSpy).not.toHaveBeenCalled();
  });

  it('StrictMode replay builds one socket and sends one attach (#1309 SC-11)', async () => {
    const store = makeStore('agent:a', 'token-a');
    let current: SessionRuntime | null = null;
    renderStrict(store, { configOwner: true }, (r) => {
      current = r.runtime;
    });
    await waitFor(() => {
      expect(current).not.toBeNull();
    });

    // Viewport readiness arrives the way the terminal's adapter pushes it;
    // connecting then starts the attach.
    act(() => {
      current!.setTransportReady(true);
    });
    act(() => {
      openSocketWithAuth();
    });
    await waitFor(() => {
      expect(countAttachFrames()).toBe(1);
    });

    // The replay's transient unmount deferred the runtime's dispose and the
    // second mount cancelled it. Give the deferred macrotask its chance to
    // misfire: had the runtime been disposed and rebuilt, a second socket
    // (and a second attach on it) would exist. The mutation this pins is
    // disposing eagerly on release.
    await act(async () => {
      await new Promise((resolve) => {
        setTimeout(resolve, 5);
      });
    });
    expect(instances.length).toBe(1);
    expect(countAttachFrames()).toBe(1);
  });

  it('StrictMode replay does not end the relay in the transient unmount (#1309 SC-11)', async () => {
    const store = makeStore('agent:relay', 'token-r');
    store.set(attachInfoAtom, { mode: 'relay', session_id: 'agent:relay' } as AttachInfo);
    const serverConnection = makeRelayHandle('connected');
    let current: SessionRuntime | null = null;
    renderStrict(store, { configOwner: true, serverConnection }, (r) => {
      current = r.runtime;
    });
    await waitFor(() => {
      expect(current).not.toBeNull();
    });
    act(() => {
      current!.setTransportReady(true);
    });
    await waitFor(() => {
      expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);
    });

    // Same deferred-dispose window as the socket half, but for the leave the
    // runtime itself now performs: dispose() ends the relay (#1309 SC-08),
    // so a dispose that fired during the replay would end a relay the
    // surviving runtime is still using.
    await act(async () => {
      await new Promise((resolve) => {
        setTimeout(resolve, 5);
      });
    });
    expect(serverConnection.endRelay).not.toHaveBeenCalled();
    expect(serverConnection.beginRelay).toHaveBeenCalledTimes(1);
  });

  it('survives a caller that rebuilds its context on every render', async () => {
    const store = makeStore('agent:a', 'token-a');
    const renders = vi.fn();

    // An extra render source above the terminal hands down a fresh object on
    // every render. That rebuilds the runtime config, so the config-owner
    // effect re-runs and calls `updateContext` again — the shape that used to
    // feed its own re-render back through the snapshot store until React threw
    // "Maximum update depth exceeded" (see #718).
    const { result } = renderHook(
      () => {
        renders();
        return useSessionRuntime({
          configOwner: true,
          serverConnection: makeRelayHandle('disconnected'),
        });
      },
      { wrapper: wrapper(store) },
    );

    await waitFor(() => {
      expect(result.current.runtime?.sessionId).toBe('agent:a');
    });

    const settled = renders.mock.calls.length;
    await act(async () => {
      await new Promise((resolve) => {
        setTimeout(resolve, 5);
      });
    });
    expect(renders.mock.calls.length).toBe(settled);
  });

  it('clears P2P state when the intent flips to relay', async () => {
    const store = makeStore('agent:a', 'token-a');
    const { result, rerender } = renderHook(
      () => useSessionRuntime({ configOwner: true }),
      { wrapper: wrapper(store) },
    );

    await waitFor(() => {
      expect(result.current.agentTerminalApi).not.toBeNull();
    });

    act(() => {
      store.set(attachInfoAtom, { mode: 'relay', session_id: 'agent:a' });
    });
    rerender();

    expect(result.current.agentTerminalApi).toBeNull();
    expect(result.current.connectionState).toBe('disconnected');
    expect(result.current.runtime).not.toBeNull();
  });

  async function waitForRuntime(getRuntime: () => SessionRuntime | null): Promise<void> {
    await waitFor(() => {
      expect(getRuntime()).not.toBeNull();
    });
  }

  async function waitForRuntimeWs(getRuntime: () => SessionRuntime | null): Promise<void> {
    await waitForRuntime(getRuntime);
    await waitFor(() => {
      expect(instances.length).toBeGreaterThan(0);
    });
  }

  it('advances from A to B once with two shared-runtime consumers', async () => {
    addressPlanState.urls = ['ws://a/ws', 'ws://b/ws'];

    const store = makeStore('agent:a', 'token-a');
    store.set(orderedUrlsAtom, ['ws://a/ws', 'ws://b/ws']);
    store.set(attachInfoAtom, {
      ...makeAttachInfo('agent:a', 'token-a'),
      agent_address: 'ws://a/ws',
      addresses: [
        { url: 'ws://a/ws', label: 'A', network_type: 'lan', priority: 10, status: 'reachable' },
        { url: 'ws://b/ws', label: 'B', network_type: 'vpn', priority: 5, status: 'reachable' },
      ],
    });

    const shell = renderHook(() => useSessionRuntime({}), { wrapper: wrapper(store) });
    const terminal = renderHook(() => useSessionRuntime({ configOwner: true }), { wrapper: wrapper(store) });

    await waitForRuntimeWs(() => shell.result.current.runtime);
    const shared = shell.result.current.runtime!;
    expect(shared).toBe(terminal.result.current.runtime);

    const disconnectSpy = vi.spyOn(shared, 'onCandidateDisconnected');

    vi.useFakeTimers();
    await act(async () => {
      for (let i = 0; i <= 2; i += 1) {
        lastWs().onclose?.(new CloseEvent('close'));
        await vi.advanceTimersByTimeAsync(5_000);
      }
    });
    vi.useRealTimers();

    expect(disconnectSpy).toHaveBeenCalledTimes(1);
    expect(shell.result.current.activeUrl).toBe('ws://b/ws');
    // Rotation alone never forces relay: the runtime publishes the effective
    // mode on its own snapshot (#1309 SC-02).
    expect(shared.getSnapshot().forcedRelay).toBe(false);

    disconnectSpy.mockRestore();
    shell.unmount();
    terminal.unmount();
  });

  it('keeps B active after candidate rotation despite route epoch stability', async () => {
    addressPlanState.urls = ['ws://a/ws', 'ws://b/ws'];

    const store = makeStore('agent:failover-b', 'token-a');
    store.set(sessionIdAtom, 'agent:failover-b');
    store.set(orderedUrlsAtom, ['ws://a/ws', 'ws://b/ws']);
    store.set(attachInfoAtom, {
      ...makeAttachInfo('agent:failover-b', 'token-a'),
      agent_address: 'ws://a/ws',
      addresses: [
        { url: 'ws://a/ws', label: 'A', network_type: 'lan', priority: 10, status: 'reachable' },
        { url: 'ws://b/ws', label: 'B', network_type: 'vpn', priority: 5, status: 'reachable' },
      ],
    });

    const epochBefore = store.get(routeIntentEpochAtom);
    const { result, rerender } = renderHook(
      () => useSessionRuntime({ configOwner: true }),
      { wrapper: wrapper(store) },
    );

    await waitForRuntime(() => result.current.runtime);

    act(() => {
      expect(result.current.runtime!.onCandidateDisconnected()).toBe('next-candidate');
    });
    rerender();

    expect(result.current.activeUrl).toBe('ws://b/ws');
    expect(store.get(routeIntentEpochAtom)).toBe(epochBefore);
    rerender();
    expect(result.current.activeUrl).toBe('ws://b/ws');
  });

  it('force-relay fallback flips the runtime to relay and clears the P2P mirrors', async () => {
    addressPlanState.urls = ['ws://a/ws', 'ws://b/ws'];

    const store = makeStore('agent:failover-relay', 'token-a');
    store.set(sessionIdAtom, 'agent:failover-relay');
    store.set(orderedUrlsAtom, ['ws://a/ws', 'ws://b/ws']);
    store.set(attachInfoAtom, {
      ...makeAttachInfo('agent:failover-relay', 'token-a'),
      agent_address: 'ws://a/ws',
      addresses: [
        { url: 'ws://a/ws', label: 'A', network_type: 'lan', priority: 10, status: 'reachable' },
        { url: 'ws://b/ws', label: 'B', network_type: 'vpn', priority: 5, status: 'reachable' },
      ],
    });

    const { result, rerender } = renderHook(
      () => useSessionRuntime({ configOwner: true }),
      { wrapper: wrapper(store) },
    );

    await waitForRuntime(() => result.current.runtime);

    act(() => {
      expect(result.current.runtime!.onCandidateDisconnected()).toBe('next-candidate');
      expect(result.current.runtime!.onCandidateDisconnected()).toBe('force-relay');
    });
    rerender();

    // The fallback is runtime-owned (#1309 SC-02): published on the snapshot,
    // and the hook's P2P mirrors follow it without any atom in between.
    expect(result.current.snapshot?.forcedRelay).toBe(true);
    expect(result.current.agentTerminalApi).toBeNull();
  });

  it('publishes failed phase on transport-exhausted on manual route', async () => {
    addressPlanState.urls = ['ws://manual/ws'];

    const store = makeStore('agent:manual-fail', 'token-a');
    store.set(sessionIdAtom, 'agent:manual-fail');
    store.set(manualOverrideAtom, 'ws://manual/ws');
    store.set(attachInfoAtom, {
      ...makeAttachInfo('agent:manual-fail', 'token-a'),
      agent_address: 'ws://manual/ws',
      addresses: [
        { url: 'ws://manual/ws', label: 'Manual', network_type: 'lan', priority: 10, status: 'reachable' },
      ],
    });

    const { result, rerender } = renderHook(
      () => useSessionRuntime({ configOwner: true }),
      { wrapper: wrapper(store) },
    );

    await waitForRuntime(() => result.current.runtime);

    act(() => {
      expect(result.current.runtime!.onCandidateDisconnected()).toBe('transport-exhausted');
    });
    rerender();

    expect(result.current.snapshot?.phase).toBe('failed');
  });

  it('retains runtime in relay mode so attach can drive beginRelay', async () => {
    const store = makeStore('agent:relay', 'token-a');
    store.set(attachInfoAtom, { mode: 'relay', session_id: 'agent:relay' });

    const { result } = renderHook(
      () => useSessionRuntime({ configOwner: true }),
      { wrapper: wrapper(store) },
    );

    await waitFor(() => {
      expect(result.current.runtime).not.toBeNull();
    });
    await waitFor(() => {
      expect(result.current.agentTerminalApi).toBeNull();
    });
    expect(result.current.runtime!.sessionId).toBe('agent:relay');
  });

  it('exposes the fresh runtime phase on the snapshot — no React mirror to consult', async () => {
    const store = makeStore('agent:a', 'token-a');

    const { result } = renderHook(
      () => useSessionRuntime({ configOwner: true }),
      { wrapper: wrapper(store) },
    );

    // A fresh runtime has already selected its session at construction (#1309
    // SC-01), and the hook's snapshot IS the phase — there is no mirror atom
    // that could hold a stale value (#1309 SC-02).
    await waitFor(() => {
      expect(result.current.snapshot?.phase).toBe('connecting');
    });
  });


  it('relay fallback with an already-connected server ws attaches through the runtime without a React subscriber', async () => {
    const relayListeners = new Set<(state: ConnectionState) => void>();
    let currentState: ConnectionState = 'connected';
    const beginRelay = vi.fn();
    const serverConnection = {
      beginRelay,
      endRelay: vi.fn(),
      isReady: () => currentState === 'connected',
      emit(next: ConnectionState) {
        currentState = next;
        for (const cb of relayListeners) {
          cb(currentState);
        }
      },
      onConnectionStateChange: (cb: (state: ConnectionState) => void) => {
        relayListeners.add(cb);
        return () => relayListeners.delete(cb);
      },
      sendRelayInput: vi.fn(),
      sendRelayResize: vi.fn(),
      onRelayOutput: () => () => {},
      onRelayResize: () => () => {},
      onRelayInputAck: () => () => {},
      getControlState: () => ({ role: 'controller' as const }),
    resumeRelayStream: vi.fn().mockRejectedValue(new Error('no Relay stream baseline')),
    } satisfies RelayServerTransport & { emit(state: ConnectionState): void };

    const store = makeStore('agent:a', 'token-a');
    const { result } = renderHook(
      () => useSessionRuntime({ configOwner: true, serverConnection }),
      { wrapper: wrapper(store) },
    );

    await waitFor(() => {
      expect(result.current.runtime).not.toBeNull();
    });

    act(() => {
      // The viewport's adapter is the only readiness source (#1309 SC-02);
      // this push stands in for its layout-phase attach report.
      result.current.runtime!.setTransportReady(true);
    });
    act(() => {
      openSocketWithAuth();
    });
    await waitFor(() => {
      expect(result.current.connectionState).toBe('connected');
    });

    // Agent rejects the attach → auto-route fallback must flip to relay inside
    // the runtime and begin relay against the already-connected server ws.
    const attachCall = lastWs().send.mock.calls.find((call: unknown[]) => {
      const raw = String(call[0]);
      try {
        return JSON.parse(raw).msg_type === 'agent.attach';
      } catch {
        return false;
      }
    })?.[0] as string | undefined;
    expect(attachCall).toBeTruthy();

    act(() => {
      const parsed = JSON.parse(attachCall as string) as { id: string };
      const ws = lastWs();
      ws.onmessage?.({ data: JSON.stringify({
        msg_type: 'error', id: parsed.id, timestamp: 0,
        payload: { message: 'agent rejected attach' },
      }) } as MessageEvent);
    });

    await waitFor(() => {
      expect(result.current.snapshot?.forcedRelay).toBe(true);
    });
    await waitFor(() => {
      expect(beginRelay).toHaveBeenCalledTimes(1);
    });
    await waitFor(() => {
      expect(result.current.snapshot?.phase).toBe('attached');
    });
    expect(result.current.agentTerminalApi).toBeNull();
  });

  it('applies route-intent snapshot when config owner updates after subscribing', async () => {
    const store = makeStore('agent:a', 'token-a');

    const { result, rerender } = renderHook(
      () => useSessionRuntime({ configOwner: true }),
      { wrapper: wrapper(store) },
    );

    await waitForRuntime(() => result.current.runtime);
    const rt = result.current.runtime!;
    rt.attachController.dispatch({ type: 'ATTACH_OK' });
    await waitFor(() => {
      expect(result.current.snapshot?.phase).toBe('attached');
    });

    act(() => {
      store.set(manualOverrideAtom, 'ws://shared-agent/ws');
      store.set(routeIntentEpochAtom, store.get(routeIntentEpochAtom) + 1);
    });
    rerender();

    await waitFor(() => {
      expect(result.current.snapshot?.phase).toBe('connecting');
    });
  });
});
