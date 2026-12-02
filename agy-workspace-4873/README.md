# AGY Workspace · Contextual Peek, Conversation & Raw Transcript Inspector (#4873)

- **Owning Requirement**: [#4873](https://github.com/BestNathan/nession/issues/4873)
- **Surface**: Web (`1180px` / `1024px`) & App (`390px` / `375px`) · Terminal Capsule → Explicit AGY Peek → Workspace (`Conversations`, `Messages`, `Raw Transcripts`, `Artifacts`)
- **Visual baseline**: Nession `main` `WebLayout` / `AppLayout` + `WorkspacePanel` + shared `prototype-frame-2758` (`data-nession-prototype-frame="v1"`).

## Product Question
Can the existing contextual Capsule → Peek → Workspace shell expose native Antigravity CLI (`agy`) availability, process/binding status, semantic conversation history, raw JSONL transcript inspection (including `Standard` vs `Full`, oversized records, malformed diagnostics, and stale-cursor reloads), and truthful TUI/ACP ownership boundaries **without** adding a second shell, permanent global nav, autonomous overlay, or authentication/Profile UI?

## Ownership Tree (IA Fidelity)
- **Web (`1180` / `1024`)**: `WebLayout → Sidebar (Agents + flat Sessions) + ShellMain → Terminal OR WorkspacePanel (AGY capability) + Bottom Capsule Zone (Terminal-return circle + AGY capsule)`
- **App (`390` / `375`)**: `AppLayout → one AppPageHeader (single Back owner + title) → WorkspacePanel (single scroll owner) → AGY capability-local content`
- **No competing chrome**: AGY renders zero global nav bars, zero second Back buttons on App, zero login/OAuth/Profile controls, and zero prototype badges inside `#product`.

## Fidelity Classification
- **Business data & transcripts**: `mock` (synthetic data modeled on observed `agy 1.5.21` table & JSONL schema; zero live credentials, zero real user files).
- **State transitions**: `mock` deterministic state machine covering `Bound & Idle`, `Busy (Tool Use)`, `Pending Approval (Blocked)`, `Stale Cursor (Reload)`, `Absent CLI`, `Unobservable / Offline`, `Ambiguous (2 AGY PIDs)`, plus Session switching (`agent-1:repo-a` ↔ `agent-1:repo-b` in the same cwd without misbinding).
- **Production Acceptance**: Not Acceptance evidence. Production Web/App proof belongs to `SC-08` (Chromium Playwright on merged `staging`).

## Verification
```bash
node agy-workspace-4873/smoke.mjs
```
