import { useCallback, useEffect, useRef, useState } from 'react';
import type { ChromeClient } from '../ChromePlugin';
import type {
  ChromeEvent,
  ChromeInstanceView,
  ChromeTabView,
  ChromeViewFrame,
  ChromeViewStreamMode,
} from '../contracts';
import { classifyChromeOutcome, type ChromeFailureDescriptor } from '../model';

export interface ChromeStreamStatus {
  active: boolean;
  mode: ChromeViewStreamMode | null;
  subscriptionId: string | null;
  droppedFrames: number;
  endedReason: string | null;
  stale: boolean;
  revoked: boolean;
}

export const INITIAL_STREAM_STATUS: ChromeStreamStatus = {
  active: false,
  mode: null,
  subscriptionId: null,
  droppedFrames: 0,
  endedReason: null,
  stale: false,
  revoked: false,
};

interface StreamTarget {
  agentId: string;
  chromeId: string;
  instanceId: string;
  tabId: string;
}

interface StreamContext {
  client: ChromeClient;
  target: StreamTarget;
  eventSeqRef: React.MutableRefObject<number>;
  isCurrent: () => boolean;
  setFrame: (frame: ChromeViewFrame | null) => void;
  setStreamStatus: React.Dispatch<React.SetStateAction<ChromeStreamStatus>>;
  setFailure: (failure: ChromeFailureDescriptor | null) => void;
  setLastEvent: (event: ChromeEvent | null) => void;
  onRevokedOrDisconnected: () => void;
  onInvalidateTabs: () => void;
}

