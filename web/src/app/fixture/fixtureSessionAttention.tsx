import {
  useCallback,
  useEffect,
  useMemo,
  useState,
  type Dispatch,
  type ReactNode,
  type SetStateAction,
} from 'react';
import type {
  SessionAttentionRequest,
  SessionEventStreamFrame,
  SessionExecutionProjection,
} from '@/generated/protocol/core/server-session-event-list/v1';
import {
  applySessionEventSnapshot,
  EMPTY_SESSION_ATTENTION_SNAPSHOT,
  reduceSessionEventFrame,
  SessionAttentionContext,
  type SessionAttentionContextValue,
  type SessionAttentionSnapshotState,
} from '@/product/session/hooks/sessionAttentionState';
import {
  loadPersistedAcknowledgedRefs,
  savePersistedAcknowledgedRefs,
} from '@/product/session/model/sessionAttention';
import { PROJECT_ONE, PROJECT_TWO } from './fixtureProjects';
import { FIXTURE_INSTANCES } from './fixtureSessions';

/** Matches `FIXTURE_FROZEN_TIME` (`2026-09-01T12:00:00Z`). */
const FROZEN_NOW_MS = Date.parse('2026-09-01T12:00:00Z');
const MIN_MS = 60_000;

export interface FixtureSessionAttentionController {
  resolveRequest: (sessionId: string, attentionRef: string, instanceId?: string) => void;
  addUrgentRequest: (
    sessionId: string,
    attentionRef: string,
    title: string,
    options?: {
      reference?: string;
      providerId?: string;
      instanceId?: string;
      summary?: string;
    },
  ) => void;
  terminateSession: (sessionId: string) => void;
  setStreamStale: (stale: boolean) => void;
}

declare global {
  interface Window {
    nessionFixtureSessionAttention?: FixtureSessionAttentionController;
  }
}

function buildCanonicalOpenAttention(): SessionAttentionRequest[] {
  return [
    {
      attention_ref: 'perm-1',
      agent_id: 'devbox-01',
      session_id: 'devbox-01:fix-terminal-reconnect',
      instance_id: FIXTURE_INSTANCES['devbox-01:fix-terminal-reconnect'],
      project_id: PROJECT_ONE,
      execution_ref: 'turn-101',
      source: { kind: 'provider', provider_id: 'agy', provenance: 'native' },
      reason: 'approval',
      severity: 'urgent',
      title: 'Permission required',
      summary: 'Allow database migration command in worktree',
      reference: 'acp:tool-call-1',
      revision: 1,
      created_at_ms: FROZEN_NOW_MS - 12 * MIN_MS,
      updated_at_ms: FROZEN_NOW_MS - 12 * MIN_MS,
      status: 'pending',
    },
    {
      attention_ref: 'input-2',
      agent_id: 'devbox-01',
      session_id: 'devbox-01:fix-terminal-reconnect',
      instance_id: FIXTURE_INSTANCES['devbox-01:fix-terminal-reconnect'],
      project_id: PROJECT_ONE,
      execution_ref: 'turn-101',
      source: { kind: 'provider', provider_id: 'agy', provenance: 'native' },
      reason: 'input',
      severity: 'normal',
      title: 'Input required',
      summary: 'Confirm target rollback policy before proceeding',
      reference: 'acp:question-2',
      revision: 1,
      created_at_ms: FROZEN_NOW_MS - 7 * MIN_MS,
      updated_at_ms: FROZEN_NOW_MS - 7 * MIN_MS,
      status: 'pending',
    },
    {
      attention_ref: 'auth-1',
      agent_id: 'sg-prod',
      session_id: 'sg-prod:prod-shell',
      instance_id: FIXTURE_INSTANCES['sg-prod:prod-shell'],
      project_id: PROJECT_ONE,
      execution_ref: 'turn-204',
      source: {
        kind: 'provider',
        provider_id: 'claude-code',
        provenance: 'native',
      },
      reason: 'auth',
      severity: 'normal',
      title: 'Authentication required',
      summary: 'Provider token expired while awaiting deployment check',
      reference: 'claude:conv-204',
      revision: 1,
      created_at_ms: FROZEN_NOW_MS - 52 * MIN_MS,
      updated_at_ms: FROZEN_NOW_MS - 52 * MIN_MS,
      status: 'pending',
    },
    {
      attention_ref: 'approval-3',
      agent_id: 'macbook',
      session_id: 'macbook:review-pr-561',
      instance_id: FIXTURE_INSTANCES['macbook:review-pr-561'],
      project_id: PROJECT_ONE,
      execution_ref: 'turn-309',
      source: {
        kind: 'provider',
        provider_id: 'claude-code',
        provenance: 'native',
      },
      reason: 'approval',
      severity: 'normal',
      title: 'Release approval',
      summary: 'Approve PR #561 verification plan',
      reference: 'claude:conv-309',
      revision: 1,
      created_at_ms: FROZEN_NOW_MS - 36 * MIN_MS,
      updated_at_ms: FROZEN_NOW_MS - 36 * MIN_MS,
      status: 'pending',
    },
  ];
}

