import { useEffect, useMemo, useState } from 'react';
import { manifestsOf, ProtocolDirectory } from '@/platform/protocol';
import type { PluginSurface } from '@/platform/socket/types';
import { projectsApi } from '@/product/project';
import { useProjects } from '@/product/project/hooks/useProjects';
import { useProjectDialogs } from '@/product/project/hooks/useProjectDialogs';
import type { Project, ProjectLocation, ProjectShellProps } from '@/product/project/types';
import type { ObservedWorktree } from '@/generated/protocol/core/server-project-location-worktree-list/v1';
import { DEFAULT_CHECKOUT_POLICY } from '@/product/project/model/locationHelpers';
import { FIXTURE_AGENTS } from './fixtureData';
import { FIXTURE_PROJECT_SOURCE_DIGEST } from './fixtureImages';

export const PROJECT_ONE = 'project-00000000-0000-4000-8000-000000000001';
export const PROJECT_TWO = 'project-00000000-0000-4000-8000-000000000002';
const CREATED_AT = 1_762_300_000;
const UPDATED_AT = 1_762_303_600;

function existingFixtureLocation(opts: {
  locationId: string;
  projectId: string;
  name: string;
  agentId: string;
  path: string;
  isDefault?: boolean;
}): ProjectLocation {
  return {
    location_id: opts.locationId,
    project_id: opts.projectId,
    name: opts.name,
    is_default: opts.isDefault ?? false,
    kind: { type: 'existing', agent_id: opts.agentId, path: opts.path },
    checkout_policy: { ...DEFAULT_CHECKOUT_POLICY },
    created_at: CREATED_AT,
    updated_at: UPDATED_AT,
  };
}

function seedProjects(): Project[] {
  return [
    {
      project_id: PROJECT_ONE,
      name: 'Nession',
      description: 'Workspace for Nession',
      source: {
        repository_url: 'https://github.com/BestNathan/nession.git',
        ref: 'main',
      },
      locations: [
        existingFixtureLocation({
          locationId: 'loc-00000000-0000-4000-8000-000000000001',
          projectId: PROJECT_ONE,
          name: 'nession',
          agentId: 'macbook',
          path: '/Users/nathan/code/nession',
          isDefault: true,
        }),
      ],
      session_defaults: {
        shell: '/bin/zsh',
        env_profile_ids: ['staging.env'],
        sandbox_policy_ref: 'sandbox/default',
      },
      image_digest: FIXTURE_PROJECT_SOURCE_DIGEST,
      created_at: CREATED_AT,
      updated_at: UPDATED_AT,
    },
    {
      project_id: PROJECT_TWO,
      name: 'Ops notes',
      locations: [],
      created_at: CREATED_AT + 60,
      updated_at: UPDATED_AT + 60,
    },
  ];
}

function offlineProjects(): Project[] {
  const projects = seedProjects();
  projects[0].locations = [
    existingFixtureLocation({
      locationId: 'loc-00000000-0000-4000-8000-000000000002',
      projectId: PROJECT_ONE,
      name: 'sg-prod',
      agentId: 'sg-prod',
      path: '/srv/nession',
      isDefault: true,
    }),
  ];
  return projects;
}

/**
 * Two online Existing Locations with multi-segment paths (#3089 SC-07). The
 * canonical single short location cannot exercise the Select's wrapping
 * boundary, and the offline scenario cannot exercise selection.
 */
function longLocationProjects(): Project[] {
  const projects = seedProjects();
  projects[0].locations = [
    existingFixtureLocation({
      locationId: 'loc-00000000-0000-4000-8000-000000000003',
      projectId: PROJECT_ONE,
      name: 'macbook-worktree',
      agentId: 'macbook',
      path: '/Users/nathan/code/nession/.claude/worktrees/fix-3089-select-location-geometry/web/src/product/session/components',
      isDefault: true,
    }),
    existingFixtureLocation({
      locationId: 'loc-00000000-0000-4000-8000-000000000004',
      projectId: PROJECT_ONE,
      name: 'devbox-long',
      agentId: 'devbox-01',
      path: '/workspace/nession/services/web/src/product/session/components/very-long-directory-name-for-geometry',
      isDefault: false,
    }),
  ];
  return projects;
}

