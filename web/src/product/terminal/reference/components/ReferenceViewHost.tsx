import { useEffect, useMemo, useState } from 'react';
import { ArrowLeft, Loader2, X } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';
import type { TerminalReferenceEngine } from '../engine';
import {
  isAllowedExternalUrl,
  type ReferenceExperience,
  type ReferenceHostActions,
  type ReferenceMatch,
  type ReferenceOccurrence,
  type ReferenceSurface,
  type ReferenceWorkspaceTarget,
  type TerminalReference,
} from '../types';
import { ReferenceErrorBoundary } from './ReferenceErrorBoundary';

export interface ReferenceViewHostProps {
  engine: TerminalReferenceEngine;
  reference: TerminalReference;
  matches: readonly ReferenceMatch[];
  selectedMatch: ReferenceMatch;
  occurrence?: ReferenceOccurrence;
  surface: ReferenceSurface;
  experience: ReferenceExperience;
  onSelectMatch: (matchId: string) => void;
  onBack: () => void;
  onClose: () => void;
  onLocateOccurrence: (occurrence: ReferenceOccurrence) => boolean;
  onOpenWorkspace: (target: ReferenceWorkspaceTarget) => void;
  onOpenExternalUrl: (url: string) => void;
  onCopy?: (text: string) => Promise<boolean>;
  onPluginError?: (capabilityId: string, error: Error) => void;
}

interface ResolveState {
  key: string;
  loading: boolean;
  error: string | null;
  data: unknown;
}

function useLazyMatchResolve(params: {
  engine: TerminalReferenceEngine;
  match: ReferenceMatch;
  occurrence?: ReferenceOccurrence;
}): ResolveState {
  const { engine, match, occurrence } = params;
  const resolveFn = engine.registry.getView(match.viewId)?.view.resolve;
  const scope = engine.currentScope;
  const resolveKey = `${scope.sessionId}:${scope.instanceId}:${scope.contextRevision}:${match.id}:${occurrence?.id ?? ''}`;

  const [state, setState] = useState<ResolveState>(() => ({
    key: resolveKey,
    loading: Boolean(resolveFn),
    error: null,
    data: undefined,
  }));

  useEffect(() => {
    if (!resolveFn) {
      setState({ key: resolveKey, loading: false, error: null, data: undefined });
      return;
    }
    const controller = new AbortController();
    setState({ key: resolveKey, loading: true, error: null, data: undefined });
    const context = engine.buildContext('live');
    Promise.resolve()
      .then(() => resolveFn(match, context, controller.signal, occurrence))
      .then(
        (data) => {
          if (!controller.signal.aborted) {
            setState({ key: resolveKey, loading: false, error: null, data });
          }
        },
        (err: unknown) => {
          if (!controller.signal.aborted) {
            const message = err instanceof Error ? err.message : 'Unable to load reference details.';
            setState({ key: resolveKey, loading: false, error: message, data: undefined });
          }
        },
      );
    return () => {
      controller.abort();
    };
  }, [engine, match, occurrence, resolveFn, resolveKey]);

  return state.key === resolveKey
    ? state
    : { key: resolveKey, loading: Boolean(resolveFn), error: null, data: undefined };
}

function PeerCapabilitySwitch({
  engine,
  matches,
  selectedMatchId,
  onSelectMatch,
}: {
  engine: TerminalReferenceEngine;
  matches: readonly ReferenceMatch[];
  selectedMatchId: string;
  onSelectMatch: (matchId: string) => void;
}) {
  if (matches.length <= 1) {
    return null;
  }
  return (
    <div
      role="group"
      aria-label="Matching capabilities"
      className="flex flex-wrap gap-[var(--nession-shell-space-1)]"
    >
      {matches.map((item) => {
        const label = engine.registry.getContribution(item.capabilityId)?.label ?? item.capabilityId;
        const selected = item.id === selectedMatchId;
        return (
          <Button
            key={item.id}
            type="button"
            size="sm"
            variant={selected ? 'secondary' : 'outline'}
            aria-pressed={selected}
            data-testid={`terminal-reference-switch-${item.capabilityId}`}
            onClick={() => {
              if (!selected) { onSelectMatch(item.id); }
            }}
          >
            {label}
          </Button>
        );
      })}
    </div>
  );
}

