import { ProtocolDirectory } from '@/platform/protocol';
import type { PluginSurface } from '@/platform/socket/types';
import type { Agent, Session } from '@/types';
import type { NativeWork, WorkRuntimeBridge, WorkSessionBinding } from '@/capabilities/work';

const SAMPLE_NATIVE_1 = 'work-10101010-1010-4010-8010-101010101010';
const SAMPLE_NATIVE_2 = 'work-20202020-2020-4020-8020-202020202020';
const SAMPLE_NATIVE_3 = 'work-30303030-3030-4030-8030-303030303030';

export type FixtureWorkScenario = 'normal' | 'no-github' | 'github-offline' | 'agent-busy' | 'long-layout';

export function fixtureWorkScenario(search: string): FixtureWorkScenario {
  const raw = new URLSearchParams(search).get('work');
  if (raw === 'no-github' || raw === 'github-offline' || raw === 'agent-busy' || raw === 'long-layout') {
    return raw;
  }
  return 'normal';
}

interface FixtureWorkState {
  nativeWorks: NativeWork[];
  bindings: WorkSessionBinding[];
  sessions: Session[];
  nextWorkSeq: number;
  nextBindingSeq: number;
  nextReqSeq: number;
}

function createInitialState(baseSessions: readonly Session[]): FixtureWorkState {
  const now = 1_767_000_000;
  const agentId = baseSessions[0]?.agent_id ?? 'agent-1';
  const sessionId = baseSessions[0]?.session_id ?? 'agent-1:dev';
  const instanceId = baseSessions[0]?.instance_id ?? 'inst-dev-01';
  return {
    nativeWorks: [
      {
        work_id: SAMPLE_NATIVE_1,
        title: 'Stabilize Session reconnect scroll buffer',
        description: 'Ensure Terminal scrollback aligns cleanly after temporary WebSocket drops.',
        status: 'in_progress',
        project_id: 'project-core',
        created_at: now - 7200,
        updated_at: now - 1200,
      },
      {
        work_id: SAMPLE_NATIVE_2,
        title: 'Clean up orphaned tmux worktrees',
        description: 'Require explicit confirmation before removing local directories.',
        status: 'open',
        project_id: null,
        created_at: now - 18000,
        updated_at: now - 3600,
      },
      {
        work_id: SAMPLE_NATIVE_3,
        title: 'Verify mobile App safe-area padding',
        description: 'Confirm bottom capsule clears home indicator across 375px and 390px viewports.',
        status: 'done',
        project_id: 'project-web',
        created_at: now - 86400,
        updated_at: now - 14400,
      },
    ],
    bindings: [
      {
        binding_id: 'wb-00000000-0000-4000-8000-000000000001',
        work_ref_kind: 'github_issue',
        work_ref_key: 'github.com/example/nession#2541',
        agent_id: agentId,
        session_id: sessionId,
        instance_id: instanceId,
        relation_state: 'active',
        sort_order: 1,
        dispatch_meta: { provider_id: 'claude-code', operation_request_id: 'req_8f21a', dispatched_at: now - 1800 },
        bound_at: now - 1800,
        updated_at: now - 1800,
      },
      {
        binding_id: 'wb-00000000-0000-4000-8000-000000000002',
        work_ref_kind: 'native',
        work_ref_key: SAMPLE_NATIVE_1,
        agent_id: agentId,
        session_id: sessionId,
        instance_id: instanceId,
        relation_state: 'queued',
        sort_order: 2,
        dispatch_meta: null,
        bound_at: now - 2400,
        updated_at: now - 2400,
      },
      {
        binding_id: 'wb-00000000-0000-4000-8000-000000000003',
        work_ref_kind: 'native',
        work_ref_key: SAMPLE_NATIVE_3,
        agent_id: agentId,
        session_id: sessionId,
        instance_id: instanceId,
        relation_state: 'done',
        sort_order: 3,
        dispatch_meta: null,
        bound_at: now - 3600,
        updated_at: now - 3600,
      },
    ],
    sessions: [...baseSessions],
    nextWorkSeq: 4,
    nextBindingSeq: 4,
    nextReqSeq: 1,
  };
}

