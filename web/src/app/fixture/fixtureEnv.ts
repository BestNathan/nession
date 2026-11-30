import { manifestsOf, ProtocolDirectory } from '@/platform/protocol';
import type { PluginSurface, SocketMessage } from '@/platform/socket/types';
import type {
  ActiveEnvFile,
  EnvFileInfo,
  EnvFileRef,
  EnvGetResponse,
  EnvListResponse,
  EnvSource,
  EnvWriteResponse,
  SessionEnvActiveResponse,
  SessionEnvBindingResponse,
  SessionEnvEffectiveObservation,
} from '@/capabilities/env';
import { WIRE as ENV_LIST_WIRE } from '@/generated/protocol/core/server-env-list/v1';
import { WIRE as ENV_GET_WIRE } from '@/generated/protocol/core/server-env-get/v1';
import { WIRE as ENV_WRITE_WIRE } from '@/generated/protocol/core/server-env-write/v1';
import { WIRE as SESSION_ENV_ACTIVE_WIRE } from '@/generated/protocol/core/server-session-env-active/v1';
import { WIRE as SESSION_ENV_BINDING_GET_WIRE } from '@/generated/protocol/core/server-session-env-binding-get/v1';
import { WIRE as SESSION_ENV_BINDING_SET_WIRE } from '@/generated/protocol/core/server-session-env-binding-set/v1';
import { WIRE as SESSION_ENV_BINDING_REAPPLY_WIRE } from '@/generated/protocol/core/server-session-env-binding-reapply/v1';
import { WIRE as SESSION_ENV_EFFECTIVE_GET_WIRE } from '@/generated/protocol/core/server-session-env-effective-get/v1';
import { FIXTURE_AGENTS, FIXTURE_SELECTED_ID } from './fixtureData';

/**
 * A canned env backend for the fixture route (#1202, Session-first in #2654).
 *
 * The fixture is offline, so the Environment capability has nothing to talk
 * to. This stands in for the server's `server.env.*` answers with
 * deterministic data, which is what lets the canonical route render the
 * context-first surfaces at all — and therefore what lets e2e assert the
 * #1202/#2654 states (masked sensitive value, empty value, skipped line,
 * Session-first binding, ordered draft, pending/unsupported/outdated
 * disclosure) against real DOM rather than against a jsdom mock.
 *
 * The states emerge from the *files*, never from a named view: a route can
 * ask for the empty inventory (`env=empty`), but "the masked row" exists
 * because `staging.env` contains a key that matches the shared sensitive
 * pattern, and the in-use dialog exists because `prod.env` is used by two
 * sessions. A fixture that named states directly would let a test assert a
 * rendering the app never decided on.
 *
 * Binding SET/REAPPLY mutate an in-memory revision, because a replace-whole
 * selection is exactly what the fixture can simulate: the follow-up read
 * answers the new state, so the draft's Apply → Session overview flow is a
 * state the product really produces. Content writes and deletes stay
 * rejected: a stateless fixture that answered success would render a follow-up
 * state the product cannot produce (the "saved" content would be gone on the
 * next read). Specs drive those dialogs up to confirmation, not past it.
 *
 *   /#/fixture/workspace?capability=env                  → Session overview, in sync
 *   /#/fixture/workspace?capability=env&env=empty        → no profiles, no binding
 *   /#/fixture/workspace?capability=env&env=many         → a long profile list,
 *                                                          for end-of-scroll geometry
 *   /#/fixture/workspace?capability=env&env=warnings     → one profile with a
 *                                                          long variable list and
 *                                                          many skipped lines (#4188)
 *   /#/fixture/workspace?capability=env&env=pending      → waiting for the next prompt
 *   /#/fixture/workspace?capability=env&env=outdated     → source changed; Reapply
 *   /#/fixture/workspace?capability=env&env=unsupported  → tmux applied, shell unsupported
 *   /#/fixture/workspace?capability=env&env=error        → materialization failed
 *   /#/fixture/workspace?capability=env&env=unavailable  → Agent did not report
 *   /#/fixture/workspace?capability=env&env=race         → first list answer held; imports mutate
 *   /#/fixture/workspace?capability=env&env=deferred-binding&git=selection-overlap
 *                                                        → Session A SET held across A→B selection
 */

