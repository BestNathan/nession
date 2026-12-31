#!/usr/bin/env bash
set -euo pipefail

# Clear inherited Git hook variables so isolated fixtures never target the invoking repository.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_COMMON_DIR

GATES_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/nession-gates-run-selftest.XXXXXX")"
trap 'rm -rf "$TMP_DIR"' EXIT

fail() { echo "run-selftest: $*" >&2; exit 1; }
assert_contains() { grep -F -- "$2" "$1" >/dev/null || fail "missing '$2' in: $(cat "$1")"; }
assert_not_contains() { ! grep -F -- "$2" "$1" >/dev/null || fail "unexpected '$2' in: $(cat "$1")"; }

mkdir -p "$TMP_DIR/repo/gates/lib" "$TMP_DIR/repo/gates/checks" "$TMP_DIR/repo/gates/suites"
cp "$GATES_DIR/run" "$GATES_DIR/catalog" "$TMP_DIR/repo/gates/"
cp "$GATES_DIR/lib/catalog.mjs" "$TMP_DIR/repo/gates/lib/"
cp "$GATES_DIR/lib/common.sh" "$TMP_DIR/repo/gates/lib/common.sh"
chmod +x "$TMP_DIR/repo/gates/run"

make_gate() {
  local id="$1" status="$2"
  cat >"$TMP_DIR/repo/gates/checks/${id}.sh" <<EOF_GATE
#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="\$(cd "\$(dirname "\${BASH_SOURCE[0]}")" && pwd -P)"
source "\${GATE_DIR}/../lib/common.sh"
GATE_ID='$id'
GATE_NAME='$id fixture'
GATE_COMMAND='fixture $id'
GATE_SUCCESS='$id passed'
GATE_FAILURE='$id failed'
GATE_REPAIR='repair $id'
GATE_OWNER='run-selftest'
GATE_MATCH_MODE='strict'
GATE_INPUTS=('fixtures/$id')
GATE_REQUIRES=('bash')
gate_check() {
  echo "raw output from $id"
  return $status
}
gate_main "\$@"
EOF_GATE
  chmod +x "$TMP_DIR/repo/gates/checks/${id}.sh"
}

make_gate alpha 0
make_gate beta 1
make_gate gamma 2

cat >"$TMP_DIR/repo/gates/suites/sample.gates" <<'EOF_SUITE'
# preserve order, ignore comments/blank lines, deduplicate by ID
alpha
beta
alpha
EOF_SUITE

capture() {
  local expected="$1" outfile="$2"
  shift 2
  local status=0
  set +e
  (cd / && unset NESSION_GATE_RECEIPT_DIGEST && "$@") >"$outfile" 2>&1
  status=$?
  set -e
  [ "$status" -eq "$expected" ] || fail "expected exit ${expected}, got ${status}; output: $(cat "$outfile")"
}

capture 0 "$TMP_DIR/validate.out" "$TMP_DIR/repo/gates/run" --validate
assert_contains "$TMP_DIR/validate.out" '✓ gate catalog: 3 gates, 1 suites'

make_gate broken 0
echo 'if then' >>"$TMP_DIR/repo/gates/checks/broken.sh"
capture 2 "$TMP_DIR/syntax.out" "$TMP_DIR/repo/gates/run" --validate
assert_contains "$TMP_DIR/syntax.out" '[ERROR] gate shell syntax invalid: broken'
rm -f "$TMP_DIR/repo/gates/checks/broken.sh"

make_gate nonexec 0
chmod -x "$TMP_DIR/repo/gates/checks/nonexec.sh"
capture 2 "$TMP_DIR/nonexec.out" "$TMP_DIR/repo/gates/run" --validate
assert_contains "$TMP_DIR/nonexec.out" '[ERROR] gate is not executable: nonexec'
rm -f "$TMP_DIR/repo/gates/checks/nonexec.sh"

capture 0 "$TMP_DIR/suites.out" "$TMP_DIR/repo/gates/run" --list-suites
assert_contains "$TMP_DIR/suites.out" 'sample'

capture 1 "$TMP_DIR/suite.out" "$TMP_DIR/repo/gates/run" --suite sample
assert_contains "$TMP_DIR/suite.out" '✓ alpha'
assert_contains "$TMP_DIR/suite.out" '✗ beta'
assert_contains "$TMP_DIR/suite.out" '2 gates: 1 passed, 1 failed, 0 errors'
assert_contains "$TMP_DIR/suite.out" '[FAIL] beta'
assert_contains "$TMP_DIR/suite.out" 'raw output from beta'
assert_not_contains "$TMP_DIR/suite.out" 'raw output from alpha'

receipt_digest='0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'
capture 2 "$TMP_DIR/receipts.out" env NESSION_GATE_RECEIPT_DIGEST="$receipt_digest" "$TMP_DIR/repo/gates/run" alpha beta gamma
for result in 'alpha 0' 'beta 1' 'gamma 2'; do
  assert_contains "$TMP_DIR/receipts.out" "GATE_RESULT_V1 {\"reportDigest\":\"$receipt_digest\",\"id\":\"${result% *}\",\"exitCode\":${result#* }}"
done
capture 2 "$TMP_DIR/bad-receipt.out" env NESSION_GATE_RECEIPT_DIGEST=invalid "$TMP_DIR/repo/gates/run" alpha
assert_contains "$TMP_DIR/bad-receipt.out" '[ERROR] invalid Quality receipt digest'
assert_not_contains "$TMP_DIR/suite.out" 'GATE_RESULT_V1'

