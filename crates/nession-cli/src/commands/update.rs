//! `nession update` command -- check for a release, or install one through the
//! same versioned archive rule as `nession install` (#3173).

use crate::update::github::GitHubReleaseClient;
use crate::update::install::{self, InstallRequest};
use crate::update::policy::PolicyOverrides;
use crate::update::version::{compare_versions, VersionStatus};

#[allow(clippy::too_many_arguments)]
pub async fn run(
    check_only: bool,
    target_version: Option<String>,
    dry_run: bool,
    skip_prompt: bool,
    no_restart: bool,
    dir: Option<std::path::PathBuf>,
    include_installer: bool,
    policy_overrides: PolicyOverrides,
) -> Result<(), anyhow::Error> {
    if check_only {
        return check(target_version.as_deref(), dir.as_deref()).await;
    }

    install::run(InstallRequest {
        version: target_version.clone(),
        dry_run,
        no_restart,
        approved_services: None,
        dir: dir.clone(),
        expected_current: None,
        bootstrap: false,
        bins: Vec::new(),
        // `update` keeps its confirmation prompt; `install` does not.
        prompt: !skip_prompt,
        include_installer,
        policy_overrides,
        local_artifact: None,
    })
    .await?;
    if !dry_run {
        let active_version = resolve_active_version(dir.as_deref(), target_version.as_deref());
        let diag = crate::commands::chrome::managed::inspect_default_managed_chrome_extension(
            &active_version,
        );
        if let Some(warning) =
            crate::commands::chrome::managed::format_chrome_extension_mismatch_warning(&diag)
        {
            eprintln!("{warning}");
        }
        eprintln!(
            "Tip: run `nession skills sync` to refresh local AI client product Skills for this version."
        );
    }
    Ok(())
}

fn resolve_active_version(dir: Option<&std::path::Path>, target_version: Option<&str>) -> String {
    crate::update::handoff::resolve_directory(dir, false)
        .ok()
        .and_then(|directory| crate::versions::current_version(&directory).ok())
        .map(|v| v.to_string())
        .or_else(|| target_version.map(|v| v.trim_start_matches('v').to_owned()))
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

#[cfg(test)]
fn post_update_chrome_extension_warning_at(
    active_bundle: &std::path::Path,
    expected_version: &str,
) -> Option<String> {
    let diag = crate::commands::chrome::managed::inspect_managed_chrome_extension_at(
        active_bundle,
        expected_version,
    );
    crate::commands::chrome::managed::format_chrome_extension_mismatch_warning(&diag)
}

async fn check(
    target_version: Option<&str>,
    dir: Option<&std::path::Path>,
) -> Result<(), anyhow::Error> {
    let home = nession_common::paths::nession_home()?;
    if crate::update::transaction::journal_path(&home).try_exists()? {
        anyhow::bail!("an install journal is pending; recover it before checking for updates");
    }
    let directory = crate::update::handoff::resolve_directory(dir, false)?;
    let current_version = crate::versions::current_version(&directory)?.to_string();
    let client = GitHubReleaseClient::from_env()?;
    let release = match target_version {
        Some(version) => client.fetch_version(version).await?,
        None => client.fetch_latest().await?,
    };
    let latest_version = crate::update::github::parse_release_version(&release)
        .ok_or_else(|| anyhow::anyhow!("Invalid version tag in release: {}", release.tag_name))?;

    println!("Current version: {current_version}");
    println!("Latest version:  {latest_version}");
    match compare_versions(&current_version, &latest_version) {
        VersionStatus::UpToDate => println!("Status: Up to date"),
        VersionStatus::UpdateAvailable { .. } => {
            println!("Status: Update available");
            println!("Run `nession update` to upgrade.");
        }
        VersionStatus::DevelopmentVersion { .. } => {
            println!("Status: Running a development version, latest release is {latest_version}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    use std::fs;

    fn write_fake_managed_bundle(dir: &std::path::Path, version: &str) {
        fs::create_dir_all(dir).unwrap();
        let mut hashes = BTreeMap::new();
        for name in crate::update::chrome::FILES {
            let content = format!("fixture-{name}-{version}");
            fs::write(dir.join(name), content.as_bytes()).unwrap();
            hashes.insert(
                name.to_string(),
                format!("{:x}", Sha256::digest(content.as_bytes())),
            );
        }
        let receipt = serde_json::json!({
            "schema": 1,
            "tag": format!("v{version}"),
            "commit": "1".repeat(40),
            "extension_version": version,
            "extension_id": "ipgmafgobhcfaklcloongomjaclabfcd",
            "compatible_nession": version,
            "archive": format!("nession-chrome-extension-{version}.zip"),
            "size": 123,
            "sha256": "2".repeat(64)
        });
        fs::write(
            dir.join(".nession-chrome-release.json"),
            serde_json::to_vec(&receipt).unwrap(),
        )
        .unwrap();
        fs::write(
            dir.join(".nession-chrome-files.json"),
            serde_json::to_vec(&hashes).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn post_update_warns_only_when_managed_chrome_bundle_mismatches_5818() {
        let temp = tempfile::tempdir().unwrap();
        let active = temp.path().join("installed/current");
        assert!(post_update_chrome_extension_warning_at(&active, "1.9.0").is_none());

        write_fake_managed_bundle(&active, "1.8.0");
        let warning = post_update_chrome_extension_warning_at(&active, "1.9.0")
            .expect("mismatch must emit warning");
        assert!(warning.contains("1.8.0"), "{warning}");
        assert!(warning.contains("1.9.0"), "{warning}");
        assert!(warning.contains("nession chrome upgrade"), "{warning}");
        assert!(warning.contains("chrome://extensions"), "{warning}");

        assert!(post_update_chrome_extension_warning_at(&active, "1.8.0").is_none());
    }
}
