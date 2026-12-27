import { useEffect, useSyncExternalStore } from 'react';
import { ArrowLeft, ChevronRight } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';
import type { TerminalReferenceEngine } from '../engine';
import type { ReferencePresentationController } from '../presentation';
import type {
  ReferenceExperience,
  ReferenceOccurrence,
  ReferenceWorkspaceTarget,
  TerminalReference,
} from '../types';
import { ReferencePicker } from './ReferencePicker';
import { ReferenceViewHost } from './ReferenceViewHost';

export interface TerminalReferencesPeekProps {
  engine: TerminalReferenceEngine;
  presentation: ReferencePresentationController;
  experience: ReferenceExperience;
  onLocateOccurrence: (occurrence: ReferenceOccurrence) => boolean;
  onOpenWorkspace: (target: ReferenceWorkspaceTarget) => void;
  onOpenExternalUrl: (url: string) => void;
  onDismissHost: () => void;
  onCopy?: (text: string) => Promise<boolean>;
  onPluginError?: (capabilityId: string, error: Error) => void;
}

function ReferenceRow({
  reference,
  engine,
  onSelect,
}: {
  reference: TerminalReference;
  engine: TerminalReferenceEngine;
  onSelect: () => void;
}) {
  const labels = reference.matches
    .map((match) => engine.registry.getContribution(match.capabilityId)?.label ?? match.capabilityId)
    .join(' · ');

  return (
    <button
      type="button"
      data-testid={`terminal-reference-item-${reference.id}`}
      className={cn(
        'flex w-full items-center gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)] text-left',
        'transition-colors hover:bg-accent focus-visible:outline-solid focus-visible:outline-[length:var(--nession-focus-ring-width)] focus-visible:outline-ring',
      )}
      onClick={onSelect}
    >
      <span className="flex min-w-0 flex-1 flex-col">
        <span className={cn('truncate text-foreground', chromeMonoRole('secondary'))}>
          {reference.target.label}
        </span>
        <span className={cn('truncate text-muted-foreground', chromeSansRole('metadata'))}>
          {labels}
        </span>
      </span>
      <ChevronRight className="size-[length:var(--nession-icon-sm)] shrink-0 text-muted-foreground" />
    </button>
  );
}

function ReferenceSection({
  title,
  testId,
  items,
  engine,
  onSelect,
}: {
  title: string;
  testId: string;
  items: readonly TerminalReference[];
  engine: TerminalReferenceEngine;
  onSelect: (ref: TerminalReference) => void;
}) {
  if (items.length === 0) {
    return null;
  }
  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-1)]" data-testid={testId}>
      <p className={cn('px-[var(--nession-shell-space-2)] text-muted-foreground', chromeSansRole('metadata'))}>
        {title}
      </p>
      {items.map((ref) => (
        <ReferenceRow key={ref.id} reference={ref} engine={engine} onSelect={() => onSelect(ref)} />
      ))}
    </div>
  );
}

/**
 * References Peek rendered inside the existing Context Capsule `PeekHost`
 * on both Web and App (#4877 SC-06).
 */
export function TerminalReferencesPeek(props: TerminalReferencesPeekProps) {
  const { engine, presentation, experience, onLocateOccurrence, onOpenWorkspace, onOpenExternalUrl, onDismissHost, onCopy, onPluginError } = props;
  useEffect(() => {
    presentation.openCapsuleList();
    return () => {
      if (presentation.snapshot.surface === 'capsule') {
        presentation.dismiss();
      }
    };
  }, [presentation]);

  const listSnapshot = useSyncExternalStore((cb) => engine.store.subscribe(cb), () => engine.store.listForCapsule());
  const presSnapshot = useSyncExternalStore((cb) => presentation.subscribe(cb), () => presentation.snapshot);

  if (presSnapshot.surface === 'capsule' && presSnapshot.phase === 'picker') {
    const resolved = presentation.resolveCurrent();
    if (resolved) {
      return (
        <div data-testid="terminal-references-peek" className="flex flex-col gap-[var(--nession-shell-space-2)]">
          <div className="flex items-center gap-[var(--nession-shell-space-2)] border-b border-border pb-[var(--nession-shell-space-2)]">
            <Button type="button" size="icon" variant="ghost" aria-label="Back to references" data-testid="terminal-reference-back" onClick={() => presentation.back()}>
              <ArrowLeft className="size-[length:var(--nession-icon-sm)]" />
            </Button>
            <h3 className={cn('flex-1 text-foreground', chromeSansRole('primary'))}>Open with</h3>
          </div>
          <ReferencePicker reference={resolved.reference} matches={resolved.matches} registry={engine.registry} onSelectMatch={(matchId) => presentation.selectMatch(matchId)} />
        </div>
      );
    }
  }

  if (presSnapshot.surface === 'capsule' && presSnapshot.phase === 'view') {
    const resolved = presentation.resolveCurrent();
    if (resolved?.selectedMatch) {
      return (
        <div data-testid="terminal-references-peek">
          <ReferenceViewHost
            engine={engine}
            reference={resolved.reference}
            matches={resolved.matches}
            selectedMatch={resolved.selectedMatch}
            occurrence={resolved.occurrence}
            surface="capsule"
            experience={experience}
            onSelectMatch={(matchId) => presentation.selectMatch(matchId)}
            onBack={() => presentation.back()}
            onClose={onDismissHost}
            onLocateOccurrence={onLocateOccurrence}
            onOpenWorkspace={onOpenWorkspace}
            onOpenExternalUrl={onOpenExternalUrl}
            onCopy={onCopy}
            onPluginError={onPluginError}
          />
        </div>
      );
    }
  }

  const total = listSnapshot.visible.length + listSnapshot.recent.length;
  return (
    <div data-testid="terminal-references-peek" className="flex flex-col gap-[var(--nession-shell-space-3)]">
      {total === 0 ? (
        <p className={cn('py-[var(--nession-shell-space-2)] text-muted-foreground', chromeSansRole('secondary'))}>
          No references discovered in this Session yet.
        </p>
      ) : null}
      <ReferenceSection title="Visible" testId="terminal-references-visible" items={listSnapshot.visible} engine={engine} onSelect={(ref) => presentation.openPickerForReference(ref, 'capsule')} />
      <ReferenceSection title="Recent" testId="terminal-references-recent" items={listSnapshot.recent} engine={engine} onSelect={(ref) => presentation.openPickerForReference(ref, 'capsule')} />
    </div>
  );
}