capture 2 "$TMP_DIR/error.out" "$TMP_DIR/repo/gates/run" alpha gamma
assert_contains "$TMP_DIR/error.out" '✓ alpha'
assert_contains "$TMP_DIR/error.out" '! gamma'
assert_contains "$TMP_DIR/error.out" '2 gates: 1 passed, 0 failed, 1 errors'
assert_contains "$TMP_DIR/error.out" '[ERROR] gamma'

capture 2 "$TMP_DIR/invalid-suite.out" "$TMP_DIR/repo/gates/run" --suite '../bad'
assert_contains "$TMP_DIR/invalid-suite.out" '[ERROR] invalid suite name: ../bad'

capture 2 "$TMP_DIR/unknown.out" "$TMP_DIR/repo/gates/run" missing
assert_contains "$TMP_DIR/unknown.out" '[ERROR] unknown gate: missing'

capture 0 "$TMP_DIR/list.out" "$TMP_DIR/repo/gates/run" --list
assert_contains "$TMP_DIR/list.out" 'alpha'
assert_contains "$TMP_DIR/list.out" 'beta'
assert_contains "$TMP_DIR/list.out" 'gamma'

capture 0 "$TMP_DIR/describe.out" "$TMP_DIR/repo/gates/run" --describe alpha
assert_contains "$TMP_DIR/describe.out" 'id: alpha'
assert_not_contains "$TMP_DIR/describe.out" 'raw output from alpha'
capture 0 "$TMP_DIR/describe.json" "$TMP_DIR/repo/gates/run" --describe alpha --json
assert_contains "$TMP_DIR/describe.json" '"mode":"strict"'
assert_contains "$TMP_DIR/describe.json" '"requires":["bash"]'


# #2530: Exercise the REAL e2e-playwright adapter, not just the generic Gate
# status vocabulary. This regression originally passed despite an exit=1 from
# the full Playwright subprocess, because gate_main intentionally runs
# gate_check with errexit disabled and the adapter kept executing.
E2E_FIXTURE="$TMP_DIR/e2e-playwright/repo"
E2E_BIN="$TMP_DIR/e2e-playwright/bin"
mkdir -p "$E2E_FIXTURE/gates/lib" "$E2E_FIXTURE/gates/checks" \
  "$E2E_FIXTURE/e2e/node_modules" "$E2E_FIXTURE/e2e/runner" \
  "$E2E_FIXTURE/web/dist" "$E2E_BIN"
cp "$GATES_DIR/lib/common.sh" "$E2E_FIXTURE/gates/lib/common.sh"
cp "$GATES_DIR/lib/web-preview.sh" "$E2E_FIXTURE/gates/lib/web-preview.sh"
touch "$E2E_FIXTURE/web/dist/index.html"
cp "$GATES_DIR/checks/e2e-playwright.sh" "$E2E_FIXTURE/gates/checks/e2e-playwright.sh"
chmod +x "$E2E_FIXTURE/gates/checks/e2e-playwright.sh"
for cmd in cargo tmux node; do
  printf '#!/usr/bin/env bash\nexit 0\n' > "$E2E_BIN/$cmd"
  chmod +x "$E2E_BIN/$cmd"
done
cat > "$E2E_BIN/cargo" <<'EOF_E2E_CARGO'
#!/usr/bin/env bash
[[ "$*" == 'build --locked -p nession-server -p nession-agent' ]] || exit 2
echo 'fixture: prepared browser runtime'
exit "${E2E_BUILD_FIXTURE_EXIT:-0}"
EOF_E2E_CARGO
cat > "$E2E_BIN/pnpm" <<'EOF_E2E_PNPM'
#!/usr/bin/env bash
if [[ "$*" == '--dir web run build' ]]; then
  mkdir -p web/dist
  touch web/dist/index.html
  exit 0
fi
printf 'fixture Playwright catalog\n'
EOF_E2E_PNPM
chmod +x "$E2E_BIN/pnpm"
cat > "$E2E_FIXTURE/e2e/run" <<'EOF_E2E_RUN'
#!/usr/bin/env bash
set -euo pipefail
# Deliberately leave convincing-looking evidence behind even on a failed
# Playwright invocation: only the child status can prove the suite passed.
printf '{"stats":{"expected":2,"unexpected":0},"suites":[]}\n' > "$PLAYWRIGHT_JSON_OUTPUT_FILE"
printf '{"tests":[]}\n' > "$NESSION_E2E_ASSERTIONS_OUTPUT_FILE"
printf '{"provisioned":true}\n' >> "$E2E_RUNTIME_PROVISION_LOG"
exit "${E2E_PLAYWRIGHT_FIXTURE_EXIT:-0}"
EOF_E2E_RUN
chmod +x "$E2E_FIXTURE/e2e/run"
# Do not accidentally activate real GitHub receipt generation with the fake
# node helper, and never pass the CI job's own env into an untrusted fixture.
e2e_adapter() {
  env -u GITHUB_REPOSITORY -u GITHUB_STEP_SUMMARY \
    -u E2E_PROVISION_RECEIPT_FILE -u GITHUB_RUN_ID \
    PATH="$E2E_BIN:$PATH" E2E_PLAYWRIGHT_FIXTURE_EXIT="$1" \
    "$E2E_FIXTURE/gates/checks/e2e-playwright.sh"
}
E2E_BUILD_FIXTURE_EXIT=1 capture 1 "$TMP_DIR/e2e-cold-build-fail.out" e2e_adapter 0
assert_contains "$TMP_DIR/e2e-cold-build-fail.out" 'fixture: prepared browser runtime'
capture 1 "$TMP_DIR/e2e-playwright-fail.out" e2e_adapter 1
assert_contains "$TMP_DIR/e2e-playwright-fail.out" '[FAIL] e2e-playwright'
assert_not_contains "$TMP_DIR/e2e-playwright-fail.out" '✓ e2e-playwright'
capture 2 "$TMP_DIR/e2e-playwright-error.out" e2e_adapter 2
assert_contains "$TMP_DIR/e2e-playwright-error.out" '[ERROR] e2e-playwright'
assert_not_contains "$TMP_DIR/e2e-playwright-error.out" '✓ e2e-playwright'
capture 0 "$TMP_DIR/e2e-playwright-pass.out" e2e_adapter 0
assert_contains "$TMP_DIR/e2e-playwright-pass.out" '✓ e2e-playwright'

