import { useEffect, useState, type FormEvent } from 'react';
import type { AgyAccountSummary } from '@/generated/protocol/agy/accounts/v1';
import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { cn } from '@/shared/lib/utils';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type { HostAgyAccountStatus, ServerAgyAccountSummary } from '../AgyPlugin';
import { validateAgyAccountAlias, type AgyLoginStartOutcome } from '../hooks/useAgyAccounts';

async function copyUrlText(text: string): Promise<boolean> {
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Ignore restricted clipboard environments.
  }
  return false;
}

// ── #5835 Server-Managed Google OAuth (--no-browser) Dialog ──────────────────

function AgyLoginStepOneBody({
  aliasDraft,
  busy,
  isReauth,
  onAliasChange,
}: {
  aliasDraft: string;
  busy: boolean;
  isReauth: boolean;
  onAliasChange: (value: string) => void;
}) {
  return (
    <>
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <Label htmlFor="agy-login-alias-input" className={chromeSansRole('metadata')}>
          Server account alias (<code>^[a-z0-9][a-z0-9_-]{'{0,63}'}$</code>)
        </Label>
        <Input
          id="agy-login-alias-input"
          data-testid="agy-login-alias-input"
          type="text"
          autoComplete="off"
          spellCheck={false}
          placeholder="e.g. personal or work"
          value={aliasDraft}
          disabled={busy || isReauth}
          onChange={(event) => onAliasChange(event.target.value)}
        />
      </div>
      <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
        Step 1 generates a native Google OAuth link. Open it in any browser, sign in, and paste
        the authorization code or callback URL back here.
      </p>
    </>
  );
}

function AgyLoginStepTwoBody({
  oauthUrl,
  remainingSecs,
  copied,
  codeDraft,
  busy,
  onCopyUrl,
  onCodeChange,
}: {
  oauthUrl: string;
  remainingSecs: number | null;
  copied: boolean;
  codeDraft: string;
  busy: boolean;
  onCopyUrl: () => void;
  onCodeChange: (value: string) => void;
}) {
  return (
    <>
      <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
        <div className="flex items-center justify-between gap-[var(--nession-shell-space-2)]">
          <Label className={chromeSansRole('metadata')}>Google sign-in URL</Label>
          {remainingSecs !== null && (
            <span
              data-testid="agy-login-countdown"
              className={cn(
                'text-muted-foreground',
                remainingSecs === 0 && 'text-destructive',
                chromeMonoRole('code'),
              )}
            >
              {Math.floor(remainingSecs / 60)}:{String(remainingSecs % 60).padStart(2, '0')}{' '}
              remaining
            </span>
          )}
        </div>
        <div
          data-testid="agy-login-oauth-url"
          className={cn(
            'rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[var(--nession-shell-space-2)] break-all select-all',
            chromeMonoRole('code'),
          )}
        >
          {oauthUrl}
        </div>
        <div className="flex flex-wrap gap-[var(--nession-shell-space-2)]">
          <Button
            type="button"
            size="sm"
            variant="outline"
            data-testid="agy-login-copy-url"
            onClick={() => onCopyUrl()}
          >
            {copied ? 'Copied URL' : 'Copy URL'}
          </Button>
          <Button
            type="button"
            size="sm"
            variant="outline"
            data-testid="agy-login-open-url"
            onClick={() => {
              if (typeof window !== 'undefined') {
                window.open(oauthUrl, '_blank', 'noopener,noreferrer');
              }
            }}
          >
            Open in Browser
          </Button>
        </div>
      </div>

      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <Label htmlFor="agy-login-code-input" className={chromeSansRole('metadata')}>
          Authorization code or callback URL
        </Label>
        <Input
          id="agy-login-code-input"
          data-testid="agy-login-code-input"
          type="text"
          autoComplete="off"
          spellCheck={false}
          placeholder="Paste code or https://antigravity.google/oauth-callback?code=..."
          value={codeDraft}
          disabled={busy}
          onChange={(event) => onCodeChange(event.target.value)}
        />
      </div>
    </>
  );
}

