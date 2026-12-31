import { useState } from 'react';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogForm,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Checkbox } from '@/components/ui/checkbox';
import { cn } from '@/shared/lib/utils';
import type { ChromeMode, ChromePersistence, ChromeRuntimeAvailability } from '../contracts';
import { validateManagedCreateDraft, type ManagedCreateDraft } from '../model';
import { CHROME_GAP_1, CHROME_GAP_2, CHROME_GAP_3, CHROME_TEXT_BODY, CHROME_TEXT_METADATA } from './chromeStyles';

export interface ChromeCreateDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  agentLabel: string;
  availability: ChromeRuntimeAvailability | null;
  busy: boolean;
  onCreate: (draft: ManagedCreateDraft) => Promise<{ ok: boolean; error?: string }>;
}

function ModeAndStorageFields({
  mode,
  setMode,
  persistence,
  setPersistence,
  availability,
}: {
  mode: ChromeMode;
  setMode: (m: ChromeMode) => void;
  persistence: ChromePersistence;
  setPersistence: (p: ChromePersistence) => void;
  availability: ChromeRuntimeAvailability | null;
}) {
  const headfulDisabled = availability !== null && !availability.headful_supported;
  const headlessDisabled = availability !== null && !availability.headless_supported;

  return (
    <>
      <div className={cn('flex flex-col', CHROME_GAP_1)}>
        <Label>Display mode</Label>
        <div className={cn('grid grid-cols-2', CHROME_GAP_2)}>
          <Button type="button" variant={mode === 'headless' ? 'default' : 'outline'} size="sm" data-testid="chrome-create-mode-headless" disabled={headlessDisabled} onClick={() => setMode('headless')}>
            Headless
          </Button>
          <Button type="button" variant={mode === 'headful' ? 'default' : 'outline'} size="sm" data-testid="chrome-create-mode-headful" disabled={headfulDisabled} onClick={() => setMode('headful')}>
            Headful
          </Button>
        </div>
        {headfulDisabled ? (
          <p className={cn('text-muted-foreground', CHROME_TEXT_METADATA)}>
            Headful mode is unavailable on this Agent (no usable display detected).
          </p>
        ) : null}
      </div>

      <div className={cn('flex flex-col', CHROME_GAP_1)}>
        <Label>Profile storage</Label>
        <div className={cn('grid grid-cols-2', CHROME_GAP_2)}>
          <Button type="button" variant={persistence === 'ephemeral' ? 'default' : 'outline'} size="sm" data-testid="chrome-create-storage-ephemeral" onClick={() => setPersistence('ephemeral')}>
            Ephemeral
          </Button>
          <Button type="button" variant={persistence === 'persistent' ? 'default' : 'outline'} size="sm" data-testid="chrome-create-storage-persistent" onClick={() => setPersistence('persistent')}>
            Persistent
          </Button>
        </div>
        <p className={cn('text-muted-foreground', CHROME_TEXT_METADATA)}>
          {persistence === 'ephemeral'
            ? 'Disposable private profile; cleaned automatically when stopped or deleted.'
            : 'Private profile retained across restarts; deletion requires explicit purge confirmation.'}
        </p>
      </div>
    </>
  );
}

export function ChromeCreateDialog({
  open, onOpenChange, agentLabel, availability, busy, onCreate,
}: ChromeCreateDialogProps) {
  const defaultMode: ChromeMode =
    availability && !availability.headless_supported && availability.headful_supported
      ? 'headful'
      : 'headless';

  const [displayName, setDisplayName] = useState('');
  const [mode, setMode] = useState<ChromeMode>(defaultMode);
  const [persistence, setPersistence] = useState<ChromePersistence>('ephemeral');
  const [autoStart, setAutoStart] = useState(true);
  const [submitError, setSubmitError] = useState<string | null>(null);

  const draft: ManagedCreateDraft = { displayName, mode, persistence, autoStart };
  const validation = validateManagedCreateDraft(draft, availability);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setSubmitError(null);
    if (!validation.valid) {
      setSubmitError(validation.errors[0] ?? 'Invalid configuration.');
      return;
    }
    const result = await onCreate(draft);
    if (result.ok) {
      setDisplayName('');
      setSubmitError(null);
      onOpenChange(false);
    } else if (result.error) {
      setSubmitError(result.error);
    }
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent size="standard" data-testid="chrome-create-dialog">
        <DialogHeader>
          <DialogTitle>New Managed Chrome</DialogTitle>
          <DialogDescription>Launch an isolated Agent-managed Chrome instance on {agentLabel}.</DialogDescription>
        </DialogHeader>
        <DialogForm onSubmit={(e) => void handleSubmit(e)}>
          <DialogBody className={cn('flex flex-col', CHROME_GAP_3)}>
            <div className={cn('flex flex-col', CHROME_GAP_1)}>
              <Label htmlFor="chrome-instance-name">Instance name</Label>
              <Input
                id="chrome-instance-name"
                data-testid="chrome-create-name-input"
                placeholder="e.g. QA Headless or Research Profile"
                value={displayName}
                onChange={(e) => setDisplayName(e.target.value)}
                maxLength={128}
                autoFocus
              />
            </div>
            <ModeAndStorageFields mode={mode} setMode={setMode} persistence={persistence} setPersistence={setPersistence} availability={availability} />
            <div className={cn('flex items-center', CHROME_GAP_2)}>
              <Checkbox id="chrome-auto-start" checked={autoStart} onCheckedChange={(checked) => setAutoStart(checked === true)} />
              <Label htmlFor="chrome-auto-start" className={CHROME_TEXT_BODY}>Start immediately after creation</Label>
            </div>
            {submitError || (!validation.valid && displayName.length > 0) ? (
              <p role="alert" data-testid="chrome-create-error" className={cn('text-destructive', CHROME_TEXT_METADATA)}>
                {submitError ?? validation.errors[0]}
              </p>
            ) : null}
          </DialogBody>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => onOpenChange(false)} disabled={busy}>Cancel</Button>
            <Button type="submit" data-testid="chrome-create-submit" disabled={busy || !validation.valid}>
              {busy ? 'Creating…' : 'Create instance'}
            </Button>
          </DialogFooter>
        </DialogForm>
      </DialogContent>
    </Dialog>
  );
}
