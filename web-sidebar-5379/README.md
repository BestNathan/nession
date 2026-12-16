# Web Sidebar Session views · #5379

[Owning Requirement](https://github.com/BestNathan/nession/issues/5379)

## Scenario and fidelity contract

Start in the desktop Web Terminal with a selected Session. Search for `nession devbox` or filter Agent reachability, switch Sessions → By Project → By Agent, and check the same Session IDs and selection. Clear conditions to restore grouping. Collapse an active group, look up the current Session, select another Session and repeat in compact Web with the keyboard. Check Projects and Agents / locations independently across reload and enter and leave a Project. The fixture contains long names, same-name Agents with unique IDs, Project unavailable, No project, offline, unknown, and a parent/child pair.

Baseline is [main 0f8f0534](https://github.com/BestNathan/nession/tree/0f8f0534cefeba92988a7edf98be4301f58f90b4): `FixtureShell → WebLayout → Sidebar/SidebarRail/SessionDrawer + ShellMain → Terminal`. The product DOM mirrors that sibling layout: `.product → #nav-home / #rail / #drawer + #work`. The tight-width mode is explicit compact Web. The regular mobile App, Workspace capabilities and real Terminal rendering are outside this sidebar prototype. The work surface is a simplified Terminal transcript and scoped Project detail. Scenario, test controls and provenance sit outside the product viewport.

The 246/56 px navigation geometry, design color roles and control radius follow generated Web tokens at that revision. Candidate changes are scoped to independently collapsible resource blocks, a three-way Session view, shared query/filter, a conditional current-Session locator, and compact Web drawer focus. #2851 and #4729 mocks document their original scope. This candidate retains #3075 in-flow geometry and the interaction from #4729 within Sessions.

Business data and relationship facts are synthetic. Browser section preferences are real localStorage scoped to this mock Server; view and group choice last for the preview lifetime. Terminal commands, Project details and creation are local simulation. The prototype sends no API, remote shell input or side effects.

## Icon-first revision

The desktop keeps the 246px Session column and 56px rail. Search opens on demand. The view and filter icons share the Sessions heading, and only an active search or filter shows the result count. Rows show the Session name, the selected marker or an Agent warning. Secondary metadata is available in the row’s hover description. Projects and Agents use the same label, actions and disclosure layout, and compact Web keeps 44px controls. This is a candidate UI revision of the [original prototype](https://github.com/BestNathan/nession/tree/3c12f0c49ca76824c460538a6723dd483e7d92d5/web-sidebar-5379).

## Walkthrough

1. Use the view icon and choose **By Project** to find Sessions on several Agents under Nession, then **By Agent** to find the two distinct devbox records.
2. Open the search icon and enter `nession devbox`. In Filters, choose Agent status → Offline. Compare results in all views. Clear search and filters. For an empty case, search `nonsense` and select Clear search and filters.
3. Collapse the current row's group or scroll it out of sight. Use **Current session** to locate it. Independently open Projects and Agents / locations. Click into a Project, then return to the same Terminal.
4. Collapse the Web rail and use Search. Select Compact Web 390 or 375 and open the Sessions drawer. Tab through it, close with Escape, and select a Session.

## Verification

The original pinned revision passed 52 local Chromium + Playwright checks at desktop 1180/1024 and explicit compact Web 390/375, plus a 960 px review viewport. Product boxes measured 1180×740, 1024×740, 390×844 and 375×812. The stage reached both edges with native horizontal scrolling, and a round trip restored the desktop layout. Checks covered cross-field search, same IDs across views, filter chips and empty recovery, saved group states, parent relationship visibility, section persistence, Project return, current-session focus, 56 px rail, modal keyboard containment and focus return. Desktop and compact screenshots were visually inspected against the prior corresponding Web fixture and reviewed against the pinned source. Fonts, selected-state treatment, compact trigger position and the simplified Terminal are visual approximations.

Reproduce by serving the branch with `python3 -m http.server` from its root, visiting `/web-sidebar-5379/` in Chromium and following the walkthrough. Production Acceptance is tracked in #5379.