/** A declared Server reference the ENV Library no longer contains (#3649). */
function missingEnvProjects(): Project[] {
  const projects = seedProjects();
  projects[0].session_defaults = {
    shell: '/bin/zsh',
    env_profile_ids: ['staging.env', 'missing.env'],
    sandbox_policy_ref: 'sandbox/default',
  };
  return projects;
}

/** Two ordered Server ENV references for the #3649 reorder/edit Case. */
function orderedEnvProjects(): Project[] {
  const projects = seedProjects();
  projects[0].session_defaults = {
    shell: '/bin/zsh',
    env_profile_ids: ['staging.env', 'shared.env'],
    sandbox_policy_ref: 'sandbox/default',
  };
  return projects;
}

export type FixtureProjectsScenario =
  | 'canonical'
  | 'empty'
  | 'error'
  | 'loading'
  | 'offline'
  | 'long'
  | 'missing-env'
  | 'ordered-env'
  | 'stale-list';

export function fixtureProjectsScenario(search: string): FixtureProjectsScenario {
  const value = new URLSearchParams(search).get('projects');
  if (
    value === 'empty' ||
    value === 'error' ||
    value === 'loading' ||
    value === 'offline' ||
    value === 'long' ||
    value === 'missing-env' ||
    value === 'ordered-env' ||
    value === 'stale-list'
  ) {
    return value;
  }
  return 'canonical';
}

export function fixtureWorkspaceProjects(search = ''): {
  projects: Project[];
  loading: boolean;
} {
  const scenario = fixtureProjectsScenario(search);
  if (scenario === 'loading') {
    return { projects: [], loading: true };
  }
  if (scenario === 'empty') {
    return { projects: [], loading: false };
  }
  return { projects: seedProjects(), loading: false };
}

interface HeldList {
  /** The list as it stood when the read started. */
  snapshot: Project[];
  resolve: (payload: unknown) => void;
}

interface ProjectHarnessState {
  scenario: FixtureProjectsScenario;
  projects: Project[];
  lists: number;
  creates: Record<string, unknown>[];
  updates: Record<string, unknown>[];
  deletes: Record<string, unknown>[];
  next: number;
  /** `stale-list` reads, oldest first, settled only by the browser test. */
  heldLists: HeldList[];
}

function answerList(state: ProjectHarnessState): unknown {
  state.lists += 1;
  if (state.scenario === 'error') {
    return { projects: [], error: 'Projects could not be loaded' };
  }
  return { projects: state.projects };
}

function answerGet(state: ProjectHarnessState, payload: Record<string, unknown>): unknown {
  const project = state.projects.find((item) => item.project_id === payload.project_id);
  return project
    ? { success: true, project }
    : { success: false, error_kind: 'not_found', error: 'Project not found' };
}

function normalizeFixtureLocations(
  projectId: string,
  raw: unknown,
  nextSeed: number,
): ProjectLocation[] {
  if (!Array.isArray(raw)) {
    return [];
  }
  return raw.map((item, idx) => {
    const row = item as Record<string, unknown>;
    if (typeof row.location_id === 'string' && row.kind && typeof row.kind === 'object') {
      return row as unknown as ProjectLocation;
    }
    const agentId = String(row.agent_id ?? '');
    const path = String(row.path ?? '');
    return existingFixtureLocation({
      locationId: `loc-00000000-0000-4000-8000-${String(1000 + nextSeed * 10 + idx).padStart(12, '0')}`,
      projectId,
      name: path.split('/').filter(Boolean).pop() ?? 'location',
      agentId,
      path,
      isDefault: idx === 0,
    });
  });
}

function answerCreate(state: ProjectHarnessState, payload: Record<string, unknown>): unknown {
  state.creates.push(payload);
  const name = String(payload.name ?? '').trim();
  if (!name) {
    return { success: false, error_kind: 'invalid', error: 'project name must not be empty' };
  }
  const now = CREATED_AT + state.next;
  const projectId = `project-00000000-0000-4000-8000-${String(900 + state.next).padStart(12, '0')}`;
  const project: Project = {
    project_id: projectId,
    name,
    description: (payload.description as string | undefined) || undefined,
    source: (payload.source as Project['source']) ?? undefined,
    locations: normalizeFixtureLocations(projectId, payload.locations, state.next),
    session_defaults: (payload.session_defaults as Project['session_defaults']) ?? undefined,
    image_digest: (payload.image_digest as string | undefined) || undefined,
    created_at: now,
    updated_at: now,
  };
  state.next += 1;
  state.projects = [...state.projects, project];
  return { success: true, project };
}

