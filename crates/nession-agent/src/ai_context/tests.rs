//! Isolated unit & security-negative tests for `ai_context` (`#3251` SC-02).

use std::time::Duration;

use tempfile::TempDir;

use super::context::{AuthorizedSessionContext, ContextError, ObservedSessionEnv};
use super::fs_util::{
    check_no_symlink_cycle, compute_directory_digest, copy_dir_bounded, ensure_within_root,
    replace_dir_atomic, validate_relative_path, validate_resource_name, write_file_atomic,
    AdvisoryFileLock, PreviewTokenError, ScopedPreviewTokenStore,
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
fn from_observed_env_supports_custom_dirs_and_rejects_bad_paths() {
    let home = TempDir::new().expect("home");
    let claude = home.path().join("custom-claude");
    let codex = home.path().join("custom-codex");
    let agy = home.path().join("custom-agy");
    let ctx = AuthorizedSessionContext::from_observed_env(ObservedSessionEnv {
        agent_id: "agent-1".into(),
        session_id: "agent-1:s1".into(),
        session_name: "s1".into(),
        instance_id: "inst-1".into(),
        os_user: Some("alice".into()),
        home_env: Some(home.path().to_string_lossy().into_owned()),
        claude_config_dir_env: Some(claude.to_string_lossy().into_owned()),
        codex_home_env: Some(codex.to_string_lossy().into_owned()),
        agy_config_dir_env: Some(agy.to_string_lossy().into_owned()),
    })
    .expect("valid custom env");
    assert_eq!(ctx.os_user, "alice");
    assert_eq!(ctx.claude_config_dir, claude);
    assert_eq!(ctx.claude_state_file, claude.join(".claude.json"));
    assert_eq!(ctx.codex_home, codex);
    assert_eq!(ctx.agy_config_dir, agy);

    let err_rel = AuthorizedSessionContext::from_observed_env(ObservedSessionEnv {
        agent_id: "agent-1".into(),
        session_id: "agent-1:s1".into(),
        session_name: "s1".into(),
        instance_id: "inst-1".into(),
        os_user: None,
        home_env: Some("relative/home".into()),
        claude_config_dir_env: None,
        codex_home_env: None,
        agy_config_dir_env: None,
    });
    assert!(err_rel.is_err());

    let missing_home = home.path().join("does-not-exist");
    let err_missing = AuthorizedSessionContext::from_observed_env(ObservedSessionEnv {
        agent_id: "agent-1".into(),
        session_id: "agent-1:s1".into(),
        session_name: "s1".into(),
        instance_id: "inst-1".into(),
        os_user: None,
        home_env: Some(missing_home.to_string_lossy().into_owned()),
        claude_config_dir_env: None,
        codex_home_env: None,
        agy_config_dir_env: None,
    });
    assert!(err_missing.is_err());
}

#[test]
fn fs_util_lock_atomic_write_digest_copy_and_idempotency() {
    let dir = TempDir::new().expect("dir");
    let root = std::fs::canonicalize(dir.path()).expect("canon");
    let lock_path = root.join("sub/state.lock");
    let _lock = AdvisoryFileLock::acquire(&lock_path).expect("lock");

    let file = root.join("src/SKILL.md");
    write_file_atomic(&file, b"# Skill\n", Some(0o644)).expect("write");
    assert_eq!(std::fs::read_to_string(&file).expect("read"), "# Skill\n");

    let src_dir = root.join("src");
    let dst_dir = root.join("dst");
    let digest_a = compute_directory_digest(&src_dir, 50, 1024 * 1024).expect("digest");
    assert_eq!(digest_a.file_count, 1);
    assert!(digest_a.total_bytes > 0);
    copy_dir_bounded(&src_dir, &dst_dir, 50, 1024 * 1024).expect("copy");
    let digest_b = compute_directory_digest(&dst_dir, 50, 1024 * 1024).expect("digest dst");
    assert_eq!(digest_a.revision, digest_b.revision);

    assert!(ensure_within_root(&root, &dst_dir).is_ok());
    assert!(ensure_within_root(&root, std::path::Path::new("/")).is_err());

    let store: ScopedPreviewTokenStore<&str, String> =
        ScopedPreviewTokenStore::new(Duration::from_secs(60));
    assert_eq!(store.lookup_idempotency("s1", "i1", "c1", "k1"), None);
    store.record_idempotency("s1", "i1", "c1", "k1", "ok".to_string());
    assert_eq!(
        store.lookup_idempotency("s1", "i1", "c1", "k1").as_deref(),
        Some("ok")
    );
    assert_eq!(store.lookup_idempotency("s1", "i2", "c1", "k1"), None);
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
