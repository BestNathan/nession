import type { Session, SortDirection, SortField } from '@/product/session/types';

export function sortSessions(sessions: Session[], field: SortField, direction: SortDirection): Session[] {
  return [...sessions].sort((a, b) => {
    const cmp = field === 'name'
      ? a.session_name.localeCompare(b.session_name)
      : a.last_activity.localeCompare(b.last_activity);
    return direction === 'asc' ? cmp : -cmp;
  });
}
