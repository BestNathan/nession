#!/bin/sh
# Render the Server's config.toml from the process environment (#2487 SC-08).
#
# This is the one owner of the deployment-variable → TOML projection. The
# image entrypoint calls it before exec'ing the Server; an acceptance Case
# calls it directly and then feeds the result to the real `ServerConfig`
# parser, so "the running Server reads these values" is proven without
# starting nginx or a listener.
#
# Values are deliberately written through unvalidated here. The canonical
# readers validate: `ServerConfig::apply_env_overrides` (environment) and the
# startup `validate` call reject an out-of-range or non-numeric value before
# the listener binds. An invalid `NESSION_TERMINAL_COLS` therefore fails the
# process, not a shell regex that could drift from the Rust rule.
set -eu
# Generated config includes the Server token; never write it world-readable.
umask 077

out="${1:?usage: render-server-config.sh <config.toml path>}"

SERVER_LISTEN="${SERVER_LISTEN:-0.0.0.0:18080}"
SERVER_AUTH_TOKEN="${SERVER_AUTH_TOKEN:-}"
SERVER_ALLOWED_ORIGINS="${SERVER_ALLOWED_ORIGINS:-}"
SERVER_ALLOW_INSECURE_REMOTE="${SERVER_ALLOW_INSECURE_REMOTE:-false}"
TLS_CERT_PATH="${TLS_CERT_PATH:-}"
TLS_KEY_PATH="${TLS_KEY_PATH:-}"
SERVER_HEARTBEAT_INTERVAL="${SERVER_HEARTBEAT_INTERVAL:-10}"
SERVER_HEARTBEAT_TIMEOUT="${SERVER_HEARTBEAT_TIMEOUT:-30}"
SERVER_OFFLINE_AGENT_TTL_SECS="${SERVER_OFFLINE_AGENT_TTL_SECS:-}"
SERVER_SANDBOX_POLICIES_PATH="${SERVER_SANDBOX_POLICIES_PATH:-}"
NESSION_TERMINAL_COLS="${NESSION_TERMINAL_COLS:-96}"
NESSION_TERMINAL_WEB_FONT_SIZE="${NESSION_TERMINAL_WEB_FONT_SIZE:-14}"
# #5169: opt-in cooperative handoff for a private, shared build root. The
# deployment supplies one instance UUID per revision; both revisions of a
# pair name each other through the Agent ingress table. Absent variables keep
# the legacy single-writer startup.
RUNTIME_HANDOFF_INSTANCE="${NESSION_RUNTIME_HANDOFF_INSTANCE:-}"
RUNTIME_HANDOFF_BOOTSTRAP="${NESSION_RUNTIME_HANDOFF_BOOTSTRAP:-}"
AGENT_INGRESS_LISTEN="${NESSION_RUNTIME_HANDOFF_AGENT_INGRESS_LISTEN:-}"
AGENT_INGRESS_PEER_INSTANCE="${NESSION_RUNTIME_HANDOFF_AGENT_INGRESS_PEER_INSTANCE:-}"
AGENT_INGRESS_PEER_BACKEND="${NESSION_RUNTIME_HANDOFF_AGENT_INGRESS_PEER_BACKEND:-}"

case "$SERVER_ALLOW_INSECURE_REMOTE" in
  true|false) ;;
  *) echo "SERVER_ALLOW_INSECURE_REMOTE must be true or false" >&2; exit 1 ;;
esac

# A partially configured handoff is a deployment error, never a silent
# fallback: an operator who names one side of the pair must name both.
case "$RUNTIME_HANDOFF_BOOTSTRAP" in
  ""|false) runtime_handoff_bootstrap=false ;;
  true) runtime_handoff_bootstrap=true ;;
  *)
    echo "NESSION_RUNTIME_HANDOFF_BOOTSTRAP must be true or false" >&2
    exit 1
    ;;
esac
agent_ingress_fields=0
if [ -n "$AGENT_INGRESS_LISTEN" ]; then
  agent_ingress_fields=$((agent_ingress_fields + 1))
fi
if [ -n "$AGENT_INGRESS_PEER_INSTANCE" ]; then
  agent_ingress_fields=$((agent_ingress_fields + 1))
