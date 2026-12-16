#!/usr/bin/env bash
# From any checkout containing the fixture, pass the full commit to reproduce.
set -euo pipefail

if [[ "$#" != 1 || ! "$1" =~ ^[0-9a-f]{40}$ ]]; then
  echo 'Supply the full source commit to reproduce' >&2
  exit 1
fi
source_sha="$1"
git cat-file -e "$source_sha^{commit}"
fixture_dir="$(mktemp -d)"
trap 'rm -r -- "$fixture_dir"' EXIT
git archive "$source_sha" | tar -x -C "$fixture_dir"
chmod 755 "$fixture_dir"
printf 'Chrome IPC different-UID proof source=%s\n' "$source_sha"

# The supervisor can drop to the two test UIDs. The endpoint and both clients
# run without root, and only this disposable socket is opened for the control.
docker run --rm --cap-drop=ALL --cap-add=SETUID --cap-add=SETGID \
  --security-opt no-new-privileges \
  --mount "type=bind,src=$fixture_dir,dst=/source,readonly" --workdir /source \
  rust:1.96.0-bookworm@sha256:5e2214abe154fe26e39f64488952e5c991eeed1d6d6da7cc8381ae83927f0cfc \
  bash /source/crates/nession-chrome-bridge/fixtures/linux-uid-worker.sh
