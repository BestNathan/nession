---
name: nession
description: SOP for installing Nession from official releases — shipped components, supported platforms, installer commands and flags, and post-install verification.
---

# Installation

Read this to install Nession on a host. Use `upgrade.md` to change an existing
installation and `deployment.md` to run Nession as a container or service.

## Shipped components and platforms

| Component | Role | Distribution |
|---|---|---|
| `nession` | CLI for daemons, Sessions, profiles, config, install/upgrade | Native tarball |
| `nession-agent` | Node-side owner of tmux Sessions and execution | Native tarball + `agent-<version>` image |
| `nession-server` | Registry, discovery, relay, persistence | Native tarball + `server-<version>` image |
| `nession-mcp` | Standalone MCP host | `mcp-<version>` image |

- **Supported native platforms**: Linux and macOS on `amd64` (`x86_64`) and
  `arm64` (`aarch64`).
- **Release assets**: published on GitHub Releases (`BestNathan/nession`) as
  `nession-<version>-<os>-<arch>.tar.gz`, `checksums.txt`, and the release
  installer script.
  Container images follow `ghcr.io/<owner>/nession:{server,agent,mcp}-<version>`
  and `ghcr.io/<owner>/nession:ui-<web-version>`.
- Container images ship only their own daemon binary (no `nession` CLI inside
  Server/Agent images).

## Prerequisites

POSIX `sh`, `curl` or `wget`, `tar`, and one of `sha256sum`, `shasum`, or
`openssl`. Choose an install directory owned by your effective user (default
`/usr/local/bin` or `~/.local/bin`); the installer does not automatically invoke
`sudo`.

## Standard operating procedure

1. **Install latest release**:

```bash
curl -fsSL https://github.com/BestNathan/nession/releases/latest/download/install.sh | sh
```

2. **Or install a pinned release**:

```bash
curl -fsSL https://github.com/BestNathan/nession/releases/download/v<VERSION>/install.sh \
  | sh -s -- --version <VERSION>
```

Common installer options (with environment overrides `NESSION_VERSION`,
`NESSION_INSTALL_DIR`, `NESSION_BINS`, `NESSION_RELEASE_BASE_URL`,
`GITHUB_TOKEN`):

- `-v, --version <ver>`: target release version (default: latest).
- `-d, --dir <path>`: target install directory.
- `-b, --bins <list>`: comma-separated subset (`nession,nession-agent,nession-server`)
  for a **fresh install only** (refused if `nession` already exists in the
  target directory).
- `--dry-run`: preview the transaction without mutating binaries.
- `--no-restart`: refuse an upgrade that would interrupt running services.

The installer verifies `checksums.txt` before executing the target CLI's
verified handoff (`nession-install-handoff-v2`). Pre-v2 installations are
refused fail-closed for in-place upgrade — stop running services and perform a
clean reinstall instead.

## Verification

Run in order to confirm a healthy install:

```bash
nession --version
nession version list
nession --install-handoff-contract
nession update --check
```

Start daemons and confirm live status:

```bash
nession server start && nession server status
nession agent start && nession agent status
nession agent logs --path
```

For remote connectivity, verify profile auth and registry visibility:

```bash
nession profile test
nession agents list
```

For container deployments, verify `/health` on container port `10080` through
the published host port.
