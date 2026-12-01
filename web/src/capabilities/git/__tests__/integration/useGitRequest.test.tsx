import { act, renderHook } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { useGitRequest, type GitRequestTarget } from '../../hooks/useGitRequest';
import type { GitInvalidatedEvent } from '../../types';

// The hook subscribes to invalidations through the plugin singleton; keep the
// listener here so tests can drive reconnect/invalidation deterministically.
// `vi.hoisted` because the mock factory below runs before module initializers.
const harness = vi.hoisted(() => ({
  listeners: new Set<
    (event: { agent_id: string; session: string; epoch: number; reason?: string }) => void
  >(),
}));

vi.mock('../../GitPlugin', () => ({
  gitApi: {
    onInvalidated: (
      listener: (event: { agent_id: string; session: string; epoch: number; reason?: string }) => void,
    ) => {
      harness.listeners.add(listener);
      return () => {
        harness.listeners.delete(listener);
      };
    },
  },
}));

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason: unknown) => void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  return { promise, resolve, reject };
}

/**
 * A `load` whose every call returns a Promise the test settles by hand. No
 * timers: completion order is exactly the order the test resolves the
 * deferreds in.
 */
function deferredLoad() {
  const requests: Deferred<string>[] = [];
  const load = vi.fn<(target: GitRequestTarget) => Promise<string>>(() => {
    const request = deferred<string>();
    requests.push(request);
    return request.promise;
  });
  return { load, requests };
}

/**
 * Render the hook and record every committed state. The transitions are the
 * evidence: a stale answer that lands late is a state the UI rendered, even if
 * a later commit hides it again.
 */
function renderGitRequest() {
  const { load, requests } = deferredLoad();
  const rendered: { data: string | null; loading: boolean; error: string | null }[] = [];
  const view = renderHook(
    ({ agentId, sessionId }: { agentId: string | undefined; sessionId: string | undefined }) => {
      const state = useGitRequest({ agentId, sessionId, load });
      rendered.push({ data: state.data, loading: state.loading, error: state.error });
      return state;
    },
    { initialProps: { agentId: 'agent-1', sessionId: 'session-1' } },
  );
  return { ...view, load, requests, rendered };
}

function fireInvalidated(event: GitInvalidatedEvent) {
  act(() => {
    for (const listener of harness.listeners) {
      listener(event);
    }
  });
}

