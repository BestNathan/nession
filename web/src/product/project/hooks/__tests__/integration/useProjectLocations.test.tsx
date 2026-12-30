import { act, renderHook } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { useProjectLocations } from '@/product/project/hooks/useProjectLocations';
import { DEFAULT_CHECKOUT_POLICY } from '@/product/project/model/locationHelpers';
import type { ProjectLocation } from '@/product/project/types';

function makeLocation(id: string, isDefault = false): ProjectLocation {
  return {
    location_id: id,
    project_id: 'project-1',
    name: id,
    is_default: isDefault,
    kind: { type: 'existing', agent_id: 'a1', path: `/srv/${id}` },
    checkout_policy: { ...DEFAULT_CHECKOUT_POLICY },
    created_at: 1,
    updated_at: 1,
  };
}

describe('useProjectLocations (#5787)', () => {
  it('appends new default location, clears old default, updates existing, and removes', () => {
    const onChanged = vi.fn();
    const initial = [makeLocation('loc-1', true)];
    const { result, rerender } = renderHook(
      ({ projectId, locs }) => useProjectLocations(projectId, locs, onChanged),
      { initialProps: { projectId: 'project-1', locs: initial } },
    );

    expect(result.current.locations).toEqual(initial);

    act(() => {
      result.current.upsertLocation(makeLocation('loc-2', true));
    });
    expect(result.current.locations.map((l) => [l.location_id, l.is_default])).toEqual([
      ['loc-1', false],
      ['loc-2', true],
    ]);

    act(() => {
      result.current.upsertLocation({ ...makeLocation('loc-1', false), name: 'Updated' });
    });
    expect(result.current.locations.find((l) => l.location_id === 'loc-1')?.name).toBe('Updated');

    act(() => {
      result.current.removeLocation('loc-2');
    });
    expect(result.current.locations.map((l) => l.location_id)).toEqual(['loc-1']);
    expect(onChanged).toHaveBeenCalledTimes(3);

    const nextInitial = [makeLocation('loc-9', true)];
    rerender({ projectId: 'project-2', locs: nextInitial });
    expect(result.current.locations).toEqual(nextInitial);
  });
});
