# Multi-tmux server discovery and scoped identity (#4601)

> Requirement: [GitHub #4601](https://github.com/BestNathan/nession/issues/4601).
> Related owners: #575/#4596 (socket isolation and the test-binary guard),
> #4597 ([Test Runtime isolation](../engineering/test-runtime-isolation.md)),
> #2469 ([Session/tmux SDK ownership](session-tmux-sdk-ownership.md)),
> #2514 ([Session process discovery](agent-process-discovery.md)).

This document is the canonical owner for **observing more than one tmux server
without taking ownership of it**. Nession keeps managing its own configured
primary server exactly as before; discovery adds a read-only view of other
same-UID servers so Sessions created outside this Agent's primary can be
classified, diagnosed and — only under an explicit operator policy — enrolled
in a later slice. The flat Session list and the Session-first navigation do not
change.

Status of the implementation slices:

| Slice | Scope | State |
|---|---|---|
| A | SDK read-only probe, Agent registry, mandatory test exclusion, diagnostics, metrics | merged to staging (#4793) |
| B | typed server/session identity, resolver, protocol/DB additive compatibility | merged to staging (#4794) |
| C | per-server runtime/watch/reconcile, enrollment, authorization | implemented (`feat/4601-per-server-runtime`, #4811): admitted external inventory, scoped publish/attach/kill, durable published-scope state |
| D | CLI/MCP/Web/P2P consumer migration, rollout flag, full-stack Cases | implemented for Web terminal routing and the issue Cases; CLI/MCP inventory audit and consumer capability negotiation remain follow-ups |

## Ownership

```text
Agent runtime (crates/nession-agent/src/runtime.rs)
  -> TmuxServerRegistry (crates/nession-agent/src/tmux/discovery.rs)
       - policy: candidates, exclusion, admission, bounds
       - state: verified/unavailable/retired records, coverage, metrics
       - local diagnostic snapshot (0600)
     -> nession_tmux::discover (crates/nession-tmux/src/discover.rs)
          - candidate enumeration (one directory level, caller-named dirs)
          - non-starting, non-healing identity probe
          - OS process + listener verification (Linux /proc, macOS libproc+lsof)
          - opaque server instance id
```

A **server address** (socket path) is not an identity. A **server instance id**
is derived from verified evidence: platform, boot token, PID namespace, UID,
PID and process start token. It is stable across an Agent restart for the same
live process and changes when the server process does. The socket path, alias
set and inode are deliberately excluded: a socket file recreated for the same
still-running server keeps its identity.

The Agent owns discovery policy and the state model; the SDK is business
neutral and never reads a Nession config, environment variable or default
socket path. The Session lifecycle authority remains `SessionService` /
`SessionRegistry`; discovery does not create, attach, kill or reconfigure a
Session.

## The probe is observation, not administration

A discovery probe:

- uses an explicit absolute `-S <socket>` through the SDK's `TmuxCommand`;
- runs only a read-only tmux query (`display-message -p -F`);
- never starts a server, creates a socket directory, writes a server
  configuration, heals a stale socket or unlinks a file;
- bounds the tmux query with `probe_timeout` and kills the child on drop;
- verifies the answered process is tmux, same UID, alive, and actually holds
  the addressed listener before returning `Live`.

The ordinary one-shot operations keep their #1225 stale-socket self-heal.
Discovery uses the SDK's observation output form, which never calls it. This is
load-bearing: a candidate may belong to someone else, and "no listener" is not
permission to delete the file.

Probe states are three-valued by design:

| State | Meaning | Routing/retirement consequence |
|---|---|---|
| `Live` | identity and listener verified | record becomes verified |
| `NotListening` | path missing, dead socket, or tmux reports no server | only with process-exit evidence may a record retire |
| `Timeout` / `Denied` / `Unavailable` / `Unsupported` / `Unverified` | unknown | record becomes unavailable, never absent |
| `Rejected` | relative, symlink, non-socket | never probed; not a server |
| `Denied` | a foreign-UID or permission-denied candidate/process | never verified; not a server |

## Mandatory test exclusion

Discovery never probes a canonical Test Runtime path (#4597). The shell, JS and
Rust owners share the same naming contract; the Rust enforcement point is
`nession_common::test_runtime::is_reserved_test_path`, which:

- resolves aliases first (macOS `/tmp` vs `/private/tmp`, `/var` vs
  `/private/var`);
- matches **path components** (`nession-test-runtime.*`,
  `nession-test-tmux.*`, `nession-e2e-tmux-*`, `nession-e2e`/`nession-e2e.*`/
  `nession-e2e-*`, `nession-acceptance*`), never substrings;
- additionally accepts a directory whose `manifest.json` verifies as a Test
  Runtime manifest for the current UID (active or finished — a finished run's
  socket is still a test socket).

The exclusion runs **before any probe** and cannot be overridden by
configuration: a configured `extra_socket_paths` or `allow_socket_paths` entry
under a canonical test root fails config validation, and an
`exclude_socket_paths` entry can only add exclusions. Explicit configured
exclusions are matched after alias resolution and also apply inside an injected
isolated fixture namespace.

An isolated test composition injects its own candidate set and fixture
namespace (`DiscoveryPolicy::with_fixture_namespace`); the production
composition (`DiscoveryPolicy::from_config`) never sets it, and there is no
TOML or environment spelling for it. The seam is **inert outside a verified
Test Runtime**: a product process has no capability, so the namespace is not
installed and the mandatory exclusion still applies. The fixture namespace makes this run's own
disposable servers eligible even though they live under the harness run root;
anything outside it remains subject to the mandatory rules.

## Policy, state and coverage

Configuration (`AgentConfig.tmux.discovery`, TOML `[tmux.discovery]`):

```toml
[tmux.discovery]
enabled = true                     # read-only local diagnostics
extra_socket_paths = []            # additional absolute candidates
exclude_socket_paths = []          # additional exclusions (never removable)
scan_standard_directories = true   # false: only the paths named here
admission = "none"                 # "none" | "allowlist"
allow_socket_paths = []            # explicit enrollment allowlist
scan_interval_secs = 15
inventory_interval_secs = 2
max_candidates = 128
max_concurrent_probes = 4
probe_timeout_ms = 2000
scan_budget_ms = 10000
# inventory_budget_ms = 10000      # optional; defaults to scan_budget_ms (#4832)
```

`enabled = false` affects discovery only: the configured primary
(`tmux_socket_path`) keeps its existing management path. All bounds are
validated and finite; `probe_timeout_ms` may not exceed `scan_budget_ms` or
`inventory_budget_ms`.

The admitted-external inventory pass (`tmux::external::list_all_bounded`,
#4832) runs sequentially with zero spawned per-server worker tasks under one
global `inventory_budget_ms` ceiling (defaulting to `scan_budget_ms`). It
sorts admitted server IDs deterministically and rotates across passes so a hung
server cannot starve later servers. Every per-server pre-verify, observing
`list-sessions`, and post-verify step is clamped to `min(probe_timeout,
remaining_budget)` and killed on drop if the deadline expires. Servers skipped
or failing under the budget keep their previously published rows. Both full
re-sync and incremental watcher passes publish primary inventory and primary
Activity before starting the bounded external inventory pass. Pass summaries
(`last_inventory`) and monotonic counters are recorded in the owner-only
`tmux-servers.json` diagnostic snapshot when at least one external server is
admitted.

Candidate sources, in priority order:

1. the configured primary endpoint (may not exist yet — an idle reservation,
   not an absent server);
2. configured `extra_socket_paths`;
3. every previously observed alias (so disappearance is re-probed rather than
   inferred);
4. when `scan_standard_directories` is true, direct Unix sockets in the
   standard same-UID tmux directories (`/tmp/tmux-<uid>`,
   `$TMPDIR/tmux-<uid>`, `$TMUX_TMPDIR/tmux-<uid>` — the last two are hints,
   never `-S` addressing), one directory level, no recursion, no symlinks.
   Turning it off narrows the view; it never widens it.

State model per server record:

```text
Candidate -> Verified -> Admitted/Available -> Unavailable -> Available
                      \-> Retired (confirmed absence + process exit)
Excluded / Rejected never become routable
```

- `Primary` below is an **address role**: the configured creation target. It is
  not positive proof that Nession created the process; ownership-only
  permissions in a later slice must require separate evidence.
- Only a `Live` probe from the exact verified instance creates or refreshes a
  record.
- Confirmed absence (`NotListening`) retires a record only when the recorded
  process incarnation is **positively gone**: the platform reports the PID
  gone, or the PID now names a different boot/namespace/uid/start identity.
  `Unknown` (permission, unreadable proc, unsupported platform) is never proof
  of exit. A socket that vanished under a live process is `Unavailable`, not
  gone. A process that answered the probe and then became unobservable is
  `Unverified`, never `NotListening`.
- A different live instance on one of a record's addresses retires the old
  record only when its process is provably gone; otherwise it is
  `Unavailable` (address rebound).
- Timeout, denial, unavailable tooling, unsupported platform and unverified
  identity mark a previously verified record `Unavailable`; they never delete
  it, never retire it and never publish an empty inventory.
- Records already `Retired` are not re-evaluated. The map is bounded (256
  records); retired records are pruned first.

A pass reports `Complete` or `Partial { reasons }`. Reasons include candidate
limit, scan budget, probe timeout/denial/unavailability/unsupported/unverified
and an unreadable standard directory. Unscanned candidates leave their records
untouched; a partial pass is not evidence of absence. Standard candidates are
rotated across passes so a persistent early candidate cannot starve later ones,
and repeated partial passes back off (doubling, capped at 60 s).

`admission = "none"` (the default) means an external verified server is
diagnostic only: it is `Verified`, never admitted. `allowlist` records a
verified external server whose address is explicitly enrolled as `Admitted`,
which makes it visible and attachable through the scoped route described above.
Creating a Session on an external server remains unsupported.

## Diagnostics and metrics

The Agent runs discovery on its own interval and writes an owner-only
(`0600`) snapshot atomically to the private runtime directory
(`tmux-servers.json`). The snapshot carries server identity, PID, UID, tmux
version, verified aliases, state/class/reason, the last pass coverage/reasons
and monotonic metrics. It contains no credential, environment or Session
metadata. It is a local diagnostic file, not a network surface; a remote client
sees nothing unless a later slice explicitly publishes an admitted server.

Metrics are bounded and path-free: scans, durations, candidate/probe counts,
timeouts/denials/unavailability, exclusions, alias dedup, partial/budget
counters, verified/unavailable/retired totals. Raw socket paths and Session
names are never metric labels.

## Admission and scoped routing (Slice C)

Admission is an operator decision, not discovery's. `admission = "allowlist"`
plus an exact `allow_socket_paths` entry is the only way an external record
becomes `Admitted`. `tmux::external` is the only module that turns an admitted
server into a routable target:

- Every address comes from the registry record, never a caller-supplied path.
  A scoped id carries no filesystem, PID or socket field.
- Each operation re-runs mandatory test exclusion, re-probes the socket
  read-only and requires the same verified `srv_…` instance. A replaced
  server, retired record or unenrolled path is refused.
- Sessions are addressed by native `$N` only. The display name is never a
  target.
- The external incarnation is derived from the verified server instance, the
  native id and tmux's `session_created`, not a wall clock. Re-observing the
  same Session recomputes it; a rename keeps it; a kill/recreate changes it.
  A scoped id whose incarnation no longer matches is refused, not rebound.
- The watcher enumerates each admitted server separately. A failed query keeps
  that server's previous rows, and a known-but-unavailable record (socket
  unlinked, server temporarily unverifiable) keeps them too: only a verified
  retirement or unenrollment removes the rows. The Agent persists its last
  published external rows (0600, atomic, keyed by Agent identity) and restores
  them after a process restart; a full reconnect re-sync restates them, so a
  lost Server projection cannot drop them while the address stays enrolled.
  Removal is visibility, not a Session kill.
- `agent.attach` and the guarded kill resolve a scoped id through this module
  before touching state; the terminal lease is keyed by the opaque id.
- Attach-time env snapshots, Sandbox policy, project adoption and managed
  capabilities are never applied to an external Session. Since the external
  server is not ours, `apply_attach_env` refuses a non-empty snapshot list,
  the Plain backend skips its status-bar write, every query/resize on the
  endpoint uses the observing operation form, and teardown uses the observing
  detach form (a failed command never unlinks the socket).
- A foreign command is fenced as tightly as the tmux CLI allows: the
  inventory is re-probed after listing, `agent.attach` re-resolves the target
  after the backend exists and before binding a subscriber, and a kill
  re-verifies a server that still answers. A same-UID socket replacement in
  the remaining narrow window is the documented residual risk; there is no
  atomic peer-credential fence on a one-shot tmux command.

The Server derives the scoped row id from the agent frame's scope fields
through the canonical codec and preserves those rows across a primary-only
force refresh. See [session-identity.md](session-identity.md).

## Permission boundary (current slice)

| Target | Allowed now |
|---|---|
| Primary (`tmux_socket_path`) | existing create/list/attach/input/resize/kill policy |
| Verified external (admission `none`) | diagnostics only |
| Admitted external (allowlist) | list, attach, input, resize, detach; guarded Session kill with explicit incarnation in the AI/MCP path; no env/sandbox/project adoption |
| Test-run, excluded, unverified, rejected | never probed or routed; no attach, mutation, secrets or raw paths |

No discovery path writes server configuration, sets global options, installs
hooks, kills a server, unlinks a socket or heals a socket. `Agent stop/update`
does not kill a tmux server; discovery has no code path that could.

## Non-goals

- cross-UID or host-wide privileged enumeration;
- moving or symlinking sockets, starting or restarting a foreign server;
- automatically cleaning up historical test Sessions;
- exposing arbitrary external resources by default;
- claiming a native external Session satisfies `SandboxPolicy`;
- a new server-management navigation hierarchy.

## Verification owners

- `crates/nession-tmux/src/discover.rs` — probe/identity unit tests and
  `crates/nession-tmux/tests/discovery.rs` (real disposable servers; no start,
  no heal, stale socket preserved, alias dedup, stable/replaced identity).
- `crates/nession-agent/src/tmux/discovery.rs` — policy/state/coverage/metrics
  unit tests with a scripted probe backend.
- `crates/nession-agent/tests/integration/tmux_discovery.rs` — native
  two-server, identity stability/replacement, reserved-root exclusion and a
  protected real test-server canary (same PID/inode/Sessions before and after);
  admitted external inventory (name-free ids, rename stability, stale-id
  refusal, guarded kill leaving the server and the equal-named primary intact).
- `crates/nession-agent/tests/integration/server.rs` — scoped attach through
  the real P2P listener: input reaches the external pane, detach does not kill,
  the equal-named primary Session and the external server's other Sessions are
  untouched.
- `crates/nession-common/src/test_runtime.rs` — canonical exclusion patterns
  and verified-manifest evidence.
- `scripts/check-tmux-socket.sh` (`tmux-socket-isolation`),
  `scripts/check-test-isolation.sh` (`test-isolation`) and their self-tests.
- Later slices add the exact-PR/staging Acceptance Cases named by #4601.
