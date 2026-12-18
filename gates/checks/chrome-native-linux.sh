#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "$GATE_DIR/../lib/common.sh"

GATE_ID='chrome-native-linux'
GATE_NAME='Real Linux Chrome sandbox and local runtime isolation'
GATE_COMMAND='bash scripts/ci/chrome-linux-runtime/run-fixture.sh'
GATE_SUCCESS='real disposable browser lifecycle and available extension fixtures execute under the isolated native runner'
GATE_FAILURE='native Chrome lifecycle, extension fixture or isolation assertion failed'
GATE_REPAIR='inspect the exact candidate and protected native runner receipt; repair the product or runner without weakening isolation'
GATE_OWNER='scripts/ci/chrome-linux-runtime/run-fixture.sh'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'Cargo.toml'
  '**/Cargo.toml'
  'Cargo.lock'
  'rust-toolchain.toml'
  '.cargo/**'
  'crates/nession-chrome/**'
  'crates/nession-chrome-bridge/**'
  'crates/nession-agent/src/main.rs'
  'crates/nession-agent/src/runtime.rs'
  'crates/nession-agent/src/extension.rs'
  'crates/nession-agent/src/config.rs'
  'crates/nession-agent/src/config/**'
  'crates/nession-cli/src/args.rs'
  'crates/nession-cli/src/commands/chrome/**'
  'crates/nession-cli/src/commands/mod.rs'
  'crates/nession-cli/src/versions/**'
  'crates/nession-cli/src/main.rs'
  'crates/nession-common/src/config.rs'
  'crates/nession-common/src/extension.rs'
  'crates/nession-common/src/paths.rs'
  'crates/nession-common/src/paths/**'
  'crates/nession-protocol/**'
  'extensions/chrome/**'
  'scripts/ci/chrome-linux-runtime/**'
  'scripts/ci/chrome-linux-canary/**'
  'scripts/evidence/chrome-native-*.mjs'
  '.github/workflows/ci-quality.yml'
)
GATE_REQUIRES=('bash' 'cargo' 'curl' 'git' 'jq' 'linux' 'native-chrome-linux' 'node' 'npm' 'python3' 'tmux')

gate_check() {
  if [[ "${GITHUB_EVENT_NAME:-}" == workflow_dispatch && -z "${NESSION_CHROME_FIXTURE_KIND:-}" ]]; then
    gate_require_env EXACT_POLICY 'the protected explicit native Gate must bind its policy revision' || return $?
    gate_require_env CANDIDATE_SHA 'the protected explicit native Gate must bind its candidate revision' || return $?
    gate_run_invariant bash scripts/ci/chrome-linux-runtime/run-extension.sh "$EXACT_POLICY" "$CANDIDATE_SHA"
  else
    gate_require_env NESSION_CHROME_FIXTURE_KIND 'execute through the protected ordinary native Chrome runner' || return $?
    gate_run_invariant bash scripts/ci/chrome-linux-runtime/run-fixture.sh
  fi
}

gate_main "$@"
