import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, renderHook } from '@testing-library/react';
import {
  AgentDirectoryError,
  agentDirectoryApi,
  type AgentDirectoryListing,
} from '@/product/agent';
import { useLocationVerification } from '@/product/project/hooks/useLocationVerification';
import type {
  ProjectDraft,
  ProjectLocationDraft,
} from '@/product/project/types';

function location(
  clientId: string,
  path = '/Users/nathan/code',
  agentId = 'agent-a',
): ProjectLocationDraft {
  return { client_id: clientId, agent_id: agentId, path };
}

function draft(locations: ProjectLocationDraft[]): ProjectDraft {
  return { name: 'Nession', locations, envProfileIds: [] };
}

function listing(path: string): AgentDirectoryListing {
  return { path, entries: [], truncated: false };
}

describe('useLocationVerification (#4869)', () => {
  let listDirectories: ReturnType<typeof vi.spyOn>;

  beforeEach(() => {
    listDirectories = vi
      .spyOn(agentDirectoryApi, 'listDirectories')
      .mockResolvedValue(listing('/Users/nathan/code'));
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('verifies the exact Agent/path pair and records success', async () => {
    const { result } = renderHook(() => useLocationVerification());
    const row = location('l1');
    act(() => result.current.resetVerification([row], 'create'));

    await act(async () => {
      expect(await result.current.verifyLocation(row)).toBe('verified');
    });

    expect(listDirectories).toHaveBeenCalledWith('agent-a', '/Users/nathan/code', 1);
    expect(result.current.locationVerification.l1).toMatchObject({
      status: 'verified',
      agent_id: 'agent-a',
      path: '/Users/nathan/code',
    });
  });

  it('blocks a changed path that the Agent reports missing', async () => {
    listDirectories.mockRejectedValueOnce(
      new AgentDirectoryError('not_found', 'Directory not found'),
    );
    const { result } = renderHook(() => useLocationVerification());
    const row = location('l1');
    act(() => result.current.resetVerification([row], 'create'));

    const error = await act(() =>
      result.current.validateLocationsForSubmit([row]),
    );

    expect(error).toContain('does not exist');
    expect(result.current.locationVerification.l1.status).toBe('invalid');
  });

  it('allows an explicitly unverified declaration when the Agent is offline', async () => {
    listDirectories.mockRejectedValueOnce(
      new AgentDirectoryError('offline', 'Agent is offline'),
    );
    const { result } = renderHook(() => useLocationVerification());
    const row = location('l1');
    act(() => result.current.resetVerification([row], 'create'));

    const error = await act(() =>
      result.current.validateLocationsForSubmit([row]),
    );

    expect(error).toBeNull();
    expect(result.current.locationVerification.l1).toMatchObject({
      status: 'unverified',
      kind: 'offline',
    });
  });

  it('does not re-block an unchanged legacy declaration', async () => {
    const { result } = renderHook(() => useLocationVerification());
    const legacy = location('l1', '/legacy/path');
    act(() => result.current.resetVerification([legacy], 'settings'));

    const error = await act(() =>
      result.current.validateLocationsForSubmit([legacy]),
    );

    expect(error).toBeNull();
    expect(listDirectories).not.toHaveBeenCalled();
    expect(result.current.locationVerification.l1.status).toBe('unverified');
  });

  it('blocks an edited legacy declaration when the new path is missing', async () => {
    listDirectories.mockRejectedValueOnce(
      new AgentDirectoryError('not_found', 'Directory not found'),
    );
    const { result } = renderHook(() => useLocationVerification());
    const legacy = location('l1', '/legacy/path');
    act(() => result.current.resetVerification([legacy], 'settings'));
    const edited = location('l1', '/new/path');
    act(() => result.current.noteDraftChange(draft([edited])));

    const error = await act(() =>
      result.current.validateLocationsForSubmit([edited]),
    );

    expect(error).toContain('does not exist');
  });

  it('drops a delayed answer after the row identity changed', async () => {
    let settle: (value: AgentDirectoryListing) => void = () => undefined;
    listDirectories.mockImplementationOnce(
      () => new Promise<AgentDirectoryListing>((resolve) => {
        settle = resolve;
      }),
    );
    const { result } = renderHook(() => useLocationVerification());
    const row = location('l1', '/old');
    act(() => result.current.resetVerification([row], 'create'));

    let request: Promise<string> = Promise.resolve('idle');
    act(() => {
      request = result.current.verifyLocation(row);
    });
    const edited = location('l1', '/new');
    act(() => result.current.noteDraftChange(draft([edited])));

    await act(async () => {
      settle(listing('/old'));
      expect(await request).toBe('stale');
    });

    expect(result.current.locationVerification.l1).toMatchObject({
      status: 'idle',
      path: '/new',
    });
  });

  it('ignores a delayed answer from the previous Agent', async () => {
    let settle: (value: AgentDirectoryListing) => void = () => undefined;
    listDirectories.mockImplementationOnce(
      () => new Promise<AgentDirectoryListing>((resolve) => {
        settle = resolve;
      }),
    );
    const { result } = renderHook(() => useLocationVerification());
    const onA = location('l1', '/same', 'agent-a');
    act(() => result.current.resetVerification([onA], 'create'));

    let request: Promise<string> = Promise.resolve('idle');
    act(() => {
      request = result.current.verifyLocation(onA);
    });
    const onB = location('l1', '/same', 'agent-b');
    act(() => result.current.noteDraftChange(draft([onB])));

    await act(async () => {
      settle(listing('/same'));
      expect(await request).toBe('stale');
    });

    expect(result.current.locationVerification.l1).toMatchObject({
      status: 'idle',
      agent_id: 'agent-b',
    });
  });

  it('invalidates every transient answer when the connection changes', async () => {
    let connectionListener: () => void = () => undefined;
    vi.spyOn(agentDirectoryApi, 'onConnectionChange').mockImplementation(
      (listener: () => void) => {
        connectionListener = listener;
        return () => undefined;
      },
    );
    const { result } = renderHook(() => useLocationVerification());
    const row = location('l1');
    act(() => result.current.resetVerification([row], 'create'));
    await act(async () => {
      await result.current.verifyLocation(row);
    });
    expect(result.current.locationVerification.l1.status).toBe('verified');

    act(() => connectionListener());

    expect(result.current.locationVerification.l1.status).toBe('idle');
  });

  it('removes the answer of a deleted row', async () => {
    const { result } = renderHook(() => useLocationVerification());
    const row = location('l1');
    act(() => result.current.resetVerification([row], 'create'));
    await act(async () => {
      await result.current.verifyLocation(row);
    });

    act(() => result.current.noteDraftChange(draft([])));

    expect(result.current.locationVerification.l1).toBeUndefined();
  });
});
