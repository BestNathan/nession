import { useRef, useState, type FormEvent, type ReactNode } from 'react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Select, SelectContent, SelectItem, SelectTrigger } from '@/components/ui/select';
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

const ANY_PROVIDER_VALUE = '__nession_timer_provider_any__';

const OWNER_KIND_LABELS: Record<'project' | 'user', string> = {
  project: 'Project',
  user: 'User',
};
const SCHEDULE_KIND_LABELS: Record<TimerDraft['scheduleKind'], string> = {
  daily: 'Daily',
  interval: 'Interval',
  once: 'Once (local TZ)',
};
const WORK_REF_KIND_LABELS: Record<TimerWorkRefDraftKind, string> = {
  none: 'None',
  github_issue: 'GitHub Issue',
  native: 'Native Work',
};
const VERSION_MODE_LABELS: Record<WorkerVersionMode, string> = {
  follow_latest: 'follow_latest (auto re-materialize)',
  pinned: 'pinned (lock revision)',
};
const CLEANUP_OVERRIDE_LABELS: Record<TimerCleanupOverride, string> = {
  inherit: 'Inherit from Worker',
  reclaim_on_success: 'reclaim_on_success',
  retain_always: 'retain_always',
};
const SUBMIT_PROVIDER_LABELS: Record<WorkerProviderId, string> = {
  'claude-code': 'Claude Code',
  codex: 'Codex',
  agy: 'Antigravity (agy)',
};
const CONNECTIVITY_LABELS: Record<'offline_allowed' | 'online_required', string> = {
  offline_allowed: 'offline_allowed (materialized lease)',
  online_required: 'online_required',
};
const OVERLAP_LABELS: Record<'queue' | 'skip', string> = {
  queue: 'queue (FIFO dequeue)',
  skip: 'skip',
};
const EXECUTION_TYPE_LABELS: Record<TimerExecutionType, string> = {
  worker_execution: 'Worker Execution (worker_execution v1)',
  session_submit_execution: 'Session Submit Execution (session_submit_execution v1)',
};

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

