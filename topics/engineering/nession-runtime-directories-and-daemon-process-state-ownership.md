---
title: "Nession runtime directories and daemon process state ownership"
description: "OS-scoped runtime roots for Agent/Server PID and readiness state, private-directory safety, service-manager pinning and legacy home-relative migration"
topic: engineering
categories: ["architecture", "cli", "lifecycle", "process", "security", "storage"]
status: verified
created_at: 2026-11-10T11:18:40Z
updated_at: 2026-11-30T15:28:17Z
sources: ["https://github.com/BestNathan/nession/issues/3155", "https://github.com/BestNathan/nession/pull/3183", "https://github.com/BestNathan/nession/blob/f69b9a0f92ddc6cb28070ba4a3965b051e57a604/docs/architecture/runtime-directories.md", "https://github.com/BestNathan/nession/blob/f69b9a0f92ddc6cb28070ba4a3965b051e57a604/crates/nession-common/src/paths.rs", "https://github.com/BestNathan/nession/blob/f69b9a0f92ddc6cb28070ba4a3965b051e57a604/crates/nession-cli/src/lifecycle/pid_file.rs", "https://github.com/BestNathan/nession/issues/3232", "https://github.com/BestNathan/nession/pull/3261", "https://github.com/BestNathan/nession/blob/335485885cc0457c4640b6271ae6eedd6f45adac/crates/nession-cli/src/lifecycle/terminate.rs", "https://github.com/BestNathan/nession/blob/335485885cc0457c4640b6271ae6eedd6f45adac/crates/nession-cli/src/service/mod.rs", "https://github.com/BestNathan/nession/issues/4592", "https://github.com/BestNathan/nession/blob/d77c57ba32b987d22f674e21dc3353024fccf215/docs/architecture/cli-release-versioning.md", "https://github.com/BestNathan/nession/issues/4600", "https://github.com/BestNathan/nession/pull/4612", "https://github.com/BestNathan/nession/blob/972a5877f43be225a526e71711a3368576e89d2a/docs/architecture/runtime-directories.md", "https://github.com/BestNathan/nession/blob/972a5877f43be225a526e71711a3368576e89d2a/crates/nession-cli/src/lifecycle/pid_file.rs"]
---

# Nession runtime directories and daemon process state ownership

## Decision

Nession separates **durable data** from **ephemeral process state** the way
Docker separates `/var/lib` from `/run`.

