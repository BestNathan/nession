---
name: nession
description: How to install Nession from an official release - shipped components, supported platforms, release source, asset naming, the installer commands and flags, installing from source, and the exact commands that verify an install.
---

# Installation

Read this when a node needs Nession installed. Read `upgrade.md` to change the
version of an installation that already exists, and `deployment.md` to run it as
a service or container.

## Shipped vs target

The workspace version and the latest published GitHub release are both `1.1.0`.
Nession's product index states the **1.x generation is "In development; target,
not a released product claim"**, while the repository "can continue shipping 0.x
releases while designing and building 1.x". So: the binaries below are real and
installable, but a 1.x product capability described in a design document is not
proof that your installed build has it. Discover what an endpoint actually
offers from its advertised Tool schemas, never from documentation.

## What ships

| Component | Role | Ships as |
|---|---|---|
| `nession` | the CLI: daemons, Sessions, connection profiles, install/upgrade | native tarball only |
| `nession-agent` | per-node owner of tmux Sessions and execution | native tarball + `agent-<version>` image |
| `nession-server` | registry, discovery, relay, SQLite persistence | native tarball + `server-<version>` image |
| `nession-mcp` | standalone MCP host program | `mcp-<version>` image only |

A native release tarball contains exactly three binaries: `nession`,
`nession-agent`, `nession-server`. `nession-mcp` is built by CI but is **not**
packaged into the native tarball; it ships as a container image. Each image
carries only its own daemon binary — **no image ships the `nession` CLI**, so do
not expect to run `nession …` inside a Server or Agent container. Do not assume
a `nession mcp` subcommand exists either: the CLI's top-level command families
are `agent`, `server`, `agents`, `sessions`, `profile`, `config`, `install`,
`version`, `update`.

## Supported platforms

Prebuilt binaries exist for **Linux** and **macOS** only, on **amd64** and
**arm64**. The installer refuses anything else with
`unsupported OS` / `unsupported architecture`. Darwin (Intel and Apple
Silicon) and Linux x86_64/aarch64 are all covered by those two names.

## Release source

GitHub Releases on `BestNathan/nession`. A release publishes:

```text
install.sh
checksums.txt
nession-<version>-<os>-<arch>.tar.gz     # os: linux|darwin, arch: amd64|arm64
```

`v1.1.0` for example carries `nession-1.1.0-linux-amd64.tar.gz`,
`nession-1.1.0-linux-arm64.tar.gz`, `nession-1.1.0-darwin-amd64.tar.gz`,
`nession-1.1.0-darwin-arm64.tar.gz`, plus `checksums.txt` and `install.sh`.
Container images for the same release use the tag pattern
`ghcr.io/<owner>/nession:{server,agent,mcp}-<version>` and
`ghcr.io/<owner>/nession:ui-<web-version>`.

## Picking platform, architecture and component

The installer derives these from the running machine — you normally set none of
them:

- OS from `uname -s`: `Linux` → `linux`, `Darwin` → `darwin`.
- Arch from `uname -m`: `x86_64`/`amd64` → `amd64`, `aarch64`/`arm64` → `arm64`.
- Binaries default to all three; `-b/--bins` narrows the list **only for a
  fresh install** (see the constraint below).
- Install directory defaults to `/usr/local/bin`, falling back to
  `~/.local/bin` when it is not writable and you are not root.

## Install commands

One-line install (Linux / macOS):

```bash
curl -fsSL https://github.com/BestNathan/nession/releases/latest/download/install.sh | sh
```

The same script is served from the repository's `main` branch, and accepts a
pinned version after `--`:

```bash
curl -fsSL https://raw.githubusercontent.com/BestNathan/nession/main/scripts/install.sh \
  | sh -s -- --version 1.1.0
```

From a checkout, with options:

```bash
./scripts/install.sh --dir ~/.local/bin --bins nession
```

Options (each also has an environment form):

```text
-v, --version <ver>   release to install (default: latest); e.g. 1.1.0 or v1.1.0
-d, --dir <path>      install directory (default /usr/local/bin, fallback ~/.local/bin)
-b, --bins <list>     comma-separated: nession,nession-agent,nession-server
-h, --help            usage
```

