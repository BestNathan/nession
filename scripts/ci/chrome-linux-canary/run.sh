#!/usr/bin/env bash
# Only the reviewed trusted-main workflow may provision its disposable VM.
set -euo pipefail

die() { echo "$1" >&2; exit 1; }
[[ "$#" == 1 && "$1" =~ ^[a-f0-9]{40}$ ]] || die 'Expected one exact candidate SHA'
[[ "${RUNNER_ENVIRONMENT:-}" == github-hosted && "${GITHUB_REF:-}" == refs/heads/main ]] ||
  die 'Expected trusted main on a GitHub-hosted runner'
[[ "${GITHUB_REPOSITORY:-}" == BestNathan/nession && "${GITHUB_EVENT_NAME:-}" == workflow_dispatch ]] ||
  die 'Expected the owner-dispatched repository canary'
[[ "${GITHUB_ACTOR:-}" == BestNathan && "${GITHUB_TRIGGERING_ACTOR:-}" == BestNathan ]] ||
  die 'Expected the repository owner for dispatch and attempt'
[[ "$(uname -sm)" == 'Linux x86_64' && $(id -u) != 0 ]] || die 'Expected a non-root Linux x86_64 provisioner'
candidate="$1"
policy="$(git rev-parse HEAD)"
[[ "$policy" == "${GITHUB_SHA:-}" ]] || die 'Trusted workflow checkout does not match policy SHA'

version=151.0.7922.34
archive_sha=ae8736ac28bc69278551500f219fc749575648263c43ec5990749eff43b9fcf8
browser_sha=0b20b130e7edd9dd51873be867761295fe0cfad490c2b9a64f95bd3cfc08fa71
root=/var/lib/nession-ci
browser="$root/chrome-$version/chrome"
account=nession-chrome-ci
profile="$(realpath scripts/ci/chrome-linux-canary/chrome.apparmor)"

# The AppArmor path must remain inside root-owned, non-writable ancestry.
for parent in / /var /var/lib; do
  [[ -d "$parent" && ! -L "$parent" ]] || die "Invalid Chrome provisioning parent: $parent"
  invalid_parent="$(find "$parent" -maxdepth 0 \( ! -uid 0 -o -perm /022 \) -print)"
  [[ -z "$invalid_parent" ]] || die "Untrusted Chrome provisioning parent: $parent"
done

work="$(mktemp -d /var/tmp/nession-chrome-canary.XXXXXXXX)"
loaded=false
created=false
account_created=false
cleanup() {
  if [[ "$loaded" == true ]]; then sudo -n apparmor_parser --remove "$profile"; fi
  if [[ "$account_created" == true ]]; then sudo -n userdel "$account"; fi
  if [[ "$created" == true ]]; then sudo -n rm -r -- "$root"; fi
  sudo -n rm -r -- "$work"
}
trap cleanup EXIT
chmod 755 "$work"

curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
  --connect-timeout 15 --max-time 150 --output "$work/chrome.zip" \
  "https://storage.googleapis.com/chrome-for-testing-public/$version/linux64/chrome-linux64.zip"
sudo -n mkdir -m 755 "$root"
created=true
sudo -n install -d -m 700 "$root/staging"
sudo -n install -m 600 "$work/chrome.zip" "$root/staging/chrome.zip"
printf '%s  %s\n' "$archive_sha" "$root/staging/chrome.zip" | sudo -n sha256sum --check --status
sudo -n /bin/sh -c 'umask 0022 && exec /usr/bin/unzip -q "$1" -d "$2"' sh \
  "$root/staging/chrome.zip" "$root/staging"
sudo -n mv -T "$root/staging/chrome-linux64" "$root/chrome-$version"
printf '%s  %s\n' "$browser_sha" "$browser" | sha256sum --check --status
invalid="$(find "$root/chrome-$version" \( \! \( -type f -o -type d \) -o ! -uid 0 -o -perm /6022 \) -printf '%y %U %m %P\n')"
if [[ -n "$invalid" ]]; then
  printf '%s\n' "$invalid" | sed -n '1,12p' >&2
  die 'The pinned Chrome tree is not immutable (type, UID, mode, path above)'
fi
[[ -x "$browser" ]] || die 'The pinned Chrome executable is not accessible'
sudo -n apparmor_parser --add "$profile"
loaded=true

