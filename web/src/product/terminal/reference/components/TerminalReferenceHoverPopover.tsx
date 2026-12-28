import { useEffect, useRef, useSyncExternalStore } from 'react';
import { X } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';
import type { TerminalClientRect } from '@/platform/terminal-runtime/emulator';
import type { TerminalReferenceEngine } from '../engine';
import type { ReferencePresentationController } from '../presentation';
import type { ReferenceOccurrence, ReferenceWorkspaceTarget } from '../types';
import { ReferencePicker } from './ReferencePicker';
import { ReferenceViewHost } from './ReferenceViewHost';

export interface TerminalReferenceHoverPopoverProps {
  engine: TerminalReferenceEngine;
  presentation: ReferencePresentationController;
  containerRef: React.RefObject<HTMLDivElement | null>;
  onLocateOccurrence: (occurrence: ReferenceOccurrence) => boolean;
  onOpenWorkspace: (target: ReferenceWorkspaceTarget) => void;
  onOpenExternalUrl: (url: string) => void;
  onCopy?: (text: string) => Promise<boolean>;
  onPluginError?: (capabilityId: string, error: Error) => void;
}

const POPOVER_MARGIN = 8;
const POPOVER_EST_WIDTH = 340;
const POPOVER_EST_HEIGHT = 280;

function computePopoverPosition(
  containerRect: DOMRect | undefined,
  anchor: TerminalClientRect | null,
): { left: number; top: number } {
  if (!containerRect || !anchor) {
    return { left: POPOVER_MARGIN, top: POPOVER_MARGIN };
  }
  const rawLeft = anchor.left - containerRect.left;
  const rawTop = anchor.bottom - containerRect.top + 4;
  const maxLeft = Math.max(POPOVER_MARGIN, containerRect.width - POPOVER_EST_WIDTH - POPOVER_MARGIN);
  const maxTop = Math.max(POPOVER_MARGIN, containerRect.height - POPOVER_EST_HEIGHT - POPOVER_MARGIN);
  const left = Math.min(Math.max(POPOVER_MARGIN, rawLeft), maxLeft);
  const top = rawTop <= maxTop
    ? Math.max(POPOVER_MARGIN, rawTop)
    : Math.max(POPOVER_MARGIN, anchor.top - containerRect.top - POPOVER_EST_HEIGHT - 4);
  return { left, top };
}

function usePopoverDismiss(
  open: boolean,
  popoverRef: React.RefObject<HTMLDivElement | null>,
  presentation: ReferencePresentationController,
): void {
  useEffect(() => {
    if (!open) { return; }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.stopPropagation();
        presentation.dismiss();
      }
    };
    const onPointerDown = (event: PointerEvent) => {
      const node = popoverRef.current;
      if (!node) { return; }
      if (event.target instanceof Node && node.contains(event.target)) { return; }
      presentation.dismiss();
    };
    document.addEventListener('keydown', onKeyDown);
    document.addEventListener('pointerdown', onPointerDown, true);
    return () => {
      document.removeEventListener('keydown', onKeyDown);
      document.removeEventListener('pointerdown', onPointerDown, true);
    };
  }, [open, popoverRef, presentation]);
}

function stopLeak(event: React.SyntheticEvent): void {
  event.stopPropagation();
}

/**
 * Web-only anchored Hover Picker / Reference View host (#4877 SC-04/SC-07).
 *
 * Rendered outside `.xterm` and isolates pointer/mouse/wheel events so zero
 * popover interactions leak into PTY mouse reporting.
 */
export function TerminalReferenceHoverPopover(props: TerminalReferenceHoverPopoverProps) {
  const { engine, presentation, containerRef, onLocateOccurrence, onOpenWorkspace, onOpenExternalUrl, onCopy, onPluginError } = props;
  const snapshot = useSyncExternalStore((cb) => presentation.subscribe(cb), () => presentation.snapshot);
  const popoverRef = useRef<HTMLDivElement>(null);
  const open = snapshot.surface === 'hover' && (snapshot.phase === 'picker' || snapshot.phase === 'view');

  usePopoverDismiss(open, popoverRef, presentation);
  if (!open) { return null; }
  const resolved = presentation.resolveCurrent();
  if (!resolved) { return null; }

  const pos = computePopoverPosition(containerRef.current?.getBoundingClientRect(), snapshot.anchorRect);

  return (
    <div
      ref={popoverRef}
      role="dialog"
      aria-label={snapshot.phase === 'picker' ? 'Open reference with' : 'Reference details'}
      data-testid="terminal-reference-popover"
      className={cn(
        'pointer-events-auto absolute z-30 flex flex-col overflow-auto border border-border bg-popover p-[var(--nession-shell-space-3)] text-popover-foreground',
        'rounded-[var(--nession-radius-surface)] shadow-[var(--nession-elevation-floating)]',
      )}
      style={{ left: `${pos.left}px`, top: `${pos.top}px`, width: 'min(22rem, calc(100% - 1rem))', maxHeight: '22rem' }}
      onPointerEnter={() => presentation.setPointerInPanel(true)}
      onPointerLeave={() => presentation.setPointerInPanel(false)}
      onPointerDown={stopLeak}
      onPointerUp={stopLeak}
      onMouseDown={stopLeak}
      onMouseUp={stopLeak}
      onClick={stopLeak}
      onDoubleClick={stopLeak}
      onWheel={stopLeak}
      onContextMenu={stopLeak}
    >
      {snapshot.phase === 'picker' ? (
        <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
          <div className="flex items-center gap-[var(--nession-shell-space-2)] border-b border-border pb-[var(--nession-shell-space-2)]">
            <h3 className={cn('flex-1 text-foreground', chromeSansRole('primary'))}>Open with</h3>
            <Button type="button" size="icon" variant="ghost" aria-label="Close reference picker" data-testid="terminal-reference-close" onClick={() => presentation.dismiss()}>
              <X className="size-[length:var(--nession-icon-sm)]" />
            </Button>
          </div>
          <ReferencePicker reference={resolved.reference} matches={resolved.matches} registry={engine.registry} onSelectMatch={(matchId) => presentation.selectMatch(matchId)} />
        </div>
      ) : resolved.selectedMatch ? (
        <ReferenceViewHost
          engine={engine}
          reference={resolved.reference}
          matches={resolved.matches}
          selectedMatch={resolved.selectedMatch}
          occurrence={resolved.occurrence}
          surface="hover"
          experience="web"
          onSelectMatch={(matchId) => presentation.selectMatch(matchId)}
          onBack={() => presentation.back()}
          onClose={() => presentation.dismiss()}
          onLocateOccurrence={onLocateOccurrence}
          onOpenWorkspace={onOpenWorkspace}
          onOpenExternalUrl={onOpenExternalUrl}
          onCopy={onCopy}
          onPluginError={onPluginError}
        />
      ) : null}
    </div>
  );
}
