#!/usr/bin/env bash
# Owner: #1616. Ubuntu GitHub-hosted job-scoped GOST/WSS tunnel lifecycle.
# This never touches pods, sessions, tmux, deployments or unowned IP aliases.
set -euo pipefail

API_ALIAS=192.168.2.162
API_PORT=6443
GOST_BIN="${RUNNER_TEMP:-/tmp}/gost"
LISTENER="tcp://${API_ALIAS}:${API_PORT}/${API_ALIAS}:${API_PORT}"

fail() { echo "::error::deploy-identity tunnel: $*" >&2; return 1; }
ticks() {
  local pid="$1"
  [[ "$pid" =~ ^[1-9][0-9]*$ && -r "/proc/$pid/stat" ]] || return 1
  awk '{print $22}' "/proc/$pid/stat"
}
owned_process() {
  local pid="$1" born="$2" expected_exe="$3" argument="$4" current
  [[ "$pid" =~ ^[1-9][0-9]*$ && "$born" =~ ^[1-9][0-9]*$ ]] || return 1
  [[ -e "/proc/$pid/exe" && -r "/proc/$pid/cmdline" ]] || return 1
  [[ "$(readlink -f "/proc/$pid/exe")" == "$(readlink -f "$expected_exe")" ]] || return 1
  current="$(ticks "$pid")" || return 1
  [[ "$born" == "$current" ]] || return 1
  tr '\0' ' ' < "/proc/$pid/cmdline" | grep -Fq -- "$argument"
}
stop_owned_pid() {
  local file="$1" exe="$2" argument="$3" pid born extra i
  [[ -f "$file" ]] || return 0
  if ! read -r pid born extra < "$file" || [[ -n "${extra:-}" ]] ||
     [[ ! "$pid" =~ ^[1-9][0-9]*$ || ! "$born" =~ ^[1-9][0-9]*$ ]]; then
    rm -f -- "$file"
    fail 'malformed owned PID marker (no process killed)'
    return 1
  fi
  if owned_process "$pid" "$born" "$exe" "$argument"; then
    kill -TERM "$pid" 2>/dev/null || true
    for i in {1..20}; do
      owned_process "$pid" "$born" "$exe" "$argument" || break
      sleep 0.1
    done
    if owned_process "$pid" "$born" "$exe" "$argument"; then
      kill -KILL "$pid" 2>/dev/null || true
      sleep 0.1
    fi
    if owned_process "$pid" "$born" "$exe" "$argument"; then
      rm -f -- "$file"
      fail 'owned tunnel process survived bounded termination'
      return 1
    fi
  fi
  rm -f -- "$file"
}
alias_present() {
  local observed
  observed="$(sudo ip -o -4 addr show dev lo)" || return 2
  grep -Eq 'inet[[:space:]]+192[.]168[.]2[.]162/32([[:space:]]|$)' <<< "$observed"
}
cleanup_alias() {
  local marker="$RUNNER_TEMP/gost-ci-alias-owned"
  # An alias that predated this job must never be removed.
  [[ -f "$marker" ]] || return 0
  local inspect_status=0
  if alias_present; then
    sudo ip addr del "$API_ALIAS/32" dev lo ||
      { fail 'could not remove job-owned loopback alias'; return 1; }
  else
    inspect_status=$?
    if (( inspect_status != 1 )); then
      fail 'could not inspect job-owned loopback alias; preserving marker'
      return 1
    fi
  fi
  rm -f -- "$marker"
}
cleanup() {
  local state=0
  stop_owned_pid "$RUNNER_TEMP/gost-ci.pid" "$GOST_BIN" "$LISTENER" || state=1
  cleanup_alias || state=1
  # Remove only known job-owned files. Do not clean arbitrary host processes,
  # sockets, tmux, user workloads or entire runner temporary directories.
  rm -f -- "$RUNNER_TEMP/nession-ci-kubeconfig" \
    "$RUNNER_TEMP/gost-ci.log" "$RUNNER_TEMP/deployments.json" \
    "$RUNNER_TEMP/pods.json" "$RUNNER_TEMP/events.json" \
    "$RUNNER_TEMP/staging-rollout-status.txt" \
    "$RUNNER_TEMP/overlay.yaml" \
    "$RUNNER_TEMP/cluster-context" "$RUNNER_TEMP/gitops-revision" \
    "$RUNNER_TEMP/deployment-attestation.json" \
    "$RUNNER_TEMP/deployment-attestation.json.remote.tmp" \
    "$RUNNER_TEMP/deployment-attempt.stdout" \
    "$RUNNER_TEMP/deployment-attempt.stderr" \
    "$RUNNER_TEMP/gost" "$RUNNER_TEMP/gost.tgz"
  rm -rf -- "$RUNNER_TEMP/provenance"
  ((state == 0)) || return 1
  echo 'DEPLOY_IDENTITY_CLEANUP_V1 status=success owned_pid=stopped alias=removed scope=job'
}
start() {
  [[ -n "${GOST_RELAY_URL:-}" && -x "$GOST_BIN" ]] ||
    { fail 'trusted relay or GOST executable unavailable'; return 1; }
  [[ ! -e "$RUNNER_TEMP/gost-ci.pid" && ! -e "$RUNNER_TEMP/gost-ci-alias-owned" ]] ||
    { fail 'stale job-owned network state exists; cleanup required'; return 1; }
  local inspect_status=0
  if alias_present; then
    fail 'API alias already exists; refusing to borrow or remove unowned state'
    return 1
  else
    inspect_status=$?
    if (( inspect_status != 1 )); then
      fail 'cannot verify that API alias is unowned; refusing to create tunnel'
      return 1
    fi
  fi
  sudo ip addr add "$API_ALIAS/32" dev lo
  : > "$RUNNER_TEMP/gost-ci-alias-owned"
  # Port 6443 is unprivileged; no sudo wrapper or daemonization between
  # the tracked shell child PID and the GOST binary.
  nohup "$GOST_BIN" -L "$LISTENER" -F "$GOST_RELAY_URL" \
    > "$RUNNER_TEMP/gost-ci.log" 2>&1 &
  local pid="$!" born="" i
  for i in {1..10}; do
    born="$(ticks "$pid" || true)"
    [[ "$born" =~ ^[1-9][0-9]*$ ]] && break
    sleep 0.1
  done
  [[ "$born" =~ ^[1-9][0-9]*$ ]] ||
    { fail 'could not pin the owned GOST process identity'; return 1; }
  printf '%s %s\n' "$pid" "$born" > "$RUNNER_TEMP/gost-ci.pid"
  for i in {1..15}; do
    if curl -ksS --max-time 2 --output /dev/null \
      "https://${API_ALIAS}:${API_PORT}/healthz" 2>/dev/null; then
      # A pre-existing server or a detached child must not satisfy a healthy
      # local socket after the specific process we own has exited.
      owned_process "$pid" "$born" "$GOST_BIN" "$LISTENER" ||
        { fail 'tunnel readiness does not belong to the tracked GOST process'; return 1; }
      # This probes only loopback, never an unauthorized private LAN target.
      if timeout 2 bash -c 'exec 3<>/dev/tcp/127.0.0.1/6443' \
          >/dev/null 2>&1; then
        fail 'listener accepts an unallowlisted local destination'
        return 1
      fi
      echo 'DEPLOY_IDENTITY_TUNNEL_V1 status=ready endpoint=api-only off_alias=denied'
      return 0
    fi
    sleep 2
  done
  fail 'approved Kubernetes API tunnel unavailable (relay log suppressed)'
}

