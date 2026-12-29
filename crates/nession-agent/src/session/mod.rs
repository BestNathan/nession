//! Agent Session ownership boundary (#2469 slice 3).

pub mod activity;
#[doc(hidden)]
pub mod capture;
pub(crate) mod create_receipt;
pub mod events;
pub mod identity;
pub mod metadata;
pub(crate) mod parent;
#[doc(hidden)]
pub mod process_discovery;
pub mod registry;
#[doc(hidden)]
pub mod scoped_input;
pub mod service;
pub mod terminal;
pub(crate) mod tmux_query;
