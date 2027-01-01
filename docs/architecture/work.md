# Work V1 Architecture (#2541)

Work V1 introduces a **pure-reference, multi-source Work capability** inside Nession's existing `WorkspaceShell` / `CapabilityCapsule` model, with M:N incarnation-pinned Session bindings and A+B dispatch.

## Product & Storage Boundary

1. **Domain noun:** `Work` (not `WorkContract`). Immutable contract revisions, `definition_digest`, proposal approvals, structured `WorkCriterion` verification, and Feishu/DingTalk/Linear live adapters are deferred to future follow-ups anchored on `WorkRef`.
2. **Pure-reference principle (zero external data persistence locally):**
   - Server DB owns exactly two tables:
     - `native_works` — Nession-owned internal Works (`work_id`, `title`, `description`, `status`, `project_id`, `created_at`, `updated_at`).
     - `work_session_bindings` — M:N bindings keyed by `(work_ref_kind, work_ref_key, agent_id, session_id, instance_id)` with `relation_state` (`queued` | `active` | `done`), optional `sort_order`, and optional `dispatch_meta` (`{ provider_id, operation_request_id, dispatched_at }`).
   - External GitHub Issue titles, bodies, states, labels, authors, and URLs are **never** copied into Server DB.
   - Deleting a Native Work removes its `native` binding rows transactionally without touching bound `sessions` rows or external bindings.
   - Exited or offline Sessions retain their binding rows and render truthfully with their independent runtime state.

## Canonical `WorkRef` Contract

Owned by `crates/nession-protocol/src/contracts/work/v1.rs`:

- `native`: `work_ref_kind = "native"`, `work_ref_key = "work-<uuid>"` (canonical string `native:work-<uuid>`).
- `github_issue`: `work_ref_kind = "github_issue"`, `work_ref_key = "<host>/<owner>/<repo>#<positive_number>"` normalized to lowercase. Raw URLs, whitespace, control characters, query strings, `.git` suffixes, traversal segments, and zero/leading-zero issue numbers are rejected.

## Protocol Units

Nine Server-owned v1 operations registered in `crates/nession-server/src/server/handler/routes.rs` (one leaf handler file per unit):

- `server.work.list`, `server.work.get`, `server.work.create`, `server.work.update`, `server.work.delete`
- `server.work.binding.list`, `server.work.binding.create`, `server.work.binding.update`, `server.work.binding.delete`

Generated TypeScript projections live under `web/src/generated/protocol/core/server-work-*/v1.ts` (regenerated via `just codegen`).

## `WorkSourceAdapter`

