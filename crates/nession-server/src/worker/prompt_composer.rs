//! Re-export of the single canonical `PromptComposer` owned by
//! `nession_protocol::contracts::worker::prompt_composer` (#5770, #5771).

pub use nession_protocol::contracts::worker::prompt_composer::{
    PromptComposer, ResolvedWorkContext, WORK_ID_PLACEHOLDER, WORK_ISSUE_NUMBER_PLACEHOLDER,
    WORK_KIND_PLACEHOLDER, WORK_PLACEHOLDER, WORK_REF_PLACEHOLDER, WORK_REPO_PLACEHOLDER,
    WORK_TITLE_PLACEHOLDER,
};
