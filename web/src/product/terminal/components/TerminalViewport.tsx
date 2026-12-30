import { useEffect, useRef, useLayoutEffect } from 'react';
import { cn } from '@/shared/lib/utils';
import type { TerminalController } from '@/platform/terminal-runtime/controller/TerminalController';
import {
  TerminalReferenceHighlightOverlay,
  TerminalReferenceHoverPopover,
  type ReferenceExperience,
  type ReferenceOccurrence,
  type ReferencePresentationController,
  type ReferenceWorkspaceTarget,
  type TerminalReferenceEngine,
} from '@/product/terminal/reference';
import { DirectionPadOverlay } from './DirectionPadOverlay';
import { useTerminalDirectionPad } from '../hooks/useTerminalDirectionPad';

/**
 * The terminal well's box and inset, exported so a second xterm mount cannot
 * drift from this one.
 *
 * `FixtureTerminal` mounts a bare xterm into the same `TerminalSurface` (it has
 * no transport, so it cannot use a `TerminalController`), and it used to spell
 * its own `h-full w-full`. With a zero inset on both sides that happened to
 * agree; the moment the well gained the Experience inset, two spellings meant
 * the canonical screens drew a terminal the product no longer draws — and the
 * inset would then be in no visual baseline at all.
 *
 * ## The inset
 *
 * Three sides take the Experience inset (`experience.{web,app}.terminal.pad*`,
 * `--nession-terminal-pad-x` / `--nession-terminal-pad-y`): the mockup's `.term` draws
 * `padding: 18px 18px 52px`, and this box-border element spends those as real
 * inset so the first line is not flush against the well's edge.
 *
 * The fourth is **not** the mockup's literal. Its 52px bottom is the resting
 * capsule's own box (14px bottom margin + a 36px capsule + 2), i.e. the
 * clearance already measured into `--nession-local-terminal-content-bottom-inset` from the
 * live capsule geometry — and the capsule here is not the mockup's 26px control
 * on a 14px margin, it is the contract's `control.md` band, so the real
 * clearance differs and is the number that must win. Freezing a reserve instead
 * would be the anti-pattern `terminal-surface.md` names outright: "shrink the
 * terminal grid with large fixed padding to reserve hypothetical UI".
 */
export const terminalViewportBoxClass = 'relative h-full w-full box-border bg-terminal-background';

/** The Experience inset, as a class: `px` plus top only — see the note above. */
export const terminalViewportInsetClass =
  'px-[length:var(--nession-terminal-pad-x)] pt-[length:var(--nession-terminal-pad-y)]';

function attachPassiveHoverListeners(params: {
  container: HTMLDivElement;
  controller: TerminalController | null;
  referenceEngine: TerminalReferenceEngine;
  referencePresentation: ReferencePresentationController;
  lastPointerRef: React.MutableRefObject<{ x: number; y: number } | null>;
}): () => void {
  const { container, controller, referenceEngine, referencePresentation, lastPointerRef } = params;
  const onPointerMove = (event: PointerEvent) => {
    if (event.pointerType === 'touch' || event.buttons !== 0) {
      lastPointerRef.current = null;
      referencePresentation.cancelHoverEnter();
      referencePresentation.clearHoverHighlight();
      return;
    }
    if (
      event.target instanceof Element &&
      event.target.closest('[data-testid="terminal-reference-popover"]')
    ) {
      return;
    }
    lastPointerRef.current = { x: event.clientX, y: event.clientY };
    const hit = referenceEngine.hitTest(event.clientX, event.clientY);
    if (hit) {
      referencePresentation.scheduleHoverOpen(hit);
    } else {
      referencePresentation.clearHoverHighlight();
      referencePresentation.scheduleHoverClose();
    }
  };
  const onPointerDown = () => { lastPointerRef.current = null; };
  const onPointerLeave = () => {
    lastPointerRef.current = null;
    referencePresentation.clearHoverHighlight();
    referencePresentation.scheduleHoverClose();
  };
  const observerUnsub = controller?.contentObserver.subscribe((change) => {
    if (
      change.kind !== 'scroll' &&
      change.kind !== 'resize' &&
      change.kind !== 'buffer-change' &&
      change.kind !== 'clear' &&
      change.kind !== 'reset'
    ) {
      return;
    }
    const snap = referencePresentation.snapshot;
    if (change.kind === 'buffer-change' || change.kind === 'clear' || change.kind === 'reset') {
      if (snap.surface === 'hover' || snap.highlightRects.length > 0) {
        referencePresentation.dismiss();
      }
      return;
    }
    if (snap.pinned && snap.surface === 'hover') {
      const resolved = referencePresentation.resolveCurrent();
      if (resolved?.occurrence && controller) {
        referencePresentation.updateHighlightRects(
          controller.contentObserver.spanClientRects(resolved.occurrence.span),
        );
      }
      return;
    }
    if (snap.surface === 'hover' || snap.highlightRects.length > 0) {
      referencePresentation.dismiss();
    }
  });
  const storeUnsub = referenceEngine.store.subscribe(() => {
    const pt = lastPointerRef.current;
    const snap = referencePresentation.snapshot;
    if (!pt || snap.pinned || snap.surface !== null || snap.highlightRects.length > 0) {
      return;
    }
    const hit = referenceEngine.hitTest(pt.x, pt.y);
    if (hit) {
      referencePresentation.scheduleHoverOpen(hit);
    }
  });
  container.addEventListener('pointermove', onPointerMove, { passive: true });
  container.addEventListener('pointerdown', onPointerDown, { passive: true });
  container.addEventListener('pointerleave', onPointerLeave, { passive: true });
  return () => {
    observerUnsub?.();
    storeUnsub();
    container.removeEventListener('pointermove', onPointerMove);
    container.removeEventListener('pointerdown', onPointerDown);
    container.removeEventListener('pointerleave', onPointerLeave);
  };
}

