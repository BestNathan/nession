#!/usr/bin/env bash
# Static check: test code must not share state between test *runs*.
#
# Rules enforced (see "测试并发安全" in CLAUDE.md):
#   1. No hardcoded listen port or bind address.
#   2. No fixed filename under the shared system temp dir / time+counter path.
#   3. Production path resolvers must have an explicit owned root.
#   4. Never trust misspelled NESSON_TMUX_SOCKET.
#   5. No process-global env mutation in integration tests.
#   6. E2E/Acceptance code uses run-scoped constants from e2e/runtime.ts.
#   7. Integration tests construct SessionMetadataStore::with_root.
#   9. No recursive deletion derived directly from ambient/caller input.
#  10. Harness files never spread process.env into children.
#
# Implemented in single-process Node.js (scripts/check-test-isolation.mjs).
#
# Usage:
#   ./scripts/check-test-isolation.sh               # check the tree + inventory
#   ./scripts/check-test-isolation.sh --list        # print the scanned regions
#   ./scripts/check-test-isolation.sh --root <dir>  # check an isolated root (skips inventory unless --check-inventory)

set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
exec node "${SCRIPT_DIR}/check-test-isolation.mjs" "$@"