function useManagedLoginState(open: boolean, reauthAccount: ServerAgyAccountSummary | null) {
  const [aliasDraft, setAliasDraft] = useState('');
  const [flowId, setFlowId] = useState<string | null>(null);
  const [oauthUrl, setOauthUrl] = useState<string | null>(null);
  const [expiresAt, setExpiresAt] = useState<string | null>(null);
  const [codeDraft, setCodeDraft] = useState('');
  const [copied, setCopied] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const [remainingSecs, setRemainingSecs] = useState<number | null>(null);

  useEffect(() => {
    if (open) {
      setAliasDraft(reauthAccount?.alias ?? '');
      setFlowId(null);
      setOauthUrl(null);
      setExpiresAt(null);
      setCodeDraft('');
      setCopied(false);
      setLocalError(null);
      setRemainingSecs(null);
    }
  }, [open, reauthAccount]);

  useEffect(() => {
    if (!expiresAt) {
      setRemainingSecs(null);
      return;
    }
    const update = () => {
      const diff = Math.max(0, Math.floor((new Date(expiresAt).getTime() - Date.now()) / 1000));
      setRemainingSecs(Number.isNaN(diff) ? null : diff);
    };
    update();
    const id = window.setInterval(update, 1000);
    return () => window.clearInterval(id);
  }, [expiresAt]);

  return {
    aliasDraft,
    setAliasDraft,
    flowId,
    setFlowId,
    oauthUrl,
    setOauthUrl,
    setExpiresAt,
    codeDraft,
    setCodeDraft,
    copied,
    setCopied,
    localError,
    setLocalError,
    remainingSecs,
  };
}

function AgyManagedLoginFooter({
  isStepTwo,
  busy,
  canComplete,
  onCancel,
}: {
  isStepTwo: boolean;
  busy: boolean;
  canComplete: boolean;
  onCancel: () => void;
}) {
  return (
    <DialogFooter>
      <Button type="button" variant="outline" data-testid="agy-login-cancel" disabled={busy} onClick={() => onCancel()}>
        Cancel
      </Button>
      {!isStepTwo ? (
        <Button type="submit" data-testid="agy-login-generate-url" disabled={busy}>
          {busy ? 'Starting…' : 'Start Google sign-in'}
        </Button>
      ) : (
        <Button type="submit" data-testid="agy-login-complete-submit" disabled={!canComplete}>
          {busy ? 'Verifying…' : 'Complete sign-in'}
        </Button>
      )}
    </DialogFooter>
  );
}

