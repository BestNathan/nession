#!/bin/sh
# Nession installer — downloads prebuilt binaries from GitHub Releases
# matching the current OS/architecture.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/BestNathan/nession/main/scripts/install.sh | sh
#
#   # or, after cloning:
#   ./scripts/install.sh [options]
#
# The verified target hands publication to the Rust installer.
set -eu

REPO="BestNathan/nession"

VERSION="${NESSION_VERSION:-latest}"
DRY_RUN=0
NO_RESTART=0
INSTALL_DIR=""
BINS="${NESSION_BINS:-}"
RELEASE_BASE_URL="${NESSION_RELEASE_BASE_URL:-https://github.com/$REPO/releases/download}"

# ── Output helpers ──────────────────────────────────────────────────────────
if [ -t 1 ]; then
  C_RED=$(printf '\033[31m'); C_GRN=$(printf '\033[32m')
  C_RST=$(printf '\033[0m')
else
  C_RED=''; C_GRN=''; C_RST=''
fi
info()  { printf '%s==>%s %s\n' "$C_GRN" "$C_RST" "$*"; }
die()   { printf '%serror:%s %s\n' "$C_RED" "$C_RST" "$*" >&2; exit 1; }

usage() {
  cat <<'HELP'
Usage: install.sh [--version <version>] [--dir <path>] [--bins <list>]
                  [--dry-run] [--no-restart]

  --version <version>  Install the specified release (default: latest).
  --dir <path>         Select a managed directory. By default, use the sole
                       existing PATH installation, or a writable location
                       for a fresh install.
  --bins <list>        Comma-separated components for a fresh install.
                       Defaults to nession,nession-agent,nession-server.
  --dry-run            Download the verified installer and preview the plan.
  --no-restart         Refuse Current replacement if a daemon is running.
  --help               Show this help.

NESSION_VERSION, NESSION_INSTALL_DIR and NESSION_BINS supply defaults.
An explicit version is required with NESSION_RELEASE_BASE_URL.
The installer runs noninteractively and requires a target with the verified
handoff capability. Use a directory you own or explicitly run as its owner.
HELP
}

while [ $# -gt 0 ]; do
  case "$1" in
    -v|--version) VERSION="${2:?--version needs a value}"; shift 2 ;;
    -d|--dir)     INSTALL_DIR="${2:?--dir needs a value}"; shift 2 ;;
    -b|--bins)    BINS="${2:?--bins needs a value}"; shift 2 ;;
    --dry-run)    DRY_RUN=1; shift ;;
    --no-restart) NO_RESTART=1; shift ;;
    -h|--help)    usage; exit 0 ;;
    *)            die "unknown option: $1 (try --help)" ;;
  esac
done

# The script owns the selector from here on. A delegated/migrating CLI must not
# re-apply it: `install`/`update` refuse a non-Current selector, and the
# capability probe below would otherwise fail for any NESSION_VERSION.
unset NESSION_VERSION NESSION_VERSION_DISPATCHED

# ── Detect platform ─────────────────────────────────────────────────────────
detect_os() {
  os=$(uname -s)
  case "$os" in
    Linux)  echo linux ;;
    Darwin) echo darwin ;;
    *)      die "unsupported OS: $os (only Linux and macOS have prebuilt binaries)" ;;
  esac
}

detect_arch() {
  arch=$(uname -m)
  case "$arch" in
    x86_64|amd64)  echo amd64 ;;
    aarch64|arm64) echo arm64 ;;
    *)             die "unsupported architecture: $arch (only amd64 and arm64 are built)" ;;
  esac
}

# ── HTTP helpers (curl or wget) ─────────────────────────────────────────────
have() { command -v "$1" >/dev/null 2>&1; }

if have curl; then
  DL="curl"
elif have wget; then
  DL="wget"
else
  die "need curl or wget installed"
fi

# Bounded bootstrap transport (#4592 §8.5): every request has a connect bound,
# a whole-request budget and bounded retries; a stalled asset transfer aborts
# after 60s below 1 KiB/s instead of hanging forever. Metadata is small (30s
# budget); the asset may legitimately take minutes (30min budget, idle-bound).
# fetch <url> -> stdout
fetch() {
  if [ "$DL" = curl ]; then
    if [ -n "${GITHUB_TOKEN:-}" ]; then
      curl -fsSL --connect-timeout 10 --max-time 30 \
        --retry 3 --retry-delay 2 --retry-max-time 120 \
        -H "Authorization: Bearer $GITHUB_TOKEN" "$1"
    else
      curl -fsSL --connect-timeout 10 --max-time 30 \
        --retry 3 --retry-delay 2 --retry-max-time 120 "$1"
    fi
  else
    if [ -n "${GITHUB_TOKEN:-}" ]; then
      wget -qO- --timeout=30 --tries=4 --waitretry=2 \
        --header="Authorization: Bearer $GITHUB_TOKEN" "$1"
    else
      wget -qO- --timeout=30 --tries=4 --waitretry=2 "$1"
    fi
  fi
}

# download <url> <dest-file>
download() {
  if [ "$DL" = curl ]; then
    curl -fsSL --connect-timeout 10 --max-time 1800 \
      --speed-limit 1024 --speed-time 60 \
      --retry 3 --retry-delay 2 --retry-max-time 1900 \
      -C - -o "$2" "$1"
  else
    wget -qO "$2" --timeout=60 --read-timeout=60 --tries=4 --waitretry=2 -c "$1"
  fi
}