- Durable data — configuration, database, Agent identity, Session metadata,
  logs and env bindings — lives under `$NESSION_HOME` (default `~/.nession`).
  The durable home belongs to the **installation** and is retained in place
  across release upgrades (#4592); a release archive receives independent
  snapshot copies, never the moved originals.
- Process state — Agent/Server PID files and background-start readiness
  markers — lives in an OS runtime directory that a reboot may delete and that
  is never archived with an installed binary version.

`nession-common::paths::runtime_dir()` is the single resolution owner. It never
consults `NESSION_HOME`; that independence is what keeps process discovery from
following durable project data or per-version archived configuration (#3155).

| Context | Default runtime directory |
| --- | --- |
| Linux ordinary user / systemd user service | `$XDG_RUNTIME_DIR/nession/` (normally `/run/user/<uid>/nession/`) |
| Linux root or system service | `/run/nession/` |
| macOS ordinary user / launchd LaunchAgent | Darwin per-user temporary directory plus `nession/` |
| Container | `NESSION_RUNTIME_DIR`, or the applicable Linux runtime directory |
| Linux non-root without a valid `XDG_RUNTIME_DIR` | error naming `NESSION_RUNTIME_DIR` |

`NESSION_RUNTIME_DIR` is an explicit absolute-path override and names the
directory itself. A relative value is rejected. `agent.pid` and `server.pid`
share the resolved root; a background start's readiness marker is
`<pid-file>.ready.<parent-pid>` in the same directory, and its staged `.tmp`
file is removed after a failed announcement.

## Safety

The runtime directory is created owner-private (`0700` on Unix) and an existing
directory is tightened when the current user owns it. A symlinked runtime
directory, a directory owned by another user, or an OS runtime root that is
group/other-writable is rejected rather than trusted with lifecycle artifacts.
Failure to resolve a default runtime location is an error: the CLI never falls
back to `./agent.pid`, `./server.pid`, or a durable home path.

An explicit `--pid-file` is the highest-priority override for lifecycle
commands and `logs`. It disables runtime resolution and migration, remains
authoritative across the foreground/background child re-exec, and is written
into `agent install-service` artifacts.

## Migration and diagnostics

Pre-runtime binaries wrote `$NESSION_HOME/agent/agent.pid` and
`$NESSION_HOME/server/server.pid`. Default-location commands still inspect that
legacy location with the existing `pid + started_at + kind` ownership identity
(#1016):

- A valid live legacy identity is treated as running: `status` reports it with
  the legacy path, `stop`/`restart` signal it by verified identity and remove the
  record, and `start` refuses to create a duplicate.
- The runtime location is authoritative when both record a live process.
- Stale legacy records are removed. Reused-PID or unprovable records (a bare
  pid, corrupt content) are left in place and reported; a bare pid is not
  ownership evidence, and a reader that cannot establish ownership must not
  signal or discard what it cannot prove.
- If no daemon is running, the named legacy file is removed manually. A unit or
  plist installed by a pre-runtime binary keeps passing the old path as an
  explicit `--pid-file`; re-run `nession agent install-service` to move the
  managed start onto the runtime state file.

## Recorded log scope

The identity the daemon writes also records the absolute `home` and runtime
`log_dir` it resolved. Both fields are optional and backward compatible: an
older record reads as unknown, and a reader must say the live process's log
location is unverified rather than substitute a documented default. `status`
shows a recorded directory only when it is the canonical one under the recorded
home; `agent|server logs` refuses an explicitly selected home that conflicts
with a live instance. Log discovery itself never creates the runtime directory
or removes state records. Its reader, filters and bounded startup diagnostics
are owned by [Nession CLI local logs and startup diagnostics](nession-cli-local-logs-and-startup-diagnostics.md).

## Autostart

The generated systemd user unit and launchd LaunchAgent carry the resolved
`--pid-file`, and for the default location also pin
`NESSION_RUNTIME_DIR`. The service manager therefore starts the same state file
that a later CLI `status`/`stop` reads. Existing supervision remains
`Restart=on-failure` / launchd `KeepAlive` (#363).

### Service-manager ownership and CLI deference

The manager is the lifecycle owner of the Agent it registered. When the
unit/plist pins the state file a CLI invocation resolved, `agent start` is
idempotent for a running managed Agent and refuses to create an unmanaged
process beside the registration; `restart`/`stop` are refused with the manager
command. The generated artifact marks its direct child with
`NESION_MANAGED_AGENT=1`; the marker is honored only with a systemd/launchd
parent, because tmux Sessions inherit the variable. Isolated explicit state
files and `status` are unaffected. `uninstall-service` names the manager stop
for a still-loaded job.

### Termination re-check

`stop` re-reads the recorded ProcessIdentity immediately before SIGKILL. A
changed start time, a reused pid, an unreadable record or a record naming a
different live instance means no signal; the ordinary timeout still force-kills
the recorded instance. The grace and settle windows are unchanged.

## Limits / when to revisit

- This article covers process-lifecycle state only. Session Environment
  Bindings, Agent identity, databases and logs remain durable `$NESSION_HOME`
  state. The binding/observation boundary is owned by
  [Session environment binding and effective observation](session-environment-binding-and-effective-observation.md).
- The cross-version lifecycle lock, the retention upgrade transaction and the
  multi-version release archive are
  owned by [Nession CLI release versioning and single-active daemons](nession-cli-release-versioning-and-single-active-daemons.md); this article owns only the runtime location and process identity themselves.
- A systemd `RuntimeDirectory=nession` is deliberately not used by the user
  unit: the runtime root is shared by components, and a unit-scoped cleanup must
  not delete another component's state or a future shared lock.
- Revisit if a supported platform no longer provides a per-user runtime root, or
  if a service manager cannot be given an explicit absolute state path.

Related knowledge:

- [Nession CLI release versioning and single-active daemons](nession-cli-release-versioning-and-single-active-daemons.md) — per-command release selection, the release archive and the cross-version lifecycle lock built on this runtime directory.
- [Nession CLI local logs and startup diagnostics](nession-cli-local-logs-and-startup-diagnostics.md) — the read-only log reader and startup capture that consume the identity log scope recorded here.
- [Nession Sandbox policy and execution isolation architecture](nession-sandbox-policy-and-execution-isolation-architecture.md) — Sandbox isolation controls what a Session process may access; this article owns only where daemon lifecycle state lives.
