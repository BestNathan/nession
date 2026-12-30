import { useCallback, useEffect, useRef, useState } from 'react';
import type {
  TimerRunLogChunk,
  TimerRunLogPayload,
  TimerRunLogResponsePayload,
  TimerRunTimelineResponsePayload,
} from '../TimerPlugin';

export interface RunObservabilityState {
  tlLoading: boolean;
  tlError: string | null;
  tlResponse: TimerRunTimelineResponsePayload | null;
  logLoading: boolean;
  logError: string | null;
  logAvailable: boolean | null;
  logUnavailableReason: string | null;
  logChunks: TimerRunLogChunk[];
  logHasMore: boolean;
  logTruncated: boolean;
  retryTimeline: () => void;
  ensureLogLoaded: () => void;
  loadOlderLog: () => void;
  refreshTailLog: () => void;
}

function mergeChunks(prev: TimerRunLogChunk[], incoming: TimerRunLogChunk[], prepend: boolean): TimerRunLogChunk[] {
  const seen = new Set(prev.map((c) => c.offset));
  const fresh = incoming.filter((c) => !seen.has(c.offset));
  return prepend ? [...fresh, ...prev] : [...prev, ...fresh];
}

export function useRunObservability(
  timerId: string,
  runId: string,
  onLoadTimeline: (timerId: string, runId: string) => Promise<TimerRunTimelineResponsePayload>,
  onLoadLog: (payload: TimerRunLogPayload) => Promise<TimerRunLogResponsePayload>,
): RunObservabilityState {
  const [tlLoading, setTlLoading] = useState(true);
  const [tlError, setTlError] = useState<string | null>(null);
  const [tlResponse, setTlResponse] = useState<TimerRunTimelineResponsePayload | null>(null);

  const [logLoaded, setLogLoaded] = useState(false);
  const [logLoading, setLogLoading] = useState(false);
  const [logError, setLogError] = useState<string | null>(null);
  const [logAvailable, setLogAvailable] = useState<boolean | null>(null);
  const [logUnavailableReason, setLogUnavailableReason] = useState<string | null>(null);
  const [logChunks, setLogChunks] = useState<TimerRunLogChunk[]>([]);
  const [logHasMore, setLogHasMore] = useState(false);
  const [logTruncated, setLogTruncated] = useState(false);
  const nextOffsetRef = useRef<number>(0);

  const fetchTimeline = useCallback(async () => {
    setTlLoading(true);
    setTlError(null);
    try {
      const resp = await onLoadTimeline(timerId, runId);
      if (!resp.success) {
        setTlError(resp.error ?? 'Failed to fetch timeline');
      } else {
        setTlResponse(resp);
      }
    } catch (err) {
      setTlError(err instanceof Error ? err.message : 'Failed to fetch timeline');
    } finally {
      setTlLoading(false);
    }
  }, [onLoadTimeline, runId, timerId]);

  useEffect(() => {
    void fetchTimeline();
  }, [fetchTimeline]);

  const fetchInitialLog = useCallback(async () => {
    setLogLoaded(true);
    setLogLoading(true);
    setLogError(null);
    try {
      const resp = await onLoadLog({ timer_id: timerId, run_id: runId, tail_lines: 200 });
      if (!resp.success) {
        setLogError(resp.error ?? 'Failed to fetch execution log');
        return;
      }
      setLogAvailable(resp.available);
      setLogUnavailableReason(resp.unavailable_reason ?? null);
      setLogChunks(resp.chunks ?? []);
      setLogHasMore(resp.has_more);
      setLogTruncated(resp.truncated);
      nextOffsetRef.current = resp.next_offset;
    } catch (err) {
      setLogError(err instanceof Error ? err.message : 'Failed to fetch execution log');
    } finally {
      setLogLoading(false);
    }
  }, [onLoadLog, runId, timerId]);

  const loadOlderLog = useCallback(async () => {
    setLogLoading(true);
    setLogError(null);
    try {
      const resp = await onLoadLog({ timer_id: timerId, run_id: runId, cursor_offset: logChunks[0]?.offset ?? 0, tail_lines: 200 });
      if (!resp.success || !resp.available) {
        return;
      }
      setLogChunks((prev) => mergeChunks(prev, resp.chunks ?? [], true));
      setLogHasMore(resp.has_more);
      setLogTruncated((prev) => prev || resp.truncated);
    } finally {
      setLogLoading(false);
    }
  }, [logChunks, onLoadLog, runId, timerId]);

  const refreshTailLog = useCallback(async () => {
    if (!logAvailable) {
      await fetchInitialLog();
      return;
    }
    setLogLoading(true);
    setLogError(null);
    try {
      const resp = await onLoadLog({ timer_id: timerId, run_id: runId, cursor_offset: nextOffsetRef.current });
      if (!resp.success || !resp.available) {
        setLogAvailable(resp.available);
        setLogUnavailableReason(resp.unavailable_reason ?? null);
        return;
      }
      if ((resp.chunks ?? []).length > 0) {
        setLogChunks((prev) => mergeChunks(prev, resp.chunks ?? [], false));
      }
      nextOffsetRef.current = resp.next_offset;
      setLogTruncated((prev) => prev || resp.truncated);
    } finally {
      setLogLoading(false);
    }
  }, [fetchInitialLog, logAvailable, onLoadLog, runId, timerId]);

  return {
    tlLoading,
    tlError,
    tlResponse,
    logLoading,
    logError,
    logAvailable,
    logUnavailableReason,
    logChunks,
    logHasMore,
    logTruncated,
    retryTimeline: () => { void fetchTimeline(); },
    ensureLogLoaded: () => { if (!logLoaded) { void fetchInitialLog(); } },
    loadOlderLog: () => { void loadOlderLog(); },
    refreshTailLog: () => { void refreshTailLog(); },
  };
}
