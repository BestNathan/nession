import { useState, type FormEvent } from 'react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Select, SelectContent, SelectItem, SelectTrigger } from '@/components/ui/select';
import { Textarea } from '@/components/ui/textarea';
import { FormField, FormGrid, FormSection, FormSurface } from '@/components/ui/configuration-form';
import { OperationActions, OperationError } from '@/components/ui/operation-surface';
import { ProjectSelect } from '@/capabilities/project';
import type { Project } from '@/product/project/types';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { Agent } from '@/types';
import {
  WORKER_CLEANUP_POLICIES,
  WORKER_LAUNCH_MODES,
  WORKER_PERMISSION_SCOPES,
  WORKER_PROVIDER_LIST,
  WORK_PLACEHOLDER,
  validateWorkerDraft,
  type WorkerDraft,
} from '../model';

export interface WorkerFormProps {
  initialDraft: WorkerDraft;
  agents: readonly Agent[];
  projects?: readonly Project[];
  projectsLoading?: boolean;
  isEdit: boolean;
  isApp: boolean;
  submitting: boolean;
  serverError: string | null;
  formId?: string;
  hideFooter?: boolean;
  onSubmit: (draft: WorkerDraft) => Promise<void>;
  onCancel: () => void;
}

const AUTO_AGENT_VALUE = '__nession_worker_agent_auto__';

function agentLabel(agent: Agent): string {
  return agent.display_name || agent.hostname || agent.agent_id;
}

type UpdateFn = <K extends keyof WorkerDraft>(key: K, value: WorkerDraft[K]) => void;

function resolveProjectLocations(
  projectId: string,
  projects: readonly Project[] | undefined,
  agentOverride: string,
) {
  const project = projects?.find((item) => item.project_id === projectId);
  const existing = (project?.locations ?? []).flatMap((loc) =>
    loc.kind.type === 'existing'
      ? [{ agentId: loc.kind.agent_id, path: loc.kind.path, isDefault: loc.is_default }]
      : [],
  );
  const match =
    (agentOverride ? existing.find((loc) => loc.agentId === agentOverride) : undefined) ??
    existing.find((loc) => loc.isDefault) ??
    existing[0];
  return { existing, pathPlaceholder: match?.path ?? '/abs/path' };
}

