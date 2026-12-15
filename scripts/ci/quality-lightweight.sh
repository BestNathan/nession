#!/usr/bin/env bash
# The host runs only this protected script. Each invocation creates an
# unprivileged container and a private checkout of the pinned source.
# Candidate code does not receive host command files, tokens or sockets.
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

# Both Quality lanes can execute one lightweight Gate in a fresh sandbox.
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
  prepare|prepare-workload)
    packages='git ca-certificates diffutils findutils grep sed gawk tar gzip'
    tmux_workload=false
    for cap in ${REQUIRED_CAPABILITIES:?}; do
      case "$cap" in
        curl|jq|python3) packages+=" $cap" ;;
        bash|git|linux|node|npm) ;;
        cargo|clippy|rustfmt|cargo-llvm-cov)
          [[ "$1" == prepare-workload ]] || exit 2
          packages+=' build-essential pkg-config libssl-dev clang cmake'
          ;;
        tmux)
          [[ "$1" == prepare-workload ]] || exit 2
          packages+=' tmux'
          tmux_workload=true
          ;;
        web-deps|e2e-deps|actionlint|analytics-deps)
          [[ "$1" == prepare-workload ]] || exit 2
          ;;
        analytics-tools)
          [[ "$1" == prepare-workload ]] || exit 2
          packages+=' perl'
          ;;
        browser)
          [[ "$1" == prepare-workload ]] || exit 2
          packages+=' libasound2t64 libatk-bridge2.0-0t64 libatk1.0-0t64 libcups2t64 libdbus-1-3 libdrm2 libgbm1 libglib2.0-0t64 libnspr4 libnss3 libx11-6 libx11-xcb1 libxcb1 libxcomposite1 libxdamage1 libxext6 libxfixes3 libxrandr2 fonts-liberation'
          ;;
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
      --build-arg "TMUX_WORKLOAD=$tmux_workload" -f - "$context" >"$log" 2>&1 <<'DOCKERFILE' || result=$?
