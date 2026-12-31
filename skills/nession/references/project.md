---
name: nession
description: SOP for Nession Projects over MCP — Server-owned Project declarations, monotonic revision CAS, UUID idempotency, unified Existing/Managed Locations, Project Session creation with readback verification, and non-destructive boundaries.
---

# Project

A Project is a Server-owned declaration of work resources and Session presets.
It is not an Agent, a Sandbox, an EROFS image, or filesystem ownership. A
Project can exist and be read while every referenced Agent is offline.

## What a Project declares and does not own

`nession_server_project_get` returns the Project declaration (and
`nession_server_project_list` returns summaries including `revision`):

- `project_id`: Server-minted `project-<uuid>` (lowercase 36-char UUID).
- `revision`: monotonic Server-owned integer starting at `1`, incremented
  atomically on every Project or Project Location mutation. Pass it back as
  `expected_revision` on writes.
- `name` (1..=120 chars), optional `description` (<=2000 chars), `created_at`,
  `updated_at`.
- `source`: optional declarative Git reference `{ repository_url, ref }` (branch
  or full commit SHA; never clones).
- `locations`: zero or more unified `ProjectLocation` entries (`loc-<uuid>`,
  max 64 per Project, at most one `is_default: true`):
  - `existing`: `{ "type": "existing", "agent_id": "...", "path": "..." }` —
    user-owned absolute directory path on that Agent.
  - `managed`: `{ "type": "managed", "agent_id": "...", "workspace_id": "ws_<uuid>", "lower_digests": [...], "base_digest": "sha256:...", "toolchains": [...] }` —
    Agent-owned persistent/EROFS Overlay Workspace. **Never accepts or exposes
    a physical host cache path.**
  - `checkout_policy`: `{ default_mode, root_protection, worktree_base_dir, default_base_ref, fetch_before_worktree }`.
- `session_defaults`: optional `{ shell, env_profile_ids, sandbox_policy_ref }`.
- `image_digest`: optional immutable `sha256:<64 lowercase hex>` EROFS reference.

Ownership boundaries:

- **Not directories**: Existing Locations are user-owned host paths; editing a
  Project never clones, mutates, or deletes those directories.
- **Not host cache paths**: Managed Locations identify Agent Workspaces solely
  by opaque `ws_<uuid>` and immutable digests.
- **Not ENV secrets**: `env_profile_ids` stores Server `*.env` filenames only
  (discover via `nession_server_env_list`); Project tools never store, read, or
  expand ENV values.
- **Not live bindings**: Project edits affect future Sessions only; existing
  Sessions own their realized bindings.
- **Not image bytes**: `image_digest` and Managed digests reference shared
  immutable content from `nession_server_image_list`; Project tools never pull
  or delete images.
- **Not a second Session type**: `project_id` is an optional durable tag keyed
  to the Session **incarnation** (`instance_id`), so a reused
  `agent_id:session_name` never inherits an old Project association.

## Project Tools

Inspect `tools/list` for authoritative schemas:

### Read and observe

- `nession_server_project_list` (`{}`): list declared Projects with `project_id`,
  `revision`, `name`, optional `description`, and `updated_at`.
- `nession_server_project_get` (`project_id`): read one full Project
  declaration including `revision` and `locations[]` (`invalid_argument` on
  malformed ID, `not_found` if absent, `unavailable` if Server unreachable).
- `nession_server_project_location_observe` (`project_id`, `location_id`): live
  Agent observation for one Location — returns `availability` (`verified`,
  `missing`, `not_a_directory`, `agent_offline`, `permission_denied`), Git
  topology and discovered worktrees (with `bound_session_ids[]`) for `existing`
  Locations, or Managed telemetry (strictly omitting host cache path) for
  `managed` Locations. Returns `availability: "agent_offline"` cleanly when the
  owning Agent is offline.
- `nession_server_project_session_list` (`project_id`, optional `agent_id`,
  optional `force`): list Sessions currently associated with the Project plus
  `stale_agents` for any Agent that did not answer a forced refresh.
- `nession_session_create`: create a Project-scoped Session
  (`scope: {"kind": "project", "project_id": "..."}`, stable UUID `attempt_id`,
  `agent_id`, `name`, `target` or `location_id`, optional `checkout`
  (`direct` | `new_worktree` | `attach_worktree`), optional `environment`,
  optional `metadata`, optional `parent`).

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

### Non-destructive writes

- `nession_server_project_create`: create a new Project declaration. Requires a
  caller-generated UUID `request_id` (idempotency key) and `name`. Optionally
  accepts `description`, `source`, initial tagged `locations[]`, link-only
  `session_defaults`, and `image_digest`. Offline Agents and absent referenced
  ENV/image names succeed with non-fatal `warnings[]`.
- `nession_server_project_update`: guarded partial metadata patch requiring
  `project_id` and `expected_revision`. **Deliberately excludes `locations[]`**
  so metadata edits never wipe Locations. Per field: omitted preserves, explicit
  `null` clears nullable fields (`description`, `source`, `session_defaults`,
  `image_digest`), and a value replaces it. Empty patches fail closed with
  `empty_patch`; stale revisions fail with `conflict` /
  `project_revision_mismatch` and `current_revision`.