# A preview with no dist needs its own dependencies and a successful cold build.
rm "$E2E_FIXTURE/web/dist/index.html"
capture 2 "$TMP_DIR/e2e-incomplete-preview.out" e2e_adapter 0
rmdir "$E2E_FIXTURE/web/dist"
mkdir -p "$E2E_FIXTURE/web/node_modules"
capture 0 "$TMP_DIR/e2e-cold-preview.out" e2e_adapter 0
test -f "$E2E_FIXTURE/web/dist/index.html"

mkdir -p "$E2E_FIXTURE/target/debug"
for binary in nession-server nession-agent; do
  cp "$E2E_BIN/node" "$E2E_FIXTURE/target/debug/$binary"
done
E2E_BUILD_FIXTURE_EXIT=1 capture 0 "$TMP_DIR/e2e-warm-browser.out" e2e_adapter 0
rm "$E2E_FIXTURE/target/debug/nession-agent"
E2E_BUILD_FIXTURE_EXIT=1 capture 1 "$TMP_DIR/e2e-partial-browser.out" e2e_adapter 0
assert_contains "$TMP_DIR/e2e-partial-browser.out" 'fixture: prepared browser runtime'

# #5704: Rust Gate checks and filtered-test.sh default CARGO_INCREMENTAL=0,
# honor explicit caller CARGO_INCREMENTAL=1, and preserve CI RUSTC_WRAPPER="".
RUST_INC_FIXTURE="$TMP_DIR/rust-incremental/repo"
RUST_INC_BIN="$TMP_DIR/rust-incremental/bin"
RUST_INC_LOG="$TMP_DIR/rust-incremental/calls.log"
mkdir -p "$RUST_INC_FIXTURE/gates/lib" "$RUST_INC_FIXTURE/gates/checks" "$RUST_INC_FIXTURE/scripts" "$RUST_INC_BIN"
cp "$GATES_DIR/lib/common.sh" "$RUST_INC_FIXTURE/gates/lib/common.sh"
for lib_script in catalog.mjs impact.mjs scope.mjs scope-rust.mjs scope-web.mjs scope-e2e.mjs; do
  cp "$GATES_DIR/lib/$lib_script" "$RUST_INC_FIXTURE/gates/lib/$lib_script"
done
cp "$GATES_DIR/../scripts/e2e-full-applicability.mjs" "$RUST_INC_FIXTURE/scripts/e2e-full-applicability.mjs"
for gate_script in rust-clippy.sh rust-test-unit.sh rust-test-integration.sh rust-coverage.sh; do
  cp "$GATES_DIR/checks/$gate_script" "$RUST_INC_FIXTURE/gates/checks/$gate_script"
  chmod +x "$RUST_INC_FIXTURE/gates/checks/$gate_script"
done
cp "$GATES_DIR/../scripts/filtered-test.sh" "$RUST_INC_FIXTURE/scripts/filtered-test.sh"
chmod +x "$RUST_INC_FIXTURE/scripts/filtered-test.sh"

cat > "$RUST_INC_FIXTURE/scripts/repository-health-gate.sh" <<'EOF_RH'
repository_health_run() {
  shift
  "$@"
}
EOF_RH
cat > "$RUST_INC_FIXTURE/scripts/tmux-run-socket.sh" <<'EOF_TMUX'
nession_tmux_run_cleanup() { :; }
EOF_TMUX
cat > "$RUST_INC_FIXTURE/scripts/rust-test-route.mjs" <<'EOF_ROUTE'
const mode = process.argv[2];
if (mode === '--cargo-args') console.log('--lib');
else if (mode === '--cargo-invocations') console.log('[["--workspace","--lib"]]');
else if (mode === '--inventory') console.log('{}');
EOF_ROUTE
cat > "$RUST_INC_FIXTURE/scripts/check-coverage.sh" <<'EOF_COV'
#!/usr/bin/env bash
printf 'check-coverage CARGO_INCREMENTAL=%s RUSTC_WRAPPER=%s\n' \
  "${CARGO_INCREMENTAL-<unset>}" "${RUSTC_WRAPPER-<unset>}" >> "$RUST_INC_LOG"
exit 0
EOF_COV
chmod +x "$RUST_INC_FIXTURE/scripts/check-coverage.sh"
cat > "$RUST_INC_BIN/cargo" <<'EOF_CARGO'
#!/usr/bin/env bash
printf 'cargo CARGO_INCREMENTAL=%s RUSTC_WRAPPER=%s\n' \
  "${CARGO_INCREMENTAL-<unset>}" "${RUSTC_WRAPPER-<unset>}" >> "$RUST_INC_LOG"
exit 0
EOF_CARGO
chmod +x "$RUST_INC_BIN/cargo"
for stub in tmux curl jq cargo-llvm-cov python3; do
  printf '#!/usr/bin/env bash\nexit 0\n' > "$RUST_INC_BIN/$stub"
  chmod +x "$RUST_INC_BIN/$stub"
done

