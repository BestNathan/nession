#!/usr/bin/env bash
set -euo pipefail

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
if [[ "$#" == 0 ]]; then
  source_sha="$(git rev-parse HEAD)"
  artifact="$work/packages"
  python3 -B scripts/agent-plugins/packages.py build "$source_sha" "$artifact"
  version="$(jq -er .version "$artifact/plugin-release.json")"
elif [[ "$#" == 3 ]]; then
  source_sha="$1"
  artifact="$2"
  version="$3"
else
  printf '%s\n' 'usage: run_native_ci.sh [source-sha package-dir version]' >&2
  exit 2
fi

if [[ "${GITHUB_ACTIONS:-false}" == true ]]; then
  bash scripts/agent-plugins/install_native_clients.sh "$work/clients"
  export PATH="$work/clients/bin:$PATH"
fi

python3 -B scripts/agent-plugins/native_smoke.py "$artifact" "$source_sha" "$version" claude codex agy
