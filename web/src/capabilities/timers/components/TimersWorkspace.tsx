import { useCallback, useEffect, useMemo, useState } from 'react';
import { Button } from '@/components/ui/button';
import { Dialog, DialogBody, DialogContent, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { WorkspaceContext, WorkspaceDepthControl } from '@/app/workspace/workspaceContext';
import type { Project } from '@/product/project/types';
import type { TimerRunRecord, TimerSummary, WorkerDefinition } from '../TimerPlugin';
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
import { TimerRunDetailView } from './TimerRunDetailView';

type TimerScreen = 'list' | 'detail' | 'run-detail' | 'create' | 'edit' | 'confirm-delete';

export interface TimersWorkspaceProps {
  ctx: WorkspaceContext;
  depth?: WorkspaceDepthControl;
}

function screenTitle(screen: TimerScreen, runId?: string | null): string {
  if (screen === 'create') {
    return 'New Timer';
  }
  if (screen === 'edit') {
    return 'Edit Timer';
  }
  if (screen === 'confirm-delete') {
    return 'Delete Timer';
  }
  if (screen === 'run-detail' && runId) {
    return runId;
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

function useTimerAppDepth(opts: {
  isApp: boolean;
  screen: TimerScreen;
  leave: () => void;
  depth?: WorkspaceDepthControl;
  subtitle?: string;
  runId?: string | null;
}) {
  const { isApp, screen, leave, depth, subtitle, runId } = opts;
  useEffect(() => {
    if (!isApp || !depth) {
      return undefined;
    }
    if (screen === 'list') {
      depth.setPush(null);
      return undefined;
    }
    depth.setPush({ title: screenTitle(screen, runId), subtitle, onLeave: leave });
    return () => {
      depth.setPush(null);
    };
  }, [depth, isApp, leave, runId, screen, subtitle]);
}

function TimerWebDialog({
  screen,
  summary,
  initialDraft,
  agents,
  workers,
  projects,
  projectsLoading,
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
  projects?: readonly Project[];
  projectsLoading?: boolean;
  mutating: boolean;
  formError: string | null;
  onSubmit: (draft: TimerDraft) => Promise<void>;
  onLeave: () => void;
  onConfirmDelete: () => void;
}) {
  return (
    <Dialog open onOpenChange={(open) => { if (!open) { onLeave(); } }}>
      <DialogContent
        size={screen === 'confirm-delete' ? 'compact' : 'wide'}
        data-testid="timer-dialog"
      >
        <DialogHeader><DialogTitle>{screenTitle(screen)}</DialogTitle></DialogHeader>
        {screen === 'confirm-delete' && summary ? (
          <>
            <DialogBody data-testid="timer-delete-confirm">
              <p className={cn('text-foreground', chromeSansRole('caption'))}>
                Delete <strong>{summary.timer.name}</strong>? The Server will commit a durable deletion tombstone and advance epoch.
              </p>
            </DialogBody>
            <DialogFooter>
              <Button type="button" variant="outline" size="sm" onClick={() => onLeave()}>Cancel</Button>
              <Button type="button" variant="destructive" size="sm" disabled={mutating} data-testid="timer-confirm-delete-button" onClick={() => onConfirmDelete()}>
                Delete Timer
              </Button>
            </DialogFooter>
          </>
        ) : (
          <>
            <DialogBody data-testid="timer-form-scroll-body">
              <TimerForm
                formId="timer-dialog-form"
                hideFooter
                initialDraft={initialDraft}
                agents={agents}
                workers={workers}
                projects={projects}
                projectsLoading={projectsLoading}
                isEdit={screen === 'edit'}
                isApp={false}
                submitting={mutating}
                serverError={formError}
                onSubmit={onSubmit}
                onCancel={onLeave}
              />
            </DialogBody>
            <DialogFooter data-testid="timer-form-footer">
              <Button type="button" variant="outline" size="sm" onClick={() => onLeave()}>Cancel</Button>
              <Button type="submit" form="timer-dialog-form" size="sm" disabled={mutating} data-testid="timer-form-submit">
                {mutating ? 'Saving…' : screen === 'edit' ? 'Save changes' : 'Create Timer'}
              </Button>
            </DialogFooter>
          </>
        )}
      </DialogContent>
    </Dialog>
  );
}

interface TimerWorkspaceBodyProps {
  screen: TimerScreen;
  isApp: boolean;
  showDetail: boolean;
  selectedSummary: TimerSummary | null;
  selectedRun: TimerRunRecord | null;
  selectedRuns: TimerRunRecord[];
  detailTab: 'overview' | 'runs';
  initialDraft: TimerDraft;
  filtered: TimerSummary[];
  search: string;
  filter: TimerFilterMode;
  formError: string | null;
  actionError: string | null;
  ctx: WorkspaceContext;
  api: ReturnType<typeof useTimers>;
  isAgentOnline: (id: string) => boolean;
  leave: () => void;
  handleSubmit: (draft: TimerDraft) => Promise<void>;
  confirmDelete: () => void;
  runAction: (p: Promise<{ ok: boolean; error?: string }>, fallback: string) => void;
  handleOpenSession: (run: TimerRunRecord) => void;
  handleViewConversation: (run: TimerRunRecord) => void;
  onSetScreen: (s: TimerScreen) => void;
  onSetSelectedId: (id: string | null) => void;
  onSetSelectedRunId: (id: string | null) => void;
  onSetDetailTab: (t: 'overview' | 'runs') => void;
  onSetSearch: (v: string) => void;
  onSetFilter: (v: TimerFilterMode) => void;
  onSetFormError: (v: string | null) => void;
  onSetActionError: (v: string | null) => void;
}

function TimerWorkspaceBody(props: TimerWorkspaceBodyProps) {
  const { screen, isApp, showDetail, selectedSummary, selectedRun, selectedRuns, detailTab, initialDraft, filtered, search, filter, formError, actionError, ctx, api, isAgentOnline, leave, handleSubmit, confirmDelete, runAction, handleOpenSession, handleViewConversation, onSetScreen, onSetSelectedId, onSetSelectedRunId, onSetDetailTab, onSetSearch, onSetFilter, onSetFormError, onSetActionError } = props;
  if (isApp && (screen === 'create' || screen === 'edit')) {
    return <TimerForm initialDraft={initialDraft} agents={ctx.agents} workers={api.workers} projects={ctx.projects} projectsLoading={ctx.projectsLoading} isEdit={screen === 'edit'} isApp submitting={api.mutating} serverError={formError} onSubmit={handleSubmit} onCancel={leave} />;
  }
  if (isApp && screen === 'confirm-delete' && selectedSummary) {
    return <ConfirmDeleteBody summary={selectedSummary} isApp mutating={api.mutating} onCancel={leave} onConfirm={confirmDelete} />;
  }
  if (screen === 'run-detail' && selectedSummary && selectedRun) {
    return (
      <TimerRunDetailView
        timerId={selectedSummary.timer.timer_id} timerName={selectedSummary.timer.name} run={selectedRun} isApp={isApp}
        mutating={api.mutating} actionError={actionError}
        onBack={() => { onSetActionError(null); onSetDetailTab('runs'); onSetSelectedRunId(null); onSetScreen('detail'); }}
        onCancelRun={(runId) => runAction(api.cancelRun(selectedSummary.timer.timer_id, runId), 'Cancel failed')}
        onKeepSession={(runId) => runAction(api.keepSession(selectedSummary.timer.timer_id, runId), 'Keep Session failed')}
        onOpenSession={handleOpenSession} onViewConversation={handleViewConversation}
        onLoadTimeline={api.loadRunTimeline} onLoadLog={api.loadRunLog}
      />
    );
  }
  if (showDetail && selectedSummary) {
    return (
      <TimerDetailView
        summary={selectedSummary} runs={selectedRuns} runsLoading={api.runsLoading} isApp={isApp} initialTab={detailTab}
        agentOnline={selectedSummary.assignment ? isAgentOnline(selectedSummary.assignment.agent_id) : false}
        mutating={api.mutating} actionError={actionError}
        onBack={() => { onSetActionError(null); onSetDetailTab('overview'); onSetSelectedRunId(null); onSetScreen('list'); }}
        onEdit={() => { onSetFormError(null); onSetScreen('edit'); }}
        onToggleEnabled={() => runAction(selectedSummary.timer.enabled ? api.pauseTimer(selectedSummary.timer.timer_id, selectedSummary.timer.revision) : api.resumeTimer(selectedSummary.timer.timer_id, selectedSummary.timer.revision), 'Toggle failed')}
        onRunNow={() => runAction(api.triggerNow(selectedSummary.timer.timer_id), 'Manual run failed')}
        onDelete={() => onSetScreen('confirm-delete')}
        onCancelRun={(runId) => runAction(api.cancelRun(selectedSummary.timer.timer_id, runId), 'Cancel failed')}
        onKeepSession={(runId) => runAction(api.keepSession(selectedSummary.timer.timer_id, runId), 'Keep Session failed')}
        onSelectRun={(runId) => { onSetActionError(null); onSetDetailTab('runs'); onSetSelectedRunId(runId); onSetScreen('run-detail'); }}
      />
    );
  }
  return (
    <TimerListView
      timers={filtered} projects={ctx.projects} loading={api.loading} error={api.error} search={search} filter={filter}
      onSearchChange={onSetSearch} onFilterChange={onSetFilter}
      onSelect={(id) => { onSetSelectedId(id); onSetDetailTab('overview'); onSetActionError(null); onSetScreen('detail'); }}
      onCreate={() => { onSetFormError(null); onSetScreen('create'); }}
      isAgentOnline={isAgentOnline}
    />
  );
}

export function TimersWorkspace({ ctx, depth }: TimersWorkspaceProps) {
  const isApp = ctx.experience === 'app';
  const api = useTimers();
  const [screen, setScreen] = useState<TimerScreen>('list');
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [selectedRunId, setSelectedRunId] = useState<string | null>(null);
  const [detailTab, setDetailTab] = useState<'overview' | 'runs'>('overview');
  const [search, setSearch] = useState('');
  const [filter, setFilter] = useState<TimerFilterMode>('all');
  const [formError, setFormError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const isAgentOnline = useCallback((id: string) => ctx.agents.find((a) => a.agent_id === id)?.status === 'online', [ctx.agents]);
  const filtered = useMemo(() => filterTimers(api.timers, search, filter, isAgentOnline), [api.timers, filter, isAgentOnline, search]);
  const selectedSummary = useMemo(() => api.timers.find((t) => t.timer.timer_id === selectedId) ?? null, [api.timers, selectedId]);
  const selectedRuns = useMemo(() => (selectedSummary ? api.runsByTimer[selectedSummary.timer.timer_id] ?? [] : []), [api.runsByTimer, selectedSummary]);
  const selectedRun = useMemo(() => selectedRuns.find((r) => r.run_id === selectedRunId) ?? null, [selectedRunId, selectedRuns]);
  const { loadRuns } = api;
  useEffect(() => { if ((screen === 'detail' || screen === 'run-detail') && selectedId) { void loadRuns(selectedId); } }, [loadRuns, screen, selectedId]);

  const leave = useCallback(() => {
    setFormError(null);
    setActionError(null);
    if (screen === 'run-detail') {
      setDetailTab('runs');
      setSelectedRunId(null);
      setScreen('detail');
      return;
    }
    setScreen(screen === 'edit' || screen === 'confirm-delete' ? 'detail' : 'list');
  }, [screen]);
  useTimerAppDepth({ isApp, screen, leave, depth, subtitle: screen === 'run-detail' ? selectedSummary?.timer.name : undefined, runId: selectedRunId });

  const handleOpenSession = useCallback((run: TimerRunRecord) => {
    const match = ctx.workRuntime?.sessions.find((s) => s.agent_id === run.agent_id && s.session_name === run.session_name);
    if (match && ctx.workRuntime?.onOpenSession) {
      ctx.workRuntime.onOpenSession(match);
      ctx.onReturnToTerminal?.();
      return;
    }
    ctx.onToolChange('session');
  }, [ctx]);

  const handleViewConversation = useCallback((run: TimerRunRecord) => {
    ctx.onToolChange(run.provider_id === 'claude-code' ? 'claude-code' : 'coding-agent');
  }, [ctx]);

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
      <TimerWorkspaceBody
        screen={screen} isApp={isApp} showDetail={showDetail} selectedSummary={selectedSummary} selectedRun={selectedRun}
        selectedRuns={selectedRuns} detailTab={detailTab} initialDraft={initialDraft} filtered={filtered} search={search}
        filter={filter} formError={formError} actionError={actionError} ctx={ctx} api={api} isAgentOnline={isAgentOnline}
        leave={leave} handleSubmit={handleSubmit} confirmDelete={confirmDelete} runAction={runAction}
        handleOpenSession={handleOpenSession} handleViewConversation={handleViewConversation}
        onSetScreen={setScreen} onSetSelectedId={setSelectedId} onSetSelectedRunId={setSelectedRunId}
        onSetDetailTab={setDetailTab} onSetSearch={setSearch} onSetFilter={setFilter}
        onSetFormError={setFormError} onSetActionError={setActionError}
      />
      {isDialogWeb ? (
        <TimerWebDialog screen={screen} summary={selectedSummary} initialDraft={initialDraft} agents={ctx.agents} workers={api.workers} projects={ctx.projects} projectsLoading={ctx.projectsLoading} mutating={api.mutating} formError={formError} onSubmit={handleSubmit} onLeave={leave} onConfirmDelete={confirmDelete} />
      ) : null}
    </div>
  );
}
