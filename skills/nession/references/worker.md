---
name: nession
description: SOP for Nession Workers over MCP — Server-owned reusable execution templates, Project vs Direct targets, ENV filename boundaries, monotonic revision CAS, launching Sessions with optional pure Work references, and non-destructive Phase-1 boundaries.
---

# Worker

A Worker (`worker-<uuid>`) is a **Server-owned reusable execution configuration
template**. It is not a persistent daemon process, not an Agent host node, and
not a live tmux Session.

## Ownership boundaries

- **Server-owned template**: Workers store reusable execution settings
  (`target`, `env_selection`, `provider_id`, `launch_mode`, `permission_scope`,
  `cleanup_policy`, `default_timeout_seconds`, `base_prompt`, optional
  `sandbox_profile`) with a monotonic `revision` starting at `1`.
- **ENV owns model, account, and secrets**: `model` and `account_ref` are
  rejected fail-closed (`invalid_argument` / `forbidden_field`) on Worker
  writes and runs. Reference Server ENV profiles by bare filename only
  (`*.env` from `nession_server_env_list`). Worker tools never store, expand,
  or echo ENV secret contents.
- **Pure Work references**: `work_ref` stores only `{ kind, ref_key }`
  (`native` with `work-<id>`, or `github_issue` with `<owner>/<repo>#<number>`).
  External issue bodies, titles, and URLs are never persisted in Worker rows.
- **Phase-1 non-destructive boundary**: Destructive Worker deletion is not
  exposed over MCP in Phase 1 and remains Web UI only.

## Parameter provenance

| Parameter | Where to get it |
|---|---|
| `project_id`, `location_id` | `nession_server_project_list` / `nession_server_project_get` |
| `agent_id` | `nession_server_list_agents` |
| `env_files[]` | `nession_server_env_list` (bare filenames only, never secrets) |
| `worker_id`, `expected_revision` | `nession_server_worker_list` / `nession_server_worker_get` |
| `source_session_id` | `nession_agent_list_sessions` |

## Worker Tools (5)

- `nession_server_worker_list`: list Worker templates, optionally filtered by
  `project_id`, `agent_id`, or `target_kind` (`project` | `direct`).
- `nession_server_worker_get`: read one Worker definition and its current
  `revision`.
- `nession_server_worker_create`: create a Worker with either a `project` target
  (supporting `inherit_project` or `replace` ENV selection) or a `direct` target
  (requiring `replace` ENV selection; `inherit_project` is forbidden on Direct
  targets).
- `nession_server_worker_update`: replace a Worker definition guarded by
  required `expected_revision` CAS. Stale revisions fail closed with
  `conflict` / `revision_conflict` and `current_revision` without mutating
  state. Any `follow_latest` Timers referencing the Worker re-materialize
  automatically.
- `nession_server_worker_run`: launch a live Session from a Worker template,
  optionally passing `work_ref`, `extra_prompt`, `cleanup_policy_override`,
  `source_session_id`, and caller correlation `idempotency_key`. Returns typed
  `session_id`, `instance_id`, `provenance`, optional `work_binding`, and
  `submission_receipt`.

## Workflows

### Create and inspect a Project Worker

```json
{
  "tool": "nession_server_worker_create",
  "arguments": {
    "name": "PR Reviewer",
    "description": "Reviews pull requests inside the project workspace",
    "target": {
      "kind": "project",
      "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
      "location_id": "loc-00000000-0000-4000-8000-000000000001",
      "checkout_mode": "direct"
    },
    "env_selection": { "kind": "inherit_project" },
    "provider_id": "claude-code",
    "launch_mode": "managed_acp",
    "permission_scope": "read_only",
    "cleanup_policy": "reclaim_on_success",
    "default_timeout_seconds": 900,
    "base_prompt": "Inspect the change and report findings.\n{{work}}"
  }
}
```

### Update with revision CAS

1. Read the latest `revision` with `nession_server_worker_get`.
2. Call `nession_server_worker_update` passing `expected_revision`.
3. On `conflict` / `revision_conflict`, re-read via `nession_server_worker_get`
   before retrying.

```json
{
  "tool": "nession_server_worker_update",
  "arguments": {
    "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000",
    "expected_revision": 1,
    "name": "PR Reviewer v2",
    "target": {
      "kind": "project",
      "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
      "location_id": "loc-00000000-0000-4000-8000-000000000001"
    },
    "env_selection": { "kind": "inherit_project" },
    "provider_id": "claude-code",
    "base_prompt": "Perform a thorough review.\n{{work}}"
  }
}
```

### Run a Worker against a pure Work reference

Each `nession_server_worker_run` call mints a fresh Session name. After a
timeout, inspect live Sessions with `nession_agent_list_sessions` before
retrying so you do not launch duplicate Sessions.

```json
{
  "tool": "nession_server_worker_run",
  "arguments": {
    "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000",
    "work_ref": {
      "kind": "github_issue",
      "ref_key": "example/repo#42"
    },
    "extra_prompt": "Focus on schema closure and CAS checks.",
    "cleanup_policy_override": "retain_always",
    "idempotency_key": "worker-run-1"
  }
}
```
