import { useState } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { Project } from '@/product/project/types';
import { ProjectSelect } from '@/product/project/components/ProjectSelect';

const PROJECT_ONE: Project = {
  project_id: 'project-00000000-0000-4000-8000-000000000001',
  name: 'Nession',
  locations: [],
  created_at: 1,
  updated_at: 1,
};

const PROJECT_TWO: Project = {
  project_id: 'project-00000000-0000-4000-8000-000000000002',
  name: 'Ops notes',
  locations: [],
  created_at: 2,
  updated_at: 2,
};

const PROJECTS: readonly Project[] = [PROJECT_ONE, PROJECT_TWO];

function ControlledSelect(props: {
  initial?: string;
  projects?: readonly Project[];
  loading?: boolean;
  allowNone?: boolean;
  onChangeSpy?: (next: string) => void;
}) {
  const [value, setValue] = useState(props.initial ?? '');
  return (
    <ProjectSelect
      testId="project-select-trigger"
      valueTestId="project-select-value"
      value={value}
      onChange={(next) => {
        setValue(next);
        props.onChangeSpy?.(next);
      }}
      projects={props.projects}
      loading={props.loading}
      allowNone={props.allowNone}
    />
  );
}

describe('ProjectSelect', () => {
  it('displays project names and emits canonical project_id in required mode', async () => {
    const user = userEvent.setup();
    const onChangeSpy = vi.fn();
    render(<ControlledSelect projects={PROJECTS} onChangeSpy={onChangeSpy} />);

    expect(screen.getByTestId('project-select-value')).toHaveTextContent('Select a Project…');

    await user.click(screen.getByTestId('project-select-trigger'));
    await user.click(await screen.findByRole('option', { name: 'Ops notes' }));

    expect(onChangeSpy).toHaveBeenCalledWith(PROJECT_TWO.project_id);
    expect(screen.getByTestId('project-select-value')).toHaveTextContent('Ops notes');
  });

  it('supports optional selection and clearing via No Project', async () => {
    const user = userEvent.setup();
    const onChangeSpy = vi.fn();
    render(<ControlledSelect projects={PROJECTS} allowNone onChangeSpy={onChangeSpy} />);

    expect(screen.getByTestId('project-select-value')).toHaveTextContent('No Project');

    await user.click(screen.getByTestId('project-select-trigger'));
    await user.click(await screen.findByRole('option', { name: 'Nession' }));
    expect(onChangeSpy).toHaveBeenLastCalledWith(PROJECT_ONE.project_id);
    expect(screen.getByTestId('project-select-value')).toHaveTextContent('Nession');

    await user.click(screen.getByTestId('project-select-trigger'));
    await user.click(await screen.findByRole('option', { name: 'No Project' }));
    expect(onChangeSpy).toHaveBeenLastCalledWith('');
    expect(screen.getByTestId('project-select-value')).toHaveTextContent('No Project');
  });

  it('renders deterministic loading and empty states', async () => {
    const user = userEvent.setup();
    const { rerender } = render(
      <ProjectSelect
        testId="project-select-trigger"
        valueTestId="project-select-value"
        value=""
        onChange={() => {}}
        projects={[]}
        loading
      />,
    );

    expect(screen.getByTestId('project-select-value')).toHaveTextContent('Loading projects…');

    rerender(
      <ProjectSelect
        testId="project-select-trigger"
        valueTestId="project-select-value"
        value=""
        onChange={() => {}}
        projects={[]}
        loading={false}
      />,
    );

    expect(screen.getByTestId('project-select-value')).toHaveTextContent('No projects available');
    await user.click(screen.getByTestId('project-select-trigger'));
    expect(await screen.findByRole('option', { name: 'No projects available' })).toHaveAttribute(
      'aria-disabled',
      'true',
    );
  });

  it('preserves orphan project_id on edit without silently clearing it', async () => {
    const user = userEvent.setup();
    const onChangeSpy = vi.fn();
    render(
      <ControlledSelect
        initial="project-legacy-deleted"
        projects={PROJECTS}
        onChangeSpy={onChangeSpy}
      />,
    );

    expect(screen.getByTestId('project-select-value')).toHaveTextContent(
      'project-legacy-deleted (unavailable)',
    );
    expect(onChangeSpy).not.toHaveBeenCalled();

    await user.click(screen.getByTestId('project-select-trigger'));
    expect(
      await screen.findByRole('option', { name: 'project-legacy-deleted (unavailable)' }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole('option', { name: 'Nession' }));
    expect(onChangeSpy).toHaveBeenCalledWith(PROJECT_ONE.project_id);
  });
});
