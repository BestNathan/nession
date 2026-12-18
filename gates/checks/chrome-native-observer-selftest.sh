#!/usr/bin/env bash
set -euo pipefail

GATE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "$GATE_DIR/../lib/common.sh"

GATE_ID='chrome-native-observer-selftest'
GATE_NAME='Trusted native Chrome observation contract'
GATE_COMMAND='python3 -B scripts/ci/chrome-linux-runtime/observe_test.py && bash -n scripts/ci/chrome-linux-runtime/run-extension.sh && bash -n scripts/ci/chrome-linux-runtime/run-fixture.sh && bash scripts/ci/chrome-linux-runtime/fixture-log.test.sh && bash -n scripts/ci/chrome-linux-runtime/uid-supervisor.sh && node --test scripts/ci/chrome-linux-runtime/admission.test.mjs scripts/ci/chrome-linux-runtime/ordinary-admission.test.mjs scripts/ci/chrome-linux-runtime/plan.test.mjs scripts/ci/chrome-linux-runtime/receipt.test.mjs'
GATE_SUCCESS='the observer requires two distinct Chrome process trees, native hosts, the Agent, and kernel sandbox facts'
GATE_FAILURE='the observer accepted an incomplete or foreign process observation'
GATE_REPAIR='repair the independent observer or its fixtures without weakening process and kernel identity checks'
GATE_OWNER='scripts/ci/chrome-linux-runtime/observe.py'
GATE_MATCH_MODE='strict'
GATE_INPUTS=(
  'scripts/ci/chrome-linux-runtime/observe.py'
  'scripts/ci/chrome-linux-runtime/observe_test.py'
  'scripts/ci/chrome-linux-runtime/run-extension.sh'
  'scripts/ci/chrome-linux-runtime/run-fixture.sh'
  'scripts/ci/chrome-linux-runtime/native-gate-template.sh'
  'scripts/ci/chrome-linux-runtime/fixture-log.test.sh'
  'scripts/ci/chrome-linux-runtime/uid-supervisor.sh'
  'scripts/ci/chrome-linux-runtime/uid-client.py'
  'scripts/ci/chrome-linux-runtime/verify-attempt.mjs'
  'scripts/ci/chrome-linux-runtime/contract.json'
  'scripts/ci/chrome-linux-runtime/admission.mjs'
  'scripts/ci/chrome-linux-runtime/admission.test.mjs'
  'scripts/ci/chrome-linux-runtime/ordinary-admission.mjs'
  'scripts/ci/chrome-linux-runtime/ordinary-admission.test.mjs'
  'scripts/ci/chrome-linux-runtime/plan.mjs'
  'scripts/ci/chrome-linux-runtime/plan.test.mjs'
  'scripts/ci/quality-execution.mjs'
  'scripts/evidence/chrome-native-receipt.mjs'
  'scripts/evidence/chrome-native-plan.mjs'
  'scripts/evidence/chrome-native-contract.mjs'
  'scripts/ci/chrome-linux-runtime/receipt.test.mjs'
  'scripts/evidence/reader.mjs'
  'scripts/ci/chrome-linux-canary/run.sh'
  'scripts/ci/chrome-linux-canary/chrome.apparmor'
)
GATE_REQUIRES=('bash' 'node' 'python3')

gate_check() {
  gate_require_command node 'Install Node.js to check the source-bound Chrome receipt.' || return $?
  gate_require_command python3 'Install Python 3 to check the Chrome observer.' || return $?
  gate_run_invariant python3 -B scripts/ci/chrome-linux-runtime/observe_test.py || return $?
  gate_run_invariant bash -n scripts/ci/chrome-linux-runtime/run-extension.sh || return $?
  gate_run_invariant bash -n scripts/ci/chrome-linux-runtime/run-fixture.sh || return $?
  gate_run_invariant bash scripts/ci/chrome-linux-runtime/fixture-log.test.sh || return $?
  gate_run_invariant bash -n scripts/ci/chrome-linux-runtime/uid-supervisor.sh || return $?
  gate_run_invariant node --test scripts/ci/chrome-linux-runtime/admission.test.mjs scripts/ci/chrome-linux-runtime/ordinary-admission.test.mjs scripts/ci/chrome-linux-runtime/plan.test.mjs scripts/ci/chrome-linux-runtime/receipt.test.mjs
}

gate_main "$@"
