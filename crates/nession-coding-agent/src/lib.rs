//! Provider-neutral Coding Agent Runtime contracts on the owning Nession Agent.

pub mod client;
mod endpoint;
pub mod event_stream;
mod history;
mod model;
pub mod protocol;
mod provider;
mod pty;
pub mod read_model;
pub mod read_pagination;
pub mod replay;
mod service;
mod service_unified;
pub mod skill_assets;
pub mod tools;
pub mod unified;
pub mod workspace_trust;

pub use endpoint::{dispatch_websocket, Endpoint};
pub use event_stream::{conversation_scope, session_scope, CodingAgentEventStream};
pub use history::{HistoryScopeResolver, HistorySelector};
pub use model::*;
pub use nession_protocol::contracts::coding_agent::CodingAgentProviderId;
pub use provider::{HistorySnapshot, MessageSnapshot, Provider, RuntimeControlOperation};
pub use pty::{
    normalize_pty_prompt_for_readback, validate_managed_pty_prompt, InteractivePtyDriver,
    PtyKeyProfile, PtyReadbackBaseline, PtyReadbackConfirmation, PtyReadbackVerifier,
    PtyScreenClassifier, PtyScreenState, PtyTransport, ValidatedPtyPrompt, BRACKETED_PASTE_END,
    BRACKETED_PASTE_START, MAX_PTY_PROMPT_BYTES,
};
pub use replay::{
    is_transient_infrastructure_refusal, PermissionDecisionOutcome, ReceiptClassification,
    ReceiptOperation, ReceiptOutcome, ReceiptRecord, ReceiptStore, ReceiptStoreConfig,
};
pub use service::{CodingAgentService, MutationAuthority};
pub use service_unified::observed_binding_from_runtime;
mod terminal;
pub use terminal::{TerminalAdapter, TerminalControl, TerminalInput};
pub use workspace_trust::{
    atomic_write_file, authorize_trust_path, resolve_config_file, with_advisory_flock,
    TrustOutcome, UntrustOutcome, WorkspaceTrustAdapter, WorkspaceTrustContext,
    WorkspaceTrustError,
};

#[cfg(test)]
mod unified_tests;
