---
name: nession-chrome
description: Manage Agent-owned and paired Chrome instances, observe authorized tabs via snapshots and screenshots, and perform lease-gated browser interactions through Nession's nession_chrome_* MCP Tools.
---

# Chrome in Nession

## Purpose and when to use

Use this Skill to discover, start, observe, and drive Chrome instances hosted
by or paired with a Nession Agent through the `nession_chrome_*` MCP Tools.
Tool schemas returned by `tools/list` are authoritative for exact arguments and
return fields.

## Mental model

- **Owning Agent**: every `nession_chrome_*` Tool requires an explicit
  `agent_id`. There is no implicit fallback to another Agent.
- **Chrome identity (`chrome_id` vs `instance_id`)**: `chrome_id` is the
  persistent Agent-scoped Chrome resource; `instance_id` identifies the active
  process/connection generation and changes whenever an instance restarts or
  reconnects.
- **Managed vs external instances**:
  - **Managed instances** are created and controlled by the Agent with private
    profiles under `$NESSION_HOME/agent/plugins/chrome/` and browser sandboxing
    enabled. They support `create`, `start`, `stop`, `delete`, `tab_open`, and
    `tab_close`.
  - **External paired instances** belong to the user's own browser via the
    paired extension. They are never terminated or purged by Nession; use
    `nession_chrome_disconnect` to detach without closing the user's browser.
- **Exclusive tab control lease**: read-only observation (`list`, `status`,
  `tabs`, `snapshot`, `screenshot`) does not require a lease. Every mutating
  tab action (`navigate`, `reload`, `back`, `forward`, `click`, `type`,
  `press`, `scroll`, `tab_close`) requires holding an active tab lease via
  `nession_chrome_lease_acquire` and releasing it with
  `nession_chrome_lease_release` when finished.

## Task routing

| Task | Read |
|---|---|
| Step-by-step SOP for instance lifecycle, observation, lease-gated interaction, and recovery | `references/workflow.md` |
| Core Agent discovery, MCP error kinds, and safety rules | `nession` (`skill://nession/SKILL.md`) |

## Safety constraints

1. **Discover before mutating**: call `nession_chrome_list` and
   `nession_chrome_status` before starting, stopping, deleting, or acquiring a
   lease.
2. **Acquire and release tab leases cleanly**: never force-steal another
   controller's lease without explicit authorization; always release the lease
   when interaction ends.
3. **Confirm destructive lifecycle actions**: get explicit operator approval
   before stopping a live managed browser or calling `nession_chrome_delete`
   (which removes the stopped instance and its private profile).
4. **Respect redaction and scope**: `nession_chrome_snapshot` redacts password
   fields and exposes only authorized tabs. No raw CDP or arbitrary JavaScript
   execution Tool is exposed.
5. **Re-observe after every state change**: verify navigation, clicks, or form
   inputs with a fresh `nession_chrome_snapshot` or `nession_chrome_screenshot`
   rather than assuming an action succeeded.
