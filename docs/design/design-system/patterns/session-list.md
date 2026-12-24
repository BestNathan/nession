# SessionList

> Upstream: [`VISION.md`](../../../../VISION.md) → [`PRINCIPLE.md`](../../../../PRINCIPLE.md) → [information architecture](../../information-architecture.md) → [interaction](../../interaction/)

SessionList is the primary **work-return navigation pattern**: a flat list of Sessions, not an Agent directory.

Its information model is stable; its placement is not required to be a permanent left column.

> Existing contract: `design/contracts/patterns/session-list.json` — measurable layout rules ([contracts.md](../contracts.md)). Contracts that assume a permanently visible Web column should be reviewed with the shell implementation.

## Purpose

Let the user find and switch Sessions quickly without requiring Agent → Sessions drill-down and without forcing the active work surface to permanently surrender space to navigation.

Must not:

- Group rows by Agent by default.
- Treat Agent as a navigation parent.
- Hide Sessions whose Agent/location is currently unreachable.
- Require a permanent sidebar solely because Session is the primary navigation object.

## Anatomy

```text
SessionList
┌────────────────────────────────────────────────┐
│ [ search / filter ]                           │  optional
│                                               │
│  SessionItem                                  │
│  SessionItem  ← selected                      │
│  SessionItem                                  │
│  …                                            │
│                                               │
│  [ empty | loading | error ]                  │
└───────────────────────────────────────────────┘
```

| Part | Role |
|------|------|
| List viewport | Scrolls Session rows, and any time-group labels with them. **No Agent section headers** — see §History grouping for the one axis that does group. |
| SessionItem | One Session. See [session-item.md](session-item.md). |
| Search/filter | Optional. Filters the flat list; does not turn Agent into a hierarchy. |
| Empty | No Sessions / no matches. Copy talks about Sessions, not Agents. |
| Loading | Skeleton rows or equivalent. |
| Error | Failure to load the Session list, distinct from per-row reachability. |

Create/kill actions may be reachable from list or row context where useful. Destructive controls should use progressive disclosure rather than permanently dominating navigation.

## Placement

SessionList is a navigation **capability/pattern**, not a guarantee of a fixed shell column.

### Web

Acceptable placements include:

- collapsible sidebar (expanded column or reserved rail);
- overlay drawer;
- compact Session switcher that opens the list;
- on-demand panel combined with search/command navigation.

A persistent left column may still be appropriate on some desktop compositions, but it is an implementation choice. It must remain secondary to the active Session and should yield when space/focus makes that beneficial.

