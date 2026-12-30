import { Loader2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { TerminalController } from '@/platform/terminal-runtime/controller/TerminalController';
import { TerminalViewport } from '@/product/terminal/components/TerminalViewport';
import { TerminalInputOverlay } from '@/product/terminal/components/input/TerminalInputOverlay';
import type { TerminalStatus } from '@/product/terminal/state/session';
import type {
  ReferenceExperience,
  ReferenceOccurrence,
  ReferencePresentationController,
  ReferenceWorkspaceTarget,
  TerminalReferenceEngine,
} from '@/product/terminal/reference';

interface TerminalPaneProps {
  sessionId: string;
  controller: TerminalController | null;
  terminalState: TerminalStatus;
  viewportReady: boolean;
  onRetry?: () => void;
  onOpenWorkspaceFile?: (path: string, line?: number, column?: number) => void;
  experience?: ReferenceExperience;
  referenceEngine?: TerminalReferenceEngine;
  referencePresentation?: ReferencePresentationController;
  onBindReferenceController?: (controller: TerminalController | null) => void;
  onLocateReference?: (occurrence: ReferenceOccurrence) => boolean;
  onOpenReferenceWorkspace?: (target: ReferenceWorkspaceTarget) => void;
  onOpenExternalUrl?: (url: string) => void;
  /** False while this client may not send input (observer/reconnect/switch). */
  inputDisabled?: boolean;
  /** The App shell's reserved edge band, supplied by the App layer. */
  touchEdgeReservation?: (target: EventTarget | null, clientX: number) => boolean;
}

/**
 * Session-first native terminal viewport — xterm only, no legacy relay banner.
 * Connection lifecycle is shown in SessionHeader / ConnectionStatus.
 */
export function TerminalPane({
  sessionId,
  controller,
  terminalState,
  viewportReady,
  onRetry,
  onOpenWorkspaceFile,
  experience = 'web',
  referenceEngine,
  referencePresentation,
  onBindReferenceController,
  onLocateReference,
  onOpenReferenceWorkspace,
  onOpenExternalUrl,
  inputDisabled = false,
  touchEdgeReservation,
}: TerminalPaneProps) {
  const showViewport = Boolean(controller) && viewportReady;
  const connecting = terminalState === 'connecting' || terminalState === 'connected'
    || terminalState === 'reconnecting';
  const showBlockingLoader = terminalState !== 'failed' && (!controller || !viewportReady);

  return (
    <div className="relative flex min-h-0 min-w-0 flex-1 flex-col" data-testid="terminal-pane">
      {terminalState === 'failed' ? (
        <div className="flex shrink-0 items-center justify-center gap-[var(--nession-shell-space-2)] px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-1)] text-muted-foreground">
          <span role="status" className={chromeSansRole('secondary')}>Terminal connection unavailable</span>
          {onRetry ? <Button type="button" size="sm" variant="ghost" onClick={() => onRetry()}>Retry</Button> : null}
        </div>
      ) : null}
      <div className="relative min-h-0 flex-1">
        {showViewport ? (
          <TerminalViewport
            controller={controller}
            onOpenWorkspaceFile={onOpenWorkspaceFile}
            experience={experience}
            referenceEngine={referenceEngine}
            referencePresentation={referencePresentation}
            onBindReferenceController={onBindReferenceController}
            onLocateReference={onLocateReference}
            onOpenReferenceWorkspace={onOpenReferenceWorkspace}
            onOpenExternalUrl={onOpenExternalUrl}
            inputDisabled={inputDisabled}
            touchEdgeReservation={touchEdgeReservation}
          />
        ) : null}
        {showBlockingLoader ? (
          <div
            data-testid="terminal-loading"
            className="absolute inset-0 flex items-center justify-center bg-terminal-background"
          >
            <Loader2 className="size-[length:var(--nession-control-md)] animate-spin text-muted-foreground" />
          </div>
        ) : null}
        {showViewport && connecting ? (
          <div
            data-testid="terminal-connecting"
            className="pointer-events-none absolute inset-0 flex items-center justify-center bg-terminal-background/60"
          >
            <Loader2 className="size-[length:var(--nession-control-sm)] animate-spin text-muted-foreground" />
          </div>
        ) : null}
      </div>
      {showViewport ? <TerminalInputOverlay sessionId={sessionId} /> : null}
    </div>
  );
}
