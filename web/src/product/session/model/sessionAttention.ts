import type {
  ProjectAttentionCount,
  SessionAttentionReason,
  SessionAttentionRequest,
  SessionCodingAgentBindingProjection,
  SessionExecutionProjection,
  SessionExecutionState,
} from '@/generated/protocol/core/server-session-event-list/v1';
import { agentDisplayName } from '@/shared/lib/format';
import type { Project } from '@/product/project/types';
import type { Agent, Session } from '@/types';

export type SessionReachabilityFacet = 'online' | 'offline' | 'degraded' | 'unknown';
export type SessionProviderFacet = 'agy' | 'claude-code' | 'codex' | 'shell' | 'unknown';
export type SessionStatusFacet = SessionExecutionState;

export const SESSION_STATUS_FACET_OPTIONS: readonly { value: SessionStatusFacet; label: string }[] = [
  { value: 'running', label: 'Running' },
  { value: 'waiting', label: 'Waiting' },
  { value: 'idle', label: 'Idle' },
  { value: 'completed', label: 'Completed' },
  { value: 'failed', label: 'Failed' },
  { value: 'unknown', label: 'Unknown' },
];

export const SESSION_PROVIDER_FACET_OPTIONS: readonly { value: SessionProviderFacet; label: string }[] = [
  { value: 'agy', label: 'AGY' },
  { value: 'claude-code', label: 'Claude' },
  { value: 'codex', label: 'Codex' },
  { value: 'shell', label: 'Shell' },
  { value: 'unknown', label: 'Unknown' },
];

export const SESSION_REACHABILITY_FACET_OPTIONS: readonly {
  value: SessionReachabilityFacet;
  label: string;
}[] = [
  { value: 'online', label: 'Online' },
  { value: 'offline', label: 'Offline' },
];

export const EXTENDED_REACHABILITY_LABELS: Record<SessionReachabilityFacet, string> = {
  online: 'Online',
  offline: 'Offline',
  degraded: 'Degraded',
  unknown: 'Unknown',
};

export const ATTENTION_REASON_LABELS: Record<SessionAttentionReason, string> = {
  approval: 'Approval required',
  input: 'Input required',
  auth: 'Authentication required',
  update: 'Update required',
  resource: 'Resource required',
  blocked: 'Action required',
  unknown: 'Attention required',
};

/**
 * Multi-select facet state for the ordinary Session list (#5658 SC-01).
 *
 * Values within each dimension combine with OR; active dimensions combine with
 * AND. Never filters or hides the persistent `Needs attention` queue.
 */
export interface SessionMultiSelectFilters {
  status: SessionStatusFacet[];
  provider: SessionProviderFacet[];
  agent: string[];
  reach: SessionReachabilityFacet[];
}

export const EMPTY_SESSION_MULTI_FILTERS: SessionMultiSelectFilters = {
  status: [],
  provider: [],
  agent: [],
  reach: [],
};

export type SessionProjectScope = 'all' | 'unbound' | 'unavailable' | `project:${string}`;

export interface OrthogonalSessionStatus {
  lifecycle: 'active' | 'terminated';
  connectivity: SessionReachabilityFacet;
  /**
   * Verified execution state (#5658 SC-02):
   * - Offline/unreachable Agents or disconnected Server ALWAYS project `unknown`
   *   so stale `running`/`idle` claims are never fabricated.
   * - Unsupported/unbound capabilities project `unknown`.
   */
  execution: SessionExecutionState;
  provider: SessionProviderFacet;
  providerLabel: string;
  openRequests: SessionAttentionRequest[];
  /** Precedence: `attention > offline > execution` (#5658 SC-02). */
  precedence: 'attention' | 'offline' | 'execution';
}

export interface NeedsAttentionQueueItem {
  session: Session;
  agentLabel: string;
  projectLabel: string | null;
  status: OrthogonalSessionStatus;
  primaryRequest: SessionAttentionRequest;
  openRequests: SessionAttentionRequest[];
  requestCount: number;
  urgent: boolean;
  oldestCreatedAtMs: number;
  allAcknowledged: boolean;
}

