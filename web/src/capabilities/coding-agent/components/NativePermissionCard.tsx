import { ShieldAlert, ShieldCheck } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { cn } from '@/shared/lib/utils';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type { PermissionRequest } from '@/generated/protocol/coding-agent/agent-coding-agent-permissions/v1';

const ICON_MD = 'size-[length:var(--nession-icon-md)] shrink-0';

function permissionStatusLabel(permission: PermissionRequest): string {
  if (permission.outcome === 'pending') {
    return 'Waiting for decision';
  }
  if (permission.outcome === 'expired') {
    return 'Expired';
  }
  if (permission.outcome === 'resolved') {
    const label = permission.resolved_choice_id
      ? (permission.choices.find((choice) => choice.choice_id === permission.resolved_choice_id)
          ?.label ?? permission.resolved_choice_id)
      : null;
    return label ? `Resolved: ${label}` : 'Resolved';
  }
  return 'Unknown';
}

function PermissionParameters({ parameters }: { parameters: PermissionRequest['parameters'] }) {
  if (parameters.length === 0) {
    return null;
  }
  return (
    <dl className="mt-[var(--nession-shell-space-2)] grid grid-cols-1 gap-[length:var(--nession-shell-space-1)] rounded-[var(--nession-radius-control)] bg-background/80 p-[length:var(--nession-shell-space-2)]">
      {parameters.map((param) => (
        <div key={param.key} className="flex min-w-0 items-baseline gap-[length:var(--nession-shell-space-2)]">
          <dt className={cn('shrink-0 text-muted-foreground', chromeMonoRole('caption'))}>
            {param.key}
          </dt>
          <dd className={cn('min-w-0 break-all text-foreground', chromeMonoRole('caption'))}>
            {param.redacted ? '[redacted]' : param.value_preview}
          </dd>
        </div>
      ))}
    </dl>
  );
}

export interface NativePermissionCardProps {
  permission: PermissionRequest;
  canRespond: boolean;
  blockedReason: string | null;
  inFlight: boolean;
  onRespond: (permissionRef: string, choiceId: string) => void;
  onReturnToTerminal?: () => void;
}

export function NativePermissionCard({
  permission,
  canRespond,
  blockedReason,
  inFlight,
  onRespond,
  onReturnToTerminal,
}: NativePermissionCardProps) {
  const isPending = permission.outcome === 'pending';
  const showChoices = isPending && !permission.read_only_fallback && canRespond;

  return (
    <section
      data-testid="native-permission-card"
      data-permission-ref={permission.permission_ref}
      data-outcome={permission.outcome}
      aria-label={`Permission request: ${permission.action_kind}`}
      className="min-w-0 rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[length:var(--nession-shell-space-3)]"
    >
      <div className="flex flex-wrap items-start justify-between gap-[length:var(--nession-shell-space-2)]">
        <div className="flex min-w-0 flex-1 items-center gap-[length:var(--nession-shell-space-2)]">
          {isPending ? (
            <ShieldAlert aria-hidden className={cn(ICON_MD, 'text-foreground')} />
          ) : (
            <ShieldCheck aria-hidden className={cn(ICON_MD, 'text-muted-foreground')} />
          )}
          <div className="min-w-0 flex-1">
            <p className={cn('text-foreground', chromeSansRole('primary'))}>
              Permission request · {permission.action_kind}
            </p>
            <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
              {permission.action_description}
            </p>
          </div>
        </div>
        <Badge variant={isPending ? 'secondary' : 'outline'} data-testid="native-permission-status">
          {permissionStatusLabel(permission)}
        </Badge>
      </div>

      <PermissionParameters parameters={permission.parameters} />

      {permission.native_detail_summary ? (
        <p className={cn('mt-[var(--nession-shell-space-2)] text-muted-foreground', chromeSansRole('caption'))}>
          {permission.native_detail_summary}
        </p>
      ) : null}

      {showChoices ? (
        <div
          data-testid="native-permission-actions"
          className="mt-[var(--nession-shell-space-3)] flex flex-wrap items-center gap-[length:var(--nession-shell-space-2)]"
        >
          {permission.choices.map((choice) => {
            const isAllow =
              choice.decision_kind === 'allow_once' ||
              choice.decision_kind === 'allow_session' ||
              choice.decision_kind === 'allow_always';
            return (
              <Button
                key={choice.choice_id}
                type="button"
                variant={choice.is_destructive ? 'destructive' : isAllow ? 'default' : 'outline'}
                size="sm"
                disabled={inFlight}
                data-testid={`native-permission-choice-${choice.choice_id}`}
                onClick={() => onRespond(permission.permission_ref, choice.choice_id)}
              >
                {choice.label}
              </Button>
            );
          })}
        </div>
      ) : isPending ? (
        <div
          data-testid="native-permission-readonly-note"
          className="mt-[var(--nession-shell-space-2)] flex flex-wrap items-center justify-between gap-[length:var(--nession-shell-space-2)]"
        >
          <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
            {permission.read_only_fallback
              ? 'Read-only fallback: resolve this approval directly in the Terminal.'
              : blockedReason ?? 'Permission actions are currently unavailable.'}
          </p>
          {onReturnToTerminal ? (
            <Button type="button" variant="outline" size="sm" onClick={() => onReturnToTerminal()}>
              Return to Terminal
            </Button>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}