check_inc_case() {
  local label="$1" expected_inc="$2" expected_wrapper="$3"
  shift 3
  : > "$RUST_INC_LOG"
  capture 0 "$TMP_DIR/rust-inc.out" env PATH="$RUST_INC_BIN:$PATH" RUST_INC_LOG="$RUST_INC_LOG" "$@"
  assert_contains "$RUST_INC_LOG" "CARGO_INCREMENTAL=${expected_inc}"
  assert_contains "$RUST_INC_LOG" "RUSTC_WRAPPER=${expected_wrapper}"
  if [ "$expected_wrapper" = "" ]; then
    ! grep -F 'RUSTC_WRAPPER=<unset>' "$RUST_INC_LOG" >/dev/null || fail "$label lost empty RUSTC_WRAPPER"
  fi
}

for target_script in \
  "$RUST_INC_FIXTURE/gates/checks/rust-clippy.sh"; do
  name=$(basename "$target_script")
  check_inc_case "$name default" '0' '<unset>' env -u CI -u CARGO_INCREMENTAL -u RUSTC_WRAPPER "$target_script"
  check_inc_case "$name override=1" '1' '<unset>' env -u CI -u RUSTC_WRAPPER CARGO_INCREMENTAL=1 "$target_script"
  check_inc_case "$name ci empty wrapper" '0' '' env -u CARGO_INCREMENTAL CI=true RUSTC_WRAPPER= "$target_script"
done

# #5836 SC-04: owned Rust Gate adapters and filtered-test.sh default
# CARGO_INCREMENTAL=0 only when CI=true, preserving local incremental compilation.
for target_script in \
  "$RUST_INC_FIXTURE/gates/checks/rust-test-unit.sh" \
  "$RUST_INC_FIXTURE/gates/checks/rust-test-integration.sh" \
  "$RUST_INC_FIXTURE/gates/checks/rust-coverage.sh"; do
  name=$(basename "$target_script")
  check_inc_case "$name local unset" '<unset>' '<unset>' env -u CI -u CARGO_INCREMENTAL -u RUSTC_WRAPPER "$target_script"
  check_inc_case "$name local override=1" '1' '<unset>' env -u CI -u RUSTC_WRAPPER CARGO_INCREMENTAL=1 "$target_script"
  check_inc_case "$name local override=0" '0' '<unset>' env -u CI -u RUSTC_WRAPPER CARGO_INCREMENTAL=0 "$target_script"
  check_inc_case "$name ci default" '0' '' env -u CARGO_INCREMENTAL CI=true RUSTC_WRAPPER= "$target_script"
  check_inc_case "$name ci override=1" '1' '<unset>' env -u RUSTC_WRAPPER CI=true CARGO_INCREMENTAL=1 "$target_script"
done

for mode_args in "--route unit" ""; do
  if [ -n "$mode_args" ]; then
    check_inc_case "filtered-test --route unit local unset" '<unset>' '<unset>' env -u CI -u CARGO_INCREMENTAL -u RUSTC_WRAPPER bash "$RUST_INC_FIXTURE/scripts/filtered-test.sh" --route unit
    check_inc_case "filtered-test --route unit local override=1" '1' '<unset>' env -u CI -u RUSTC_WRAPPER CARGO_INCREMENTAL=1 bash "$RUST_INC_FIXTURE/scripts/filtered-test.sh" --route unit
    check_inc_case "filtered-test --route unit local override=0" '0' '<unset>' env -u CI -u RUSTC_WRAPPER CARGO_INCREMENTAL=0 bash "$RUST_INC_FIXTURE/scripts/filtered-test.sh" --route unit
    check_inc_case "filtered-test --route unit ci default" '0' '' env -u CARGO_INCREMENTAL CI=true RUSTC_WRAPPER= bash "$RUST_INC_FIXTURE/scripts/filtered-test.sh" --route unit
    check_inc_case "filtered-test --route unit ci override=1" '1' '<unset>' env -u RUSTC_WRAPPER CI=true CARGO_INCREMENTAL=1 bash "$RUST_INC_FIXTURE/scripts/filtered-test.sh" --route unit
  else
    check_inc_case "filtered-test direct local unset" '<unset>' '<unset>' env -u CI -u CARGO_INCREMENTAL -u RUSTC_WRAPPER bash "$RUST_INC_FIXTURE/scripts/filtered-test.sh"
    check_inc_case "filtered-test direct local override=1" '1' '<unset>' env -u CI -u RUSTC_WRAPPER CARGO_INCREMENTAL=1 bash "$RUST_INC_FIXTURE/scripts/filtered-test.sh"
    check_inc_case "filtered-test direct local override=0" '0' '<unset>' env -u CI -u RUSTC_WRAPPER CARGO_INCREMENTAL=0 bash "$RUST_INC_FIXTURE/scripts/filtered-test.sh"
    check_inc_case "filtered-test direct ci default" '0' '' env -u CARGO_INCREMENTAL CI=true RUSTC_WRAPPER= bash "$RUST_INC_FIXTURE/scripts/filtered-test.sh"
    check_inc_case "filtered-test direct ci override=1" '1' '<unset>' env -u RUSTC_WRAPPER CI=true CARGO_INCREMENTAL=1 bash "$RUST_INC_FIXTURE/scripts/filtered-test.sh"
  fi
done

