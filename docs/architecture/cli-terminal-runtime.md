# Native CLI Terminal Runtime (`#4695`)

> Requirement: [GitHub #4695](https://github.com/BestNathan/nession/issues/4695).
> Design baselines: [Fixed-column terminal sizing](../design/terminal/terminal-sizing.md),
> [Multi-client terminal ownership](../design/terminal/multi-client-ownership.md),
> [Terminal engine](terminal-engine.md).

`nession sessions attach` is a **native TTY adapter and terminal protocol runtime**, not a VT renderer. The host Terminal Emulator (Terminal.app, iTerm2, Ghostty, etc.) owns VT parsing, grid layout, cursor rendering, fonts, and terminal-mode-generated input; the Agent and its private tmux Session own canonical Session screen state, fixed column width, `ControlLease`, stream sequencing, and PTY input application.

## Module Ownership (`crates/nession-cli/src/terminal/`)

| Module | Owns |
|---|---|
| `tty.rs` | `RawTerminal` RAII guard (validates TTY & non-zero geometry, snapshots Unix `termios` before raw-mode mutation, restores saved `termios` and alternate screen even on partial setup failure; never unconditionally enables mouse capture) |
| `io.rs` | One lifetime-long raw-byte reader thread (`RawInputReader` using Unix `libc::poll` + wake pipe) and one dedicated ordered bounded stdout writer (`BoundedStdoutWriter` with byte cap and explicit backpressure timeout); both workers stop and join *before* `RawTerminal` restores modes |
| `escape.rs` | Raw-byte SSH-style line-boundary local escape (`~.` detach, `~~` literal `~`, `~c` take control), bracketed paste (`\x1b[200~`…`\x1b[201~`) tracking across chunk splits, and `#4872` interactive `Ctrl+D` (`0x04`) policy outside paste |
| `attach.rs` | `AttachState` lifecycle and strict positive receipt verification for both P2P (`agent.attach` `ok`) and Relay (`server.session.relay.ready`) with bounded pre-receipt frame retention and explicit `needs_bootstrap: Some(true)` |
| `control.rs` | `ControlState` (`agent.terminal.control.acquire`, `agent.terminal.control.changed`, generation fencing, passive reconnect never steals control) and `GeometryPolicy` (fixed `terminal_cols` enforcement, Observer row check, pause/resume on mismatch) |
| `stream.rs` | `StreamConsumer` consuming `agent.terminal.output` and `agent.terminal.resize` in one ordered `(stream_epoch, stream_seq)` timeline, bootstrap `cut_consistency`/`fidelity`/`truncated` validation, gap detection → `agent.terminal.stream.resume`, and `agent.terminal.reconcile-required` |
| `input_queue.rs` | `#1307` generation-scoped bounded `PendingInputQueue` (`input_epoch`/`seq_start`/`seq_end`), `agent.terminal.input.ack` reconciliation, and refusal to blindly replay across uncertain epoch/lease/session/expiry boundaries |
| `reconnect.rs` | `ReconnectPolicy` (finite retries, bounded exponential backoff, heartbeat/liveness) and `PinnedAttachContext` (pinned Server/Session/route/subscription identity immune to live Profile edits) |

## Explicit Boundaries & Limitations

1. **OS Write Progress ≠ Emulator Parser Completion**: Writing and flushing bytes to local `stdout` proves only OS pipe/TTY acceptance, **not** that the external host Terminal Emulator has parsed or rendered those bytes. Therefore, the native CLI **never** emits `agent.terminal.output.applied` or `client.terminal.output.progress`.
2. **Fixed-Column Geometry (`#2487`)**: The Agent's `terminal_cols` is canonical and never mutated by the CLI. External emulators cannot be assumed to support font-fit or programmatic window resize; when local TTY geometry cannot faithfully represent the shared grid, the CLI visibly pauses fidelity-dependent forwarding with an actionable required-dimension notice until `SIGWINCH` confirms compatibility.
3. **Interactive `Ctrl+D` vs Raw Bytes (`#4872`)**: Plain interactive `0x04` outside bracketed paste is consumed locally before forwarding so an accidental `Ctrl+D` does not terminate the remote shell; `Ctrl+B` (remote tmux prefix), `Ctrl+C`, UTF-8, application cursor keys, modified keys, mouse reports, terminal replies, and pasted `0x04`/`~.` are forwarded in order.
4. **Session Survival & Signals**: Detaching (`Enter` then `~.`), receiving catchable termination signals (`SIGINT`, `SIGTERM`, `SIGHUP`), or exhausting bounded reconnect retries restores local `termios` cleanly and leaves the remote Agent/tmux Session alive. No promise is made for `SIGKILL` or power loss.
5. **Verification Scope**: Isolated PTY integration tests prove exact wire protocol, raw byte order, termios restoration, dual-peer `ControlLease`/geometry, stream/ACK reconciliation, and reconnect on native macOS/Linux runners; they do not claim physical visual rendering parity across arbitrary host terminal emulators.
