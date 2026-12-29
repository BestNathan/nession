//! Instance-fenced AGY observation hook binding environment derivation (#5691).
//!
//! Mirrors [`crate::claude_binding`]: both the Session launcher (which injects
//! `NESSION_AGY_BINDING_HISTORY`) and the readers (`AgySessionHost` /
//! `TmuxAgySessionContext`) derive the path from this single owner so the hook
//! and reader can never drift or leak across tmux Session recreations.

#[cfg(test)]
use std::path::Path;
use std::path::PathBuf;

use nession_agy::binding::{history_filename_for_instance, AGY_BINDING_HISTORY_ENV};
use nession_common::paths::agent_agy_bindings_dir;

/// The instance-fenced JSONL file path for `session_name`'s AGY hook history.
#[doc(hidden)]
pub fn history_file_for(session_name: &str, instance_id: &str) -> Option<PathBuf> {
    Some(
        agent_agy_bindings_dir()
            .ok()?
            .join(history_filename_for_instance(session_name, instance_id)),
    )
}

/// [`history_file_for`] under an explicit root, for tests.
#[cfg(test)]
pub(crate) fn history_file_for_in(root: &Path, session_name: &str, instance_id: &str) -> PathBuf {
    root.join(history_filename_for_instance(session_name, instance_id))
}

/// Environment variables injected into a new Nession Session so the AGY
/// observation hook can append lifecycle events to this incarnation's file.
pub(crate) fn env_for(session_name: &str, instance_id: &str) -> Vec<(String, String)> {
    let Some(history) = history_file_for(session_name, instance_id) else {
        return Vec::new();
    };
    vec![(
        AGY_BINDING_HISTORY_ENV.to_string(),
        history.to_string_lossy().into_owned(),
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agy_hook_env_matches_reader_path_and_fences_instances() {
        let env = env_for("nession-test-agy", "inst-a");
        assert_eq!(env.len(), 1);
        assert_eq!(env[0].0, AGY_BINDING_HISTORY_ENV);
        assert_eq!(
            PathBuf::from(&env[0].1),
            history_file_for("nession-test-agy", "inst-a").expect("bindings dir")
        );

        let root = Path::new("/state/agy-bindings");
        assert_ne!(
            history_file_for_in(root, "s", "inst-a"),
            history_file_for_in(root, "s", "inst-b")
        );
    }
}
