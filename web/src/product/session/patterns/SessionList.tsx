import { Fragment, useMemo, type ReactNode } from 'react';
import { SearchX } from 'lucide-react';
import { ScrollArea } from '@/components/ui/scroll-area';
import { Skeleton } from '@/components/ui/skeleton';
import { agentDisplayName } from '@/shared/lib/format';
import { cn } from '@/shared/lib/utils';
import { mapDomainState } from '@/product/session/model/domainState';
import { SessionItem, type SessionItemProps } from '@/product/session/patterns/SessionItem';
import {
  buildSessionRelations,
  type SessionParentState,
  type SessionRelation,
  type SessionRelationView,
} from '@/product/session/model/sessionRelations';
import { useSessionMetadata } from '@/product/session/hooks/useSessionMetadata';
import { useSessionAttention } from '@/product/session/hooks/sessionAttentionState';
import { metadataDisplayTitle } from '@/product/session/model/sessionMetadata';
import type { Agent, Session } from '@/types';
import { chromeSansRole } from '@/shared/typography/chromeRoles';

/**
 * A named stretch of rows, with the caller's own label above them.
 *
 * `header` is a node rather than a string on purpose. The label's element, its
 * role and its type class are the caller's decisions — the App's history labels
 * use the App type scale, and `--typography-metadata-size` resolves to *Web's*
 * value at `:root`, so a class literal in this shared file would be a latent
 * Web-density bug rather than a visible one.
 */
export interface SessionGroup {
  key: string;
  header: ReactNode;
  sessions: Session[];
}

function parentAssociation(
  relation: SessionRelation,
  relationshipMode: boolean,
  parentTitle: string | null,
): SessionItemProps['association'] {
  if (relation.parentState === 'none') {
    return null;
  }
  const unavailable: Partial<Record<SessionParentState, string>> = {
    missing: 'Parent unavailable',
    replaced: 'Parent instance replaced',
    cycle: 'Parent reference cycle',
  };
  const reason = unavailable[relation.parentState];
  if (reason) {
    return { label: reason, unavailable: true };
  }
  // Relationship mode already states the link through indentation; the
  // ordinary flat view is where the one quiet secondary line earns its place.
  if (relationshipMode) {
    return null;
  }
  return {
    label: `Started from ${parentTitle ?? relation.session.parent?.session_id ?? 'parent'}`,
    unavailable: false,
  };
}

/**
 * One row, with its display identity resolved from the Session metadata cache
 * (#2789). Kept as a tiny component so the shared row pattern stays pure and
 * each row subscribes only to its own entry.
 */
function hasMatchingOpenAttention(
  requests: readonly { status: string; instance_id: string }[] | undefined,
  instanceId: string | null | undefined,
): boolean {
  if (!requests || requests.length === 0) {
    return false;
  }
  return requests.some(
    (req) =>
      (req.status === 'pending' || req.status === 'acknowledged') &&
      (!instanceId || req.instance_id === instanceId),
  );
}

function SessionListRow({
  relation,
  relationshipMode,
  onToggleExpanded,
  ...props
}: Omit<SessionItemProps, 'displayTitle' | 'association' | 'tree' | 'executionProjection' | 'hasOpenAttention'> & {
  relation: SessionRelation;
  relationshipMode: boolean;
  onToggleExpanded?: (sessionId: string) => void;
}) {
  const entry = useSessionMetadata(props.session.session_id);
  const parentEntry = useSessionMetadata(relation.parentSession?.session_id ?? null);
  const attention = useSessionAttention();
  const executionProjection = attention.executionBySession.get(props.session.session_id);
  const hasOpenAttention = hasMatchingOpenAttention(
    attention.openAttentionBySession.get(props.session.session_id),
    props.session.instance_id,
  );
  const parentTitle = relation.parentSession
    ? metadataDisplayTitle(parentEntry.metadata, relation.parentSession.session_name)
    : null;
  return (
    <SessionItem
      {...props}
      executionProjection={executionProjection}
      hasOpenAttention={hasOpenAttention}
      displayTitle={metadataDisplayTitle(entry.metadata, props.session.session_name)}
      association={parentAssociation(relation, relationshipMode, parentTitle)}
      tree={
        relationshipMode
          ? {
              depth: relation.depth,
              hasChildren: relation.hasChildren,
              expanded: relation.expanded,
              onToggle: () => onToggleExpanded?.(props.session.session_id),
            }
          : null
      }
    />
  );
}

