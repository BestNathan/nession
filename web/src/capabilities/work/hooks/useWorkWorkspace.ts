import { useCallback, useEffect, useMemo, useState } from 'react';
import { useAtom } from 'jotai';
import { toast } from 'sonner';
import type { WorkspaceContext, WorkspaceDepthControl } from '@/app/workspace/workspaceContext';
import type { Session } from '@/types';
import {
  workApi,
  type NativeWorkStatus,
  type WorkDispatchMeta,
  type WorkRelationState,
  type WorkSessionBinding,
} from '../WorkPlugin';
import { createNativeWorkAdapter } from '../adapters/nativeWorkAdapter';
import { createGithubIssueWorkAdapter } from '../adapters/githubIssueWorkAdapter';
import { formatWorkRef, sameWorkRef, type WorkRef } from '../model/workRef';
import type {
  WorkItemSummary,
  WorkNativeDraft,
  WorkRepositoryContext,
  WorkRuntimeBridge,
  WorkSourceAdapter,
  WorkSourceDetailResult,
  WorkSourceError,
} from '../model/types';
import {
  workGithubRemoteAtom,
  workGithubStateFilterAtom,
  workNativeStatusFilterAtom,
  workSelectedRefAtom,
  workSourceTabAtom,
} from '../state/workUiState';
import type { WorkDispatchPanelMode } from '../components/WorkDispatchPanel';

export type WorkFormMode = 'create' | 'edit' | null;

const FALLBACK_CAPS = {
  canCreate: false,
  canEdit: false,
  canChangeStatus: false,
  canDelete: false,
  canRefresh: true,
  isExternal: true,
};

function useWorkLoaders(params: {
  ctx: WorkspaceContext;
  nativeAdapter: WorkSourceAdapter;
  githubAdapter: WorkSourceAdapter | null;
  adapterFor: (kind: WorkRef['work_ref_kind']) => WorkSourceAdapter | null;
  nativeStatusFilter: 'all' | NativeWorkStatus;
  githubStateFilter: 'open' | 'closed' | 'all';
  githubRemote: string | undefined;
  sourceTab: string;
  selectedRef: WorkRef | null;
}) {
  const { ctx, nativeAdapter, githubAdapter, adapterFor, nativeStatusFilter, githubStateFilter, githubRemote, sourceTab, selectedRef } = params;
  const [nativeItems, setNativeItems] = useState<readonly WorkItemSummary[]>([]);
  const [nativeLoading, setNativeLoading] = useState(false);
  const [nativeError, setNativeError] = useState<WorkSourceError | null>(null);
  const [githubItems, setGithubItems] = useState<readonly WorkItemSummary[]>([]);
  const [githubRepo, setGithubRepo] = useState<WorkRepositoryContext | null>(null);
  const [githubLoading, setGithubLoading] = useState(false);
  const [githubError, setGithubError] = useState<WorkSourceError | null>(null);
  const [allBindings, setAllBindings] = useState<readonly WorkSessionBinding[]>([]);
  const [bindingsLoading, setBindingsLoading] = useState(false);
  const [detail, setDetail] = useState<WorkSourceDetailResult | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);

  const loadBindings = useCallback(async () => {
    setBindingsLoading(true);
    try {
      const response = await workApi.listBindings();
      if (!response.error) { setAllBindings(response.bindings); }
    } finally { setBindingsLoading(false); }
  }, []);

  const loadNative = useCallback(async () => {
    setNativeLoading(true); setNativeError(null);
    const result = await nativeAdapter.list({ statusFilter: nativeStatusFilter });
    if (result.kind === 'ok') { setNativeItems(result.items); } else { setNativeError(result.error); }
    setNativeLoading(false);
  }, [nativeAdapter, nativeStatusFilter]);

  const loadGithub = useCallback(async (refresh = false) => {
    if (!githubAdapter) {
      setGithubItems([]); setGithubRepo(null);
      setGithubError({ code: 'client_unavailable', message: 'GitHub adapter transport is not mounted.' });
      return;
    }
    setGithubLoading(true); setGithubError(null);
    const result = await githubAdapter.list({
      session: ctx.session, agentId: ctx.agent?.agent_id ?? ctx.session?.agent_id,
      remoteName: githubRemote, statusFilter: githubStateFilter, refresh,
    });
    if (result.kind === 'ok') { setGithubItems(result.items); setGithubRepo(result.repository ?? null); }
    else { setGithubItems([]); setGithubRepo(result.repository ?? null); setGithubError(result.error); }
    setGithubLoading(false);
  }, [ctx.agent?.agent_id, ctx.session, githubAdapter, githubRemote, githubStateFilter]);

  const loadDetail = useCallback(async (ref: WorkRef, refresh = false) => {
    const adapter = adapterFor(ref.work_ref_kind);
    if (!adapter) {
      setDetail({ kind: 'degraded', ref, reasonCode: 'client_unavailable', reasonMessage: 'Adapter transport is not available.', externalUrl: null });
      return;
    }
    setDetailLoading(true);
    const result = await adapter.get(ref, {
      session: ctx.session, agentId: ctx.agent?.agent_id ?? ctx.session?.agent_id,
      remoteName: githubRemote, refresh,
    });
    setDetail(result); setDetailLoading(false);
  }, [adapterFor, ctx.agent?.agent_id, ctx.session, githubRemote]);

  useEffect(() => { void loadBindings(); }, [loadBindings]);
  useEffect(() => { void loadNative(); }, [loadNative]);
  useEffect(() => { if (sourceTab === 'github') { void loadGithub(false); } }, [loadGithub, sourceTab]);
  useEffect(() => { if (selectedRef) { void loadDetail(selectedRef, false); } else { setDetail(null); } }, [loadDetail, selectedRef]);

  return {
    nativeItems, nativeLoading, nativeError, githubItems, githubRepo, githubLoading, githubError,
    allBindings, bindingsLoading, detail, detailLoading,
    loadBindings, loadNative, loadGithub, loadDetail,
  };
}