# Run the cleanup trap while its private directory and child PIDs are in scope.
self_test() (
  local temp owned unrelated stubborn exe born
  temp="$(mktemp -d)"
  RUNNER_TEMP="$temp"
  trap 'kill "${owned:-}" "${unrelated:-}" "${stubborn:-}" 2>/dev/null || true; rm -rf -- "$temp"' EXIT
  exe="$(readlink -f "$(command -v sleep)")"
  # A forked child can still identify as bash until it execs sleep.
  fixture_birth() {
    local pid="$1" birth attempt
    for attempt in {1..100}; do
      birth="$(ticks "$pid")" || break
      if owned_process "$pid" "$birth" "$exe" 'sleep 20'; then
        printf '%s\n' "$birth"
        return 0
      fi
      sleep 0.02
    done
    fail 'fixture child did not reach its expected process identity'
  }
  sleep 20 & owned=$!
  sleep 20 & unrelated=$!
  born="$(fixture_birth "$owned")"
  printf '%s %s\n' "$owned" "$born" > "$temp/gost-ci.pid"
  owned_process "$owned" "$born" "$exe" 'sleep 20'
  # A copied marker with the wrong process birth time must not kill anything.
  printf '%s %s\n' "$unrelated" "$(( $(ticks "$unrelated") + 1 ))" > "$temp/forged.pid"
  stop_owned_pid "$temp/forged.pid" "$exe" 'sleep 20'
  kill -0 "$unrelated"
  stop_owned_pid "$temp/gost-ci.pid" "$exe" 'sleep 20'
  ! owned_process "$owned" "$born" "$exe" 'sleep 20'
  stop_owned_pid "$temp/gost-ci.pid" "$exe" 'sleep 20' # idempotent
  kill -0 "$unrelated" # never touch unowned processes
  # Simulate a timed-out child ignoring TERM; enforce bounded KILL fallback.
  bash -c 'trap "" TERM; exec sleep 20' & stubborn=$!
  born="$(fixture_birth "$stubborn")"
  printf '%s %s\n' "$stubborn" "$born" > "$temp/stubborn.pid"
  stop_owned_pid "$temp/stubborn.pid" "$exe" 'sleep 20'
  ! owned_process "$stubborn" "$(ticks "$stubborn" || echo 0)" "$exe" 'sleep 20'
  kill -0 "$unrelated"
  printf '%s' 'malformed' > "$temp/gost-ci.pid"
  if stop_owned_pid "$temp/gost-ci.pid" "$exe" 'sleep 20' 2>/dev/null; then
    fail 'forged PID marker must fail closed'; return 1
  fi
  kill -0 "$unrelated"
  # Stub privileged ip to prove ownership-marker-scoped cleanup.
  local fake_alias=1 deletes=0 additions=0 fake_error=0
  sudo() {
    if [[ "$*" == 'ip -o -4 addr show dev lo' ]]; then
      (( fake_error == 0 )) || return 1
      ((fake_alias)) && echo '1: lo inet 192.168.2.162/32 scope host lo'
    elif [[ "$*" == 'ip addr del 192.168.2.162/32 dev lo' ]]; then
      ((deletes+=1)); fake_alias=0
    elif [[ "$*" == 'ip addr add 192.168.2.162/32 dev lo' ]]; then
      ((additions+=1)); fake_alias=1
    else
      fail 'unexpected privileged self-test command'
    fi
  }
  cleanup_alias # no marker, must not remove a pre-existing alias
  [[ "$deletes" == 0 ]]
  : > "$temp/gost-ci-alias-owned"
  cleanup_alias
  cleanup_alias
  [[ "$deletes" == 1 && ! -e "$temp/gost-ci-alias-owned" ]]
  : > "$temp/nession-ci-kubeconfig"
  : > "$temp/gost"
  : > "$temp/gost.tgz"
  : > "$temp/deployment-attempt.stdout"
  : > "$temp/deployment-attempt.stderr"
  : > "$temp/foreign-owned-file"
  cleanup
  [[ ! -e "$temp/nession-ci-kubeconfig" && ! -e "$temp/gost" &&
     ! -e "$temp/gost.tgz" && ! -e "$temp/deployment-attempt.stdout" &&
     ! -e "$temp/deployment-attempt.stderr" && -e "$temp/foreign-owned-file" ]]
  kill -0 "$unrelated"
  # Failure to inspect the current alias must not lead to borrowing/removing it.
  GOST_BIN="$exe"
  GOST_RELAY_URL='fixture-only'
  fake_alias=0
  fake_error=1
  if start >/dev/null 2>&1; then
    fail 'startup must reject an uninspectable alias'; return 1
  fi
  [[ "$additions" == 0 && ! -e "$temp/gost-ci-alias-owned" &&
    ! -e "$temp/gost-ci.pid" ]]
  fake_error=0
  kill "$unrelated" 2>/dev/null || true
  echo 'Deploy / Identity tunnel: live child TERM/KILL timeout, forged/replayed PID, fail-closed alias inspection, owned cleanup and idempotency passed'
)

[[ "${1:-}" == 'self-test' ]] || [[ -n "${RUNNER_TEMP:-}" ]] ||
  { fail 'RUNNER_TEMP is required'; exit 1; }
case "${1:-}" in
  start)
    # This process owns only startup; the workflow's always() cleanup owns
    # shutdown across subsequent Actions steps. Failed/signal-interrupted
    # startup must also self-clean, even before later Actions steps can run.
    trap 'cleanup' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM HUP
    start
    trap - EXIT INT TERM HUP
    ;;
  cleanup) cleanup ;;
  self-test) self_test ;;
  *) fail 'usage: deploy-identity-tunnel.sh <start|cleanup|self-test>'; exit 1 ;;
esac