function answerUpdate(state: ProjectHarnessState, payload: Record<string, unknown>): unknown {
  state.updates.push(payload);
  const index = state.projects.findIndex((item) => item.project_id === payload.project_id);
  if (index < 0) {
    return { success: false, error_kind: 'not_found', error: 'Project not found' };
  }
  const previous = state.projects[index];
  const project: Project = {
    project_id: previous.project_id,
    name: String(payload.name ?? previous.name),
    description: (payload.description as string | undefined) || undefined,
    source: (payload.source as Project['source']) ?? undefined,
    locations: normalizeFixtureLocations(previous.project_id, payload.locations, state.next),
    session_defaults: (payload.session_defaults as Project['session_defaults']) ?? undefined,
    image_digest: (payload.image_digest as string | undefined) || undefined,
    created_at: previous.created_at,
    updated_at: previous.updated_at + 1,
  };
  state.next += 1;
  state.projects = state.projects.map((item, i) => (i === index ? project : item));
  return { success: true, project };
}

function answerDelete(state: ProjectHarnessState, payload: Record<string, unknown>): unknown {
  state.deletes.push(payload);
  const exists = state.projects.some((item) => item.project_id === payload.project_id);
  if (!exists) {
    return { success: false, error_kind: 'not_found', error: 'Project not found' };
  }
  state.projects = state.projects.filter((item) => item.project_id !== payload.project_id);
  return { success: true };
}

function answerLocationCreate(state: ProjectHarnessState, payload: Record<string, unknown>) {
  const project = state.projects.find((item) => item.project_id === payload.project_id);
  if (!project) {
    return { success: false, error_kind: 'not_found', error: 'Project not found' };
  }
  state.next += 1;
  const loc: ProjectLocation = {
    location_id: `loc-00000000-0000-4000-8000-${String(2000 + state.next).padStart(12, '0')}`,
    project_id: project.project_id,
    name: String(payload.name ?? 'Location'),
    is_default: Boolean(payload.is_default),
    kind: payload.kind as ProjectLocation['kind'],
    checkout_policy: (payload.checkout_policy as ProjectLocation['checkout_policy']) ?? {
      ...DEFAULT_CHECKOUT_POLICY,
    },
    created_at: UPDATED_AT,
    updated_at: UPDATED_AT,
  };
  const locations = project.locations
    .map((existing) => (loc.is_default ? { ...existing, is_default: false } : existing))
    .concat(loc);
  state.projects = state.projects.map((item) =>
    item.project_id === project.project_id ? { ...item, locations } : item,
  );
  return { success: true, location: loc };
}

function answerLocationUpdate(state: ProjectHarnessState, payload: Record<string, unknown>) {
  const project = state.projects.find((item) => item.project_id === payload.project_id);
  const existing = project?.locations.find((loc) => loc.location_id === payload.location_id);
  if (!project || !existing) {
    return { success: false, error_kind: 'not_found', error: 'Location not found' };
  }
  const updatedLoc: ProjectLocation = {
    ...existing,
    name: String(payload.name ?? existing.name),
    is_default: Boolean(payload.is_default),
    kind: payload.kind as ProjectLocation['kind'],
    checkout_policy:
      (payload.checkout_policy as ProjectLocation['checkout_policy']) ?? existing.checkout_policy,
    updated_at: UPDATED_AT + 1,
  };
  state.projects = state.projects.map((item) =>
    item.project_id === project.project_id
      ? {
          ...item,
          locations: item.locations.map((loc) =>
            loc.location_id === updatedLoc.location_id
              ? updatedLoc
              : updatedLoc.is_default
                ? { ...loc, is_default: false }
                : loc,
          ),
        }
      : item,
  );
  return { success: true, location: updatedLoc };
}