fi
if [ -n "$AGENT_INGRESS_PEER_BACKEND" ]; then
  agent_ingress_fields=$((agent_ingress_fields + 1))
fi
if [ -z "$RUNTIME_HANDOFF_INSTANCE" ]; then
  if [ "$agent_ingress_fields" -ne 0 ] || [ "$runtime_handoff_bootstrap" = true ]; then
    echo "cooperative handoff requires NESSION_RUNTIME_HANDOFF_INSTANCE" >&2
    exit 1
  fi
elif [ "$agent_ingress_fields" -ne 0 ] && [ "$agent_ingress_fields" -ne 3 ]; then
  echo "Agent ingress requires listen, peer_instance and peer_backend together" >&2
  exit 1
fi

# Project the comma-separated browser-origin allowance into a TOML array.
# Entries are written unvalidated, like every value in this projection: the
# canonical `ServerConfig::validate` rejects an entry that is not `http(s)://`
# or `"null"` before the listener binds (#4066).
allowed_origins=""
set -f
old_ifs=$IFS
IFS=,
for origin in $SERVER_ALLOWED_ORIGINS; do
  [ -n "$origin" ] || continue
  allowed_origins="${allowed_origins}${allowed_origins:+, }\"${origin}\""
done
IFS=$old_ifs
set +f

mkdir -p "$(dirname "$out")"

# db_path intentionally omitted: the binary resolves it from NESSION_HOME (or
# $HOME/.nession as fallback).
cat > "$out" <<TOML
listen_address = "${SERVER_LISTEN}"
auth_token = "${SERVER_AUTH_TOKEN}"
allowed_origins = [${allowed_origins}]
allow_insecure_remote = ${SERVER_ALLOW_INSECURE_REMOTE}
tls_cert_path = "${TLS_CERT_PATH}"
tls_key_path = "${TLS_KEY_PATH}"
heartbeat_interval_secs = ${SERVER_HEARTBEAT_INTERVAL}
heartbeat_timeout_secs = ${SERVER_HEARTBEAT_TIMEOUT}
terminal_cols = ${NESSION_TERMINAL_COLS}
terminal_web_font_size = ${NESSION_TERMINAL_WEB_FONT_SIZE}
TOML

if [ -n "$SERVER_OFFLINE_AGENT_TTL_SECS" ]; then
  case "$SERVER_OFFLINE_AGENT_TTL_SECS" in
    *[!0-9]*|0)
      echo "render-server-config: SERVER_OFFLINE_AGENT_TTL_SECS must be a positive integer" >&2
      exit 1
      ;;
  esac
  cat >> "$out" <<TOML
offline_agent_ttl_secs = ${SERVER_OFFLINE_AGENT_TTL_SECS}
TOML
fi

if [ -n "$SERVER_SANDBOX_POLICIES_PATH" ]; then
  case "$SERVER_SANDBOX_POLICIES_PATH" in
    *'"'*|*'\'*|*'
'*)
      echo "render-server-config: SERVER_SANDBOX_POLICIES_PATH must not contain quotes, backslashes, or newlines" >&2
      exit 1
      ;;
  esac
  cat >> "$out" <<TOML
sandbox_policies_path = "${SERVER_SANDBOX_POLICIES_PATH}"
TOML
fi

# The cooperative journal lives beside the build root; the instance identity
# and its optional Agent ingress peer pair are deployment-pinned. The Rust
# reader validates the UUIDs and socket addresses before any listener binds.
if [ -n "$RUNTIME_HANDOFF_INSTANCE" ]; then
  cat >> "$out" <<TOML

[runtime_handoff]
instance = "${RUNTIME_HANDOFF_INSTANCE}"
bootstrap = ${runtime_handoff_bootstrap}
TOML
  if [ "$agent_ingress_fields" -eq 3 ]; then
    cat >> "$out" <<TOML

[runtime_handoff.agent_ingress]
listen = "${AGENT_INGRESS_LISTEN}"
peer_instance = "${AGENT_INGRESS_PEER_INSTANCE}"
peer_backend = "${AGENT_INGRESS_PEER_BACKEND}"
TOML
  fi
fi

# One image-only default and fail-closed credential check shared with Agent.
export SERVER_AUTH_TOKEN
"$(dirname "$0")/render-mcp-config.sh" server >> "$out"
