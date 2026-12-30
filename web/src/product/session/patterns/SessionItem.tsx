import { useEffect, useState } from 'react';
import {
  ChevronRight,
  Circle,
  CircleAlert,
  CircleHelp,
  CornerDownRight,
  FolderKanban,
  Info,
  LoaderCircle,
  MoreHorizontal,
  Pencil,
  Settings,
  Trash2,
  TriangleAlert,
} from 'lucide-react';
import { formatRelativeTime } from '@/shared/lib/format';
import { cn } from '@/shared/lib/utils';
import { Button } from '@/components/ui/button';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import type { AgentChannel, DomainState } from '@/product/session/model/domainState';
import {
  resolveSessionRowActivity,
  type SessionRowActivity,
} from '@/product/session/model/sessionAttention';
import type { SessionExecutionProjection } from '@/generated/protocol/core/server-session-event-list/v1';
import type { Session } from '@/types';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';

function agentCopyClass(channel: AgentChannel): string {
  switch (channel) {
    case 'offline':
      return 'text-agent-offline';
    case 'error':
      return 'text-agent-error';
    case 'online':
      return '';
  }
}

// Web reveals the one row action on hover/focus/selection; the App has no
// hover band, so the same control is permanently visible there. Choosing that
// with a breakpoint keeps one control in the DOM instead of an inline pair plus
// an overflow menu, and `session-item.md` accepts overflow as the Web and App
// disclosure for secondary actions.
const menuReveal = cn(
  'text-muted-foreground hover:text-foreground',
  'lg:opacity-0 lg:pointer-events-none',
  'lg:group-hover:opacity-100 lg:group-hover:pointer-events-auto',
  'lg:group-focus-within:opacity-100 lg:group-focus-within:pointer-events-auto',
);

/**
 * The row's secondary actions as one anchored `…` menu.
 *
 * Web and App receive the same primitive and the same four actions: details,
 * edit, attach settings and kill. Wide Web reveals the trigger on
 * hover/focus/selection, while narrow Web and App keep a 44px touch target
 * visible. The menu is a floating overlay; it never selects the row or
 * replaces the list. Base UI owns click-outside, Escape and focus movement; an
 * explicit scroll listener dismisses it when the list that anchors it moves.
 *
 * The owning scroll viewport is resolved from the **row itself** (#2875): the
 * Web sidebar and the App Sessions layer scroll different containers, and the
 * previous global `[data-testid="sidebar"]` query left an App menu anchored to
 * a list that had already scrolled away.
 */
