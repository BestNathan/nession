import { useCallback, useState } from 'react';
import type { ChromeClient } from '../ChromePlugin';
import type {
  ChromeActionTarget,
  ChromeCoordinateTarget,
  ChromeInstanceView,
  ChromeLeaseView,
  ChromeOutcomeCode,
  ChromeRuntimeAvailability,
  ChromeTabView,
} from '../contracts';
import {
  classifyChromeOutcome,
  isExternalInstance,
  normalizeNavigateUrl,
  validateManagedCreateDraft,
  type ChromeFailureDescriptor,
  type ChromeInputGuardResult,
  type ManagedCreateDraft,
} from '../model';

let reqSeq = 0;
function nextRequestId(prefix: string): string {
  reqSeq += 1;
  return `${prefix}-${Date.now()}-${reqSeq}`;
}

export interface UseChromeActionsOptions {
  client: ChromeClient;
  activeAgentId: string | null;
  availability: ChromeRuntimeAvailability | null;
  selectedInstance: ChromeInstanceView | null;
  selectedTab: ChromeTabView | null;
  effectiveLease: ChromeLeaseView | null;
  inputGuard: ChromeInputGuardResult;
  onOutcome: (outcome: ChromeOutcomeCode, error?: string | null) => boolean;
  onFailure: (failure: ChromeFailureDescriptor | null) => void;
  onRefreshInstances: () => Promise<unknown>;
  onRefreshTabs: () => void;
  onSelectInstance: (instance: ChromeInstanceView) => void;
  onTabOpened: (tabId: string) => void;
  onTabClosed: (tabId: string) => void;
  onInstanceStopped: (chromeId: string) => void;
  onInstanceDeleted: (chromeId: string) => void;
  onInstanceDisconnected: (chromeId: string) => void;
}

function useChromePageMutations(opts: UseChromeActionsOptions, setBusy: (v: boolean) => void) {
  const { client, activeAgentId, selectedInstance, selectedTab, effectiveLease, inputGuard, onOutcome } = opts;

  const mutationScope = useCallback(() => {
    if (!inputGuard.allowed || !activeAgentId || !selectedInstance?.instance_id || !selectedTab || !effectiveLease) {
      return null;
    }
    return {
      agent_id: activeAgentId,
      chrome_id: selectedInstance.chrome_id,
      expected_instance_id: selectedInstance.instance_id,
      tab_id: selectedTab.handle.tab_id,
      expected_document_epoch: selectedTab.document_epoch,
      lease_id: effectiveLease.lease_id,
      lease_generation: effectiveLease.lease_generation,
    };
  }, [inputGuard.allowed, activeAgentId, selectedInstance, selectedTab, effectiveLease]);

  const navigate = useCallback(async (rawUrl: string) => {
    const scope = mutationScope();
    const url = normalizeNavigateUrl(rawUrl);
    if (!scope || !url) { return false; }
    setBusy(true);
    try {
      const res = await client.navigate({ ...scope, url, request_id: nextRequestId('nav') });
      return onOutcome(res.outcome, res.error);
    } finally {
      setBusy(false);
    }
  }, [mutationScope, client, onOutcome, setBusy]);

  const goBack = useCallback(async () => {
    const scope = mutationScope();
    if (!scope) { return false; }
    const res = await client.back({ ...scope, request_id: nextRequestId('back') });
    return onOutcome(res.outcome, res.error);
  }, [mutationScope, client, onOutcome]);

  const goForward = useCallback(async () => {
    const scope = mutationScope();
    if (!scope) { return false; }
    const res = await client.forward({ ...scope, request_id: nextRequestId('forward') });
    return onOutcome(res.outcome, res.error);
  }, [mutationScope, client, onOutcome]);

  const reloadPage = useCallback(async (ignoreCache = false) => {
    const scope = mutationScope();
    if (!scope) { return false; }
    const res = await client.reload({ ...scope, ignore_cache: ignoreCache, request_id: nextRequestId('reload') });
    return onOutcome(res.outcome, res.error);
  }, [mutationScope, client, onOutcome]);

  const clickTarget = useCallback(async (target: ChromeActionTarget) => {
    const scope = mutationScope();
    if (!scope) { return false; }
    const res = await client.click({ ...scope, target, button: 'left', click_count: 1, request_id: nextRequestId('click') });
    return onOutcome(res.outcome, res.error);
  }, [mutationScope, client, onOutcome]);

  const clickCoordinate = useCallback((coordinate: ChromeCoordinateTarget) => clickTarget({ coordinate }), [clickTarget]);

  const typeText = useCallback(async (text: string, submit = false, target?: ChromeActionTarget | null, clear = false) => {
    const scope = mutationScope();
    if (!scope) { return false; }
    const res = await client.typeText({ ...scope, target: target ?? null, text, clear, submit, request_id: nextRequestId('type') });
    return onOutcome(res.outcome, res.error);
  }, [mutationScope, client, onOutcome]);

  const pressKey = useCallback(async (key: string, modifiers: string[] = []) => {
    const scope = mutationScope();
    if (!scope) { return false; }
    const res = await client.press({ ...scope, key, modifiers, request_id: nextRequestId('press') });
    return onOutcome(res.outcome, res.error);
  }, [mutationScope, client, onOutcome]);

  const scrollViewport = useCallback(async (deltaX: number, deltaY: number, x?: number | null, y?: number | null) => {
    const scope = mutationScope();
    if (!scope) { return false; }
    const res = await client.scroll({ ...scope, delta_x: deltaX, delta_y: deltaY, x: x ?? null, y: y ?? null, request_id: nextRequestId('scroll') });
    return onOutcome(res.outcome, res.error);
  }, [mutationScope, client, onOutcome]);

  return { navigate, goBack, goForward, reloadPage, clickTarget, clickCoordinate, typeText, pressKey, scrollViewport };
}

