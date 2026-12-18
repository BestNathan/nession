#!/usr/bin/env bash
# Reviewed transition source for the first native Gate registration. The
# registered Gate becomes authoritative after protected merge; remove the
# transition template once that registration is protected.
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "$GATE_DIR/../lib/common.sh"

GATE_ID='chrome-native-linux'
GATE_NAME='Real Linux Chrome sandbox and local runtime isolation'
GATE_COMMAND='bash scripts/ci/chrome-linux-runtime/run-extension.sh'
GATE_SUCCESS='real disposable browser lifecycle and available extension fixtures execute under the isolated native runner'
GATE_FAILURE='native Chrome lifecycle, extension fixture or isolation assertion failed'
GATE_REPAIR='inspect the exact candidate and protected native runner receipt; repair the product or runner without weakening isolation'
GATE_OWNER='scripts/ci/chrome-linux-runtime/run-extension.sh'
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
# The composite native capability provisions its own immutable, pinned Rust
# toolchain. Generic cargo setup is intentionally outside this execution route.
GATE_REQUIRES=('bash' 'curl' 'git' 'jq' 'linux' 'native-chrome-linux' 'node' 'npm' 'python3' 'tmux')

gate_check() {
  gate_require_env EXACT_POLICY 'native Gate requires the reviewed protected policy' || return $?
  gate_require_env EXACT_HEAD 'native Gate requires an authenticated exact candidate' || return $?
  gate_require_env QUALITY_NATIVE_RECEIPT_FILE 'native Gate requires private runner receipt storage' || return $?
  gate_run_invariant bash scripts/ci/chrome-linux-runtime/run-extension.sh "$EXACT_POLICY" "$EXACT_HEAD"
}

gate_main "$@"
