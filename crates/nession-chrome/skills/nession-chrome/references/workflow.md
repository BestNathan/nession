---
name: nession-chrome
description: Operational SOP for Chrome instance lifecycle, tab observation, exclusive lease management, interactive browser actions, and recovery.
---

# Chrome Operational Workflow

## Prerequisites

1. Resolve an `online` target `agent_id` via `nession_server_list_agents`.
2. Confirm the advertised `nession_chrome_*` Tool schemas via `tools/list`.

## 1. Instance lifecycle

1. **Discover instances**: call `nession_chrome_list` with `agent_id`, then
   inspect a specific instance with `nession_chrome_status` to read its
   `chrome_id`, current `instance_id`, running state, and capabilities. For
   paired external profiles, call `nession_chrome_auth_status` (`agent_id`,
   `chrome_id`, optional `expected_instance_id`) to check remote-access opt-in
   readiness and the optional domain allowlist before calling
   `nession_chrome_tab_open`:

```json
{
  "agent_id": "agent-1",
  "chrome_id": "chrome-ext-1"
}
```
2. **Managed instances**:
   - Create a new private managed instance with `nession_chrome_create`.
   - Start or stop it with `nession_chrome_start` / `nession_chrome_stop`
     (pass the live `expected_instance_id` from `nession_chrome_status` when
     stopping a running instance; omitting it on a running instance returns
     `stale` / `chrome_instance_generation_changed`).
   - Delete only a stopped managed instance (with operator approval) via
     `nession_chrome_delete`.
3. **External paired instances**:
   - Use `nession_chrome_disconnect` to detach cleanly without closing the
     user's browser. Do not expect `start`, `stop`, or `delete` to manage an
     external browser.

## 2. Read-only observation

1. List authorized tabs with `nession_chrome_tabs`.
2. Inspect page structure with `nession_chrome_snapshot` (returns a structured,
   password-redacted accessibility tree with stable element refs).
3. Inspect visual state with `nession_chrome_screenshot` (returns a native MCP
   image block alongside metadata).
4. Use `nession_chrome_tab_activate` to focus an authorized tab when needed.

## 3. Lease-gated interaction

1. **Acquire lease**: call `nession_chrome_lease_acquire` for the target tab
   before any mutating navigation or input action.
2. **Open or navigate**: use `nession_chrome_tab_open` (managed instances and
   paired external profiles with remote access enabled in the extension popup,
   subject to any configured domain allowlist; `http`/`https` URLs only),
   `nession_chrome_navigate`, `nession_chrome_reload`, `nession_chrome_back`,
   or `nession_chrome_forward`.
3. **Interact**:
   - Read a fresh `nession_chrome_snapshot` to obtain current element refs.
   - Perform `nession_chrome_click`, `nession_chrome_type` (pass
     `clear: true` to safely replace prefilled React-controlled `<input>` /
     `<textarea>` values), `nession_chrome_select_option` (by mutually
     exclusive `value`, `label`, or `index` on native `<select>` elements),
     `nession_chrome_press`, or `nession_chrome_scroll`.
   - Re-read `nession_chrome_snapshot` or `nession_chrome_screenshot` to verify
     the resulting page state before the next action.
4. **Close and release**: close unneeded managed tabs with
   `nession_chrome_tab_close` and always release the control lease with
   `nession_chrome_lease_release` when done.

## 4. Recovery and troubleshooting

- **Stale `instance_id` or `conflict`**: the Chrome process restarted or
  reconnected. Call `nession_chrome_status` and `nession_chrome_tabs` to obtain
  the current generation before retrying.
- **Lease refused or lost**: another controller holds the tab lease or the
  lease expired. Inspect current state; take over only with explicit operator
  authorization.
- **Stale element ref**: page DOM changed after navigation or interaction. Take
  a fresh `nession_chrome_snapshot` before clicking or typing again.
- **Timeout on an interactive action**: a timeout is not an undo. Capture a
  fresh `nession_chrome_snapshot` or `nession_chrome_screenshot` to verify
  whether the click, submit, or navigation already landed before retrying.
- **Instance offline or Agent unreachable**: `unavailable` reflects transient
  connectivity or runtime state; verify `nession_chrome_status` and Agent
  liveness rather than deleting or recreating the instance.
