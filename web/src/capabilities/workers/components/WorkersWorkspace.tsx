import { useCallback, useEffect, useMemo, useState } from 'react';
import { Button } from '@/components/ui/button';
import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { OperationActions, OperationLead } from '@/components/ui/operation-surface';
import type { WorkspaceContext, WorkspaceDepthControl } from '@/app/workspace/workspaceContext';
import type { Project } from '@/product/project/types';
import type { Agent } from '@/types';
import type { WorkerDefinition, WorkerRunPayload, WorkerRunResponsePayload } from '../WorkerPlugin';
import {
  createDefaultWorkerDraft,
  draftFromWorkerDefinition,
  filterWorkers,
  type WorkerDraft,
  type WorkerFilterMode,
} from '../model';
import { useWorkers } from '../hooks/useWorkers';
import { WorkerDetailView } from './WorkerDetailView';
import { WorkerForm } from './WorkerForm';
import { WorkerListView } from './WorkerListView';
import { WorkerRunBody, WorkerRunDialog } from './WorkerRunDialog';

type WorkerScreen = 'list' | 'detail' | 'create' | 'edit' | 'run' | 'confirm-delete';

export interface WorkersWorkspaceProps {
  ctx: WorkspaceContext;
  depth?: WorkspaceDepthControl;
}

function screenTitle(screen: WorkerScreen, selected: WorkerDefinition | null): string {
  const names: Record<WorkerScreen, string> = {
    create: 'New Worker',
    edit: selected ? `Edit ${selected.name}` : 'Edit Worker',
    run: selected ? `Run ${selected.name}` : 'Run Worker',
    'confirm-delete': selected ? `Delete ${selected.name}` : 'Delete Worker',
    detail: selected?.name ?? 'Worker',
    list: 'Workers',
  };
  return names[screen];
}

function WorkerWebDialogs({
  screen,
  selectedWorker,
  workers,
  initialDraft,
  agents,
  projects,
  projectsLoading,
  sourceSessionId,
  mutating,
  formError,
  onSubmit,
  onRun,
  onLeave,
  onConfirmDelete,
}: {
  screen: WorkerScreen;
  selectedWorker: WorkerDefinition | null;
  workers: readonly WorkerDefinition[];
  initialDraft: WorkerDraft;
  agents: readonly Agent[];
  projects?: readonly Project[];
  projectsLoading?: boolean;
  sourceSessionId?: string;
  mutating: boolean;
  formError: string | null;
  onSubmit: (draft: WorkerDraft) => Promise<void>;
  onRun: (payload: WorkerRunPayload) => Promise<WorkerRunResponsePayload>;
  onLeave: () => void;
  onConfirmDelete: () => void;
}) {
  if (screen === 'create' || screen === 'edit') {
    return (
      <Dialog open onOpenChange={(open) => { if (!open) { onLeave(); } }}>
        <DialogContent size="wide">
          <DialogHeader><DialogTitle>{screen === 'edit' ? 'Edit Worker' : 'New Worker'}</DialogTitle></DialogHeader>
          <DialogBody>
            <WorkerForm
              formId="worker-dialog-form"
              hideFooter
              initialDraft={initialDraft}
              agents={agents}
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
          <DialogFooter>
            <Button type="button" variant="outline" data-testid="worker-form-cancel" onClick={() => onLeave()}>Cancel</Button>
            <Button type="submit" form="worker-dialog-form" data-testid="worker-form-submit" disabled={mutating}>
              {screen === 'edit' ? 'Save changes' : 'Create Worker'}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    );
  }
  if (screen === 'run') {
    return <WorkerRunDialog open onOpenChange={(open) => { if (!open) { onLeave(); } }} workers={workers} initialWorkerId={selectedWorker?.worker_id} sourceSessionId={sourceSessionId} submitting={mutating} onRun={onRun} onClose={onLeave} />;
  }
  if (screen === 'confirm-delete' && selectedWorker) {
    return (
      <Dialog open onOpenChange={(open) => { if (!open) { onLeave(); } }}>
        <DialogContent size="compact">
          <DialogHeader>
            <DialogTitle>Delete Worker</DialogTitle>
            <DialogDescription>
              Delete &ldquo;{selectedWorker.name}&rdquo; (r{selectedWorker.revision})? Only the Worker definition is removed; existing Projects, Works, and Sessions are preserved.
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" data-testid="worker-delete-cancel" onClick={() => onLeave()}>Cancel</Button>
            <Button variant="destructive" data-testid="worker-delete-confirm-button" disabled={mutating} onClick={() => onConfirmDelete()}>Delete Worker</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    );
  }
  return null;
}

