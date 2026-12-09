#!/bin/sh
set -e
# Generated agent-config.toml can contain the inbound/outbound credentials.
umask 077

# Agent entrypoint — starts nginx + nession-agent (with tmux)

LISTEN_PORT="${LISTEN_PORT:-10080}"
AGENT_LISTEN="${AGENT_LISTEN:-0.0.0.0:19090}"
SERVER_BACKEND="${SERVER_BACKEND:-127.0.0.1:19090}"
AGENT_ID="${AGENT_ID:-docker-agent}"
AGENT_SERVER_URL="${AGENT_SERVER_URL:-}"
AGENT_AUTH_TOKEN="${AGENT_AUTH_TOKEN:-}"
# The durable Agent Token clients present to this Agent's inbound P2P, Relay
# and MCP surface (#3440). It belongs to the endpoint, not to one attach: the
# Agent provisions one beside the config on first start, reuses it across
# restarts, and accepts this environment variable as an explicit operator
# override. The Server Token above is outbound-only and never authorizes a
# client to this Agent.
AGENT_TOKEN="${AGENT_TOKEN:-}"
# Optional PEM bundle that verifies the Server's outbound TLS certificate.
# Empty keeps the compiled-in public roots. The cooperative handoff ingress is
# a private-CA endpoint, so that deployment mounts its CA and sets this path.
AGENT_SERVER_CA="${AGENT_SERVER_CA:-}"
AGENT_CONNECT_URL="${AGENT_CONNECT_URL:-}"
# Canonical advertised WebSocket endpoints (#4588): comma-separated ws/wss URLs
# projected to [[advertise_addresses]] so a lane can advertise its canonical
# WSS host alongside the legacy nhome.local connect_url. The canonical
# AgentConfig reader validates scheme/host; the projection writes through
# unvalidated like connect_url, so a malformed URL fails the Agent start.
AGENT_ADVERTISE_URLS="${AGENT_ADVERTISE_URLS:-}"
# tmux socket. Left empty the agent uses /tmp/nession-<uid>/tmux.sock, which is
# always writable in a container. Override only if /tmp is unsuitable — do NOT
# point it at the PVC mount: /data is NFS in this deployment and binding a unix
# socket there is not reliable.
AGENT_TMUX_SOCKET="${AGENT_TMUX_SOCKET:-}"
# Durable EROFS image cache (#3023). The Kubernetes manifest points this at the
# existing PVC mounted at /data; leaving it unset uses the Agent's documented
# default. The Agent validates the path and fails closed when an explicitly
# declared cache is not durable.
AGENT_EROFS_STORAGE_DIR="${AGENT_EROFS_STORAGE_DIR:-}"
# The fixed column count this Agent creates Sessions at (#2487). The release
# pipeline sets NESSION_TERMINAL_COLS from the same parameter that built the
# Web bundle; AGENT_TERMINAL_COLS lets a standalone operator override it
# without changing the shared name. The Server's relayed create/attach states
# its own value in a central deployment, and an existing Session keeps its
# pane width regardless.
AGENT_TERMINAL_COLS="${AGENT_TERMINAL_COLS:-${NESSION_TERMINAL_COLS:-96}}"
# Sandbox backend. The policy document is requested per Session; this section
# only states what this host provides. `enabled=false` refuses every explicit
# policy request but leaves Native Sessions unaffected. bubblewrap ships in the
# image; an override is an operator path. `cgroup_root` is the **kernel-relative**
# cgroup v2 path (as /proc/<pid>/cgroup reports it) of a delegated, writable
# subtree with no processes of its own — not a /sys/fs/cgroup mount path.
AGENT_SANDBOX_ENABLED="${AGENT_SANDBOX_ENABLED:-true}"
AGENT_SANDBOX_BUBBLEWRAP_PATH="${AGENT_SANDBOX_BUBBLEWRAP_PATH:-}"
AGENT_SANDBOX_CGROUP_ROOT="${AGENT_SANDBOX_CGROUP_ROOT:-}"
AGENT_SANDBOX_STATE_DIR="${AGENT_SANDBOX_STATE_DIR:-}"
case "${AGENT_SANDBOX_ENABLED}" in
  true|false) ;;
  *) echo "AGENT_SANDBOX_ENABLED must be true or false" >&2; exit 1 ;;
