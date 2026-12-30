import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { ProjectDetailContent } from '@/product/project/components/ProjectDetail';
import type { Project } from '@/product/project/types';
import type { Agent } from '@/types';

function agent(overrides: Partial<Agent>): Agent {
  return {
    agent_id: 'macbook',
    hostname: 'macbook',
    ip_address: '10.0.0.1',
    port: 19090,
    status: 'online',
    session_count: 0,
    last_heartbeat: '2026-01-01T00:00:00Z',
    ...overrides,
  };
}

const PROJECT: Project = {
  project_id: 'project-123e4567-e89b-42d3-a456-426614174000',
  name: 'Nession',
  description: 'Workspace for Nession',
  source: { repository_url: 'https://github.com/BestNathan/nession.git', ref: 'main' },
  locations: [
    {
      location_id: 'loc-123e4567-e89b-42d3-a456-426614174001',
      project_id: 'project-123e4567-e89b-42d3-a456-426614174000',
      name: 'macbook-repo',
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
    {
      location_id: 'loc-123e4567-e89b-42d3-a456-426614174002',
      project_id: 'project-123e4567-e89b-42d3-a456-426614174000',
      name: 'sg-prod-repo',
      is_default: false,
      kind: {
        type: 'existing',
        agent_id: 'sg-prod',
        path: '/srv/nession',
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
  session_defaults: {
    shell: '/bin/zsh',
    env_profile_ids: ['dev', 'prod'],
    sandbox_policy_ref: 'sandbox/default',
  },
  image_digest: `sha256:${'a'.repeat(64)}`,
  created_at: 1,
  updated_at: 2,
};

const AGENTS = [agent({}), agent({ agent_id: 'sg-prod', hostname: 'sg-prod', status: 'offline' })];

describe('ProjectDetailContent', () => {
  it('shows the declaration: source, locations, defaults and image digest', () => {
    render(
      <ProjectDetailContent
        project={PROJECT}
        agents={AGENTS}
        onCreateSession={vi.fn()}
        onSettings={vi.fn()}
      />,
    );

    expect(screen.getByTestId('project-detail-title')).toHaveTextContent('Nession');
    // The resource detail surface owns the content hierarchy (#3137).
    expect(screen.getByTestId('project-detail')).toHaveAttribute(
      'data-recipe',
      'resource-detail',
    );
    expect(screen.getByTestId('project-detail-title')).toHaveAttribute(
      'data-recipe-part',
      'detail-title',
    );
    expect(screen.getByTestId('project-source-ref')).toHaveTextContent('main');
    expect(screen.getByText('https://github.com/BestNathan/nession.git')).toBeInTheDocument();
    expect(screen.getByText(/\/Users\/nathan\/code\/nession/)).toBeInTheDocument();
    expect(screen.getByText(/\/srv\/nession/)).toBeInTheDocument();
    expect(screen.getAllByTestId('project-location-status').map((node) => node.textContent))
      .toEqual(['Online', 'Offline']);
    expect(screen.getByText('/bin/zsh')).toBeInTheDocument();
    // #3649: the ordered declaration, not a re-sorted or de-duplicated set.
    expect(screen.getByTestId('project-env-defaults')).toHaveTextContent('dev, prod');
    expect(screen.getByText('sandbox/default')).toBeInTheDocument();
    expect(screen.getByTestId('project-image-digest')).toHaveTextContent('sha256:');
  });

  it('invokes the Project actions without requiring a Session', async () => {
    const user = userEvent.setup();
    const onCreateSession = vi.fn();
    const onSettings = vi.fn();
    render(
      <ProjectDetailContent
        project={PROJECT}
        agents={AGENTS}
        onCreateSession={onCreateSession}
        onSettings={onSettings}
      />,
    );

    await user.click(screen.getByTestId('project-detail-create-session'));
    expect(onCreateSession).toHaveBeenCalledWith(PROJECT);

    await user.click(screen.getByLabelText('Project settings'));
    expect(onSettings).toHaveBeenCalledWith(PROJECT);
  });

  it('offers one runtime-aware New Session entry instead of an unconditional Managed stub', async () => {
    const user = userEvent.setup();
    const onCreateSession = vi.fn();
    render(
      <ProjectDetailContent
        project={PROJECT}
        agents={AGENTS}
        onCreateSession={onCreateSession}
        onSettings={vi.fn()}
      />,
    );

    expect(screen.queryByTestId('project-detail-managed-session')).toBeNull();
    expect(screen.queryByTestId('project-managed-unavailable')).toBeNull();
    await user.click(screen.getByTestId('project-detail-create-session'));
    expect(onCreateSession).toHaveBeenCalledWith(PROJECT);
  });

  it('explains absent source, locations, defaults and image', () => {
    render(
      <ProjectDetailContent
        project={{
          project_id: PROJECT.project_id,
          name: 'Empty Project',
          locations: [],
          created_at: 1,
          updated_at: 2,
        }}
        agents={[]}
        onCreateSession={vi.fn()}
        onSettings={vi.fn()}
      />,
    );
    expect(screen.getByText('No Git source configured.')).toBeInTheDocument();
    expect(screen.getByText(/No Locations configured/)).toBeInTheDocument();
    expect(screen.getByText('No Session defaults.')).toBeInTheDocument();
    expect(screen.getByText(/No image digest/)).toBeInTheDocument();
  });
});
