import { useCallback, useEffect, useState } from 'react';
import type { ProjectLocation } from '@/product/project/types';

/**
 * Local live mirror of a Project's Locations inside `ProjectDetailContent` (#5787).
 *
 * Keeps Location add/edit/delete immediately visible while notifying any parent
 * refresher. Lives under `hooks/` so `ProjectDetail` has no `use*` hook calls.
 */
export function useProjectLocations(
  projectId: string,
  initialLocations: ProjectLocation[],
  onLocationsChanged?: () => Promise<void> | void,
) {
  const [locations, setLocations] = useState<ProjectLocation[]>(initialLocations);

  useEffect(() => {
    setLocations(initialLocations);
  }, [projectId, initialLocations]);

  const upsertLocation = useCallback(
    (saved: ProjectLocation) => {
      setLocations((prev) => {
        const exists = prev.some((item) => item.location_id === saved.location_id);
        const normalized = prev.map((item) =>
          saved.is_default && item.location_id !== saved.location_id
            ? { ...item, is_default: false }
            : item,
        );
        return exists
          ? normalized.map((item) =>
              item.location_id === saved.location_id ? saved : item,
            )
          : [...normalized, saved];
      });
      void onLocationsChanged?.();
    },
    [onLocationsChanged],
  );

  const removeLocation = useCallback(
    (locationId: string) => {
      setLocations((prev) => prev.filter((item) => item.location_id !== locationId));
      void onLocationsChanged?.();
    },
    [onLocationsChanged],
  );

  return { locations, upsertLocation, removeLocation };
}
