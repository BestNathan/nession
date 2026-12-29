//! Worker V1 domain module (#5770): reusable execution configuration
//! templates, pure-reference Work context resolution, canonical prompt
//! composition, and unified Session launch orchestration.

pub mod launcher;
pub mod prompt_composer;
pub mod service;
pub mod work_resolver;

pub use launcher::{WorkerLaunchOutcome, WorkerLauncher};
pub use prompt_composer::{PromptComposer, ResolvedWorkContext};
pub use service::{WorkerService, WorkerServiceError};
pub use work_resolver::{LiveWorkContextResolver, WorkContextResolver};
