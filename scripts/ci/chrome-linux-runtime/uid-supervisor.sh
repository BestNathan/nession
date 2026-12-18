#!/usr/bin/env bash
# Trusted supervisor; the exact candidate example always executes after a UID drop.
set -euo pipefail
if [[ "${1:-}" == --assert-unprivileged ]]; then
    uid="$2"
    shift 2
    [[ "$(id -u)" == "$uid" && "$uid" != 0 ]]
    awk '/^Cap(Inh|Prm|Eff):/ { if ($2 !~ /^0+$/) exit 1; seen++ }
         /^NoNewPrivs:/ { if ($2 != 1) exit 1; seen++ }
         END { if (seen != 4) exit 1 }' /proc/self/status
    exec "$@"
fi
[[ "$(id -u)" == 0 && "$#" == 1 && "$1" == /build/target/debug/examples/uid_probe ]] || exit 1
binary="$1"
mkdir -m 777 /tmp/uid-proof
as_user() {
    local uid="$1" limit="$2"
    shift 2
    timeout --kill-after=3s "$limit" setpriv --reuid="$uid" --regid="$uid" --clear-groups \
        --no-new-privs /usr/bin/bash "$0" --assert-unprivileged "$uid" "$@"
}
for policy in filesystem kernel-peer; do
    socket_dir="/tmp/uid-proof/$policy"
    as_user 1000 30s "$binary" server "$socket_dir" "$policy" &
    server_pid=$!
    for _ in {1..100}; do
        if [[ -f "$socket_dir.ready" ]]; then break; fi
        sleep 0.05
    done
    test -f "$socket_dir.ready"
    as_user 1000 6s /usr/bin/python3 -B /trusted-client.py same "$socket_dir"
    as_user 1001 6s /usr/bin/python3 -B /trusted-client.py "$policy" "$socket_dir"
    as_user 1000 3s /usr/bin/touch "$socket_dir.done"
    wait "$server_pid"
done
printf '%s\n' 'Both isolated Linux UID boundary controls executed'
