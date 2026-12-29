import { useCallback, useEffect, useMemo, useState } from 'react';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { WorkspaceContext, WorkspaceDepthControl } from '@/app/workspace/workspaceContext';
import type { TimerSummary, WorkerDefinition } from '../TimerPlugin';
import { useTimers } from '../hooks/useTimers';
import {
  createDefaultTimerDraft,
  draftFromDefinition,
  filterTimers,
  type TimerDraft,
  type TimerFilterMode,
} from '../model';
import { TimerDetailView } from './TimerDetailView';
import { TimerForm } from './TimerForm';
import { TimerListView } from './TimerListView';

type TimerScreen = 'list' | 'detail' | 'create' | 'edit' | 'confirm-delete';

export interface TimersWorkspaceProps {
  ctx: WorkspaceContext;
  depth?: WorkspaceDepthControl;
}

function screenTitle(screen: TimerScreen): string {
  if (screen === 'create') {
    return 'New Timer';
  }
  if (screen === 'edit') {
    return 'Edit Timer';
  }
  if (screen === 'confirm-delete') {
    return 'Delete Timer';
  }
  return 'Timer details';
}

function ConfirmDeleteBody({
  summary,
  isApp,
  mutating,
  onCancel,
  onConfirm,
}: {
  summary: TimerSummary;
  isApp: boolean;
  mutating: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  return (
    <div data-testid="timer-delete-confirm" className="flex flex-col gap-[var(--nession-shell-space-4)]">
      <p className={cn('text-foreground', chromeSansRole('caption'))}>
        Delete <strong>{summary.timer.name}</strong>? The Server will commit a durable deletion tombstone and advance epoch.
      </p>
      <div className="flex justify-end gap-[var(--nession-shell-space-2)]">
        {!isApp ? <Button type="button" variant="outline" size="sm" onClick={() => onCancel()}>Cancel</Button> : null}
        <Button type="button" variant="destructive" size="sm" disabled={mutating} data-testid="timer-confirm-delete-button" onClick={() => onConfirm()}>
          Delete Timer
        </Button>
      </div>
    </div>
  );
}

function useTimerAppDepth(
  isApp: boolean,
  screen: TimerScreen,
  leave: () => void,
  depth?: WorkspaceDepthControl,
) {
  useEffect(() => {
    if (!isApp || !depth) {
      return undefined;
    }
    if (screen === 'list') {
      depth.setPush(null);
      return undefined;
    }
    depth.setPush({ title: screenTitle(screen), onLeave: leave });
    return () => {
      depth.setPush(null);
    };
  }, [depth, isApp, leave, screen]);
}

function TimerWebDialog({
  screen,
  summary,
  initialDraft,
  agents,
  workers,
  mutating,
  formError,
  onSubmit,
  onLeave,
  onConfirmDelete,
}: {
  screen: TimerScreen;
  summary: TimerSummary | null;
  initialDraft: TimerDraft;
  agents: WorkspaceContext['agents'];
  workers: readonly WorkerDefinition[];
  mutating: boolean;
  formError: string | null;
  onSubmit: (draft: TimerDraft) => Promise<void>;
  onLeave: () => void;
  onConfirmDelete: () => void;
}) {
  return (
    <Dialog open onOpenChange={(open) => { if (!open) { onLeave(); } }}>
      <DialogContent data-testid="timer-dialog" className="flex max-h-full max-w-2xl flex-col overflow-hidden">
        <DialogHeader><DialogTitle>{screenTitle(screen)}</DialogTitle></DialogHeader>
        {screen === 'confirm-delete' && summary ? (
          <ConfirmDeleteBody summary={summary} isApp={false} mutating={mutating} onCancel={onLeave} onConfirm={onConfirmDelete} />
        ) : (
          <TimerForm
            initialDraft={initialDraft}
            agents={agents}
            workers={workers}
            isEdit={screen === 'edit'}
            isApp={false}
            submitting={mutating}
            serverError={formError}
            onSubmit={onSubmit}
            onCancel={onLeave}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

export function TimersWorkspace({ ctx, depth }: TimersWorkspaceProps) {
  const isApp = ctx.experience === 'app';
  const api = useTimers();
  const [screen, setScreen] = useState<TimerScreen>('list');
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [search, setSearch] = useState('');
  const [filter, setFilter] = useState<TimerFilterMode>('all');
  const [formError, setFormError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const isAgentOnline = useCallback((id: string) => ctx.agents.find((a) => a.agent_id === id)?.status === 'online', [ctx.agents]);
  const filtered = useMemo(() => filterTimers(api.timers, search, filter, isAgentOnline), [api.timers, filter, isAgentOnline, search]);
  const selectedSummary = useMemo(() => api.timers.find((t) => t.timer.timer_id === selectedId) ?? null, [api.timers, selectedId]);
  const { loadRuns } = api;
  useEffect(() => { if (screen === 'detail' && selectedId) { void loadRuns(selectedId); } }, [loadRuns, screen, selectedId]);

  const leave = useCallback(() => {
    setFormError(null);
    setActionError(null);
    setScreen(screen === 'edit' || screen === 'confirm-delete' ? 'detail' : 'list');
  }, [screen]);
  useTimerAppDepth(isApp, screen, leave, depth);

  const initialDraft = useMemo(() => (
    screen === 'edit' && selectedSummary
      ? draftFromDefinition(selectedSummary.timer)
      : createDefaultTimerDraft({
          agentId: ctx.agent?.agent_id ?? ctx.agents[0]?.agent_id,
          projectId: ctx.focusedProject?.status === 'ready' ? ctx.focusedProject.projectId : undefined,
          sessionName: ctx.session?.session_name,
          instanceId: ctx.session?.instance_id ?? undefined,
          defaultWorkerId: api.workers[0]?.worker_id,
        })
  ), [api.workers, ctx.agent?.agent_id, ctx.agents, ctx.focusedProject, ctx.session?.instance_id, ctx.session?.session_name, screen, selectedSummary]);

  const handleSubmit = async (draft: TimerDraft) => {
    setFormError(null);
    const res = screen === 'edit' && selectedSummary
      ? await api.updateTimer(selectedSummary.timer.timer_id, selectedSummary.timer.revision, draft)
      : await api.createTimer(draft);
    if (!res.ok) { setFormError(res.error ?? 'Failed to save Timer'); return; }
    if (screen !== 'edit') { setSelectedId((res as { timerId?: string }).timerId ?? null); }
    setScreen(screen === 'edit' || (res as { timerId?: string }).timerId ? 'detail' : 'list');
  };

  const confirmDelete = () => {
    if (!selectedSummary) { return; }
    void api.deleteTimer(selectedSummary.timer.timer_id, selectedSummary.timer.revision).then((res) => {
      if (res.ok) { setSelectedId(null); setScreen('list'); } else { setActionError(res.error ?? 'Failed to delete Timer'); setScreen('detail'); }
    });
  };
  const runAction = (p: Promise<{ ok: boolean; error?: string }>, fallback: string) => {
    setActionError(null);
    void p.then((res) => { if (!res.ok) { setActionError(res.error ?? fallback); } });
  };
  const isDialogWeb = !isApp && (screen === 'create' || screen === 'edit' || screen === 'confirm-delete');
  const showDetail = Boolean(selectedSummary) && (screen === 'detail' || (isDialogWeb && screen !== 'create'));

  return (
    <div data-testid="timers-workspace" className="flex min-w-0 flex-col gap-[var(--nession-shell-space-4)] p-[var(--nession-shell-space-4)]">
      {isApp && (screen === 'create' || screen === 'edit') ? (
        <TimerForm
          initialDraft={initialDraft}
          agents={ctx.agents}
          workers={api.workers}
          isEdit={screen === 'edit'}
          isApp
          submitting={api.mutating}
          serverError={formError}
          onSubmit={handleSubmit}
          onCancel={leave}
        />
      ) : isApp && screen === 'confirm-delete' && selectedSummary ? (
        <ConfirmDeleteBody summary={selectedSummary} isApp mutating={api.mutating} onCancel={leave} onConfirm={confirmDelete} />
      ) : showDetail && selectedSummary ? (
        <TimerDetailView
          summary={selectedSummary}
          runs={api.runsByTimer[selectedSummary.timer.timer_id] ?? []}
          runsLoading={api.runsLoading}
          isApp={isApp}
          agentOnline={selectedSummary.assignment ? isAgentOnline(selectedSummary.assignment.agent_id) : false}
          mutating={api.mutating}
          actionError={actionError}
          onBack={() => { setActionError(null); setScreen('list'); }}
          onEdit={() => { setFormError(null); setScreen('edit'); }}
          onToggleEnabled={() => runAction(selectedSummary.timer.enabled ? api.pauseTimer(selectedSummary.timer.timer_id, selectedSummary.timer.revision) : api.resumeTimer(selectedSummary.timer.timer_id, selectedSummary.timer.revision), 'Toggle failed')}
          onRunNow={() => runAction(api.triggerNow(selectedSummary.timer.timer_id), 'Manual run failed')}
          onDelete={() => setScreen('confirm-delete')}
          onCancelRun={(runId) => runAction(api.cancelRun(selectedSummary.timer.timer_id, runId), 'Cancel failed')}
          onKeepSession={(runId) => runAction(api.keepSession(selectedSummary.timer.timer_id, runId), 'Keep Session failed')}
        />
      ) : (
        <TimerListView
          timers={filtered}
          loading={api.loading}
          error={api.error}
          search={search}
          filter={filter}
          onSearchChange={setSearch}
          onFilterChange={setFilter}
          onSelect={(id) => { setSelectedId(id); setActionError(null); setScreen('detail'); }}
          onCreate={() => { setFormError(null); setScreen('create'); }}
          isAgentOnline={isAgentOnline}
        />
      )}
      {isDialogWeb ? (
        <TimerWebDialog
          screen={screen}
          summary={selectedSummary}
          initialDraft={initialDraft}
          agents={ctx.agents}
          workers={api.workers}
          mutating={api.mutating}
          formError={formError}
          onSubmit={handleSubmit}
          onLeave={leave}
          onConfirmDelete={confirmDelete}
        />
      ) : null}
    </div>
  );
}