function useChromeInstanceLifecycle(opts: UseChromeActionsOptions, setBusy: (v: boolean) => void) {
  const { client, activeAgentId, availability, onFailure, onRefreshInstances, onSelectInstance, onInstanceStopped, onInstanceDeleted, onInstanceDisconnected } = opts;

  const createManagedInstance = useCallback(async (draft: ManagedCreateDraft) => {
    if (!activeAgentId) { return { ok: false, error: 'No Agent selected.' }; }
    const validation = validateManagedCreateDraft(draft, availability);
    if (!validation.valid) { return { ok: false, error: validation.errors[0] ?? 'Invalid instance configuration.' }; }
    setBusy(true);
    try {
      const res = await client.create({ agent_id: activeAgentId, display_name: validation.trimmedName, mode: draft.mode, persistence: draft.persistence, auto_start: draft.autoStart });
      if (res.outcome === 'ok' && res.instance) {
        onFailure(null);
        await onRefreshInstances();
        onSelectInstance(res.instance);
        return { ok: true, instance: res.instance };
      }
      const desc = classifyChromeOutcome(res.outcome, res.error);
      onFailure(desc);
      return { ok: false, error: desc.detail };
    } finally {
      setBusy(false);
    }
  }, [activeAgentId, availability, client, onFailure, onRefreshInstances, onSelectInstance, setBusy]);

  const startInstance = useCallback(async (instance: ChromeInstanceView) => {
    if (isExternalInstance(instance)) { return false; }
    setBusy(true);
    try {
      const res = await client.start({ agent_id: instance.agent_id, chrome_id: instance.chrome_id, expected_instance_id: instance.instance_id });
      if (res.outcome === 'ok') { await onRefreshInstances(); return true; }
      onFailure(classifyChromeOutcome(res.outcome, res.error));
      return false;
    } finally { setBusy(false); }
  }, [client, onRefreshInstances, onFailure, setBusy]);

  const stopInstance = useCallback(async (instance: ChromeInstanceView) => {
    if (isExternalInstance(instance)) { return false; }
    setBusy(true);
    try {
      const res = await client.stop({ agent_id: instance.agent_id, chrome_id: instance.chrome_id, expected_instance_id: instance.instance_id });
      if (res.outcome === 'ok') { onInstanceStopped(instance.chrome_id); await onRefreshInstances(); return true; }
      onFailure(classifyChromeOutcome(res.outcome, res.error));
      return false;
    } finally { setBusy(false); }
  }, [client, onInstanceStopped, onRefreshInstances, onFailure, setBusy]);

  const deleteInstance = useCallback(async (instance: ChromeInstanceView, confirmPurge: boolean) => {
    if (isExternalInstance(instance)) { return false; }
    setBusy(true);
    try {
      const res = await client.delete({ agent_id: instance.agent_id, chrome_id: instance.chrome_id, expected_instance_id: instance.instance_id, confirm_purge: confirmPurge });
      if (res.outcome === 'ok') { onInstanceDeleted(instance.chrome_id); await onRefreshInstances(); return true; }
      onFailure(classifyChromeOutcome(res.outcome, res.error));
      return false;
    } finally { setBusy(false); }
  }, [client, onInstanceDeleted, onRefreshInstances, onFailure, setBusy]);

  const disconnectInstance = useCallback(async (instance: ChromeInstanceView) => {
    setBusy(true);
    try {
      const res = await client.disconnect({ agent_id: instance.agent_id, chrome_id: instance.chrome_id, expected_instance_id: instance.instance_id });
      if (res.outcome === 'ok') { onInstanceDisconnected(instance.chrome_id); await onRefreshInstances(); return true; }
      onFailure(classifyChromeOutcome(res.outcome, res.error));
      return false;
    } finally { setBusy(false); }
  }, [client, onInstanceDisconnected, onRefreshInstances, onFailure, setBusy]);

  return { createManagedInstance, startInstance, stopInstance, deleteInstance, disconnectInstance };
}