function WorkerAppSubscreen({
  screen,
  selectedWorker,
  workers,
  initialDraft,
  agents,
  projects,
  projectsLoading,
  sourceSessionId,
  mutating,
  formError,
  onSubmit,
  onRun,
  onLeave,
  onConfirmDelete,
}: {
  screen: WorkerScreen;
  selectedWorker: WorkerDefinition | null;
  workers: readonly WorkerDefinition[];
  initialDraft: WorkerDraft;
  agents: readonly Agent[];
  projects?: readonly Project[];
  projectsLoading?: boolean;
  sourceSessionId?: string;
  mutating: boolean;
  formError: string | null;
  onSubmit: (draft: WorkerDraft) => Promise<void>;
  onRun: (payload: WorkerRunPayload) => Promise<WorkerRunResponsePayload>;
  onLeave: () => void;
  onConfirmDelete: () => void;
}) {
  if (screen === 'create' || screen === 'edit') {
    return <WorkerForm initialDraft={initialDraft} agents={agents} projects={projects} projectsLoading={projectsLoading} isEdit={screen === 'edit'} isApp submitting={mutating} serverError={formError} onSubmit={onSubmit} onCancel={onLeave} />;
  }
  if (screen === 'run') {
    return <WorkerRunBody workers={workers} initialWorkerId={selectedWorker?.worker_id} sourceSessionId={sourceSessionId} submitting={mutating} onRun={onRun} onClose={onLeave} />;
  }
  if (screen === 'confirm-delete' && selectedWorker) {
    return (
      <div data-testid="worker-delete-confirm" className="flex flex-col gap-[var(--nession-shell-space-3)]">
        <OperationLead>
          Delete Worker &ldquo;{selectedWorker.name}&rdquo; (r{selectedWorker.revision})? Existing Projects, Works, and Sessions launched from this Worker are preserved.
        </OperationLead>
        <OperationActions className="justify-end">
          <Button variant="outline" data-testid="worker-delete-cancel" onClick={() => onLeave()}>Cancel</Button>
          <Button variant="destructive" data-testid="worker-delete-confirm-button" disabled={mutating} onClick={() => onConfirmDelete()}>Delete Worker</Button>
        </OperationActions>
      </div>
    );
  }
  return null;
}

