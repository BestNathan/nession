# Nession Agent Runtime Instructions

This scope owns work under `crates/nession-agent/`.

The agent owns node-local execution and tmux-backed Sessions. Non-trivial lifecycle/concurrency changes should use the `nession-code-review` workflow.

## tmux ownership

Nession never relies on the user's default tmux server.

- Every tmux process spawn goes through the `nession-tmux` crate
  (`crates/nession-tmux/src/process.rs`). The Agent's `src/tmux/cmd.rs` supplies
  Nession's socket and server configuration and must not spawn a process itself.
- Every invocation carries an explicit private `-S <absolute-socket>`.
- Do not use `TMUX_TMPDIR` as isolation.
- Do not introduce direct tmux process spawns outside the canonical owner.
- Cleanup targets Nession-owned resources and proves socket ownership before broad server cleanup.
- Control Mode transport, selection and tradeoffs:
  [docs/architecture/agent-tmux-control-transport.md](../../docs/architecture/agent-tmux-control-transport.md).
- Test-run isolation and shared-server Session-width semantics:
  [docs/architecture/agent-tmux-test-isolation.md](../../docs/architecture/agent-tmux-test-isolation.md).
- Session/tmux SDK ownership boundary, delivered on staging by #2469:
  [docs/architecture/session-tmux-sdk-ownership.md](../../docs/architecture/session-tmux-sdk-ownership.md).
  `main` receives it with the release promotion; until then the `cmd.rs`
  chokepoint above remains its authoritative executable rule.
