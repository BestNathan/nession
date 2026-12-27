import { Link2 } from 'lucide-react';
import { TERMINAL_REFERENCES_ID } from '@/product/terminal/terminalReferences';
import { TerminalReferencesPeek } from '@/product/terminal/reference';
import type { CapsuleProjectionBinding } from './capsuleProjections';

/**
 * Context Capsule projection for Terminal References (#4877 SC-06).
 *
 * Uses the exact same SessionReferenceStore & ReferencePresentationController
 * as Web hover. Never opens Workspace automatically or intercepts Terminal taps.
 */
export const referencesProjection: CapsuleProjectionBinding = {
  id: TERMINAL_REFERENCES_ID,
  icon: Link2,
  requiresSession: true,
  requiresReferenceRuntime: true,
  body: ({ referenceRuntime, onDismiss }) => {
    if (!referenceRuntime) {
      return null;
    }
    return (
      <TerminalReferencesPeek
        engine={referenceRuntime.engine}
        presentation={referenceRuntime.presentation}
        experience={referenceRuntime.experience}
        onLocateOccurrence={referenceRuntime.locateOccurrence}
        onOpenWorkspace={referenceRuntime.openWorkspace}
        onOpenExternalUrl={referenceRuntime.openExternalUrl}
        onDismissHost={() => onDismiss?.()}
      />
    );
  },
};
