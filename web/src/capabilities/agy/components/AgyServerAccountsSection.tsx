import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { cn } from '@/shared/lib/utils';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type {
  AgyAccountHostConflict,
  HostAgyAccountObservationStatus,
  HostAgyAccountStatus,
  ServerAgyAccountStatus,
  ServerAgyAccountSummary,
} from '../AgyPlugin';
import type { AgyAccountsState } from '../hooks/useAgyAccounts';

const HOST_STATUS_META: Record<
  HostAgyAccountObservationStatus,
  { label: string; variant: 'secondary' | 'outline' | 'destructive' }
> = {
  signed_out: { label: 'signed out', variant: 'outline' },
  synced: { label: 'synced', variant: 'secondary' },
  drifted: { label: 'drifted', variant: 'destructive' },
  unsynced_local: { label: 'unsynced local', variant: 'outline' },
};

const SERVER_STATUS_META: Record<
  ServerAgyAccountStatus,
  { label: string; variant: 'secondary' | 'outline' | 'destructive' }
> = {
  active: { label: 'active', variant: 'secondary' },
  needs_reauth: { label: 'needs re-auth', variant: 'outline' },
  revoked: { label: 'revoked', variant: 'destructive' },
};

function AgyHostAccountCard({
  agentLabel,
  hostStatus,
  busy,
  onOpenSync,
}: {
  agentLabel: string;
  hostStatus: HostAgyAccountStatus;
  busy: boolean;
  onOpenSync: () => void;
}) {
  const hostMeta = HOST_STATUS_META[hostStatus.status];
  const canSyncHost =
    hostStatus.status === 'unsynced_local' || hostStatus.status === 'drifted';
  const genSuffix = hostStatus.active_bundle_generation
    ? ` (gen #${hostStatus.active_bundle_generation})`
    : '';
  const identityText = hostStatus.display_identity
    ? `Signed in as ${hostStatus.display_identity}`
    : hostStatus.status === 'signed_out'
      ? 'No signed-in native AGY account detected under host ~/.gemini/antigravity-cli/.'
      : 'Signed-in native AGY account observed (identity unavailable).';
  const sessionsText = hostStatus.active_agy_sessions?.length
    ? ` in ${hostStatus.active_agy_sessions.join(', ')}`
    : '';

  return (
    <div
      data-testid="agy-host-account-card"
      data-host-status={hostStatus.status}
      className={cn(
        'rounded-[var(--nession-radius-surface)] border border-border bg-muted/20 p-[var(--nession-shell-space-3)] flex flex-col gap-[var(--nession-shell-space-2)]',
        chromeSansRole('caption'),
      )}
    >
      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <span className={cn('text-foreground', chromeSansRole('metadata'))}>
            Host AGY account ({agentLabel})
          </span>
          <Badge variant={hostMeta.variant} data-testid="agy-host-status-badge">
            {hostMeta.label}
          </Badge>
          {hostStatus.active_alias && (
            <Badge variant="outline" data-testid="agy-host-active-alias">
              active: {hostStatus.active_alias}
              {genSuffix}
            </Badge>
          )}
          {hostStatus.cli_version && <Badge variant="outline">agy {hostStatus.cli_version}</Badge>}
        </div>
        {canSyncHost && (
          <Button
            type="button"
            size="sm"
            variant="outline"
            data-testid="agy-host-sync-button"
            disabled={busy}
            onClick={() => onOpenSync()}
          >
            {hostStatus.status === 'drifted' ? 'Re-sync host to Server' : 'Sync to Server Library'}
          </Button>
        )}
      </div>
      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-3)] text-muted-foreground">
        <span>{identityText}</span>
        {hostStatus.active_agy_process_count > 0 && (
          <span data-testid="agy-host-active-processes">
            {hostStatus.active_agy_process_count} active AGY process(es){sessionsText}
          </span>
        )}
      </div>
    </div>
  );
}

function AgyHostConflictBanner({ conflict }: { conflict: AgyAccountHostConflict }) {
  const sessionsText = conflict.occupying_sessions?.length
    ? ` in ${conflict.occupying_sessions.join(', ')}`
    : '';
  return (
    <div
      role="alert"
      data-testid="agy-host-conflict-banner"
      className={cn(
        'rounded-[var(--nession-radius-surface)] border border-destructive/40 bg-destructive/10 p-[var(--nession-shell-space-3)] text-destructive flex flex-col gap-[var(--nession-shell-space-1)]',
        chromeSansRole('caption'),
      )}
    >
      <p className={chromeSansRole('metadata')}>agy_account_host_conflict</p>
      <p>
        Host is currently occupied by <strong>{conflict.occupying_alias}</strong> (
        {conflict.occupying_process_count} active AGY process(es){sessionsText}). Close active
        sessions on that account before switching.
      </p>
    </div>
  );
}