function SessionRowActionsMenu({
  session,
  selected,
  compact,
  onViewDetails,
  onEditDetails,
  onConfigure,
  onKill,
  onAssociateProject,
}: {
  session: Session;
  selected: boolean;
  compact: boolean;
  onViewDetails?: (session: Session) => void;
  onEditDetails?: (session: Session) => void;
  /** Explicit Session→Project membership action (#3082). */
  onAssociateProject?: (session: Session) => void;
  onConfigure?: (session: Session) => void;
  onKill?: (session: Session) => void;
}) {
  const [open, setOpen] = useState(false);

  useEffect(() => {
    if (!open) {
      return;
    }
    const row = Array.from(
      document.querySelectorAll<HTMLElement>('[data-session-row]'),
    ).find((element) => element.dataset.sessionRow === session.session_id);
    const viewport = row?.closest('[data-slot="scroll-area-viewport"]');
    if (!viewport) {
      return;
    }
    const close = () => setOpen(false);
    viewport.addEventListener('scroll', close, { passive: true });
    return () => viewport.removeEventListener('scroll', close);
  }, [open, session.session_id]);

  return (
    <DropdownMenu open={open} onOpenChange={setOpen}>
      <DropdownMenuTrigger
        render={
          <Button
            type="button"
            size="icon"
            variant="ghost"
            data-testid={`session-actions-${session.session_id}`}
            aria-label={`Session actions for ${session.session_name}`}
            className={cn(
              'shrink-0 max-lg:size-[length:var(--nession-projects-actions-touch-size)]',
              compact ? 'size-[length:var(--nession-control-sm)]' : 'mt-[var(--nession-shell-space-1)]',
              menuReveal,
              selected && 'lg:opacity-100 lg:pointer-events-auto',
            )}
          >
            <MoreHorizontal className="size-[length:var(--nession-icon-md)]" />
          </Button>
        }
      />
      <DropdownMenuContent align="end" className="w-[calc(var(--nession-shell-space-4)*13)]">
        {onViewDetails ? (
          <DropdownMenuItem
            data-testid={`session-actions-details-${session.session_id}`}
            onClick={() => onViewDetails(session)}
          >
            <Info />
            Session details
          </DropdownMenuItem>
        ) : null}
        {onEditDetails ? (
          <DropdownMenuItem
            data-testid={`session-actions-edit-${session.session_id}`}
            onClick={() => onEditDetails(session)}
          >
            <Pencil />
            Edit details
          </DropdownMenuItem>
        ) : null}
        {onConfigure ? (
          <DropdownMenuItem
            data-testid={`session-actions-settings-${session.session_id}`}
            onClick={() => onConfigure(session)}
          >
            <Settings />
            Attach settings
          </DropdownMenuItem>
        ) : null}
        {onAssociateProject ? (
          <DropdownMenuItem
            data-testid={`session-actions-project-${session.session_id}`}
            onClick={() => onAssociateProject(session)}
          >
            <FolderKanban />
            Project…
          </DropdownMenuItem>
        ) : null}
        {onKill ? (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuItem
              variant="destructive"
              data-testid={`session-actions-kill-${session.session_id}`}
              onClick={() => onKill(session)}
            >
              <Trash2 />
              Kill session
            </DropdownMenuItem>
          </>
        ) : null}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/**
 * The row's workload hint — what is running in this Session.
 *
 * `session-item.md` §Workload semantics: "a workload hint can be inferred from
 * foreground process or integration state, but it is not a permanent Session
 * type", and its vocabulary is open-ended ("other TUI / process"). The agent
 * already reports the pane's foreground command on every session update
 * (`session.foreground_command`), so the hint is that value read verbatim
 * rather than a label this pattern invents — which is what keeps it from
 * becoming the "mini capability dashboard" the same section warns against. A
 * mapping table from command to product name would put capability knowledge
 * (`claude` means Claude Code, and `claude.exe` too) inside a navigation row,
 * where it would need to be kept in step with the capability that owns it.
 *
 * `unknown` is the documented fallback for a Session the agent has not reported
 * a command for yet; it is in the doc's vocabulary, and it is honest — the row
 * says it does not know rather than guessing `shell`.
 */
function workloadHint(session: Session): string {
  return session.foreground_command ?? 'unknown';
}

/**
 * The Session Activity reading this row may state as current (#3804).
 *
 * Activity is an independent dimension, but it is only *verified* while the
 * Agent that reported it is online and answering. An offline or stale Agent
 * therefore reads `unknown` whatever the last level was — the row must not
 * claim a working Session that nobody is currently observing.
 */
function spokenActivity(activity: SessionRowActivity): string {
  if (activity.stale) {
    return 'Unknown — Agent unreachable, last observation unverified';
  }
  if (activity.attention === 'input_required') {
    return activity.state === 'working'
      ? 'Working — needs user input'
      : 'Needs user input';
  }
  if (activity.state === 'failed') {
    return 'Failed';
  }
  if (activity.state === 'working') {
    return 'Working';
  }
  if (activity.state === 'idle') {
    return 'Idle';
  }
  return 'Unknown';
}

/**
 * The row's fixed-size Activity glyph (#3804, #5807).
 *
 * One 12px slot for every state keeps the title and row geometry stable as the
 * level changes. The working arc is recognisable without motion; the spin is
 * `motion-safe` only, so reduced-motion users still see the same shape.
 * Monochrome by design: this is not a second colored status dot, and it never
 * encodes connectivity, lifecycle or attachment.
 */
function SessionActivityGlyph({ activity }: { activity: SessionRowActivity }) {
  const spoken = spokenActivity(activity);
  const glyph = activity.attention === 'input_required' ? (
    <CircleAlert className="size-[length:var(--nession-icon-sm)] text-warning" />
  ) : activity.state === 'failed' ? (
    <TriangleAlert className="size-[length:var(--nession-icon-sm)] text-destructive" />
  ) : activity.state === 'working' ? (
    <LoaderCircle className="size-[length:var(--nession-icon-sm)] text-foreground motion-safe:animate-spin" />
  ) : activity.state === 'idle' ? (
    <Circle className="size-[length:var(--nession-icon-sm)] opacity-60" />
  ) : (
    <CircleHelp className="size-[length:var(--nession-icon-sm)] opacity-80" />
  );
  return (
    <span
      data-testid="session-item-activity"
      data-activity={activity.state}
      data-attention={activity.attention ?? 'none'}
      aria-hidden="true"
      title={spoken}
      className="inline-flex size-[length:var(--nession-icon-sm)] shrink-0 items-center justify-center text-muted-foreground"
    >
      {glyph}
    </span>
  );
}

export interface SessionItemProps {
  session: Session;
  domain: DomainState;
  agentLabel: string;
  selected: boolean;
  compact?: boolean;
  /** Canonical execution projection from `useSessionAttention()` (#5807). */
  executionProjection?: SessionExecutionProjection;
  /** True when the Session incarnation currently has open human attention (#5807). */
  hasOpenAttention?: boolean;
  /** Whether the Server connection is live (defaults to `true`). */
  serverConnected?: boolean;
  onSelect: (session: Session) => void;
  /** Open the attach-settings (configure) dialog for this session. */
  onConfigure?: (session: Session) => void;
  onKill?: (session: Session) => void;
  /** Open the read-only Session details surface without selecting the row. */
  onViewDetails?: (session: Session) => void;
  /** Open the same details surface directly in its metadata editor. */
  onEditDetails?: (session: Session) => void;
  /** Explicit Session→Project membership action (#3082). */
  onAssociateProject?: (session: Session) => void;
  /**
   * The Session's user-facing display identity (#2789): its metadata title when
   * set, otherwise the tmux name. The row keeps rendering `session_name` as
   * the fallback so a Session without metadata looks exactly as it did.
   */
  displayTitle?: string;
  /**
   * Whether the meta line carries the recency slot. Default `true`.
   *
   * Off when the list is grouped by time (`session-list.md` §Session row
   * content): a group label above the rows already says when they happened, and
   * stating it again on every row is the "never both" the App's navigator
   * rejects. The default keeps Web's three-slot line — the shape
   * `session-lifecycle.spec.ts` pins with its trailing separator.
   *
   * Absent or `true` are the same thing; only `false` changes the DOM.
   */
  showRecency?: boolean;
  /**
   * The declared parent association, as one small secondary line (#4729).
   *
   * Absent for independent Sessions. The ordinary list shows this only where a
   * parent was declared; relationship mode shows it only when the reference is
   * unavailable, because the structure already states the link.
   */
  association?: {
    label: string;
    unavailable: boolean;
  } | null;
  /**
   * Relationship-mode row geometry (#4729). Absent in the ordinary flat list,
   * so its DOM and keyboard order are unchanged.
   */
  tree?: {
    depth: number;
    hasChildren: boolean;
    expanded: boolean;
    onToggle: () => void;
  } | null;
}

/**
 * The row's meta line: `{workload} · {agent} · {recency}`, three slots in two
 * families (#1050 stage 4).
 *
 * The workload hint is the pane's `foreground_command` — a command name, which
 * is squarely what monospace is for ("terminal text, paths, commands, code").
 * The other two are not: the node's name and the recency are the Metadata role,
 * which `visual-language.md` names as "Agent/location, recency, status
 * details". One mono string made a third of the line claim the line was
 * technical, and it was the third a reader scans for a name.
 *
 * The hint keeps its mono when the command is unreported and the slot reads
 * `unknown`: that is the workload slot's documented value rather than a word
 * about the row, so the family must not flip with the data — and the least
 * informative row would be the one that stopped looking like a workload.
 *
 * A family change, not a structural one: this is still one element with one
 * testid, and its `textContent` is unchanged, which is what the row's tests and
 * `session-lifecycle.spec.ts` assert on.
 */
function SessionMetaLine({
  session,
  agentLabel,
  showRecency,
  compact,
}: {
  session: Session;
  agentLabel: string;
  showRecency: boolean;
  compact: boolean;
}) {
  return (
    <span
      data-testid="session-item-meta"
      /* Aligns under the title, past the fixed Activity glyph slot. */
      className={cn('truncate pl-[calc(var(--nession-shell-space-4)+var(--nession-shell-space-1))] text-muted-foreground', chromeSansRole('metadata'), compact && 'sr-only')}
    >
      <span data-testid="session-item-workload" className={chromeMonoRole('metadata')}>
        {workloadHint(session)}
      </span>
      {' · '}
      {agentLabel}
      {/* The separator belongs to the fragment, not to the line: dropping the
          recency alone would leave `bash · devbox-01 · ` with a trailing
          separator, which is the shape `session-lifecycle.spec.ts` reads as a
          three-slot row. See `showRecency`. */}
      {showRecency && (
        <>
          {' · '}
          {formatRelativeTime(session.last_activity)}
        </>
      )}
    </span>
  );
}

/**
 * One Session row.
 *
 * **Typography (#1050 stage 4).** The title was always product text; the meta
 * line's families are documented on `SessionMetaLine`; and the conditional agent
 * copy below is continuity state about infrastructure, so it is product text
 * too — typography must not be what changes when the state does, colour already
 * says it.
 */
/**
 * The relationship-mode indent and expander (#4729).
 *
 * It is a sibling of the row's primary control, not nested inside it: a button
 * inside a button is not a control the browser can describe. The indent spacer
 * keeps every depth aligned, and a row without children keeps the expander slot
 * invisible so its title does not jump when a sibling gains children.
 */
function SessionTreeControls({
  session,
  title,
  tree,
}: {
  session: Session;
  title: string;
  tree: NonNullable<SessionItemProps['tree']>;
}) {
  return (
    <>
      <span
        aria-hidden="true"
        data-testid="session-item-indent"
        className="shrink-0"
        style={{ width: tree.depth * 14 }}
      />
      <button
        type="button"
        data-testid={`session-item-expander-${session.session_id}`}
        aria-expanded={tree.hasChildren ? tree.expanded : undefined}
        aria-label={
          tree.hasChildren
            ? `${tree.expanded ? 'Collapse' : 'Expand'} children of ${title}`
            : undefined
        }
        aria-hidden={tree.hasChildren ? undefined : 'true'}
        tabIndex={tree.hasChildren ? 0 : -1}
        className={cn(
          'mt-[var(--nession-shell-space-1)] grid size-[length:var(--nession-icon-md)] shrink-0 place-items-center rounded-[var(--nession-radius-control)] text-muted-foreground hover:bg-muted',
          tree.hasChildren ? '' : 'invisible',
        )}
        onClick={() => tree.onToggle()}
      >
        <ChevronRight
          aria-hidden
          className={cn(
            'size-[length:var(--nession-icon-sm)] transition-transform',
            tree.expanded && 'rotate-90',
          )}
        />
      </button>
    </>
  );
}

/** The one quiet line a declared parent adds to a row (#4729). */
function SessionParentAssociation({
  association,
}: {
  association: NonNullable<SessionItemProps['association']>;
}) {
  return (
    <span
      data-testid="session-item-parent"
      data-unavailable={association.unavailable ? 'true' : undefined}
      className={cn(
        'flex min-w-0 items-center gap-[var(--nession-shell-space-1)] pl-[calc(var(--nession-shell-space-4)+var(--nession-shell-space-1))]',
        association.unavailable ? 'text-warning' : 'text-muted-foreground',
        chromeSansRole('metadata'),
      )}
    >
      {association.unavailable ? (
        <TriangleAlert
          aria-hidden
          className="size-[length:var(--nession-icon-sm)] shrink-0"
        />
      ) : (
        <CornerDownRight
          aria-hidden
          className="size-[length:var(--nession-icon-sm)] shrink-0"
        />
      )}
      <span className="truncate">{association.label}</span>
    </span>
  );
}

function SessionRowDetails({
  session, agentLabel, showRecency, compact, association, activity, agent,
}: Pick<SessionItemProps, 'session' | 'agentLabel' | 'association'> & {
  showRecency: boolean; compact: boolean; activity: SessionRowActivity; agent: DomainState['agent'];
}) {
  return (
    <>
      <SessionMetaLine
        session={session}
        agentLabel={agentLabel}
        showRecency={showRecency}
        compact={compact}
      />
      {association ? <SessionParentAssociation association={association} /> : null}
      {activity.attention === 'input_required' && (
        /* Orthogonal to the activity state: the row still says Working, and
           this line is the one place the user's attention is requested. */
        <span
          data-testid="session-item-attention"
          className={cn('truncate pl-[calc(var(--nession-shell-space-4)+var(--nession-shell-space-1))] text-warning', chromeSansRole('metadata'), compact && 'sr-only')}
        >
          Needs input
        </span>
      )}
      {agent.copy !== null && (
        /* Product text too: continuity state about infrastructure, and the
           degraded reading of the agent slot two lines up. */
        <span
          className={cn(
            'truncate pl-[calc(var(--nession-shell-space-4)+var(--nession-shell-space-1))]',
            chromeSansRole('metadata'),
            agentCopyClass(agent.channel),
            compact && 'sr-only',
          )}
        >
          {agent.copy}
        </span>
      )}
    </>
  );
}

function SessionReachabilityMark({ copy }: { copy: string | null }) {
  if (copy === null) {return null;}
  return (
    <span title={copy} aria-hidden="true" className="inline-flex shrink-0 text-warning">
      <TriangleAlert className="size-[length:var(--nession-icon-sm)]" />
    </span>
  );
}

function sessionRowDescription(lastActivity: Session['last_activity'] | null, agentCopy: string | null) {
  const recency = lastActivity === null ? null : formatRelativeTime(lastActivity);
  return [recency, agentCopy].filter(Boolean).join(' · ');
}

export function SessionItem({
  session,
  domain,
  agentLabel,
  selected,
  onSelect,
  onConfigure,
  onKill,
  onViewDetails,
  onEditDetails,
  onAssociateProject,
  showRecency = true,
  compact = false,
  executionProjection,
  hasOpenAttention = false,
  serverConnected = true,
  displayTitle,
  association = null,
  tree = null,
}: SessionItemProps) {
  const title = displayTitle ?? session.session_name;
  const activity = resolveSessionRowActivity({
    session,
    agentChannel: domain.agent.channel,
    serverConnected,
    executionProjection,
    hasOpenAttention,
  });
  const activityLabel = spokenActivity(activity);
  const meta = `${workloadHint(session)}, ${agentLabel}`;
  const description = sessionRowDescription(showRecency ? session.last_activity : null, domain.agent.copy);
  const detail = [title, activityLabel, meta, description].filter(Boolean).join(' · ');
  return (
    <div
      data-testid="session-item-row"
      data-session-row={session.session_id}
      data-selected={selected}
      /* The row's activity reading, for tests and styling. It is a fourth
         dimension: the existing lifecycle/connectivity attributes are not
         derived from it and vice versa. */
      data-activity={activity.state}
      data-attention={activity.attention ?? 'none'}
      /* Selection is the surface and nothing else. The mockup fills the row
         with `--n-raised` and draws no other cue, and visual-language.md
         forbids stacking background + border + shadow + accent for one
         selection — the accent bar that used to sit here was the second cue. */
      className={cn(
        'group relative flex items-start gap-[var(--nession-shell-space-2)] rounded-[var(--nession-shell-session-row-radius)] px-[var(--nession-shell-space-2)] py-[var(--nession-shell-session-row-pad-y)] transition-colors',
        compact && 'items-center py-0',
        selected ? 'bg-muted' : 'hover:bg-muted/60',
      )}
    >
      {tree ? (
        <SessionTreeControls session={session} title={title} tree={tree} />
      ) : null}
      <button
        type="button"
        data-testid={`session-item-${session.session_id}`}
        aria-current={selected ? 'true' : undefined}
        title={compact ? detail : title}
        /* Activity joins the row's spoken summary; it is not only a glyph. */
        aria-label={`${title}. Activity: ${activityLabel}. ${meta}`}
        aria-description={compact ? description : undefined}
        /* The row's primary control is this button, not the row: the row's box
           is 60px because of the `…` trigger beside it, and the 7px padding
           around either is dead space. So the row measuring 374×60 said nothing
           about the control a thumb actually hits, which was 36px — the two text
           lines and nothing else — and under the App's floor. `control.sm` is
           44px there and 28px on Web, where this button is already 36 and a
           pointer needs no floor, so one class serves both. Enumerating a row's
           controls is what found this (`expectTouchTargetsWithin`); the drawn
           pixels are unchanged, because the row's height was never this
           button's. */
        className={cn('group/session-button flex min-h-[length:var(--nession-control-sm)] min-w-0 flex-1 flex-col text-left',
          compact && 'justify-center max-lg:min-h-[length:var(--nession-projects-actions-touch-size)]',
        )}
        onClick={() => onSelect(session)}
      >
        {/* Both lines truncate rather than wrap. At the mockup's 246px the meta
            line is wider than the column, and a wrapped "ago" reads as a layout
            bug rather than a second line of information; the mockup sets
            `white-space: nowrap` on both for the same reason. */}
        <span className="flex min-w-0 items-center gap-[var(--nession-shell-space-2)]">
          <SessionActivityGlyph activity={activity} />
          <span
            data-testid="session-item-title"
            className={cn(
              'truncate',
              selected && 'group-focus-visible/session-button:whitespace-normal group-focus-visible/session-button:wrap-anywhere',
              chromeSansRole('primary'),
              selected ? 'text-foreground' : 'text-[color:var(--nession-text-secondary)]',
            )}
          >
            {title}
          </span>
          <SessionReachabilityMark copy={compact ? domain.agent.copy : null} />
        </span>
        <SessionRowDetails session={session} agentLabel={agentLabel} showRecency={showRecency}
          compact={compact} association={association} activity={activity} agent={domain.agent}
        />
      </button>
      {onViewDetails || onEditDetails || onConfigure || onKill || onAssociateProject ? (
        <SessionRowActionsMenu
          session={session}
          selected={selected}
          compact={compact}
          onViewDetails={onViewDetails}
          onEditDetails={onEditDetails}
          onConfigure={onConfigure}
          onKill={onKill}
          onAssociateProject={onAssociateProject}
        />
      ) : null}
    </div>
  );
}
