import { ArrowLeft, Pencil, Play, Trash2 } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import {
  DetailFact,
  DetailFacts,
  DetailHeader,
  DetailNote,
  DetailSection,
  DetailSurface,
} from '@/components/ui/resource-detail';
import type { Project } from '@/product/project/types';
import { cn } from '@/shared/lib/utils';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type { WorkerDefinition } from '../WorkerPlugin';
import {
  formatLaunchModeLabel,
  formatProviderLabel,
  formatWorkerEnvLabel,
  formatWorkerTargetLabel,
} from '../model';

export interface WorkerDetailViewProps {
  worker: WorkerDefinition;
  projects?: readonly Project[];
  isApp: boolean;
  mutating: boolean;
  actionError: string | null;
  onBack: () => void;
  onEdit: () => void;
  onRun: () => void;
  onDelete: () => void;
}

export function WorkerDetailView({
  worker,
  projects,
  isApp,
  mutating,
  actionError,
  onBack,
  onEdit,
  onRun,
  onDelete,
}: WorkerDetailViewProps) {
  return (
    <DetailSurface data-testid="worker-detail-view">
      {!isApp ? (
        <div>
          <Button variant="ghost" size="sm" data-testid="worker-back-button" onClick={() => onBack()}>
            <ArrowLeft aria-hidden className="size-[length:var(--nession-icon-sm)]" />
            All Workers
          </Button>
        </div>
      ) : null}

      <DetailHeader
        eyebrow="Worker template"
        title={worker.name}
        titleTestId="worker-detail-title"
        badges={
          <>
            <Badge variant="outline" className={chromeMonoRole('metadata')}>
              r{worker.revision}
            </Badge>
            <Badge variant="secondary">
              {worker.target.kind === 'project' ? 'Project' : 'Direct'}
            </Badge>
          </>
        }
        meta={<span className={chromeMonoRole('metadata')}>{worker.worker_id}</span>}
        description={worker.description || undefined}
      >
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <Button size="sm" data-testid="worker-run-button" disabled={mutating} onClick={() => onRun()}>
            <Play aria-hidden className="size-[length:var(--nession-icon-sm)]" />
            Run Worker
          </Button>
          <Button size="sm" variant="outline" data-testid="worker-edit-button" disabled={mutating} onClick={() => onEdit()}>
            <Pencil aria-hidden className="size-[length:var(--nession-icon-sm)]" />
            Edit
          </Button>
          <Button size="sm" variant="outline" data-testid="worker-delete-button" disabled={mutating} onClick={() => onDelete()}>
            <Trash2 aria-hidden className="size-[length:var(--nession-icon-sm)]" />
            Delete
          </Button>
        </div>
      </DetailHeader>

      {actionError ? (
        <p
          role="alert"
          data-testid="worker-detail-error"
          className={cn(
            'rounded-[var(--nession-radius-surface)] bg-destructive/10 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)] text-destructive',
            chromeSansRole('caption'),
          )}
        >
          {actionError}
        </p>
      ) : null}

      <DetailSection title="Execution configuration">
        <DetailFacts className="grid grid-cols-1 gap-[var(--nession-shell-space-3)] sm:grid-cols-2">
          <DetailFact label="Target" mono>
            {formatWorkerTargetLabel(worker.target, projects)}
          </DetailFact>
          <DetailFact label="ENV selection (#170)">
            {formatWorkerEnvLabel(worker.env_selection)}
          </DetailFact>
          <DetailFact label="Provider">{formatProviderLabel(worker.provider_id)}</DetailFact>
          <DetailFact label="Launch mode">{formatLaunchModeLabel(worker.launch_mode)}</DetailFact>
          <DetailFact label="Permission scope">
            {worker.permission_scope === 'workspace_write' ? 'Workspace write' : 'Read-only'}
          </DetailFact>
          <DetailFact label="Cleanup policy">
            {worker.cleanup_policy === 'retain_always' ? 'Retain always' : 'Reclaim on success'}
          </DetailFact>
          <DetailFact label="Sandbox profile" mono={Boolean(worker.sandbox_profile)}>
            {worker.sandbox_profile ?? 'Project default / Native'}
          </DetailFact>
          <DetailFact label="Default timeout" mono>
            {`${worker.default_timeout_seconds}s`}
          </DetailFact>
        </DetailFacts>
        <DetailNote>
          Model selection, account selection, and API credentials are owned solely by #170 ENV profiles and are never stored on the Worker definition.
        </DetailNote>
      </DetailSection>

      <DetailSection title="Base prompt">
        <DetailNote>
          When launched with a Work reference, {'{{work}}'} is replaced with a minimal reference block (never full body text) or appended automatically when omitted.
        </DetailNote>
        <pre
          data-testid="worker-detail-prompt"
          className={cn(
            'overflow-x-auto whitespace-pre-wrap rounded-[var(--nession-radius-surface)] border border-border bg-muted/30 p-[var(--nession-shell-space-3)] text-foreground',
            chromeMonoRole('metadata'),
          )}
        >
          {worker.base_prompt}
        </pre>
      </DetailSection>
    </DetailSurface>
  );
}
