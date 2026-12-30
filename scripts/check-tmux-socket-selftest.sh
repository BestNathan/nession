#!/usr/bin/env bash
# Verify scripts/check-tmux-socket.sh actually fires. Stages every positive and
# negative fixture inside an isolated mktemp -d root via `--root <dir>` so the
# real repository working tree is never mutated or rescanned (#5796).
#
# Fixtures are grouped into one violation root and one compliant root so the
# entire selftest completes in 4 checker CLI invocations instead of paying
# per-probe runtime startup overhead.
#
# This matters more than most selftests: the gate it guards replaced a review
# habit that had already failed once. #575 recorded the specific way a tmux gate
# goes blind — matching only the string `Command::new("tmux")` reported
# SessionManager as clean while all 14 of its production calls went through a
# variable (`&self.tmux_bin`). The "variable form" probe below is that case.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
CHECKER="${SCRIPT_DIR}/check-tmux-socket.sh"
TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/nession-tmux-socket-selftest.XXXXXX")"

cleanup() { rm -rf "$TMP_ROOT"; }
trap cleanup EXIT INT TERM

VIOL_ROOT="$TMP_ROOT/violations"
COMP_ROOT="$TMP_ROOT/compliant"

mkdir -p \
    "$VIOL_ROOT/crates/nession-common/src" \
    "$VIOL_ROOT/scripts" \
    "$COMP_ROOT/crates/nession-common/src" \
    "$COMP_ROOT/crates/nession-tmux/src" \
    "$COMP_ROOT/scripts"

pass=0
fail=0

write_fixture() {
    local target="$1" body="$2"
    printf '%s\n' "$body" >"$target"
}

echo "→ each rule must fire on an injected violation"

write_fixture "$VIOL_ROOT/crates/nession-common/src/probe_1a_tokio.rs" \
    'pub async fn probe() {
    let _ = tokio::process::Command::new("tmux")
        .args(["list-sessions"])
        .status()
        .await;
}'

write_fixture "$VIOL_ROOT/crates/nession-common/src/probe_1a_std.rs" \
    'pub fn probe() {
    let _ = std::process::Command::new("tmux").arg("kill-server").status();
}'

write_fixture "$VIOL_ROOT/crates/nession-common/src/probe_1c_pty.rs" \
    'pub fn probe() {
    let mut cmd = portable_pty::CommandBuilder::new("tmux");
    cmd.args(["attach", "-t", "x"]);
}'

# The regression this gate exists for: no literal anywhere, so a
# literal-matching check passes while the call lands on the default socket.
write_fixture "$VIOL_ROOT/crates/nession-common/src/probe_1b_var.rs" \
    'pub struct Probe {
    tmux_bin: String,
}
impl Probe {
    pub async fn list(&self) {
        let _ = tokio::process::Command::new(&self.tmux_bin)
            .args(["list-sessions"])
            .status()
            .await;
    }
}'

write_fixture "$VIOL_ROOT/crates/nession-common/src/probe_1b_lookback4.rs" \
    '// A file that mentions tmux.
pub fn probe(exe: &std::path::Path) {
    // not-tmux: too far above the spawn
    let a = 1;
    let b = 2;
    let c = 3;
    let _ = std::process::Command::new(exe).status();
    let _ = (a, b, c);
}'

write_fixture "$VIOL_ROOT/scripts/probe_2_new_session.sh" \
    '#!/usr/bin/env bash
tmux new-session -d -s probe'

write_fixture "$VIOL_ROOT/scripts/probe_2_kill_session.sh" \
    '#!/usr/bin/env bash
tmux kill-session -t probe'

write_fixture "$VIOL_ROOT/scripts/probe_3_shell_tmpdir.sh" \
    '#!/usr/bin/env bash
TMUX_TMPDIR=/tmp/probe tmux -S /tmp/probe/sock new-session -d -s probe'

