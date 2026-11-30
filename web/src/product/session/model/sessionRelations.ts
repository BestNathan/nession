import type { Session } from '@/types';

/**
 * How a Session's declared parent resolves against the rows in this view
 * (#4729). The reference is an exact `(session_id, instance_id)` pair; a name
 * alone never attaches, and a same-name replacement is a different
 * incarnation.
 */
export type SessionParentState =
  | 'none'
  | 'linked'
  | 'missing'
  | 'replaced'
  | 'cycle';

export interface SessionRelation {
  session: Session;
  parentSession: Session | null;
  parentState: SessionParentState;
  depth: number;
  hasChildren: boolean;
  expanded: boolean;
}

export interface SessionRelationView {
  /** Visible rows in tree order; empty when the flat list should render. */
  rows: SessionRelation[];
  /** Per-Session relation, keyed by `session_id`, for row hints. */
  bySessionId: Map<string, SessionRelation>;
}

const MAX_DEPTH = 12;

/**
 * Resolve one parent reference against the visible rows.
 *
 * Only a visible row with the exact same address **and** instance attaches.
 * A visible row with the same address but another instance is a replacement
 * and stays unavailable; an absent row is unavailable too. Neither is ever
 * substituted by name.
 */
function resolveParent(
  session: Session,
  bySessionId: Map<string, Session>,
): SessionRelation['parentState'] {
  if (!session.parent) {
    return 'none';
  }
  const candidate = bySessionId.get(session.parent.session_id);
  if (!candidate) {
    return 'missing';
  }
  if (!candidate.instance_id || candidate.instance_id !== session.parent.instance_id) {
    return 'replaced';
  }
  return 'linked';
}

/**
 * Build the optional relationship view from the rows the list currently shows.
 *
 * - adjacency is local: no extra request, and only exact visible incarnations
 *   become edges;
 * - a cycle is broken by treating every member as a root, so rendering and
 *   keyboard traversal always terminate;
 * - `searching` means the caller is showing a filtered set, where matching
 *   descendants must not disappear behind a collapsed parent. Every branch is
 *   then rendered expanded.
 */
export function buildSessionRelations(
  sessions: Session[],
  expandedSessionIds: Iterable<string>,
  searching: boolean,
): SessionRelationView {
  const bySessionId = new Map(sessions.map((session) => [session.session_id, session]));
  const expanded = new Set(expandedSessionIds);
  const states = new Map<string, SessionParentState>();
  const parentOf = new Map<string, string>();

  for (const session of sessions) {
    const state = resolveParent(session, bySessionId);
    states.set(session.session_id, state);
    if (state === 'linked' && session.parent) {
      parentOf.set(session.session_id, session.parent.session_id);
    }
  }

  // Break every node that participates in a cycle. A walk records its path;
  // meeting a path node again marks every member of that loop, not only the
  // walk's start, so a two-node cycle cannot leave one half parented. The work
  // is O(n·depth) on a bounded visible list and needs no graph library.
  for (const session of sessions) {
    const path: string[] = [];
    const index = new Map<string, number>();
    let cursor: string | undefined = session.session_id;
    while (cursor !== undefined) {
      const previous = index.get(cursor);
      if (previous !== undefined) {
        for (const member of path.slice(previous)) {
          states.set(member, 'cycle');
          parentOf.delete(member);
        }
        break;
      }
      index.set(cursor, path.length);
      path.push(cursor);
      cursor = parentOf.get(cursor);
    }
  }

  const children = new Map<string, string[]>();
  for (const [child, parent] of parentOf) {
    const list = children.get(parent);
    if (list) {
      list.push(child);
    } else {
      children.set(parent, [child]);
    }
  }

  const order = new Map(sessions.map((session, index) => [session.session_id, index]));
  const roots = sessions
    .filter((session) => !parentOf.has(session.session_id))
    .sort((a, b) => (order.get(a.session_id) ?? 0) - (order.get(b.session_id) ?? 0));

  const rows: SessionRelation[] = [];
  const rendered = new Set<string>();
  const byKey = new Map<string, SessionRelation>();

  const walk = (session: Session, depth: number): void => {
    if (rendered.has(session.session_id)) {
      return;
    }
    rendered.add(session.session_id);
    const kids = (children.get(session.session_id) ?? [])
      .slice()
      .sort((a, b) => (order.get(a) ?? 0) - (order.get(b) ?? 0));
    const isExpanded = searching || expanded.has(session.session_id);
    const relation: SessionRelation = {
      session,
      parentSession:
        states.get(session.session_id) === 'linked' && session.parent
          ? bySessionId.get(session.parent.session_id) ?? null
          : null,
      parentState: states.get(session.session_id) ?? 'none',
      // Clamp the visual indent, never the row: a malformed deep chain must
      // still show every Session rather than dropping the tail at the cap.
      depth: Math.min(depth, MAX_DEPTH),
      hasChildren: kids.length > 0,
      expanded: isExpanded,
    };
    rows.push(relation);
    byKey.set(session.session_id, relation);
    if (isExpanded) {
      for (const child of kids) {
        const childSession = bySessionId.get(child);
        if (childSession) {
          walk(childSession, depth + 1);
        }
      }
    }
  };

  for (const root of roots) {
    walk(root, 0);
  }

  return { rows, bySessionId: byKey };
}
