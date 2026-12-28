---
title: "Web terminal emulator engine and component ownership"
description: "One Xterm Engine owns the raw @xterm/xterm instance, OSC 52/5522 clipboard parsing, the opt-in Terminal notice disclosure, mode-owned touch scrolling and tap targeting for Product file links; Product/UI consumes a narrow emulator port"
topic: terminal
categories: ["architecture","ownership","terminal","web"]
status: verified
created_at: 2026-10-28T17:46:56Z
updated_at: 2026-12-28T01:49:13Z
sources: ["https://github.com/BestNathan/nession/blob/df39f65fec7825903d1f9f0f87c6c63dffb03e1d/docs/architecture/terminal-engine.md","https://github.com/BestNathan/nession/blob/d4dd4d4e3dbbbe8473fa3277eb38d02ba3799249/docs/architecture/terminal-engine.md","https://github.com/BestNathan/nession/blob/bccd9928983ab2818a34e36cdd16d015966f7100/docs/design/terminal/interaction-semantics.md","https://github.com/BestNathan/nession/blob/dab5685f536722069e3c6c62ff112d8abae3e1a5/docs/design/terminal/interaction-semantics.md","https://github.com/BestNathan/nession/blob/dab5685f536722069e3c6c62ff112d8abae3e1a5/web/src/platform/terminal-runtime/capsule/occlusionScroll.ts","https://github.com/BestNathan/nession/blob/deb647ec128576b722d7b390c084b4614db9e23a/docs/design/design-system/patterns/terminal-capsule.md","https://github.com/BestNathan/nession/blob/7c816a909d1d748cf8c36cec934421b090a1309c/docs/design/design-system/patterns/terminal-surface.md","https://github.com/BestNathan/nession/issues/2598","https://github.com/BestNathan/nession/issues/2614","https://github.com/BestNathan/nession/issues/2621","https://github.com/BestNathan/nession/issues/2659","https://github.com/BestNathan/nession/issues/2663","https://github.com/BestNathan/nession/pull/2583","https://github.com/BestNathan/nession/pull/2678","https://github.com/BestNathan/nession/issues/2681","https://github.com/BestNathan/nession/blob/7c633f14a91ff09646c3d69f97420255bbce8548/docs/design/design-system/patterns/terminal-surface.md","https://github.com/BestNathan/nession/issues/2658","https://github.com/BestNathan/nession/pull/2694","https://github.com/BestNathan/nession/blob/af8a11acb4c5d6dea09bf9a7e78d0ac1f4a4b475/docs/design/design-system/patterns/terminal-surface.md","https://github.com/BestNathan/nession/issues/2656","https://github.com/BestNathan/nession/pull/2708","https://github.com/BestNathan/nession/pull/2709","https://github.com/BestNathan/nession/blob/3ce121b91b44167088a715b20ded5bdda895ca32/docs/architecture/terminal-engine.md","https://github.com/BestNathan/nession/blob/3ce121b91b44167088a715b20ded5bdda895ca32/web/src/platform/terminal-runtime/capsule/occlusionScroll.ts","https://github.com/BestNathan/nession/blob/3ce121b91b44167088a715b20ded5bdda895ca32/web/src/platform/terminal-runtime/xterm/XtermEmulator.ts","https://github.com/BestNathan/nession/blob/3ce121b91b44167088a715b20ded5bdda895ca32/web/src/platform/terminal-runtime/controller/TerminalController.ts","https://github.com/BestNathan/nession/issues/2879","https://github.com/BestNathan/nession/pull/2958","https://github.com/BestNathan/nession/issues/3187","https://github.com/BestNathan/nession/pull/3230","https://github.com/BestNathan/nession/blob/02eee2f7e655c81b8d05d5b4885e8966e44f92f6/docs/architecture/terminal-engine.md","https://github.com/BestNathan/nession/blob/02eee2f7e655c81b8d05d5b4885e8966e44f92f6/web/src/platform/terminal-runtime/xterm/XtermEmulator.ts","https://github.com/BestNathan/nession/blob/02eee2f7e655c81b8d05d5b4885e8966e44f92f6/web/src/platform/terminal-runtime/xterm/XtermMetrics.ts","https://github.com/BestNathan/nession/blob/02eee2f7e655c81b8d05d5b4885e8966e44f92f6/web/src/product/terminal/workspaceFileLinks.ts","https://github.com/BestNathan/nession/blob/02eee2f7e655c81b8d05d5b4885e8966e44f92f6/web/src/app/workspace/terminalFileReference.ts","https://github.com/BestNathan/nession/blob/1392fe5f755e76952d3b7be4c90b9ab20618106a/docs/design/terminal/interaction-semantics.md","https://github.com/BestNathan/nession/blob/1392fe5f755e76952d3b7be4c90b9ab20618106a/web/src/platform/terminal-runtime/interaction/TerminalInteractionController.ts","https://github.com/BestNathan/nession/blob/1392fe5f755e76952d3b7be4c90b9ab20618106a/crates/nession-cli/src/terminal/raw.rs","https://github.com/BestNathan/nession/issues/4872","https://github.com/BestNathan/nession/pull/4897","https://github.com/BestNathan/nession/blob/1c51ad15e8852583e49e93cc1b170e06cf2314ad/docs/design/terminal/interaction-semantics.md","https://github.com/BestNathan/nession/blob/1c51ad15e8852583e49e93cc1b170e06cf2314ad/docs/design/terminal/README.md","https://github.com/BestNathan/nession/issues/4695","https://github.com/BestNathan/nession/issues/4860","https://github.com/BestNathan/nession/issues/4877","https://github.com/BestNathan/nession/pull/5734","https://github.com/BestNathan/nession/blob/ce544a322a5244719144fb01db7633807cdb6bc6/web/src/platform/terminal-runtime/TerminalContentObserver.ts","https://github.com/BestNathan/nession/blob/ce544a322a5244719144fb01db7633807cdb6bc6/web/src/product/terminal/reference/engine.ts","https://github.com/BestNathan/nession/blob/ce544a322a5244719144fb01db7633807cdb6bc6/web/src/product/terminal/reference/store.ts","https://github.com/BestNathan/nession/blob/ce544a322a5244719144fb01db7633807cdb6bc6/web/src/product/terminal/reference/presentation.ts","https://github.com/BestNathan/nession/blob/ce544a322a5244719144fb01db7633807cdb6bc6/web/src/product/terminal/reference/components/TerminalReferenceHoverPopover.tsx","https://github.com/BestNathan/nession/blob/ce544a322a5244719144fb01db7633807cdb6bc6/docs/architecture/web.md"]
---

