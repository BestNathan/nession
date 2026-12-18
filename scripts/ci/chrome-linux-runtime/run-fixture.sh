#!/usr/bin/env bash
# Candidate-side native fixture invocation. The protected Quality runner owns
# privileged provisioning, the immutable Chrome pin, UID and observations.
set -euo pipefail
[[ "$(uname -sm)" == 'Linux x86_64' && $(id -u) != 0 ]] || {
    echo 'Native Chrome Gate requires a dedicated non-root Linux x86_64 fixture UID' >&2
    exit 2
}
: "${NESSION_CHROME_FIXTURE_EXECUTABLE:?trusted Chrome fixture executable missing}"
[[ "$NESSION_CHROME_FIXTURE_EXECUTABLE" == /* &&
    -x "$NESSION_CHROME_FIXTURE_EXECUTABLE" ]] || exit 2
# gates/run intentionally discards a successful check's stdout. The runner
# reads this separate candidate-owned, bounded log under the fixture UID.
: "${NESSION_CHROME_FIXTURE_LOG:?fixture log path missing}"
[[ "$NESSION_CHROME_FIXTURE_LOG" == "$HOME/native-fixture.log" ]] || exit 2
umask 077
ulimit -f 16384
exec > "$NESSION_CHROME_FIXTURE_LOG" 2>&1
case "${NESSION_CHROME_FIXTURE_KIND:?trusted native fixture kind missing}" in
    managed)
        [[ ! -e extensions/chrome ]] || { echo 'Extension source requires extension proof' >&2; exit 2; }
        exec cargo test --locked -p nession-chrome --lib \
            manager::tests::disposable_real_chrome_keeps_instances_and_profiles_independent \
            -- --exact --ignored --nocapture --color never
        ;;
    extension)
        test -f extensions/chrome/test/browser.test.mjs
        test -x "${NESSION_CHROME_TEST_CLI:?Agent CLI fixture missing}"
        test -x "${NESSION_CHROME_TEST_AGENT:?Agent fixture missing}"
        exec npm --prefix extensions/chrome run test:browser
        ;;
    *) echo 'Unknown native fixture kind' >&2; exit 2 ;;
esac
