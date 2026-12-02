# Terminal Surface

> Upstream: [`VISION.md`](../../../../VISION.md) → [`PRINCIPLE.md`](../../../../PRINCIPLE.md) → [product model](../../product-model.md) → [interaction](../../interaction/)

Terminal Surface is the primary live work area inside the current Session implementation. It renders remote terminal output, preserves PTY/tmux semantics, and hosts lightweight contextual interaction without turning the Terminal into a dashboard.

**Companion:** [TerminalCapsule](terminal-capsule.md)
**Migration context:** [migration.md](../../migration.md)

## Purpose

- Keep the user in a real terminal for shell/TUI workloads.
- Maximize usable viewport and preserve terminal semantics.
- Provide a stable host for contextual interaction surfaces such as TerminalCapsule.
- Surface connectivity/attachment problems only to the degree they affect current work.

Terminal remains the current hero surface, but that does not make every surrounding control permanent product anatomy.

## Anatomy

```text
┌─ Terminal well ───────────────────────────────────────────────┐
│ xterm grid — no automatic notice overlay                     │
│ ┌─ TerminalViewport ────────────────────────────────────────┐ │
│ │ xterm.js / current terminal workload                     │ │
│ │                                                          │ │
│ └──────────────────────────────────────────────────────────┘ │
│                                                             │
│        ┌─ TerminalCapsule ──────────────────────────┐        │
│        │ intent / input / contextual capability    │        │
│        └───────────────────────────────────────────┘        │
└─────────────────────────────────────────────────────────────┘
```

| Part | Role |
|------|------|
| Terminal well | Stable host for viewport + contextual floating layers |
| TerminalViewport | xterm mount point and scrollback owner |
| contextual notices | History uncertainty, lost input, clipboard action and control transfer are reachable on demand from the Capsule, never painted over terminal cells |
| TerminalCapsule | Conversational/contextual interaction surface; see its own pattern spec |
| App scroll helpers | Touch-specific accelerators when required |

## Input planes

Nession can support multiple input planes without forcing them into one semantic mode:

1. **xterm direct** — physical keyboard / terminal-native input to PTY;
2. **terminal compose mode** — explicit composed terminal text/commands sent to PTY;
3. **conversational / contextual capsule mode** — high-level intent and capability interactions that may or may not map directly to raw PTY input.

The Terminal Surface owns transport-safe delivery for terminal input. The TerminalCapsule owns the high-level interaction semantics.

Do **not** freeze “Capsule Enter always sends `\r` to PTY” as a universal product rule. That behavior is valid only when the capsule is explicitly in a terminal-input mode. A conversational/contextual mode may route through a capability, command, or other Nession interaction path.

## Focus model

### Web

- Clicking/focusing xterm routes physical keyboard input to the terminal.
- Clicking the capsule transfers focus to the capsule without destroying xterm state.
- Global keyboard handlers must not steal terminal-native shortcuts while xterm owns focus.
- Opening contextual capability UI must preserve the same Session and terminal buffer.

### App

- Tapping the viewport may focus the mobile terminal IME.
- Tapping the capsule focuses the capsule interaction plane.
- Touch scroll helpers should preserve appropriate IME/focus state.
- Top-level Sessions/Workspace gestures must not fire from ordinary terminal scroll intent.

Exact keyboard/IME mechanics remain implementation-specific and should be protected by tests/contracts where stable.

## Scroll, selection, and occlusion