# Web terminal emulator engine and component ownership

## Decision

Nession's Web terminal has one business-neutral **Xterm Engine** in
`web/src/platform/terminal-runtime/xterm/`. `XtermEmulator` is the only
production owner of an `@xterm/xterm` `Terminal`: it constructs the instance,
mounts/reparents/unmounts it without destroying the buffer, installs the
renderer/theme/addon lifecycle, and maps logical-line text offsets to buffer
cells. `XtermMetrics` is the single compatibility adapter allowed to read
xterm's private `_core` render service.

Product/UI consumes the port in `platform/terminal-runtime/emulator.ts`:
typed disposables, buffer/mode/cursor read models, bounded font configuration
and a link matcher. It does not import `@xterm/*`, does not import the engine
adapter module, and has no raw-terminal escape hatch.

The surrounding correctness owners are unchanged and are not duplicated by the
engine: `SessionRuntime` owns route/attach/lease/stream synchronization,
`SerializedTerminalWriter` owns ordered buffer/grid mutation,
`TerminalGeometry` owns fixed-column font/rows policy,
`TerminalInteractionController` owns PTY-bound input semantics, and Product
owns Workspace file-link recognition and navigation.

The engine also owns the terminal clipboard **protocol** surface
([#2598](https://github.com/BestNathan/nession/issues/2598)). Every OSC 52 and
OSC 5522 parser registration — OSC 52, OSC 5522, `CSI ? 5522 h/l` and
`DECRQM 5522` — lives in `xterm/XtermEmulator.registerClipboardHost`; the
state machine is xterm-free in `clipboard/ClipboardProtocol.ts` and the
browser adapter is `clipboard/browserClipboard.ts`.
`TerminalController` is the authority gate: effects run only for the attached,
non-observer, document-visible client, and only when the ordered writer marks
the frame as live at the newest stream epoch (bootstrap/replay frames carry a
`replay` origin and are rejected). tmux reaches the same bytes on both
transports because the shipped server config
(`crates/nession-agent/src/tmux/cmd.rs`) sets `set-clipboard external` and
`terminal-features ',*:clipboard'`, and the tmux client pins
`TERM=xterm-256color` so plain attach forwards OSC 52/5522. Image clipboard
data travels only through the negotiated in-band protocol: there is no
FilesPlugin, upload, remote-file or path conversion, and an unnegotiated
image-only paste becomes an honest status-strip message instead.

The browser text-copy path is one shared owner, not a Terminal-local
implementation ([#2656](https://github.com/BestNathan/nession/issues/2656)).
`web/src/shared/lib/clipboard.ts` integrates the MIT `copy-to-clipboard`
library (v4.0.2, lockfile-pinned) and is the single implementation behind every
user-gesture text copy: ordinary UI actions and the blocked-OSC notice both call
it. The library uses the Async Clipboard API on secure origins and a
hidden-selection `execCommand('copy')` on ordinary HTTP; its HTTP branch runs
inside the call, before the returned Promise settles, so callers invoke the
owner from the activating event and never retry the legacy path from an async
rejection continuation. `copyText` reports the browser's boolean truthfully and
the library's `window.prompt` fallback stays disabled; Nession's bounded
selectable surface is the failure affordance. Automatic remote OSC 52/5522
writes remain separately authorized in `platform/terminal-runtime/clipboard`,
which keeps the negotiated MIME transfer, `EPERM`/`EIO` mapping and notices;
the Terminal adapter delegates only the user-gesture text path.

The Terminal Surface's status chrome is part of the same boundary, and since
[#2658](https://github.com/BestNathan/nession/issues/2658) it is **never
automatic**. History-degraded, input-drop, clipboard and observer notices are
reachable only through one explicit notices action in the existing Capsule; the
sentences and their actions live in a user-opened dialog
(`TerminalNoticeDetails` in `product/terminal/patterns/TerminalSurface.tsx`).
The Terminal mounts no overlay, banner, strip, badge or reserved status row, so
`[data-terminal-capsule-host]` remains the only flex-filling region and the
xterm grid, viewport and host geometry are identical in healthy, degraded,
observer, input-drop and clipboard states — including while the disclosure is
open and after a notice expires. Clipboard text is absent from the DOM until
the user opens the disclosure; expiry is keyed on the notice's `id`/`kind`, so
an unrelated parent render cannot re-arm a transient state. Diagnostics stay
observable without paint: `data-terminal-stream-state` and
`data-terminal-notices` on the always-present Terminal surface name the
runtime state and the available notice kinds (never clipboard content). The
Capsule trigger exists only while a notice does, so a healthy Terminal offers no
status action. This supersedes #2621's automatic top overlay; its
zero-reserved-height objective is unchanged, and status is still never painted
under the opaque bottom capsule (#1307).

The clipboard paths split by origin capability, not by protocol
([#2614](https://github.com/BestNathan/nession/issues/2614)). The deployed
staging origin is plain HTTP, where browsers do not expose the async Clipboard
API. Automatic OSC 52/5522 **writes** therefore cannot complete there and the
protocol answers truthfully (`EPERM`); the notice's Copy action decides the
capability synchronously and, without the async API, runs
`document.execCommand('copy')` with a scoped `copy` listener inside the click —
never an awaited `navigator.clipboard` call, which would spend the activation
before the DOM copy could run. If the command is refused, the notice offers a
bounded read-only selectable surface and says the copy was not automatic.
Native text paste and OSC 5522 image ingress are **not** secure-context gated:
they enter through the browser's `paste` event (`ClipboardEvent.clipboardData`,
`File.arrayBuffer()`), never `navigator.clipboard.read()`. HTTPS is therefore a
prerequisite for *programmatic* clipboard access only, not for clipboard
usability.

The Capsule composer's **work state** follows the same ownership rule
([#2663](https://github.com/BestNathan/nession/issues/2663)). The resting `+`
is one plain trigger in every lifecycle state: no Work Ring, badge, spinner,
pulse or reserved ambient slot, and no second decoration in its place. A
capability's work contribution flows only through the generic seam
(`app/workSignals.ts` → `resolveWorkContext` → the disclosed Context Capsule's
sensed rows); with no verified activity producer, the production binding list
is empty and the resting composer draws nothing. Presence is not work: a
foreground `claude`/`claude.exe` proves the CLI is open in the Session and may
resolve the capability to `active`, but it must not manufacture a `working`
status or the former "Working in this session" copy. The 2026-11-03 owner
decision supersedes #1347's static ambient Work Ring rule; the old ring
acceptance and its screenshots remain historical evidence.

Capsule **touch scrolling** is a mode question, not a second scroll
implementation ([#2659](https://github.com/BestNathan/nession/issues/2659)).
`CapsuleOcclusionScroll` listens on the capsule host in the capture phase — so
a claimed gesture pre-empts xterm's own `Viewport` touch listeners, which bind
on `.xterm` — decides the axis at an 8px slop, accumulates vertical travel in
pixels and emits whole lines with the remainder carried. In the normal buffer
the drag moves xterm's local viewport (`scrollLines`) and the PTY receives
nothing; in a mouse-reporting TUI or the alternate screen it re-dispatches a
synthetic `wheel` event on the terminal element, so xterm's existing wheel path
answers (a standard wheel mouse report, or xterm's no-scrollback answer) and
the handler never synthesises application-specific sequences. A horizontal
drag (the edge pager and selection keep it, and the axis stays locked for the
gesture), a second finger and a tap are not claimed, so their owners receive
the gesture unchanged.

Steady-state **lifetime ownership** of the engine is explicit
([#2879](https://github.com/BestNathan/nession/issues/2879)). Follow-bottom
scrolling is one coalesced logical job per `CapsuleOcclusionScroll`: repeated
output joins the pending double-`requestAnimationFrame` work, `dispose()`
cancels both handles, and callbacks re-check disposal before touching the
host. A host's debug/E2E `xtermInstance` reference belongs to the emulator and
is released by identity on detach, reparent and disposal, so a replaced
`Terminal` is never retained and a newer reference is never deleted; ordinary
same-Session detach/reattach keeps the Terminal and its buffer. A link-matcher
registration is one stable record whose current xterm provider is replaced in
place when the renderer is rebuilt, so disposing the public registration
releases the latest provider exactly once. These are lifetime guarantees only;
scrollback capacity, writer/reconciler bounds, detach semantics and terminal
interaction behavior are unchanged.

## Interactive Ctrl+D as client intent (#4872)

`TerminalInteractionController` remains the one owner of PTY-bound input
semantics, and since [#4872](https://github.com/BestNathan/nession/issues/4872)
it also owns one narrow product-policy exception: the plain Control+D chord is
**client intent**, consumed before encoding. The Web/App client installs
exactly one xterm `attachCustomKeyEventHandler` guard that returns `false`
after `preventDefault()` for Ctrl+D, and the capsule's
`sendChord('ctrl', 'D')` returns before `encodeTerminalChord`. Neither path
allocates an input sequence or sends a frame; repeats take the same branch. The
native CLI consumes the same chord in `forward_loop` before
`key_event_to_bytes`.

Everything else stays byte-faithful: raw `sendPtyBytes`, paste, committed IME
text, terminal replies and the explicit programmatic input API still carry
`0x04`; the encoder still maps Ctrl+D to `0x04`; Ctrl+C, other chords and the
native detach key are unchanged. The Agent, protocol and tmux never filter
`0x04`, so the policy cannot mask a programmatic EOF. The MCP explicit
`Ctrl+D` key action is programmatic input and is not affected
([#4860](https://github.com/BestNathan/nession/issues/4860)). The canonical
statement is the “Control bytes are data on every data path” and “interactive
Ctrl+D chord is client intent” pair in
`docs/design/terminal/interaction-semantics.md`.

[#4695](https://github.com/BestNathan/nession/issues/4695) SC-01 keeps
ownership of the rest of the native CLI interactive contract — Ctrl+C/Ctrl+B
forwarding, cursor/modified keys, paste, terminal replies and the Phase 1
single-reader lifetime — with only this plain Control+D chord carved out by the
owner amendment (see
[Native CLI terminal runtime and protocol convergence](native-cli-terminal-runtime-and-protocol-convergence.md)). The byte-faithful #1096/#2581 decisions remain the evidence for
every data path; they are superseded only for the interactive chord, and their
recorded acceptance is not erased.

## File-reference link activation (#3187)

Product still owns **recognition** (`product/terminal/workspaceFileLinks.ts`)
and Files owns **resolution and read**. The engine owns the two terminal facts
a link needs: the logical line under a pointer, with wrapped continuations
joined, and the cell that line's characters were drawn in.

- Recognition yields `path[:line[:column]]` with UTF-16 offsets. It accepts
  workspace-relative, `./`, `../`, absolute and quoted/stack-trace forms; the
  dot-separated extension must begin with a letter, which keeps release
  versions, IPv4 addresses, URL schemes and timestamps out.
- The mouse linkifier is xterm's. For touch, `XtermEmulator` maps a short,
  stationary tap — one finger, under the 10 px gesture slop, under 500 ms — to
  the drawn character through `XtermMetrics.logicalLinePoint`, walking a
  wrapped continuation back to its logical-line start, then runs the same
  Product matcher activation. A tap that moves or lasts longer stays with the
  scroll/selection/direction-pad owners. Activation writes nothing to the PTY,
  so an observer/read-only client can still open a permitted file.
- The navigation action belongs to the experience layouts' existing
  `CapabilityFocus` handoff; the engine never opens Files and Product never
  reads xterm cells. The Files side of the contract is recorded in
  [Files capability identity, creation context and safe mutation ownership](../web/files-capability-identity-creation-context-and-safe-mutation-ownership.md#terminal-file-reference-resolution-3187).

## Terminal Reference discovery and unified Picker/Peek (#4877)

PR [#5734](https://github.com/BestNathan/nession/pull/5734) (merged to `main` as
`ce544a322a5244719144fb01db7633807cdb6bc6`) replaces `#3187` direct click/tap
file-link activation with a capability-neutral **Terminal Reference** pipeline
across platform, product, capability, and app composition (frontend-only; zero
backend/wire changes and no real GitHub provider):

- **Passive observation (`platform/terminal-runtime/`):** `XtermEmulator`
  disables default OSC 8 activation (`allowNonHttpProtocols: false`) and
  registers a passive OSC 8 parser observer. `TerminalContentObserver` (owned by
  `TerminalController`) batches visible-first logical lines (100 ms batching,
  4 ms cooperative slice budget, 16 KiB line cap), tracks `live` vs `replay`
  origin explicitly, and emits generation invalidations on clear/rebuild. All
  `_core` access remains solely in `XtermMetrics.ts`.
- **Discovery, store and scheduling (`product/terminal/reference/`):**
  `commonRecognizers.ts`, `TerminalReferenceRegistry` (unique `capabilityId`
  and namespaced unique `view.id`, including intra-registration duplicates),
  `VerificationScheduler` (bounded concurrency/queue, dedupe, priority boost,
  TTL cache, replay cache-only, abort/scope fencing), `SessionReferenceStore`
  (cached `listForCapsule()`, multi-match hit aggregation, reflow sync,
  invalidation), `TerminalReferenceEngine`, and
  `ReferencePresentationController`.
- **Capability contributions:** **Files** (`filesReferenceContribution`,
  `FilesReferenceView`), **URL** (`http`/`https` allowlist + OSC 8), **Claude
  Code** (`claudeCodeReferenceContribution` emitting `target.kind: 'file'` so
  `~/.claude/settings.json` merges as a peer `[files, claude-code]` match,
  showing `env` key names only without secret values, and deep-linking via
  `ctx.focus` into Configuration + file + section on Web and App), and the
  deterministic `#4899` issue fixture (autonomous content recognition, no raw
  terminal text sent to verifiers).
- **Web Hover Picker & zero-PTY-bytes isolation:** `TerminalPane` removes
  legacy `workspaceFileLinkMatcher` click/tap activation. Web direct clicks
  never navigate; passive `pointermove` opens `TerminalReferenceHoverPopover`
  (sibling outside `.xterm`, with explicit `pointer-events-auto` under
  `[data-terminal-viewport] { pointer-events: none }`, stopping
  pointer/mouse/wheel propagation). Single-match references stay inside Picker.
  All 10 cells of the real PTY mouse reporting matrix
  (`none`/`x10`/`vt200`/`drag`/`any` × `normal`/`alternate`) pass in
  `terminal-io` with zero mouse bytes leaked from popover interactions.
- **Controlled SC-09 measurement (`referencePerformance.test.ts`):**
  `{"totalLines":2000,"baselineMs":0.077,"candidateMs":4.188,"sliceYields":1,"linesScanned":32,"visibleRefs":61,"recentRefs":3,"totalStored":64,"evictions":0}`.

## Context and evidence

- Requirement: [#2581](https://github.com/BestNathan/nession/issues/2581);
  implementation PR [#2583](https://github.com/BestNathan/nession/pull/2583).
- Interactive Ctrl+D intent recorded at PR
  [#4897](https://github.com/BestNathan/nession/pull/4897) exact head
  `1392fe5f755e76952d3b7be4c90b9ab20618106a`; the canonical
  rule is the “Control bytes are data on every data path” / “interactive
  Ctrl+D chord is client intent” pair in
  `docs/design/terminal/interaction-semantics.md`. Proof in that PR: Web
  unit/integration tests with the real `PendingInputQueue` (no transport
  frame, no `seqStart`/`seqEnd`, no ACK state; literal `0x04` preserved on
  raw/paste/committed-text paths), the real-CLI PTY integration test
  (Server + Agent + isolated tmux Session: repeated Ctrl+D, same Session
  incarnation, subsequent command executes, Ctrl+C and detach unchanged), and
  terminal-io browser cases for physical and capsule input on Relay and P2P.
- Canonical architecture: `docs/architecture/terminal-engine.md` at
  `df39f65fec7825903d1f9f0f87c6c63dffb03e1d` (writable-owner table, final
  dependency graph, test owners).
- `nession/no-direct-xterm` enforces the boundary: no `@xterm/*` outside the
  engine, no engine-module import from Product/UI, `_core` only in
  `XtermMetrics.ts`. Negative fixtures prove each rejected shape.
- Geometry only refits the font when the observed width changes; a height-only
  observation reuses the measured cell. The ordered writer drops a resize that
  repeats the grid it already applied, while keeping the operation in FIFO
  position so its parser-completed callback cannot overtake an earlier write.
- Workspace-link cell mapping is proved for ASCII, wide characters, combining
  sequences and wrapped continuations; out-of-range matches are dropped rather
  than clamped.
- The canonical fixture constructs through the engine's public barrel, so
  fixture and product terminal construction share the renderer/theme/metrics
  rules.
- Clipboard protocols merged at `d4dd4d4e3dbbbe8473fa3277eb38d02ba3799249`;
  canonical design state is
  `docs/design/terminal/interaction-semantics.md` (“Clipboard protocols”),
  `docs/design/design-system/patterns/terminal-surface.md` (transient states),
  `docs/design/terminal/multi-client-ownership.md` (Clipboard authority) and
  the `docs/architecture/terminal-engine.md` owner table.
- Proof at the merged ref: 31 protocol unit tests (strict base64, chunking,
  `EINVAL`/`EFBIG`/`EBUSY`/`EPERM`/`EIO`, one-time reads, the 64 MiB Kitty
  minimum write), real-parser xterm binding tests, controller authority/
  provenance tests, UI status-strip tests, the tmux server-config test, and
  terminal-io E2E. Staging Acceptance recorded Pass for SC-01..SC-11 at
  `1de6185df91526b6561fed6dce048c59eeb6abe7` (runs 40852433372 and
  40853260244).
- Status overlays merged at `7c816a909d1d748cf8c36cec934421b090a1309c`; the
  then-canonical rule was the “No Terminal height reservation” paragraph in
  `docs/design/design-system/patterns/terminal-surface.md`. The four inputs
  are reachable from `/fixture/app` and `/fixture/clipboard` (`?history=`,
  `?drop=`, `?role=`, `?clipboard=`). Measured App 390x844 and Web 1280x800:
  rows, columns, capsule host, viewport and surface boxes are unchanged for
  each notice and for all four at once, and after the clipboard notice expires.
  Staging Acceptance recorded Pass for SC-01/SC-02/SC-03 at
  `176fa0ec92509227fd413c70f6f625d5d4d90307` (run 40892078393) and SC-04 at
  `04e62467d1255121cda8ddd96e9a25147fb49828`. The automatic presentation is
  historical: #2658 superseded it with the explicit disclosure below, keeping
  the zero-reserved-height objective.
- The explicit-notices decision merged at
  `7c633f14a91ff09646c3d69f97420255bbce8548`; the canonical rule is the “No
  automatic Terminal notice” paragraph in
  `docs/design/design-system/patterns/terminal-surface.md`. Proof at staging:
  SC-01 (App 390x844 and Web 1280x800 keep identical rows, columns, capsule
  host, viewport and surface boxes across healthy, input-drop, history-degraded,
  observer, clipboard and all-four states, including after opening the
  disclosure and after expiry; no automatic overlay or notice row is mounted
  in any of them), SC-02 (Dismiss, Copy and Take control execute from the
  disclosure with zero PTY frames, and Escape returns focus to the trigger) and
  SC-03 (plain-HTTP user-gesture DOM copy carries exactly the probe text with
  `isSecureContext=false` and no `navigator.clipboard`, the write-denied state
  expires, and typing still reaches the PTY) all Pass at
  `7c633f14a91ff09646c3d69f97420255bbce8548` (run 41635932769; 73/21/20
  Playwright assertions). The declared regression E2E IDs — `fixture-app`,
  `terminal-attach-bootstrap`, `terminal-consistency-faults`, `terminal-io`
  and `ui-contract-matrix` — Pass (6/3/15/24/72 tests) at the PR head
  `54c69f6d7de3025fa52d61127c273b124803e10f` (run 41634677535), and the merged
  staging push run 41635932685 is green.
- The shared browser text-copy owner merged at
  `af8a11acb4c5d6dea09bf9a7e78d0ac1f4a4b475`; the canonical rule is the “One
  browser text-copy owner” paragraph in
  `docs/design/design-system/patterns/terminal-surface.md`. Proof at staging:
  SC-02 (a real non-loopback HTTP origin with `isSecureContext=false` and no
  `navigator.clipboard`: the Terminal OSC 52 notice copy carried a Unicode plus
  multiline payload exactly, the Environment UI copy carried its exact value,
  focus stayed on the activating button, and a refused command produced the
  bounded selectable text), SC-03 (secure-origin denied writeText+execCommand
  produced the truthful manual state, then a fresh explicit click completed the
  exact write) and SC-04 (protocol/controller/binding tests plus source checks
  for one `copy-to-clipboard` owner, version/license pinning and `EPERM`/`EIO`
  mapping) all Pass at that SHA (run 41660956251). The declared regression E2E
  IDs `terminal-io` and `fixture-app` Pass (24/24 and 6/6 tests) at PR head
  `0194d3feb67e98f810b68766a6df343cf796f3d9` (run 41659738026).
- HTTP clipboard capability merged at
  `bccd9928983ab2818a34e36cdd16d015966f7100`; the canonical matrix is the
  “Ordinary HTTP is not a secure context” section in
  `docs/design/terminal/interaction-semantics.md`. Proof: the browser Cases
  serve the exact-SHA build from a real non-loopback HTTP origin
  (`isSecureContext=false`, no `navigator.clipboard`). SC-01/SC-03/SC-04 Pass
  at staging `5166e9e588f84103a28cd5d89fa437a3667d8ede` (run 40936550084);
  SC-02/SC-05 Pass at `f255256741e0dc488d830ede98a8caf1933e76b0` against the
  authenticated staging deployment attestation (runs 40934579327, 40934973435),
  including a 5522 image SHA-256 match with zero secure-context API use and a
  DOM copy event carrying the exact text.
- The plain-`+` decision merged at
  `deb647ec128576b722d7b390c084b4614db9e23a`; the canonical rule is the
  “resting `+` carries no work state” section in
  `docs/design/design-system/patterns/terminal-capsule.md`. Proof: SC-01
  (identical trigger markup/box/icon for idle and `claude.exe`-open on Web and
  App, zero ring nodes and zero animation), SC-02 (disclosure open/close,
  keyboard, Escape, outside pointer, focus return, every Peek) and SC-03
  (active presence without a work claim; production bindings emit no signal)
  Pass at staging `276e046f1ba1b345b6e80635648febd43730658a` (run
  41592140794); SC-04 Pass at `589bdf51d7008d3f92351decff95ea4b83e1c36a`.
  The CLI-open disclosure baseline is `app-cli-open-context-disclosure.png`.
- Touch scrolling merged at
  `dab5685f536722069e3c6c62ff112d8abae3e1a5`; the canonical rule is the “Touch
  scrolling” section in `docs/design/terminal/interaction-semantics.md`, and
  the handler is
  `web/src/platform/terminal-runtime/capsule/occlusionScroll.ts`. Proof: the
  source-aligned Cases record Pass for SC-01..SC-04 at staging
  `705d511b6db150ebd7a03bf9e113a88deb72237a` (run 41601652472) — one cell of
  drag moved exactly one local line with no PTY bytes, a mouse-reporting TUI
  received the SGR wheel report, the alternate screen received xterm's
  no-scrollback wheel answer, and horizontal/multitouch/tap gestures produced
  no input; 23 source tests cover the gesture state machine and the three
  modes. Staging rolled out `ceee96d579c35fb7f66582142e38fc893d1cf144`, which
  contains the merged fix.

## Related knowledge

- [Terminal parser progress and exception reconciliation](terminal-parser-progress-and-exception-reconciliation.md) — the negotiated response-less parser-progress wire, the Agent's per-subscriber issued frontier and the exception-only reconcile recovery contract.
- [App mobile spatial navigation and Terminal touch ownership](../app/app-mobile-spatial-navigation-and-terminal-touch-ownership.md) — the App shell pager's one-contact ownership, edge band and interactive-owner deference around the Terminal.
- [Terminal tools capsule chord and command ownership](terminal-tools-capsule-chord-and-command-ownership.md) — Terminal Keys one-shot chords, Quick Commands Insert/Run, the shared upper slot and the separate fit/scroll clearances.
- [Files capability identity, creation context and safe mutation ownership](../web/files-capability-identity-creation-context-and-safe-mutation-ownership.md) — FileRef source identity, safe mutation and the Terminal file-reference resolution/line-navigation contract this engine feeds.
- [Web primitive focus treatment and visual vocabulary ownership](../web/web-primitive-focus-treatment-and-visual-vocabulary-ownership.md) — the modality-aware focus recipe for Web chrome primitives, its token owner and the regression guard; xterm's own caret/focus rendering stays with this terminal boundary.
- [Nession Sandbox policy and execution isolation architecture](../engineering/nession-sandbox-policy-and-execution-isolation-architecture.md)
- [Nession instruction architecture and knowledge ownership](../engineering/nession-instruction-architecture-and-knowledge-ownership.md)

## Limits / when to revisit

- This article covers the Web/xterm component boundary only. Backend tmux SDK
  work remains owned by #2469; session transport and stream recovery remain
  owned by #1309/#1645, with the parser-progress/reconcile contract recorded in
  [Terminal parser progress and exception reconciliation](terminal-parser-progress-and-exception-reconciliation.md);
  lease/observer semantics remain owned by the multi-client ownership design.
- Interactive Ctrl+D is consumed only on shipped interactive client surfaces
  (Web desktop keyboard, App/mobile capsule chord, native CLI key event). Do
  not generalize it into an Agent/SDK `0x04` filter or apply it to paste,
  committed text, terminal replies, the explicit programmatic input API or the
  MCP explicit key action; a new surface that forwards user keystrokes must
  make the same client-intent decision explicitly (#4872).
- Clipboard protocol scope is text OSC 52 writes plus OSC 5522 read/write with
  text or images. OSC 52 reads stay disabled by default; file transfer,
  FilesPlugin coupling and app-specific (Claude/Codex) adapters are explicitly
  out of scope — revisit only through a new owner decision.
- On plain HTTP only user gestures can write the clipboard: do not add a
  programmatic fallback (Chrome flags, hidden iframes, permission prompts) and
  do not mark the copy successful without the browser's own confirmation. The
  manual-copy surface is bounded (64 KiB); a larger payload is refused honestly
  rather than truncated.
- Do not reintroduce an ambient work marker around the resting composer. A
  future verified activity signal belongs to the `CapabilityWorkBinding` seam
  and enriches the disclosed Context Capsule; process presence is never proof
  of work, and the `+` must not reserve a slot for one.
- Touch scrolling must keep deciding ownership from the mode xterm already
  tracks; do not add a parallel buffer-scroll path for mouse-reporting or
  alternate-screen modes, and do not claim horizontal, multitouch or tap
  gestures. Sub-cell accumulation plus the slop/axis lock are what keep a
  high-frequency touch stream from jumping lines or stealing the App edge
  pager; the listener must stay in the capture phase on the capsule host so a
  claimed gesture pre-empts xterm's own touch scroll instead of racing it.
- Revisit if xterm's private render-service shape changes (the negative fixture
  and `XtermMetrics` are the compatibility point), if a second raw xterm
  consumer appears outside the engine, or if Addon/link ownership moves.
- A new Terminal status type must stay inside the Capsule's explicit notices
  disclosure. An automatically mounted overlay, banner, strip, badge, footer or
  reserved status row re-opens #2658 (and a capsule-band placement re-opens
  #1307). Status chrome is presentation only: protocol, authority and
  provenance rules stay with the clipboard protocol, `SerializedTerminalWriter`
  and `TerminalController` owners. Expiry must key on the notice's `id`/`kind`,
  not on object or callback identity, or an unrelated parent render can extend
  a transient state; clipboard text must not enter the DOM before the gesture.
- Browser text copy has one owner: `shared/lib/clipboard.ts` integrates
  `copy-to-clipboard`. Do not add another hidden-selection/`execCommand`
  implementation, call `navigator.clipboard` directly for user-initiated text,
  or re-enable the library's prompt fallback. Invoke the owner inside the
  activating event; never retry the legacy path after an awaited rejection.
  Automatic remote writes stay in `platform/terminal-runtime/clipboard` with
  their own authorization and `EPERM`/`EIO` mapping.
- The engine is internal to `platform/terminal-runtime/xterm/`; there is no npm
  package extraction decision.