async function fallbackScreenshot(ctx: StreamContext): Promise<boolean> {
  const shot = await ctx.client.screenshot({
    agent_id: ctx.target.agentId,
    chrome_id: ctx.target.chromeId,
    expected_instance_id: ctx.target.instanceId,
    tab_id: ctx.target.tabId,
    full_page: false,
  });
  if (!ctx.isCurrent() || shot.outcome !== 'ok' || !shot.screenshot) {
    return false;
  }
  const s = shot.screenshot;
  ctx.setFrame({
    handle: s.handle,
    subscription_id: 'screenshot-fallback',
    mode: 'screenshot_refresh',
    document_epoch: s.document_epoch,
    frame_seq: 1,
    timestamp_ms: Date.now(),
    mime_type: s.mime_type,
    width_px: s.width_px,
    height_px: s.height_px,
    byte_length: s.byte_length,
    viewport: s.viewport ?? { width: s.width_px, height: s.height_px, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
    image_b64: s.image_b64,
  });
  ctx.setStreamStatus({
    active: false,
    mode: 'screenshot_refresh',
    subscriptionId: null,
    droppedFrames: 0,
    endedReason: 'screencast_unsupported',
    stale: false,
    revoked: false,
  });
  return true;
}

async function pollEventsOnce(ctx: StreamContext): Promise<'continue' | 'stop'> {
  try {
    const evRes = await ctx.client.events({
      agent_id: ctx.target.agentId,
      chrome_id: ctx.target.chromeId,
      expected_instance_id: ctx.target.instanceId,
      after_seq: ctx.eventSeqRef.current,
      limit: 20,
    });
    if (!ctx.isCurrent() || evRes.outcome !== 'ok') {
      return 'continue';
    }
    ctx.eventSeqRef.current = Math.max(ctx.eventSeqRef.current, evRes.latest_seq);
    for (const ev of evRes.events) {
      ctx.setLastEvent(ev);
      if (ev.kind === 'access_revoked' && (!ev.tab_id || ev.tab_id === ctx.target.tabId)) {
        ctx.setFrame(null);
        ctx.setStreamStatus((prev) => ({ ...prev, active: false, revoked: true, endedReason: 'access_revoked' }));
        ctx.setFailure(classifyChromeOutcome('permission_denied', ev.detail));
        ctx.onRevokedOrDisconnected();
        return 'stop';
      }
      if (ev.kind === 'instance_disconnected') {
        ctx.setStreamStatus((prev) => ({ ...prev, active: false, stale: true, endedReason: 'instance_disconnected' }));
        ctx.setFailure(classifyChromeOutcome('offline', ev.detail));
        ctx.onRevokedOrDisconnected();
        return 'stop';
      }
      if (ev.kind === 'tab_updated' || ev.kind === 'tab_removed' || ev.kind === 'lease_changed') {
        ctx.onInvalidateTabs();
      }
    }
  } catch {
    // Event read failure never blocks frame delivery or control
  }
  return 'continue';
}

async function runFrameLoop(ctx: StreamContext, subscriptionId: string, initialSeq: number): Promise<void> {
  let lastSeq = initialSeq;
  while (ctx.isCurrent()) {
    const next = await ctx.client.viewFrame({
      agent_id: ctx.target.agentId,
      chrome_id: ctx.target.chromeId,
      expected_instance_id: ctx.target.instanceId,
      tab_id: ctx.target.tabId,
      subscription_id: subscriptionId,
      after_frame_seq: lastSeq,
      ack_frame_seq: lastSeq > 0 ? lastSeq : null,
      wait_ms: 1500,
    });
    if (!ctx.isCurrent()) {
      return;
    }
    if (next.outcome !== 'ok') {
      const desc = classifyChromeOutcome(next.outcome, next.error);
      ctx.setFailure(desc);
      if (desc.clearFrame) {
        ctx.setFrame(null);
      }
      ctx.setStreamStatus((prev) => ({
        ...prev,
        active: false,
        endedReason: next.ended_reason ?? next.outcome,
        stale: next.outcome === 'stale',
        revoked: next.outcome === 'permission_denied',
      }));
      return;
    }
    if (next.frame && next.frame.handle.tab_id === ctx.target.tabId) {
      lastSeq = next.frame.frame_seq;
      ctx.setFrame(next.frame);
    }
    ctx.setStreamStatus((prev) => ({
      ...prev,
      active: next.active,
      droppedFrames: next.dropped_frames,
      endedReason: next.ended_reason ?? null,
    }));
    if (!next.active || (await pollEventsOnce(ctx)) === 'stop') {
      return;
    }
  }
}

async function startStreamSession(
  ctx: StreamContext,
  activeSubRef: React.MutableRefObject<(StreamTarget & { subscriptionId: string }) | null>,
): Promise<void> {
  try {
    const sub = await ctx.client.viewSubscribe({
      agent_id: ctx.target.agentId,
      chrome_id: ctx.target.chromeId,
      expected_instance_id: ctx.target.instanceId,
      tab_id: ctx.target.tabId,
      max_width: 1280,
      max_height: 800,
      quality: 75,
    });
    if (!ctx.isCurrent()) {
      if (sub.subscription_id) {
        void ctx.client.viewUnsubscribe({
          agent_id: ctx.target.agentId,
          chrome_id: ctx.target.chromeId,
          expected_instance_id: ctx.target.instanceId,
          tab_id: ctx.target.tabId,
          subscription_id: sub.subscription_id,
        });
      }
      return;
    }
    if (sub.outcome !== 'ok' || !sub.subscription_id) {
      if (sub.outcome === 'unsupported' && (await fallbackScreenshot(ctx))) {
        return;
      }
      const desc = classifyChromeOutcome(sub.outcome, sub.error);
      ctx.setFailure(desc);
      if (desc.clearFrame) {
        ctx.setFrame(null);
        ctx.setStreamStatus({ ...INITIAL_STREAM_STATUS, endedReason: sub.outcome, revoked: true });
      }
      return;
    }
    activeSubRef.current = { ...ctx.target, subscriptionId: sub.subscription_id };
    const initSeq = sub.initial_frame ? sub.initial_frame.frame_seq : 0;
    if (sub.initial_frame) {
      ctx.setFrame(sub.initial_frame);
    }
    ctx.setStreamStatus({
      active: true,
      mode: sub.mode ?? 'screenshot_refresh',
      subscriptionId: sub.subscription_id,
      droppedFrames: 0,
      endedReason: null,
      stale: false,
      revoked: false,
    });
    await runFrameLoop(ctx, sub.subscription_id, initSeq);
  } catch (err) {
    if (ctx.isCurrent()) {
      ctx.setFailure({
        category: 'offline',
        title: 'View stream interrupted',
        detail: err instanceof Error ? err.message : 'Unable to stream remote page.',
        clearFrame: false,
      });
      ctx.setStreamStatus((prev) => ({ ...prev, active: false, stale: true, endedReason: 'transport_error' }));
    }
  }
}

export interface UseChromeStreamOptions {
  client: ChromeClient;
  activeAgentId: string | null;
  selectedInstance: ChromeInstanceView | null;
  selectedTab: ChromeTabView | null;
  isPageVisible: boolean;
  documentHidden: boolean;
  instanceReplaced: boolean;
  onRevokedOrDisconnected: () => void;
  onInvalidateTabs: () => void;
  setFailure: (failure: ChromeFailureDescriptor | null) => void;
}

export function useChromeStream(opts: UseChromeStreamOptions) {
  const {
    client, activeAgentId, selectedInstance, selectedTab,
    isPageVisible, documentHidden, instanceReplaced,
    onRevokedOrDisconnected, onInvalidateTabs, setFailure,
  } = opts;
  const [frame, setFrame] = useState<ChromeViewFrame | null>(null);
  const [streamStatus, setStreamStatus] = useState<ChromeStreamStatus>(INITIAL_STREAM_STATUS);
  const [lastEvent, setLastEvent] = useState<ChromeEvent | null>(null);

  const activeSubRef = useRef<(StreamTarget & { subscriptionId: string }) | null>(null);
  const streamGenRef = useRef(0);
  const eventSeqRef = useRef(0);

  const stopActiveSubscription = useCallback(async (reason: string) => {
    streamGenRef.current += 1;
    const current = activeSubRef.current;
    activeSubRef.current = null;
    if (current) {
      try {
        await client.viewUnsubscribe({
          agent_id: current.agentId,
          chrome_id: current.chromeId,
          expected_instance_id: current.instanceId,
          tab_id: current.tabId,
          subscription_id: current.subscriptionId,
        });
      } catch {
        // Best-effort teardown
      }
    }
    setStreamStatus((prev) => ({ ...prev, active: false, subscriptionId: null, endedReason: reason }));
  }, [client]);

  const resetStreamState = useCallback(() => {
    eventSeqRef.current = 0;
    setFrame(null);
    setStreamStatus(INITIAL_STREAM_STATUS);
  }, []);

  const targetChromeId = selectedInstance?.chrome_id ?? null;
  const targetInstanceId = selectedInstance?.instance_id ?? null;
  const targetTabId = selectedTab?.handle.tab_id ?? null;
  const canStream =
    isPageVisible && !documentHidden && Boolean(activeAgentId) && Boolean(targetInstanceId) &&
    selectedInstance?.connection === 'connected' && selectedInstance?.lifecycle === 'running' &&
    !instanceReplaced && Boolean(targetTabId) && !streamStatus.revoked;

  useEffect(() => {
    if (!canStream || !activeAgentId || !targetChromeId || !targetInstanceId || !targetTabId) {
      void stopActiveSubscription('inactive');
      return undefined;
    }
    const gen = ++streamGenRef.current;
    let cancelled = false;
    const ctx: StreamContext = {
      client,
      target: { agentId: activeAgentId, chromeId: targetChromeId, instanceId: targetInstanceId, tabId: targetTabId },
      eventSeqRef,
      isCurrent: () => !cancelled && streamGenRef.current === gen,
      setFrame,
      setStreamStatus,
      setFailure,
      setLastEvent,
      onRevokedOrDisconnected,
      onInvalidateTabs,
    };
    void startStreamSession(ctx, activeSubRef);
    return () => {
      cancelled = true;
      void stopActiveSubscription('scope_changed');
    };
  }, [canStream, activeAgentId, targetChromeId, targetInstanceId, targetTabId, client, stopActiveSubscription, onRevokedOrDisconnected, onInvalidateTabs, setFailure]);

  return { frame, setFrame, streamStatus, setStreamStatus, lastEvent, stopActiveSubscription, resetStreamState };
}
