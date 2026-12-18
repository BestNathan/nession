#!/usr/bin/env bash
# Protected-policy backend for ordinary and explicit native Chrome Gate execution.
# The caller must authenticate the current protected policy, candidate PR and
# execution route before invoking this script. Never invoke from candidate code.
set -euo pipefail

die() { printf '%s\n' "$1" >&2; exit 1; }
emit_failure_summary() {
    local file="$1"
    if [[ -f "$file" && ! -L "$file" ]]; then
        tail -n 60 "$file" | head -c 4096 | tr -cd '\11\12\40-\176' | sed 's/^/fixture-diag: /' >&2 || :
    fi
}
[[ "$#" == 2 && "$1" =~ ^[a-f0-9]{40}$ && "$2" =~ ^[a-f0-9]{40}$ ]] || die 'expected policy and candidate SHAs'
policy="$1"
candidate="$2"
[[ "${RUNNER_ENVIRONMENT:-}" == github-hosted && "${RUNNER_ARCH:-}" == X64 &&
   "${GITHUB_REPOSITORY:-}" == BestNathan/nession ]] || die 'expected a trusted hosted runner'
[[ "$(uname -sm)" == 'Linux x86_64' && $(id -u) != 0 ]] || die 'expected non-root Ubuntu x86_64 provisioner'
[[ "${QUALITY_PLAN_DIGEST:-}" =~ ^[a-f0-9]{64}$ ]] || die 'missing protected plan digest'
[[ "$(git rev-parse HEAD)" == "$policy" ]] || die 'wrong checked-out policy'
receipt_file="${QUALITY_NATIVE_RECEIPT_FILE:?missing protected receipt path}"
[[ "$receipt_file" == "${RUNNER_TEMP:?expected runner temp}/chrome-native-receipt.log" &&
   ! -e "$receipt_file" && ! -L "$receipt_file" ]] || die 'unexpected protected receipt path'
contract=scripts/ci/chrome-linux-runtime/contract.json
case "${GITHUB_EVENT_NAME:-}" in
    workflow_dispatch)
        [[ "${GITHUB_REF:-}" == refs/heads/main && "${GITHUB_ACTOR:-}" == BestNathan &&
           "${GITHUB_TRIGGERING_ACTOR:-}" == BestNathan && "$policy" == "${GITHUB_SHA:-}" ]] ||
            die 'expected owner-dispatched trusted-main execution'
        [[ "$candidate" == "$(jq -er .candidate_sha "$contract")" ]] || die 'candidate outside explicit extension proof scope'
        pull="$(jq -er .candidate_pr "$contract")"
        [[ "$pull" =~ ^[1-9][0-9]*$ ]] || die 'invalid reviewed product PR'
        CANDIDATE_SHA="$candidate" node scripts/ci/chrome-linux-runtime/plan.mjs verify "${QUALITY_PLAN_FILE:?expected protected plan file}"
        git fetch --no-tags https://github.com/BestNathan/nession.git "refs/pull/$pull/head"
        [[ "$(git rev-parse FETCH_HEAD)" == "$candidate" ]] || die 'candidate head moved'
        route=explicit
        fixture=extension
        ;;
    pull_request|push)
        [[ "$policy" == "${EXACT_POLICY:-}" && "$candidate" == "${EXACT_HEAD:-}" &&
           "${QUALITY_BASE_SHA:-}" =~ ^[a-f0-9]{40}$ ]] || die 'wrong ordinary source inputs'
        git fetch --no-tags https://github.com/BestNathan/nession.git "$candidate" "$QUALITY_BASE_SHA"
        node scripts/ci/chrome-linux-runtime/ordinary-admission.mjs "${QUALITY_PLAN_FILE:?expected ordinary protected plan file}"
        route=ordinary
        if git cat-file -e "$candidate:extensions/chrome" 2>/dev/null; then
            git cat-file -e "$candidate:extensions/chrome/test/browser.test.mjs" || die 'extension source missing required native regression fixture'
            fixture=extension
        else
            fixture=managed
        fi
        ;;
    *) die 'unsupported native Gate source event' ;;
esac
unset GH_TOKEN GITHUB_TOKEN

