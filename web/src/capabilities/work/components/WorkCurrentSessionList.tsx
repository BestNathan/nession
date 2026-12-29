import { RefreshCw, Unlink } from 'lucide-react';
import type { Session } from '@/types';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { WorkRelationState, WorkSessionBinding } from '../WorkPlugin';
import { formatWorkRef, type WorkRef } from '../model/workRef';
import type { WorkSourceDetailResult } from '../model/types';
import { DegradedWorkRefCard } from './DegradedWorkRefCard';
import {
  WORK_CARD_CLASS,
  WORK_EMPTY_CLASS,
  WORK_ICON_SM,
  WORK_SELECT_TRIGGER_CLASS,
} from './workStyles';

export interface WorkCurrentSessionListProps {
  session: Session | null;
  bindings: readonly WorkSessionBinding[];
  resolvedByRef: Readonly<Record<string, WorkSourceDetailResult | undefined>>;
  loading: boolean;
  onRefresh: () => void;
  onSelect: (ref: WorkRef) => void;
  onUpdateRelationState: (binding: WorkSessionBinding, next: WorkRelationState) => Promise<void>;
  onUnbind: (bindingId: string) => Promise<void>;
}

const STATE_ORDER: Record<WorkRelationState, number> = {
  active: 0,
  queued: 1,
  done: 2,
};

function CurrentSessionBindingRow({
  binding,
  resolved,
  onRefresh,
  onSelect,
  onUpdateRelationState,
  onUnbind,
}: {
  binding: WorkSessionBinding;
  resolved: WorkSourceDetailResult | undefined;
  onRefresh: () => void;
  onSelect: (ref: WorkRef) => void;
  onUpdateRelationState: (binding: WorkSessionBinding, next: WorkRelationState) => Promise<void>;
  onUnbind: (bindingId: string) => Promise<void>;
}) {
  const ref: WorkRef = {
    work_ref_kind: binding.work_ref_kind,
    work_ref_key: binding.work_ref_key,
  };
  const refKey = formatWorkRef(ref);

  if (resolved?.kind === 'degraded') {
    return (
      <DegradedWorkRefCard
        workRef={ref}
        reasonCode={resolved.reasonCode}
        reasonMessage={resolved.reasonMessage}
        externalUrl={resolved.externalUrl}
        bindingId={binding.binding_id}
        relationState={binding.relation_state}
        onRetry={onRefresh}
        onUnbind={() => { void onUnbind(binding.binding_id); }}
      />
    );
  }
  if (resolved?.kind === 'error') {
    return (
      <DegradedWorkRefCard
        workRef={ref}
        reasonCode={resolved.error.code}
        reasonMessage={resolved.error.message}
        bindingId={binding.binding_id}
        relationState={binding.relation_state}
        onRetry={onRefresh}
        onUnbind={() => { void onUnbind(binding.binding_id); }}
      />
    );
  }

  const title = resolved?.kind === 'ok' ? resolved.item.title : refKey;
  return (
    <div
      data-work-ref={refKey}
      className={cn(WORK_CARD_CLASS, 'flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-3)]')}
    >
      <button
        type="button"
        onClick={() => onSelect(ref)}
        className="flex min-w-0 flex-1 flex-col gap-[var(--nession-shell-space-1)] text-left"
      >
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <span className={cn('text-foreground', chromeSansRole('primary'))}>{title}</span>
          <Badge variant="outline">{binding.work_ref_kind === 'native' ? 'Nession' : 'GitHub'}</Badge>
          <Badge variant="secondary">{binding.relation_state}</Badge>
        </div>
        <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
          {refKey}
          {binding.dispatch_meta
            ? ` · ${binding.dispatch_meta.provider_id} (${binding.dispatch_meta.operation_request_id})`
            : ''}
        </p>
      </button>
      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        <Select
          value={binding.relation_state}
          onValueChange={(value) => {
            if (value) {
              void onUpdateRelationState(binding, value as WorkRelationState);
            }
          }}
        >
          <SelectTrigger aria-label={`Relation state for ${refKey}`} className={WORK_SELECT_TRIGGER_CLASS}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="active">active</SelectItem>
            <SelectItem value="queued">queued</SelectItem>
            <SelectItem value="done">done</SelectItem>
          </SelectContent>
        </Select>
        <Button type="button" variant="ghost" size="sm" onClick={() => { void onUnbind(binding.binding_id); }}>
          <Unlink className={WORK_ICON_SM} aria-hidden />
          Unbind
        </Button>
      </div>
    </div>
  );
}

export function WorkCurrentSessionList({
  session,
  bindings,
  resolvedByRef,
  loading,
  onRefresh,
  onSelect,
  onUpdateRelationState,
  onUnbind,
}: WorkCurrentSessionListProps) {
  if (!session) {
    return (
      <div data-testid="current-session-bindings" className={WORK_EMPTY_CLASS}>
        <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
          Select a Session to inspect Works bound to it.
        </p>
      </div>
    );
  }
  const ordered = [...bindings].sort((a, b) => STATE_ORDER[a.relation_state] - STATE_ORDER[b.relation_state]);
  return (
    <div data-testid="current-session-bindings" className="flex flex-col gap-[var(--nession-shell-space-3)]">
      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
        <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
          <p className={cn('text-foreground', chromeSansRole('primary'))}>Bound to {session.session_name}</p>
          <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
            {session.agent_id}
            {session.instance_id ? ` · ${session.instance_id}` : ' · incarnation unknown'}
          </p>
        </div>
        <Button type="button" variant="outline" size="sm" onClick={() => onRefresh()}>
          <RefreshCw className={WORK_ICON_SM} aria-hidden />
          Refresh
        </Button>
      </div>
      {loading && ordered.length === 0 ? (
        <p className={cn('py-[var(--nession-shell-space-4)] text-center text-muted-foreground', chromeSansRole('caption'))}>
          Resolving current Session bindings…
        </p>
      ) : ordered.length === 0 ? (
        <div className={WORK_EMPTY_CLASS}>
          <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
            No Works are bound to this Session incarnation yet.
          </p>
        </div>
      ) : (
        <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
          {ordered.map((binding) => (
            <CurrentSessionBindingRow
              key={binding.binding_id}
              binding={binding}
              resolved={resolvedByRef[formatWorkRef({ work_ref_kind: binding.work_ref_kind, work_ref_key: binding.work_ref_key })]}
              onRefresh={onRefresh}
              onSelect={onSelect}
              onUpdateRelationState={onUpdateRelationState}
              onUnbind={onUnbind}
            />
          ))}
        </div>
      )}
    </div>
  );
}