function buildCanonicalExecutionStates(): SessionExecutionProjection[] {
  return [
    {
      agent_id: 'devbox-01',
      session_id: 'devbox-01:fix-terminal-reconnect',
      instance_id: FIXTURE_INSTANCES['devbox-01:fix-terminal-reconnect'],
      project_id: PROJECT_ONE,
      execution: 'running',
      execution_ref: 'turn-101',
      provider_id: 'agy',
      provenance: 'native',
      updated_at_ms: FROZEN_NOW_MS - 2 * MIN_MS,
      last_meaningful_at_ms: FROZEN_NOW_MS - 2 * MIN_MS,
    },
    {
      agent_id: 'macbook',
      session_id: 'macbook:review-pr-561',
      instance_id: FIXTURE_INSTANCES['macbook:review-pr-561'],
      project_id: PROJECT_ONE,
      execution: 'waiting',
      execution_ref: 'turn-309',
      provider_id: 'claude-code',
      provenance: 'native',
      updated_at_ms: FROZEN_NOW_MS - 8 * MIN_MS,
      last_meaningful_at_ms: FROZEN_NOW_MS - 8 * MIN_MS,
    },
    {
      agent_id: 'sg-prod',
      session_id: 'sg-prod:prod-shell',
      instance_id: FIXTURE_INSTANCES['sg-prod:prod-shell'],
      project_id: PROJECT_ONE,
      execution: 'running',
      execution_ref: 'turn-204',
      provider_id: 'claude-code',
      provenance: 'native',
      updated_at_ms: FROZEN_NOW_MS - 15 * MIN_MS,
      last_meaningful_at_ms: FROZEN_NOW_MS - 15 * MIN_MS,
    },
    {
      agent_id: 'devbox-01',
      session_id: 'devbox-01:design-system',
      instance_id: FIXTURE_INSTANCES['devbox-01:design-system'],
      project_id: PROJECT_TWO,
      execution: 'completed',
      execution_ref: 'turn-410',
      provider_id: 'codex',
      provenance: 'native',
      updated_at_ms: FROZEN_NOW_MS - 20 * MIN_MS,
      last_meaningful_at_ms: FROZEN_NOW_MS - 20 * MIN_MS,
    },
    {
      agent_id: 'devbox-01',
      session_id: 'devbox-01:staging-deploy',
      instance_id: FIXTURE_INSTANCES['devbox-01:staging-deploy'],
      execution: 'running',
      execution_ref: 'turn-512',
      provider_id: 'agy',
      provenance: 'native',
      updated_at_ms: FROZEN_NOW_MS - MIN_MS,
      last_meaningful_at_ms: FROZEN_NOW_MS - MIN_MS,
    },
    {
      agent_id: 'macbook',
      session_id: 'macbook:dotfiles',
      instance_id: FIXTURE_INSTANCES['macbook:dotfiles'],
      execution: 'idle',
      provider_id: 'shell',
      provenance: 'observed',
      updated_at_ms: FROZEN_NOW_MS - 45 * MIN_MS,
      last_meaningful_at_ms: FROZEN_NOW_MS - 45 * MIN_MS,
    },
  ];
}

