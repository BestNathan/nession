//! `git.diff` / v3.
//!
//! v2 requires a repository snapshot on every answer, because a client that
//! might stage the reviewed bytes must be able to prove what it reviewed. That
//! is right for the three mutable sources (`HEAD -> WORKTREE`, `HEAD -> INDEX`,
//! `INDEX -> WORKTREE`), and wrong for a historical commit: the bytes of
//! `parent -> commit` cannot change, so scanning the working tree to produce a
//! token is pure cost and proves nothing about the patch (#4456).
//!
//! v3 keeps the v2 request shape and makes exactly one field optional:
//! `snapshot` is present for a mutable source and absent for an immutable one.
//! It is a **successor**, not a weakening: a mutation still carries the token
//! it reviewed, and the Agent still refuses a stale one. No token is fabricated
//! for the immutable case, because there is no mutable state to identify.
//!
//! v1 and v2 are unchanged; a peer that does not offer v3 resolves to v2 and
//! keeps its mandatory snapshot.

use serde::{Deserialize, Serialize};

use crate::protocol::diff::v1::FileDiff;
use crate::protocol::diff::v2::DiffSourceV2;
use crate::protocol::{GitResponseV1, GitSnapshotV1, SessionTargetV1};

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema))]
pub struct DiffRequestV3 {
    #[serde(flatten)]
    pub target: SessionTargetV1,
    /// Repository-relative. Validated agent-side before git runs.
    pub path: String,
    pub source: DiffSourceV2,
}

/// The patch, and the mutable state it was read from when one exists.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema))]
pub struct DiffOkV3 {
    pub diff: FileDiff,
    /// `Some` for `Worktree`/`Staged`/`Unstaged`, read **before** the patch so
    /// the token can only be older than the bytes the client sees. `None` for
    /// an immutable historical commit, which has no mutable state to identify.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<GitSnapshotV1>,
}

pub type DiffResponseV3 = GitResponseV1<DiffOkV3>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mutable_sources_keep_the_v2_request_shape() {
        let request: DiffRequestV3 = serde_json::from_value(serde_json::json!({
            "session": "s",
            "path": "src/lib.rs",
            "source": {"kind": "unstaged"}
        }))
        .unwrap();
        assert_eq!(request.source, DiffSourceV2::Unstaged);
    }

    #[test]
    fn an_immutable_answer_omits_the_snapshot_instead_of_fabricating_one() {
        let response = DiffResponseV3::Ok {
            data: DiffOkV3 {
                diff: FileDiff {
                    path: "a.txt".to_string(),
                    text: String::new(),
                    binary: false,
                    truncated_bytes: 0,
                    truncated: false,
                },
                snapshot: None,
            },
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["state"], "ok");
        assert!(
            value.get("snapshot").is_none(),
            "an immutable source must not carry a made-up token: {value}"
        );
    }

    #[test]
    fn a_mutable_answer_carries_the_reviewed_state() {
        let response = DiffResponseV3::Ok {
            data: DiffOkV3 {
                diff: FileDiff {
                    path: "a.txt".to_string(),
                    text: String::new(),
                    binary: false,
                    truncated_bytes: 0,
                    truncated: false,
                },
                snapshot: Some(GitSnapshotV1 {
                    token: "token".to_string(),
                    head: None,
                    root: "/repo".to_string(),
                }),
            },
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["snapshot"]["token"], "token");
    }
}
