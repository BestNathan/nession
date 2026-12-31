# Progressive Capability Disclosure

> Upstream: [`VISION.md`](../../VISION.md) → [`PRINCIPLE.md`](../../PRINCIPLE.md) → [product model](product-model.md) → [information architecture](information-architecture.md)

Nession capabilities should **emerge in proportion to the user's current need**.

The Terminal is the current-work surface. It may expose small, contextual projections of a capability, but it should not become the place where the capability's complete information architecture is reproduced. Rich state, history, management, configuration, and full workflows belong in Workspace.

This document defines the canonical disclosure model shared by Web and App.

## Two independent dimensions

Capability **lifecycle** and capability **disclosure depth** are separate concepts.

Lifecycle answers whether a capability exists and matters:

```text
unavailable -> available -> relevant -> active
```

Disclosure depth answers how much of that capability Nession is currently showing:

```text
Dormant -> Peek -> Workspace
```

A capability may be `active` while nothing of it is shown, or it may be merely `relevant` but opened explicitly into a `Peek`. Do not collapse lifecycle state and presentation depth into one enum.

## Disclosure levels

### L0 — Dormant

No Session-level UI is shown.

The capability may still be available in Workspace or discoverable through an explicit capability entry, but it does not occupy the Terminal.

### L1 — Peek

A small Session-scoped contextual surface that answers:

> **What is happening here, and do I want to go deeper?**

