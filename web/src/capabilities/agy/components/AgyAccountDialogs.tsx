import { useState, type FormEvent } from 'react';
import type { AgyAccountSummary } from '@/generated/protocol/agy/accounts/v1';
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
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { validateAgyAccountAlias } from '../hooks/useAgyAccounts';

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
        <li>No secrets are displayed, logged, exported, or synced across Agents.</li>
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
    <AlertDialog
      open={pendingImport !== null}
      onOpenChange={(open) => {
        if (!open && !importing) {
          resetAndClose();
        }
      }}
    >
      <AlertDialogContent data-testid="agy-account-import-dialog">
        <form
          onSubmit={(event) => void handleSubmit(event)}
          className="flex flex-col gap-[var(--nession-shell-space-3)]"
        >
          <AlertDialogHeader>
            <AlertDialogTitle>Import discovered AGY account into local store?</AlertDialogTitle>
            <AlertDialogDescription>
              Nession discovered native OAuth credentials in the authorized default native root on{' '}
              <strong>{agentLabel}</strong> (
              <strong>{pendingImport?.display_identity ?? 'Identity unknown — provisional'}</strong>
              ). Enabling file storage alone is not consent to copy credentials.
            </AlertDialogDescription>
          </AlertDialogHeader>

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

          <AlertDialogFooter>
            <AlertDialogCancel
              data-testid="agy-account-import-cancel"
              disabled={importing}
              onClick={() => resetAndClose()}
            >
              Cancel
            </AlertDialogCancel>
            <AlertDialogAction
              type="submit"
              data-testid="agy-account-import-confirm"
              disabled={importing || !consentChecked}
              onClick={(event) => {
                event.preventDefault();
                void handleSubmit();
              }}
            >
              {importing ? 'Importing…' : 'Confirm local import'}
            </AlertDialogAction>
          </AlertDialogFooter>
        </form>
      </AlertDialogContent>
    </AlertDialog>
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
    <AlertDialog
      open={pendingAlias !== null}
      onOpenChange={(open) => {
        if (!open && !associating) {
          resetAndClose();
        }
      }}
    >
      <AlertDialogContent data-testid="agy-account-alias-dialog">
        <form
          onSubmit={(event) => void handleSubmit(event)}
          className="flex flex-col gap-[var(--nession-shell-space-3)]"
        >
          <AlertDialogHeader>
            <AlertDialogTitle>
              Associate alias with {pendingAlias?.display_identity ?? pendingAlias?.account_id}
            </AlertDialogTitle>
            <AlertDialogDescription>
              Adds a non-secret <code>NESSION_AGY_ACCOUNT</code> selector alias while preserving
              existing aliases.
            </AlertDialogDescription>
          </AlertDialogHeader>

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

          <AlertDialogFooter>
            <AlertDialogCancel
              data-testid="agy-account-alias-cancel"
              disabled={associating}
              onClick={() => resetAndClose()}
            >
              Cancel
            </AlertDialogCancel>
            <AlertDialogAction
              type="submit"
              data-testid="agy-account-alias-confirm"
              disabled={associating}
              onClick={(event) => {
                event.preventDefault();
                void handleSubmit();
              }}
            >
              {associating ? 'Saving…' : 'Save alias'}
            </AlertDialogAction>
          </AlertDialogFooter>
        </form>
      </AlertDialogContent>
    </AlertDialog>
  );
}
