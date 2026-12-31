#!/usr/bin/env bash
# Run cargo test and print failures + panic messages + summary.
# Preserves cargo test exit code.
set -o pipefail

if [ "${CI:-}" = "true" ] && [ -z "${CARGO_INCREMENTAL:-}" ]; then
    export CARGO_INCREMENTAL=0
fi

RED='\033[0;31m'
YELLOW='\033[1;33m'
NC='\033[0m'

# Private tmux socket for this run — tests create real tmux sessions, and two
# runs sharing a server sabotage each other. Defines nession_tmux_run_cleanup.
# shellcheck source=scripts/tmux-run-socket.sh
. "$(dirname "$0")/tmux-run-socket.sh"

tmp=$(mktemp)
trap 'rm -f "$tmp"; nession_tmux_run_cleanup' EXIT INT TERM

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd -P)"

if [ "${1:-}" = "--route" ]; then
    # Canonical workspace-wide or impact-scoped selection (#4064 / #5777).
    # `scripts/rust-test-route.mjs` owns which targets run; this script
    # executes exactly that selection and keeps the failure-reporting contract.
    if [ "$#" -lt 2 ]; then
        echo "usage: $0 --route <unit|integration> [--manifest-path <path>] [--packages <csv>|--targets <pkg:target,...>]" >&2
        exit 2
    fi
    route_mode="$2"
    shift 2
    case "$route_mode" in
        unit|integration) ;;
        *) echo "usage: $0 --route <unit|integration> [--manifest-path <path>] [--packages <csv>|--targets <pkg:target,...>]" >&2; exit 2 ;;
    esac
    if ! command -v node >/dev/null 2>&1; then
        echo "[ERROR] node is required to select the Rust test route" >&2
        exit 2
    fi
    route_selector_args=()
    cargo_manifest_args=()
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --manifest-path)
                [ "$#" -ge 2 ] || { echo "missing value for --manifest-path" >&2; exit 2; }
                route_selector_args+=(--manifest-path "$2")
                cargo_manifest_args+=(--manifest-path "$2")
                shift 2
                ;;
            --packages|--targets)
                [ "$#" -ge 2 ] || { echo "missing value for $1" >&2; exit 2; }
                route_selector_args+=("$1" "$2")
                shift 2
                ;;
            *)
                echo "unknown --route argument: $1" >&2
                exit 2
                ;;
        esac
    done
    invocations_json=$(node "$SCRIPT_DIR/rust-test-route.mjs" --cargo-invocations "$route_mode" "${route_selector_args[@]}") || exit 2
    if ! inventory=$(node "$SCRIPT_DIR/rust-test-route.mjs" --inventory "$route_mode" "${route_selector_args[@]}"); then
        exit 2
    fi
    # Machine-readable selection: the CI step log carries the exact target set.
    printf '%s\n' "$inventory"
    if [ -n "${NSESSION_RUST_TEST_INVENTORY:-}" ]; then
        mkdir -p "$(dirname "$NSESSION_RUST_TEST_INVENTORY")"
        printf '%s\n' "$inventory" >"$NSESSION_RUST_TEST_INVENTORY"
    fi
    cargo_runner_args=()
    if [ -n "${NSESSION_RUST_TEST_REPORT_DIR:-}" ]; then
        mkdir -p "${NSESSION_RUST_TEST_REPORT_DIR}/targets"
        cargo_runner_args=(--config "target.'cfg(all())'.runner=\"${SCRIPT_DIR}/rust-test-target-runner.sh\"")
    fi
    : >"$tmp"
    rc=0
    inv_count=$(node -e 'const arr = JSON.parse(process.argv[1]); console.log(arr.length);' "$invocations_json") || exit 2
    idx=0
    while [ "$idx" -lt "$inv_count" ]; do
        args_file=$(mktemp)
        node -e 'const arr = JSON.parse(process.argv[1])[Number(process.argv[2])]; for (const a of arr) process.stdout.write(a + "\n");' "$invocations_json" "$idx" >"$args_file" || { rm -f "$args_file"; exit 2; }
        inv_args=()
        while IFS= read -r inv_arg; do
            [ -n "$inv_arg" ] && inv_args[${#inv_args[@]}]="$inv_arg"
        done <"$args_file"
        rm -f "$args_file"
        cargo test --color=always "${cargo_runner_args[@]}" "${cargo_manifest_args[@]}" "${inv_args[@]}" >>"$tmp" 2>&1
        step_rc=$?
        if [ "$step_rc" -ne 0 ] && [ "$rc" -eq 0 ]; then
            rc=$step_rc
        fi
        idx=$((idx + 1))
    done
    if [ -n "${NSESSION_RUST_TEST_REPORT_DIR:-}" ]; then
        grep -E 'Running.*\(.*\)' "$tmp" >"${NSESSION_RUST_TEST_REPORT_DIR}/cargo-running.txt" || : >"${NSESSION_RUST_TEST_REPORT_DIR}/cargo-running.txt"
    fi
else
    cargo test --workspace --color=always "$@" >"$tmp" 2>&1
    rc=$?
fi

# Show test output lines: test results, panics, errors.
# Drop compilation/checking/downloading noise.
grep -E '(FAILED|^test |^thread |panicked|^Error |^error\[|^error:)' "$tmp" || true

# A panic's message is on the line after `thread ... panicked at ...:`; without
# it a red Gate names the location but not the invariant it observed.
grep -A2 'panicked at' "$tmp" || true

if [ $rc -ne 0 ]; then
    failures=$(grep -c 'FAILED' "$tmp" 2>/dev/null || echo 0)
    echo ""
    echo -e "${RED}━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━${NC}"
    echo -e "${RED}  ${failures} match(es) for FAILED — check above for details${NC}"
    echo ""
    echo -e "${YELLOW}  Debug tips:${NC}"
    echo -e "    1. Re-run a single test:  cargo test -p <crate> -- <test_name>"
    echo -e "    2. Show full output:       cargo test -p <crate> -- <test_name> --nocapture"
    echo -e "    3. Backtrace:              RUST_BACKTRACE=1 cargo test"
    echo -e "${RED}━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━${NC}"
fi

exit $rc
