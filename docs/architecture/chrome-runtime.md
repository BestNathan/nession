# Agent-owned Chrome runtime

Chrome is an Agent-local capability. The Agent composes one Chrome manager and
one extension in the existing Protocol Kernel manifest. Availability changes
with the local browser and connection state. The 29 `chrome.*` v1 contracts
(7 lifecycle + 21 automation/lease/view-stream/event + `chrome.auth-status`)
and 25 active Agent-routed `nession_chrome_*` MCP tools remain registered for
the lifetime of the manager so neither the protocol manifest nor the MCP
catalog churns when Chrome goes online or offline. Chrome creates no Session,
Agent registration, or public endpoint.

## Unified automation, shared control and MCP (#5309)

Both Managed CDP instances and Paired Extension instances share one typed
contract surface over opaque `(agent_id, chrome_id, instance_id, tab_id)`
handles:

- **Typed tab & page actions**: `chrome.tabs`, `chrome.tab-open`,
  `chrome.tab-close`, `chrome.tab-activate`, `chrome.navigate`, `chrome.reload`,
  `chrome.back`, `chrome.forward`, `chrome.snapshot`, `chrome.screenshot`,
  `chrome.click`, `chrome.type`, `chrome.select-option`, `chrome.press`, and
  `chrome.scroll`. Raw CDP pass-through, `Runtime.evaluate`, arbitrary
  JavaScript, cookie export, and credential reads are strictly forbidden on both
  paths. Internal browser URLs (`chrome://`, `file://`, `javascript:`, `data:`)
  are denied.
  - **Structured `<select>` & snapshot readback (#5883)**: `chrome.select-option`
    accepts an active tab lease, `expected_document_epoch`, snapshot element ref
    (`snapshot_id` + `element_ref`), and mutually exclusive matcher
    (`value | label | index`), invoking a fixed compile-time-embedded DOM helper
    (`crates/nession-chrome/assets/select_option.txt`) via
    `Runtime.callFunctionOn` that uses `HTMLSelectElement.prototype.value`'s
    native setter (React-controlled compatible), dispatches bubbling `input` and
    `change` events, rejects non-`<select>`/disabled targets fail-closed, and
    returns `{ value, label, index }`. `chrome.snapshot` exposes the current
    `tag`, `value`, and `selected_label` on `<select>`/`combobox` elements via
    the fixed `read_select_state.txt` helper.
  - **Clearable typing (#5883)**: `chrome.type` accepts optional `clear: bool`
    (default `false`) to clear `<input>` (including numeric spinbuttons with
    `selectAll` fallback if React coerces `""` to `"0"`), `<textarea>`, or
    `contenteditable` targets via the fixed `clear_input.txt` helper and a
    bubbling `input` event before inserting text.
  - **Cross-platform keyboard parity (#5883)**: `dispatch_key` on both Managed
    CDP (`crates/nession-chrome/src/adapter.rs`) and Paired Extension
    (`extensions/chrome/src/commands.ts`) populates accurate `code`,
    `windowsVirtualKeyCode`, and `text`/`unmodifiedText` (only when no
    Ctrl/Alt/Meta modifier is held) for printable ASCII keys, supports `Home`,
    `End`, `PageUp`, `PageDown`, `Delete`, and `Insert`, and attaches standard
    CDP `commands` (e.g. `["selectAll"]` for `Meta+a`/`Control+a`,
    `["deleteToBeginningOfLine"]` for `Meta+Backspace`) for consistent editing
    behavior across macOS and Linux.
- **Exclusive per-tab lease & idempotency**: `chrome.lease-acquire` and
  `chrome.lease-release` coordinate interactive mutations between humans and
  Agents with monotonic `lease_generation`, explicit `takeover`, concurrent
  read-only observations, immediate fencing on local revocation/origin
  drift/disconnect, and bounded `request_id` deduplication (failed requests are
  never replayed as committed).
- **Bounded shared view stream & events**: `chrome.view-subscribe`,
  `chrome.view-unsubscribe`, `chrome.view-frame`, and `chrome.events` deliver
  depth-1 latest-frame streams (`screencast` on Managed CDP; explicitly labeled
  `screenshot_refresh` on Paired Extension) with `dropped_frames` accounting so
  slow consumers never block control commands.
- **MCP integration**: `ChromeTools` contributes 25 active `nession_chrome_*`
  tools with conservative read-only/destructive/open-world annotations in
  `crates/nession-mcp/src/annotations.rs` and canonical schemas in
  `crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`.
  `nession_chrome_screenshot` emits a native MCP image content block with no
  `image_b64` in `structuredContent`; `nession_chrome_snapshot` redacts
  password inputs. `nession_chrome_auth_request` is retired as a tombstone in
  `crates/nession-mcp/catalog/mcp-tool-lifecycle.v1.json` (#5767).

## Extension-owned remote access & optional domain allowlist (#5767)

Superseding #5712's secondary per-origin approval handoff (`chrome.auth-request`
/ `chrome.auth-decide` / `chrome.auth-revoke`), paired External profiles keep
the minimal MV3 permission set (`activeTab`, `debugger`, `nativeMessaging`,
`storage`) with no `tabs` permission and no `host_permissions`. Remote
background tabs are authorized directly by the local opt-in toggle
(`Allow AI to use this browser remotely`, default OFF) plus a valid pairing and
active Chrome permissions (`local_setup_required` otherwise).

- **Optional domain allowlist (`domain_allowlist_enabled`, default `false`)**:
  - When OFF (`false`): allows any valid `http` / `https` domain and normal
    `http` / `https` cross-origin redirects. Still strictly forbids
    `chrome://`, `file://`, `javascript:`, `data:`, `about:blank`, and URL
    userinfo credentials (`chrome_url_userinfo_forbidden`).
  - When ON (`true`): allows only normalized entries in `allowed_domains` (max
    128) and all their subdomains using strict dot-boundary checking
    (`host == domain || host.endsWith('.' + domain)` — `notgithub.com` never
    matches `github.com`). IP literals match exact host only. Empty allowlist
    fails closed.
  - Both `domain_allowlist_enabled` and `allowed_domains` persist in
    `chrome.storage.local`, sync to the local Agent via `Attach` / `Inventory`,
    and are enforced fail-closed (`chrome_domain_not_allowed`) in both
    `crates/nession-chrome` and `extensions/chrome` on `tab_open`, `navigate`,
    history steps, and `Page.frameNavigated` redirects (detaching immediately
    on disallowed redirect).
- **Owned vs Manual tabs**: `owned` background tabs are opened inactive
  (`active: false`), capped at 8 concurrent tabs per profile, bounded by a
  server-enforced expiry reaper (15 min), and refuse `tab_activate` so AI never
  steals foreground focus. Turning `opt_in_enabled` off immediately detaches all
  owned tabs; tightening the allowlist immediately detaches any owned tab
  outside the new list. Existing unshared user tabs remain private and are
  never enumerated, read, or closed. Manual tabs keep page-scoped `activeTab`
  grants and `tabs.onUpdated` revocation.
- **Read-only status projection**: `chrome.auth-status` (MCP tool
  `nession_chrome_auth_status` and the `chrome-auth` MCP App) projects only
  `readiness`, `default_profile`, `owned_tab_count`, `domain_allowlist_enabled`,
  and `allowed_domains` with no pending-approval queue or decision controls.
  The Server relay no longer stamps `browser_client_id` as
  `authenticated_principal` on Chrome messages.

## Identity and attachment

A durable Agent-scoped `chrome_id` names a managed instance or an explicitly
paired external profile. Each successful launch or attachment replaces the
`instance_id`. A lifecycle mutation must match the current generation, including
a missing generation for a stopped instance. The Agent checks its own identity
before resolving the instance. The external adapter receives a generation-bound
attachment from `ChromeManager::attach_external`, replaces its authorized tab
inventory through that attachment, and retires it on disconnect. The registry
maps local grant IDs to opaque tab handles. Replacing or retiring an attachment
withdraws its inventory. External lifecycle operations cannot stop Chrome or
remove browser data. [Extension installation, local approval and tab grants](../../extensions/chrome/README.md)

### Local-only extension hot-reload (#5872)

After `nession chrome upgrade` or `nession chrome rollback` atomically swaps
`installed/current` on disk, the CLI dispatches a local-only admin request
(`Request::ReloadExtensions` -> `Reply::ReloadDispatched`) over
`chrome-native.sock`. This channel enforces the existing same-UID admin
boundary (`active.is_none()`, `Request::valid() == false`, rejected on the
`__chrome-native` relay) and is never exposed over Server, MCP
(`nession_chrome_*`), or Protocol Kernel `chrome.*` contracts.

Extensions advertise `supports_extension_reload: true` in `Attach` (and
`Inventory`). The Agent pushes `Reply::ReloadExtension` only to attached
profiles that explicitly advertised that capability—including profiles
currently in `upgrade_required` so upgrading the Agent before the extension
auto-recovers—while counting legacy (`<= v1.10.0`) profiles in
`unsupported_profiles` without sending unknown frames or closing their ports.
On receipt, the extension validates `request_id`, `target_version`, and
`expected_extension_id === chrome.runtime.id`, persists
`last_reload_attempt` in `chrome.storage.local` (surviving
`chrome.runtime.reload()`, unlike `chrome.storage.session`) to reject
duplicate `request_id`s and unchanged `(from_version, target_version)` retries
within a 30-second cooldown, best-effort detaches active debugger grants
(bounded to 500 ms), and calls `chrome.runtime.reload()` with the unchanged
minimal MV3 permission set (`activeTab`, `debugger`, `nativeMessaging`,
`storage`). Both `upgrade` and `rollback` support `--no-reload` and exit 0
with manual `chrome://extensions` guidance when the Agent is offline, Chrome
is closed, a connected profile is legacy/unsupported, or re-attachment times
out.

## Managed browser

Set `executable` in the Agent's `[chrome]` configuration to an absolute path to
Chrome or Chromium 136 or later. The Agent probes the version and display
prerequisites once when `ChromeManager` opens and caches the result:
`headful_supported` (on macOS, version probe + `launchctl print gui/<uid>`) and
`sandbox_supported` report cached **launch prerequisites**, not guaranteed live
usability. Actual readiness is proven only by a successful launch and CDP
handshake (`Browser.getVersion`). With no usable executable, the manager still
serves registry operations and reports managed launch unavailable. The launcher
supplies an independent profile and a private DevTools pipe. Startup proceeds
only after the browser answers its bounded readiness check (10-second deadline,
empirically validated across isolated ephemeral cold starts for both Headless
and Headful modes without blindly inflating the timeout). Chrome retains its
own sandbox and fails startup if it cannot initialize it. No arbitrary flags,
public debug port, or default profile selection are exposed by the contracts.

Each managed launch attempt records structured stage observability keyed by
`chrome_id`, launch generation (`instance_id`), and `pid` (`spawn_ms`,
`pid_mark_ms`, `first_cdp_ms`, and `rollback_ms` on failure). Startup failures
fail closed, roll back the child process and ephemeral profile, and distinguish
`chrome_spawn_failed`, `chrome_pid_mark_failed`, `chrome_handshake_pipe_eof`,
`chrome_process_exited_early` (with child exit code or signal),
`chrome_handshake_timeout`, and `chrome_handshake_invalid_response`, while
retaining a bounded, credential-redacted `stderr` tail in structured logs and
the read-only startup report (#5563).

The host allocates `$NESSION_HOME/agent/plugins/chrome/` through the existing
[extension data allocator](extension-context-and-env.md). One manager holds
the private registry lock for the lifetime of the Agent process and fails closed
when another process owns it. Single-PVC Kubernetes Deployments of `nession-agent`
must therefore use `strategy.type: Recreate` rather than `RollingUpdate` so the
previous pod releases the lock before the replacement starts (#5519; same
single-owner operational precondition as #3454 for Server). Each instance owns its configuration, generation
marker and managed profile directory. Persistent profiles survive stop and
require explicit confirmation for deletion. Ephemeral profile storage is
cleaned after confirmed exit. A live child handle supplies signal authority.
On restart the manager never adopts or signals a recorded PID. It can retire
a previous generation when that PID is absent. A remaining or unverifiable
marker reports unavailable and blocks restart or purge until the old launch
can be resolved.

## Linux fixture

Run `bash crates/nession-chrome/fixtures/linux-sandbox.sh <exact-commit>`
on an approved disposable Linux x86_64 runner as a non-root user. The runner
must permit Chrome's renderer sandbox to create namespaces. The fixture pins
the browser archive and verifies its digest. It checks each browser's actual
renderer against its browser process for a deeper PID namespace, additional
seccomp filters, and `NoNewPrivs`. It also checks renderer exit after shutdown.
The acceptance receipt belongs to the trusted run that executes this fixture.

[Agent protocol architecture](protocol.md) · [Chrome runtime requirement](https://github.com/BestNathan/nession/issues/5307) · [Chrome automation requirement](https://github.com/BestNathan/nession/issues/5309)


### Semantic snapshots

Managed and Paired snapshots traverse authorized AX frames in child order and prioritize
the main landmark within the element budget. Action references retain their backend node,
frame, bounds and document identity. The shared fixed reader collects visible text in a
CDP isolated world, merging inline text and separating blocks. It starts with the visible
main landmark and skips form values, hidden subtrees and foreign frame documents.
Callers supply numeric budgets. The response reports effective caps and a reason when
traversal, frame availability or payload limits cut the result short.
