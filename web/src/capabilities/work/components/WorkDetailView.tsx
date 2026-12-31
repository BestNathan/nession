import { useState } from 'react';
import { ArrowLeft, ExternalLink, Pencil, RefreshCw, Trash2 } from 'lucide-react';
import type { Agent, Session } from '@/types';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Separator } from '@/components/ui/separator';
import { resolveProjectLabel } from '@/capabilities/project';
import type { Project } from '@/product/project/types';
import { Markdown } from '@/shared/markdown';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { WorkDispatchMeta, WorkRelationState, WorkSessionBinding } from '../WorkPlugin';
import { formatWorkRef, formatWorkRefShortLabel, type WorkRef } from '../model/workRef';
import type {
  WorkItemDetail,
  WorkRuntimeBridge,
  WorkSourceCapabilities,
  WorkSourceDetailResult,
} from '../model/types';
import { DegradedWorkRefCard } from './DegradedWorkRefCard';
import { WorkBindingsSection } from './WorkBindingsSection';
import type { WorkDispatchPanelMode } from './WorkDispatchPanel';
import {
  WORK_CARD_CLASS,
  WORK_ERROR_BOX_CLASS,
  WORK_EXTERNAL_LINK_CLASS,
  WORK_ICON_SM,
} from './workStyles';

export interface WorkDetailViewProps {
  workRef: WorkRef;
  capabilities: WorkSourceCapabilities;
  detail: WorkSourceDetailResult | null;
  loading: boolean;
  bindings: readonly WorkSessionBinding[];
  sessions: readonly Session[];
  agents: readonly Agent[];
  projects?: readonly Project[];
  activeSession: Session | null;
  runtime: WorkRuntimeBridge | undefined;
  isApp: boolean;
  panelMode: WorkDispatchPanelMode | null;
  onPanelModeChange: (mode: WorkDispatchPanelMode | null) => void;
  onBack: () => void;
  onRefresh: () => void;
  onEdit: () => void;
  onDeleteConfirm: () => Promise<void>;
  onBindExisting: (params: {
    session: Session;
    relationState: WorkRelationState;
  }) => Promise<{ ok: boolean; message: string }>;
  onCreateAndBindSession: (params: {
    agentId: string;
    name: string;
    workingDir?: string;
  }) => Promise<{ ok: boolean; message: string }>;
  onDispatchComplete: (params: {
    session: Session;
    meta: WorkDispatchMeta;
    outcomeLabel: string;
  }) => Promise<void>;
  onUpdateRelationState: (binding: WorkSessionBinding, next: WorkRelationState) => Promise<void>;
  onUnbind: (bindingId: string) => Promise<void>;
  onOpenSession?: (session: Session) => void;
}

function WorkDetailHeader({
  canonical,
  capabilities,
  item,
  isApp,
  onBack,
  onRefresh,
  onEdit,
  onAskDelete,
}: {
  canonical: string;
  capabilities: WorkSourceCapabilities;
  item: WorkItemDetail | null;
  isApp: boolean;
  onBack: () => void;
  onRefresh: () => void;
  onEdit: () => void;
  onAskDelete: () => void;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        {!isApp ? (
          <Button type="button" variant="ghost" size="sm" onClick={() => onBack()}>
            <ArrowLeft className={WORK_ICON_SM} aria-hidden />
            Back to Work
          </Button>
        ) : null}
        <Badge variant={capabilities.isExternal ? 'outline' : 'secondary'}>
          {capabilities.isExternal ? 'Read-only reference' : 'Editable'}
        </Badge>
        <span className={cn('text-muted-foreground', chromeSansRole('metadata'))}>{canonical}</span>
      </div>
      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        {capabilities.canRefresh ? (
          <Button type="button" variant="outline" size="sm" onClick={() => onRefresh()}>
            <RefreshCw className={WORK_ICON_SM} aria-hidden />
            Refresh
          </Button>
        ) : null}
        {item?.externalUrl ? (
          <a
            href={item.externalUrl}
            target="_blank"
            rel="noreferrer noopener"
            className={cn(WORK_EXTERNAL_LINK_CLASS, chromeSansRole('caption'))}
          >
            <ExternalLink className={WORK_ICON_SM} aria-hidden />
            Open on GitHub
          </a>
        ) : null}
        {capabilities.canEdit && item ? (
          <Button type="button" variant="outline" size="sm" data-testid="work-edit-button" onClick={() => onEdit()}>
            <Pencil className={WORK_ICON_SM} aria-hidden />
            Edit
          </Button>
        ) : null}
        {capabilities.canDelete && item ? (
          <Button type="button" variant="destructive" size="sm" data-testid="work-delete-button" onClick={() => onAskDelete()}>
            <Trash2 className={WORK_ICON_SM} aria-hidden />
            Delete
          </Button>
        ) : null}
      </div>
    </div>
  );
}

