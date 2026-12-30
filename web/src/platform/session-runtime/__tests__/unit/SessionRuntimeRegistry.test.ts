import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest';
import { SessionRuntimeRegistry } from '@/platform/session-runtime/SessionRuntimeRegistry';
import { createFilesApi } from '@/capabilities/files';
import { createTerminalAgentApi } from '@/product/terminal';
import type { SessionRuntimeConfig } from '@/platform/session-runtime/SessionRuntime';
import type { TerminalTransport } from '@/platform/terminal-runtime/transport/TerminalTransport';
import type { AttachInfo } from '@/types';

function makeConfig(sessionId: string): SessionRuntimeConfig {
  const attachInfo: AttachInfo = {
    mode: 'p2p',
    session_id: sessionId,
    agent_address: 'ws://agent/ws',
    agent_token: 'tok',
  };
  return {
    sessionId,
    sessionName: 'sess',
    attachInfo,
    orderedUrls: ['ws://agent/ws'],
    manualOverride: null,
    forcedRelay: false,
    addressUrls: ['ws://agent/ws'],
    routeIntentEpoch: 0,
    createFilesApi,
    createTerminalAgentApi,
    // The registry never builds a transport — this only satisfies the config.
    createTransport: (opts): TerminalTransport => ({
      mode: opts.mode,
      onOutput: null,
      onResize: null,
      onError: null,
      send: () => {},
      sendResize: () => {},
      flushInputBuffer: () => {},
      flushPendingResize: () => {},
      flushAllOutbound: () => {},
      dispose: () => {},
    }),
  };
}