function buildCanonicalFixtureSnapshot(): SessionAttentionSnapshotState {
  return applySessionEventSnapshot(EMPTY_SESSION_ATTENTION_SNAPSHOT, {
    storeEpoch: 'fixture-epoch-1',
    watermarkOffset: '10',
    openAttention: buildCanonicalOpenAttention(),
    executionStates: buildCanonicalExecutionStates(),
    projectAttentionCounts: [
      {
        project_id: PROJECT_ONE,
        distinct_session_count: 3,
        open_request_count: 4,
      },
    ],
  });
}

function buildResolveFrame(input: {
  storeEpoch: string;
  offsetStr: string;
  sessionId: string;
  attentionRef: string;
  instanceId?: string;
}): SessionEventStreamFrame {
  const { storeEpoch, offsetStr, sessionId, attentionRef } = input;
  const instanceId =
    input.instanceId ??
    FIXTURE_INSTANCES[sessionId] ??
    '11111111-1111-4111-8111-111111111111';
  return {
    frame: 'event',
    store_epoch: storeEpoch,
    scanned_through_offset: offsetStr,
    event: {
      offset: offsetStr,
      event_id: `fixture-resolve-${offsetStr}`,
      agent_id: sessionId.split(':')[0] ?? 'devbox-01',
      session_id: sessionId,
      instance_id: instanceId,
      event_type: 'attention.resolved',
      source: { kind: 'provider', provider_id: 'agy', provenance: 'native' },
      occurred_at_ms: FROZEN_NOW_MS,
      recorded_at_ms: FROZEN_NOW_MS,
      source_gap_before: false,
      detail: {
        kind: 'attention_resolved',
        attention_ref: attentionRef,
        status: 'resolved',
        reason: 'source_confirmed',
      },
    },
  };
}

function buildUrgentFrame(input: {
  storeEpoch: string;
  offsetStr: string;
  sessionId: string;
  attentionRef: string;
  title: string;
  reference?: string;
  providerId?: string;
  instanceId?: string;
  summary?: string;
}): SessionEventStreamFrame {
  const { storeEpoch, offsetStr, sessionId, attentionRef, title } = input;
  const instanceId =
    input.instanceId ??
    FIXTURE_INSTANCES[sessionId] ??
    '22222222-2222-4222-8222-222222222222';
  const agentId = sessionId.split(':')[0] ?? 'devbox-01';
  const providerId = input.providerId ?? 'codex';
  const summary = input.summary ?? 'Urgent source-reported approval';
  const request: SessionAttentionRequest = {
    attention_ref: attentionRef,
    agent_id: agentId,
    session_id: sessionId,
    instance_id: instanceId,
    project_id:
      sessionId === 'devbox-01:design-system' ? PROJECT_TWO : PROJECT_ONE,
    source: { kind: 'provider', provider_id: providerId, provenance: 'native' },
    reason: 'approval',
    severity: 'urgent',
    title,
    summary,
    ...(input.reference ? { reference: input.reference } : {}),
    revision: 1,
    created_at_ms: FROZEN_NOW_MS - MIN_MS,
    updated_at_ms: FROZEN_NOW_MS - MIN_MS,
    status: 'pending',
  };
  return {
    frame: 'event',
    store_epoch: storeEpoch,
    scanned_through_offset: offsetStr,
    event: {
      offset: offsetStr,
      event_id: `fixture-open-${offsetStr}`,
      agent_id: agentId,
      session_id: sessionId,
      instance_id: instanceId,
      project_id: request.project_id,
      event_type: 'attention.required',
      source: request.source,
      occurred_at_ms: FROZEN_NOW_MS,
      recorded_at_ms: FROZEN_NOW_MS,
      source_gap_before: false,
      detail: {
        kind: 'attention_required',
        attention_ref: attentionRef,
        reason: 'approval',
        severity: 'urgent',
        title,
        summary: request.summary,
        ...(input.reference ? { reference: input.reference } : {}),
      },
    },
    attention: request,
  };
}

