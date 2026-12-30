#!/usr/bin/env bash
# Static check: every tmux process nession spawns must go through the one
# chokepoint that adds `-S <socket>`.
#
# Why this is a gate rather than a code review habit: a tmux call that forgets
# `-S` does not fail. It succeeds against tmux's *default* socket, where the
# user's own sessions live — and since tmux's `exit-empty` is `on` by default,
# a kill aimed at nession's last session there takes the user's entire tmux
# server with it. That destroyed a real session on 2026-09-02 (#574/#575). The
# symptom appears far from the mistake, so the mistake has to be caught here.
#
# Rules enforced (implemented in single-process scripts/check-tmux-socket.mjs):
#
#   1. Rust: no tmux process spawned outside crates/nession-tmux/src/process.rs.
#      Three spawn forms count, and the second one is the point:
#        a. `Command::new("tmux")`            — the literal
#        b. `Command::new(<expression>)`      — e.g. `&self.tmux_bin`. A gate
#           matching only literals reported SessionManager as clean while all 14
#           of its create/kill/list calls used a variable.
#        c. `CommandBuilder::new("tmux")`     — portable-pty's separate API
#      The constructor match is boundary-anchored: `TmuxCommand::new(..)` is the
#      SDK's own addressed builder, not std/tokio/portable-pty process
#      construction, and must not be mistaken for a bypass.
#   2. Shell/TS: a `tmux` invocation in scripts/**, e2e/**, deploy/** or the
#      justfile must carry `-S`.
#   3. Nothing may *set* TMUX_TMPDIR. It is not an isolation mechanism: tmux
#      ignores it whenever $TMUX is set — i.e. whenever anything runs from
#      inside a tmux session — and silently uses the default socket instead
#      (measured, #574). Naming it in order to strip it (`env_remove`) is the
#      remedy, not the offence, so only assignment forms are flagged.
#
# Escape hatch for rule 1b: a `Command::new(<var>)` that provably does not spawn
# tmux can carry a `// not-tmux: <reason>` marker on the same line or within the
# three lines above it. Deliberately per-line and self-documenting — a path-wide
# exemption would also cover the next spawn added to that file.
#
# Usage:
#   ./scripts/check-tmux-socket.sh               # check the tree
#   ./scripts/check-tmux-socket.sh --list        # print what is scanned
#   ./scripts/check-tmux-socket.sh --root <dir>  # check an isolated root directory

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
if ! command -v node >/dev/null 2>&1; then
    echo "error: node is required to run scripts/check-tmux-socket.sh" >&2
    exit 2
fi

exec node "${SCRIPT_DIR}/check-tmux-socket.mjs" "$@"