write_fixture "$VIOL_ROOT/crates/nession-common/src/probe_3_rust_tmpdir.rs" \
    'pub fn probe() {
    std::env::set_var("TMUX_TMPDIR", "/tmp/probe");
}'

viol_out=""
viol_status=0
viol_out=$("$CHECKER" --root "$VIOL_ROOT" 2>&1) || viol_status=$?
clean_out="$(printf '%s\n' "$viol_out" | sed $'s/\x1b\\[[0-9;]*m//g')"

if [[ $viol_status -ne 1 ]]; then
    echo "  ✗ violation batch exited with status=$viol_status (expected 1)"
    echo "$clean_out" | sed 's/^/      /'
    fail=$((fail + 1))
fi

if [[ "$clean_out" != *"9 tmux-socket violation(s)"* ]]; then
    echo "  ✗ violation batch did not report exactly 9 violation(s)"
    echo "$clean_out" | sed 's/^/      /'
    fail=$((fail + 1))
fi

# Pure-bash lookup: verify `✗ <rel_path>:<line>` is immediately followed by the
# expected rule text on the next line.
assert_finding() {
    local name="$1" rel_path="$2" expect="$3"
    local line prev="" matched=0
    while IFS= read -r line; do
        if [[ "$prev" == "✗ ${rel_path}:"* && "$line" == *"$expect"* ]]; then
            matched=1
            break
        fi
        prev="$line"
    done <<<"$clean_out"

    if [[ $matched -eq 1 ]]; then
        echo "  ✓ detected: $name"
        pass=$((pass + 1))
    else
        echo "  ✗ MISSED:   $name  (file=$rel_path, expected /$expect/)"
        fail=$((fail + 1))
    fi
}

assert_finding 'rule 1a: Command::new("tmux") literal' \
    "crates/nession-common/src/probe_1a_tokio.rs" "outside the chokepoint"
assert_finding 'rule 1a: std::process::Command literal' \
    "crates/nession-common/src/probe_1a_std.rs" "outside the chokepoint"
assert_finding 'rule 1c: portable-pty CommandBuilder literal' \
    "crates/nession-common/src/probe_1c_pty.rs" "outside the chokepoint"
assert_finding 'rule 1b: spawn from a variable (the #575 blind spot)' \
    "crates/nession-common/src/probe_1b_var.rs" "spawned from a variable"
assert_finding 'rule 1b: not-tmux marker 4 lines above does not exempt' \
    "crates/nession-common/src/probe_1b_lookback4.rs" "spawned from a variable"
assert_finding 'rule 2: shell tmux without -S' \
    "scripts/probe_2_new_session.sh" "without -S"
assert_finding 'rule 2: shell kill-session without -S' \
    "scripts/probe_2_kill_session.sh" "without -S"
assert_finding 'rule 3: TMUX_TMPDIR assignment in shell' \
    "scripts/probe_3_shell_tmpdir.sh" "TMUX_TMPDIR does not isolate"
assert_finding 'rule 3: TMUX_TMPDIR set from Rust' \
    "crates/nession-common/src/probe_3_rust_tmpdir.rs" "TMUX_TMPDIR does not isolate"

echo "→ compliant code must NOT fire"

write_fixture "$COMP_ROOT/scripts/compliant_socket_s.sh" \
    '#!/usr/bin/env bash
tmux -S /tmp/nession-probe/tmux.sock new-session -d -s probe'

write_fixture "$COMP_ROOT/scripts/compliant_tmux_v.sh" \
    '#!/usr/bin/env bash
echo "tmux: $(tmux -V 2>/dev/null || echo none)"'

write_fixture "$COMP_ROOT/crates/nession-common/src/compliant_env_remove.rs" \
    'pub fn probe(cmd: &mut std::process::Command) {
    cmd.env_remove("TMUX_TMPDIR");
    cmd.env_remove("TMUX");
}'

write_fixture "$COMP_ROOT/crates/nession-common/src/compliant_not_tmux.rs" \
    '// A file that mentions tmux but also spawns something else.
