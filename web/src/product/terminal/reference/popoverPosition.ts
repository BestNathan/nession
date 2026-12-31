import type { TerminalClientRect } from '@/platform/terminal-runtime/emulator';

const POPOVER_MARGIN = 8;
const ANCHOR_GAP = 5;
const MAX_POPOVER_HEIGHT = 352; // 22rem

export interface MeasuredPopoverPlacement {
  readonly left: number;
  readonly top: number;
  readonly placement: 'below' | 'above';
  readonly maxHeight: number;
}

/**
 * Compute popover position from the actual measured popover dimensions, the
 * span's union `anchorRect`, and the container's bottom Capsule clearance
 * (`--nession-local-terminal-content-bottom-inset`) (#5828 SC-05).
 */
export function computeMeasuredPopoverPosition(params: {
  containerRect: { left: number; top: number; width: number; height: number } | undefined;
  anchorRect: TerminalClientRect | null;
  popoverSize: { width: number; height: number };
  bottomInsetPx: number;
}): MeasuredPopoverPlacement {
  const { containerRect, anchorRect, popoverSize, bottomInsetPx } = params;
  if (!containerRect || !anchorRect) {
    return {
      left: POPOVER_MARGIN,
      top: POPOVER_MARGIN,
      placement: 'below',
      maxHeight: MAX_POPOVER_HEIGHT,
    };
  }
  const safeBottom = Math.max(POPOVER_MARGIN, containerRect.height - Math.max(0, bottomInsetPx) - POPOVER_MARGIN);
  const relTop = anchorRect.top - containerRect.top;
  const relBottom = anchorRect.bottom - containerRect.top;
  const spaceBelow = Math.max(0, safeBottom - (relBottom + ANCHOR_GAP));
  const spaceAbove = Math.max(0, relTop - ANCHOR_GAP - POPOVER_MARGIN);

  const width = Math.max(0, popoverSize.width);
  const height = Math.max(0, popoverSize.height);
  const maxLeft = Math.max(POPOVER_MARGIN, containerRect.width - width - POPOVER_MARGIN);
  const left = Math.min(Math.max(POPOVER_MARGIN, anchorRect.left - containerRect.left), maxLeft);

  const fitsBelow = height <= spaceBelow;
  const fitsAbove = height <= spaceAbove;
  const placement: 'below' | 'above' =
    fitsBelow || (!fitsAbove && spaceBelow >= spaceAbove) ? 'below' : 'above';

  const maxHeight = Math.max(
    96,
    Math.min(MAX_POPOVER_HEIGHT, placement === 'below' ? spaceBelow : spaceAbove),
  );
  const effectiveHeight = Math.min(height, maxHeight);
  const rawTop =
    placement === 'below'
      ? relBottom + ANCHOR_GAP
      : relTop - ANCHOR_GAP - effectiveHeight;
  const maxTop = Math.max(POPOVER_MARGIN, safeBottom - effectiveHeight);
  const top = Math.min(Math.max(POPOVER_MARGIN, rawTop), maxTop);

  return { left, top, placement, maxHeight };
}