export interface SessionListProps {
  sessions: Session[];
  agents: Agent[];
  staleAgentIds: Iterable<string>;
  selectedId: string | null;
  clientSessionId: string;
  attachInFlightId?: string | null;
  attachFailedId?: string | null;
  loading?: boolean;
  isSearchActive?: boolean;
  /** Whether the Server connection is live (forwarded to `SessionItem`). */
  serverConnected?: boolean;
  onSelect: (session: Session) => void;
  onConfigure?: (session: Session) => void;
  onKill?: (session: Session) => void;
  onViewDetails?: (session: Session) => void;
  onEditDetails?: (session: Session) => void;
  onAssociateProject?: (session: Session) => void;
  /**
   * Rows split into labelled stretches. Absent renders `sessions` as one flat
   * list — today's behaviour, and Web's.
   *
   * `sessions` stays the source of truth for the empty case: a caller passes
   * either groups or a session array, and `groups` is read only once there are
   * rows to group.
   */
  groups?: SessionGroup[];
  compactRows?: boolean;
  /** Forwarded to every row. See `SessionItemProps['showRecency']`. */
  showRowRecency?: boolean;
  /**
   * Optional relationship mode (#4729). Off is today's flat/history list
   * exactly: no extra row geometry, no extra elements.
   */
  relationshipMode?: boolean;
  /** Session ids whose children are expanded, in relationship mode. */
  expandedSessionIds?: Iterable<string>;
  onToggleSessionExpanded?: (sessionId: string) => void;
  /**
   * Replaces the "No sessions yet" block. Defaults to it.
   *
   * The caller supplies the whole block, not copy: the App's empty state offers
   * the creation action, and threading `onCreate`/`createDisabled` down here
   * would make this shared pattern know about creation — which is the App's
   * question, and one Web answers differently.
   */
  emptyState?: ReactNode;
  /** Replaces the "No sessions match your search" block. Defaults to it. */
  searchMissState?: ReactNode;
  /**
   * Rendered after the last row, inside the scroll area.
   *
   * For a secondary navigation entry that belongs *below* history rather than
   * in the chrome: inside the scroll area it is "below" literally, it costs the
   * rows nothing, and anything it expands into is the container's problem
   * rather than a second flex region competing with the list's floor (#1057).
   */
  footer?: ReactNode;
}

type SessionListRowsProps = SessionListProps & {
  relationHints: Map<string, SessionRelation>;
  relationship: SessionRelationView | null;
};

function SessionListLoading() {
  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-2)] p-[var(--nession-shell-space-2)]">
      <Skeleton className="h-[calc(var(--nession-shell-space-5)*2)] w-full rounded-[var(--nession-radius-surface)]" />
      <Skeleton className="h-[calc(var(--nession-shell-space-5)*2)] w-full rounded-[var(--nession-radius-surface)]" />
      <Skeleton className="h-[calc(var(--nession-shell-space-5)*2)] w-full rounded-[var(--nession-radius-surface)]" />
    </div>
  );
}

function SessionListEmpty({
  isSearchActive,
  emptyState,
  searchMissState,
}: {
  isSearchActive: boolean;
  emptyState?: ReactNode;
  searchMissState?: ReactNode;
}) {
  if (isSearchActive) {
    return (
      <>
        {searchMissState ?? (
          <div className="flex flex-col items-center px-[var(--nession-shell-space-4)] py-[calc(var(--nession-shell-space-4)*2)] text-muted-foreground">
            <SearchX className="mb-[var(--nession-shell-space-2)] size-[length:var(--nession-control-md)]" />
            <p className={chromeSansRole('secondary')}>No sessions match your search</p>
          </div>
        )}
      </>
    );
  }
  return (
    <>
      {emptyState ?? (
        <div
          className={cn(
            'flex h-full items-center justify-center p-[var(--nession-shell-space-4)] text-muted-foreground',
            chromeSansRole('secondary'),
          )}
        >
          No sessions yet. Select New Session to get started.
        </div>
      )}
    </>
  );
}