export function countActiveSessionFilters(filters: SessionMultiSelectFilters): number {
  return (
    filters.status.length +
    filters.provider.length +
    filters.agent.length +
    filters.reach.length
  );
}

export function hasActiveSessionFilters(filters: SessionMultiSelectFilters): boolean {
  return countActiveSessionFilters(filters) > 0;
}

export function toggleMultiFilterValue<K extends keyof SessionMultiSelectFilters>(
  filters: SessionMultiSelectFilters,
  dimension: K,
  value: SessionMultiSelectFilters[K][number],
): SessionMultiSelectFilters {
  const current = filters[dimension] as string[];
  const target = value as string;
  const next = current.includes(target)
    ? current.filter((item) => item !== target)
    : [...current, target];
  return {
    ...filters,
    [dimension]: next,
  };
}

export interface ActiveFilterChipDescriptor {
  key: string;
  dimension: keyof SessionMultiSelectFilters;
  value: string;
  label: string;
}

export function buildActiveFilterChips(
  filters: SessionMultiSelectFilters,
  agentOptions: readonly { value: string; label: string }[],
): ActiveFilterChipDescriptor[] {
  const chips: ActiveFilterChipDescriptor[] = [];
  for (const status of filters.status) {
    const label =
      SESSION_STATUS_FACET_OPTIONS.find((opt) => opt.value === status)?.label ?? status;
    chips.push({ key: `status:${status}`, dimension: 'status', value: status, label });
  }
  for (const provider of filters.provider) {
    const label =
      SESSION_PROVIDER_FACET_OPTIONS.find((opt) => opt.value === provider)?.label ?? provider;
    chips.push({ key: `provider:${provider}`, dimension: 'provider', value: provider, label });
  }
  for (const agent of filters.agent) {
    const label = agentOptions.find((opt) => opt.value === agent)?.label ?? agent;
    chips.push({ key: `agent:${agent}`, dimension: 'agent', value: agent, label });
  }
  for (const reach of filters.reach) {
    const label = EXTENDED_REACHABILITY_LABELS[reach] ?? reach;
    chips.push({ key: `reach:${reach}`, dimension: 'reach', value: reach, label });
  }
  return chips;
}

const SHELL_COMMANDS = new Set([
  'bash',
  'zsh',
  'sh',
  'dash',
  'ksh',
  'mksh',
  'fish',
  'csh',
  'tcsh',
  'nu',
  'elvish',
  'xonsh',
  'pwsh',
]);

export function normalizeProviderFacet(
  rawProviderId: string | null | undefined,
  session: Session,
): { facet: SessionProviderFacet; label: string } {
  const candidate = (
    rawProviderId ??
    session.activity?.capability_id ??
    ''
  )
    .trim()
    .toLowerCase();

  if (candidate === 'agy' || candidate.includes('antigravity')) {
    return { facet: 'agy', label: 'AGY' };
  }
  if (candidate === 'claude-code' || candidate === 'claude') {
    return { facet: 'claude-code', label: 'Claude' };
  }
  if (candidate === 'codex') {
    return { facet: 'codex', label: 'Codex' };
  }
  if (candidate === 'shell') {
    return { facet: 'shell', label: 'Shell' };
  }

  const fg = (session.foreground_command ?? '').trim().toLowerCase();
  if (fg === 'agy') {
    return { facet: 'agy', label: 'AGY' };
  }
  if (fg === 'claude' || fg === 'claude.exe') {
    return { facet: 'claude-code', label: 'Claude' };
  }
  if (fg === 'codex') {
    return { facet: 'codex', label: 'Codex' };
  }
  if (SHELL_COMMANDS.has(fg)) {
    return { facet: 'shell', label: 'Shell' };
  }
  return { facet: 'unknown', label: 'Unknown' };
}

export function resolveAgentReachability(
  agent: Agent | undefined,
  staleAgentIds: ReadonlySet<string>,
): SessionReachabilityFacet {
  const status = agent?.status;
  if (!status || (staleAgentIds.has(agent.agent_id) && status !== 'offline')) {
    return 'unknown';
  }
  return status;
}

