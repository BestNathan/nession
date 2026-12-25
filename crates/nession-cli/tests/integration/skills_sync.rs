#![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]

//! Integration tests for `nession skills` local product Skill/Plugin sync (`#5700` SC-03/SC-04).

use std::fs;
use std::path::Path;

use nession_cli::skills::{
    self, canonical_skill_catalog, ProvenanceMarker, RootOverrides, SkillTarget, TargetState,
    EXPECTED_SKILL_ROOTS, PROVENANCE_FILE,
};
use tempfile::TempDir;

struct Sandbox {
    _dir: TempDir,
    agy_root: std::path::PathBuf,
    agents_root: std::path::PathBuf,
    claude_root: std::path::PathBuf,
    agy_mcp_config: std::path::PathBuf,
    agy_config: std::path::PathBuf,
    claude_settings: std::path::PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let dir = TempDir::new().expect("tempdir");
        let agy_config_dir = dir.path().join("gemini/config");
        let agy_root = agy_config_dir.join("plugins");
        let agents_root = dir.path().join("agents/skills");
        let claude_config_dir = dir.path().join("claude");
        let claude_root = claude_config_dir.join("skills");
        fs::create_dir_all(&agy_root).expect("agy root");
        fs::create_dir_all(&agents_root).expect("agents root");
        fs::create_dir_all(&claude_root).expect("claude root");
        Self {
            agy_mcp_config: agy_config_dir.join("mcp_config.json"),
            agy_config: agy_config_dir.join("config.json"),
            claude_settings: claude_config_dir.join("settings.json"),
            _dir: dir,
            agy_root,
            agents_root,
            claude_root,
        }
    }

    fn overrides(&self) -> RootOverrides {
        RootOverrides {
            agy_root: Some(self.agy_root.clone()),
            agents_root: Some(self.agents_root.clone()),
            claude_root: Some(self.claude_root.clone()),
        }
    }

    fn seed_unrelated_and_credentials(&self) -> Vec<(std::path::PathBuf, Vec<u8>)> {
        let fixtures = vec![
            (
                self.agy_mcp_config.clone(),
                br#"{"mcpServers":{"nession":{"url":"https://example.invalid/mcp","headers":{"Authorization":"Bearer secret-agy-token"}}}}"#.to_vec(),
            ),
            (
                self.agy_config.clone(),
                br#"{"theme":"dark","unrelated":true}"#.to_vec(),
            ),
            (
                self.agy_root.join("other-plugin/keep.txt"),
                b"other agy plugin data".to_vec(),
            ),
            (
                self.agents_root.join("other-skill/SKILL.md"),
                b"---\nname: other-skill\ndescription: keep me\n---\n".to_vec(),
            ),
            (
                self.claude_settings.clone(),
                br#"{"env":{"ANTHROPIC_API_KEY":"sk-fake-keep-me"},"hooks":{}}"#.to_vec(),
            ),
            (
                self.claude_root.join("other-skill/SKILL.md"),
                b"---\nname: other-skill\ndescription: keep me too\n---\n".to_vec(),
            ),
        ];
        for (path, bytes) in &fixtures {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("fixture parent");
            }
            fs::write(path, bytes).expect("write fixture");
        }
        fixtures
    }
}

fn assert_fixtures_unchanged(fixtures: &[(std::path::PathBuf, Vec<u8>)]) {
    for (path, expected) in fixtures {
        let actual =
            fs::read(path).unwrap_or_else(|e| panic!("fixture missing {}: {e}", path.display()));
        assert_eq!(&actual, expected, "fixture mutated: {}", path.display());
    }
}

fn assert_canonical_skill_bytes(base: &Path, nested_under_skills_dir: bool) {
    let catalog = canonical_skill_catalog().expect("catalog");
    for pkg in catalog.packages() {
        let skill_dir = if nested_under_skills_dir {
            base.join("skills").join(pkg.root_name())
        } else {
            base.join(pkg.root_name())
        };
        for entry in pkg.entries() {
            let actual = fs::read(skill_dir.join(&entry.path)).unwrap_or_else(|e| {
                panic!("missing {} in {}: {e}", entry.path, skill_dir.display())
            });
            assert_eq!(
                actual.as_slice(),
                &*entry.bytes,
                "byte mismatch for {}/{}",
                pkg.root_name(),
                entry.path
            );
        }
    }
}