function SessionListRows({
  sessions,
  agents,
  staleAgentIds,
  selectedId,
  clientSessionId,
  attachInFlightId = null,
  attachFailedId = null,
  loading = false,
  isSearchActive = false,
  serverConnected = true,
  onSelect,
  onConfigure,
  onKill,
  onViewDetails,
  onEditDetails,
  onAssociateProject,
  groups,
  showRowRecency = true,
  compactRows = false,
  relationshipMode = false,
  onToggleSessionExpanded,
  relationHints,
  relationship,
  footer,
  emptyState,
  searchMissState,
}: SessionListRowsProps) {
  if (loading || sessions.length === 0) {
    const content = loading ? <SessionListLoading /> : (
      <SessionListEmpty
        isSearchActive={isSearchActive}
        emptyState={emptyState}
        searchMissState={searchMissState}
      />
    );
    // A caller-provided independent navigation footer must remain reachable
    // even when history is empty or loading. Other callers keep their
    // existing empty/loading composition.
    return footer === null || footer === undefined ? content : (
      <ScrollArea className="min-h-0 flex-1">
        <div className="flex min-h-full flex-col">
          <div className="flex flex-1 flex-col">{content}</div>
          {footer}
        </div>
      </ScrollArea>
    );
  }
  const agentById = new Map(agents.map((agent) => [agent.agent_id, agent]));
  const staleSet = new Set(staleAgentIds);
  const row = (
    session: Session,
    relation: SessionRelation,
    relationship: boolean,
    recency: boolean,
  ) => {
    const agent = agentById.get(session.agent_id);
    const domain = mapDomainState({
      session,
      agent,
      staleAgentIds: staleSet,
      clientSessionId,
      attachInFlightId,
      attachFailedId,
    });
    return (
      <SessionListRow
        key={session.session_id}
        relation={relation}
        relationshipMode={relationship}
        onToggleExpanded={onToggleSessionExpanded}
        session={session}
        domain={domain}
        agentLabel={agent ? agentDisplayName(agent) : session.agent_id}
        selected={selectedId === session.session_id}
        compact={compactRows}
        serverConnected={serverConnected}
        onSelect={onSelect}
        onConfigure={onConfigure}
        onKill={onKill}
        onViewDetails={onViewDetails}
        onEditDetails={onEditDetails}
        onAssociateProject={onAssociateProject}
        showRecency={recency}
      />
    );
  };

  return (
    <ScrollArea className="min-h-0 flex-1">
      {/* Rows separate by whitespace, then by the selected fill — no rules.
          visual-language.md P7 is the rule this follows ("use the weakest
          separation cue that works: whitespace -> background shift -> border ->
          radius -> elevation") and session-list.md §Surface treatment states it
          for this pattern ("flat navigation surface; whitespace/background
          shift before borders/elevation"). Headers and rows share one scroll
          container, so a group label scrolls with the rows it names. */}
      <div className="flex flex-col p-[var(--nession-shell-space-2)]">
        {relationshipMode
          ? relationship?.rows.map((relation) =>
              row(relation.session, relation, true, false),
            )
          : (groups ?? [{ key: '', header: null, sessions }]).map((group) => (
              <Fragment key={group.key}>
                {group.header}
                {group.sessions.map((session) =>
                  row(
                    session,
                    relationHints.get(session.session_id) ?? {
                      session,
                      parentSession: null,
                      parentState: 'none',
                      depth: 0,
                      hasChildren: false,
                      expanded: false,
                    },
                    false,
                    showRowRecency,
                  ),
                )}
              </Fragment>
            ))}
      </div>
      {footer}
    </ScrollArea>
  );
}

export function SessionList(props: SessionListProps) {
  // Flat rows still resolve their declared parent for the one hint line. The
  // model is local and exact; a filtered-out parent is unavailable rather than
  // re-parented, and a same-name replacement never becomes a link (#4729).
  const relationHints = useMemo(
    () => buildSessionRelations(props.sessions, [], true).bySessionId,
    [props.sessions],
  );
  const relationship = useMemo(
    () =>
      props.relationshipMode
        ? buildSessionRelations(
            props.sessions,
            props.expandedSessionIds ?? [],
            props.isSearchActive ?? false,
          )
        : null,
    [
      props.relationshipMode,
      props.sessions,
      props.expandedSessionIds,
      props.isSearchActive,
    ],
  );
  return (
    <SessionListRows
      {...props}
      relationHints={relationHints}
      relationship={relationship}
    />
  );
}