function useWorkAppDepth(params: {
  isApp: boolean;
  formMode: WorkFormMode;
  selectedRef: WorkRef | null;
  leave: () => void;
  depth?: WorkspaceDepthControl;
}) {
  const { isApp, formMode, selectedRef, leave, depth } = params;
  useEffect(() => {
    if (!isApp || !depth) { return undefined; }
    if (formMode === 'create') {
      depth.setPush({ title: 'New Work', backLabel: 'Back to Work', onLeave: leave });
      return () => depth.setPush(null);
    }
    if (formMode === 'edit') {
      depth.setPush({ title: 'Edit Work', backLabel: 'Back to Work', onLeave: leave });
      return () => depth.setPush(null);
    }
    if (selectedRef) {
      depth.setPush({ title: 'Work detail', backLabel: 'Back to Work', onLeave: leave });
      return () => depth.setPush(null);
    }
    depth.setPush(null);
    return undefined;
  }, [depth, formMode, isApp, leave, selectedRef]);
}

function useWorkMutations(params: {
  selectedRef: WorkRef | null;
  formMode: WorkFormMode;
  nativeAdapter: WorkSourceAdapter;
  runtime: WorkRuntimeBridge | undefined;
  allBindings: readonly WorkSessionBinding[];
  setFormMode: (mode: WorkFormMode) => void;
  setFormError: (err: string | null) => void;
  setMutating: (busy: boolean) => void;
  setSourceTab: (tab: 'nession' | 'github' | 'session') => void;
  setSelectedRef: (ref: WorkRef | null) => void;
  setPanelMode: (mode: WorkDispatchPanelMode | null) => void;
  loadNative: () => Promise<void>;
  loadBindings: () => Promise<void>;
  loadDetail: (ref: WorkRef, refresh?: boolean) => Promise<void>;
}) {
  const {
    selectedRef, formMode, nativeAdapter, runtime, allBindings,
    setFormMode, setFormError, setMutating, setSourceTab, setSelectedRef, setPanelMode,
    loadNative, loadBindings, loadDetail,
  } = params;

  const handleSaveNative = async (draft: WorkNativeDraft) => {
    setMutating(true); setFormError(null);
    if (formMode === 'edit' && selectedRef?.work_ref_kind === 'native' && nativeAdapter.update) {
      const res = await nativeAdapter.update(selectedRef.work_ref_key, draft);
      setMutating(false);
      if (!res.success) { setFormError(res.error ?? 'Failed to save changes.'); return; }
      setFormMode(null); toast.success(`Saved ${formatWorkRef(selectedRef)}`);
      await Promise.all([loadNative(), loadDetail(selectedRef, true)]);
      return;
    }
    if (nativeAdapter.create) {
      const res = await nativeAdapter.create(draft);
      setMutating(false);
      if (!res.success || !res.item) { setFormError(res.error ?? 'Failed to create Native Work.'); return; }
      setFormMode(null); setSourceTab('nession'); setSelectedRef(res.item.ref);
      toast.success(`Created ${formatWorkRef(res.item.ref)}`);
      await loadNative();
    }
  };

  const handleDeleteNative = async () => {
    if (!selectedRef || selectedRef.work_ref_kind !== 'native' || !nativeAdapter.delete) { return; }
    const res = await nativeAdapter.delete(selectedRef.work_ref_key);
    if (!res.success) { toast.error(res.error ?? 'Failed to delete Native Work.'); return; }
    toast.success(`Deleted ${formatWorkRef(selectedRef)} (cleared ${res.deletedBindingsCount ?? 0} binding(s); Sessions preserved).`);
    setSelectedRef(null); setPanelMode(null);
    await Promise.all([loadNative(), loadBindings()]);
  };

  const handleBindExisting = async ({ session, relationState }: { session: Session; relationState: WorkRelationState }) => {
    if (!selectedRef) { return { ok: false, message: 'No Work selected.' }; }
    if (!session.instance_id) { return { ok: false, message: 'Refused: target Session has no verified incarnation instance_id.' }; }
    const res = await workApi.createBinding({
      work_ref_kind: selectedRef.work_ref_kind, work_ref_key: selectedRef.work_ref_key,
      agent_id: session.agent_id, session_id: session.session_id, instance_id: session.instance_id,
      relation_state: relationState,
    });
    if (!res.success) {
      return { ok: false, message: res.error_kind === 'conflict' ? `Duplicate binding refused: ${session.session_name} (${session.instance_id}) is already bound.` : res.error ?? 'Failed to bind Session.' };
    }
    await loadBindings();
    return { ok: true, message: `Bound ${session.session_name} as ${relationState}.` };
  };

  const handleCreateAndBindSession = async ({ agentId, name, workingDir }: { agentId: string; name: string; workingDir?: string }) => {
    if (!selectedRef || !runtime) { return { ok: false, message: 'Session creation bridge is unavailable.' }; }
    const created = await runtime.createSession({ agentId, name, workingDir });
    if (!created.success || !created.sessionId || !created.instanceId) {
      return { ok: false, message: created.error ?? 'Session creation did not return a verified incarnation instance_id. No binding was created.' };
    }
    const bindRes = await workApi.createBinding({
      work_ref_kind: selectedRef.work_ref_kind, work_ref_key: selectedRef.work_ref_key,
      agent_id: agentId, session_id: created.sessionId, instance_id: created.instanceId, relation_state: 'active',
    });
    if (!bindRes.success) { return { ok: false, message: `Session ${name} was created, but auto-bind failed: ${bindRes.error ?? 'unknown error'}` }; }
    await Promise.all([runtime.refreshSessions?.(), loadBindings()]);
    return { ok: true, message: `Created Session ${name} and auto-bound as active.` };
  };

  const handleDispatchComplete = async ({ session, meta }: { session: Session; meta: WorkDispatchMeta; outcomeLabel: string }) => {
    if (!selectedRef || !session.instance_id) { return; }
    const existing = allBindings.find(
      (b) => sameWorkRef({ work_ref_kind: b.work_ref_kind, work_ref_key: b.work_ref_key }, selectedRef)
        && b.agent_id === session.agent_id && b.session_id === session.session_id && b.instance_id === session.instance_id,
    );
    if (existing) {
      await workApi.updateBinding({ binding_id: existing.binding_id, relation_state: 'active', dispatch_meta: meta });
    } else {
      await workApi.createBinding({
        work_ref_kind: selectedRef.work_ref_kind, work_ref_key: selectedRef.work_ref_key,
        agent_id: session.agent_id, session_id: session.session_id, instance_id: session.instance_id,
        relation_state: 'active', dispatch_meta: meta,
      });
    }
    await loadBindings();
  };

  const handleUpdateRelationState = async (binding: WorkSessionBinding, next: WorkRelationState) => {
    const res = await workApi.updateBinding({ binding_id: binding.binding_id, relation_state: next });
    if (!res.success) { toast.error(res.error ?? 'Failed to update binding state.'); return; }
    await loadBindings();
  };

  const handleUnbind = async (bindingId: string) => {
    const res = await workApi.deleteBinding(bindingId);
    if (!res.success) { toast.error(res.error ?? 'Failed to unbind Session.'); return; }
    await loadBindings();
  };

  return {
    handleSaveNative, handleDeleteNative, handleBindExisting,
    handleCreateAndBindSession, handleDispatchComplete,
    handleUpdateRelationState, handleUnbind,
  };
}

