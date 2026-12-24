---
name: nession
description: SOP for upgrading, pinning, or rolling back a Nession installation — version concepts, compatibility and archive rules, approval boundaries, readback verification, and recovery.
---

# Upgrade

Read this to move an existing Nession installation to another release, archive
an older release, or roll back safely.

## 1. Inspect current state

Never plan an upgrade from an assumed version. Three facts can differ:

- **Current**: the release in the managed install directory.
- **Selected**: a one-command release chosen via `nession +<version> ...` or
  `NESSION_VERSION=<version>` (never changes Current).
- **Running**: the release of the live Agent/Server daemon process.

```bash
nession --version
nession version list
nession update --check
nession agent status
nession server status
```

- **Native installs**: upgrade via the `nession` CLI.
- **Container / Kubernetes**: update the pinned image tag or digest (do not run
  CLI release transactions inside a container).

## 2. Compatibility and archive rules

A release (`nession`, `nession-agent`, `nession-server`) is updated as one
coherent unit; binaries are never mixed across releases.

- Confirm handoff capability via `nession --install-handoff-contract`.
  Installations predating `nession-install-handoff-v2` are refused fail-closed
  without mutation; stop running services and perform a clean reinstall.
- `nession install <version>` and `nession update` enforce strict SemVer:
  - `target == Current`: idempotent no-op.
  - `target < Current`: archives under `<NESSION_HOME>/versions/<target>/`
    without changing Current.
  - `target > Current`: downloads, verifies SHA-256, promotes target to
    Current, and archives the superseded release.
- The transaction automatically snapshots configs, Agent identity, session
  metadata, ENV bindings, and a SQLite Server DB backup into the archive's
  `manifest.json` (inspect with `nession version inspect <version>`). For an
  out-of-band restore point, copy `$NESSION_HOME/{agent,server,client}-config.toml`.

## 3. Session impact and approval boundaries

- tmux Sessions live on the Agent's tmux socket and **survive upgrades**.
- Eligible direct daemons, supported systemd user services, and generated macOS
  launchd Agent LaunchAgents briefly stop and restart during a Current-replacing
  upgrade. Use `--no-restart` to refuse service interruption.
- Obtain explicit operator approval before:
  - running `nession update --yes` or `nession install <version> --yes` on live
    services;
  - running `nession sessions kill`, `nession version recover`, or deleting
    durable volumes (`docker compose down -v`).
- When systemd or launchd owns an Agent, use the service manager to stop or
  restart it rather than racing it from the CLI.
- Server DB migrations are forward-only; rolling back binaries does not
  downgrade database schemas.

## 4. Execute the upgrade

Preview first:

```bash
nession update --dry-run
nession install <VERSION> --dry-run
```

Then execute with operator approval:

```bash
nession update --yes
# or for an explicit version:
nession install <VERSION> --yes
```

Transfer flags (`--connect-timeout-secs`, `--metadata-timeout-secs`,
`--idle-timeout-secs`, `--transfer-budget-secs`, `--lock-wait-secs`,
`--retries`) override their `NESSION_UPDATE_*` environment variables.

## 5. Readback verification

Consume the authoritative transaction result line:

```text
nession-install-result-v1 outcome=<committed|unchanged|rolled-back|recovery-blocked> result=<ok|failed> [from=... to=... archive=... coverage=<complete|gaps>]
```

- `result=ok` with `coverage=gaps` is a committed install with a snapshot
  warning; inspect with `nession version inspect <old-version>`.
- `result=failed` reports proven Current state; inspect `nession version list`
  before any retry.

Verify each runtime layer:

```bash
nession --version
nession version list
nession agent status && nession server status
nession agents list
nession profile test
```

For containers, verify `/health` on container port `10080`, confirm the running
image digest/tag, and verify `POST /mcp` (`tools/list` succeeds with valid
auth and unauthorized requests return `401`).

## 6. Recovery and rollback

- **Interrupted transaction**: re-run a supported installer invocation on the
  same installation to reconcile `<NESSION_HOME>/.install-transaction.json`.
  If it reports `recovery-blocked`, retain the journal/archive evidence and
  resolve the reported readiness or ownership issue before retrying.
- **Restore missing config/identity from an archive**: inspect with
  `nession version inspect <version>`, stop daemons, then run
  `nession version recover <version>` (copies only missing entries; refuses on
  conflicting bytes).
- **Run an archived release temporarily**: `nession +<version> <command>` or
  `NESSION_VERSION=<version>`.
- **Container rollback**: repin the previous `server-*` / `agent-*` / `mcp-*`
  image tag or digest.