/**
 * `staging.env` — Session-active, and carries every variable-row state: a
 * sensitive key, an empty value, a skipped line — and six assignments, which
 * is the threshold past which the Variables view offers its filter.
 */
const STAGING_CONTENT = [
  'NODE_ENV=staging',
  'API_BASE=https://staging.internal',
  'API_KEY=staging-secret-9f2c7d',
  'EMPTY_OVERRIDE=',
  'FEATURE_FLAGS=beta,workspace',
  'LOG_LEVEL=debug',
  'this line has no equals sign',
].join('\n');

/** `prod.env` — agent-local and in use, so every write path explains impact. */
const PROD_CONTENT = [
  'NODE_ENV=production',
  'DATABASE_URL=postgres://db.internal:5432/app',
  'DB_PASSWORD=prod-password-77',
  'LOG_LEVEL=info',
].join('\n');

/** `local.env` — a quiet third row: no sensitivity, no usage, no warnings. */
const LOCAL_CONTENT = ['DEBUG=true', 'PORT=13000'].join('\n');

/**
 * A second Server profile for the #3649 Project-defaults Case. It is only
 * offered by `?env=project-env`, so the canonical Environment screens keep
 * their three-file baseline.
 */
const SHARED_CONTENT = ['SHARED=project-default'].join('\n');

/** The sessions the server would name for `prod.env` — including none of the fixture's own. */
const PROD_IN_USE_BY = ['api-tests', 'deploy'];

const FILES: EnvFileInfo[] = [
  {
    name: 'staging.env',
    source: 'server',
    size: STAGING_CONTENT.length,
    modified: 1756684800,
    var_count: 6,
  },
  {
    name: 'prod.env',
    source: 'agent',
    agent_id: 'devbox-01',
    size: PROD_CONTENT.length,
    modified: 1756598400,
    var_count: 4,
  },
  {
    name: 'local.env',
    source: 'agent',
    agent_id: 'devbox-01',
    size: LOCAL_CONTENT.length,
    modified: 1756512000,
    var_count: 2,
  },
];

/** The deterministic long list behind `env=many` (#4115's endpoint Case). */
const MANY_PROFILE_COUNT = 24;

function manyProfileName(index: number): string {
  return `many-${String(index).padStart(2, '0')}.env`;
}

function manyProfileContent(index: number): string {
  return [
    `NODE_ENV=many-${index}`,
    `API_BASE=https://many-${index}.internal`,
    'LOG_LEVEL=info',
    'FEATURE_FLAGS=workspace',
  ].join('\n');
}

function isManyProfile(name: unknown): boolean {
  return typeof name === 'string' && /^many-\d{2}\.env$/.test(name);
}

/** The `env=many` inventory: a long list of ordinary server profiles. */
function manyProfiles(): EnvFileInfo[] {
  return Array.from({ length: MANY_PROFILE_COUNT }, (_, index) => ({
    name: manyProfileName(index),
    source: 'server',
    size: manyProfileContent(index).length,
    modified: 1756400000 + index,
    var_count: 4,
  }));
}

/**
 * The `env=warnings` profile (#4188): enough valid assignments to overflow the
 * Variables list and enough skipped lines to overflow the warning block. The
 * details and editor Cases need both surfaces to have real painted content past
 * the first screenful at a phone width.
 */
const WARNINGS_PROFILE_NAME = 'noisy.env';
const WARNINGS_VAR_COUNT = 36;
const WARNINGS_SKIPPED_COUNT = 24;

