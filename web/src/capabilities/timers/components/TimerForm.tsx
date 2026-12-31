import { useRef, useState, type FormEvent, type ReactNode } from 'react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { ProjectSelect, resolveProjectLabel } from '@/capabilities/project';
import type { Project } from '@/product/project/types';
import { cn } from '@/shared/lib/utils';
import { chromeLabelRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type { Agent } from '@/types';
import type { WorkerDefinition, WorkerProviderId, WorkerVersionMode } from '../TimerPlugin';
import {
  validateTimerDraft,
  type TimerCleanupOverride,
  type TimerDraft,
  type TimerExecutionType,
  type TimerWorkRefDraftKind,
} from '../model';

export interface TimerFormProps {
  initialDraft: TimerDraft;
  agents: readonly Agent[];
  workers: readonly WorkerDefinition[];
  projects?: readonly Project[];
  projectsLoading?: boolean;
  isEdit: boolean;
  isApp: boolean;
  submitting: boolean;
  serverError: string | null;
  formId?: string;
  hideFooter?: boolean;
  onSubmit: (draft: TimerDraft) => Promise<void>;
  onCancel: () => void;
}

const SELECT_CLS = cn(
  'w-full rounded-[var(--nession-radius-control)] border border-input bg-background px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)] text-foreground disabled:opacity-50',
  chromeSansRole('caption'),
);

const TEXTAREA_CLS = cn(
  'w-full rounded-[var(--nession-radius-control)] border border-input bg-background px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)] text-foreground',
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

function TimerOwnerFields({
  draft,
  projects,
  projectsLoading,
  submitting,
  update,
  onOwnerKindChange,
}: {
  draft: TimerDraft;
  projects?: readonly Project[];
  projectsLoading?: boolean;
  submitting: boolean;
  update: UpdateFn;
  onOwnerKindChange: (kind: 'project' | 'user') => void;
}) {
  return (
    <div className="grid gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
      <Field label="Owner kind">
        <select
          data-testid="timer-draft-owner-kind"
          className={SELECT_CLS}
          value={draft.ownerKind}
          onChange={(e) => onOwnerKindChange(e.target.value === 'project' ? 'project' : 'user')}
        >
          <option value="project">Project</option>
          <option value="user">User</option>
        </select>
      </Field>
      {draft.ownerKind === 'project' ? (
        <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
          <Label htmlFor="timer-draft-owner-id" className={cn('text-muted-foreground', chromeLabelRole('metadata'))}>
            Project
          </Label>
          <ProjectSelect
            id="timer-draft-owner-id"
            testId="timer-draft-owner-id"
            size="field"
            value={draft.ownerId}
            onChange={(projectId) => update('ownerId', projectId)}
            projects={projects}
            loading={projectsLoading}
            disabled={submitting}
            placeholder="Select a Project…"
          />
        </div>
      ) : (
        <Field label="Owner ID">
          <Input
            data-testid="timer-draft-owner-id"
            value={draft.ownerId}
            onChange={(e) => update('ownerId', e.target.value)}
          />
        </Field>
      )}
    </div>
  );
}

function TimerFormBasicsAndSchedule({
  draft,
  projects,
  projectsLoading,
  submitting,
  update,
  onOwnerKindChange,
}: {
  draft: TimerDraft;
  projects?: readonly Project[];
  projectsLoading?: boolean;
  submitting: boolean;
  update: UpdateFn;
  onOwnerKindChange: (kind: 'project' | 'user') => void;
}) {
  return (
    <>
      <section className="flex flex-col gap-[var(--nession-shell-space-2)]">
        <h3 className={cn('text-foreground', chromeSansRole('secondary'))}>Basics</h3>
        <Field label="Name">
          <Input
            data-testid="timer-draft-name"
            value={draft.name}
            onChange={(e) => update('name', e.target.value)}
            placeholder="Daily repository audit"
          />
        </Field>
        <TimerOwnerFields
          draft={draft}
          projects={projects}
          projectsLoading={projectsLoading}
          submitting={submitting}
          update={update}
          onOwnerKindChange={onOwnerKindChange}
        />
      </section>

      <section className="flex flex-col gap-[var(--nession-shell-space-2)]">
        <h3 className={cn('text-foreground', chromeSansRole('secondary'))}>Schedule</h3>
        <div className="grid gap-[var(--nession-shell-space-2)] sm:grid-cols-3">
          <Field label="Frequency">
            <select
              data-testid="timer-draft-schedule"
              className={SELECT_CLS}
              value={draft.scheduleKind}
              onChange={(e) => update('scheduleKind', e.target.value as TimerDraft['scheduleKind'])}
            >
              <option value="daily">Daily</option>
              <option value="interval">Interval</option>
              <option value="once">Once (local TZ)</option>
            </select>
          </Field>
          {draft.scheduleKind === 'daily' ? (
            <Field label="Time (HH:MM)">
              <Input
                data-testid="timer-draft-time"
                value={draft.timeHHMM}
                onChange={(e) => update('timeHHMM', e.target.value)}
                placeholder="09:00"
              />
            </Field>
          ) : draft.scheduleKind === 'interval' ? (
            <Field label="Every (seconds)">
              <Input
                data-testid="timer-draft-interval"
                type="number"
                value={draft.intervalSeconds}
                onChange={(e) => update('intervalSeconds', Number(e.target.value))}
              />
            </Field>
          ) : (
            <Field label="Local date & time">
              <Input
                data-testid="timer-draft-once-local"
                type="datetime-local"
                value={draft.onceLocalDateTime}
                onChange={(e) => update('onceLocalDateTime', e.target.value)}
              />
            </Field>
          )}
          <Field label="Timezone">
            <Input
              data-testid="timer-draft-timezone"
              value={draft.timezone}
              onChange={(e) => update('timezone', e.target.value)}
            />
          </Field>
        </div>
      </section>
    </>
  );
}

function WorkRefFields({ draft, update }: { draft: TimerDraft; update: UpdateFn }) {
  return (
    <div className="grid gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
      <Field label="Work reference (optional)">
        <select
          data-testid="timer-draft-work-ref-kind"
          className={SELECT_CLS}
          value={draft.workRefKind}
          onChange={(e) => update('workRefKind', e.target.value as TimerWorkRefDraftKind)}
        >
          <option value="none">None</option>
          <option value="github_issue">GitHub Issue</option>
          <option value="native">Native Work</option>
        </select>
      </Field>
      {draft.workRefKind !== 'none' ? (
        <Field label={draft.workRefKind === 'github_issue' ? 'Issue ref (owner/repo#number)' : 'Work key (work-...)'}>
          <Input
            data-testid="timer-draft-work-ref-key"
            value={draft.workRefKey}
            onChange={(e) => update('workRefKey', e.target.value)}
            placeholder={draft.workRefKind === 'github_issue' ? 'BestNathan/nession#5771' : 'work-id'}
          />
        </Field>
      ) : null}
    </div>
  );
}

function WorkerExecutionFields({
  draft,
  workers,
  agents,
  projects,
  update,
}: {
  draft: TimerDraft;
  workers: readonly WorkerDefinition[];
  agents: readonly Agent[];
  projects?: readonly Project[];
  update: UpdateFn;
}) {
  const chosen = workers.find((w) => w.worker_id === draft.workerId);
  const derivedAgentId = chosen?.target.agent_id ?? draft.agentId;
  const derivedAgent = agents.find((a) => a.agent_id === derivedAgentId);
  const targetSummary = chosen
    ? chosen.target.kind === 'project'
      ? `Project ${resolveProjectLabel(chosen.target.project_id, projects)}${chosen.target.path ? ` (${chosen.target.path})` : ''}`
      : `Direct ${chosen.target.agent_id}:${chosen.target.working_dir}`
    : 'No Worker selected';

  return (
    <>
      <div className="grid gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
        <Field label="Worker template">
          <select
            data-testid="timer-draft-worker-id"
            className={SELECT_CLS}
            value={draft.workerId}
            onChange={(e) => update('workerId', e.target.value)}
          >
            <option value="">Select Worker…</option>
            {workers.map((w) => (
              <option key={w.worker_id} value={w.worker_id}>
                {w.name} ({w.worker_id} · r{w.revision})
              </option>
            ))}
          </select>
        </Field>
        <Field label="Version mode">
          <select
            data-testid="timer-draft-version-mode"
            className={SELECT_CLS}
            value={draft.versionMode}
            onChange={(e) => update('versionMode', e.target.value as WorkerVersionMode)}
          >
            <option value="follow_latest">follow_latest (auto re-materialize)</option>
            <option value="pinned">pinned (lock revision)</option>
          </select>
        </Field>
      </div>

      {draft.versionMode === 'pinned' ? (
        <Field label="Pinned revision">
          <Input
            data-testid="timer-draft-pinned-revision"
            type="number"
            min={1}
            value={draft.pinnedRevision}
            onChange={(e) => update('pinnedRevision', e.target.value)}
          />
        </Field>
      ) : null}

      <WorkRefFields draft={draft} update={update} />

      <Field label="Extra prompt (optional)">
        <textarea
          data-testid="timer-draft-extra-prompt"
          rows={3}
          value={draft.extraPrompt}
          onChange={(e) => update('extraPrompt', e.target.value)}
          placeholder="Appended after the Worker base prompt and resolved Work context"
          className={TEXTAREA_CLS}
        />
      </Field>

      <Field label="Cleanup policy override">
        <select
          data-testid="timer-draft-cleanup-override"
          className={SELECT_CLS}
          value={draft.cleanupPolicyOverride}
          onChange={(e) => update('cleanupPolicyOverride', e.target.value as TimerCleanupOverride)}
        >
          <option value="inherit">Inherit from Worker</option>
          <option value="reclaim_on_success">reclaim_on_success</option>
          <option value="retain_always">retain_always</option>
        </select>
      </Field>

      <div
        data-testid="timer-placement-preview"
        className={cn(
          'rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[var(--nession-shell-space-2)]',
          chromeSansRole('caption'),
        )}
      >
        <p>
          Derived placement: <strong>{targetSummary}</strong>
          {derivedAgentId ? ` · Agent ${derivedAgentId}` : ''}
          {derivedAgent ? ` (${derivedAgent.status === 'online' ? 'online' : 'offline'})` : ''}
        </p>
        <p className="mt-[var(--nession-shell-space-1)] text-muted-foreground">
          Model, account, ENV files, and Sandbox are owned solely by the Worker and #170 ENV profiles (not configured on the Timer).
        </p>
      </div>
    </>
  );
}

function SessionSubmitExecutionFields({
  draft,
  agents,
  update,
}: {
  draft: TimerDraft;
  agents: readonly Agent[];
  update: UpdateFn;
}) {
  const hostAgent = agents.find((a) => a.agent_id === draft.agentId);
  return (
    <>
      <div className="grid gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
        <Field label="Host Agent">
          <select
            data-testid="timer-draft-agent"
            className={SELECT_CLS}
            value={draft.agentId}
            onChange={(e) => update('agentId', e.target.value)}
          >
            <option value="">Select Agent…</option>
            {agents.map((agent) => (
              <option key={agent.agent_id} value={agent.agent_id}>
                {agent.agent_id} ({agent.status === 'online' ? 'online' : 'offline'})
              </option>
            ))}
          </select>
        </Field>
        <Field label="Provider (optional guard)">
          <select
            data-testid="timer-draft-submit-provider"
            className={SELECT_CLS}
            value={draft.submitProviderId}
            onChange={(e) => update('submitProviderId', e.target.value as '' | WorkerProviderId)}
          >
            <option value="">Any active runtime</option>
            <option value="claude-code">Claude Code</option>
            <option value="codex">Codex</option>
            <option value="agy">Antigravity (agy)</option>
          </select>
        </Field>
      </div>

      <div className="grid gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
        <Field label="Target Session name">
          <Input
            data-testid="timer-draft-target-session"
            value={draft.targetSession}
            onChange={(e) => update('targetSession', e.target.value)}
            placeholder="review"
          />
        </Field>
        <Field label="Pinned instance_id">
          <Input
            data-testid="timer-draft-target-instance"
            value={draft.targetInstanceId}
            onChange={(e) => update('targetInstanceId', e.target.value)}
            placeholder="inst-..."
          />
        </Field>
      </div>

      <Field label="Expected conversation ID (optional guard)">
        <Input
          data-testid="timer-draft-expected-conv"
          value={draft.expectedConversationId}
          onChange={(e) => update('expectedConversationId', e.target.value)}
        />
      </Field>

      <WorkRefFields draft={draft} update={update} />

      <Field label="Prompt">
        <textarea
          data-testid="timer-draft-prompt"
          rows={3}
          value={draft.prompt}
          onChange={(e) => update('prompt', e.target.value)}
          placeholder="Prompt submitted directly to the pinned live Session"
          className={TEXTAREA_CLS}
        />
      </Field>

      <div
        data-testid="timer-placement-preview"
        className={cn(
          'rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[var(--nession-shell-space-2)]',
          chromeSansRole('caption'),
        )}
      >
        <p>
          Locked placement: <strong>SessionAffinity</strong> ({draft.agentId || 'unselected'}:{draft.targetSession || '?'}@{draft.targetInstanceId || '?'})
          {hostAgent ? ` · ${hostAgent.status === 'online' ? 'online' : 'offline'}` : ''}
        </p>
        <p className="mt-[var(--nession-shell-space-1)] text-muted-foreground">
          Borrowed live Sessions are never auto-reclaimed (<code>cleanup_status = not_applicable</code>, <code>keep_session = true</code>).
        </p>
      </div>
    </>
  );
}

function TimerPolicySection({ draft, update }: { draft: TimerDraft; update: UpdateFn }) {
  return (
    <details className="rounded-[var(--nession-radius-surface)] border border-border bg-muted/20 p-[var(--nession-shell-space-3)]">
      <summary className={cn('cursor-pointer text-foreground', chromeSansRole('secondary'))}>
        Execution &amp; offline policy
      </summary>
      <div className="mt-[var(--nession-shell-space-2)] grid gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
        <Field label="Connectivity mode">
          <select
            data-testid="timer-draft-connectivity"
            className={SELECT_CLS}
            value={draft.connectivityMode}
            onChange={(e) => update('connectivityMode', e.target.value === 'offline_allowed' ? 'offline_allowed' : 'online_required')}
          >
            <option value="offline_allowed">offline_allowed (materialized lease)</option>
            <option value="online_required">online_required</option>
          </select>
        </Field>
        <Field label="Overlap policy">
          <select
            data-testid="timer-draft-overlap"
            className={SELECT_CLS}
            value={draft.overlapKind}
            onChange={(e) => update('overlapKind', e.target.value === 'queue' ? 'queue' : 'skip')}
          >
            <option value="queue">queue (FIFO dequeue)</option>
            <option value="skip">skip</option>
          </select>
        </Field>
        {draft.overlapKind === 'queue' ? (
          <Field label="Max queue depth">
            <Input
              data-testid="timer-draft-max-queue-depth"
              type="number"
              min={1}
              value={draft.maxQueueDepth}
              onChange={(e) => update('maxQueueDepth', Number(e.target.value))}
            />
          </Field>
        ) : null}
        <Field label="Timeout (seconds)">
          <Input
            data-testid="timer-draft-timeout"
            type="number"
            min={5}
            value={draft.timeoutSeconds}
            onChange={(e) => update('timeoutSeconds', Number(e.target.value))}
          />
        </Field>
      </div>
    </details>
  );
}

function nextDraftForOwnerKind(
  prev: TimerDraft,
  nextKind: 'project' | 'user',
  ownerRefs: { project: string; user: string },
): TimerDraft {
  if (prev.ownerKind === nextKind) {
    return prev;
  }
  ownerRefs[prev.ownerKind] = prev.ownerId;
  return {
    ...prev,
    ownerKind: nextKind,
    ownerId: nextKind === 'project' ? ownerRefs.project : (ownerRefs.user || 'owner'),
  };
}

function TimerFormBody({
  draft,
  agents,
  workers,
  projects,
  projectsLoading,
  submitting,
  errorMessage,
  update,
  onOwnerKindChange,
}: {
  draft: TimerDraft;
  agents: readonly Agent[];
  workers: readonly WorkerDefinition[];
  projects?: readonly Project[];
  projectsLoading?: boolean;
  submitting: boolean;
  errorMessage: string | null;
  update: UpdateFn;
  onOwnerKindChange: (kind: 'project' | 'user') => void;
}) {
  return (
    <>
      <TimerFormBasicsAndSchedule draft={draft} projects={projects} projectsLoading={projectsLoading} submitting={submitting} update={update} onOwnerKindChange={onOwnerKindChange} />
      <section className="flex flex-col gap-[var(--nession-shell-space-2)]">
        <h3 className={cn('text-foreground', chromeSansRole('secondary'))}>Execution</h3>
        <Field label="Execution type">
          <select data-testid="timer-draft-executor-type" className={SELECT_CLS} value={draft.executionType} onChange={(e) => update('executionType', e.target.value as TimerExecutionType)}>
            <option value="worker_execution">Worker Execution (worker_execution v1)</option>
            <option value="session_submit_execution">Session Submit Execution (session_submit_execution v1)</option>
          </select>
        </Field>
        {draft.executionType === 'worker_execution' ? (
          <WorkerExecutionFields draft={draft} workers={workers} agents={agents} projects={projects} update={update} />
        ) : (
          <SessionSubmitExecutionFields draft={draft} agents={agents} update={update} />
        )}
      </section>
      <TimerPolicySection draft={draft} update={update} />
      {errorMessage ? (
        <p role="alert" data-testid="timer-form-error" className={cn('text-destructive', chromeSansRole('caption'))}>
          {errorMessage}
        </p>
      ) : null}
    </>
  );
}

export function TimerForm({
  initialDraft,
  agents,
  workers,
  projects,
  projectsLoading,
  isEdit,
  isApp,
  submitting,
  serverError,
  formId,
  hideFooter = false,
  onSubmit,
  onCancel,
}: TimerFormProps) {
  const [draft, setDraft] = useState<TimerDraft>(initialDraft);
  const [localError, setLocalError] = useState<string | null>(null);
  const ownerRefs = useRef({
    project: initialDraft.ownerKind === 'project' ? initialDraft.ownerId : '',
    user: initialDraft.ownerKind === 'user' ? initialDraft.ownerId : 'owner',
  });
  const update: UpdateFn = (key, value) => {
    setLocalError(null);
    if (key === 'ownerId') {
      ownerRefs.current[draft.ownerKind] = String(value);
    }
    setDraft((prev) => ({ ...prev, [key]: value }));
  };
  const onOwnerKindChange = (nextKind: 'project' | 'user') => {
    setLocalError(null);
    setDraft((prev) => nextDraftForOwnerKind(prev, nextKind, ownerRefs.current));
  };
  const handleFormSubmit = async (event: FormEvent) => {
    event.preventDefault();
    const err = validateTimerDraft(draft, workers);
    if (err) {
      setLocalError(err);
      return;
    }
    setLocalError(null);
    await onSubmit(draft);
  };
  const fields = (
    <TimerFormBody
      draft={draft} agents={agents} workers={workers} projects={projects} projectsLoading={projectsLoading}
      submitting={submitting} errorMessage={localError ?? serverError} update={update} onOwnerKindChange={onOwnerKindChange}
    />
  );

  if (hideFooter) {
    return (
      <form id={formId} data-testid="timer-form" noValidate onSubmit={(event) => { void handleFormSubmit(event); }} className="flex flex-col gap-[var(--nession-shell-space-4)]">
        {fields}
      </form>
    );
  }
  return (
    <form id={formId} data-testid="timer-form" noValidate onSubmit={(event) => { void handleFormSubmit(event); }} className="flex min-h-0 flex-1 flex-col">
      <div data-testid="timer-form-scroll-body" className="flex min-h-0 flex-1 flex-col gap-[var(--nession-shell-space-4)] overflow-y-auto p-[var(--nession-shell-space-1)]">
        {fields}
      </div>
      <div data-testid="timer-form-footer" data-workspace-fixed-role="context" className="flex shrink-0 items-center justify-end gap-[var(--nession-shell-space-2)] border-t border-border pt-[var(--nession-shell-space-3)]">
        {!isApp ? <Button type="button" variant="outline" size="sm" onClick={() => onCancel()}>Cancel</Button> : null}
        <Button type="submit" size="sm" disabled={submitting} data-testid="timer-form-submit">
          {submitting ? 'Saving…' : isEdit ? 'Save changes' : 'Create Timer'}
        </Button>
      </div>
    </form>
  );
}
