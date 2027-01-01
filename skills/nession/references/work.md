---
name: nession
description: SOP for managing Nession-owned Native Works and pure-reference Smart-Session bindings via the 8 first-party Work MCP Tools.
---

# Work and Smart-Session Bindings

Nession models tasks with pure references (`WorkRef`):

- `native:work-<uuid>` — Nession-owned tasks stored on the Server.
- `github_issue:<host>/<owner>/<repo>#<number>` — external references only; GitHub Issue titles, bodies, states, and labels are **never** persisted in Server SQLite. Use `gh issue view <number> --repo <owner>/<repo> --comments` to read GitHub Issues on demand.

Work bindings and dispatch follow the **Smart-Session-only invariant**: bindings are accepted only for active Smart Sessions running a Coding Agent (verified `coding_agent_binding` or an atomic Worker launch). Bare shell Sessions are rejected fail-closed by the Server. Historical bindings remain readable, updatable, and unbindable after a bound Session exits.

## Available Work MCP Tools

Read-only (`readOnlyHint: true`):

- `nession_server_work_list` — list Native Works with optional `status` (`open`, `in_progress`, `done`, `archived`) and `project_id` filters.
- `nession_server_work_get` — read one Native Work by `work_id` (`work-<uuid>`). Use this when a minimal `native:work-<uuid>` dispatch prompt instructs you to fetch full details.
- `nession_server_work_binding_list` — list pure-reference bindings by `work_ref_kind` + `work_ref_key`, Session incarnation (`agent_id`, `session_id`, `instance_id`), or `relation_state`.

Non-destructive writes (`destructiveHint: false`):

- `nession_server_work_create` — create a new Native Work (`title`, optional `description`, `status`, `project_id`, `location_id`, `checkout_mode`).
- `nession_server_work_update` — update an existing Native Work (`work_id`, `title`, `status`, optional `description`, `project_id`, `location_id`, `checkout_mode`). Read current state first so omitted optional fields are not cleared.
- `nession_server_work_binding_create` — bind a `WorkRef` to an active Smart Session incarnation (`agent_id`, `session_id`, `instance_id`). Never pass raw URLs for `github_issue`.
- `nession_server_work_binding_update` — update a binding's `relation_state` (`queued`, `active`, `done`), `sort_order`, or `dispatch_meta`.

Destructive write (`destructiveHint: true`):

- `nession_server_work_binding_delete` — unbind one binding row by `binding_id` (`wb-<uuid>`). Unbinding never kills the associated Session or alters an external GitHub Issue.

Native Work deletion (`server.work.delete`) is intentionally Web/CLI-only and is not exposed over MCP.

## Examples

Fetch a Native Work referenced by a minimal prompt:

```json
{
  "tool": "nession_server_work_get",
  "arguments": {
    "work_id": "work-11111111-1111-4111-8111-111111111111"
  }
}
```

Bind a canonical GitHub Issue reference to a verified Smart Session incarnation:

```json
{
  "tool": "nession_server_work_binding_create",
  "arguments": {
    "work_ref_kind": "github_issue",
    "work_ref_key": "github.com/bestnathan/nession#5879",
    "agent_id": "agent-1",
    "session_id": "agent-1:dev-task",
    "instance_id": "11111111-1111-4111-8111-111111111111",
    "relation_state": "active"
  }
}
```

## Safety rules

1. **Fetch details on demand.** Minimal dispatch prompts omit full bodies; call `nession_server_work_get` for `native` Works or `gh issue view` for GitHub Issues.
2. **Verify Smart Session incarnation first.** Confirm the target `session_id` and `instance_id` via `nession_agent_list_sessions` before calling `nession_server_work_binding_create`.
3. **Never pass raw GitHub URLs.** Normalize keys to `<host>/<owner>/<repo>#<number>`.
4. **Unbinding is safe for running Sessions.** `nession_server_work_binding_delete` removes only the binding record.