FROM ubuntu:24.04@sha256:168a88cc61bdd95c8f871e3903d4e0a525e340c2b28a70dadd6d1503ecc7c391
ARG PACKAGES
ARG TMUX_WORKLOAD
RUN apt-get -o Acquire::Retries=3 update && DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=3 install -y --no-install-recommends $PACKAGES && rm -rf /var/lib/apt/lists/*
# tmux and the Agent both resolve the account shell with SHELL absent.
RUN if [ "$TMUX_WORKLOAD" = true ]; then usermod --home /work/home --shell /bin/bash nobody; fi
# Seed anonymous workload volumes with the unprivileged user's ownership.
RUN install -d -o 65534 -g 65534 -m 0700 /work && install -o 65534 -g 65534 -m 0600 /dev/null /work/.volume-owner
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
  qualify-plan)
    for sha in "${CANDIDATE:?}" "${EXERCISE_BASE:?}" "${EXERCISE_SOURCE:?}"; do
      [[ "$sha" =~ ^[a-f0-9]{40}$ ]]
    done
    # A registry activation exercise also names the protected policy the
    # candidate would replace. The trusted verifier passes the same revision.
    baseline_policy="${QUALITY_BASELINE_POLICY:-}"
    [[ -z "$baseline_policy" || "$baseline_policy" =~ ^[a-f0-9]{40}$ ]]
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
      --env HOME=/tmp/home --env PATH=/opt/node/bin:/usr/bin:/bin \
      --env "QUALITY_BASELINE_POLICY=$baseline_policy" "$image" -ceuo pipefail '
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
  qualify-workload)
    [[ "${EXERCISE_SOURCE:?}" =~ ^[a-f0-9]{40}$ && "${GITHUB_SHA:?}" =~ ^[a-f0-9]{40}$ ]]
    read -r -a gates <<< "${PLANNED_GATES:?}"
    for gate in "${gates[@]}"; do [[ "$gate" =~ ^[a-z0-9]+(-[a-z0-9]+)*$ ]]; done
    for file in gates/run gates/lib/common.sh; do
      trusted="$(git -C control ls-tree "$GITHUB_SHA" -- "$file")"
      source="$(git -C objects ls-tree "$EXERCISE_SOURCE" -- "$file")"
      if [[ "$trusted" != '100755 blob '* || "$trusted" != "$source" ]]; then
        echo "untrusted Gate runner file: $file" >&2
        exit 2
      fi
    done
    if ((${#gates[@]} == 1)) && light_capabilities; then
      execute_light_gate "$GITHUB_WORKSPACE/objects" "$EXERCISE_SOURCE" "${gates[0]}" "$GITHUB_SHA"
      exit
    fi
    runner_blob="$(git -C control rev-parse "$GITHUB_SHA:gates/run")"
    common_blob="$(git -C control rev-parse "$GITHUB_SHA:gates/lib/common.sh")"
    image="$(cat "${RUNNER_TEMP:?}/quality-lightweight-image")"
    [[ "$image" =~ ^sha256:[a-f0-9]{64}$ ]]

    job="$(mktemp -d "$RUNNER_TEMP/quality-workload.XXXXXX")"
    container=''
    trap 'if [[ -n "$container" ]]; then docker rm -fv "$container" >/dev/null; fi; rm -rf "$job"' EXIT
    # Preserve the fetched upstream Git state for offline readers such as the
    # GitOps Gates. Import only ref names and object IDs, never Git config.
    git -C objects for-each-ref --format='update %(refname) %(objectname)' refs/remotes/origin/ > "$job/source-refs"
    chmod 0444 "$job/source-refs"

    mounts=()
    network=none
    case " ${REQUIRED_CAPABILITIES:?} " in
      *' node '*|*' npm '*|*' web-deps '*|*' e2e-deps '*|*' browser '*)
        node_prefix="$(cd "$(dirname "$(command -v node)")/.." && pwd -P)"
        mounts+=(--mount "type=bind,source=$node_prefix,target=/opt/node,readonly")
        ;;
    esac
    case " $REQUIRED_CAPABILITIES " in
      *' cargo '*|*' clippy '*|*' rustfmt '*|*' cargo-llvm-cov '*)
        rust_prefix="$(cd "$(dirname "$(cd control && rustup which cargo)")/.." && pwd -P)"
        mounts+=(--mount "type=bind,source=$rust_prefix,target=/opt/rust,readonly")
        network=bridge
        ;;
    esac
    case " $REQUIRED_CAPABILITIES " in
      *' cargo-llvm-cov '*)
        coverage_tool="$(command -v cargo-llvm-cov)"
        mounts+=(--mount "type=bind,source=$coverage_tool,target=/opt/bin/cargo-llvm-cov,readonly")
        ;;
    esac
    case " $REQUIRED_CAPABILITIES " in
      *' browser '*)
        mounts+=(--mount "type=bind,source=$RUNNER_TEMP/quality-browsers,target=/opt/browsers,readonly")
        ;;
    esac
    case " $REQUIRED_CAPABILITIES " in
      *' actionlint '*)
        actionlint_tool="${NESSION_ACTIONLINT_BIN:-$RUNNER_TEMP/quality-actionlint/actionlint}"
        test -x "$actionlint_tool"
        mounts+=(--mount "type=bind,source=$actionlint_tool,target=/opt/bin/actionlint,readonly")
        ;;
    esac
    analytics_path=''
    case " $REQUIRED_CAPABILITIES " in
      *' analytics-tools '*)
        analytics_dir="${NESSION_ANALYTICS_TOOLS_DIR:-$RUNNER_TEMP/quality-analytics-tools}"
        test -x "$analytics_dir/cloc" && test -x "$analytics_dir/scc"
        mounts+=(--mount "type=bind,source=$analytics_dir,target=/opt/analytics-tools,readonly")
        analytics_path=/opt/analytics-tools:
        ;;
    esac
    case " $REQUIRED_CAPABILITIES " in
      *' web-deps '*|*' e2e-deps '*|*' browser '*|*' analytics-deps '*) network=bridge ;;
    esac

    client_path=''
    if [[ " ${gates[*]} " == *' agent-plugin-install-smoke '* ]]; then
      # The plugin workload already prepares Cargo dependencies online.
      # Install from protected source, before the candidate's offline Gate.
      test "$network" = bridge
      installer=scripts/agent-plugins/install_native_clients.sh
      test -f "control/$installer"
      test ! -L "control/$installer"
      protected_installer="$(git -C control rev-parse "$GITHUB_SHA:$installer")"
      mounted_installer="$(git -C control hash-object --no-filters "$installer")"
      test "$mounted_installer" = "$protected_installer"
      mounts+=(--mount "type=bind,source=$GITHUB_WORKSPACE/control/$installer,target=/opt/install-native-clients.sh,readonly")
      client_path=/work/agent-clients/bin:
    fi

    prometheus_env=''
    if [[ " ${gates[*]} " == *' rust-test-integration '* || " ${gates[*]} " == *' rust-coverage '* ]]; then
      prometheus_tool="${NESSION_PROMETHEUS_BIN:-$RUNNER_TEMP/quality-prometheus/prometheus}"
      test -x "$prometheus_tool"
      mounts+=(--mount "type=bind,source=$prometheus_tool,target=/opt/bin/prometheus,readonly")
      prometheus_env=/opt/bin/prometheus
    fi

    # Lifecycle tests leave orphaned children for PID 1 to reap.
    container="$(docker create --init --name "${job##*/}" --entrypoint /bin/bash --read-only --network "$network" \
      --cap-drop ALL --security-opt no-new-privileges --user 65534:65534 --pids-limit 2048 \
      --tmpfs /tmp:rw,exec,nosuid,nodev,mode=1777,size=2g \
      --mount "type=bind,source=$GITHUB_WORKSPACE/objects/.git/objects,target=/objects,readonly" \
      --mount "type=bind,source=$job/source-refs,target=/source-refs,readonly" \
      --mount type=volume,target=/work "${mounts[@]}" \
      "$image" -c 'exec sleep infinity')"
    docker start "$container" >/dev/null

    # Every Docker command runs without the runner's token, command files or home.
    run() {
      docker exec "$container" env -i HOME=/work/home CARGO_HOME=/work/cargo \
        PATH="${client_path}${analytics_path}/opt/bin:/opt/node/bin:/opt/rust/bin:/usr/bin:/bin" \
        CI=true RUSTC_WRAPPER= PLAYWRIGHT_BROWSERS_PATH=/opt/browsers \
        NESSION_PROMETHEUS_BIN="$prometheus_env" \
        QUALITY_BASE_SHA="${QUALITY_BASE_SHA:-}" QUALITY_HEAD_SHA="${QUALITY_HEAD_SHA:-}" \
        /bin/bash -ceuo pipefail "$@"
    }

    # Repository-controlled output never enters the Actions command channel.
    result=0
    if [[ -n "$client_path" ]]; then
      run 'exec bash /opt/install-native-clients.sh /work/agent-clients' >"$job/clients.log" 2>&1 || result=$?
    fi
    if ((result == 0)); then
      run '
        mkdir -p "$HOME"
        git init -q /work/source
        printf "/objects\n" > /work/source/.git/objects/info/alternates
        cd /work/source
        git -c core.hooksPath=/dev/null checkout -q --detach "$1"
        test "$(git rev-parse HEAD)" = "$1"
        git update-ref --stdin < /source-refs
        git update-ref refs/remotes/origin/main "$2"
        required=" $3 "
        if [[ "$required" == *" cargo "* || "$required" == *" clippy "* ||
              "$required" == *" rustfmt "* || "$required" == *" cargo-llvm-cov "* ]]; then
          cargo fetch --locked
        fi
        npm_install() { npm ci --ignore-scripts --no-audit --no-fund --prefix "$1"; }
        if [[ "$required" == *" web-deps "* ]]; then npm_install web; fi
        if [[ "$required" == *" e2e-deps "* || "$required" == *" browser "* ]]; then npm_install e2e; fi
        if [[ "$required" == *" analytics-deps "* ]]; then npm_install scripts/repository-analytics/parser-deps; fi
      ' bash "$EXERCISE_SOURCE" "$GITHUB_SHA" "$REQUIRED_CAPABILITIES" >"$job/prepare.log" 2>&1 || result=$?
    fi
    if [[ "$network" == bridge ]]; then docker network disconnect bridge "$container"; fi
    if ((result == 0)); then
      run '
        cd /work/source
        test "$(git rev-parse HEAD)" = "$1"
        required="$2"
        runner_blob="$3"
        common_blob="$4"
        shift 4
        export CARGO_NET_OFFLINE=true
        for cap in $required; do
          case "$cap" in
            bash|cargo|cargo-llvm-cov|curl|git|jq|node|npm|python3|rustfmt|actionlint) command -v "$cap" >/dev/null ;;
            tmux)
              command -v tmux >/dev/null
              test "$(getent passwd "$(id -u)" | cut -d: -f7)" = /bin/bash
              ;;
            clippy) cargo clippy --version ;;
            web-deps) test -d web/node_modules ;;
            e2e-deps) test -d e2e/node_modules ;;
            analytics-deps) test -d scripts/repository-analytics/parser-deps/node_modules ;;
            analytics-tools) command -v cloc >/dev/null && command -v scc >/dev/null ;;
            browser) (cd e2e && node -e "require(\"node:fs\").accessSync(require(\"playwright\").chromium.executablePath(),1)") ;;
            linux) test "$(uname -s)" = Linux ;;
            *) exit 2 ;;
          esac
        done
        for gate in "$@"; do
          git -c core.fsmonitor=false diff --quiet HEAD --
          test ! -L gates/run && test ! -L gates/lib/common.sh
          test "$(git hash-object --no-filters gates/run)" = "$runner_blob"
          test "$(git hash-object --no-filters gates/lib/common.sh)" = "$common_blob"
          ./gates/run "$gate"
        done
      ' bash "$EXERCISE_SOURCE" "$REQUIRED_CAPABILITIES" "$runner_blob" "$common_blob" "${gates[@]}" >"$job/execute.log" 2>&1 || result=$?
    fi
    marker="$(openssl rand -hex 24)"
    printf '::stop-commands::%s\n' "$marker"
    for log in "$job/clients.log" "$job/prepare.log" "$job/execute.log"; do
      if [[ -f "$log" ]]; then tail -c 65536 "$log"; fi
    done
    printf '\n::%s::\n' "$marker"
    exit "$result"
    ;;
  qualify-native-workload)
    test "$(uname -sm)" = 'Darwin arm64'
    [[ "${EXERCISE_SOURCE:?}" =~ ^[a-f0-9]{40}$ && "${GITHUB_SHA:?}" =~ ^[a-f0-9]{40}$ ]]
    read -r -a gates <<< "${PLANNED_GATES:?}"
    for gate in "${gates[@]}"; do [[ "$gate" =~ ^[a-z0-9]+(-[a-z0-9]+)*$ ]]; done
    for file in gates/run gates/lib/common.sh; do
      trusted="$(git -C control ls-tree "$GITHUB_SHA" -- "$file")"
      source="$(git -C objects ls-tree "$EXERCISE_SOURCE" -- "$file")"
      if [[ "$trusted" != '100755 blob '* || "$trusted" != "$source" ]]; then
        echo "untrusted Gate runner file: $file" >&2
        exit 2
      fi
    done
    runner_blob="$(git -C control rev-parse "$GITHUB_SHA:gates/run")"
    common_blob="$(git -C control rev-parse "$GITHUB_SHA:gates/lib/common.sh")"
    job="$(mktemp -d "${RUNNER_TEMP:?}/quality-native-workload.XXXXXX")"
    trap 'rm -rf "$job"' EXIT
    git init -q --template= "$job/source"
    printf '%s\n' "$GITHUB_WORKSPACE/objects/.git/objects" > "$job/source/.git/objects/info/alternates"
    git -C "$job/source" -c core.hooksPath=/dev/null checkout -q --detach "$EXERCISE_SOURCE"
    test "$(git -C "$job/source" rev-parse HEAD)" = "$EXERCISE_SOURCE"
    for cap in ${REQUIRED_CAPABILITIES:?}; do
      case "$cap" in
        bash|cargo|curl|git|jq|node|npm|python3|rustfmt|tmux) command -v "$cap" >/dev/null ;;
        clippy) cargo clippy --version ;;
        native-macos) test "$(uname -sm)" = 'Darwin arm64' ;;
        *) echo "unsupported native workload capability: $cap" >&2; exit 2 ;;
      esac
    done
    (
      cd "$job/source"
      export CI=true RUSTC_WRAPPER=""
      for gate in "${gates[@]}"; do
        test ! -L gates/run && test ! -L gates/lib/common.sh
        test "$(git hash-object --no-filters gates/run)" = "$runner_blob"
        test "$(git hash-object --no-filters gates/lib/common.sh)" = "$common_blob"
        ./gates/run "$gate"
      done
    )
    ;;
  *) echo 'usage: quality-lightweight.sh prepare | prepare-workload | execute GATE_ID | qualify-plan OUTPUT | qualify-workload | qualify-native-workload' >&2; exit 2 ;;
esac
