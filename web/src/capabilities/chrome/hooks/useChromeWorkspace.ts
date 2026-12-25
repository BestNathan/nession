import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useAtom } from 'jotai';
import { DEFAULT_TIMEOUT_MS, usePullRefresh } from '@/platform/refresh';
import type { Agent } from '@/types';
import { chromeApi, type ChromeClient } from '../ChromePlugin';
import {
  CHROME_AUTOMATION_UNITS,
  type ChromeAuthDecision,
  type ChromeAuthRequestView,
  type ChromeAuthStatusResponseV1,
  type ChromeInstanceView,
  type ChromeLeaseView,
  type ChromeOutcomeCode,
  type ChromeRuntimeAvailability,
  type ChromeSnapshotView,
  type ChromeTabView,
} from '../contracts';
import {
  agentSupportsChrome,
  classifyChromeOutcome,
  evaluateInputGuard,
  isExternalInstance,
  isHumanLeaseActive,
  type ChromeFailureDescriptor,
} from '../model';
import {
  chromeSelectionAtom,
  type ChromeAppDepth,
  type ChromeWorkspaceSelection,
} from '../state/chromeSelectionAtom';
import { useChromeActions } from './useChromeActions';
import { useChromeStream, type ChromeStreamStatus } from './useChromeStream';

export type { ChromeStreamStatus };

export interface UseChromeWorkspaceOptions {
  defaultAgent: Agent | undefined;
  agents: readonly Agent[];
  isPageVisible: boolean;
  client?: ChromeClient;
  holderId?: string;
}

const LIST_REFRESH_POLICY = {
  timeoutMs: DEFAULT_TIMEOUT_MS,
  onActivate: true,
  onReconnect: true,
  onForeground: true,
} as const;

function getDefaultHolderId(): string {
  if (typeof window !== 'undefined') {
    const existing = window.sessionStorage?.getItem('nession_chrome_holder_id');
    if (existing) { return existing; }
    const created = `human-web-${Math.random().toString(36).slice(2, 10)}`;
    try { window.sessionStorage?.setItem('nession_chrome_holder_id', created); } catch { /* restricted */ }
    return created;
  }
  return 'human-web-local';
}

function useDocumentHidden(): boolean {
  const [hidden, setHidden] = useState(() => typeof document !== 'undefined' && document.visibilityState === 'hidden');
  useEffect(() => {
    if (typeof document === 'undefined') { return undefined; }
    const onVis = () => setHidden(document.visibilityState === 'hidden');
    document.addEventListener('visibilitychange', onVis);
    return () => document.removeEventListener('visibilitychange', onVis);
  }, []);
  return hidden;
}

function useChromeLeaseControl(args: {
  client: ChromeClient;
  activeAgentId: string | null;
  selectedInstance: ChromeInstanceView | null;
  selectedTab: ChromeTabView | null;
  holderId: string;
  invalidateTabs: () => void;
  setFailure: (f: ChromeFailureDescriptor | null) => void;
  onRevoked: () => void;
}) {
  const { client, activeAgentId, selectedInstance, selectedTab, holderId, invalidateTabs, setFailure, onRevoked } = args;
  const [localLease, setLocalLease] = useState<ChromeLeaseView | null>(null);
  const [leaseConflict, setLeaseConflict] = useState<ChromeLeaseView | null>(null);
  const [leaseBusy, setLeaseBusy] = useState(false);

  const activeLeaseRef = useRef<{
    agentId: string; chromeId: string; instanceId: string; tabId: string; lease: ChromeLeaseView;
  } | null>(null);

  const releaseActiveLease = useCallback(async () => {
    const current = activeLeaseRef.current;
    activeLeaseRef.current = null;
    setLocalLease(null);
    setLeaseConflict(null);
    if (!current) { return; }
    try {
      await client.leaseRelease({
        agent_id: current.agentId,
        chrome_id: current.chromeId,
        expected_instance_id: current.instanceId,
        tab_id: current.tabId,
        lease_id: current.lease.lease_id,
        lease_generation: current.lease.lease_generation,
      });
    } catch { /* lease expires server-side */ }
  }, [client]);

  const takeControl = useCallback(async (takeover = false) => {
    if (!activeAgentId || !selectedInstance?.instance_id || !selectedTab) { return false; }
    setLeaseBusy(true);
    try {
      const res = await client.leaseAcquire({
        agent_id: activeAgentId, chrome_id: selectedInstance.chrome_id,
        expected_instance_id: selectedInstance.instance_id, tab_id: selectedTab.handle.tab_id,
        holder_id: holderId, holder_kind: 'human', ttl_ms: 120_000, takeover,
      });
      if (res.outcome === 'ok' && res.lease) {
        setLocalLease(res.lease);
        setLeaseConflict(null);
        setFailure(null);
        activeLeaseRef.current = { agentId: activeAgentId, chromeId: selectedInstance.chrome_id, instanceId: selectedInstance.instance_id, tabId: selectedTab.handle.tab_id, lease: res.lease };
        invalidateTabs();
        return true;
      }
      if (res.outcome === 'conflict') { setLeaseConflict(res.current_holder ?? null); }
      const desc = classifyChromeOutcome(res.outcome, res.error);
      setFailure(desc);
      if (desc.clearFrame) { onRevoked(); }
      return false;
    } finally { setLeaseBusy(false); }
  }, [activeAgentId, selectedInstance, selectedTab, client, holderId, invalidateTabs, setFailure, onRevoked]);

  const releaseControl = useCallback(async () => {
    setLeaseBusy(true);
    try { await releaseActiveLease(); invalidateTabs(); } finally { setLeaseBusy(false); }
  }, [releaseActiveLease, invalidateTabs]);

  return { localLease, leaseConflict, leaseBusy, setLeaseBusy, releaseActiveLease, takeControl, releaseControl };
}