export function useWorkWorkspace(ctx: WorkspaceContext, depth?: WorkspaceDepthControl) {
  const isApp = ctx.experience === 'app';
  const runtime = ctx.workRuntime;
  const sessions = useMemo(() => runtime?.sessions ?? (ctx.session ? [ctx.session] : []), [ctx.session, runtime?.sessions]);
  const [sourceTab, setSourceTab] = useAtom(workSourceTabAtom);
  const [selectedRef, setSelectedRef] = useAtom(workSelectedRefAtom);
  const [nativeStatusFilter, setNativeStatusFilter] = useAtom(workNativeStatusFilterAtom);
  const [githubStateFilter, setGithubStateFilter] = useAtom(workGithubStateFilterAtom);
  const [githubRemote, setGithubRemote] = useAtom(workGithubRemoteAtom);
  const [formMode, setFormMode] = useState<WorkFormMode>(null);
  const [panelMode, setPanelMode] = useState<WorkDispatchPanelMode | null>(null);
  const [mutating, setMutating] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [resolvedSessionRefs, setResolvedSessionRefs] = useState<Record<string, WorkSourceDetailResult>>({});
  const [sessionResolveLoading, setSessionResolveLoading] = useState(false);

  const nativeAdapter = useMemo(() => createNativeWorkAdapter(workApi), []);
  const githubAdapter = useMemo<WorkSourceAdapter | null>(() => (runtime ? createGithubIssueWorkAdapter(runtime.github) : null), [runtime]);
  const adapterFor = useCallback((kind: WorkRef['work_ref_kind']) => (kind === 'native' ? nativeAdapter : githubAdapter), [githubAdapter, nativeAdapter]);

  const loaders = useWorkLoaders({
    ctx, nativeAdapter, githubAdapter, adapterFor, nativeStatusFilter,
    githubStateFilter, githubRemote, sourceTab, selectedRef,
  });

  const currentSessionBindings = useMemo(
    () => (ctx.session
      ? loaders.allBindings.filter((b) =>
          b.agent_id === ctx.session?.agent_id
          && b.session_id === ctx.session?.session_id
          && (!ctx.session?.instance_id || b.instance_id === ctx.session.instance_id))
      : []),
    [ctx.session, loaders.allBindings],
  );

  const resolveCurrentSessionRefs = useCallback(async () => {
    if (!ctx.session || currentSessionBindings.length === 0) { setResolvedSessionRefs({}); return; }
    setSessionResolveLoading(true);
    const next: Record<string, WorkSourceDetailResult> = {};
    await Promise.all(currentSessionBindings.map(async (b) => {
      const ref: WorkRef = { work_ref_kind: b.work_ref_kind, work_ref_key: b.work_ref_key };
      const adapter = adapterFor(ref.work_ref_kind);
      next[formatWorkRef(ref)] = adapter
        ? await adapter.get(ref, { session: ctx.session, agentId: ctx.agent?.agent_id ?? ctx.session?.agent_id, remoteName: githubRemote })
        : { kind: 'degraded', ref, reasonCode: 'client_unavailable', reasonMessage: 'Adapter transport is unavailable.', externalUrl: null };
    }));
    setResolvedSessionRefs(next); setSessionResolveLoading(false);
  }, [adapterFor, ctx.agent?.agent_id, ctx.session, currentSessionBindings, githubRemote]);

  useEffect(() => { if (sourceTab === 'session') { void resolveCurrentSessionRefs(); } }, [resolveCurrentSessionRefs, sourceTab]);

  const leave = useCallback(() => {
    setFormError(null); setPanelMode(null);
    if (formMode) { setFormMode(null); return; }
    setSelectedRef(null);
  }, [formMode, setSelectedRef]);
  useWorkAppDepth({ isApp, formMode, selectedRef, leave, depth });

  const mutations = useWorkMutations({
    selectedRef, formMode, nativeAdapter, runtime, allBindings: loaders.allBindings,
    setFormMode, setFormError, setMutating, setSourceTab, setSelectedRef, setPanelMode,
    loadNative: loaders.loadNative, loadBindings: loaders.loadBindings, loadDetail: loaders.loadDetail,
  });

  const selectedBindings = useMemo(
    () => (selectedRef ? loaders.allBindings.filter((b) => b.work_ref_kind === selectedRef.work_ref_kind && b.work_ref_key === selectedRef.work_ref_key) : []),
    [loaders.allBindings, selectedRef],
  );
  const initialEditDraft = useMemo<WorkNativeDraft | undefined>(() => {
    if (formMode !== 'edit' || loaders.detail?.kind !== 'ok') { return undefined; }
    return { title: loaders.detail.item.title, description: loaders.detail.item.description ?? '', status: loaders.detail.item.status as NativeWorkStatus, project_id: loaders.detail.item.projectId ?? '' };
  }, [formMode, loaders.detail]);

  return {
    isApp, runtime, sessions, sourceTab, setSourceTab, selectedRef, setSelectedRef,
    nativeStatusFilter, setNativeStatusFilter, githubStateFilter, setGithubStateFilter,
    githubRemote, setGithubRemote, formMode, setFormMode, panelMode, setPanelMode,
    mutating, formError, setFormError, resolvedSessionRefs, sessionResolveLoading,
    currentSessionBindings, selectedBindings, initialEditDraft,
    selectedCapabilities: selectedRef ? (adapterFor(selectedRef.work_ref_kind)?.capabilities ?? FALLBACK_CAPS) : FALLBACK_CAPS,
    ...loaders, resolveCurrentSessionRefs, leave, ...mutations,
  };
}
