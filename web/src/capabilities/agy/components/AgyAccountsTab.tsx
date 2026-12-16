import { useState, type FormEvent } from 'react';
import { Check, Copy, Plus, RefreshCw, ShieldAlert, Trash2 } from 'lucide-react';
import type { AccountState, AgyAccountSummary } from '@/generated/protocol/agy/accounts/v1';
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '@/components/ui/alert-dialog';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { cn } from '@/shared/lib/utils';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import {
  validateAgyAccountAlias,
  type AgyAccountsLoadStatus,
  type AgyAccountsState,
} from '../hooks/useAgyAccounts';

const ACCOUNT_STATE_LABELS: Record<
  AccountState,
  { label: string; variant: 'default' | 'secondary' | 'outline' | 'destructive' }
> = {
  authenticated: { label: 'authenticated (persisted)', variant: 'secondary' },
  pending_login: { label: 'pending login', variant: 'outline' },
  logged_out: { label: 'logged out', variant: 'outline' },
  revoked: { label: 'revoked', variant: 'destructive' },
  unknown: { label: 'unknown', variant: 'outline' },
};

const LOAD_STATUS_TITLES: Partial<Record<AgyAccountsLoadStatus, string>> = {
  loading: 'Loading managed AGY accounts for this Agent…',
  offline: 'Agent is offline. Managed AGY accounts cannot be verified.',
  unsupported: 'This Agent does not advertise the agy.accounts v1 protocol.',
  unavailable: 'AGY account storage is unavailable on this Agent.',
  denied: 'Access to AGY account inventory was denied by the Agent.',
  error: 'Failed to load managed AGY accounts.',
};

function formatUpdatedAt(iso: string): string {
  const parsed = new Date(iso);
  return Number.isNaN(parsed.getTime()) ? iso : parsed.toLocaleString();
}

async function copyText(text: string): Promise<boolean> {
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fall through when clipboard API is restricted.
  }
  return false;
}

function AgyAccountsHeader({
  agentLabel,
  hasSession,
  accountsState,
  addOpen,
  canMutate,
  onToggleAdd,
}: {
  agentLabel: string;
  hasSession: boolean;
  accountsState: AgyAccountsState;
  addOpen: boolean;
  canMutate: boolean;
  onToggleAdd: () => void;
}) {
  const { status, authoritativeCount, stale, refreshing, mutating, reconcile } = accountsState;
  const summaryLabel =
    status === 'ready' && authoritativeCount !== null
      ? `${authoritativeCount} managed`
      : stale
        ? 'stale'
        : status;
  const badgeVariant =
    status === 'ready'
      ? 'secondary'
      : status === 'denied' || status === 'error'
        ? 'destructive'
        : 'outline';

  return (
    <div className="rounded-[var(--nession-radius-surface)] border border-border bg-muted/20 p-[var(--nession-shell-space-3)] flex flex-col gap-[var(--nession-shell-space-2)]">
      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)] min-w-0">
          <span
            data-testid="agy-accounts-agent-scope"
            className={cn('truncate text-foreground', chromeSansRole('metadata'))}
          >
            Agent: {agentLabel}
          </span>
          <Badge variant={badgeVariant} data-testid="agy-accounts-summary-badge">
            {summaryLabel}
          </Badge>
          {refreshing && (
            <span className={cn('text-muted-foreground', chromeSansRole('caption'))}>
              Refreshing…
            </span>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <Button
            type="button"
            size="sm"
            variant="outline"
            data-testid="agy-accounts-reconcile"
            disabled={!canMutate}
            onClick={() => void reconcile()}
          >
            <RefreshCw size={14} className={cn(mutating === 'reconcile' && 'animate-spin')} />
            {mutating === 'reconcile' ? 'Reconciling…' : 'Reconcile'}
          </Button>
          <Button
            type="button"
            size="sm"
            variant={addOpen ? 'secondary' : 'default'}
            data-testid="agy-accounts-add-toggle"
            disabled={!canMutate}
            onClick={() => onToggleAdd()}
          >
            <Plus size={14} />
            Add account
          </Button>
        </div>
      </div>

      <div
        data-testid="agy-accounts-session-selected"
        className={cn('text-muted-foreground', chromeSansRole('caption'))}
      >
        {hasSession ? (
          <>
            Current Session account: <strong className="text-foreground">Unknown</strong> (not
            reported by Session status; Agent-wide <code>in_use</code> does not identify this
            Session).
          </>
        ) : (
          <>
            Agent-scoped account inventory (no active Session required). Select a Session to
            inspect conversations.
          </>
        )}
      </div>
    </div>
  );
}

