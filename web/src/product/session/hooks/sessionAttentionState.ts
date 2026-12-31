import { createContext, useContext } from 'react';
import type {
  ClientSessionEventListResponse,
  ProjectAttentionCount,
  SessionAttentionRequest,
  SessionEventRecord,
  SessionEventStreamFrame,
  SessionExecutionProjection,
} from '@/generated/protocol/core/server-session-event-list/v1';

export interface SessionAttentionSnapshotState {
  storeEpoch: string | null;
  watermarkOffset: string | null;
  openAttentionBySession: Map<string, SessionAttentionRequest[]>;
  executionBySession: Map<string, SessionExecutionProjection>;
  projectAttentionCounts: ProjectAttentionCount[];
  hadAttention: boolean;
}

export const EMPTY_SESSION_ATTENTION_SNAPSHOT: SessionAttentionSnapshotState = {
  storeEpoch: null,
  watermarkOffset: null,
  openAttentionBySession: new Map(),
  executionBySession: new Map(),
  projectAttentionCounts: [],
  hadAttention: false,
};

function parseOffset(offset: string | null | undefined): bigint {
  if (!offset) {
    return 0n;
  }
  try {
    return BigInt(offset);
  } catch {
    return 0n;
  }
}

function isOpenStatus(status: SessionAttentionRequest['status']): boolean {
  return status === 'pending' || status === 'acknowledged';
}

function buildAttentionMap(
  requests: readonly SessionAttentionRequest[],
): Map<string, SessionAttentionRequest[]> {
  const map = new Map<string, SessionAttentionRequest[]>();
  for (const req of requests) {
    if (!isOpenStatus(req.status)) {
      continue;
    }
    const existing = map.get(req.session_id);
    if (existing) {
      existing.push(req);
    } else {
      map.set(req.session_id, [req]);
    }
  }
  return map;
}

function buildExecutionMap(
  executions: readonly SessionExecutionProjection[],
): Map<string, SessionExecutionProjection> {
  const map = new Map<string, SessionExecutionProjection>();
  for (const exec of executions) {
    map.set(exec.session_id, exec);
  }
  return map;
}

export function applySessionEventSnapshot(
  prev: SessionAttentionSnapshotState,
  input: {
    storeEpoch: string;
    watermarkOffset: string;
    openAttention: readonly SessionAttentionRequest[];
    executionStates: readonly SessionExecutionProjection[];
    projectAttentionCounts: readonly ProjectAttentionCount[];
  },
): SessionAttentionSnapshotState {
  const openAttentionBySession = buildAttentionMap(input.openAttention);
  const executionBySession = buildExecutionMap(input.executionStates);
  return {
    storeEpoch: input.storeEpoch,
    watermarkOffset: input.watermarkOffset,
    openAttentionBySession,
    executionBySession,
    projectAttentionCounts: [...input.projectAttentionCounts],
    hadAttention: prev.hadAttention || openAttentionBySession.size > 0,
  };
}

export function applySessionEventListResponse(
  prev: SessionAttentionSnapshotState,
  response: ClientSessionEventListResponse,
): SessionAttentionSnapshotState {
  if (!response.ok) {
    return prev;
  }
  return applySessionEventSnapshot(prev, {
    storeEpoch: response.store_epoch,
    watermarkOffset: response.scanned_through_offset,
    openAttention: response.open_attention,
    executionStates: response.execution_states,
    projectAttentionCounts: response.project_attention_counts,
  });
}

function setOrDeleteAttentionList(
  map: Map<string, SessionAttentionRequest[]>,
  sessionId: string,
  list: SessionAttentionRequest[],
): void {
  if (list.length > 0) {
    map.set(sessionId, list);
  } else {
    map.delete(sessionId);
  }
}

function recomputeProjectAttentionCounts(
  openAttentionBySession: ReadonlyMap<string, SessionAttentionRequest[]>,
): ProjectAttentionCount[] {
  const byProject = new Map<
    string,
    { projectId: string | null; sessions: Set<string>; requestCount: number }
  >();
  for (const [sessionId, list] of openAttentionBySession.entries()) {
    for (const req of list) {
      if (!isOpenStatus(req.status)) {
        continue;
      }
      const key = req.project_id ?? '__unbound__';
      let bucket = byProject.get(key);
      if (!bucket) {
        bucket = {
          projectId: req.project_id ?? null,
          sessions: new Set(),
          requestCount: 0,
        };
        byProject.set(key, bucket);
      }
      bucket.sessions.add(sessionId);
      bucket.requestCount += 1;
    }
  }
  return Array.from(byProject.values()).map((bucket) => ({
    project_id: bucket.projectId,
    distinct_session_count: bucket.sessions.size,
    open_request_count: bucket.requestCount,
  }));
}

export function removeAttentionRequestFromSnapshot(
  prev: SessionAttentionSnapshotState,
  target: Pick<SessionAttentionRequest, 'session_id' | 'instance_id' | 'attention_ref'>,
): SessionAttentionSnapshotState {
  const existing = prev.openAttentionBySession.get(target.session_id);
  if (!existing) {
    return prev;
  }
  const filtered = existing.filter(
    (req) =>
      !(
        req.instance_id === target.instance_id &&
        req.attention_ref === target.attention_ref
      ),
  );
  if (filtered.length === existing.length) {
    return prev;
  }
  const nextAttention = new Map(prev.openAttentionBySession);
  setOrDeleteAttentionList(nextAttention, target.session_id, filtered);
  return {
    ...prev,
    openAttentionBySession: nextAttention,
    projectAttentionCounts: recomputeProjectAttentionCounts(nextAttention),
    hadAttention: prev.hadAttention || nextAttention.size > 0,
  };
}

