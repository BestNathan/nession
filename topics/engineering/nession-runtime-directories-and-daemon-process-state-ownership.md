---
title: "Nession runtime directories and daemon process state ownership"
description: "OS-scoped runtime roots for Agent/Server PID and readiness state, private-directory safety, service-manager pinning and legacy home-relative migration"
topic: engineering
categories: ["architecture", "cli", "lifecycle", "process", "security", "storage"]
status: verified
created_at: 2026-11-10T11:18:40Z
updated_at: 2026-12-16T12:56:12Z
sources: ["https://github.com/BestNathan/nession/issues/3155", "https://github.com/BestNathan/nession/pull/3183", "https://github.com/BestNathan/nession/blob/f69b9a0f92ddc6cb28070ba4a3965b051e57a604/docs/architecture/runtime-directories.md", "https://github.com/BestNathan/nession/blob/f69b9a0f92ddc6cb28070ba4a3965b051e57a604/crates/nession-common/src/paths.rs", "https://github.com/BestNathan/nession/blob/f69b9a0f92ddc6cb28070ba4a3965b051e57a604/crates/nession-cli/src/lifecycle/pid_file.rs", "https://github.com/BestNathan/nession/issues/3232", "https://github.com/BestNathan/nession/pull/3261", "https://github.com/BestNathan/nession/blob/335485885cc0457c4640b6271ae6eedd6f45adac/crates/nession-cli/src/lifecycle/terminate.rs", "https://github.com/BestNathan/nession/blob/335485885cc0457c4640b6271ae6eedd6f45adac/crates/nession-cli/src/service/mod.rs", "https://github.com/BestNathan/nession/issues/4592", "https://github.com/BestNathan/nession/blob/d77c57ba32b987d22f674e21dc3353024fccf215/docs/architecture/cli-release-versioning.md", "https://github.com/BestNathan/nession/issues/4600", "https://github.com/BestNathan/nession/pull/4612", "https://github.com/BestNathan/nession/blob/972a5877f43be225a526e71711a3368576e89d2a/docs/architecture/runtime-directories.md", "https://github.com/BestNathan/nession/blob/972a5877f43be225a526e71711a3368576e89d2a/crates/nession-cli/src/lifecycle/pid_file.rs", "https://github.com/BestNathan/nession/issues/5086", "https://github.com/BestNathan/nession/blob/baeaa4c25a2fd2fbc44c5d466f848c9193dc38c4/docs/architecture/runtime-directories.md", "https://github.com/BestNathan/nession/issues/5178", "https://github.com/BestNathan/nession/pull/5327", "https://github.com/BestNathan/nession/blob/8dbabf0e36893c78511146b59ef9238545536db1/docs/architecture/runtime-directories.md", "https://github.com/BestNathan/nession/blob/8dbabf0e36893c78511146b59ef9238545536db1/crates/nession-cli/src/service/maintenance.rs", "https://github.com/BestNathan/nession/blob/8dbabf0e36893c78511146b59ef9238545536db1/crates/nession-cli/src/service/maintenance/launchd.rs"]
---

# Nession runtime directories and daemon process state ownership

## Decision

Configuration, databases, Agent identity and Session metadata live under
`NESSION_HOME` (default `~/.nession`). Runtime records belong to the
installation and stay outside release snapshots. macOS keeps the default
records on disk across reboots. Each observation still verifies the record's
boot and process instance before trusting it.

| Context | Default runtime directory |
| --- | --- |
| macOS, including launchd LaunchAgent | `<installation-home>/runtime/` |
| Linux ordinary user or systemd user service | `$XDG_RUNTIME_DIR/nession/` (normally `/run/user/<uid>/nession/`) |
| Linux root or system service | `/run/nession/` |
| Container | An explicit `NESSION_RUNTIME_DIR` or the applicable Linux default |

Linux non-root invocations without a usable XDG runtime root must set an
absolute `NESSION_RUNTIME_DIR`. An explicit override wins on every platform.
Current passes a validated installation anchor to an archive whose
`NESSION_HOME` selects its own copy of durable state. Run archived lifecycle
commands through Current.

## Safety

Directories are owner-private. Records and locks use owner-only permissions.
Unsafe paths, including symlinks or unsafe ownership, fail closed.
`--pid-file` selects a custom record and constrains targeting. The command still
takes the installation and runtime locks. Existing unit and plist files keep
their pinned paths until an operator re-registers the service.

## Discovery and legacy records

The CLI checks canonical and historical records. When a record is missing it
can recover an owner through the native process table. Evidence includes the
effective UID, executable, role, installation, boot and start identity. Linux
uses boot ID and start ticks. macOS uses the boot session UUID and libproc's
process start time. Native discovery can leave the release, launch config and
log scope unknown.

Multiple plausible instances, an uninspectable candidate or ambiguous scope
block mutation. A stale or reused record can be removed after revalidation.
Unprovable records require inspection and quarantine. Status and logs can
observe an instance without publishing a record. Readiness promotion and
cleanup compare the attempt under a record lock.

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

The manager owns the Agent it registered. CLI start is idempotent for a
verified running instance. Direct CLI restart and stop defer to the supervisor
or refuse. A managed candidate can block a direct mutation even when the command
selects another record within the same installation. The generated artifact's
`NESION_MANAGED_AGENT=1` marker needs a verified systemd or launchd parent.
During an authorized Current-replacing installer transaction (#5178), the
installer may stop and restore a narrowly proven stock systemd user service
(Linux Agent/Server) or launchd LaunchAgent (macOS Agent) exclusively through
the manager (`systemctl --user stop/start` or `launchctl bootout/bootstrap`),
with unchanged persistent enablement and a private peer-authenticated Unix
rendezvous socket that lends the installer's real lifecycle lock to the
replacement child; unsupported or modified registrations fail closed.

Direct stops require native instance evidence. Linux uses a pidfd on supported
kernels. macOS rechecks immediately before signalling a numeric PID. The
bounded graceful stop used by the installer waits for the exact instance.
A replacement checks its listener and requires serving readiness. Agent
lifecycle operations preserve the tmux server.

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
- Revisit if Linux runtime root support changes or if a service manager
  cannot be given an explicit absolute state path.

Related knowledge:

- [Nession CLI release versioning and single-active daemons](nession-cli-release-versioning-and-single-active-daemons.md) — per-command release selection, the release archive and the cross-version lifecycle lock built on this runtime directory.
- [Nession CLI local logs and startup diagnostics](nession-cli-local-logs-and-startup-diagnostics.md) — the read-only log reader and startup capture that consume the identity log scope recorded here.
- [Nession Sandbox policy and execution isolation architecture](nession-sandbox-policy-and-execution-isolation-architecture.md) — Sandbox isolation controls what a Session process may access; this article owns only where daemon lifecycle state lives.
- [Nession Agent-owned Chrome runtime and attachment generations](nession-agent-owned-chrome-runtime-and-attachment-generations.md) describes the browser capability’s private registry and generation checks.
