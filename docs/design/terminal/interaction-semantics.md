# Terminal interaction semantics (#1096)

> Requirement: [GitHub #1096](https://github.com/BestNathan/nession/issues/1096).  
> Upstream: [terminal-surface.md](../design-system/patterns/terminal-surface.md).

One **TerminalInteractionController** owns PTY-bound bytes: keyboard (via xterm `onData`), semantic special keys (via xterm helper keyboard events), paste (`terminal.paste`), and committed IME text (`terminal.input`). UI adapters must not embed VT escape tables.

**Control bytes are data on every data path.** Every byte a data-producing interaction supplies — xterm `onData`, paste, committed IME text, terminal replies, and the explicit programmatic input API — reaches the PTY unchanged, `0x04` included. Nession never infers disconnect from a byte it receives.

**The interactive Ctrl+D chord is client intent, not data (#4872).** Plain Control+D pressed on an interactive client surface — the Web desktop keyboard, the App/mobile Terminal Keys capsule chord, and the native CLI key event — is consumed by that client before an encoder, Input Sequence allocation, or transport frame exists. It never reaches the PTY, so the accidental-EOF path that could end a one-pane Session is closed; key repeats are the same intent and are consumed the same way. This is the one deliberate exception to "every keyboard byte is forwarded," and it is owned by the client intent layer: the Agent, protocol, and tmux still treat any `0x04` they do receive as ordinary pane data, and no Agent/SDK filtering is introduced. Alt/Cmd variants are different chords and are untouched: Alt keeps its ESC-prefixed bytes, and Cmd/Meta produces no terminal byte; Ctrl+Shift+D is consumed as the same physical shortcut even though xterm does not encode it as `0x04`. Interactive Ctrl+C keeps its cancel semantics, and native CLI detach remains its explicit detach key, unchanged by this policy. The encoder itself still maps Ctrl+D to `0x04` for raw and programmatic callers.

**Reconciled scope with #4695 SC-01 and #4860.** [#4695](https://github.com/BestNathan/nession/issues/4695) SC-01 keeps ownership of native CLI interactive forwarding for every other control (Ctrl+C, cursor/modified keys, paste, mouse and terminal replies), of the Ctrl+B detach-versus-forwarding contract that issue already records, and of the Phase 1 single-reader/lifetime work; its owner amendment carves out only the plain Control+D key event consumed here and changes none of that phase's remaining contract. [#4860](https://github.com/BestNathan/nession/issues/4860) keeps ownership of the programmatic explicit-key API: an explicit `Ctrl+D` action is still data and still writes `0x04` through the Session writer, subject to the existing terminal exit policy. The historical #1096 and #2581 byte-faithful decisions remain the evidence for every data path; #4872 supersedes them only for the interactive chord and does not erase or reinterpret their recorded acceptance.

**Bracketed paste is xterm's mode, not an adapter's.** Paste enters through `terminal.paste`, so the wrapping follows whatever `?2004` state the terminal is in. An adapter that wraps a paste itself would be a second, disagreeing encoder. Desktop clipboard reaches it through xterm's own textarea; mobile through `MobileImeInput`; there is no capsule paste path by design (`terminal-capsule.md` §Anti-patterns).

**The application's terminal state reaches xterm unmediated — and that is a property of the attach transport, not of this layer.** Almost everything below is a measurement of what happens when it does not, and the whole section exists so the next reader does not re-derive it.

Under `AttachMode::control` (the default, #321 S3) the agent pipes the pane's own output, so `mouseTrackingMode`, `buffer.active.type` and bracketed-paste state are **the application's**. A shell never enters the alternate screen and keeps its scrollback; a TUI enters it because it asked; `shouldScrollLocally()` (`occlusionScroll.ts`) reads a mode that distinguishes, which is what it was written for.

Under `AttachMode::plain` — still selectable, and the only mode this section's measurements are true of — tmux's *client* owns the outer terminal and does two things unconditionally on 3.6b: it enters the alternate screen (`?1049h`; `smcup@` overrides and `alternate-screen off` were measured not to prevent it) and it enables mouse reporting, because nession sets `mouse on` at Session creation. So xterm is never on its normal buffer and `mouseTrackingMode` is never `none`, and `shouldScrollLocally()` is dead code there. **The scrollback and mouse criteria are unreachable under `plain`**, which is why they are stated as Control-only rather than as an open question. `#{mouse_any_flag}` exposes the application's own request to the agent — and so do the rest of the mode flags, which is now the route that was taken: `TmuxOps::pane_mode_flags` reads them and the attach bootstrap replays them into a client that rebuilt its terminal. See [scrollback-bootstrap.md](scrollback-bootstrap.md#what-a-capture-cannot-carry).

**The deterministic fixture** (`e2e/fixtures/pty-probe.sh`) is the correctness gate: it enters a terminal mode with real DECSET and echoes the exact bytes it receives, so a browser test reads `ESC O A` as `^[OA` and `ESC [ A` as `^[[A`. Real applications are smoke tests, not the specification. Four of its six modes — `altscreen`, `bracketed-paste`, `mouse-vt200`, `mouse-sgr` — **cannot discriminate under `plain`** for the reason above; their truth lives on the tmux side there, so a browser assertion over them would pass for the wrong reason. Under `control` they do discriminate, which is what the browser coverage for them exercises.

## Clipboard protocols: OSC 52 and OSC 5522 (#2598)

Text paste stays exactly as above: it enters through `terminal.paste`, and xterm's bracketed-paste mode decides the wrapper. **Protocol clipboard is a separate path**, owned by `platform/terminal-runtime/clipboard/`. `XtermEmulator` registers the parser handlers and forwards OSC 52, OSC 5522 and private mode 5522 together with the ordered write's provenance; `ClipboardProtocol` owns the state machine and writes protocol replies through the PTY input channel.

- **OSC 52** writes text to the browser clipboard. A read (`?`) is never answered: remote output cannot read the local clipboard.
- **OSC 5522** is the Kitty MIME-aware protocol. `CSI ? 5522 h/l` enables/disables paste-event mode, `CSI ? 5522 $ p` is answered truthfully (1 set / 2 reset), and a user paste announces the offered MIME types with a one-time password. A TUI `type=read` that echoes that password receives `status=OK`, ≤4096-byte `DATA` packets and `DONE`; `type=write`/`wdata`/`walias` replace one clipboard item carrying every representation. Invalid base64/padding, packet ordering, size or concurrency produce the protocol's documented `EINVAL`/`EFBIG`/`EBUSY`/`EPERM`/`EIO` replies, and an errored write stays discarded until a new `type=write`.
- **Provenance is the ordered writer's, not React's.** `SerializedTerminalWriter` carries `{source: live|replay, streamEpoch}`; bootstrap/replay writes and frames from a superseded epoch never cause a clipboard effect or paste announcement.
- **Authority is the Controller lease, not attach.** Only an authorized, foreground (visible) client may perform an effect; an observer performs none and sends no protocol replies. A read requires the one-time password minted by that client's own user paste.
- **No upload fallback.** Image bytes travel only as OSC 5522 MIME data through the PTY. A TUI that has not enabled 5522 gets no image data; an image-only paste is not sent, and the surface states that the protocol is unsupported.

### Ordinary HTTP is not a secure context (#2614, #2656)

The deployed staging origin is plain HTTP, where browsers do **not** expose the async Clipboard API. Clipboard writes still enter the one shared browser owner (`shared/lib/clipboard`, which integrates `copy-to-clipboard`):

- **Automatic OSC 52 text** invokes the shared library's synchronous legacy `execCommand('copy')` path without requiring a user click. Chromium may permit it; the browser's actual result decides. A completed write is silent (no notice); a refusal produces the existing actionable Copy notice. A remote emission cannot manufacture user activation, so Firefox/Safari policy may still refuse.
- **OSC 5522 binary/MIME writes** are explicitly refused on HTTP (`EPERM`) because the text fallback cannot carry arbitrary representations; the protocol's existing notice/behavior is preserved.
- **User-gesture text copy** — ordinary UI and the copy notice's action — invokes the same shared owner inside the click. On HTTP the library's hidden-selection command runs before its Promise settles; on a secure origin it uses the async API. A caller must not await unrelated work first, and a refusal shows the bounded selectable surface rather than a false success.

Text paste and OSC 5522 image ingress still enter through the browser's native `paste` event and `ClipboardEvent.clipboardData` (`DataTransfer.items`, `File.arrayBuffer()`), which are not secure-context gated. `navigator.clipboard.read()` is never used.

HTTPS is required for the async Clipboard API and binary OSC 5522 writes. It is not required for user-gesture text copy, native paste/image ingress, or the automatic OSC 52 legacy attempt: on HTTP those work when the browser permits, and every result is reported truthfully.

## Touch scrolling (#2659)

A single-finger vertical drag scrolls the terminal, and which answer that is comes from the mode xterm already tracks — the same question `shouldScrollLocally()` answers for a desktop wheel:

- **Normal buffer with scrollback and no mouse tracking** — the drag moves xterm's local viewport. `CapsuleOcclusionScroll` takes it with `preventDefault` and calls `scrollLines`, so the PTY sees nothing and the follow/history layout mode moves with the viewport.
- **Mouse-reporting TUI, or the alternate screen** — the drag is re-dispatched as a `wheel` event on the terminal element, which is xterm's own wheel path: a mouse-reporting application receives the standard wheel mouse report, and the alternate screen gets xterm's answer (there is no local history to take). The touch handler never synthesises application-specific sequences.
- **Not claimed:** a horizontal drag (the App edge pager and terminal selection keep it — the axis is locked at the 8px slop and never re-opened mid-gesture), a second finger, and a tap. No `preventDefault` is called for those, so their owners receive the gesture unchanged.

Vertical travel accumulates in pixels and emits whole lines (16px cell = one line in the fixtures), carrying the remainder: a high-frequency touch stream must not turn each 1px move into a line jump. Sub-slop movement before the axis is decided is absorbed.

## Terminal Keys chords (#2710)

Terminal Keys is a key surface, not a second interaction model. A direct key
(Esc/Tab/Space/Enter/Delete/arrows) is a semantic key: the interaction runtime
encodes it from the terminal's current modes, so DECCKM still decides an
unmodified arrow's bytes.

A **one-shot modifier** (Ctrl/Alt/Shift) is panel state, not a terminal keypress.
Selecting one sends nothing and opens the A–Z selector; the next compatible key
produces **one atomic chord** through `TerminalInteractionController.sendChord`
and clears the modifier. Cancel clears it without a write. The mapping mirrors
xterm's own keyboard evaluator for the exposed set: Ctrl+letter is the C0
control byte, Alt+letter the ESC-prefixed meta form, Shift+Tab `CSI Z`, and a
modified cursor/Delete key the mode-independent `CSI 1;<modifier>` form. The UI
holds no escape table. The one chord the interaction runtime consumes instead of
encoding is Ctrl+D (#4872): it clears the one-shot modifier, allocates no input
sequence, and sends no bytes.

There is no key chain. The old long-press chain accumulated keys and sent them
one after another, which is not a chord; it is retired, and ordinary taps keep
their existing path. Chords are owned by the interaction runtime, so a UI
adapter cannot invent an escape string, a sequential write, or an IME-dependent
keydown.

## Upper-panel clearance (#2710, #3492)

The Capsule publishes two independent measures:

- **Fit occlusion** (`--nession-local-terminal-capsule-occlusion`) is measured
  from the composer shell. It controls the base viewport fit and never absorbs
  the temporary upper panel by itself.
- **Panel clearance** (`--nession-local-terminal-capsule-panel-clearance`)
  measures how far the highest open surface rises above the composer. How it is
  spent depends on the application's **actual terminal modes**.

### Mode-aware policy (#3492)

| Terminal state | Policy | Behavior |
| --- | --- | --- |
| Normal buffer, no mouse tracking | `scroll-clearance` | #2710's reversible local visual pan. xterm rows, PTY and tmux size are unchanged. |
| Alternate screen | `viewport-reserve` | The measured panel clearance reduces the **usable grid height**, so xterm rows and the authorized PTY/tmux rows follow the reduced height and the application redraws its own bottom/status/input rows above the panel. Columns stay canonical. |
| Normal buffer with mouse tracking | `viewport-reserve` | Same reserved-height path; the application keeps wheel/pointer ownership. |
| No resize authority or too little usable height | `compact fallback` | The panel is bounded and offers an explicit Compact/Expand control instead of silently covering the TUI's rows. |

The policy is derived from `buffer.active.type` and the mouse-tracking mode that
xterm already tracks. It is never inferred from process names. A mode transition
re-selects the policy without remounting the terminal; closing the panel derives
rows from the **current** viewport, never a remembered size.

A reserve is Session-global. Only the authorized ControlLease holder may request
the row change through the existing authoritative resize flow; an observer's
local Peek publishes no resize and cannot move the Session's geometry. Stable
final geometry is published (deduplicated rows and the existing resize debounce)
so animation, repeated observations and mode flips do not spam the PTY.

### Scroll clearance (#2710, normal shell)

The following remains the contract for the normal-buffer/no-mouse policy:

**Under scroll-clearance, a panel opening must not automatically push xterm
content upward.** The existing screen origin and any current history anchor
remain where they were.
The user can then swipe toward the live bottom to spend the panel scroll range
and reveal the newest prompt above the panel. Swiping the other way first
**recovers the original top rows**, then continues into real xterm history.
Moving in the reverse direction first returns to the buffer's live bottom and
then raises the screen into the expanded-panel clearance. Thus both boundaries
remain reachable, even when xterm has **zero scrollback lines**. This replaces
the old rule that held a full-height `translateY` offset while browsing
history: that rule clipped the top rows with no way to recover them (#2710
post-acceptance report).

Only the **normal local buffer without mouse tracking** uses this visual range.
Alternate-screen and mouse-reporting TUI modes own their screen and wheel/mouse
input, so they take the `viewport-reserve` policy above instead of a transform.
Under scroll-clearance the visual range must not change xterm rows, the PTY
size, tmux pane size or cursor coordinates; touch gestures owned by the
direction pad and App navigation keep their existing priority. A viewport or panel height change may clamp
the visual pan to the new clearance, but must not invent an auto-follow jump
while the user is browsing history.

The implementation needs regression evidence for these boundaries:

1. Panel opens over a live prompt **without immediately moving the screen**.
2. A downward drag recovers the original first visible line before scrolling
   history, including when the xterm buffer has no scrollback.
3. An upward drag can reach the latest output above the panel; both directions
   work continuously on the same gesture.
4. Closing/switching panels restores current-viewport rows, and mode
   transitions between the normal shell and a mouse-reporting/alternate-screen
   TUI select the correct policy without a stale transform or remount.
5. A mouse-owning TUI keeps its wheel/touch input; opening the panel does not
   consume or redirect it.
6. An observer's panel never requests a resize; an unavailable or too-small
   reserve exposes the compact/expand fallback rather than covering the TUI.

## Touch direction pad (#2657)

A stationary single-finger hold inside the Terminal viewport arms a compact four-direction dial. The gesture is a **terminal input accelerator**, not cursor repositioning: each direction is forwarded as the semantic key a physical arrow would produce, through `TerminalInteractionController.sendSemanticKey` (via `TerminalController.sendPhysKey`). The pad never writes ANSI bytes, fakes a `KeyboardEvent`, moves the local xterm cursor, or bypasses the input lease, so application cursor-key mode (DECCKM), `onData`, the observer gate and the existing Terminal Keys path all apply unchanged.

- **Before arming** (≈380 ms): nothing is prevented or stopped. A tap, a quick swipe, native scrolling, the App's edge pager and text selection keep their gestures. A pending touch that travels past ~12 px is surrendered to whichever native gesture won.
- **After arming**: the pad claims the tracked `Touch.identifier` in the shared ownership registry and consumes every move, end and cancel for that finger. It registers a non-passive capture-phase move listener, calls `preventDefault()` and `stopImmediatePropagation()`, suppresses the compatibility click, and locks the terminal scrollback offset for the gesture. `useSwipePager` and `CapsuleOcclusionScroll` consult the registry rather than relying on listener registration order, so a shell or scroll owner that started earlier stands down.
- **Direction**: a ~24 px enter / ~17 px exit centre dead zone and a 1.28 axis preference stop diagonal chatter. Returning to the centre stops repetition; leaving it again emits one new key.
- **Repeat**: the clock is anchored to the last **emitted key**, not the last touchmove, at 1/2/4/8 keys per second across ~48/76/108 px with ±5 px band hysteresis. A speed change re-anchors the next tick and never emits an immediate extra key; a late timer emits at most one key, so a suspended tab or a frame stall cannot produce a burst.
- **Release/cancel**: end, cancel, a lost input lease (observer/reconnect/route switch), visibility loss, `pagehide`, a second finger or unmount stops the clock, drops the claim and removes the guide. The browser's long-press callout is suppressed only while the pad owns the finger; ordinary long-press semantics and pinch are not disabled globally.
- **Target lifetime**: a native touch keeps targeting the element that received `touchstart`. Production touches land on xterm's canvas/screen node, which persists across buffer updates; the adapter also watches the initiating target and cancels if it leaves the document (for example a renderer swap), rather than leaving a gesture with a lost end.

The dial is transient and non-interactive (`pointer-events-none`); Terminal Keys remain the visible, keyboard-reachable fallback. The App's 28 px edge band stays shell navigation's: the App layer supplies the exclusion predicate, and the pad never arms inside it.

**Prototype:** the interaction was approved from the pinned mobile mock at `6f5abbf02395390deb933c0a8478eb17d593a4c6` on the shared `prototype` branch (issue #2657, product review 2026-11-03). The production implementation preserves its decisive invariant — the initiating touch target stays connected for the whole gesture — while the mock itself is not production code.

**Out of scope here:** multi-client resize authority (#1095), durable replay (#1094), and the attach bootstrap and local scrollback sourcing ([#321](https://github.com/BestNathan/nession/issues/321)).