# #5838 SC-04: direct scripts/check-coverage.sh defaults CARGO_INCREMENTAL=0 only
# when CI=true, honors explicit caller overrides, and preserves CI RUSTC_WRAPPER="".
COV_DIRECT_DIR="$TMP_DIR/rust-incremental/direct-cov/scripts"
mkdir -p "$COV_DIRECT_DIR"
cp "$GATES_DIR/../scripts/check-coverage.sh" "$COV_DIRECT_DIR/check-coverage.sh"
chmod +x "$COV_DIRECT_DIR/check-coverage.sh"
cat > "$COV_DIRECT_DIR/tmux-run-socket.sh" <<'EOF_TMUX'
nession_tmux_run_cleanup() { :; }
EOF_TMUX
cat > "$RUST_INC_BIN/jq" <<'EOF_JQ'
#!/usr/bin/env bash
echo '0 0'
EOF_JQ
chmod +x "$RUST_INC_BIN/jq"
cat > "$RUST_INC_BIN/cargo" <<'EOF_CARGO_COV'
#!/usr/bin/env bash
printf 'cargo CARGO_INCREMENTAL=%s RUSTC_WRAPPER=%s\n' \
  "${CARGO_INCREMENTAL-<unset>}" "${RUSTC_WRAPPER-<unset>}" >> "$RUST_INC_LOG"
echo '{"data":[{"files":[]}]}'
exit 0
EOF_CARGO_COV
chmod +x "$RUST_INC_BIN/cargo"
check_inc_case "check-coverage direct local unset" '<unset>' '<unset>' env -u CI -u CARGO_INCREMENTAL -u RUSTC_WRAPPER bash "$COV_DIRECT_DIR/check-coverage.sh" nession-common
check_inc_case "check-coverage direct local override=1" '1' '<unset>' env -u CI -u RUSTC_WRAPPER CARGO_INCREMENTAL=1 bash "$COV_DIRECT_DIR/check-coverage.sh" nession-common
check_inc_case "check-coverage direct local override=0" '0' '<unset>' env -u CI -u RUSTC_WRAPPER CARGO_INCREMENTAL=0 bash "$COV_DIRECT_DIR/check-coverage.sh" nession-common
check_inc_case "check-coverage direct ci default" '0' '' env -u CARGO_INCREMENTAL CI=true RUSTC_WRAPPER= bash "$COV_DIRECT_DIR/check-coverage.sh" nession-common
check_inc_case "check-coverage direct ci override=1" '1' '<unset>' env -u RUSTC_WRAPPER CI=true CARGO_INCREMENTAL=1 bash "$COV_DIRECT_DIR/check-coverage.sh" nession-common

# #5836 SC-01/SC-05: scoped Gate adapters invoke scope.mjs once via --format=tsv,
# web-eslint caches full runs under node_modules/.cache/eslint/, and local
# web-typecheck passes --incremental under node_modules/.cache/tsc/.
SCOPE_ADAPTER_FIXTURE="$TMP_DIR/scope-adapters/repo"
SCOPE_ADAPTER_BIN="$TMP_DIR/scope-adapters/bin"
NODE_CALLS_LOG="$TMP_DIR/scope-adapters/node-calls.log"
PNPM_CALLS_LOG="$TMP_DIR/scope-adapters/pnpm-calls.log"
mkdir -p "$SCOPE_ADAPTER_FIXTURE/gates/lib" "$SCOPE_ADAPTER_FIXTURE/gates/checks" \
  "$SCOPE_ADAPTER_FIXTURE/scripts" "$SCOPE_ADAPTER_FIXTURE/web/node_modules" \
  "$SCOPE_ADAPTER_FIXTURE/web/src" "$SCOPE_ADAPTER_BIN"
cp "$GATES_DIR/lib/common.sh" "$SCOPE_ADAPTER_FIXTURE/gates/lib/common.sh"
for lib_script in catalog.mjs impact.mjs scope.mjs scope-rust.mjs scope-web.mjs scope-e2e.mjs; do
  cp "$GATES_DIR/lib/$lib_script" "$SCOPE_ADAPTER_FIXTURE/gates/lib/$lib_script"
done
cp "$GATES_DIR/../scripts/e2e-full-applicability.mjs" "$SCOPE_ADAPTER_FIXTURE/scripts/e2e-full-applicability.mjs"
for gate_script in web-eslint.sh web-typecheck.sh rust-test-unit.sh rust-test-integration.sh rust-coverage.sh; do
  cp "$GATES_DIR/checks/$gate_script" "$SCOPE_ADAPTER_FIXTURE/gates/checks/$gate_script"
  chmod +x "$SCOPE_ADAPTER_FIXTURE/gates/checks/$gate_script"
done
printf 'export const ok = true;\n' > "$SCOPE_ADAPTER_FIXTURE/web/src/App.tsx"

REAL_NODE="$(command -v node)"
cat > "$SCOPE_ADAPTER_BIN/node" <<EOF_NODE_SHIM
#!/usr/bin/env bash
printf '%s\n' "\$*" >> "$NODE_CALLS_LOG"
exec "$REAL_NODE" "\$@"
EOF_NODE_SHIM
chmod +x "$SCOPE_ADAPTER_BIN/node"
cat > "$SCOPE_ADAPTER_BIN/pnpm" <<EOF_PNPM_SHIM
#!/usr/bin/env bash
printf '%s\n' "\$*" >> "$PNPM_CALLS_LOG"
exit 0
EOF_PNPM_SHIM
chmod +x "$SCOPE_ADAPTER_BIN/pnpm"
cat > "$SCOPE_ADAPTER_FIXTURE/scripts/repository-health-gate.sh" <<'EOF_RH2'
repository_health_run() {
  shift
  "$@"
}
repository_health_emit_empty() { :; }
EOF_RH2
cat > "$SCOPE_ADAPTER_FIXTURE/scripts/filtered-test.sh" <<'EOF_FT2'
#!/usr/bin/env bash
printf 'filtered-test %s\n' "$*" >> "$SCOPE_CMD_LOG"
exit 0
EOF_FT2
chmod +x "$SCOPE_ADAPTER_FIXTURE/scripts/filtered-test.sh"
printf 'stub\n' > "$SCOPE_ADAPTER_FIXTURE/scripts/rust-test-route.mjs"
cat > "$SCOPE_ADAPTER_FIXTURE/scripts/check-coverage.sh" <<'EOF_COV2'
#!/usr/bin/env bash
printf 'check-coverage %s\n' "$*" >> "$SCOPE_CMD_LOG"
exit 0
EOF_COV2
chmod +x "$SCOPE_ADAPTER_FIXTURE/scripts/check-coverage.sh"
for stub in cargo tmux curl jq cargo-llvm-cov python3; do
  printf '#!/usr/bin/env bash\nexit 0\n' > "$SCOPE_ADAPTER_BIN/$stub"
  chmod +x "$SCOPE_ADAPTER_BIN/$stub"
