import type { TerminalClientRect } from '@/platform/terminal-runtime/emulator';
import type { SessionReferenceStore } from './store';
import type {
  ReferenceHitResult,
  ReferenceMatch,
  ReferenceOccurrence,
  ReferenceSurface,
  TerminalReference,
} from './types';

export type ReferencePresentationPhase = 'list' | 'picker' | 'view';

export interface ReferencePresentationState {
  readonly surface: ReferenceSurface | null;
  readonly phase: ReferencePresentationPhase | null;
  readonly referenceId: string | null;
  readonly occurrenceId: string | null;
  readonly selectedMatchId: string | null;
  readonly allowedMatchIds: readonly string[] | null;
  readonly anchorRect: TerminalClientRect | null;
  readonly pinned: boolean;
  readonly hoveredReferenceId: string | null;
  readonly hoveredOccurrenceId: string | null;
  readonly highlightRects: readonly TerminalClientRect[];
}

export const EMPTY_PRESENTATION_STATE: ReferencePresentationState = {
  surface: null,
  phase: null,
  referenceId: null,
  occurrenceId: null,
  selectedMatchId: null,
  allowedMatchIds: null,
  anchorRect: null,
  pinned: false,
  hoveredReferenceId: null,
  hoveredOccurrenceId: null,
  highlightRects: [],
};

export interface ReferencePresentationOptions {
  hoverEnterMs?: number;
  hoverLeaveMs?: number;
}

const DEFAULT_HOVER_ENTER_MS = 300;
const DEFAULT_HOVER_LEAVE_MS = 200;

function sameRects(a: readonly TerminalClientRect[], b: readonly TerminalClientRect[]): boolean {
  if (a.length !== b.length) {
    return false;
  }
  for (let i = 0; i < a.length; i += 1) {
    const ra = a[i]!;
    const rb = b[i]!;
    if (
      ra.left !== rb.left ||
      ra.top !== rb.top ||
      ra.width !== rb.width ||
      ra.height !== rb.height
    ) {
      return false;
    }
  }
  return true;
}

function unionRects(
  rects: readonly TerminalClientRect[],
  fallback: TerminalClientRect,
): TerminalClientRect {
  if (rects.length === 0) {
    return fallback;
  }
  let left = rects[0]!.left;
  let top = rects[0]!.top;
  let right = rects[0]!.right;
  let bottom = rects[0]!.bottom;
  for (let i = 1; i < rects.length; i += 1) {
    const r = rects[i]!;
    if (r.left < left) { left = r.left; }
    if (r.top < top) { top = r.top; }
    if (r.right > right) { right = r.right; }
    if (r.bottom > bottom) { bottom = r.bottom; }
  }
  return {
    left,
    top,
    right,
    bottom,
    width: Math.max(0, right - left),
    height: Math.max(0, bottom - top),
  };
}

function rectsForHit(hit: ReferenceHitResult): readonly TerminalClientRect[] {
  return hit.highlightRects && hit.highlightRects.length > 0
    ? hit.highlightRects
    : [hit.anchorRect];
}

function mergeAllowedMatchIds(
  base: readonly string[],
  live: readonly string[] | undefined,
): readonly string[] {
  if (!live || live.length === 0) {
    return base;
  }
  const seen = new Set(base);
  const merged = [...base];
  for (const id of live) {
    if (!seen.has(id)) {
      seen.add(id);
      merged.push(id);
    }
  }
  return merged;
}

/**
 * Shared state machine for Hover Range Highlight (0ms), Hover Picker/View (300ms),
 * and Capsule References Peek (#4877/#5793).
 *
 * - Single-match references ALWAYS open the Picker first (never auto-skip).
 * - Hover highlight renders immediately (0ms) ahead of the 300ms Picker delay.
 * - Hover closes 200ms after leaving unless pinned.
 * - Selecting a capability pins the View until explicit close/outside/Escape/invalidation.
 * - Reacts to store invalidation: revoked capability falls back to Picker or closes cleanly.
 */
export class ReferencePresentationController {
  private readonly store: SessionReferenceStore;
  private readonly hoverEnterMs: number;
  private readonly hoverLeaveMs: number;
  private state: ReferencePresentationState = EMPTY_PRESENTATION_STATE;
  private readonly listeners = new Set<() => void>();
  private readonly storeUnsub: () => void;
  private enterTimer: ReturnType<typeof setTimeout> | null = null;
  private leaveTimer: ReturnType<typeof setTimeout> | null = null;
  private pointerInPanel = false;

  constructor(store: SessionReferenceStore, options: ReferencePresentationOptions = {}) {
    this.store = store;
    this.hoverEnterMs = options.hoverEnterMs ?? DEFAULT_HOVER_ENTER_MS;
    this.hoverLeaveMs = options.hoverLeaveMs ?? DEFAULT_HOVER_LEAVE_MS;
    this.storeUnsub = store.subscribe(() => this.reconcileWithStore());
  }

