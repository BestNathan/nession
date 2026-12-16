#!/usr/bin/env bash
set -euo pipefail
mkdir -m 777 /tmp/uid-proof
as_user() {
  local uid="$1" limit="$2"
  shift 2
  timeout --kill-after=3s "$limit" setpriv --reuid="$uid" --regid="$uid" --clear-groups "$@"
}
as_user 1000 12m env CARGO_HOME=/tmp/uid-proof/cargo CARGO_TARGET_DIR=/tmp/uid-proof/target \
  cargo build --locked -p nession-chrome-bridge --example uid_probe
binary=/tmp/uid-proof/target/debug/examples/uid_probe
for policy in filesystem kernel-peer; do
  socket_dir="/tmp/uid-proof/$policy"
  as_user 1000 30s "$binary" server "$socket_dir" "$policy" &
  server_pid=$!
  for _ in {1..100}; do [[ ! -f "$socket_dir.ready" ]] || break; sleep .05; done
  test -f "$socket_dir.ready"
  as_user 1000 6s "$binary" same "$socket_dir"
  as_user 1001 6s "$binary" "$policy" "$socket_dir"
  touch "$socket_dir.done"
  wait "$server_pid"
done
