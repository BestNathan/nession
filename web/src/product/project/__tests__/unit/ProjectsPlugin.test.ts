import { beforeEach, describe, expect, it } from 'vitest';
import { ProjectsPlugin } from '@/product/project/ProjectsPlugin';
import { createMockPluginSurface, type MockPluginSurface } from '@/test/mockPluginSurface';
import type { Project } from '@/product/project/types';

const PROJECT: Project = {
  project_id: 'project-123e4567-e89b-42d3-a456-426614174000',
  name: 'Nession',
  locations: [
    {
      location_id: 'loc-123e4567-e89b-42d3-a456-426614174001',
      project_id: 'project-123e4567-e89b-42d3-a456-426614174000',
      name: 'nession',
      is_default: true,
      kind: {
        type: 'existing',
        agent_id: 'macbook',
        path: '/Users/nathan/code/nession',
      },
      checkout_policy: {
        default_mode: 'direct',
        root_protection: 'none',
        fetch_before_worktree: false,
      },
      created_at: 1,
      updated_at: 2,
    },
  ],
  created_at: 1,
  updated_at: 2,
};

describe('ProjectsPlugin', () => {
  let plugin: ProjectsPlugin;
  let surface: MockPluginSurface;

  beforeEach(() => {
    plugin = new ProjectsPlugin();
    surface = createMockPluginSurface();
  });

  it('names its transport "projects"', () => {
    expect(plugin.name).toBe('projects');
  });

  it('refuses to request before a transport is installed', async () => {
    await expect(plugin.listProjects()).rejects.toThrow('not connected');
  });

  it('lists Projects through server.project.list', async () => {
    plugin.install(surface);
    const pending = plugin.listProjects();
    expect(surface.requests[0].type).toBe('server.project.list');
    surface.resolveNext('server.project.list', { projects: [PROJECT] });
    await expect(pending).resolves.toEqual([PROJECT]);
  });

  it('reports a failed list as an error, not as an empty collection', async () => {
    plugin.install(surface);
    const pending = plugin.listProjects();
    surface.resolveNext('server.project.list', {
      projects: [],
      error: 'Projects could not be loaded',
    });
    await expect(pending).rejects.toThrow('Projects could not be loaded');
  });

  it('creates with the typed payload and returns the stored Project', async () => {
    plugin.install(surface);
    const pending = plugin.createProject({ name: 'Nession', locations: [] });
    expect(surface.requests[0].type).toBe('server.project.create');
    expect(surface.requests[0].payload).toEqual({ name: 'Nession', locations: [] });
    surface.resolveNext('server.project.create', { success: true, project: PROJECT });
    await expect(pending).resolves.toEqual(PROJECT);
  });

  it('surfaces an update refusal', async () => {
    plugin.install(surface);
    const pending = plugin.updateProject({
      project_id: PROJECT.project_id,
      name: 'Renamed',
      locations: [],
    });
    surface.resolveNext('server.project.update', {
      success: false,
      error: 'Project not found',
      error_kind: 'not_found',
    });
    await expect(pending).rejects.toThrow('Project not found');
  });

  it('returns null for a missing Project and throws for a failed read', async () => {
    plugin.install(surface);
    const missing = plugin.getProject(PROJECT.project_id);
    surface.resolveNext('server.project.get', {
      success: false,
      error: 'Project not found',
      error_kind: 'not_found',
    });
    await expect(missing).resolves.toBeNull();

    const failed = plugin.getProject(PROJECT.project_id);
    surface.resolveNext('server.project.get', {
      success: false,
      error: 'Project could not be loaded',
      error_kind: 'unavailable',
    });
    await expect(failed).rejects.toThrow('Project could not be loaded');
  });

  it('deletes and surfaces a refusal', async () => {
    plugin.install(surface);
    const pending = plugin.deleteProject(PROJECT.project_id);
    expect(surface.requests[0].type).toBe('server.project.delete');
    surface.resolveNext('server.project.delete', { success: true });
    await expect(pending).resolves.toBeUndefined();

    const refused = plugin.deleteProject(PROJECT.project_id);
    surface.resolveNext('server.project.delete', {
      success: false,
      error: 'Project not found',
      error_kind: 'not_found',
    });
    await expect(refused).rejects.toThrow('Project not found');
  });

  it('tracks connection revision and notifies connection listeners', () => {
    const calls: number[] = [];
    const unsubscribe = plugin.onConnectionChange(() => {
      calls.push(plugin.connectionRevision());
    });
    expect(plugin.connectionRevision()).toBe(0);
    const uninstall = plugin.install(surface);
    expect(plugin.connectionRevision()).toBe(1);
    uninstall();
    expect(plugin.connectionRevision()).toBe(0);
    unsubscribe();
    expect(calls).toEqual([1, 0]);
  });

  it('supports location list, get, create, update, delete, and observe RPCs', async () => {
    const loc = PROJECT.locations[0];
    plugin.install(surface);

    const listPending = plugin.listLocations({ project_id: PROJECT.project_id });
    surface.resolveNext('server.project.location.list', { success: true, locations: [loc] });
    await expect(listPending).resolves.toEqual([loc]);

    const listFail = plugin.listLocations({ project_id: PROJECT.project_id });
    surface.resolveNext('server.project.location.list', { success: false, locations: [] });
    await expect(listFail).rejects.toThrow('Locations could not be loaded');

    const getMissing = plugin.getLocation({
      project_id: PROJECT.project_id,
      location_id: loc.location_id,
    });
    surface.resolveNext('server.project.location.get', {
      success: false,
      error: 'Location missing',
      error_kind: 'not_found',
    });
    await expect(getMissing).resolves.toBeNull();

    const getFail = plugin.getLocation({
      project_id: PROJECT.project_id,
      location_id: loc.location_id,
    });
    surface.resolveNext('server.project.location.get', {
      success: false,
      error: 'Unavailable',
      error_kind: 'unavailable',
    });
    await expect(getFail).rejects.toThrow('Unavailable');

    const getOk = plugin.getLocation({
      project_id: PROJECT.project_id,
      location_id: loc.location_id,
    });
    surface.resolveNext('server.project.location.get', { success: true, location: loc });
    await expect(getOk).resolves.toEqual(loc);

    const createOk = plugin.createLocation({
      project_id: PROJECT.project_id,
      name: loc.name,
      is_default: true,
      kind: loc.kind,
      checkout_policy: loc.checkout_policy,
    });
    surface.resolveNext('server.project.location.create', { success: true, location: loc });
    await expect(createOk).resolves.toEqual(loc);

    const createFail = plugin.createLocation({
      project_id: PROJECT.project_id,
      name: loc.name,
      is_default: false,
      kind: loc.kind,
      checkout_policy: loc.checkout_policy,
    });
    surface.resolveNext('server.project.location.create', { success: false, error: 'Conflict' });
    await expect(createFail).rejects.toThrow('Conflict');

    const updateOk = plugin.updateLocation({
      project_id: PROJECT.project_id,
      location_id: loc.location_id,
      name: 'Renamed',
      is_default: false,
      kind: loc.kind,
      checkout_policy: loc.checkout_policy,
    });
    surface.resolveNext('server.project.location.update', { success: true, location: loc });
    await expect(updateOk).resolves.toEqual(loc);

    const updateFail = plugin.updateLocation({
      project_id: PROJECT.project_id,
      location_id: loc.location_id,
      name: 'Renamed',
      is_default: false,
      kind: loc.kind,
      checkout_policy: loc.checkout_policy,
    });
    surface.resolveNext('server.project.location.update', { success: false });
    await expect(updateFail).rejects.toThrow('Location could not be updated');

    const deleteOk = plugin.deleteLocation({
      project_id: PROJECT.project_id,
      location_id: loc.location_id,
    });
    surface.resolveNext('server.project.location.delete', { success: true });
    await expect(deleteOk).resolves.toBeUndefined();

    const deleteFail = plugin.deleteLocation({
      project_id: PROJECT.project_id,
      location_id: loc.location_id,
    });
    surface.resolveNext('server.project.location.delete', { success: false, error: 'In use' });
    await expect(deleteFail).rejects.toThrow('In use');

    const observation = {
      location_id: loc.location_id,
      availability: 'verified' as const,
      observed_at: 100,
    };
    const obsOk = plugin.observeLocation({
      project_id: PROJECT.project_id,
      location_id: loc.location_id,
    });
    surface.resolveNext('server.project.location.observe', { success: true, observation });
    await expect(obsOk).resolves.toEqual(observation);

    const obsFail = plugin.observeLocation({
      project_id: PROJECT.project_id,
      location_id: loc.location_id,
    });
    surface.resolveNext('server.project.location.observe', { success: false });
    await expect(obsFail).rejects.toThrow('Location could not be observed');
  });

  it('supports worktree list, create, and remove RPCs', async () => {
    const loc = PROJECT.locations[0];
    plugin.install(surface);
    const worktree = {
      worktree_id: 'wt-1',
      path: '/tmp/wt/feat',
      branch: 'feat/demo',
      detached: false,
      bare: false,
      dirty: false,
      unpushed: false,
      ownership: 'nession_managed' as const,
      bound_session_ids: [],
    };

    const listOk = plugin.listWorktrees({
      project_id: PROJECT.project_id,
      location_id: loc.location_id,
    });
    surface.resolveNext('server.project.location.worktree.list', {
      success: true,
      worktrees: [worktree],
    });
    await expect(listOk).resolves.toEqual([worktree]);

    const listFail = plugin.listWorktrees({
      project_id: PROJECT.project_id,
      location_id: loc.location_id,
    });
    surface.resolveNext('server.project.location.worktree.list', {
      success: false,
      worktrees: [],
    });
    await expect(listFail).rejects.toThrow('Worktrees could not be listed');

    const createOk = plugin.createWorktree({
      project_id: PROJECT.project_id,
      location_id: loc.location_id,
      branch: 'feat/demo',
    });
    surface.resolveNext('server.project.location.worktree.create', {
      success: true,
      worktree,
    });
    await expect(createOk).resolves.toEqual({ success: true, worktree });

    const createFail = plugin.createWorktree({
      project_id: PROJECT.project_id,
      location_id: loc.location_id,
      branch: 'feat/demo',
    });
    surface.resolveNext('server.project.location.worktree.create', {
      success: false,
      error: 'Fetch failed',
    });
    await expect(createFail).rejects.toThrow('Fetch failed');

    const removeReply = {
      success: false,
      status: 'retained_dirty' as const,
      reason: 'dirty tree',
    };
    const removeRes = plugin.removeWorktree({
      project_id: PROJECT.project_id,
      location_id: loc.location_id,
      worktree_path: worktree.path,
    });
    surface.resolveNext('server.project.location.worktree.remove', removeReply);
    await expect(removeRes).resolves.toEqual(removeReply);
  });
});
