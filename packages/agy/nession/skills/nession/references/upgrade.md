---
name: nession
description: How to upgrade a Nession installation safely - determining installed version and deployment method, the compatible-release and archive rule, backup and state retention, impact on running Sessions, what needs explicit human approval, the upgrade command, readback verification and rollback.
---

# Upgrade

Read this to move an existing Nession installation to another release, pin an older one, or roll back.
`installation.md` covers a first install; `deployment.md` covers container and service topologies.

## Step 1: determine what is installed, and how

Never plan an upgrade from an assumed version. Three version facts differ, and the upgrade depends on
all three:

| Concept | Meaning |
|---|---|
| **Current** | the release in the managed install directory; runs a command when no selector is given |
| **Selected** | the release named by `nession +<version> …` or `NESSION_VERSION=<version>` for one command only; selecting never changes Current |
| **Running** | the release recorded by the live Agent/Server process |

```bash
nession --version
nession version list
nession update --check
```

Then determine the **deployment method**, which decides the path:

- **Native install** (`nession` on PATH, state under `$NESSION_HOME`, default `~/.nession`): upgrade
  through the CLI.
- **Container / Kubernetes** (`server-*`, `agent-*`, `mcp-*`, `ui-*` image tags): change the pinned tag
  or, better, the digest. The CLI release transaction does not apply — do not run it inside an image.

Ask the deployment itself: `nession agent status` and `nession server status` report the live PID and
release; `docker compose ps` plus the configured image reference shows what a container lane runs.

## Step 2: the compatible-release rule

A release is a coherent unit: `nession`, `nession-agent`, `nession-server` plus that release's
configuration and durable state. **Binaries are never mixed from different releases**, and a release is
upgradeable only if it advertises the versioned upgrade contract:

```bash
nession --install-handoff-contract # prints target-owned apply capability, when supported
```

`install --help` is **not** proof — an older CLI can support `install` and still run a superseded
move-based transaction. Such an installation is handled by the verified **target** binary instead, and a
target that also lacks the token is refused fail-closed.

`nession install <version>` and `nession update` converge on one rule (strict SemVer; a leading `v` is
accepted and normalized):

- **target == Current** — idempotent no-op, no network access, no user data touched.
- **target < Current** — writes only `versions/<target>/`. Current, its configuration/state and every
  other archive are unchanged.
- **target > Current** — download, SHA256-verify, then run the retention transaction that makes the
  target Current and archives the superseded release.

There is deliberately **no `version use`**, no working-directory override and no per-project version
file. Current changes only through `install`/`update`.

## Step 3: backup, and what the transaction already preserves

The installation — not one release — is the stable unit. `NESSION_HOME`, both TOML configs, the Agent
identity/credentials and compatible durable state belong to the installation and are retained in place;
the archive gets independent copies under `<NESSION_HOME>/versions/<semver>/`.

The archive snapshot copies both configs byte-for-byte, the Agent identity, sessions, Claude/ENV bindings
and Server ENV records, the Agent's durable inbound credential (privately), and the Server DB through the
SQLite backup API. Content-addressed stores (image blobs, EROFS) are **referenced, not copied**; caches,
logs and runtime files are omitted; the installation's client connection context
(`client-config.toml`, its lock, the private credential fallback) is retained in place and never
archived. Every archive carries `manifest.json` recording binary digests, coverage, per-entry state
digests and whether the snapshot is state-complete — a failed DB backup is a recorded `missing` gap,
never a fake complete snapshot.

So a normal upgrade needs **no manual backup**. Two exceptions:

1. Copy `$NESSION_HOME/agent-config.toml`, `server-config.toml` and `client-config.toml` if you want an
   out-of-band restore point, since the transaction only guarantees retention *in place*.
2. Business data (Server DB, Sessions, workspaces) is **never auto-restored** by the recovery commands —
   use the owner's backup/restore path with explicit reconciliation.

Inspect what an archive actually holds before planning:

```bash
nession version inspect <version>   # read-only: binaries, coverage, eligibility, recovery plan
```

## Step 4: Session impact, and what needs approval