function AgyServerAccountRow({
  account,
  isHostActive,
  busy,
  copied,
  onActivate,
  onCopyEnv,
  onOpenLogin,
  onOpenRename,
  onOpenDelete,
}: {
  account: ServerAgyAccountSummary;
  isHostActive: boolean;
  busy: boolean;
  copied: boolean;
  onActivate: () => void;
  onCopyEnv: () => void;
  onOpenLogin: () => void;
  onOpenRename: () => void;
  onOpenDelete: () => void;
}) {
  const statusMeta = SERVER_STATUS_META[account.status];
  return (
    <div
      data-testid={`agy-server-account-row-${account.alias}`}
      className={cn(
        'rounded-[var(--nession-radius-surface)] border border-border p-[var(--nession-shell-space-3)] flex flex-col gap-[var(--nession-shell-space-2)]',
        chromeSansRole('caption'),
      )}
    >
      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <span className={cn('text-foreground', chromeMonoRole('code'))}>{account.alias}</span>
          <Badge variant={statusMeta.variant}>{statusMeta.label}</Badge>
          <Badge variant="outline">gen #{account.bundle_generation}</Badge>
          {isHostActive && (
            <Badge
              variant="secondary"
              data-testid={`agy-server-account-active-${account.alias}`}
            >
              active on host
            </Badge>
          )}
          {account.in_use && (
            <Badge variant="outline">in use ({account.active_agent_ids?.length ?? 1})</Badge>
          )}
        </div>
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <Button
            type="button"
            size="sm"
            variant={isHostActive ? 'outline' : 'secondary'}
            data-testid={`agy-server-account-activate-${account.alias}`}
            disabled={busy || account.status === 'revoked'}
            onClick={() => onActivate()}
          >
            {isHostActive ? 'Active' : 'Activate'}
          </Button>
          <Button
            type="button"
            size="sm"
            variant="outline"
            data-testid={`agy-server-account-reauth-${account.alias}`}
            disabled={busy}
            onClick={() => onOpenLogin()}
          >
            Re-auth
          </Button>
          <Button
            type="button"
            size="sm"
            variant="outline"
            data-testid={`agy-server-account-rename-${account.alias}`}
            disabled={busy}
            onClick={() => onOpenRename()}
          >
            Rename
          </Button>
          <Button
            type="button"
            size="sm"
            variant="ghost"
            data-testid={`agy-server-account-delete-${account.alias}`}
            disabled={busy}
            onClick={() => onOpenDelete()}
          >
            Delete
          </Button>
        </div>
      </div>
      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)] text-muted-foreground">
        <span>
          {account.display_identity ?? 'Identity unavailable'}
          {account.cli_version ? ` · agy ${account.cli_version}` : ''}
        </span>
        <div className="flex items-center gap-[var(--nession-shell-space-2)]">
          <span className={chromeMonoRole('code')}>NESSION_AGY_ACCOUNT={account.alias}</span>
          <Button
            type="button"
            size="sm"
            variant="ghost"
            data-testid={`agy-server-account-copy-${account.alias}`}
            onClick={() => onCopyEnv()}
          >
            {copied ? 'Copied' : 'Copy ENV'}
          </Button>
        </div>
      </div>
    </div>
  );
}

export function AgyServerAccountsSection({
  agentLabel,
  accountsState,
  copiedAlias,
  onCopyEnv,
  onOpenLogin,
  onOpenSync,
  onOpenRename,
  onOpenDelete,
}: {
  agentLabel: string;
  accountsState: AgyAccountsState;
  copiedAlias: string | null;
  onCopyEnv: (alias: string) => void;
  onOpenLogin: (reauthAccount: ServerAgyAccountSummary | null) => void;
  onOpenSync: () => void;
  onOpenRename: (account: ServerAgyAccountSummary) => void;
  onOpenDelete: (account: ServerAgyAccountSummary) => void;
}) {
  const { serverStatus, serverAccounts, serverError, hostStatus, hostConflict, mutating } =
    accountsState;
  if (serverStatus === 'unsupported' || serverStatus === 'idle') {
    return null;
  }
  const busy = mutating !== null;

  return (
    <div
      data-testid="agy-server-accounts-section"
      className="flex flex-col gap-[var(--nession-shell-space-3)]"
    >
      {hostStatus && (
        <AgyHostAccountCard
          agentLabel={agentLabel}
          hostStatus={hostStatus}
          busy={busy}
          onOpenSync={onOpenSync}
        />
      )}
      {hostConflict && <AgyHostConflictBanner conflict={hostConflict} />}

      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <span className={cn('text-foreground', chromeSansRole('metadata'))}>
            Server Account Library
          </span>
          {serverStatus === 'ready' && (
            <Badge variant="outline" data-testid="agy-server-accounts-count">
              {serverAccounts.length} stored
            </Badge>
          )}
        </div>
        <Button
          type="button"
          size="sm"
          variant="default"
          data-testid="agy-login-start-button"
          disabled={busy}
          onClick={() => onOpenLogin(null)}
        >
          Sign in with Google
        </Button>
      </div>

      {serverError && (
        <p
          role="alert"
          data-testid="agy-server-accounts-error"
          className={cn('text-destructive', chromeSansRole('caption'))}
        >
          {serverError}
        </p>
      )}

      {serverStatus === 'ready' && serverAccounts.length === 0 && (
        <div
          data-testid="agy-server-accounts-empty"
          className={cn(
            'rounded-[var(--nession-radius-surface)] border border-border p-[var(--nession-shell-space-3)] text-muted-foreground',
            chromeSansRole('caption'),
          )}
        >
          No accounts in the encrypted Server library yet. Use <strong>Sign in with Google</strong>{' '}
          or sync the host&apos;s signed-in account.
        </div>
      )}

      {serverAccounts.length > 0 && (
        <div
          data-testid="agy-server-accounts-list"
          className="flex flex-col gap-[var(--nession-shell-space-2)]"
        >
          {serverAccounts.map((account) => (
            <AgyServerAccountRow
              key={account.account_id}
              account={account}
              isHostActive={
                hostStatus?.active_account_id === account.account_id &&
                hostStatus.status === 'synced'
              }
              busy={busy}
              copied={copiedAlias === account.alias}
              onActivate={() =>
                void accountsState.activateAccount({ accountId: account.account_id })
              }
              onCopyEnv={() => onCopyEnv(account.alias)}
              onOpenLogin={() => onOpenLogin(account)}
              onOpenRename={() => onOpenRename(account)}
              onOpenDelete={() => onOpenDelete(account)}
            />
          ))}
        </div>
      )}
    </div>
  );
}
