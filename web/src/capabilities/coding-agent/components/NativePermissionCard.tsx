import { ShieldAlert, ShieldCheck, RefreshCw } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { cn } from '@/shared/lib/utils';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type { PermissionRequest } from '@/generated/protocol/coding-agent/agent-coding-agent-permissions/v1';

const ICON_MD = 'size-[length:var(--nession-icon-md)] shrink-0';
const ICON_SM = 'size-[length:var(--nession-icon-sm)] shrink-0';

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
  return 'Outcome unknown';
}

function PermissionParameters({ parameters }: { parameters: PermissionRequest['parameters'] }) {
  if (parameters.length === 0) {
    return null;
  }
  return (
    <details
      data-testid="native-permission-details"
      open={parameters.length <= 2}
      className="mt-[var(--nession-shell-space-2)] min-w-0"
    >
      <summary
        className={cn(
          'cursor-pointer select-none text-muted-foreground hover:text-foreground',
          chromeSansRole('caption'),
        )}
      >
        Details ({parameters.length})
      </summary>
      <dl className="mt-[var(--nession-shell-space-1)] grid grid-cols-1 gap-[length:var(--nession-shell-space-1)] rounded-[var(--nession-radius-control)] bg-background/80 p-[length:var(--nession-shell-space-2)]">
        {parameters.map((param) => (
          <div
            key={`${param.key}:${param.value_preview}`}
            className="flex min-w-0 flex-wrap items-baseline gap-[length:var(--nession-shell-space-2)]"
          >
            <dt className={cn('shrink-0 text-muted-foreground', chromeMonoRole('caption'))}>
              {param.key}
            </dt>
            <dd
              className={cn(
                'min-w-0 flex-1 break-all wrap-anywhere text-foreground',
                chromeMonoRole('caption'),
              )}
            >
              {param.redacted ? '[redacted]' : param.value_preview}
            </dd>
          </div>
        ))}
      </dl>
    </details>
  );
}

export interface NativePermissionCardProps {
  permission: PermissionRequest;
  canRespond: boolean;
  blockedReason: string | null;
  inFlight: boolean;
  hasInteractiveTerminal?: boolean;
  canCancel?: boolean;
  touch?: boolean;
  focused?: boolean;
  onRespond: (permissionRef: string, choiceId: string) => void;
  onReturnToTerminal?: () => void;
  onCancel?: () => void;
  onReconcile?: (permissionRef: string) => void;
  onRefresh?: () => void;
}

function permissionFallbackMessage({
  permission,
  isUnknown,
  blockedReason,
  hasInteractiveTerminal,
  isHeadlessUnavailable,
}: {
  permission: PermissionRequest;
  isUnknown: boolean;
  blockedReason: string | null;
  hasInteractiveTerminal: boolean;
  isHeadlessUnavailable: boolean;
}): string {
  if (isUnknown) {
    return 'Decision outcome is unconfirmed after disconnect or lost ACK. Reconcile before taking another action — do not blindly re-approve.';
  }
  if (permission.read_only_fallback) {
    return isHeadlessUnavailable || !hasInteractiveTerminal
      ? 'No interactive terminal is attached to this headless runtime. Cancel the turn or refresh status to recover.'
      : 'Read-only fallback: resolve this approval directly in the Terminal.';
  }
  return blockedReason ?? 'Permission actions are currently unavailable.';
}