const WARNINGS_CONTENT = [
  ...Array.from(
    { length: WARNINGS_VAR_COUNT },
    (_, index) => `LONG_LIST_KEY_${String(index).padStart(2, '0')}=value-${index}`,
  ),
  ...Array.from(
    { length: WARNINGS_SKIPPED_COUNT },
    (_, index) => `this line is not an assignment ${index}`,
  ),
].join('\n');

const WARNINGS_PROFILE: EnvFileInfo = {
  name: WARNINGS_PROFILE_NAME,
  source: 'server',
  size: WARNINGS_CONTENT.length,
  modified: 1756492800,
  var_count: WARNINGS_VAR_COUNT,
};

function contentFor(payload: Record<string, unknown>): EnvGetResponse {
  const key = `${String(payload.source)}:${String(payload.agent_id ?? '')}:${String(payload.name)}`;
  if (key === 'server::staging.env') {
    return { success: true, content: STAGING_CONTENT, in_use_by: [] };
  }
  if (key === 'agent:devbox-01:prod.env') {
    return { success: true, content: PROD_CONTENT, in_use_by: PROD_IN_USE_BY };
  }
  if (key === 'agent:devbox-01:local.env') {
    return { success: true, content: LOCAL_CONTENT, in_use_by: [] };
  }
  if (key === 'server::shared.env') {
    return { success: true, content: SHARED_CONTENT, in_use_by: [] };
  }
  if (key === `server::${WARNINGS_PROFILE_NAME}`) {
    return { success: true, content: WARNINGS_CONTENT, in_use_by: [] };
  }
  if (key.startsWith('server::') && isManyProfile(payload.name)) {
    const index = Number.parseInt(String(payload.name).slice(5, 7), 10);
    return { success: true, content: manyProfileContent(index), in_use_by: [] };
  }
  return { success: false, error: `env file not found: ${String(payload.name)}` };
}

/** The files the selected Session has sourced — asked per session, like the server. */
function activeFor(sessionId: unknown): SessionEnvActiveResponse {
  if (sessionId !== FIXTURE_SELECTED_ID) {
    return { active: [] };
  }
  const active: ActiveEnvFile[] = [{ name: 'staging.env', source: 'server', phase: 'attach' }];
  return { active };
}

const BINDING_REF: EnvFileRef = { name: 'staging.env', source: 'server' };

/** The keys a profile would manage, derived from the content the fixture serves. */
const KEYS: Record<string, string[]> = {
  'server::staging.env': ['API_BASE', 'API_KEY', 'EMPTY_OVERRIDE', 'FEATURE_FLAGS', 'LOG_LEVEL', 'NODE_ENV'],
  'server::shared.env': ['SHARED'],
  'agent:devbox-01:prod.env': ['DATABASE_URL', 'DB_PASSWORD', 'LOG_LEVEL', 'NODE_ENV'],
  'agent:devbox-01:local.env': ['DEBUG', 'PORT'],
};

function refIdentity(ref: EnvFileRef): string {
  return `${ref.source}:${ref.agent_id ?? ''}:${ref.name}`;
}

function managedKeys(refs: EnvFileRef[]): string[] {
  const keys = new Set<string>();
  for (const ref of refs) {
    for (const key of KEYS[refIdentity(ref)] ?? []) {
      keys.add(key);
    }
  }
  return [...keys];
}

interface BindingShape {
  status: string;
  shell: string | null;
  shellRevision: number | null;
  lastError: string | null;
  outdated: boolean;
}

const IN_SYNC: BindingShape = {
  status: 'in_sync',
  shell: 'bash',
  shellRevision: null,
  lastError: null,
  outdated: false,
};

/**
 * Render the desired + observed state for an ordered selection. `applied`
 * describes how far the Agent got; the fixture never invents convergence.
 */
