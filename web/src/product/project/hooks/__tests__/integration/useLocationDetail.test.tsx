import { act, renderHook, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ProjectLocation } from '@/product/project/types';
import { DEFAULT_CHECKOUT_POLICY } from '@/product/project/model/locationHelpers';

const mocks = vi.hoisted(() => ({
  connectionRevision: vi.fn(() => 1),
  observeLocation: vi.fn(),
  listWorktrees: vi.fn(),
  createWorktree: vi.fn(),
  removeWorktree: vi.fn(),
  deleteLocation: vi.fn(),
}));

vi.mock('@/product/project', () => ({
  projectsApi: mocks,
}));

import { useLocationDetail } from '@/product/project/hooks/useLocationDetail';

const LOCATION: ProjectLocation = {
  location_id: 'loc-1',
  project_id: 'project-1',
  name: 'Repo',
  is_default: true,
  kind: { type: 'existing', agent_id: 'a1', path: '/srv/repo' },
  checkout_policy: { ...DEFAULT_CHECKOUT_POLICY },
  created_at: 1,
  updated_at: 1,
};

describe('useLocationDetail (#5787)', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    mocks.connectionRevision.mockReturnValue(1);
    mocks.observeLocation.mockResolvedValue({
      location_id: LOCATION.location_id,
      availability: 'verified',
      observed_at: 100,
    });
    mocks.listWorktrees.mockResolvedValue([]);
  });

  it('skips loading when disconnected or null location', async () => {
    mocks.connectionRevision.mockReturnValue(0);
    const { result } = renderHook(() => useLocationDetail('project-1', LOCATION));
    expect(result.current.observation).toBeNull();
    expect(mocks.observeLocation).not.toHaveBeenCalled();

    mocks.connectionRevision.mockReturnValue(1);
    const nullHook = renderHook(() => useLocationDetail('project-1', null));
    let ok = true;
    await act(async () => {
      ok = await nullHook.result.current.createWorktree({ branch: 'feat' });
    });
    expect(ok).toBe(false);
    await act(async () => {
      ok = await nullHook.result.current.removeWorktree('/tmp/wt');
    });
    expect(ok).toBe(false);
    await act(async () => {
      ok = await nullHook.result.current.deleteLocation();
    });
    expect(ok).toBe(false);
  });

  it('handles worktree create validation, success, failure, and clearMessages', async () => {
    const { result } = renderHook(() => useLocationDetail('project-1', LOCATION));
    await waitFor(() => expect(result.current.observation).not.toBeNull());

    let ok = true;
    await act(async () => {
      ok = await result.current.createWorktree({ branch: '   ' });
    });
    expect(ok).toBe(false);
    expect(result.current.error).toBe('Branch name is required');

    mocks.createWorktree.mockResolvedValueOnce({ success: true });
    await act(async () => {
      ok = await result.current.createWorktree({
        branch: 'feat/x',
        baseRef: 'origin/main',
        slug: 'x',
      });
    });
    expect(ok).toBe(true);
    expect(result.current.notice).toContain('feat/x');

    mocks.createWorktree.mockRejectedValueOnce(new Error('git fetch failed'));
    await act(async () => {
      ok = await result.current.createWorktree({ branch: 'feat/fail' });
    });
    expect(ok).toBe(false);
    expect(result.current.error).toBe('git fetch failed');

    act(() => result.current.clearMessages());
    expect(result.current.error).toBeNull();
    expect(result.current.notice).toBeNull();
  });

  it('handles removeWorktree success/failure and deleteLocation success/failure', async () => {
    const onChanged = vi.fn();
    const onDeleted = vi.fn();
    const { result } = renderHook(() =>
      useLocationDetail('project-1', LOCATION, onChanged, onDeleted),
    );
    await waitFor(() => expect(result.current.observation).not.toBeNull());

    mocks.removeWorktree.mockResolvedValueOnce({ success: true, status: 'removed' });
    let ok = false;
    await act(async () => {
      ok = await result.current.removeWorktree('/tmp/wt/a');
    });
    expect(ok).toBe(true);
    expect(result.current.notice).toBe('Worktree removed.');

    mocks.removeWorktree.mockRejectedValueOnce(new Error('rpc lost'));
    await act(async () => {
      ok = await result.current.removeWorktree('/tmp/wt/b');
    });
    expect(ok).toBe(false);
    expect(result.current.error).toBe('rpc lost');

    mocks.removeWorktree.mockResolvedValueOnce({ success: false, error: 'Blocked' });
    await act(async () => {
      ok = await result.current.removeWorktree('/tmp/wt/c');
    });
    expect(ok).toBe(false);
    expect(result.current.error).toBe('Blocked');

    mocks.deleteLocation.mockRejectedValueOnce(new Error('still bound'));
    await act(async () => {
      ok = await result.current.deleteLocation();
    });
    expect(ok).toBe(false);
    expect(result.current.error).toBe('still bound');

    mocks.deleteLocation.mockResolvedValueOnce(undefined);
    await act(async () => {
      ok = await result.current.deleteLocation();
    });
    expect(ok).toBe(true);
    expect(onChanged).toHaveBeenCalledTimes(1);
    expect(onDeleted).toHaveBeenCalledTimes(1);
  });

  it('surfaces observe failures cleanly', async () => {
    mocks.observeLocation.mockRejectedValueOnce(new Error('agent offline'));
    const { result } = renderHook(() => useLocationDetail('project-1', LOCATION));
    await waitFor(() => expect(result.current.error).toBe('agent offline'));
  });
});