export function useChromeActions(opts: UseChromeActionsOptions) {
  const { client, activeAgentId, selectedInstance, effectiveLease, onFailure, onRefreshTabs, onTabOpened, onTabClosed } = opts;
  const [busy, setBusy] = useState(false);

  const pageMutations = useChromePageMutations(opts, setBusy);
  const lifecycle = useChromeInstanceLifecycle(opts, setBusy);

  const openNewTab = useCallback(async (url = 'about:blank') => {
    if (!activeAgentId || !selectedInstance?.instance_id) { return false; }
    setBusy(true);
    try {
      const res = await client.tabOpen({ agent_id: activeAgentId, chrome_id: selectedInstance.chrome_id, expected_instance_id: selectedInstance.instance_id, url, activate: true, request_id: nextRequestId('tab-open') });
      if (res.outcome === 'ok' && res.tab) { onTabOpened(res.tab.handle.tab_id); onRefreshTabs(); return true; }
      onFailure(classifyChromeOutcome(res.outcome, res.error));
      return false;
    } finally { setBusy(false); }
  }, [activeAgentId, selectedInstance, client, onTabOpened, onRefreshTabs, onFailure]);

  const closeTab = useCallback(async (tab: ChromeTabView) => {
    if (!activeAgentId || !selectedInstance?.instance_id || !effectiveLease) {
      onFailure({ category: 'conflict', title: 'Take control before closing tab', detail: 'Closing a tab requires an active human control lease.', clearFrame: false });
      return false;
    }
    setBusy(true);
    try {
      const res = await client.tabClose({ agent_id: activeAgentId, chrome_id: selectedInstance.chrome_id, expected_instance_id: selectedInstance.instance_id, tab_id: tab.handle.tab_id, lease_id: effectiveLease.lease_id, lease_generation: effectiveLease.lease_generation, request_id: nextRequestId('tab-close') });
      if (res.outcome === 'ok' && res.closed) { onTabClosed(tab.handle.tab_id); onRefreshTabs(); return true; }
      onFailure(classifyChromeOutcome(res.outcome, res.error));
      return false;
    } finally { setBusy(false); }
  }, [activeAgentId, selectedInstance, effectiveLease, client, onTabClosed, onRefreshTabs, onFailure]);

  return { busy, openNewTab, closeTab, ...pageMutations, ...lifecycle };
}