/**
 * Deduplicate paired provider/runtime permission attention markers for one
 * Session incarnation (#5755).
 *
 * When a canonical `perm:` request (or a request whose `reference` starts with
 * `perm-`) exists for `(instance_id, provider_id)`, suppress paired generic
 * runtime-wait markers (`:permission_required`, `:input_required`, or legacy
 * raw `:<provider_id>:perm:`) for that same `(instance_id, provider_id)`.
 * Distinct canonical permission requests remain independent.
 */
export function dedupeSessionAttentionRequests(
  requests: readonly SessionAttentionRequest[],
): SessionAttentionRequest[] {
  const canonicalKeys = new Set<string>();
  for (const req of requests) {
    if (req.status !== 'pending' && req.status !== 'acknowledged') {
      continue;
    }
    const providerId = req.source.provider_id ?? '';
    const ref = req.attention_ref;
    const isCanonical =
      ref.includes(':perm:') &&
      !ref.includes(`:${providerId}:perm:`) &&
      !ref.endsWith(':permission_required');
    const isRefCanonical =
      typeof req.reference === 'string' && req.reference.startsWith('perm-');
    if (isCanonical || isRefCanonical) {
      canonicalKeys.add(`${req.instance_id}\0${providerId}`);
    }
  }
  if (canonicalKeys.size === 0) {
    return [...requests];
  }
  return requests.filter((req) => {
    if (req.status !== 'pending' && req.status !== 'acknowledged') {
      return true;
    }
    const providerId = req.source.provider_id ?? '';
    if (!canonicalKeys.has(`${req.instance_id}\0${providerId}`)) {
      return true;
    }
    const ref = req.attention_ref;
    const isGenericWait =
      ref.endsWith(':permission_required') ||
      ref.endsWith(':input_required') ||
      ref.includes(`:${providerId}:perm:`);
    return !isGenericWait;
  });
}

export function sortAttentionRequestsForSession(
  requests: readonly SessionAttentionRequest[],
): SessionAttentionRequest[] {
  return [...dedupeSessionAttentionRequests(requests)].sort((left, right) => {
    const leftUrgent = left.severity === 'urgent' ? 1 : 0;
    const rightUrgent = right.severity === 'urgent' ? 1 : 0;
    if (rightUrgent !== leftUrgent) {
      return rightUrgent - leftUrgent;
    }
    if (left.created_at_ms !== right.created_at_ms) {
      return left.created_at_ms - right.created_at_ms;
    }
    return left.attention_ref.localeCompare(right.attention_ref);
  });
}

/**
 * Resolve the single authoritative Coding Agent binding projection for a
 * Session incarnation (#5707).
 *
 * - Fences `executionBySession` by `session.instance_id` so a recreated Session
 *   with the same name never inherits a predecessor's binding.
 * - Degrades `freshness` to `'stale'` whenever the hosting Agent or Server is
 *   not online while preserving `last_verified_conversation_id`.
 */
export function resolveSessionCodingAgentBinding(
  session: Session,
  executionBySession: ReadonlyMap<string, SessionExecutionProjection> | undefined,
  online: boolean,
): SessionCodingAgentBindingProjection | null {
  const execProjection = executionBySession?.get(session.session_id);
  const matchingExecution =
    execProjection &&
    (!session.instance_id || execProjection.instance_id === session.instance_id)
      ? execProjection
      : undefined;

  const binding =
    matchingExecution?.coding_agent_binding ?? session.coding_agent_binding ?? null;
  if (!binding) {
    return null;
  }
  if (!online && binding.freshness !== 'stale') {
    return { ...binding, freshness: 'stale' };
  }
  return binding;
}

function executionStateFromBindingActivity(activity: string): SessionExecutionState {
  if (activity === 'busy') {
    return 'running';
  }
  if (activity === 'waiting') {
    return 'waiting';
  }
  if (activity === 'idle') {
    return 'idle';
  }
  return 'unknown';
}

