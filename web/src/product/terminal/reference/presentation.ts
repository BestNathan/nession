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
};

export interface ReferencePresentationOptions {
  hoverEnterMs?: number;
  hoverLeaveMs?: number;
}

const DEFAULT_HOVER_ENTER_MS = 300;
const DEFAULT_HOVER_LEAVE_MS = 200;

/**
 * Shared state machine for Hover Picker/View and Capsule References Peek (#4877).
 *
 * - Single-match references ALWAYS open the Picker first (never auto-skip).
 * - Hover opens after 300ms and closes 200ms after leaving unless pinned.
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

  scheduleHoverOpen(hit: ReferenceHitResult): void {
    if (this.state.pinned && this.state.surface === 'hover') {
      return;
    }
    if (this.state.surface === 'capsule') {
      return;
    }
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
      surface: 'capsule',
      phase: 'list',
      referenceId: null,
      occurrenceId: null,
      selectedMatchId: null,
      allowedMatchIds: null,
      anchorRect: null,
      pinned: true,
    });
  }

  openPickerFromHit(hit: ReferenceHitResult, surface: ReferenceSurface, pinned = true): void {
    this.clearTimers();
    this.setState({
      surface,
      phase: 'picker',
      referenceId: hit.reference.id,
      occurrenceId: hit.occurrence.id,
      selectedMatchId: null,
      allowedMatchIds: hit.matches.map((m) => m.id),
      anchorRect: hit.anchorRect,
      pinned,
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
    if (this.state.phase === null && this.state.surface === null) {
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
    if (!this.state.referenceId) {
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
      });
    }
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