function applyTerminatedSessionEvent(
  event: SessionEventRecord,
  nextAttention: Map<string, SessionAttentionRequest[]>,
  nextExecution: Map<string, SessionExecutionProjection>,
): void {
  const remaining = (nextAttention.get(event.session_id) ?? []).filter(
    (req) => req.instance_id !== event.instance_id,
  );
  setOrDeleteAttentionList(nextAttention, event.session_id, remaining);

  const exec = nextExecution.get(event.session_id);
  if (exec && exec.instance_id === event.instance_id) {
    nextExecution.delete(event.session_id);
  }
}

function applyAttentionMutation(
  event: SessionEventRecord,
  attention: SessionAttentionRequest | null | undefined,
  nextAttention: Map<string, SessionAttentionRequest[]>,
): void {
  if (attention) {
    const filtered = (nextAttention.get(event.session_id) ?? []).filter(
      (req) =>
        !(
          req.instance_id === attention.instance_id &&
          req.attention_ref === attention.attention_ref
        ),
    );
    if (isOpenStatus(attention.status)) {
      filtered.push(attention);
    }
    setOrDeleteAttentionList(nextAttention, event.session_id, filtered);
    return;
  }

  if (
    event.event_type === 'attention.resolved' &&
    event.detail.kind === 'attention_resolved'
  ) {
    const resolvedRef = event.detail.attention_ref;
    const filtered = (nextAttention.get(event.session_id) ?? []).filter(
      (req) =>
        !(req.instance_id === event.instance_id && req.attention_ref === resolvedRef),
    );
    setOrDeleteAttentionList(nextAttention, event.session_id, filtered);
  }
}

/**
 * Pure reducer applying one `SessionEventStreamFrame` with offset deduplication
 * (#5581, #5658 SC-03 & SC-04).
 */
export function reduceSessionEventFrame(
  prev: SessionAttentionSnapshotState,
  frame: SessionEventStreamFrame,
): SessionAttentionSnapshotState {
  if (frame.frame === 'snapshot') {
    return applySessionEventSnapshot(prev, {
      storeEpoch: frame.store_epoch,
      watermarkOffset: frame.watermark_offset,
      openAttention: frame.open_attention,
      executionStates: frame.execution_states,
      projectAttentionCounts: frame.project_attention_counts,
    });
  }

  if (frame.frame === 'checkpoint') {
    const alreadyCovered =
      prev.storeEpoch === frame.store_epoch &&
      parseOffset(frame.scanned_through_offset) <= parseOffset(prev.watermarkOffset);
    return alreadyCovered
      ? prev
      : {
          ...prev,
          storeEpoch: frame.store_epoch,
          watermarkOffset: frame.scanned_through_offset,
        };
  }

  if (frame.frame === 'reset_required') {
    return {
      ...prev,
      storeEpoch: null,
      watermarkOffset: null,
    };
  }

  if (
    prev.storeEpoch === frame.store_epoch &&
    parseOffset(frame.event.offset) <= parseOffset(prev.watermarkOffset)
  ) {
    return prev;
  }

  const nextAttention = new Map(prev.openAttentionBySession);
  const nextExecution = new Map(prev.executionBySession);
  if (frame.event.event_type === 'session.terminated') {
    applyTerminatedSessionEvent(frame.event, nextAttention, nextExecution);
  } else {
    applyAttentionMutation(frame.event, frame.attention, nextAttention);
  }
  if (frame.execution) {
    nextExecution.set(frame.event.session_id, frame.execution);
  }

  return {
    storeEpoch: frame.store_epoch,
    watermarkOffset: frame.scanned_through_offset,
    openAttentionBySession: nextAttention,
    executionBySession: nextExecution,
    projectAttentionCounts: recomputeProjectAttentionCounts(nextAttention),
    hadAttention: prev.hadAttention || nextAttention.size > 0,
  };
}

export interface SessionAttentionContextValue {
  openAttentionBySession: ReadonlyMap<string, SessionAttentionRequest[]>;
  executionBySession: ReadonlyMap<string, SessionExecutionProjection>;
  projectAttentionCounts: readonly ProjectAttentionCount[];
  acknowledgedRefs: ReadonlySet<string>;
  /** True once at least one attention request has been active in this session/fixture. */
  attentionSectionActive: boolean;
  /** True when the live stream/server connection is disconnected or stale. */
  streamStale: boolean;
  acknowledgeRequest: (request: SessionAttentionRequest) => Promise<void>;
  dismissRequest: (request: SessionAttentionRequest) => Promise<void>;
}

const DEFAULT_CONTEXT_VALUE: SessionAttentionContextValue = {
  openAttentionBySession: EMPTY_SESSION_ATTENTION_SNAPSHOT.openAttentionBySession,
  executionBySession: EMPTY_SESSION_ATTENTION_SNAPSHOT.executionBySession,
  projectAttentionCounts: EMPTY_SESSION_ATTENTION_SNAPSHOT.projectAttentionCounts,
  acknowledgedRefs: new Set(),
  attentionSectionActive: false,
  streamStale: false,
  acknowledgeRequest: async () => {},
  dismissRequest: async () => {},
};

export const SessionAttentionContext =
  createContext<SessionAttentionContextValue>(DEFAULT_CONTEXT_VALUE);

export function useSessionAttention(): SessionAttentionContextValue {
  return useContext(SessionAttentionContext);
}
