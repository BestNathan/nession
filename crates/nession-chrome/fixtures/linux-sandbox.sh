#!/usr/bin/env bash
# Invoke from the repository root on a disposable native Linux runner.
set -euo pipefail
umask 077

if [[ "$(uname -s)" != Linux || "$(uname -m)" != x86_64 || "$(id -u)" == 0 ]]; then
  echo 'Chrome fixture requires a non-root Linux x86_64 runner' >&2
  exit 1
fi

head_sha="$(git rev-parse HEAD)"
if [[ "$#" != 1 || "$head_sha" != "$1" ]]; then
  echo 'Supply the exact checked-out Git commit as the only argument' >&2
  exit 1
fi
git diff --quiet HEAD -- || {
  echo 'Run the Chrome fixture from a clean tracked source tree' >&2
  exit 1
}

version=151.0.7922.34
archive_sha=ae8736ac28bc69278551500f219fc749575648263c43ec5990749eff43b9fcf8
fixture_dir="$(mktemp -d)"
trap 'rm -r -- "$fixture_dir"' EXIT
archive="$fixture_dir/chrome.zip"
curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
  --connect-timeout 15 --max-time 180 --output "$archive" \
  "https://storage.googleapis.com/chrome-for-testing-public/$version/linux64/chrome-linux64.zip"
printf '%s  %s\n' "$archive_sha" "$archive" | sha256sum --check --status
unzip -q "$archive" -d "$fixture_dir"
export NESSION_CHROME_FIXTURE_EXECUTABLE="$fixture_dir/chrome-linux64/chrome"
reported_version="$("$NESSION_CHROME_FIXTURE_EXECUTABLE" --version)"
if [[ "$reported_version" != "Google Chrome for Testing $version" ]]; then
  echo 'Chrome for Testing reported a version different from the pinned version' >&2
  exit 1
fi

printf 'Chrome fixture source=%s runner=%s uid=%s version=%s archive_sha256=%s\n' \
  "$head_sha" "$(uname -srm)" "$(id -u)" "$version" "$archive_sha"

test_name=manager::tests::disposable_real_chrome_keeps_instances_and_profiles_independent
timeout --kill-after=10s 20m cargo test --locked -p nession-chrome --lib --no-run
export TMPDIR="$fixture_dir"
timeout --kill-after=10s 3m cargo test --locked -p nession-chrome --lib \
  "$test_name" -- --exact --ignored --nocapture --color never | tee "$fixture_dir/result.log"
grep -Fq 'test result: ok. 1 passed; 0 failed; 0 ignored;' "$fixture_dir/result.log"

auto_test=sc02_sc04_managed_cdp_real_browser
timeout --kill-after=10s 20m cargo test --locked -p nession-chrome --test automation_contract --no-run
timeout --kill-after=10s 3m cargo test --locked -p nession-chrome --test automation_contract \
  "$auto_test" -- --exact --ignored --nocapture --color never | tee "$fixture_dir/automation.log"
grep -Fq 'test result: ok. 1 passed; 0 failed; 0 ignored;' "$fixture_dir/automation.log"