# sha256_of <file> -> hex
sha256_of() {
  if have sha256sum; then
    sha256sum "$1" | awk '{print $1}'
  elif have shasum; then
    shasum -a 256 "$1" | awk '{print $1}'
  elif have openssl; then
    openssl dgst -sha256 "$1" | awk '{print $NF}'
  else
    die "need sha256sum, shasum, or openssl to verify the downloaded release"
  fi
}

# ── Resolve version ─────────────────────────────────────────────────────────
resolve_version() {
  if [ "$VERSION" = latest ]; then
    if [ -n "${NESSION_RELEASE_BASE_URL:-}" ]; then
      die "NESSION_RELEASE_BASE_URL requires an explicit --version (latest cannot be resolved from a mirror)"
    fi
    info "Resolving latest release…" >&2
    # Follow the 302 redirect from /releases/latest to extract the tag.
    # No GitHub API call — avoids the 60 req/hr unauthenticated rate limit.
    tag=$(curl -sI -L --connect-timeout 10 --max-time 30 \
      --retry 3 --retry-delay 2 --retry-max-time 120 \
      "https://github.com/$REPO/releases/latest" \
      | grep -i '^location:' | tail -1 \
      | sed 's|.*/releases/tag/||' | tr -d '\r')
    if [ -z "$tag" ]; then
      die "could not determine latest release tag"
    fi
    echo "$tag"
  else
    # normalize to a v-prefixed tag
    case "$VERSION" in
      v*) echo "$VERSION" ;;
      *)  echo "v$VERSION" ;;
    esac
  fi
}

# Resolve only transport and platform here; the verified target resolves
# installation identity before planning or publishing.
OS=$(detect_os)
ARCH=$(detect_arch)
TAG=$(resolve_version)
VER=${TAG#v}
case "$VER" in
  ''|*[!0-9a-zA-Z.+-]*) die "invalid release tag: $TAG" ;;
esac

ASSET="nession-${VER}-${OS}-${ARCH}.tar.gz"
URL="${RELEASE_BASE_URL}/${TAG}/${ASSET}"
CHECKSUMS_URL="${RELEASE_BASE_URL}/${TAG}/checksums.txt"

umask 077
TMP=$(mktemp -d 2>/dev/null || mktemp -d -t nession)
CHILD=""
INTERRUPTED=0
cleanup() { rm -rf "$TMP"; }
interrupt() {
  INTERRUPTED=1
  if [ -n "$CHILD" ]; then
    kill -TERM "$CHILD" 2>/dev/null || true
  else
    exit 130
  fi
}
trap cleanup EXIT
trap interrupt INT TERM

info "Platform: ${OS}-${ARCH}"
info "Downloading ${ASSET}…"
download "$URL" "$TMP/$ASSET" || die "download failed for $ASSET"
info "Verifying ${ASSET}…"
download "$CHECKSUMS_URL" "$TMP/checksums.txt"   || die "could not download checksums.txt; refusing an unverified release"
EXPECTED=$(awk -v asset="$ASSET" '$2 == asset { print $1; exit }' "$TMP/checksums.txt")
[ -n "$EXPECTED" ] || die "checksums.txt does not list ${ASSET}"
[ "$(sha256_of "$TMP/$ASSET")" = "$EXPECTED" ] || die "checksum mismatch for ${ASSET}"

# Emit just the CLI's contents into a file we create. The archive cannot
# create links or write any of its named paths during the bootstrap.
tar -tzf "$TMP/$ASSET" > "$TMP/entries" || die "could not read the release archive"
ENTRY=$(awk '$0 == "nession" || $0 == "./nession" { name = $0; count++ }
             END { if (count != 1) exit 1; print name }' "$TMP/entries")   || die "release archive must contain exactly one nession CLI"
tar -xOzf "$TMP/$ASSET" -- "$ENTRY" > "$TMP/nession" || die "could not read the target CLI"
[ -s "$TMP/nession" ] || die "the target CLI is empty"
chmod 0700 "$TMP/nession"
[ "$(sha256_of "$TMP/$ASSET")" = "$EXPECTED" ] || die "staged archive changed before handoff"

set -- install "$VER" --bootstrap --local-artifact "$TMP/$ASSET" --artifact-sha256 "$EXPECTED"
if [ -n "$INSTALL_DIR" ]; then set -- "$@" --dir "$INSTALL_DIR"; fi
if [ -n "$BINS" ]; then set -- "$@" --bins "$BINS"; fi
if [ "$DRY_RUN" = 1 ]; then set -- "$@" --dry-run; fi
if [ "$NO_RESTART" = 1 ]; then set -- "$@" --no-restart; fi

# Retain the v1 probe for old callers, but require a distinct target-owned
# apply contract here. A published v1 Current is never asked to mutate.
CONTRACT=$(NESSION_NO_UPDATE_CHECK=1 "$TMP/nession" --install-handoff-contract 2>/dev/null)   || die "release ${VER} does not support verified target-owned apply"
case "$CONTRACT" in
  "nession-install-handoff-v2 $VER "*) ;;
  *) die "release ${VER} does not support verified target-owned apply" ;;
esac

NESSION_NO_UPDATE_CHECK=1 "$TMP/nession" "$@" </dev/null &
CHILD=$!
status=0
wait "$CHILD" || status=$?
while [ "$INTERRUPTED" = 1 ] && kill -0 "$CHILD" 2>/dev/null; do
  INTERRUPTED=0
  wait "$CHILD" && status=0 || status=$?
done
CHILD=""
exit "$status"