function bindingState(
  refs: EnvFileRef[],
  desiredRevision: number,
  appliedRevision: number,
  shape: BindingShape,
): SessionEnvBindingResponse {
  const desired = refs.map((profile) => ({
    profile,
    phase: 'attach',
    content_hash: null,
    outdated: shape.outdated,
  }));
  return {
    success: true,
    binding: {
      session_id: FIXTURE_SELECTED_ID,
      desired_revision: desiredRevision,
      desired_profiles: desired,
      observed: {
        applied_revision: appliedRevision,
        status: shape.status,
        profiles: refs,
        managed_keys: managedKeys(refs),
        shell: shape.shell,
        shell_revision: shape.shellRevision,
        last_error: shape.lastError,
      },
    },
    warnings: [],
  };
}

/** The current Session's binding at the start of a scenario. */
function bindingFor(scenario: string): SessionEnvBindingResponse {
  if (scenario === 'empty') {
    return {
      success: true,
      binding: {
        session_id: FIXTURE_SELECTED_ID,
        desired_revision: 0,
        desired_profiles: [],
      },
      warnings: [],
    };
  }
  if (scenario === 'pending') {
    return bindingState([BINDING_REF], 4, 4, {
      status: 'pending_shell',
      shell: 'bash',
      shellRevision: null,
      lastError: null,
      outdated: false,
    });
  }
  if (scenario === 'outdated') {
    return bindingState([BINDING_REF], 4, 3, {
      status: 'in_sync',
      shell: 'bash',
      shellRevision: 3,
      lastError: null,
      outdated: true,
    });
  }
  if (scenario === 'unsupported') {
    return bindingState([BINDING_REF], 3, 3, {
      status: 'unsupported_shell',
      shell: 'fish',
      shellRevision: null,
      lastError: 'No Session-local adapter for shell /usr/bin/fish.',
      outdated: false,
    });
  }
  if (scenario === 'error') {
    return bindingState([BINDING_REF], 3, 2, {
      status: 'error',
      shell: 'bash',
      shellRevision: 2,
      lastError: 'Failed to write the Session environment: permission denied.',
      outdated: false,
    });
  }
  return bindingState([BINDING_REF], 3, 3, {
    ...IN_SYNC,
    shellRevision: 3,
  });
}

/** Apply a new ordered selection: materialization waits for the next prompt. */
function afterSet(binding: SessionEnvBindingResponse, refs: EnvFileRef[]): SessionEnvBindingResponse {
  const current = binding.binding;
  const revision = (current?.desired_revision ?? 0) + 1;
  if (refs.length === 0) {
    return {
      success: true,
      binding: {
        session_id: FIXTURE_SELECTED_ID,
        desired_revision: revision,
        desired_profiles: [],
        observed: {
          applied_revision: revision,
          status: 'in_sync',
          profiles: [],
          managed_keys: [],
          shell: 'bash',
          shell_revision: revision,
          last_error: null,
        },
      },
      warnings: [],
    };
  }
  return bindingState(refs, revision, current ? current.observed?.applied_revision ?? 0 : 0, {
    status: 'pending_shell',
    shell: 'bash',
    shellRevision: null,
    lastError: null,
    outdated: false,
  });
}

/**
 * Reapply re-resolves the desired selection at a new revision. A shell that
 * has no adapter, or a materialization error, stays that way — reapply is a
 * retry, not a different shell.
 */
function afterReapply(binding: SessionEnvBindingResponse): SessionEnvBindingResponse {
  const current = binding.binding;
  if (!current) {
    return binding;
  }
  const refs = current.desired_profiles.map((entry) => entry.profile);
  const revision = current.desired_revision + 1;
  const observed = current.observed;
  if (observed?.status === 'unsupported_shell' || observed?.status === 'error') {
    return bindingState(refs, revision, observed.applied_revision, {
      status: observed.status,
      shell: observed.shell ?? null,
      shellRevision: observed.shell_revision ?? null,
      lastError: observed.last_error ?? null,
      outdated: false,
    });
  }
  return bindingState(refs, revision, revision, {
    status: 'in_sync',
    shell: observed?.shell ?? 'bash',
    shellRevision: revision,
    lastError: null,
    outdated: false,
  });
}

