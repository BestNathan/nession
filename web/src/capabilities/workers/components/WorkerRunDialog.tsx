import { useMemo, useState } from 'react';
import { CheckCircle2, Play } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Select, SelectContent, SelectItem, SelectTrigger } from '@/components/ui/select';
import { Textarea } from '@/components/ui/textarea';
import { Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { FormField, FormGrid, FormSection, FormSurface } from '@/components/ui/configuration-form';
import { OperationActions, OperationError, OperationLead } from '@/components/ui/operation-surface';
import { cn } from '@/shared/lib/utils';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type {
  WorkerCleanupPolicy,
  WorkerDefinition,
  WorkerRunPayload,
  WorkerRunResponsePayload,
  WorkerWorkRefKind,
} from '../WorkerPlugin';
import {
  WORKER_CLEANUP_POLICIES,
  composeWorkerPromptPreview,
  validateWorkRefInput,
  type WorkerWorkPreviewInput,
} from '../model';

export interface WorkerRunBodyProps {
  workers: readonly WorkerDefinition[];
  initialWorkerId?: string;
  lockedWork?: WorkerWorkPreviewInput;
  sourceSessionId?: string;
  submitting: boolean;
  inDialog?: boolean;
  onRun: (payload: WorkerRunPayload) => Promise<WorkerRunResponsePayload>;
  onClose: () => void;
  onLaunched?: (receipt: WorkerRunResponsePayload) => void;
}

const DEFAULT_CLEANUP_VALUE = '__nession_worker_cleanup_default__';
const EMPTY_WORKERS_VALUE = '__nession_workers_empty__';
const WORK_KIND_LABELS: Record<'none' | WorkerWorkRefKind, string> = {
  none: 'None',
  native: 'Native Work (work-...)',
  github_issue: 'GitHub Issue (owner/repo#N)',
};

function WorkerRunReceipt({
  receipt,
  inDialog,
  onClose,
}: {
  receipt: WorkerRunResponsePayload;
  inDialog?: boolean;
  onClose: () => void;
}) {
  const content = (
    <>
      <div className="flex items-center gap-[var(--nession-shell-space-2)] text-foreground">
        <CheckCircle2 aria-hidden className="size-[length:var(--nession-icon-md)] text-primary" />
        <span className={chromeSansRole('secondary')}>Session launched</span>
      </div>
      <div className="flex flex-col gap-[var(--nession-shell-space-1)] rounded-[var(--nession-radius-surface)] border border-border bg-muted/30 p-[var(--nession-shell-space-3)]">
        <span className={chromeMonoRole('metadata')}>Session: {receipt.session_id ?? 'created'}</span>
        {receipt.provenance ? (
          <span className={chromeMonoRole('metadata')}>
            Provenance: {receipt.provenance.worker_id}@r{receipt.provenance.worker_revision}
          </span>
        ) : null}
        {receipt.work_binding ? (
          <span data-testid="worker-run-binding-receipt" className={chromeMonoRole('metadata')}>
            Work binding: {receipt.work_binding.work_ref.kind}:{receipt.work_binding.work_ref.ref_key} ({receipt.work_binding.relation_state})
          </span>
        ) : null}
        <span className={cn('text-muted-foreground', chromeSansRole('caption'))}>
          Provider entered: {receipt.provider_entered ? 'yes' : 'deferred'} · Prompt submitted: {receipt.prompt_submitted ? 'yes' : 'deferred'}
        </span>
      </div>
    </>
  );
  if (inDialog) {
    return (
      <>
        <DialogBody data-testid="worker-run-receipt" className="flex flex-col gap-[var(--nession-shell-space-3)]">
          {content}
        </DialogBody>
        <DialogFooter>
          <Button type="button" data-testid="worker-run-done" onClick={() => onClose()}>Done</Button>
        </DialogFooter>
      </>
    );
  }
  return (
    <FormSurface data-testid="worker-run-receipt">
      {content}
      <OperationActions className="justify-end">
        <Button type="button" data-testid="worker-run-done" onClick={() => onClose()}>Done</Button>
      </OperationActions>
    </FormSurface>
  );
}

function WorkerWorkRefFields({
  lockedWork,
  workMode,
  workRefKey,
  onModeChange,
  onKeyChange,
}: {
  lockedWork?: WorkerWorkPreviewInput;
  workMode: 'none' | WorkerWorkRefKind;
  workRefKey: string;
  onModeChange: (mode: 'none' | WorkerWorkRefKind) => void;
  onKeyChange: (key: string) => void;
}) {
  if (lockedWork) {
    return (
      <div data-testid="worker-run-locked-work" className="rounded-[var(--nession-radius-surface)] border border-border bg-muted/30 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]">
        <p className={cn('text-foreground', chromeSansRole('caption'))}>{lockedWork.title}</p>
        <p className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>{lockedWork.workRef.kind}:{lockedWork.workRef.ref_key}</p>
      </div>
    );
  }
  return (
    <FormGrid>
      <FormField id="worker-run-work-kind" label="Work reference (optional)">
        <Select value={workMode} onValueChange={(next) => { if (next) { onModeChange(next as 'none' | WorkerWorkRefKind); } }}>
          <SelectTrigger id="worker-run-work-kind" data-testid="worker-run-work-kind" size="field" className="w-full">
            <span className="truncate">{WORK_KIND_LABELS[workMode]}</span>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="none">{WORK_KIND_LABELS.none}</SelectItem>
            <SelectItem value="native">{WORK_KIND_LABELS.native}</SelectItem>
            <SelectItem value="github_issue">{WORK_KIND_LABELS.github_issue}</SelectItem>
          </SelectContent>
        </Select>
      </FormField>
      {workMode !== 'none' ? (
        <FormField id="worker-run-work-key" label="Work ref key">
          <Input id="worker-run-work-key" data-testid="worker-run-work-key" value={workRefKey} onChange={(e) => onKeyChange(e.target.value)} placeholder={workMode === 'native' ? 'work-123e4567' : 'BestNathan/nession#5770'} />
        </FormField>
      ) : null}
    </FormGrid>
  );
}

function WorkerLaunchConfigSection({
  workers,
  selectedWorker,
  selectedWorkerId,
  lockedWork,
  workMode,
  workRefKey,
  cleanupOverride,
  extraPrompt,
  onSelectWorker,
  onModeChange,
  onKeyChange,
  onCleanupChange,
  onExtraChange,
}: {
  workers: readonly WorkerDefinition[];
  selectedWorker: WorkerDefinition | null;
  selectedWorkerId: string;
  lockedWork?: WorkerWorkPreviewInput;
  workMode: 'none' | WorkerWorkRefKind;
  workRefKey: string;
  cleanupOverride: '' | WorkerCleanupPolicy;
  extraPrompt: string;
  onSelectWorker: (id: string) => void;
  onModeChange: (mode: 'none' | WorkerWorkRefKind) => void;
  onKeyChange: (key: string) => void;
  onCleanupChange: (val: '' | WorkerCleanupPolicy) => void;
  onExtraChange: (val: string) => void;
}) {
  return (
    <FormSection title="Launch configuration">
      <FormField id="worker-run-select" label="Worker template">
        <Select
          value={selectedWorkerId || null}
          onValueChange={(next) => {
            if (next && next !== EMPTY_WORKERS_VALUE) {
              onSelectWorker(next);
            }
          }}
        >
          <SelectTrigger id="worker-run-select" data-testid="worker-run-select" size="field" className="w-full">
            <span className={cn('truncate', !selectedWorker && 'text-muted-foreground')}>
              {selectedWorker
                ? `${selectedWorker.name} (r${selectedWorker.revision} · ${selectedWorker.target.kind})`
                : 'No Workers available'}
            </span>
          </SelectTrigger>
          <SelectContent>
            {workers.length === 0 ? (
              <SelectItem value={EMPTY_WORKERS_VALUE} disabled>No Workers available</SelectItem>
            ) : (
              workers.map((w) => (
                <SelectItem key={w.worker_id} value={w.worker_id}>{w.name} (r{w.revision} · {w.target.kind})</SelectItem>
              ))
            )}
          </SelectContent>
        </Select>
      </FormField>
      <WorkerWorkRefFields lockedWork={lockedWork} workMode={workMode} workRefKey={workRefKey} onModeChange={onModeChange} onKeyChange={onKeyChange} />
      <FormField id="worker-run-cleanup" label="Cleanup override (optional)">
        <Select
          value={cleanupOverride || DEFAULT_CLEANUP_VALUE}
          onValueChange={(next) => onCleanupChange(next === DEFAULT_CLEANUP_VALUE ? '' : ((next ?? '') as '' | WorkerCleanupPolicy))}
        >
          <SelectTrigger id="worker-run-cleanup" data-testid="worker-run-cleanup" size="field" className="w-full">
            <span className="truncate">
              {cleanupOverride
                ? (WORKER_CLEANUP_POLICIES.find((p) => p.id === cleanupOverride)?.label ?? cleanupOverride)
                : 'Use Worker default'}
            </span>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={DEFAULT_CLEANUP_VALUE}>Use Worker default</SelectItem>
            {WORKER_CLEANUP_POLICIES.map((p) => (<SelectItem key={p.id} value={p.id}>{p.label}</SelectItem>))}
          </SelectContent>
        </Select>
      </FormField>
      <FormField id="worker-run-extra" label="Additional instructions (optional)">
        <Textarea id="worker-run-extra" data-testid="worker-run-extra" value={extraPrompt} onChange={(e) => onExtraChange(e.target.value)} rows={3} placeholder="Appended last under ## Additional Instructions" />
      </FormField>
    </FormSection>
  );
}

export function WorkerRunBody({
  workers,
  initialWorkerId,
  lockedWork,
  sourceSessionId,
  submitting,
  inDialog = false,
  onRun,
  onClose,
  onLaunched,
}: WorkerRunBodyProps) {
  const [workerId, setWorkerId] = useState(initialWorkerId ?? workers[0]?.worker_id ?? '');
  const [workMode, setWorkMode] = useState<'none' | WorkerWorkRefKind>(lockedWork ? lockedWork.workRef.kind : 'none');
  const [workRefKey, setWorkRefKey] = useState(lockedWork ? lockedWork.workRef.ref_key : '');
  const [extraPrompt, setExtraPrompt] = useState('');
  const [cleanupOverride, setCleanupOverride] = useState<'' | WorkerCleanupPolicy>('');
  const [error, setError] = useState<string | null>(null);
  const [receipt, setReceipt] = useState<WorkerRunResponsePayload | null>(null);

  const selectedWorker = useMemo(() => {
    const chosenId = workerId || initialWorkerId || workers[0]?.worker_id || '';
    return workers.find((w) => w.worker_id === chosenId) ?? workers[0] ?? null;
  }, [initialWorkerId, workerId, workers]);
  const selectedWorkerId = selectedWorker?.worker_id ?? '';
  const previewWork = useMemo<WorkerWorkPreviewInput | null>(() => {
    if (lockedWork) { return lockedWork; }
    if (workMode === 'none' || !workRefKey.trim()) { return null; }
    return { workRef: { kind: workMode, ref_key: workRefKey.trim() }, title: '(resolved live at launch — never cached locally)' };
  }, [lockedWork, workMode, workRefKey]);
  const preview = useMemo(
    () => (selectedWorker ? composeWorkerPromptPreview({ basePrompt: selectedWorker.base_prompt, work: previewWork, extraPrompt }) : ''),
    [extraPrompt, previewWork, selectedWorker],
  );

  const handleLaunch = async () => {
    setError(null);
    if (!selectedWorker) { setError('Select a Worker template before launching.'); return; }
    const workRef = lockedWork ? lockedWork.workRef : workMode === 'none' ? undefined : { kind: workMode, ref_key: workRefKey.trim() };
    if (workRef) {
      const refErr = validateWorkRefInput(workRef.kind, workRef.ref_key);
      if (refErr) { setError(refErr); return; }
    }
    const res = await onRun({
      worker_id: selectedWorker.worker_id,
      ...(workRef ? { work_ref: workRef } : {}),
      ...(extraPrompt.trim() ? { extra_prompt: extraPrompt.trim() } : {}),
      ...(cleanupOverride ? { cleanup_policy_override: cleanupOverride } : {}),
      ...(sourceSessionId ? { source_session_id: sourceSessionId } : {}),
    });
    if (!res.success) { setError(res.error ?? 'Failed to launch Worker.'); return; }
    setReceipt(res);
    onLaunched?.(res);
  };

  if (receipt) {
    return <WorkerRunReceipt receipt={receipt} inDialog={inDialog} onClose={onClose} />;
  }

  const bodyContent = (
    <>
      <OperationLead>
        Launches a new Session through the canonical Project/Direct pipeline with #170 ENV snapshots, Sandbox checks, and durable Worker provenance.
      </OperationLead>
      <WorkerLaunchConfigSection
        workers={workers}
        selectedWorker={selectedWorker}
        selectedWorkerId={selectedWorkerId}
        lockedWork={lockedWork}
        workMode={workMode}
        workRefKey={workRefKey}
        cleanupOverride={cleanupOverride}
        extraPrompt={extraPrompt}
        onSelectWorker={setWorkerId}
        onModeChange={setWorkMode}
        onKeyChange={setWorkRefKey}
        onCleanupChange={setCleanupOverride}
        onExtraChange={setExtraPrompt}
      />
      <FormSection title="Composed prompt preview">
        <pre data-testid="worker-run-preview" className={cn('overflow-x-auto whitespace-pre-wrap rounded-[var(--nession-radius-surface)] border border-border bg-muted/30 p-[var(--nession-shell-space-3)] text-foreground', chromeMonoRole('metadata'))}>
          {preview || '(select a Worker template to preview the composed prompt)'}
        </pre>
      </FormSection>
      {error ? <OperationError testId="worker-run-error">{error}</OperationError> : null}
    </>
  );

  const actions = (
    <>
      <Button type="button" variant="outline" data-testid="worker-run-cancel" onClick={() => onClose()}>Cancel</Button>
      <Button type="button" data-testid="worker-run-submit" disabled={submitting || !selectedWorker} onClick={() => void handleLaunch()}>
        <Play aria-hidden className="size-[length:var(--nession-icon-sm)]" />
        Launch Session
      </Button>
    </>
  );

  if (inDialog) {
    return (
      <>
        <DialogBody data-testid="worker-run-body">
          <FormSurface>{bodyContent}</FormSurface>
        </DialogBody>
        <DialogFooter>{actions}</DialogFooter>
      </>
    );
  }

  return (
    <FormSurface data-testid="worker-run-body">
      {bodyContent}
      <OperationActions className="justify-end">{actions}</OperationActions>
    </FormSurface>
  );
}

export interface WorkerRunDialogProps extends WorkerRunBodyProps {
  open: boolean;
  title?: string;
  onOpenChange: (open: boolean) => void;
}

export function WorkerRunDialog({ open, title = 'Run Worker', onOpenChange, ...bodyProps }: WorkerRunDialogProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent size="wide">
        <DialogHeader><DialogTitle>{title}</DialogTitle></DialogHeader>
        <WorkerRunBody inDialog {...bodyProps} />
      </DialogContent>
    </Dialog>
  );
}
