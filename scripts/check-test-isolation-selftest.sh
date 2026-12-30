#!/usr/bin/env bash
# Verify scripts/check-test-isolation.sh actually fires. Injects one violation
# of each rule into a scratch test file, checks it is reported, then removes it.
# A gate that silently stops detecting is worse than no gate.
set -uo pipefail

# Keep all static violation probes inside an isolated temporary root so the
# selftest never writes into or rescans the live repository working tree.
PROBE_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/nession-isolation-selftest.XXXXXX")"
HARNESS_TMP=""
SWEEP_AGED=""
SWEEP_FORGED=""
SWEEP_FOREIGN=""
INV_PID=""
INV_OUT="$PROBE_ROOT/inventory-selftest.log"
cleanup() {
    if [[ -n ${INV_PID:-} ]]; then
        kill "$INV_PID" >/dev/null 2>&1 || true
        wait "$INV_PID" >/dev/null 2>&1 || true
    fi
    if [[ -n ${SWEEP_AGED:-} ]]; then
        tmux -S "$SWEEP_AGED/tmux.sock" kill-server >/dev/null 2>&1 || true
        rm -rf "$SWEEP_AGED" 2>/dev/null || true
    fi
    if [[ -n ${SWEEP_FOREIGN:-} ]]; then
        tmux -S "$SWEEP_FOREIGN/tmux.sock" kill-server >/dev/null 2>&1 || true
        rm -rf "$SWEEP_FOREIGN" 2>/dev/null || true
    fi
    [[ -n ${SWEEP_FORGED:-} ]] && rm -rf "$SWEEP_FORGED" 2>/dev/null || true
    [[ -n ${HARNESS_TMP:-} ]] && rm -rf "$HARNESS_TMP" 2>/dev/null || true
    [[ -n ${PROBE_ROOT:-} ]] && rm -rf "$PROBE_ROOT" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

# Start the isolated merge-head contract self-test concurrently with the static
# probes and harness checks so wall-clock time is bounded by the slower branch.
node scripts/test-runtime-inventory.mjs --self-test >"$INV_OUT" 2>&1 &
INV_PID=$!

TARGET="$PROBE_ROOT/crates/nession-common/tests/zz_isolation_probe.rs"
JS_TARGET="$PROBE_ROOT/e2e/runner/zz_isolation_probe.mjs"
E2E_TARGET="$PROBE_ROOT/e2e/tests/browser/zz_isolation_probe.spec.ts"
mkdir -p "$(dirname "$TARGET")" "$(dirname "$JS_TARGET")" "$(dirname "$E2E_TARGET")"

pass=0
fail=0

probe() {
    local name="$1" expect="$2" body="$3"
    printf '%s\n' "$body" >"$TARGET"
    local out
    out=$(./scripts/check-test-isolation.sh --root "$PROBE_ROOT" 2>&1)
    if grep -q "$expect" <<<"$out"; then
        echo "  ✓ detected: $name"
        pass=$((pass + 1))
    else
        echo "  ✗ MISSED:   $name  (expected /$expect/)"
        echo "$out" | sed 's/^/      /'
        fail=$((fail + 1))
    fi
    rm -f "$TARGET"
}

js_probe() {
    local target="$1" name="$2" expect="$3" body="$4"
    printf '%s\n' "$body" >"$target"
    local out
    out=$(./scripts/check-test-isolation.sh --root "$PROBE_ROOT" 2>&1)
    if grep -q "$expect" <<<"$out"; then
        echo "  ✓ detected: $name"
        pass=$((pass + 1))
    else
        echo "  ✗ MISSED:   $name  (expected /$expect/)"
        echo "$out" | sed 's/^/      /'
        fail=$((fail + 1))
    fi
    rm -f "$target"
}

echo "→ each rule must fire on an injected violation"

probe "rule 1: let port = literal" "hardcoded port literal" \
    '#[test]
fn t() {
    let port = 31234;
    let _ = port;
}'

probe "rule 1: hardcoded bind address" "hardcoded bind address" \
    'use tokio::net::TcpListener;
#[test]
fn t() {
    let _ = TcpListener::bind("127.0.0.1:31235");
}'

probe "rule 1: bind on a supplied port" "bind on a caller-supplied port" \
    'use tokio::net::TcpListener;
async fn helper(port: u16) {
    let _ = TcpListener::bind(format!("127.0.0.1:{port}")).await;
}'

probe "rule 2: fixed name in temp dir" "fixed name in the shared temp dir" \
    '#[test]
fn t() {
    let _ = std::env::temp_dir().join("nession-probe-fixed.db");
}'

probe "rule 2: time + counter path" "time+counter path is not unique" \
    'use std::sync::atomic::AtomicU64;
static COUNTER: AtomicU64 = AtomicU64::new(0);'

probe "rule 3: nession_home without NESION_HOME" "without an owned root" \
    '#[test]
fn t() {
    let _ = nession_common::paths::nession_home().unwrap();
}'

probe "rule 4: misspelled socket override" "misspelled tmux-socket override" \
    '#[test]
fn t() {
    std::env::set_var("NESSON_TMUX_SOCKET", "/tmp/probe.sock");
}'

probe "rule 5: process-global env mutation" "process-global env mutation" \
    '#[test]
fn t() {
    std::env::set_var("PROBE", "1");
    std::env::remove_var("PROBE");
}'

probe "rule 7: production metadata store" "SessionMetadataStore::new in an integration test" \
    '#[test]
fn t() {
    let _ = nession_agent::session::metadata::SessionMetadataStore::new(
        std::sync::Arc::new(nession_agent::tmux::SessionManager::new()),
    );
}'

js_probe "$E2E_TARGET" "rule 6: fixed E2E endpoint" "fixed E2E endpoint or run root" \
    "import { test } from '@playwright/test';
test('probe', async ({ page }) => {
  await page.goto('/?server_url=' + encodeURIComponent('ws://localhost:19090/ws'));
});"

js_probe "$JS_TARGET" "rule 9: recursive deletion of ambient path" "recursive deletion of ambient or caller-supplied path" \
    "const fs = require('node:fs');
fs.rmSync(process.env.HOME, { recursive: true, force: true });"

js_probe "$JS_TARGET" "rule 10: harness spreads process.env" "harness spreads process.env into a child" \
    "const { spawn } = require('node:child_process');
spawn('true', [], { env: { ...process.env, CI: '' } });"

echo "→ a compliant file must NOT fire"
printf '%s\n' 'use tokio::net::TcpListener;
#[test]
fn t() {
    let _dir = tempfile::tempdir().unwrap();
    let _own = std::path::Path::new("/tmp/nession-probe/tmux.sock");
}
async fn helper() {
    let _ = TcpListener::bind("127.0.0.1:0").await;
}' >"$TARGET"
if ./scripts/check-test-isolation.sh --root "$PROBE_ROOT" >/dev/null 2>&1; then
    echo "  ✓ no false positive on compliant code"
    pass=$((pass + 1))
else
    echo "  ✗ FALSE POSITIVE on compliant code"
    ./scripts/check-test-isolation.sh --root "$PROBE_ROOT" 2>&1 | sed 's/^/      /'
    fail=$((fail + 1))
fi
rm -f "$TARGET" "$JS_TARGET" "$E2E_TARGET"

echo "→ the Test Runtime harness refuses inherited production-like paths"
HARNESS_TMP=$(mktemp -d /tmp/nession-harness-selftest.XXXXXX)
canary="$HARNESS_TMP/production-home"
mkdir -p "$canary"
printf 'sentinel\n' >"$canary/sentinel"
harness_init() {
    env -u NSESSION_TEST_RUNTIME_DIR -u NSESSION_TEST_RUNTIME_MANIFEST \
        -u NESION_HOME -u NESION_RUNTIME_DIR -u NESION_TMUX_SOCKET \
        "$@" bash -c '. scripts/test-runtime.sh; nession_test_runtime_init' 2>&1
}
out=$(harness_init NESION_HOME="$canary")
if [[ $? -ne 0 ]] && grep -q 'REFUSED' <<<"$out" && grep -qx 'sentinel' "$canary/sentinel"; then
    echo "  ✓ inherited production-like home refused before touching the canary"
    pass=$((pass + 1))
else
    echo "  ✗ MISSED: inherited production-like home was not refused"
    echo "$out" | sed 's/^/      /'
    fail=$((fail + 1))
fi
out=$(harness_init NSESSION_TEST_RUNTIME_DIR="$canary")
if [[ $? -ne 0 ]] && grep -qE 'incomplete|manifest' <<<"$out"; then
    echo "  ✓ incomplete inherited capability refused"
    pass=$((pass + 1))
else
    echo "  ✗ MISSED: incomplete capability was accepted"
    echo "$out" | sed 's/^/      /'
    fail=$((fail + 1))
fi
ln -s "$canary" "$HARNESS_TMP/link"
out=$(harness_init NSESSION_TEST_RUNTIME_DIR="$HARNESS_TMP/link" NSESSION_TEST_RUNTIME_MANIFEST="$canary/manifest.json")
if [[ $? -ne 0 ]] && grep -qi 'symlink' <<<"$out"; then
    echo "  ✓ symlinked inherited root refused"
    pass=$((pass + 1))
else
    echo "  ✗ MISSED: symlinked inherited root was accepted"
    echo "$out" | sed 's/^/      /'
    fail=$((fail + 1))
fi
out=$(env -u NSESSION_TEST_RUNTIME_DIR -u NSESSION_TEST_RUNTIME_MANIFEST \
    -u NESION_HOME -u NESION_RUNTIME_DIR -u NESION_TMUX_SOCKET \
    bash -c '. scripts/test-runtime.sh; nession_test_runtime_init; printf "%s\n" "$NSESSION_TEST_RUNTIME_DIR"; nession_test_runtime_cleanup')
root=$(head -n1 <<<"$out")
if [[ $root == /tmp/nession-test-runtime.* || $root == /private/tmp/nession-test-runtime.* ]] &&
    [[ ! -e $root ]]; then
    echo "  ✓ a fresh run root is created and removed by its owner"
    pass=$((pass + 1))
else
    echo "  ✗ MISSED: fresh run root lifecycle: $out"
    fail=$((fail + 1))
fi
out=$(env -u NSESSION_TEST_RUNTIME_DIR -u NSESSION_TEST_RUNTIME_MANIFEST \
    -u NESION_HOME -u NESION_RUNTIME_DIR -u NESION_TMUX_SOCKET \
    AGY_CLI_FORCE_FILE_TOKEN_STORAGE=synthetic-canary \
    ANTHROPIC_API_KEY=synthetic-canary GITHUB_TOKEN=synthetic-canary \
    HTTPS_PROXY=http://127.0.0.1:9 ZDOTDIR=/synthetic ZSH=/synthetic \
    NESSION_RUNTIME_USER_ZDOTDIR=/synthetic NESSION_RUNTIME_SESSION_ID=synthetic \
    bash -c '. scripts/test-runtime.sh; nession_test_runtime_init; \
        if [ "${AGY_CLI_FORCE_FILE_TOKEN_STORAGE+x}" = x ] || [ -n "${ANTHROPIC_API_KEY:-}" ] || [ -n "${GITHUB_TOKEN:-}" ] || [ -n "${HTTPS_PROXY:-}" ] || [ -n "${ZDOTDIR:-}" ] || [ -n "${ZSH:-}" ] || [ -n "${NESSION_RUNTIME_USER_ZDOTDIR:-}" ] || [ -n "${NESSION_RUNTIME_SESSION_ID:-}" ]; then echo LEAKED; else echo CLEAN; fi; \
        nession_test_runtime_cleanup')
if [[ $out == CLEAN ]]; then
    echo "  ✓ ambient provider settings, credentials and proxy endpoints are not forwarded to the test child"
    pass=$((pass + 1))
else
    echo "  ✗ MISSED: ambient provider settings, credentials or proxies survived init"
    echo "$out" | sed 's/^/      /'
    fail=$((fail + 1))
fi
echo "→ the Test Runtime preserves build infrastructure outside the isolated HOME"
if env -u NSESSION_TEST_RUNTIME_DIR -u NSESSION_TEST_RUNTIME_MANIFEST \
    -u NESION_HOME -u NESION_RUNTIME_DIR -u NESION_TMUX_SOCKET \
    -u CARGO_HOME -u RUSTUP_HOME -u SCCACHE_DIR -u NSESSION_BUILD_CACHE_HOME \
    HOME="$canary" XDG_CACHE_HOME="$canary/cache" \
    bash -ec '
        . scripts/test-runtime.sh
        nession_test_runtime_init
        trap nession_test_runtime_cleanup EXIT
        bash -ec '\''
            [ "$CARGO_HOME" = "$1/.cargo" ]
            [ "$RUSTUP_HOME" = "$1/.rustup" ]
            [ "$NSESSION_BUILD_CACHE_HOME" = "$1/.nession/build-cache/nession" ]
            if [ "$(uname -s)" = Darwin ]; then
                [ "$SCCACHE_DIR" = "$1/Library/Caches/Mozilla.sccache" ]
            else
                [ "$SCCACHE_DIR" = "$1/cache/sccache" ]
            fi
            [ "$HOME" = "$NSESSION_TEST_RUNTIME_DIR/home" ]
            [ "$NESSION_RUNTIME_DIR" = "$NSESSION_TEST_RUNTIME_DIR/runtime" ]
        '\'' bash "$1"
    ' bash "$canary"; then
    echo "  ✓ default build paths are exported and application paths remain isolated"
    pass=$((pass + 1))
else
    echo "  ✗ MISSED: default build paths or application isolation"
    fail=$((fail + 1))
fi
if env -u NSESSION_TEST_RUNTIME_DIR -u NSESSION_TEST_RUNTIME_MANIFEST \
    -u NESION_HOME -u NESION_RUNTIME_DIR -u NESION_TMUX_SOCKET \
    HOME="$canary" CARGO_HOME="$canary/custom-cargo" RUSTUP_HOME="$canary/custom-rustup" \
    SCCACHE_DIR="$canary/custom-sccache" NSESSION_BUILD_CACHE_HOME="$canary/custom-build" \
    bash -ec '
        . scripts/test-runtime.sh
        nession_test_runtime_init
        trap nession_test_runtime_cleanup EXIT
        [ "$CARGO_HOME" = "$1/custom-cargo" ]
        [ "$RUSTUP_HOME" = "$1/custom-rustup" ]
        [ "$SCCACHE_DIR" = "$1/custom-sccache" ]
        [ "$NSESSION_BUILD_CACHE_HOME" = "$1/custom-build" ]
    ' bash "$canary"; then
    echo "  ✓ explicit build paths are preserved"
    pass=$((pass + 1))
else
    echo "  ✗ MISSED: explicit build paths were replaced"
    fail=$((fail + 1))
fi
rm -rf "$HARNESS_TMP"

echo "→ sweep-test-sessions.sh reclaims macOS-aged socket orphans while keeping unverified look-alikes"
SWEEP_AGED=$(mktemp -d /tmp/nession-test-runtime.selftest-aged.XXXXXX)
SWEEP_FORGED=$(mktemp -d /tmp/nession-test-runtime.selftest-forged.XXXXXX)
SWEEP_FOREIGN=$(mktemp -d /tmp/nession-test-runtime.selftest-foreign.XXXXXX)
chmod 700 "$SWEEP_AGED" "$SWEEP_FORGED" "$SWEEP_FOREIGN"
if command -v tmux >/dev/null 2>&1; then
    tmux -S "$SWEEP_AGED/tmux.sock" new-session -d -s selftest-aged 'sleep 60' >/dev/null 2>&1 || true
    tmux -S "$SWEEP_FOREIGN/tmux.sock" new-session -d -s selftest-foreign 'sleep 60' >/dev/null 2>&1 || true
    printf 'keep\n' >"$SWEEP_FOREIGN/user-file.txt"
    sweep_out=$(./scripts/sweep-test-sessions.sh --kill 2>&1 || true)
    if [[ ! -e $SWEEP_AGED ]] &&
        ! tmux -S "$SWEEP_AGED/tmux.sock" has-session -t selftest-aged 2>/dev/null &&
        [[ -d $SWEEP_FORGED ]] &&
        [[ -d $SWEEP_FOREIGN && -f $SWEEP_FOREIGN/user-file.txt ]]; then
        echo "  ✓ aged socket orphan reclaimed; forged and foreign-file directories preserved"
        pass=$((pass + 1))
    else
        echo "  ✗ MISSED: sweep-test-sessions.sh aged-orphan / fail-closed boundary"
        echo "$sweep_out" | sed 's/^/      /'
        fail=$((fail + 1))
    fi
    tmux -S "$SWEEP_AGED/tmux.sock" kill-server >/dev/null 2>&1 || true
    tmux -S "$SWEEP_FOREIGN/tmux.sock" kill-server >/dev/null 2>&1 || true
fi
rm -rf "$SWEEP_AGED" "$SWEEP_FORGED" "$SWEEP_FOREIGN"

echo "→ control-mode-cases.cjs kills its isolated tmux server and removes its temp dir on exit"
if command -v tmux >/dev/null 2>&1; then
    cmc_out=$(node -e '
        const { spawnSync } = require("node:child_process");
        const { run, isolatedTmuxEnv } = require("./e2e/acceptance/shared/control-mode-cases.cjs");
        const env = isolatedTmuxEnv("nession-selftest-cmc");
        run(({ evidence }) => {
            const r = spawnSync("tmux", ["-S", env.NESSION_TMUX_SOCKET, "new-session", "-d", "-s", "probe", "sleep 60"]);
            if (r.status !== 0) throw new Error("failed to start probe tmux");
            evidence.push({ type: "runtime", value: env.NESSION_TMUX_SOCKET });
            return env.NESSION_TMUX_SOCKET;
        });
    ' 2>&1)
    cmc_sock=$(node -e 'const d = JSON.parse(process.argv[1]); process.stdout.write(d.summary || "");' "$cmc_out" 2>/dev/null || true)
    if [[ -n $cmc_sock && ! -e $cmc_sock && ! -d $(dirname "$cmc_sock") ]] &&
        ! tmux -S "$cmc_sock" has-session -t probe 2>/dev/null; then
        echo "  ✓ isolatedTmuxEnv tmux server killed and temp dir removed"
        pass=$((pass + 1))
    else
        echo "  ✗ MISSED: isolatedTmuxEnv leaked tmux server or temp dir: $cmc_out"
        [[ -n $cmc_sock ]] && tmux -S "$cmc_sock" kill-server >/dev/null 2>&1 || true
        [[ -n $cmc_sock ]] && rm -rf "$(dirname "$cmc_sock")" 2>/dev/null || true
        fail=$((fail + 1))
    fi
fi

echo "→ the inventory merge-head contract must prove the owning parent, compose without unresolved references, and reject tampered heads"
inv_rc=0
wait "$INV_PID" || inv_rc=$?
INV_PID=""
[[ -f $INV_OUT ]] && cat "$INV_OUT"
if [[ $inv_rc -eq 0 ]]; then
    echo "  ✓ merge-head contract fixtures passed"
    pass=$((pass + 1))
else
    echo "  ✗ merge-head contract fixtures failed"
    fail=$((fail + 1))
fi

echo ""
echo "passed $pass, failed $fail"
[[ $fail -eq 0 ]]
