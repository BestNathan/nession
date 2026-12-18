#!/usr/bin/env bash
# Reproduce the actual successful Gate output contract with disposable data.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
work="$(mktemp -d "${TMPDIR:-/tmp}/nession-native-log.XXXXXXXX")"
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/gates/lib" "$work/gates/checks"
cp "$root/gates/run" "$work/gates/run"
cp "$root/gates/lib/common.sh" "$work/gates/lib/common.sh"
cat > "$work/gates/checks/native-log-fixture.sh" <<'GATE'
#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/../lib/common.sh"
GATE_ID='native-log-fixture'
GATE_NAME='Disposable log regression'
GATE_COMMAND='printf fixture output'
GATE_SUCCESS='retained fixture output'
GATE_FAILURE='lost fixture output'
GATE_REPAIR='preserve independently bounded fixture log'
GATE_OWNER='fixture-log.test.sh'
gate_check() {
    printf 'fixture assertion output\n'
    printf 'fixture assertion output\n' > "$FIXTURE_LOG"
    printf 'protected observer receipt\n' > "$RECEIPT_LOG"
}
gate_main "$@"
GATE
chmod +x "$work/gates/checks/native-log-fixture.sh"
FIXTURE_LOG="$work/fixture.log" RECEIPT_LOG="$work/receipt.log" "$work/gates/run" native-log-fixture > "$work/gate.log"
grep -Fq '1 gates: 1 passed, 0 failed, 0 errors' "$work/gate.log"
if grep -Eq 'fixture assertion output|protected observer receipt' "$work/gate.log"; then
    echo 'Unexpected raw output in successful canonical Gate output' >&2
    exit 1
fi
grep -Fxq 'fixture assertion output' "$work/fixture.log"
grep -Fxq 'protected observer receipt' "$work/receipt.log"

# The rollout template must be data-identical to the registered declaration.
# Exercise only its describe contract; do not run a native fixture locally.
install -m 755 "$root/scripts/ci/chrome-linux-runtime/native-gate-template.sh" "$work/gates/checks/chrome-native-linux.sh"
cp "$work/gates/checks/chrome-native-linux.sh" "$work/candidate-gate.sh"
cmp "$root/scripts/ci/chrome-linux-runtime/native-gate-template.sh" "$work/candidate-gate.sh"
"$work/gates/run" --describe chrome-native-linux > "$work/description.log"
grep -Fxq 'id: chrome-native-linux' "$work/description.log"
printf '\n# unexpected candidate change\n' >> "$work/candidate-gate.sh"
if cmp -s "$root/scripts/ci/chrome-linux-runtime/native-gate-template.sh" "$work/candidate-gate.sh"; then
    echo 'Modified candidate declaration incorrectly qualified' >&2
    exit 1
fi