/**
 * Pure DOM mount point for xterm.
 *
 * Owns a single container div; on mount (or when the controller changes) the
 * controller opens xterm inside it, and on unmount the controller is detached
 * and the container is cleared. The terminal-coloured background paints
 * whatever part of the container is not covered by the xterm mount element.
 */
export function TerminalViewport({
  controller,
  experience = 'web',
  referenceEngine,
  referencePresentation,
  onBindReferenceController,
  onLocateReference,
  onOpenReferenceWorkspace,
  onOpenExternalUrl,
  inputDisabled = false,
  touchEdgeReservation,
}: {
  controller: TerminalController | null;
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
}) {
  const containerRef = useRef<HTMLDivElement>(null);
  const lastPointerRef = useRef<{ x: number; y: number } | null>(null);
  const directionPad = useTerminalDirectionPad({
    containerRef,
    controller,
    inputDisabled,
    touchEdgeReservation,
  });

  // Mount/unmount only. A transport swap is pushed to the controller by the
  // SessionRuntime itself (#1309) — no epoch prop, no React-driven rewire.
  // Direct click/tap link activation is intentionally removed (#4877 SC-04/SC-07):
  // references are disclosed passively via Web hover Picker or Capsule Peek.
  useLayoutEffect(() => {
    const container = containerRef.current;
    if (!container || !controller) { return; }
    controller.attach(container);
    onBindReferenceController?.(controller);
    return () => {
      onBindReferenceController?.(null);
      controller.detach();
    };
  }, [controller, onBindReferenceController]);

  useEffect(() => {
    if (!controller || !referenceEngine) {
      return;
    }
    return referenceEngine.attachObserver(controller.contentObserver);
  }, [controller, referenceEngine]);

  // Passive Web pointer hover observer (#4877 SC-04/SC-07, #5793 SC-05):
  // renders immediate 0ms range highlight ahead of the 300ms Hover Picker,
  // recomputes/clears highlight on scroll/resize/invalidation, and never
  // intercepts clicks, drags, wheel, selection, or PTY mouse reporting.
  useEffect(() => {
    const container = containerRef.current;
    if (experience !== 'web' || !container || !referenceEngine || !referencePresentation) {
      return;
    }
    return attachPassiveHoverListeners({
      container,
      controller,
      referenceEngine,
      referencePresentation,
      lastPointerRef,
    });
  }, [controller, experience, referenceEngine, referencePresentation]);

  return (
    <div
      ref={containerRef}
      data-terminal-viewport
      className={cn(terminalViewportBoxClass, terminalViewportInsetClass)}
      style={{ paddingBottom: 'var(--nession-local-terminal-content-bottom-inset, 0px)' }}
    >
      {/* React owns these children; xterm mounts imperatively beside them. The
          overlay is pointer-events-none and above the grid (z-20), so it can
          never become the touch target or steal a selection. */}
      <DirectionPadOverlay view={directionPad} />
      {experience === 'web' && referenceEngine && referencePresentation ? (
        <>
          <TerminalReferenceHighlightOverlay
            presentation={referencePresentation}
            containerRef={containerRef}
          />
          <TerminalReferenceHoverPopover
            engine={referenceEngine}
            presentation={referencePresentation}
            containerRef={containerRef}
            onLocateOccurrence={(occ) => onLocateReference?.(occ) ?? false}
            onOpenWorkspace={(target) => onOpenReferenceWorkspace?.(target)}
            onOpenExternalUrl={(url) => onOpenExternalUrl?.(url)}
          />
        </>
      ) : null}
    </div>
  );
}
