import { describe, expect, it } from 'vitest';
import { resolveProjectLabel } from '../../projectLabel';

const PROJECTS = [
  { project_id: 'project-1', name: 'Nession' },
  { project_id: 'project-2', name: 'Ops notes' },
  { project_id: 'project-empty-name', name: '' },
];

describe('resolveProjectLabel', () => {
  it('resolves known project_id values to project names', () => {
    expect(resolveProjectLabel('project-1', PROJECTS)).toBe('Nession');
    expect(resolveProjectLabel('project-2', PROJECTS)).toBe('Ops notes');
  });

  it('falls back safely to the raw project_id when missing or unnamed', () => {
    expect(resolveProjectLabel('project-deleted', PROJECTS)).toBe('project-deleted');
    expect(resolveProjectLabel('project-1', [])).toBe('project-1');
    expect(resolveProjectLabel('project-1', undefined)).toBe('project-1');
    expect(resolveProjectLabel('project-empty-name', PROJECTS)).toBe('project-empty-name');
  });

  it('returns an empty string for nullish or empty ids', () => {
    expect(resolveProjectLabel(null, PROJECTS)).toBe('');
    expect(resolveProjectLabel(undefined, PROJECTS)).toBe('');
    expect(resolveProjectLabel('', PROJECTS)).toBe('');
  });
});