#[test]
fn install_sync_status_drift_and_uninstall_preserve_credentials_and_unrelated_files() {
    let sb = Sandbox::new();
    let fixtures = sb.seed_unrelated_and_credentials();
    let ov = sb.overrides();

    // Initially not installed.
    let initial = skills::status(&SkillTarget::ALL, &ov).expect("initial status");
    assert!(initial
        .targets
        .iter()
        .all(|t| t.state == TargetState::NotInstalled));

    // Install all targets.
    let installed = skills::install_or_sync("install", &SkillTarget::ALL, &ov).expect("install");
    assert!(installed
        .targets
        .iter()
        .all(|t| t.state == TargetState::UpToDate));
    assert_canonical_skill_bytes(&sb.agy_root.join("nession"), true);
    assert_canonical_skill_bytes(&sb.agents_root, false);
    assert_canonical_skill_bytes(&sb.claude_root.join("nession"), true);
    assert!(!sb.agy_root.join("nession/mcp_config.json").exists());
    assert!(!sb.claude_root.join("nession/.mcp.json").exists());
    assert_fixtures_unchanged(&fixtures);

    // Idempotent repeat install / sync.
    let resynced = skills::install_or_sync("sync", &SkillTarget::ALL, &ov).expect("sync");
    assert!(resynced
        .targets
        .iter()
        .all(|t| t.state == TargetState::UpToDate));
    assert_fixtures_unchanged(&fixtures);

    // Simulate version drift in agy marker and content drift in agents skill.
    let agy_marker_path = sb.agy_root.join("nession").join(PROVENANCE_FILE);
    let mut agy_marker: ProvenanceMarker =
        serde_json::from_slice(&fs::read(&agy_marker_path).expect("read agy marker"))
            .expect("parse agy marker");
    agy_marker.version = "0.0.1".to_string();
    fs::write(
        &agy_marker_path,
        serde_json::to_vec_pretty(&agy_marker).expect("encode marker"),
    )
    .expect("write drifted marker");
    fs::write(
        sb.agents_root.join("nession-chrome/SKILL.md"),
        b"tampered content",
    )
    .expect("tamper skill");

    let drifted = skills::status(&SkillTarget::ALL, &ov).expect("drifted status");
    let state_of = |t: SkillTarget| {
        drifted
            .targets
            .iter()
            .find(|r| r.target == t)
            .expect("target report")
            .state
    };
    assert_eq!(state_of(SkillTarget::Agy), TargetState::Drifted);
    assert_eq!(state_of(SkillTarget::Agents), TargetState::Drifted);
    assert_eq!(state_of(SkillTarget::Claude), TargetState::UpToDate);

    // Sync repairs drift cleanly.
    let repaired = skills::install_or_sync("sync", &SkillTarget::ALL, &ov).expect("repair sync");
    assert!(repaired
        .targets
        .iter()
        .all(|t| t.state == TargetState::UpToDate));
    assert_canonical_skill_bytes(&sb.agy_root.join("nession"), true);
    assert_canonical_skill_bytes(&sb.agents_root, false);
    assert_fixtures_unchanged(&fixtures);

    // Uninstall removes only managed paths and is idempotent.
    let removed = skills::uninstall(&SkillTarget::ALL, &ov).expect("uninstall");
    assert!(removed
        .targets
        .iter()
        .all(|t| t.state == TargetState::NotInstalled));
    assert!(!sb.agy_root.join("nession").exists());
    assert!(!sb.claude_root.join("nession").exists());
    for root in EXPECTED_SKILL_ROOTS {
        assert!(!sb.agents_root.join(root).exists());
    }
    assert_fixtures_unchanged(&fixtures);

    let second_uninstall = skills::uninstall(&SkillTarget::ALL, &ov).expect("second uninstall");
    assert!(second_uninstall
        .targets
        .iter()
        .all(|t| t.state == TargetState::NotInstalled));
    assert_fixtures_unchanged(&fixtures);
}