function useValidatedHostActions(
  props: ReferenceViewHostProps,
  setNotice: (message: string | null) => void,
): ReferenceHostActions {
  const {
    engine,
    matches,
    occurrence,
    onBack,
    onClose,
    onCopy,
    onLocateOccurrence,
    onOpenExternalUrl,
    onOpenWorkspace,
    onSelectMatch,
    reference,
    selectedMatch,
  } = props;
  return useMemo(
    () => ({
      async copy(text: string): Promise<boolean> {
        try {
          const ok = onCopy
            ? await onCopy(text)
            : await navigator.clipboard.writeText(text).then(() => true, () => false);
          setNotice(ok ? 'Copied' : 'Copy unavailable');
          return ok;
        } catch {
          setNotice('Copy unavailable');
          return false;
        }
      },
      back: onBack,
      close: onClose,
      selectMatch(matchId: string): void {
        if (matches.some((m) => m.id === matchId)) { onSelectMatch(matchId); }
      },
      locateOccurrence(targetOcc?: ReferenceOccurrence): boolean {
        const occ = targetOcc ?? occurrence;
        if (!occ || !occ.locatable) {
          setNotice('Occurrence is no longer visible in this buffer.');
          return false;
        }
        return onLocateOccurrence(occ);
      },
      openWorkspace(target: ReferenceWorkspaceTarget): boolean {
        if (target.capabilityId !== selectedMatch.capabilityId) { return false; }
        if (
          reference.scope.sessionId !== engine.currentScope.sessionId ||
          reference.scope.instanceId !== engine.currentScope.instanceId
        ) {
          setNotice('Reference scope is no longer active.');
          return false;
        }
        onOpenWorkspace(target);
        return true;
      },
      openExternalUrl(url: string): boolean {
        if (!isAllowedExternalUrl(url)) {
          setNotice('Blocked: only http and https URLs are permitted.');
          return false;
        }
        onOpenExternalUrl(url);
        return true;
      },
    }),
    [engine, matches, occurrence, onBack, onClose, onCopy, onLocateOccurrence, onOpenExternalUrl, onOpenWorkspace, onSelectMatch, reference.scope.instanceId, reference.scope.sessionId, selectedMatch.capabilityId, setNotice],
  );
}

/**
 * Nession-owned Reference View Host (#4877 SC-04/SC-05/SC-08/SC-10).
 */
export function ReferenceViewHost(props: ReferenceViewHostProps) {
  const { engine, reference, matches, selectedMatch, occurrence, surface, experience, onSelectMatch, onBack, onClose, onPluginError } = props;
  const resolveState = useLazyMatchResolve({ engine, match: selectedMatch, occurrence });
  const [notice, setNotice] = useState<string | null>(null);
  const actions = useValidatedHostActions(props, setNotice);
  const viewEntry = engine.registry.getView(selectedMatch.viewId);
  const title = engine.registry.getContribution(selectedMatch.capabilityId)?.label ?? selectedMatch.capabilityId;
  const ViewComponent = viewEntry?.view.layouts?.[experience] ?? viewEntry?.view.render;

  return (
    <div
      data-testid="terminal-reference-view-host"
      data-capability={selectedMatch.capabilityId}
      className="flex flex-col gap-[var(--nession-shell-space-2)]"
    >
      <div className="flex items-center gap-[var(--nession-shell-space-2)] border-b border-border pb-[var(--nession-shell-space-2)]">
        <Button type="button" size="icon" variant="ghost" aria-label="Back to capabilities" data-testid="terminal-reference-back" onClick={onBack}>
          <ArrowLeft className="size-[length:var(--nession-icon-sm)]" />
        </Button>
        <h3 className={cn('min-w-0 flex-1 truncate text-foreground', chromeSansRole('primary'))}>{title}</h3>
        <Button type="button" size="icon" variant="ghost" aria-label="Close reference" data-testid="terminal-reference-close" onClick={onClose}>
          <X className="size-[length:var(--nession-icon-sm)]" />
        </Button>
      </div>
      <PeerCapabilitySwitch engine={engine} matches={matches} selectedMatchId={selectedMatch.id} onSelectMatch={onSelectMatch} />
      <div className="min-w-0">
        {!ViewComponent ? (
          <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>View unavailable for {title}.</p>
        ) : (
          <ReferenceErrorBoundary
            capabilityId={selectedMatch.capabilityId}
            onError={(error) => onPluginError?.(selectedMatch.capabilityId, error)}
            onBack={onBack}
            onClose={onClose}
          >
            {resolveState.loading && !resolveState.data ? (
              <div className="flex items-center gap-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)] text-muted-foreground">
                <Loader2 className="size-[length:var(--nession-icon-sm)] animate-spin" />
                <span className={chromeSansRole('secondary')}>Loading {title}…</span>
              </div>
            ) : null}
            <ViewComponent
              scope={reference.scope}
              reference={reference}
              match={selectedMatch}
              occurrence={occurrence}
              surface={surface}
              experience={experience}
              loading={resolveState.loading}
              error={resolveState.error}
              data={resolveState.data}
              actions={actions}
            />
          </ReferenceErrorBoundary>
        )}
      </div>
      {notice ? <p role="status" className={cn('text-muted-foreground', chromeSansRole('metadata'))}>{notice}</p> : null}
    </div>
  );
}
