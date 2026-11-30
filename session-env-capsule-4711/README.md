# Session Environment Capsule — Requirement #4711

Interactive prototype for the **Environment capability in the Terminal
Capsule**: Context Capsule entry → Environment Peek → existing Environment
Workspace, with an applied-variable view, Reapply and the ordered binding
editor.

- Requirement: <https://github.com/BestNathan/nession/issues/4711>
- Artifact: [`index.html`](./index.html) (standalone; open through the shared
  prototype frame)
- Decision this mock supports: **required before production interaction design
  relies on the Capsule-to-ENV flow** (Issue § Prototype)
- Status of this revision: source authored and browser-checked. The trusted
  Pages publication at source SHA
  `c27721c227adca63aea4e3be613829da7c91222c` was read back from
  `prototypes/manifest.json` and opened at
  <https://bestnathan.github.io/nession/prototypes/session-env-capsule-4711/index.html>.

## The question

Does a Session-scoped Environment belong in the Terminal's `+` entry, and can
the Peek report the **applied** environment without pretending that a changed
profile source is already live? Can Reapply, binding management and the
applied-variable list deepen into Workspace while preserving the Session and the
same Terminal, on both Web and App?

The mock settles these behaviors:

1. Environment is offered for a focused Session, including an empty binding; a
   Session-less product does not offer it.
2. The Peek reports ordered profiles, observed status, applied revision,
   managed-key count and a bounded applied-key summary. A present value stays
   hidden unless the Agent's explicit allowlist covers that exact key.
3. Source freshness and runtime convergence are separate. “In sync · update
   available” is a valid simultaneous state; only an explicit Reapply moves the
   applied value.
4. Manage binding lands on the Session's existing ordered editor. Cancel sends
   nothing. A revision conflict preserves the draft, re-reads the base and
   requires a second explicit Apply.
5. View all variables lands on the same Session's applied-variable list; the
   editor's “latest source preview” is labeled as source, not as applied.
6. Web→App→Web changes the actual composition (Sidebar/terminal well vs App
   layer with one header/Back), not only the outer frame width.

## Scenario walkthrough (real browser)

The external review controls drive synthetic state; nothing inside the product
mentions the harness.

| Scenario | Product observation |
|---|---|
| In sync | Peek: `In sync`, 1 profile, applied revision 12, 4 managed keys; `MODE old`, `DB_PASSWORD value hidden`, `EMPTY_FLAG empty`. |
| Update available | `In sync · update available`; profile `staging.env` marked `source changed`; applied `MODE old`. Reapply → Applying → Waiting for the next shell prompt → In sync; applied `MODE new`. |
| Pending shell | Applied revision 13, shell 12, status “Waiting for the next shell prompt”. |
| Empty binding | Peek says “No profiles are bound to this Session”; Manage binding opens an empty draft. |
| Apply error | Status error with the Agent's reason and an enabled Reapply. |
| Unavailable | Status unavailable; Retry is offered; Manage/Reapply are disabled. |
| Revision conflict | First Apply preserves the ordered draft, shows the conflict note and re-reads base revision 13; a second Apply commits revision 14. |
| Reviewer fixtures | External commit advances the revision and updates the open Peek **in place** (the upper-slot element is preserved); offline disables mutation; switching Session mid-Reapply leaves the prior Session's late completion fenced (new Session stays `in_sync`, revision 4). |

Critical path checked interactively:

`+` → Environment → Peek → Reapply (applying → pending shell → in sync) →
Manage binding → add/reorder → Cancel (no change) → Apply → shell convergence →
View all variables → Terminal return with the same Session.

## Viewport and geometry evidence

Measured in Chromium through the Playwright browser, not inferred from source:

| Selection | Product content | Mode | Result |
|---|---|---|---|
| Web 1180 | 1180 × 760 CSS px | Web (sidebar + terminal well/workspace) | 1:1, no transform |
| Web 1024 | 1024 × 760 | Web | 1:1 |
| App 390 | 390 × 844 | App (no sidebar; one page header/Back) | 1:1 |
| App 375 | 375 × 844 | App | 1:1 |

At a 960 px reviewer browser with Web 1180 selected, the stage had
`scrollWidth 1218`, `clientWidth 881`; scrolling reached `scrollLeft 0` and
`337` (the maximum), so both product edges were reachable and the device stayed
1180 px. Switching `Web 1180 → App 390 → Web 1180` without a reload changed the
product composition to App and back (Sidebar display `none → flex`).

App vs Web ownership in the mock:

- Web: Sidebar + terminal well/workspace; the Peek is the upper slot above the
  conversation composer.
- App: no desktop Sidebar; the App layer uses one page header and one Back for
  the Workspace depth; the capability adds only its content and its own dirty
  guard state.
- In both, the Workspace bottom capsule offers the reciprocal Terminal
  destination; the Peek's own close control is the only dismissal owner.

## Fidelity classification

- **Visual:** local snapshot of `design/generated/web.css` tokens in
  `tokens.css` (shell space, rhythm, icon/control sizes, type roles, neutral
  surfaces). Layout follows the product's current Capsule/Workspace grammar but
  is an HTML approximation, not a pixel-matched production component.
- **Behavior:** mock state machine; the Terminal is plain DOM text, **not**
  xterm or tmux. Column fitting, alternate-screen/mouse TUI clearance, PTY
  behavior, IME, touch keyboard and real apply latency are not modeled.
- **Data:** every Session, profile, revision and value is synthetic. The
  “allowlisted” `MODE`/`CAPSULE_PUBLIC` values demonstrate display policy; the
  redacted `DB_PASSWORD` and empty `EMPTY_FLAG` demonstrate denial and empty
  states. No secret fixture is real.
- **Backend:** no Server, Agent, tmux, WebSocket, profile file or MCP call is
  contacted. The external-invalidation fixture is local only.

## Deliberate non-goals

- No second Environment store, no raw secret reveal/copy, no arbitrary process
  environment editor.
- No profile library redesign and no duplicate binding editor; Manage binding
  is the existing Session-first Workspace destination in the mock.
- No resting-capsule badge, chip or automatic Peek. The `+` remains the only
  entry; the upper surface is user-opened.
- No production Acceptance claim. Real runtime/browser proof belongs to the
  exact-SHA PR Gates and staging Acceptance Cases.

## Verification log

- Static: `node -e "new Function(...)"` parse check for `app.js`; HTML/CSS/JS
  load with no application console errors (a favicon 404 from an early
  navigation was fixed with an inline data icon).
- Browser: Chromium (Playwright) desktop 1180/1024 and App 390/375; walked the
  primary flow, empty/pending/error/unavailable, conflict, external
  invalidation, offline and mid-flight Session switch; measured the viewport
  table above.
- Not verified: Pages publication SHA until the shared branch is pushed and the
  manifest is read back; real xterm/tmux/PTY; production readiness of the
  protocol or Agent redaction.

## Source pin

- Published interaction source: `c27721c227adca63aea4e3be613829da7c91222c`
  (the commit the verified Pages preview above was built from).
- Immutable source:
  <https://github.com/BestNathan/nession/blob/c27721c227adca63aea4e3be613829da7c91222c/session-env-capsule-4711/index.html>
- A later README-only correction does not change the mock; re-check
  `prototypes/manifest.json` before citing a newer preview.