const GITHUB_ISSUES = [
  {
    number: 2541,
    title: 'Work V1: pure-reference multi-source Work capability',
    state: 'open',
    author: { login: 'nathan' },
    labels: [
      { name: 'requirement', color: '0e8a16' },
      { name: 'web', color: '1d76db' },
    ],
    created_at: '2026-12-28T09:00:00Z',
    updated_at: '2026-12-29T11:30:00Z',
    url: 'https://github.com/example/nession/issues/2541',
    body: 'Provide a source-isolated Work capability inside WorkspaceShell with pure-reference WorkRef bindings.',
  },
  {
    number: 2548,
    title: 'Clarify Session offline vs exited badge copy',
    state: 'open',
    author: { login: 'alex' },
    labels: [{ name: 'ux', color: 'a2eeef' }],
    created_at: '2026-12-27T08:00:00Z',
    updated_at: '2026-12-28T09:12:00Z',
    url: 'https://github.com/example/nession/issues/2548',
    body: 'Keep Agent connectivity separate from tmux Session lifecycle.',
  },
  {
    number: 2553,
    title: 'Expose Git remote host mismatch diagnostic in GitHub tab',
    state: 'closed',
    author: { login: 'maya' },
    labels: [{ name: 'bug', color: 'd73a4a' }],
    created_at: '2026-12-25T10:00:00Z',
    updated_at: '2026-12-26T16:05:00Z',
    url: 'https://github.com/example/nession/issues/2553',
    body: 'Report HostNotAllowed clearly without falling back to unverified URLs.',
  },
];

const nextWorkUuid = (seq: number) => `work-00000000-0000-4000-8000-${String(seq).padStart(12, '0')}`;
const nextBindingUuid = (seq: number) => `wb-00000000-0000-4000-8000-${String(seq).padStart(12, '0')}`;

function handleWorkCreate(state: FixtureWorkState, p: Record<string, unknown>, now: number) {
  const work: NativeWork = {
    work_id: nextWorkUuid(state.nextWorkSeq++),
    title: String(p.title ?? '').trim(),
    description: (p.description as string | null | undefined) ?? null,
    status: (p.status as NativeWork['status'] | undefined) ?? 'open',
    project_id: (p.project_id as string | null | undefined) ?? null,
    created_at: now,
    updated_at: now,
  };
  state.nativeWorks.unshift(work);
  return { success: true, work };
}

function handleWorkUpdate(state: FixtureWorkState, p: Record<string, unknown>, now: number) {
  const idx = state.nativeWorks.findIndex((w) => w.work_id === p.work_id);
  if (idx === -1) {
    return { success: false, error: 'Work not found', error_kind: 'not_found' };
  }
  const prev = state.nativeWorks[idx];
  const updated: NativeWork = {
    ...prev,
    title: String(p.title ?? '').trim(),
    description: (p.description as string | null | undefined) ?? null,
    status: (p.status as NativeWork['status'] | undefined) ?? prev.status,
    project_id: (p.project_id as string | null | undefined) ?? null,
    updated_at: now,
  };
  state.nativeWorks[idx] = updated;
  return { success: true, work: updated };
}

function handleWorkDelete(state: FixtureWorkState, p: Record<string, unknown>) {
  const id = String(p.work_id ?? '');
  const before = state.nativeWorks.length;
  state.nativeWorks = state.nativeWorks.filter((w) => w.work_id !== id);
  if (state.nativeWorks.length === before) {
    return { success: false, deleted_bindings_count: 0, error: 'Work not found', error_kind: 'not_found' };
  }
  const beforeB = state.bindings.length;
  state.bindings = state.bindings.filter((b) => !(b.work_ref_kind === 'native' && b.work_ref_key === id));
  return { success: true, deleted_bindings_count: beforeB - state.bindings.length };
}