/**
 * Test-only control for the `env=race` scenario (#2878).
 *
 * The first list answer is held so a test can commit an import while that
 * older request is still in flight; releasing it answers with the snapshot
 * taken when the request was issued. This is the ordering the real server
 * produces when a slow response was computed before the import, not a state
 * the product cannot reach.
 */
export interface FixtureEnvControl {
  /** Resolve the held first list with the snapshot captured at request time. */
  releaseList: () => void;
  /** True while the held first list is waiting to be released. */
  isHeld: () => boolean;
  /**
   * Simulate another client committing a binding revision (#4711 SC-05). The
   * next `server.session.env.changed` invalidation makes the open surface
   * re-read without a remount.
   */
  applyExternalBinding: (
    refs: EnvFileRef[],
    revision: number,
    status: string,
  ) => void;
  /** Simulate another client's profile write/delete invalidation. */
  emitProfileChanged: (event: {
    name: string;
    source: EnvSource;
    agent_id?: string | null;
  }) => void;
}

/** #3444: deferred Session A binding reply, controlled from Playwright. */
export interface FixtureDeferredBindingControl {
  releaseBinding: () => void;
  isHeld: () => boolean;
}

/**
 * The Environment capability's applied observation for the fixture binding
 * (#4711). It is derived from the observed half only — this fixture has no
 * deeper Agent record — so provenance is honestly `unknown` and every value is
 * redacted. Nothing here invents a value from the current Profile content.
 */
function effectiveFor(binding: SessionEnvBindingResponse): SessionEnvEffectiveObservation {
  const current = binding.binding;
  const observed = current?.observed;
  if (!current || !observed) {
    return {
      bound: false,
      applied_revision: 0,
      observed_at: 1756425600,
      status: 'unbound',
      keys: [],
    };
  }
  return {
    bound: true,
    applied_revision: observed.applied_revision,
    observed_at: 1756425600,
    status: observed.status,
    shell: observed.shell ?? null,
    shell_revision: observed.shell_revision ?? null,
    keys: observed.managed_keys.map((key) => ({
      key,
      availability: 'redacted',
      provenance: 'unknown',
    })),
  };
}

/** Read one mutable `env=race` profile, including a just-imported one. */
function raceEnvContent(
  contents: ReadonlyMap<string, string>,
  payload: Record<string, unknown>,
): EnvGetResponse {
  const key = `${String(payload.source)}:${String(payload.agent_id ?? '')}:${String(payload.name)}`;
  const content = contents.get(key);
  if (content === undefined) {
    return { success: false, error: `env file not found: ${String(payload.name)}` };
  }
  const inUse = key === 'agent:devbox-01:prod.env' ? PROD_IN_USE_BY : [];
  return { success: true, content, in_use_by: inUse };
}

function countAssignments(content: string): number {
  return content
    .split('\n')
    .filter((line) => /^[A-Za-z_][A-Za-z0-9_]*=/.test(line)).length;
}

/**
 * Apply the one write `env=race` accepts: a successful import adds its file
 * to the list the next read returns. This is the state a real import produces;
 * the fixture still refuses writes in every other scenario.
 */
function raceEnvWrite(
  files: EnvFileInfo[],
  contents: Map<string, string>,
  payload: Record<string, unknown>,
): EnvWriteResponse {
  const name = String(payload.name ?? '');
  if (!name) {
    return { success: false, error: 'name required' };
  }
  const source: EnvSource = payload.source === 'agent' ? 'agent' : 'server';
  const agentId = source === 'agent' && payload.agent_id ? String(payload.agent_id) : undefined;
  const key = `${source}:${agentId ?? ''}:${name}`;
  if (contents.has(key) && payload.overwrite !== true) {
    return { success: false, exists: true };
  }
  const content = String(payload.content ?? '');
  contents.set(key, content);
  const entry: EnvFileInfo = {
    name,
    source,
    agent_id: agentId,
    size: content.length,
    modified: Date.now(),
    var_count: countAssignments(content),
  };
  const index = files.findIndex(
    (file) => `${file.source}:${file.agent_id ?? ''}:${file.name}` === key,
  );
  if (index >= 0) {
    files[index] = entry;
  } else {
    files.push(entry);
  }
  return { success: true };
}