function SelectField({ id, label, children }: { id: string; label: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
      <Label htmlFor={id} className={cn('text-muted-foreground', chromeLabelRole('metadata'))}>
        {label}
      </Label>
      {children}
    </div>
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
      <SelectField id="timer-draft-owner-kind" label="Owner kind">
        <Select
          value={draft.ownerKind}
          onValueChange={(next) => {
            if (next) {
              onOwnerKindChange(next === 'project' ? 'project' : 'user');
            }
          }}
        >
          <SelectTrigger id="timer-draft-owner-kind" data-testid="timer-draft-owner-kind" size="field" className="w-full">
            <span className="truncate">{OWNER_KIND_LABELS[draft.ownerKind]}</span>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="project">{OWNER_KIND_LABELS.project}</SelectItem>
            <SelectItem value="user">{OWNER_KIND_LABELS.user}</SelectItem>
          </SelectContent>
        </Select>
      </SelectField>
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
          <SelectField id="timer-draft-schedule" label="Frequency">
            <Select
              value={draft.scheduleKind}
              onValueChange={(next) => {
                if (next) {
                  update('scheduleKind', next as TimerDraft['scheduleKind']);
                }
              }}
            >
              <SelectTrigger id="timer-draft-schedule" data-testid="timer-draft-schedule" size="field" className="w-full">
                <span className="truncate">{SCHEDULE_KIND_LABELS[draft.scheduleKind]}</span>
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="daily">{SCHEDULE_KIND_LABELS.daily}</SelectItem>
                <SelectItem value="interval">{SCHEDULE_KIND_LABELS.interval}</SelectItem>
                <SelectItem value="once">{SCHEDULE_KIND_LABELS.once}</SelectItem>
              </SelectContent>
            </Select>
          </SelectField>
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
      <SelectField id="timer-draft-work-ref-kind" label="Work reference (optional)">
        <Select
          value={draft.workRefKind}
          onValueChange={(next) => {
            if (next) {
              update('workRefKind', next as TimerWorkRefDraftKind);
            }
          }}
        >
          <SelectTrigger id="timer-draft-work-ref-kind" data-testid="timer-draft-work-ref-kind" size="field" className="w-full">
            <span className="truncate">{WORK_REF_KIND_LABELS[draft.workRefKind]}</span>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="none">{WORK_REF_KIND_LABELS.none}</SelectItem>
            <SelectItem value="github_issue">{WORK_REF_KIND_LABELS.github_issue}</SelectItem>
            <SelectItem value="native">{WORK_REF_KIND_LABELS.native}</SelectItem>
          </SelectContent>
        </Select>
      </SelectField>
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

function WorkerTemplateAndVersionRow({
  draft,
  workers,
  chosen,
  update,
}: {
  draft: TimerDraft;
  workers: readonly WorkerDefinition[];
  chosen: WorkerDefinition | undefined;
  update: UpdateFn;
}) {
  return (
    <div className="grid gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
      <SelectField id="timer-draft-worker-id" label="Worker template">
        <Select
          value={draft.workerId || null}
          onValueChange={(next) => update('workerId', next ?? '')}
        >
          <SelectTrigger id="timer-draft-worker-id" data-testid="timer-draft-worker-id" size="field" className="w-full">
            <span className={cn('truncate', !draft.workerId && 'text-muted-foreground')}>
              {draft.workerId
                ? (chosen ? `${chosen.name} (${chosen.worker_id} · r${chosen.revision})` : `${draft.workerId} (unavailable)`)
                : 'Select Worker…'}
            </span>
          </SelectTrigger>
          <SelectContent>
            {draft.workerId && !chosen ? (
              <SelectItem value={draft.workerId}>{draft.workerId} (unavailable)</SelectItem>
            ) : null}
            {workers.map((w) => (
              <SelectItem key={w.worker_id} value={w.worker_id}>
                {w.name} ({w.worker_id} · r{w.revision})
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </SelectField>
      <SelectField id="timer-draft-version-mode" label="Version mode">
        <Select
          value={draft.versionMode}
          onValueChange={(next) => {
            if (next) {
              update('versionMode', next as WorkerVersionMode);
            }
          }}
        >
          <SelectTrigger id="timer-draft-version-mode" data-testid="timer-draft-version-mode" size="field" className="w-full">
            <span className="truncate">{VERSION_MODE_LABELS[draft.versionMode]}</span>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="follow_latest">{VERSION_MODE_LABELS.follow_latest}</SelectItem>
            <SelectItem value="pinned">{VERSION_MODE_LABELS.pinned}</SelectItem>
          </SelectContent>
        </Select>
      </SelectField>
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
      <WorkerTemplateAndVersionRow draft={draft} workers={workers} chosen={chosen} update={update} />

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

      <SelectField id="timer-draft-cleanup-override" label="Cleanup policy override">
        <Select
          value={draft.cleanupPolicyOverride}
          onValueChange={(next) => {
            if (next) {
              update('cleanupPolicyOverride', next as TimerCleanupOverride);
            }
          }}
        >
          <SelectTrigger id="timer-draft-cleanup-override" data-testid="timer-draft-cleanup-override" size="field" className="w-full">
            <span className="truncate">{CLEANUP_OVERRIDE_LABELS[draft.cleanupPolicyOverride]}</span>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="inherit">{CLEANUP_OVERRIDE_LABELS.inherit}</SelectItem>
            <SelectItem value="reclaim_on_success">{CLEANUP_OVERRIDE_LABELS.reclaim_on_success}</SelectItem>
            <SelectItem value="retain_always">{CLEANUP_OVERRIDE_LABELS.retain_always}</SelectItem>
          </SelectContent>
        </Select>
      </SelectField>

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
        <SelectField id="timer-draft-agent" label="Host Agent">
          <Select
            value={draft.agentId || null}
            onValueChange={(next) => update('agentId', next ?? '')}
          >
            <SelectTrigger id="timer-draft-agent" data-testid="timer-draft-agent" size="field" className="w-full">
              <span className={cn('truncate', !draft.agentId && 'text-muted-foreground')}>
                {draft.agentId
                  ? (hostAgent ? `${hostAgent.agent_id} (${hostAgent.status === 'online' ? 'online' : 'offline'})` : `${draft.agentId} (unavailable)`)
                  : 'Select Agent…'}
              </span>
            </SelectTrigger>
            <SelectContent>
              {draft.agentId && !hostAgent ? (
                <SelectItem value={draft.agentId}>{draft.agentId} (unavailable)</SelectItem>
              ) : null}
              {agents.map((agent) => (
                <SelectItem key={agent.agent_id} value={agent.agent_id}>
                  {agent.agent_id} ({agent.status === 'online' ? 'online' : 'offline'})
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </SelectField>
        <SelectField id="timer-draft-submit-provider" label="Provider (optional guard)">
          <Select
            value={draft.submitProviderId || ANY_PROVIDER_VALUE}
            onValueChange={(next) => update('submitProviderId', next === ANY_PROVIDER_VALUE ? '' : ((next ?? '') as '' | WorkerProviderId))}
          >
            <SelectTrigger id="timer-draft-submit-provider" data-testid="timer-draft-submit-provider" size="field" className="w-full">
              <span className="truncate">
                {draft.submitProviderId ? SUBMIT_PROVIDER_LABELS[draft.submitProviderId] : 'Any active runtime'}
              </span>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ANY_PROVIDER_VALUE}>Any active runtime</SelectItem>
              <SelectItem value="claude-code">{SUBMIT_PROVIDER_LABELS['claude-code']}</SelectItem>
              <SelectItem value="codex">{SUBMIT_PROVIDER_LABELS.codex}</SelectItem>
              <SelectItem value="agy">{SUBMIT_PROVIDER_LABELS.agy}</SelectItem>
            </SelectContent>
          </Select>
        </SelectField>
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
        <SelectField id="timer-draft-connectivity" label="Connectivity mode">
          <Select
            value={draft.connectivityMode}
            onValueChange={(next) => {
              if (next) {
                update('connectivityMode', next === 'offline_allowed' ? 'offline_allowed' : 'online_required');
              }
            }}
          >
            <SelectTrigger id="timer-draft-connectivity" data-testid="timer-draft-connectivity" size="field" className="w-full">
              <span className="truncate">{CONNECTIVITY_LABELS[draft.connectivityMode]}</span>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="offline_allowed">{CONNECTIVITY_LABELS.offline_allowed}</SelectItem>
              <SelectItem value="online_required">{CONNECTIVITY_LABELS.online_required}</SelectItem>
            </SelectContent>
          </Select>
        </SelectField>
        <SelectField id="timer-draft-overlap" label="Overlap policy">
          <Select
            value={draft.overlapKind}
            onValueChange={(next) => {
              if (next) {
                update('overlapKind', next === 'queue' ? 'queue' : 'skip');
              }
            }}
          >
            <SelectTrigger id="timer-draft-overlap" data-testid="timer-draft-overlap" size="field" className="w-full">
              <span className="truncate">{OVERLAP_LABELS[draft.overlapKind]}</span>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="queue">{OVERLAP_LABELS.queue}</SelectItem>
              <SelectItem value="skip">{OVERLAP_LABELS.skip}</SelectItem>
            </SelectContent>
          </Select>
        </SelectField>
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
        <SelectField id="timer-draft-executor-type" label="Execution type">
          <Select
            value={draft.executionType}
            onValueChange={(next) => {
              if (next) {
                update('executionType', next as TimerExecutionType);
              }
            }}
          >
            <SelectTrigger id="timer-draft-executor-type" data-testid="timer-draft-executor-type" size="field" className="w-full">
              <span className="truncate">{EXECUTION_TYPE_LABELS[draft.executionType]}</span>
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="worker_execution">{EXECUTION_TYPE_LABELS.worker_execution}</SelectItem>
              <SelectItem value="session_submit_execution">{EXECUTION_TYPE_LABELS.session_submit_execution}</SelectItem>
            </SelectContent>
          </Select>
        </SelectField>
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