function PermissionFallbackActions({
  permission,
  isUnknown,
  blockedReason,
  hasInteractiveTerminal,
  canCancel,
  touch,
  onReturnToTerminal,
  onCancel,
  onReconcile,
  onRefresh,
}: {
  permission: PermissionRequest;
  isUnknown: boolean;
  blockedReason: string | null;
  hasInteractiveTerminal: boolean;
  canCancel: boolean;
  touch: boolean;
  onReturnToTerminal?: () => void;
  onCancel?: () => void;
  onReconcile?: (permissionRef: string) => void;
  onRefresh?: () => void;
}) {
  const buttonClass = touch ? 'min-h-[length:var(--nession-control-md)]' : undefined;
  const isHeadlessUnavailable = permission.action_kind === 'headless_permission_unavailable';
  const showTerminalHandoff = !isUnknown && hasInteractiveTerminal && !isHeadlessUnavailable && Boolean(onReturnToTerminal);
  const showCancel = !isUnknown && !showTerminalHandoff && canCancel && Boolean(onCancel);
  const showRefresh = !isUnknown && !permission.read_only_fallback && Boolean(onRefresh);
  const message = permissionFallbackMessage({
    permission,
    isUnknown,
    blockedReason,
    hasInteractiveTerminal,
    isHeadlessUnavailable,
  });

  return (
    <div
      data-testid={isUnknown ? 'native-permission-unknown-note' : 'native-permission-readonly-note'}
      className="mt-[var(--nession-shell-space-2)] flex flex-wrap items-center justify-between gap-[length:var(--nession-shell-space-2)]"
    >
      <p className={cn('min-w-0 flex-1 break-words text-muted-foreground', chromeSansRole('caption'))}>
        {message}
      </p>
      <div className="flex flex-wrap items-center gap-[length:var(--nession-shell-space-2)]">
        {isUnknown && onReconcile ? (
          <Button
            type="button"
            variant="outline"
            size="sm"
            className={buttonClass}
            data-testid="native-permission-reconcile"
            onClick={() => onReconcile(permission.permission_ref)}
          >
            <RefreshCw aria-hidden className={cn(ICON_SM, 'mr-[var(--nession-shell-space-1)]')} />
            Reconcile
          </Button>
        ) : null}
        {showTerminalHandoff ? (
          <Button
            type="button"
            variant="outline"
            size="sm"
            className={buttonClass}
            data-testid="native-permission-return-terminal"
            onClick={() => onReturnToTerminal?.()}
          >
            Return to Terminal
          </Button>
        ) : null}
        {showCancel ? (
          <Button
            type="button"
            variant="outline"
            size="sm"
            className={buttonClass}
            data-testid="native-permission-cancel-turn"
            onClick={() => onCancel?.()}
          >
            Cancel turn
          </Button>
        ) : null}
        {showRefresh ? (
          <Button
            type="button"
            variant="outline"
            size="sm"
            className={buttonClass}
            data-testid="native-permission-refresh"
            onClick={() => onRefresh?.()}
          >
            Refresh
          </Button>
        ) : null}
      </div>
    </div>
  );
}

export function NativePermissionCard({
  permission,
  canRespond,
  blockedReason,
  inFlight,
  hasInteractiveTerminal = true,
  canCancel = false,
  touch = false,
  focused = false,
  onRespond,
  onReturnToTerminal,
  onCancel,
  onReconcile,
  onRefresh,
}: NativePermissionCardProps) {
  const isPending = permission.outcome === 'pending';
  const isUnknown = permission.outcome === 'unknown';
  const showChoices = isPending && !permission.read_only_fallback && canRespond;
  const buttonClass = touch ? 'min-h-[length:var(--nession-control-md)]' : undefined;

  return (
    <section
      tabIndex={-1}
      data-testid="native-permission-card"
      data-permission-ref={permission.permission_ref}
      data-outcome={permission.outcome}
      data-focused={focused ? 'true' : undefined}
      aria-label={`Permission request: ${permission.action_kind}`}
      className={cn(
        'min-w-0 rounded-[var(--nession-radius-surface)] border bg-muted/40 p-[length:var(--nession-shell-space-3)] outline-none focus-visible:ring-2 focus-visible:ring-ring',
        focused ? 'border-ring' : 'border-border',
      )}
    >
      <div className="flex flex-wrap items-start justify-between gap-[length:var(--nession-shell-space-2)]">
        <div className="flex min-w-0 flex-1 items-start gap-[length:var(--nession-shell-space-2)]">
          {isPending || isUnknown ? (
            <ShieldAlert aria-hidden className={cn(ICON_MD, 'text-foreground')} />
          ) : (
            <ShieldCheck aria-hidden className={cn(ICON_MD, 'text-muted-foreground')} />
          )}
          <div className="min-w-0 flex-1">
            <p className={cn('break-words text-foreground', chromeSansRole('primary'))}>
              Permission request · {permission.action_kind}
            </p>
            <p className={cn('break-words wrap-anywhere text-muted-foreground', chromeSansRole('secondary'))}>
              {permission.action_description}
            </p>
          </div>
        </div>
        <Badge
          variant={isPending || isUnknown ? 'secondary' : 'outline'}
          data-testid="native-permission-status"
        >
          {inFlight ? 'Confirming…' : permissionStatusLabel(permission)}
        </Badge>
      </div>

      <PermissionParameters parameters={permission.parameters} />

      {permission.native_detail_summary ? (
        <p className={cn('mt-[var(--nession-shell-space-2)] break-words wrap-anywhere text-muted-foreground', chromeSansRole('caption'))}>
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
                className={buttonClass}
                disabled={inFlight}
                data-testid={`native-permission-choice-${choice.choice_id}`}
                onClick={() => onRespond(permission.permission_ref, choice.choice_id)}
              >
                {choice.label}
              </Button>
            );
          })}
        </div>
      ) : isPending || isUnknown ? (
        <PermissionFallbackActions
          permission={permission}
          isUnknown={isUnknown}
          blockedReason={blockedReason}
          hasInteractiveTerminal={hasInteractiveTerminal}
          canCancel={canCancel}
          touch={touch}
          onReturnToTerminal={onReturnToTerminal}
          onCancel={onCancel}
          onReconcile={onReconcile}
          onRefresh={onRefresh}
        />
      ) : null}
    </section>
  );
}