export function AgyManagedLoginDialog({
  open,
  agentLabel,
  reauthAccount,
  busy,
  onClose,
  onStart,
  onComplete,
  onCancel,
}: {
  open: boolean;
  agentLabel: string;
  reauthAccount: ServerAgyAccountSummary | null;
  busy: boolean;
  onClose: () => void;
  onStart: (rawAlias: string, reauthAccountId?: string) => Promise<AgyLoginStartOutcome>;
  onComplete: (flowId: string, codeOrCallbackUrl: string) => Promise<boolean>;
  onCancel: (flowId: string) => Promise<boolean>;
}) {
  const s = useManagedLoginState(open, reauthAccount);
  const isStepTwo = Boolean(s.flowId && s.oauthUrl);
  const clearFlow = () => {
    s.setFlowId(null);
    s.setOauthUrl(null);
    s.setExpiresAt(null);
    s.setCodeDraft('');
    s.setLocalError(null);
  };
  const handleCancelAndClose = async () => {
    const currentFlow = s.flowId;
    clearFlow();
    if (currentFlow) {
      await onCancel(currentFlow);
    }
    onClose();
  };
  const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!isStepTwo) {
      const err = validateAgyAccountAlias(s.aliasDraft);
      if (err) {
        s.setLocalError(err);
        return;
      }
      s.setLocalError(null);
      const res = await onStart(s.aliasDraft, reauthAccount?.account_id);
      if (!res.ok || !res.flowId || !res.oauthUrl) {
        s.setLocalError(res.error ?? 'Failed to start managed AGY login.');
        return;
      }
      s.setFlowId(res.flowId);
      s.setOauthUrl(res.oauthUrl);
      s.setExpiresAt(res.expiresAt ?? null);
      return;
    }
    if (!s.flowId || !s.codeDraft.trim()) {
      s.setLocalError('Paste the authorization code or full callback URL.');
      return;
    }
    s.setLocalError(null);
    if (await onComplete(s.flowId, s.codeDraft)) {
      clearFlow();
      onClose();
    }
  };
  const clearErr = () => {
    if (s.localError) {
      s.setLocalError(null);
    }
  };
  const handleCopy = () => {
    if (s.oauthUrl) {
      void copyUrlText(s.oauthUrl).then(() => {
        s.setCopied(true);
        window.setTimeout(() => s.setCopied(false), 2000);
      });
    }
  };

  return (
    <Dialog open={open} onOpenChange={(nextOpen) => { if (!nextOpen && !busy) { void handleCancelAndClose(); } }}>
      <DialogContent data-testid="agy-login-dialog" size="standard">
        <DialogHeader>
          <DialogTitle>
            {reauthAccount ? `Re-authenticate ${reauthAccount.alias}` : 'Sign in with Google (managed AGY login)'}
          </DialogTitle>
          <DialogDescription>
            Runs official <code>agy login --no-browser</code> in an isolated temporary{' '}
            <code>HOME</code> on <strong>{agentLabel}</strong> without modifying host{' '}
            <code>~/.gemini/</code>. Credentials are encrypted on the Server.
          </DialogDescription>
        </DialogHeader>
        <form onSubmit={(event) => void handleSubmit(event)} className="flex min-h-0 flex-1 flex-col">
          <DialogBody className="flex flex-col gap-[var(--nession-shell-space-3)]">
            {!isStepTwo ? (
              <AgyLoginStepOneBody aliasDraft={s.aliasDraft} busy={busy} isReauth={Boolean(reauthAccount)} onAliasChange={(v) => { s.setAliasDraft(v); clearErr(); }} />
            ) : (
              <AgyLoginStepTwoBody oauthUrl={s.oauthUrl ?? ''} remainingSecs={s.remainingSecs} copied={s.copied} codeDraft={s.codeDraft} busy={busy} onCopyUrl={handleCopy} onCodeChange={(v) => { s.setCodeDraft(v); clearErr(); }} />
            )}
            {s.localError && (
              <p role="alert" data-testid="agy-login-error" className={cn('text-destructive', chromeSansRole('caption'))}>
                {s.localError}
              </p>
            )}
          </DialogBody>
          <AgyManagedLoginFooter isStepTwo={isStepTwo} busy={busy} canComplete={!busy && Boolean(s.codeDraft.trim()) && s.remainingSecs !== 0} onCancel={() => void handleCancelAndClose()} />
        </form>
      </DialogContent>
    </Dialog>
  );
}

// ── #5835 Host-Local Sync to Server Library Consent Dialog ───────────────────

function AgyHostSyncBody({
  agentLabel,
  displayIdentity,
  aliasDraft,
  consentChecked,
  busy,
  validationError,
  onAliasChange,
  onConsentChange,
}: {
  agentLabel: string;
  displayIdentity?: string | null;
  aliasDraft: string;
  consentChecked: boolean;
  busy: boolean;
  validationError: string | null;
  onAliasChange: (v: string) => void;
  onConsentChange: (checked: boolean) => void;
}) {
  return (
    <DialogBody className="flex flex-col gap-[var(--nession-shell-space-3)]">
      {displayIdentity && (
        <p className={chromeSansRole('caption')}>
          Observed identity: <strong>{displayIdentity}</strong>
        </p>
      )}
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <Label htmlFor="agy-host-sync-alias-input" className={chromeSansRole('metadata')}>
          Server account alias
        </Label>
        <Input
          id="agy-host-sync-alias-input"
          data-testid="agy-host-sync-alias-input"
          type="text"
          autoComplete="off"
          spellCheck={false}
          value={aliasDraft}
          disabled={busy}
          onChange={(event) => onAliasChange(event.target.value)}
        />
      </div>
      <label className={cn('flex items-start gap-[var(--nession-shell-space-2)] cursor-pointer', chromeSansRole('caption'))}>
        <input
          type="checkbox"
          data-testid="agy-host-sync-consent-checkbox"
          checked={consentChecked}
          disabled={busy}
          onChange={(event) => onConsentChange(event.target.checked)}
        />
        <span>
          I explicitly consent to upload this opaque native OAuth token bundle from{' '}
          <strong>{agentLabel}</strong> to the encrypted Server account library.
        </span>
      </label>
      {validationError && (
        <p role="alert" className={cn('text-destructive', chromeSansRole('caption'))}>
          {validationError}
        </p>
      )}
    </DialogBody>
  );
}