function buildTerminateFrame(
  storeEpoch: string,
  offsetStr: string,
  sessionId: string,
): SessionEventStreamFrame {
  const instanceId =
    FIXTURE_INSTANCES[sessionId] ?? '11111111-1111-4111-8111-111111111111';
  const agentId = sessionId.split(':')[0] ?? 'devbox-01';
  return {
    frame: 'event',
    store_epoch: storeEpoch,
    scanned_through_offset: offsetStr,
    event: {
      offset: offsetStr,
      event_id: `fixture-term-${offsetStr}`,
      agent_id: agentId,
      session_id: sessionId,
      instance_id: instanceId,
      event_type: 'session.terminated',
      source: { kind: 'runtime', provenance: 'observed' },
      occurred_at_ms: FROZEN_NOW_MS,
      recorded_at_ms: FROZEN_NOW_MS,
      source_gap_before: false,
      detail: {
        kind: 'lifecycle',
        status: 'terminated',
        reason: 'session_terminated',
      },
    },
  };
}

function useInstallFixtureAttentionController(
  activeScenario: boolean,
  setSnapshot: Dispatch<SetStateAction<SessionAttentionSnapshotState>>,
  setStreamStale: Dispatch<SetStateAction<boolean>>,
) {
  useEffect(() => {
    if (!activeScenario || typeof window === 'undefined') {
      return undefined;
    }
    let nextOffset = 20;
    window.nessionFixtureSessionAttention = {
      resolveRequest: (sessionId, attentionRef, instanceId) => {
        nextOffset += 1;
        const offsetStr = String(nextOffset);
        setSnapshot((prev) =>
          reduceSessionEventFrame(
            prev,
            buildResolveFrame({
              storeEpoch: prev.storeEpoch ?? 'fixture-epoch-1',
              offsetStr,
              sessionId,
              attentionRef,
              instanceId,
            }),
          ),
        );
      },
      addUrgentRequest: (sessionId, attentionRef, title, options) => {
        nextOffset += 1;
        const offsetStr = String(nextOffset);
        setSnapshot((prev) =>
          reduceSessionEventFrame(
            prev,
            buildUrgentFrame({
              storeEpoch: prev.storeEpoch ?? 'fixture-epoch-1',
              offsetStr,
              sessionId,
              attentionRef,
              title,
              ...options,
            }),
          ),
        );
      },
      terminateSession: (sessionId) => {
        nextOffset += 1;
        const offsetStr = String(nextOffset);
        setSnapshot((prev) =>
          reduceSessionEventFrame(
            prev,
            buildTerminateFrame(
              prev.storeEpoch ?? 'fixture-epoch-1',
              offsetStr,
              sessionId,
            ),
          ),
        );
      },
      setStreamStale: (stale) => {
        setStreamStale(stale);
      },
    };
    return () => {
      delete window.nessionFixtureSessionAttention;
    };
  }, [activeScenario, setSnapshot, setStreamStale]);
}