function executionStateFromSessionActivity(
  activity: NonNullable<Session['activity']>,
): SessionExecutionState {
  if (activity.attention === 'input_required') {
    return 'waiting';
  }
  if (activity.state === 'working') {
    return 'running';
  }
  if (activity.state === 'idle') {
    return 'idle';
  }
  return 'unknown';
}

function isGenericShellProvider(providerId: string | null | undefined): boolean {
  return !providerId || providerId === 'shell';
}

function hasSpecializedBinding(
  binding: SessionCodingAgentBindingProjection | null,
): boolean {
  return (
    binding !== null &&
    (binding.provider_id === 'agy' ||
      binding.provider_id === 'claude-code' ||
      binding.provider_id === 'codex')
  );
}

function isLiveSpecializedBinding(
  binding: SessionCodingAgentBindingProjection | null,
): boolean {
  return (
    hasSpecializedBinding(binding) &&
    binding?.freshness === 'current' &&
    binding.binding_reason !== 'process_absent'
  );
}

function resolveOnlineExecutionState(
  matchingExecution: SessionExecutionProjection | undefined,
  resolvedBinding: SessionCodingAgentBindingProjection | null,
  sessionActivity: Session['activity'],
): SessionExecutionState {
  const specialized = hasSpecializedBinding(resolvedBinding);

  // Authoritative provider or OSC 7501 execution projections always apply
  // (including when a shared-server AGY binding has `activity: 'unknown'`).
  if (
    matchingExecution &&
    matchingExecution.execution !== 'unknown' &&
    (!specialized || !isGenericShellProvider(matchingExecution.provider_id))
  ) {
    return matchingExecution.execution;
  }

  if (resolvedBinding && resolvedBinding.activity !== 'unknown') {
    return executionStateFromBindingActivity(resolvedBinding.activity);
  }

  // Never let a generic `shell` running claim fabricate `running` over a live
  // specialized coding agent whose binding activity is still `unknown`.
  if (isLiveSpecializedBinding(resolvedBinding) && resolvedBinding?.activity === 'unknown') {
    return 'unknown';
  }

  if (matchingExecution && matchingExecution.execution !== 'unknown') {
    return matchingExecution.execution;
  }

  if (sessionActivity) {
    if (specialized && isGenericShellProvider(sessionActivity.capability_id)) {
      return 'unknown';
    }
    return executionStateFromSessionActivity(sessionActivity);
  }

  return matchingExecution ? matchingExecution.execution : 'unknown';
}

/**
 * Canonical sidebar row activity projection consumed by `SessionItem` (#3804, #5807).
 *
 * Unifies `executionBySession`, `coding_agent_binding`, open attention requests,
 * and legacy `session.activity` under one owner so the row glyph always agrees
 * with `projectOrthogonalSessionStatus` and never spins on idle or fenced AGY.
 */
export interface SessionRowActivity {
  state: 'working' | 'idle' | 'failed' | 'unknown';
  attention: 'input_required' | null;
  /** The hosting Agent or Server is unreachable, so the state is unverified. */
  stale: boolean;
}

export function resolveSessionRowActivity({
  session,
  agentChannel,
  serverConnected = true,
  executionProjection,
  hasOpenAttention = false,
}: {
  session: Session;
  agentChannel: 'online' | 'offline' | 'error';
  serverConnected?: boolean;
  executionProjection?: SessionExecutionProjection;
  hasOpenAttention?: boolean;
}): SessionRowActivity {
  if (agentChannel !== 'online' || !serverConnected) {
    return { state: 'unknown', attention: null, stale: true };
  }

  const matchingExecution =
    executionProjection &&
    (!session.instance_id || executionProjection.instance_id === session.instance_id)
      ? executionProjection
      : undefined;

  const executionMap = matchingExecution
    ? new Map<string, SessionExecutionProjection>([[session.session_id, matchingExecution]])
    : undefined;
  const resolvedBinding = resolveSessionCodingAgentBinding(session, executionMap, true);
  const execution = resolveOnlineExecutionState(
    matchingExecution,
    resolvedBinding,
    session.activity,
  );

  const attention: 'input_required' | null =
    hasOpenAttention ||
    execution === 'waiting' ||
    session.activity?.attention === 'input_required'
      ? 'input_required'
      : null;

  if (execution === 'running' || execution === 'waiting') {
    return { state: 'working', attention, stale: false };
  }
  if (execution === 'idle' || execution === 'completed') {
    return { state: 'idle', attention, stale: false };
  }
  if (execution === 'failed') {
    return { state: 'failed', attention, stale: false };
  }
  return { state: 'unknown', attention, stale: false };
}