done

SCOPE_CMD_LOG="$TMP_DIR/scope-adapters/cmds.log"
SCOPE_TREE='aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
SCOPE_FILE="$TMP_DIR/scope-adapters/scope.json"
"$REAL_NODE" --input-type=module -e '
  import fs from "node:fs";
  import path from "node:path";
  import { pathToFileURL } from "node:url";
  const { digest } = await import(pathToFileURL(path.join(process.argv[3], "lib/impact.mjs")).href);
  const payload = {
    schemaVersion: 1,
    kind: "nession.gate-scope.v1",
    base: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    head: process.argv[1],
    mode: "scoped",
    reason: "impact-scoped",
    diffStatus: "verified",
    changedPathsCount: 1,
    domains: {
      rust: {
        mode: "scoped",
        reason: "fixture-rust",
        matchedFiles: ["crates/demo/src/lib.rs"],
        changedCrates: ["demo"],
        targetOnly: false,
        clippyPackages: ["demo"],
        unitPackages: ["demo", "other"],
        unitEmpty: false,
        integrationMode: "targets",
        integrationPackages: ["demo"],
        integrationTargets: [{ package: "demo", target: "it_one" }],
        coverageCrates: ["demo"],
      },
      web: {
        mode: "scoped",
        reason: "fixture-web",
        eslintMode: "scoped",
        eslintReason: "changed-web-files",
        matchedFiles: ["web/src/App.tsx"],
        affectedFileCount: 1,
        unitTestFiles: [],
        integrationTestFiles: [],
        coverageInclude: ["src/App.tsx"],
        eslintFiles: ["src/App.tsx"],
      },
      e2e: { mode: "full", reason: "unused" },
    },
  };
  fs.writeFileSync(process.argv[2], JSON.stringify({ ...payload, scopeDigest: digest(payload) }));
' "$SCOPE_TREE" "$SCOPE_FILE" "$GATES_DIR"

# web-eslint full mode uses --cache under node_modules/.cache/eslint/
: > "$NODE_CALLS_LOG"; : > "$PNPM_CALLS_LOG"
capture 0 "$TMP_DIR/eslint-full.out" env -u NESSION_GATE_SCOPE_FILE -u NESSION_GATE_SCOPE_TREE \
  PATH="$SCOPE_ADAPTER_BIN:$PATH" "$SCOPE_ADAPTER_FIXTURE/gates/checks/web-eslint.sh"
[ "$(wc -l < "$NODE_CALLS_LOG" | tr -d ' ')" = "1" ] || fail "web-eslint full invoked node more than once: $(cat "$NODE_CALLS_LOG")"
assert_contains "$PNPM_CALLS_LOG" 'exec eslint . --cache --cache-location node_modules/.cache/eslint/ --report-unused-disable-directives --max-warnings 0'
[ -d "$SCOPE_ADAPTER_FIXTURE/web/node_modules/.cache/eslint" ] || fail "web-eslint full did not create cache dir"

# web-eslint scoped mode invokes node once with --format=tsv and lints only scoped files
: > "$NODE_CALLS_LOG"; : > "$PNPM_CALLS_LOG"
capture 0 "$TMP_DIR/eslint-scoped.out" env NESSION_GATE_SCOPE_FILE="$SCOPE_FILE" NESSION_GATE_SCOPE_TREE="$SCOPE_TREE" \
  PATH="$SCOPE_ADAPTER_BIN:$PATH" "$SCOPE_ADAPTER_FIXTURE/gates/checks/web-eslint.sh"
[ "$(wc -l < "$NODE_CALLS_LOG" | tr -d ' ')" = "1" ] || fail "web-eslint scoped invoked node more than once: $(cat "$NODE_CALLS_LOG")"
assert_contains "$NODE_CALLS_LOG" '--format=tsv'
assert_contains "$PNPM_CALLS_LOG" 'exec eslint --report-unused-disable-directives --max-warnings 0 -- src/App.tsx'
assert_not_contains "$PNPM_CALLS_LOG" '--cache'

# web-typecheck uses local incremental cache and plain --noEmit under CI=true
: > "$PNPM_CALLS_LOG"
capture 0 "$TMP_DIR/tsc-local.out" env -u CI PATH="$SCOPE_ADAPTER_BIN:$PATH" \
  "$SCOPE_ADAPTER_FIXTURE/gates/checks/web-typecheck.sh"
assert_contains "$PNPM_CALLS_LOG" 'exec tsc --noEmit --incremental --tsBuildInfoFile node_modules/.cache/tsc/tsconfig.tsbuildinfo'
[ -d "$SCOPE_ADAPTER_FIXTURE/web/node_modules/.cache/tsc" ] || fail "web-typecheck local did not create cache dir"
: > "$PNPM_CALLS_LOG"
capture 0 "$TMP_DIR/tsc-ci.out" env CI=true PATH="$SCOPE_ADAPTER_BIN:$PATH" \
  "$SCOPE_ADAPTER_FIXTURE/gates/checks/web-typecheck.sh"
