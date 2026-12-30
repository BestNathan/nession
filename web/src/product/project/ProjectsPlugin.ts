import {
  WIRE as CREATE_WIRE,
  type ProjectCreatePayload,
  type ProjectCreateResponsePayload,
} from '@/generated/protocol/core/server-project-create/v1';
import {
  WIRE as DELETE_WIRE,
  type ProjectDeleteResponsePayload,
} from '@/generated/protocol/core/server-project-delete/v1';
import {
  WIRE as GET_WIRE,
  type ProjectGetResponsePayload,
} from '@/generated/protocol/core/server-project-get/v1';
import {
  WIRE as LIST_WIRE,
  type Project,
  type ProjectListResponsePayload,
} from '@/generated/protocol/core/server-project-list/v1';
import {
  WIRE as UPDATE_WIRE,
  type ProjectUpdatePayload,
  type ProjectUpdateResponsePayload,
} from '@/generated/protocol/core/server-project-update/v1';
import {
  WIRE as LOCATION_CREATE_WIRE,
  type ProjectLocationCreatePayload,
  type ProjectLocationCreateResponsePayload,
} from '@/generated/protocol/core/server-project-location-create/v1';
import {
  WIRE as LOCATION_DELETE_WIRE,
  type ProjectLocationDeletePayload,
  type ProjectLocationDeleteResponsePayload,
} from '@/generated/protocol/core/server-project-location-delete/v1';
import {
  WIRE as LOCATION_GET_WIRE,
  type ProjectLocationGetPayload,
  type ProjectLocationGetResponsePayload,
} from '@/generated/protocol/core/server-project-location-get/v1';
import {
  WIRE as LOCATION_LIST_WIRE,
  type ProjectLocation,
  type ProjectLocationListPayload,
  type ProjectLocationListResponsePayload,
} from '@/generated/protocol/core/server-project-location-list/v1';
import {
  WIRE as LOCATION_OBSERVE_WIRE,
  type ProjectLocationObservation,
  type ProjectLocationObservePayload,
  type ProjectLocationObserveResponsePayload,
} from '@/generated/protocol/core/server-project-location-observe/v1';
import {
  WIRE as LOCATION_UPDATE_WIRE,
  type ProjectLocationUpdatePayload,
  type ProjectLocationUpdateResponsePayload,
} from '@/generated/protocol/core/server-project-location-update/v1';
import {
  WIRE as WORKTREE_CREATE_WIRE,
  type ObservedWorktree,
  type ProjectLocationWorktreeCreatePayload,
  type ProjectLocationWorktreeCreateResponsePayload,
} from '@/generated/protocol/core/server-project-location-worktree-create/v1';
import {
  WIRE as WORKTREE_LIST_WIRE,
  type ProjectLocationWorktreeListPayload,
  type ProjectLocationWorktreeListResponsePayload,
} from '@/generated/protocol/core/server-project-location-worktree-list/v1';
import {
  WIRE as WORKTREE_REMOVE_WIRE,
  type ProjectLocationWorktreeRemovePayload,
  type ProjectLocationWorktreeRemoveResponsePayload,
} from '@/generated/protocol/core/server-project-location-worktree-remove/v1';
import type { PluginSurface, TransportPlugin } from '@/platform/socket/types';

/**
 * Project & unified Project Location capability (`server.project.*` #3021,
 * `server.project.location.*` #5787).
 *
 * The Server owns persistence; this plugin is the typed Web projection of the
 * generated bindings.
 */
export class ProjectsPlugin implements TransportPlugin {
  readonly name = 'projects';

  private connection: PluginSurface | null = null;
  private generation = 0;
  private connectionListeners = new Set<() => void>();

  install(connection: PluginSurface): () => void {
    const generation = ++this.generation;
    this.connection = connection;
    for (const listener of this.connectionListeners) {
      listener();
    }
    return () => {
      if (this.generation === generation && this.connection === connection) {
        this.connection = null;
        for (const listener of this.connectionListeners) {
          listener();
        }
      }
    };
  }

  /** Opaque identity of the installed transport, `0` when unbound. */
  connectionRevision(): number {
    return this.connection ? this.generation : 0;
  }

  onConnectionChange(listener: () => void): () => void {
    this.connectionListeners.add(listener);
    return () => {
      this.connectionListeners.delete(listener);
    };
  }

  async listProjects(): Promise<Project[]> {
    const response = await this.requireConnection().request<ProjectListResponsePayload>(
      LIST_WIRE,
      {},
    );
    if (response.error) {
      throw new Error(response.error);
    }
    return response.projects;
  }

  async getProject(projectId: string): Promise<Project | null> {
    const response = await this.requireConnection().request<ProjectGetResponsePayload>(
      GET_WIRE,
      { project_id: projectId },
    );
    if (!response.success) {
      if (response.error_kind === 'not_found') {
        return null;
      }
      throw new Error(response.error ?? 'Project could not be loaded');
    }
    return response.project ?? null;
  }

