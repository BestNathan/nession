import { useState } from 'react';
import { ImagesPanel } from '@/capabilities/images';
import { cn } from '@/shared/lib/utils';
import { useSessionImageMounts } from '../hooks/useSessionImageMounts';
import { SandboxDistributionPanel } from './SandboxDistributionPanel';
import { SandboxMountsPanel } from './SandboxMountsPanel';
import { SessionImageMountDialog } from './SessionImageMountDialog';

/**
 * The Sandbox Images section (#3408, #4887).
 *
 * The Server registry is still global and Server-owned; this section is the
 * Session-scoped presentation. Library and Builds reuse the canonical Images
 * capability rather than creating a second registry or build flow. Distribution
 * observes the current Session's Agent cache (#3412), and Mounts observes
 * actual Session Image usage and manages temporary manual read-only mounts
 * without requiring Sandbox entry (#4887).
 */
export function SandboxImagesPanel({
  experience,
  sessionId,
}: {
  experience: 'web' | 'app';
  sessionId: string | null;
}) {
  const mountsState = useSessionImageMounts(sessionId);
  const [mountDialogOpen, setMountDialogOpen] = useState(false);
  const [mountInitialDigest, setMountInitialDigest] = useState<string | null>(null);

  const openMountDialog = (digest?: string) => {
    setMountInitialDigest(digest ?? null);
    setMountDialogOpen(true);
  };

  return (
    <div
      data-testid="sandbox-images"
      className={cn(
        'flex min-w-0 flex-col',
        experience === 'web' && 'min-h-0 flex-1 overflow-y-auto',
      )}
    >
      <ImagesPanel
        experience={experience}
        distribution={<SandboxDistributionPanel sessionId={sessionId} />}
        mounts={
          <SandboxMountsPanel
            sessionId={sessionId}
            state={mountsState}
            onOpenAddMount={() => openMountDialog()}
          />
        }
        onMountImage={sessionId ? (digest) => openMountDialog(digest) : undefined}
      />
      <SessionImageMountDialog
        open={mountDialogOpen}
        onOpenChange={setMountDialogOpen}
        initialDigest={mountInitialDigest}
        onMount={mountsState.mountImage}
      />
    </div>
  );
}