function handleBindingCreate(state: FixtureWorkState, p: Record<string, unknown>, now: number) {
  const duplicate = state.bindings.some(
    (b) =>
      b.work_ref_kind === p.work_ref_kind
      && b.work_ref_key === p.work_ref_key
      && b.agent_id === p.agent_id
      && b.session_id === p.session_id
      && b.instance_id === p.instance_id,
  );
  if (duplicate) {
    return { success: false, error: 'Duplicate binding refused', error_kind: 'conflict' };
  }
  const binding: WorkSessionBinding = {
    binding_id: nextBindingUuid(state.nextBindingSeq++),
    work_ref_kind: p.work_ref_kind as WorkSessionBinding['work_ref_kind'],
    work_ref_key: String(p.work_ref_key ?? ''),
    agent_id: String(p.agent_id ?? ''),
    session_id: String(p.session_id ?? ''),
    instance_id: String(p.instance_id ?? ''),
    relation_state: (p.relation_state as WorkSessionBinding['relation_state'] | undefined) ?? 'active',
    sort_order: (p.sort_order as number | null | undefined) ?? null,
    dispatch_meta: (p.dispatch_meta as WorkSessionBinding['dispatch_meta'] | undefined) ?? null,
    bound_at: now,
    updated_at: now,
  };
  state.bindings.push(binding);
  return { success: true, binding };
}

function handleBindingUpdate(state: FixtureWorkState, p: Record<string, unknown>, now: number) {
  const idx = state.bindings.findIndex((b) => b.binding_id === p.binding_id);
  if (idx === -1) {
    return { success: false, error: 'Binding not found', error_kind: 'not_found' };
  }
  const updated: WorkSessionBinding = {
    ...state.bindings[idx],
    relation_state: p.relation_state as WorkSessionBinding['relation_state'],
    ...(p.dispatch_meta ? { dispatch_meta: p.dispatch_meta as WorkSessionBinding['dispatch_meta'] } : {}),
    updated_at: now,
  };
  state.bindings[idx] = updated;
  return { success: true, binding: updated };
}

const REQUEST_HANDLERS: Record<
  string,
  (state: FixtureWorkState, p: Record<string, unknown>, now: number) => unknown
> = {
  'server.work.list': (state, p) => {
    const status = p.status as string | undefined;
    const works = status ? state.nativeWorks.filter((w) => w.status === status) : state.nativeWorks;
    return { works: [...works] };
  },
  'server.work.get': (state, p) => {
    const hit = state.nativeWorks.find((w) => w.work_id === p.work_id);
    return hit ? { success: true, work: hit } : { success: false, error: 'Work not found', error_kind: 'not_found' };
  },
  'server.work.create': handleWorkCreate,
  'server.work.update': handleWorkUpdate,
  'server.work.delete': (state, p) => handleWorkDelete(state, p),
  'server.work.binding.list': (state) => ({ bindings: [...state.bindings] }),
  'server.work.binding.create': handleBindingCreate,
  'server.work.binding.update': handleBindingUpdate,
  'server.work.binding.delete': (state, p) => {
    const before = state.bindings.length;
    state.bindings = state.bindings.filter((b) => b.binding_id !== p.binding_id);
    return { success: state.bindings.length < before };
  },
};