#[test]
fn target_selection_touches_only_requested_root() {
    let sb = Sandbox::new();
    let ov = sb.overrides();

    skills::install_or_sync("install", &[SkillTarget::Agy], &ov).expect("install agy only");
    let st = skills::status(&SkillTarget::ALL, &ov).expect("status");
    let state_of = |t: SkillTarget| st.targets.iter().find(|r| r.target == t).unwrap().state;
    assert_eq!(state_of(SkillTarget::Agy), TargetState::UpToDate);
    assert_eq!(state_of(SkillTarget::Agents), TargetState::NotInstalled);
    assert_eq!(state_of(SkillTarget::Claude), TargetState::NotInstalled);
}

#[test]
fn fail_closed_on_non_nession_directory_conflict_without_mutating_other_targets() {
    let sb = Sandbox::new();
    let ov = sb.overrides();
    let foreign = sb.agy_root.join("nession");
    fs::create_dir_all(&foreign).expect("foreign dir");
    fs::write(foreign.join("custom.txt"), b"user owns this").expect("foreign file");

    let err = skills::install_or_sync("install", &SkillTarget::ALL, &ov).unwrap_err();
    assert!(
        err.to_string().contains("fail-closed"),
        "unexpected error: {err}"
    );
    assert_eq!(
        fs::read(foreign.join("custom.txt")).expect("foreign preserved"),
        b"user owns this"
    );
    // Other targets must not have been mutated because preflight runs across all targets first.
    assert!(!sb.agents_root.join("nession").exists());
    assert!(!sb.claude_root.join("nession").exists());

    let err_uninstall = skills::uninstall(&SkillTarget::ALL, &ov).unwrap_err();
    assert!(err_uninstall.to_string().contains("fail-closed"));
    assert!(foreign.join("custom.txt").exists());
}

#[test]
fn fail_closed_on_symlink_and_malformed_marker_manifest_or_client_config() {
    // 1. Symlink at managed path.
    #[cfg(unix)]
    {
        let sb = Sandbox::new();
        let outside = sb._dir.path().join("outside");
        fs::create_dir_all(&outside).expect("outside");
        std::os::unix::fs::symlink(&outside, sb.agents_root.join("nession-agy")).expect("symlink");
        assert!(
            skills::install_or_sync("install", &[SkillTarget::Agents], &sb.overrides()).is_err()
        );
        assert!(skills::uninstall(&[SkillTarget::Agents], &sb.overrides()).is_err());
    }

    // 2. Malformed provenance marker.
    {
        let sb = Sandbox::new();
        let dir = sb.claude_root.join("nession");
        fs::create_dir_all(&dir).expect("claude dir");
        fs::write(dir.join(PROVENANCE_FILE), b"{not valid json").expect("bad marker");
        assert!(skills::install_or_sync("sync", &[SkillTarget::Claude], &sb.overrides()).is_err());
        assert_eq!(
            skills::status(&[SkillTarget::Claude], &sb.overrides())
                .expect("status")
                .targets[0]
                .state,
            TargetState::Conflict
        );
    }

    // 3. Malformed plugin manifest.
    {
        let sb = Sandbox::new();
        skills::install_or_sync("install", &[SkillTarget::Agy], &sb.overrides()).expect("install");
        fs::write(
            sb.agy_root.join("nession/.antigravity-plugin/plugin.json"),
            b"{broken",
        )
        .expect("bad manifest");
        assert!(skills::install_or_sync("sync", &[SkillTarget::Agy], &sb.overrides()).is_err());
        assert!(skills::uninstall(&[SkillTarget::Agy], &sb.overrides()).is_err());
    }

    // 4. Malformed sibling client config (left untouched).
    {
        let sb = Sandbox::new();
        fs::write(&sb.agy_mcp_config, b"{not json").expect("bad mcp config");
        assert!(skills::install_or_sync("install", &SkillTarget::ALL, &sb.overrides()).is_err());
        assert_eq!(
            fs::read(&sb.agy_mcp_config).expect("preserved"),
            b"{not json"
        );
        assert!(!sb.agents_root.join("nession").exists());
        assert!(!sb.claude_root.join("nession").exists());
    }
    {
        let sb = Sandbox::new();
        fs::write(&sb.claude_settings, b"[unclosed").expect("bad settings");
        assert!(
            skills::install_or_sync("install", &[SkillTarget::Claude], &sb.overrides()).is_err()
        );
        assert_eq!(
            fs::read(&sb.claude_settings).expect("preserved"),
            b"[unclosed"
        );
    }
}
