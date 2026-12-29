//! Re-export of the single canonical `PromptComposer` owned by
//! `nession_protocol::contracts::worker::prompt_composer` (#5770, #5771).

pub use nession_protocol::contracts::worker::prompt_composer::{
    PromptComposer, ResolvedWorkContext, MAX_WORK_BODY_CHARS, WORK_PLACEHOLDER,
};
