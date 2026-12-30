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

/// Environment variable that instructs AGY (1.6.x+) to emit native OSC 7501
/// program status frames unconditionally without interactive query round-trips (#5807).
pub const AGY_CLI_OSC7501_ENV: &str = "AGY_CLI_OSC7501";
/// Value injected for [`AGY_CLI_OSC7501_ENV`].
pub const AGY_CLI_OSC7501_ON: &str = "on";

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

/// Environment variables injected into a new or upgraded Nession Session so
/// manual `agy` invocations emit instance-fenced hook events and native OSC 7501
/// terminal status frames (#5691, #5807).
pub(crate) fn env_for(session_name: &str, instance_id: &str) -> Vec<(String, String)> {
    let mut vars = vec![(
        AGY_CLI_OSC7501_ENV.to_string(),
        AGY_CLI_OSC7501_ON.to_string(),
    )];
    if let Some(history) = history_file_for(session_name, instance_id) {
        vars.push((
            AGY_BINDING_HISTORY_ENV.to_string(),
            history.to_string_lossy().into_owned(),
        ));
    }
    vars
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agy_hook_env_matches_reader_path_and_fences_instances() {
        let env = env_for("nession-test-agy", "inst-a");
        assert_eq!(env.len(), 2);
        assert!(env.contains(&(
            AGY_CLI_OSC7501_ENV.to_string(),
            AGY_CLI_OSC7501_ON.to_string(),
        )));
        let history_entry = env
            .iter()
            .find(|(k, _)| k == AGY_BINDING_HISTORY_ENV)
            .expect("history env entry");
        assert_eq!(
            PathBuf::from(&history_entry.1),
            history_file_for("nession-test-agy", "inst-a").expect("bindings dir")
        );

        let root = Path::new("/state/agy-bindings");
        assert_ne!(
            history_file_for_in(root, "s", "inst-a"),
            history_file_for_in(root, "s", "inst-b")
        );
    }
}
