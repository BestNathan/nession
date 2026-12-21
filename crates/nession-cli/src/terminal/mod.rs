//! Native CLI terminal runtime for `nession sessions attach` (`#4695`).
//!
//! Modular layout:
//! - [`tty`]: owned native TTY adapter and RAII termios/mode restoration
//! - [`escape`]: raw-byte SSH-style local escape (`~.`, `~~`, `~c`), bracketed
//!   paste tracking, and `#4872` interactive `Ctrl+D` policy
//! - [`io`]: single lifetime-long raw-byte reader and bounded ordered stdout writer
//! - [`attach`]: attach lifecycle state machine and positive P2P/Relay receipt validation
//! - [`control`]: ControlLease transitions, generation fencing, and fixed-column geometry policy
//! - [`stream`]: ordered `(stream_epoch, stream_seq)` timeline, bootstrap validation, and reconcile
//! - [`input_queue`]: `#1307` generation-scoped bounded pending input queue and ACK reconciliation
//! - [`reconnect`]: bounded reconnect backoff, pinned connection context, and liveness timeouts
//! - [`raw`]: bidirectional terminal session runtime, transport trait, and wire helpers

pub mod attach;
pub mod control;
pub mod escape;
pub mod input_queue;
pub mod io;
pub mod raw;
pub mod reconnect;
pub mod stream;
pub mod tty;

pub use attach::{AttachReceipt, AttachState, ControlRole};
pub use control::{ControlState, GeometryPolicy, GeometryVerdict};
pub use input_queue::{InputAckOutcome, InputReconcileOutcome, PendingInputQueue};
pub use raw::{ExitReason, TerminalSession, TerminalTransport};
pub use reconnect::{PinnedAttachContext, ReconnectPolicy};
pub use stream::{StreamAction, StreamConsumer};
pub use tty::{RawTerminal, TtySize};
