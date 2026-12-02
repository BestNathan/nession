# Xterm Engine and Terminal component ownership (#2581)

> Requirement: [GitHub #2581](https://github.com/BestNathan/nession/issues/2581).
> Upstream constraints: [session-runtime-ownership.md](../design/terminal/session-runtime-ownership.md)
> (#1309), [interaction-semantics.md](../design/terminal/interaction-semantics.md)
> (#1096), [terminal-sizing.md](../design/terminal/terminal-sizing.md) (#2487),
> [multi-client-ownership.md](../design/terminal/multi-client-ownership.md)
> (#2286). This document owns the **emulator-adapter / component boundary**; it
> does not reopen any of those correctness models.

Nession's Web terminal has one business-neutral **Xterm Engine** inside
`web/src/platform/terminal-runtime/xterm/`. It is the only production owner of
an `@xterm/xterm` `Terminal` instance. Product/UI consumes a narrow port; it
never imports xterm, the raw adapter module, or xterm's private `_core`.

## Current writable owners

| Responsibility | Canonical owner | Consumers |
|---|---|---|
| Session route / attach / lease / stream synchronization / ACK | `platform/session-runtime/SessionRuntime` (+ existing transports) | `TerminalController` observes; it decides nothing |
| The xterm instance, mount/reparent/unmount/dispose, renderer, theme, addons | `platform/terminal-runtime/xterm/XtermEmulator` (port: `platform/terminal-runtime/emulator.ts`) | `TerminalController`, `FixtureTerminal` |
| Host debug/E2E `xtermInstance` reference ownership | `platform/terminal-runtime/xterm/XtermEmulator` | the host it is mounted in / browser tests |
| Follow-bottom scheduling, unified normal-buffer pixel range and its cancellation | `platform/terminal-runtime/capsule/occlusionScroll.ts` (`CapsuleOcclusionScroll`) | `TerminalController` |
| Mobile touch scroll gesture lifecycle, physics/momentum, TUI wheel adapter | `platform/terminal-runtime/scroll/MobileScrollController.ts` + `mobileScrollPhysics.ts` | `CapsuleOcclusionScroll` |
| Bounded sub-cell + panel-clearance `.xterm-screen` visual transform | `platform/terminal-runtime/xterm/XtermPixelScroll.ts` | `XtermEmulator` |
| Measured cell / buffer / mode / logical-line read models, private `_core` | `platform/terminal-runtime/xterm/XtermMetrics.ts` — the ONE compatibility adapter | the engine only |
| Ordered buffer/grid mutation (write, resize, dedupe) | `controller/SerializedTerminalWriter.ts` | `TerminalController` |
| Fixed-column geometry, font fit, rows, content-width value, PTY resize report/debounce | `view/TerminalGeometry.ts` | `TerminalController` (writes the viewport CSS property) |
| PTY-bound input semantics (keyboard, semantic keys, paste, IME text) | `interaction/TerminalInteractionController.ts` | input handlers, capsule, mobile IME |
| Workspace file-link recognition and navigation action | `product/terminal/workspaceFileLinks.ts` | `TerminalViewport` → emulator matcher |
| File-reference CWD/source resolution | `app/workspace/terminalFileReference.ts` (Files' bound `FileOps`) | both experience layouts' `CapabilityFocus` handoff |
| Link cell mapping, buffer-line wrap joining | `xterm/LineLinks.ts` + `XtermMetrics.ts` | the engine |
| OSC 52 / OSC 5522 parser registration and private mode 5522 | `xterm/XtermEmulator.registerClipboardHost` (parser only) | `clipboard/ClipboardProtocol` |
| Clipboard protocol state, bounds, PTY replies, one-time paste offer | `clipboard/ClipboardProtocol.ts` | `TerminalController` (binds the effect port and authority) |
| Browser clipboard effects and permission outcomes | `clipboard/browserClipboard.ts` | the protocol only |

The mutable engine surface (`write`/`resize`) is reachable only through the
adapter module. Product/UI cannot import that module, so it cannot bypass the
ordered writer.

## Final dependency graph

```text
app / product / capabilities
  │  import only: @/platform/terminal-runtime/emulator (the port)
  │               TerminalController's typed methods (attach, registerLinkMatcher, …)
  ▼
platform/terminal-runtime
  ├── controller/TerminalController.ts   composition: attach/detach, wiring, viewport facts
  │     ├── view/TerminalGeometry.ts     fixed cols, measured-cell font fit, rows, debounce
  │     ├── controller/SerializedTerminalWriter.ts   sole FIFO of xterm mutation
  │     ├── interaction/TerminalInteractionController.ts
  │     ├── input/MobileImeInput.ts      reads cursor/cell through the port
  │     ├── scroll/MobileScrollController.ts   touch gesture lifecycle, momentum, TUI wheel
  │     └── capsule/occlusionScroll.ts   unified normal-buffer range + follow arbitration
  ├── xterm/xterm adapter (the only @xterm/* importer)
  │     ├── XtermEmulator.ts             Terminal construction, mount/unmount/dispose
  │     ├── XtermPixelScroll.ts          atomic ydisp + sub-cell/clearance screen transform
  │     ├── XtermMetrics.ts              `_core` cell read + buffer/mode/logical-line models
  │     ├── XtermRenderer.ts             WebGL/Canvas lifecycle and failure fallback
  │     ├── XtermAddonHost.ts            addon registration/lookup/single disposal
  │     └── LineLinks.ts                 UTF-16 offsets → buffer cells (wide/combining/wrap)
  └── webglSupport.ts                    xterm-free capability probe (attach dialog)
```

`app/fixture/FixtureTerminal.tsx` imports the engine's **public barrel**
(`@/platform/terminal-runtime/xterm`) and therefore constructs its terminal
through the same renderer/theme/metrics rules as the product (#2581 SC-10).
It selects the engine's `dom` renderer so the buffer text stays in
`.xterm-rows` for the canonical screens and their text assertions. No other
app/product file may import that barrel.

## Machine-checked boundary

`nession/no-direct-xterm` (`web/eslint-plugin-nession/rules/no-direct-xterm.js`,
enabled in `web/eslint.config.js`) rejects:

1. `@xterm/*` imports outside `platform/terminal-runtime/xterm/`;
2. imports of the engine modules from Product/UI (the fixture may use only the
   public barrel);
3. `_core` member access anywhere except `XtermMetrics.ts`.

Its negative fixtures (`web/eslint-plugin-nession/__tests__/no-direct-xterm.test.js`)
prove each rejected shape, and the positive fixtures prove the engine owner and
the metrics adapter still pass. Test files are exempt, as they are not shipped.

## Terminal file references (#3187)

Recognition, resolution and navigation are deliberately separate owners:

| Step | Owner |
|---|---|
| Recognize `path[:line[:column]]` in a logical line and expose UTF-16 text offsets | `product/terminal/workspaceFileLinks.ts` |
| Map those offsets to the cells xterm drew, joining wrapped lines | the engine (`LineLinks.ts` + `XtermMetrics.ts`) |
| Resolve the reference against the active Session's path convention and authorize the read | `app/workspace/terminalFileReference.ts` + the Files capability's bound `FileOps` |
| Open the file at the requested location | the experience layout's existing `CapabilityFocus` handoff (`AppLayout` / `WebLayout`) → Files |

Rules:

- A relative reference resolves against `file.cwd` (the active Pane's current
  working directory) **at activation time**, with `.`/`..` normalized. `file.cwd`
  already returns the source's own path convention, so the joined path is used
  directly. This is truthful v1 best-effort: the CWD at which an old scrollback
  line was produced is not recoverable from the buffer and is not claimed.
- An absolute reference keeps its absolute meaning and is resolved on the same
  bound FileOps source. It is never stripped and reinterpreted under the
  workspace root.
- The resolver lists the target's parent and requires one exact entry match by
  `path` or `full_path`. There is no basename scan, fuzzy search or silent
  first-match fallback; missing, directory and ambiguous targets are failures.
- Activation is not terminal input: it sends no PTY bytes and adds no terminal
  stream message. It remains available to an observer/read-only client whenever
  the Files capability is available.
- The mouse linkifier is xterm's; a touch tap has no mouse hover to ask the
  provider. The engine therefore resolves a short, stationary tap to the drawn
  logical-line character (walking wrapped continuations back to their start) and
  runs the same Product matcher activation. Taps that move beyond the gesture
  slop or last longer belong to scroll/selection/direction-pad owners.
- A location makes the viewer open source/raw at that line/column (a rendered
  preview has no source position). Re-activating the same file at another
  location repositions the mounted viewer rather than remounting it.

## Preserved invariants

- `SerializedTerminalWriter` keeps its FIFO, bounds, parser-completed callbacks,
  halt/replacement semantics and generation guards. The only change is that a
  resize repeating the grid it already applied does not call `xterm.resize`
  again; the operation stays in FIFO order so its callback cannot overtake an
  earlier write (#2581 SC-06).
- `TerminalGeometry` recomputes the font fit only when the observed width
  changes. Height-only observations reuse the measured cell and recompute rows.
- Bootstrap fidelity, old-generation rejection, applied-cursor ACK eligibility,
  overflow repair and reparent scrollback are unchanged; SessionRuntime remains
  the authority for stream synchronization.
- All emulator subscriptions/addons are typed disposables. A halted writer
  replaces the emulator; the controller re-installs link matchers on the
  replacement and disposes each subscription exactly once.

## Lifetime ownership (#2879)

Steady-state memory is bounded by three explicit ownership rules; none of them
replaces the writer/reconciler bounds above, and none adds a second cache or a
memory manager.

1. **Follow-bottom work is one coalesced logical job.**
   `CapsuleOcclusionScroll.scheduleScrollToMarginBottom` records the double
   `requestAnimationFrame` handles and ignores additional schedule requests
   while a job is pending. Output frequency therefore cannot grow a queue of
   scroll closures. `dispose()` cancels both queued handles, and both callbacks
   re-check disposal state before touching the host; a browser that already
   delivered a cancelled callback is a no-op. The scheduler is injectable
   (`AnimationFrameScheduler`) so the contract is provable deterministically.
2. **A host's debug/E2E reference is released by identity.**
   `XtermEmulator.mount` records the host and sets `host.xtermInstance` to its
   own Terminal. Reparent, `unmount()` and `dispose()` delete that property
   only when it still names this Terminal, so a replaced or newer Terminal's
   reference is never removed. Ordinary detach -> reattach of the same Session
   keeps the same `Terminal` and its buffer; only the reference moves between
   hosts.
3. **A link registration is a stable record with a replaceable provider.**
   `TerminalController.registerLinkMatcher` stores one
   `LinkMatcherRegistration` and returns a disposal over that record. A
   renderer replacement swaps the record's current xterm provider in place
   (`rewireLinkMatchers`), so disposing the public registration always releases
   the **latest** provider exactly once — no provider survives on the live
   emulator after viewport cleanup, and repeated rebuilds do not accumulate
   duplicates.

These are lifetime guarantees about reachable callbacks, DOM host references
and providers. They do not change scrollback capacity, buffer growth up to that
capacity, detach semantics, or any terminal interaction behavior.

## Mobile pixel scroll and momentum (#4680)

`@xterm/xterm@5.5` quantizes buffer drawing (WebGL, Canvas and DOM) to integer
`buffer.active.ydisp` rows. To provide continuous finger tracking and inertial
coasting without duplicating the buffer or modifying the PTY grid:

- **`XtermPixelScroll`** (`xterm/XtermPixelScroll.ts`, owned by `XtermEmulator`)
  commits whole-line transitions to `terminal.scrollLines` and presents the
  fractional sub-cell remainder (`[0, cellHeight)`) together with any
  normal-buffer upper-panel clearance offset in one synchronous `.xterm-screen`
  transform (`translateY(-(subCell + clearance)px)`). Because `.xterm-screen`
  owns the canvas/WebGL surface, selection layer and mouse coordinate root,
  hit-testing (`XtermMetrics.logicalLinePoint`), selection, mouse reporting and
  `MobileImeInput` cursor anchoring derive from the same visual offset.
- **`MobileScrollController`** (`scroll/MobileScrollController.ts`, React-free)
  owns the single-finger vertical gesture state machine
  (`idle → candidate → dragging → momentum → settled → idle`), claims vertical
  scroll at 5 CSS px with axis confidence (retaining initial displacement),
  integrates exponential-decay momentum (`v(t+dt)=v(t)*exp(-lambda*dt)`) on at
  most one scheduled animation frame per active controller, stops inertia
  immediately on new touch, and routes mouse-reporting / alternate-screen TUI
  drags through xterm's wheel path with zero custom TUI inertia.
- **`CapsuleOcclusionScroll`** (`capsule/occlusionScroll.ts`) owns the unified
  normal-buffer scroll range (local scrollback + reversible panel clearance)
  and explicit follow arbitration: vertical claim cancels pending follow jobs
  immediately before any whole-line crossing, and only an intentional return to
  the actual visual bottom resumes following.
- **Limitation:** because xterm 5.5 renders exactly `rows` rows per frame, a
  non-zero sub-cell offset shifts `.xterm-screen` upward by up to
  `cellHeight - 1` CSS px (keeping the top row always filled); at the very
  bottom edge of the viewport, up to `cellHeight - 1` px shows the terminal
  background (normally behind the floating capsule dock in history mode).

## Tests

- `xterm/__tests__/unit/XtermMetrics.test.ts` — measured cell, fallback, hostile `_core`.
- `xterm/__tests__/integration/XtermMetricsLines.test.ts` — logical lines: trim, wide,
  combining, wrap join, continuation refusal; cell/point → UTF-16 offset for
  touch activation.
- `xterm/__tests__/unit/LineLinks.test.ts` — offset → cell mapping for ASCII,
  wide, combining, wrapped and out-of-range matches.
- `xterm/__tests__/integration/XtermEmulator.test.ts` — mount/unmount preserves
  scrollback; the host debug reference is set/cleared by identity across
  detach, reparent and disposal; a short tap activates a Product link while a
  moved tap or an empty cell does not.
- `capsule/__tests__/unit/occlusionScroll.test.ts` — deterministic
  `AnimationFrameScheduler` proves follow-bottom coalescing, dispose
  cancellation and late-callback no-ops.
- `controller/__tests__/integration/TerminalController.test.ts` — a link
  registration survives three renderer rebuilds with one provider and disposes
  the latest provider once.
- `e2e/acceptance/cases/2879/SC-02..SC-05` — real Chromium Cases for host
  reference reclamation, provider registration across rebuilds, the 1,000,000-line
  post-GC heap plateau, and terminal ordering/repair/reattach preservation.
- `controller/__tests__/unit/SerializedTerminalWriter.test.ts` — FIFO, bounds,
  parser completion, repeated-resize dedupe.
- `view/__tests__/unit/TerminalGeometry.test.ts` — width-only font fit,
  height-only rows, unchanged-grid report dedupe.
- `product/terminal/__tests__/unit/workspaceFileLinks.test.ts` — recognition,
  offsets, quoted/absolute/`..` forms, URL/timestamp rejection, matcher
  activation with line and column.
- `app/workspace/__tests__/unit/terminalFileReference.test.ts` — CWD join
  normalization, absolute preservation, exact-entry verification, missing /
  directory / ambiguous / unavailable reasons.
- Template/behavioral regressions continue to run under `web-test-unit`,
  `web-test-integration`, `web-typecheck`, `web-eslint` and the existing
  terminal browser suites.
