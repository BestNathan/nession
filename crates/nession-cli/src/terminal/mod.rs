//! Native CLI terminal runtime for `nession sessions attach` (`#4695`).
//!
//! Modular layout:
//! - [`tty`]: owned native TTY adapter and RAII termios/mode restoration
//! - [`escape`]: raw-byte SSH-style local escape (`~.`, `~~`, `~c`), bracketed
//!   paste tracking, and `#4872` interactive `Ctrl+D` policy
//! - [`io`]: single lifetime-long raw-byte reader and bounded ordered stdout writer
//! - [`attach`]: attach lifecycle state machine and positive P2P/Relay receipt validation
//! - [`raw`]: bidirectional terminal session runtime, transport trait, and wire helpers

pub mod attach;
pub mod escape;
pub mod io;
pub mod raw;
pub mod tty;

pub use attach::{AttachReceipt, AttachState, ControlRole};
pub use raw::{ExitReason, TerminalSession, TerminalTransport};
pub use tty::{RawTerminal, TtySize};