Terminal scrollback remains owned by xterm. On App/mobile touch surfaces (#4680), vertical single-finger drags commit at 5 CSS px with retained displacement, track the finger continuously across cell boundaries via Xterm Engine's bounded sub-cell presentation adapter (`XtermPixelScroll`), coast with deterministic exponential-decay momentum (respecting `prefers-reduced-motion` and immediate grab-to-stop), and suspend auto-follow immediately on claim so arriving output never jumps the reading anchor. Normal-buffer scrollback and expanded-Capsule panel clearance form one continuous reversible range; TUI and mouse-reporting modes retain xterm wheel routing with zero custom inertia. A floating capsule may visually overlap the bottom region without permanently shrinking the terminal grid.

The current overlay model may compute an occlusion band from capsule geometry:

```text
occlusion = max(0, hostBottom - dockTop) + terminalClearanceGap
```

This can drive:

- visual cover/fade for the live-bottom region;
- scroll margin so newest output remains readable;
- App scroll-helper placement;
- safe-area/keyboard clearance.

The exact CSS variable/hooks are implementation details. The product invariant is that contextual chrome should not permanently consume more Terminal viewport than necessary.

**The keyboard is not surface occlusion** (#3523). The band above is measured
floating UI (composer/upper panel), and it is the only number that may change
the terminal's fit. A soft keyboard changes the browser's **visible** rectangle;
the App Experience lifts the focused Capsule composer or mobile-IME caret with
a bounded outer scroll while the well keeps its measured layout height. xterm
rows, PTY/tmux size and the rendered grid therefore stay unchanged across
keyboard open/adjust/close. The ownership split is
[composition §15](../../composition.md#15-app-viewport-environment-and-keyboard-avoidance-3523);
the sizing boundary is [terminal-sizing.md](../../terminal/terminal-sizing.md).

**Anti-pattern:** reserving a large fixed bottom toolbar region merely because the capsule can expose more capabilities.

## Connection and attachment lifecycle

Connectivity remains independent from capsule/product layout.

Keep at least these dimensions separate:

```text
Agent / Workspace Location connectivity
Session lifecycle
client attachment
```

A reconnecting Agent must not be mislabeled as an exited Session. An active Session with a detached client must not be presented as destroyed.

Local banners or [ConnectionStatus](connection-status.md) may communicate these states when they affect continuity. Healthy transport remains quiet.

## Capability presence

The Terminal Surface does not enumerate capabilities. It only provides room for contextual presence owned by Nession.

```text
unavailable -> available -> relevant -> active
```

- unavailable/merely available capabilities should not create permanent Terminal chrome;
- the resting capsule stays unchanged across capability states;
- relevant/active capabilities may be discovered through `+` and, once chosen, project a temporary Peek adjacent to the capsule;
- the Peek stays shallow and current-state-oriented;
- full capability UI opens explicitly through Workspace contextual depth with originating Session/resource context preserved.

The canonical depth model is defined in [capability-emergence.md](../../capability-emergence.md):

```text
Dormant -> Peek -> Workspace
```

For example, choosing Git opens a Peek that surfaces branch/worktree/change counts and then a short changed-file list. Full diff/history/branch/worktree management belongs in Workspace.

## Resize and typography

Terminal implementation still needs reliable fit/resize behavior:

- The Session has a **fixed canonical column count** (#2487); a container,
  device or window resize changes the **font size**, the **content-width cap**
  and the **rows**, never the columns. The App font is measured from the actual
  content width and columns with **no application minimum** (#2592), may go
  below 6 CSS px, and the measured grid is centred inside the owned symmetric
  inset; the manual-zoom floor is separate. Canonical rules, compatibility and
  the release configuration pipeline live in
  [terminal-sizing.md](../../terminal/terminal-sizing.md).
- container resize updates the local font fit and the remote PTY **rows**
  through the existing debounced policy; only the active Controller may state
  them, and the Agent keeps the Session's columns;
- returning from Workspace/deeper surfaces refits the terminal when required;
- capsule geometry changes should prefer occlusion/clearance updates over unnecessary terminal remounts;
- font/scrollback/control metrics come from Experience tokens, not ad-hoc breakpoint values;
- preserve scrollback and controller lifetime across contextual UI transitions where possible.

## Web vs App

| Topic | Web | App |
|-------|-----|-----|
| Direct terminal input | Physical keyboard → xterm | Touch/IME → xterm |
| Capsule | Floating contextual interaction surface | Floating safe-area-aware contextual surface |
| Scroll helpers | Usually xterm native | May include touch accelerators |
| Deeper capability UI | Popover/panel/overlay chosen by Nession | Sheet/overlay/pushed surface chosen by Nession |
| Workspace access | Explicit Web affordance | Visible affordance + swipe-left |
| Metrics | Web Experience tokens | App Experience/touch tokens |

Presentation may differ; capability/session semantics do not.

## Relationship to TerminalCapsule

- **Terminal Surface** owns the live terminal well, viewport, terminal focus/scroll, attach lifecycle, and safe hosting of overlays.
- **TerminalCapsule** owns conversational/contextual intent, explicit expansion, capability presence, and terminal compose semantics when that mode is selected.

Do not duplicate capsule interaction rules here. See [terminal-capsule.md](terminal-capsule.md).

## Clipboard protocol states

Native text selection, copy and paste are the baseline; there is no paste/upload toolbar. Clipboard protocol states are **never mounted automatically** (#2658). While such a state exists, the Capsule gains one contextual notices action; the sentence and its action live in a disclosure that opens only on that user gesture. Clipboard text is absent from the DOM until the disclosure opens. The state remains transient and dismisses on its own:

- A remote OSC 52 write the browser blocks offers an explicit **Copy** action for that text. That button is the user gesture the Clipboard API requires; the strip states the request, not a completed copy.
- On an origin without the async Clipboard API (ordinary HTTP, #2614) the same Copy action completes through the DOM copy command inside the click. If the browser refuses that too, the notice states the copy was not automatic and offers a bounded read-only selectable surface for Ctrl/Cmd+C/⌘C; it is not a file, an upload or a path.
- A refused OSC 5522 clipboard write states that the browser blocked it.
- An image-only paste into a TUI that has not enabled OSC 5522 states `Image clipboard protocol not supported by this TUI`, sends nothing, creates no file and inserts no path.

**One browser text-copy owner (#2656).** Every user-gesture text copy — this notice's Copy action and ordinary UI copy — goes through `web/src/shared/lib/clipboard.ts`, which integrates the MIT `copy-to-clipboard` library pinned in the Web lockfile. On ordinary HTTP the library runs its DOM copy inside the click, before the returned Promise settles; on secure origins it uses the Async Clipboard API. There is no post-await legacy retry: a refusal offers the bounded manual-selection surface, and a fresh click is what retries. Automatic remote OSC 52/5522 writes stay separately authorized in `platform/terminal-runtime/clipboard` and never use the gesture path.

**No automatic Terminal notice (#2658).** Clipboard, observer/controller, input-drop and degraded-history states share one explicit disclosure opened from the existing Capsule. The Terminal mounts no status overlay, banner, strip or reserved status row, so the capsule host remains the only flex-filling child and the xterm grid is identical in healthy, degraded, observer, input-drop and clipboard states. The disclosure is a Nession-owned dialog: it may cover the grid only after the user opens it, and it returns focus to its trigger on dismissal while the trigger still exists.

Diagnostics stay observable without painting anything: `[data-terminal-stream-state]` carries the runtime's synchronized / degraded-live / unavailable answer, and `data-terminal-notices` on the Terminal surface names the notice kinds currently available (for example `input-drop observer`). Neither attribute contains clipboard text. No placeholder is rendered in healthy states.

## What this pattern must not do

- Replace xterm with a chat transcript for ordinary terminal workloads.
- Treat “terminal workload agnostic” as a reason Nession cannot understand an active capability.
- Hard-code one capsule mode as universal behavior.
- Collapse Agent/location, Session, and attachment status into one state.
- Add permanent feature/tool chrome around Terminal as capability count grows.
- Force Files or Workspace into a permanent Terminal split.
- Shrink the terminal grid with large fixed padding to reserve hypothetical UI.
- Let extension-specific UI redefine the global Terminal shell.
- Turn a transient clipboard/permission state into a permanent toolbar, or inject image data a TUI has not negotiated.
- Mount an automatic notice, strip, banner, badge or reserved status row inside or over the Terminal grid; those states exist only behind the Capsule's explicit notices disclosure.

## Executable-contract migration

Existing terminal contracts and fixtures may encode the current PTY compose behavior, capsule geometry, and SurfaceSwitcher/Workspace interactions. Keep those constraints until the corresponding runtime behavior changes, but treat them as implementation state rather than upstream product truth.

When changing behavior:

```text
product / interaction decision
    ↓
TerminalSurface + TerminalCapsule specs
    ↓
implementation
    ↓
contracts / fixtures / visual baseline
```

Update the lower layers together.

## Acceptance for future implementation work

- [ ] xterm remains reliable and receives maximum practical work area.
- [ ] terminal-native input continues to preserve PTY/TUI semantics.
- [ ] capsule terminal-input mode and conversational/contextual mode are not conflated.
- [ ] active capability can gain lightweight presence without replacing Terminal.
- [ ] deeper capability UI preserves Session/terminal continuity.
- [ ] Workspace transitions return to a correctly fitted terminal.
- [ ] healthy infrastructure does not create unnecessary chrome.
- [ ] Web/App use experience-specific presentation while sharing product semantics.