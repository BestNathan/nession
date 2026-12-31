import type { ComponentType } from 'react';
import type { EntryKind, PathKind } from '@nession/file-linkify';
import type {
  ObservedLogicalLine,
  TerminalClientRect,
  TerminalOsc8Span,
} from '@/platform/terminal-runtime/emulator';

export interface ReferenceScope {
  readonly sessionId: string;
  readonly instanceId: string;
  readonly agentId: string;
  readonly sourceId?: string;
  readonly sandboxId?: string;
  readonly repoKey?: string;
  readonly contextRevision: number;
}

/** Segment of a multi-row stitched span mapped back to one logical line (#5793). */
export interface ContentSpanSegment {
  readonly logicalLineId: string;
  readonly revision: number;
  readonly startBufferLine: number;
  readonly endBufferLine: number;
  readonly start: number;
  readonly end: number;
}

/** UTF-16 half-open span inside one observed logical line (or stitched segments). */
export interface ContentSpan {
  readonly buffer: 'normal' | 'alternate';
  readonly generation: number;
  readonly logicalLineId: string;
  readonly revision: number;
  readonly startBufferLine: number;
  readonly endBufferLine: number;
  readonly start: number;
  readonly end: number;
  readonly segments?: readonly ContentSpanSegment[];
}

export type ReferenceCandidateKind = 'path' | 'url' | 'osc8';
export type PathConfidence = 'explicit' | 'high' | 'ambiguous';

export interface PathCandidateHints {
  readonly rawPath: string;
  readonly normalizedPath: string;
  readonly line?: number;
  readonly column?: number;
  readonly endLine?: number;
  readonly endColumn?: number;
  readonly isAbsolute: boolean;
  readonly isHomePath: boolean;
  readonly pathKind?: PathKind;
  readonly isDirectoryHint?: boolean;
  readonly confidence?: PathConfidence;
  readonly diffPrefix?: 'a' | 'b';
  readonly sourceKind?: 'path' | 'file-uri' | 'osc8-file';
}

export interface UrlCandidateHints {
  readonly url: string;
  readonly protocol: 'http:' | 'https:';
  readonly hostname: string;
}

export interface Osc8CandidateHints {
  readonly uri: string;
  readonly protocol: 'http:' | 'https:';
  readonly hostname: string;
  readonly id?: string;
}

export type ReferenceCandidateHints =
  | PathCandidateHints
  | UrlCandidateHints
  | Osc8CandidateHints;

export interface ReferenceCandidate {
  readonly kind: ReferenceCandidateKind;
  readonly raw: string;
  readonly span: ContentSpan;
  readonly hints: ReferenceCandidateHints;
}

export interface ReferenceTarget {
  readonly kind: string;
  /** Authoritative normalized identity. Omitted/undefined when provisional. */
  readonly identity?: string;
  readonly label: string;
  readonly provisional?: boolean;
  readonly data: unknown;
}

export type VerificationStatus = 'confirmed' | 'pending' | 'rejected' | 'unknown';

export interface VerificationResult {
  readonly status: Exclude<VerificationStatus, 'pending'>;
  readonly target?: ReferenceTarget;
  readonly title?: string;
  readonly summary?: string;
  readonly data?: unknown;
}

export interface ReferenceDiscovery {
  readonly capabilityId: string;
  readonly source: 'candidate' | 'content';
  readonly target: ReferenceTarget;
  readonly span: ContentSpan;
  readonly viewId: string;
  readonly title: string;
  readonly summary?: string;
  readonly data: unknown;
  readonly verification: VerificationStatus;
}

export interface ReferenceMatch {
  readonly id: string;
  readonly capabilityId: string;
  readonly viewId: string;
  readonly title: string;
  readonly summary?: string;
  readonly data: unknown;
  readonly evidence: readonly ContentSpan[];
}

export interface ReferenceOccurrence {
  readonly id: string;
  readonly span: ContentSpan;
  readonly raw: string;
  readonly visible: boolean;
  readonly locatable: boolean;
  readonly hints?: unknown;
  readonly matchIds: readonly string[];
}

export interface TerminalReference {
  readonly id: string;
  readonly scope: ReferenceScope;
  readonly target: ReferenceTarget;
  readonly occurrences: readonly ReferenceOccurrence[];
  readonly matches: readonly ReferenceMatch[];
  readonly firstSeenAt: number;
  readonly lastSeenAt: number;
}

