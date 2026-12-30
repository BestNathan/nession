import { useSyncExternalStore } from 'react';
import type { ReferencePresentationController } from '../presentation';

export interface TerminalReferenceHighlightOverlayProps {
  presentation: ReferencePresentationController;
  containerRef: React.RefObject<HTMLDivElement | null>;
}

/**
 * Pure visual, `pointer-events-none` Web Hover range highlight overlay (#5793 SC-05).
 *
 * - Renders zero DOM at rest (returns `null` when no reference is hovered/pinned).
 * - Renders one tight design-token highlight band + bottom underline per
 *   physical row covered by the matched span (including multi-line wrapped URLs,
 *   TUI hard-wrapped links, and `:line:col` suffixes).
 * - Works identically under WebGL, Canvas, and DOM xterm renderers without
 *   intercepting clicks, double-clicks, selection, wheel, or PTY mouse reporting.
 */
export function TerminalReferenceHighlightOverlay({
  presentation,
  containerRef,
}: TerminalReferenceHighlightOverlayProps) {
  const snapshot = useSyncExternalStore(
    (cb) => presentation.subscribe(cb),
    () => presentation.snapshot,
  );
  if (snapshot.highlightRects.length === 0) {
    return null;
  }
  const base = containerRef.current?.getBoundingClientRect() ?? { left: 0, top: 0 };

  return (
    <div
      aria-hidden="true"
      data-testid="terminal-reference-highlight-overlay"
      className="pointer-events-none absolute inset-0 z-10 overflow-hidden"
    >
      {snapshot.highlightRects.map((rect, index) => (
        <span
          key={`${index}:${rect.left}:${rect.top}:${rect.width}:${rect.height}`}
          data-testid="terminal-reference-highlight-segment"
          className="pointer-events-none absolute box-border rounded-none border-b border-primary/55 bg-primary/10"
          style={{
            left: `${rect.left - base.left}px`,
            top: `${rect.top - base.top}px`,
            width: `${rect.width}px`,
            height: `${rect.height}px`,
          }}
        />
      ))}
    </div>
  );
}
