import { useState } from 'react';
import type { SessionListView } from '@/product/session/patterns/SessionListViewToggle';

/**
 * The optional flat/relationship view state of one Session list (#4729).
 *
 * It is presentation state only: no request, no persistence and no effect on
 * selection, search, filters or the active Session. Each experience owns one
 * instance so its own definition of "the existing list" keeps its lifetime.
 */
export function useSessionListViewState() {
  const [view, setView] = useState<SessionListView>('flat');
  const [expandedSessionIds, setExpandedSessionIds] = useState<Set<string>>(
    () => new Set(),
  );
  const toggleSessionExpanded = (sessionId: string) => {
    setExpandedSessionIds((current) => {
      const next = new Set(current);
      if (next.has(sessionId)) {
        next.delete(sessionId);
      } else {
        next.add(sessionId);
      }
      return next;
    });
  };
  const expandSessionIds = (sessionIds: Iterable<string>) => {
    setExpandedSessionIds((current) => {
      const next = new Set(current);
      for (const id of sessionIds) {
        next.add(id);
      }
      return next;
    });
  };
  return {
    view,
    setView,
    expandedSessionIds,
    toggleSessionExpanded,
    expandSessionIds,
    relationshipMode: view === 'relationship',
  };
}
