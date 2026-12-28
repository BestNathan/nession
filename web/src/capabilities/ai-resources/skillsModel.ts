import type { SkillAdapterId, SkillGroup, SkillShareMode } from './SkillsPlugin';
import type { SkillSourceFilter } from './state/aiResourcesAtom';

export const SKILL_ADAPTER_IDS: readonly SkillAdapterId[] = ['global', 'claude', 'codex', 'agy'];

export function skillAdapterLabel(id: SkillAdapterId): string {
  switch (id) {
    case 'global':
      return 'Global';
    case 'claude':
      return 'Claude';
    case 'codex':
      return 'Codex';
    case 'agy':
      return 'AGY';
  }
}

export function skillShareModeLabel(mode: SkillShareMode): string {
  switch (mode) {
    case 'original':
      return 'Original';
    case 'native':
      return 'Native';
    case 'symlink':
      return 'Symlink';
    case 'copy':
      return 'Copy';
  }
}

export function filterSkillGroups(
  groups: readonly SkillGroup[],
  sourceFilter: SkillSourceFilter,
  query: string,
): SkillGroup[] {
  const needle = query.trim().toLowerCase();
  return groups.filter((group) => {
    const matchesSource =
      sourceFilter === 'all' || group.instances.some((inst) => inst.adapter === sourceFilter);
    if (!matchesSource) {
      return false;
    }
    if (!needle) {
      return true;
    }
    return (
      group.name.toLowerCase().includes(needle) ||
      group.description.toLowerCase().includes(needle) ||
      group.instances.some(
        (inst) =>
          skillAdapterLabel(inst.adapter).toLowerCase().includes(needle) ||
          inst.directory_path.toLowerCase().includes(needle),
      )
    );
  });
}
