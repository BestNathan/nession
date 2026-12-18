#!/usr/bin/env bash
# Read-only preflight. Invoke from the trusted checkout, under the fixture UID.
set -euo pipefail

if [[ "$#" != 2 || ! "$2" =~ ^[0-9a-f]{40}$ ]]; then
  echo 'Supply an absolute candidate checkout and an exact commit SHA' >&2
  exit 1
fi
candidate="$1"
expected="$2"
if [[ "$candidate" != /* || "$(git -C "$candidate" rev-parse HEAD)" != "$expected" ]] ||
  ! git -C "$candidate" diff --no-ext-diff --quiet HEAD --; then
  echo 'Candidate must be a clean checkout of the requested SHA' >&2
  exit 1
fi
untracked="$(git -C "$candidate" ls-files --others --exclude-standard)"
if [[ -n "$untracked" ]]; then
  echo 'Candidate checkout contains untracked source' >&2
  exit 1
fi

if [[ "$(uname -s)" != Linux || "$(uname -m)" != x86_64 ||
      "$(id -u)" == 0 || "$(id -un)" != nession-chrome-ci ]] ||
  ! awk '$1 == "NoNewPrivs:" { seen = ($2 == 1) } END { exit !seen }' /proc/self/status; then
  echo 'Expected the dedicated non-root Linux x86_64 fixture account with NoNewPrivs' >&2
  exit 1
fi

browser_root=/opt/nession-ci/chrome-151.0.7922.34
browser="$browser_root/chrome"
browser_sha=0b20b130e7edd9dd51873be867761295fe0cfad490c2b9a64f95bd3cfc08fa71
for directory in /opt /opt/nession-ci "$browser_root"; do
  invalid="$(find "$directory" -maxdepth 0 \( ! -type d -o ! -uid 0 -o -perm /022 \) -print)"
  if [[ "$(realpath -- "$directory")" != "$directory" || -n "$invalid" ]]; then
    echo 'Chrome installation ancestors must be canonical and writable only by root' >&2
    exit 1
  fi
done
invalid="$(find "$browser_root" \( \! \( -type d -o -type f \) -o ! -uid 0 -o -perm /6022 \) -print)"
if [[ ! -x "$browser" || -n "$invalid" ]]; then
  echo 'The Chrome installation must be immutable to the fixture account' >&2
  exit 1
fi
printf '%s  %s\n' "$browser_sha" "$browser" | sha256sum --check --status
printf '%s\n' "$browser"
