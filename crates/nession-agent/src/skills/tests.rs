//! Isolated tests for Skills Management (`#3251` SC-02, SC-03, SC-04).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use nession_protocol::contracts::skills::v1::{
    SkillAdapterId, SkillAdapterStatus, SkillErrorKind, SkillInstallSource,
    SkillRequestedShareMode, SkillShareMode,
};
use tempfile::TempDir;

use super::adapter::{SkillAdapter, SkillAdapterRegistry};
use super::manager::SkillManager;
use crate::ai_context::context::AuthorizedSessionContext;

fn write_skill(dir: &Path, name: &str, desc: &str, extra: &[(&str, &str)]) {
    fs::create_dir_all(dir).expect("mkdir skill");
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {desc}\n---\n\n# {name}\n\n{desc}\n"),
    )
    .expect("write SKILL.md");
    for (rel, body) in extra {
        let full = dir.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("mkdir extra");
        }
        fs::write(full, body).expect("write extra");
    }
}

fn init_git_skill_repo(name: &str, desc: &str) -> (TempDir, String) {
    let repo = TempDir::new().expect("repo dir");
    write_skill(
        repo.path(),
        name,
        desc,
        &[
            ("scripts/check.sh", "#!/bin/sh\necho never-executed\n"),
            ("references/notes.md", "# Notes\n"),
        ],
    );
    for args in [
        &["init", "-q"][..],
        &["config", "user.email", "test@example.invalid"][..],
        &["config", "user.name", "Test"][..],
        &["add", "."][..],
        &["commit", "-q", "-m", "initial skill"][..],
    ] {
        let out = Command::new("git")
            .current_dir(repo.path())
            .args(args)
            .output()
            .expect("git cmd");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let sha_out = Command::new("git")
        .current_dir(repo.path())
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("rev-parse");
    let sha = String::from_utf8_lossy(&sha_out.stdout).trim().to_string();
    assert_eq!(sha.len(), 40);
    (repo, sha)
}

#[test]
fn sc02_home_isolation_shared_context_and_no_project_scan() {
    let home_a = TempDir::new().expect("home_a");
    let home_b = TempDir::new().expect("home_b");
    let project = TempDir::new().expect("project");

    write_skill(
        &home_a.path().join(".agents/skills/alpha"),
        "alpha",
        "Home A",
        &[],
    );
    write_skill(
        &home_b.path().join(".agents/skills/beta"),
        "beta",
        "Home B",
        &[],
    );
    // Project-level skill must NEVER appear in user-level inventory.
    write_skill(
        &project.path().join(".claude/skills/proj-only"),
        "proj-only",
        "Project",
        &[],
    );

    let mgr = SkillManager::new();
    let ctx_a1 = AuthorizedSessionContext::for_test(
        "a1",
        "a1:s1",
        "i1",
        "alice",
        home_a.path().to_path_buf(),
    );
    let ctx_a2 = AuthorizedSessionContext::for_test(
        "a1",
        "a1:s2",
        "i2",
        "alice",
        home_a.path().to_path_buf(),
    );
    let ctx_b =
        AuthorizedSessionContext::for_test("a1", "a1:s3", "i3", "bob", home_b.path().to_path_buf());

    let list_a1 = mgr.list_skills(&ctx_a1);
    let list_a2 = mgr.list_skills(&ctx_a2);
    let list_b = mgr.list_skills(&ctx_b);

    let names =
        |resp: &nession_protocol::contracts::skills::v1::SkillsListResponse| -> Vec<String> {
            resp.groups.iter().map(|g| g.name.clone()).collect()
        };
    assert_eq!(names(&list_a1), vec!["alpha"]);
    assert_eq!(names(&list_a2), vec!["alpha"]);
    assert_eq!(names(&list_b), vec!["beta"]);
    assert!(!names(&list_a1).contains(&"proj-only".to_string()));
}

#[test]
fn sc02_same_name_identical_content_does_not_falsely_merge() {
    let home = TempDir::new().expect("home");
    write_skill(
        &home.path().join(".agents/skills/code-review"),
        "code-review",
        "Same desc",
        &[],
    );
    write_skill(
        &home.path().join(".claude/skills/code-review"),
        "code-review",
        "Same desc",
        &[],
    );

    let mgr = SkillManager::new();
    let ctx =
        AuthorizedSessionContext::for_test("a1", "a1:s1", "i1", "alice", home.path().to_path_buf());
    let list = mgr.list_skills(&ctx);
    let cr_groups: Vec<_> = list
        .groups
        .iter()
        .filter(|g| g.name == "code-review")
        .collect();
    assert_eq!(
        cr_groups.len(),
        2,
        "independent same-name skills must stay separate"
    );
    assert!(cr_groups.iter().all(|g| g.name_conflict));
}

#[test]
fn sc02_partial_adapter_error_is_distinct_from_empty() {
    let home = TempDir::new().expect("home");
    write_skill(
        &home.path().join(".agents/skills/good"),
        "good",
        "Healthy",
        &[],
    );
    // Make AGY skills root a regular file to trigger an adapter error.
    fs::create_dir_all(home.path().join(".gemini/config")).expect("mkdir");
    fs::write(home.path().join(".gemini/config/skills"), "not a dir").expect("write");

    let mgr = SkillManager::new();
    let ctx =
        AuthorizedSessionContext::for_test("a1", "a1:s1", "i1", "alice", home.path().to_path_buf());
    let list = mgr.list_skills(&ctx);
    assert!(list.ok);
    assert!(list.groups.iter().any(|g| g.name == "good"));
    assert!(list
        .partial_errors
        .iter()
        .any(|e| e.adapter == SkillAdapterId::Agy));
    let agy_info = list
        .adapters
        .iter()
        .find(|a| a.id == SkillAdapterId::Agy)
        .expect("agy info");
    assert_eq!(agy_info.status, SkillAdapterStatus::Error);
}

#[test]
fn sc03_custom_skill_adapter_registers_without_touching_mcp() {
    struct MockAdapter(PathBuf);
    impl SkillAdapter for MockAdapter {
        fn id(&self) -> SkillAdapterId {
            SkillAdapterId::Global
        }
        fn display_name(&self) -> &str {
            "MockGlobal"
        }
        fn supported_share_modes(&self) -> Vec<SkillShareMode> {
            vec![SkillShareMode::Copy]
        }
        fn resolve_root(&self, _ctx: &AuthorizedSessionContext) -> PathBuf {
            self.0.clone()
        }
    }

    let tmp = TempDir::new().expect("tmp");
    write_skill(&tmp.path().join("custom"), "custom", "Mocked", &[]);
    let mut reg = SkillAdapterRegistry::new();
    reg.register(Arc::new(MockAdapter(tmp.path().to_path_buf())));
    let mgr = SkillManager::with_registry(reg);
    let ctx =
        AuthorizedSessionContext::for_test("a1", "a1:s1", "i1", "alice", tmp.path().to_path_buf());
    let list = mgr.list_skills(&ctx);
    assert_eq!(list.adapters.len(), 1);
    assert_eq!(list.adapters[0].display_name, "MockGlobal");
    assert_eq!(list.groups[0].name, "custom");
}

#[tokio::test]
async fn sc04_git_pinned_install_file_read_share_and_all_negative_cases() {
    let home = TempDir::new().expect("home");
    let (repo, sha) = init_git_skill_repo("review-go", "Go code review checklist");
    let file_url = format!("file://{}", repo.path().display());

    let mgr = SkillManager::new();
    let ctx =
        AuthorizedSessionContext::for_test("a1", "a1:s1", "i1", "alice", home.path().to_path_buf());

    // 1. Install SHA-pinned Git skill into Claude without npm/Node
    let installed = mgr
        .install_skill(
            &ctx,
            SkillAdapterId::Claude,
            SkillInstallSource::GitPinned {
                repo_url: file_url,
                commit_sha: sha.clone(),
                subdir: None,
                name: Some("review-go".into()),
            },
        )
        .await;
    assert!(installed.ok, "install failed: {:?}", installed.error);
    let claude_detail = installed.detail.expect("detail");
    let claude_id = claude_detail.instance.instance_id.clone();
    let claude_rev = claude_detail.instance.revision.clone();

    // 2. Files list + read + traversal rejection
    let files = mgr.list_skill_files(&ctx, &claude_id);
    assert!(files.ok);
    assert!(files
        .files
        .iter()
        .any(|f| f.relative_path == "scripts/check.sh"));
    let read_ok = mgr.read_skill_file(&ctx, &claude_id, "references/notes.md");
    assert!(read_ok.ok);
    assert!(read_ok.content.unwrap_or_default().contains("# Notes"));

    let trav = mgr.read_skill_file(&ctx, &claude_id, "../../etc/passwd");
    assert!(!trav.ok);
    assert_eq!(trav.error.expect("err").kind, SkillErrorKind::PathTraversal);

    // 3. Symlink escape inside Skill directory is rejected
    #[cfg(unix)]
    {
        let outside = TempDir::new().expect("outside");
        let secret_file = outside.path().join("secret.txt");
        fs::write(&secret_file, "TOPSECRET").expect("write secret");
        let link_path = PathBuf::from(&claude_detail.instance.directory_path).join("escape.txt");
        std::os::unix::fs::symlink(&secret_file, &link_path).expect("symlink");
        let escape_res = mgr.read_skill_file(&ctx, &claude_id, "escape.txt");
        assert!(!escape_res.ok);
        assert_eq!(
            escape_res.error.expect("err").kind,
            SkillErrorKind::SymlinkEscape
        );
        fs::remove_file(&link_path).expect("cleanup symlink");
    }

    // 4. Stale revision CAS rejected
    let stale_upd = mgr
        .update_skill(
            &ctx,
            &claude_id,
            "stale-rev",
            Some("---\nname: review-go\ndescription: x\n---\n".into()),
            None,
            false,
        )
        .await;
    assert!(!stale_upd.ok);
    assert_eq!(
        stale_upd.error.expect("err").kind,
        SkillErrorKind::RevisionConflict
    );

    // 5. Claude -> Global Symlink (auto-discovers Codex Native)
    let preview = mgr.share_preview(
        &ctx,
        &claude_id,
        SkillAdapterId::Global,
        SkillRequestedShareMode::Auto,
    );
    assert!(preview.ok, "{:?}", preview.error);
    let p = preview.preview.expect("preview");
    assert_eq!(p.resolved_mode, Some(SkillShareMode::Symlink));
    assert!(p
        .auto_discovered_by
        .unwrap_or_default()
        .contains(&SkillAdapterId::Codex));

    // Incarnation mismatch must reject preview token!
    let other_inc = AuthorizedSessionContext::for_test(
        "a1",
        "a1:s1",
        "i-new",
        "alice",
        home.path().to_path_buf(),
    );
    let bad_apply = mgr.share_apply(&other_inc, &p.preview_token, "idem-bad");
    assert!(!bad_apply.ok);
    assert_eq!(
        bad_apply.error.expect("err").kind,
        SkillErrorKind::PreviewTokenExpired
    );

    let applied = mgr.share_apply(&ctx, &p.preview_token, "idem-1");
    assert!(applied.ok, "{:?}", applied.error);
    let global_detail = applied.detail.expect("global detail");
    let global_id = global_detail.instance.instance_id.clone();

    // 6. Dependent original deletion is blocked (no cascade)
    let list_after = mgr.list_skills(&ctx);
    let claude_after = list_after
        .groups
        .iter()
        .flat_map(|g| &g.instances)
        .find(|i| i.instance_id == claude_id)
        .expect("claude still present");
    let block_rm = mgr.remove_skill(&ctx, &claude_id, &claude_after.revision, true);
    assert!(!block_rm.ok);
    assert_eq!(
        block_rm.error.expect("err").kind,
        SkillErrorKind::DependentBindingsExist
    );
    assert!(Path::new(&claude_detail.instance.directory_path).exists());

    // 7. Copy to AGY preserves whole directory
    let agy_prev = mgr.share_preview(
        &ctx,
        &claude_id,
        SkillAdapterId::Agy,
        SkillRequestedShareMode::Auto,
    );
    assert!(agy_prev.ok);
    let ap = agy_prev.preview.expect("agy preview");
    assert_eq!(ap.resolved_mode, Some(SkillShareMode::Copy));
    let agy_apply = mgr.share_apply(&ctx, &ap.preview_token, "idem-agy");
    assert!(agy_apply.ok, "{:?}", agy_apply.error);
    let agy_detail = agy_apply.detail.expect("agy detail");
    assert!(Path::new(&agy_detail.instance.directory_path)
        .join("scripts/check.sh")
        .exists());
    assert!(Path::new(&agy_detail.instance.directory_path)
        .join("references/notes.md")
        .exists());

    // 8. Independent target edit causes Copy resync conflict (refuses overwrite)
    let agy_md =
        "---\nname: review-go\ndescription: Local AGY edit\n---\n\n# Modified\n".to_string();
    let agy_upd = mgr
        .update_skill(
            &ctx,
            &agy_detail.instance.instance_id,
            &agy_detail.instance.revision,
            Some(agy_md),
            None,
            true,
        )
        .await;
    assert!(agy_upd.ok);
    let edited_rev = agy_upd.detail.expect("edited").instance.revision;
    let resync = mgr.share_resync(&ctx, &agy_detail.instance.instance_id, &edited_rev);
    assert!(!resync.ok);
    assert_eq!(
        resync.error.expect("err").kind,
        SkillErrorKind::CopyModifiedConflict
    );

    // 9. Remove Global symlink removes link ONLY; original Claude Skill remains intact
    let rm_link = mgr.share_remove(&ctx, &global_id, &global_detail.instance.revision);
    assert!(rm_link.ok);
    assert!(rm_link.removed_link_only);
    assert!(Path::new(&claude_detail.instance.directory_path).exists());

    // 10. Duplicate target blocked
    let dup_prev = mgr.share_preview(
        &ctx,
        &claude_id,
        SkillAdapterId::Agy,
        SkillRequestedShareMode::Copy,
    );
    assert!(dup_prev.ok);
    assert!(dup_prev.preview.expect("dup").conflict);

    // Confirm original rev is still accessible
    assert!(!claude_rev.is_empty());
}

#[tokio::test]
async fn skills_extra_manager_and_adapter_paths() {
    let home = TempDir::new().expect("home");
    let ctx = AuthorizedSessionContext::for_test(
        "agent-1",
        "agent-1:s1",
        "inst-1",
        "alice",
        home.path().to_path_buf(),
    );
    let mgr = SkillManager::new();

    let adapters = mgr.list_adapters(&ctx);
    assert_eq!(adapters.adapters.len(), 4);

    // Inline install + files list + file read + traversal rejection
    let installed = mgr
        .install_skill(
            &ctx,
            SkillAdapterId::Global,
            SkillInstallSource::Inline {
                name: "helper-skill".into(),
                description: "Helpful skill".into(),
                skill_md: "---\nname: helper-skill\ndescription: Helpful skill\n---\n\n# Body\n"
                    .into(),
            },
        )
        .await;
    assert!(installed.ok, "{:?}", installed.error);
    let detail = installed.detail.expect("detail");
    let sid = detail.instance.instance_id.clone();

    let files = mgr.list_skill_files(&ctx, &sid);
    assert!(files.ok);
    assert!(files.files.iter().any(|f| f.relative_path == "SKILL.md"));

    let read_ok = mgr.read_skill_file(&ctx, &sid, "SKILL.md");
    assert!(read_ok.ok);
    assert!(read_ok.content.unwrap_or_default().contains("helper-skill"));
    assert!(!mgr.read_skill_file(&ctx, &sid, "../escape").ok);
    assert!(!mgr.read_skill_file(&ctx, &sid, "missing.md").ok);

    // Invalid git SHA refused before spawning git
    let bad_git = mgr
        .install_skill(
            &ctx,
            SkillAdapterId::Global,
            SkillInstallSource::GitPinned {
                repo_url: "https://example.invalid/skills.git".into(),
                commit_sha: "not-a-sha".into(),
                subdir: None,
                name: Some("bad".into()),
            },
        )
        .await;
    assert!(!bad_git.ok);

    // Native share to Codex requires no write
    let native_prev = mgr.share_preview(
        &ctx,
        &sid,
        SkillAdapterId::Codex,
        SkillRequestedShareMode::Auto,
    );
    assert!(native_prev.ok);
    assert_eq!(
        native_prev.preview.expect("p").resolved_mode,
        Some(SkillShareMode::Native)
    );

    // Clean copy share -> source edit -> resync succeeds
    let copy_prev = mgr.share_preview(
        &ctx,
        &sid,
        SkillAdapterId::Agy,
        SkillRequestedShareMode::Copy,
    );
    let copy_tok = copy_prev.preview.expect("cp").preview_token;
    let copy_apply = mgr.share_apply(&ctx, &copy_tok, "idem-copy-clean");
    assert!(copy_apply.ok, "{:?}", copy_apply.error);
    let copy_id = copy_apply
        .detail
        .as_ref()
        .expect("cd")
        .instance
        .instance_id
        .clone();
    let copy_rev = copy_apply.detail.expect("cd").instance.revision;

    // Idempotency replay returns same result without failing
    let replay = mgr.share_apply(&ctx, &copy_tok, "idem-copy-clean");
    assert!(replay.ok);

    // Update original and resync untouched copy
    let src_upd = mgr
        .update_skill(
            &ctx,
            &sid,
            &detail.instance.revision,
            Some("---\nname: helper-skill\ndescription: v2\n---\n\n# V2\n".into()),
            None,
            true,
        )
        .await;
    assert!(src_upd.ok);
    let resync_ok = mgr.share_resync(&ctx, &copy_id, &copy_rev);
    assert!(resync_ok.ok, "{:?}", resync_ok.error);

    // CAS mismatch refused
    let stale_upd = mgr
        .update_skill(&ctx, &sid, "stale-rev", Some("x".into()), None, true)
        .await;
    assert!(!stale_upd.ok);
    assert_eq!(
        stale_upd.error.expect("e").kind,
        SkillErrorKind::RevisionConflict
    );

    // Remove copy then remove managed original
    let rm_copy = mgr.remove_skill(
        &ctx,
        &copy_id,
        &resync_ok.detail.expect("r").instance.revision,
        true,
    );
    assert!(rm_copy.ok, "{:?}", rm_copy.error);
    let rm_src = mgr.remove_skill(
        &ctx,
        &sid,
        &src_upd.detail.expect("u").instance.revision,
        true,
    );
    assert!(rm_src.ok, "{:?}", rm_src.error);
    assert!(!mgr.get_skill(&ctx, &sid).ok);

    // Expired preview token refused
    let p_exp = mgr.share_preview(
        &ctx,
        "missing",
        SkillAdapterId::Agy,
        SkillRequestedShareMode::Auto,
    );
    assert!(!p_exp.ok);
}
