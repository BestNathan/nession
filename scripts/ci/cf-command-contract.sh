#!/usr/bin/env bash
# Credential-free checks against the actual pinned executable. Dry-run proves
# HTTP shape, not Cloudflare permissions or live desired state.
set -euo pipefail
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
home="$(mktemp -d)"
trap 'rm -rf "$home"' EXIT
zone=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
record=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
host=fixture.example.com
body='{"type":"A","name":"fixture.example.com","content":"192.0.2.1","ttl":1,"proxied":true,"comment":"fixture"}'
phase=http_config_settings
cd "$home"
check() {
  local method="$1" route="$2"; shift 2
  env -i PATH="$PATH" HOME="$home" CI=1 NO_COLOR=1 DO_NOT_TRACK=1 \
    cf "$@" --dry-run | jq -e --arg method "$method" --arg url "https://api.cloudflare.com/client/v4$route" \
      '.method == $method and .url == $url' >/dev/null
}
check GET "/zones/$zone" zones get --zone "$zone"
check GET "/zones" zones list --name fixture.example.com --status active --per-page 50 --page 1
check GET /ips ips list
check GET "/zones/$zone/dns_records" dns records list --zone "$zone" --name-exact "$host" --per-page 100 --page 1
check POST "/zones/$zone/dns_records" dns records create --zone "$zone" --body "$body"
check PATCH "/zones/$zone/dns_records/$record" dns records edit "$record" --zone "$zone" --body "$body"
check DELETE "/zones/$zone/dns_records/$record" dns records delete "$record" --zone "$zone" --force
check GET "/zones/$zone/settings/ssl" zones settings get ssl --zone "$zone"
check GET "/zones/$zone/ssl/universal/settings" ssl universal settings get --zone "$zone"
check GET "/zones/$zone/pagerules" page-rules list --zone "$zone"
check GET "/zones/$zone/rulesets/phases/$phase/entrypoint" rulesets entrypoint get "$phase" --zone "$zone"
check GET "/zones/$zone/rulesets/phases/http_request_origin/entrypoint" rulesets entrypoint get http_request_origin --zone "$zone"
check PUT "/zones/$zone/rulesets/phases/$phase/entrypoint" rulesets entrypoint update "$phase" --zone "$zone" --body '{"rules":[]}'
echo 'Pinned cf native command dry-run contract passed'
node "$script_dir/cf-native-contract.mjs"