interface FixtureEnvState {
  scenario: string;
  race: boolean;
  deferredBinding: boolean;
  files: EnvFileInfo[];
  contents: Map<string, string>;
  binding: SessionEnvBindingResponse;
  holdNextList: boolean;
  releaseHeldList: (() => void) | null;
  releaseHeldBinding: (() => void) | null;
}

/** One fixture request, answered from the mutable scenario state. */
function requestFixtureEnv<T>(
  state: FixtureEnvState,
  type: string,
  payload: Record<string, unknown>,
): Promise<T> {
  if (type === ENV_LIST_WIRE) {
    if (state.holdNextList) {
      state.holdNextList = false;
      const snapshot: EnvListResponse = { files: [...state.files] };
      return new Promise<EnvListResponse>((resolve) => {
        state.releaseHeldList = () => resolve(snapshot);
      }) as Promise<T>;
    }
    return Promise.resolve({ files: [...state.files] } as T);
  }
  if (type === ENV_GET_WIRE) {
    return Promise.resolve(
      (state.race
        ? raceEnvContent(state.contents, payload)
        : contentFor(payload)) as T,
    );
  }
  if (type === ENV_WRITE_WIRE && state.race) {
    return Promise.resolve(raceEnvWrite(state.files, state.contents, payload) as T);
  }
  if (type === SESSION_ENV_ACTIVE_WIRE) {
    return Promise.resolve(activeFor(payload.session_id) as T);
  }
  if (type === SESSION_ENV_BINDING_GET_WIRE) {
    if (state.scenario === 'unavailable') {
      return Promise.reject(new Error('Agent did not report the Session environment'));
    }
    return Promise.resolve(state.binding as T);
  }
  if (type === SESSION_ENV_EFFECTIVE_GET_WIRE) {
    if (state.scenario === 'unavailable') {
      return Promise.reject(
        new Error('Agent did not report the effective Session environment'),
      );
    }
    return Promise.resolve({
      session_id: String(payload.session_id ?? FIXTURE_SELECTED_ID),
      success: true,
      effective: effectiveFor(state.binding),
    } as T);
  }
  if (type === SESSION_ENV_BINDING_SET_WIRE) {
    const refs = Array.isArray(payload.profiles)
      ? (payload.profiles as EnvFileRef[])
      : [];
    const next = afterSet(state.binding, refs);
    if (state.deferredBinding && payload.session_id === FIXTURE_SELECTED_ID) {
      // The response is held while the user changes the active Session; the
      // original Server mutation still belongs exclusively to A.
      return new Promise<T>((resolve) => {
        state.releaseHeldBinding = () => {
          state.binding = next;
          resolve({ ...next, warnings: ['A-only late warning'] } as T);
        };
      });
    }
    state.binding = next;
    return Promise.resolve(state.binding as T);
  }
  if (type === SESSION_ENV_BINDING_REAPPLY_WIRE) {
    state.binding = afterReapply(state.binding);
    return Promise.resolve(state.binding as T);
  }
  return Promise.reject(new Error(`fixture env surface does not answer ${type}`));
}