export function WorkersWorkspace({ ctx, depth }: WorkersWorkspaceProps) {
  const isApp = ctx.experience === 'app';
  const scopeProjectId = ctx.focusedProject?.status === 'ready' ? ctx.focusedProject.projectId : undefined;
  const api = useWorkers({ projectId: scopeProjectId, active: true });

  const [screen, setScreen] = useState<WorkerScreen>('list');
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [search, setSearch] = useState('');
  const [filter, setFilter] = useState<WorkerFilterMode>('all');
  const [formError, setFormError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const filtered = useMemo(() => filterWorkers(api.workers, search, filter), [api.workers, filter, search]);
  const selectedWorker = useMemo(() => api.workers.find((w) => w.worker_id === selectedId) ?? null, [api.workers, selectedId]);

  const leave = useCallback(() => {
    setFormError(null);
    setActionError(null);
    setScreen(screen === 'edit' || screen === 'confirm-delete' || screen === 'run' ? (selectedId ? 'detail' : 'list') : 'list');
  }, [screen, selectedId]);

  useEffect(() => {
    if (!isApp || !depth) { return undefined; }
    if (screen === 'list') { depth.setPush(null); return undefined; }
    depth.setPush({ title: screenTitle(screen, selectedWorker), onLeave: leave });
    return () => depth.setPush(null);
  }, [depth, isApp, leave, screen, selectedWorker]);

  const initialDraft = useMemo<WorkerDraft>(
    () =>
      screen === 'edit' && selectedWorker
        ? draftFromWorkerDefinition(selectedWorker)
        : createDefaultWorkerDraft({ projectId: scopeProjectId, agentId: ctx.agent?.agent_id ?? ctx.agents[0]?.agent_id, workingDir: ctx.session?.working_dir ?? undefined }),
    [ctx.agent?.agent_id, ctx.agents, ctx.session?.working_dir, scopeProjectId, screen, selectedWorker],
  );

  const handleSubmit = async (draft: WorkerDraft) => {
    setFormError(null);
    const res = screen === 'edit' && selectedWorker
      ? await api.updateWorker(selectedWorker.worker_id, selectedWorker.revision, draft)
      : await api.createWorker(draft);
    if (!res.ok) { setFormError(res.error ?? 'Failed to save Worker.'); return; }
    if (res.worker) { setSelectedId(res.worker.worker_id); setScreen('detail'); } else { setScreen('list'); }
  };

  const confirmDelete = () => {
    if (!selectedWorker) { return; }
    void api.deleteWorker(selectedWorker.worker_id, selectedWorker.revision).then((res) => {
      if (res.ok) { setSelectedId(null); setActionError(null); setScreen('list'); } else { setActionError(res.error ?? 'Failed to delete Worker.'); setScreen('detail'); }
    });
  };

  const isOverlayScreen = screen === 'create' || screen === 'edit' || screen === 'run' || screen === 'confirm-delete';
  const showDetail = Boolean(selectedWorker) && (screen === 'detail' || (!isApp && isOverlayScreen && screen !== 'create'));

  return (
    <div data-testid="workers-workspace" className="flex min-w-0 flex-col gap-[var(--nession-shell-space-4)] p-[var(--nession-shell-space-4)]">
      {isApp && isOverlayScreen ? (
        <WorkerAppSubscreen screen={screen} selectedWorker={selectedWorker} workers={api.workers} initialDraft={initialDraft} agents={ctx.agents} projects={ctx.projects} projectsLoading={ctx.projectsLoading} sourceSessionId={ctx.session?.session_id} mutating={api.mutating} formError={formError} onSubmit={handleSubmit} onRun={api.runWorker} onLeave={leave} onConfirmDelete={confirmDelete} />
      ) : showDetail && selectedWorker ? (
        <WorkerDetailView worker={selectedWorker} projects={ctx.projects} isApp={isApp} mutating={api.mutating} actionError={actionError} onBack={() => { setActionError(null); setScreen('list'); }} onEdit={() => { setFormError(null); setScreen('edit'); }} onRun={() => { setActionError(null); setScreen('run'); }} onDelete={() => setScreen('confirm-delete')} />
      ) : (
        <WorkerListView workers={filtered} projects={ctx.projects} loading={api.loading} error={api.error} search={search} filter={filter} onSearchChange={setSearch} onFilterChange={setFilter} onSelect={(id) => { setSelectedId(id); setActionError(null); setScreen('detail'); }} onCreate={() => { setFormError(null); setScreen('create'); }} onQuickRun={(id) => { setSelectedId(id); setActionError(null); setScreen('run'); }} />
      )}
      {!isApp && isOverlayScreen ? (
        <WorkerWebDialogs screen={screen} selectedWorker={selectedWorker} workers={api.workers} initialDraft={initialDraft} agents={ctx.agents} projects={ctx.projects} projectsLoading={ctx.projectsLoading} sourceSessionId={ctx.session?.session_id} mutating={api.mutating} formError={formError} onSubmit={handleSubmit} onRun={api.runWorker} onLeave={leave} onConfirmDelete={confirmDelete} />
      ) : null}
    </div>
  );
}
