#!/usr/bin/env bash
# Per-crate coverage threshold check for Rust workspace using cargo-llvm-cov
# Exit 0 if all crates meet their thresholds, exit 1 otherwise
#
# Usage:
#   ./scripts/check-coverage.sh                 # Check all crates
#   ./scripts/check-coverage.sh crate1 crate2   # Check only specified crates

set -euo pipefail

if [ "${CI:-}" = "true" ] && [ -z "${CARGO_INCREMENTAL:-}" ]; then
    export CARGO_INCREMENTAL=0
fi

# Private tmux socket for this run. The coverage run executes the same tests as
# `just test`, so it creates real tmux sessions and needs the same isolation —
# and it is the gate CI runs, where a shared socket would be shared with
# whatever else the runner is doing.
# shellcheck source=scripts/tmux-run-socket.sh
. "$(dirname "$0")/tmux-run-socket.sh"
trap 'nession_tmux_run_cleanup' EXIT INT TERM

# Colors
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m'

# ── Coverage thresholds per crate (line coverage percentage) ────────────
# Core crates: 80%+ target
# CLI: lower threshold (excluded commands not testable)
declare -A THRESHOLDS=(
    ["nession-common"]=80
    ["nession-agent"]=80
    ["nession-server"]=80
    ["nession-cli"]=40
    ["nession-claude-code"]=80
    ["nession-git"]=80
    ["nession-protocol"]=80
    ["nession-runtime"]=80
    # A consumer boundary: pure library, and the one crate whose whole job is to
    # be testable without a provider. Same threshold as `nession-runtime` for
    # the same reason — shared by more than one consumer, so its correctness is
    # not any one consumer's to notice.
    ["nession-client"]=80
)

# macOS tmux 3.6b crashes when control-mode clients disconnect in parallel
# tests.  Those tests are skipped on macOS (cfg!(target_os = "macos")),
# so ControlModeSession code (~121 lines) isn't covered locally.  Linux CI
# exercises the full path.  Adjust the agent threshold on macOS to account
# for the uncovered control-mode module.
if [ "$(uname -s)" = "Darwin" ]; then
    THRESHOLDS["nession-agent"]=79
fi

# ── Fix instructions per crate ──────────────────────────────────────────
declare -A FIX_HINTS=(
    ["nession-common"]="Add unit tests in crates/nession-common/src/ (inline #[cfg(test)] modules)."
    ["nession-agent"]="Add unit tests in crates/nession-agent/src/. Run: cargo test -p nession-agent"
    ["nession-server"]="Add unit tests in crates/nession-server/src/. Run: cargo test -p nession-server"
    ["nession-cli"]="CLI coverage target is 40%. Add tests in crates/nession-cli/."
    ["nession-claude-code"]="Add unit tests in crates/nession-claude-code/src/. Run: cargo test -p nession-claude-code"
    ["nession-git"]="Add unit tests in crates/nession-git/src/ and integration tests in crates/nession-git/tests/ (they build a real temporary repository). Run: cargo test -p nession-git"
    ["nession-protocol"]="Add unit tests in crates/nession-protocol/src/. The kernel is pure data and resolution and the contracts are pure wire shapes, so every rule it enforces has a test that fails when the rule is removed: kernel rules in src/kernel/, a contract's own tests in src/contracts/<family>/tests.rs. Run: cargo test -p nession-protocol"
    ["nession-runtime"]="Add unit tests in crates/nession-runtime/src/. The lanes and the outbound queue are pure mechanism, so every rule they enforce has a `#[tokio::test]` that fails when the rule is removed — including the ones the three runtimes' copies were each carrying. Run: cargo test -p nession-runtime"
    ["nession-client"]="Add unit/mock tests in crates/nession-client/ (e.g. tests/mock_server.rs owns correlation). Cross-crate against_agent/against_server integration tests live in crates/nession-workspace-tests/. Run: cargo test -p nession-client"
)

