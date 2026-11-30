# TerminalCapsule

> Upstream: [`VISION.md`](../../../../VISION.md) → [`PRINCIPLE.md`](../../../../PRINCIPLE.md) → [product model](../../product-model.md) → [interaction](../../interaction/)

The TerminalCapsule is Nession's lightweight contextual interaction surface over the active Session's Terminal.

It is designed to let the user express intent without turning the Terminal into a dashboard. The capsule is conversational first, extensible second, and always subordinate to the work happening in the Terminal.

> **Decision update (2026-09-19): #748 still governs the resting capsule, but no longer defines the whole capability surface.**
> The resting capsule remains identical across capability states: no permanent capability chips or one-button-per-extension chrome.
> The `+` expansion remains the explicit Nession capability entry. However, once the user chooses a capability, Nession may
> materialize a temporary **Peek** adjacent to the capsule. (The shallower **Signal** depth this sentence originally named was
> removed on 2026-10-04: nothing emerges by observation.) Rich/full capability state then deepens into Workspace.
>
> The stable rule is:
>
> **Resting capsule stays minimal. Capability state may progressively emerge around it, then deepen into Workspace.**
>
> See [progressive capability disclosure](../../capability-emergence.md).

> **Contract:** `design/contracts/patterns/terminal-capsule.json` — measurable layout rules ([contracts.md](../contracts.md)).

## Purpose

The capsule provides one quiet place for high-level interaction with the current Session:

- conversational / natural-language intent;
- direct terminal input where appropriate;
- commands and shortcuts;
- explicit `+` expansion as the Nession capability entry;
- lightweight capability Peek surfaces that the user's own choice opens;
- context-preserving deepening from Terminal into Workspace for full capability state.

The capsule is **not** a permanent toolbar or a feature catalog. A registered capability does not receive a button simply because it exists.

## Product rule

The capsule implements three root Principles directly:

1. **Show only what matters now.** The resting state stays minimal — and identical across capability states.
2. **Let capabilities emerge from context.** Relevant/active capabilities may be discovered through `+`, then project only the amount of state justified by the current work.
3. **Prefer progressive disclosure.** The first layer shows intent; the Peek remains lightweight; full capability interaction belongs in Workspace.

## Anatomy

```text
┌─ Terminal well ─────────────────────────────────────────────┐
│  xterm / current workload                                   │
│                                                            │
│        ┌─ TerminalCapsule ───────────────────────────┐      │
│        │ [+] [ input ... ]                        [send] │      │
│        └─────────────────────────────────────────────┘      │
└────────────────────────────────────────────────────────────┘
```

The exact ordering is experience-specific. The semantic regions are:

| Part | Role |
|------|------|
| Capsule shell | Quiet floating surface anchored to the current Session |
| Primary input | Conversational / intent input; the main interaction |
| `+` / expansion affordance | Explicit entry to Nession capabilities. It keeps the resting capsule stable while allowing the reachable/relevant capability set to grow without one permanent button per extension |
| Capability Peek | Small Session-scoped summary opened by choosing a capability; it draws the smallest identifying state first, stays intentionally incomplete and usually offers a path into Workspace. The Signal depth that used to sit shallower than it was removed on 2026-10-04 |
| Primary action | Send / execute current intent |
| Terminal-local capability | Contextual Terminal-only interaction such as Terminal Keys; does not imply a Workspace view. (It is a Peek like any other since 2026-10-03 — the separate "accessory" family retired, `capability-emergence.md`.) |


### The resting `+` carries no work state (#2663)

The resting trigger is the same plain `+` in every lifecycle state — idle, Claude CLI open, or a capability reporting activity. No Work Ring, spinner, badge or other ambient work marker is painted, and none gets a reserved slot. The product owner rejected the static 270° Work Ring on 2026-11-03: it read like a frozen spinner and added noise without saying what was happening.

Contextual identity, relevance and status appear only in the Context Capsule the user opens with `+`. A foreground `claude`/`claude.exe` proves the CLI is **open** in the Session, not that a task is running; it may set the capability's active presence, never a working claim. #1347's ring acceptance and the #1455/#1458 assertions that described it remain historical evidence; this rule supersedes them at the current owner, and a genuine activity signal added later enriches the disclosed details rather than the resting composer.

## Contextual capability presence

Capabilities follow the lifecycle defined in [product-model.md](../../product-model.md):

```text
unavailable -> available -> relevant -> active
```

Lifecycle is separate from disclosure depth:

```text
Dormant -> Peek -> Workspace
```

See [capability-emergence.md](../../capability-emergence.md).

The resting capsule is identical across lifecycle states. A capability may change what `+` contains, but the capsule does not grow permanent capability chrome.

Typical progression:

| Depth | TerminalCapsule behavior |
|-------|--------------------------|
| Dormant | No capability surface |
| Peek | Compact Session-scoped summary the user's choice opens, with a clear path deeper |
| Workspace | Full capability surface; outside the capsule |

The capsule should not render a row of installed extensions.

### Example: Git

```text
Git available
  -> neutral resting capsule

user opens + and selects Git
  -> Peek: branch/worktree identity · staged/unstaged · ahead/behind · short changed-file summary

Open Workspace
  -> full Git surface: diff, staging, commit history, branches, worktrees
```

### Example: Environment (#4711)

```text
Environment available (focused Session)
  -> resting capsule unchanged

user opens + and selects Environment
  -> Peek: observed status · ordered profile count · source-changed markers
           applied revision and managed-key count · a bounded applied-key summary
           Reapply (outdated or recoverable apply error) · View all variables
           Manage binding · Retry (unavailable)

Manage binding -> this Session's existing ordered binding editor
View all variables -> this Session's applied-variable list
```

The Peek reports the **applied** environment; a changed Profile source is
`update available`, not a claim that the running Session changed. It never
shows a value unless the Agent's explicit allowlist covers that exact key, and
a present-but-hidden value is labeled as such. A Session without a binding is
still listed so it can be configured; no Session means no Environment
projection. The projection is declared by the capability beside its Peek body
(a generic `requiresSession` binding), not by a capability branch in the
capsule host.

The same model must remain generic enough for Claude Code, Codex, OpenCode, debugging, databases, Kubernetes, and other contextual capabilities.

## Progressive disclosure

The capsule participates in, but does not own, the complete capability UI.

```text
resting capsule
    ↓ + (its list leads with what context sensed)
capability entry
    ↓ choose a row
Peek
    ↓ Open Workspace
full capability surface
```

The Peek should answer what matters **now**. Full history, management, configuration, large diffs, graphs, forms, and complex multi-step workflows belong in Workspace.

A Terminal-local capability such as Terminal Keys may stop at its Peek and have no Workspace projection. On App it is *context-sensed* — a touch device with a Terminal is what makes it relevant (SC-37) — and it is not work: it never claims a working state.

### The `+` opens the Context Capsule (owner decision, 2026-10-04)

The `+` is one control with one surface, in every sense state (#1347 SC-18 /
SC-33 / SC-35 / SC-41–44). Its own pattern is
[context-capsule.md](context-capsule.md); what belongs here is how it sits on
this one.

```text
              ┌─ Context Capsule (ceiling) ───────┐
              │ sensed first, catalog below       │
              │ — one list, one scroll            │
              └───────────────────────────────────┘
                            ↕ one token
              ╭─ Conversation Capsule ────────────╮
              │ [+]  input …                  ↑   │
              ╰───────────────────────────────────╯
```

**Opening adds a surface; it does not change the capsule.** The lower Capsule
stays visible, unchanged and spatially stable — the same box it had before the
tap and after the close — and the upper one is a sibling above it, one token
away. That is the correction the owner made on 2026-10-04, and it is why the
surface is rendered inside the capsule's own dock rather than anchored to the
`+`: a popup would leave the lower Capsule behind during the App's
Conversation↔Capability exchange, and it could not be a sibling at all.

The list is **one list**: what Nession currently senses, first (work-sensed, then
context-sensed), each row carrying the capability's display identity and a
reason line — never a raw capability id — and the ordinary catalog below them in
the same scroll. There is no `All capabilities` step, and every row — sensed or
ordinary — opens that capability at Peek, which takes this same upper slot, so
selecting deepens the surface rather than stacking a third one.

It is never a Dialog and never a menu: no backdrop, no centered modal geometry,
no focus trap, no generic menu sizing. Its height is a ceiling that its content
fills up to — the pair does not resize as senses come and go, because the one
flat list gives every sense state the same rows — and overflow scrolls inside it.
When the sense that opened the surface disappears, the surface dismisses itself;
a Peek the user opened explicitly is theirs to close.

## Input modes

The current implementation may support terminal-oriented modes such as direct input, command/physical-key controls, history, paste, copy, and send.

Those modes are implementation tools beneath the product interaction model. They must not prevent the capsule from evolving into the shared conversational/contextual entry surface described here.