- **`NativeWorkAdapter`** (`web/src/capabilities/work/adapters/nativeWorkAdapter.ts`): full CRUD over `server.work.*`.
- **`GithubIssueWorkAdapter`** (`web/src/capabilities/work/adapters/githubIssueWorkAdapter.ts`): reuses `crates/nession-github` (`github.repository`, `github.issues`, `github.issue-detail` from #1290) through the app-injected `WorkRuntimeBridge`. Repository `{ host, owner, repo }` is derived strictly from the active Session's live Git remote; Web never passes an arbitrary repo.
  - Structured errors (`NoGithubRemote`, `AccessDenied`, `NotAuthenticated`, `RateLimited`, `NetworkUnavailable`, `HostNotAllowed`) remain isolated to the `GitHub` tab and never block `Nession`.
  - When resolving a bound `github_issue` ref in `Current Session` or Work Detail and the live remote is unreachable, cross-repo, 404, or 403, the adapter returns `kind: 'degraded'` and the UI renders `DegradedWorkRefCard` (canonical ref, reason, Retry, external link, Unbind) with zero stale cached content.

## Layer Boundary & Dispatch Flows

- `web/src/capabilities/work/` keeps zero runtime imports from sibling capabilities (`git`, `coding-agent`) or `product/session` (`nession/no-reverse-imports`).
- `web/src/app/workspace/workRuntime.ts` injects the `WorkRuntimeBridge` into `WorkspaceContext`:
  - **Smart-Session-only invariant (#5879):** Work bindings and dispatch accept only Smart Sessions running or bound to a Coding Agent (reusing `#5707` `coding_agent_binding`). `server.work.binding.create` enforces this fail-closed via `EventStore::is_active_smart_session_incarnation`, refusing bare shell Sessions, `unbound`/`unsupported` bindings, `shell` providers, and `terminated` incarnations with `error_kind: "invalid"` and message `"Work bindings require a Smart Session running a Coding Agent"`. `WorkerLauncher` satisfies this atomically via `worker_session_provenance` before the first binding event lands. Historical bindings remain readable, updatable, and unbindable after a bound Session exits or disconnects.
  - **3-action convergence (#5879):** `Associated Sessions` exposes exactly 3 actions — `Bind Session` (Flow A-1), `Dispatch with Worker`, and `Dispatch Agent` (Flow B). Legacy Flow A-2 (`New Session` bare standalone Session creation, `NewSessionBindForm`, and `workRuntime.createSession`) has been removed. Both `Bind Session` and `Dispatch Agent` pickers filter to Smart Sessions only, display provider/activity badges, default `Dispatch Agent` to the active Session when Smart, and show clear plain-shell guidance otherwise.
  - **Flow A-1 (Bind existing Smart Session):** validates incarnation `instance_id` and rejects duplicate `(work_ref_kind, work_ref_key, agent_id, session_id, instance_id)` pairs cleanly (`conflict`).
  - **Flow B (Dispatch to Coding Agent):** reuses `agent.coding-agent.*` (#5093). Prefills an editable minimal reference-first prompt requiring explicit human review and confirmation checkbox before dispatch. Updates/creates the binding as `active` with `dispatch_meta` **only** after a successful receipt (`admitted + accepted` on v2, or `input_dispatched` / `accepted` on v1). Busy, refused, rejected, or indeterminate outcomes fail closed without modifying bindings. Session/Provider selects apply `min-w-0`/`truncate` bounding so long Session IDs never collide at `1200×748` or narrower widths.

## Collapsible Work Detail & Minimal Reference-First Prompts (#5879)

- **Collapsible Work Detail body:** `WorkDetailView` renders the compact header (title, status badge, labels, canonical `WorkRef`, external link) followed immediately by an accessible collapsible description (`aria-expanded`, keyboard toggle) that starts **collapsed by default** with a concise 1–2 line summary and length cue. `Associated Sessions` and its 3 primary actions stay above the fold at `1200×748`.
- **Minimal reference-first prompt templates:** shared single contract between `PromptComposer` (`crates/nession-protocol/src/contracts/worker/prompt_composer.rs`) and `buildWorkDispatchPrompt` (`web/src/capabilities/work/model/workRef.ts`):
  - `github_issue` default: emits canonical repo + issue number (`<owner>/<repo>#<number>` for `github.com`, or `<host>/<owner>/<repo>#<number>` for enterprise hosts), optional single-line title, and `Fetch full details and comments via: gh issue view <number> --repo <owner>/<repo> --comments`. Full Issue bodies are never inlined.
  - `native` default: emits `native:work-<uuid>`, single-line title, and `Fetch full details via MCP tool nession_server_work_get (work_id: "<work_id>").`. Unbounded descriptions are never inlined.
  - Custom template placeholders: `{{work}}`, `{{work_ref}}`, `{{work_kind}}`, `{{title}}`, `{{repo}}`, `{{issue_number}}`, and `{{work_id}}`; inapplicable placeholders are stripped cleanly and excess blank lines collapsed.

## Work MCP Tools (#5879)

Eight first-party Server-owned Work MCP tools live in `crates/nession-mcp/src/tools/` and delegate strictly to `server.work.*`:

- Read-only (`readOnlyHint: true`): `nession_server_work_list`, `nession_server_work_get`, `nession_server_work_binding_list`
- Non-destructive (`destructiveHint: false`): `nession_server_work_create`, `nession_server_work_update`, `nession_server_work_binding_create`, `nession_server_work_binding_update`
- Destructive (`destructiveHint: true`): `nession_server_work_binding_delete` (unbinds without killing the Session)

`server.work.delete` is intentionally excluded from AI MCP exposure to avoid destructive deletion of user task records. Pure-reference isolation is preserved: external GitHub Issue data is never stored in Server SQLite.

## Source-Isolated UI

`Work` is registered as an independent Workspace capability inside `WorkspaceShell` / `CapabilityCapsule` (separate provider in `app/workspace/capabilities.ts` and view binding in `app/workspace/viewBindings.ts`). Lists are isolated into three tabs:

- `Nession` (Native Works)
- `GitHub` (live Session-derived issues)
- `Current Session` (reverse lookup of bindings for the active Session incarnation)

There is no cross-source merged pagination/sorting and no top-level global route.