assert_contains "$PNPM_CALLS_LOG" 'exec tsc --noEmit'
assert_not_contains "$PNPM_CALLS_LOG" '--tsBuildInfoFile'

# rust-test-unit, rust-test-integration, rust-coverage each invoke node exactly once with --format=tsv
for gate_case in \
  "rust-test-unit.sh|filtered-test --route unit --packages demo,other" \
  "rust-test-integration.sh|filtered-test --route integration --targets demo:it_one" \
  "rust-coverage.sh|check-coverage demo"; do
  script_name="${gate_case%%|*}"
  expected_cmd="${gate_case#*|}"
  : > "$NODE_CALLS_LOG"; : > "$SCOPE_CMD_LOG"
  capture 0 "$TMP_DIR/rust-scope-${script_name}.out" env \
    NESSION_GATE_SCOPE_FILE="$SCOPE_FILE" NESSION_GATE_SCOPE_TREE="$SCOPE_TREE" \
    SCOPE_CMD_LOG="$SCOPE_CMD_LOG" PATH="$SCOPE_ADAPTER_BIN:$PATH" \
    "$SCOPE_ADAPTER_FIXTURE/gates/checks/${script_name}"
  [ "$(wc -l < "$NODE_CALLS_LOG" | tr -d ' ')" = "1" ] || fail "${script_name} invoked node more than once: $(cat "$NODE_CALLS_LOG")"
  assert_contains "$NODE_CALLS_LOG" '--format=tsv'
  assert_contains "$SCOPE_CMD_LOG" "$expected_cmd"
done

# #5836 SC-02: bounded parallel execution (--jobs / NESSION_GATE_JOBS),
# fast validation flags, deterministic ordering, exit-code dominance,
# GATE_RESULT_V1 receipts, invalid --jobs rejection, and SIGTERM cleanup.
PAR_REPO="$TMP_DIR/parallel/repo"
PAR_STATE="$TMP_DIR/parallel/state"
mkdir -p "$PAR_REPO/gates/lib" "$PAR_REPO/gates/checks" "$PAR_REPO/gates/suites" "$PAR_STATE"
cp "$GATES_DIR/run" "$GATES_DIR/catalog" "$PAR_REPO/gates/"
cp "$GATES_DIR/lib/catalog.mjs" "$PAR_REPO/gates/lib/"
cp "$GATES_DIR/lib/common.sh" "$PAR_REPO/gates/lib/common.sh"
chmod +x "$PAR_REPO/gates/run"

make_par_gate() {
  local id="$1" status="$2" sleep_secs="$3" track="${4:-0}"
  cat >"$PAR_REPO/gates/checks/${id}.sh" <<EOF_PAR
#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="\$(cd "\$(dirname "\${BASH_SOURCE[0]}")" && pwd -P)"
source "\${GATE_DIR}/../lib/common.sh"
GATE_ID='$id'
GATE_NAME='$id fixture'
GATE_COMMAND='fixture $id'
GATE_SUCCESS='$id passed'
GATE_FAILURE='$id failed'
GATE_REPAIR='repair $id'
GATE_OWNER='run-selftest'
GATE_MATCH_MODE='strict'
GATE_INPUTS=('fixtures/$id')
GATE_REQUIRES=('bash')
gate_check() {
  if [ "$track" = "1" ]; then
    slot="$PAR_STATE/active-${id}"
    trap 'rm -f "\$slot"' EXIT
    : > "\$slot"
    count=0
    for f in "$PAR_STATE"/active-*; do [ -e "\$f" ] && count=\$((count + 1)); done
    printf '%s\n' "\$count" >> "$PAR_STATE/counts.log"
  fi
  sleep "$sleep_secs"
  echo "raw output from $id"
  return $status
}
gate_main "\$@"
EOF_PAR
  chmod +x "$PAR_REPO/gates/checks/${id}.sh"
}

make_par_gate p1 0 0.25 1
make_par_gate p2 0 0.25 1
make_par_gate p3 0 0.25 1
make_par_gate p4 0 0.25 1
make_par_gate s-pass 0 0.20 0
make_par_gate s-fail 1 0.05 0
make_par_gate s-err  2 0.01 0
make_par_gate sig1   0 5.0  0
make_par_gate sig2   0 5.0  0

printf 'p1\np2\np3\np4\n' > "$PAR_REPO/gates/suites/par.gates"

# Invalid --jobs and NESSION_GATE_JOBS fail closed with exit 2
for bad_args in "--jobs 0 p1" "--jobs=-1 p1" "--jobs abc p1" "-j 0 p1" "--jobs"; do
  # shellcheck disable=SC2086
  capture 2 "$TMP_DIR/bad-jobs.out" "$PAR_REPO/gates/run" $bad_args
  assert_contains "$TMP_DIR/bad-jobs.out" '[ERROR] invalid jobs value:'
done
capture 2 "$TMP_DIR/bad-env-jobs.out" env NESSION_GATE_JOBS=0 "$PAR_REPO/gates/run" p1
assert_contains "$TMP_DIR/bad-env-jobs.out" '[ERROR] invalid jobs value: 0'

# --jobs 2 runs at most 2 concurrently and actually reaches concurrency 2
rm -f "$PAR_STATE"/active-* "$PAR_STATE"/counts.log
capture 0 "$TMP_DIR/par2.out" "$PAR_REPO/gates/run" --jobs 2 p1 p2 p3 p4
peak="$(sort -n "$PAR_STATE/counts.log" | tail -1)"
[ "$peak" -eq 2 ] || fail "expected peak concurrency 2 with --jobs 2, got ${peak:-<none>}"
[ "$(grep -E '^(✓|✗|!) ' "$TMP_DIR/par2.out" | tr '\n' ' ')" = "✓ p1 ✓ p2 ✓ p3 ✓ p4 " ] || \
  fail "unexpected deterministic order in par2: $(cat "$TMP_DIR/par2.out")"

