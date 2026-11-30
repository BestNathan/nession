import { useCallback, useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { Button } from '@/components/ui/button';
import { cn } from '@/shared/lib/utils';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import { useSessionEnvironment } from '@/capabilities/env/hooks/useSessionEnvironment';
import {
  summarizeEnvironment,
  type EnvironmentSummary,
} from '@/capabilities/env/model/environmentSummary';
import { refKey } from '@/capabilities/env/model/envRef';
import type { SessionEnvEffectiveKey } from '@/capabilities/env/types';

const AVAILABILITY_LABEL: Record<SessionEnvEffectiveKey['availability'], string> = {
  available: 'value',
  empty: 'empty',
  redacted: 'hidden',
  absent: 'not present',
  error: 'unavailable',
};

function statusToneClass(summary: EnvironmentSummary): string {
  if (summary.status.tone === 'error') {
    return 'text-destructive';
  }
  if (summary.status.tone === 'warning') {
    return 'text-warning';
  }
  return chromeSansRole('primary');
}

function KeyLine({ entry }: { entry: SessionEnvEffectiveKey }) {
  return (
    <li
      data-testid={`env-peek-variable-${entry.key}`}
      data-availability={entry.availability}
      className="flex items-baseline gap-[var(--nession-shell-space-2)] py-[var(--nession-rhythm-fact-stack)]"
    >
      <span className={cn('min-w-0 flex-1 truncate', chromeMonoRole('metadata'))}>
        {entry.key}
      </span>
      <span className={cn('shrink-0 text-muted-foreground', chromeSansRole('metadata'))}>
        {entry.availability === 'available' &&
        entry.display_value !== undefined &&
        entry.display_value !== null
          ? entry.display_value
          : AVAILABILITY_LABEL[entry.availability]}
      </span>
    </li>
  );
}

function PeekStatus({ summary }: { summary: EnvironmentSummary }) {
  return (
    <div
      data-testid="env-peek-status"
      data-status={summary.status.status}
      data-tone={summary.status.tone}
      className="flex flex-col gap-[var(--nession-rhythm-fact-stack)]"
    >
      <span data-testid="env-peek-status-title" className={statusToneClass(summary)}>
        {summary.status.title}
      </span>
      {summary.status.detail ? (
        <span className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
          {summary.status.detail}
        </span>
      ) : null}
    </div>
  );
}

function PeekProfiles({ summary }: { summary: EnvironmentSummary }) {
  if (summary.profileCount === 0) {
    return (
      <p
        data-testid="env-peek-empty"
        className={cn('text-muted-foreground', chromeSansRole('secondary'))}
      >
        No profiles are bound to this Session.
      </p>
    );
  }
  return (
    <div data-testid="env-peek-profiles">
      <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
        {summary.profileCount} profile{summary.profileCount === 1 ? '' : 's'} · later wins
      </p>
      <ol className="mt-[var(--nession-rhythm-fact-stack)] flex flex-col gap-[var(--nession-rhythm-fact-stack)]">
        {summary.profiles.map((profile, index) => (
          <li
            key={refKey(profile.ref)}
            data-testid={`env-peek-profile-${refKey(profile.ref)}`}
            data-outdated={profile.outdated}
            className={cn(
              'flex items-baseline gap-[var(--nession-shell-space-2)]',
              chromeSansRole('secondary'),
            )}
          >
            <span className="w-[length:var(--nession-icon-md)] shrink-0 text-muted-foreground">
              {index + 1}
            </span>
            <span className="min-w-0 flex-1 truncate">{profile.ref.name}</span>
            {profile.outdated ? (
              <span className="shrink-0 text-warning">source changed</span>
            ) : null}
          </li>
        ))}
      </ol>
    </div>
  );
}

function PeekApplied({ summary }: { summary: EnvironmentSummary }) {
  return (
    <>
      <p
        data-testid="env-peek-managed"
        className={cn('text-muted-foreground', chromeSansRole('metadata'))}
      >
        {summary.appliedRevision === null
          ? 'Applied revision unavailable'
          : `Applied revision ${summary.appliedRevision}`}
        {summary.managedKeyCount === null
          ? ' · managed keys unavailable'
          : ` · ${summary.managedKeyCount} managed key${summary.managedKeyCount === 1 ? '' : 's'}`}
        {summary.updateAvailable ? ' · update available' : ''}
      </p>

      {summary.appliedKeys.length > 0 ? (
        <div data-testid="env-peek-variables">
          <ul className="flex flex-col">
            {summary.appliedKeys.map((entry) => (
              <KeyLine key={entry.key} entry={entry} />
            ))}
          </ul>
          {summary.appliedKeyTotal > summary.appliedKeys.length ? (
            <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
              +{summary.appliedKeyTotal - summary.appliedKeys.length} more
            </p>
          ) : null}
        </div>
      ) : (
        <p
          data-testid="env-peek-no-variables"
          className={cn('text-muted-foreground', chromeSansRole('metadata'))}
        >
          No applied variables were observed.
        </p>
      )}

      {summary.effectiveError ? (
        <p
          data-testid="env-peek-effective-error"
          className={cn('text-warning', chromeSansRole('metadata'))}
        >
          {summary.effectiveError}
        </p>
      ) : null}
    </>
  );
}

/** Reapply owns the operation and its feedback; the view owns the state. */
function usePeekReapply(
  environment: ReturnType<typeof useSessionEnvironment>,
  sessionId: string,
) {
  const [reapplying, setReapplying] = useState(false);
  const mounted = useRef(true);
  const currentSession = useRef(sessionId);

  useEffect(() => {
    mounted.current = true;
    currentSession.current = sessionId;
    return () => {
      mounted.current = false;
    };
  }, [sessionId]);

  const reapply = useCallback(async () => {
    setReapplying(true);
    const response = await environment.reapply();
    if (!mounted.current || currentSession.current !== sessionId) {
      return;
    }
    setReapplying(false);
    response.warnings.forEach((warning) => toast.warning(warning));
    if (!response.success) {
      toast.error(response.error ?? 'Reapply failed');
    }
  }, [environment, sessionId]);

  return { reapply, reapplying };
}

function PeekActions({
  summary,
  busy,
  disabled,
  reapply,
  retry,
  openWorkspace,
}: {
  summary: EnvironmentSummary;
  busy: boolean;
  disabled: boolean;
  reapply: () => void;
  retry: () => void;
  openWorkspace: (resourceId?: string) => void;
}) {
  const actionsDisabled = disabled || busy;
  return (
    <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)] pt-[var(--nession-shell-space-1)]">
      {summary.showReapply ? (
        <Button
          type="button"
          size="sm"
          variant="outline"
          data-testid="env-peek-reapply"
          disabled={actionsDisabled || !summary.canReapply}
          title={
            summary.canReapply
              ? undefined
              : 'Reapply is unavailable until the environment is known and online.'
          }
          onClick={reapply}
        >
          {busy ? 'Applying…' : 'Reapply'}
        </Button>
      ) : null}
      {summary.canRetry ? (
        <Button
          type="button"
          size="sm"
          variant="outline"
          data-testid="env-peek-retry"
          disabled={busy}
          onClick={retry}
        >
          Retry
        </Button>
      ) : null}
      <Button
        type="button"
        size="sm"
        variant="outline"
        data-testid="env-peek-variables-open"
        disabled={actionsDisabled}
        onClick={() => openWorkspace('effective')}
      >
        View all variables
      </Button>
      <Button
        type="button"
        size="sm"
        variant="outline"
        data-testid="env-peek-manage"
        disabled={actionsDisabled || !summary.canManage}
        title={
          summary.canManage
            ? undefined
            : 'The Session binding must be read before it can be managed.'
        }
        onClick={() => openWorkspace('binding')}
      >
        Manage binding
      </Button>
    </div>
  );
}

