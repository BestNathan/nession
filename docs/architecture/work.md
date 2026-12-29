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
  - **Flow A-1 (Bind existing Session):** validates incarnation `instance_id` and rejects duplicate `(work_ref_kind, work_ref_key, agent_id, session_id, instance_id)` pairs cleanly (`conflict`).
  - **Flow A-2 (New Session):** creates a Session via `sessionsApi.createSession` and auto-binds as `active` only when creation returns a valid `instance_id`.
  - **Flow B (Dispatch to Coding Agent):** reuses `agent.coding-agent.*` (#5093). Prefills an editable prompt (`WorkRef`, `Title`, description) requiring explicit human review and confirmation checkbox before dispatch. Updates/creates the binding as `active` with `dispatch_meta` **only** after a successful receipt (`admitted + accepted` on v2, or `input_dispatched` / `accepted` on v1). Busy, refused, rejected, or indeterminate outcomes fail closed without modifying bindings.

## Source-Isolated UI

`Work` is registered as an independent Workspace capability inside `WorkspaceShell` / `CapabilityCapsule` (separate provider in `app/workspace/capabilities.ts` and view binding in `app/workspace/viewBindings.ts`). Lists are isolated into three tabs:

- `Nession` (Native Works)
- `GitHub` (live Session-derived issues)
- `Current Session` (reverse lookup of bindings for the active Session incarnation)

There is no cross-source merged pagination/sorting and no top-level global route.
