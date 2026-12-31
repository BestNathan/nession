---
name: nession
description: SOP for Nession Projects over MCP — Server-owned Project declarations, incarnation-scoped project_id association, Project Session creation with readback verification, and boundaries.
---

# Project

A Project is a Server-owned declaration of work resources and Session presets.
It is not an Agent, a Sandbox, an EROFS image, or filesystem ownership. A
Project can exist and be read while every referenced Agent is offline.

## What a Project declares and does not own

`nession_server_project_get` returns the Project declaration:

- `project_id`: Server-minted `project-<uuid>` (lowercase 36-char UUID).
- `name`, optional `description`, `created_at`, `updated_at`.
- `source`: optional Git declaration `{ repository_url, ref }` (branch or full
  commit SHA).
- `locations`: zero or more Existing Locations `{ agent_id, path }`.
- `session_defaults`: optional `{ shell, env_profile_ids, sandbox_policy_ref }`.
- `image_digest`: optional immutable `sha256:<64 hex>` EROFS reference.

Ownership boundaries:

- **Not directories**: Existing Locations are user-owned host paths; editing or
  deleting a Project never clones, mutates, or deletes those directories.
- **Not ENV secrets**: `env_profile_ids` stores names only; reading a Project
  never expands ENV values.
- **Not live bindings**: Project edits affect future Sessions only; existing
  Sessions own their realized bindings.
- **Not image bytes**: `image_digest` references shared immutable content.
- **Not a second Session type**: `project_id` is an optional durable tag keyed
  to the Session **incarnation** (`instance_id`), so a reused
  `agent_id:session_name` never inherits an old Project association.

## Project Tools

Inspect `tools/list` for authoritative schemas:

- `nession_server_project_list` (`{}`): list declared Projects.
- `nession_server_project_get` (`project_id`): read one full Project
  declaration (`invalid_argument` on malformed ID, `not_found` if absent,
  `unavailable` if Server unreachable).
- `nession_server_project_session_list` (`project_id`, optional `agent_id`,
  optional `force`): list Sessions currently associated with the Project plus
  `stale_agents` for any Agent that did not answer a forced refresh.
- `nession_session_create`: create a Project-scoped Session (`scope: {"kind": "project", "project_id": "..."}`, stable UUID `attempt_id`, `agent_id`,
  `name`, `target` or `location_id`, optional `checkout` (`direct` | `new_worktree` | `attach_worktree`), optional `environment`, optional `metadata`, optional `parent`).

Example Project Session create with `location_id` and `new_worktree`:

```json
{
  "scope": { "kind": "project", "project_id": "project-123e4567-e89b-42d3-a456-426614174000" },
  "attempt_id": "11111111-1111-4111-8111-111111111111",
  "agent_id": "agent-1",
  "name": "wt-task",
  "location_id": "loc-00000000-0000-4000-8000-000000000001",
  "checkout": { "mode": "new_worktree", "branch": "feat/example", "cleanup_policy": "retain" }
}
```

## Standard operating procedure: Project-scoped Session creation

1. **Resolve the Project**: call `nession_server_project_list` and
   `nession_server_project_get` to confirm `project_id` and allowed locations
   or image presets.
2. **Choose a target**:
   - Existing location: `{"kind": "existing", "working_dir": "<declared-path>"}`
     — the path must match an Existing Location `{agent_id, path}` declared on
     that Project.
   - Managed environment: `{"kind": "managed", "base_digest": "sha256:...", "toolchains": [...]}` — the Server authorizes the image/artifacts and the
     Agent prepares it; an unsupported Agent refuses fail-closed with no Native
     fallback.
3. **Choose optional environment intent**:
   - Omitted or `{"mode": "inherit"}`: resolves the Project's ordered ENV
     references at create time (must not include `env_files`).
   - `{"mode": "replace", "env_files": [...]}`: uses the supplied list exactly
     (`[]` binds no environment).
4. **Create with a stable `attempt_id`**: generate one UUID `attempt_id` per
   intended Session creation and call `nession_session_create` (with optional
   `metadata` following the bounds in `references/session.md`).
5. **Verify before dispatch**: confirm the returned `session_id`, `instance_id`,
   and confirmed `project_id` appear in `nession_server_project_session_list`
   before entering or submitting coding-agent work.

## Recovery on refusal, timeout, or unconfirmed association

- If the Agent created the Session but Project association or metadata
  confirmation failed, or if the call timed out/disconnected: **do not blindly
  recreate**.
- Inspect both `nession_server_project_session_list` and
  `nession_agent_list_sessions` to observe actual state.
- Reconcile using the same `attempt_id` if retrying is warranted; never use a
  standalone create to work around an uncertain Project create.

## Boundaries

MCP does not expose Tools to create, update, or delete Projects, or to rebind
an existing Session's Project association. If a required Project declaration is
missing from `nession_server_project_list`, report the gap to the operator
rather than creating an unbound Session and assuming it belongs to the Project.
