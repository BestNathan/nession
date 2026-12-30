//! `worker` contracts — reusable Server-owned execution configuration
//! templates with optional Work prompt augmentation (#5770).

pub mod prompt_composer;
pub mod v1;

#[cfg(test)]
mod tests;
