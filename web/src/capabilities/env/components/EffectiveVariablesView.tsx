import { cn } from '@/shared/lib/utils';
import { Skeleton } from '@/components/ui/skeleton';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type {
  SessionEnvEffectiveKey,
  SessionEnvEffectiveObservation,
} from '@/capabilities/env/types';

const AVAILABILITY_LABEL: Record<SessionEnvEffectiveKey['availability'], string> = {
  available: 'value',
  empty: 'empty',
  redacted: 'value hidden',
  absent: 'not present',
  error: 'unavailable',
};

function provenanceLabel(key: SessionEnvEffectiveKey): string {
  if (key.provenance === 'profile' && key.profile) {
    return key.profile.name;
  }
  return 'Source unknown';
}

function KeyRow({ entry }: { entry: SessionEnvEffectiveKey }) {
  return (
    <li
      data-testid={`env-effective-${entry.key}`}
      data-availability={entry.availability}
      data-provenance={entry.provenance}
      className="flex items-center gap-[var(--nession-shell-space-3)] px-[var(--nession-shell-space-3)] py-[var(--nession-rhythm-field-stack)]"
    >
      <span className={cn('min-w-0 flex-1 truncate', chromeMonoRole('metadata'))}>
        {entry.key}
      </span>
      <span className={cn('shrink-0 text-muted-foreground', chromeSansRole('metadata'))}>
        {provenanceLabel(entry)}
      </span>
      <span
        data-testid={`env-effective-state-${entry.key}`}
        className={cn(
          'w-[calc(var(--nession-shell-space-5)*4)] shrink-0 text-right',
          entry.availability === 'error'
            ? 'text-destructive'
            : 'text-muted-foreground',
          chromeSansRole('metadata'),
        )}
      >
        {entry.availability === 'available' && entry.display_value !== undefined && entry.display_value !== null
          ? entry.display_value
          : AVAILABILITY_LABEL[entry.availability]}
      </span>
    </li>
  );
}

/**
 * The Agent-authoritative applied variables of one Session (#4711).
 *
 * This is the **applied** side: revision, managed keys, provenance and
 * availability as the Agent observed them. It is deliberately separate from the
 * binding draft's preview, which reads the latest profile content and says so.
 * Only binding-managed keys can appear; an inherited or global Agent variable
 * is not a Session override and is never listed.
 *
 * Values are absent unless the Agent's explicit allowlist permitted that exact
 * key and the caller asked for values. The UI never invents a value from the
 * current profile, and a redacted key is labeled rather than hidden.
 */
export function EffectiveVariablesView({
  effective,
  error,
  loading,
}: {
  effective: SessionEnvEffectiveObservation | null;
  error: string | null;
  loading: boolean;
}) {
  if (!effective) {
    if (loading) {
      return (
        <div data-testid="env-effective-loading" className="flex flex-col gap-[var(--nession-shell-space-2)]">
          <Skeleton className="h-[length:var(--nession-icon-md)] w-[length:var(--nession-icon-md)]0" />
          <Skeleton className="h-[calc(var(--nession-shell-space-5)*2)] w-full" />
        </div>
      );
    }
    return (
      <p
        data-testid="env-effective-unavailable"
        className={cn('text-muted-foreground', chromeSansRole('secondary'))}
      >
        {error ?? 'The Agent did not report the applied environment.'}
      </p>
    );
  }

  if (!effective.bound) {
    return (
      <div data-testid="env-effective-unbound">
        <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
          No environment binding is recorded for this Session.
        </p>
        {effective.error ? (
          <p
            data-testid="env-effective-error"
            className={cn('mt-[var(--nession-shell-space-1)] text-destructive', chromeSansRole('metadata'))}
          >
            {effective.error}
          </p>
        ) : null}
      </div>
    );
  }

  return (
    <div
      data-testid="env-effective-variables"
      data-observed-at={effective.observed_at}
      data-applied-revision={effective.applied_revision}
    >
      {/* The standing Session view deliberately keeps revision telemetry
          behind Details; the applied revision is available to tests and the
          Peek as an attribute/line, not as a second counter here (#2654). */}
      <h3 className={cn('mb-[var(--nession-shell-space-2)]', chromeSansRole('primary'))}>
        Applied variables
      </h3>
      {effective.error ? (
        <p
          data-testid="env-effective-error"
          className={cn('mb-[var(--nession-shell-space-2)] text-warning', chromeSansRole('metadata'))}
        >
          {effective.error}
        </p>
      ) : null}
      {effective.keys.length === 0 ? (
        <p
          data-testid="env-effective-empty"
          className={cn('text-muted-foreground', chromeSansRole('secondary'))}
        >
          This binding manages no keys.
        </p>
      ) : (
        <ul
          data-testid="env-effective-keys"
          className="divide-y divide-border rounded-[var(--nession-radius-surface)] border"
        >
          {effective.keys.map((entry) => (
            <KeyRow key={entry.key} entry={entry} />
          ))}
        </ul>
      )}
      <p className={cn('mt-[var(--nession-shell-space-2)] text-muted-foreground', chromeSansRole('metadata'))}>
        Observed from the Agent. Only binding-managed keys appear, and a value is
        shown only for a key the Agent explicitly allowlists.
      </p>
    </div>
  );
}
