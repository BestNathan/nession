# Nession Bases Orphan Catalog Instructions

This independent `bases` orphan branch owns versioned, source-locked Linux Base Runtime recipes for Nession (`#4245`, `#4254`). It is separate from the single-tool `toolchains` orphan branch (`#4160`).

Claude compatibility uses the sibling `CLAUDE.md -> AGENTS.md` symlink. Edit `AGENTS.md`, never the compatibility link.

## Canonical layout and contract

```text
<distro>/<version>/<profile>/build.sh
```

Example:
- `ubuntu/24.04/minimal/build.sh`
- `ubuntu/24.04/dev/build.sh`

Every `build.sh` must be a regular, self-contained executable file implementing:
- `targets` — outputs newline-separated `linux/amd64` and/or `linux/arm64`.
- `prepare --platform OS --arch ARCH --rootfs ABSOLUTE_EMPTY_DIR` — produces an uncredentialed, source-locked `$ROOTFS/oci-layout` (valid OCI Image Layout) and `$ROOTFS/base-receipt.json`.
- `verify --platform OS --arch ARCH --rootfs EXTRACTED_ROOTFS_DIR` — validates extracted EROFS structure and runs native isolated execution probes (`bwrap`) without Registry credentials.

## Security and pinning invariants

1. Pin exact upstream OCI Index and per-platform Manifest digests (`sha256:...`). Never use a floating tag (`ubuntu:24.04` or `latest`) as supply-chain authority.
2. When installing distribution packages (e.g. `dev` profile), pin an immutable archive snapshot (`snapshot.ubuntu.com`) and reviewed package set; never bundle independently published toolchains (Rust, Node, Claude, Codex, kubectl, cf).
3. Never embed host secrets, `$HOME`, tokens, or APT download caches into the prepared rootfs.
4. Build fingerprint V1 is `sha256` of the exact `build.sh` bytes.
5. Workflows on this branch (`Bases / Catalog Change`, `CI / Base Candidate`) are strictly unprivileged (`contents: read`). Trusted `main` owns `Release / Bases` (`packages: write`) and never executes `bases` scripts in credentialed jobs.
