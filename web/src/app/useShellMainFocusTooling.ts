import { useCallback } from 'react';
import type { CapabilityId } from '@/product/capability';
import type { CapabilityFocus } from '@/app/workspace/workspaceContext';
import type { Surface } from '@/app/patterns/SessionHeader';

/** Tool changes and capsule → Workspace handoff with focus (#1175). */
export function useShellMainFocusTooling(
  setFocus: (focus: CapabilityFocus | undefined) => void,
  onToolChange: (tool: CapabilityId) => void,
  onSurfaceChange: (surface: Surface) => void,
  onWorkspaceFocus?: (focus: CapabilityFocus) => void,
) {
  const openTool = useCallback(
    (id: CapabilityId) => {
      setFocus(undefined);
      onToolChange(id);
    },
    [onToolChange, setFocus],
  );

  const openWorkspaceFromCapsule = useCallback(
    (id: CapabilityId, resourceId?: string) => {
      const focus = { capabilityId: id, resourceId };
      setFocus(focus);
      // The App's Workspace is a sibling `ShellMain`, so its local focus state
      // cannot carry this handoff; the Experience forwards it to the layer it
      // is about to open (#4711). Web remains local because the Workspace panel
      // is inside this same ShellMain.
      onWorkspaceFocus?.(focus);
      onToolChange(id);
      onSurfaceChange('workspace');
    },
    [setFocus, onToolChange, onSurfaceChange, onWorkspaceFocus],
  );

  return { openTool, openWorkspaceFromCapsule };
}