function AgyAccountEnrollForm({
  mutating,
  onEnroll,
  onCancel,
}: {
  mutating: AgyAccountsState['mutating'];
  onEnroll: (alias: string) => Promise<boolean>;
  onCancel: () => void;
}) {
  const [aliasDraft, setAliasDraft] = useState('');
  const [validationError, setValidationError] = useState<string | null>(null);

  const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const validation = validateAgyAccountAlias(aliasDraft);
    if (validation) {
      setValidationError(validation);
      return;
    }
    setValidationError(null);
    const ok = await onEnroll(aliasDraft);
    if (ok) {
      setAliasDraft('');
      onCancel();
    }
  };

  return (
    <form
      data-testid="agy-accounts-enroll-form"
      onSubmit={(event) => void handleSubmit(event)}
      className="rounded-[var(--nession-radius-surface)] border border-border bg-card p-[var(--nession-shell-space-3)] flex flex-col gap-[var(--nession-shell-space-2)]"
    >
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <Label htmlFor="agy-account-alias-input" className={chromeSansRole('metadata')}>
          Enroll account alias
        </Label>
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <Input
            id="agy-account-alias-input"
            data-testid="agy-accounts-alias-input"
            type="text"
            autoComplete="off"
            spellCheck={false}
            placeholder="e.g. work or personal"
            value={aliasDraft}
            onChange={(event) => {
              setAliasDraft(event.target.value);
              if (validationError) {
                setValidationError(null);
              }
            }}
            className="min-w-0 flex-1"
            disabled={mutating === 'enroll'}
          />
          <Button
            type="submit"
            size="sm"
            data-testid="agy-accounts-enroll-submit"
            disabled={mutating !== null}
          >
            {mutating === 'enroll' ? 'Enrolling…' : 'Enroll'}
          </Button>
          <Button
            type="button"
            size="sm"
            variant="ghost"
            disabled={mutating === 'enroll'}
            onClick={() => onCancel()}
          >
            Cancel
          </Button>
        </div>
        {validationError && (
          <p
            role="alert"
            data-testid="agy-accounts-alias-validation-error"
            className={cn('text-destructive', chromeSansRole('caption'))}
          >
            {validationError}
          </p>
        )}
        <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
          Enrolling registers an isolated Agent-local alias directory (
          <code>^[a-z0-9][a-z0-9_-]{'{0,63}'}$</code>). Do not enter OAuth tokens or credentials
          here — sign in natively in your Session terminal using <code>agy login</code>.
        </p>
      </div>
    </form>
  );
}

function AgyAccountsBanners({ accountsState }: { accountsState: AgyAccountsState }) {
  const {
    status,
    accounts,
    stale,
    error,
    mutationError,
    mutationNotice,
    refresh,
    clearMutationFeedback,
  } = accountsState;
  const nonReadyTitle = status !== 'ready' && status !== 'idle' ? LOAD_STATUS_TITLES[status] : null;

  return (
    <>
      {stale && accounts.length > 0 && (
        <div
          role="status"
          data-testid="agy-accounts-stale-banner"
          className={cn(
            'rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[var(--nession-shell-space-3)] flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]',
            chromeSansRole('caption'),
          )}
        >
          <span>
            Showing last known accounts for this Agent (<strong>stale</strong> — latest refresh did
            not succeed).
          </span>
          <Button type="button" size="sm" variant="outline" onClick={() => void refresh()}>
            Retry
          </Button>
        </div>
      )}

      {nonReadyTitle && (
        <div
          role={status === 'loading' ? 'status' : 'alert'}
          data-testid="agy-accounts-status-banner"
          data-status={status}
          className={cn(
            'rounded-[var(--nession-radius-surface)] border p-[var(--nession-shell-space-3)] flex flex-col gap-[var(--nession-shell-space-2)]',
            status === 'denied' || status === 'error'
              ? 'border-destructive/40 bg-destructive/10 text-destructive'
              : 'border-border bg-muted/30 text-foreground',
            chromeSansRole('caption'),
          )}
        >
          <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
            <span className={chromeSansRole('metadata')}>{nonReadyTitle}</span>
            {status !== 'loading' && status !== 'unsupported' && (
              <Button type="button" size="sm" variant="outline" onClick={() => void refresh()}>
                Retry
              </Button>
            )}
          </div>
          {error && error !== nonReadyTitle && <p className="break-words">{error}</p>}
        </div>
      )}

      {mutationError && (
        <div
          role="alert"
          data-testid="agy-accounts-mutation-error"
          className={cn(
            'rounded-[var(--nession-radius-surface)] border border-destructive/40 bg-destructive/10 p-[var(--nession-shell-space-3)] flex flex-wrap items-start justify-between gap-[var(--nession-shell-space-2)] text-destructive',
            chromeSansRole('caption'),
          )}
        >
          <div className="flex items-center gap-[var(--nession-shell-space-2)] min-w-0">
            <ShieldAlert size={16} className="shrink-0" />
            <span className="break-words">{mutationError}</span>
          </div>
          <Button type="button" size="sm" variant="ghost" onClick={() => clearMutationFeedback()}>
            Dismiss
          </Button>
        </div>
      )}

      {mutationNotice && !mutationError && (
        <div
          role="status"
          data-testid="agy-accounts-mutation-notice"
          className={cn(
            'rounded-[var(--nession-radius-surface)] border border-border bg-muted/30 p-[var(--nession-shell-space-3)] flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]',
            chromeSansRole('caption'),
          )}
        >
          <span>{mutationNotice}</span>
          <Button type="button" size="sm" variant="ghost" onClick={() => clearMutationFeedback()}>
            Dismiss
          </Button>
        </div>
      )}
    </>
  );
}

