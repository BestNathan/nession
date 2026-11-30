# Session parent association — Requirement #4729

Interactive prototype for the **optional Session relationship mode** in the
existing Session list: a flat default with a small declared-parent hint, and a
local tree view keyed by the exact parent incarnation.

- Requirement: <https://github.com/BestNathan/nession/issues/4729>
- Artifact: [`index.html`](./index.html) (standalone; open through the shared
  prototype frame)
- Decision this mock supports: **Required before production UI implementation**
  (Issue § Prototype — flat/tree switch, collapse and search on narrow
  viewports, orphan handling and return-to-flat selection)
- Status of this revision: source authored; mock smoke and real Chromium
  interaction recorded below. Pages publication is verified after the
  `prototype` branch push (see §Publication).

## The question

Can a Session's declared parent be visible without turning ordinary navigation
into an Agent/relationship tree, and can an optional relationship mode group
cross-Agent descendants by the **exact** parent incarnation while keeping
search, selection and missing-parent children intact?

The mock settles these behaviors:

1. The ordinary list stays flat and time-grouped. Only rows with a declared
   parent gain one small secondary line (`Started from …`); independent rows
   are unchanged.
2. The relationship switch lives in the existing list header — not in global
   navigation, not as a second Session surface. Rows are grouped by actual
   parent, with expand/collapse at every level.
3. A child attaches only when **both** `session_id` and `instance_id` match a
   visible row. A missing reference and a same-name replacement both stay
   visible and are labelled unavailable; neither is inferred or substituted.
4. Search never hides a matching descendant behind a collapsed parent. A
   matching child whose parent is filtered out stays visible as a root with a
   “Parent outside this view” hint instead of being re-parented.
5. Flat ↔ relationship switching preserves the selected Session. Cyclic input
   is broken into roots instead of looping; a defensive render path keeps every
   visible row reachable.
6. Web keeps the Sidebar + active work surface composition; App uses its own
   Sessions layer with one header and bottom navigation. The switch changes the
   actual composition, not only the frame width.

## Scenario walkthrough

| Step | Product observation |
|---|---|
| Initial | Flat, time-grouped list. `coordinator`, `developer` and `orphan-report` show association lines; independent rows do not. |
| Relationship | `coordinator` → `developer` → `reviewer` (three levels, two Agents). `docs` is a sibling under `coordinator`; `api` under `developer`. |
| Collapse + search | Collapse `developer`, then search `reviewer`: the matching grandchild is shown under its expanded path. |
| Selection round-trip | Select `reviewer`, clear search, switch to Flat: the same row remains selected and the active work surface still names it. |
| Missing parent | `orphan-report` stays visible in both modes with “Parent unavailable”. |
| Same-name replacement | `successor` declares `win-agent:orphan-report` at an old instance; the current `orphan-report` row has a different instance, so no link is drawn. |
| Cycle fixture | Reviewer fixture adds `alpha` ↔ `beta`; both remain visible as roots, no infinite nesting. |
| App | At 390/375 the Sessions layer keeps the same list behavior; Terminal/Workspace tabs demonstrate the App composition and the selected Session survives tab changes. |

## Viewport and geometry evidence

Measured in Chromium through the Playwright browser, not inferred from source:

| Selection | Product content | Mode | Result |
|---|---|---|---|
| Web 1180 | 1180 × 760 CSS px | Web (sidebar + active work surface) | 1:1, no transform |
| Web 1024 | 1024 × 760 | Web | 1:1 |
| App 390 | 390 × 760 | App (one header + bottom tabs) | 1:1 |
| App 375 | 375 × 760 | App | 1:1 |
| Web 1180 again | 1180 × 760 | Web | composition restored after App |

At a 960 px reviewer browser with Web 1180 selected, the stage measured
`clientWidth 881`, `scrollWidth 1218`; scrolling reached `scrollLeft 0` and
`337` (the maximum), so both product edges were reachable and the device stayed
1180 CSS px. Real browser checks ran through a locally served copy with
Chromium; the page reported no console errors.

Deterministic interaction results (Chromium, headless): flat → tree shows 8
rows; collapsing `developer` hides its descendants; searching `reviewer`
re-exposes the matching grandchild with one context hint; selecting it and
switching back to flat preserves `aria-current` and the active work surface;
`orphan-report` shows “Parent unavailable”, `successor` shows “Parent instance
replaced” and never links to the same-name current row; keyboard Enter toggles
an expander; the cycle fixture keeps the page responsive with both cyclic rows
visible as roots and no console errors. App 390 repeats the search/selection
flow, the Terminal tab names the selected Session, Back returns to the
Sessions layer, and the Tree choice survives the tab round trip.

## Fidelity

- **Visual baseline:** current `Sidebar`, `SessionList`, `SessionItem` and the
  pinned generated token snapshot used by the #3075 rail prototype
  (`--nession-*` semantic values approximated in `styles.css`). Typography,
  row anatomy, sidebar width and control grammar follow that snapshot.
- **Approximation / divergence:** standalone HTML, not production React or
  shadcn markup. The compact relationship toggle and the parent hint are a
  candidate design, not shipped IA. Density, exact focus rings and scrollbar
  treatment may differ from the real build.
- **Mocked:** all Sessions, Agents, instance ids, ordering, search, parent
  resolution and terminal copy. Nothing is fetched, persisted or executed; no
  Server, Agent, tmux server, MCP host or profile is contacted.
- **Non-goals:** production list code, create-with-parent UI, ENV injection,
  persistence/recovery, API contracts and Acceptance evidence. Those remain in
  the Requirement and its trusted Cases.

## Checks

Static (from this directory):

```bash
node --check app.js
# all referenced relative assets exist
test -f ../prototype-frame-2758/frame.css && test -f ../prototype-frame-2758/frame.js
```

Browser walkthrough (Playwright, Chromium): desktop Web 1180 and 1024, narrow
App 390 and 375; flat → relationship → expand/collapse → search grandchild →
select → flat; keyboard activation of a row expander; cycle fixture; console
errors. Results are recorded here and in the Issue's prototype note.

## Publication

The prototype is committed on the shared `prototype` branch under
`session-parent-4729/`. The preview is
<https://bestnathan.github.io/nession/prototypes/session-parent-4729/index.html>;
the exact published source SHA and `prototypes/manifest.json` readback are
recorded after publication. Until then the preview is **unverified**, and this
README/source is the artifact.

## Limitations

This mock does not prove the runtime association, Agent-owned persistence,
reserved ENV, incarnation fencing or browser Acceptance. Those are verified by
the Requirement's Cases and Gates, not by a prototype.
