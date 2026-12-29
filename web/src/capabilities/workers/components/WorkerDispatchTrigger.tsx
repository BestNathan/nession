import { useState } from 'react';
import { Bot } from 'lucide-react';
import { Button } from '@/components/ui/button';
import type { WorkerRunResponsePayload } from '../WorkerPlugin';
import type { WorkerWorkPreviewInput } from '../model';
import { useWorkers } from '../hooks/useWorkers';
import { WorkerRunDialog } from './WorkerRunDialog';

export interface WorkDispatchWithWorkerProps {
  work: WorkerWorkPreviewInput;
  /** Optional Session ID whose live Git context resolves `github_issue` refs. */
  sourceSessionId?: string;
  /** Optional Project scope hint for filtering Workers. */
  projectId?: string;
  /** Callback fired immediately after a Session + Work binding is created. */
  onLaunched?: (receipt: WorkerRunResponsePayload) => void;
  variant?: 'default' | 'outline' | 'secondary' | 'ghost';
  size?: 'sm' | 'default';
  label?: string;
}

/**
 * Reusable `#2541` Work dispatch entry point (#5770).
 *
 * Mounted on the live GitHub Issue reader today and ready to drop straight into
 * `#2541`'s `WorkDispatchPanel` once that branch merges.
 */
export function WorkerDispatchTrigger({
  work,
  sourceSessionId,
  projectId,
  onLaunched,
  variant = 'outline',
  size = 'sm',
  label = 'Dispatch with Worker',
}: WorkDispatchWithWorkerProps) {
  const [open, setOpen] = useState(false);
  const { workers, mutating, runWorker } = useWorkers({
    projectId,
    active: open,
  });

  return (
    <>
      <Button
        type="button"
        variant={variant}
        size={size}
        data-testid="work-dispatch-with-worker-button"
        onClick={() => setOpen(true)}
      >
        <Bot aria-hidden className="size-[length:var(--nession-icon-sm)]" />
        {label}
      </Button>
      {open ? (
        <WorkerRunDialog
          open={open}
          title="Dispatch with Worker"
          onOpenChange={setOpen}
          workers={workers}
          lockedWork={work}
          sourceSessionId={sourceSessionId}
          submitting={mutating}
          onRun={runWorker}
          onClose={() => setOpen(false)}
          onLaunched={onLaunched}
        />
      ) : null}
    </>
  );
}
