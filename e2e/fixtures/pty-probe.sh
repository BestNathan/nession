#!/bin/sh
#
# pty-probe — a deterministic terminal-mode probe (#1096).
#
# Puts the PTY into one terminal mode, announces itself, then echoes every byte
# it receives with `cat -v` so a browser test can read control characters back
# out of xterm's buffer. That is the whole job: the requirement asks for
# something that can "intentionally toggle terminal modes and report the exact
# bytes it receives", without a real Claude Code/Codex account and without
# depending on any application being installed.
#
# It is deliberately a POSIX shell script. The e2e environment already installs
# nothing but tmux, and a fixture that needs a toolchain is a fixture that rots.
#
# usage:  pty-probe.sh <mode>
#
#   normal            no mode — the control case
#   appcursor         DECSET 1   — application cursor keys
#   bracketed-paste   DECSET 2004
#   mouse-vt200       DECSET 1000
#   mouse-sgr         DECSET 1000 + 1006
#   altscreen         DECSET 1049
#   mouse-x10         reset + DECSET 9 + 1006
#   mouse-drag        reset + DECSET 1002 + 1006
#   mouse-any         reset + DECSET 1003 + 1006
#   alt-none          reset + DECSET 1049
#   alt-mouse-x10     reset + DECSET 1049 + 9 + 1006
#   alt-mouse-vt200   reset + DECSET 1049 + 1000 + 1006
#   alt-mouse-drag    reset + DECSET 1049 + 1002 + 1006
#   alt-mouse-any     reset + DECSET 1049 + 1003 + 1006
#
# Prints `PTY-PROBE READY <mode>` once the mode is set. Everything typed after
# that comes back through `cat -v`: `ESC O A` reads as `^[OA`, `ESC [ A` as
# `^[[A`, and Ctrl-C as `^C` — which is how a test tells the two cursor-key
# encodings apart, and is the distinction the whole requirement turns on.
#
# `cat -v` never exits on its own; the test ends the probe with Ctrl-C, which
# is why the mode is restored on the way *in* rather than by a trap — `exec`
# replaces this shell, so there is no later point at which to restore it. The
# test resets the mode itself before the next case.

set -eu

mode="${1:-normal}"
reset_modes='\033[?9l\033[?1000l\033[?1002l\033[?1003l\033[?1006l\033[?1049l'

case "$mode" in
  normal)           ;;
  appcursor)        printf '\033[?1h' ;;
  bracketed-paste)  printf '\033[?2004h' ;;
  mouse-vt200)      printf '\033[?1000h' ;;
  mouse-sgr)        printf '\033[?1000h\033[?1006h' ;;
  altscreen)        printf '\033[?1049h' ;;
  mouse-x10)        printf "${reset_modes}\033[?9h\033[?1006h" ;;
  mouse-drag)       printf "${reset_modes}\033[?1002h\033[?1006h" ;;
  mouse-any)        printf "${reset_modes}\033[?1003h\033[?1006h" ;;
  alt-none)         printf "${reset_modes}\033[?1049h" ;;
  alt-mouse-x10)    printf "${reset_modes}\033[?1049h\033[?9h\033[?1006h" ;;
  alt-mouse-vt200)  printf "${reset_modes}\033[?1049h\033[?1000h\033[?1006h" ;;
  alt-mouse-drag)   printf "${reset_modes}\033[?1049h\033[?1002h\033[?1006h" ;;
  alt-mouse-any)    printf "${reset_modes}\033[?1049h\033[?1003h\033[?1006h" ;;
  *)
    printf 'pty-probe: unknown mode: %s\n' "$mode" >&2
    exit 2
    ;;
esac

printf 'PTY-PROBE READY %s\n' "$mode"

exec cat -v