export function AgyHostSyncDialog({
  open,
  agentLabel,
  hostStatus,
  busy,
  onClose,
  onConfirm,
}: {
  open: boolean;
  agentLabel: string;
  hostStatus: HostAgyAccountStatus | null;
  busy: boolean;
  onClose: () => void;
  onConfirm: (alias: string, explicitConsent: boolean, overwriteAccountId?: string) => Promise<boolean>;
}) {
  const [aliasDraft, setAliasDraft] = useState('');
  const [consentChecked, setConsentChecked] = useState(false);
  const [validationError, setValidationError] = useState<string | null>(null);

  useEffect(() => {
    if (open) {
      setAliasDraft(hostStatus?.active_alias ?? 'host-imported');
      setConsentChecked(false);
      setValidationError(null);
    }
  }, [open, hostStatus?.active_alias]);

  const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!consentChecked) {
      setValidationError('Explicit consent is required before syncing host credentials.');
      return;
    }
    const err = validateAgyAccountAlias(aliasDraft);
    if (err) {
      setValidationError(err);
      return;
    }
    setValidationError(null);
    const overwriteId =
      hostStatus?.status === 'drifted' ? (hostStatus.active_account_id ?? undefined) : undefined;
    if (await onConfirm(aliasDraft, true, overwriteId)) {
      onClose();
    }
  };

  return (
    <Dialog open={open} onOpenChange={(nextOpen) => { if (!nextOpen && !busy) { onClose(); } }}>
      <DialogContent data-testid="agy-host-sync-dialog" size="compact">
        <DialogHeader>
          <DialogTitle>Sync host AGY account to Server library</DialogTitle>
          <DialogDescription>
            Reads the signed-in native token bundle from <strong>{agentLabel}</strong> (
            <code>~/.gemini/antigravity-cli/</code>) using <code>O_NOFOLLOW</code> owner checks and
            stores it AES-256-GCM encrypted on the Server.
          </DialogDescription>
        </DialogHeader>
        <form onSubmit={(event) => void handleSubmit(event)} className="flex min-h-0 flex-1 flex-col">
          <AgyHostSyncBody
            agentLabel={agentLabel}
            displayIdentity={hostStatus?.display_identity}
            aliasDraft={aliasDraft}
            consentChecked={consentChecked}
            busy={busy}
            validationError={validationError}
            onAliasChange={(v) => { setAliasDraft(v); if (validationError) { setValidationError(null); } }}
            onConsentChange={(c) => { setConsentChecked(c); if (validationError) { setValidationError(null); } }}
          />
          <DialogFooter>
            <Button type="button" variant="outline" data-testid="agy-host-sync-cancel" disabled={busy} onClick={() => onClose()}>
              Cancel
            </Button>
            <Button type="submit" data-testid="agy-host-sync-confirm" disabled={busy || !consentChecked}>
              {busy ? 'Syncing…' : 'Sync to Server'}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

// ── #5835 Server Rename & Delete Dialogs ─────────────────────────────────────

export function AgyServerAliasDialog({
  account,
  busy,
  onClose,
  onConfirm,
}: {
  account: ServerAgyAccountSummary | null;
  busy: boolean;
  onClose: () => void;
  onConfirm: (accountId: string, alias: string) => Promise<boolean>;
}) {
  const [aliasDraft, setAliasDraft] = useState('');
  const [validationError, setValidationError] = useState<string | null>(null);

  useEffect(() => {
    if (account) {
      setAliasDraft(account.alias);
      setValidationError(null);
    }
  }, [account]);

  const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!account) {
      return;
    }
    const err = validateAgyAccountAlias(aliasDraft);
    if (err) {
      setValidationError(err);
      return;
    }
    const ok = await onConfirm(account.account_id, aliasDraft);
    if (ok) {
      onClose();
    }
  };

  return (
    <Dialog
      open={account !== null}
      onOpenChange={(nextOpen) => {
        if (!nextOpen && !busy) {
          onClose();
        }
      }}
    >
      <DialogContent data-testid="agy-server-alias-dialog" size="compact">
        <DialogHeader>
          <DialogTitle>Rename Server AGY alias</DialogTitle>
          <DialogDescription>
            Updates the <code>NESSION_AGY_ACCOUNT</code> selector alias for{' '}
            {account?.display_identity ?? account?.alias}.
          </DialogDescription>
        </DialogHeader>
        <form
          onSubmit={(event) => void handleSubmit(event)}
          className="flex min-h-0 flex-1 flex-col"
        >
          <DialogBody className="flex flex-col gap-[var(--nession-shell-space-2)]">
            <Label htmlFor="agy-server-alias-input" className={chromeSansRole('metadata')}>
              New alias
            </Label>
            <Input
              id="agy-server-alias-input"
              data-testid="agy-server-alias-input"
              type="text"
              autoComplete="off"
              spellCheck={false}
              value={aliasDraft}
              disabled={busy}
              onChange={(event) => {
                setAliasDraft(event.target.value);
                if (validationError) {
                  setValidationError(null);
                }
              }}
            />
            {validationError && (
              <p role="alert" className={cn('text-destructive', chromeSansRole('caption'))}>
                {validationError}
              </p>
            )}
          </DialogBody>
          <DialogFooter>
            <Button type="button" variant="outline" disabled={busy} onClick={() => onClose()}>
              Cancel
            </Button>
            <Button type="submit" data-testid="agy-server-alias-confirm" disabled={busy}>
              {busy ? 'Saving…' : 'Save alias'}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function AgyServerDeleteDialog({
  account,
  busy,
  onClose,
  onConfirm,
}: {
  account: ServerAgyAccountSummary | null;
  busy: boolean;
  onClose: () => void;
  onConfirm: (accountId: string) => Promise<boolean>;
}) {
  return (
    <Dialog
      open={account !== null}
      onOpenChange={(nextOpen) => {
        if (!nextOpen && !busy) {
          onClose();
        }
      }}
    >
      <DialogContent data-testid="agy-server-delete-dialog" size="compact">
        <DialogHeader>
          <DialogTitle>Delete Server AGY account &ldquo;{account?.alias}&rdquo;?</DialogTitle>
          <DialogDescription>
            Removes the encrypted bundle from the Server library. Accounts active on an online Agent
            fail closed with <code>agy_account_in_use</code>.
          </DialogDescription>
        </DialogHeader>
        <DialogFooter>
          <Button type="button" variant="outline" disabled={busy} onClick={() => onClose()}>
            Cancel
          </Button>
          <Button
            type="button"
            variant="destructive"
            data-testid="agy-server-delete-confirm"
            disabled={busy || !account}
            onClick={() => {
              if (account) {
                void onConfirm(account.account_id).then(() => onClose());
              }
            }}
          >
            {busy ? 'Deleting…' : 'Delete account'}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

// ── #5624 Agent-Local Import & Alias Dialogs (Compliant #5831 Anatomy) ───────

function ImportDialogFields({
  agentLabel,
  aliasDraft,
  consentChecked,
  importing,
  validationError,
  onAliasChange,
  onConsentChange,
}: {
  agentLabel: string;
  aliasDraft: string;
  consentChecked: boolean;
  importing: boolean;
  validationError: string | null;
  onAliasChange: (value: string) => void;
  onConsentChange: (checked: boolean) => void;
}) {
  return (
    <>
      <ul
        className={cn(
          'list-disc pl-[var(--nession-shell-space-4)] text-muted-foreground flex flex-col gap-[var(--nession-shell-space-1)]',
          chromeSansRole('caption'),
        )}
      >
        <li>
          Creates an opaque, private (<code>0700/0600</code>) local copy under this Agent&apos;s
          plugin store.
        </li>
        <li>
          Default native AGY files are <strong>not</strong> modified or deleted.
        </li>
        <li>No secrets are displayed or logged.</li>
      </ul>

      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <Label htmlFor="agy-import-alias-input" className={chromeSansRole('metadata')}>
          Managed alias (<code>^[a-z0-9][a-z0-9_-]{'{0,63}'}$</code>)
        </Label>
        <Input
          id="agy-import-alias-input"
          data-testid="agy-account-import-alias-input"
          type="text"
          autoComplete="off"
          spellCheck={false}
          value={aliasDraft}
          disabled={importing}
          onChange={(event) => onAliasChange(event.target.value)}
        />
      </div>

      <label
        className={cn(
          'flex items-start gap-[var(--nession-shell-space-2)] cursor-pointer',
          chromeSansRole('caption'),
        )}
      >
        <input
          type="checkbox"
          data-testid="agy-account-import-consent-checkbox"
          checked={consentChecked}
          disabled={importing}
          onChange={(event) => onConsentChange(event.target.checked)}
        />
        <span>
          I explicitly consent to copy this native OAuth credential into the Agent-local managed
          store on <strong>{agentLabel}</strong>.
        </span>
      </label>

      {validationError && (
        <p
          role="alert"
          data-testid="agy-account-import-validation-error"
          className={cn('text-destructive', chromeSansRole('caption'))}
        >
          {validationError}
        </p>
      )}
    </>
  );
}

export function AgyAccountImportDialog({
  agentLabel,
  pendingImport,
  importing,
  onClose,
  onConfirm,
}: {
  agentLabel: string;
  pendingImport: AgyAccountSummary | null;
  importing: boolean;
  onClose: () => void;
  onConfirm: (accountId: string, alias: string, explicitConsent: boolean) => Promise<boolean>;
}) {
  const [aliasDraft, setAliasDraft] = useState('default-imported');
  const [consentChecked, setConsentChecked] = useState(false);
  const [validationError, setValidationError] = useState<string | null>(null);

  const resetAndClose = () => {
    setAliasDraft('default-imported');
    setConsentChecked(false);
    setValidationError(null);
    onClose();
  };

  const handleSubmit = async (event?: FormEvent<HTMLFormElement>) => {
    event?.preventDefault();
    if (!pendingImport) {
      return;
    }
    if (!consentChecked) {
      setValidationError('Explicit opt-in consent is required before importing credentials.');
      return;
    }
    const aliasErr = validateAgyAccountAlias(aliasDraft);
    if (aliasErr) {
      setValidationError(aliasErr);
      return;
    }
    setValidationError(null);
    const targetId = pendingImport.account_id ?? pendingImport.alias;
    const ok = await onConfirm(targetId, aliasDraft, true);
    if (ok) {
      resetAndClose();
    }
  };

  return (
    <Dialog
      open={pendingImport !== null}
      onOpenChange={(open) => {
        if (!open && !importing) {
          resetAndClose();
        }
      }}
    >
      <DialogContent data-testid="agy-account-import-dialog" size="compact">
        <DialogHeader>
          <DialogTitle>Import discovered account</DialogTitle>
          <DialogDescription>
            Explicitly opt in to import credentials observed on <strong>{agentLabel}</strong> into
            its local managed store.
          </DialogDescription>
        </DialogHeader>
        <form
          onSubmit={(event) => void handleSubmit(event)}
          className="flex min-h-0 flex-1 flex-col"
        >
          <DialogBody className="flex flex-col gap-[var(--nession-shell-space-3)]">
            <ImportDialogFields
              agentLabel={agentLabel}
              aliasDraft={aliasDraft}
              consentChecked={consentChecked}
              importing={importing}
              validationError={validationError}
              onAliasChange={(value) => {
                setAliasDraft(value);
                if (validationError) {
                  setValidationError(null);
                }
              }}
              onConsentChange={(checked) => {
                setConsentChecked(checked);
                if (validationError) {
                  setValidationError(null);
                }
              }}
            />
          </DialogBody>

          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              data-testid="agy-account-import-cancel"
              disabled={importing}
              onClick={() => resetAndClose()}
            >
              Cancel
            </Button>
            <Button
              type="submit"
              data-testid="agy-account-import-confirm"
              disabled={importing || !consentChecked}
            >
              {importing ? 'Importing…' : 'Confirm local import'}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function AgyAccountAliasDialog({
  pendingAlias,
  associating,
  onClose,
  onConfirm,
}: {
  pendingAlias: AgyAccountSummary | null;
  associating: boolean;
  onClose: () => void;
  onConfirm: (accountId: string, alias: string) => Promise<boolean>;
}) {
  const [aliasDraft, setAliasDraft] = useState('');
  const [validationError, setValidationError] = useState<string | null>(null);

  const resetAndClose = () => {
    setAliasDraft('');
    setValidationError(null);
    onClose();
  };

  const handleSubmit = async (event?: FormEvent<HTMLFormElement>) => {
    event?.preventDefault();
    if (!pendingAlias?.account_id) {
      return;
    }
    const aliasErr = validateAgyAccountAlias(aliasDraft);
    if (aliasErr) {
      setValidationError(aliasErr);
      return;
    }
    setValidationError(null);
    const ok = await onConfirm(pendingAlias.account_id, aliasDraft);
    if (ok) {
      resetAndClose();
    }
  };

  return (
    <Dialog
      open={pendingAlias !== null}
      onOpenChange={(open) => {
        if (!open && !associating) {
          resetAndClose();
        }
      }}
    >
      <DialogContent data-testid="agy-account-alias-dialog" size="compact">
        <DialogHeader>
          <DialogTitle>
            Associate alias with {pendingAlias?.display_identity ?? pendingAlias?.account_id}
          </DialogTitle>
          <DialogDescription>
            Adds a non-secret <code>NESSION_AGY_ACCOUNT</code> selector alias while preserving
            existing aliases.
          </DialogDescription>
        </DialogHeader>
        <form
          onSubmit={(event) => void handleSubmit(event)}
          className="flex min-h-0 flex-1 flex-col"
        >
          <DialogBody className="flex flex-col gap-[var(--nession-shell-space-3)]">
            <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
              <Label htmlFor="agy-associate-alias-input" className={chromeSansRole('metadata')}>
                Alias
              </Label>
              <Input
                id="agy-associate-alias-input"
                data-testid="agy-account-alias-input"
                type="text"
                autoComplete="off"
                spellCheck={false}
                placeholder="e.g. primary"
                value={aliasDraft}
                disabled={associating}
                onChange={(event) => {
                  setAliasDraft(event.target.value);
                  if (validationError) {
                    setValidationError(null);
                  }
                }}
              />
            </div>

            {validationError && (
              <p
                role="alert"
                data-testid="agy-account-alias-validation-error"
                className={cn('text-destructive', chromeSansRole('caption'))}
              >
                {validationError}
              </p>
            )}
          </DialogBody>

          <DialogFooter>
            <Button
              type="button"
              variant="outline"
              data-testid="agy-account-alias-cancel"
              disabled={associating}
              onClick={() => resetAndClose()}
            >
              Cancel
            </Button>
            <Button type="submit" data-testid="agy-account-alias-confirm" disabled={associating}>
              {associating ? 'Saving…' : 'Save alias'}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