esac
# Config directory, overridable for an entrypoint test that must not write /etc.
NESSON_CONFIG_DIR="${NESSON_CONFIG_DIR:-/etc/nession}"

export LISTEN_PORT SERVER_BACKEND
export AGENT_TERMINAL_COLS
export LANG="${LANG:-C.UTF-8}"
export TERM="${TERM:-xterm-256color}"
mkdir -p "${NESSON_CONFIG_DIR}"

# Generate agent config
cat > "${NESSON_CONFIG_DIR}/agent-config.toml" <<TOML
agent_id = "${AGENT_ID}"
listen_address = "${AGENT_LISTEN}"
server_url = "${AGENT_SERVER_URL}"
auth_token = "${AGENT_AUTH_TOKEN}"
agent_token = "${AGENT_TOKEN}"
heartbeat_interval_secs = 10
session_poll_interval_secs = 5
terminal_cols = ${AGENT_TERMINAL_COLS}
TOML

# Only pin a private Server CA if explicitly set. It must precede the
# array-of-tables below, like every other top-level key.
if [ -n "${AGENT_SERVER_CA}" ]; then
    echo "server_ca_path = \"${AGENT_SERVER_CA}\"" >> "${NESSON_CONFIG_DIR}/agent-config.toml"
fi

# Only add connect_url if explicitly set
if [ -n "${AGENT_CONNECT_URL}" ]; then
    echo "connect_url = \"${AGENT_CONNECT_URL}\"" >> ${NESSON_CONFIG_DIR}/agent-config.toml
fi

# Only pin the tmux socket if explicitly set; otherwise the agent resolves its
# documented default.
if [ -n "${AGENT_TMUX_SOCKET}" ]; then
    echo "tmux_socket_path = \"${AGENT_TMUX_SOCKET}\"" >> ${NESSON_CONFIG_DIR}/agent-config.toml
fi

# Project the canonical advertised endpoints (#4588). This array-of-tables must
# follow every top-level key above and precede the [erofs]/[sandbox]/[mcp]
# tables below, or a later bare key would be parsed inside the last table.
if [ -n "${AGENT_ADVERTISE_URLS}" ]; then
    set -f
    old_ifs=$IFS
    IFS=,
    for advertise_url in $AGENT_ADVERTISE_URLS; do
        [ -n "$advertise_url" ] || continue
        printf '\n[[advertise_addresses]]\nurl = "%s"\n' "$advertise_url" >> "${NESSON_CONFIG_DIR}/agent-config.toml"
    done
    IFS=$old_ifs
    set +f
fi

