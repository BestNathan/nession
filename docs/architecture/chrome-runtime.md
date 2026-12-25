# Agent-owned Chrome runtime

Chrome is an Agent-local capability. The Agent composes one Chrome manager and
one extension in the existing Protocol Kernel manifest. Availability changes
with the local browser and connection state. The 31 `chrome.*` v1 contracts
(7 lifecycle + 20 automation/lease/view-stream/event + 4 remote authorization
contracts) and 25 Agent-routed `nession_chrome_*` MCP tools remain registered
for the lifetime of the manager so neither the protocol manifest nor the MCP
catalog churns when Chrome goes online or offline. Chrome creates no Session,
Agent registration, or public endpoint.

## Unified automation, shared control and MCP (#5309)

Both Managed CDP instances and Paired Extension instances share one typed
contract surface over opaque `(agent_id, chrome_id, instance_id, tab_id)`
handles:

- **Typed tab & page actions**: `chrome.tabs`, `chrome.tab-open`,
  `chrome.tab-close`, `chrome.tab-activate`, `chrome.navigate`, `chrome.reload`,
  `chrome.back`, `chrome.forward`, `chrome.snapshot`, `chrome.screenshot`,
  `chrome.click`, `chrome.type`, `chrome.press`, and `chrome.scroll`. Raw CDP
  pass-through, `Runtime.evaluate`, arbitrary JavaScript, cookie export, and
  credential reads are strictly forbidden on both paths. Internal browser URLs
  (`chrome://`, `file://`, `javascript:`, `data:`) are denied.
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
- **MCP integration**: `ChromeTools` contributes 25 `nession_chrome_*` tools
  with conservative read-only/destructive/open-world annotations in
  `crates/nession-mcp/src/annotations.rs` and canonical schemas in
  `crates/nession-mcp/catalog/mcp-owner-contracts.v1.json`.
  `nession_chrome_screenshot` emits a native MCP image content block with no
  `image_b64` in `structuredContent`; `nession_chrome_snapshot` redacts
  password inputs. Approval and revocation (`chrome.auth-decide`,
  `chrome.auth-revoke`) are never exposed as MCP tools.

## Browser-level remote authorization & background owned tabs (#5712)

Paired External profiles keep the minimal MV3 permission set (`activeTab`,
`debugger`, `nativeMessaging`, `storage`) with no `tabs` permission and no
`host_permissions`. Remote background tabs require explicit one-time local
opt-in (`Allow AI to use this browser remotely`, default OFF) plus a valid
pairing and active Chrome permissions (`local_setup_required` otherwise).

- **Owned vs Manual tabs**: `owned` background tabs are opened inactive
  (`active: false`), capped at 8 concurrent tabs per profile, bounded by a
  server-enforced expiry reaper, and governed by CDP `Page.getFrameTree` /
  `Page.frameNavigated` origin-drift detection (cross-origin 302 redirects and
  forbidden schemes detach immediately). `tab_activate` is refused on owned
  tabs so AI never steals foreground focus. Existing unshared user tabs remain
  private and are never auto-closed. Manual tabs keep page-scoped `activeTab`
  grants and `tabs.onUpdated` revocation.
- **Authorization protocol & human-only decisions**: `chrome.auth-status`,
  `chrome.auth-request`, `chrome.auth-decide`, and `chrome.auth-revoke` persist
  origin-scoped policies (`allow_once`, `always_allow`, `deny`), monotonic
  `policy_revision`, and redacted audit entries in `remote-auth.json` (`0600`,
  atomic write). The Server overwrites `authenticated_principal` on relayed
  auth calls from the authenticated client session.
- **MCP split**: MCP exposes only `nession_chrome_auth_status` and
  `nession_chrome_auth_request`. Pending requests return a workspace
  `handoff_url_path`; the `chrome-auth` MCP App displays readiness, policies,
  and handoff links with zero self-approval buttons.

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
