import { ExternalLink, Link2, Plus, Sparkles, Unlink } from 'lucide-react';
import type { Agent, Session } from '@/types';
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
import type { WorkDispatchMeta, WorkRelationState, WorkSessionBinding } from '../WorkPlugin';
import type { WorkRef } from '../model/workRef';
import type { WorkRuntimeBridge } from '../model/types';
import { WorkDispatchPanel, type WorkDispatchPanelMode } from './WorkDispatchPanel';
import { WorkerDispatchTrigger } from '@/capabilities/workers';
import {
  WORK_CARD_CLASS,
  WORK_EMPTY_CLASS,
  WORK_ICON_SM,
  WORK_SELECT_TRIGGER_CLASS,
} from './workStyles';

export interface WorkBindingsSectionProps {
  workRef: WorkRef;
  workTitle: string;
  workDescription?: string | null;
  bindings: readonly WorkSessionBinding[];
  sessions: readonly Session[];
  agents: readonly Agent[];
  activeSession: Session | null;
  runtime: WorkRuntimeBridge | undefined;
  panelMode: WorkDispatchPanelMode | null;
  onPanelModeChange: (mode: WorkDispatchPanelMode | null) => void;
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
  onWorkerLaunched?: () => void;
}

function AssociatedSessionRow({
  binding,
  liveSession,
  onUpdateRelationState,
  onUnbind,
  onOpenSession,
}: {
  binding: WorkSessionBinding;
  liveSession: Session | undefined;
  onUpdateRelationState: (binding: WorkSessionBinding, next: WorkRelationState) => Promise<void>;
  onUnbind: (bindingId: string) => Promise<void>;
  onOpenSession?: (session: Session) => void;
  onWorkerLaunched?: () => void;
}) {
  return (
    <div
      data-testid={`work-binding-row-${binding.binding_id}`}
      className={cn(WORK_CARD_CLASS, 'flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-3)]')}
    >
      <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <span className={cn('truncate text-foreground', chromeSansRole('primary'))}>
            {liveSession?.session_name ?? binding.session_id}
          </span>
          <Badge variant={liveSession ? 'default' : 'outline'}>
            {liveSession ? 'online' : 'exited'}
          </Badge>
          <span className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
            {binding.agent_id} · {binding.instance_id}
          </span>
        </div>
        {binding.dispatch_meta ? (
          <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
            Dispatched via {binding.dispatch_meta.provider_id} · {binding.dispatch_meta.operation_request_id}
          </p>
        ) : null}
      </div>
      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        <Select
          value={binding.relation_state}
          onValueChange={(value) => {
            if (value) {
              void onUpdateRelationState(binding, value as WorkRelationState);
            }
          }}
        >
          <SelectTrigger
            aria-label={`Relation state for ${binding.session_id}`}
            data-testid={`work-binding-state-${binding.binding_id}`}
            className={WORK_SELECT_TRIGGER_CLASS}
          >
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="active">active</SelectItem>
            <SelectItem value="queued">queued</SelectItem>
            <SelectItem value="done">done</SelectItem>
          </SelectContent>
        </Select>
        {liveSession && onOpenSession ? (
          <Button type="button" variant="outline" size="sm" onClick={() => onOpenSession(liveSession)}>
            <ExternalLink className={WORK_ICON_SM} aria-hidden />
            Open
          </Button>
        ) : null}
        <Button
          type="button"
          variant="ghost"
          size="sm"
          aria-label={`Unbind ${binding.session_id}`}
          data-testid={`work-binding-unbind-${binding.binding_id}`}
          onClick={() => { void onUnbind(binding.binding_id); }}
        >
          <Unlink className={WORK_ICON_SM} aria-hidden />
          Unbind
        </Button>
      </div>
    </div>
  );
}

export function WorkBindingsSection(props: WorkBindingsSectionProps) {
  const {
    workRef, workTitle, workDescription, bindings, sessions, agents, activeSession,
    runtime, panelMode, onPanelModeChange, onBindExisting, onCreateAndBindSession,
    onDispatchComplete, onUpdateRelationState, onUnbind, onOpenSession, onWorkerLaunched,
  } = props;
  return (
    <section className="flex flex-col gap-[var(--nession-shell-space-3)]" aria-label="Associated Sessions">
      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
        <h3 className={cn('text-foreground', chromeSansRole('title'))}>
          Associated Sessions ({bindings.length})
        </h3>
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <Button type="button" variant="outline" size="sm" data-testid="work-action-bind" onClick={() => onPanelModeChange(panelMode === 'bind' ? null : 'bind')}>
            <Link2 className={WORK_ICON_SM} aria-hidden />
            Bind Session
          </Button>
          <Button type="button" variant="outline" size="sm" data-testid="work-action-new-session" onClick={() => onPanelModeChange(panelMode === 'new-session' ? null : 'new-session')}>
            <Plus className={WORK_ICON_SM} aria-hidden />
            New Session
          </Button>
          <WorkerDispatchTrigger
            work={{
              workRef: {
                kind: workRef.work_ref_kind,
                ref_key: workRef.work_ref_key,
              },
              title: workTitle,
              summary: workDescription ? workDescription.slice(0, 240) : undefined,
            }}
            sourceSessionId={activeSession?.session_id}
            onLaunched={() => {
              onWorkerLaunched?.();
            }}
          />
          <Button type="button" variant="default" size="sm" data-testid="work-action-dispatch" onClick={() => onPanelModeChange(panelMode === 'dispatch' ? null : 'dispatch')}>
            <Sparkles className={WORK_ICON_SM} aria-hidden />
            Dispatch Agent
          </Button>
        </div>
      </div>

      {panelMode ? (
        <WorkDispatchPanel
          mode={panelMode}
          workRef={workRef}
          workTitle={workTitle}
          workDescription={workDescription}
          agents={agents}
          sessions={sessions}
          defaultSessionId={activeSession?.session_id}
          defaultAgentId={activeSession?.agent_id}
          runtime={runtime}
          onBindExisting={onBindExisting}
          onCreateAndBindSession={onCreateAndBindSession}
          onDispatchComplete={onDispatchComplete}
          onClose={() => onPanelModeChange(null)}
        />
      ) : null}

      {bindings.length === 0 ? (
        <p className={cn(WORK_EMPTY_CLASS, 'text-muted-foreground', chromeSansRole('caption'))}>
          No Sessions are bound to this Work yet. Bind an existing Session, create a new one, or dispatch to a Coding Agent.
        </p>
      ) : (
        <div className="flex flex-col gap-[var(--nession-shell-space-2)]" data-testid="work-associated-sessions">
          {bindings.map((binding) => (
            <AssociatedSessionRow
              key={binding.binding_id}
              binding={binding}
              liveSession={sessions.find(
                (s) =>
                  s.agent_id === binding.agent_id
                  && s.session_id === binding.session_id
                  && (!s.instance_id || s.instance_id === binding.instance_id),
              )}
              onUpdateRelationState={onUpdateRelationState}
              onUnbind={onUnbind}
              onOpenSession={onOpenSession}
            />
          ))}
        </div>
      )}
    </section>
  );
}
