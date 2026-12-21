use super::v1::*;
use crate::contracts::file::v1::FileEntry;

fn entry(name: &str, full_path: &str) -> FileEntry {
    FileEntry {
        name: name.to_string(),
        path: name.to_string(),
        full_path: full_path.to_string(),
        is_dir: true,
        size: 0,
        modified: 0,
        mime_type: "inode/directory".to_string(),
        is_binary: false,
    }
}

#[test]
fn a_response_omits_absent_optional_fields() {
    let response = DirectoryListResponse {
        repository: None,
        success: true,
        path: Some("/Users/me/code".to_string()),
        entries: vec![entry("nession", "/Users/me/code/nession")],
        truncated: true,
        error: None,
        error_kind: None,
    };
    let value = serde_json::to_value(response).unwrap();
    assert_eq!(value["success"], true);
    assert_eq!(value["truncated"], true);
    assert!(value.get("error").is_none());
    assert!(value.get("error_kind").is_none());
}

#[test]
fn a_refusal_carries_its_kind() {
    let response = DirectoryListResponse::refused(
        DirectoryErrorKind::PermissionDenied,
        "the host refused the read",
    );
    let value = serde_json::to_value(response).unwrap();
    assert_eq!(value["success"], false);
    assert_eq!(value["error_kind"], "permission_denied");
    assert!(value["entries"].as_array().unwrap().is_empty());
}

#[test]
fn limits_are_clamped_to_the_one_bound_pair() {
    assert_eq!(
        effective_directory_limit(None),
        DIRECTORY_LIST_DEFAULT_LIMIT
    );
    assert_eq!(effective_directory_limit(Some(0)), 1);
    assert_eq!(effective_directory_limit(Some(10)), 10);
    assert_eq!(
        effective_directory_limit(Some(u32::MAX)),
        DIRECTORY_LIST_MAX_LIMIT
    );
}

#[test]
fn absolute_path_shapes_cover_posix_windows_and_unc_roots() {
    assert!(is_absolute_agent_path("/Users/me"));
    assert!(is_absolute_agent_path("C:\\Users\\me"));
    assert!(is_absolute_agent_path("c:/Users/me"));
    assert!(is_absolute_agent_path("\\\\host\\share"));
    assert!(!is_absolute_agent_path(""));
    assert!(!is_absolute_agent_path("Users/me"));
    assert!(!is_absolute_agent_path("C:relative"));
}
