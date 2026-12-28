//! Isolated unit & security-negative tests for `ai_context` (`#3251` SC-02).

use std::time::Duration;

use tempfile::TempDir;

use super::context::{AuthorizedSessionContext, ContextError, ObservedSessionEnv};
use super::fs_util::{
    check_no_symlink_cycle, replace_dir_atomic, validate_relative_path, validate_resource_name,
    PreviewTokenError, ScopedPreviewTokenStore,
};

#[test]
fn unobservable_home_refuses_without_falling_back_to_daemon_home() {
    let err = AuthorizedSessionContext::from_observed_env(ObservedSessionEnv {
        agent_id: "agent-1".into(),
        session_id: "agent-1:s1".into(),
        session_name: "s1".into(),
        instance_id: "inst-1".into(),
        os_user: Some("alice".into()),
        home_env: None,
        claude_config_dir_env: None,
        codex_home_env: None,
        agy_config_dir_env: None,
    })
    .expect_err("missing HOME must fail closed");
    assert!(matches!(err, ContextError::ContextUnavailable(_)));
}

#[test]
fn distinct_homes_yield_distinct_context_keys_and_instance_ids() {
    let home_a = TempDir::new().expect("home_a");
    let home_b = TempDir::new().expect("home_b");
    let ctx_a1 = AuthorizedSessionContext::for_test(
        "agent-1",
        "agent-1:s1",
        "inst-1",
        "alice",
        home_a.path().to_path_buf(),
    );
    let ctx_a2 = AuthorizedSessionContext::for_test(
        "agent-1",
        "agent-1:s2",
        "inst-2",
        "alice",
        home_a.path().to_path_buf(),
    );
    let ctx_b = AuthorizedSessionContext::for_test(
        "agent-1",
        "agent-1:s3",
        "inst-3",
        "bob",
        home_b.path().to_path_buf(),
    );

    assert_eq!(ctx_a1.context_key, ctx_a2.context_key);
    assert_eq!(
        ctx_a1.scoped_instance_id("skill", "global", "demo"),
        ctx_a2.scoped_instance_id("skill", "global", "demo")
    );
    assert_ne!(ctx_a1.context_key, ctx_b.context_key);
    assert_ne!(
        ctx_a1.scoped_instance_id("skill", "global", "demo"),
        ctx_b.scoped_instance_id("skill", "global", "demo")
    );
}

#[test]
fn rejects_path_traversal_and_invalid_names() {
    for bad in [
        "",
        ".",
        "..",
        "../escape",
        "a/b",
        "a\\b",
        "-leading",
        "a\0b",
    ] {
        assert!(
            validate_resource_name(bad).is_err(),
            "expected reject: {bad:?}"
        );
    }
    for good in ["review-go", "code_review.v1", "docs123"] {
        assert!(
            validate_resource_name(good).is_ok(),
            "expected accept: {good:?}"
        );
    }
    for bad_rel in [
        "",
        "/etc/passwd",
        "../secret",
        "scripts/../../outside",
        "a\\b",
    ] {
        assert!(
            validate_relative_path(bad_rel).is_err(),
            "expected reject: {bad_rel:?}"
        );
    }
    assert!(validate_relative_path("references/guide.md").is_ok());
}

#[cfg(unix)]
#[test]
fn detects_symlink_cycle() {
    let dir = TempDir::new().expect("tempdir");
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    std::os::unix::fs::symlink(&b, &a).expect("symlink a->b");
    std::os::unix::fs::symlink(&a, &b).expect("symlink b->a");
    let err = check_no_symlink_cycle(&a).expect_err("must detect cycle");
    assert!(err.contains("cycle"), "unexpected error: {err}");
}

#[test]
fn preview_token_store_enforces_incarnation_context_and_ttl() {
    let store: ScopedPreviewTokenStore<&str, &str> =
        ScopedPreviewTokenStore::new(Duration::from_secs(60));
    let (tok, _) = store.issue("s1", "inst-1", "ctx-a", "payload");

    assert_eq!(
        store.validate_and_consume(&tok, "s1", "inst-2", "ctx-a"),
        Err(PreviewTokenError::ContextMismatch)
    );
    assert_eq!(
        store.validate_and_consume(&tok, "s1", "inst-1", "ctx-b"),
        Err(PreviewTokenError::ContextMismatch)
    );

    let (expired, _) = store.issue("s1", "inst-1", "ctx-a", "old");
    store.expire_for_test(&expired);
    assert_eq!(
        store.validate_and_consume(&expired, "s1", "inst-1", "ctx-a"),
        Err(PreviewTokenError::Expired)
    );

    assert_eq!(
        store.validate_and_consume(&tok, "s1", "inst-1", "ctx-a"),
        Ok("payload")
    );
    assert_eq!(
        store.validate_and_consume(&tok, "s1", "inst-1", "ctx-a"),
        Err(PreviewTokenError::Invalid)
    );
}

#[test]
fn replace_dir_atomic_preserves_existing_content_on_missing_staged_dir() {
    let dir = TempDir::new().expect("tempdir");
    let target = dir.path().join("skill-a");
    std::fs::create_dir_all(&target).expect("mkdir");
    std::fs::write(target.join("SKILL.md"), "original").expect("write");

    let missing_stage = dir.path().join("does-not-exist");
    assert!(replace_dir_atomic(&target, &missing_stage).is_err());
    assert_eq!(
        std::fs::read_to_string(target.join("SKILL.md")).expect("read back"),
        "original"
    );
}