- `nession_server_project_location_upsert`: create (when `location_id` is
  omitted; requires UUID `request_id`) or update (when `location_id` is
  supplied) one unified `existing` or `managed` Location, requiring `project_id`
  and `expected_revision`. Setting `is_default: true` atomically clears the flag
  on sibling Locations. Duplicate `(agent_id, path)` or
  `(agent_id, workspace_id)` fails with `conflict` / `duplicate_location`.
  Supplying `path`, `host_path`, or `cache_path` inside a `managed` Location
  fails with `invalid_argument` / `host_path_forbidden`.

### Session creation

- `nession_session_create`: create a Project-scoped Session
  (`scope: {"kind": "project", "project_id": "..."}`, stable UUID `attempt_id`,
  `agent_id`, `name`, `target`, optional `environment`, optional `metadata`).

## Prerequisite discovery chain

Before calling write tools:

1. Discover `agent_id` values via `nession_server_list_agents`.
2. Discover ENV filenames (`*.env`) via `nession_server_env_list` when setting
   `session_defaults.env_profile_ids`.
3. Discover immutable EROFS digests (`sha256:...`) via
   `nession_server_image_list` when setting `image_digest`, `base_digest`,
   `lower_digests`, or `toolchains[].digest`.
4. Read current `project_id`, `revision`, and `location_id` via
   `nession_server_project_list` and `nession_server_project_get`.

## Standard operating procedures

### Create, patch, and maintain a Project and its Locations

1. **Create a Project** (with a fresh UUID `request_id`):

```json
{
  "request_id": "11111111-1111-4111-8111-111111111111",
  "name": "Nession Workspace",
  "description": "Primary development declaration",
  "source": {
    "repository_url": "https://github.com/BestNathan/nession.git",
    "ref": "main"
  },
  "locations": [
    {
      "name": "main-checkout",
      "is_default": true,
      "kind": {
        "type": "existing",
        "agent_id": "agent-1",
        "path": "/srv/nession"
      },
      "checkout_policy": {
        "default_mode": "direct",
        "root_protection": "warn",
        "default_base_ref": "origin/main",
        "fetch_before_worktree": false
      }
    }
  ],
  "session_defaults": {
    "env_profile_ids": ["base.env"]
  }
}
```

   Replaying the exact same `request_id` and normalized payload returns the
   original Project with `replayed: true`. Reusing `request_id` with a changed
   payload fails closed with `conflict` / `idempotency_payload_mismatch`.

2. **Patch Project metadata** (using `revision` from create or
   `nession_server_project_get`; `locations[]` are untouched):

```json
{
  "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
  "expected_revision": 1,
  "name": "Nession Primary",
  "description": null
}
```

3. **Add or update a Location** (omit `location_id` + supply UUID `request_id`
   to create; pass `location_id` to update). On timeout, retry with the exact
   same `request_id` and original `expected_revision` — idempotency replay is
   checked before revision CAS so retries succeed cleanly:

```json
{
  "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
  "expected_revision": 2,
  "request_id": "22222222-2222-4222-8222-222222222222",
  "name": "managed-sandbox",
  "is_default": false,
  "kind": {
    "type": "managed",
    "agent_id": "agent-1",
    "workspace_id": "ws_12345678-1234-4234-8234-123456789abc",
    "lower_digests": [],
    "toolchains": []
  }
}
```

4. **Observe live Location state and verify** via
   `nession_server_project_location_observe` and `nession_server_project_get`
   before creating Sessions or changing `checkout_policy`:

```json
{
  "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
  "location_id": "loc-00000000-0000-4000-8000-000000000001"
}
```

### Project-scoped Session creation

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

## Recovery on conflict, refusal, timeout, or unconfirmed association

- On `project_revision_mismatch`, re-read via `nession_server_project_get` to
  obtain the latest `current_revision` and re-apply your intended change.
- On `idempotency_payload_mismatch`, generate a fresh UUID `request_id` for a
  genuinely different mutation; do not reuse a previous key for new payloads.
- If a Session create timed out or association/metadata confirmation failed:
  **do not blindly recreate**. Inspect `nession_server_project_session_list`
  and `nession_agent_list_sessions`, then reconcile with the same `attempt_id`.

## Boundaries

MCP exposes **non-destructive** Project and unified Location maintenance only:

- **Project deletion and Location deletion/removal remain Web/CLI-only**
  (`server.project.delete` and `server.project.location.delete` are
  intentionally not exposed over MCP).
- MCP does not rebind an existing Session's Project association
  (`server.session.project.set` remains Web/CLI-only).
- MCP does not expose standalone Git worktrees create/remove tools (those
  remain Web/CLI-only); use `nession_server_project_location_observe` for
  read-only worktrees discovery and `nession_session_create` for
  Session-scoped isolated checkouts.
- None of the Project tools can delete Projects, Locations, host source
  directories, ENV files, EROFS images, active Sessions, or Git worktrees.
