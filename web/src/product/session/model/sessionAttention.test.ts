import { beforeEach, describe, expect, it } from 'vitest';
import {
  buildActiveFilterChips,
  buildNeedsAttentionQueue,
  computeProjectAttentionCounts,
  dedupeSessionAttentionRequests,
  EMPTY_SESSION_MULTI_FILTERS,
  filterOrdinarySessions,
  loadPersistedAcknowledgedRefs,
  loadPersistedProjectFilters,
  projectOrthogonalSessionStatus,
  resolveSessionCodingAgentBinding,
  resolveSessionRowActivity,
  savePersistedAcknowledgedRefs,
  savePersistedProjectFilters,
  toggleMultiFilterValue,
} from './sessionAttention';
import { consumeSseBlocks } from '@/product/session/sessionEventStream';
import {
  applySessionEventSnapshot,
  EMPTY_SESSION_ATTENTION_SNAPSHOT,
  reduceSessionEventFrame,
} from '@/product/session/hooks/sessionAttentionState';
import type {
  SessionAttentionRequest,
  SessionExecutionProjection,
} from '@/generated/protocol/core/server-session-event-list/v1';
import type { Project } from '@/product/project/types';
import type { Agent, Session } from '@/types';

const AGENTS: Agent[] = [
  {
    agent_id: 'devbox-01',
    hostname: 'devbox-01',
    display_name: 'devbox-01',
    ip_address: '10.0.0.1',
    port: 19091,
    status: 'online',
    session_count: 3,
    last_heartbeat: '2026-09-01T08:00:00Z',
    registered_at: '2026-08-01T00:00:00Z',
  },
  {
    agent_id: 'macbook',
    hostname: 'macbook',
    display_name: 'macbook',
    ip_address: '10.0.0.2',
    port: 19091,
    status: 'online',
    session_count: 2,
    last_heartbeat: '2026-09-01T08:00:00Z',
    registered_at: '2026-08-01T00:00:00Z',
  },
  {
    agent_id: 'sg-prod',
    hostname: 'sg-prod',
    display_name: 'sg-prod',
    ip_address: '10.0.0.3',
    port: 19091,
    status: 'offline',
    session_count: 1,
    last_heartbeat: '2026-09-01T07:00:00Z',
    registered_at: '2026-08-01T00:00:00Z',
  },
];

const PROJECTS: Project[] = [
  {
    project_id: 'proj-nession',
    name: 'Nession',
    locations: [],
    created_at: 1,
    updated_at: 1,
  },
  {
    project_id: 'proj-vol',
    name: 'Vol',
    locations: [],
    created_at: 1,
    updated_at: 1,
  },
];

const SESSIONS: Session[] = [
  {
    session_id: 'devbox-01:agy-urgent',
    agent_id: 'devbox-01',
    session_name: 'agy-urgent',
    status: 'active',
    window_count: 1,
    attached_clients: 1,
    foreground_command: 'agy',
    last_activity: '2026-09-01T08:00:00Z',
    instance_id: '11111111-1111-4111-8111-111111111111',
    project_id: 'proj-nession',
  },
  {
    session_id: 'devbox-01:agy-normal',
    agent_id: 'devbox-01',
    session_name: 'agy-normal',
    status: 'active',
    window_count: 1,
    attached_clients: 0,
    foreground_command: 'agy',
    last_activity: '2026-09-01T07:50:00Z',
    instance_id: '22222222-2222-4222-8222-222222222222',
    project_id: 'proj-nession',
  },
  {
    session_id: 'sg-prod:claude-offline',
    agent_id: 'sg-prod',
    session_name: 'claude-offline',
    status: 'active',
    window_count: 1,
    attached_clients: 0,
    foreground_command: 'claude',
    last_activity: '2026-09-01T07:30:00Z',
    instance_id: '33333333-3333-4333-8333-333333333333',
    project_id: 'proj-nession',
  },
  {
    session_id: 'devbox-01:agy-running',
    agent_id: 'devbox-01',
    session_name: 'agy-running',
    status: 'active',
    window_count: 1,
    attached_clients: 0,
    foreground_command: 'agy',
    last_activity: '2026-09-01T08:05:00Z',
    instance_id: '44444444-4444-4444-8444-444444444444',
    project_id: 'proj-nession',
  },
  {
    session_id: 'macbook:codex-done',
    agent_id: 'macbook',
    session_name: 'codex-done',
    status: 'detached',
    window_count: 1,
    attached_clients: 0,
    foreground_command: 'codex',
    last_activity: '2026-09-01T07:20:00Z',
    instance_id: '55555555-5555-4555-8555-555555555555',
    project_id: 'proj-nession',
  },
  {
    session_id: 'macbook:shell-idle',
    agent_id: 'macbook',
    session_name: 'shell-idle',
    status: 'detached',
    window_count: 1,
    attached_clients: 0,
    foreground_command: 'zsh',
    last_activity: '2026-09-01T07:00:00Z',
    instance_id: '66666666-6666-4666-8666-666666666666',
    project_id: 'proj-vol',
  },
];