/** Install the route's review controls; they are outside the product. */
function installFixtureEnvControls(
  state: FixtureEnvState,
  emit: (type: string, payload: unknown) => void,
): void {
  if (typeof window === 'undefined') {
    return;
  }
  if (state.deferredBinding) {
    (window as Window & { fixtureEnvBinding?: FixtureDeferredBindingControl }).fixtureEnvBinding = {
      releaseBinding: () => {
        state.releaseHeldBinding?.();
        state.releaseHeldBinding = null;
      },
      isHeld: () => state.releaseHeldBinding !== null,
    };
  }
  (window as Window & { fixtureEnv?: FixtureEnvControl }).fixtureEnv = {
    releaseList: () => {
      state.releaseHeldList?.();
      state.releaseHeldList = null;
    },
    isHeld: () => state.releaseHeldList !== null,
    applyExternalBinding: (refs, revision, status) => {
      state.binding = bindingState(refs, revision, revision, {
        status,
        shell: 'bash',
        shellRevision: status === 'pending_shell' ? null : revision,
        lastError: null,
        outdated: false,
      });
      emit('server.session.env.changed', {
        session_id: FIXTURE_SELECTED_ID,
        desired_revision: revision,
        observed_revision: revision,
        status,
      });
    },
    emitProfileChanged: (event) => emit('server.env.changed', event),
  };
}

export function fixtureEnvSurface(search: string): PluginSurface {
  const scenario = new URLSearchParams(search).get('env') ?? 'profiles';
  const files: EnvFileInfo[] = scenario === 'empty'
    ? []
    : scenario === 'warnings'
      ? [WARNINGS_PROFILE]
      : [...FILES];
  if (scenario === 'many') {
    files.push(...manyProfiles());
  }
  if (scenario === 'project-env') {
    files.push({
      name: 'shared.env',
      source: 'server',
      size: SHARED_CONTENT.length,
      modified: 1756425600,
      var_count: 1,
    });
  }
  const state: FixtureEnvState = {
    scenario,
    race: scenario === 'race',
    deferredBinding: scenario === 'deferred-binding',
    files,
    // Only `env=race` mutates the list and accepts writes: the Case needs an
    // import that really adds a Profile and a first list answer that can settle
    // after it. Every other scenario keeps the stateless read-only answers.
    contents: new Map<string, string>([
      ['server::staging.env', STAGING_CONTENT],
      ['server::shared.env', SHARED_CONTENT],
      ['agent:devbox-01:prod.env', PROD_CONTENT],
      ['agent:devbox-01:local.env', LOCAL_CONTENT],
    ]),
    binding: bindingFor(scenario),
    holdNextList: scenario === 'race',
    releaseHeldList: null,
    releaseHeldBinding: null,
  };

  // The fixture's own notification channel (#4711): another client's mutation
  // reaches the open surface exactly as the Server's identity-only invalidation
  // would, and the capability re-reads through the same controller.
  const subscriptions = new Map<
    string,
    Set<(payload: unknown, raw: SocketMessage) => void>
  >();
  const emit = (type: string, payload: unknown): void => {
    for (const handler of subscriptions.get(type) ?? []) {
      handler(payload, {
        msg_type: type,
        id: '',
        timestamp: Date.now(),
        payload,
      });
    }
  };
  installFixtureEnvControls(state, emit);

  // The real directory is filled from the agent list; the fixture fills the
  // same directory from the same FIXTURE_AGENTS the rest of the route renders
  // (same move as fixtureGitSurface).
  const protocols = new ProtocolDirectory();
  protocols.publish(manifestsOf(FIXTURE_AGENTS));

  return {
    connectionState: 'connected',
    protocols,
    request<T>(type: string, payload: Record<string, unknown>): Promise<T> {
      return requestFixtureEnv<T>(state, type, payload);
    },
    send(): void {},
    subscribe(type: string, handler: (payload: unknown, raw: SocketMessage) => void): () => void {
      const handlers = subscriptions.get(type) ?? new Set();
      handlers.add(handler);
      subscriptions.set(type, handlers);
      return () => {
        handlers.delete(handler);
      };
    },
    onBinary(): () => void {
      return () => {};
    },
    waitForConnection(): Promise<void> {
      return Promise.resolve();
    },
    onConnectionStateChange(): () => void {
      return () => {};
    },
  };
}
