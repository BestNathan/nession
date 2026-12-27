---
name: nession
description: SOP for diagnosing and recovering from Nession failures — isolating the failing layer, interpreting HTTP and MCP error kinds, handling timeouts, and inspecting logs.
---

# Troubleshooting

## Recovery order

1. **Identify the failing layer**: credential/OAuth, HTTP path/Origin/Host,
   catalog/schema, target reachability, or owner business rule.
2. **Read live state** from the state's canonical owner on the explicitly named
   target.
3. **Act once** with the observed precondition (`expected_instance_id`,
   `expected_revision`, or `operation_request_id`).
4. **Re-read** to confirm the outcome.

## Connection diagnostics

| Symptom | Layer | Action |
|---|---|---|
| HTTP `401` with `WWW-Authenticate: Bearer` | Auth / OAuth | Verify the token matches the target surface. For standalone OAuth/CIMD after a server restart, reauthorize on the login page. |
| HTTP `404` | Path | Confirm the configured MCP path (default `/mcp`). |
| HTTP `403` on browser call | Origin policy | Add the exact browser `scheme://host[:port]` to `allowed_origins` if browser access is intended. |
| Host header rejected | Host allowlist | Set `allowed_hosts` explicitly when behind a public ingress or wildcard bind. |
| Connects, but Tool returns `isError: true` | Tool/owner | Read `error.kind` and `error.message` below. |

## Stable MCP error kinds

Failed Tool calls return:

```json
{"error":{"kind":"<kind>","message":"<caller-facing sentence>"}}
```

| `kind` | Meaning | Safe action |
|---|---|---|
| `invalid_argument` | Arguments violate the advertised schema | Fix arguments against `tools/list`; do not retry unchanged |
| `not_found` | Resource (or baseline Agent target) does not exist | Re-discover via list Tools |
| `unavailable` | Target or Server temporarily unreachable, or executor saturated | Back off and retry after verifying liveness |
| `unsupported` | Target cannot serve this Tool under the approved contract | Do not retry on the same target; pick a compatible target or upgrade |
| `timeout` | Deadline elapsed without an answer | **Inspect live state first**; never blind-retry a write |
| `conflict` | Stale `expected_instance_id` or `expected_revision` | Re-read current state and reconcile |
| `backend` | Owner refused or returned an unexpected wire response | Inspect message; escalate unexpected contract errors |

### `unsupported` reasons

- `tool_not_advertised`: target Agent does not expose this Tool.
- `tool_contract_incompatible`: target Agent advertises an older/different
  schema for this Tool name.
- `manifest_unvalidated`: target Agent's Tool manifest failed validation.
- `tool_retired`: Tool was retired and is never routed.
- `tool_not_approved`: name is not in the approved public catalog.

## Timeout and saturation recovery

- **Execution timeout**: a write may already have started or completed; a
  timeout does not imply rollback. Inspect the Session list, metadata, or
  conversation state before deciding whether to retry.
- **Executor saturation** (`unavailable`): the endpoint reached
  `max_concurrent_calls` (default 16). Reduce concurrency and back off.

## Common refusal patterns

- **Missing or wrong `agent_id` / `session_id`**: always pass an explicit
  `agent_id` and canonical `agent_id:session_name`.
- **Standalone Agent without Server**: `nession_agent_*` Tools remain
  available; `nession_server_*` Tools return `unavailable` because no Server is
  configured.
- **Registration replaced mid-call (`capability_generation_changed`)**: the
  call was not executed; re-read target capabilities and decide.
- **Unpublished Skill URI**: `skills/get` or `resources/read` refuses unlisted
  or traversal-shaped URIs with no filesystem fallback.
- **Startup fail-closed**: MCP enabled with an empty token refuses to start;
  provide a valid inbound token.

## Session state distinctions

- **Detached client**: Session is still running; reconnect or capture.
- **Offline Agent**: Session may still exist on that node; wait for
  reachability rather than recreating blindly.
- **Killed Session**: returns `not_found`.
- **Replaced incarnation**: same name with a new `instance_id`; guarded writes
  return `conflict`. Re-read `nession_agent_list_sessions` to get the new
  `instance_id`.

## Logs

- Server logs: `~/.nession/server/logs/` (including `startup/`).
- Agent logs: `~/.nession/agent/logs/` (including `startup/`).
- CLI inspection: `nession agent logs --path` / `nession server logs --path`,
  or `--since 1h --level warn`.
- Include `error.kind`, `message`, and `nession/catalogRevision` when reporting
  issues — never include tokens.