# Read the already reviewed pin from its existing owner. The exact legacy
# path and hashes remain unchanged during the replacement's review.
legacy=scripts/ci/chrome-linux-canary/run.sh
version="$(sed -nE 's/^version=([0-9.]+)$/\1/p' "$legacy")"
archive_sha="$(sed -nE 's/^archive_sha=([a-f0-9]{64})$/\1/p' "$legacy")"
browser_sha="$(sed -nE 's/^browser_sha=([a-f0-9]{64})$/\1/p' "$legacy")"
[[ "$version" == "$(jq -er .browser_version "$contract")" &&
   "$archive_sha" == "$(jq -er .archive_sha256 "$contract")" &&
   "$browser_sha" == "$(jq -er .browser_sha256 "$contract")" ]] ||
    die 'missing or changed reviewed Chrome pin'
root=/var/lib/nession-ci
browser="$root/chrome-$version/chrome"
profile="$(realpath scripts/ci/chrome-linux-canary/chrome.apparmor)"
observer="$(realpath scripts/ci/chrome-linux-runtime/observe.py)"
uid_supervisor="$(realpath scripts/ci/chrome-linux-runtime/uid-supervisor.sh)"
uid_client="$(realpath scripts/ci/chrome-linux-runtime/uid-client.py)"
account=nession-chrome-ci
for parent in / /var /var/lib; do
    [[ -d "$parent" && ! -L "$parent" ]] || die 'invalid Chrome provisioning ancestry'
    [[ -z "$(find "$parent" -maxdepth 0 \( ! -uid 0 -o -perm /022 \) -print)" ]] ||
        die 'untrusted Chrome provisioning ancestry'
done

work="$(mktemp -d /var/tmp/nession-chrome-extension.XXXXXXXX)"
root_created=false
account_created=false
profile_loaded=false
uid=
observer_pid=
cleanup() {
    local result=0 cid_file cid
    if [[ -n "$observer_pid" ]]; then
        kill "$observer_pid" 2>/dev/null || :
        wait "$observer_pid" 2>/dev/null || :
    fi
    for cid_file in "$work/uid-build.cid" "$work/uid-test.cid"; do
        if [[ -f "$cid_file" ]]; then
            cid="$(cat "$cid_file")"
            if [[ "$cid" =~ ^[a-f0-9]{64}$ ]]; then
                if docker container inspect "$cid" >/dev/null 2>&1; then
                    docker container rm -f "$cid" >/dev/null || result=1
                fi
            else
                result=1
            fi
        fi
    done
    if [[ "$account_created" == true ]]; then
        if [[ "$uid" =~ ^[1-9][0-9]*$ ]] && pgrep -u "$uid" >/dev/null; then
            sudo -n pkill -KILL -u "$uid" || result=1
        fi
        sudo -n userdel "$account" || result=1
    fi
    if [[ "$profile_loaded" == true ]]; then sudo -n apparmor_parser --remove "$profile" || result=1; fi
    if [[ "$root_created" == true ]]; then sudo -n rm -r -- "$root" || result=1; fi
    sudo -n rm -r -- "$work" || result=1
    return "$result"
}
trap cleanup EXIT
chmod 755 "$work"

curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
    --connect-timeout 15 --max-time 150 --output "$work/chrome.zip" \
    "https://storage.googleapis.com/chrome-for-testing-public/$version/linux64/chrome-linux64.zip"
sudo -n mkdir -m 755 "$root"
root_created=true
sudo -n install -d -m 700 "$root/staging"
sudo -n install -m 600 "$work/chrome.zip" "$root/staging/chrome.zip"
printf '%s  %s\n' "$archive_sha" "$root/staging/chrome.zip" | sudo -n sha256sum --check --status
sudo -n /bin/sh -c 'umask 0022 && exec /usr/bin/unzip -q "$1" -d "$2"' sh \
    "$root/staging/chrome.zip" "$root/staging"
sudo -n mv -T "$root/staging/chrome-linux64" "$root/chrome-$version"
printf '%s  %s\n' "$browser_sha" "$browser" | sha256sum --check --status
[[ -z "$(find "$root/chrome-$version" \( ! \( -type f -o -type d \) -o ! -uid 0 -o -perm /6022 \) -print)" &&
   -x "$browser" ]] || die 'Chrome tree is not immutable'
sudo -n apparmor_parser --add "$profile"
profile_loaded=true

sudo -n useradd --home-dir "$root/home" --create-home --shell /usr/sbin/nologin "$account"
account_created=true
uid="$(id -u "$account")"
gid="$(id -g "$account")"
sudo -n chmod 700 "$root/home"
[[ "$uid" -gt 0 ]] || die 'fixture account is root'
if sudo -n -u "$account" sudo -n -l >/dev/null 2>&1; then die 'fixture account has sudo access'; fi
if sudo -n -u "$account" test -w /var/run/docker.sock; then die 'fixture account can access Docker control'; fi

