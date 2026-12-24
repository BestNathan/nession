import { useState, type FormEvent, type ReactNode } from 'react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { cn } from '@/shared/lib/utils';
import { chromeLabelRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type { Agent } from '@/types';
import {
  TIMER_PROVIDER_CAPABILITIES,
  TIMER_PROVIDER_LIST,
  validateTimerDraft,
  type TimerDraft,
  type TimerProviderId,
} from '../model';

export interface TimerFormProps {
  initialDraft: TimerDraft;
  agents: readonly Agent[];
  isEdit: boolean;
  isApp: boolean;
  submitting: boolean;
  serverError: string | null;
  onSubmit: (draft: TimerDraft) => Promise<void>;
  onCancel: () => void;
}

const SELECT_CLS = cn(
  'w-full rounded-[var(--nession-radius-control)] border border-input bg-background px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)] text-foreground disabled:opacity-50',
  chromeSansRole('caption'),
);

type UpdateFn = <K extends keyof TimerDraft>(key: K, value: TimerDraft[K]) => void;

function Field({ label, children }: { label: string; children: ReactNode }) {
  return (
    <label className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
      <span className={cn('text-muted-foreground', chromeLabelRole('metadata'))}>{label}</span>
      {children}
    </label>
  );
}

function TimerFormBasicsAndSchedule({ draft, update }: { draft: TimerDraft; update: UpdateFn }) {
  return (
    <>
      <section className="flex flex-col gap-[var(--nession-shell-space-2)]">
        <h3 className={cn('text-foreground', chromeSansRole('secondary'))}>Basics</h3>
        <Field label="Name">
          <Input data-testid="timer-draft-name" value={draft.name} onChange={(e) => update('name', e.target.value)} placeholder="Daily repository audit" />
        </Field>
        <div className="grid gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
          <Field label="Owner kind">
            <select data-testid="timer-draft-owner-kind" className={SELECT_CLS} value={draft.ownerKind} onChange={(e) => update('ownerKind', e.target.value === 'project' ? 'project' : 'user')}>
              <option value="project">Project</option>
              <option value="user">User</option>
            </select>
          </Field>
          <Field label={draft.ownerKind === 'project' ? 'Project ID' : 'Owner ID'}>
            <Input data-testid="timer-draft-owner-id" value={draft.ownerId} onChange={(e) => update('ownerId', e.target.value)} />
          </Field>
        </div>
      </section>

      <section className="flex flex-col gap-[var(--nession-shell-space-2)]">
        <h3 className={cn('text-foreground', chromeSansRole('secondary'))}>Schedule</h3>
        <div className="grid gap-[var(--nession-shell-space-2)] sm:grid-cols-3">
          <Field label="Frequency">
            <select data-testid="timer-draft-schedule" className={SELECT_CLS} value={draft.scheduleKind} onChange={(e) => update('scheduleKind', e.target.value as TimerDraft['scheduleKind'])}>
              <option value="daily">Daily</option>
              <option value="interval">Interval</option>
              <option value="once">Once</option>
            </select>
          </Field>
          {draft.scheduleKind === 'daily' ? (
            <Field label="Time (HH:MM)">
              <Input data-testid="timer-draft-time" value={draft.timeHHMM} onChange={(e) => update('timeHHMM', e.target.value)} placeholder="09:00" />
            </Field>
          ) : draft.scheduleKind === 'interval' ? (
            <Field label="Every (seconds)">
              <Input data-testid="timer-draft-interval" type="number" value={draft.intervalSeconds} onChange={(e) => update('intervalSeconds', Number(e.target.value))} />
            </Field>
          ) : null}
          <Field label="Timezone">
            <Input data-testid="timer-draft-timezone" value={draft.timezone} onChange={(e) => update('timezone', e.target.value)} />
          </Field>
        </div>
      </section>
    </>
  );
}

function TimerFormNewSessionFields({
  draft,
  update,
  onProviderChange,
}: {
  draft: TimerDraft;
  update: UpdateFn;
  onProviderChange: (providerId: TimerProviderId) => void;
}) {
  const caps = TIMER_PROVIDER_CAPABILITIES[draft.providerId];
  return (
    <>
      <div className="grid gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
        <Field label="Provider">
          <select data-testid="timer-draft-provider" className={SELECT_CLS} value={draft.providerId} onChange={(e) => onProviderChange(e.target.value as TimerProviderId)}>
            {TIMER_PROVIDER_LIST.map((p) => (
              <option key={p.id} value={p.id}>{p.label}</option>
            ))}
          </select>
        </Field>
        <Field label="Model">
          <select data-testid="timer-draft-model" className={SELECT_CLS} value={draft.model} onChange={(e) => update('model', e.target.value)}>
            {caps.models.map((m) => (
              <option key={m} value={m}>{m}</option>
            ))}
          </select>
        </Field>
      </div>
      <div className="grid gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
        <Field label="Project ID">
          <Input data-testid="timer-draft-project-id" value={draft.projectId} onChange={(e) => update('projectId', e.target.value)} />
        </Field>
        <Field label="Workspace template">
          <Input data-testid="timer-draft-template" value={draft.workspaceTemplate} onChange={(e) => update('workspaceTemplate', e.target.value)} />
        </Field>
      </div>
      <div className="grid gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
        <Field label="Permission scope">
          <select data-testid="timer-draft-permission" className={SELECT_CLS} value={draft.permissionScope} onChange={(e) => update('permissionScope', e.target.value === 'workspace_write' ? 'workspace_write' : 'read_only')}>
            <option value="read_only">read_only (enforced)</option>
            <option value="workspace_write">workspace_write</option>
          </select>
        </Field>
        <Field label="Sandbox profile">
          <select data-testid="timer-draft-sandbox" disabled={!caps.supportsSandboxOverride} className={SELECT_CLS} value={caps.supportsSandboxOverride ? draft.sandboxProfile : ''} onChange={(e) => update('sandboxProfile', e.target.value)}>
            {!caps.supportsSandboxOverride ? (
              <option value="">Provider-managed (override disabled)</option>
            ) : (
              <>
                <option value="read_only">read_only</option>
                <option value="workspace_write">workspace_write</option>
              </>
            )}
          </select>
        </Field>
      </div>
      <Field label="Cleanup policy">
        <select data-testid="timer-draft-cleanup" className={SELECT_CLS} value={draft.cleanupPolicy} onChange={(e) => update('cleanupPolicy', e.target.value === 'retain_always' ? 'retain_always' : 'reclaim_on_success')}>
          <option value="reclaim_on_success">Reclaim on confirmed success</option>
          <option value="retain_always">Always retain Session</option>
        </select>
      </Field>
      <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>{caps.note}</p>
    </>
  );
}

function TimerFormPlacementAndPolicy({
  draft,
  agents,
  update,
}: {
  draft: TimerDraft;
  agents: readonly Agent[];
  update: UpdateFn;
}) {
  const resolvedAgent = agents.find((a) => a.agent_id === draft.agentId);
  return (
    <>
      <section className="flex flex-col gap-[var(--nession-shell-space-2)]">
        <h3 className={cn('text-foreground', chromeSansRole('secondary'))}>Placement</h3>
        <div className="grid gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
          <Field label="Selection mode">
            <select data-testid="timer-draft-placement" className={SELECT_CLS} value={draft.placementKind} onChange={(e) => update('placementKind', e.target.value as TimerDraft['placementKind'])}>
              <option value="agent">Specific Agent</option>
              <option value="session_affinity">Session affinity</option>
              <option value="project_location_affinity">Project Location affinity</option>
            </select>
          </Field>
          <Field label="Agent">
            <select data-testid="timer-draft-agent" className={SELECT_CLS} value={draft.agentId} onChange={(e) => update('agentId', e.target.value)}>
              <option value="">Select Agent…</option>
              {agents.map((agent) => (
                <option key={agent.agent_id} value={agent.agent_id}>
                  {agent.agent_id} ({agent.status === 'online' ? 'online' : 'offline'})
                </option>
              ))}
            </select>
          </Field>
        </div>
        <div data-testid="timer-placement-preview" className={cn('rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[var(--nession-shell-space-2)]', chromeSansRole('caption'))}>
          Resolved Agent: <strong>{draft.agentId || 'unresolved'}</strong> ·{' '}
          {resolvedAgent?.status === 'online'
            ? 'Online; deployment will reconcile after save.'
            : 'Offline or unconfirmed; saves on Server as Pending (never Ready).'}
        </div>
      </section>

      <details className="rounded-[var(--nession-radius-surface)] border border-border bg-muted/20 p-[var(--nession-shell-space-3)]">
        <summary className={cn('cursor-pointer text-foreground', chromeSansRole('secondary'))}>Execution &amp; offline policy</summary>
        <div className="mt-[var(--nession-shell-space-2)] grid gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
          <Field label="Connectivity mode">
            <select data-testid="timer-draft-connectivity" className={SELECT_CLS} value={draft.connectivityMode} onChange={(e) => update('connectivityMode', e.target.value === 'offline_allowed' ? 'offline_allowed' : 'online_required')}>
              <option value="online_required">online_required</option>
              <option value="offline_allowed">offline_allowed (bounded lease)</option>
            </select>
          </Field>
          <Field label="Timeout (seconds)">
            <Input data-testid="timer-draft-timeout" type="number" value={draft.timeoutSeconds} onChange={(e) => update('timeoutSeconds', Number(e.target.value))} />
          </Field>
        </div>
      </details>
    </>
  );
}

export function TimerForm({
  initialDraft,
  agents,
  isEdit,
  isApp,
  submitting,
  serverError,
  onSubmit,
  onCancel,
}: TimerFormProps) {
  const [draft, setDraft] = useState<TimerDraft>(initialDraft);
  const [localError, setLocalError] = useState<string | null>(null);
  const errorMessage = localError ?? serverError;

  const update: UpdateFn = (key, value) => {
    setLocalError(null);
    setDraft((prev) => ({ ...prev, [key]: value }));
  };

  const handleProviderChange = (providerId: TimerProviderId) => {
    const nextCaps = TIMER_PROVIDER_CAPABILITIES[providerId];
    setLocalError(null);
    setDraft((prev) => ({
      ...prev,
      providerId,
      model: nextCaps.models[0],
      accountRef: nextCaps.accounts[0],
      sandboxProfile: nextCaps.supportsSandboxOverride ? prev.sandboxProfile : '',
    }));
  };

  const handleFormSubmit = async (event: FormEvent) => {
    event.preventDefault();
    const err = validateTimerDraft(draft);
    if (err) {
      setLocalError(err);
      return;
    }
    setLocalError(null);
    await onSubmit(draft);
  };

  return (
    <form data-testid="timer-form" noValidate onSubmit={(event) => { void handleFormSubmit(event); }} className="flex min-h-0 flex-1 flex-col">
      <div data-testid="timer-form-scroll-body" className="flex min-h-0 flex-1 flex-col gap-[var(--nession-shell-space-4)] overflow-y-auto p-[var(--nession-shell-space-1)]">
        <TimerFormBasicsAndSchedule draft={draft} update={update} />

        <section className="flex flex-col gap-[var(--nession-shell-space-2)]">
          <h3 className={cn('text-foreground', chromeSansRole('secondary'))}>Executor · <code>session v1</code></h3>
          <Field label="Registered Executor">
            <select data-testid="timer-draft-executor" disabled className={SELECT_CLS} value="session:1">
              <option value="session:1">session · v1 (P0 only — no script editor)</option>
            </select>
          </Field>
          <Field label="Session mode">
            <select data-testid="timer-draft-mode" className={SELECT_CLS} value={draft.sessionMode} onChange={(e) => update('sessionMode', e.target.value === 'existing_session' ? 'existing_session' : 'new_session')}>
              <option value="new_session">New Session (managed lifecycle)</option>
              <option value="existing_session">Existing Session (borrow &amp; prompt)</option>
            </select>
          </Field>
          {draft.sessionMode === 'existing_session' ? (
            <div className="grid gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
              <Field label="Target Session name">
                <Input data-testid="timer-draft-target-session" value={draft.targetSession} onChange={(e) => update('targetSession', e.target.value)} />
              </Field>
              <Field label="Pinned instance_id">
                <Input data-testid="timer-draft-target-instance" value={draft.targetInstanceId} onChange={(e) => update('targetInstanceId', e.target.value)} />
              </Field>
            </div>
          ) : (
            <TimerFormNewSessionFields draft={draft} update={update} onProviderChange={handleProviderChange} />
          )}
          <Field label="Prompt">
            <textarea
              data-testid="timer-draft-prompt"
              rows={3}
              value={draft.prompt}
              onChange={(e) => update('prompt', e.target.value)}
              placeholder="Instruction sent to the Session (not a security boundary)"
              className={cn('w-full rounded-[var(--nession-radius-control)] border border-input bg-background px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)] text-foreground', chromeSansRole('caption'))}
            />
          </Field>
        </section>

        <TimerFormPlacementAndPolicy draft={draft} agents={agents} update={update} />
        {errorMessage ? <p role="alert" data-testid="timer-form-error" className={cn('text-destructive', chromeSansRole('caption'))}>{errorMessage}</p> : null}
      </div>

      <div
        data-testid="timer-form-footer"
        data-workspace-fixed-role="context"
        className="flex shrink-0 items-center justify-end gap-[var(--nession-shell-space-2)] border-t border-border pt-[var(--nession-shell-space-3)]"
      >
        {!isApp ? <Button type="button" variant="outline" size="sm" onClick={() => onCancel()}>Cancel</Button> : null}
        <Button type="submit" size="sm" disabled={submitting} data-testid="timer-form-submit">
          {submitting ? 'Saving…' : isEdit ? 'Save changes' : 'Create Timer'}
        </Button>
      </div>
    </form>
  );
}