function useChromeObservation(args: {
  client: ChromeClient;
  activeAgentId: string | null;
  selectedInstance: ChromeInstanceView | null;
  selectedTab: ChromeTabView | null;
  inspectorOpen: boolean;
  stream: ReturnType<typeof useChromeStream>;
  setFailure: (f: ChromeFailureDescriptor | null) => void;
  setLeaseBusy: (v: boolean) => void;
  handleActionOutcome: (outcome: ChromeOutcomeCode, error?: string | null) => boolean;
}) {
  const { client, activeAgentId, selectedInstance, selectedTab, inspectorOpen, stream, setFailure, setLeaseBusy, handleActionOutcome } = args;
  const [snapshot, setSnapshot] = useState<ChromeSnapshotView | null>(null);

  const refreshCapture = useCallback(async () => {
    if (!activeAgentId || !selectedInstance?.instance_id || !selectedTab) { return; }
    setLeaseBusy(true);
    try {
      const shot = await client.screenshot({ agent_id: activeAgentId, chrome_id: selectedInstance.chrome_id, expected_instance_id: selectedInstance.instance_id, tab_id: selectedTab.handle.tab_id, full_page: false });
      if (shot.outcome === 'ok' && shot.screenshot) {
        const s = shot.screenshot;
        stream.setFrame({
          handle: s.handle, subscription_id: stream.streamStatus.subscriptionId ?? 'manual-screenshot',
          mode: stream.streamStatus.mode ?? 'screenshot_refresh', document_epoch: s.document_epoch,
          frame_seq: (stream.frame?.frame_seq ?? 0) + 1, timestamp_ms: Date.now(),
          mime_type: s.mime_type, width_px: s.width_px, height_px: s.height_px, byte_length: s.byte_length,
          viewport: s.viewport ?? { width: s.width_px, height: s.height_px, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
          image_b64: s.image_b64,
        });
        stream.setStreamStatus((prev) => ({ ...prev, stale: false, revoked: false }));
        setFailure(null);
      } else {
        handleActionOutcome(shot.outcome, shot.error);
      }
    } finally { setLeaseBusy(false); }
  }, [activeAgentId, selectedInstance, selectedTab, client, stream, setFailure, setLeaseBusy, handleActionOutcome]);

  const refreshSnapshot = useCallback(async () => {
    if (!activeAgentId || !selectedInstance?.instance_id || !selectedTab) { return; }
    const res = await client.snapshot({ agent_id: activeAgentId, chrome_id: selectedInstance.chrome_id, expected_instance_id: selectedInstance.instance_id, tab_id: selectedTab.handle.tab_id, max_elements: 120, max_text_bytes: 8192 });
    if (res.outcome === 'ok' && res.snapshot) { setSnapshot(res.snapshot); setFailure(null); }
    else { handleActionOutcome(res.outcome, res.error); }
  }, [activeAgentId, selectedInstance, selectedTab, client, setFailure, handleActionOutcome]);

  useEffect(() => {
    if (inspectorOpen && selectedTab && selectedInstance?.instance_id && activeAgentId) {
      void refreshSnapshot();
    }
  }, [inspectorOpen, selectedTab, selectedInstance?.instance_id, activeAgentId, refreshSnapshot]);

  return { snapshot, setSnapshot, refreshCapture, refreshSnapshot };
}

function useChromeInventory(args: {
  client: ChromeClient;
  activeAgentId: string | null;
  activeAgentSupportsList: boolean;
  activeAgentOnline: boolean;
  documentHidden: boolean;
  selection: ChromeWorkspaceSelection;
  setSelection: React.Dispatch<React.SetStateAction<ChromeWorkspaceSelection>>;
  setFailure: (f: ChromeFailureDescriptor | null) => void;
  onClearFrame: () => void;
}) {
  const { client, activeAgentId, activeAgentSupportsList, activeAgentOnline, documentHidden, selection, setSelection, setFailure, onClearFrame } = args;
  const [availability, setAvailability] = useState<ChromeRuntimeAvailability | null>(null);
  const [instances, setInstances] = useState<ChromeInstanceView[]>([]);
  const [instanceReplaced, setInstanceReplaced] = useState(false);

  const instancesRefresh = usePullRefresh({
    context: ['chrome-instances', activeAgentId],
    active: !documentHidden,
    enabled: Boolean(activeAgentId && activeAgentSupportsList && activeAgentOnline),
    label: 'chrome-instances',
    policy: LIST_REFRESH_POLICY,
    pull: async () => client.list({ agent_id: activeAgentId! }),
    apply: (res) => {
      if (res.outcome !== 'ok') {
        const desc = classifyChromeOutcome(res.outcome, res.error);
        setFailure(desc);
        if (desc.clearFrame) { onClearFrame(); }
        return;
      }
      setAvailability(res.availability);
      setInstances(res.instances);
      setFailure(null);
      if (selection.chromeId) {
        const matched = res.instances.find((inst) => inst.chrome_id === selection.chromeId);
        setInstanceReplaced(Boolean(matched && selection.expectedInstanceId && matched.instance_id && matched.instance_id !== selection.expectedInstanceId));
      } else if (res.instances.length > 0) {
        const preferred = res.instances.find((i) => i.connection === 'connected' && i.lifecycle === 'running') ?? res.instances[0];
        setSelection((prev) => ({ ...prev, agentId: activeAgentId, chromeId: preferred.chrome_id, expectedInstanceId: preferred.instance_id }));
      }
    },
  });

  return { availability, instances, setInstances, instanceReplaced, setInstanceReplaced, instancesRefresh };
}

function useChromeTabsInventory(args: {
  client: ChromeClient;
  activeAgentId: string | null;
  activeAgentSupportsList: boolean;
  selectedInstance: ChromeInstanceView | null;
  instanceReplaced: boolean;
  documentHidden: boolean;
  selection: ChromeWorkspaceSelection;
  setSelection: React.Dispatch<React.SetStateAction<ChromeWorkspaceSelection>>;
  setFailure: (f: ChromeFailureDescriptor | null) => void;
  onRevoked: () => void;
  onStale: () => void;
}) {
  const { client, activeAgentId, activeAgentSupportsList, selectedInstance, instanceReplaced, documentHidden, selection, setSelection, setFailure, onRevoked, onStale } = args;
  const [tabs, setTabs] = useState<ChromeTabView[]>([]);

  const tabsRefresh = usePullRefresh({
    context: ['chrome-tabs', activeAgentId, selectedInstance?.chrome_id ?? null, selectedInstance?.instance_id ?? null],
    active: !documentHidden,
    enabled: Boolean(activeAgentId && selectedInstance?.instance_id && selectedInstance.connection === 'connected' && selectedInstance.lifecycle === 'running' && !instanceReplaced && (client.supportsUnit(activeAgentId, CHROME_AUTOMATION_UNITS.tabs) || activeAgentSupportsList)),
    label: 'chrome-tabs',
    policy: LIST_REFRESH_POLICY,
    pull: async () => client.tabs({ agent_id: activeAgentId!, chrome_id: selectedInstance!.chrome_id, expected_instance_id: selectedInstance!.instance_id! }),
    apply: (res) => {
      if (res.outcome !== 'ok') {
        const desc = classifyChromeOutcome(res.outcome, res.error);
        setFailure(desc);
        if (desc.clearFrame) { onRevoked(); }
        return;
      }
      setTabs(res.tabs);
      if (selection.tabId && !res.tabs.some((t) => t.handle.tab_id === selection.tabId) && res.tabs.length > 0) {
        onStale();
      } else if (!selection.tabId && res.tabs.length > 0) {
        const preferred = res.tabs.find((t) => t.active) ?? res.tabs[0];
        setSelection((prev) => ({ ...prev, tabId: preferred.handle.tab_id }));
      }
    },
  });

  return { tabs, setTabs, tabsRefresh };
}

function useChromeRemoteAuth(args: {
  client: ChromeClient;
  activeAgentId: string | null;
  selectedInstance: ChromeInstanceView | null;
  instanceReplaced: boolean;
  documentHidden: boolean;
  invalidateTabs: () => void;
  refreshInstances: () => void;
  setFailure: (f: ChromeFailureDescriptor | null) => void;
}) {
  const { client, activeAgentId, selectedInstance, instanceReplaced, documentHidden, invalidateTabs, refreshInstances, setFailure } = args;
  const [authStatus, setAuthStatus] = useState<ChromeAuthStatusResponseV1 | null>(null);
  const [authBusy, setAuthBusy] = useState(false);

  const isExternal = Boolean(selectedInstance && isExternalInstance(selectedInstance));
  const authSupported = Boolean(activeAgentId && client.supportsUnit(activeAgentId, CHROME_AUTOMATION_UNITS.authStatus));
  const authUnsupported = isExternal && !authSupported;

  const authRefresh = usePullRefresh({
    context: ['chrome-auth-status', activeAgentId, selectedInstance?.chrome_id ?? null, selectedInstance?.instance_id ?? null],
    active: !documentHidden,
    enabled: Boolean(activeAgentId && selectedInstance && isExternal && authSupported && !instanceReplaced),
    label: 'chrome-auth-status',
    policy: LIST_REFRESH_POLICY,
    pull: async () => client.authStatus({
      agent_id: activeAgentId!,
      chrome_id: selectedInstance!.chrome_id,
      expected_instance_id: selectedInstance!.instance_id ?? null,
    }),
    apply: (res) => {
      if (res.outcome === 'ok' || res.remote_control) {
        setAuthStatus(res);
      } else {
        setAuthStatus(res);
      }
    },
  });

  const { refresh: refreshAuthFn } = authRefresh;
  const refreshAuthStatus = useCallback(() => {
    void refreshAuthFn('manual');
  }, [refreshAuthFn]);

  const decideAuth = useCallback(async (req: ChromeAuthRequestView, decision: ChromeAuthDecision) => {
    if (!activeAgentId || !selectedInstance?.instance_id) { return false; }
    setAuthBusy(true);
    try {
      const res = await client.authDecide({
        agent_id: activeAgentId,
        chrome_id: selectedInstance.chrome_id,
        expected_instance_id: selectedInstance.instance_id,
        auth_request_id: req.auth_request_id,
        nonce: req.nonce,
        origin: req.origin,
        scope: req.scope,
        decision,
      });
      if (res.outcome !== 'ok') {
        setFailure(classifyChromeOutcome(res.outcome, res.error));
        return false;
      }
      setFailure(null);
      void refreshAuthFn('invalidate');
      invalidateTabs();
      refreshInstances();
      return true;
    } finally {
      setAuthBusy(false);
    }
  }, [activeAgentId, selectedInstance, client, refreshAuthFn, invalidateTabs, refreshInstances, setFailure]);

  const revokeOrigin = useCallback(async (origin: string | null) => {
    if (!activeAgentId || !selectedInstance) { return false; }
    setAuthBusy(true);
    try {
      const res = await client.authRevoke({
        agent_id: activeAgentId,
        chrome_id: selectedInstance.chrome_id,
        expected_instance_id: selectedInstance.instance_id ?? null,
        origin,
        reason: origin ? 'revoked_from_workspace' : 'revoked_all_from_workspace',
      });
      if (res.outcome !== 'ok') {
        setFailure(classifyChromeOutcome(res.outcome, res.error));
        return false;
      }
      setFailure(null);
      void refreshAuthFn('invalidate');
      invalidateTabs();
      refreshInstances();
      return true;
    } finally {
      setAuthBusy(false);
    }
  }, [activeAgentId, selectedInstance, client, refreshAuthFn, invalidateTabs, refreshInstances, setFailure]);

  return {
    authStatus: isExternal ? authStatus : null,
    authUnsupported,
    authBusy,
    decideAuth,
    revokeOrigin,
    refreshAuthStatus,
  };
}

function buildChromeSelectionHandlers(args: {
  client: ChromeClient;
  activeAgentId: string | null;
  selectedInstance: ChromeInstanceView | null;
  clearSelectionScope: (reason: string) => void;
  setInstances: React.Dispatch<React.SetStateAction<ChromeInstanceView[]>>;
  setTabs: React.Dispatch<React.SetStateAction<ChromeTabView[]>>;
  setSelection: React.Dispatch<React.SetStateAction<ChromeWorkspaceSelection>>;
  setInstanceReplaced: (v: boolean) => void;
  refreshTabsFn: (reason: 'manual' | 'invalidate') => unknown;
}) {
  const { client, activeAgentId, selectedInstance, clearSelectionScope, setInstances, setTabs, setSelection, setInstanceReplaced, refreshTabsFn } = args;
  return {
    selectAgent: (agentId: string) => { clearSelectionScope('agent_switched'); setInstances([]); setTabs([]); setSelection({ agentId, chromeId: null, expectedInstanceId: null, tabId: null, appDepth: 'instances', inspectorOpen: false }); },
    selectTab: (tab: ChromeTabView, nextDepth?: ChromeAppDepth) => {
      clearSelectionScope('tab_switched');
      setSelection((prev) => ({ ...prev, tabId: tab.handle.tab_id, appDepth: nextDepth ?? prev.appDepth }));
      if (activeAgentId && selectedInstance?.instance_id) {
        void client.tabActivate({ agent_id: activeAgentId, chrome_id: selectedInstance.chrome_id, expected_instance_id: selectedInstance.instance_id, tab_id: tab.handle.tab_id });
      }
    },
    setInspectorOpen: (open: boolean) => setSelection((prev) => ({ ...prev, inspectorOpen: open })),
    acceptReplacedInstance: () => {
      if (!selectedInstance) { return; }
      setInstanceReplaced(false);
      setSelection((prev) => ({ ...prev, expectedInstanceId: selectedInstance.instance_id, tabId: null }));
      void refreshTabsFn('manual');
    },
  };
}

export function useChromeWorkspace({ defaultAgent, agents, isPageVisible, client = chromeApi, holderId: holderIdProp }: UseChromeWorkspaceOptions) {
  const [selection, setSelection] = useAtom(chromeSelectionAtom);
  const holderId = useMemo(() => holderIdProp ?? getDefaultHolderId(), [holderIdProp]);
  const documentHidden = useDocumentHidden();
  const [failure, setFailure] = useState<ChromeFailureDescriptor | null>(null);

  const chromeAgents = useMemo(() => agents.filter((a) => agentSupportsChrome(a)), [agents]);
  const activeAgentId = selection.agentId ?? defaultAgent?.agent_id ?? null;
  const activeAgent = useMemo(
    () => agents.find((a) => a.agent_id === activeAgentId) ?? (defaultAgent?.agent_id === activeAgentId ? defaultAgent : undefined),
    [agents, activeAgentId, defaultAgent],
  );
  const activeAgentOnline = activeAgent ? activeAgent.status !== 'offline' : false;
  const activeAgentSupportsList = agentSupportsChrome(activeAgent);
  const clearFrameRef = useRef<() => void>(() => {});
  const revokedRef = useRef<() => void>(() => {});
  const staleRef = useRef<() => void>(() => {});
  const inv = useChromeInventory({
    client, activeAgentId, activeAgentSupportsList, activeAgentOnline, documentHidden,
    selection, setSelection, setFailure, onClearFrame: () => clearFrameRef.current(),
  });
  const { availability, instances, setInstances, instanceReplaced, setInstanceReplaced, instancesRefresh } = inv;
  const selectedInstance = useMemo(() => (selection.chromeId ? instances.find((i) => i.chrome_id === selection.chromeId) ?? null : null), [instances, selection.chromeId]);
  const tabsInv = useChromeTabsInventory({
    client, activeAgentId, activeAgentSupportsList, selectedInstance, instanceReplaced, documentHidden,
    selection, setSelection, setFailure, onRevoked: () => revokedRef.current(), onStale: () => staleRef.current(),
  });
  const { tabs, setTabs, tabsRefresh } = tabsInv;
  const selectedTab = useMemo(() => (selection.tabId ? tabs.find((t) => t.handle.tab_id === selection.tabId) ?? null : null), [tabs, selection.tabId]);

  const { refresh: refreshTabsFn } = tabsRefresh;
  const invalidateTabs = useCallback(() => { void refreshTabsFn('invalidate'); }, [refreshTabsFn]);
  const releaseLeaseRef = useRef<() => Promise<void>>(async () => {});
  const onRevokedOrDisconnected = useCallback(() => { void releaseLeaseRef.current(); }, []);

  const stream = useChromeStream({ client, activeAgentId, selectedInstance, selectedTab, isPageVisible, documentHidden, instanceReplaced, onRevokedOrDisconnected, onInvalidateTabs: invalidateTabs, setFailure });
  const { setFrame, setStreamStatus, stopActiveSubscription, resetStreamState } = stream;
  clearFrameRef.current = () => setFrame(null);
  revokedRef.current = () => { setFrame(null); setStreamStatus((prev) => ({ ...prev, revoked: true, active: false })); };
  staleRef.current = () => { setFrame(null); setStreamStatus((prev) => ({ ...prev, stale: true, active: false })); };

  const lease = useChromeLeaseControl({
    client, activeAgentId, selectedInstance, selectedTab, holderId, invalidateTabs, setFailure,
    onRevoked: useCallback(() => { setFrame(null); setStreamStatus((prev) => ({ ...prev, revoked: true, active: false })); }, [setFrame, setStreamStatus]),
  });
  const { releaseActiveLease, setLeaseBusy } = lease;
  releaseLeaseRef.current = releaseActiveLease;

  useEffect(() => () => { void stopActiveSubscription('unmounted'); void releaseActiveLease(); }, [stopActiveSubscription, releaseActiveLease]);
  useEffect(() => { if (documentHidden) { void stopActiveSubscription('backgrounded'); void releaseActiveLease(); } }, [documentHidden, stopActiveSubscription, releaseActiveLease]);

  const effectiveLease = useMemo<ChromeLeaseView | null>(() => {
    if (lease.localLease && selectedTab && selectedTab.lease?.lease_id === lease.localLease.lease_id) { return selectedTab.lease; }
    return lease.localLease ?? selectedTab?.lease ?? null;
  }, [lease.localLease, selectedTab]);
  const hasHumanControl = useMemo(() => isHumanLeaseActive(effectiveLease, holderId, Date.now()), [effectiveLease, holderId]);
  const inputGuard = useMemo(
    () => evaluateInputGuard({ instance: selectedInstance, tab: selectedTab, frame: stream.frame, lease: effectiveLease, holderId, revoked: stream.streamStatus.revoked, stale: stream.streamStatus.stale || instanceReplaced }),
    [selectedInstance, selectedTab, stream.frame, effectiveLease, holderId, stream.streamStatus.revoked, stream.streamStatus.stale, instanceReplaced],
  );

  const handleActionOutcome = useCallback((outcome: ChromeOutcomeCode, error?: string | null) => {
    if (outcome === 'ok') { setFailure(null); invalidateTabs(); return true; }
    const desc = classifyChromeOutcome(outcome, error);
    setFailure(desc);
    if (desc.clearFrame) { setFrame(null); setStreamStatus((prev) => ({ ...prev, revoked: true, active: false })); void releaseActiveLease(); }
    else if (outcome === 'stale') { setStreamStatus((prev) => ({ ...prev, stale: true })); }
    else if (outcome === 'conflict') { void releaseActiveLease(); }
    return false;
  }, [invalidateTabs, setFrame, setStreamStatus, releaseActiveLease]);

  const obs = useChromeObservation({ client, activeAgentId, selectedInstance, selectedTab, inspectorOpen: selection.inspectorOpen, stream, setFailure, setLeaseBusy, handleActionOutcome });
  const { setSnapshot } = obs;

  const clearSelectionScope = useCallback((reason: string) => {
    void stopActiveSubscription(reason);
    void releaseActiveLease();
    resetStreamState();
    setSnapshot(null);
    setFailure(null);
    setInstanceReplaced(false);
  }, [stopActiveSubscription, releaseActiveLease, resetStreamState, setSnapshot, setInstanceReplaced]);

  const selectInstance = useCallback((instance: ChromeInstanceView, nextDepth?: ChromeAppDepth) => {
    const same = instance.chrome_id === selection.chromeId && instance.instance_id === selection.expectedInstanceId;
    if (!same) { clearSelectionScope('instance_switched'); setTabs([]); }
    setSelection((prev) => ({
      ...prev, agentId: instance.agent_id, chromeId: instance.chrome_id,
      expectedInstanceId: instance.instance_id, tabId: same ? prev.tabId : null, appDepth: nextDepth ?? prev.appDepth,
    }));
    if (same) { void refreshTabsFn('invalidate'); }
  }, [selection.chromeId, selection.expectedInstanceId, clearSelectionScope, setTabs, setSelection, refreshTabsFn]);

  const actions = useChromeActions({
    client, activeAgentId, availability, selectedInstance, selectedTab, effectiveLease, inputGuard,
    onOutcome: handleActionOutcome, onFailure: setFailure, onRefreshInstances: () => instancesRefresh.refresh('manual'), onRefreshTabs: invalidateTabs,
    onSelectInstance: (inst) => selectInstance(inst),
    onTabOpened: (tabId) => setSelection((prev) => ({ ...prev, tabId })),
    onTabClosed: (tabId) => { if (selection.tabId === tabId) { clearSelectionScope('tab_closed'); setSelection((prev) => ({ ...prev, tabId: null })); } },
    onInstanceStopped: (chromeId) => { if (selection.chromeId === chromeId) { void stopActiveSubscription('instance_stopped'); void releaseActiveLease(); } },
    onInstanceDeleted: (chromeId) => { if (selection.chromeId === chromeId) { clearSelectionScope('instance_deleted'); setTabs([]); setSelection((prev) => ({ ...prev, chromeId: null, expectedInstanceId: null, tabId: null, appDepth: 'instances' })); } },
    onInstanceDisconnected: (chromeId) => { if (selection.chromeId === chromeId) { clearSelectionScope('instance_disconnected'); setTabs([]); } },
  });

  const { refresh: refreshInstancesFn } = instancesRefresh;
  const refreshInstances = useCallback(() => refreshInstancesFn('manual'), [refreshInstancesFn]);
  const refreshTabs = useCallback(() => refreshTabsFn('manual'), [refreshTabsFn]);
  const auth = useChromeRemoteAuth({ client, activeAgentId, selectedInstance, instanceReplaced, documentHidden, invalidateTabs, refreshInstances, setFailure });
  const setAppDepth = useCallback((appDepth: ChromeAppDepth) => {
    if (appDepth !== 'page') { void stopActiveSubscription('app_depth_pop'); void releaseActiveLease(); }
    setSelection((prev) => ({ ...prev, appDepth }));
  }, [stopActiveSubscription, releaseActiveLease, setSelection]);

  const selectionHandlers = buildChromeSelectionHandlers({
    client, activeAgentId, selectedInstance, clearSelectionScope, setInstances, setTabs, setSelection, setInstanceReplaced, refreshTabsFn,
  });

  return {
    activeAgentId, activeAgent, activeAgentOnline, activeAgentSupportsList, chromeAgents, availability,
    instances, selectedInstance, instanceReplaced, tabs, selectedTab, selection,
    frame: stream.frame, snapshot: obs.snapshot, streamStatus: stream.streamStatus, effectiveLease, hasHumanControl,
    leaseConflict: lease.leaseConflict, holderId, inputGuard, failure, lastEvent: stream.lastEvent,
    actionBusy: lease.leaseBusy || actions.busy || auth.authBusy, instancesStatus: instancesRefresh.status, tabsStatus: tabsRefresh.status,
    authStatus: auth.authStatus, authUnsupported: auth.authUnsupported, authBusy: auth.authBusy,
    decideAuth: auth.decideAuth, revokeOrigin: auth.revokeOrigin, refreshAuthStatus: auth.refreshAuthStatus,
    refreshInstances, refreshTabs, selectInstance, setAppDepth, ...selectionHandlers,
    takeControl: lease.takeControl, releaseControl: lease.releaseControl, refreshCapture: obs.refreshCapture, refreshSnapshot: obs.refreshSnapshot,
    ...actions,
  };
}

export type ChromeWorkspaceController = ReturnType<typeof useChromeWorkspace>;