describe('useGitRequest single-flight and fences', () => {
  beforeEach(() => {
    harness.listeners.clear();
  });

  it('turns a same-key refresh burst into one active read and one trailing refresh (SC-03)', async () => {
    const { result, load, requests } = renderGitRequest();
    // The mount read is active.
    expect(load).toHaveBeenCalledTimes(1);

    // Three explicit refreshes while it is in flight are one pending dirty
    // bit, not three overlapping dispatches.
    act(() => result.current.refresh());
    act(() => result.current.refresh());
    act(() => result.current.refresh());
    expect(load).toHaveBeenCalledTimes(1);

    await act(async () => {
      requests[0].resolve('A');
      await requests[0].promise;
    });
    // The active read settles, then exactly one trailing refresh starts.
    expect(load).toHaveBeenCalledTimes(2);
    expect(load).toHaveBeenLastCalledWith({ agent_id: 'agent-1', session: 'session-1' });

    await act(async () => {
      requests[1].resolve('B');
      await requests[1].promise;
    });
    expect(result.current).toMatchObject({ data: 'B', loading: false, error: null });
    // No third read: the drained bit was the whole burst.
    expect(load).toHaveBeenCalledTimes(2);
  });

  it('starts a new read for an explicit refresh when nothing is active', async () => {
    const { result, load, requests } = renderGitRequest();
    await act(async () => {
      requests[0].resolve('A');
      await requests[0].promise;
    });
    expect(result.current).toMatchObject({ data: 'A', loading: false });

    act(() => result.current.refresh());
    expect(load).toHaveBeenCalledTimes(2);
    expect(result.current).toMatchObject({ data: 'A', loading: true });

    await act(async () => {
      requests[1].resolve('B');
      await requests[1].promise;
    });
    expect(result.current).toMatchObject({ data: 'B', loading: false, error: null });
  });

  it('reads the new target immediately and never lets the old target publish (SC-02)', async () => {
    const { result, rerender, load, requests } = renderGitRequest();
    expect(load).toHaveBeenCalledTimes(1);

    rerender({ agentId: 'agent-1', sessionId: 'session-2' });
    // A target change is a different key: it starts its own read without
    // waiting for the old one.
    expect(load).toHaveBeenCalledTimes(2);
    expect(load).toHaveBeenLastCalledWith({ agent_id: 'agent-1', session: 'session-2' });
    expect(result.current).toMatchObject({ data: null, loading: true, error: null });

    // The old Session's answer arrives after the context moved on.
    await act(async () => {
      requests[0].resolve('old session state');
      await requests[0].promise;
    });
    expect(result.current).toMatchObject({ data: null, loading: true, error: null });

    await act(async () => {
      requests[1].resolve('new session state');
      await requests[1].promise;
    });
    expect(result.current).toMatchObject({ data: 'new session state', loading: false, error: null });
  });

  it('an old target failure cannot clear the current target success (SC-02)', async () => {
    const { result, rerender, requests } = renderGitRequest();
    rerender({ agentId: 'agent-1', sessionId: 'session-2' });
    await act(async () => {
      requests[1].resolve('new session state');
      await requests[1].promise;
    });

    await act(async () => {
      requests[0].reject(new Error('stale read failed'));
      await requests[0].promise.catch(() => undefined);
    });
    expect(result.current).toMatchObject({
      data: 'new session state',
      loading: false,
      error: null,
    });
  });

  it('suppresses a pending trailing refresh on unmount (SC-03)', async () => {
    const { result, unmount, load, requests } = renderGitRequest();
    act(() => result.current.refresh());
    expect(load).toHaveBeenCalledTimes(1);

    unmount();
    await act(async () => {
      requests[0].resolve('A');
      await requests[0].promise;
    });
    // The trailing refresh is dropped with the view; the generic read is not
    // replayed for a component that no longer exists.
    expect(load).toHaveBeenCalledTimes(1);
  });

  it('lets an adopted mutation post-state win over an in-flight read and its trailing refresh (SC-03)', async () => {
    const { result, load, requests } = renderGitRequest();
    act(() => result.current.refresh());
    expect(load).toHaveBeenCalledTimes(1);

    const forTarget = { agent_id: 'agent-1', session: 'session-1' };
    act(() => result.current.apply('mutation post-state', forTarget));
    expect(result.current).toMatchObject({ data: 'mutation post-state', loading: false });

    await act(async () => {
      requests[0].resolve('stale read');
      await requests[0].promise;
    });
    // The read was fenced by the adopted identity; the pending refresh was
    // cleared rather than replayed after the mutation.
    expect(result.current).toMatchObject({ data: 'mutation post-state', loading: false });
    expect(load).toHaveBeenCalledTimes(1);
  });

  it('ignores a mutation answer for a target that is no longer active', async () => {
    const { result, rerender, load } = renderGitRequest();
    rerender({ agentId: 'agent-1', sessionId: 'session-2' });
    expect(load).toHaveBeenCalledTimes(2);
    expect(result.current).toMatchObject({ data: null, loading: true });

    act(() =>
      result.current.apply('old target mutation', {
        agent_id: 'agent-1',
        session: 'session-1',
      }),
    );
    expect(result.current).toMatchObject({ data: null, loading: true });
  });

  it('renders an active read failure when no refresh is pending', async () => {
    const { result, requests } = renderGitRequest();
    await act(async () => {
      requests[0].reject(new Error('read failed'));
      await requests[0].promise.catch(() => undefined);
    });
    expect(result.current).toMatchObject({
      data: null,
      loading: false,
      error: 'read failed',
    });
  });

  it('drains one explicit refresh after a failed active read', async () => {
    const { result, load, requests } = renderGitRequest();
    act(() => result.current.refresh());
    expect(load).toHaveBeenCalledTimes(1);

    await act(async () => {
      requests[0].reject(new Error('read failed'));
      await requests[0].promise.catch(() => undefined);
    });
    // The pending refresh is now the active read; its start cleared the
    // transient error rather than leaving it over a loading view.
    expect(result.current).toMatchObject({ loading: true, error: null });
    expect(load).toHaveBeenCalledTimes(2);

    await act(async () => {
      requests[1].resolve('recovered');
      await requests[1].promise;
    });
    expect(result.current).toMatchObject({ data: 'recovered', loading: false, error: null });
  });

  it('a reconnect starts a fresh read and fences the pre-reconnect answer (SC-02)', async () => {
    const { result, load, requests } = renderGitRequest();
    expect(load).toHaveBeenCalledTimes(1);

    fireInvalidated({ agent_id: '', session: '', epoch: 0, reason: 'reconnect' });
    expect(load).toHaveBeenCalledTimes(2);

    await act(async () => {
      requests[0].resolve('before reconnect');
      await requests[0].promise;
    });
    expect(result.current).toMatchObject({ data: null, loading: true, error: null });

    await act(async () => {
      requests[1].resolve('after reconnect');
      await requests[1].promise;
    });
    expect(result.current).toMatchObject({ data: 'after reconnect', loading: false, error: null });
  });

  it('ignores stale epochs and invalidations for another Session (SC-02)', async () => {
    const { result, load, requests } = renderGitRequest();
    expect(load).toHaveBeenCalledTimes(1);

    fireInvalidated({ agent_id: 'agent-1', session: 'session-1', epoch: 1 });
    expect(load).toHaveBeenCalledTimes(2);

    // A repeated epoch and an invalidation for another Session are not new
    // reads for this target.
    fireInvalidated({ agent_id: 'agent-1', session: 'session-1', epoch: 1 });
    fireInvalidated({ agent_id: 'agent-1', session: 'session-other', epoch: 2 });
    expect(load).toHaveBeenCalledTimes(2);

    // The read started before the invalidation may not land over the new one.
    await act(async () => {
      requests[0].resolve('before invalidation');
      await requests[0].promise;
    });
    expect(result.current).toMatchObject({ data: null, loading: true, error: null });
    await act(async () => {
      requests[1].resolve('after invalidation');
      await requests[1].promise;
    });
    expect(result.current).toMatchObject({
      data: 'after invalidation',
      loading: false,
      error: null,
    });
    expect(requests).toHaveLength(2);
  });
});
