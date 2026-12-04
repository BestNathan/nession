#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "${GATE_DIR}/../lib/common.sh"

GATE_ID='probe-proxy-contract'
GATE_NAME='Packaged Nginx forwards the reserved browser probe path'
GATE_COMMAND='node scripts/probe-proxy-contract.mjs'
GATE_SUCCESS='the shared template and generated HTTPS front door forward exact GET/OPTIONS /probe to the canonical Rust backend with Origin/preflight headers and no synthesized response; all four packaged variants share them'
GATE_FAILURE='a packaged front door dropped /probe into the SPA fallback, synthesized a probe response, stripped Origin/preflight headers, or a variant stopped packaging the shared template/entrypoint'
GATE_REPAIR='restore the exact `location = /probe` proxy block in deploy/nginx.conf.template and the TLS block in deploy/entrypoint-server.sh; keep Dockerfile.{server,agent}{,.prebuilt} on the shared template and role entrypoint'
GATE_OWNER='scripts/probe-proxy-contract.mjs + deploy/nginx.conf.template + deploy/entrypoint-server.sh + Dockerfile.{server,agent}{,.prebuilt}'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/probe-proxy-contract.mjs'
  'deploy/nginx.conf.template'
  'deploy/entrypoint-server.sh'
  'Dockerfile.agent*'
  'Dockerfile.server*'
)
GATE_REQUIRES=('node')

gate_check() {
  gate_require_command node "Install Node.js to validate packaged probe routing." || return $?
  gate_run_invariant node scripts/probe-proxy-contract.mjs
}

gate_main "$@"