/**
 * Resolve the orthogonal four-axis status for one Session (#5658 SC-02, #5707).
 */
export function projectOrthogonalSessionStatus({
  session,
  agent,
  staleAgentIds,
  serverConnected,
  openAttentionBySession,
  executionBySession,
}: {
  session: Session;
  agent: Agent | undefined;
  staleAgentIds: ReadonlySet<string>;
  serverConnected: boolean;
  openAttentionBySession: ReadonlyMap<string, SessionAttentionRequest[]>;
  executionBySession: ReadonlyMap<string, SessionExecutionProjection>;
}): OrthogonalSessionStatus {
  const connectivity = resolveAgentReachability(agent, staleAgentIds);
  const isOnline = serverConnected && connectivity === 'online';
  const execProjection = executionBySession.get(session.session_id);
  const matchingExecution =
    execProjection &&
    (!session.instance_id || execProjection.instance_id === session.instance_id)
      ? execProjection
      : undefined;
  const resolvedBinding = resolveSessionCodingAgentBinding(
    session,
    executionBySession,
    isOnline,
  );

  const rawRequests = openAttentionBySession.get(session.session_id) ?? [];
  const openRequests = sortAttentionRequestsForSession(
    rawRequests.filter(
      (req) =>
        (req.status === 'pending' || req.status === 'acknowledged') &&
        (!session.instance_id || req.instance_id === session.instance_id),
    ),
  );

  const primaryProviderId =
    matchingExecution?.provider_id ??
    resolvedBinding?.provider_id ??
    openRequests[0]?.source.provider_id ??
    session.activity?.capability_id;
  const { facet: provider, label: providerLabel } = normalizeProviderFacet(
    primaryProviderId,
    session,
  );

  const execution = isOnline
    ? resolveOnlineExecutionState(matchingExecution, resolvedBinding, session.activity)
    : 'unknown';

  const precedence: OrthogonalSessionStatus['precedence'] =
    openRequests.length > 0
      ? 'attention'
      : connectivity !== 'online'
        ? 'offline'
        : 'execution';

  return {
    lifecycle: 'active',
    connectivity,
    execution,
    provider,
    providerLabel,
    openRequests,
    precedence,
  };
}

export function sessionMatchesProjectScope(
  session: Session,
  scope: SessionProjectScope,
  knownProjectIds?: ReadonlySet<string>,
): boolean {
  if (scope === 'all') {
    return true;
  }
  if (scope === 'unbound') {
    return !session.project_id;
  }
  if (scope === 'unavailable') {
    return (
      typeof session.project_id === 'string' &&
      session.project_id.length > 0 &&
      (!knownProjectIds || !knownProjectIds.has(session.project_id))
    );
  }
  const expectedProjectId = scope.slice('project:'.length);
  return session.project_id === expectedProjectId;
}

/**
 * Build the persistent `Needs attention` queue for the active Project scope
 * (#5658 SC-01, SC-02, SC-03).
 *
 * - Aggregates multiple open requests on one Session into a single row.
 * - Orders urgent before normal, then longest waiting (`oldestCreatedAtMs` ASC),
 *   then deterministic `session_id` tie-break.
 * - Completely independent of ordinary Session list search and multi-select filters.
 */