function WorkerAgentSelect({
  id,
  testId,
  value,
  agents,
  disabled,
  emptyValue,
  emptyLabel,
  placeholder,
  onChange,
}: {
  id: string;
  testId: string;
  value: string;
  agents: readonly Agent[];
  disabled: boolean;
  emptyValue?: string;
  emptyLabel?: string;
  placeholder: string;
  onChange: (agentId: string) => void;
}) {
  const matched = value ? agents.find((a) => a.agent_id === value) : undefined;
  const label = value ? (matched ? agentLabel(matched) : value) : (emptyLabel ?? placeholder);
  const selectValue = value || emptyValue || null;
  return (
    <Select
      value={selectValue}
      onValueChange={(next) => onChange(emptyValue && next === emptyValue ? '' : (next ?? ''))}
      disabled={disabled}
    >
      <SelectTrigger id={id} data-testid={testId} size="field" className="w-full">
        <span className={cn('truncate', !value && !emptyLabel && 'text-muted-foreground')}>
          {label}
        </span>
      </SelectTrigger>
      <SelectContent>
        {emptyValue && emptyLabel ? <SelectItem value={emptyValue}>{emptyLabel}</SelectItem> : null}
        {value && !matched ? <SelectItem value={value}>{value}</SelectItem> : null}
        {agents.map((agent) => (
          <SelectItem key={agent.agent_id} value={agent.agent_id}>{agentLabel(agent)}</SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

function WorkerTargetSection({
  draft,
  agents,
  projects,
  projectsLoading,
  submitting,
  gridClass,
  update,
  onSetTargetKind,
}: {
  draft: WorkerDraft;
  agents: readonly Agent[];
  projects?: readonly Project[];
  projectsLoading?: boolean;
  submitting: boolean;
  gridClass: string | undefined;
  update: UpdateFn;
  onSetTargetKind: (kind: 'project' | 'direct') => void;
}) {
  const { existing, pathPlaceholder } = resolveProjectLocations(
    draft.projectId,
    projects,
    draft.projectAgentId,
  );
  return (
    <FormSection
      title="Target"
      description="Project is optional. Choose a declared Project or target an Agent + absolute directory directly."
    >
      <div className="flex items-center gap-[var(--nession-shell-space-2)]">
        <Button type="button" size="sm" variant={draft.targetKind === 'project' ? 'default' : 'outline'} data-testid="worker-target-project" onClick={() => onSetTargetKind('project')}>
          Project
        </Button>
        <Button type="button" size="sm" variant={draft.targetKind === 'direct' ? 'default' : 'outline'} data-testid="worker-target-direct" onClick={() => onSetTargetKind('direct')}>
          Direct
        </Button>
      </div>
      {draft.targetKind === 'project' ? (
        <>
          <FormField id="worker-project-id" label="Project">
            <ProjectSelect
              id="worker-project-id"
              testId="worker-draft-project-id"
              size="field"
              value={draft.projectId}
              onChange={(projectId) => update('projectId', projectId)}
              projects={projects}
              loading={projectsLoading}
              disabled={submitting}
              placeholder="Select a Project…"
            />
          </FormField>
          {existing.length > 0 ? (
            <p
              data-testid="worker-project-locations-hint"
              className={cn('text-muted-foreground', chromeSansRole('metadata'))}
            >
              Declared locations: {existing.map((loc) => `${loc.agentId}:${loc.path}`).join(' · ')}
            </p>
          ) : null}
          <FormGrid className={gridClass}>
            <FormField id="worker-project-agent" label="Agent override (optional)">
              <WorkerAgentSelect
                id="worker-project-agent"
                testId="worker-draft-project-agent"
                value={draft.projectAgentId}
                agents={agents}
                disabled={submitting}
                emptyValue={AUTO_AGENT_VALUE}
                emptyLabel="Auto (single Existing Location)"
                placeholder="Auto (single Existing Location)"
                onChange={(agentId) => update('projectAgentId', agentId)}
              />
            </FormField>
            <FormField id="worker-project-path" label="Path override (optional)">
              <Input id="worker-project-path" data-testid="worker-draft-project-path" value={draft.projectPath} onChange={(e) => update('projectPath', e.target.value)} placeholder={pathPlaceholder} />
            </FormField>
          </FormGrid>
        </>
      ) : (
        <FormGrid className={gridClass}>
          <FormField id="worker-direct-agent" label="Agent">
            <WorkerAgentSelect
              id="worker-direct-agent"
              testId="worker-draft-direct-agent"
              value={draft.directAgentId}
              agents={agents}
              disabled={submitting}
              placeholder="Select an Agent…"
              onChange={(agentId) => update('directAgentId', agentId)}
            />
          </FormField>
          <FormField id="worker-direct-dir" label="Working directory">
            <Input id="worker-direct-dir" data-testid="worker-draft-direct-dir" value={draft.directWorkingDir} onChange={(e) => update('directWorkingDir', e.target.value)} placeholder="/srv/workspace" />
          </FormField>
        </FormGrid>
      )}
    </FormSection>
  );
}

function WorkerEnvSection({ draft, update }: { draft: WorkerDraft; update: UpdateFn }) {
  return (
    <FormSection
      title="Environment (#170 ENV)"
      description="Model selection, account selection, and credentials are configured exclusively through #170 ENV profiles — never duplicated on Worker."
    >
      <div className="flex items-center gap-[var(--nession-shell-space-2)]">
        <Button type="button" size="sm" variant={draft.envKind === 'inherit_project' ? 'default' : 'outline'} data-testid="worker-env-inherit" disabled={draft.targetKind === 'direct'} onClick={() => update('envKind', 'inherit_project')}>
          Inherit Project
        </Button>
        <Button type="button" size="sm" variant={draft.envKind === 'replace' ? 'default' : 'outline'} data-testid="worker-env-replace" onClick={() => update('envKind', 'replace')}>
          Replace
        </Button>
      </div>
      {draft.targetKind === 'direct' ? (
        <p data-testid="worker-env-direct-note" className={cn('text-muted-foreground', chromeSansRole('caption'))}>
          Inherit Project is disabled on Direct targets. Provide explicit ENV profile names or leave empty for none.
        </p>
      ) : null}
      {draft.envKind === 'replace' ? (
        <FormField id="worker-env-files" label="ENV files (comma-separated)" description="Bare Server ENV profile names, e.g. claude-default.env, github-ro.env">
          <Input id="worker-env-files" data-testid="worker-draft-env-files" value={draft.envFilesText} onChange={(e) => update('envFilesText', e.target.value)} placeholder="claude-default.env, github-ro.env" />
        </FormField>
      ) : null}
    </FormSection>
  );
}

function WorkerRuntimeSection({ draft, gridClass, update }: { draft: WorkerDraft; gridClass: string | undefined; update: UpdateFn }) {
  const providerLabel = WORKER_PROVIDER_LIST.find((p) => p.id === draft.providerId)?.label ?? draft.providerId;
  const launchMode = WORKER_LAUNCH_MODES.find((m) => m.id === draft.launchMode);
  const launchModeLabel = launchMode ? `${launchMode.label} — ${launchMode.hint}` : draft.launchMode;
  const permissionLabel = WORKER_PERMISSION_SCOPES.find((s) => s.id === draft.permissionScope)?.label ?? draft.permissionScope;
  const cleanupLabel = WORKER_CLEANUP_POLICIES.find((c) => c.id === draft.cleanupPolicy)?.label ?? draft.cleanupPolicy;
  return (
    <FormSection title="Runtime">
      <FormGrid className={gridClass}>
        <FormField id="worker-provider" label="Provider">
          <Select value={draft.providerId} onValueChange={(next) => { if (next) { update('providerId', next as WorkerDraft['providerId']); } }}>
            <SelectTrigger id="worker-provider" data-testid="worker-draft-provider" size="field" className="w-full">
              <span className="truncate">{providerLabel}</span>
            </SelectTrigger>
            <SelectContent>
              {WORKER_PROVIDER_LIST.map((p) => (<SelectItem key={p.id} value={p.id}>{p.label}</SelectItem>))}
            </SelectContent>
          </Select>
        </FormField>
        <FormField id="worker-launch-mode" label="Launch mode">
          <Select value={draft.launchMode} onValueChange={(next) => { if (next) { update('launchMode', next as WorkerDraft['launchMode']); } }}>
            <SelectTrigger id="worker-launch-mode" data-testid="worker-draft-launch-mode" size="field" className="w-full">
              <span className="truncate">{launchModeLabel}</span>
            </SelectTrigger>
            <SelectContent>
              {WORKER_LAUNCH_MODES.map((m) => (<SelectItem key={m.id} value={m.id}>{m.label} — {m.hint}</SelectItem>))}
            </SelectContent>
          </Select>
        </FormField>
      </FormGrid>
      <FormGrid className={gridClass}>
        <FormField id="worker-permission" label="Permission scope">
          <Select value={draft.permissionScope} onValueChange={(next) => { if (next) { update('permissionScope', next as WorkerDraft['permissionScope']); } }}>
            <SelectTrigger id="worker-permission" data-testid="worker-draft-permission" size="field" className="w-full">
              <span className="truncate">{permissionLabel}</span>
            </SelectTrigger>
            <SelectContent>
              {WORKER_PERMISSION_SCOPES.map((s) => (<SelectItem key={s.id} value={s.id}>{s.label}</SelectItem>))}
            </SelectContent>
          </Select>
        </FormField>
        <FormField id="worker-cleanup" label="Cleanup policy">
          <Select value={draft.cleanupPolicy} onValueChange={(next) => { if (next) { update('cleanupPolicy', next as WorkerDraft['cleanupPolicy']); } }}>
            <SelectTrigger id="worker-cleanup" data-testid="worker-draft-cleanup" size="field" className="w-full">
              <span className="truncate">{cleanupLabel}</span>
            </SelectTrigger>
            <SelectContent>
              {WORKER_CLEANUP_POLICIES.map((c) => (<SelectItem key={c.id} value={c.id}>{c.label}</SelectItem>))}
            </SelectContent>
          </Select>
        </FormField>
      </FormGrid>
      <FormGrid className={gridClass}>
        <FormField id="worker-timeout" label="Timeout (seconds)">
          <Input id="worker-timeout" type="number" data-testid="worker-draft-timeout" value={draft.defaultTimeoutSeconds} onChange={(e) => update('defaultTimeoutSeconds', Number(e.target.value))} min={30} max={86400} />
        </FormField>
        <FormField id="worker-sandbox" label="Sandbox profile (optional)">
          <Input id="worker-sandbox" data-testid="worker-draft-sandbox" value={draft.sandboxProfile} onChange={(e) => update('sandboxProfile', e.target.value)} placeholder="Operator catalog policy ref" />
        </FormField>
      </FormGrid>
    </FormSection>
  );
}

export function WorkerForm({
  initialDraft,
  agents,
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
}: WorkerFormProps) {
  const [draft, setDraft] = useState<WorkerDraft>(initialDraft);
  const [localError, setLocalError] = useState<string | null>(null);

  const update: UpdateFn = (key, value) => {
    setDraft((prev) => ({ ...prev, [key]: value }));
    setLocalError(null);
  };
  const setTargetKind = (kind: 'project' | 'direct') => {
    setDraft((prev) => ({
      ...prev,
      targetKind: kind,
      envKind: kind === 'direct' && prev.envKind === 'inherit_project' ? 'replace' : prev.envKind,
    }));
    setLocalError(null);
  };
  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    const validationError = validateWorkerDraft(draft);
    if (validationError) {
      setLocalError(validationError);
      return;
    }
    void onSubmit(draft);
  };

  const errorMessage = localError ?? serverError;
  const gridClass = isApp ? 'lg:grid-cols-1' : undefined;

  return (
    <form id={formId} data-testid="worker-form" onSubmit={handleSubmit}>
      <FormSurface>
        <FormSection title="Identity">
          <FormField id="worker-name" label="Name">
            <Input id="worker-name" data-testid="worker-draft-name" value={draft.name} onChange={(e) => update('name', e.target.value)} placeholder="PR Reviewer" />
          </FormField>
          <FormField id="worker-description" label="Description (optional)">
            <Input id="worker-description" data-testid="worker-draft-description" value={draft.description} onChange={(e) => update('description', e.target.value)} placeholder="Reusable review worker for backend changes" />
          </FormField>
        </FormSection>
        <WorkerTargetSection draft={draft} agents={agents} projects={projects} projectsLoading={projectsLoading} submitting={submitting} gridClass={gridClass} update={update} onSetTargetKind={setTargetKind} />
        <WorkerEnvSection draft={draft} update={update} />
        <WorkerRuntimeSection draft={draft} gridClass={gridClass} update={update} />
        <FormSection title="Base prompt" description={`Use ${WORK_PLACEHOLDER} (or {{work_ref}}, {{work_kind}}, {{title}}, {{repo}}, {{issue_number}}, {{work_id}}) for placement; otherwise a minimal Work reference block is appended automatically.`}>
          <FormField id="worker-base-prompt" label="Prompt template">
            <Textarea id="worker-base-prompt" data-testid="worker-draft-prompt" value={draft.basePrompt} onChange={(e) => update('basePrompt', e.target.value)} rows={6} />
          </FormField>
        </FormSection>
        {errorMessage ? <OperationError testId="worker-form-error">{errorMessage}</OperationError> : null}
        {!hideFooter ? (
          <OperationActions className="justify-end">
            <Button type="button" variant="outline" data-testid="worker-form-cancel" onClick={() => onCancel()}>Cancel</Button>
            <Button type="submit" data-testid="worker-form-submit" disabled={submitting}>{isEdit ? 'Save changes' : 'Create Worker'}</Button>
          </OperationActions>
        ) : null}
      </FormSurface>
    </form>
  );
}