> **Decision update (2026-09-25): App's `input | commands` toggle was retired by `#1034`.**
>
> It was one of the implementation tools this section permits and [§Implementation migration](#implementation-migration)
> explicitly authorises converging, so retiring it changes none of the product model above — the
> terminal-oriented modes stay reachable and the composer stays the entry surface. What it corrects is
> **where** they are reached from.
>
> A mode *replaced* the composer. The model in this document, in [§Progressive disclosure](#progressive-disclosure),
> and in [capability-emergence.md](../../capability-emergence.md) is the opposite: the composer persists and
> secondary tools emerge around it. App's commands mode was a second, competing terminal-key surface that
> swapped the composer out; Terminal Keys, which `#826` had already made a projection above a surviving
> composer, is the surface that belongs. The mode is gone and the toggle with it.
>
> App also drops its permanent paste and copy controls — [§Anti-patterns](#anti-patterns) already lists
> duplicating native copy/paste as a violation, and the platform supplies both natively. Web keeps the one
> composer control that was never part of any of this: its history trigger. What is left on both
> experiences is the resting anatomy [§Anatomy](#anatomy) draws — `+` leading, one primary action
> trailing.
>
> The mode's own key popover went with it. Neither experience had enabled it for some time (its trigger
> and the mode that owned it were the same switch), so what the change removed was not a live surface but
> the last way to reach one — and, in the same pass, the code that would have drawn it. Terminal Keys is
> the surface for those keys and always was.
>
> **Decision update (2026-11-04): the terminal-tools slot (#2710).** Terminal Keys and Quick Commands
> are two explicit views the `+` entry can select, and they replace each other inside the **same** upper
> Capsule slot. While a view is open a compact header switch changes views; it takes the title's place
> rather than sitting under it, so the surface never reads as a title plus a second title, and the close
> control remains the one dismissal owner. The lower composer is unchanged by the switch.
>
> Terminal Keys is one-shot, not a chain: Esc/Tab/Space/Enter/Delete and arrows remain direct taps, the
> common shortcuts (Ctrl+C/L/R) are one tap, and Ctrl/Alt/Shift are panel state that produces one atomic
> chord with the next key. The bytes belong to `TerminalInteractionController`; the capsule owns neither
> an escape table nor a sequential-write fallback. See
> [interaction-semantics.md](../../terminal/interaction-semantics.md#terminal-keys-chords-2710).
>
> Quick Commands reads the existing saved-command owner (`server.commands.list` / `server.commands.changed`)
> and offers two separate row actions: **Insert** puts the command in the composer without Return, **Run**
> sends the command plus Return. Expanding the view executes nothing; a disconnected or uncontrollable
> surface states why an action is unavailable instead of producing a local echo. Insert and Run are not
> a new command registry.
>
> **Clearance is mode-aware (#2710, #3492).** For a normal shell without mouse tracking,
> opening + or another upper surface must not push the Terminal upward or hide its first
> rows: the panel adds a separate **two-way scroll range**. Scrolling toward the live bottom
> reveals the newest prompt above the panel; reversing the gesture first restores the
> original top rows and only then enters normal xterm history. Both limits remain reachable
> even when there is no scrollback. For an alternate-screen or mouse-reporting TUI, which
> cannot be safely panned, the same measured panel height instead **reserves real rows**:
> xterm and the authorized PTY/tmux rows follow the reduced usable height, enabling the
> application to redraw its own bottom/status/input rows above the panel. Only the
> authorized ControlLease holder may request that resize; an observer's panel never moves
> the Session. When authority or usable height cannot support a reserve, the panel becomes
> a bounded **compact** surface with an explicit Compact/Expand control. Closing or switching
> a panel derives rows from the current viewport. See
> [interaction-semantics.md](../../terminal/interaction-semantics.md#upper-panel-clearance-2710-3492).
>
> **Prototype (#2710).** The interaction was reviewed from the live preview
> `https://bestnathan.github.io/nession/prototypes/terminal-keys-commands-2710/index.html`. Its
> immutable source, the 390×844 browser pass, the gallery-navigation fix and the mock's explicit limits
> (no PTY, xterm mode encoding, tmux sizing or alternate-screen/mouse TUI) are recorded in
> [terminal-capsule-2710-prototype.md](terminal-capsule-2710-prototype.md). Production behavior is
> proved by the Repository's Acceptance Cases, not by the mock.

Preserve established terminal semantics where the user is explicitly sending terminal input:

- Enter sends/executes according to the active input mode;
- Shift+Enter may insert a newline where supported;
- IME composition must not trigger accidental sends;
- history/command popovers close predictably after execution;
- disabled attachment state makes terminal execution controls inert without turning the capsule into an alarm banner.

## Web vs App

Web and App share the same semantic capsule model while presentation may differ.

| | Web | App |
|--|-----|-----|
| Placement | Floating over/inside Terminal well, usually centered with a bounded max width | Floating inset surface respecting safe area and thumb reach |
| Primary interaction | Conversational / intent input | Conversational / intent input |
| Secondary expansion | `+` as capability entry; compact Peek density | `+` as capability entry; touch-native Peek |
| Capability presence | Same lifecycle/disclosure semantics | Same lifecycle/disclosure semantics |
| Deeper capability UI | Workspace surface with preserved Session/resource context | Workspace spatial layer/push with preserved Session/resource context |

Do not fork capability semantics by viewport. Experience-specific presentation is allowed; product meaning is shared.

## Visual contract

Derived from [`PRINCIPLE.md`](../../../../PRINCIPLE.md) and [visual-language.md](../../visual-language.md).

### Dominance

- The current work remains visually dominant.
- The capsule is refined and clearly interactive, but it must not outshine Terminal output in the resting state.
- Capability presence is intentionally lightweight. The resting capsule stays neutral; a Peek the user chose may sit temporarily above it.

### Quality through precision

The capsule should feel high-quality through:

- exact spacing and alignment;
- stable geometry during state changes;
- careful typography and icon sizing;
- subtle elevation rather than stacked borders;
- predictable motion and focus behavior;
- clear hierarchy between primary input and secondary actions.

Minimal does not mean bare or unfinished.

### Information hierarchy

- **Primary:** user's current intent/input.
- **Secondary:** send/execute and the `+` capability entry.
- **Tertiary:** the temporary Peek projection and Terminal-local accessories.

### Two axes on one control

An icon control in the capsule has a **hit target** and a **drawn affordance**, and
they are two objects rather than two values on one element.

| | What it is | Where it is declared |
|--|-----------|----------------------|
| Hit target | the box that receives the tap | the Experience control band — `category.control`'s `heightToken`, and the touch floor on App |
| Drawn affordance | the circle painted inside that box | `control.visualSize`, named per Experience by `pattern.terminal-capsule`'s `visualSizeToken` |

The axes are split because the two platforms disagree about them. On App the control band
*is* the touch floor, and a hit target may never go below it — correctly — but painting the
whole band makes every secondary icon action read as a primary button, which is what
[§Dominance](#dominance) and [§Information hierarchy](#information-hierarchy) are asking it
not to do. On Web there is no touch floor, so the drawn affordance may fill the control it
sits in and the split is a no-op.

**Two DOM nodes, not one class.** Every geometric assertion in the contract
(`expectTokenHeight`, `expectTouchTarget`) measures the element it is handed, so a smaller
painting inside the same box is only measurable on a second node — a class that named a
smaller band on the *same* element would have shrunk the tap target instead, which is the
opposite of the requirement. The gate fails a control whose painting reached its hit target,
so the split cannot converge back silently. Values live in
`design/tokens/experience/*.json`; this document names the tokens and never their numbers.

### Surface treatment

- Floating-control elevation without decorative border stacks.
- Capsule radius from semantic design tokens.
- The dock has **one upper visual family**. Context and Peek replace each other
  in the same upper slot and therefore use one Nession-owned surface recipe:
  material, radius, elevation/blur, horizontal bounds and inter-Capsule gap do
  not change when the content deepens.
- On Web, that upper slot aligns with the Conversation Capsule shell itself. The
  reciprocal Workspace destination circle is a separate dock column and does
  not widen the upper Capsule.
- Peek capabilities own the body they contribute, not the host chrome around
  it. Header/title/dismiss/Workspace destination and standard host actions
  remain Nession-owned.
- Writing typography and chrome typography are different roles: the composer
  may keep the input size required for writing/mobile input, while Context/Peek
  host chrome consumes semantic typography roles rather than the composer font.
- Avoid nested cards inside the capsule.
- Motion communicates state changes; it does not celebrate routine actions.

## Anti-patterns

- One permanent button per installed extension.
- A toolbar that keeps growing as Nession gains features.
- Automatically opening a full capability panel because a tool was merely detected.
- Treating `+` as a static feature menu unrelated to the current context.
- Duplicating native copy/paste/selection actions as Nession capabilities.
- Reproducing full Git/Claude/Workspace capability clients inside the Terminal Peek.
- Multiple competing primary actions in the resting capsule.
- Capability-specific colors/layouts that fragment Nession's visual language.
- Large persistent chrome that reduces the Terminal viewport.
- Hard-coding Claude Code semantics into the generic capsule.

## Relationship to Workspace

The capsule and Workspace are complementary:

- **Capsule / Session layer:** what is relevant or happening now.
- **Workspace layer:** broader resources, available/relevant capabilities, locations, configuration, and state for the logical work.

A capability may therefore be discoverable in Workspace before it earns Session-level presence.

When Terminal presence is earned, Nession should deepen through Peek → Workspace while preserving context.

See [workspace.md](../../workspace.md) and [capability-emergence.md](../../capability-emergence.md).

## Implementation migration

Existing `InputComposer`, `CommandsComposer`, terminal quick keys, and related contracts should be treated as implementation assets to converge rather than as the permanent product boundary.

Migration should preserve terminal reliability while changing the semantic ownership of the capsule from "terminal quick-input toolbar" to **contextual interaction surface**.

Where existing executable contracts encode assumptions that conflict with this document, update those contracts in a follow-up implementation change rather than weakening the product model.