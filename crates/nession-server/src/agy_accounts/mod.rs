//! Server-managed encrypted AGY multi-account library, login flow coordinator,
//! and pre-start activation helpers (#5835).

pub mod activation;
pub mod crypto;
pub mod login_flows;
pub mod service;

pub use crypto::{decrypt_bundle, encrypt_bundle, AgyMasterKey, OpaqueAgyTokenBundle};
pub use login_flows::{AgyLoginFlowRecord, AgyLoginFlowStore};
pub use service::{AgyAccountService, AgyAccountServiceError};