**Nothing emerges on its own (owner decision, 2026-10-04).** There used to be a shallower depth beside the Peek — a *Signal*: a mostly read-only projection carrying the smallest identifying state, which Nession was meant to materialize by observation. It could not be **selected into** — choosing a capability opens its Peek, not a Signal — and it survived only as the residue on the way back out of a Peek, which the owner asked to remove. A capability now appears when the **user chooses it**, at its Peek. The smallest identifying state the Signal used to carry — Git's branch · worktree · change count, Claude Code's active/running state — is the first thing the Peek draws, not a separate level. Sensing is expressed by a sensed row leading the Context Capsule; the ambient Work Ring that used to share that job was removed on 2026-11-03 (#2663), and sensing is never expressed by a projection opening by itself.

Peek may contain a concise summary and one or two contextual interactions, but it must remain subordinate to the Terminal.

Typical constraints:

- summarize, do not replicate the full Workspace capability UI;
- prefer current-state information over long history;
- no large management forms;
- no permanent navigation tree;
- provide an explicit path into Workspace when deeper inspection is useful;
- preserve the Session, Workspace, location, and selected item when transitioning deeper.

### L2 — Workspace

Workspace is the capability's full contextual surface.

This is where richer information and management belongs:

- full resource lists;
- detailed state;
- history;
- configuration;
- multi-step workflows;
- capability-specific navigation;
- large diffs, graphs, inspectors, forms, and management operations.

Workspace is not a feature lobby. It is the high-density contextual layer for the current work.

On App, a capability's Workspace is a push hierarchy rather than a tab strip:
its root shows the current work, and resource collections, details and
inspectors are pushed under the one host header. The capability owns the stack
and what Back means at each depth; the shell owns the bar.

## TerminalCapsule relationship

The resting TerminalCapsule remains minimal.

```text
┌──────────────────────────────────────┐
│ [+]  Ask Nession…                [↑] │
└──────────────────────────────────────┘
```

The resting capsule must not grow one persistent chip per active capability.

The `+` affordance is the explicit entry for **peeking** at a capability from the Terminal. It is **not a launcher**: selecting an item never changes surface, and a capability whose only depth is a Workspace view is not listed at all (#1046 — see *What may appear* below). That supersedes the earlier reading of this sentence, which made `+` a fallback for *invoking* capabilities. `+` is still **not the only place capability state may ever be shown**.

Once the user has chosen a capability, Nession may materialize a temporary Peek adjacent to the capsule while keeping the resting capsule itself unchanged. The choice is the trigger — `+` is its explicit entry, and a sensed row is another way to the same choice.

> **An observation is expressed once (owner decision, 2026-10-03; #1347 SC-34;
> ambient form superseded 2026-11-03 by #2663).**
> The 2026-10-03 review measured one fact — "the pane is running Claude Code" —
> arriving three times: an auto-materialized Signal from the observed-command
> path, the Work Ring from the work sense, and the Context Capsule. A sensed
> observation has exactly **one** representation: the sensed row inside the
> Context Capsule. The Work Ring was removed by the owner on 2026-11-03 (#2663)
> — a foreground `claude`/`claude.exe` proves the CLI is open, not that a task
> is working — so nothing is drawn ambiently around the resting composer. The
> user's own step — tapping `+`, choosing a sensed row — is what opens a Peek.
> `earned contextual presence` alone opens nothing.

This refines the 2026-09-16 #748 decision:

- **still valid:** capability state must not become permanent resting-capsule chrome;
- **superseded:** the stronger claim that capability state may only exist inside the `+` expansion.

The stable rule is now:

> **No permanent capability chrome on the resting capsule. Contextual capability projections may emerge around it, then deepen into Workspace.**

Session **Activity** (#3804) is ambient Session state, not capability chrome:
its one presentation is the fixed glyph slot on the Session row. It never adds
a chip or spinner to the resting capsule, never auto-materializes a Peek, and
never becomes a second status dot for connectivity, lifecycle or attachment.

## Capability entry

The `+` expansion is a Nession capability entry, not an operating-system action menu.

Platform-native text actions such as copy/paste/selection should remain native platform behavior rather than being duplicated as first-class Nession capabilities.

The capability entry should show only capabilities that Nession owns or integrates, filtered by context, support, **and Terminal depth**.

It must not become a static catalog of everything installed.

Examples may include:

- Claude Code;
- Workspace context;
- Git;
- Terminal Keys;
- future debugging, database, Kubernetes, preview, process, or environment capabilities.

### What may appear, and what may not (#1046)

> **A capability is eligible for the capsule entry only if it contributes a useful Terminal-local Peek. Availability in Workspace is not enough.**

Eligibility is declared by the capability, beside the body that does the peeking, and there is **one role**:

| role | listed | why |
|---|---|---|
| **Peek** | yes | it can be reached from where the user already is |

A capability is listed when it contributes a Peek. There is no second, unlisted role any more: the Signal depth it belonged to is gone (2026-10-04), so nothing emerges by observation and nothing is offered for discovery that has nothing behind it.

> **The Accessory role retired on 2026-10-03 (#1347 SC-38).** It existed for
> Terminal Keys — a built-in with no Workspace view — and its distinguishing
> property ("no Workspace projection") is already expressed by the capability
> simply having no Workspace view binding. What the separate family cost was a
> second selection path, a second state story, and no way to be *sensed*, at
> exactly the moment the Context Capsule was being built to speak one
> protocol for every capability. Terminal Keys is a **Peek**: it is sensed by
> context on App (SC-37), and it opens at Peek from the ordinary list exactly as
> it does from a sensed row — one step, the same as any other capability.

The examples above are therefore a list of **capabilities**, not of entry items. Git, Terminal Keys and Claude Code are all listed.

**Claude Code is the one that moved, and it is worth keeping the reason.** It was Signal-only and unlisted — not because a Signal was worth less, but because the entry offers what can be *reached* from where the user already is, and at the time there was nothing behind it. `#1046` said what would return it: a real Peek. `#1120` gave it one, once the conversation capability made a second depth worth opening rather than a summary of a list the Workspace already drew better. So the entry did not change its rule; the capability changed its answer to it.

There is no path from selecting an entry to changing surface. Not "the control is hidden" — the entry cannot offer a capability that has no Terminal depth, so the branch does not exist.

A capability with a Workspace view and nothing else stays reachable through Workspace navigation, which is where it belongs.

## Capability projection contract

Conceptually, a capability contributes one semantic capability and multiple projections.

```ts
type CapabilitySurface = "terminal" | "workspace"
type DisclosureDepth = "peek" | "workspace"

interface CapabilityProjection {
  capabilityId: string
  lifecycle: "available" | "relevant" | "active"
  depth: DisclosureDepth
  contextRef: CapabilityContextRef
}

interface CapabilityContextRef {
  workspaceId?: string
  locationId?: string
  sessionId?: string
  resourceId?: string
  focus?: string
}
```

This is illustrative, not a required implementation API.

The product contract is:

- the capability provider owns semantic state;
- Nession owns when and where projections appear;
- a Terminal projection is intentionally shallower than a Workspace projection;
- transitions preserve context instead of asking the user to reselect the same repo, worktree, file, task, or Session;
- Web and App may render different densities while preserving the same meaning.

## Terminal References discovery and disclosure (#4877, #5828)

Terminal References replace direct click/tap-to-open links (#3187) with a
discovery-first, capability-contributed model that keeps Terminal calm and
preserves PTY mouse reporting:

- **Resting surface:** zero persistent badges, chips, or ambient launchers.
- **Verified discovery (#5828):** only explicit `file://` URIs and OSC 8
  hyperlinks are immediately confirmed. Every other filesystem path candidate —
  including absolute POSIX/Windows paths such as `/api/v1/sessions`,
  `/v2/manifests`, `/mcp`, and `/ws` — must pass cached existence verification
  in the active Session's coordinate-unified filesystem space before being
  highlighted or offered in the Picker.
- **Web entry:** passive pointer hover on a discovered span immediately
  (`0ms`) renders a pure visual, `pointer-events-none` range highlight across
  every physical row covered by the matched span (including multi-line wrapped
  URLs/paths, CJK rows, tmux/TUI wraps up to 8 rows, and location suffixes,
  #5793/#5828), then after `300ms` opens the Nession-owned Picker listing
  **all** eligible matching capabilities (including a single match — never
  auto-skipping). The Hover Popover anchors to the matched span's union
  bounding box (never occluding wrapped link text), measures its actual rendered
  size for tight attachment and reflow on `picker -> view`, and respects the
  bottom Context Capsule safe-area inset. The highlight stays visible while the
  Picker or pinned Reference View is open and clears immediately on unpinned
  leave, dismiss, Escape, scroll, resize, or buffer invalidation. Direct click,
  double-click, or drag on terminal text never navigates.
- **File vs Directory semantics (#5828):** verified filesystem matches
  explicitly distinguish `File` and `Directory` with distinct icons, labels,
  previews, and actions (code snippet + `Open file` at `:line:col` for files;
  cached child-entry summary + `Open folder` navigating `FileBrowser` for
  directories).
- **Unified Web & App entry:** existing Context Capsule `+ → References` Peek
  reads the same Session-scoped `SessionReferenceStore`, listing `Visible` then
  bounded `Recent` deduplicated references (`List → Picker → View`). App never
  takes over Terminal tap or long-press gestures.
- **Ownership boundary:** `@nession/file-linkify` owns standalone lexical file
  & directory recognition and coordinate-unified resolution. Nession owns
  anchor/popover/Peek chrome, capability selector, Back, close, Escape,
  ErrorBoundary, lazy `resolve()`, and action validation. Contributing
  capabilities own local view content and explicit actions (Files exact
  source/line/column or directory focus; URL allowlisted `http`/`https`; Claude
  Code configuration scope & section, environment **key names only**).
- **Deepening:** no automatic Workspace navigation; explicit actions carry the
  selected resource/kind/location context into Workspace (`CapabilityFocus`).

## Context-preserving deepening

Moving from Peek to Workspace is not generic navigation to a feature homepage.

The transition must carry the context that caused the capability to emerge.

Example:

```text
Session
  repo = nession
  worktree = capsule
  branch = feature/capsule
  capability = git
  focus = changes
```

Then:

```text
Git Peek
    ↓ Open in Workspace
Workspace / Git
  repo = nession
  worktree = capsule
  focus = changes
```

If the user selects a specific changed file in Peek, Workspace should open directly at that file's diff rather than returning to a generic Git landing page.

## Reference flow: Git

Git is the first complete reference example for this model.

### 1. Dormant

The user is working in Terminal. Git is available, but nothing about it currently needs attention.

```text
Terminal

$ cargo test
...

┌──────────────────────────────────────┐
│ [+]  Ask Nession…                [↑] │
└──────────────────────────────────────┘
```

### 2. Capability entry

The user taps `+` and chooses Git. Git may already lead the list when the work sense has something to say about it, but the choice is the user's either way.

```text
Nession capabilities

Claude Code
Workspace
Git
Terminal Keys
```

Selecting Git does not open a full Git client inside the Terminal.

### 3. Git Peek

Choosing Git opens its Peek. The smallest identifying state — branch, worktree, change count — is the first thing it draws, answering the immediate question without stealing the work surface.

```text
┌─ Git ────────────────────────────────┐
│ feature/capsule                      │
│ worktree: capsule                    │
│                                      │
│ 3 changed                            │
│ 1 staged · 2 unstaged                │
│ ↑2 ↓0                                │
│                                      │
│ M TerminalCapsule.tsx                │
│ M useCapsuleState.ts                 │
│ A GitProjection.tsx                  │
│                                      │
│                     Open Workspace → │
└──────────────────────────────────────┘
```

Peek may show a short changed-file summary because those files explain the current state. It should not render a full diff, commit graph, branch manager, or history browser.

### 4. Git Workspace

`Open Workspace` deepens into the same capability with preserved context.

```text
Workspace / Git

┌──────────────┬──────────────────────────────┐
│ Changes      │ TerminalCapsule.tsx          │
│ History      │                              │
│ Branches     │ diff --git ...               │
│ Worktrees    │ - previous line              │
│              │ + current line               │
│              │                              │
└──────────────┴──────────────────────────────┘

feature/capsule · worktree: capsule · ↑2 ↓0
```

Workspace may now expose:

- repository status;
- complete changed-file list;
- file diff;
- staging/unstaging;
- commit authoring;
- commit history;
- branches;
- worktrees;
- ahead/behind;
- conflict state;
- capability-specific search/filtering.

The exact Git information architecture may evolve independently, but the Terminal-to-Workspace depth boundary must remain.

## Reference flow: Environment (#4711)

Environment follows the same Peek-to-Workspace boundary with a Session-owned
state:

```text
+ → Environment Peek
      observed status · ordered profiles · source-changed markers
      applied revision · managed-key count · bounded applied-key summary
      Reapply (outdated / recoverable error) · View all variables · Manage binding
        ↓
Workspace / Environment
      applied variables (Agent observation) + ordered binding editor
      latest-source preview is labeled separately from applied content
```

The Peek answers “what is this Session actually running, and does it need
attention?”; the Workspace owns the full variable list and binding management.
Source freshness (“update available”) is not runtime convergence, and a value
is shown only when the Agent's explicit allowlist permits that key.

## Web and App

The semantic progression is shared:

```text
Dormant -> Peek -> Workspace
```

Presentation differs by experience.

### App

- Peek should remain compact and thumb-friendly.
- Peek may use a floating glass surface above the capsule.
- `Open Workspace` should enter the App's Workspace side of the `Sessions ← Terminal → Workspace` spatial model.
- Back/dismiss returns to the same Session and Terminal position.

### Web

- Peek may use slightly higher information density.
- A Peek may show several changed files where App shows only counts.
- `Open Workspace` switches the current-work surface into Workspace while preserving Session identity.
- The full Git capability may use a master/detail layout inside Workspace.

Do not fork capability semantics by viewport.

## Terminal-local capability exception

Not every capability needs a Workspace projection.

Terminal Keys is a Terminal-local capability.

```text
Terminal Keys
  terminal: context-sensed Peek (App/touch)
  workspace: none
```

Its full useful interaction is already local to Terminal.

On touch devices, Terminal Keys keeps direct keys, directional keys and one-shot
modifiers visible at once; a selected modifier combines with the next key into
one atomic chord (#2710):

```text
┌─ Terminal Keys ─────────────────────────────┐
│ ⌃C   ⌃R   ⌃L          common shortcuts      │
│ Esc  Tab  Space  Enter  Del                 │
│ Ctrl Alt  ⇧                ←  ↑  ↓  →        │
└─────────────────────────────────────────────┘
     one-shot modifiers       directional
```

Opening Terminal Keys does not replace the intent composer and does not imply a Workspace transition. Quick Commands is the second view of the same upper slot; it adds no composer mode and no second command store.

## Anti-patterns

- Rendering full Git diff/history/branch management inside the Terminal capsule.
- Treating `+` as an app launcher containing every installed feature.
- Duplicating native copy/paste/selection actions as Nession capabilities.
- Showing action buttons before showing the state that makes those actions meaningful.
- Navigating from Git Peek to a generic Workspace homepage and losing repo/worktree/file context.
- Giving Web and App different lifecycle or disclosure semantics.
- Automatically opening Workspace merely because a capability becomes relevant.
- Treating Peek as permanent chrome.

## Design review checklist

For every capability integration, ask:

- What is the smallest identifying state the Peek must show?
- What additional information makes a useful Peek?
- What information/actions are explicitly too rich for Terminal and therefore belong in Workspace?
- What exact context is preserved when deepening?
- Can the user return to the same Session without rebuilding context?
- Does the capability support Terminal, Workspace, or both?
- Does the resting capsule remain unchanged?
- Is the capability entry contextual rather than exhaustive?