/**
 * The Environment Peek (#4711).
 *
 * It answers what the Session's environment is doing **now** in the smallest
 * identifying terms: observed status, ordered profile count, whether the source
 * moved, the applied revision and managed-key count, and a bounded applied-key
 * summary. The full variable list and binding management deepen into the
 * existing Workspace; the host still owns the Peek frame, dismissal and the
 * generic Workspace destination.
 *
 * Values are absent unless the response carried an explicitly allowlisted one;
 * a present-but-hidden key is labeled `hidden`, never omitted.
 */
export function EnvironmentPeek({
  sessionId,
  openWorkspace,
  disabled,
}: {
  sessionId: string;
  openWorkspace: (resourceId?: string) => void;
  disabled: boolean;
}) {
  const environment = useSessionEnvironment(sessionId);
  const summary = summarizeEnvironment({
    binding: environment.snapshot.binding,
    effective: environment.snapshot.effective,
    bindingError: environment.snapshot.error,
    effectiveError: environment.snapshot.effectiveError,
    pending: environment.snapshot.pending,
    canMutate: environment.canMutate,
  });
  const { reapply, reapplying } = usePeekReapply(environment, sessionId);

  return (
    <div data-testid="env-peek" className="flex flex-col gap-[var(--nession-shell-space-2)]">
      <PeekStatus summary={summary} />
      <PeekProfiles summary={summary} />
      <PeekApplied summary={summary} />
      <PeekActions
        summary={summary}
        busy={reapplying || environment.snapshot.pending}
        disabled={disabled}
        reapply={() => void reapply()}
        retry={() => void environment.refresh('manual')}
        openWorkspace={openWorkspace}
      />
    </div>
  );
}