# No candidate receives checkout or Actions credentials. Protect the disposable
# hosted runner's home and command files before starting any candidate code.
[[ "$(realpath "$HOME")" == /home/runner &&
   "$(realpath "${RUNNER_TEMP:?expected runner private temp}")" == /home/runner/work/_temp ]] ||
    die 'unexpected private hosted runner directories'
chmod 700 "$HOME" "$RUNNER_TEMP"
for private in "$HOME" "$RUNNER_TEMP"; do
    if sudo -n -u "$account" test -x "$private"; then die 'fixture account can access runner private state'; fi
done

rustup toolchain install 1.96.0 --profile minimal
toolchain="$(dirname "$(dirname "$(rustup which --toolchain 1.96.0 cargo)")")"
sudo -n cp -a -- "$toolchain" "$root/rust"
sudo -n chown -R root:root "$root/rust"
sudo -n chmod -R go-w "$root/rust"
node_path="$(realpath "$(command -v node)")"
node_prefix="$(dirname "$(dirname "$node_path")")"
case "$node_prefix" in
    /opt/hostedtoolcache/node/24.*/x64) ;;
    *) die 'expected the hosted runner Node 24 toolchain' ;;
esac
sudo -n cp -a -- "$node_prefix" "$root/node"
sudo -n chown -R root:root "$root/node"
sudo -n chmod -R go-w "$root/node"
sudo -n install -m 644 "$observer" "$root/observe.py"
sudo -n install -m 755 "$uid_supervisor" "$root/uid-supervisor.sh"
sudo -n install -m 644 "$uid_client" "$root/uid-client.py"

mkdir "$work/source"
git archive --format=tar "$candidate" | tar -xf - -C "$work/source"
sudo -n chown -R "$uid:$gid" "$work/source"
sudo -n -u "$account" mkdir -m 700 "$root/home/tmp"

run_fixture() (
    cd "$work/source"
    timeout --kill-after=10s "$1" sudo -n /usr/bin/setpriv --reuid "$uid" --regid "$gid" \
        --clear-groups --no-new-privs --bounding-set=-all /usr/bin/env -i \
        PATH="$root/node/bin:$root/rust/bin:/usr/bin:/bin" HOME="$root/home" LANG=C.UTF-8 \
        CARGO_HOME="$root/home/cargo" CARGO_TARGET_DIR="$root/home/target" TMPDIR="$root/home/tmp" \
        NESSION_CHROME_FIXTURE_EXECUTABLE="$browser" NESSION_CHROME_FIXTURE_KIND="$fixture" \
        NESSION_CHROME_FIXTURE_LOG="$root/home/native-fixture.log" \
        NESSION_CHROME_TEST_CLI="$root/bin/nession" NESSION_CHROME_TEST_AGENT="$root/bin/nession-agent" \
        "${@:2}"
)
run_ordinary_fixture() {
    if ! run_fixture 3m bash scripts/ci/chrome-linux-runtime/run-fixture.sh > "$work/gate.log" 2>&1; then
        return 1
    fi
    # The outer protected Gate owns the execution verdict. Copy bounded
    # candidate output as the fixture UID only; observation is independent.
    for _ in {1..10}; do
        if ! pgrep -u "$uid" >/dev/null; then break; fi
        sleep 0.5
    done
    if pgrep -u "$uid" >/dev/null; then return 1; fi
    run_fixture 20s /usr/bin/test -f "$root/home/native-fixture.log" || return 1
    run_fixture 20s /usr/bin/test ! -L "$root/home/native-fixture.log" || return 1
    (ulimit -f 16384; run_fixture 20s /bin/cat "$root/home/native-fixture.log") > "$work/test.log"
}

wait_observer_ready() {
    for _ in {1..50}; do
        if [[ -f "$work/observer-ready" && ! -L "$work/observer-ready" ]]; then
            [[ "$(stat -c '%u:%a' "$work/observer-ready")" == 0:600 ]]
            return $?
        fi
        kill -0 "$observer_pid" 2>/dev/null || return 1
        sleep 0.1
    done
    return 1
}

