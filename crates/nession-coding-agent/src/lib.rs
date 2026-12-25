//! Provider-neutral Coding Agent Runtime contracts on the owning Nession Agent.

pub mod client;
mod endpoint;
mod history;
mod model;
pub mod protocol;
mod provider;
mod pty;
pub mod read_model;
pub mod read_pagination;
pub mod replay;
mod service;
pub mod skill_assets;
pub mod tools;

pub use endpoint::{dispatch_websocket, Endpoint};
pub use history::{HistoryScopeResolver, HistorySelector};
pub use model::*;
pub use provider::{HistorySnapshot, MessageSnapshot, Provider, RuntimeControlOperation};
pub use pty::{
    InteractivePtyDriver, PtyKeyProfile, PtyReadbackBaseline, PtyReadbackConfirmation,
    PtyReadbackVerifier, PtyScreenClassifier, PtyScreenState, PtyTransport,
};
pub use replay::{
    is_transient_infrastructure_refusal, ReceiptClassification, ReceiptOperation, ReceiptOutcome,
    ReceiptRecord, ReceiptStore, ReceiptStoreConfig,
};
pub use service::{CodingAgentService, MutationAuthority};
mod terminal;
pub use terminal::{TerminalAdapter, TerminalControl, TerminalInput};