# --jobs=1 and NESSION_GATE_JOBS=1 stay strictly serial (peak concurrency == 1)
rm -f "$PAR_STATE"/active-* "$PAR_STATE"/counts.log
capture 0 "$TMP_DIR/ser-flag.out" "$PAR_REPO/gates/run" --jobs=1 p1 p2 p3
peak="$(sort -n "$PAR_STATE/counts.log" | tail -1)"
[ "$peak" -eq 1 ] || fail "expected peak concurrency 1 with --jobs=1, got ${peak:-<none>}"

rm -f "$PAR_STATE"/active-* "$PAR_STATE"/counts.log
capture 0 "$TMP_DIR/ser-env.out" env NESSION_GATE_JOBS=1 "$PAR_REPO/gates/run" p1 p2 p3
peak="$(sort -n "$PAR_STATE/counts.log" | tail -1)"
[ "$peak" -eq 1 ] || fail "expected peak concurrency 1 with NESSION_GATE_JOBS=1, got ${peak:-<none>}"

# Staggered completion order preserves deterministic output, receipts, Failures section, and 2 > 1 > 0 dominance
par_digest='abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789'
capture 2 "$TMP_DIR/staggered-err.out" env NESSION_GATE_RECEIPT_DIGEST="$par_digest" \
  "$PAR_REPO/gates/run" --jobs 3 s-pass s-fail s-err
[ "$(grep -E '^(✓|✗|!) ' "$TMP_DIR/staggered-err.out" | tr '\n' ' ')" = "✓ s-pass ✗ s-fail ! s-err " ] || \
  fail "staggered status order mismatch: $(cat "$TMP_DIR/staggered-err.out")"
[ "$(grep '^GATE_RESULT_V1 ' "$TMP_DIR/staggered-err.out" | sed -E 's/.*"id":"([^"]+)","exitCode":([0-9]+).*/\1:\2/' | tr '\n' ' ')" = "s-pass:0 s-fail:1 s-err:2 " ] || \
  fail "staggered GATE_RESULT_V1 order mismatch: $(cat "$TMP_DIR/staggered-err.out")"
[ "$(grep '^--- ' "$TMP_DIR/staggered-err.out" | tr '\n' ' ')" = "--- s-fail --- --- s-err --- " ] || \
  fail "staggered Failures order mismatch: $(cat "$TMP_DIR/staggered-err.out")"
assert_contains "$TMP_DIR/staggered-err.out" '3 gates: 1 passed, 1 failed, 1 errors'
assert_not_contains "$TMP_DIR/staggered-err.out" 'raw output from s-pass'
assert_contains "$TMP_DIR/staggered-err.out" 'raw output from s-fail'
assert_contains "$TMP_DIR/staggered-err.out" 'raw output from s-err'

# 1 > 0 dominance when no error gate is present
capture 1 "$TMP_DIR/staggered-fail.out" "$PAR_REPO/gates/run" --jobs 2 s-pass s-fail
assert_contains "$TMP_DIR/staggered-fail.out" '2 gates: 1 passed, 1 failed, 0 errors'

# Flag ordering works for --validate and --suite
capture 0 "$TMP_DIR/val-before.out" "$PAR_REPO/gates/run" --jobs 2 --validate
assert_contains "$TMP_DIR/val-before.out" '✓ gate catalog: 9 gates, 1 suites'
capture 0 "$TMP_DIR/val-after.out" "$PAR_REPO/gates/run" --validate --jobs 2
assert_contains "$TMP_DIR/val-after.out" '✓ gate catalog: 9 gates, 1 suites'
capture 0 "$TMP_DIR/suite-before.out" "$PAR_REPO/gates/run" --jobs 2 --suite par
assert_contains "$TMP_DIR/suite-before.out" '4 gates: 4 passed, 0 failed, 0 errors'
capture 0 "$TMP_DIR/suite-after.out" "$PAR_REPO/gates/run" --suite par --jobs 2
assert_contains "$TMP_DIR/suite-after.out" '4 gates: 4 passed, 0 failed, 0 errors'

# Parallel --validate rejects a syntax error deterministically
make_par_gate z-broken 0 0 0
echo 'if then' >> "$PAR_REPO/gates/checks/z-broken.sh"
capture 2 "$TMP_DIR/par-syntax.out" "$PAR_REPO/gates/run" --jobs 4 --validate
assert_contains "$TMP_DIR/par-syntax.out" '[ERROR] gate shell syntax invalid: z-broken'
rm -f "$PAR_REPO/gates/checks/z-broken.sh"

# SIGTERM terminates active parallel child gates cleanly
sig_started="$PAR_STATE/sig.out"
"$PAR_REPO/gates/run" --jobs 2 sig1 sig2 >"$sig_started" 2>&1 &
runner_pid=$!
sleep 0.3
kill -TERM "$runner_pid" 2>/dev/null || true
set +e
wait "$runner_pid"
sig_status=$?
set -e
[ "$sig_status" -eq 143 ] || [ "$sig_status" -eq 130 ] || [ "$sig_status" -ne 0 ] || \
  fail "expected non-zero exit after SIGTERM, got $sig_status"
# Give OS a brief moment to finish reaping child processes
sleep 0.2
! kill -0 "$runner_pid" 2>/dev/null || fail "gates/run still alive after SIGTERM"

printf 'run-selftest: PASS\n'