function WorkDetailBody({
  workRef,
  capabilities,
  detail,
  loading,
  projects,
  onRefresh,
}: {
  workRef: WorkRef;
  capabilities: WorkSourceCapabilities;
  detail: WorkSourceDetailResult | null;
  loading: boolean;
  projects?: readonly Project[];
  onRefresh: () => void;
}) {
  if (loading && !detail) {
    return (
      <p className={cn('py-[var(--nession-shell-space-4)] text-center text-muted-foreground', chromeSansRole('caption'))}>
        Loading Work details…
      </p>
    );
  }
  if (detail?.kind === 'degraded') {
    return (
      <DegradedWorkRefCard
        workRef={workRef}
        reasonCode={detail.reasonCode}
        reasonMessage={detail.reasonMessage}
        externalUrl={detail.externalUrl}
        onRetry={onRefresh}
      />
    );
  }
  if (detail?.kind === 'error') {
    return (
      <DegradedWorkRefCard
        workRef={workRef}
        reasonCode={detail.error.code}
        reasonMessage={detail.error.message}
        onRetry={onRefresh}
      />
    );
  }
  if (detail?.kind !== 'ok') {
    return null;
  }
  const { item } = detail;
  return (
    <div className={cn(WORK_CARD_CLASS, 'flex flex-col gap-[var(--nession-shell-space-3)]')}>
      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        <h2 className={cn('text-foreground', chromeSansRole('title'))}>{item.title}</h2>
        <Badge variant="outline">{item.status}</Badge>
        {item.projectId ? (
          <Badge variant="secondary">
            {resolveProjectLabel(item.projectId, projects)}
          </Badge>
        ) : null}
        {item.labels?.map((label) => (
          <Badge key={label} variant="secondary">{label}</Badge>
        ))}
      </div>
      <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
        {item.author ? `Author: ${item.author}` : 'Source: Nession'}
        {item.updatedAt ? ` · Updated ${item.updatedAt}` : ''}
      </p>
      {item.description ? (
        capabilities.isExternal ? (
          <div className="min-w-0">
            <Markdown>{item.description}</Markdown>
          </div>
        ) : (
          <p className={cn('whitespace-pre-wrap text-foreground', chromeSansRole('caption'))}>{item.description}</p>
        )
      ) : (
        <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>No description provided.</p>
      )}
    </div>
  );
}

export function WorkDetailView(props: WorkDetailViewProps) {
  const { workRef, capabilities, detail, loading, bindings, isApp, onBack, onRefresh, onEdit, onDeleteConfirm } = props;
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleting, setDeleting] = useState(false);

  const canonical = formatWorkRef(workRef);
  const item = detail?.kind === 'ok' ? detail.item : null;
  const displayTitle = item?.title ?? formatWorkRefShortLabel(workRef);

  const handleDelete = async () => {
    setDeleting(true);
    await onDeleteConfirm();
    setDeleting(false);
    setConfirmDelete(false);
  };

  return (
    <div data-testid="work-detail-view" data-work-ref={canonical} className="flex flex-col gap-[var(--nession-shell-space-4)]">
      <WorkDetailHeader
        canonical={canonical}
        capabilities={capabilities}
        item={item}
        isApp={isApp}
        onBack={onBack}
        onRefresh={onRefresh}
        onEdit={onEdit}
        onAskDelete={() => setConfirmDelete(true)}
      />
      {confirmDelete ? (
        <div
          data-testid="work-delete-confirm"
          className={cn(WORK_ERROR_BOX_CLASS, 'flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]')}
        >
          <p className={cn('text-destructive', chromeSansRole('caption'))}>
            Delete <strong>{canonical}</strong>? Its {bindings.length} binding(s) will be removed; bound Sessions remain running.
          </p>
          <div className="flex items-center gap-[var(--nession-shell-space-2)]">
            <Button type="button" variant="outline" size="sm" disabled={deleting} onClick={() => setConfirmDelete(false)}>
              Cancel
            </Button>
            <Button type="button" variant="destructive" size="sm" disabled={deleting} data-testid="work-confirm-delete-button" onClick={() => { void handleDelete(); }}>
              {deleting ? 'Deleting…' : 'Confirm delete'}
            </Button>
          </div>
        </div>
      ) : null}
      <WorkDetailBody workRef={workRef} capabilities={capabilities} detail={detail} loading={loading} projects={props.projects} onRefresh={onRefresh} />
      <Separator />
      <WorkBindingsSection
        workRef={workRef}
        workTitle={displayTitle}
        workDescription={item?.description ?? null}
        bindings={bindings}
        sessions={props.sessions}
        agents={props.agents}
        activeSession={props.activeSession}
        runtime={props.runtime}
        panelMode={props.panelMode}
        onPanelModeChange={props.onPanelModeChange}
        onBindExisting={props.onBindExisting}
        onCreateAndBindSession={props.onCreateAndBindSession}
        onDispatchComplete={props.onDispatchComplete}
        onUpdateRelationState={props.onUpdateRelationState}
        onUnbind={props.onUnbind}
        onOpenSession={props.onOpenSession}
        onWorkerLaunched={props.onRefresh}
      />
    </div>
  );
}
