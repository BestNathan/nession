---
title: "Web Session-first navigation, reserved rail and explicit experience mode"
description: "The Web Sidebar offers three Session views over shared search, independent Projects and Agents sections, and a reserved 56px rail. Explicit compact Web uses a modal drawer."
topic: web
categories: ["web", "navigation", "sidebar", "interaction", "ownership", "responsive"]
status: verified
created_at: 2026-11-06T14:33:00Z
updated_at: 2026-12-25T09:24:53Z
sources: ["https://github.com/BestNathan/nession/issues/2851", "https://github.com/BestNathan/nession/pull/2866", "https://github.com/BestNathan/nession/issues/3075", "https://github.com/BestNathan/nession/pull/3123", "https://github.com/BestNathan/nession/blob/8a6e2a115a12d15b23e4c8fe0379fb481761578c/docs/design/interaction/web.md", "https://github.com/BestNathan/nession/blob/8a6e2a115a12d15b23e4c8fe0379fb481761578c/docs/design/composition.md", "https://github.com/BestNathan/nession/blob/8a6e2a115a12d15b23e4c8fe0379fb481761578c/docs/design/design-system/patterns/session-list.md", "https://github.com/BestNathan/nession/blob/8a6e2a115a12d15b23e4c8fe0379fb481761578c/web/src/app/experiences/web/WebLayout.tsx", "https://github.com/BestNathan/nession/blob/8a6e2a115a12d15b23e4c8fe0379fb481761578c/web/src/app/patterns/SidebarRail.tsx", "https://github.com/BestNathan/nession/blob/8a6e2a115a12d15b23e4c8fe0379fb481761578c/web/src/app/Sidebar.tsx", "https://github.com/BestNathan/nession/blob/8a6e2a115a12d15b23e4c8fe0379fb481761578c/web/src/app/patterns/serverStatusLabel.ts", "https://github.com/BestNathan/nession/blob/8a6e2a115a12d15b23e4c8fe0379fb481761578c/web/src/app/experienceMode.ts", "https://github.com/BestNathan/nession/blob/8a6e2a115a12d15b23e4c8fe0379fb481761578c/web/src/product/session/patterns/SessionItem.tsx", "https://github.com/BestNathan/nession/blob/8a6e2a115a12d15b23e4c8fe0379fb481761578c/e2e/tests/browser/sidebar-navigation-rail.spec.ts", "https://github.com/BestNathan/nession/blob/8a6e2a115a12d15b23e4c8fe0379fb481761578c/e2e/tests/browser/sidebar-session-first.spec.ts", "https://github.com/BestNathan/nession/issues/4729", "https://github.com/BestNathan/nession/pull/4805", "https://github.com/BestNathan/nession/blob/6bb97543747a0aec7d2574de448523ec186d4202/docs/design/design-system/patterns/session-list.md", "https://github.com/BestNathan/nession/issues/5379", "https://github.com/BestNathan/nession/pull/5382", "https://github.com/BestNathan/nession/blob/6509f2d53bc3779f15d3a6989920a02cfadfceba/docs/design/interaction/web.md", "https://github.com/BestNathan/nession/blob/6509f2d53bc3779f15d3a6989920a02cfadfceba/docs/design/design-system/patterns/session-list.md", "https://github.com/BestNathan/nession/blob/6509f2d53bc3779f15d3a6989920a02cfadfceba/e2e/tests/browser/sidebar-session-views.spec.ts", "https://github.com/BestNathan/nession/issues/5406", "https://github.com/BestNathan/nession/pull/5409", "https://github.com/BestNathan/nession/blob/8255844fa700912b6e534177bf9f3d44e2ad03f0/docs/design/interaction/web.md", "https://github.com/BestNathan/nession/blob/8255844fa700912b6e534177bf9f3d44e2ad03f0/docs/design/design-system/patterns/session-item.md", "https://github.com/BestNathan/nession/blob/8255844fa700912b6e534177bf9f3d44e2ad03f0/e2e/tests/browser/ui-contract-web.spec.ts", "https://github.com/BestNathan/nession/issues/5658", "https://github.com/BestNathan/nession/pull/5672", "https://github.com/BestNathan/nession/blob/38f609b9d2df1d387ee3a9cf649b715ea9bf1456/docs/design/design-system/patterns/session-list.md", "https://github.com/BestNathan/nession/blob/38f609b9d2df1d387ee3a9cf649b715ea9bf1456/web/src/app/patterns/SessionFiltersPopover.tsx", "https://github.com/BestNathan/nession/blob/38f609b9d2df1d387ee3a9cf649b715ea9bf1456/web/src/app/patterns/NeedsAttentionSection.tsx", "https://github.com/BestNathan/nession/blob/38f609b9d2df1d387ee3a9cf649b715ea9bf1456/e2e/tests/browser/sidebar-session-attention.spec.ts", "https://github.com/BestNathan/nession/issues/5670", "https://github.com/BestNathan/nession/pull/5683", "https://github.com/BestNathan/nession/blob/d28bde39283dec4719a02d878c0194705366889c/docs/design/design-system/patterns/session-list.md", "https://github.com/BestNathan/nession/blob/d28bde39283dec4719a02d878c0194705366889c/docs/design/design-system/patterns/overlay-surfaces.md", "https://github.com/BestNathan/nession/blob/d28bde39283dec4719a02d878c0194705366889c/web/src/app/experiences/app/AppSessionsFilterSheet.tsx", "https://github.com/BestNathan/nession/blob/d28bde39283dec4719a02d878c0194705366889c/e2e/tests/browser/app-sessions-views.spec.ts"]
---