describe('SessionRuntimeRegistry', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.runOnlyPendingTimers();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('ref-counts acquire/release for the same session', () => {
    const registry = new SessionRuntimeRegistry();
    const config = makeConfig('s1');
    const a = registry.acquire('s1', config);
    const b = registry.acquire('s1', config);
    expect(a.runtime).toBe(b.runtime);
    a.release();
    expect(registry.get('s1')).not.toBeNull();
    b.release();
    vi.runAllTimers();
    expect(registry.get('s1')).toBeNull();
  });

  it('secondary acquire does not mutate existing runtime config', () => {
    const registry = new SessionRuntimeRegistry();
    const ownerConfig = makeConfig('s1');
    ownerConfig.manualOverride = 'ws://owner/ws';
    const rt = registry.acquire('s1', ownerConfig);
    registry.update('s1', ownerConfig);

    const secondaryConfig = makeConfig('s1');
    secondaryConfig.manualOverride = 'ws://secondary/ws';
    registry.acquire('s1', secondaryConfig);

    expect(rt.runtime.activeUrl).toBe('ws://owner/ws');
    rt.release();
    registry.acquire('s1', secondaryConfig).release();
    vi.runAllTimers();
  });

  it('update applies config from designated owner', () => {
    const registry = new SessionRuntimeRegistry();
    const config = makeConfig('s1');
    const lease = registry.acquire('s1', config);
    registry.update('s1', { ...config, manualOverride: 'ws://updated/ws' });
    expect(registry.get('s1')!.activeUrl).toBe('ws://updated/ws');
    lease.release();
    vi.runAllTimers();
  });

  it('StrictMode replay re-acquire cancels deferred dispose', () => {
    const registry = new SessionRuntimeRegistry();
    const config = makeConfig('s1');
    const first = registry.acquire('s1', config);
    first.release();
    expect(registry.get('s1')).not.toBeNull();
    const second = registry.acquire('s1', config);
    expect(first.runtime).toBe(second.runtime);
    vi.runAllTimers();
    expect(registry.get('s1')).not.toBeNull();
    second.release();
    vi.runAllTimers();
    expect(registry.get('s1')).toBeNull();
  });

  it('dispose removes runtime after final release', () => {
    const registry = new SessionRuntimeRegistry();
    const lease = registry.acquire('s1', makeConfig('s1'));
    const disposeSpy = vi.spyOn(lease.runtime, 'dispose');
    lease.release();
    expect(disposeSpy).not.toHaveBeenCalled();
    vi.runAllTimers();
    expect(disposeSpy).toHaveBeenCalledOnce();
  });

  it('double release of the same lease is a no-op', () => {
    const registry = new SessionRuntimeRegistry();
    const lease = registry.acquire('s1', makeConfig('s1'));
    const disposeSpy = vi.spyOn(lease.runtime, 'dispose');
    lease.release();
    lease.release();
    vi.runAllTimers();
    expect(disposeSpy).toHaveBeenCalledOnce();
    expect(registry.get('s1')).toBeNull();
  });

  it('stale release from a pre-recreate lease cannot decrement the replacement runtime', () => {
    const registry = new SessionRuntimeRegistry();
    const stale = registry.acquire('s1', makeConfig('s1'));
    stale.release();
    // Deferred dispose still pending — entry exists with zero leases.

    const replacement = registry.acquire('s1', makeConfig('s1'));

    // Old holder's cleanup fires late against the replacement entry.
    stale.release();
    vi.runAllTimers();
    expect(registry.get('s1')).not.toBeNull();

    replacement.release();
    vi.runAllTimers();
    expect(registry.get('s1')).toBeNull();
  });

  it('does not persist a deadlocked unconfirmedCommits latch after a dead P2P commit is disposed (#5806)', async () => {
    const originalWs = globalThis.WebSocket;
    const sockets: Array<{
      url: string;
      readyState: number;
      onopen: ((ev: Event) => void) | null;
      onmessage: ((ev: MessageEvent) => void) | null;
      onclose: ((ev: CloseEvent) => void) | null;
      onerror: ((ev: Event) => void) | null;
      send: ReturnType<typeof vi.fn>;
      close: ReturnType<typeof vi.fn>;
    }> = [];
    class StubWs {
      static OPEN = 1;
      static CONNECTING = 0;
      static CLOSED = 3;
      readyState = 0;
      binaryType = 'arraybuffer';
      onopen: ((ev: Event) => void) | null = null;
      onmessage: ((ev: MessageEvent) => void) | null = null;
      onclose: ((ev: CloseEvent) => void) | null = null;
      onerror: ((ev: Event) => void) | null = null;
      send = vi.fn();
      close = vi.fn(() => { this.readyState = 3; });
      constructor(public url: string) {
        sockets.push(this);
      }
    }
    globalThis.WebSocket = StubWs as unknown as typeof WebSocket;
    try {
      const registry = new SessionRuntimeRegistry();
      const first = registry.acquire('s1', {
        ...makeConfig('s1'),
        attachInfo: {
          mode: 'p2p',
          session_id: 's1',
          agent_address: 'ws://agent/ws',
          agent_token: 'tok',
          p2p_preparation_safe: true,
        },
      });
      first.runtime.setTransportReady(true);
      const ws = sockets[0];
      ws.readyState = 1;
      ws.onopen?.(new Event('open'));
      const authFrame = JSON.parse(String(ws.send.mock.calls[0][0])) as { id: string };
      ws.onmessage?.(new MessageEvent('message', {
        data: JSON.stringify({
          msg_type: 'client.auth',
          id: authFrame.id,
          timestamp: 0,
          payload: { status: 'success', message: 'ok', client_id: 'unit-client' },
        }),
      }));
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
      await vi.advanceTimersByTimeAsync(0);
      expect(ws.send.mock.calls.some((call) => String(call[0]).includes('agent.attach'))).toBe(true);

      // Simulate socket drop before detach can reply, then release and dispose.
      ws.readyState = 3;
      ws.onclose?.(new CloseEvent('close'));
      first.release();
      await vi.runAllTimersAsync();
      expect(registry.get('s1')).toBeNull();

      // Re-acquiring the session must NOT reconstruct into a deadlocked 'failed' phase.
      const second = registry.acquire('s1', makeConfig('s1'));
      expect(second.runtime.attachState.phase).toBe('connecting');
      second.release();
      await vi.runAllTimersAsync();
    } finally {
      globalThis.WebSocket = originalWs;
    }
  });
});