export function buildNeedsAttentionQueue({
  sessions,
  agents,
  projects,
  staleAgentIds,
  serverConnected,
  projectScope,
  openAttentionBySession,
  executionBySession,
  acknowledgedRefs,
}: {
  sessions: readonly Session[];
  agents: readonly Agent[];
  projects: readonly Project[];
  staleAgentIds: Iterable<string>;
  serverConnected: boolean;
  projectScope: SessionProjectScope;
  openAttentionBySession: ReadonlyMap<string, SessionAttentionRequest[]>;
  executionBySession: ReadonlyMap<string, SessionExecutionProjection>;
  acknowledgedRefs: ReadonlySet<string>;
}): NeedsAttentionQueueItem[] {
  const agentById = new Map(agents.map((a) => [a.agent_id, a]));
  const projectById = new Map(projects.map((p) => [p.project_id, p]));
  const knownProjectIds = new Set(projectById.keys());
  const staleSet = new Set(staleAgentIds);

  const items: NeedsAttentionQueueItem[] = [];
  for (const session of sessions) {
    if (!sessionMatchesProjectScope(session, projectScope, knownProjectIds)) {
      continue;
    }
    const agent = agentById.get(session.agent_id);
    const status = projectOrthogonalSessionStatus({
      session,
      agent,
      staleAgentIds: staleSet,
      serverConnected,
      openAttentionBySession,
      executionBySession,
    });
    if (status.openRequests.length === 0) {
      continue;
    }
    const primaryRequest = status.openRequests[0];
    const urgent = status.openRequests.some((req) => req.severity === 'urgent');
    const oldestCreatedAtMs = Math.min(
      ...status.openRequests.map((req) => req.created_at_ms),
    );
    const allAcknowledged = status.openRequests.every(
      (req) =>
        req.status === 'acknowledged' ||
        acknowledgedRefs.has(`${req.instance_id}:${req.attention_ref}`),
    );
    items.push({
      session,
      agentLabel: agent ? agentDisplayName(agent) : session.agent_id,
      projectLabel: session.project_id
        ? projectById.get(session.project_id)?.name ?? null
        : null,
      status,
      primaryRequest,
      openRequests: status.openRequests,
      requestCount: status.openRequests.length,
      urgent,
      oldestCreatedAtMs,
      allAcknowledged,
    });
  }

  return items.sort((left, right) => {
    if (left.urgent !== right.urgent) {
      return left.urgent ? -1 : 1;
    }
    if (left.oldestCreatedAtMs !== right.oldestCreatedAtMs) {
      return left.oldestCreatedAtMs - right.oldestCreatedAtMs;
    }
    return left.session.session_id.localeCompare(right.session.session_id);
  });
}

/**
 * Filter ordinary Sessions using OR within each facet dimension, AND across
 * dimensions, and every search term across Session/Project/Agent/Provider (#5658 SC-01).
 *
 * Sessions currently surfaced in `Needs attention` are deduplicated from the
 * ordinary list so open human blockers live in one canonical queue above.
 */
