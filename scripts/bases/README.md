# Base Runtime Catalog → Standalone EROFS OCI → GHCR (#4245, #4254)

**The authoritative, versioned Linux Base Runtime definitions live in the independent `bases` orphan branch**, separate from the single-tool `toolchains` orphan branch (`#4160`).

## Directory contract (`bases` orphan branch)

```text
<distro>/<version>/<profile>/build.sh
```

Each regular executable `build.sh` implements:

```sh
bash ubuntu/24.04/minimal/build.sh targets
bash ubuntu/24.04/minimal/build.sh prepare --platform linux --arch amd64 --rootfs "$EMPTY_DIR"
bash ubuntu/24.04/minimal/build.sh verify --platform linux --arch amd64 --rootfs "$EXTRACTED_ROOTFS"
```

- `targets` prints newline-separated `linux/amd64` and/or `linux/arm64`.
- `prepare` runs in an **uncredentialed** native runner, pins exact upstream OCI digests (and immutable `snapshot.ubuntu.com` snapshot for `dev`), and outputs `$ROOTFS/oci-layout/` + `$ROOTFS/base-receipt.json`.
- `verify` runs in an **uncredentialed** native runner against the independently downloaded and `fsck.erofs`-extracted rootfs, proving usrmerge, package metadata, and native isolated execution (`bwrap`).
- Build fingerprint V1 is `sha256` of exact `build.sh` bytes.

## Trusted release pipeline (`main`)

`Release / Bases` (`release-bases.yml` + `release-base-one.yml`) reuses the `#4160` trust partition and `#4252` `nession_erofs::convert_oci_layout_to_erofs` without adding a second Registry client or CAS:

1. `targets` (uncredentialed): validates selector and target matrix.
2. `probe` (`packages:read`): verifies remote GHCR Index + fingerprint + complete platform closure + every child Manifest/Config/EROFS blob; skips unchanged complete releases.
3. `prepare` (native `ubuntu-24.04` / `ubuntu-24.04-arm`, no Registry credentials): runs `catalog-run.sh prepare`, tars `oci-layout` + `base-receipt.json` with SHA256 verification.
4. `publish` (trusted `main`-only, `packages:write`, serialized per `<distro>-<version>-<profile>`): refuses stale `bases` tip, verifies artifact SHA256, **never runs orphan scripts**, flattens each platform via `#4252` `convert_oci_layout_to_erofs` (`mkfs.erofs --tar=f`), and publishes the complete multi-platform OCI Index to `ghcr.io/bestnathan/nession-base:<distro>-<version>-<profile>` via `nession_erofs::registry::push_image`.
5. `readback` (`packages:read`): independently downloads Index/Manifest/Config/EROFS by digest, verifies `io.nession.kind=base_runtime` and `rootfs.diff_ids=[erofs_digest]`, and extracts via `fsck.erofs --extract`.
6. `verify` (native `ubuntu-24.04` / `ubuntu-24.04-arm`, no Registry credentials): runs `catalog-run.sh verify` with isolated `bwrap` execution probes.