# Web Session-first navigation, reserved rail and explicit experience mode

## Decision

The Web toolbar starts with the sidebar toggle. Search and New Session use
named icon controls on the right. Search reveals and focuses one input on
demand. Closing it clears the query and preserves the facets. The Sessions
header holds an icon menu for List, By Project and By Agent, with a separate
filter and sort control. List orders by last activity and can show date
buckets. By Project groups by an explicit Project binding and distinguishes
unbound Sessions from unavailable Projects. By Agent groups by Agent ID,
distinguishes duplicate display names and keeps Sessions on offline or unknown
Agents available to find.

Every view renders the same query result. Search matches Session name,
Project name and Agent identity across terms. On Web, the Sessions filter
trigger opens a unified **anchored non-modal Filters Popover** (`280px` width,
`360px` max-height clamped to the viewport, `modal={false}` and
`initialFocus={false}`, dismissing on outside click, trigger toggle, `Done`,
`×`, `Escape` or owning list scroll) with multi-select facets for **Session
status**, **Provider**, **Agent** and **Agent status** (#5658). On the mobile
App Experience (#5670), the shared `webSessionNavigation` views, icon-first
header, on-demand search and collapsible `Projects`/`Agents` footer are reused,
while the filter trigger opens the touch-native **`AppSessionsFilterSheet`**
(`Dialog variant="sheet"`) rather than the desktop anchored popover, and the
App keeps no 56px rail. Selections apply
immediately using **OR within a facet** and **AND across facets**, persist per
Project scope (`All projects` vs each selected Project), and intersect with the
query. Active facets appear as removable chips, `Clear all` resets the active
Project scope's facets, and the visible result count appears while searching or
filtering. Sorting and counting apply before grouping.
Search reveals matching groups and preserves the user's normal expansion
state. Switching views or filtering keeps the selected Session and its work
surface. The Current session entry locates the active row when it is filtered,
collapsed or outside the scroll viewport.

Above the ordinary `Sessions` list (and in the App `Sessions` layer), a
persistent, collapsible **`Needs attention`** queue surfaces Sessions in the
active Project scope with open authoritative attention requests (#5658). Search
and ordinary list facets never hide open items in `Needs attention`; multiple
open requests per Session incarnation aggregate onto one row ordered by
`urgent > longest waiting > deterministic ID`, and `Projects` rows display
distinct-Session attention counts. When zero Sessions have open attention
requests, the queue omits itself cleanly.

Projects and Agents are independent resource sections below Session history.
Both use the same order of leading icon, name, actions menu and disclosure
chevron. They remember expansion separately per Server in the current
browser. Actions remain reachable while a section is folded. Project rows
open standalone Project detail. The footer reports Server connection, and
individual Agent reachability appears on the relevant Session rows.

The Sessions view also offers **Show session relationships** (#4729). A
declared parent appears in a “Started from …” line on the ordinary row.
Relationship mode uses the exact parent incarnation (`session_id` and
`instance_id`). Search reveals matching descendants. If the parent is missing,
filtered out, offline or replaced, the child remains visible with an unavailable
reference.

## Reserved navigation rail

Collapse reserves a **56px in-flow rail** (`--nession-shell-rail-width`) and
returns only the released `--nession-shell-sidebar-width` remainder (246px →
56px) to the work surface. The rail is a real flex sibling of `Main`: the work
surface starts at its right edge and no control floats over it. This supersedes
the #2851 0px tuck-away and its floating reopen control.

The rail carries one Expand plus distinct purposeful shortcuts, each delegating
to its existing owner:

| Control | Outcome |
|---|---|
| Expand | exposes the current Session name and restores the 246px column, with focus on its toggle |
| New Session | opens the existing create flow; it never creates implicitly |
| Search | expands the column and focuses the one existing Session search field |
| Needs attention (`! <count>`) | conditional on open attention requests in scope (#5658); expands the column, uncollapses `Needs attention`, and focuses its disclosure header |
| Projects | opens only when Projects are navigable; lists them and opens the standalone ProjectDetail in Main |
| Server status | passive `role="img"` signal; never a button or an Agent aggregate |

A shortcut with no real destination is not rendered; the Projects entry is
conditional on the Project shell actually exposing projects. Each icon-only
control has an accessible name, tooltip, keyboard focus and a visible focus
state. Reduced motion removes the width transition.

The expanded column stays **mounted while the rail is shown**. Its inactive
controls are `inert` and excluded from the accessibility tree, but the Session
list's scroll position, the selected Session and the search state survive the
round trip. The Terminal is not unmounted or re-attached; the work surface
receives the width through its normal layout and resize path. A standalone
Project destination layers over a still-mounted `ShellMain`, so opening a
Project from the rail preserves the active Session and Terminal; returning
through the selected Session does not reconnect.

The collapsed/expanded state has one owner, `WebLayout`. `Sidebar` only renders
its view of that state; `SidebarRail` renders the rail and delegates every
action. A component may not privately hold a second collapsed boolean while the
frame around it still reserves the expanded width.

## Metrics and ownership

The redesign reuses the generated Nession vocabulary rather than inventing a
new palette or type scale:

| Property | Value |
|---|---|
| Expanded column | `--nession-shell-sidebar-width` = 246px |
| Collapsed rail | `--nession-shell-rail-width` = 56px |
| Shell icon controls and New Session | 36px (`control.lg` / `shell.iconButtonSize`) |
| Search field | 36px, control radius |
| Session title | 14px / 550 / 1.3 |
| Web Session row | Compact title, activity glyph and selected surface, with an independent reachability warning where applicable |
| Web Session metadata | Workload, Agent and recency in the tooltip and accessible summary |
| Narrow Web controls | 44px touch targets |
| Server status mark | 5px |
| Top action group | 52px = 36px control + two 8px insets (a derived arrangement, not a new permanent header token) |

`WebLayout` owns the column geometry and expanded/rail state; `Sidebar` owns
the composition; `SidebarRail` owns the collapsed shortcuts and their
delegation; `SessionList`/`SessionItem` own flat Session identity and
selection; the lower `SidebarAgentsEntry` reveals the existing inert
`SidebarAgents` rows. The canonical design owners are the Web interaction model
and the Session list pattern.

## One anchored row-action menu

Every Web Session row opens the same anchored `···` menu on wide and narrow
viewports:

| Action | Owner |
|---|---|
| Session details | read the target Session without selecting it |
| Edit details | `SessionDetails` / `SessionMetadataSection` alias editor |
| Attach settings | existing `AttachDialog` configure intent |
| Project… | existing Project membership/association owner |
| Kill session | existing `KillConfirmDialog`, separated from the non-destructive actions |

Wide Web reveals the trigger on hover/focus/selection; narrow Web keeps a 44px
target visible. The menu overlays the list and never selects the row by itself;
Escape, outside click and list scroll dismiss it. Details resolve their own
DomainState, so an offline Agent's Session remains readable while its metadata
editor is explicitly unavailable. Editing writes title/description/tags through
the existing revision-guarded metadata owner and never renames tmux or changes
`session_id`. Kill keeps the existing typed exact-tmux-name confirmation.

## Explicit experience mode

The default composition remains a viewport decision: wide is Web, narrow is the
App spatial shell. The Web shell can also be selected explicitly with
`experience=web` in the URL; at a narrow viewport it renders the existing
overlay SessionDrawer instead of a squeezed column. The drawer closes on
selection, its Close action, Escape or the scrim, and leaves a visible floating
control to reopen it. `experience=app` is the symmetric override for a wide
viewport. The modal keeps Tab focus inside while open. Dismissal returns focus
to its entry, and selecting a Session moves focus to the work area. The App
keeps its independent `Sessions ← Terminal → Workspace` model.

The same Experience decision also selects the operation-surface composition for
Attach and Session/Project creation — Web's content-capable dialogs versus the
App quick sheet and full-height operation depths. That contract is owned by
[Session and Project operation surface presentation by Experience](session-and-project-operation-surface-presentation-by-experience.md).

## Evidence

- [#5670](https://github.com/BestNathan/nession/issues/5670) and
  [PR #5683](https://github.com/BestNathan/nession/pull/5683) (merged at
  `d28bde39283dec4719a02d878c0194705366889c`) bring `List` / `By Project` /
  `By Agent` views, on-demand `16px` search, `Current session` locator and
  symmetric collapsible `Projects` / `Agents` scroll-footer resources to the
  full-width App `Sessions` layer while replacing the App filter surface with
  `AppSessionsFilterSheet` (`Dialog variant="sheet"`; `app-sessions-views.spec.ts`
  at `375×812`, `390×844`, `430×932` and `844×390`, keeping Web desktop
  navigation untouched).

- [#5658](https://github.com/BestNathan/nession/issues/5658) and
  [PR #5672](https://github.com/BestNathan/nession/pull/5672) cover the
  persistent `Needs attention` queue, unified 280×360 anchored non-modal
  `SessionFiltersPopover` across Web and App, per-Project multi-select OR/AND
  facets, Project distinct-Session counts, and the `! <count>` collapsed rail
  shortcut (`sidebar-session-attention.spec.ts` at Web `1180`/`1024` and App
  `390`/`375`).

- [#5406](https://github.com/BestNathan/nession/issues/5406) and
  [PR #5409](https://github.com/BestNathan/nession/pull/5409) cover the icon
  toolbar, search disclosure, compact rows and shared resource header.
  `ui-contract-web.spec.ts` measures pointer and keyboard focus across the
  Web matrix. `sidebar-session-views.spec.ts` checks the query and selection
  across the views and checks narrow drawer focus.

- [#5379](https://github.com/BestNathan/nession/issues/5379) and
  [PR #5382](https://github.com/BestNathan/nession/pull/5382) cover the three
  views, shared query, management sections and compact Web focus.
  `sidebar-session-views.spec.ts` covers the same fixtures across the views,
  persistent independent sections, current Session recovery and drawer focus.

- Requirement: [#3075](https://github.com/BestNathan/nession/issues/3075);
  implementation PR [#3123](https://github.com/BestNathan/nession/pull/3123),
  merged at `8a6e2a115a12d15b23e4c8fe0379fb481761578c`.
- Ancestry: the Session-first information architecture is
  [#2851](https://github.com/BestNathan/nession/issues/2851) / PR
  [#2866](https://github.com/BestNathan/nession/pull/2866); #3075 supersedes only
  its collapsed-state behavior. The #2851 fully-tucked-away prototype is
  historical; [#3075's prototype](https://bestnathan.github.io/nession/prototypes/sidebar-navigation-rail-3075/index.html)
  is the review artifact for the rail.
- Source-aligned pre-merge Cases SC-01…SC-05 cover measured 56/246 geometry and
  Main adjacency at 1024/1180/1280/1440, shortcut outcomes and focus, mounted
  Sidebar/search/scroll/Terminal/Workspace continuity through rail and Project
  round trips, narrow-Web/App separation with reduced motion and degraded
  Server, and the published prototype source readback plus Chromium
  click-through.
- `e2e/tests/browser/sidebar-navigation-rail.spec.ts` runs the rail geometry and
  shortcut flows; `sidebar-session-first.spec.ts` keeps the expanded
  composition, menu and narrow/App contracts.

## Limits / when to revisit

The high-fidelity prototype remains candidate source, not production
Acceptance. Canonical visual baselines are Linux Chromium renders; macOS was
used for controlled interaction inspection only. The explicit narrow-Web route
is the reachable test and product path for the drawer until the default
experience model changes. Revisit if the Web and App experiences stop being
viewport-derived, if Session grouping becomes a user-configurable hierarchy, if
the sidebar gains another persistent navigation layer, or if a rail shortcut
outgrows the 56px one-action-per-destination contract.

### Related knowledge

- [Session events, orthogonal status axes and attention queue ownership](../engineering/session-events-orthogonal-status-axes-and-attention-queue-ownership.md) — durable Session event ingestion, orthogonal 4-axis precedence, and open attention request lifecycle driving `Needs attention` and multi-select status facets.
- [Session parent association and incarnation-exact relationship ownership](../engineering/session-parent-association-and-incarnation-exact-relationship-ownership.md) records the identity used by the relationship view.
- [Project declaration and Workspace location ownership](../engineering/project-declaration-and-workspace-location-ownership.md) records the explicit Project binding used by By Project.
- [App mobile spatial navigation and Terminal touch ownership](../app/app-mobile-spatial-navigation-and-terminal-touch-ownership.md) — the independent narrow App shell and its touch-owned navigation.
- [Session metadata and display identity ownership](../engineering/session-metadata-and-display-identity-ownership.md) — the display title rendered by each Session row without renaming tmux.
- [Nession public Pages source publication and orphan-branch signals](../workflows/nession-public-pages-source-publication-and-orphan-branch-signals.md) — how the linked rail prototype is published from the orphan branch.