function AgyAccountRow({
  account,
  copied,
  canMutate,
  onCopyEnv,
  onRequestRemove,
}: {
  account: AgyAccountSummary;
  copied: boolean;
  canMutate: boolean;
  onCopyEnv: (alias: string) => void;
  onRequestRemove: (account: AgyAccountSummary) => void;
}) {
  const stateMeta = ACCOUNT_STATE_LABELS[account.state];
  const envSnippet = `NESSION_AGY_ACCOUNT=${account.alias}`;

  return (
    <div
      data-testid={`agy-account-row-${account.alias}`}
      className="rounded-[var(--nession-radius-surface)] border border-border p-[var(--nession-shell-space-3)] flex flex-col gap-[var(--nession-shell-space-2)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)] min-w-0">
          <span className={cn('text-foreground break-all', chromeMonoRole('code'))}>
            {account.alias}
          </span>
          <Badge variant={stateMeta.variant}>{stateMeta.label}</Badge>
          {account.in_use && (
            <Badge variant="default" data-testid={`agy-account-in-use-${account.alias}`}>
              in use on Agent
            </Badge>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <Button
            type="button"
            size="sm"
            variant="outline"
            data-testid={`agy-account-copy-env-${account.alias}`}
            onClick={() => onCopyEnv(account.alias)}
          >
            {copied ? <Check size={14} /> : <Copy size={14} />}
            {copied ? 'Copied' : 'Copy ENV'}
          </Button>
          <Button
            type="button"
            size="sm"
            variant="outline"
            data-testid={`agy-account-remove-${account.alias}`}
            disabled={!canMutate}
            onClick={() => onRequestRemove(account)}
          >
            <Trash2 size={14} />
            Remove
          </Button>
        </div>
      </div>

      {account.display_identity && (
        <div className={cn('text-foreground break-all', chromeSansRole('caption'))}>
          Verified identity: <strong>{account.display_identity}</strong>
        </div>
      )}

      <div
        className={cn(
          'flex flex-wrap items-center gap-x-[var(--nession-shell-space-3)] gap-y-[var(--nession-shell-space-1)] text-muted-foreground',
          chromeSansRole('caption'),
        )}
      >
        <span className={chromeMonoRole('code')}>{envSnippet}</span>
        <span>Updated: {formatUpdatedAt(account.updated_at)}</span>
        {account.observed_cli_version && <span>CLI: {account.observed_cli_version}</span>}
        <span>gen {account.credential_generation}</span>
      </div>
    </div>
  );
}

function AgyAccountRemoveDialog({
  agentLabel,
  pendingRemove,
  removing,
  onClose,
  onConfirm,
}: {
  agentLabel: string;
  pendingRemove: AgyAccountSummary | null;
  removing: boolean;
  onClose: () => void;
  onConfirm: () => void;
}) {
  return (
    <AlertDialog
      open={pendingRemove !== null}
      onOpenChange={(open) => {
        if (!open && !removing) {
          onClose();
        }
      }}
    >
      <AlertDialogContent data-testid="agy-account-remove-dialog">
        <AlertDialogHeader>
          <AlertDialogTitle>
            Remove AGY account {pendingRemove ? `"${pendingRemove.alias}"` : ''}?
          </AlertDialogTitle>
          <AlertDialogDescription>
            This removes the Agent-local persisted account entry on <strong>{agentLabel}</strong>.
            {pendingRemove?.in_use
              ? ' This alias is currently marked in use on this Agent; the Agent will deny removal while an active Session references it.'
              : ' Existing global AGY credentials outside Nession are not modified.'}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel data-testid="agy-account-remove-cancel" disabled={removing}>
            Cancel
          </AlertDialogCancel>
          <AlertDialogAction
            data-testid="agy-account-remove-confirm"
            disabled={removing}
            onClick={(event) => {
              event.preventDefault();
              onConfirm();
            }}
          >
            {removing ? 'Removing…' : 'Remove account'}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

export interface AgyAccountsTabProps {
  agentLabel: string;
  hasSession: boolean;
  accountsState: AgyAccountsState;
}

export function AgyAccountsTab({
  agentLabel,
  hasSession,
  accountsState,
}: AgyAccountsTabProps) {
  const [addOpen, setAddOpen] = useState(false);
  const [copiedAlias, setCopiedAlias] = useState<string | null>(null);
  const [pendingRemove, setPendingRemove] = useState<AgyAccountSummary | null>(null);

  const { status, accounts, stale, mutating, enroll, remove, clearMutationFeedback } = accountsState;
  const canMutate =
    status !== 'offline' && status !== 'unsupported' && status !== 'idle' && mutating === null;

  const handleCopyEnv = async (alias: string) => {
    await copyText(`NESSION_AGY_ACCOUNT=${alias}`);
    setCopiedAlias(alias);
    window.setTimeout(() => {
      setCopiedAlias((prev) => (prev === alias ? null : prev));
    }, 2000);
  };

  const handleConfirmRemove = async () => {
    if (!pendingRemove) {
      return;
    }
    await remove(pendingRemove.alias);
    setPendingRemove(null);
  };

  return (
    <div
      data-testid="agy-accounts-panel"
      data-status={status}
      data-stale={stale ? 'true' : 'false'}
      className="flex flex-col gap-[var(--nession-shell-space-3)]"
    >
      <AgyAccountsHeader
        agentLabel={agentLabel}
        hasSession={hasSession}
        accountsState={accountsState}
        addOpen={addOpen}
        canMutate={canMutate}
        onToggleAdd={() => {
          setAddOpen((prev) => !prev);
          clearMutationFeedback();
        }}
      />

      {addOpen && (
        <AgyAccountEnrollForm
          mutating={mutating}
          onEnroll={enroll}
          onCancel={() => setAddOpen(false)}
        />
      )}

      <AgyAccountsBanners accountsState={accountsState} />

      {status === 'ready' && accounts.length === 0 && (
        <div
          data-testid="agy-accounts-empty"
          className={cn(
            'rounded-[var(--nession-radius-surface)] border border-border p-[var(--nession-shell-space-4)] text-muted-foreground flex flex-col gap-[var(--nession-shell-space-2)]',
            chromeSansRole('secondary'),
          )}
        >
          <p className="text-foreground">No managed AGY accounts enrolled on this Agent (0).</p>
          <p className={chromeSansRole('caption')}>
            Use <strong>Add account</strong> to enroll an alias, then complete native sign-in in
            your Session terminal with <code>agy login</code>.
          </p>
        </div>
      )}

      {accounts.length > 0 && (
        <div
          data-testid="agy-accounts-list"
          className="flex flex-col gap-[var(--nession-shell-space-2)]"
        >
          {accounts.map((account) => (
            <AgyAccountRow
              key={account.alias}
              account={account}
              copied={copiedAlias === account.alias}
              canMutate={canMutate}
              onCopyEnv={(alias) => void handleCopyEnv(alias)}
              onRequestRemove={(target) => {
                clearMutationFeedback();
                setPendingRemove(target);
              }}
            />
          ))}
        </div>
      )}

      <div
        data-testid="agy-accounts-guidance"
        className={cn(
          'rounded-[var(--nession-radius-surface)] border border-border bg-muted/20 p-[var(--nession-shell-space-3)] flex flex-col gap-[var(--nession-shell-space-1)] text-muted-foreground',
          chromeSansRole('caption'),
        )}
      >
        <p className={cn('text-foreground', chromeSansRole('metadata'))}>
          Selection &amp; native authentication
        </p>
        <p>
          Configure <code>NESSION_AGY_ACCOUNT=&lt;alias&gt;</code> in Session ENV before starting a
          new Session (or restart the Session after changing it). Native login and token refresh
          remain AGY-owned in your Session terminal; a persisted token state does not prove live
          OAuth validity.
        </p>
        <p>
          <strong>Fail-closed isolation:</strong> AGY versions that do not empirically prove native
          directory ENV isolation (including observed <code>1.5.21</code> / <code>1.5.28</code>)
          fail closed with <code>agy_account_isolation_unsupported</code> rather than overwriting{' '}
          <code>$HOME/.gemini/antigravity-cli/</code> or rewriting <code>HOME</code>.
        </p>
      </div>

      <AgyAccountRemoveDialog
        agentLabel={agentLabel}
        pendingRemove={pendingRemove}
        removing={mutating === 'remove'}
        onClose={() => setPendingRemove(null)}
        onConfirm={() => void handleConfirmRemove()}
      />
    </div>
  );
}