if [[ "$fixture" == managed ]]; then
    if ! run_fixture 25m cargo test --locked -p nession-chrome --lib --no-run > "$work/build.log" 2>&1; then
        die 'exact candidate failed managed Chrome test build'
    fi
    if pgrep -u "$uid" >/dev/null; then die 'candidate build left a live process'; fi
    sudo -n /usr/bin/python3 -B "$root/observe.py" --mode managed --uid "$uid" --browser "$browser" \
        --fixture-root "$root/home/tmp" --seconds 120 --ready "$work/observer-ready" --output "$work/observations.json" &
    observer_pid="$!"
    wait_observer_ready || die 'trusted observer was not ready before managed fixture'
    if ! run_ordinary_fixture; then
        die 'real managed Chrome lifecycle Gate failed'
    fi
    wait "$observer_pid" || die 'trusted observer did not witness both managed sandboxed Chrome instances'
    observer_pid=
    grep -Fq 'test result: ok. 1 passed; 0 failed; 0 ignored;' "$work/test.log" || die 'missing executed managed test'
    grep -Fxq 'Chrome lifecycle verified: separate processes, pages and cookies; stop independent; persistent cookie restored; ephemeral profile removed' "$work/test.log" ||
        die 'missing complete managed lifecycle assertions'
    for _ in {1..10}; do
        if ! pgrep -u "$uid" >/dev/null; then break; fi
        sleep 0.5
    done
    if pgrep -u "$uid" >/dev/null; then die 'managed fixture left running processes'; fi
    observed="$(sudo -n cat "$work/observations.json")"
    log_sha="$(sha256sum "$work/test.log" | cut -d ' ' -f 1)"
    cleanup
    trap - EXIT
    (umask 077; set -C; jq -cn --arg candidate "$candidate" --arg policy "$policy" --arg browser "$browser_sha" \
        --arg run "$GITHUB_RUN_ID" --arg attempt "$GITHUB_RUN_ATTEMPT" --arg log "$log_sha" \
        --arg kernel "$(uname -r)" --argjson observed "$observed" --arg plan "$QUALITY_PLAN_DIGEST" \
        '{candidate:$candidate,policy:$policy,run:($run|tonumber),attempt:($attempt|tonumber),
          os:"linux",arch:"x86_64",kernel:$kernel,browser_sha256:$browser,log_sha256:$log,
          plan_digest:$plan,managed_fixture_executed:1,observation:$observed,teardown:true}' |
        sed 's/^/NESSION_CHROME_MANAGED_V1 /' > "$receipt_file")
    exit 0
fi

if ! run_fixture 30m cargo build --locked -p nession-agent -p nession-cli > "$work/build.log" 2>&1; then
    die 'exact candidate failed locked Agent/CLI build'
fi
if ! run_fixture 4m npm ci --prefix extensions/chrome --ignore-scripts > "$work/npm.log" 2>&1 ||
   ! run_fixture 2m npm --prefix extensions/chrome run build >> "$work/npm.log" 2>&1; then
    die 'exact candidate failed locked extension build'
fi
if pgrep -u "$uid" >/dev/null; then die 'candidate build left a live process'; fi
sudo -n install -d -m 755 "$root/bin"
for binary in nession nession-agent; do
    # Copy bytes as the fixture UID; the privileged installer never follows a
    # candidate-controlled path or symlink.
    if ! (ulimit -f 1048576; run_fixture 30s /usr/bin/cat "$root/home/target/debug/$binary") > "$work/$binary"; then
        die 'could not materialize bounded fixture binary'
    fi
    sudo -n install -m 755 "$work/$binary" "$root/bin/$binary"
done

sudo -n /usr/bin/python3 -B "$root/observe.py" --uid "$uid" --browser "$browser" \
    --agent "$root/bin/nession-agent" --host "$root/bin/nession" --fixture-root "$root/home/tmp" \
    --seconds 120 --ready "$work/observer-ready" --output "$work/observations.json" &
observer_pid="$!"
wait_observer_ready || die 'trusted observer was not ready before extension fixture'
if [[ "$route" == ordinary ]]; then
    if ! run_ordinary_fixture; then
        emit_failure_summary "$work/gate.log"
        die 'real extension/native-host/Agent Gate failed'
    fi
else
    if ! run_fixture 3m npm --prefix extensions/chrome run test:browser > "$work/test.log" 2>&1; then
        emit_failure_summary "$work/test.log"
        die 'real extension/native-host/Agent fixture failed'
    fi
fi
wait "$observer_pid" || die 'trusted observer did not witness both browsers, sandboxed renderers and native hosts'
observer_pid=
grep -Eq '^(#|ℹ) pass 1$' "$work/test.log" || die 'missing completed extension test'
grep -Eq '^(#|ℹ) fail 0$' "$work/test.log" || die 'extension test reported failure'
for _ in {1..10}; do
    if ! pgrep -u "$uid" >/dev/null; then break; fi
    sleep 0.5