function buildRuntimeBridge(
  scenario: FixtureWorkScenario,
  state: FixtureWorkState,
): WorkRuntimeBridge {
  const repo = {
    host: 'github.com',
    owner: 'example',
    repo: 'nession',
    remote_name: 'origin',
    source_url: 'https://github.com/example/nession',
  };
  const offlineError = {
    state: 'error' as const,
    code: 'network_unavailable',
    message: 'AccessDenied / NetworkUnavailable (fixture)',
  };
  return {
    sessions: state.sessions,
    github: {
      repository: async () => {
        if (scenario === 'no-github') {
          return { state: 'ok', resolution: 'no_remote', repository: null, choices: [] };
        }
        if (scenario === 'github-offline') {
          return offlineError;
        }
        return {
          state: 'ok',
          resolution: 'resolved',
          repository: repo,
          branch: 'feat/2541-work-v1',
          choices: [{ remote_name: 'origin', host: repo.host, owner: repo.owner, repo: repo.repo }],
        };
      },
      issues: async ({ state: filter }) => {
        if (scenario === 'github-offline') {
          return offlineError;
        }
        const sourceIssues = scenario === 'long-layout'
          ? GITHUB_ISSUES.map((issue) =>
              issue.number === 2541
                ? {
                    ...issue,
                    body: Array.from(
                      { length: 120 },
                      (_, i) => `Line ${i + 1}: detailed requirement context that must start collapsed above the fold.`,
                    ).join('\n'),
                  }
                : issue,
            )
          : GITHUB_ISSUES;
        const issues = filter && filter !== 'all' ? sourceIssues.filter((i) => i.state === filter) : sourceIssues;
        return { state: 'ok', repository: repo, issues, has_more: false, next_cursor: null };
      },
      issueDetail: async ({ number }) => {
        if (scenario === 'github-offline') {
          return offlineError;
        }
        const hit = GITHUB_ISSUES.find((i) => i.number === number);
        if (!hit) {
          return { state: 'error', code: 'not_found', message: `Issue #${number} not found` };
        }
        const issue = scenario === 'long-layout' && hit.number === 2541
          ? {
              ...hit,
              body: Array.from(
                { length: 120 },
                (_, i) => `Line ${i + 1}: detailed requirement context that must start collapsed above the fold.`,
              ).join('\n'),
            }
          : hit;
        return { state: 'ok', repository: repo, issue };
      },
    },
    codingAgent: {
      listProviders: async () => [
        { provider_id: 'claude-code', display_name: 'Claude Code' },
        { provider_id: 'codex', display_name: 'Codex' },
      ],
      dispatchPrompt: async ({ providerId }) => {
        if (scenario === 'agent-busy') {
          return { ok: false, code: 'runtime_busy', message: `${providerId} is currently busy.` };
        }
        return {
          ok: true,
          providerId,
          operationRequestId: `req_mock_${String(state.nextReqSeq++).padStart(3, '0')}`,
          outcomeLabel: 'Accepted',
          dispatchedAt: Math.floor(Date.now() / 1000),
        };
      },
    },
  };
}

export function createFixtureWorkEnvironment(
  search: string,
  baseAgents: readonly Agent[],
  baseSessions: readonly Session[],
): { surface: PluginSurface; runtime: WorkRuntimeBridge } {
  const scenario = fixtureWorkScenario(search);
  const normalizedSessions = baseSessions.map((session, index) => ({
    ...session,
    instance_id: session.instance_id ?? `inst-dev-0${index + 1}`,
  }));
  if (scenario === 'long-layout') {
    normalizedSessions.unshift({
      agent_id: 'agent-fba281f7-1234-4567-89ab-cdef01234567',
      session_id: 'agent-fba281f7-1234-4567-89ab-cdef01234567:nession-requirement-very-long-smart-session',
      session_name: 'nession-requirement-very-long-smart-session',
      instance_id: 'inst-long-5879',
      status: 'active',
      window_count: 1,
      attached_clients: 1,
      last_activity: '2027-01-01T11:00:00Z',
      coding_agent_binding: {
        provider_id: 'agy',
        binding_state: 'verified',
        activity: 'idle',
        freshness: 'current',
        updated_at_ms: 1_767_000_000_000,
      },
    });
  }
  const state = createInitialState(normalizedSessions);
  const surface: PluginSurface = {
    connectionState: 'connected',
    protocols: new ProtocolDirectory(),
    onConnectionStateChange: () => () => {},
    onBinary: () => () => {},
    waitForConnection: async () => {},
    subscribe: () => () => {},
    send: () => {},
    request: async <T = unknown>(msgType: string, payload?: Record<string, unknown>): Promise<T> => {
      const handler = REQUEST_HANDLERS[msgType];
      if (!handler) {
        throw new Error(`Unsupported fixture work wire: ${msgType}`);
      }
      return handler(state, payload ?? {}, Math.floor(Date.now() / 1000)) as T;
    },
  };
  void baseAgents;
  return { surface, runtime: buildRuntimeBridge(scenario, state) };
}
