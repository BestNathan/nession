# Web Frontend Architecture

Final module map and rules after the layering migration (#649 / #655).
Product design truth lives in [`docs/design/`](../design/README.md); this
document describes how the code is organised and where new code goes.

## Architecture vocabulary

The model answers **what a module means in Nession**, not how it is built
(#801). It is the design system's own vocabulary — Product Model, Pattern,
Experience, Capability — expressed as directories, so that product semantics,
the design system, the source layout and the lint gate all use one language.

| Layer | Answers | Owns | Physical home |
|---|---|---|---|
| **app** | How does Nession compose its experience? | shell, composition root, bootstrap/router/auth, chrome, and the per-experience composition (`app/experiences/{web,app}/`) | `app/` |
| **product** | What is a Nession product concept? | Session, Terminal, Workspace, Agent, and the **Product Patterns** the design system names | `product/<concept>/` |
| **capabilities** | What can be discovered, activated or contributed? | Files, Env, Commands, Claude Code, Git… as vertical slices (`Plugin.ts`, `types.ts`, `components/`, `contribution.tsx`) | `capabilities/<name>/` |
| **platform** | How does the machinery work? | transport, runtime, attach, persistence, contract resolution — and framework-level code with no product semantics (the Explorer file-tree framework, the Server plugin, `protocol/`, the pull/refresh lifecycle `refresh/`) | `platform/<domain>/` |
| **shared** | What is generic and product-agnostic? | generic hooks, pure helpers, the markdown pipeline | `shared/` |
| **components/ui** | What is a generic UI primitive? | shadcn primitives and wrappers — never Nession semantics | `components/ui/` |

**"Capability" means one thing here: the Product Capability** — discoverable,
activatable, with a presence state, met by a user in the UI (Files, Env,
Commands, Claude Code). The wire-protocol adapters on `WebSocketService` used to
be called `CapabilityPlugin` too; they are now `TransportPlugin`
(`platform/socket/types.ts`), because they have no presence, are never
activated, and are invisible to the user. Any sentence where "capability" could
mean either is a sentence to rewrite.

### Dependency direction

```text
app  ──────────────▶ product | capabilities | platform | extensions | shared | components/ui
product  ──────────▶ capabilities | platform | extensions | shared | components/ui
capabilities  ─────▶ platform | shared | components/ui
platform  ──────────▶ shared | components/ui
shared  ───────────▶ components/ui
components/ui  ────▶ —
```

`product → capabilities` is **one-way**, and that is measured rather than
assumed. Six real value imports go that way — the Terminal capsule surfaces the
quick-command capability, the Session attach dialog offers env files — and none
come back. PRINCIPLE #3 is what says the direction is right: "capabilities
should naturally gain presence when they become relevant to the current
context" describes a capability appearing *inside* a product context, not a
product appearing inside a capability. If a capability ever needs a Product
Pattern, that is the same decision `extensions ↔ capabilities` already records,
and it should be made then rather than pre-granted here.

Same-layer imports are allowed; anything against the arrows above is a reverse
import and a lint error (`nession/no-reverse-imports`,
`web/eslint-plugin-nession/rules/no-reverse-imports.js`).

Two constraints that are *not* expressible as a direction and stay prose:
PRINCIPLE #5 — a capability may contribute views and state but must not define
global structure, so `capabilities/*` reaches the shell only through a
contribution contract (`app/workspace/capabilities.ts` +
`viewBindings.ts`), never by importing `app/` internals. And `platform/terminal-runtime`
and `platform/protocol` are React-free; that is a property of the module, not of
`platform`, and the layer rule cannot enforce either.

### Current layout → target owner

The vocabulary above is the target. This table is the migration state, and it is
the honest answer to "where does this go today" until the row moves.

| Today | Target owner | Phase |
|---|---|---|
| `app/` shell, composition, chrome | `app/` | — (stays) |
| `app/experiences/app/` — App experience: spatial shell, gestures, page index | **done** | 2 |
| `app/experiences/web/` — Web experience: the frame, list column vs overlay | **done** | 2 |
| `app/workspace/` | `app/` | 2 |
| `app/patterns/` — canonical patterns | `product/<concept>/patterns/` | **done** | 3 |
| `app/patterns/` — app chrome (`SidebarAgentsEntry`, `AppToolHeader`, …) | `app/` chrome | **done** | 3 |
| `product/session/` — the Session concept (model, state, UI, hooks) | **done** | 3 |
| `product/agent/` — the Agent concept | **done** | 3 |
| `product/terminal/` — the Terminal concept, incl. the capsule subsystem | **done** | 3 |
| `product/capability/` — the generic capability lifecycle (discovery, presence, registry, model, facts) | **done** | 4 |
| `capabilities/{files,env,claude-code}/` — the three contributable capabilities | **done** | 4 |
| `platform/server/` — the Server transport plugin + its menu | **done** | 3 |
| `platform/explorer/` — the file-tree framework | **done** | 5 |
| `app/workspace/views/claudeCodeView.tsx` — the Claude Code view binding | **done** | 4 |
| `extensions/claude-code/` — the retired UI-section registration | **deleted** | 4 |
| `app/workspace/views/` — the other four Web/App layouts | **split into the experiences** — `experiences/{web,app}/workspaceViews.tsx` | **done (finishes 2)** |
| `app/workspace/AppToolScroll.tsx` — App scroll chrome | `app/experiences/app/AppToolScroll.tsx` | **done (finishes 2)** |
| `core/terminal-runtime/` — the React-free terminal runtime | `platform/terminal-runtime/` | **done** | 5 |
| `runtime/` — SessionRuntime + the attach machinery | `platform/{session-runtime,attach}/` | **done** | 5 |
| `services/` — the WS client + attach prefs/profile | `platform/{socket,attach}/` | **done** | 5 |
| `atoms/` — the state cluster | `product/{session,agent}/state`, `platform/attach/state` | **done** | 5 |
| `lib/` — generic (`utils`, `format`, `encoding`, `errorHelpers`, `languageId`, `clipboard`, `addressSelection`) | `shared/lib/` | **done** | 5 |
| `lib/` — owner-specific (`auth`, `hashRouterUrl`, `envParser`, `languageIdToCodeMirror`, `resolveAutoP2pUrl`) | that owner | **done** | 5 |
| `markdown/` | `shared/markdown/` (the rule already classified it `shared`) | **done** | 5 |
| `components/ui/`, `shared/`, `test/` | unchanged | — |

### How the migration was allowed to proceed

Kept as a record because the decision was not obvious and the next layout change
will face the same shape.

An extraction is only possible while the module it needs has already moved, and
`product → features` was forbidden. So a pattern could not be lifted out of its
feature on its own: the Session patterns need the Session model, and moving them
alone would leave each one importing the place it just left.

Two ways out, taken in this order:

1. **Move the concept whole**, which `product/session` did — all 26 files at once,
   granular but honest, the rule never loosening.
2. **Allow it temporarily**, which became necessary the first time an
   already-moved concept was needed by one that had not moved: `features/agents`
   imports the Session concept, so the moment `sessions` became
   `product/session`, `agents` was reaching up out of a layer below it.

The allowance opened exactly one pair of directions (`features ↔ product`, later
`↔ capabilities`), so everything else about `features` stayed enforced —
`components/ui → features` remained an error, and so did `shared → features`.

**It is gone now.** `features/` is empty and deleted, so `MIGRATION_FROM` /
`MIGRATION_INTO` were removed in the same change that emptied it, and the layers
are related by the table alone. A rule that protects nothing is worse than no
rule: it reads as coverage.

Two other rules decide the ambiguous cases, both from #801's principles:

- **State follows ownership, not state-management technology.** "It is a Jotai
  atom" is not an architectural boundary; a Session atom belongs to the Session
  owner.
- **A helper that can name its owner does not belong in generic `lib/`.** If the
  answer to "which product / capability / platform owner is this?" is anything
  other than "none", it goes there.

### Naming collisions found while surveying (unresolved)

- ~~Two different components are both called `ConnectionStatus`.~~
  **Resolved.** The canonical pattern — the three independent dimensions of
  `patterns/connection-status.md` (Agent / Workspace Location connectivity,
  Session lifecycle, this-client attachment) — is now
  `product/session/patterns/ConnectionStatus.tsx`. The other one was a
  single-dimension badge whose only consumer is `LoginPage`; it is now
  `app/LoginConnectionBadge.tsx` and sits next to that consumer, being
  single-consumer UI rather than a pattern.

- **`SessionHeader` is `app` chrome, not a Product Pattern — and the layer gate
  is what settled it.** It was moved to `product/session/patterns/` with the
  other canonical patterns and
  `nession/no-reverse-imports` rejected it: `product` may not import `app`, and
  `SessionHeader` imports `shellIconButtonClass` from `app/shellStyles.ts`. That
  turns out to be the correct reading rather than an obstacle — `shellStyles` is
  *"session-first shell chrome — token vars only"* and 4 of its 5 consumers are
  `app` chrome; `SessionHeader` was the only product-layer file reaching for it.
  `patterns/session-header.md`'s own contract agrees, describing it as
  inheriting *chrome band rules*. So the design system's pattern list and the
  code's layer model genuinely differ here, and the layer model wins: a pattern
  whose styling vocabulary is shell chrome lives in the shell. Recorded because
  the next `patterns/` move will meet the same question.
- **Resolved:** the generic capability lifecycle (`discovery` / `presence` /
  `registry` / `model` / `facts`) used to sit at `features/capabilities/` while
  appearing in neither module map. It was never a feature — it is the model every
  capability is described by — and it now lives at `product/capability/`, which
  is also why it is singular: it is the capability *model*, not a capability.
- **Decided: `Server` and `Explorer` are `platform/`.** Neither was placed by
  #801, and the reasoning is worth keeping because both were tempting to file
  somewhere they do not belong.
  - *Server* is the thing you connect **to** — the same family as socket and
    attach — and it is not a contextual capability: you do not "activate
    Server". The Product Model's concepts (Workspace, Workspace Location,
    Session, Terminal, Agent) do not include it, which is the signal that it is
    machinery rather than meaning.
  - *Explorer* is a file-tree framework carrying no Nession product semantics.
    Not `product` (no product meaning), not `capabilities` (nothing to discover
    or activate), not `shared` (#801 scopes shared to hooks + lib), and — the
    tempting one — **not** `capabilities/files/explorer`. Burying it there
    would have made the next capability that wants a tree violate the rule that
    capabilities reach each other only through public contracts. A reusable
    framework in one capability's internals creates the next violation.

  Widening `platform` to admit a UI framework is deliberate: #801's §7
  convergence list says where `platform` will *come from*, not the whole of what
  it may hold, and "React-free" is a property of `platform/terminal-runtime` rather
  than a precondition for the layer.
- **`product → extensions` is a real edge, not a leak.** Moving `AgentDetail`
  into `product/agent/` surfaced it: the pattern renders the `agent-detail`
  slot through the registry. That is PRINCIPLE #5 working — Nession owns the
  structure, the contribution fills a hole in it — so the registry is treated as
  a contract the product layer may call, distinct from reaching into a
  capability's internals. Phase 4 kept the distinction: the registry is the
  generic mechanism, a capability's contribution is a separate thing that now
  lives with its capability (see `extensions/` below).

### `extensions/` — a mechanism with no content

`extensions/` now holds only `registry.ts` and `types.ts`: the generic slot
mechanism. It sits outside the ladder as a rung of its own, so that
`extensions → capabilities` is allowed while `platform → extensions` stays
forbidden.

Its one registered extension, `extensions/claude-code/`, was **deleted** in
Phase 4. It declared `slots: {}` and contributed nothing: the 2026-09-06
claude-code-workspace spec removed its AgentDetail section and its
terminal-header tab, moving Claude Code to a Workspace tool, and the empty
registration outlived the removal. A directory that exists to register an
extension which contributes nothing is the same failure as a rule that protects
nothing — it reads as coverage. Nothing was lost: `renderSlot` returned `[]`
before the deletion and returns `[]` after.

**The mechanism itself stays.** `docs/design/design-system/patterns/agent-detail.md`
sanctions it — "Extensions may contribute diagnostic data or actions for this
detail view" — so it is a designed extension point that currently has no
contributor, which is a different thing from a dead one. That also means Phase 4
did *not* absorb `extensions/` into `capabilities/*/contribution.ts` as this
document previously predicted: the slot registry is a generic mechanism, not a
capability's contribution, and the two are not the same thing. Where the
registry ends up is still open — it is framework-level code with no product
semantics, which is the `platform` definition, but its slot props name `Agent`,
a Product Model concept, so the move is not free and is not made here.

Claude Code's own contribution — its presence state and its Workspace view —
does live with the capability, at `capabilities/claude-code/contribution.tsx`.

### Terminal Reference discovery (#4877, #5793, #5828)

- **`web/packages/file-linkify/` (`@nession/file-linkify`)**: standalone,
  zero-dependency, React-free, DOM-free, xterm-free file & directory link
  recognition and resolution package modeled after `linkify-it`. Owns the
  pluggable rule engine (`FileLinkifier`, `registerRule()`/`addExtension()`),
  structured trace/quoted/flag/Windows/CJK/directory/space-fallback extractors,
  `displayWidthOf()` East Asian column width calculation, lexical noise
  filtering, and the coordinate-unified `resolveFileLink()` resolver (`fsRoot`
  inference unifying Agent root-relative CWD with absolute `workspaceRoot`,
  `worktreeRoot`/`.git`, `homeDir`, macOS `/tmp`↔`/private/tmp` &
  `/var`↔`/private/var` aliases, `git diff` `a/`/`b/` stripping, bounded
  package/crate prefix fallback, `#3414` root isolation, and first-class
  `entryKind: 'file' | 'directory'` classification).
- **`platform/terminal-runtime/`**: React-free, business-neutral
  `TerminalContentObserver` (100ms batching, 4ms cooperative slice budget,
  16KiB logical-line cap, visible-first scanning, stable `logicalLineId` and
  `revision`, buffer-generation invalidation, bounded `readLogicalRange` /
  `readLogicalWindow`, and `spanClientRects` projection), passive `hitTestPoint`
  and per-row `spanClientRects` in `XtermMetrics.ts`/`XtermEmulator.ts`
  (carrying single-row `displayWidth` and skipping empty wide-char wrap
  padding cells without synthetic spaces), and passive OSC 8 parser observation
  accepting both `http(s)://` and `file://` with overlap replacement,
  text-overwrite eviction, and resize/clear/CSI `2J`/`3J` invalidation while
  keeping xterm's default `linkHandler.activate` disabled.
- **`product/terminal/reference/`**: canonical React-free, DOM-free,
  linear-time `parser/` subsystem (`osc8Detector`, `linkify-it` strict
  `uriDetector` + plain `file:///` decoder, thin adapters delegating
  `localPathDetector`/`linkSuffixParser`/`pathNormalize`/`fileUri` to
  `@nession/file-linkify`, bounded display-width-aware TUI/tmux hard-wrap
  `wrapStitcher` supporting up to 8 rows / 16 KiB with col-0/hanging/bullet
  indent tolerance and narrow inner wrap widths, and tier-first
  `arbitrateCandidates`). `product/terminal/workspaceFileLinks.ts` delegates to
  `parser/` so no duplicate file-path regex remains. `TerminalReferenceRegistry`
  (namespaced view IDs, zero core Claude/Git special cases),
  `VerificationScheduler` (dedup, concurrency <= 2, TTLs, cancellation,
  replay-cache-only guard), `SessionReferenceStore` (scoped, bounded 200/30min,
  revision eviction on line overwrites, stitched superseding of truncated
  single-row fragments, cached Capsule snapshot, no-op emit suppression),
  `TerminalReferenceEngine` (fault-isolated, neighbor-window streaming stitch
  scanning with window-signature `hitTest` caching and union `anchorRect`),
  `ReferencePresentationController` (0ms hover highlight + 300ms Picker),
  built-in `url` contribution (`http`/`https` allowlist), deterministic `#4899`
  issue fixture factory (no live GitHub provider), and shared host UI
  (`TerminalReferenceHighlightOverlay`, `ReferencePicker` with File vs
  Directory icons/badges, `ReferenceViewHost`, `ReferenceErrorBoundary`,
  `TerminalReferenceHoverPopover` with `useLayoutEffect`+`ResizeObserver`
  measured placement and bottom Capsule clearance, `TerminalReferencesPeek`).
- **`capabilities/{files,claude-code}/`**: peer contributions exported via
  capability `index.ts`. `filesReferenceContribution` gates **all** non-explicit
  path candidates — including absolute POSIX/Windows paths like
  `/api/v1/sessions`, `/v2/manifests`, `/mcp`, `/ws` — through
  `VerificationScheduler` with a bounded per-scope positive/negative `listDir`
  and `getCwd` cache (zero network calls on replay). Only explicit `file://`
  URIs and OSC 8 `file://` hyperlinks publish immediately.
  `capabilities/files/model/terminalFileReference.ts` delegates to
  `@nession/file-linkify`'s `resolveFileLink()`. `FilesReferenceView` and
  Web/App focus handoffs (`useFilesWebFocusHandoff`, `FilesWebLayout`,
  `useExplorerFileBrowser`, `useAppFilesFocusHandoff`) support both files
  (snippet preview + `Open file` at `:line:col`) and directories (cached child
  entry summary + `Open folder` navigating `FileBrowser` without error).
  Claude Code exposes configuration scope/section previews (env **key names
  only**) and deep-links into `Configuration` + file + focused section on both
  Web and App.
- **`app/`**: `useTerminalReferenceRuntime` composes one Session-scoped
  runtime (passing Project `workspaceRoot` when bound and forwarding
  `entryKind`) shared by `TerminalViewport` (passive Web hover +
  `pointer-events-none` `TerminalReferenceHighlightOverlay`) and Capsule
  `+ -> References` Peek (`referencesProjection.tsx`). Direct click/tap link
  navigation is removed from `TerminalViewport`.

`shared/markdown/` is `shared` — and that is now structural rather than a table
entry. Its consumers are `capabilities/files` *and* `languageId`, and a `shared`
module importing it pins it to the bottom rung, so Phase 5 moved it inside the
layer it was already classified as. The `markdown ↔ languageId` cycle is
deliberate — both files document it; general language detection needs markdown's
ranked signals, and markdown cannot host the general extension/basename tables
without importing them back. It is now genuinely intra-layer
(`shared/markdown` ↔ `shared/lib`), so the rule permits it by construction.

`shared/lib/` holds what is left of `lib/`: the generic helpers every layer may
use. The owner-specific modules could not stay — a module under `shared/` may
import nothing, so each was unmovable until it moved to the layer that consumes
it. `addressSelection` is the one that stayed, and by the same test: its consumer
is `shared/hooks/useAddressPlan`, and `shared` cannot reach `platform`.

> Every directory under `web/src/` is either mapped in the rule's
> `LEGACY_TO_LAYER` or listed in `NON_LAYER_DIRS` with a reason, and a fixture
> asserts that against the real directory listing. An unclassified directory
> resolves to `unknown`, which the rule skips — so it would look covered while
> going unchecked in both directions (#793).

### Module map

```text
src/
├── App.tsx                 # auth gate → Shell (authenticated) or LoginPage
├── main.tsx                # entry, initExtensions(), toaster
├── types.ts                # shared root type barrel
├── app/                    # app layer — shell (see app/public.ts)
│   ├── Shell/ShellMain/ShellDialogs.tsx  # the shell and its regions
│   ├── Sidebar/SidebarFooter/TerminalRegion/WorkspaceRegion.tsx
│   ├── SessionDrawer.tsx, TerminalWell.tsx, shellStyles.ts
│   ├── useShellState.ts     # shell state composer
│   ├── patterns/            # shell chrome: SessionHeader, SessionListHeader,
│   │                        #   SidebarAgentsEntry, AppToolHeader, AppBackButton, …
│   │                        #   NOTE: the name is now wider than its contents —
│   │                        #   every Product Pattern moved to product/*/patterns/,
│   │                        #   so this holds chrome only. A rename to `chrome/`
│   │                        #   is available and deliberately not taken here.
│   ├── experiences/         # per-experience composition
│   │   ├── web/             #   WebLayout + workspaceViews
│   │   └── app/             #   spatial shell, gestures, AppToolScroll, AppSessionsSurface,
│   │                        #   workspaceViews
│   ├── workspace/           # WorkspaceShell, capabilities.ts, viewBindings.ts,
│   │                        #   workspaceContext.ts, presentation.ts
│   ├── fixture/             # deterministic screens for /fixture visual tests
│   ├── useAppConnection.ts / useDashboard.ts / useDashboardFilter.ts /
│   │   useDashboardModals.ts / useRealtimeUpdates.ts /
│   │   useVisibilityReconnect.ts / useDeepLinkRestore.ts /
│   │   use{AttachFlow,DeepLink,MobileNav}.ts
│   └── LoginPage.tsx
├── product/                 # Nession product concepts + their Product Patterns
│   ├── session/             # the Session concept: model, state/, UI, hooks
│   │                        #   state/    = identity, the attach choice, route, dialog
│   │                        #   patterns/ = SessionItem, SessionList, ConnectionStatus
│   ├── agent/               # the Agent concept
│   │                        #   state/    = the browser-latency probe, keyed by agent
│   │                        #   patterns/ = AgentContext, AgentDetail
│   ├── terminal/            # the Terminal concept, incl. capsule/ and state/
│   │                        #   patterns/ = TerminalSurface
│   └── capability/          # the generic capability model (singular: the model,
│                            #   not a capability): discovery, presence, registry, facts
├── capabilities/            # discoverable / activatable capabilities, vertical slices
│   ├── files/               # file RPC + browser/viewer UI (+ adapters/)
│   ├── env/                 # env capability + manager UI/dialogs
│   └── claude-code/         # transport, UI, and contribution.tsx (presence + view)
├── platform/                # transport, runtime, attach — and framework-level code
│   ├── socket/              # WebSocketService, MessageRouter, clientId, wire types
│   ├── server/              # the Server transport plugin + its menu
│   ├── explorer/            # the file-tree framework (no Nession product semantics)
│   ├── terminal-runtime/    # React-free runtime: controller, transports, input, xterm
│   ├── session-runtime/     # SessionRuntime (the terminal lifecycle's single
│   │                        #   writable authority, #1309) + its registry
│   │                        #   (acquire/release leases, StrictMode-deferred dispose)
│   ├── attach/              # attach state machine, controller, address policy,
│   │                        #   relay connection, attach prefs/profile, state/
│   │                        #   (state/ = the route-intent epoch only; runtime
│   │                        #   facts live in the SessionRuntime, not in atoms)
│   └── probe/               # React-free reachability probe scheduler (#4618):
│                            #   per-address HTTP/legacy-WS measurement, incremental
│                            #   publication, generation fences, configurable periodic
│                            #   + event triggers, probe prefs. Observes reachability;
│                            #   never decides routes or attaches a Session.
├── shared/hooks/            # generic hooks importable by every layer (useWebSocket,
│                            #   useMediaQuery, useAddressPlan, useDialogReset)
├── shared/lib/              # generic pure helpers (cn, format, encoding, languageId,
│                            #   errorHelpers, clipboard, addressSelection, blob)
├── shared/markdown/         # markdown pipeline (its consumers pin it to this layer)
├── shared/file-viewer/      # one file-content presentation owner (#2876):
│                            #   resolveFilePresentation + FileContentViewer,
│                            #   CodeMirror source, structured previews, media leaves
├── components/ui/           # shadcn/ui primitives + wrappers (shared; added via CLI)
├── extensions/              # the generic UI-slot registry (no contributor today)
└── test/                    # vitest setup + shared mocks (not a layer)
```

### Shared file presentation (#2876)

`shared/file-viewer/` is the single presentation owner for file content.
`resolveFilePresentation` is the one format policy; `FileContentViewer`
composes the read-only source surface, the Markdown/JSON/JSONL previews and
the existing image/video/audio/PDF leaves. Files and Git Changes both consume
it: Files keeps the `FileOps`/edit/save lifecycle and Git keeps its
Session/repository read authority, and the viewer performs no capability,
provider or transport I/O of its own.

`platform/editor` remains the CodeMirror primitive's owner. Because the layer
rule forbids `shared -> platform`, each consumer supplies that editor component
to the shared viewer; the shared owner still decides when source is presented.

## Capability layout & ownership

A capability is a vertical slice (`capabilities/files/README.md` is the
original, and the closest thing to an exemplar):

```text
capabilities/<name>/
├── <Name>Plugin.ts      # class implements TransportPlugin; generation-tagged
│                        #   install(connection) — StrictMode-safe
├── types.ts             # wire request/response types
├── index.ts             # the public surface
├── contribution.tsx     # presence state + the view it contributes, if it has one
├── components/          # capability UI (+ __tests__/integration/)
├── hooks/               # capability hooks (+ tests)
├── model/               # pure domain model, if any
└── README.md            # ownership, module map, state ownership, cross-capability deps
```

Claude Code is the reference for the whole slice: transport, wire types, UI,
presence state and its Workspace view are all in `capabilities/claude-code/`,
and the app layer only registers what the contribution hands it.

**A capability keeps its view only when it draws the same one in both
experiences.** Claude Code does, so its `contribution.tsx` supplies a whole
binding. The other four do not — every one of them is drawn differently by Web
and App — so their layouts belong to the experiences
(`experiences/{web,app}/workspaceViews.tsx`) and `viewBindings.ts` pairs the two
halves up. The deciding fact is not taste: `FilesAppLayout` and the App scroll
chrome import `AppBackButton`/`AppToolScroll` from the app layer, so a
capability owning them would be a reverse import, and pushing App chrome down
into `components/ui` would put experience geometry in a layer that is meant to
be product-agnostic. `#801` §6's sketch describes the Claude Code case; this is
the case it does not cover, and the acceptance criterion settles it — "Web/App
差异主要通过 Experience Composition 表达".

For the same reason the web/app pairs used to be written side by side in one
file as a `{ web, app }` object whose two halves were the same element with and
without a wrapper. Expressing that as composition — each experience owning its
own file — is what stops it from becoming a flag on a shared component.

The singleton convention differs where a cycle would otherwise close: `envApi`
and the others are declared in `index.ts`, while `claudeCodeApi` is declared in
`ClaudeCodePlugin.ts`, because `index` re-exports the contribution, the
contribution imports the component, and the component needs the singleton.
Declaring it in the barrel would close that into a cycle.

Cross-capability imports go through the peer's public surface and are recorded
in each README — e.g. `files → explorer` (the file-tree framework) and
`env → session` (`EnvFileMultiSelect`).

### State ownership

State follows **ownership, not state-management technology**. "It is a Jotai
atom" is not an architectural boundary: a Session atom belongs to the Session
owner, wherever that owner sits. `src/atoms/` was a directory named after a
library, which is why it had to be `shared` — and `shared` may import nothing,
which is what made the cluster impossible to move. It is gone; `product/*/state`
and `platform/*/state` are where state lives now.

Rules follow #649 (the owner's README holds the detailed table):

- transient / short-lived UI state → component state or an owner hook
- capability state shared across components → capability `model/`/`hooks/` (per
  mount; session-list state is deliberately **not** hoisted to a global atom)
- transport / connection / terminal lifecycle → `platform/<domain>`
  (`socket/`, `attach/state/`, `session-runtime/`, `terminal-runtime/`)
  - **the terminal session lifecycle has exactly one writer**: the
    SessionRuntime owns route state, attach state, and I/O state; React and
    Jotai hold only the attach *intent* (selected session, `attachInfo`,
    manual route override, `routeIntentEpoch`) and read the result back
    through the runtime's value-compared snapshot (`useSyncExternalStore`).
    A runtime fact (phase, connection state, relay fallback, transport
    generation, viewport readiness) never gets a second writable atom. The
    full boundary and event flow:
    `docs/design/terminal/session-runtime-ownership.md` (#1309).
- **the attachment's own model** — which Session, over which route, with which
  choice → `product/session/state/`. It cannot be `platform`: its route
  derivation reads Session identity, and a platform module may not reach up.
  That constraint, not taste, is what fixes the boundary between
  `product/session/state` and `platform/attach/state`.
- current page, layout, selected workspace → app layer (`app/`)

### Extension points

- **Transport plugins** (wire APIs): each owner's `*Api` singleton is registered
  centrally in `app/useAppConnection.ts` (`SERVER_PLUGINS`) and installed on
  every `WebSocketService` connection. Renamed from `CapabilityPlugin` in #801:
  one word was carrying both this and Product Capability, and the two share
  nothing — a transport plugin has no presence, is never activated, and is
  invisible to the user.
- **`extensions/registry`**: UI slots (e.g. `agent-detail`, `terminal-header`)
  that an extension may contribute into a product pattern. The mechanism is
  live but has **no contributor today** — Claude Code's sections were retired
  when it became a Workspace tool, and its empty registration was deleted with
  them. Adding one means adding `extensions/<name>/index.ts`, which the
  registry discovers by glob.
- **Capability contributions**: a capability declares its presence state in its
  own `contribution.tsx`, and its Workspace view too *when the two experiences
  draw it the same way* (`capabilities/claude-code/` is the reference). The app
  layer registers what it receives: `app/workspace/capabilities.ts` for
  presence, `app/workspace/viewBindings.ts` for views. A capability's name and
  state come from its provider, never from its view — see
  `docs/design/workspace.md`, "Contribution model".
- **Experience views**: when Web and App draw a capability differently, the
  layouts belong to the experiences —
  `app/experiences/{web,app}/workspaceViews.tsx`, keyed by capability id, with
  `viewBindings.ts` supplying the icon and pairing the halves. Moving a
  capability's view *out* of here and into the capability is only correct if
  both experiences would render the same thing.
- **Fixture screens**: `app/fixture/` powers the `/fixture*` routes used by
  e2e visual baselines.

## Shell history (why there is one shell)

The v2 (session-first) information architecture is the product target
(`docs/design/information-architecture.md`, `docs/design/migration.md`). The
predecessor Dashboard shell — agents-grid-first, with its own terminal layouts
and agent/session preview dialogs — was deleted in **#655** (Phase 5), the
default flipped to the session-first shell, and the `nession_session_first`
localStorage flag was removed.

> The shell was called `SessionFirstShell` then — the prefix disambiguated it
> against the Dashboard. Phase 6 (#801) dropped it, since a disambiguator with
> nothing left to disambiguate is just a longer name. It is `Shell` now.
> "Session-first" survives as *product* vocabulary for the v2 information
> architecture, which is what this section is about; it is no longer a code
> prefix.

No new parallel shell should be introduced; session-first patterns are
canonical (name-collision policy: legacy copies are deleted, not kept in
coexistence).

## Session recovery chain (#3358)

Three lifetimes are deliberately distinct: the authenticated **Server WS**, each
physical **P2P socket**, and the **Session**. A recoverable loss of the first two
must not shorten the third, and the browser client must not require a reload,
manual attach or re-login to restore it.

- `useAppConnection` owns the one logical Server connection. Past its fast retry
  budget it keeps a bounded low-frequency tail and stays `reconnecting` rather
  than settling at a terminal loss; a first-dial failure is retryable; only an
  explicit `server.auth` refusal ends the connection.
- `useVisibilityReconnect` probes the connected Server only while the page is
  visible, single-flight and generation-fenced, so a half-open socket is
  detected without a browser lifecycle event.
- The Server `connected` event is the authenticated-ready signal. It wakes each
  leased `SessionRuntime`; a runtime waiting on the credential issuer keeps its
  Session and route (no candidate consumption, no force-Relay) and retries then,
  with a bounded fallback probe.
- `SessionRuntime` owns each Session's P2P credential lease: single-flight
  renewal before a new Agent upgrade, epoch-fenced stale replies, and one
  bounded reissue retry after an Agent identity rejection. Expiry alone never
  closes a healthy socket.
- Session attachment uses the [WebSocket runtime's Auto candidate policy](websocket-runtime.md#reachability-probe-and-physical-dial-deadline-4618).
  The React probe projection supplies diagnostics and preference display.
  `SessionRuntime` reads browser observations directly at route selection
  and owns [candidate preparation and commit](websocket-runtime.md#bounded-session-route-preparation-4991).
  The runtime registry retains an unconfirmed commit across renderer disposal
  so reselection cannot issue a second attach while the old route may own it.
- Transport diagnostics are classified (close code/`wasClean`, handshake failure
  class, physical generation, attempt, Server close reason) and never carry a
  URL, auth token or P2P credential.

## Pull/refresh lifecycle (#4602)

`platform/refresh/` owns **when** a remote read happens and **whether its answer
may still be published**. It owns no business data: the snapshot type, query
scope, filters, pagination, mutations and the Jotai/React state a list lives in
all stay with the Product/Capability that already owns them. There is deliberately
no resource registry, unified business cache, backend revision directory or new
consistency protocol.

- `PullController` (React-free) — one owner's state machine for one query
  context: `idle → queued → pulling → settled` with orthogonal dirty/active/stale
  flags, a context generation, a monotonic request sequence and an external
  revision. **Pull and apply are separate**: a snapshot publishes only while all
  three fences still agree with the moment the read started, so a late reply from
  a retired context, a superseded request or a transport that cannot abort cannot
  move data backwards. At most one read is in flight and one further intent is
  held; everything else merges into those two. A manual force queued behind a
  normal read waits for the force answer. `onSuperseded` lets an owner with a
  domain version check (Session foreground-command reconciliation, #1900/#1986)
  inspect a fenced-out reply and owe exactly one trailing read.
- `RefreshScheduler` (React-free) — the one place that decides when a queued read
  may start: global in-flight budget 4, per routing target 2, one bounded queue
  entry per live controller with manual priority and fair round-robin automatic
  service, and due times on a single shared timer so no view installs its own
  `setInterval`.
- `RefreshSignalBus` — app-level `foreground`/`reconnect` facts only. Activation
  is a local `active` transition on the controller, so showing one Workspace view
  never provokes a read burst across cached surfaces. A foreground signal that a
  reconnect already covered is suppressed.
- `usePullRefresh` / `RefreshProvider` — the React adapter and the shared runtime.
  `app/useRefreshSignals` wires the authenticated transport and the existing
  foreground probe (`useVisibilityReconnect`) into the bus; it owns no probe.
- `RefreshTelemetry` — low-cardinality counters by surface label and reason
  (pulls, coalesced, applied, partial, failed, superseded, cancelled, dropped,
  latency, last success). No session/path/query dimension.

Cadence policy is product semantics and lives with each owner, per the table in
#4602 §2: Session/Agent and running Image Builds 10–15s; visible Claude
lists/Files/Sandbox/Project and ordinary mutable lists 30s; Env/Images/config/MCP
60s. **Git is demand-only (#4455)**: mount/visible entry, target/depth change,
manual, visible reconnect and mutation; no interval, no watcher, no focus-only
query. Immutable history, diffs, streaming output and editor drafts are excluded.

The App host owns the pull accelerator (`app/experiences/app/pullRefreshGesture.ts`,
`useHostPullRefresh.ts`, `HostPullIndicator.tsx`), settled by prototype
`app-pull-refresh-4602`. The visible header action is the accessible contract in
every state; the gesture is only an accelerator and surrenders horizontal,
nested-scroller and Terminal contacts. Web keeps the existing Sessions
filter/sort/refresh disclosure.

The per-surface policy inventory — owner, context, triggers, cadence, exceptions,
manual entry and test — is maintained in
[web-refresh-inventory.md](web-refresh-inventory.md).

## Reachability probing (#4618)

`platform/probe/` owns browser reachability observation, distinct from the
pull/refresh controller (which owns mutable-list reads) and from transport
authority. The React-free `ProbeScheduler` measures each advertised candidate
with a credential-free HTTP `GET /probe` (or the bounded legacy WS-upgrade path
for a peer that advertises no `probe_url`), publishes per-address results
incrementally, and fences obsolete results by inventory/probe/network generation.
`useAgentProbe` is a thin bridge projecting settled results into
`probeResultsAtom`; `useAddressPlan` reconciles a measured order against the
current advertisement membership so a stale order cannot resurrect a removed
address. `useAttachedAgentProbe` maintains the attached Agent and wakes the
runtime's existing recovery when a candidate becomes reachable while the route is
unhealthy — never preempting a healthy socket.

The probe URL is derived from the advertised WebSocket authority. A reverse
proxy on that authority must forward the reserved `/probe` path to the Rust
backend ahead of its SPA fallback (the packaged Nginx front doors do); an SPA
HTML `200` or a proxy-synthesized `204` has no `Nession-Probe` marker and is
never success. The probe contract, packaged front-door requirement, policy
separation (a probe success never clears a WS failure budget; latency jitter
never migrates a healthy route), fresh-inventory adoption and the physical dial
deadline are canonical in [websocket-runtime.md](websocket-runtime.md) §7–8.

## Quality gates

- ESLint: `nession/no-reverse-imports` (layer direction, see mapping above);
  `no-primitive-tokens`, `no-cross-experience-token`, `no-capsule-magic-metrics`
  (capsule path), `no-sf-overlay-vars` (app/ shell path).
- Vitest unit + integration projects (config in `web/vite.config.ts`),
  coverage thresholds lines 80 / functions 72 / branches 65 / statements 78.
- Playwright e2e lives in repo-root `e2e/` (not under `web/`) and drives the
  session-first shell.