function answerLocationObserve(state: ProjectHarnessState, payload: Record<string, unknown>) {
  const project = state.projects.find((item) => item.project_id === payload.project_id);
  const loc = project?.locations.find((item) => item.location_id === payload.location_id);
  if (!loc) {
    return { success: false, error_kind: 'not_found', error: 'Location not found' };
  }
  if (loc.kind.type === 'managed') {
    return {
      success: true,
      observation: {
        location_id: loc.location_id,
        availability: 'verified',
        observed_at: UPDATED_AT,
        git: null,
        managed: {
          workspace_id: loc.kind.workspace_id,
          status: 'available',
          mounted: false,
          lease_count: 0,
          lower_digests: loc.kind.lower_digests ?? [],
          overlay_storage: true,
          consumers: [],
        },
      },
    };
  }
  return {
    success: true,
    observation: {
      location_id: loc.location_id,
      availability: 'verified',
      observed_at: UPDATED_AT,
      git: {
        is_git_repo: true,
        repo_root: loc.kind.path,
        common_dir: `${loc.kind.path}/.git`,
        head_branch: 'main',
        dirty: false,
        worktrees: [] as ObservedWorktree[],
      },
      managed: null,
    },
  };
}

function answerLocationDelete(state: ProjectHarnessState, payload: Record<string, unknown>) {
  const project = state.projects.find((item) => item.project_id === payload.project_id);
  if (!project) {
    return { success: false, error_kind: 'not_found', error: 'Project not found' };
  }
  state.projects = state.projects.map((item) =>
    item.project_id === project.project_id
      ? {
          ...item,
          locations: item.locations.filter((loc) => loc.location_id !== payload.location_id),
        }
      : item,
  );
  return { success: true };
}

function answerFixtureRequest(
  state: ProjectHarnessState,
  type: string,
  payload: Record<string, unknown>,
): Promise<unknown> {
  const handlers: Record<string, () => unknown> = {
    'server.project.get': () => answerGet(state, payload),
    'server.project.create': () => answerCreate(state, payload),
    'server.project.update': () => answerUpdate(state, payload),
    'server.project.delete': () => answerDelete(state, payload),
    'server.project.location.list': () => {
      const project = state.projects.find((item) => item.project_id === payload.project_id);
      return {
        success: Boolean(project),
        locations: project?.locations ?? [],
        ...(project ? {} : { error: 'Project not found', error_kind: 'not_found' }),
      };
    },
    'server.project.location.get': () => {
      const project = state.projects.find((item) => item.project_id === payload.project_id);
      const location = project?.locations.find((loc) => loc.location_id === payload.location_id);
      return location
        ? { success: true, location }
        : { success: false, error_kind: 'not_found', error: 'Location not found' };
    },
    'server.project.location.create': () => answerLocationCreate(state, payload),
    'server.project.location.update': () => answerLocationUpdate(state, payload),
    'server.project.location.delete': () => answerLocationDelete(state, payload),
    'server.project.location.observe': () => answerLocationObserve(state, payload),
    'server.project.location.worktree.list': () => ({ success: true, worktrees: [] }),
    'server.project.location.worktree.create': () => ({
      success: true,
      worktree: {
        worktree_id: String(payload.slug ?? 'wt-1'),
        path: `~/.nession/worktrees/${String(payload.location_id)}/${String(payload.slug ?? 'wt-1')}`,
        branch: String(payload.branch ?? 'main'),
        detached: false,
        bare: false,
        dirty: false,
        unpushed: false,
        ownership: 'nession_managed',
        bound_session_ids: [],
      },
    }),
    'server.project.location.worktree.remove': () => ({ success: true, status: 'removed' }),
  };
  const handler = handlers[type];
  if (handler) {
    return Promise.resolve(handler());
  }
  return Promise.reject(new Error(`fixture project surface does not answer ${type}`));
}

