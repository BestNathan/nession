#!/usr/bin/env bash
# The host runs only this protected script. Each Gate gets a new unprivileged
# container, a private writable checkout of the pinned source, and no host
# command files, token, socket, writable cache or network.
set -euo pipefail
image_file="${RUNNER_TEMP:?}/quality-lightweight-image"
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
    docker run --entrypoint /bin/bash --rm --read-only --network none --cap-drop ALL --security-opt no-new-privileges \
      --user 65534:65534 --pids-limit 1024 --tmpfs /tmp:rw,exec,nosuid,nodev,mode=1777,size=3g \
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
  *) echo 'usage: quality-lightweight.sh prepare | execute GATE_ID' >&2; exit 2 ;;
esac