export function filterOrdinarySessions({
  sessions,
  agents,
  projects,
  staleAgentIds,
  serverConnected,
  projectScope,
  searchQuery,
  filters,
  openAttentionBySession,
  executionBySession,
  deduplicateAttention = true,
}: {
  sessions: readonly Session[];
  agents: readonly Agent[];
  projects: readonly Project[];
  staleAgentIds: Iterable<string>;
  serverConnected: boolean;
  projectScope: SessionProjectScope;
  searchQuery: string;
  filters: SessionMultiSelectFilters;
  openAttentionBySession: ReadonlyMap<string, SessionAttentionRequest[]>;
  executionBySession: ReadonlyMap<string, SessionExecutionProjection>;
  deduplicateAttention?: boolean;
}): { matching: Session[]; totalOrdinaryInScope: number } {
  const agentById = new Map(agents.map((a) => [a.agent_id, a]));
  const projectById = new Map(projects.map((p) => [p.project_id, p]));
  const knownProjectIds = new Set(projectById.keys());
  const staleSet = new Set(staleAgentIds);
  const terms = searchQuery.trim().toLowerCase().split(/\s+/).filter(Boolean);

  let totalOrdinaryInScope = 0;
  const matching: Session[] = [];

  for (const session of sessions) {
    if (!sessionMatchesProjectScope(session, projectScope, knownProjectIds)) {
      continue;
    }
    const agent = agentById.get(session.agent_id);
    const status = projectOrthogonalSessionStatus({
      session,
      agent,
      staleAgentIds: staleSet,
      serverConnected,
      openAttentionBySession,
      executionBySession,
    });
    if (deduplicateAttention && status.openRequests.length > 0) {
      continue;
    }
    totalOrdinaryInScope += 1;

    if (filters.status.length > 0 && !filters.status.includes(status.execution)) {
      continue;
    }
    if (filters.provider.length > 0 && !filters.provider.includes(status.provider)) {
      continue;
    }
    if (filters.agent.length > 0 && !filters.agent.includes(session.agent_id)) {
      continue;
    }
    if (filters.reach.length > 0 && !filters.reach.includes(status.connectivity)) {
      continue;
    }

    if (terms.length > 0) {
      const projectName = !session.project_id
        ? 'no project'
        : projectById.get(session.project_id)?.name ?? 'project unavailable';
      const haystack = [
        session.session_name,
        projectName,
        agent?.hostname ?? '',
        agent?.display_name ?? '',
        session.agent_id,
        status.providerLabel,
      ]
        .join(' ')
        .toLowerCase();
      if (!terms.every((term) => haystack.includes(term))) {
        continue;
      }
    }

    matching.push(session);
  }

  return { matching, totalOrdinaryInScope };
}

/**
 * Compute authorized distinct-session attention counts per Project (#5658).
 */
export function computeProjectAttentionCounts({
  sessions,
  openAttentionBySession,
  serverReportedCounts,
}: {
  sessions: readonly Session[];
  openAttentionBySession: ReadonlyMap<string, SessionAttentionRequest[]>;
  serverReportedCounts?: readonly ProjectAttentionCount[];
}): {
  totalDistinctSessions: number;
  byProjectId: Map<string, number>;
  unassignedDistinctSessions: number;
} {
  const byProjectSets = new Map<string, Set<string>>();
  const unassignedSet = new Set<string>();
  const allDistinct = new Set<string>();

  const sessionById = new Map(sessions.map((s) => [s.session_id, s]));
  for (const [sessionId, requests] of openAttentionBySession.entries()) {
    const session = sessionById.get(sessionId);
    const activeRequests = requests.filter(
      (req) =>
        (req.status === 'pending' || req.status === 'acknowledged') &&
        (!session?.instance_id || req.instance_id === session.instance_id),
    );
    if (activeRequests.length === 0) {
      continue;
    }
    allDistinct.add(sessionId);
    const projectId = session?.project_id ?? activeRequests[0].project_id ?? null;
    if (projectId) {
      let set = byProjectSets.get(projectId);
      if (!set) {
        set = new Set();
        byProjectSets.set(projectId, set);
      }
      set.add(sessionId);
    } else {
      unassignedSet.add(sessionId);
    }
  }

  const byProjectId = new Map<string, number>();
  for (const [projectId, set] of byProjectSets.entries()) {
    byProjectId.set(projectId, set.size);
  }

  if (allDistinct.size === 0 && serverReportedCounts && serverReportedCounts.length > 0) {
    let total = 0;
    let unassigned = 0;
    for (const row of serverReportedCounts) {
      total += row.distinct_session_count;
      if (row.project_id) {
        byProjectId.set(row.project_id, row.distinct_session_count);
      } else {
        unassigned += row.distinct_session_count;
      }
    }
    return {
      totalDistinctSessions: total,
      byProjectId,
      unassignedDistinctSessions: unassigned,
    };
  }

  return {
    totalDistinctSessions: allDistinct.size,
    byProjectId,
    unassignedDistinctSessions: unassignedSet.size,
  };
}