For a newer release, the installer preserves the running role set. Eligible
direct daemons, supported systemd user services, and the generated macOS
launchd Agent LaunchAgent briefly stop and restart in the same installation.
Use `--no-restart` to refuse a replacement that would interrupt a service.
Launchd Server roles and jobs or daemons with unverified ownership or launch
inputs are refused before downtime. See the
[supported service transaction scope](https://github.com/BestNathan/nession/blob/main/docs/architecture/cli-release-versioning.md#lifecycle-handoff-for-service-aware-replacement).

Interactive `nession update` names the affected roles before asking once.
`nession update --yes`, `nession install <version>`, and official shell
installation authorize the same plan without a prompt. In-place upgrades start
at V2-capable installations advertising `nession-install-handoff-v2`; pre-v2
installations (such as `1.0.1`, `1.3.0`, or `1.4.2`) are out of scope for
in-place migration and are refused fail-closed without mutation — stop any
running services and perform a clean reinstall instead.

These additional actions require the operator's explicit approval:

- **`nession sessions kill`**, including its `--force` flag.
- **`nession version recover`** — intentional operator recovery, not an automatic undo.
- **`docker compose down -v`** or deleting a durable volume: explicit storage deletion, distinct from
  `docker compose down`.
- **Restarting a service-managed Agent.** When a systemd unit or launchd LaunchAgent owns it, `restart`
  and `stop` are refused with the manager command, because `Restart=on-failure` / `KeepAlive` would race
  the CLI and could revive the manager's snapshotted binary.

Session facts:

- tmux Sessions live on the Agent's tmux socket under the stable home and **survive an upgrade**;
  instance metadata is retained at Current and snapshotted into the archive.
- A Session is reattached only when instance and execution ownership are compatible; an incompatible
  owner **blocks recovery explicitly** rather than recreating or silently taking over the Session.
- `start` leaves a running process in place. The explicit `restart` command and an authorized
  Current-replacing install can replace an eligible running process. If the *other*
  component runs a different release, start/restart refuses to create a mixed-release environment.
- The Server DB schema evolves through the Server's own migrations at startup. There is **no implicit
  database downgrade**, so "roll back the version" is not "return to the old data state".
- Protocol compatibility between releases is owned by protocol negotiation, not release numbers.

## Step 5: run the upgrade

```bash
nession update --check           # what would happen; nothing changes
nession update --dry-run         # show the archive/install plan
nession install 1.1.0 --dry-run  # same plan for an explicit target
```

Then, with approval and the daemons stopped:

```bash
nession agent stop
nession server stop
nession update --yes                  # to the latest release
nession install <version> --yes       # to a specific release (may only archive it)
```

Flags shared by `install` and `update`: `--connect-timeout-secs` (1-120, default 10),
`--metadata-timeout-secs` (1-300, default 30), `--idle-timeout-secs` (1-600, default 60),
`--transfer-budget-secs` (1-7200, default 1800), `--lock-wait-secs` (0-600, default 30), `--retries`
(0-10, default 3). Each overrides its `NESSION_UPDATE_*` environment variable, which overrides the
default; out-of-range values are refused. `update` also takes `--version <v>` and `--include-installer`.
`NESSION_UPDATE_API_URL` redirects release discovery to another API base. `install`'s
`--local-artifact`/`--artifact-sha256` are internal to the installer bridge, not operator input.

If the installed CLI predates `nession-install-handoff-v2`, in-place upgrade is
refused fail-closed with zero mutation. Stop any running services and perform a
clean reinstall with the official installer:

```bash
curl -fsSL https://raw.githubusercontent.com/BestNathan/nession/main/scripts/install.sh \
  | sh -s -- --version <target>
```

## Step 6: readback verification

The transaction prints one authoritative result line; consume it instead of inferring success from an exit
code:

```text
nession-install-result-v1 outcome=<committed|unchanged|rolled-back|recovery-blocked> result=<ok|failed> [from=… to=… archive=… coverage=<complete|gaps>]
```

`result=ok` with `coverage=gaps` is still a committed, intact Current — only a warning, inspected with
`nession version inspect <old>`. `result=failed` reports the proven Current state; do not retry
destructively — inspect `nession version list` first.

Then verify each layer separately:

```bash
nession --version                    # Current is the target release
nession version list                 # the superseded release is Archived
nession agent status                 # check against the pre-upgrade running role set
nession server status
nession agents list                  # registry view after restart
nession profile test                 # bounded real connection + auth check
```

`nession agent logs` / `nession server logs` (with `--since 1h --level warn`, or `--source startup`) read
what happened without a Server connection. For a container lane, verify the rollout through `/health` on
container port `10080`, confirm the running image actually matches the intended tag, then re-run the MCP
smoke: initialize over `POST /mcp`, call `tools/list`, and confirm an unauthorized call returns `401`.

## Step 7: rollback

- **In-flight recovery.** Repeat a supported installer invocation for the
  same installation to reconcile `<NESSION_HOME>/.install-transaction.json`.
  Before candidate activation, the installer verifies preimages and restores
  old binaries and previously running services when safe. Once candidate
  activation may have written durable state, it commits only after verifying
  candidate readiness. Otherwise it reports `recovery-blocked` and retains
  the journal, archive and Current data. Retain that evidence and resolve the
  reported readiness or ownership issue before retrying.
- **Recover missing config or identity after a commit.** Use `nession version inspect <version>`, then
  `nession version recover <version>`. `recover` copies **only missing** config/identity entries from
  that provenance-verified archive into Current. It refuses while an Agent/Server is live or the
  lifecycle lock is busy; any entry already at Current with different bytes is a conflict that refuses the
  whole run. Identical entries are skipped, so re-running is idempotent. Post-commit writes are never
  discarded automatically.
- **To run an archived release without changing Current**, select it per command
  (`nession +<version> <command>`, or `NESSION_VERSION=<version>`). Data-touching commands are refused on
  an archive whose state coverage is unproven; read-only inspection (`status`, `logs`, `list`, `show`,
  `agents list`) stays available. Lifecycle commands additionally require that archive's
  `--lifecycle-contract` probe to succeed.
- **Container rollback** is pinning a previous `server-*` / `agent-*` / `mcp-*` tag or digest.

## Provenance and version scope

Verified against Nession `v1.1.0` (workspace version `1.1.0`, latest published GitHub release `v1.1.0`),
read from:

- `docs/architecture/cli-release-versioning.md` — version concepts, layout, install/archive rule, transaction, recovery, selection, service managers, Session durability
- `crates/nession-cli/src/args.rs` — `install`/`update`/`version` surfaces, flag ranges, confirmation and internal flags
- `crates/nession-cli/src/commands/update.rs`, `commands/install.rs` — prompt ownership
- `crates/nession-cli/src/update/mod.rs`, `update/policy.rs`, `update/github.rs` — installer capability and transfer policy, `NESSION_UPDATE_*` names, `NESSION_UPDATE_API_URL`
- `crates/nession-cli/src/commands/version/list.rs` — `version list` output shape
- `scripts/install.sh` — verified bootstrap transport and first-hop handoff
- `docs/architecture/runtime-directories.md`, `docs/architecture/agent-erofs-cache.md`, `docs/architecture/mcp.md` — home/runtime split, `down -v`, MCP health
- `PRODUCT.md` — 1.x generation status