pub fn probe(exe: &std::path::Path) {
    // not-tmux: re-executes this binary, not tmux
    let _ = std::process::Command::new(exe).status();
}'

write_fixture "$COMP_ROOT/crates/nession-common/src/compliant_not_tmux_3lines.rs" \
    '// A file that mentions tmux.
pub fn probe(exe: &std::path::Path) {
    // not-tmux: boundary check at exactly 3 lines above
    let a = 1;
    let b = 2;
    let _ = std::process::Command::new(exe).status();
    let _ = (a, b);
}'

# The SDK's own addressed builder is not std/tokio/portable-pty process
# construction. `TmuxCommand::new(..)` contains the substring `Command::new(`,
# so the constructor match is boundary-anchored; this fixture keeps it that way.
write_fixture "$COMP_ROOT/crates/nession-common/src/compliant_sdk_builder.rs" \
    'pub fn probe() {
    let _ = TmuxCommand::new("tmux", "/tmp/probe/tmux.sock");
}'

write_fixture "$COMP_ROOT/crates/nession-tmux/src/process.rs" \
    'pub fn probe() {
    let _ = std::process::Command::new("tmux");
}'

comp_out=""
comp_status=0
comp_out=$("$CHECKER" --root "$COMP_ROOT" 2>&1) || comp_status=$?

compliant_names=(
    "socket-addressed shell call"
    "tmux -V opens no socket"
    "stripping TMUX_TMPDIR is the remedy, not the offence"
    "non-tmux spawn marked // not-tmux"
    "non-tmux spawn marked 3 lines above"
    "the SDK addressed builder is not process construction"
    "chokepoint file may construct tmux process"
)

if [[ $comp_status -eq 0 && "$comp_out" == *"OK ✓"* ]]; then
    for name in "${compliant_names[@]}"; do
        echo "  ✓ no false positive: $name"
        pass=$((pass + 1))
    done
else
    echo "  ✗ FALSE POSITIVE in compliant batch (status=$comp_status)"
    echo "$comp_out" | sed 's/^/      /'
    fail=$((fail + ${#compliant_names[@]}))
fi

echo "→ --root and --list isolation contract"

printf 'all:\n\t@true\n' >"$COMP_ROOT/justfile"
list_out=""
list_status=0
list_out=$("$CHECKER" --root "$COMP_ROOT" --list 2>&1) || list_status=$?
list_padded=$'\n'"$list_out"$'\n'

has_line() { [[ "$list_padded" == *$'\n'"$1"$'\n'* ]]; }

if [[ $list_status -eq 0 ]] &&
    has_line '── Rust (chokepoint: crates/nession-tmux/src/process.rs) ──' &&
    has_line 'crates/nession-common/src/compliant_env_remove.rs' &&
    has_line 'crates/nession-tmux/src/process.rs' &&
    has_line '── Shell / TS ──' &&
    has_line 'scripts/compliant_socket_s.sh' &&
    has_line 'justfile' &&
    ! has_line 'crates/nession-common/src/lib.rs' &&
    ! has_line 'scripts/check-tmux-socket.sh'; then
    echo "  ✓ --root --list scans only the isolated root"
    pass=$((pass + 1))
else
    echo "  ✗ --root --list failed (status=$list_status)"
    echo "$list_out" | sed 's/^/      /'
    fail=$((fail + 1))
fi

missing_out=""
missing_status=0
missing_out=$("$CHECKER" --root "$TMP_ROOT/does-not-exist" 2>&1) || missing_status=$?
if [[ $missing_status -eq 2 ]]; then
    echo "  ✓ --root fails closed with exit 2 on missing directory"
    pass=$((pass + 1))
else
    echo "  ✗ --root missing directory returned status=$missing_status (expected 2)"
    echo "$missing_out" | sed 's/^/      /'
    fail=$((fail + 1))
fi

echo ""
echo "  $pass passed, $fail failed"
[[ $fail -eq 0 ]] || exit 1