const FILTER_STORAGE_PREFIX = 'nession:session-filters:v1:';
const ACK_STORAGE_PREFIX = 'nession:session-attention-ack:v1:';

function sanitizeStringList<T extends string>(
  raw: unknown,
  allowed?: ReadonlySet<string>,
): T[] {
  if (!Array.isArray(raw)) {
    return [];
  }
  const seen = new Set<string>();
  const result: T[] = [];
  for (const entry of raw) {
    if (typeof entry !== 'string' || !entry.trim()) {
      continue;
    }
    if (allowed && !allowed.has(entry)) {
      continue;
    }
    if (!seen.has(entry)) {
      seen.add(entry);
      result.push(entry as T);
    }
  }
  return result;
}

const ALLOWED_STATUS_VALUES = new Set<string>(
  SESSION_STATUS_FACET_OPTIONS.map((o) => o.value),
);
const ALLOWED_PROVIDER_VALUES = new Set<string>(
  SESSION_PROVIDER_FACET_OPTIONS.map((o) => o.value),
);
const ALLOWED_REACH_VALUES = new Set<string>(Object.keys(EXTENDED_REACHABILITY_LABELS));

export function loadPersistedProjectFilters(
  serverScope: string,
  projectScope: SessionProjectScope,
): SessionMultiSelectFilters {
  if (typeof window === 'undefined') {
    return EMPTY_SESSION_MULTI_FILTERS;
  }
  try {
    const raw = window.localStorage.getItem(`${FILTER_STORAGE_PREFIX}${serverScope}`);
    if (!raw) {
      return EMPTY_SESSION_MULTI_FILTERS;
    }
    const parsed = JSON.parse(raw) as Record<string, Partial<SessionMultiSelectFilters>>;
    const entry = parsed?.[projectScope];
    if (!entry || typeof entry !== 'object') {
      return EMPTY_SESSION_MULTI_FILTERS;
    }
    return {
      status: sanitizeStringList<SessionStatusFacet>(entry.status, ALLOWED_STATUS_VALUES),
      provider: sanitizeStringList<SessionProviderFacet>(
        entry.provider,
        ALLOWED_PROVIDER_VALUES,
      ),
      agent: sanitizeStringList<string>(entry.agent),
      reach: sanitizeStringList<SessionReachabilityFacet>(entry.reach, ALLOWED_REACH_VALUES),
    };
  } catch {
    return EMPTY_SESSION_MULTI_FILTERS;
  }
}

export function savePersistedProjectFilters(
  serverScope: string,
  projectScope: SessionProjectScope,
  filters: SessionMultiSelectFilters,
): void {
  if (typeof window === 'undefined') {
    return;
  }
  try {
    const key = `${FILTER_STORAGE_PREFIX}${serverScope}`;
    const existingRaw = window.localStorage.getItem(key);
    const map: Record<string, SessionMultiSelectFilters> = existingRaw
      ? (JSON.parse(existingRaw) as Record<string, SessionMultiSelectFilters>)
      : {};
    map[projectScope] = filters;
    window.localStorage.setItem(key, JSON.stringify(map));
  } catch {
    // Ignore storage quota / private mode failures.
  }
}

export function loadPersistedAcknowledgedRefs(serverScope: string): Set<string> {
  if (typeof window === 'undefined') {
    return new Set();
  }
  try {
    const raw = window.localStorage.getItem(`${ACK_STORAGE_PREFIX}${serverScope}`);
    if (!raw) {
      return new Set();
    }
    const arr = JSON.parse(raw) as unknown;
    return new Set(sanitizeStringList<string>(arr));
  } catch {
    return new Set();
  }
}

export function savePersistedAcknowledgedRefs(
  serverScope: string,
  refs: ReadonlySet<string>,
): void {
  if (typeof window === 'undefined') {
    return;
  }
  try {
    const bounded = [...refs].slice(-500);
    window.localStorage.setItem(
      `${ACK_STORAGE_PREFIX}${serverScope}`,
      JSON.stringify(bounded),
    );
  } catch {
    // Ignore storage quota / private mode failures.
  }
}