- Read-only Session process discovery (#2514):
  [docs/architecture/agent-process-discovery.md](../../docs/architecture/agent-process-discovery.md).
  Membership is observed, never asserted; the OS readers and command
  sanitization live under `src/session/process_discovery/`.
- Multi-server discovery (#4601):
  [docs/architecture/tmux-server-discovery.md](../../docs/architecture/tmux-server-discovery.md).
  The SDK probe never starts, heals or unlinks a server; the Agent registry
  only observes and classifies. Canonical Test Runtime paths are mandatory
  exclusions applied before any probe and cannot be overridden by config,
  environment or an alias. Discovery is not ownership or admission; external
  servers are not routable without an explicit enrollment policy, and no
  discovery path may write server config, kill a server or install a hook.
  `tmux::external` is the only admitted-external target owner: it re-verifies
  the server instance and the Session's derived incarnation before every
  operation, addresses native `$N` only, and never adopts env, Sandbox,
  Project or managed capabilities onto an external Session.

## Session parent association (#4729)

- A caller may declare one optional parent `SessionRef { session_id,
  instance_id }` at creation. The Agent is its only writer: validate shape and
  self reference before any host resource, then commit the pair as the child
  incarnation's `@nession_parent_session_id` /
  `@nession_parent_session_instance_id` tmux options inside the create's
  required post-create phase. Never resolve a remote parent by name, never
  create a reverse index, and never grant the child access to the parent.
- Inject the reserved context `NESSION_SESSION_ID`,
  `NESSION_SESSION_INSTANCE_ID` and, only with a declared parent,
  `NESSION_PARENT_SESSION_ID` / `NESSION_PARENT_SESSION_INSTANCE_ID` through
  the existing launch environment composition. They are context, not
  credentials; the Environment profile policy reserves them and reapply cannot
  overwrite them. Inherited values are withheld from every new incarnation.
- The existing Session list projects the pair only when both options exist.
  See [../../docs/architecture/session-parent.md](../../docs/architecture/session-parent.md).

## Sandbox execution (#2681)

Execution isolation belongs to `nession-sandbox`, not to this Agent:

- The Agent compiles/prepares a Session's Sandbox policy **before**
  `new-session`, passes the trusted launcher argv as `NewSession.command`, and
  verifies/releases the launch barrier after the Session exists. An explicit
  policy this host cannot honour refuses the create; there is no Native
  fallback.
- Sandbox host configuration lives under `[sandbox]` in the Agent config. Do
  not read policy keys from the environment or invent a second backend switch.
- Owned-resource cleanup is tied to Session termination and a reaper; a failed
  tmux listing is never treated as "the Session is gone".
- The Agent never spawns Bubblewrap or `sandbox-exec` itself. The only process
  construction is the trusted launcher argv handed to `nession-tmux`; the
  in-sandbox bridge is dispatched by `main.rs` before the Agent runtime starts.
- Do not add a second isolation, cgroup or proxy owner beside
  `crates/nession-sandbox/AGENTS.md`.

## Managed Workspace Overlay ownership (#3582)

- The Agent Workspace Manager owns `workspace_id`, the registry, namespace,
  the durable `<workspace>/upper` + `work` pair and the ordered lower Blob
  digest compatibility key. It initializes the pair on first lower-backed use
  and never recreates a missing/partial/symlinked pair after that.
- One physical writable `fuse-overlayfs` Merged View per managed Workspace is
  owned by `nession_sandbox::mount::overlay::OverlayMountManager`; Sessions
  hold identified consumer leases over it. The Agent never creates a
  per-execution Workspace Overlay. The full ordered `lower_layers` set is
  passed to the Sandbox MountPlan (#3698); the Agent never narrows it to the
  first lower.
- Workspace deletion consults observed state (mountinfo, live consumers, the
  durable owner lock and surviving execution records), not only a volatile
  in-process lease count.
- A manager-configured Workspace root is required for an Overlay. There is no
  alternate Workspace registry, host-path API or writable-policy field.

## Sandbox context capability (#3124)

- The subject is the Session's **active Pane**, resolved on this Agent's
  private tmux server (`window_active` + `pane_active`). Track executions by
  tmux `pane_id` (with the recorded root PID as the legacy fallback), and
  require the Session's `@nession_instance_id` to match; a same-named
  recreation must never inherit an older execution.
- `tmux/sandbox_context.rs` owns the context/preflight/Enter/Return/Focus
  transitions. Preflight is a hint: Enter re-probes through
  `nession-sandbox::prepare` and fails closed.
- Preflight and Enter bind both the context generation and the catalog
  `probe_generation`; a mismatch is a `stale-generation` field error before
  any host resource exists. Explicitly unsupported implementations/options come
  back as canonical field-path errors from
  `nession-sandbox::unsupported_requests`, never a dropped-and-continue
  policy.
- Enter uses a detached `new-window` in the same logical Session, never
  `send-keys` into an existing shell. Focus moves only after the launch
  barrier verifies; a failure removes exactly the Window this attempt created.
  A repeated client `enter_id` replays its outcome instead of launching again.
- Return to Native and Focus are focus switches. They never release the
  execution; the Pane-keyed reaper does that when the Pane disappears.
- The durable execution record carries the normalized effective policy, the
  verified mechanisms and the Pane/Window/instance identity, so the inside
  view survives an Agent restart.

The deterministic enforcement owner is `scripts/check-tmux-socket.sh`:

```bash
./gates/run tmux-socket-isolation
```

Historical tmux specs/plans under `docs/superpowers/` are provenance, not a competing current runtime contract.

## Timer Multi-Execution & Lifecycle (#5675, #5771)

- All built-in Executors register inside `#3809`'s single canonical
  `ExecutorRegistry`: `worker_execution` v1 (`src/timer/executors_v2.rs`),
  `session_submit_execution` v1 (`src/timer/executors_v2.rs`), and legacy
  `session` v1 (`src/timer/session_executor.rs`). Never add a second registry,
  scheduler, or event bus.
- Execution delegates to canonical `SessionManager` (real `working_dir`, `#170`
  `env_snapshots`, Sandbox barrier, provenance options) and
  `CodingAgentEndpoint` (real `runtime_instance_id`, never tmux
  `instance_id`); completion consumes `#5581` events from `SessionEventOutbox`'s
  bounded local ring (with honest snapshot fallback) and is never inferred from
  quiet terminal output.
- Borrowed (`session_submit_execution` / `existing_session`) Sessions are never
  auto-reclaimed. Run-owned (`worker_execution` / `new_session`) reclaim
  requires all 9 safety conditions and `keep_session == false` (re-read
  atomically right before `finalize`).
- Background lifecycle tick runs `fire_internal_due` → `drain_trigger_queue`
  (cleaning up consumed `Once` plists) → `tick_lifecycle` (`enforce_timeouts`,
  `observe_active_runs`, `dequeue_scheduled_runs`).

## Runtime / concurrency

- Preserve explicit ownership of connections, Sessions, pending work, and mutation ordering.
- Avoid broad lock-across-await designs when state transition and asynchronous work can be separated.
- Bounded per-key queues do not prove bounded global concurrency; preserve queue/task/resource bounds.
- Reconnect and re-registration must reason about stale authority/generation and pending operations.
- Terminal input/order is loss-intolerant unless an explicit contract proves otherwise.

## Protocol

Use versioned contracts from `nession-protocol`. Do not add private wire conventions that bypass the Protocol Kernel.

Run the relevant protocol Gates for routing/wire changes.

## Timer scheduler realization (#3808)

- Native scheduling stays strictly user-scope (`systemd --user` or
  `~/Library/LaunchAgents`) behind `SchedulerProvider`; never escalate to
  system scope, never run `loginctl enable-linger`, and never mutate units or
  plists lacking the `X-Nession-Managed-Timer` ownership marker.
- Generated units/plists invoke only `nession-agent --timer-dispatch` with
  opaque identity flags (no raw commands, prompts, or secrets) and persist
  `0600` records to the durable trigger queue. See
  [../../docs/architecture/timer.md](../../docs/architecture/timer.md).

## Timer Executor Registry & Run Manager (#3809)

- All schedulable Executors register into the single `ExecutorRegistry`
  (`src/timer/executor.rs`) keyed by `(executor_type, executor_version)`;
  duplicate keys fail closed and MCP Tools are never auto-registered.
- `TimerRunManager` (`src/timer/run_manager.rs`) owns the `0600` durable
  journal, idempotent slot deduplication, epoch/lease fencing, overlap and
  missed-slot policies, and delegates local-only `0600` Run Timeline (`64`
  head+tail events) & structured Execution Logs (`256 KB` ring-truncated,
  dual-redacted, ENV key names only) to `TimerRunObservabilityStore`
  (`src/timer/observability.rs`, #5773). Runs interrupted after a
  `submission_receipt` recover as `unknown` with
  `possible_external_side_effect = true` and are never blindly re-executed.
