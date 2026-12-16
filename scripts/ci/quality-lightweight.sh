#!/usr/bin/env bash
# The host runs only this protected script. Each invocation creates an
# unprivileged container and a private checkout of the pinned source.
# Candidate code does not receive host command files, tokens or sockets.
#
# #5370: Duplicate heavy preflight workload subcommands (`prepare-workload`,
# `qualify-plan`, `qualify-workload`, `qualify-native-workload`) are retired.
# Only `prepare` and `execute` remain for `ci-quality.yml` lightweight Gate
# groups (`matrix.kind == 'group'`).
set -euo pipefail
image_file="${RUNNER_TEMP:?}/quality-lightweight-image"
sandbox() {
  docker run --entrypoint /bin/bash --rm --read-only --network none --cap-drop ALL --security-opt no-new-privileges \
    --user 65534:65534 --pids-limit 1024 --tmpfs /tmp:rw,exec,nosuid,nodev,mode=1777,size=3g "$@"
}
light_capabilities() {
  local cap
  for cap in ${REQUIRED_CAPABILITIES:?}; do
    case "$cap" in
      bash|curl|git|jq|linux|node|npm|python3) ;;
      *) return 1 ;;
    esac
  done
}

# Execute one lightweight Gate in a fresh sandbox.
# Transfer immutable objects and refs, without importing the host Git config.
execute_light_gate() (
  local repo="$1" source="$2" id="$3" control="${4:-}" image node_prefix job result=0
  local -a node_mount=() qualification_env=()
  [[ "$id" =~ ^[a-z0-9]+(-[a-z0-9]+)*$ && "$source" =~ ^[a-f0-9]{40}$ ]]
  light_capabilities
  if [[ -n "$control" ]]; then qualification_env=(--env CI=true); fi
  image="$(cat "$image_file")"
  [[ "$image" =~ ^sha256:[a-f0-9]{64}$ ]]
  case " $REQUIRED_CAPABILITIES " in
    *' node '*|*' npm '*)
      node_prefix="$(cd "$(dirname "$(command -v node)")/.." && pwd -P)"
      node_mount=(--mount "type=bind,source=$node_prefix,target=/opt/node,readonly") ;;
  esac
  job="$(mktemp -d "$RUNNER_TEMP/quality-gate.XXXXXX")"
  trap 'rm -rf "$job"' EXIT
  git -C "$repo" for-each-ref --format='update %(refname) %(objectname)' > "$job/source-refs"
  chmod 0444 "$job/source-refs"
  sandbox --init --log-driver none \
    --mount "type=bind,source=$repo/.git/objects,target=/objects,readonly" \
    --mount "type=bind,source=$job/source-refs,target=/source-refs,readonly" \
    "${node_mount[@]}" "${qualification_env[@]}" --env HOME=/tmp/home --env PATH=/opt/node/bin:/usr/bin:/bin \
    "$image" -ceuo pipefail '
      mkdir -p "$HOME"
      git init -q --template= /tmp/repo
      cd /tmp/repo
      printf "/objects\n" > .git/objects/info/alternates
      git update-ref --stdin < /source-refs
      if [[ -n "$4" ]]; then git update-ref refs/remotes/origin/main "$4"; fi
      git checkout --quiet --force --detach "$1"
      test "$(git rev-parse HEAD)" = "$1"
      for cap in $3; do
        case "$cap" in linux) test "$(uname -s)" = Linux ;; *) command -v "$cap" >/dev/null ;; esac
      done
      exec ./gates/run "$2"
    ' bash "$source" "$id" "$REQUIRED_CAPABILITIES" "$control" >"$job/execute.log" 2>&1 || result=$?
  local marker
  marker="$(openssl rand -hex 24)"
  printf '::stop-commands::%s\n' "$marker"
  tail -c 65536 "$job/execute.log"
  printf '\n::%s::\n' "$marker"
  exit "$result"
)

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
    job="$(mktemp -d "$RUNNER_TEMP/quality-prepare.XXXXXX")"
    log="$job/build.log"
    trap 'rm -rf "$context" "$job"' EXIT
    # Publish an image ID only after a successful build. A failed preparation
    # must never leave a stale receipt that a later step could execute.
    rm -f "$image_file"
    result=0
    docker build --iidfile "$job/image-id" --build-arg "PACKAGES=$packages" \
      -f - "$context" >"$log" 2>&1 <<'DOCKERFILE' || result=$?
FROM ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391
ARG PACKAGES
RUN apt-get -o Acquire::Retries=3 update && DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=3 install -y --no-install-recommends $PACKAGES && rm -rf /var/lib/apt/lists/*
DOCKERFILE
    if ((result != 0)); then
      # Docker's quiet output drops the apt diagnostic. Keep the build log
      # private and emit a fixed byte-bounded final excerpt with Actions
      # command parsing disabled; the original build status stays authoritative.
      marker="$(openssl rand -hex 24)"
      printf '::stop-commands::%s\n' "$marker"
      tail -c 65536 "$log"
      printf '\n::%s::\n' "$marker"
      exit "$result"
    fi
    image="$(cat "$job/image-id")"
    [[ "$image" =~ ^sha256:[a-f0-9]{64}$ ]]
    printf '%s\n' "$image" > "$image_file"
    ;;
  execute)
    execute_light_gate "$GITHUB_WORKSPACE/source" "${EXACT_HEAD:?}" "${2:?Gate ID required}"
    ;;
  *)
    echo "usage: $0 {prepare|execute}" >&2
    exit 2
    ;;
esac
