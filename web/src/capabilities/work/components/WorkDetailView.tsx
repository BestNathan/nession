import { useEffect, useState } from 'react';
import { ArrowLeft, ChevronDown, ChevronRight, ExternalLink, Pencil, RefreshCw, Trash2 } from 'lucide-react';
import type { Session } from '@/types';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible';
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
  onDispatchComplete: (params: {
    session: Session;
    meta: WorkDispatchMeta;
    outcomeLabel: string;
  }) => Promise<void>;
  onUpdateRelationState: (binding: WorkSessionBinding, next: WorkRelationState) => Promise<void>;
  onUnbind: (bindingId: string) => Promise<void>;
  onOpenSession?: (session: Session) => void;
}

function summarizeBodyMeta(description: string): { summary: string; lengthCue: string } {
  const lines = description.split(/\r?\n/);
  const summary = lines
    .map((line) => line.replace(/^#+\s*/, '').trim())
    .filter(Boolean)
    .slice(0, 2)
    .join(' ');
  const charCount = description.length;
  const lineCount = lines.length;
  const lengthCue = lineCount > 1 ? `${lineCount} lines · ${charCount} chars` : `${charCount} chars`;
  return { summary, lengthCue };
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

function WorkDescriptionCollapsible({
  description,
  isExternal,
  expanded,
  onExpandedChange,
}: {
  description: string | null;
  isExternal: boolean;
  expanded: boolean;
  onExpandedChange: (open: boolean) => void;
}) {
  if (!description) {
    return <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>No description provided.</p>;
  }
  const bodyMeta = summarizeBodyMeta(description);
  return (
    <Collapsible open={expanded} onOpenChange={onExpandedChange}>
      <CollapsibleTrigger
        type="button"
        data-testid="work-body-toggle"
        aria-expanded={expanded}
        className="flex w-full items-center justify-between gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] border border-border bg-background/60 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)] text-left transition-colors hover:bg-muted/50 focus-visible:outline-solid focus-visible:outline-[length:var(--nession-focus-ring-width)] focus-visible:outline-ring"
      >
        <span className="flex min-w-0 items-center gap-[var(--nession-shell-space-2)]">
          {expanded ? (
            <ChevronDown className={cn(WORK_ICON_SM, 'text-muted-foreground')} aria-hidden />
          ) : (
            <ChevronRight className={cn(WORK_ICON_SM, 'text-muted-foreground')} aria-hidden />
          )}
          <span className={cn('shrink-0 text-foreground', chromeSansRole('caption'))}>
            Description
          </span>
          <span className={cn('shrink-0 text-muted-foreground', chromeSansRole('metadata'))}>
            {bodyMeta.lengthCue}
          </span>
        </span>
        <span className={cn('shrink-0 text-muted-foreground', chromeSansRole('metadata'))}>
          {expanded ? 'Collapse' : 'Expand'}
        </span>
      </CollapsibleTrigger>
      {!expanded ? (
        <p
          data-testid="work-body-summary"
          className={cn('mt-[var(--nession-shell-space-2)] line-clamp-2 text-muted-foreground', chromeSansRole('caption'))}
        >
          {bodyMeta.summary}
        </p>
      ) : null}
      <CollapsibleContent
        data-testid="work-body-content"
        className="pt-[var(--nession-shell-space-3)]"
      >
        {isExternal ? (
          <div className="min-w-0">
            <Markdown>{description}</Markdown>
          </div>
        ) : (
          <p className={cn('whitespace-pre-wrap text-foreground', chromeSansRole('caption'))}>{description}</p>
        )}
      </CollapsibleContent>
    </Collapsible>
  );
}

function WorkDetailBody({
  workRef,
  capabilities,
  detail,
  loading,
  projects,
  bodyExpanded,
  onBodyExpandedChange,
  onRefresh,
}: {
  workRef: WorkRef;
  capabilities: WorkSourceCapabilities;
  detail: WorkSourceDetailResult | null;
  loading: boolean;
  projects?: readonly Project[];
  bodyExpanded: boolean;
  onBodyExpandedChange: (open: boolean) => void;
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
  const description = item.description?.trim() ? item.description : null;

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
      <WorkDescriptionCollapsible
        description={description}
        isExternal={capabilities.isExternal}
        expanded={bodyExpanded}
        onExpandedChange={onBodyExpandedChange}
      />
    </div>
  );
}

export function WorkDetailView(props: WorkDetailViewProps) {
  const { workRef, capabilities, detail, loading, bindings, isApp, onBack, onRefresh, onEdit, onDeleteConfirm } = props;
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [bodyExpanded, setBodyExpanded] = useState(false);

  const canonical = formatWorkRef(workRef);
  useEffect(() => {
    setBodyExpanded(false);
  }, [canonical]);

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
      <WorkDetailBody
        workRef={workRef}
        capabilities={capabilities}
        detail={detail}
        loading={loading}
        projects={props.projects}
        bodyExpanded={bodyExpanded}
        onBodyExpandedChange={setBodyExpanded}
        onRefresh={onRefresh}
      />
      <Separator />
      <WorkBindingsSection
        workRef={workRef}
        workTitle={displayTitle}
        workDescription={item?.description ?? null}
        bindings={bindings}
        sessions={props.sessions}
        activeSession={props.activeSession}
        runtime={props.runtime}
        panelMode={props.panelMode}
        onPanelModeChange={props.onPanelModeChange}
        onBindExisting={props.onBindExisting}
        onDispatchComplete={props.onDispatchComplete}
        onUpdateRelationState={props.onUpdateRelationState}
        onUnbind={props.onUnbind}
        onOpenSession={props.onOpenSession}
        onWorkerLaunched={props.onRefresh}
      />
    </div>
  );
}
