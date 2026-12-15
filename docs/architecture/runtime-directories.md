# Runtime directories and process state

Configuration, databases, component identity, and Session metadata live under
`NESSION_HOME` (normally `~/.nession`). Daemon lifecycle records belong to the
installation. They persist independently of the release selected for a command
and are excluded from snapshots and restore. A persisted record must still be
verified against the current OS process instance.

## Paths and exclusion

| Context | Default PID and readiness directory |
| --- | --- |
| macOS | `<installation-home>/runtime/` |
| Linux ordinary user or systemd user service | `$XDG_RUNTIME_DIR/nession/` (normally `/run/user/<uid>/nession/`) |
| Linux root or system service | `/run/nession/` |
| Container | An explicit `NESSION_RUNTIME_DIR` or the applicable Linux default |

`nession-common::paths` resolves these locations. Linux non-root invocations
without a usable XDG runtime root must set an absolute `NESSION_RUNTIME_DIR`.
An explicit override wins on every platform. A selected archive rebinds
`NESSION_HOME` to its own durable data and receives the original installation
anchor. Lifecycle resolution validates that anchor against the archive layout
and dispatched executable. Run archived lifecycle commands from Current.

All supported writers take the installation lock and the runtime lock. macOS
default-path operations also take the historical lock under the Darwin per-user
temporary directory. Lock files remain in place, and aliases of the same inode
count once. Commands acquire multiple locks by device and inode. Historical
independent invocations using arbitrary runtime overrides remain outside this
coordination contract. Current refuses archived mutators that lack the new
lifecycle contract.

`--pid-file` selects a custom record for Agent and Server. It constrains
targeting and keeps lifecycle exclusion in effect. Existing systemd user units
and launchd jobs keep their pinned paths until an operator re-registers the
service. Inspect the supervisor before changing a managed instance.

## Reading and writing records

Runtime directories are owner-private and records and locks use owner-only
permissions. Lifecycle checks reject unsafe files and directories. The CLI
observes canonical and historical records and consults the native process
table when records are missing. Ownership uses the effective UID, kernel
executable path, role, installation scope, boot identity, and process start
identity. Linux uses boot ID and start ticks. macOS uses the boot session UUID
and libproc's process start time. Native discovery can recover a process with
unknown release, configuration, and log details.

Ambiguous scope or an uninspectable candidate blocks mutation with a diagnostic.
Stale and reused records can be removed after revalidation. An unprovable record
needs operator inspection and quarantine. Status and logs can observe without
publishing a record. Readiness promotion and exit cleanup compare the startup
attempt under a record lock. Background readiness markers identify one
attempt, and the re-executed child receives the parent's locked descriptors.

Direct stops require a proven instance. Linux uses a pidfd on supported
kernels. macOS rechecks immediately before signalling, since the signal still
uses a numeric PID. A replacement checks the intended listen address and
requires serving readiness. Agent lifecycle changes preserve the tmux server.

See [CLI lifecycle ownership](cli-release-versioning.md#lifecycle-start-is-idempotent-restart-replaces)
for version dispatch and supervisor ownership. The [installer lifecycle handoff](cli-release-versioning.md#lifecycle-handoff-for-service-aware-replacement)
describes how daemon identity and the installation lock carry into upgrades.