  get snapshot(): ReferencePresentationState {
    return this.state;
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  dispose(): void {
    this.clearTimers();
    this.storeUnsub();
    this.listeners.clear();
  }

  setHoverHighlight(hit: ReferenceHitResult): void {
    if (this.state.pinned && this.state.surface === 'hover') {
      return;
    }
    if (this.state.surface === 'capsule') {
      return;
    }
    const nextRects = rectsForHit(hit);
    if (
      this.state.hoveredReferenceId === hit.reference.id &&
      this.state.hoveredOccurrenceId === hit.occurrence.id &&
      sameRects(this.state.highlightRects, nextRects)
    ) {
      return;
    }
    this.setState({
      ...this.state,
      hoveredReferenceId: hit.reference.id,
      hoveredOccurrenceId: hit.occurrence.id,
      highlightRects: nextRects,
    });
  }

  clearHoverHighlight(): void {
    if (this.state.pinned && this.state.surface === 'hover') {
      return;
    }
    if (this.state.surface === 'hover' && this.state.phase !== null && this.pointerInPanel) {
      return;
    }
    if (
      this.state.hoveredReferenceId === null &&
      this.state.hoveredOccurrenceId === null &&
      this.state.highlightRects.length === 0
    ) {
      return;
    }
    this.setState({
      ...this.state,
      hoveredReferenceId: null,
      hoveredOccurrenceId: null,
      highlightRects: [],
    });
  }

  updateHighlightRects(rects: readonly TerminalClientRect[]): void {
    if (sameRects(this.state.highlightRects, rects)) {
      return;
    }
    if (rects.length === 0) {
      this.setState({
        ...this.state,
        hoveredReferenceId: null,
        hoveredOccurrenceId: null,
        highlightRects: [],
        anchorRect: null,
      });
      return;
    }
    this.setState({
      ...this.state,
      highlightRects: rects,
      anchorRect: unionRects(rects, rects[0]!),
    });
  }

  scheduleHoverOpen(hit: ReferenceHitResult): void {
    if (this.state.pinned && this.state.surface === 'hover') {
      return;
    }
    if (this.state.surface === 'capsule') {
      return;
    }
    this.setHoverHighlight(hit);
    this.clearLeaveTimer();
    if (
      this.state.surface === 'hover' &&
      this.state.referenceId === hit.reference.id &&
      this.state.occurrenceId === hit.occurrence.id
    ) {
      return;
    }
    this.clearEnterTimer();
    this.enterTimer = setTimeout(() => {
      this.enterTimer = null;
      this.openPickerFromHit(hit, 'hover', false);
    }, this.hoverEnterMs);
  }

  cancelHoverEnter(): void {
    this.clearEnterTimer();
  }

  scheduleHoverClose(): void {
    this.clearEnterTimer();
    if (this.state.surface !== 'hover' || this.state.pinned || this.pointerInPanel) {
      if (!this.state.pinned && this.state.surface === null) {
        this.clearHoverHighlight();
      }
      return;
    }
    this.clearLeaveTimer();
    this.leaveTimer = setTimeout(() => {
      this.leaveTimer = null;
      if (this.state.surface === 'hover' && !this.state.pinned && !this.pointerInPanel) {
        this.dismiss();
      }
    }, this.hoverLeaveMs);
  }

  setPointerInPanel(inside: boolean): void {
    this.pointerInPanel = inside;
    if (inside) {
      this.clearLeaveTimer();
    } else if (this.state.surface === 'hover' && !this.state.pinned) {
      this.scheduleHoverClose();
    }
  }

  openCapsuleList(): void {
    this.clearTimers();
    this.setState({
      ...EMPTY_PRESENTATION_STATE,
      surface: 'capsule',
      phase: 'list',
      pinned: true,
    });
  }

  openPickerFromHit(hit: ReferenceHitResult, surface: ReferenceSurface, pinned = true): void {
    this.clearTimers();
    const liveRef = this.store.get(hit.reference.id);
    const liveOcc = liveRef?.occurrences.find((o) => o.id === hit.occurrence.id);
    const allowedMatchIds = mergeAllowedMatchIds(
      hit.matches.map((m) => m.id),
      liveOcc?.matchIds,
    );
    const rects = surface === 'hover' ? rectsForHit(hit) : [];
    const anchorRect = rects.length > 0 ? unionRects(rects, hit.anchorRect) : hit.anchorRect;
    this.setState({
      surface,
      phase: 'picker',
      referenceId: hit.reference.id,
      occurrenceId: hit.occurrence.id,
      selectedMatchId: null,
      allowedMatchIds,
      anchorRect,
      pinned,
      hoveredReferenceId: surface === 'hover' ? hit.reference.id : null,
      hoveredOccurrenceId: surface === 'hover' ? hit.occurrence.id : null,
      highlightRects: rects,
    });
  }

  openPickerForReference(reference: TerminalReference, surface: ReferenceSurface): void {
    this.clearTimers();
    const firstLocatable = reference.occurrences.find((occ) => occ.locatable) ?? reference.occurrences[0];
    this.setState({
      surface,
      phase: 'picker',
      referenceId: reference.id,
      occurrenceId: firstLocatable?.id ?? null,
      selectedMatchId: null,
      allowedMatchIds: null,
      anchorRect: null,
      pinned: true,
      hoveredReferenceId: null,
      hoveredOccurrenceId: null,
      highlightRects: [],
    });
  }

  selectMatch(matchId: string): void {
    const resolved = this.resolveCurrent();
    if (!resolved) { return; }
    if (!resolved.matches.some((m) => m.id === matchId)) { return; }
    this.clearTimers();
    this.setState({
      ...this.state,
      phase: 'view',
      selectedMatchId: matchId,
      pinned: true,
    });
  }

  back(): void {
    if (this.state.phase === 'view') {
      this.setState({
        ...this.state,
        phase: 'picker',
        selectedMatchId: null,
        pinned: true,
      });
      return;
    }
    if (this.state.phase === 'picker' && this.state.surface === 'capsule') {
      this.setState({
        ...this.state,
        phase: 'list',
        referenceId: null,
        occurrenceId: null,
        selectedMatchId: null,
        allowedMatchIds: null,
      });
      return;
    }
    this.dismiss();
  }

  dismiss(): void {
    this.clearTimers();
    this.pointerInPanel = false;
    if (
      this.state.phase === null &&
      this.state.surface === null &&
      this.state.highlightRects.length === 0
    ) {
      return;
    }
    this.setState(EMPTY_PRESENTATION_STATE);
  }

  resolveCurrent(): {
    reference: TerminalReference;
    occurrence?: ReferenceOccurrence;
    matches: readonly ReferenceMatch[];
    selectedMatch?: ReferenceMatch;
  } | null {
    if (!this.state.referenceId) {
      return null;
    }
    const reference = this.store.get(this.state.referenceId);
    if (!reference) {
      return null;
    }
    const allowed = this.state.allowedMatchIds ? new Set(this.state.allowedMatchIds) : null;
    const matches = allowed
      ? reference.matches.filter((m) => allowed.has(m.id))
      : reference.matches;
    if (matches.length === 0) {
      return null;
    }
    const occurrence = this.state.occurrenceId
      ? reference.occurrences.find((o) => o.id === this.state.occurrenceId)
      : reference.occurrences.find((o) => o.locatable) ?? reference.occurrences[0];
    const selectedMatch = this.state.selectedMatchId
      ? matches.find((m) => m.id === this.state.selectedMatchId)
      : undefined;
    return { reference, occurrence, matches, selectedMatch };
  }

  private reconcileWithStore(): void {
    const hoverInvalid = this.isHoveredOccurrenceInvalid();
    if (!this.state.referenceId) {
      if (hoverInvalid) {
        this.setState({
          ...this.state,
          hoveredReferenceId: null,
          hoveredOccurrenceId: null,
          highlightRects: [],
        });
      }
      return;
    }
    const resolved = this.resolveCurrent();
    if (!resolved) {
      if (this.state.surface === 'capsule') {
        this.openCapsuleList();
      } else {
        this.dismiss();
      }
      return;
    }
    if (this.state.phase === 'view' && !resolved.selectedMatch) {
      this.setState({
        ...this.state,
        phase: 'picker',
        selectedMatchId: null,
        ...(hoverInvalid
          ? { hoveredReferenceId: null, hoveredOccurrenceId: null, highlightRects: [] }
          : {}),
      });
      return;
    }
    if (this.state.allowedMatchIds) {
      const liveMatchIds = resolved.occurrence?.matchIds;
      const mergedAllowed = mergeAllowedMatchIds(this.state.allowedMatchIds, liveMatchIds);
      if (mergedAllowed.length !== this.state.allowedMatchIds.length) {
        this.setState({
          ...this.state,
          allowedMatchIds: mergedAllowed,
          ...(hoverInvalid
            ? { hoveredReferenceId: null, hoveredOccurrenceId: null, highlightRects: [] }
            : {}),
        });
        return;
      }
    }
    if (hoverInvalid) {
      this.setState({
        ...this.state,
        hoveredReferenceId: null,
        hoveredOccurrenceId: null,
        highlightRects: [],
      });
    }
  }

  private isHoveredOccurrenceInvalid(): boolean {
    if (!this.state.hoveredReferenceId) {
      return false;
    }
    const ref = this.store.get(this.state.hoveredReferenceId);
    if (!ref) {
      return true;
    }
    if (!this.state.hoveredOccurrenceId) {
      return false;
    }
    const occ = ref.occurrences.find((item) => item.id === this.state.hoveredOccurrenceId);
    return !occ || !occ.locatable;
  }

  private clearEnterTimer(): void {
    if (this.enterTimer !== null) {
      clearTimeout(this.enterTimer);
      this.enterTimer = null;
    }
  }

  private clearLeaveTimer(): void {
    if (this.leaveTimer !== null) {
      clearTimeout(this.leaveTimer);
      this.leaveTimer = null;
    }
  }

  private clearTimers(): void {
    this.clearEnterTimer();
    this.clearLeaveTimer();
  }

  private setState(next: ReferencePresentationState): void {
    this.state = next;
    for (const listener of this.listeners) {
      listener();
    }
  }
}
