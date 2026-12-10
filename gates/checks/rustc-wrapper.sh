#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='rustc-wrapper'
GATE_NAME='Rust compiler wrapper contract'
GATE_COMMAND='bash ./scripts/rustc-wrapper-selftest.sh && bash ./scripts/build-cache-setup-selftest.sh'
GATE_SUCCESS='the local rustc wrapper selects the pinned sccache/fallback correctly and the pinned-tool setup contract rejects missing or mismatched installs'
GATE_FAILURE='the rustc wrapper or pinned-tool setup no longer satisfies its repository contract'
GATE_REPAIR='fix scripts/rustc-wrapper.sh, scripts/lib/local-build-cache.sh, scripts/build-cache-setup.sh or their selftests; do not bypass the wrapper contract'
GATE_OWNER='scripts/rustc-wrapper.sh + scripts/lib/local-build-cache.sh + scripts/build-cache-setup.sh + their selftests'
GATE_MATCH_MODE='strict'
GATE_INPUTS=('scripts/rustc-wrapper.sh' 'scripts/rustc-wrapper-selftest.sh' 'scripts/lib/local-build-cache.sh' 'scripts/build-cache-setup.sh' 'scripts/build-cache-setup-selftest.sh' '.cargo/config.toml')
GATE_REQUIRES=('bash')

gate_check() {
  gate_require_path './scripts/rustc-wrapper-selftest.sh' 'Restore ./scripts/rustc-wrapper-selftest.sh.' || return $?
  gate_require_path './scripts/build-cache-setup-selftest.sh' 'Restore ./scripts/build-cache-setup-selftest.sh.' || return $?
  gate_run_invariant bash ./scripts/rustc-wrapper-selftest.sh || return $?
  gate_run_invariant bash ./scripts/build-cache-setup-selftest.sh
}

gate_main "$@"
