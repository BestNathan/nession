# Project Agent directory picker — #4869

[Requirement](https://github.com/BestNathan/nession/issues/4869) · candidate interaction design, synthetic fixtures only.

## Scenario / fidelity contract

- **Surface.** Project create/settings, Existing Locations section, Web and App. Source baseline `origin/main` `fd82cc9e5` (2026-12-02): `ProjectLocationsEditor.tsx` (Agent Select + wrapping Directory Textarea, stacked App rows), `ProjectFormFields.tsx`, `useProjectDraftForm.ts`, `projectDraft.ts` (`{agent_id,path}` + absolute-path validation), `ProjectDialogs.tsx` / `AppProjectFormSurface.tsx` (Web wide Dialog vs App operation page). The Web crop is the real dialog composition: one dialog, one body scroll owner, footer actions. The App crop is one operation page: one header with Back, one body scroll owner, sticky full-width save. No Session is created or required.
- **Question.** Can one shared Agent-scoped directory picker serve Web and App while (a) Agent identity stays explicit, (b) autocomplete/browse/manual paste never disagree about which host is being read, (c) stale replies cannot land in another Agent, row or connection, and (d) a failed/vague read is represented honestly without turning the Project into an ownership or permission claim?
- **Entry and goal.** Open Project settings → Existing Locations. Choose an Agent, then type/paste a directory, choose an inline completion, or open Browse. The goal is one exact absolute path for that Agent stored as a declaration.
- **Representative states.** Empty path; typing with debounce/loading; candidates; no matches; browse at a readable folder, empty folder, parent, breadcrumb; missing path; path is a file; permission denied; Agent offline; unsupported Agent; slow reply then Agent switch; slow reply then row removal; connection revision advance; long path; large folder (>60 directories); legacy unchanged declaration; save blocked vs save-unverified.
- **Critical paths.** (1) Type `/Users/nathan/code/ne` on MacBook, choose `nession`, save. (2) Switch to Devbox 01 with the same text; verification/candidates restart and the declaration remains editable. (3) Browse to `empty-folder`, confirm; Browse then cancel leaves the field untouched. (4) Denied/missing/file paths block normal save; offline/unsupported save with an explicit unverified result. (5) Two rows, row A slow and row B fast: remove/switch A without A's reply overwriting B. (6) “Reconnect” invalidates in-flight replies.
- **Devices.** Web 1180 and 1024 CSS px; App 390 and 375 CSS px. Keyboard: ArrowUp/Down + Enter in suggestions, Escape closes suggestions or Browse, Tab reaches Browse/save. Touch target approximation: 44px App control band.
- **Fidelity.** `mock`: both Agent filesystems, all listing/validation answers, latency, offline/permission/unsupported states, save, toasts, request inspector. No real Server, Agent, WebSocket, filesystem, credentials, protocol binding, persistence or Session. The two Agents deliberately expose **different trees at the same absolute path** to make routing observable. Paths under `/Users/nathan` are illustrative; nothing reads the reviewer's disk.
- **Non-goals.** Creating directories, reading/writing files, shell execution, recursive search, multi-select, Agent-level ACL design, persisting verification, Session creation, changing Project CRUD/schema. The mock does not settle the production wire name, result bound or error taxonomy.

## What the mock deliberately shows

| Observation | Mock behavior | Production obligation it points at |
|---|---|---|
| Agent routing | Every request carries explicit Agent id; candidate header names the Agent | Server→Agent command must be explicitly addressed; never “any Agent” |
| Same path, different hosts | MacBook has `nession/`, Devbox 01 has `infra/` under `/Users/nathan/code` | Never merge or cache listings across Agent identity |
| Stale reply | Delayed Agent A, switch row to Agent B; A's answer is ignored and logged as stale | Key every reply by Agent + connection + row + parent + request revision |
| Row removal | Remove a row while its listing is in flight; no ghost result | Late replies must target a live row identity, not an index |
| Connection advance | “Reconnect” bumps a revision; earlier replies are dropped | Transport reconnect invalidates pending picker state |
| Manual paste | Long absolute path accepted as text and verified on blur/Enter | Picker is additive; manual entry remains first-class |
| Offline | Agent B offline; save allowed with unverified warning | Declarations predate reachability; verification is not persisted |
| Unsupported | Legacy Agent has no listing capability; save allowed unverified | Older Agents must remain usable without the picker |
| Denied | `/Users/nathan/restricted` returns permission denied | Distinguish unreadable from missing; do not widen access |
| Bounded listing | Suggestions cap at 8 + “Browse”; Browse caps at 60 with a notice | No unbounded directory dump across the wire |
| Legacy reference | Existing `{agent_id,path}` is not re-blocked merely because it is unverified | Unchanged legacy references stay editable/deletable |

Save rules in the mock: empty or invalid paths block; a newly changed path that is missing / a file / denied blocks; offline / unsupported / transport error saves as unverified with a warning. Verification is never shown as “owned” and is not persisted by the form.

## Fixture controls

`Two online Agents`, `Slow Agent A` (12s MacBook reply so a reviewer can switch while it is in flight), `Agent B offline`, `Denied path`, `Large listing` (120 directories; suggestions cap at 8, Browse at 60), `Unsupported Agent`, `Unchanged legacy path`, `Paste long path`, `Reconnect (drop replies)`. The request inspector outside the product viewport records verified / not_found / not_a_directory / permission_denied / unsupported / candidates / stale-reply outcomes.

## Verification performed for this source revision

- `node --check project-directory-picker-4869/app.js` — syntax pass.
- Chromium click-through via Playwright at Web 1180 and 1024, App 390 and 375:
  - `nession/` suggestion accepted by keyboard (`ArrowDown` ×2 + `Enter`) and by click; path becomes `/Users/nathan/code/nession` and status reads `Verified directory on MacBook.`
  - Switching the same path to Devbox 01 invalidates the MacBook result, re-checks on Devbox 01, shows `The directory does not exist on this Agent.`, and Save is blocked with `Fix a missing directory before saving.`
  - Browse opens at the current folder, lists directories first, navigates up/breadcrumb, selects an empty folder, confirms into the field, and Cancel leaves the field unchanged. A file path opens at the nearest readable parent with an explicit notice.
  - Denied path blocks Save (`Fix a directory the Agent cannot read before saving.`); not-a-directory blocks Save; offline Agent and unsupported Agent save as unverified; a missing but unchanged baseline declaration shows `Unchanged existing declaration` and remains saveable.
  - `Slow Agent A` + Agent switch while the listing is in flight: the late MacBook candidates are logged as `stale-candidates-ignored` and Devbox 01's result remains the only status. `Reconnect` advances connection revision, logs the old reply as stale, and re-verifies.
  - Two rows keep independent Agent labels and suggestion panels; removing one leaves no ghost reply; `Paste long path` wraps inside the field (no horizontal clipping) and verifies.
  - App viewport has exactly one `Project settings` heading and one Back control; the body is the single scroll owner; the footer Save is at the product bottom; 375px product `scrollWidth` equals `clientWidth` (no horizontal overflow). Web 1024 keeps one dialog with one body scroll owner.
  - Current-page console errors: 0.
- Two defects were found and repaired during this click-through: a re-entrant `innerHTML` render on focusout (now fenced), and a suggestion item stored as a path string rendered as `/` (now normalized).
- **Not proven:** production protocol shape, Server authorization, Agent filesystem boundary, real latency/timeout behavior, persistence semantics, Project CRUD regression, Acceptance. The mock has no dependency on `agent-file-list/v1`; reuse is an implementation decision, not a prototype fact.

## Run

Open `index.html` through the shared prototype static site (or any static file server). No build, no network, no dependencies beyond the shared frame assets. Fixture controls and the request inspector are outside the product viewport.