Environment overrides: `NESSION_VERSION`, `NESSION_INSTALL_DIR`, `NESSION_BINS`,
`NESSION_RELEASE_BASE_URL` (a mirror base; requires an explicit version), and
`GITHUB_TOKEN` to avoid GitHub API rate limits.

Two constraints worth knowing before you run it:

- **`--bins` is for a fresh installation only.** If a `nession` CLI already
  exists in the target directory, the script refuses `--bins` and tells you to
  use `nession install <version>` instead, because the versioned transaction
  always publishes all three binaries together.
- **An upgrade of an existing installation refuses a live daemon.** Before the
  download, the script probes `nession agent status` and `nession server status`
  and exits if either is running, telling you to stop it first. Nession never
  stops a service implicitly.

Every download is verified against `checksums.txt` before anything is written;
a missing entry or a digest mismatch aborts the install rather than publishing
an unverified binary. Staging next to the destination plus a rename means an
interrupted copy cannot leave a half-written binary.

## Prerequisites

The installer needs `curl` or `wget`, and one of `sha256sum`, `shasum` or
`openssl`. It is POSIX `sh` (`set -eu`). If the install directory is not
writable it will use `sudo` when available, otherwise it tells you to pass
`--dir`.

## Installing from source

Requires Rust (the workspace pins `1.96.0` in `rust-toolchain.toml`) and Node.js
20+ for the Web UI.

```bash
git clone https://github.com/BestNathan/nession.git
cd nession
cargo build --release          # binaries in target/release/
```

This produces `nession`, `nession-agent` and `nession-server`. A source build is
a development artifact: it is not a published GitHub release, so it has no
`checksums.txt` entry, and `install`/`update` resolve releases through the GitHub
API rather than through a local build directory.

## Verify the install

Run these in order. Each is a real command with real output, not a convention.

```bash
nession --version            # prints the installed (Current) release
nession version list         # Current / Archived / Running
nession --upgrade-contract   # "nession-upgrade-v1 <version>", or absent on an old CLI
nession --help               # the command tree is reachable
```

`nession version list` prints three labelled lines — `Current: <v> (<path>)`,
`Archived: …` (or `(none)`), and a `Running:` block naming the Agent and Server.
A fresh install with no daemon up shows the components as `not running`; that is
a healthy install, not a failure.

Confirm the binaries are the ones you intended and that the release was intact:

```bash
nession update --check
```

This prints `Current version:`, `Latest version:` and a `Status:` line
(`Up to date`, `Update available`, or `Running a development version, latest
release is <v>`).

Then start each daemon and ask it directly:

```bash
nession server start
nession server status
nession agent start
nession agent status
nession agent logs --path    # resolved log file locations, no content read
```

`start` is idempotent: a component that is already running reports its live PID
and release and returns success without replacing the process.

If the node will be reached remotely, the last proof is a client-side one —
see `deployment.md` for the config, then:

```bash
nession profile test           # bounded real connection + auth check
nession agents list            # the Server's registry view
```

For a container install, the image's own healthcheck is
`curl -f http://localhost:10080/health`, where `/health` is served by the
image's nginx on container port `10080`; reach it through the published host
port. See `deployment.md` for the port mapping.

## Provenance and version scope

Verified against Nession `v1.1.0` (workspace version `1.1.0`, latest published
GitHub release `v1.1.0`), read from:

- `README.md` — overview, install/quick-start, images, release asset naming
- `scripts/install.sh` — platform detection, options, defaults, verification, refusal rules
- `.github/workflows/release-production.yml` — packaged binaries, asset names, release body
- `rust-toolchain.toml`, `Cargo.toml` — pinned toolchain and workspace version
- `crates/nession-cli/src/args.rs` — top-level command families, flags and defaults
- `crates/nession-cli/src/update/mod.rs`, `crates/nession-cli/src/commands/update.rs` — upgrade contract token, `update --check` output
- `crates/nession-cli/src/commands/version/list.rs` — `version list` output shape
- `docs/architecture/cli-release-versioning.md` — Current/Archived/Running, live-daemon refusal
- `docs/architecture/mcp.md`, `Dockerfile.mcp.prebuilt` — standalone MCP host artifact
- `PRODUCT.md` — 1.x generation status
