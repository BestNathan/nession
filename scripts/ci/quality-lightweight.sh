#!/usr/bin/env bash
# The host runs only this protected script. Each Gate gets a new unprivileged
# container, a private writable checkout of the pinned source, and no host
# command files, token, socket, writable cache or network.
set -euo pipefail
image_file="${RUNNER_TEMP:?}/quality-lightweight-image"
sandbox() {
  docker run --entrypoint /bin/bash --rm --read-only --network none --cap-drop ALL --security-opt no-new-privileges \
    --user 65534:65534 --pids-limit 1024 --tmpfs /tmp:rw,exec,nosuid,nodev,mode=1777,size=3g "$@"
}
case "${1:-}" in
  prepare)
    packages='git ca-certificates diffutils findutils grep sed gawk tar gzip'
    for cap in ${REQUIRED_CAPABILITIES:?}; do
      case "$cap" in
        curl|jq|python3) packages+=" $cap" ;;
        bash|git|linux|node|npm) ;;
        *) echo "unsupported lightweight capability: $cap" >&2; exit 2 ;;
      esac
    done
    # Git is also required to materialize the exact source and its history.
    # The builder has an empty context and sees no candidate files.
    context="$(mktemp -d "$RUNNER_TEMP/quality-image.XXXXXX")"
    trap 'rmdir "$context"' EXIT
    docker build --quiet --iidfile "$image_file" --build-arg "PACKAGES=$packages" -f - "$context" <<'DOCKERFILE'
FROM ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391
ARG PACKAGES
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends $PACKAGES && rm -rf /var/lib/apt/lists/*
DOCKERFILE
    ;;
  execute)
    id="${2:?Gate ID required}"
    [[ "$id" =~ ^[a-z0-9]+(-[a-z0-9]+)*$ && "${EXACT_HEAD:?}" =~ ^[a-f0-9]{40}$ ]]
    image="$(cat "$image_file")"
    [[ "$image" =~ ^sha256:[a-f0-9]{64}$ ]]
    node_mount=()
    case " ${REQUIRED_CAPABILITIES:?} " in
      *' node '*|*' npm '*)
        node_prefix="$(cd "$(dirname "$(command -v node)")/.." && pwd -P)"
        node_mount=(--mount "type=bind,source=$node_prefix,target=/opt/node,readonly") ;;
    esac
    # Never expose Docker's stdout stream directly as an Actions command
    # channel. Store diagnostics on the host and neutralize command lines.
    log="$(mktemp "$RUNNER_TEMP/quality-gate.XXXXXX")"
    trap 'rm -f "$log"' EXIT
    result=0
    sandbox \
      --mount "type=bind,source=$GITHUB_WORKSPACE/source,target=/source,readonly" \
      "${node_mount[@]}" --env HOME=/tmp/home --env PATH=/opt/node/bin:/usr/bin:/bin \
      "$image" -ceuo pipefail '
        mkdir -p "$HOME"
        mkdir -p /tmp/repo/.git/objects/info
        # Preserve every fetched ref, including origin/main and convergence
        # parents. Only immutable objects are shared with the source checkout.
        (cd /source/.git && tar --exclude=./objects --exclude=./index -cf - .) |
          (cd /tmp/repo/.git && tar -xf -)
        printf "/source/.git/objects\n" > /tmp/repo/.git/objects/info/alternates
        cd /tmp/repo
        git checkout --quiet --force --detach "$1"
        test "$(git rev-parse HEAD)" = "$1"
        for cap in $3; do
          case "$cap" in linux) test "$(uname -s)" = Linux ;; *) command -v "$cap" >/dev/null ;; esac
        done
        exec ./gates/run "$2"
      ' bash "$EXACT_HEAD" "$id" "$REQUIRED_CAPABILITIES" >"$log" 2>&1 || result=$?
    # Use a random runner command suppression marker outside candidate scope.
    marker="$(openssl rand -hex 24)"
    printf '::stop-commands::%s\n' "$marker"
    cat "$log"
    printf '\n::%s::\n' "$marker"
    exit "$result"
    ;;
  qualify-plan)
    for sha in "${CANDIDATE:?}" "${EXERCISE_BASE:?}" "${EXERCISE_SOURCE:?}"; do
      [[ "$sha" =~ ^[a-f0-9]{40}$ ]]
    done
    image="$(cat "$image_file")"
    [[ "$image" =~ ^sha256:[a-f0-9]{64}$ ]]
    node_prefix="$(cd "$(dirname "$(command -v node)")/.." && pwd -P)"
    capture="$(mktemp -d "$RUNNER_TEMP/quality-planner.XXXXXX")"
    container="${capture##*/}"
    trap 'docker rm -f "$container" >/dev/null 2>&1 || true; rm -rf "$capture"' EXIT
    export -f sandbox
    # Treat the bounded stdout as data, outside the Actions command channel.
    timeout 120 bash -c 'sandbox "$@"' bash --name "$container" --memory 1g --log-driver none \
      --mount "type=bind,source=$GITHUB_WORKSPACE/objects/.git/objects,target=/objects,readonly" \
      --mount "type=bind,source=$node_prefix,target=/opt/node,readonly" \
      --env HOME=/tmp/home --env PATH=/opt/node/bin:/usr/bin:/bin "$image" -ceuo pipefail '
        mkdir -p "$HOME"
        policy="$1" base="$2" source="$3"
        for role in policy source; do
          git init -q "/tmp/$role"
          printf "/objects\n" > "/tmp/$role/.git/objects/info/alternates"
          git -C "/tmp/$role" -c core.hooksPath=/dev/null checkout -q --detach "${!role}"
        done
        cd /tmp/policy
        export QUALITY_SCOPE="{\"policy\":\"$policy\",\"base\":\"$base\",\"head\":\"$source\"}"
        export GITHUB_REPOSITORY="$4" GITHUB_EVENT_NAME=pull_request
        export GITHUB_RUN_ID="$5" GITHUB_RUN_ATTEMPT="$6" GITHUB_OUTPUT=/tmp/scope-outputs
        node scripts/ci/quality-plan.mjs /tmp/source /tmp/candidate-plan.json >/tmp/planner-log 2>&1
        node --input-type=module -e "import fs from \"node:fs\"; console.log(JSON.stringify({
          plan: JSON.parse(fs.readFileSync(\"/tmp/candidate-plan.json\",\"utf8\")),
          outputs:fs.readFileSync(\"/tmp/scope-outputs\",\"utf8\")
        }))"
      ' bash "$CANDIDATE" "$EXERCISE_BASE" "$EXERCISE_SOURCE" "$GITHUB_REPOSITORY" "$GITHUB_RUN_ID" "$GITHUB_RUN_ATTEMPT" \
      2>/dev/null | head -c 4194305 > "$capture/observation.json" || {
        echo 'isolated candidate planner failed' >&2
        exit 1
      }
    test "$(wc -c < "$capture/observation.json")" -le 4194304
    mv "$capture/observation.json" "${2:?observation output required}"
    ;;
  *) echo 'usage: quality-lightweight.sh prepare | execute GATE_ID | qualify-plan OUTPUT' >&2; exit 2 ;;
esac
