---
title: "Native CLI terminal runtime and protocol convergence"
description: "Native TTY raw-byte adapter, RAII termios restoration, positive P2P/Relay attach receipts, ControlLease, fixed-column geometry, ordered stream/ACK reconciliation, and bounded reconnect for nession sessions attach"
topic: terminal
categories: ["architecture","cli","ownership","protocol","recovery","terminal"]
status: verified
created_at: 2026-12-21T20:30:00Z
updated_at: 2026-12-21T20:30:00Z
sources: ["https://github.com/BestNathan/nession/issues/4695","https://github.com/BestNathan/nession/pull/5597","https://github.com/BestNathan/nession/pull/5598","https://github.com/BestNathan/nession/blob/d508ecbba1cac5f7ac50e08d982803c5a7bcc817/docs/architecture/cli-terminal-runtime.md","https://github.com/BestNathan/nession/blob/d508ecbba1cac5f7ac50e08d982803c5a7bcc817/crates/nession-cli/src/terminal/mod.rs"]
---

# Native CLI terminal runtime and protocol convergence

## Decision

`nession sessions attach` is a **native TTY adapter and terminal protocol consumer**, never an embedded VT renderer. The host Terminal Emulator (Terminal.app, iTerm2, Ghostty, etc.) owns VT parsing, grid layout, cursor rendering, fonts, and terminal-mode-generated input; the Agent and its private tmux Session remain the sole authority for canonical Session screen state, fixed column width (`#2487`), `ControlLease` (`#1095`/`#2286`), ordered stream sequencing (`#1645`), and PTY input application (`#1307`).

- **Owned TTY & RAII (`tty.rs`, `io.rs`, `escape.rs`):** Validate TTY attachment and non-zero geometry before mutating state; snapshot Unix `termios` and construct `RawTerminal` *before* enabling raw mode or entering the alternate screen so even partial setup failure restores saved modes. Never unconditionally enable mouse capture. One lifetime-long raw-byte reader (`libc::poll` + wake pipe) and one dedicated bounded stdout writer stop and join *before* TTY restoration. Forward original bytes in order (UTF-8, `Ctrl+B`, `Ctrl+C`, application cursor, modified keys, SGR mouse, terminal replies, bracketed paste). Intercept only SSH-style line-boundary local escapes (`~.` detach, `~~` literal `~`, `~c` take control, disabled inside bracketed paste) and `#4872` plain interactive `Ctrl+D` (`0x04`) outside paste.
- **Positive Attach Receipts (`attach.rs`):** Both P2P (`agent.attach`) and Relay (`server.session.relay.begin`) explicitly request `size_known: Some(true)`, `needs_bootstrap: Some(true)`, and a unique `subscription_id`. Enter interactive mode and print `Attached` only after a matching positive receipt is verified; preserve ordered pre-receipt frames in a bounded buffer and fail closed on `Unconfirmed`, refusal, timeout, overflow, malformed payload, or wrong `session_name`.
- **ControlLease & Fixed-Column Geometry (`control.rs`):** Foreground initial attach acquires control; passive reconnect never steals control. Fence `terminal.input` and `terminal.resize` with `control_generation`; refuse Observer input/resize and invalidate stale pending input on handoff. Never mutate Agent `terminal_cols`; pause fidelity-dependent forwarding with an actionable required-dimension notice on geometry mismatch (including Observer row mismatch) until `SIGWINCH` confirms compatibility.
- **Ordered Stream & Input ACK (`stream.rs`, `input_queue.rs`):** Consume `agent.terminal.output` and `agent.terminal.resize` in one `(stream_epoch, stream_seq)` timeline; validate bootstrap `cut_consistency`, `fidelity`, `truncated`, and Base64; trigger `agent.terminal.stream.resume` on gaps. **OS stdout write/flush is not emulator parser completion:** the native CLI never emits `agent.terminal.output.applied` or `client.terminal.output.progress`. Use `#1307` generation-scoped bounded `PendingInputQueue` (`input_epoch`/`seq_start`/`seq_end`); reconcile `applied_through` on reconnect to avoid duplicate PTY writes after lost ACK, and drop with visible uncertainty rather than blindly replaying across changed epoch/lease/session/expiry boundaries.
- **Bounded Reconnect (`reconnect.rs`):** Detect half-open/EOF routes via heartbeat/liveness, retry with bounded exponential backoff immediately cancellable by `~.` or catchable signals, pin initial Server/Session/route/subscription context against live Profile edits, preserve `#2811` auto vs forced P2P/Relay semantics, and leave the remote tmux Session alive on CLI exit.

## Context and evidence

- Requirement [#4695](https://github.com/BestNathan/nession/issues/4695), landed via PR [#5597](https://github.com/BestNathan/nession/pull/5597) (Phase 1–2) and PR [#5598](https://github.com/BestNathan/nession/pull/5598) (Phase 3–5, Cases, docs) at `main` `d508ecbba1cac5f7ac50e08d982803c5a7bcc817`.
- Canonical architecture: `docs/architecture/cli-terminal-runtime.md`.
- Related terminal ownership: [Terminal parser progress and exception reconciliation](terminal-parser-progress-and-exception-reconciliation.md) (Web parser-applied ACK vs CLI non-emission) and [Web terminal emulator engine and component ownership](web-terminal-emulator-engine-and-component-ownership.md) (xterm engine vs native host emulator, `#4872` interactive `Ctrl+D`).

## Limits / when to revisit

- Isolated PTY integration tests prove exact wire protocol, raw byte ordering, `termios` restoration, dual-peer `ControlLease`/geometry, stream/ACK reconciliation, and reconnect on native macOS/Linux runners; they do not claim physical visual rendering parity across arbitrary host terminal emulators.
- Revisit only if a future protocol unit introduces an explicit OS-write vs parser-applied distinction or an opt-in emulator resize adapter with readback.