  async createProject(input: ProjectCreatePayload): Promise<Project> {
    const response = await this.requireConnection().request<ProjectCreateResponsePayload>(
      CREATE_WIRE,
      input,
    );
    if (!response.success || !response.project) {
      throw new Error(response.error ?? 'Project could not be saved');
    }
    return response.project;
  }

  async updateProject(input: ProjectUpdatePayload): Promise<Project> {
    const response = await this.requireConnection().request<ProjectUpdateResponsePayload>(
      UPDATE_WIRE,
      input,
    );
    if (!response.success || !response.project) {
      throw new Error(response.error ?? 'Project could not be saved');
    }
    return response.project;
  }

  async deleteProject(projectId: string): Promise<void> {
    const response = await this.requireConnection().request<ProjectDeleteResponsePayload>(
      DELETE_WIRE,
      { project_id: projectId },
    );
    if (!response.success) {
      throw new Error(response.error ?? 'Project could not be deleted');
    }
  }

  async listLocations(input: ProjectLocationListPayload): Promise<ProjectLocation[]> {
    const response = await this.requireConnection().request<ProjectLocationListResponsePayload>(
      LOCATION_LIST_WIRE,
      input,
    );
    if (!response.success) {
      throw new Error(response.error ?? 'Locations could not be loaded');
    }
    return response.locations;
  }

  async getLocation(input: ProjectLocationGetPayload): Promise<ProjectLocation | null> {
    const response = await this.requireConnection().request<ProjectLocationGetResponsePayload>(
      LOCATION_GET_WIRE,
      input,
    );
    if (!response.success) {
      if (response.error_kind === 'not_found') {
        return null;
      }
      throw new Error(response.error ?? 'Location could not be loaded');
    }
    return response.location ?? null;
  }

  async createLocation(input: ProjectLocationCreatePayload): Promise<ProjectLocation> {
    const response = await this.requireConnection().request<ProjectLocationCreateResponsePayload>(
      LOCATION_CREATE_WIRE,
      input,
    );
    if (!response.success || !response.location) {
      throw new Error(response.error ?? 'Location could not be created');
    }
    return response.location;
  }

  async updateLocation(input: ProjectLocationUpdatePayload): Promise<ProjectLocation> {
    const response = await this.requireConnection().request<ProjectLocationUpdateResponsePayload>(
      LOCATION_UPDATE_WIRE,
      input,
    );
    if (!response.success || !response.location) {
      throw new Error(response.error ?? 'Location could not be updated');
    }
    return response.location;
  }

  async deleteLocation(input: ProjectLocationDeletePayload): Promise<void> {
    const response = await this.requireConnection().request<ProjectLocationDeleteResponsePayload>(
      LOCATION_DELETE_WIRE,
      input,
    );
    if (!response.success) {
      throw new Error(response.error ?? 'Location could not be deleted');
    }
  }

  async observeLocation(
    input: ProjectLocationObservePayload,
  ): Promise<ProjectLocationObservation> {
    const response = await this.requireConnection().request<ProjectLocationObserveResponsePayload>(
      LOCATION_OBSERVE_WIRE,
      input,
    );
    if (!response.success || !response.observation) {
      throw new Error(response.error ?? 'Location could not be observed');
    }
    return response.observation;
  }

  async listWorktrees(
    input: ProjectLocationWorktreeListPayload,
  ): Promise<ObservedWorktree[]> {
    const response = await this.requireConnection().request<ProjectLocationWorktreeListResponsePayload>(
      WORKTREE_LIST_WIRE,
      input,
    );
    if (!response.success) {
      throw new Error(response.error ?? 'Worktrees could not be listed');
    }
    return response.worktrees;
  }

  async createWorktree(
    input: ProjectLocationWorktreeCreatePayload,
  ): Promise<ProjectLocationWorktreeCreateResponsePayload> {
    const response = await this.requireConnection().request<ProjectLocationWorktreeCreateResponsePayload>(
      WORKTREE_CREATE_WIRE,
      input,
    );
    if (!response.success) {
      throw new Error(response.error ?? 'Worktree could not be created');
    }
    return response;
  }

  async removeWorktree(
    input: ProjectLocationWorktreeRemovePayload,
  ): Promise<ProjectLocationWorktreeRemoveResponsePayload> {
    return this.requireConnection().request<ProjectLocationWorktreeRemoveResponsePayload>(
      WORKTREE_REMOVE_WIRE,
      input,
    );
  }

  private requireConnection(): PluginSurface {
    if (!this.connection) {
      throw new Error('Project transport is not connected');
    }
    return this.connection;
  }
}