Where the placement is a collapsible sidebar, the collapsed form is a **reserved
navigation rail**, not a miniature SessionList and not a floating overlay (#3075,
superseding #2851's 0px tuck-away and #1196's static rail): the column keeps its
canonical rail width in flow and exposes only purposeful shortcuts. When one or
more Sessions in the active Project scope have open attention requests (#5658),
the rail surfaces a compact `! <count>` attention shortcut that expands the
sidebar and focuses the `Needs attention` queue in one action; when zero
Sessions need attention, no idle placeholder badge is rendered. The full list,
its search, its history grouping and its filters exist only in the expanded
placement; selection, search, per-Project filters and scroll survive the round
trip because the column stays mounted and `inert` while collapsed.

### App

SessionList lives in the Sessions spatial layer to the left of Terminal conceptually:

```text
Sessions ← Terminal → Workspace
```

Swipe-right may accelerate access, but a visible non-gesture control is required.

The App Sessions layer (#5670) shares the same `List` / `By Project` / `By Agent`
views, cross-field multi-term search, `Current session` locator, and symmetric
collapsible `Projects` / `Agents` resource sections (placed in the list scrollport
footer, collapsed by default with Server-scoped persistence and `···` action menus).
It keeps two-line touch-readable rows (`16px` display title + `12px` `workload · agent`
metadata, omitting row recency when time-grouped) and presents filters, four-way sort,
`Show session relationships` (in `List` view), and manual `Refresh sessions` in a
bottom sheet (`AppSessionsFilterSheet`, `Dialog variant="sheet"`) with external 44px
removable active chips so short landscape viewports (`844×390`) never squeeze the list.

## States

SessionList itself has container states. Per-row Agent/location, Session lifecycle, and attachment state belong to SessionItem / ConnectionStatus.

| Container state | Meaning | Must not imply |
|-----------------|---------|----------------|
| `populated` | One or more Sessions | — |
| `empty` | Zero Sessions or zero matches | Agents are offline |
| `loading` | First load / refresh | Sessions are exited |
| `error` | List could not be loaded | Every Agent is offline |

Partial reachability failure must not remove the affected Session rows. Keep the work discoverable and surface the infrastructure problem locally.

## Session row content

The list is flat, but rows can carry compact context to help users distinguish work:

```text
Fix terminal reconnect
Claude Code · devbox-01 · 2m
```

Session name is primary. Workload hint, Workspace Location/Agent identity, recency, and reachability are secondary metadata.

This supports work-first navigation without importing an IM/chat domain model or an Agent-first tree.

## Web list views

The Web sidebar shows a compact title and activity glyph on each row. The
row's description and details retain access to workload, Agent and recency.
The Sessions header has an icon menu for choosing how the same results are
arranged and an icon button for opening filters, sorting and refresh.
List is the default view and opens in last-active order. By Project groups by
the explicit Project binding. It puts unassociated Sessions under No project
and unresolved bindings under Project unavailable once the registry has loaded.
By Agent groups by the Agent ID, distinguishes duplicate display names using
the ID, and shows reachability in the group heading. A group expands or
collapses its rows in place. Projects and Agents below the list are independent
resource sections.

Search matches every query term across Session name, Project name, and Agent
name, hostname or ID. The Sessions header filter trigger opens a unified
**anchored non-modal Filters Popover** (`280px` width, `360px` max-height,
clamped to the viewport across Web and App; see
[overlay-surfaces.md](overlay-surfaces.md)) with multi-select facets for
**Session status** (`Needs attention`, `Running`, `Idle`, `Completed`, `Failed`,
`Offline`, `Unknown`), **Provider**, **Agent**, and **Agent status** (`Online`,
`Offline`). Selections apply immediately using **OR within a facet** and **AND
across facets**, persist per Project scope (`All projects` vs each selected
Project), and intersect with query matches; sorting and the Session result count
apply before grouping. Search opens from the sidebar toolbar, and the visible
count plus active filter badge appear when a query or facet is active (`Clear
all` resets the active Project scope's facets in one action). Search and active
facets expand result groups without changing their normal collapse preferences.
The same controls preserve the current Session. When its row is hidden or
scrolled out in the expanded list, Current session identifies it and locates the
row on demand. The reserved rail includes the current name in its Expand control
description.

## Persistent `Needs attention` queue (#5658)

Above the ordinary `Sessions` list (and inside the App `Sessions` layer),
SessionList renders a collapsible **`Needs attention`** queue whenever at least
one Session in the active Project scope has an open authoritative
`SessionAttentionRequest` (see
[`docs/architecture/session-events-and-attention.md`](../../../architecture/session-events-and-attention.md)):

- **Zero-noise when empty.** When zero Sessions in the active Project scope have
  open attention requests, the section omits itself rather than rendering an
  empty placeholder box (unless an active search query is hiding open items in
  that Project scope, in which case a compact `N hidden by search` notice keeps
  them discoverable).
- **Independent of ordinary list status filters.** Selecting `Idle`, `Completed`,
  or any other facet in the Filters Popover narrows only the ordinary `Sessions`
  list below; open items remain pinned in `Needs attention` until authoritatively
  resolved, acknowledged, or scoped out by Project selection.
- **Distinct-Session aggregation.** Multiple open attention requests on one
  Session aggregate into a single row ordered by highest severity
  (`urgent > high > normal`) and latest request timestamp, displaying the
  distinct-Session count in the `Needs attention` header and on Project rows in
  the `Projects` section.
- **Direct return and non-blocking acknowledgement.** Activating a row selects
  and attaches that Session immediately without losing sidebar scroll or filter
  state; above the mounted Terminal, a non-blocking attention banner lets the
  user inspect the sanitized blocker summary and explicitly `Acknowledge` stale
  or out-of-band requests.

## Optional relationship mode (#4729)

A Session may declare a parent Session at creation. The default list remains
flat and history-grouped; a declared association adds at most one quiet
secondary line to its row (“Started from …”). It is not an Agent grouping and
does not make the parent a navigation level.

The Web List view exposes **Show session relationships** inside its Filters Popover,
and the App List view exposes the same toggle inside its Filters bottom sheet (#5670),
with a removable `Relationships` chip while active. In
relationship mode the same rows group by the exact parent **incarnation**
(`session_id` + `instance_id`):

- expand/collapse works at every level; a row with no children keeps the
  expander slot invisible rather than shifting its text;
- adjacency is built locally from the visible list — no relationship request;
- a child whose parent is missing, filtered, offline or replaced stays visible
  and marks the reference unavailable; it is never attached to a same-name
  replacement;
- search and status filters never lose a matching descendant behind a
  collapsed parent: a filtered view renders expanded and a matching child
  whose parent is outside the view appears as a root with an unavailable hint;
- cyclic malformed data is broken into roots, and nesting is bounded;
- switching modes preserves selection, search and scroll position; the active
  work surface does not change.

The switch is not a second navigation destination, and no dedicated page,
panel or Agent tree is introduced. Keyboard and touch use the existing row
semantics, with the expander as its own labeled control.

## History grouping

Both experiences may realize SessionList as a **history navigator**, and a history list
may group its rows by *when the work last happened* (#1083):

```text
Today
  fix-terminal-reconnect
  design-system

Previous 7 days
  prod-shell
```

Rules:

- **History grouping uses time buckets.** The bucket label gives temporal
  context for its rows. Web has separate optional Project and Agent views.
- **A bucket with no Sessions in it is not rendered.** Six Sessions on one day
  produce one bucket, and one label over the whole list is noise — that case is
  served better by the flat list.
- **Time is expressed once.** When rows are grouped, they drop their per-row
  recency; when they are not, recency stays in the row. Never both.
- **Within a bucket, the list's own sort holds.** Grouping orders the buckets;
  it does not re-order the rows the user sorted.
- **Both experiences may group by time when the list spans more than one bucket.**
  The current Web column and the App's Sessions layer both use this history
  presentation; a one-bucket list stays flat.

Secondary navigation entries that belong *below* history — the App's symmetric
collapsible `Projects` and `Agents` sections (#1083, #5670) — are part of the list's
scroll content rather than fixed chrome. They sit at the end of the viewport, so they
scroll with the rows and anything they expand into is the scroll container's business
rather than a second region competing with the list for a short viewport's height.

## Tokens

| Surface | Token layer |
|---------|-------------|
| List/navigation surface | Semantic `surface.*` |
| Row hover/selected | Semantic surface/accent |
| Empty/error copy | Semantic `text.secondary` / state semantics |
| Density | Experience `row.*` |

Do not introduce feature-specific palette literals or decorative per-Agent coloring.

## Web vs App

| | Web | App |
|--|-----|-----|
| Placement | On-demand, collapsible, compact, or persistent when justified | Sessions spatial layer |
| Opening | Must remain fast/discoverable; exact shell control may vary | Gesture + visible control |
| Density | Web Experience row density | App/touch Experience density |
| Grouping | Flat when one bucket; time-grouped when the list spans several (§History grouping) | Flat when one bucket; the App may group by time (§History grouping) |
| Infrastructure metadata | Secondary | Secondary |

## Visual contract

Derived from [visual-language.md](../../visual-language.md) and [composition.md](../../composition.md).

### Dominance

- SessionList is navigation chrome and remains visually secondary to the active work surface.
- When temporarily opened as an overlay/drawer, it may dominate local attention for selection, then recede again.
- A wide screen does not automatically justify a permanently wider Session list.

### Information hierarchy

- Primary within a row/list: Session identity.
- Search/filter and metadata: secondary.
- Reachability problems: conditional emphasis on affected rows only.

### Surface treatment

- Flat navigation surface; whitespace/background shift before borders/elevation.
- No Agent card grid.
- No nested cards per Session row.

### Progressive disclosure

- Search/filter appears when useful.
- Destructive actions appear on hover/focus/selection/overflow or equivalent touch affordance.
- Infrastructure detail stays compact until explicitly opened or degraded.

## Anti-patterns

- Agent drill-down as a prerequisite to selecting a Session, or an Agent card grid as the primary navigation.
- Dropping Sessions when their Agent/location is unreachable.
- Permanent destructive actions in every row.
- Treating “primary navigation” as “must always consume a fixed column.”
- Expanding navigation width because additional capability metadata exists.
- A list-level global health indicator that collapses independent state dimensions.

## Acceptance for future implementation work

- [ ] Session navigation remains flat by default and never requires Agent drill-down.
- [ ] Sessions remain visible when their execution location is unreachable.
- [ ] Selecting a Session returns to that Session's current work surface.
- [ ] Web placement can collapse/go on demand without changing SessionList semantics.
- [ ] App Sessions layer is reachable without a swipe.
- [ ] Navigation chrome yields before the active work surface yields.
- [ ] Where rows are grouped by time, no row also states its own recency.
- [ ] No time bucket renders without a Session in it.