function fixtureProjectSurface(state: ProjectHarnessState): PluginSurface {
  const protocols = new ProtocolDirectory();
  protocols.publish(manifestsOf(FIXTURE_AGENTS));
  return {
    connectionState: 'connected',
    protocols,
    request<T>(type: string, payload: Record<string, unknown>): Promise<T> {
      if (type === 'server.project.list') {
        if (state.scenario === 'loading') {
          state.lists += 1;
          return new Promise<T>(() => {});
        }
        if (state.scenario === 'stale-list') {
          state.lists += 1;
          return new Promise<T>((resolve) => {
            state.heldLists.push({
              snapshot: state.projects,
              resolve: resolve as (payload: unknown) => void,
            });
          });
        }
        return Promise.resolve(answerList(state)) as Promise<T>;
      }
      return answerFixtureRequest(state, type, payload) as Promise<T>;
    },
    send(): void {},
    subscribe(): () => void {
      return () => {};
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

export interface FixtureProjectControls {
  projects: () => Project[];
  listRequests: () => number;
  createRequests: () => Record<string, unknown>[];
  updateRequests: () => Record<string, unknown>[];
  deleteRequests: () => Record<string, unknown>[];
  /** Start the same Project list refresh a caller/mutation would. */
  refresh: () => void;
  /** `stale-list`: reads still waiting for the test to settle them. */
  pendingLists: () => number;
  /** Resolve the newest held read with the answer it captured. */
  releaseLatestList: () => boolean;
  /** Resolve the oldest held read with the answer it captured. */
  releaseOldestList: () => boolean;
}

export function createFixtureProjectHarness(search: string): {
  surface: PluginSurface;
  controls: FixtureProjectControls;
} {
  const scenario = fixtureProjectsScenario(search);
  const state: ProjectHarnessState = {
    scenario,
    projects: scenario === 'empty' || scenario === 'error' || scenario === 'loading'
      ? []
      : scenario === 'offline'
        ? offlineProjects()
        : scenario === 'long'
          ? longLocationProjects()
          : scenario === 'missing-env'
            ? missingEnvProjects()
            : scenario === 'ordered-env'
              ? orderedEnvProjects()
              : seedProjects(),
    lists: 0,
    creates: [],
    updates: [],
    deletes: [],
    next: 0,
    heldLists: [],
  };
  return {
    surface: fixtureProjectSurface(state),
    controls: {
      projects: () => state.projects,
      listRequests: () => state.lists,
      createRequests: () => state.creates,
      updateRequests: () => state.updates,
      deleteRequests: () => state.deletes,
      refresh: () => {},
      pendingLists: () => state.heldLists.length,
      releaseLatestList: () => {
        const held = state.heldLists.pop();
        held?.resolve({ projects: held.snapshot });
        return Boolean(held);
      },
      releaseOldestList: () => {
        const held = state.heldLists.shift();
        held?.resolve({ projects: held.snapshot });
        return Boolean(held);
      },
    },
  };
}

type FixtureProjectsWindow = Window & {
  fixtureProjects?: FixtureProjectControls;
};

/** Bind the Project stub for a fixture route's lifetime. */
export function useFixtureProjects(search: string): ReturnType<typeof createFixtureProjectHarness> {
  const harness = useMemo(() => createFixtureProjectHarness(search), [search]);
  useEffect(() => {
    const release = projectsApi.install(harness.surface);
    (window as FixtureProjectsWindow).fixtureProjects = harness.controls;
    return () => {
      release();
      const windowWithControls = window as FixtureProjectsWindow;
      if (windowWithControls.fixtureProjects === harness.controls) {
        delete windowWithControls.fixtureProjects;
      }
    };
  }, [harness]);
  return harness;
}

/**
 * Project data, destination and dialogs for a fixture route.
 *
 * The fixture renders the real `Sidebar`/`AppSessionsSurface`/`ProjectDetail`
 * composition, so its Project actions must go through the same product hook and
 * dialogs as the shipped shell.
 */
export function useFixtureProjectShell(search: string) {
  const harness = useFixtureProjects(search);
  const projects = useProjects();
  const refreshProjects = projects.refresh;
  useEffect(() => {
    // The browser Case needs to start an older read before a mutation, then
    // settle the mutation's newer refresh first (#3387 SC-02).
    harness.controls.refresh = () => {
      void refreshProjects();
    };
    return () => {
      harness.controls.refresh = () => {};
    };
  }, [harness, refreshProjects]);
  const dialogs = useProjectDialogs();
  const [selectedProjectId, setSelectedProjectId] = useState<string | null>(null);

  useEffect(() => {
    if (
      projects.loaded &&
      selectedProjectId &&
      !projects.projects.some((project) => project.project_id === selectedProjectId)
    ) {
      setSelectedProjectId(null);
    }
  }, [projects.loaded, projects.projects, selectedProjectId]);

  const projectShell: ProjectShellProps = {
    projects: projects.projects,
    loading: projects.loading,
    error: projects.error,
    selectedProjectId,
    onCreate: dialogs.openCreate,
    onRetry: () => { void projects.refresh(); },
    onSelect: (project) => setSelectedProjectId(project.project_id),
    onClose: () => setSelectedProjectId(null),
    onRename: dialogs.openRename,
    onSettings: dialogs.openSettings,
    onDelete: dialogs.openDelete,
    onCreateSession: dialogs.openCreateSession,
  };

  return { projectShell, dialogs, projects };
}
