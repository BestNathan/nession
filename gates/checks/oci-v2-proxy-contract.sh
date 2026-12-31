#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='oci-v2-proxy-contract'
GATE_NAME='Packaged Nginx forwards OCI Distribution /v2 and /v2/ routes'
GATE_COMMAND='node scripts/oci-v2-proxy-contract.mjs'
GATE_SUCCESS='the shared template and generated HTTPS front door forward /v2 and /v2/ verbatim ahead of the SPA fallback with Authorization, Docker-Content-Digest, buffering/caching off, and client_max_body_size 0; all four packaged variants share them'
GATE_FAILURE='a packaged front door dropped /v2 or /v2/ into the SPA fallback, removed client_max_body_size 0, stripped Authorization or Docker-Content-Digest, re-enabled buffering/caching, or stopped packaging the shared template/entrypoint'
GATE_REPAIR='restore the `location = /v2` and `location ^~ /v2/` proxy blocks (including `client_max_body_size 0;`) in deploy/nginx.conf.template and the TLS block in deploy/entrypoint-server.sh; keep Dockerfile.{server,agent}{,.prebuilt} on the shared template and role entrypoint'
GATE_OWNER='scripts/oci-v2-proxy-contract.mjs + deploy/nginx.conf.template + deploy/entrypoint-server.sh + Dockerfile.{server,agent}{,.prebuilt}'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/oci-v2-proxy-contract.mjs'
  'deploy/nginx.conf.template'
  'deploy/entrypoint-server.sh'
  'Dockerfile.agent*'
  'Dockerfile.server*'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js to validate packaged OCI /v2/ routing." || return $?
  gate_run_invariant node scripts/oci-v2-proxy-contract.mjs
}

gate_main "$@"