sudo -n useradd --home-dir "$work/home" --create-home --shell /usr/sbin/nologin "$account"
account_created=true
uid="$(id -u "$account")"
gid="$(id -g "$account")"
[[ "$uid" -gt 0 ]] || die 'The fixture account is root'
if sudo -n -u "$account" sudo -n -l >/dev/null 2>&1; then
  echo 'Fixture account unexpectedly has sudo authorization' >&2
  exit 1
fi

rustup toolchain install 1.96.0 --profile minimal
toolchain="$(dirname "$(dirname "$(rustup which --toolchain 1.96.0 cargo)")")"
sudo -n cp -a -- "$toolchain" "$root/rust"
sudo -n chown -R root:root "$root/rust"
sudo -n chmod -R go-w "$root/rust"

# The candidate is materialized after provisioning. No checkout credential,
# Git metadata, workflow token or runner environment is supplied to its code.
git fetch --no-tags https://github.com/BestNathan/nession.git refs/pull/5397/head
[[ "$(git rev-parse FETCH_HEAD)" == "$candidate" ]] || die 'PR head changed after validation'
mkdir "$work/source"
git archive --format=tar "$candidate" | tar -xf - -C "$work/source"
sudo -n -u "$account" mkdir "$work/home/tmp"
test_name=manager::tests::disposable_real_chrome_keeps_instances_and_profiles_independent
run_fixture() (
  cd "$work/source"
  timeout --kill-after=10s "$1" sudo -n /usr/bin/setpriv --reuid "$uid" --regid "$gid" \
    --clear-groups --no-new-privs --bounding-set=-all /usr/bin/env -i \
    PATH="$root/rust/bin:/usr/bin:/bin" HOME="$work/home" LANG=C.UTF-8 \
    CARGO_HOME="$work/home/cargo" CARGO_TARGET_DIR="$work/home/target" TMPDIR="$work/home/tmp" \
    NESSION_CHROME_FIXTURE_EXECUTABLE="$browser" \
    "${@:2}"
)
run_fixture 18m cargo test --locked -p nession-chrome --lib --no-run
if ! run_fixture 3m cargo test --locked -p nession-chrome --lib "$test_name" \
  -- --exact --ignored --nocapture --color never > "$work/test.log" 2>&1; then
  echo 'Disposable Chrome lifecycle test failed' >&2
  exit 1
fi
grep -Fq 'test result: ok. 1 passed; 0 failed; 0 ignored;' "$work/test.log"
grep -Fq 'Chrome lifecycle verified: separate processes, pages and cookies; stop independent; persistent cookie restored; ephemeral profile removed' "$work/test.log"
observations="$(sed -nE 's/^Linux Chrome renderer sandbox verified: PID namespace depth ([0-9]+)->([0-9]+), seccomp filters ([0-9]+)->([0-9]+), Seccomp=2, NoNewPrivs=1$/\1 \2 \3 \4/p' "$work/test.log" |
  jq -cRs 'split("\n") | map(select(length > 0) | split(" ") | map(tonumber) |
    {browser_pid_depth:.[0],renderer_pid_depth:.[1],browser_filters:.[2],renderer_filters:.[3],
     seccomp:2,no_new_privs:1})')"
jq -e 'length == 2 and all(.[]; .renderer_pid_depth > .browser_pid_depth and .renderer_filters > .browser_filters)' <<< "$observations" > /dev/null
for _ in {1..10}; do
  if ! pgrep -u "$uid" >/dev/null; then break; fi
  sleep 0.5
done
if pgrep -u "$uid" >/dev/null; then
  echo 'Fixture account still owns live processes after teardown' >&2
  exit 1
fi
log_sha="$(sha256sum "$work/test.log" | cut -d ' ' -f 1)"
cleanup
trap - EXIT
# Candidate output is never streamed to the authority-bearing job log.
jq -cn --arg candidate "$candidate" --arg policy "$policy" --arg browser "$browser_sha" \
  --arg run "$GITHUB_RUN_ID" --arg attempt "$GITHUB_RUN_ATTEMPT" --arg log "$log_sha" \
  --arg kernel "$(uname -r)" --argjson observations "$observations" \
  '{candidate:$candidate,policy:$policy,run:($run|tonumber),attempt:($attempt|tonumber),
    os:"linux",arch:"x86_64",kernel:$kernel,browser_sha256:$browser,log_sha256:$log,
    executed:1,sandboxed_renderers:$observations,lifecycle:true,teardown:true}' |
  sed 's/^/NESSION_CHROME_CANARY_V1 /'