function makeRequest(
  overrides: Partial<SessionAttentionRequest> &
    Pick<SessionAttentionRequest, 'attention_ref' | 'session_id' | 'instance_id' | 'agent_id'>,
): SessionAttentionRequest {
  return {
    project_id: 'proj-nession',
    source: { kind: 'provider', provider_id: 'agy', provenance: 'native' },
    reason: 'approval',
    severity: 'normal',
    title: 'Approval needed',
    summary: 'Confirm step',
    revision: 1,
    created_at_ms: 1000,
    updated_at_ms: 1000,
    status: 'pending',
    ...overrides,
  };
}

describe('sessionAttention domain model (#5658)', () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it('projects orthogonal status axes with attention > offline > execution precedence and clamps offline execution to unknown (SC-02)', () => {
    const requests = new Map<string, SessionAttentionRequest[]>([
      [
        'sg-prod:claude-offline',
        [
          makeRequest({
            attention_ref: 'auth-1',
            session_id: 'sg-prod:claude-offline',
            instance_id: '33333333-3333-4333-8333-333333333333',
            agent_id: 'sg-prod',
          }),
        ],
      ],
    ]);
    const executions = new Map<string, SessionExecutionProjection>([
      [
        'sg-prod:claude-offline',
        {
          agent_id: 'sg-prod',
          session_id: 'sg-prod:claude-offline',
          instance_id: '33333333-3333-4333-8333-333333333333',
          execution: 'running',
          provider_id: 'claude-code',
          provenance: 'native',
          updated_at_ms: 500,
          last_meaningful_at_ms: 500,
        },
      ],
    ]);

    const status = projectOrthogonalSessionStatus({
      session: SESSIONS[2],
      agent: AGENTS[2],
      staleAgentIds: new Set(),
      serverConnected: true,
      openAttentionBySession: requests,
      executionBySession: executions,
    });

    expect(status.precedence).toBe('attention');
    expect(status.connectivity).toBe('offline');
    expect(status.execution).toBe('unknown');
    expect(status.openRequests).toHaveLength(1);
  });

  it('orders Needs attention urgent first then longest waiting, aggregates multi-request Sessions, and counts distinct Sessions per Project (SC-03)', () => {
    const requests = new Map<string, SessionAttentionRequest[]>([
      [
        'devbox-01:agy-urgent',
        [
          makeRequest({
            attention_ref: 'r1',
            session_id: 'devbox-01:agy-urgent',
            instance_id: '11111111-1111-4111-8111-111111111111',
            agent_id: 'devbox-01',
            severity: 'urgent',
            created_at_ms: 5_000,
          }),
          makeRequest({
            attention_ref: 'r2',
            session_id: 'devbox-01:agy-urgent',
            instance_id: '11111111-1111-4111-8111-111111111111',
            agent_id: 'devbox-01',
            severity: 'normal',
            created_at_ms: 6_000,
          }),
        ],
      ],
      [
        'devbox-01:agy-normal',
        [
          makeRequest({
            attention_ref: 'r3',
            session_id: 'devbox-01:agy-normal',
            instance_id: '22222222-2222-4222-8222-222222222222',
            agent_id: 'devbox-01',
            severity: 'normal',
            created_at_ms: 3_000,
          }),
        ],
      ],
      [
        'sg-prod:claude-offline',
        [
          makeRequest({
            attention_ref: 'r4',
            session_id: 'sg-prod:claude-offline',
            instance_id: '33333333-3333-4333-8333-333333333333',
            agent_id: 'sg-prod',
            severity: 'normal',
            created_at_ms: 1_000,
          }),
        ],
      ],
    ]);

    const queue = buildNeedsAttentionQueue({
      sessions: SESSIONS,
      agents: AGENTS,
      projects: PROJECTS,
      staleAgentIds: [],
      serverConnected: true,
      projectScope: 'all',
      openAttentionBySession: requests,
      executionBySession: new Map(),
      acknowledgedRefs: new Set(['11111111-1111-4111-8111-111111111111:r1']),
    });

    expect(queue.map((item) => item.session.session_id)).toEqual([
      'devbox-01:agy-urgent',
      'sg-prod:claude-offline',
      'devbox-01:agy-normal',
    ]);
    expect(queue[0].requestCount).toBe(2);
    expect(queue[0].allAcknowledged).toBe(false);

    const counts = computeProjectAttentionCounts({
      sessions: SESSIONS,
      openAttentionBySession: requests,
    });
    expect(counts.totalDistinctSessions).toBe(3);
    expect(counts.byProjectId.get('proj-nession')).toBe(3);
  });

  it('evaluates multi-select filters with OR within dimensions, AND across dimensions, per-project persistence, and leaves Needs attention independent (SC-01)', () => {
    const requests = new Map<string, SessionAttentionRequest[]>([
      [
        'devbox-01:agy-urgent',
        [
          makeRequest({
            attention_ref: 'r1',
            session_id: 'devbox-01:agy-urgent',
            instance_id: '11111111-1111-4111-8111-111111111111',
            agent_id: 'devbox-01',
            severity: 'urgent',
          }),
        ],
      ],
    ]);
    const executions = new Map<string, SessionExecutionProjection>([
      [
        'devbox-01:agy-running',
        {
          agent_id: 'devbox-01',
          session_id: 'devbox-01:agy-running',
          instance_id: '44444444-4444-4444-8444-444444444444',
          execution: 'running',
          provider_id: 'agy',
          provenance: 'native',
          updated_at_ms: 1000,
          last_meaningful_at_ms: 1000,
        },
      ],
      [
        'macbook:codex-done',
        {
          agent_id: 'macbook',
          session_id: 'macbook:codex-done',
          instance_id: '55555555-5555-4555-8555-555555555555',
          execution: 'completed',
          provider_id: 'codex',
          provenance: 'native',
          updated_at_ms: 1000,
          last_meaningful_at_ms: 1000,
        },
      ],
      [
        'macbook:shell-idle',
        {
          agent_id: 'macbook',
          session_id: 'macbook:shell-idle',
          instance_id: '66666666-6666-4666-8666-666666666666',
          execution: 'idle',
          provider_id: 'shell',
          provenance: 'observed',
          updated_at_ms: 1000,
          last_meaningful_at_ms: 1000,
        },
      ],
    ]);

    // OR within status: Running OR Completed -> 2 sessions
    let filters = toggleMultiFilterValue(EMPTY_SESSION_MULTI_FILTERS, 'status', 'running');
    filters = toggleMultiFilterValue(filters, 'status', 'completed');
    const orResult = filterOrdinarySessions({
      sessions: SESSIONS,
      agents: AGENTS,
      projects: PROJECTS,
      staleAgentIds: [],
      serverConnected: true,
      projectScope: 'project:proj-nession',
      searchQuery: '',
      filters,
      openAttentionBySession: requests,
      executionBySession: executions,
    });
    expect(orResult.matching.map((s) => s.session_id)).toEqual([
      'devbox-01:agy-running',
      'macbook:codex-done',
    ]);

    // AND across Provider: Codex -> narrows to 1 session
    filters = toggleMultiFilterValue(filters, 'provider', 'codex');
    const andResult = filterOrdinarySessions({
      sessions: SESSIONS,
      agents: AGENTS,
      projects: PROJECTS,
      staleAgentIds: [],
      serverConnected: true,
      projectScope: 'project:proj-nession',
      searchQuery: '',
      filters,
      openAttentionBySession: requests,
      executionBySession: executions,
    });
    expect(andResult.matching.map((s) => s.session_id)).toEqual(['macbook:codex-done']);

    // Needs attention queue remains unaffected by ordinary filters!
    const queue = buildNeedsAttentionQueue({
      sessions: SESSIONS,
      agents: AGENTS,
      projects: PROJECTS,
      staleAgentIds: [],
      serverConnected: true,
      projectScope: 'project:proj-nession',
      openAttentionBySession: requests,
      executionBySession: executions,
      acknowledgedRefs: new Set(),
    });
    expect(queue).toHaveLength(1);

    // Per-project persistence isolates proj-nession from proj-vol
    savePersistedProjectFilters('srv-1', 'project:proj-nession', filters);
    expect(loadPersistedProjectFilters('srv-1', 'project:proj-vol')).toEqual(
      EMPTY_SESSION_MULTI_FILTERS,
    );
    expect(loadPersistedProjectFilters('srv-1', 'project:proj-nession')).toEqual(filters);
    expect(buildActiveFilterChips(filters, [])).toHaveLength(3);

    savePersistedAcknowledgedRefs('srv-1', new Set(['inst:r1']));
    expect(loadPersistedAcknowledgedRefs('srv-1').has('inst:r1')).toBe(true);
  });

  it('parses SSE stream blocks, deduplicates snapshot+replay offsets, and retains open attention on reset_required (SC-04)', () => {
    const snap = applySessionEventSnapshot(EMPTY_SESSION_ATTENTION_SNAPSHOT, {
      storeEpoch: 'ep-1',
      watermarkOffset: '5',
      openAttention: [
        makeRequest({
          attention_ref: 'r1',
          session_id: 'devbox-01:agy-urgent',
          instance_id: '11111111-1111-4111-8111-111111111111',
          agent_id: 'devbox-01',
        }),
      ],
      executionStates: [],
      projectAttentionCounts: [],
    });

    // Duplicate offset <= 5 is ignored
    const afterDup = reduceSessionEventFrame(snap, {
      frame: 'event',
      store_epoch: 'ep-1',
      scanned_through_offset: '5',
      event: {
        offset: '5',
        event_id: 'evt-5',
        agent_id: 'devbox-01',
        session_id: 'devbox-01:agy-urgent',
        instance_id: '11111111-1111-4111-8111-111111111111',
        event_type: 'attention.resolved',
        source: { kind: 'provider', provider_id: 'agy', provenance: 'native' },
        occurred_at_ms: 2000,
        recorded_at_ms: 2000,
        source_gap_before: false,
        detail: {
          kind: 'attention_resolved',
          attention_ref: 'r1',
          status: 'resolved',
        },
      },
    });
    expect(afterDup.openAttentionBySession.get('devbox-01:agy-urgent')).toHaveLength(1);

    // reset_required resets cursor while preserving open attention queue
    const afterReset = reduceSessionEventFrame(afterDup, {
      frame: 'reset_required',
      error_code: 'offset_expired',
      store_epoch: 'ep-1',
      retention_floor_offset: '10',
      high_watermark_offset: '12',
      reason: 'expired',
      irrecoverable_history_gap: true,
    });
    expect(afterReset.storeEpoch).toBeNull();
    expect(afterReset.openAttentionBySession.get('devbox-01:agy-urgent')).toHaveLength(1);

    const sseText =
      ': heartbeat\n\n' +
      'id: 6\nevent: attention.resolved\ndata: {"msg_type":"attention.resolved","id":"m1","timestamp":1,"payload":{"frame":"checkpoint","store_epoch":"ep-1","scanned_through_offset":"6"}}\n\n' +
      'id: 7\npartial';
    const parsed = consumeSseBlocks(sseText);
    expect(parsed.messages).toHaveLength(1);
    expect(parsed.messages[0].frame.frame).toBe('checkpoint');
    expect(parsed.remainder).toBe('id: 7\npartial');
  });

  it('supports unavailable project scope and matches "project unavailable" in search (#5670)', () => {
    const knownProject = PROJECTS[0];
    const allSessions: Session[] = [
      { ...SESSIONS[0], session_id: 'a:bound', project_id: knownProject.project_id },
      { ...SESSIONS[0], session_id: 'a:unbound', project_id: null },
      { ...SESSIONS[0], session_id: 'a:deleted', project_id: 'proj-missing' },
    ];
    const base = {
      sessions: allSessions,
      agents: AGENTS,
      projects: [knownProject],
      staleAgentIds: [],
      serverConnected: true,
      filters: EMPTY_SESSION_MULTI_FILTERS,
      openAttentionBySession: new Map(),
      executionBySession: new Map(),
      deduplicateAttention: false,
    };

    const scoped = filterOrdinarySessions({
      ...base,
      projectScope: 'unavailable',
      searchQuery: '',
    });
    expect(scoped.matching.map((s) => s.session_id)).toEqual(['a:deleted']);

    const searched = filterOrdinarySessions({
      ...base,
      projectScope: 'all',
      searchQuery: 'project unavailable',
    });
    expect(searched.matching.map((s) => s.session_id)).toEqual(['a:deleted']);
  });

  it('resolves coding agent binding parity with incarnation fencing and offline staleness (#5707)', () => {
    const boundSession: Session = {
      ...SESSIONS[0],
      foreground_command: 'zsh',
      coding_agent_binding: {
        provider_id: 'agy',
        binding_state: 'verified',
        conversation_id: 'conv-live-1',
        storage_scope_id: 'scope-agy',
        last_verified_conversation_id: 'conv-live-1',
        last_verified_storage_scope_id: 'scope-agy',
        runtime_instance_id: 'rt-1',
        activity: 'busy',
        waiting_reason: null,
        binding_reason: null,
        control_mode: 'observation_only',
        freshness: 'current',
        updated_at_ms: 1000,
      },
    };

    const onlineBinding = resolveSessionCodingAgentBinding(boundSession, new Map(), true);
    expect(onlineBinding?.freshness).toBe('current');
    expect(onlineBinding?.conversation_id).toBe('conv-live-1');

    const offlineBinding = resolveSessionCodingAgentBinding(boundSession, new Map(), false);
    expect(offlineBinding?.freshness).toBe('stale');
    expect(offlineBinding?.last_verified_conversation_id).toBe('conv-live-1');

    const status = projectOrthogonalSessionStatus({
      session: boundSession,
      agent: AGENTS[0],
      staleAgentIds: new Set(),
      serverConnected: true,
      openAttentionBySession: new Map(),
      executionBySession: new Map(),
    });
    expect(status.provider).toBe('agy');
    expect(status.execution).toBe('running');

    const staleExec = new Map<string, SessionExecutionProjection>([
      [
        boundSession.session_id,
        {
          agent_id: boundSession.agent_id,
          session_id: boundSession.session_id,
          instance_id: 'different-instance-id',
          execution: 'idle',
          provider_id: 'codex',
          provenance: 'native',
          updated_at_ms: 2000,
          last_meaningful_at_ms: 2000,
          coding_agent_binding: {
            provider_id: 'codex',
            binding_state: 'verified',
            conversation_id: 'conv-stale-incarnation',
            activity: 'idle',
            freshness: 'current',
            updated_at_ms: 2000,
          },
        },
      ],
    ]);
    const fenced = resolveSessionCodingAgentBinding(boundSession, staleExec, true);
    expect(fenced?.provider_id).toBe('agy');
    expect(fenced?.conversation_id).toBe('conv-live-1');
  });

  it('dedupes paired generic/legacy runtime wait markers when canonical permission exists (#5755)', () => {
    const baseReq = {
      agent_id: 'devbox-01',
      session_id: 'devbox-01:agy-urgent',
      instance_id: '11111111-1111-4111-8111-111111111111',
      source: { kind: 'provider' as const, provider_id: 'agy', provenance: 'native' as const },
      reason: 'approval' as const,
      severity: 'urgent' as const,
      summary: 'Pending permission approval',
      revision: 1,
      created_at_ms: 1000,
      updated_at_ms: 1000,
      status: 'pending' as const,
    };
    const deduped = dedupeSessionAttentionRequests([
      { ...baseReq, attention_ref: 'agy:permission_required', title: 'agy waiting' },
      { ...baseReq, attention_ref: 'agy:agy:perm:rpc-1', title: 'raw marker' },
      { ...baseReq, attention_ref: 'agy:perm:perm-1', title: 'AGY permission 1', reference: 'perm-1' },
      { ...baseReq, attention_ref: 'agy:perm:perm-2', title: 'AGY permission 2', reference: 'perm-2' },
    ]);
    expect(deduped.map((r) => r.attention_ref)).toEqual(['agy:perm:perm-1', 'agy:perm:perm-2']);
  });

  it('prevents generic shell running claims from overriding specialized binding or fenced AGY (#5807)', () => {
    const fencedAgySession: Session = {
      ...SESSIONS[3],
      foreground_command: 'agy',
      activity: {
        state: 'working',
        attention: null,
        capability_id: 'shell',
        observed_at_ms: 1000,
      },
      coding_agent_binding: {
        provider_id: 'agy',
        binding_state: 'unbound',
        activity: 'unknown',
        waiting_reason: null,
        binding_reason: 'shared_server_hook_crosstalk_fenced',
        control_mode: 'observation_only',
        freshness: 'current',
        updated_at_ms: 1000,
      },
    };

    const shellExec: SessionExecutionProjection = {
      agent_id: fencedAgySession.agent_id,
      session_id: fencedAgySession.session_id,
      instance_id: fencedAgySession.instance_id!,
      execution: 'running',
      provider_id: 'shell',
      provenance: 'observed',
      updated_at_ms: 1000,
      last_meaningful_at_ms: 1000,
    };

    // Shell running must NOT spin a fenced AGY session whose activity is unknown.
    expect(
      resolveSessionRowActivity({
        session: fencedAgySession,
        agentChannel: 'online',
        serverConnected: true,
        executionProjection: shellExec,
      }),
    ).toEqual({ state: 'unknown', attention: null, stale: false });

    // Authoritative OSC 7501 / provider execution overrides fenced unknown cleanly.
    const oscWorking: SessionExecutionProjection = {
      ...shellExec,
      execution: 'running',
      provider_id: 'agy',
      provenance: 'native',
    };
    expect(
      resolveSessionRowActivity({
        session: fencedAgySession,
        agentChannel: 'online',
        serverConnected: true,
        executionProjection: oscWorking,
      }),
    ).toEqual({ state: 'working', attention: null, stale: false });

    expect(
      resolveSessionRowActivity({
        session: fencedAgySession,
        agentChannel: 'online',
        serverConnected: true,
        executionProjection: { ...oscWorking, execution: 'idle' },
      }),
    ).toEqual({ state: 'idle', attention: null, stale: false });

    expect(
      resolveSessionRowActivity({
        session: fencedAgySession,
        agentChannel: 'online',
        serverConnected: true,
        executionProjection: { ...oscWorking, execution: 'completed' },
      }),
    ).toEqual({ state: 'idle', attention: null, stale: false });

    expect(
      resolveSessionRowActivity({
        session: fencedAgySession,
        agentChannel: 'online',
        serverConnected: true,
        executionProjection: { ...oscWorking, execution: 'waiting' },
      }),
    ).toEqual({ state: 'working', attention: 'input_required', stale: false });

    expect(
      resolveSessionRowActivity({
        session: fencedAgySession,
        agentChannel: 'online',
        serverConnected: true,
        executionProjection: { ...oscWorking, execution: 'failed' },
      }),
    ).toEqual({ state: 'failed', attention: null, stale: false });

    // Offline or disconnected server always reports stale unknown.
    expect(
      resolveSessionRowActivity({
        session: fencedAgySession,
        agentChannel: 'offline',
        serverConnected: true,
        executionProjection: oscWorking,
      }),
    ).toEqual({ state: 'unknown', attention: null, stale: true });
    expect(
      resolveSessionRowActivity({
        session: fencedAgySession,
        agentChannel: 'online',
        serverConnected: false,
        executionProjection: oscWorking,
      }),
    ).toEqual({ state: 'unknown', attention: null, stale: true });

    // Verified idle binding beats stale generic shell running claim.
    const verifiedIdle: Session = {
      ...fencedAgySession,
      coding_agent_binding: {
        ...fencedAgySession.coding_agent_binding!,
        binding_state: 'verified',
        conversation_id: 'conv-1',
        activity: 'idle',
      },
    };
    expect(
      projectOrthogonalSessionStatus({
        session: verifiedIdle,
        agent: AGENTS[0],
        staleAgentIds: new Set(),
        serverConnected: true,
        openAttentionBySession: new Map(),
        executionBySession: new Map([[verifiedIdle.session_id, shellExec]]),
      }).execution,
    ).toBe('idle');
  });
});