function applyFixtureDismissRequest(
  prev: SessionAttentionSnapshotState,
  request: SessionAttentionRequest,
): SessionAttentionSnapshotState {
  const nextOffset = String((BigInt(prev.watermarkOffset ?? '0') || 0n) + 1n);
  const storeEpoch = prev.storeEpoch ?? 'fixture-epoch';
  const now = Date.now();
  return reduceSessionEventFrame(prev, {
    frame: 'event',
    store_epoch: storeEpoch,
    scanned_through_offset: nextOffset,
    event: {
      offset: nextOffset,
      event_id: `fixture-dismiss-${nextOffset}`,
      agent_id: request.agent_id,
      session_id: request.session_id,
      instance_id: request.instance_id,
      project_id: request.project_id ?? null,
      event_type: 'attention.resolved',
      source: {
        kind: 'server',
        provider_id: request.source.provider_id ?? null,
        provenance: 'observed',
      },
      occurred_at_ms: now,
      recorded_at_ms: now,
      source_gap_before: false,
      detail: {
        kind: 'attention_resolved',
        attention_ref: request.attention_ref,
        status: 'resolved',
        reason: 'user_dismissed',
      },
    },
    attention: {
      ...request,
      status: 'resolved',
      resolution_reason: 'user_dismissed',
      revision: request.revision + 1,
      updated_at_ms: now,
    },
    execution: null,
  });
}

export function FixtureSessionAttentionProvider({
  search,
  children,
}: {
  search: string;
  children: ReactNode;
}) {
  const params = new URLSearchParams(search);
  const scenario = params.get('sessionAttention');
  const activeScenario = scenario === 'canonical';
  const controllerEnabled = activeScenario || params.get('codingAgent') === 'native';

  const [snapshot, setSnapshot] = useState<SessionAttentionSnapshotState>(() =>
    activeScenario
      ? buildCanonicalFixtureSnapshot()
      : EMPTY_SESSION_ATTENTION_SNAPSHOT,
  );
  const [streamStale, setStreamStale] = useState(false);
  const [acknowledgedRefs, setAcknowledgedRefs] = useState<Set<string>>(() =>
    loadPersistedAcknowledgedRefs('fixture'),
  );

  useEffect(() => {
    setSnapshot(
      activeScenario
        ? buildCanonicalFixtureSnapshot()
        : EMPTY_SESSION_ATTENTION_SNAPSHOT,
    );
    setStreamStale(false);
  }, [activeScenario]);

  useInstallFixtureAttentionController(
    controllerEnabled,
    setSnapshot,
    setStreamStale,
  );

  const acknowledgeRequest = useCallback(
    async (request: SessionAttentionRequest) => {
      const refKey = `${request.instance_id}:${request.attention_ref}`;
      setAcknowledgedRefs((prev) => {
        const next = new Set(prev);
        next.add(refKey);
        savePersistedAcknowledgedRefs('fixture', next);
        return next;
      });
    },
    [],
  );

  const dismissRequest = useCallback(
    async (request: SessionAttentionRequest) => {
      const refKey = `${request.instance_id}:${request.attention_ref}`;
      setSnapshot((prev) => applyFixtureDismissRequest(prev, request));
      setAcknowledgedRefs((prev) => {
        if (!prev.has(refKey)) {
          return prev;
        }
        const next = new Set(prev);
        next.delete(refKey);
        savePersistedAcknowledgedRefs('fixture', next);
        return next;
      });
    },
    [],
  );

  const value = useMemo<SessionAttentionContextValue>(
    () => ({
      openAttentionBySession: snapshot.openAttentionBySession,
      executionBySession: snapshot.executionBySession,
      projectAttentionCounts: snapshot.projectAttentionCounts,
      acknowledgedRefs,
      attentionSectionActive:
        activeScenario ||
        snapshot.hadAttention ||
        snapshot.openAttentionBySession.size > 0,
      streamStale,
      acknowledgeRequest,
      dismissRequest,
    }),
    [
      snapshot,
      acknowledgedRefs,
      activeScenario,
      streamStale,
      acknowledgeRequest,
      dismissRequest,
    ],
  );

  return (
    <SessionAttentionContext.Provider value={value}>
      {children}
    </SessionAttentionContext.Provider>
  );
}
