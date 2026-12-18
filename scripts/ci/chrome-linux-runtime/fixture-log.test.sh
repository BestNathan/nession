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
