import { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import { X } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';
import type { TerminalClientRect } from '@/platform/terminal-runtime/emulator';
import type { TerminalReferenceEngine } from '../engine';
import type { ReferencePresentationController } from '../presentation';
import type { ReferenceOccurrence, ReferenceWorkspaceTarget } from '../types';
import { computeMeasuredPopoverPosition, type MeasuredPopoverPlacement } from '../popoverPosition';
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

function readBottomInsetPx(container: HTMLDivElement | null): number {
  if (!container || typeof getComputedStyle !== 'function') {
    return 0;
  }
  const raw = getComputedStyle(container).paddingBottom;
  const parsed = Number.parseFloat(raw);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : 0;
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

function samePlacement(a: MeasuredPopoverPlacement, b: MeasuredPopoverPlacement): boolean {
  return (
    a.left === b.left &&
    a.top === b.top &&
    a.placement === b.placement &&
    a.maxHeight === b.maxHeight
  );
}

function useMeasuredPlacement(params: {
  open: boolean;
  containerRef: React.RefObject<HTMLDivElement | null>;
  popoverRef: React.RefObject<HTMLDivElement | null>;
  anchorRect: TerminalClientRect | null;
  phaseKey: string;
}): MeasuredPopoverPlacement {
  const { open, containerRef, popoverRef, anchorRect, phaseKey } = params;
  const [placement, setPlacement] = useState<MeasuredPopoverPlacement>(() =>
    computeMeasuredPopoverPosition({
      containerRect: undefined,
      anchorRect: null,
      popoverSize: { width: 0, height: 0 },
      bottomInsetPx: 0,
    }),
  );

  const measure = useCallback(() => {
    const container = containerRef.current;
    const popover = popoverRef.current;
    if (!container || !popover) {
      return;
    }
    const containerRect = container.getBoundingClientRect();
    const popRect = popover.getBoundingClientRect();
    const width = popRect.width > 0 ? popRect.width : popover.offsetWidth;
    const height = popRect.height > 0 ? popRect.height : popover.offsetHeight;
    const next = computeMeasuredPopoverPosition({
      containerRect,
      anchorRect,
      popoverSize: { width, height },
      bottomInsetPx: readBottomInsetPx(container),
    });
    setPlacement((prev) => (samePlacement(prev, next) ? prev : next));
  }, [anchorRect, containerRef, popoverRef]);

  useLayoutEffect(() => {
    if (!open) {
      return;
    }
    measure();
  }, [open, phaseKey, measure]);

  useEffect(() => {
    if (!open || typeof ResizeObserver === 'undefined') {
      return;
    }
    const ro = new ResizeObserver(() => measure());
    if (popoverRef.current) {
      ro.observe(popoverRef.current);
    }
    if (containerRef.current) {
      ro.observe(containerRef.current);
    }
    return () => ro.disconnect();
  }, [open, containerRef, popoverRef, measure]);

  return placement;
}

function stopLeak(event: React.SyntheticEvent): void {
  event.stopPropagation();
}

/**
 * Web-only anchored Hover Picker / Reference View host (#4877 SC-04/SC-07, #5828 SC-05).
 *
 * Rendered outside `.xterm`, measures actual DOM size via `useLayoutEffect` +
 * `ResizeObserver`, anchors to the matched span's union bounding box, respects
 * the bottom Context Capsule safe-area inset, and isolates all pointer/mouse/wheel
 * events so zero popover interactions leak into PTY mouse reporting.
 */
export function TerminalReferenceHoverPopover(props: TerminalReferenceHoverPopoverProps) {
  const { engine, presentation, containerRef, onLocateOccurrence, onOpenWorkspace, onOpenExternalUrl, onCopy, onPluginError } = props;
  const snapshot = useSyncExternalStore((cb) => presentation.subscribe(cb), () => presentation.snapshot);
  const popoverRef = useRef<HTMLDivElement>(null);
  const open = snapshot.surface === 'hover' && (snapshot.phase === 'picker' || snapshot.phase === 'view');

  usePopoverDismiss(open, popoverRef, presentation);
  const phaseKey = `${snapshot.phase ?? ''}:${snapshot.referenceId ?? ''}:${snapshot.selectedMatchId ?? ''}`;
  const pos = useMeasuredPlacement({
    open,
    containerRef,
    popoverRef,
    anchorRect: snapshot.anchorRect,
    phaseKey,
  });

  if (!open) { return null; }
  const resolved = presentation.resolveCurrent();
  if (!resolved) { return null; }

  return (
    <div
      ref={popoverRef}
      role="dialog"
      aria-label={snapshot.phase === 'picker' ? 'Open reference with' : 'Reference details'}
      data-testid="terminal-reference-popover"
      data-placement={pos.placement}
      className={cn(
        'pointer-events-auto absolute z-30 flex flex-col overflow-auto border border-border bg-popover p-[var(--nession-shell-space-3)] text-popover-foreground',
        'rounded-[var(--nession-radius-surface)] shadow-[var(--nession-elevation-floating)]',
      )}
      style={{
        left: `${pos.left}px`,
        top: `${pos.top}px`,
        width: 'min(22rem, calc(100% - 1rem))',
        maxHeight: `${pos.maxHeight}px`,
      }}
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