done
if pgrep -u "$uid" >/dev/null; then die 'fixture account still owns processes after teardown'; fi

# A separate credential-free container runs the existing UID fixture at its
# original 1000/1001 identities without borrowing a hosted runner's actual UID.
# Candidate build code runs non-root; only the reviewed supervisor can change
# UIDs in the network-isolated execution container.
uid_image=rust:1.96.0-bookworm@sha256:5e2214abe154fe26e39f64488952e5c991eeed1d6d6da7cc8381ae83927f0cfc
# Rematerialize from the authenticated Git object. Neither the earlier
# candidate build nor the browser fixture can change this archive.
mkdir -m 755 "$work/uid-source"
git archive --format=tar "$candidate" | tar -xf - -C "$work/uid-source"
sudo -n install -d -m 755 -o 1000 -g 1000 "$work/uid-build"
if ! timeout --kill-after=15s 14m docker run --rm --cidfile "$work/uid-build.cid" \
    --cap-drop ALL --security-opt no-new-privileges --user 1000:1000 \
    --mount "type=bind,src=$work/uid-source,dst=/source,readonly" \
    --mount "type=bind,src=$work/uid-build,dst=/build" --workdir /source \
    --env HOME=/tmp --env CARGO_HOME=/build/cargo --env CARGO_TARGET_DIR=/build/target \
    "$uid_image" timeout --kill-after=10s 12m cargo build --locked -p nession-chrome-bridge \
    --example uid_probe > "$work/uid-build.log" 2>&1; then
    die 'exact candidate UID fixture build failed'
fi
if ! timeout --kill-after=10s 2m docker run --rm --cidfile "$work/uid-test.cid" \
    --network none --read-only --cap-drop ALL --cap-add SETUID --cap-add SETGID \
    --security-opt no-new-privileges --tmpfs /tmp:rw,nosuid,nodev,mode=1777 \
    --mount "type=bind,src=$work/uid-build,dst=/build,readonly" \
    --mount "type=bind,src=$root/uid-supervisor.sh,dst=/trusted-supervisor.sh,readonly" \
    --mount "type=bind,src=$root/uid-client.py,dst=/trusted-client.py,readonly" \
    "$uid_image" timeout --kill-after=5s 90s bash /trusted-supervisor.sh /build/target/debug/examples/uid_probe \
    > "$work/uid-test.log" 2>&1; then
    emit_failure_summary "$work/uid-test.log"
    die 'isolated Linux different-UID fixture failed'
fi
for cid_file in "$work/uid-build.cid" "$work/uid-test.cid"; do
    cid="$(cat "$cid_file")"
    [[ "$cid" =~ ^[a-f0-9]{64}$ ]] || die 'invalid disposable container identity'
    if docker container inspect "$cid" >/dev/null 2>&1; then die 'UID fixture container still exists'; fi
done
docker info >/dev/null || die 'cannot verify container teardown'
grep -Fxq 'Both isolated Linux UID boundary controls executed' "$work/uid-test.log" ||
    die 'missing completed UID controls'

observed="$(sudo -n cat "$work/observations.json")"
log_sha="$(sha256sum "$work/test.log" | cut -d ' ' -f 1)"
uid_log_sha="$(sha256sum "$work/uid-test.log" | cut -d ' ' -f 1)"
cleanup
trap - EXIT
(umask 077; set -C; jq -cn --arg candidate "$candidate" --arg policy "$policy" --arg browser "$browser_sha" \
    --arg run "$GITHUB_RUN_ID" --arg attempt "$GITHUB_RUN_ATTEMPT" --arg log "$log_sha" \
    --arg kernel "$(uname -r)" --argjson observed "$observed" --arg uid_log "$uid_log_sha" \
    --arg plan "$QUALITY_PLAN_DIGEST" \
    '{candidate:$candidate,policy:$policy,run:($run|tonumber),attempt:($attempt|tonumber),
      os:"linux",arch:"x86_64",kernel:$kernel,browser_sha256:$browser,log_sha256:$log,
      plan_digest:$plan,extension_fixture_executed:1,uid_fixture_executed:1,uid_log_sha256:$uid_log,
      observation:$observed,teardown:true}' |
    sed 's/^/NESSION_CHROME_EXTENSION_V1 /' > "$receipt_file")