export interface ReferenceContentSlice {
  readonly line: ObservedLogicalLine;
  readonly osc8Spans: readonly TerminalOsc8Span[];
  readonly origin: 'live' | 'replay';
}

export interface ReferenceWorkspaceTarget {
  readonly capabilityId: string;
  readonly resourceId?: string;
  readonly entryKind?: EntryKind;
  readonly line?: number;
  readonly column?: number;
  /** True when `resourceId` is already source-canonical (skip CWD re-join). */
  readonly resolved?: boolean;
}

export interface ReferenceHostActions {
  copy(text: string): Promise<boolean>;
  back(): void;
  close(): void;
  selectMatch(matchId: string): void;
  locateOccurrence(occurrence?: ReferenceOccurrence): boolean;
  openWorkspace(target: ReferenceWorkspaceTarget): boolean;
  openExternalUrl(url: string): boolean;
}

export type ReferenceSurface = 'hover' | 'capsule';
export type ReferenceExperience = 'web' | 'app';

export interface ReferenceContext {
  readonly scope: ReferenceScope;
  readonly origin: 'live' | 'replay';
  readonly capabilityStates?: Readonly<Record<string, 'unavailable' | 'available' | 'relevant' | 'active'>>;
  /** Optional injected services owned by App composition (no raw transport imports in core). */
  readonly services?: Readonly<Record<string, unknown>>;
}

export interface ReferenceViewProps<T = unknown> {
  readonly scope: ReferenceScope;
  readonly reference: TerminalReference;
  readonly match: ReferenceMatch;
  readonly occurrence?: ReferenceOccurrence;
  readonly surface: ReferenceSurface;
  readonly experience: ReferenceExperience;
  readonly loading: boolean;
  readonly error: string | null;
  readonly data: T | undefined;
  readonly actions: ReferenceHostActions;
}

export interface ReferenceViewDefinition<T = unknown> {
  readonly id: string;
  readonly label?: string;
  readonly description?: string;
  resolve?(
    match: ReferenceMatch,
    context: ReferenceContext,
    signal: AbortSignal,
    occurrence?: ReferenceOccurrence,
  ): Promise<T>;
  readonly render: ComponentType<ReferenceViewProps<T>>;
  readonly layouts?: {
    readonly web?: ComponentType<ReferenceViewProps<T>>;
    readonly app?: ComponentType<ReferenceViewProps<T>>;
  };
}

export interface TerminalReferenceContribution {
  readonly capabilityId: string;
  readonly label: string;
  readonly description?: string;
  participates?(context: ReferenceContext): boolean;
  recognize?(content: ReferenceContentSlice, context: ReferenceContext): readonly ReferenceDiscovery[];
  match?(candidate: ReferenceCandidate, context: ReferenceContext): readonly ReferenceDiscovery[];
  verify?(
    discovery: ReferenceDiscovery,
    context: ReferenceContext,
    signal: AbortSignal,
  ): Promise<VerificationResult>;
  readonly views: readonly ReferenceViewDefinition<unknown>[];
}

export interface ReferenceDiagnostic {
  readonly capabilityId: string;
  readonly phase: 'register' | 'participates' | 'recognize' | 'match' | 'verify' | 'resolve' | 'render';
  readonly message: string;
  readonly timestamp: number;
}

export interface ReferencePerformanceMetrics {
  batchesScanned: number;
  linesScanned: number;
  candidatesEmitted: number;
  discoveriesEmitted: number;
  verificationsScheduled: number;
  verificationsDeduplicated: number;
  verificationsAborted: number;
  maxScanDurationMs: number;
  lastScanDurationMs: number;
  sliceYields: number;
  referencesStored: number;
  recentEvictions: number;
}

export interface ReferenceHitResult {
  readonly reference: TerminalReference;
  readonly occurrence: ReferenceOccurrence;
  readonly matches: readonly ReferenceMatch[];
  readonly anchorRect: TerminalClientRect;
  readonly highlightRects?: readonly TerminalClientRect[];
}

export function buildScopeKey(scope: ReferenceScope): string {
  return [
    scope.sessionId,
    scope.instanceId,
    scope.agentId,
    scope.sourceId ?? '',
    scope.sandboxId ?? '',
    scope.repoKey ?? '',
  ].join('|');
}

export function isAllowedExternalUrl(raw: string): boolean {
  try {
    const parsed = new URL(raw);
    return parsed.protocol === 'http:' || parsed.protocol === 'https:';
  } catch {
    return false;
  }
}