# Only add the EROFS cache section if explicitly set. This table must follow
# every top-level key above; otherwise a later top-level assignment would be
# parsed as a member of `[erofs]`.
if [ -n "${AGENT_EROFS_STORAGE_DIR}" ]; then
    case "${AGENT_EROFS_STORAGE_DIR}" in
        /*) ;;
        *) echo "AGENT_EROFS_STORAGE_DIR must be absolute" >&2; exit 1 ;;
    esac
    if printf '%s' "${AGENT_EROFS_STORAGE_DIR}" | grep -q '[[:cntrl:]"]'; then
        echo "AGENT_EROFS_STORAGE_DIR contains invalid characters" >&2; exit 1
    fi
    printf '\n[erofs]\nstorage_dir = "%s"\n' "${AGENT_EROFS_STORAGE_DIR}" >> "${NESSON_CONFIG_DIR}/agent-config.toml"
fi

# Sandbox configuration is an operator statement about this host. The table
# must follow every top-level key; optional paths stay absent when unset so the
# Agent's own defaults apply.
{
    echo ""
    echo "[sandbox]"
    echo "enabled = ${AGENT_SANDBOX_ENABLED}"
    if [ -n "${AGENT_SANDBOX_BUBBLEWRAP_PATH}" ]; then
        echo "bubblewrap_path = \"${AGENT_SANDBOX_BUBBLEWRAP_PATH}\""
    fi
    if [ -n "${AGENT_SANDBOX_CGROUP_ROOT}" ]; then
        echo "cgroup_root = \"${AGENT_SANDBOX_CGROUP_ROOT}\""
    fi
    if [ -n "${AGENT_SANDBOX_STATE_DIR}" ]; then
        echo "state_dir = \"${AGENT_SANDBOX_STATE_DIR}\""
    fi
} >> "${NESSON_CONFIG_DIR}/agent-config.toml"

# One OCI default after all existing TOML tables; Agent resolves durable
# inbound Agent Token before MCP mount, never its outbound Server token.
"$(dirname "$0")/render-mcp-config.sh" agent >> "${NESSON_CONFIG_DIR}/agent-config.toml"

# Test seam (#4588): an entrypoint test generates the real config into a private
# NESSON_CONFIG_DIR and exits before nginx/tmux, then feeds the file to the
# canonical AgentConfig parser. Production never sets this.
if [ -n "${NESSON_CONFIG_ONLY:-}" ]; then
    exit 0
fi

# Generate nginx config
envsubst '${LISTEN_PORT} ${SERVER_BACKEND}' \
  < /etc/nginx/templates/default.conf.template \
  > /etc/nginx/conf.d/default.conf

nginx -t
nginx -g 'daemon off;' &

# Initialize Claude Code settings on first run only.
# /root/.claude is backed by PVC — once created, survives restarts.
CLAUDE_DIR="/root/.claude"
if [ ! -f "${CLAUDE_DIR}/settings.json" ]; then
    mkdir -p "${CLAUDE_DIR}"
    cat > "${CLAUDE_DIR}/settings.json" << 'SETTINGS'
{"hasOnboarded": true}
SETTINGS
    echo "=== Claude Code settings initialized (first run) ==="
else
    echo "=== Claude Code settings already present, skipping init ==="
fi

# Ensure tmux.conf exists (may be lost if /root is on a PVC that overwrites the Docker layer).
if [ ! -f /root/.tmux.conf ]; then
    cat > /root/.tmux.conf << 'TMUX'
set -g mouse on
setw -g mode-keys vi
set -g focus-events on
TMUX
    echo "=== tmux.conf created (first run) ==="
fi

# Ensure login shells inside tmux sessions inherit the full toolchain PATH.
# Debian's /etc/profile hardcodes PATH without /opt/claude-tools, so even
# though tmux -e passes the correct value, bash overwrites it on startup.
mkdir -p /etc/profile.d
cat > /etc/profile.d/nession.sh << 'PROFILE'
export PATH="/opt/claude-tools/bin:$PATH"
export NODE_PATH="/opt/claude-tools/lib/node_modules${NODE_PATH:+:$NODE_PATH}"
PROFILE

echo "=== nession-agent ==="
echo "  Agent ID:    $AGENT_ID"
echo "  Listen:      $AGENT_LISTEN"
echo "  Server URL:  ${AGENT_SERVER_URL:-<standalone>}"
if [ -n "${AGENT_TOKEN}" ]; then
  echo "  Agent token: operator-set"
else
  echo "  Agent token: provisioned beside the config"
fi
echo "  Terminal:    cols=$AGENT_TERMINAL_COLS"
echo "  Config dir:  $NESSON_CONFIG_DIR"
echo "  Nginx:       :${LISTEN_PORT} -> $SERVER_BACKEND"
echo "  Connect URL: ${AGENT_CONNECT_URL:-<auto>}"
echo "  tmux:        $(tmux -V 2>/dev/null || echo 'not found')"

exec /usr/local/bin/nession-agent "${NESSON_CONFIG_DIR}/agent-config.toml"