# Filter to specified crates if arguments provided
if [ $# -gt 0 ]; then
    declare -A FILTERED
    for arg in "$@"; do
        if [ -n "${THRESHOLDS[$arg]+x}" ]; then
            FILTERED[$arg]=${THRESHOLDS[$arg]}
        fi
    done
    unset THRESHOLDS
    declare -A THRESHOLDS
    for key in "${!FILTERED[@]}"; do
        THRESHOLDS[$key]=${FILTERED[$key]}
    done
    if [ ${#THRESHOLDS[@]} -eq 0 ]; then
        echo -e "${YELLOW}→ No matching crates to check, skipping coverage${NC}"
        exit 0
    fi
fi

echo -e "${YELLOW}→ Checking Rust test coverage by crate...${NC}"
echo ""

# ── Pre-flight: check dependencies ──────────────────────────────────────

# Check jq
if ! command -v jq &>/dev/null; then
    echo -e "${RED}━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━${NC}"
    echo -e "${RED}  ✗ 'jq' is not installed — required to parse coverage JSON${NC}"
    echo -e "${YELLOW}  Fix: brew install jq${NC}"
    echo -e "${RED}━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━${NC}"
    exit 1
fi

# Build list of -p flags
PACKAGE_FLAGS=""
for crate in "${!THRESHOLDS[@]}"; do
    PACKAGE_FLAGS="$PACKAGE_FLAGS -p $crate"
done
# Cross-crate integration tests relocated out of cyclic dev-dependencies (#5777
# M5b) live in the leaf `nession-workspace-tests` crate. Run them under LLVM
# instrumentation when measuring affected crates without adding the test-only
# crate to THRESHOLDS.
if [ -n "${THRESHOLDS[nession-server]+x}" ] || [ -n "${THRESHOLDS[nession-agent]+x}" ] || [ -n "${THRESHOLDS[nession-client]+x}" ]; then
    PACKAGE_FLAGS="$PACKAGE_FLAGS -p nession-workspace-tests"
fi

# Run llvm-cov with JSON output on just the target crates.
# bash ≥5.0 exits on $(failing_cmd) with set -e (unlike bash 3.2 on macOS),
# so we temporarily disable errexit around cargo llvm-cov.
# The JSON stays in a private file (the gate's data channel). libtest progress
# on stderr is tee'd to the job log and retained for failure diagnostics, so a
# hung coverage run names the last test it started instead of silently holding
# rust-check until the platform timeout.
COV_STDERR=$(mktemp)
COV_JSON=$(mktemp)
COV_FIFO=$(mktemp -u)
mkfifo "$COV_FIFO"
tee "$COV_STDERR" <"$COV_FIFO" >&2 &
COV_TEE_PID=$!
set +e
# Skip PTY/tmux timing-sensitive tests that are too slow under LLVM
    # instrumentation.  They pass fine with plain `cargo test`.
    SKIP_FLAGS="--skip terminal_io"
    cargo llvm-cov $PACKAGE_FLAGS --json -- $SKIP_FLAGS \
        >"$COV_JSON" 2>"$COV_FIFO"
COV_STATUS=$?
set -e
wait "$COV_TEE_PID" 2>/dev/null || true
rm -f "$COV_FIFO"
JSON=$(cat "$COV_JSON")

if [ -z "$JSON" ]; then
    echo -e "${RED}━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━${NC}"
    # A failed test run produces no coverage JSON, but "no JSON" is not the
    # same fact as "the tool is missing": the previous message sent readers to
    # `cargo install` while the real failure was a Rust test panicking under
    # the coverage build. Name the boundary the evidence actually crossed.
    if grep -qE 'test result: FAILED|^failures:$|panicked at|error: test failed' "$COV_STDERR"; then
        echo -e "${RED}  ✗ cargo llvm-cov ran, but the Rust tests failed (exit ${COV_STATUS})${NC}"
        echo -e "${YELLOW}  ── failing tests ──${NC}"
        # libtest prints `test <name> ... FAILED`; strip ANSI first because the
        # CI environment sets CARGO_TERM_COLOR=always.
        # -A2 carries the panic message (the assertion and its diagnostics),
        # which is the evidence a reader needs; the location alone is not.
        sed -E 's/\x1B\[[0-9;]*[A-Za-z]//g' "$COV_STDERR" \
            | grep -A2 -E '^test .* \.\.\. FAILED$|panicked at' \
            | head -60 \
            | while IFS= read -r line; do echo -e "  ${YELLOW}| ${line}${NC}"; done
        echo -e "${YELLOW}  Fix: repair the failing Rust test; a coverage threshold cannot be evaluated from a failed run${NC}"
    else
        echo -e "${RED}  ✗ cargo llvm-cov not installed or failed to run (exit ${COV_STATUS})${NC}"
        if [ -s "$COV_STDERR" ]; then
            echo -e "${YELLOW}  ── last 20 lines of stderr ──${NC}"
            tail -60 "$COV_STDERR" | while IFS= read -r line; do
                echo -e "  ${YELLOW}| ${line}${NC}"
            done
        fi
        echo -e "${YELLOW}  Fix: cargo install cargo-llvm-cov${NC}"
        echo -e "${YELLOW}       rustup component add llvm-tools-preview${NC}"
    fi
    echo -e "${RED}━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━${NC}"
    rm -f "$COV_STDERR" "$COV_JSON"
    exit 1
fi
rm -f "$COV_STDERR" "$COV_JSON"

# Repository Metrics consumes the exact LLVM payload this canonical coverage
# gate evaluates. Opt-in only: ordinary gate runs keep no generated state.
if [ -n "${NSESSION_COVERAGE_JSON:-}" ]; then
    mkdir -p "$(dirname "$NSESSION_COVERAGE_JSON")"
    printf '%s\n' "$JSON" > "$NSESSION_COVERAGE_JSON"
fi

HAS_ERROR=0
BELOW_THRESHOLD=()

# Parse coverage per crate using jq
for crate in "${!THRESHOLDS[@]}"; do
    threshold=${THRESHOLDS[$crate]}

    # Sum lines/covered across all files in this crate (excluding main.rs)
    result=$(echo "$JSON" | jq -r --arg crate "$crate" '
        [.data[0].files[]
         | select(.filename | contains("/crates/" + $crate + "/"))
         | select(.filename | endswith("/main.rs") | not)]
        | {
            covered: (map(.summary.lines.covered) | add // 0),
            count: (map(.summary.lines.count) | add // 0)
          }
        | if .count > 0 then "\(.covered) \(.count)" else "0 0" end
    ')

    covered=$(echo "$result" | awk '{print $1}')
    count=$(echo "$result" | awk '{print $2}')

    # Guard against empty values from jq parsing failures
    if [ -z "$count" ] || [ "$count" -eq 0 ]; then
        echo -e "${YELLOW}  ${crate}: no coverage data — test binary may not have produced coverage${NC}"
        continue
    fi

    coverage=$((covered * 100 / count))

    if [ $coverage -ge $threshold ]; then
        echo -e "${GREEN}  ✓ ${crate}: ${coverage}% (≥ ${threshold}%)  [${covered}/${count} lines]${NC}"
    else
        gap=$((threshold - coverage))
        hint=${FIX_HINTS[$crate]:-"Add tests for this crate."}
        echo -e "${RED}  ✗ ${crate}: ${coverage}% (< ${threshold}%)  [${covered}/${count} lines, need ~${gap}% more]${NC}"
        echo -e "${RED}     Fix: ${hint}${NC}"
        HAS_ERROR=1
        BELOW_THRESHOLD+=("$crate")
    fi
done

echo ""

if [ $HAS_ERROR -eq 1 ]; then
    echo -e "${RED}━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━${NC}"
    echo -e "${RED}  ✗ Coverage check FAILED${NC}"
    echo ""
    echo -e "${YELLOW}  Crates below threshold: ${BELOW_THRESHOLD[*]}${NC}"
    echo ""
    echo -e "${YELLOW}  How to fix:${NC}"
    echo -e "    1. Write unit tests for uncovered code in the failing crate(s)."
    echo -e "    2. Run coverage locally: cargo llvm-cov -p <crate> --html"
    echo -e "    3. Open target/llvm-cov/html/index.html to see uncovered lines."
    echo -e "    4. Add tests, re-run: ./scripts/check-coverage.sh"
    echo -e "${RED}━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━${NC}"
    exit 1
else
    echo -e "${GREEN}✓ All crates meet coverage thresholds${NC}"
    exit 0
fi
