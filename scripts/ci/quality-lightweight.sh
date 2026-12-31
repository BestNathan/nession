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
source_root="${RUNNER_TEMP:?}/quality-lightweight-source"
dockerfile_content='FROM ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391
ARG PACKAGES
RUN apt-get -o Acquire::Retries=3 update && DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=3 install -y --no-install-recommends $PACKAGES && rm -rf /var/lib/apt/lists/*'

sandbox() {
  docker run --entrypoint /bin/bash --rm --read-only --network none --cap-drop ALL --security-opt no-new-privileges \
    --user 65534:65534 --pids-limit 1024 --tmpfs /tmp:rw,exec,nosuid,nodev,mode=1777,size=3g "$@"
}
emit_bounded_log() {
  local log="$1" marker
  marker="$(openssl rand -hex 24)"
  printf '::stop-commands::%s\n' "$marker"
  tail -c 65536 "$log"
  printf '\n::%s::\n' "$marker"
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
canonical_packages() {
  local cap extra=''
  for cap in ${REQUIRED_CAPABILITIES:?}; do
    case "$cap" in
      curl|jq|python3) extra+="$cap"$'\n' ;;
      bash|git|linux|node|npm) ;;
      *) echo "unsupported lightweight capability: $cap" >&2; return 2 ;;
    esac
  done
  local packages='git ca-certificates diffutils findutils grep sed gawk tar gzip'
  if [[ -n "$extra" ]]; then
    local sorted
    sorted="$(printf '%s' "$extra" | sort -u | tr '\n' ' ')"
    sorted="${sorted% }"
    packages+=" $sorted"
  fi
  printf '%s' "$packages"
}
compute_image_key() {
  local packages="$1"
  printf '%s\nPACKAGES=%s\n' "$dockerfile_content" "$packages" | openssl dgst -sha256 | awk '{print $NF}' | cut -c1-24
}

# Materialize one verified exact-SHA read-only source checkout per group job.
# Creating /stage/repo inside the 65534:65534 sandbox guarantees ownership matches
# execution containers without relying on host Git safe.directory config.
materialize_source() (
  local repo="$1" source="$2" control="${3:-}" key image job stage result=0
  [[ "$source" =~ ^[a-f0-9]{40}$ ]]
  key="${source}${control:+-$control}"
  if [[ -f "$source_root/head" && "$(cat "$source_root/head")" == "$key" && -d "$source_root/work/repo/.git" ]]; then
    return 0
  fi
  image="$(cat "$image_file")"
  [[ "$image" =~ ^sha256:[a-f0-9]{64}$ ]]
  rm -f "$source_root/head"
  job="$(mktemp -d "$RUNNER_TEMP/quality-materialize.XXXXXX")"
  trap 'rm -rf "$job"' EXIT
  stage="$job/work"
  mkdir -p "$stage"
  chmod 0777 "$stage"
  git -C "$repo" for-each-ref --format='update %(refname) %(objectname)' > "$job/source-refs"
  chmod 0444 "$job/source-refs"
  sandbox --init --log-driver none \
    --mount "type=bind,source=$repo/.git/objects,target=/objects,readonly" \
    --mount "type=bind,source=$job/source-refs,target=/source-refs,readonly" \
    --mount "type=bind,source=$stage,target=/stage" \
    --env HOME=/tmp/home --env PATH=/usr/bin:/bin \
    "$image" -ceuo pipefail '
      mkdir -p "$HOME" /stage/repo
      git init -q --template= /stage/repo
      cd /stage/repo
      printf "/objects\n" > .git/objects/info/alternates
      git update-ref --stdin < /source-refs
      if [[ -n "$2" ]]; then git update-ref refs/remotes/origin/main "$2"; fi
      git checkout --quiet --force --detach "$1"
      test "$(git rev-parse HEAD)" = "$1"
    ' bash "$source" "$control" >"$job/materialize.log" 2>&1 || result=$?
  if ((result != 0)); then
    emit_bounded_log "$job/materialize.log"
    exit "$result"
  fi
  chmod 0755 "$stage"
  mkdir -p "$source_root"
  rm -rf "$source_root/work"
  mv "$stage" "$source_root/work"
  printf '%s\n' "$key" > "$source_root/head"
)

# Execute one lightweight Gate in a fresh sandbox mounting the single verified
# exact-SHA checkout read-only.
execute_light_gate() (
  local repo="$1" source="$2" id="$3" control="${4:-}" key image node_prefix job result=0
  local -a node_mount=() qualification_env=()
  [[ "$id" =~ ^[a-z0-9]+(-[a-z0-9]+)*$ && "$source" =~ ^[a-f0-9]{40}$ ]]
  light_capabilities
  if [[ -n "$control" ]]; then qualification_env=(--env CI=true); fi
  image="$(cat "$image_file")"
  [[ "$image" =~ ^sha256:[a-f0-9]{64}$ ]]
  materialize_source "$repo" "$source" "$control"
  key="${source}${control:+-$control}"
  [[ -f "$source_root/head" && "$(cat "$source_root/head")" == "$key" && -d "$source_root/work/repo" ]]
  case " $REQUIRED_CAPABILITIES " in
    *' node '*|*' npm '*)
      node_prefix="$(cd "$(dirname "$(command -v node)")/.." && pwd -P)"
      node_mount=(--mount "type=bind,source=$node_prefix,target=/opt/node,readonly") ;;
  esac
  job="$(mktemp -d "$RUNNER_TEMP/quality-gate.XXXXXX")"
  trap 'rm -rf "$job"' EXIT
  sandbox --init --log-driver none \
    --mount "type=bind,source=$repo/.git/objects,target=/objects,readonly" \
    --mount "type=bind,source=$source_root/work/repo,target=/workspace,readonly" \
    "${node_mount[@]}" "${qualification_env[@]}" \
    --env GIT_OPTIONAL_LOCKS=0 --env HOME=/tmp/home --env PATH=/opt/node/bin:/usr/bin:/bin \
    "$image" -ceuo pipefail '
      mkdir -p "$HOME"
      cd /workspace
      test "$(git rev-parse HEAD)" = "$1"
      for cap in $3; do
        case "$cap" in linux) test "$(uname -s)" = Linux ;; *) command -v "$cap" >/dev/null ;; esac
      done
      exec ./gates/run "$2"
    ' bash "$source" "$id" "$REQUIRED_CAPABILITIES" "$control" >"$job/execute.log" 2>&1 || result=$?
  emit_bounded_log "$job/execute.log"
  exit "$result"
)

case "${1:-}" in
  prepare)
    packages="$(canonical_packages)"
    image_key="$(compute_image_key "$packages")"
    image_tag="quality-lightweight:${image_key}"
    cache_dir="${QUALITY_LIGHTWEIGHT_IMAGE_CACHE:-}"
    # Git is also required to materialize the exact source and its history.
    # The builder has an empty context and sees no candidate files.
    context="$(mktemp -d "$RUNNER_TEMP/quality-image.XXXXXX")"
    job="$(mktemp -d "$RUNNER_TEMP/quality-prepare.XXXXXX")"
    log="$job/build.log"
    trap 'rm -rf "$context" "$job"' EXIT
    # Publish an image ID only after a successful build or verified cache hit.
    # A failed preparation must never leave a stale receipt.
    rm -f "$image_file"
    image=""
    if [[ -n "$cache_dir" ]]; then
      cached_id="$(docker image inspect --format '{{.Id}}' "$image_tag" 2>/dev/null || true)"
      if [[ "$cached_id" =~ ^sha256:[a-f0-9]{64}$ ]]; then
        image="$cached_id"
      elif [[ -f "$cache_dir/image-${image_key}.tar.gz" && -f "$cache_dir/image-${image_key}.id" ]]; then
        expected_id="$(cat "$cache_dir/image-${image_key}.id")"
        if [[ "$expected_id" =~ ^sha256:[a-f0-9]{64}$ ]] && \
           gzip -t "$cache_dir/image-${image_key}.tar.gz" >/dev/null 2>&1 && \
           gzip -dc "$cache_dir/image-${image_key}.tar.gz" 2>/dev/null | docker load >/dev/null 2>&1; then
          loaded_id="$(docker image inspect --format '{{.Id}}' "$image_tag" 2>/dev/null || true)"
          if [[ "$loaded_id" == "$expected_id" ]]; then
            image="$loaded_id"
          fi
        fi
      fi
    fi
    if [[ -z "$image" ]]; then
      result=0
      printf '%s\n' "$dockerfile_content" | \
        docker build --tag "$image_tag" --iidfile "$job/image-id" --build-arg "PACKAGES=$packages" \
          -f - "$context" >"$log" 2>&1 || result=$?
      if ((result != 0)); then
        # Docker's quiet output drops the apt diagnostic. Keep the build log
        # private and emit a fixed byte-bounded final excerpt with Actions
        # command parsing disabled; the original build status stays authoritative.
        emit_bounded_log "$log"
        exit "$result"
      fi
      image="$(cat "$job/image-id")"
      [[ "$image" =~ ^sha256:[a-f0-9]{64}$ ]]
      if [[ -n "$cache_dir" ]]; then
        mkdir -p "$cache_dir"
        tmp_tar="$cache_dir/.tmp-${image_key}.tar.gz"
        tmp_id="$cache_dir/.tmp-${image_key}.id"
        rm -f "$tmp_tar" "$tmp_id"
        if docker save "$image_tag" 2>/dev/null | gzip -1 > "$tmp_tar" && \
           printf '%s\n' "$image" > "$tmp_id"; then
          mv "$tmp_tar" "$cache_dir/image-${image_key}.tar.gz"
          mv "$tmp_id" "$cache_dir/image-${image_key}.id"
        else
          rm -f "$tmp_tar" "$tmp_id"
        fi
      fi
    fi
    printf '%s\n' "$image" > "$image_file"
    if [[ -n "${EXACT_HEAD:-}" && -d "${GITHUB_WORKSPACE:-}/source/.git" ]]; then
      materialize_source "$GITHUB_WORKSPACE/source" "$EXACT_HEAD" ""
    fi
    ;;
  execute)
    execute_light_gate "$GITHUB_WORKSPACE/source" "${EXACT_HEAD:?}" "${2:?Gate ID required}"
    ;;
  *)
    echo "usage: $0 {prepare|execute}" >&2
    exit 2
    ;;
esac
